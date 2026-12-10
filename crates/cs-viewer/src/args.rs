//! Command-line argument parsing for `cs-viewer`.

use std::ffi::OsString;
use std::path::PathBuf;

use cs_pack_core::{AssetId, Channel};
use cs_platform::window::PixelSize;

/// Usage text printed for `--help` or CLI errors.
pub const USAGE: &str = "\
Usage: cs-viewer <store-dir> --realm-file <file.csrealm> [--channel <ch>] [OPTIONS]
       cs-viewer <store-dir> --unsigned [--channel <ch>] [OPTIONS]
       cs-viewer --content <dir> [OPTIONS]
       cs-viewer --render-layouts <store-dir> --out <dir> [OPTIONS]
       cs-viewer config schema
       cs-viewer config dump [--config <file>] [--set <section.key=value> ...]

Arguments:
  <store-dir>                   content package store directory

Options:
  --realm-file <file>           realm configuration (.csrealm) for signature verification
  --channel <ch>                release channel (defaults to realm channel, or \"live\" with --unsigned)
  --unsigned                    open an unsigned release without signature verification (dev only)
  --content <dir>               compile and open a folder package directly (dev only)
  --camera <file>               load camera state from TOML file (also target path for 'C' save)
  --smoke-test <frames>         render <frames> frames and exit
  --zone <id>                   open a zone in the window
  --fly-through <id|all>        render a scripted world fly-through without a window
  --sound-log <id>              log a headless fly-through to CSV (--out <file>, or stdout)
  --bench <id>                  benchmark the scripted fly-through for a zone
  --bench-scene <capture.toml>  benchmark a fixed world scene (dev only)
  --bench-seconds <seconds>    short --bench-scene run for testing (1..60, no warm-up)
  --stats-file <path>          write one CSV row per second (dev only)
  --resolution <width>x<height> benchmark resolution (default 1920x1080)
  --frames <count>              fly-through or sound-log frames (default 120) or fixed benchmark sample count
  --characters <count> --character <asset>
                                add copies of a character to the benchmark
  --crowd <representative|identical>
                                crowd animation mode (default representative)
  --render-all --out-dir <dir>  render every mesh, shape, and character without a window
  --render-layouts <store-dir> --out <dir>
                                render registry windows without a window (unsigned unless --realm-file is given)
  --viewport <width>x<height>   layout preview viewport (default 1024x768)
  --ui-scale <1..3|auto>        override layout ui.scale in steps of 0.25 (auto uses 1 off screen)
  --highlight-ids[=<pattern>]  outline and label control IDs (case-insensitive * and ? wildcards)
  --capture <file> --out <png>   reproduce a capture without a window
  --run-captures <dir> --report <out-dir> [--filter <id-prefix>]
                                compare reference captures and write reports
  --profile-set <key=value>     override a validated profile value (repeatable)
  --config <file>               load configuration from this TOML file instead of viewer.toml
  --set <section.key=value>     override a configuration value (repeatable)
  -h, --help                    print this help
";

/// Parsed command-line options for running the viewer (excluding the `config` subcommand).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Options {
    /// Content store directory containing `blobs/` and `channels/`.
    pub store_dir: Option<PathBuf>,
    /// Development package source folder.
    pub content: Option<PathBuf>,
    /// Optional release channel override.
    pub channel: Option<Channel>,
    /// Realm configuration file for signature verification.
    pub realm_file: Option<PathBuf>,
    /// Open an unsigned release via `Resolver::resolve` (logs a warning).
    pub unsigned: bool,
    /// Optional TOML camera state file to load on startup (and save target for `C`).
    pub camera: Option<PathBuf>,
    /// Render this many frames, then close the window and exit 0.
    pub smoke_test: Option<u64>,
    pub headless: Option<Headless>,
    pub stats_file: Option<PathBuf>,
    pub zone: Option<u32>,
    /// Optional explicit configuration file path.
    pub config: Option<PathBuf>,
    /// Repeatable `--set section.key=value` configuration overrides (ARCH-060).
    pub overrides: Vec<OsString>,
    pub profile_overrides: Vec<String>,
    /// Print help and exit 0.
    pub help: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Headless {
    Bench(Bench),
    BenchScene {
        file: PathBuf,
        seconds: Option<u32>,
    },
    FlyThrough {
        selection: FlyThrough,
        frames: u32,
    },
    SoundLog {
        zone: u32,
        frames: u32,
        out: Option<PathBuf>,
    },
    RenderAll {
        out_dir: PathBuf,
    },
    RenderLayouts(LayoutPreview),
    Capture {
        file: PathBuf,
        out: PathBuf,
    },
    RunCaptures {
        dir: PathBuf,
        report: PathBuf,
        filter: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutPreview {
    pub out_dir: PathBuf,
    pub viewport: PixelSize,
    pub scale: Option<LayoutScale>,
    pub highlight_ids: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutScale {
    Auto,
    QuarterSteps(u8),
}

impl LayoutScale {
    fn parse(value: &str) -> Result<Self, String> {
        if value == "auto" {
            return Ok(Self::Auto);
        }
        value
            .parse::<f64>()
            .ok()
            .filter(|scale| (1.0..=3.0).contains(scale) && (scale * 4.0).fract() == 0.0)
            .map(|scale| Self::QuarterSteps((scale * 4.0) as u8))
            .ok_or_else(|| {
                format!("--ui-scale needs auto or a factor from 1 to 3 in steps of 0.25, got {value:?}")
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bench {
    pub zone: u32,
    pub size: PixelSize,
    pub frames: Option<u32>,
    pub crowd: Option<(u16, AssetId)>,
    pub crowd_mode: CrowdMode,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CrowdMode {
    #[default]
    Representative,
    Identical,
}

impl CrowdMode {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "representative" => Ok(Self::Representative),
            "identical" => Ok(Self::Identical),
            _ => Err(format!(
                "--crowd needs representative or identical, got {value:?}"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlyThrough {
    Zone(u32),
    All,
}

impl FlyThrough {
    fn parse(value: &str) -> Result<Self, String> {
        if value == "all" {
            Ok(Self::All)
        } else {
            Ok(Self::Zone(parse_zone_id("--fly-through", value)?))
        }
    }
}

/// Parsed arguments for `cs-viewer config ...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigCommandArgs {
    /// Explicit `--config <file>` if supplied.
    pub config: Option<PathBuf>,
    /// Normalized arguments suitable for `cs_platform::config::Registry::handle_command`.
    pub normalized: Vec<OsString>,
}

/// Extracts `--config <file>` and normalizes `--set=section.key=value` for
/// `cs_platform::config::Registry::handle_command`.
pub fn parse_config_command(args: &[OsString]) -> Result<ConfigCommandArgs, String> {
    let mut config = None;
    let mut normalized = Vec::with_capacity(args.len());
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(text) = arg.to_str() {
            if text == "--config" {
                let value = iter
                    .next()
                    .ok_or_else(|| "--config needs a file path".to_owned())?;
                config = Some(PathBuf::from(value));
                continue;
            }
            if let Some(value) = text.strip_prefix("--config=") {
                if value.is_empty() {
                    return Err("--config needs a file path".to_owned());
                }
                config = Some(PathBuf::from(value));
                continue;
            }
            if let Some(value) = text.strip_prefix("--set=") {
                normalized.push(OsString::from("--set"));
                normalized.push(OsString::from(value));
                continue;
            }
        }
        normalized.push(arg.clone());
    }
    Ok(ConfigCommandArgs { config, normalized })
}

/// Parses command-line arguments after the program name (excluding the `config` subcommand).
pub fn parse<I, S>(args: I) -> Result<Options, String>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut options = Options::default();
    let mut iter = args.into_iter().map(Into::into);
    let mut end_of_flags = false;
    let mut render_all = false;
    let mut render_layouts = false;
    let mut viewport = None;
    let mut ui_scale = None;
    let mut highlight_ids = None;
    let mut capture = None;
    let mut run_captures = None;
    let mut report = None;
    let mut filter = None;
    let mut out = None;
    let mut out_dir = None;
    let mut fly_through = None;
    let mut sound_log = None;
    let mut frames = None;
    let mut bench = None;
    let mut bench_scene = None;
    let mut bench_seconds = None;
    let mut resolution = None;
    let mut characters = None;
    let mut character = None;
    let mut crowd_mode = None;

    while let Some(arg) = iter.next() {
        if !end_of_flags && let Some(text) = arg.to_str() {
            match text {
                "--" => {
                    end_of_flags = true;
                    continue;
                }
                "-h" | "--help" => {
                    options.help = true;
                    continue;
                }
                "--unsigned" => {
                    options.unsigned = true;
                    continue;
                }
                "--content" => {
                    set_content(&mut options, next_path(&mut iter, "--content")?)?;
                    continue;
                }
                "--channel" => {
                    let value = next_utf8(&mut iter, "--channel")?;
                    options.channel = Some(parse_channel(&value)?);
                    continue;
                }
                "--realm-file" => {
                    let value = next_path(&mut iter, "--realm-file")?;
                    options.realm_file = Some(value);
                    continue;
                }
                "--render-all" => {
                    render_all = true;
                    continue;
                }
                "--render-layouts" => {
                    set_store(&mut options, next_path(&mut iter, "--render-layouts")?)?;
                    render_layouts = true;
                    continue;
                }
                "--viewport" => {
                    viewport = Some(parse_resolution(
                        "--viewport",
                        &next_utf8(&mut iter, "--viewport")?,
                    )?);
                    continue;
                }
                "--ui-scale" => {
                    ui_scale = Some(LayoutScale::parse(&next_utf8(&mut iter, "--ui-scale")?)?);
                    continue;
                }
                "--highlight-ids" => {
                    highlight_ids = Some("*".to_owned());
                    continue;
                }
                "--capture" => {
                    capture = Some(next_path(&mut iter, "--capture")?);
                    continue;
                }
                "--run-captures" => {
                    run_captures = Some(next_path(&mut iter, "--run-captures")?);
                    continue;
                }
                "--report" => {
                    report = Some(next_path(&mut iter, "--report")?);
                    continue;
                }
                "--filter" => {
                    filter = Some(next_utf8(&mut iter, "--filter")?);
                    continue;
                }
                "--profile-set" => {
                    options
                        .profile_overrides
                        .push(next_utf8(&mut iter, "--profile-set")?);
                    continue;
                }
                "--out" => {
                    out = Some(next_path(&mut iter, "--out")?);
                    continue;
                }
                "--out-dir" => {
                    out_dir = Some(next_path(&mut iter, "--out-dir")?);
                    continue;
                }
                "--zone" => {
                    options.zone = Some(parse_zone_id("--zone", &next_utf8(&mut iter, "--zone")?)?);
                    continue;
                }
                "--fly-through" => {
                    fly_through = Some(FlyThrough::parse(&next_utf8(&mut iter, "--fly-through")?)?);
                    continue;
                }
                "--sound-log" => {
                    sound_log = Some(parse_zone_id(
                        "--sound-log",
                        &next_utf8(&mut iter, "--sound-log")?,
                    )?);
                    continue;
                }
                "--bench" => {
                    bench = Some(parse_zone_id("--bench", &next_utf8(&mut iter, "--bench")?)?);
                    continue;
                }
                "--bench-scene" => {
                    bench_scene = Some(next_path(&mut iter, "--bench-scene")?);
                    continue;
                }
                "--bench-seconds" => {
                    bench_seconds = Some(parse_bench_seconds(&next_utf8(&mut iter, "--bench-seconds")?)?);
                    continue;
                }
                "--stats-file" => {
                    options.stats_file = Some(next_path(&mut iter, "--stats-file")?);
                    continue;
                }
                "--resolution" => {
                    resolution = Some(parse_resolution(
                        "--resolution",
                        &next_utf8(&mut iter, "--resolution")?,
                    )?);
                    continue;
                }
                "--characters" => {
                    characters = Some(parse_characters(&next_utf8(&mut iter, "--characters")?)?);
                    continue;
                }
                "--character" => {
                    character = Some(parse_character(&next_utf8(&mut iter, "--character")?)?);
                    continue;
                }
                "--crowd" => {
                    crowd_mode = Some(CrowdMode::parse(&next_utf8(&mut iter, "--crowd")?)?);
                    continue;
                }
                "--frames" => {
                    frames = Some(parse_fly_frames(&next_utf8(&mut iter, "--frames")?)?);
                    continue;
                }
                "--camera" => {
                    let value = next_path(&mut iter, "--camera")?;
                    options.camera = Some(value);
                    continue;
                }
                "--smoke-test" => {
                    let value = next_utf8(&mut iter, "--smoke-test")?;
                    options.smoke_test = Some(parse_frames(&value)?);
                    continue;
                }
                "--config" => {
                    let value = next_path(&mut iter, "--config")?;
                    options.config = Some(value);
                    continue;
                }
                "--set" => {
                    let value = iter
                        .next()
                        .ok_or_else(|| "--set needs section.key=value".to_owned())?;
                    options.overrides.push(value);
                    continue;
                }
                other => {
                    if let Some(value) = other.strip_prefix("--content=") {
                        if value.is_empty() {
                            return Err("--content needs a path".to_owned());
                        }
                        set_content(&mut options, PathBuf::from(value))?;
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--channel=") {
                        options.channel = Some(parse_channel(value)?);
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--realm-file=") {
                        if value.is_empty() {
                            return Err("--realm-file needs a path".to_owned());
                        }
                        options.realm_file = Some(PathBuf::from(value));
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--zone=") {
                        options.zone = Some(parse_zone_id("--zone", value)?);
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--fly-through=") {
                        fly_through = Some(FlyThrough::parse(value)?);
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--sound-log=") {
                        sound_log = Some(parse_zone_id("--sound-log", value)?);
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--bench=") {
                        bench = Some(parse_zone_id("--bench", value)?);
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--bench-seconds=") {
                        bench_seconds = Some(parse_bench_seconds(value)?);
                        continue;
                    }
                    if let Some((flag, value)) = other.split_once('=')
                        && matches!(flag, "--bench-scene" | "--stats-file")
                    {
                        if value.is_empty() {
                            return Err(format!("{flag} needs a path"));
                        }
                        let target = if flag == "--bench-scene" {
                            &mut bench_scene
                        } else {
                            &mut options.stats_file
                        };
                        *target = Some(PathBuf::from(value));
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--resolution=") {
                        resolution = Some(parse_resolution("--resolution", value)?);
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--characters=") {
                        characters = Some(parse_characters(value)?);
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--character=") {
                        character = Some(parse_character(value)?);
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--crowd=") {
                        crowd_mode = Some(CrowdMode::parse(value)?);
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--frames=") {
                        frames = Some(parse_fly_frames(value)?);
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--camera=") {
                        if value.is_empty() {
                            return Err("--camera needs a path".to_owned());
                        }
                        options.camera = Some(PathBuf::from(value));
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--smoke-test=") {
                        options.smoke_test = Some(parse_frames(value)?);
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--render-layouts=") {
                        if value.is_empty() {
                            return Err("--render-layouts needs a path".to_owned());
                        }
                        set_store(&mut options, PathBuf::from(value))?;
                        render_layouts = true;
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--viewport=") {
                        viewport = Some(parse_resolution("--viewport", value)?);
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--ui-scale=") {
                        ui_scale = Some(LayoutScale::parse(value)?);
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--highlight-ids=") {
                        if value.is_empty() {
                            return Err("--highlight-ids pattern must not be empty".to_owned());
                        }
                        highlight_ids = Some(value.to_owned());
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--config=") {
                        if value.is_empty() {
                            return Err("--config needs a path".to_owned());
                        }
                        options.config = Some(PathBuf::from(value));
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--profile-set=") {
                        options.profile_overrides.push(value.to_owned());
                        continue;
                    }
                    if let Some(value) = other.strip_prefix("--set=") {
                        options.overrides.push(OsString::from(value));
                        continue;
                    }
                    if other.starts_with('-') {
                        return Err(format!("unknown argument: {other}"));
                    }
                }
            }
        }

        set_store(&mut options, PathBuf::from(arg))?;
    }

    if !options.help {
        if !render_layouts && (viewport.is_some() || ui_scale.is_some() || highlight_ids.is_some()) {
            return Err("--viewport, --ui-scale and --highlight-ids require --render-layouts".into());
        }
        let sound_log_out = if sound_log.is_some() && capture.is_none() && !render_layouts {
            out.take()
        } else {
            None
        };
        options.headless = match (render_all, render_layouts, capture, out, out_dir, run_captures, report, filter) {
            (false, false, None, None, None, None, None, None) => None,
            (true, false, None, None, Some(out_dir), None, None, None) => Some(Headless::RenderAll { out_dir }),
            (false, false, Some(file), Some(out), None, None, None, None) => Some(Headless::Capture { file, out }),
            (false, false, None, None, None, Some(dir), Some(report), filter) => Some(Headless::RunCaptures { dir, report, filter }),
            (false, true, None, Some(out_dir), None, None, None, None) => Some(Headless::RenderLayouts(LayoutPreview {
                out_dir,
                viewport: viewport.unwrap_or(PixelSize::new(1024, 768)),
                scale: ui_scale,
                highlight_ids,
            })),
            _ => return Err("use --render-layouts with --out, --render-all with --out-dir, --capture with --out, or --run-captures with --report and optional --filter".into()),
        };
        if bench_scene.is_none() && bench_seconds.is_some() {
            return Err("--bench-seconds requires --bench-scene".into());
        }
        if (bench_scene.is_some() || options.stats_file.is_some())
            && !(options.unsigned || options.content.is_some())
        {
            return Err(
                "--bench-scene and --stats-file require developer mode (--unsigned or --content)".into(),
            );
        }
        if let Some(file) = bench_scene {
            if options.headless.is_some() || bench.is_some() || fly_through.is_some() || sound_log.is_some() {
                return Err("--bench-scene cannot be combined with another headless mode".into());
            }
            options.headless = Some(Headless::BenchScene {
                file,
                seconds: bench_seconds,
            });
        }
        if let Some(zone) = bench {
            if options.headless.is_some() || fly_through.is_some() || sound_log.is_some() {
                return Err("--bench cannot be combined with another headless mode".into());
            }
            let crowd = match (characters.unwrap_or(0), character) {
                (0, None) => None,
                (count, Some(asset)) if count > 0 => Some((count, asset)),
                _ => return Err("--character requires a positive --characters count and vice versa".into()),
            };
            options.headless = Some(Headless::Bench(Bench {
                zone,
                size: resolution.unwrap_or(PixelSize::new(1920, 1080)),
                frames,
                crowd,
                crowd_mode: crowd_mode.unwrap_or_default(),
            }));
        } else if resolution.is_some() || characters.is_some() || character.is_some() || crowd_mode.is_some()
        {
            return Err("--resolution, --characters, --character and --crowd require --bench".into());
        } else if let Some(zone) = sound_log {
            if options.headless.is_some() || fly_through.is_some() {
                return Err("--sound-log cannot be combined with another headless mode".into());
            }
            options.headless = Some(Headless::SoundLog {
                zone,
                frames: frames.unwrap_or(120),
                out: sound_log_out,
            });
        } else if let Some(selection) = fly_through {
            if options.headless.is_some() {
                return Err("--fly-through cannot be combined with another headless mode".into());
            }
            options.headless = Some(Headless::FlyThrough {
                selection,
                frames: frames.unwrap_or(120),
            });
        } else if frames.is_some() {
            return Err("--frames requires --fly-through, --sound-log or --bench".into());
        }
        if options.stats_file.is_some()
            && !matches!(
                options.headless,
                None | Some(Headless::BenchScene { .. } | Headless::Bench(Bench { frames: None, .. }))
            )
        {
            return Err("--stats-file requires the window, --bench-scene or a timed --bench".into());
        }
        if options.headless.is_some()
            && (options.smoke_test.is_some() || options.camera.is_some() || options.zone.is_some())
        {
            return Err("headless modes cannot be combined with --camera, --smoke-test or --zone".into());
        }
        if render_layouts && options.realm_file.is_none() {
            options.unsigned = true;
        }
        if options.content.is_some() {
            if options.store_dir.is_some()
                || options.unsigned
                || options.realm_file.is_some()
                || options.channel.is_some()
            {
                return Err(
                    "--content cannot be combined with <store-dir>, --unsigned, --realm-file or --channel"
                        .to_owned(),
                );
            }
        } else {
            if options.store_dir.is_none() {
                return Err("missing <store-dir> or --content <dir>".to_owned());
            }
            if !options.unsigned && options.realm_file.is_none() {
                return Err("either --realm-file <file> or --unsigned is required".to_owned());
            }
            if options.unsigned && options.realm_file.is_some() {
                return Err("--unsigned cannot be combined with --realm-file".to_owned());
            }
        }
    }

    Ok(options)
}

fn set_store(options: &mut Options, path: PathBuf) -> Result<(), String> {
    if options.store_dir.is_some() {
        return Err(format!("unexpected positional argument: {}", path.display()));
    }
    options.store_dir = Some(path);
    Ok(())
}

fn set_content(options: &mut Options, path: PathBuf) -> Result<(), String> {
    if options.content.is_some() {
        return Err("--content can be supplied once".to_owned());
    }
    options.content = Some(path);
    Ok(())
}

fn next_utf8(iter: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<String, String> {
    let value = iter.next().ok_or_else(|| format!("{flag} needs a value"))?;
    value
        .into_string()
        .map_err(|_| format!("{flag} value must be UTF-8"))
}

fn next_path(iter: &mut impl Iterator<Item = OsString>, flag: &str) -> Result<PathBuf, String> {
    let value = iter.next().ok_or_else(|| format!("{flag} needs a path"))?;
    if value.is_empty() {
        return Err(format!("{flag} needs a path"));
    }
    Ok(PathBuf::from(value))
}

fn parse_channel(value: &str) -> Result<Channel, String> {
    value
        .parse::<Channel>()
        .map_err(|e| format!("invalid --channel {value:?}: {e}"))
}

fn parse_zone_id(flag: &str, value: &str) -> Result<u32, String> {
    value
        .parse::<u16>()
        .ok()
        .filter(|&id| id > 0)
        .map(u32::from)
        .ok_or_else(|| format!("{flag} needs a zone ID in 1..=65535, got {value:?}"))
}

fn parse_resolution(flag: &str, value: &str) -> Result<PixelSize, String> {
    let parse = |side: &str| {
        side.parse::<u32>()
            .ok()
            .filter(|side| (1..=PixelSize::MAX_DIMENSION).contains(side))
    };
    value
        .split_once('x')
        .and_then(|(width, height)| Some(PixelSize::new(parse(width)?, parse(height)?)))
        .ok_or_else(|| {
            format!(
                "{flag} needs WIDTHxHEIGHT with dimensions in 1..={}, got {value:?}",
                PixelSize::MAX_DIMENSION
            )
        })
}

fn parse_characters(value: &str) -> Result<u16, String> {
    value
        .parse()
        .map_err(|_| format!("--characters needs a count in 0..=65535, got {value:?}"))
}

fn parse_character(value: &str) -> Result<AssetId, String> {
    value
        .parse()
        .map_err(|error| format!("invalid --character asset {value:?}: {error}"))
}

fn parse_bench_seconds(value: &str) -> Result<u32, String> {
    value
        .parse()
        .ok()
        .filter(|n| (1..=60).contains(n))
        .ok_or_else(|| format!("--bench-seconds needs 1..=60 seconds, got {value:?}"))
}

fn parse_fly_frames(value: &str) -> Result<u32, String> {
    value
        .parse::<u32>()
        .ok()
        .filter(|&frames| frames > 0)
        .ok_or_else(|| format!("--frames needs a positive frame count, got {value:?}"))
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

    #[test] // LAY-060
    fn render_layouts_uses_the_store_and_out_without_opening_a_window() {
        let parsed = parse(["--render-layouts", "store", "--out", "pngs"]).unwrap();
        assert_eq!(parsed.store_dir, Some("store".into()));
        assert_eq!(
            parsed.headless,
            Some(Headless::RenderLayouts(LayoutPreview {
                out_dir: "pngs".into(),
                viewport: PixelSize::new(1024, 768),
                scale: None,
                highlight_ids: None,
            }))
        );
        assert!(parsed.unsigned);

        let signed = parse([
            "--render-layouts=store",
            "--out",
            "pngs",
            "--realm-file",
            "realm.csrealm",
        ])
        .unwrap();
        assert!(!signed.unsigned);
        assert!(parse(["--render-layouts", "store"]).is_err());
        assert!(parse(["--render-layouts", "store", "--out", "pngs", "--sound-log", "1"]).is_err());
        for invalid in ["--viewport=0x768", "--ui-scale=1.1", "--highlight-ids="] {
            assert!(parse(["--render-layouts", "store", "--out", "pngs", invalid]).is_err());
        }
        assert!(parse(["store", "--unsigned", "--highlight-ids"]).is_err());
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parses_verified_package_arguments() {
        let parsed = parse(args(&[
            "store",
            "--channel",
            "beta",
            "--realm-file",
            "local.csrealm",
            "--camera",
            "shot.toml",
            "--smoke-test",
            "30",
            "--set",
            "log.level=debug",
        ]))
        .unwrap();

        assert_eq!(parsed.store_dir, Some(PathBuf::from("store")));
        assert_eq!(parsed.channel.as_ref().map(Channel::as_str), Some("beta"));
        assert_eq!(parsed.realm_file, Some(PathBuf::from("local.csrealm")));
        assert!(!parsed.unsigned);
        assert_eq!(parsed.camera, Some(PathBuf::from("shot.toml")));
        assert_eq!(parsed.smoke_test, Some(30));
        assert_eq!(parsed.overrides, vec![OsString::from("log.level=debug")]);
    }

    #[test]
    fn parses_unsigned_and_equals_flags() {
        let parsed = parse(args(&[
            "--unsigned",
            "--channel=dev",
            "--camera=cam.toml",
            "--smoke-test=60",
            "--config=viewer.toml",
            "--set=frame.vsync=false",
            "my-store",
        ]))
        .unwrap();

        assert_eq!(parsed.store_dir, Some(PathBuf::from("my-store")));
        assert!(parsed.unsigned);
        assert_eq!(parsed.channel.as_ref().map(Channel::as_str), Some("dev"));
        assert_eq!(parsed.camera, Some(PathBuf::from("cam.toml")));
        assert_eq!(parsed.smoke_test, Some(60));
        assert_eq!(parsed.config, Some(PathBuf::from("viewer.toml")));
        assert_eq!(parsed.overrides, vec![OsString::from("frame.vsync=false")]);
    }

    #[test]
    fn t_pkg_07_content_is_a_developer_source() {
        let parsed = parse(args(&["--content", "source", "--smoke-test", "1"])).unwrap();
        assert_eq!(parsed.content, Some(PathBuf::from("source")));
        assert!(parsed.store_dir.is_none());
        let parsed = parse(args(&["--content=source", "--render-all", "--out-dir", "shots"])).unwrap();
        assert_eq!(parsed.content, Some(PathBuf::from("source")));
        for flags in [
            &["--content", "source", "store"][..],
            &["--content", "source", "--unsigned"],
            &["--content", "source", "--channel", "dev"],
            &["--content", "source", "--realm-file", "test.csrealm"],
            &["--content", "source", "--content", "overlay"],
            &["--content"],
            &["--content="],
        ] {
            assert!(parse(args(flags)).is_err(), "{flags:?}");
        }
    }

    #[test]
    fn t_eng_16_requires_a_development_source_for_scene_and_csv() {
        assert!(parse(["store", "--realm-file", "realm", "--bench-scene", "capture.toml"]).is_err());
        assert!(parse(["store", "--realm-file", "realm", "--stats-file", "stats.csv"]).is_err());
        assert!(
            parse([
                "store",
                "--unsigned",
                "--bench-scene",
                "capture.toml",
                "--bench",
                "1"
            ])
            .is_err()
        );
        assert!(
            parse([
                "store",
                "--unsigned",
                "--bench-scene",
                "capture.toml",
                "--bench-seconds",
                "0"
            ])
            .is_err()
        );
        assert!(parse(["store", "--unsigned", "--bench-seconds", "2"]).is_err());
        let options = parse([
            "--content",
            "source",
            "--bench-scene=capture.toml",
            "--bench-seconds=2",
            "--stats-file=stats.csv",
        ])
        .unwrap();
        assert_eq!(
            options.headless,
            Some(Headless::BenchScene {
                file: "capture.toml".into(),
                seconds: Some(2)
            })
        );
        assert_eq!(options.stats_file, Some("stats.csv".into()));
    }

    #[test]
    fn ren_050_bench_fly_through_and_sound_log_modes_parse_and_exclude_each_other() {
        let bench = parse([
            "store",
            "--unsigned",
            "--bench",
            "7",
            "--resolution",
            "800x600",
            "--characters",
            "12",
            "--character",
            "characters/crowd.cschar",
            "--crowd",
            "identical",
            "--frames",
            "30",
        ])
        .unwrap();
        assert_eq!(
            bench.headless,
            Some(Headless::Bench(Bench {
                zone: 7,
                size: PixelSize::new(800, 600),
                frames: Some(30),
                crowd: Some((12, "characters/crowd.cschar".parse().unwrap())),
                crowd_mode: CrowdMode::Identical,
            }))
        );
        let bench = parse([
            "store",
            "--unsigned",
            "--bench=7",
            "--resolution=640x480",
            "--characters=3",
            "--character=characters/crowd.cschar",
            "--crowd=representative",
            "--stats-file",
            "stats.csv",
        ])
        .unwrap();
        let Some(Headless::Bench(run)) = &bench.headless else {
            panic!("{bench:?}");
        };
        assert_eq!(run.size, PixelSize::new(640, 480));
        assert_eq!(run.frames, None);
        assert_eq!(run.crowd_mode, CrowdMode::Representative);
        assert_eq!(bench.stats_file, Some("stats.csv".into()));

        let fly = parse(["store", "--unsigned", "--fly-through", "all"]).unwrap();
        assert_eq!(
            fly.headless,
            Some(Headless::FlyThrough {
                selection: FlyThrough::All,
                frames: 120
            })
        );
        let fly = parse(["store", "--unsigned", "--fly-through=9", "--frames=5"]).unwrap();
        assert_eq!(
            fly.headless,
            Some(Headless::FlyThrough {
                selection: FlyThrough::Zone(9),
                frames: 5
            })
        );
        let log = parse(["store", "--unsigned", "--sound-log", "4", "--out", "log.csv"]).unwrap();
        assert_eq!(
            log.headless,
            Some(Headless::SoundLog {
                zone: 4,
                frames: 120,
                out: Some("log.csv".into())
            })
        );
        let log = parse(["store", "--unsigned", "--sound-log=4", "--frames", "8"]).unwrap();
        assert_eq!(
            log.headless,
            Some(Headless::SoundLog {
                zone: 4,
                frames: 8,
                out: None
            })
        );

        for flags in [
            &["--bench", "0"][..],
            &["--bench=70000"],
            &["--fly-through", "none"],
            &["--sound-log=x"],
            &["--bench", "1", "--resolution", "800"],
            &["--bench", "1", "--resolution=0x600"],
            &["--bench", "1", "--characters", "-1"],
            &["--bench", "1", "--character", "Not An Id"],
            &["--bench", "1", "--crowd", "mixed"],
            &["--bench", "1", "--frames", "0"],
            &["--bench", "1", "--characters", "4"],
            &["--bench", "1", "--character", "characters/crowd.cschar"],
            &["--bench", "1", "--fly-through", "2"],
            &["--bench", "1", "--frames", "10", "--stats-file", "s.csv"],
            &["--resolution", "800x600"],
            &["--crowd=identical"],
            &["--frames", "10"],
            &["--sound-log", "1", "--fly-through", "2"],
            &["--fly-through", "2", "--render-all", "--out-dir", "shots"],
            &["--sound-log", "1", "--render-all", "--out-dir", "shots"],
            &["--fly-through", "2", "--zone", "3"],
            &["--bench-scene=", "x"],
            &["--stats-file="],
            &["--camera="],
            &["--realm-file="],
            &["--render-layouts="],
            &["--config="],
            &["--zone"],
            &["--set"],
        ] {
            let mut list = vec!["store", "--unsigned"];
            list.extend_from_slice(flags);
            assert!(parse(list).is_err(), "{flags:?}");
        }
    }

    #[test]
    fn help_succeeds_without_store_dir() {
        let parsed = parse(args(&["--help"])).unwrap();
        assert!(parsed.help);
        let parsed_short = parse(args(&["-h"])).unwrap();
        assert!(parsed_short.help);
    }

    #[test]
    fn rejects_invalid_or_conflicting_arguments() {
        assert!(parse(args(&[])).is_err());
        assert!(parse(args(&["store"])).is_err());
        assert!(parse(args(&["store", "--unsigned", "--realm-file", "a.csrealm"])).is_err());
        assert!(parse(args(&["store", "--unsigned", "--smoke-test", "0"])).is_err());
        assert!(parse(args(&["store", "--unsigned", "--smoke-test", "-1"])).is_err());
        assert!(parse(args(&["store", "--unsigned", "--smoke-test"])).is_err());
        assert!(parse(args(&["store", "--unsigned", "--channel", "BAD_CH"])).is_err());
        assert!(parse(args(&["store", "--unsigned", "--unknown"])).is_err());
        assert!(parse(args(&["store", "extra", "--unsigned"])).is_err());
    }

    #[test]
    fn normalizes_config_subcommand() {
        let raw = vec![
            OsString::from("config"),
            OsString::from("dump"),
            OsString::from("--config"),
            OsString::from("custom.toml"),
            OsString::from("--set=log.level=warn"),
        ];
        let parsed = parse_config_command(&raw).unwrap();
        assert_eq!(parsed.config, Some(PathBuf::from("custom.toml")));
        assert_eq!(
            parsed.normalized,
            vec![
                OsString::from("config"),
                OsString::from("dump"),
                OsString::from("--set"),
                OsString::from("log.level=warn"),
            ]
        );
    }
}
