//! Command-line options.

use std::{ffi::OsString, path::PathBuf};

use cs_engine::clock::FixedStep;
use cs_platform::paths::{Paths, Platform};

use cs_client::startup::LaunchToken;

/// What the client was asked to do.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Options {
    /// Run without a window, GPU or audio device (ARCH-002).
    pub headless: bool,
    pub front_stub: Option<PathBuf>,
    pub fixed_dt: Option<FixedStep>,
    /// Write ENG-122's statistics file (developer mode).
    pub stats_file: Option<PathBuf>,
    /// Render this many frames, then close the window and exit (T-PLAT-01).
    pub smoke_test: Option<u64>,
    /// Enable input logging for the no-content platform probe (T-PLAT-02, T-PLAT-03).
    pub input_log: bool,
    pub ui_test: bool,
    pub ui_report: Option<std::path::PathBuf>,
    /// Print the diagnostics report and exit 0 (PLAT-062).
    pub diagnostics: bool,
    pub formats: bool,
    pub portable: Option<PathBuf>,
    /// Configuration overrides (`--set section.key=value`, ARCH-060).
    pub overrides: Vec<OsString>,
    /// Print the usage text and exit.
    pub help: bool,
}

/// The usage text.
pub const USAGE: &str = "\
Usage: cs-client [OPTIONS]
       cs-client settings schema
       cs-client settings dump [--realm <id>] [--setting <key=value> ...]
       cs-client config schema
       cs-client config dump [--set <section.key=value> ...]

Options:
  --smoke-test <frames>         render <frames> frames, close the window and exit 0
  --headless                    run without a window or GPU to login (exit 0), or exit 3
                                when the start-up check stops it
  --front-stub <file>            load an offline session TOML (developer builds)
  --fixed-dt <seconds>           use a virtual frame clock (developer builds)
  --stats-file <path>           write one CSV line of statistics per second (developer builds)
  --input-log                   enable the no-content platform event log and F1-F9 test keys
  --diagnostics                 print a system, GPU and configuration diagnostics report and exit 0
  --formats                     print supported asset formats and profile API and exit 0
  --setting <key=value>         override a player setting for this session (repeatable)
  --realm <id>                 select the realm settings and cache folders
  --launch-token <hex>         accept the launcher's one-time startup argument
  --lang <tag>                  set the launch language
  --portable <dir>              use the launcher's portable folder
  --content <dir>|<release>     mount content (developer builds, folders repeatable)
  --dev --ui-test               open the entry and IME test screen (developer build)
  --dev --smoke                 playtest a release with --content and --report <dir>
                                [--walk-routes <dir>: the walk routes folder]
  --dev --run-sequences <dir>   play the matrix's sequences against --content <release> and compare
                                their event lines with the reference runs; report in --report <dir>
                                [--filter <row id or sequence>: only that row or sequence]
                                [--compare <report>: compare an earlier report's lines again, in place of
                                 --content; nothing is played]
                                [--frames <seconds>: write the frame CS shows every that many seconds,
                                 and 0.1 s after each step, as <report>/<line>/<sequence>/frames/<t>.png]
  --dev --run-captures <dir>    compare front captures with --content and --report <dir>
                                [--filter <capture>: only the capture with that folder name or path]
                                [--world-rate <steps a second>: run the replays' world at least that
                                 many steps a second, splitting each recorded frame into equal steps;
                                 inputs, checkpoints and grabs stay on the recorded frames]
                                [--fit-npc-facing <template>[@x,z] with --filter: print each heading's
                                 match of that NPC with the recording, at --fit-checkpoint <name> or the
                                 first checkpoint, in --fit-step <degrees> steps from 0 (default 5; a
                                 whole number from 1 to 90 that divides 360)]
                                [--fit-npc-pose <template>[@x,z] with --filter: print the match of
                                 each whole frame of each clip of that NPC's idle binding with the
                                 recording, at --fit-checkpoint <name> or the first checkpoint]
                                [--fit-cloud-phase with --filter: print the match of the clouds at each
                                 time of scroll over one period of their pattern with the recording, at
                                 --fit-checkpoint <name> or the first checkpoint, in --fit-step <seconds>
                                 steps from 0 (default the sky's cloud_scroll_step)]
                                [--fit-preview-phase with --filter: print the match of the inventory
                                 preview's idle clip at each time over one length of the clip with the
                                 recording, over the preview's area, at --fit-checkpoint <name> or the
                                 first checkpoint, in --fit-step <seconds> steps from 0 (default one
                                 frame of the clip)]
                                [--fit-object-effect-time with --filter: print the match of the object
                                 effects at each start time (`object_effect_time`) from 0 to
                                 --fit-span <seconds> (default 60) with the recording, at
                                 --fit-checkpoint <name> or the first checkpoint, in --fit-step <seconds>
                                 steps (default the replay's frame step)]
  --dev --capture <file>        render one front capture with --content and --report <dir>
  --report <path>               capture report directory or UI test JSON file
  --set <section.key=value>     override a configuration value (repeatable)
  -h, --help                    print this help
";

/// Normalizes `--set=section.key=value` into `["--set", "section.key=value"]` so
/// `cs_platform::config::Registry::handle_command` accepts both forms.
pub fn normalize_config_command(args: &[OsString]) -> Vec<OsString> {
    let mut out = Vec::with_capacity(args.len());
    for arg in args {
        if let Some(value) = arg.to_str().and_then(|s| s.strip_prefix("--set=")) {
            out.push(OsString::from("--set"));
            out.push(OsString::from(value));
        } else {
            out.push(arg.clone());
        }
    }
    out
}

/// Consume the token before any parser can include its value in diagnostics.
pub fn extract_launch_token(raw: &mut Vec<OsString>) -> Option<LaunchToken> {
    let mut token = None;
    let mut args = std::mem::take(raw).into_iter().peekable();
    while let Some(arg) = args.next() {
        if let Some(value) = arg.as_encoded_bytes().strip_prefix(b"--launch-token=") {
            token = LaunchToken::parse(value);
        } else if arg == "--launch-token" {
            token = None;
            if args
                .peek()
                .is_some_and(|value| !value.as_encoded_bytes().starts_with(b"--"))
            {
                token = args
                    .next()
                    .and_then(|value| LaunchToken::parse(value.as_encoded_bytes()));
            }
        } else {
            raw.push(arg);
        }
    }
    token
}

impl Options {
    pub fn paths(&self) -> std::io::Result<Paths> {
        let Some(root) = &self.portable else {
            return Paths::discover();
        };
        let platform = match std::env::consts::OS {
            "windows" => Platform::Windows,
            "macos" => Platform::MacOs,
            _ => Platform::Linux,
        };
        Paths::resolve(&std::path::absolute(root)?.join("cs-client"), platform, || {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "--portable folder has no portable.toml",
            ))
        })
    }
}

/// Parses the arguments after the program name (excluding the `config` subcommand).
pub fn parse<I, S>(args: I) -> Result<Options, String>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut options = Options::default();
    let mut args = args.into_iter().map(Into::into);
    while let Some(arg) = args.next() {
        let Some(text) = arg.to_str() else {
            return Err(format!("unknown argument: {}", arg.to_string_lossy()));
        };
        match text {
            "--headless" => options.headless = true,
            "--front-stub" => {
                if !cfg!(feature = "dev") {
                    return Err("--front-stub requires a developer build".into());
                }
                options.front_stub = Some(
                    args.next()
                        .filter(|path| !path.is_empty())
                        .map(PathBuf::from)
                        .ok_or("--front-stub needs a file")?,
                );
            }
            "--fixed-dt" => {
                if !cfg!(feature = "dev") {
                    return Err("--fixed-dt requires a developer build".into());
                }
                let arg = args.next().ok_or("--fixed-dt needs a step in seconds")?;
                options.fixed_dt = Some(
                    arg.to_str()
                        .ok_or("--fixed-dt needs a UTF-8 step")?
                        .parse()
                        .map_err(|error| format!("--fixed-dt: {error}"))?,
                );
            }
            "--stats-file" => {
                if !cfg!(feature = "dev") {
                    return Err("--stats-file requires a developer build".into());
                }
                options.stats_file = Some(
                    args.next()
                        .filter(|path| !path.is_empty() && !path.as_encoded_bytes().starts_with(b"--"))
                        .map(PathBuf::from)
                        .ok_or("--stats-file needs a file")?,
                );
            }
            "--input-log" => options.input_log = true,
            "--diagnostics" => options.diagnostics = true,
            "--formats" => options.formats = true,
            "--portable" => {
                options.portable = Some(
                    args.next()
                        .filter(|dir| !dir.is_empty() && !dir.as_encoded_bytes().starts_with(b"--"))
                        .map(PathBuf::from)
                        .ok_or("--portable needs a directory")?,
                );
            }
            "-h" | "--help" => options.help = true,
            "--smoke-test" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--smoke-test needs a frame count".to_owned())?;
                let value = value
                    .to_str()
                    .ok_or_else(|| "--smoke-test needs a UTF-8 frame count".to_owned())?;
                options.smoke_test = Some(parse_frames(value)?);
            }
            "--ui-test" => options.ui_test = true,
            "--report" => {
                let path = args
                    .next()
                    .filter(|path| !path.is_empty() && !path.to_string_lossy().starts_with("--"))
                    .ok_or_else(|| "--report needs a JSON path".to_owned())?;
                options.ui_report = Some(path.into());
            }
            "--set" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--set needs section.key=value".to_owned())?;
                options.overrides.push(value);
            }
            other => {
                if let Some(value) = other.strip_prefix("--smoke-test=") {
                    options.smoke_test = Some(parse_frames(value)?);
                } else if let Some(value) = other.strip_prefix("--set=") {
                    options.overrides.push(OsString::from(value));
                } else {
                    return Err(format!("unknown argument: {other}"));
                }
            }
        }
    }
    if options.ui_report.is_some() && !options.ui_test {
        return Err("--report requires --ui-test".into());
    }
    if options.ui_test && !cfg!(feature = "dev") {
        return Err("--ui-test requires a developer build".into());
    }
    if options.ui_test && (options.headless || options.smoke_test.is_some() || options.diagnostics) {
        return Err("--ui-test requires its own window".into());
    }
    Ok(options)
}

fn parse_frames(value: &str) -> Result<u64, String> {
    match value.parse::<u64>() {
        Ok(n) if n > 0 => Ok(n),
        _ => Err(format!(
            "--smoke-test needs a positive frame count, got {value:?}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn t_plat_01_parses_smoke_test() {
        let o = parse(args(&["--smoke-test", "120"])).unwrap();
        assert_eq!(o.smoke_test, Some(120));
        let o = parse(args(&["--smoke-test=5", "--input-log"])).unwrap();
        assert_eq!(o.smoke_test, Some(5));
        assert!(o.input_log);
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(parse(args(&["--smoke-test"])).is_err());
        assert!(parse(args(&["--smoke-test", "0"])).is_err());
        assert!(parse(args(&["--smoke-test", "-3"])).is_err());
        assert!(parse(args(&["--smoke-test", "lots"])).is_err());
        assert!(parse(args(&["--set"])).is_err());
        assert!(parse(args(&["--bogus"])).is_err());
    }

    /// `--stats-file` is a developer-mode flag (ENG-081, ENG-142): a developer build takes its path, and `main`
    /// turns it into developer mode; a release build refuses it with an error naming the flag (exit code 2).
    #[test]
    fn eng_122_stats_file_is_a_developer_flag() {
        let parsed = parse(args(&["--stats-file", "stats.csv", "--headless"]));
        if cfg!(feature = "dev") {
            let options = parsed.unwrap();
            assert_eq!(options.stats_file, Some(PathBuf::from("stats.csv")));
            assert!(options.headless);
            assert!(parse(args(&["--stats-file"])).is_err());
            assert!(parse(args(&["--stats-file", ""])).is_err());
            assert!(parse(args(&["--stats-file", "--headless"])).is_err());
        } else {
            let error = parsed.unwrap_err();
            assert!(error.contains("--stats-file"), "{error}");
            assert!(error.contains("developer build"), "{error}");
        }
        assert_eq!(parse(args(&["--headless"])).unwrap().stats_file, None);
    }

    #[test]
    fn arch_002_headless_flag() {
        let o = parse(args(&["--headless"])).unwrap();
        assert!(o.headless);
        assert_eq!(parse(Vec::<String>::new()).unwrap(), Options::default());
    }

    #[test]
    fn arch_060_plat_062_parses_diagnostics_and_set_overrides() {
        let o = parse(args(&[
            "--diagnostics",
            "--set",
            "log.level=debug",
            "--set=frame.vsync=false",
        ]))
        .unwrap();
        assert!(o.diagnostics);
        assert_eq!(
            o.overrides,
            vec![
                OsString::from("log.level=debug"),
                OsString::from("frame.vsync=false"),
            ]
        );
    }
}
