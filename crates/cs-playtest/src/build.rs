//! Release builds through Cargo, which reports where it put the executables.

use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::Error;

/// The Cargo that runs this tool (`cargo run` sets `CARGO`), else `cargo` from `PATH`.
pub fn cargo() -> OsString {
    std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

/// `cargo build --release <args>` in `engine`. Returns the folder of the built executables,
/// including a target folder that a caller or configuration chose.
pub fn release(engine: &Path, args: &[&str]) -> Result<PathBuf, Error> {
    let mut child = Command::new(cargo())
        .current_dir(engine)
        .args(["build", "--release", "--message-format=json-render-diagnostics"])
        .args(args)
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| Error::msg(format!("could not run Cargo: {error}")))?;
    let output = child
        .stdout
        .take()
        .map(|stdout| executable_dir(BufReader::new(stdout)));
    let status = child
        .wait()
        .map_err(|error| Error::msg(format!("Cargo failed: {error}")))?;
    if !status.success() {
        return Err(Error::msg(format!("cargo build {} failed", args.join(" "))));
    }
    output
        .flatten()
        .ok_or_else(|| Error::msg("Cargo reported no executable"))
}

/// The folder of the last executable in Cargo's JSON messages.
fn executable_dir(messages: impl BufRead) -> Option<PathBuf> {
    let mut folder = None;
    for line in messages.lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if message.get("reason").and_then(serde_json::Value::as_str) == Some("compiler-artifact")
            && let Some(executable) = message.get("executable").and_then(serde_json::Value::as_str)
        {
            folder = Path::new(executable).parent().map(Path::to_owned);
        }
    }
    folder
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tst_046_reads_the_executable_folder_from_cargo_messages() {
        let messages = concat!(
            r#"{"reason":"compiler-artifact","executable":null,"target":{"name":"dep"}}"#,
            "\n",
            r#"{"reason":"compiler-artifact","executable":"/t/release/cs-server","target":{}}"#,
            "\n",
            r#"{"reason":"build-finished","success":true}"#,
            "\n",
        );
        assert_eq!(
            executable_dir(messages.as_bytes()),
            Some(PathBuf::from("/t/release"))
        );
        assert_eq!(executable_dir(&b"{\"reason\":\"build-finished\"}\n"[..]), None);
    }
}
