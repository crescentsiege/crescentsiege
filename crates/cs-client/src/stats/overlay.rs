//! The statistics overlay: levels, pages and stepping (SET-070), and its text and drawing (SET-071).
//!
//! Labels and units are fixed ASCII (an exception to STR-001). Every number is printed at a fixed width so the
//! text does not jump between reformats, and a figure without a source prints `n/a` at the same width.

use std::fmt::Write as _;

use cs_engine::frame::WorldStep;
use cs_formats::layout::Font;
use cs_profile::engine::hud::TextEffect;
use cs_ui::{
    controls::Controls,
    draw::UiDrawList,
    text::{TextDraw, TextError, TextMetrics as _},
};

use cs_render::timing::{GPU_PASS_NAMES, GpuPassTimes};

use cs_engine::assets::manager::{AssetState, Reason};

use super::{Connection, MANAGED_BUDGETS, MANAGED_KINDS, StatsSnapshot};

/// The setting that stores the level (SET-070).
pub const LEVEL_SETTING: &str = "interface.stats_overlay";

/// The setting that picks the corner (SET-071).
pub const CORNER_SETTING: &str = "interface.stats_corner";

/// The text is formatted again this often, in seconds on the frame clock: 4 times a second (SET-071).
pub const REFORMAT_INTERVAL: f64 = 0.25;

/// Distance from the window's edges at UI scale 1 (SET-071).
pub const MARGIN_PX: f32 = 4.0;

/// 12 px: points × 96 / 72 (STR-026).
const FONT_POINTS: f32 = 9.0;

/// The font role, which falls back to `ui` when the profile has no `stats` role (SET-071, STR-020).
pub const FONT_ROLE: &str = "stats";

/// The last warning and error lines the log page shows, and the bytes each is cut at (SET-070).
pub const LOG_LINES: usize = 32;
pub const LOG_LINE_BYTES: usize = 256;

/// What the overlay shows (SET-070).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Level {
    #[default]
    Off,
    Fps,
    Basic,
    Full,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Fps => "fps",
            Self::Basic => "basic",
            Self::Full => "full",
        }
    }

    /// The level a stored value shows: an unknown value is `off`, and a stored `full` reads as `basic` outside
    /// developer mode (SET-070).
    pub fn effective(stored: Option<&str>, developer: bool) -> Self {
        match stored {
            Some("fps") => Self::Fps,
            Some("basic") => Self::Basic,
            Some("full") if developer => Self::Full,
            Some("full") => Self::Basic,
            _ => Self::Off,
        }
    }

    /// The `stats_overlay` action's step: off → fps → basic (→ full in developer mode) → off (SET-070).
    pub fn next(self, developer: bool) -> Self {
        match self {
            Self::Off => Self::Fps,
            Self::Fps => Self::Basic,
            Self::Basic if developer => Self::Full,
            Self::Basic | Self::Full => Self::Off,
        }
    }
}

/// The corner the overlay is drawn in (`interface.stats_corner`, SET-071).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Corner {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    pub fn parse(stored: Option<&str>) -> Self {
        match stored {
            Some("top_right") => Self::TopRight,
            Some("bottom_left") => Self::BottomLeft,
            Some("bottom_right") => Self::BottomRight,
            _ => Self::TopLeft,
        }
    }
}

/// The pages of the `full` level: one group of ENG-121 each.
pub const PAGES: [&str; 9] = [
    "frame",
    "render",
    "memory",
    "assets",
    "tasks",
    "network",
    "entities",
    "effects, audio",
    "log",
];

/// The page of the log group.
pub const LOG_PAGE: usize = 8;

/// The overlay's state: the `full` page shown and the text, formatted again at most 4 times a second.
#[derive(Debug, Clone, Default)]
pub struct StatsOverlay {
    page: usize,
    shown: Option<(Level, usize)>,
    next_format: f64,
    lines: Vec<String>,
}

impl StatsOverlay {
    pub fn page(&self) -> usize {
        self.page
    }

    /// The `stats_page` action: the next page of `full` (SET-070).
    pub fn next_page(&mut self) {
        self.page = (self.page + 1) % PAGES.len();
    }

    /// The text last formatted.
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// Formats the text again when [`REFORMAT_INTERVAL`] has passed since the last time, or at once when the level
    /// or page changed. `log` gives the recent log lines, read only when the log page is formatted. Returns whether
    /// it formatted.
    pub fn update(
        &mut self,
        now: f64,
        level: Level,
        snapshot: &StatsSnapshot,
        log: impl FnOnce() -> Vec<String>,
    ) -> bool {
        let shown = (level, self.page);
        // A clock that went back (a new session's frame clock) also formats at once.
        let due = now >= self.next_format || now < self.next_format - REFORMAT_INTERVAL;
        if self.shown == Some(shown) && !due {
            return false;
        }
        self.shown = Some(shown);
        self.next_format = now + REFORMAT_INTERVAL;
        let log = if level == Level::Full && self.page == LOG_PAGE {
            log()
        } else {
            Vec::new()
        };
        self.lines = format(level, self.page, snapshot, &log);
        true
    }

    /// Draws the text last formatted in `corner` of a `viewport` (physical pixels) at UI `scale` (SET-071).
    pub fn draw(
        &self,
        controls: &mut Controls,
        list: &mut UiDrawList,
        viewport: [u32; 2],
        scale: f32,
        corner: Corner,
    ) -> Result<(), TextError> {
        if self.lines.is_empty() {
            return Ok(());
        }
        let font = font();
        let mut widths = Vec::with_capacity(self.lines.len());
        let mut line_height = 0.0_f32;
        for line in &self.lines {
            let measured = controls.text_metrics().measure(&font, scale, line);
            widths.push(measured.width);
            line_height = line_height.max(measured.line_height);
        }
        let margin = MARGIN_PX * scale;
        let [width, height] = viewport.map(|size| size as f32);
        let block = line_height * self.lines.len() as f32;
        let top = match corner {
            Corner::TopLeft | Corner::TopRight => margin,
            Corner::BottomLeft | Corner::BottomRight => height - margin - block,
        };
        for (index, (line, line_width)) in self.lines.iter().zip(widths).enumerate() {
            let left = match corner {
                Corner::TopLeft | Corner::BottomLeft => margin,
                Corner::TopRight | Corner::BottomRight => width - margin - line_width,
            };
            controls.draw_overlay_text(
                list,
                &font,
                scale,
                line,
                (
                    TextDraw {
                        origin: [left.round(), (top + line_height * index as f32).round()],
                        colour: 0xffff_ffff,
                        effect_offsets: Some(TextEffect::Outline.offsets()),
                        ..TextDraw::default()
                    },
                    None,
                ),
            )?;
        }
        Ok(())
    }
}

/// The overlay's font: role `stats`, 12 px, regular (SET-071).
pub fn font() -> Font {
    Font {
        role: FONT_ROLE.into(),
        size: FONT_POINTS,
        bold: false,
        italic: false,
    }
}

const NA: &str = "n/a";

/// The window state's name in the overlay and the statistics file (ENG-121).
pub(super) fn state_name(state: cs_engine::pacing::LoopState) -> &'static str {
    match state {
        cs_engine::pacing::LoopState::Focused => "focused",
        cs_engine::pacing::LoopState::Background => "background",
        cs_engine::pacing::LoopState::Hidden => "hidden",
        cs_engine::pacing::LoopState::Headless => "headless",
    }
}

/// A number right-aligned in `width` characters with `precision` decimals, or `n/a` at the same width.
fn num(value: Option<f64>, width: usize, precision: usize) -> String {
    match value.filter(|value| value.is_finite()) {
        Some(value) => format!("{value:>width$.precision$}"),
        None => format!("{NA:>width$}"),
    }
}

fn int(value: Option<u64>, width: usize) -> String {
    match value {
        Some(value) => format!("{value:>width$}"),
        None => format!("{NA:>width$}"),
    }
}

fn count(value: Option<usize>, width: usize) -> String {
    int(value.map(|value| value as u64), width)
}

fn mib(bytes: Option<u64>) -> String {
    num(bytes.map(|bytes| bytes as f64 / f64::from(1 << 20)), 8, 1)
}

fn ms(duration: Option<std::time::Duration>) -> Option<f64> {
    duration.map(|duration| duration.as_secs_f64() * 1_000.0)
}

/// REN-051's GPU time per pass, one line each in REN-030's order, as a 1 s mean. Where the device has no timestamp
/// queries the figure is absent: one line with a dash, never zeros. A pass not timed in the window shows `n/a`.
fn gpu_passes(lines: &mut Vec<String>, passes: Option<&GpuPassTimes>) {
    match passes {
        Some(passes) => {
            for (name, ms) in GPU_PASS_NAMES.iter().zip(passes) {
                lines.push(format!("GPU {name:<11} {} ms", num(*ms, 7, 3)));
            }
        }
        None => lines.push(format!("GPU passes {:>7}", "-")),
    }
}

/// The overlay's lines for `level` (and `page` of `full`) from `snapshot` (SET-070). `log` is the recent log, used
/// by the log page.
pub fn format(level: Level, page: usize, snapshot: &StatsSnapshot, log: &[String]) -> Vec<String> {
    let mut lines = Vec::new();
    let frame = &snapshot.frame;
    let fps_line = format!(
        "FPS {} {} ms",
        num((frame.short.frames > 0).then_some(frame.short.fps), 6, 1),
        num(frame.short.mean_ms, 6, 1)
    );
    match level {
        Level::Off => {}
        Level::Fps => lines.push(fps_line),
        Level::Basic => {
            lines.push(fps_line);
            basic(&mut lines, snapshot);
        }
        Level::Full => {
            let page = page % PAGES.len();
            let name = PAGES.get(page).copied().unwrap_or_default();
            lines.push(format!("{}/{} {name}", page + 1, PAGES.len()));
            full(&mut lines, page, snapshot, log);
        }
    }
    lines
}

fn basic(lines: &mut Vec<String>, snapshot: &StatsSnapshot) {
    let frame = &snapshot.frame;
    lines.push(format!(
        "10s p99 {} max {} ms",
        num(frame.long.p99_ms, 6, 1),
        num(frame.long.max_ms, 6, 1)
    ));
    let network = &snapshot.network;
    lines.push(match network.connection {
        Connection::Offline => format!("RTT {:>21}", network.connection.name()),
        _ => format!(
            "RTT {} mean {} ms",
            num(ms(network.transport.and_then(|stats| stats.rtt_last)), 6, 1),
            num(ms(network.transport.and_then(|stats| stats.rtt_mean)), 6, 1)
        ),
    });
    // Wire byte counts have no source yet (ENG-121).
    lines.push(format!("NET in {} out {} B/s", int(None, 8), int(None, 8)));
    let render = snapshot.render;
    lines.push(format!(
        "DRAW {} calls {} tris",
        count(render.map(|render| render.draw_calls), 6),
        count(render.map(|render| render.triangles), 9)
    ));
    // Process memory needs a task to read it off the frame thread (ENG-041); not measured yet.
    lines.push(format!(
        "MEM proc {} GPU {} MiB",
        mib(None),
        mib(snapshot.gauges.gpu_memory)
    ));
    lines.push(format!(
        "CHR drawn {} store {}",
        count(render.map(|render| render.characters()), 5),
        count(snapshot.entities.map(|entities| entities.store), 5)
    ));
}

fn full(lines: &mut Vec<String>, page: usize, snapshot: &StatsSnapshot, log: &[String]) {
    let frame = &snapshot.frame;
    let render = snapshot.render;
    let network = &snapshot.network;
    let transport = network.transport;
    match page {
        0 => {
            for (label, window) in [("1s ", &frame.short), ("10s", &frame.long)] {
                lines.push(format!(
                    "{label} fps {} mean {} p99 {} max {} ms",
                    num((window.frames > 0).then_some(window.fps), 6, 1),
                    num(window.mean_ms, 6, 1),
                    num(window.p99_ms, 6, 1),
                    num(window.max_ms, 6, 1)
                ));
            }
            lines.push(format!("last {} ms", num(frame.last_ms, 6, 1)));
            for row in frame.steps_ms.chunks(5).enumerate() {
                let (first, steps) = row;
                let mut text = String::from("CPU");
                for (index, step) in steps.iter().enumerate() {
                    let _ = write!(text, " F{:<2}{}", first * 5 + index + 1, num(*step, 6, 2));
                }
                lines.push(text + " ms");
            }
            // ENG-011's sub-steps of F6, three to a line.
            for steps in frame.world_ms.chunks(3).zip(WorldStep::ALL.chunks(3)) {
                let mut text = String::from("CPU");
                for (time, step) in steps.0.iter().zip(steps.1) {
                    let _ = write!(text, " {} {}", step.label(), num(*time, 6, 2));
                }
                lines.push(text + " ms");
            }
            lines.push(format!(
                "clamped {} long {} wait {} ms",
                int(Some(frame.clamped), 6),
                int(frame.long_frames, 6),
                num(frame.wait_ms, 6, 2)
            ));
            let state = frame.state.map_or(NA, state_name);
            lines.push(format!("window {state:>10}"));
        }
        1 => {
            lines.push(format!(
                "draw {} calls {} tris",
                count(render.map(|render| render.draw_calls), 6),
                count(render.map(|render| render.triangles), 9)
            ));
            let mut lod = String::from("chars");
            for level in 0..4 {
                let drawn = render.and_then(|render| render.characters_by_lod.get(level).copied());
                let _ = write!(lod, " LOD{level} {}", count(drawn, 4));
            }
            lines.push(lod);
            gpu_passes(lines, snapshot.gpu_passes.as_ref());
            lines.push(format!(
                "upload frame {} pending {} MiB",
                mib(snapshot.upload_frame),
                mib(snapshot.gauges.upload_pending)
            ));
            lines.push(format!(
                "sorted dropped {}",
                count(render.map(|render| render.sorted_dropped), 6)
            ));
        }
        2 => {
            // ENG-060, ENG-061, ENG-065: the managed kinds' budgets: charge, referenced charge, size and over-budget
            // flag. The budgets of kinds still loaded by their own caches have no source yet.
            let assets = snapshot.assets.as_ref();
            for budget in MANAGED_BUDGETS {
                let charge = assets.map(|assets| assets.charge(budget));
                lines.push(format!(
                    "{:<7} {} ref {} MiB",
                    budget.name(),
                    mib(charge.map(|charge| charge.charge)),
                    mib(charge.map(|charge| charge.referenced))
                ));
                let over = assets.map(|assets| if assets.over_budget(budget) { "yes" } else { "no" });
                lines.push(format!(
                    "  budget {} MiB over {:>3}",
                    mib(assets.map(|assets| assets.budget(budget))),
                    over.unwrap_or(NA)
                ));
            }
            lines.push(format!("other budgets {:>3}", NA));
            lines.push(format!("process {} MiB", mib(None)));
            lines.push(format!("GPU     {} MiB", mib(snapshot.gauges.gpu_memory)));
        }
        3 => {
            let textures = snapshot.gauges.textures;
            lines.push(format!(
                "textures loading {} ready {} failed {}",
                count(textures.map(|counts| counts.loading), 5),
                count(textures.map(|counts| counts.ready), 5),
                count(textures.map(|counts| counts.failed), 5)
            ));
            // ENG-051: the asset manager's entries per state, for the kinds it loads.
            let assets = snapshot.assets.as_ref();
            for kind in MANAGED_KINDS {
                let mut line = format!("{:<8}", kind.as_str());
                for state in AssetState::ALL {
                    let entries = assets.map(|assets| assets.entries(kind, state));
                    let _ = write!(line, " {} {}", state.name(), count(entries, 5));
                }
                lines.push(line);
            }
            for label in ["other kinds  ", "loads/s      ", "load time    "] {
                lines.push(format!("{label}{:>5}", NA));
            }
            // ENG-055: failures by reason.
            let total = assets.map(|assets| Reason::ALL.iter().map(|reason| assets.failures(*reason)).sum());
            lines.push(format!("failures     {}", int(total, 5)));
            for reasons in Reason::ALL.chunks(5) {
                let mut line = String::from(" ");
                for reason in reasons {
                    let failed = assets.map(|assets| assets.failures(*reason));
                    let _ = write!(line, " {} {}", reason.name(), int(failed, 5));
                }
                lines.push(line);
            }
            // ENG-064: entries released over budget.
            lines.push(format!(
                "evictions    {}",
                int(assets.map(cs_engine::assets::manager::AssetStats::evictions), 5)
            ));
            lines.push(format!("late sounds  {}", int(snapshot.late_sounds, 5)));
            // The last failed asset IDs, oldest first.
            for id in assets.map_or(&[][..], |assets| assets.failed_ids()) {
                lines.push(format!("failed {id}"));
            }
        }
        4 => {
            let tasks = snapshot.tasks;
            let mut queued = String::from("queued    ");
            for (index, class) in cs_engine::tasks::TaskClass::ALL.iter().enumerate() {
                let waiting = tasks.and_then(|tasks| tasks.queued.get(index).copied());
                let _ = write!(queued, " {} {}", class.name(), count(waiting, 6));
            }
            lines.push(queued);
            lines.push(format!("busy       {}", count(tasks.map(|tasks| tasks.busy), 6)));
            lines.push(format!(
                "waiting F3 {}",
                count(tasks.map(|tasks| tasks.results), 6)
            ));
            lines.push(format!(
                "in flight  {} MiB",
                mib(tasks.map(|tasks| tasks.inflight_bytes))
            ));
            lines.push(format!(
                "refusals   {}",
                int(tasks.map(|tasks| tasks.refusals), 6)
            ));
        }
        5 => {
            lines.push(format!("state {:>8}", network.connection.name()));
            lines.push(format!(
                "RTT {} mean {} ms",
                num(ms(transport.and_then(|stats| stats.rtt_last)), 6, 1),
                num(ms(transport.and_then(|stats| stats.rtt_mean)), 6, 1)
            ));
            lines.push(format!("bytes/s in {} out {}", int(None, 8), int(None, 8)));
            lines.push(format!(
                "msgs/s  in {} out {}",
                int(Some(network.messages_in), 8),
                int(Some(network.messages_out), 8)
            ));
            lines.push(format!("per class {:>6}", NA));
            lines.push(format!(
                "queue {} oldest {} ms",
                count(transport.map(|stats| stats.recv_depth), 6),
                num(ms(transport.and_then(|stats| stats.oldest_age)), 7, 1)
            ));
            lines.push(format!(
                "outbox {} msg {} B",
                count(Some(network.outbox), 4),
                count(transport.map(|stats| stats.send_bytes), 9)
            ));
        }
        6 => {
            let entities = snapshot.entities;
            lines.push(format!(
                "store {} drawn {}",
                count(entities.map(|entities| entities.store), 6),
                count(render.map(|render| render.characters()), 6)
            ));
            lines.push(format!(
                "unknown ids {} refused {}",
                int(entities.map(|entities| entities.unknown), 6),
                int(entities.map(|entities| entities.refused), 6)
            ));
        }
        7 => {
            let effects = snapshot.effects;
            lines.push(format!(
                "effects {} refused {}",
                count(effects.map(|effects| effects.live), 6),
                int(effects.map(|effects| effects.refused), 6)
            ));
            lines.push(format!(
                "voices  {} stolen  {}",
                count(snapshot.voices.map(|(playing, _)| playing), 6),
                int(snapshot.voices.map(|(_, stolen)| stolen), 6)
            ));
        }
        _ => {
            let counts = snapshot.log;
            lines.push(format!(
                "warnings {} errors {} dropped {}",
                int(counts.map(|counts| counts.warnings), 6),
                int(counts.map(|counts| counts.errors), 6),
                int(counts.map(|counts| counts.dropped), 6)
            ));
            lines.extend(warnings_and_errors(log));
        }
    }
}

/// The last [`LOG_LINES`] warning and error lines of `log`, each cut at [`LOG_LINE_BYTES`] on a character boundary
/// (SET-070). Log lines carry the level as their second field (SET-073).
pub fn warnings_and_errors(log: &[String]) -> Vec<String> {
    let mut lines: Vec<String> = log
        .iter()
        .rev()
        .filter(|line| matches!(line.split_whitespace().nth(1), Some("WARN" | "ERROR")))
        .take(LOG_LINES)
        .map(|line| {
            let mut end = line.len().min(LOG_LINE_BYTES);
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            line.get(..end).unwrap_or_default().to_owned()
        })
        .collect();
    lines.reverse();
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        net::NetStats,
        stats::{ClientStats, EntityFigures, Gauges, NetworkFigures, RenderFigures, Sources},
    };
    use cs_engine::clock::FrameTime;
    use std::time::Duration;

    #[test]
    fn set_070_levels_step_and_full_only_in_developer_mode() {
        let mut level = Level::Off;
        let mut seen = Vec::new();
        for _ in 0..4 {
            level = level.next(false);
            seen.push(level);
        }
        assert_eq!(seen, [Level::Fps, Level::Basic, Level::Off, Level::Fps]);
        let mut level = Level::Off;
        let mut seen = Vec::new();
        for _ in 0..4 {
            level = level.next(true);
            seen.push(level);
        }
        assert_eq!(seen, [Level::Fps, Level::Basic, Level::Full, Level::Off]);
        assert_eq!(Level::effective(Some("full"), false), Level::Basic);
        assert_eq!(Level::effective(Some("full"), true), Level::Full);
        assert_eq!(Level::effective(Some("fps"), false), Level::Fps);
        assert_eq!(Level::effective(None, true), Level::Off);
        assert_eq!(Level::effective(Some("loud"), true), Level::Off);
        for level in [Level::Off, Level::Fps, Level::Basic, Level::Full] {
            assert_eq!(Level::effective(Some(level.name()), true), level);
        }
        assert_eq!(Corner::parse(Some("bottom_right")), Corner::BottomRight);
        assert_eq!(Corner::parse(None), Corner::TopLeft);
    }

    fn snapshot(fps_step: f64, frames: u64) -> StatsSnapshot {
        let mut stats = ClientStats::default();
        for number in 0..frames {
            stats.publish(
                FrameTime {
                    number,
                    now: number as f64 * fps_step,
                    dt: fps_step as f32,
                    clamped: false,
                    fixed: true,
                },
                Sources {
                    network: NetworkFigures {
                        connection: Connection::World,
                        transport: Some(NetStats {
                            rtt_last: Some(Duration::from_millis(42)),
                            rtt_mean: Some(Duration::from_micros(40_500)),
                            ..NetStats::default()
                        }),
                        ..NetworkFigures::default()
                    },
                    entities: Some(EntityFigures {
                        store: 150,
                        unknown: 2,
                        refused: 0,
                    }),
                    voices: None,
                    ..Sources::default()
                },
            );
        }
        stats.record_render(RenderFigures {
            draw_calls: 321,
            triangles: 45_678,
            characters_by_lod: [10, 2, 0, 0],
            sorted_dropped: 0,
        });
        stats.record_gauges(Gauges {
            gpu_memory: Some(512 << 20),
            ..Gauges::default()
        });
        stats.count_uploads();
        stats.record_upload(3 << 19);
        stats.publish(
            FrameTime {
                number: frames,
                now: frames as f64 * fps_step,
                dt: fps_step as f32,
                clamped: false,
                fixed: true,
            },
            Sources {
                network: NetworkFigures {
                    connection: Connection::World,
                    transport: Some(NetStats {
                        rtt_last: Some(Duration::from_millis(42)),
                        rtt_mean: Some(Duration::from_micros(40_500)),
                        ..NetStats::default()
                    }),
                    ..NetworkFigures::default()
                },
                entities: Some(EntityFigures {
                    store: 150,
                    unknown: 2,
                    refused: 0,
                }),
                voices: None,
                ..Sources::default()
            },
        );
        stats.snapshot().clone()
    }

    #[test]
    fn set_070_each_level_shows_the_snapshots_values() {
        let snapshot = snapshot(0.125, 16);
        assert!(format(Level::Off, 0, &snapshot, &[]).is_empty());
        assert_eq!(format(Level::Fps, 0, &snapshot, &[]), ["FPS    8.0  125.0 ms"]);
        let basic = format(Level::Basic, 0, &snapshot, &[]);
        assert_eq!(
            basic,
            [
                "FPS    8.0  125.0 ms",
                "10s p99  125.0 max  125.0 ms",
                "RTT   42.0 mean   40.5 ms",
                "NET in      n/a out      n/a B/s",
                "DRAW    321 calls     45678 tris",
                "MEM proc      n/a GPU    512.0 MiB",
                "CHR drawn    12 store   150",
            ]
        );
        let mut offline = snapshot.clone();
        offline.network.connection = Connection::Offline;
        let line = &format(Level::Basic, 0, &offline, &[])[2];
        assert!(line.starts_with("RTT ") && line.ends_with(" offline"), "{line}");
        assert_eq!(line.len(), basic[2].len());
        let frame = format(Level::Full, 0, &snapshot, &[]);
        assert_eq!(frame[0], "1/9 frame");
        assert_eq!(frame[1], "1s  fps    8.0 mean  125.0 p99  125.0 max  125.0 ms");
        assert_eq!(
            frame[6..8],
            [
                "CPU F6.1    n/a F6.2    n/a F6.3    n/a ms",
                "CPU F6.4    n/a F6.5    n/a F6.6    n/a ms",
            ]
        );
        assert_eq!(
            format(Level::Full, 5, &snapshot, &[])[2..4],
            ["RTT   42.0 mean   40.5 ms", "bytes/s in      n/a out      n/a"]
        );
        assert_eq!(
            format(Level::Full, 1, &snapshot, &[])[4],
            "upload frame      1.5 pending      n/a MiB"
        );
        assert_eq!(
            format(Level::Full, 6, &snapshot, &[])[1],
            "store    150 drawn     12"
        );
        // Every page has a title line naming its group.
        for (page, name) in PAGES.iter().enumerate() {
            let lines = format(Level::Full, page, &snapshot, &[]);
            assert_eq!(lines[0], format!("{}/9 {name}", page + 1));
            assert!(lines.iter().all(|line| line.is_ascii()), "{lines:?}");
        }
    }

    /// ENG-011, ENG-121: the frame page shows the 1 s mean of each world sub-step F6.1 to F6.6, and `n/a` for one no
    /// frame of the window ran.
    #[test]
    fn eng_121_frame_page_shows_cpu_time_per_world_sub_step() {
        use cs_engine::stats::WorldStepTimes;

        let mut stats = ClientStats::default();
        let mut times = WorldStepTimes::default();
        for (step, micros) in WorldStep::ALL
            .into_iter()
            .zip([250, 500, 2_000, 1_000, 1_500, 125])
        {
            times.0[step.index()] = Some(Duration::from_micros(micros));
        }
        times.0[WorldStep::Hud.index()] = None;
        stats.record_world(&times);
        stats.publish(
            FrameTime {
                number: 0,
                now: 1.0,
                dt: 0.125,
                clamped: false,
                fixed: true,
            },
            Sources::default(),
        );
        let frame = format(Level::Full, 0, stats.snapshot(), &[]);
        assert_eq!(
            frame[6..8],
            [
                "CPU F6.1   0.25 F6.2   0.50 F6.3   2.00 ms",
                "CPU F6.4   1.00 F6.5   1.50 F6.6    n/a ms",
            ]
        );
    }

    #[test]
    fn ren_051_render_page_shows_gpu_time_per_pass_or_a_dash_where_absent() {
        let mut snapshot = snapshot(0.125, 16);
        // No timestamp queries: one line with a dash, and the rest of the page in place.
        let absent = format(Level::Full, 1, &snapshot, &[]);
        assert_eq!(absent[3], "GPU passes       -");
        assert!(absent[4].starts_with("upload frame"), "{absent:?}");
        assert!(!absent.iter().any(|line| line.contains("0.000")), "{absent:?}");

        let mut passes = [None; cs_render::timing::GPU_PASSES];
        passes[0] = Some(0.125);
        passes[8] = Some(0.0);
        passes[9] = Some(1.5);
        passes[10] = Some(12.25);
        snapshot.gpu_passes = Some(passes);
        let present = format(Level::Full, 1, &snapshot, &[]);
        assert_eq!(
            present[3..14],
            [
                "GPU sky           0.125 ms",
                "GPU terrain         n/a ms",
                "GPU shapes          n/a ms",
                "GPU characters      n/a ms",
                "GPU water           n/a ms",
                "GPU transparent     n/a ms",
                "GPU effects         n/a ms",
                "GPU weather         n/a ms",
                "GPU world UI      0.000 ms",
                "GPU screen UI     1.500 ms",
                "GPU display      12.250 ms",
            ]
        );
        assert!(present[14].starts_with("upload frame"), "{present:?}");
        // Fixed widths: a timed pass and an untimed one print the same length.
        assert!(present[3..14].iter().all(|line| line.len() == present[3].len()));
        // The basic level is unchanged by them.
        assert_eq!(
            format(Level::Basic, 0, &snapshot, &[]),
            format(
                Level::Basic,
                0,
                &StatsSnapshot {
                    gpu_passes: None,
                    ..snapshot.clone()
                },
                &[]
            )
        );
    }

    /// ENG-121, ENG-094: the network page shows the outbox size, the messages the last F8 handed over, beside the
    /// outbound queue's bytes, at a fixed width.
    #[test]
    fn eng_121_network_page_shows_the_outbox_size() {
        let mut filled = StatsSnapshot::default();
        filled.network.outbox = 12;
        let outbox = |snapshot: &StatsSnapshot| {
            format(Level::Full, 5, snapshot, &[])
                .into_iter()
                .find(|line| line.starts_with("outbox"))
                .unwrap()
        };
        assert_eq!(outbox(&filled), "outbox   12 msg       n/a B");
        assert_eq!(outbox(&StatsSnapshot::default()), "outbox    0 msg       n/a B");
    }

    /// ENG-121: the assets page shows late sounds dropped (ENG-068), the tasks page the pool's figures, the effects
    /// page live instances and refusals (FXR-122), and the log page the warning, error and dropped-line counts, each
    /// at the width of its `n/a`.
    #[test]
    fn eng_121_pages_show_late_sounds_tasks_effects_and_log_counts() {
        use crate::stats::{EffectFigures, LogCounts, TaskStats};

        let filled = StatsSnapshot {
            late_sounds: Some(3),
            tasks: Some(TaskStats {
                queued: [0, 1, 25, 300],
                busy: 2,
                results: 4,
                inflight_bytes: 3 << 20,
                refusals: 1,
            }),
            effects: Some(EffectFigures { live: 42, refused: 5 }),
            log: Some(LogCounts {
                warnings: 12,
                errors: 1,
                dropped: 0,
            }),
            ..StatsSnapshot::default()
        };
        let empty = StatsSnapshot::default();
        assert_eq!(
            format(Level::Full, 3, &filled, &[]).last().unwrap(),
            "late sounds      3"
        );
        assert_eq!(
            format(Level::Full, 4, &filled, &[])[1..],
            [
                "queued     blocking      0 high      1 normal     25 low    300",
                "busy            2",
                "waiting F3      4",
                "in flight       3.0 MiB",
                "refusals        1",
            ]
        );
        assert_eq!(
            format(Level::Full, 7, &filled, &[])[1],
            "effects     42 refused      5"
        );
        assert_eq!(
            format(Level::Full, LOG_PAGE, &filled, &[])[1],
            "warnings     12 errors      1 dropped      0"
        );
        assert_eq!(
            format(Level::Full, LOG_PAGE, &empty, &[])[1],
            "warnings    n/a errors    n/a dropped    n/a"
        );
        for page in [3, 4, 7, LOG_PAGE] {
            let lengths = |snapshot| {
                format(Level::Full, page, snapshot, &[])
                    .iter()
                    .map(String::len)
                    .collect::<Vec<_>>()
            };
            assert_eq!(lengths(&filled), lengths(&empty), "page {page}");
        }
    }

    /// ENG-121, ENG-051, ENG-055, ENG-060, ENG-064, ENG-065: the assets page shows the managed kinds' entries per
    /// state, failures by reason, evictions and the last failed IDs, oldest first; the memory page the managed
    /// budgets' charge, referenced charge, size and over-budget flag. Each figure keeps the width of its `n/a`.
    #[test]
    fn eng_121_assets_and_memory_pages_show_the_asset_managers_figures() {
        use cs_engine::{
            assets::manager::{AssetManager, Request},
            sounds::sound_reader,
            tasks::{PoolConfig, TaskClass, TaskPool},
        };

        // Two sounds that fail `missing`: no release is mounted.
        let pool = TaskPool::start(&PoolConfig::new(1, 1_024, 64).unwrap()).unwrap();
        let assets = AssetManager::new(pool.sender());
        let _held: Vec<_> = ["sound/a.flac", "sound/b.flac"]
            .into_iter()
            .map(|id| {
                let request = Request::new(
                    id.parse().unwrap(),
                    cs_pack_core::AssetKind::Sound,
                    TaskClass::High,
                );
                assets.request(request, &sound_reader())
            })
            .collect();
        let filled = StatsSnapshot {
            assets: Some(assets.stats()),
            ..StatsSnapshot::default()
        };
        let empty = StatsSnapshot::default();
        let page = format(Level::Full, 3, &filled, &[]);
        assert_eq!(
            page[2],
            "sound    queued     0 loading     0 ready     0 failed     2"
        );
        assert_eq!(
            page[3],
            "music    queued     0 loading     0 ready     0 failed     0"
        );
        assert_eq!(
            page[6], "part     queued     0 loading     0 ready     0 failed     0",
            "Q-1657: parts are managed entries"
        );
        assert_eq!(
            page[10..13],
            [
                "failures         2",
                "  missing     2 kind     0 read     0 size     0 hash     0",
                "  invalid     0 dependency     0 limit     0 queue_full     0 internal     0",
            ]
        );
        assert_eq!(
            page[page.len() - 2..],
            ["failed sound/a.flac", "failed sound/b.flac"]
        );
        let blank = format(Level::Full, 3, &empty, &[]);
        assert_eq!(
            blank[2],
            "sound    queued   n/a loading   n/a ready   n/a failed   n/a"
        );
        assert_eq!(
            blank.last().unwrap(),
            "late sounds    n/a",
            "no failed IDs without the manager"
        );
        let lengths = |lines: &[String]| lines.iter().map(String::len).collect::<Vec<_>>();
        assert_eq!(lengths(&page[..blank.len()]), lengths(&blank));

        let memory = format(Level::Full, 2, &filled, &[]);
        assert_eq!(memory[1], "sound        0.0 ref      0.0 MiB");
        assert_eq!(memory[2], "  budget    256.0 MiB over  no");
        let blank = format(Level::Full, 2, &empty, &[]);
        assert_eq!(blank[1], "sound        n/a ref      n/a MiB");
        assert_eq!(blank[2], "  budget      n/a MiB over n/a");
        assert_eq!(lengths(&memory), lengths(&blank));

        // ENG-064, ENG-065: a budget over its size, and an eviction.
        let over = StatsSnapshot {
            assets: Some(crate::stats::tests::over_budget_assets()),
            ..StatsSnapshot::default()
        };
        let memory = format(Level::Full, 2, &over, &[]);
        assert_eq!(memory[2], "  budget      0.0 MiB over yes");
        assert_eq!(lengths(&memory), lengths(&blank));
        let assets = format(Level::Full, 3, &over, &[]);
        assert!(assets.contains(&"evictions        1".to_owned()), "{assets:#?}");
        assert!(page.contains(&"evictions        0".to_owned()), "{page:#?}");
    }

    #[test]
    fn set_071_numbers_have_fixed_widths() {
        let slow = snapshot(0.125, 10);
        let fast = snapshot(0.001, 900);
        let empty = StatsSnapshot::default();
        for level in [Level::Fps, Level::Basic] {
            let lengths = |snapshot| {
                format(level, 0, snapshot, &[])
                    .iter()
                    .map(String::len)
                    .collect::<Vec<_>>()
            };
            assert_eq!(lengths(&slow), lengths(&fast), "{level:?}");
            assert_eq!(lengths(&slow), lengths(&empty), "{level:?}");
        }
        for page in 0..LOG_PAGE {
            let lengths = |snapshot| {
                format(Level::Full, page, snapshot, &[])
                    .iter()
                    .map(String::len)
                    .collect::<Vec<_>>()
            };
            assert_eq!(lengths(&slow), lengths(&fast), "page {page}");
            assert_eq!(lengths(&slow), lengths(&empty), "page {page}");
        }
    }

    #[test]
    fn set_071_text_is_formatted_again_four_times_a_second() {
        let mut overlay = StatsOverlay::default();
        let mut snapshot = StatsSnapshot::default();
        let mut reads = 0;
        assert!(overlay.update(10.0, Level::Fps, &snapshot, Vec::new));
        assert_eq!(overlay.lines(), ["FPS    n/a    n/a ms"]);
        snapshot.frame.short.frames = 1;
        snapshot.frame.short.fps = 60.0;
        snapshot.frame.short.mean_ms = Some(16.7);
        // Not yet: the text stays as it was until 0.25 s have passed.
        assert!(!overlay.update(10.2, Level::Fps, &snapshot, Vec::new));
        assert_eq!(overlay.lines(), ["FPS    n/a    n/a ms"]);
        assert!(overlay.update(10.25, Level::Fps, &snapshot, Vec::new));
        assert_eq!(overlay.lines(), ["FPS   60.0   16.7 ms"]);
        // A level change shows at once.
        assert!(overlay.update(10.3, Level::Off, &snapshot, Vec::new));
        assert!(overlay.lines().is_empty());
        // The log is read only for the log page.
        assert!(overlay.update(10.35, Level::Full, &snapshot, || {
            reads += 1;
            Vec::new()
        }));
        assert_eq!(reads, 0);
        for _ in 0..LOG_PAGE {
            overlay.next_page();
        }
        assert_eq!(overlay.page(), LOG_PAGE);
        let log = vec![
            "2026-12-07T10:00:00.000Z INFO cs_client started".to_owned(),
            format!("2026-12-07T10:00:01.000Z WARN cs_client x{}", "é".repeat(200)),
            "    continuation of the warning".to_owned(),
            "2026-12-07T10:00:02.000Z ERROR cs_client failed".to_owned(),
        ];
        assert!(overlay.update(10.36, Level::Full, &snapshot, || {
            reads += 1;
            log.clone()
        }));
        assert_eq!(reads, 1);
        let lines = overlay.lines();
        assert_eq!(lines[0], "9/9 log");
        assert_eq!(lines.len(), 4);
        assert!(lines[2].starts_with("2026-12-07T10:00:01.000Z WARN"));
        // Cut at 256 bytes on a character boundary: 41 bytes of prefix, then two-byte characters.
        assert_eq!(lines[2].len(), LOG_LINE_BYTES - 1);
        assert_eq!(lines[3], "2026-12-07T10:00:02.000Z ERROR cs_client failed");
        overlay.next_page();
        assert_eq!(overlay.page(), 0);
    }

    #[test]
    fn set_070_log_page_keeps_the_last_32_warning_and_error_lines() {
        let log: Vec<String> = (0..40)
            .map(|index| {
                format!(
                    "t {} m line {index}",
                    if index % 2 == 0 { "WARN" } else { "DEBUG" }
                )
            })
            .chain((0..30).map(|index| format!("t ERROR m error {index}")))
            .collect();
        let lines = warnings_and_errors(&log);
        assert_eq!(lines.len(), LOG_LINES);
        assert_eq!(lines[0], "t WARN m line 36");
        assert_eq!(lines[LOG_LINES - 1], "t ERROR m error 29");
    }
}
