//! Command-line options (TST-046): the Linux script's options, plus `--no-client`.

use std::ffi::OsString;
use std::path::PathBuf;

pub const USAGE: &str = "\
Usage:
  cs-playtest --crescent <assets-checkout> [--repack] [--trace-anim] [--no-client]
  cs-playtest --package-store <release-dir-or-store> [--trace-anim] [--no-client]
  cs-playtest --print-store-copy <release-dir>     (Linux)
  cs-playtest --stop
  cs-playtest --help

Start a fresh loopback realm and keep it running in this terminal. Stop it with
Ctrl-C (or Ctrl-Break on Windows) or with --stop from another terminal of the
same user.
  --repack      rebuild the assets package even when it is already cached
  --trace-anim  add the client's own-animation trace (developer mode) to the client
  --no-client   print the client command without starting the client
";

#[derive(Debug, PartialEq, Eq)]
pub enum Mode {
    Crescent { assets: PathBuf, repack: bool },
    PackageStore(PathBuf),
    PrintStoreCopy(PathBuf),
    Stop,
    Help,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    pub mode: Mode,
    pub trace_anim: bool,
    pub start_client: bool,
}

pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Options, String> {
    let mut args = args.into_iter();
    let mode = args.next().ok_or_else(|| "expected an option".to_owned())?;
    let mut value = |what: &str| {
        args.next()
            .filter(|value| !value.as_encoded_bytes().starts_with(b"--"))
            .map(PathBuf::from)
            .ok_or_else(|| format!("expected {what}"))
    };
    let (mode, flags): (Mode, &[&str]) = match mode.to_str() {
        Some("-h" | "--help") => (Mode::Help, &[]),
        Some("--stop") => (Mode::Stop, &[]),
        Some("--print-store-copy") => (Mode::PrintStoreCopy(value("a release directory")?), &[]),
        Some("--crescent") => (
            Mode::Crescent {
                assets: value("an assets checkout")?,
                repack: false,
            },
            &["--repack", "--trace-anim", "--no-client"],
        ),
        Some("--package-store") => (
            Mode::PackageStore(value("a release directory or store")?),
            &["--trace-anim", "--no-client"],
        ),
        _ => return Err(format!("unknown option {}", mode.to_string_lossy())),
    };
    let mut options = Options {
        mode,
        trace_anim: false,
        start_client: true,
    };
    for flag in args {
        let known = flag.to_str().filter(|flag| flags.contains(flag));
        match known {
            Some("--repack") => {
                if let Mode::Crescent { repack, .. } = &mut options.mode {
                    *repack = true;
                }
            }
            Some("--trace-anim") => options.trace_anim = true,
            Some("--no-client") => options.start_client = false,
            _ => return Err(format!("unexpected argument {}", flag.to_string_lossy())),
        }
    }
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_strs(args: &[&str]) -> Result<Options, String> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn tst_046_accepts_the_script_options_and_rejects_others() {
        let options = parse_strs(&["--crescent", "assets", "--repack", "--no-client"]).unwrap();
        assert_eq!(
            options.mode,
            Mode::Crescent {
                assets: "assets".into(),
                repack: true
            }
        );
        assert!(!options.start_client && !options.trace_anim);
        let options = parse_strs(&["--package-store", "store", "--trace-anim"]).unwrap();
        assert_eq!(options.mode, Mode::PackageStore("store".into()));
        assert!(options.trace_anim && options.start_client);
        assert_eq!(parse_strs(&["--stop"]).unwrap().mode, Mode::Stop);
        // --repack applies only to a packed checkout, and --stop takes nothing.
        assert!(parse_strs(&["--package-store", "store", "--repack"]).is_err());
        assert!(parse_strs(&["--stop", "--no-client"]).is_err());
        assert!(parse_strs(&["--crescent"]).is_err());
        assert!(parse_strs(&["--crescent", "--repack"]).is_err());
        assert!(parse_strs(&["--bogus"]).is_err());
    }
}
