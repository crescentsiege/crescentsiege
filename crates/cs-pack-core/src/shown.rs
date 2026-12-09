//! File paths in error and warning messages.

use std::{fmt, path::Path};

/// Shows `path` in an error or warning message: quoted and escaped as `{path:?}` does, with `/` as the
/// separator on Windows, so a file inside a package folder ends with its asset path (`sound/a.opus`) on every
/// platform. Elsewhere a `\` is an ordinary filename character and stays as it is.
pub fn shown(path: &Path) -> Shown<'_> {
    Shown(path)
}

/// A file path as error and warning messages show it; see [`shown`].
#[derive(Clone, Copy, Debug)]
pub struct Shown<'a>(&'a Path);

impl fmt::Display for Shown<'_> {
    #[cfg(not(windows))]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.0, f)
    }

    #[cfg(windows)]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use std::{
            ffi::OsString,
            os::windows::ffi::{OsStrExt, OsStringExt},
        };
        const BACKSLASH: u16 = b'\\' as u16;
        let units: Vec<u16> = self
            .0
            .as_os_str()
            .encode_wide()
            .map(|unit| if unit == BACKSLASH { u16::from(b'/') } else { unit })
            .collect();
        fmt::Debug::fmt(&OsString::from_wide(&units), f)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::shown;

    #[test]
    #[cfg(unix)]
    fn unix_paths_show_as_debug_and_keep_backslashes() {
        let path = Path::new("/tmp/input/sound/a\\b \"c\".opus");
        assert_eq!(shown(path).to_string(), format!("{path:?}"));
        // The backslash is part of the file name: it stays one (escaped) backslash, never a `/`.
        assert_eq!(shown(path).to_string(), r#""/tmp/input/sound/a\\b \"c\".opus""#);
    }

    #[test]
    #[cfg(windows)]
    fn windows_paths_show_forward_slashes() {
        // A folder path joined with an asset ID mixes both separators; both show as `/`.
        let path = Path::new(r"C:\Users\tester\input").join("sound/invalid.opus");
        assert_eq!(
            shown(&path).to_string(),
            r#""C:/Users/tester/input/sound/invalid.opus""#
        );
    }
}
