//! Run with `[--config path] config dump [--set section.key=value ...]`
//! or `config schema`. For the default secret reference, set
//! `CONFIG_DEMO_TOKEN` in the example's environment.

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;

use cs_platform::config::{Error, Key, Kind, LoadOptions, Registry, parse_overrides};

pub(crate) fn run(args: &[OsString], out: &mut impl Write) -> Result<(), Error> {
    let registry: Registry = Registry::new([
        Key::new(
            "server",
            "port",
            Kind::Integer(1..=65_535),
            "8080",
            "Port to listen on.",
        ),
        Key::new("server", "enabled", Kind::Bool, "true", "Enable the listener."),
        Key::new(
            "auth",
            "token",
            Kind::Secret,
            "env:CONFIG_DEMO_TOKEN",
            "Reference to the listener token.",
        ),
    ])?;
    let mut options = LoadOptions::default();
    let args = match args {
        [flag, rest @ ..] if flag == "--config" => {
            let [path, remaining @ ..] = rest else {
                return Err(Error::Usage("expected a path after --config"));
            };
            options.file = Some(Path::new(path));
            remaining
        }
        _ => args,
    };
    if !registry.handle_command(args, options, out)? {
        registry.load(options, &parse_overrides(args)?)?;
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match run(&args, &mut io::stdout().lock()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
