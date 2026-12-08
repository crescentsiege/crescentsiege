//! Clip tables (`*.csclips`, kind `animation`, spec/specs/15-characters.md §2, CHR-012 and CHR-013):
//! named frame ranges of a timeline with their rate, blend time, loop mode and events, in strict TOML.
//!
//! ```toml
//! [[clip]]
//! name = "walk"
//! label = "Walk forward"  # optional display text (MAP-063)
//! start = 0
//! end = 24
//! rate = 30.0          # default 30
//! blend_time = 0.2     # default 0
//! loop = "wrap"        # or "pause_blend"; default "wrap"
//! events = [{ kind = "sound0", frame = 6 }, { kind = "sound1", frame = 18 }]   # default []
//! ```

use std::collections::HashSet;
use std::fmt;

use toml::{Table, Value};

use super::timeline::Timeline;

/// The clip table format version.
pub const FORMAT_VERSION: u32 = 1;
/// The asset kind (PKG-082: `*.csclips`).
pub const KIND: &str = "animation";
/// Largest clip table file, in bytes (checked before parsing).
pub const MAX_BYTES: usize = 1024 * 1024;
/// Most clips in a table.
pub const MAX_CLIPS: usize = 4096;
/// Most events in a clip.
pub const MAX_EVENTS: usize = 64;
/// Longest clip name, in bytes.
pub const MAX_NAME_BYTES: usize = 64;
/// Longest clip label, in bytes.
pub const MAX_LABEL_BYTES: usize = 128;
/// Largest frame number (`start`, `end`, event frames).
pub const MAX_FRAME: f32 = 16_777_216.0;
/// Largest `rate`, in frames per second.
pub const MAX_RATE: f32 = 100_000.0;
/// Largest `blend_time`, in seconds.
pub const MAX_BLEND_TIME: f32 = 3600.0;
/// `rate` when a clip gives none: the default timeline frame rate (CHR-010).
pub const DEFAULT_RATE: f32 = 30.0;
/// Rounding allowance in frames when reporting ranges past the timeline's last key.
pub const LENGTH_TOLERANCE: f32 = 1e-3;

/// How a clip continues past its end (CHR-012, ANI-004).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LoopMode {
    /// `wrap`: jump back to the start, keeping the overrun.
    #[default]
    Wrap,
    /// `pause_blend`: hold the end pose, then blend back to the start over `blend_time`.
    PauseBlend,
}

impl LoopMode {
    /// The TOML name.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            LoopMode::Wrap => "wrap",
            LoopMode::PauseBlend => "pause_blend",
        }
    }
}

/// An event kind (CHR-012).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EventKind {
    /// `sound0`.
    Sound0,
    /// `sound1`.
    Sound1,
    /// `hit0`.
    Hit0,
    /// `hit1`.
    Hit1,
    /// `trail_start`: the trail window opens.
    TrailStart,
    /// `trail_end`: the trail window closes.
    TrailEnd,
}

impl EventKind {
    /// Every kind.
    pub const ALL: [EventKind; 6] = [
        EventKind::Sound0,
        EventKind::Sound1,
        EventKind::Hit0,
        EventKind::Hit1,
        EventKind::TrailStart,
        EventKind::TrailEnd,
    ];

    /// The TOML name.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            EventKind::Sound0 => "sound0",
            EventKind::Sound1 => "sound1",
            EventKind::Hit0 => "hit0",
            EventKind::Hit1 => "hit1",
            EventKind::TrailStart => "trail_start",
            EventKind::TrailEnd => "trail_end",
        }
    }

    /// The kind called `name`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<EventKind> {
        EventKind::ALL.into_iter().find(|k| k.name() == name)
    }
}

/// An event at a frame of the timeline (CHR-012).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ClipEvent {
    /// The kind.
    pub kind: EventKind,
    /// The timeline frame.
    pub frame: f32,
}

/// One clip (CHR-012).
#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    /// The name, unique in the table: 1 to [`MAX_NAME_BYTES`] bytes, no control characters.
    pub name: String,
    /// Optional display text, at most [`MAX_LABEL_BYTES`] bytes without control characters (MAP-063).
    pub label: Option<String>,
    /// First frame of the clip.
    pub start: f32,
    /// Last frame of the clip; may equal `start` (a one-frame pose) or precede it (ANI-004 handles
    /// such clips).
    pub end: f32,
    /// Frames advanced per second at speed factor 1; 0: the clip never advances.
    pub rate: f32,
    /// Seconds to blend into this clip.
    pub blend_time: f32,
    /// The loop mode.
    pub loop_mode: LoopMode,
    /// The events, in table order.
    pub events: Vec<ClipEvent>,
}

impl Clip {
    /// A clip from `start` to `end` with the defaults: no label, rate [`DEFAULT_RATE`], no blend time,
    /// `wrap`, no events.
    #[must_use]
    pub fn new(name: impl Into<String>, start: f32, end: f32) -> Clip {
        Clip {
            name: name.into(),
            label: None,
            start,
            end,
            rate: DEFAULT_RATE,
            blend_time: 0.0,
            loop_mode: LoopMode::Wrap,
            events: Vec::new(),
        }
    }

    /// Whether `frame` lies in the clip: between `start` and `end` inclusive, in either order.
    #[must_use]
    pub fn contains(&self, frame: f32) -> bool {
        frame >= self.start.min(self.end) && frame <= self.start.max(self.end)
    }

    /// The events that fire on an update that moved the clip from `previous` to `current` (CHR-013):
    /// those whose frame lies in the clip with `previous < frame <= current`. Event frames outside the
    /// clip never fire; when the frame went backwards (a wrap) nothing fires.
    pub fn fired_events(&self, previous: f32, current: f32) -> impl Iterator<Item = &ClipEvent> + '_ {
        self.events
            .iter()
            .filter(move |e| self.contains(e.frame) && previous < e.frame && current >= e.frame)
    }
}

/// Why a clip table was refused.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ClipsError {
    /// Larger than [`MAX_BYTES`].
    TooLarge(usize),
    /// Not UTF-8.
    Utf8,
    /// Not valid TOML.
    Toml(String),
    /// A field is missing or has a wrong value.
    Invalid {
        /// Where, for example `clip[2].rate`.
        at: String,
        /// What is wrong.
        reason: String,
    },
}

impl ClipsError {
    fn invalid(at: impl Into<String>, reason: impl Into<String>) -> Self {
        ClipsError::Invalid {
            at: at.into(),
            reason: reason.into(),
        }
    }
}

impl fmt::Display for ClipsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClipsError::TooLarge(n) => write!(f, "clip table: {n} bytes; at most {MAX_BYTES} allowed"),
            ClipsError::Utf8 => write!(f, "clip table: not UTF-8"),
            ClipsError::Toml(e) => write!(f, "clip table: TOML: {e}"),
            ClipsError::Invalid { at, reason } => write!(f, "clip table: {at}: {reason}"),
        }
    }
}

impl std::error::Error for ClipsError {}

/// A summary of a valid clip table, from [`validate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ClipsInfo {
    /// [`FORMAT_VERSION`].
    pub format_version: u32,
    /// Clips.
    pub clips: usize,
    /// Events over all clips.
    pub events: usize,
}

/// A validated clip table.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipTable {
    clips: Vec<Clip>,
}

/// Validates a clip table for `cs-pack build` (PKG-091).
///
/// # Errors
/// The first problem found.
pub fn validate(bytes: &[u8]) -> Result<ClipsInfo, ClipsError> {
    Ok(parse(bytes)?.info())
}

/// Validates a clip table for use with a timeline. Any valid table can be used with any timeline.
/// Use [`ClipTable::check_timeline`] to report ranges past the last key.
///
/// # Errors
/// The first problem found.
pub fn validate_with_timeline(bytes: &[u8], _timeline: &Timeline) -> Result<ClipsInfo, ClipsError> {
    validate(bytes)
}

/// Parses at most [`MAX_BYTES`] of UTF-8 TOML with an optional top-level `clip` array of up to
/// [`MAX_CLIPS`] tables. Each table has the fields of CHR-012 and the MAP-063 label.
///
/// # Errors
/// The first problem found, naming the clip and field.
pub fn parse(bytes: &[u8]) -> Result<ClipTable, ClipsError> {
    if bytes.len() > MAX_BYTES {
        return Err(ClipsError::TooLarge(bytes.len()));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| ClipsError::Utf8)?;
    let doc: Table = toml::from_str(text).map_err(|e| ClipsError::Toml(e.message().to_owned()))?;
    if let Some(k) = doc.keys().find(|k| k.as_str() != "clip") {
        return Err(ClipsError::invalid(
            k.as_str(),
            "unknown top-level key; only `[[clip]]` tables are allowed",
        ));
    }
    let list = match doc.get("clip") {
        None => return ClipTable::new(Vec::new()),
        Some(Value::Array(a)) => a,
        Some(_) => {
            return Err(ClipsError::invalid(
                "clip",
                "must be an array of tables (`[[clip]]`)",
            ));
        }
    };
    if list.len() > MAX_CLIPS {
        return Err(ClipsError::invalid(
            "clip",
            format!("{} clips; at most {MAX_CLIPS} allowed", list.len()),
        ));
    }
    let mut clips = Vec::with_capacity(list.len());
    for (i, v) in list.iter().enumerate() {
        clips.push(parse_clip(&format!("clip[{i}]"), v)?);
    }
    ClipTable::new(clips)
}

const CLIP_KEYS: &[&str] = &[
    "name",
    "label",
    "start",
    "end",
    "rate",
    "blend_time",
    "loop",
    "events",
];

fn parse_clip(at: &str, v: &Value) -> Result<Clip, ClipsError> {
    let t = v
        .as_table()
        .ok_or_else(|| ClipsError::invalid(at, "must be a table"))?;
    if let Some(k) = t.keys().find(|k| !CLIP_KEYS.contains(&k.as_str())) {
        return Err(ClipsError::invalid(
            format!("{at}.{k}"),
            format!("unknown field; allowed: {}", CLIP_KEYS.join(", ")),
        ));
    }
    let name = match t.get("name") {
        None => return Err(ClipsError::invalid(format!("{at}.name"), "is required")),
        Some(Value::String(s)) => s.clone(),
        Some(_) => return Err(ClipsError::invalid(format!("{at}.name"), "must be a string")),
    };
    let label = match t.get("label") {
        None => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err(ClipsError::invalid(format!("{at}.label"), "must be a string")),
    };
    let number = |key: &str| -> Result<Option<f32>, ClipsError> {
        let fat = format!("{at}.{key}");
        match t.get(key) {
            None => Ok(None),
            Some(v) => to_f32(&fat, v).map(Some),
        }
    };
    let start = number("start")?.ok_or_else(|| ClipsError::invalid(format!("{at}.start"), "is required"))?;
    let end = number("end")?.ok_or_else(|| ClipsError::invalid(format!("{at}.end"), "is required"))?;
    let rate = number("rate")?.unwrap_or(DEFAULT_RATE);
    let blend_time = number("blend_time")?.unwrap_or(0.0);
    let loop_mode = match t.get("loop") {
        None => LoopMode::Wrap,
        Some(Value::String(s)) if s == "wrap" => LoopMode::Wrap,
        Some(Value::String(s)) if s == "pause_blend" => LoopMode::PauseBlend,
        Some(_) => {
            return Err(ClipsError::invalid(
                format!("{at}.loop"),
                "must be \"wrap\" or \"pause_blend\"",
            ));
        }
    };
    let events = match t.get("events") {
        None => Vec::new(),
        Some(Value::Array(a)) => {
            if a.len() > MAX_EVENTS {
                return Err(ClipsError::invalid(
                    format!("{at}.events"),
                    format!("{} events; at most {MAX_EVENTS} allowed", a.len()),
                ));
            }
            a.iter()
                .enumerate()
                .map(|(j, e)| parse_event(&format!("{at}.events[{j}]"), e))
                .collect::<Result<Vec<_>, _>>()?
        }
        Some(_) => {
            return Err(ClipsError::invalid(
                format!("{at}.events"),
                "must be an array of `{ kind, frame }` tables",
            ));
        }
    };
    Ok(Clip {
        name,
        label,
        start,
        end,
        rate,
        blend_time,
        loop_mode,
        events,
    })
}

fn parse_event(at: &str, v: &Value) -> Result<ClipEvent, ClipsError> {
    let t = v
        .as_table()
        .ok_or_else(|| ClipsError::invalid(at, "must be a `{ kind, frame }` table"))?;
    if let Some(k) = t.keys().find(|k| !matches!(k.as_str(), "kind" | "frame")) {
        return Err(ClipsError::invalid(
            format!("{at}.{k}"),
            "unknown field; allowed: kind, frame",
        ));
    }
    let kinds = || EventKind::ALL.map(EventKind::name).join(", ");
    let kind = match t.get("kind") {
        None => return Err(ClipsError::invalid(format!("{at}.kind"), "is required")),
        Some(Value::String(s)) => EventKind::from_name(s).ok_or_else(|| {
            ClipsError::invalid(
                format!("{at}.kind"),
                format!("unknown kind `{s}`; one of {}", kinds()),
            )
        })?,
        Some(_) => {
            return Err(ClipsError::invalid(
                format!("{at}.kind"),
                format!("must be a string, one of {}", kinds()),
            ));
        }
    };
    let frame = match t.get("frame") {
        None => return Err(ClipsError::invalid(format!("{at}.frame"), "is required")),
        Some(v) => to_f32(&format!("{at}.frame"), v)?,
    };
    Ok(ClipEvent { kind, frame })
}

fn to_f32(at: &str, v: &Value) -> Result<f32, ClipsError> {
    let x = match v {
        Value::Integer(i) => {
            if i.unsigned_abs() > 1 << 40 {
                return Err(ClipsError::invalid(at, "is out of range"));
            }
            *i as f64
        }
        Value::Float(f) => *f,
        _ => return Err(ClipsError::invalid(at, "must be a number")),
    };
    if !x.is_finite() || x.abs() > f64::from(f32::MAX) {
        return Err(ClipsError::invalid(at, "must be a finite number"));
    }
    Ok(x as f32)
}

fn check_range(at: String, v: f32, max: f32, unit: &str) -> Result<(), ClipsError> {
    if v.is_finite() && (0.0..=max).contains(&v) {
        Ok(())
    } else {
        Err(ClipsError::invalid(
            at,
            format!("must be from 0 to {max} {unit}, not {v}"),
        ))
    }
}

/// Writes `v` as a TOML number that reads back as exactly `v`.
fn number(v: f32) -> String {
    let short = format!("{v:?}");
    if short.parse::<f64>().is_ok_and(|p| p as f32 == v) {
        short
    } else {
        format!("{:?}", f64::from(v))
    }
}

impl ClipTable {
    /// A table of up to [`MAX_CLIPS`] clips, checking the same rules as [`parse`] for each clip.
    ///
    /// # Errors
    /// The first broken rule.
    pub fn new(clips: Vec<Clip>) -> Result<ClipTable, ClipsError> {
        if clips.len() > MAX_CLIPS {
            return Err(ClipsError::invalid(
                "clip",
                format!("{} clips; at most {MAX_CLIPS} allowed", clips.len()),
            ));
        }
        let mut names = HashSet::with_capacity(clips.len());
        for (i, c) in clips.iter().enumerate() {
            let at = |f: &str| format!("clip[{i}].{f}");
            if c.name.is_empty() || c.name.len() > MAX_NAME_BYTES || c.name.chars().any(char::is_control) {
                return Err(ClipsError::invalid(
                    at("name"),
                    format!("must be 1 to {MAX_NAME_BYTES} bytes without control characters"),
                ));
            }
            if !names.insert(c.name.as_str()) {
                return Err(ClipsError::invalid(
                    at("name"),
                    format!("`{}` is already the name of another clip (CHR-012)", c.name),
                ));
            }
            if c.label
                .as_deref()
                .is_some_and(|label| label.len() > MAX_LABEL_BYTES || label.chars().any(char::is_control))
            {
                return Err(ClipsError::invalid(
                    at("label"),
                    format!("must be at most {MAX_LABEL_BYTES} bytes without control characters"),
                ));
            }
            check_range(at("start"), c.start, MAX_FRAME, "frames")?;
            check_range(at("end"), c.end, MAX_FRAME, "frames")?;
            check_range(at("rate"), c.rate, MAX_RATE, "frames per second")?;
            check_range(at("blend_time"), c.blend_time, MAX_BLEND_TIME, "seconds")?;
            if c.events.len() > MAX_EVENTS {
                return Err(ClipsError::invalid(
                    at("events"),
                    format!("{} events; at most {MAX_EVENTS} allowed", c.events.len()),
                ));
            }
            for (j, e) in c.events.iter().enumerate() {
                check_range(at(&format!("events[{j}].frame")), e.frame, MAX_FRAME, "frames")?;
            }
        }
        Ok(ClipTable { clips })
    }

    /// The clips, in table order (a clip's position is its index, CHR-012).
    #[must_use]
    pub fn clips(&self) -> &[Clip] {
        &self.clips
    }

    /// The clip at position `index`.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&Clip> {
        self.clips.get(index)
    }

    /// The position of the clip called `name`.
    #[must_use]
    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.clips.iter().position(|c| c.name == name)
    }

    /// The clip called `name`.
    #[must_use]
    pub fn by_name(&self, name: &str) -> Option<&Clip> {
        self.clips.iter().find(|c| c.name == name)
    }

    /// Reports clips whose `start` or `end` exceeds `length_frames` by more than [`LENGTH_TOLERANCE`].
    /// Each entry contains the clip's index and the clip, in table order.
    #[must_use]
    pub fn check_length(&self, length_frames: f32) -> Vec<(usize, &Clip)> {
        let limit = length_frames + LENGTH_TOLERANCE;
        self.clips
            .iter()
            .enumerate()
            .filter(|(_, clip)| clip.start > limit || clip.end > limit)
            .collect()
    }

    /// [`ClipTable::check_length`] with the timeline's length.
    #[must_use]
    pub fn check_timeline(&self, timeline: &Timeline) -> Vec<(usize, &Clip)> {
        self.check_length(timeline.length_frames())
    }

    /// A summary.
    #[must_use]
    pub fn info(&self) -> ClipsInfo {
        ClipsInfo {
            format_version: FORMAT_VERSION,
            clips: self.clips.len(),
            events: self.clips.iter().map(|c| c.events.len()).sum(),
        }
    }

    /// Writes the table as TOML: `clip = []` for an empty table, or one `[[clip]]` per clip in order.
    /// Writes defaults and any present label after the name. Numbers use the shortest form that reads
    /// back exactly. The same table always gives the same text, and parsing it gives an equal table.
    #[must_use]
    pub fn to_toml(&self) -> String {
        if self.clips.is_empty() {
            return "clip = []\n".to_owned();
        }
        let mut out = String::new();
        for (i, c) in self.clips.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str("[[clip]]\n");
            out.push_str(&format!("name = {}\n", Value::String(c.name.clone())));
            if let Some(label) = &c.label {
                out.push_str(&format!("label = {}\n", Value::String(label.clone())));
            }
            out.push_str(&format!("start = {}\n", number(c.start)));
            out.push_str(&format!("end = {}\n", number(c.end)));
            out.push_str(&format!("rate = {}\n", number(c.rate)));
            out.push_str(&format!("blend_time = {}\n", number(c.blend_time)));
            out.push_str(&format!("loop = \"{}\"\n", c.loop_mode.name()));
            let events: Vec<String> = c
                .events
                .iter()
                .map(|e| format!("{{ kind = \"{}\", frame = {} }}", e.kind.name(), number(e.frame)))
                .collect();
            out.push_str(&format!("events = [{}]\n", events.join(", ")));
        }
        out
    }
}
