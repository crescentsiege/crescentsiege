//! Where the status socket (SRV-031) is reached on each platform.
//!
//! On Unix the configured `[server] status_socket` path is the socket file itself. Windows has
//! no Unix domain sockets that tokio serves, so there the server answers on a local named pipe
//! whose name is derived from that same path: `\\.\pipe\cs-server-<16 hex digits>`, the digits
//! being a 64-bit FNV-1a hash of the absolute path. Two realms with different socket paths get
//! different pipes, and `cs-server status` finds the pipe from the same `--config`, `--db` or
//! `--socket` that finds the socket on Unix. No file is created at the path on Windows.
//!
//! Windows paths are compared as Windows compares them: a verbatim `\\?\` prefix is dropped,
//! `/` and `\` are the same separator, and letters are compared without case.

use std::io;
use std::path::Path;

/// The prefix of every status pipe name.
pub const PIPE_PREFIX: &str = r"\\.\pipe\cs-server-";

/// The named pipe that stands for the status socket at `path` on Windows. A relative `path` is
/// taken from the current directory, as a socket path is on Unix.
///
/// # Errors
///
/// When the current directory is needed and cannot be read.
pub fn pipe_name(path: &Path) -> io::Result<String> {
    let absolute = std::path::absolute(path)?;
    Ok(pipe_name_for(&absolute.to_string_lossy(), cfg!(windows)))
}

/// [`pipe_name`] for an absolute path's text, with Windows path rules when `windows` is set (a
/// pure function, so both rule sets are tested on every platform).
#[must_use]
pub fn pipe_name_for(absolute: &str, windows: bool) -> String {
    let hash = if windows {
        fnv1a(windows_key(absolute).as_bytes())
    } else {
        fnv1a(absolute.as_bytes())
    };
    format!("{PIPE_PREFIX}{hash:016x}")
}

/// The form of a Windows path that two spellings of the same file share.
fn windows_key(path: &str) -> String {
    let path = if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(disk) = path.strip_prefix(r"\\?\") {
        disk.to_owned()
    } else {
        path.to_owned()
    };
    path.replace('/', "\\").to_lowercase()
}

/// 64-bit FNV-1a: stable across builds and platforms, unlike the standard library's hasher.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srv_031_pipe_names_follow_the_socket_path() {
        let name = pipe_name_for(r"C:\Realms\one\run\cs-server.sock", true);
        assert!(name.starts_with(PIPE_PREFIX), "{name}");
        let digits = name.strip_prefix(PIPE_PREFIX).unwrap();
        assert_eq!(digits.len(), 16);
        assert!(
            digits
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        );
        // Pipe names are limited to 256 characters.
        assert!(name.len() < 256);

        // The same path always gives the same name (the client and the server derive it apart).
        assert_eq!(name, pipe_name_for(r"C:\Realms\one\run\cs-server.sock", true));
        // Two realms do not share a pipe.
        assert_ne!(name, pipe_name_for(r"C:\Realms\two\run\cs-server.sock", true));

        // Windows spellings of the same path share one pipe.
        for same in [
            r"c:\realms\ONE\run\cs-server.sock",
            "C:/Realms/one/run/cs-server.sock",
            r"\\?\C:\Realms\one\run\cs-server.sock",
        ] {
            assert_eq!(pipe_name_for(same, true), name, "{same}");
        }
        assert_eq!(
            pipe_name_for(r"\\?\UNC\host\share\run\cs-server.sock", true),
            pipe_name_for(r"\\host\share\run\cs-server.sock", true)
        );

        // Without Windows rules, case and separators matter, as they do in Unix paths.
        let unix = pipe_name_for("/srv/cs/run/cs-server.sock", false);
        assert_ne!(unix, pipe_name_for("/srv/CS/run/cs-server.sock", false));
        assert_eq!(unix, pipe_name_for("/srv/cs/run/cs-server.sock", false));

        // The hash is pinned: a change would strand clients of an older server.
        assert_eq!(pipe_name_for("", false), format!("{PIPE_PREFIX}cbf29ce484222325"));
        assert_eq!(
            pipe_name_for("a", false),
            format!("{PIPE_PREFIX}af63dc4c8601ec8c")
        );
    }

    #[test]
    fn srv_031_a_relative_socket_path_is_taken_from_the_current_directory() {
        let relative = pipe_name(Path::new("run/cs-server.sock")).unwrap();
        let absolute = pipe_name(&std::env::current_dir().unwrap().join("run/cs-server.sock")).unwrap();
        assert_eq!(relative, absolute);
    }
}
