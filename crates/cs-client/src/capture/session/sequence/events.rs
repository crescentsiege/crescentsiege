//! TST-050 (Q-2324): a played sequence's event line, as `events.toml` holds it.

use std::{fmt::Write as _, path::Path};

use cs_engine::assets::Result;
use serde::{Deserialize, Serialize};

/// One frame of the event line's clock, in seconds: events this close are one unordered group (Q-2324).
pub const FRAME: f64 = 1.0 / 30.0;

/// The kinds compared between the two clients (TST-051). `regen` and any other kind are recorded, never compared;
/// `hp_lost` is the character's own damage line (HUD-022).
pub const COMPARED: [&str; 18] = [
    "action_start",
    "action_end",
    "attack_on",
    "attack_off",
    "attack_refused",
    "cast_failed",
    "damage",
    "hp_lost",
    "marker_off",
    "marker_on",
    "miss",
    "mp_used",
    "sit_start",
    "skill_refused",
    "skill_used",
    "stand_start",
    "target_changed",
    "target_cleared",
];

/// The kinds whose `message`, their line's text, is recorded: a refusal's reason, the skill a `skill_used` names.
/// TST-051A item 4 (Q-2363) pairs them by it where the reference run gives it.
pub const WITH_MESSAGE: [&str; 3] = ["attack_refused", "skill_refused", "skill_used"];

/// One event: its time in seconds from the script's t = 0, its kind, the `[[step]]` (from 0) whose key went down at
/// most 0.15 s before it, on a swing's `action_start` which of the two swing clips plays (`a` or `b`), on a
/// refusal or a skill's use the text of its line, and on CS's `action_end` the time its blend into the next clip
/// ends (`until`, TST-051A): the far end of the span the end may be seen in. Reference files have no `until`, and
/// no `join`, `draw`, `periodic`, `projectile` or `moving_swing` (TST-051A items 7, 3, 10 and 12, TST-051).
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub t: f64,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<f64>,
    /// TST-051A item 7 (Q-2369): on CS's side, the `action_end` and `action_start` of a join, where one standing swing
    /// follows another on the frame it ends. Written only when true; reference files have none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub join: bool,
    /// TST-051A item 3 (Q-2383): on CS's side, the `action_start` of a bow's shot by a skill's key, whose draw begins
    /// nearly still for longer. Written only when true; reference files have none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub draw: bool,
    /// TST-051A item 10 (Q-2540): on CS's side, a `damage` that is a periodic tick of an effect over time, which may
    /// come up to 0.2 s before the reference's. Written only when true; reference files have none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub periodic: bool,
    /// TST-051A item 12 (Q-2554): on CS's side, a `damage`, `miss` or `mp_used` that answers a `ProjectileHit`, which
    /// may come up to two frames earlier than TST-051 allows. Written only when true; reference files have none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub projectile: bool,
    /// TST-051 (Q-2562): on CS's side, the `action_start` of a swing while moving (the `attack_moving` action), whose
    /// one clip is the same for every weapon, so a replay has no order of clips to try for it. Written only when true;
    /// reference files have none.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub moving_swing: bool,
    /// TST-051A item 9 (Q-2561): set by the comparison on a reference run as recorded, never read from a file or
    /// written to one: the number of a rest under 0.2 s, from its `action_end` to the next `action_start` or
    /// `sit_start`, on its end and on its start. "A rest that only one side shows is no difference while it lasts less
    /// than 0.2 s": where CS lacks it, such a rest needs no pair.
    #[serde(skip)]
    pub brief_rest: Option<usize>,
}

impl Event {
    pub fn new(t: f64, kind: &str) -> Self {
        Self {
            t,
            kind: kind.into(),
            step: None,
            clip: None,
            message: None,
            until: None,
            join: false,
            draw: false,
            periodic: false,
            projectile: false,
            moving_swing: false,
            brief_rest: None,
        }
    }

    pub fn with_step(mut self, step: usize) -> Self {
        self.step = Some(step);
        self
    }

    pub fn with_clip(mut self, clip: &str) -> Self {
        self.clip = Some(clip.into());
        self
    }

    pub fn with_message(mut self, message: &str) -> Self {
        self.message = Some(message.into());
        self
    }

    pub fn with_until(mut self, until: f64) -> Self {
        self.until = Some(until);
        self
    }

    /// TST-051A item 7: the event is one of a join's two.
    pub fn joined(mut self) -> Self {
        self.join = true;
        self
    }

    /// TST-051A item 3 (Q-2383): the event is the start of a bow's draw by a skill's key.
    pub fn drawn(mut self) -> Self {
        self.draw = true;
        self
    }

    /// TST-051A item 10 (Q-2540): the event is the `damage` of a periodic tick of an effect over time.
    pub fn periodic_tick(mut self) -> Self {
        self.periodic = true;
        self
    }

    /// TST-051A item 12 (Q-2554): the event is the `damage` or `miss` that answers a `ProjectileHit`.
    pub fn projectile_hit(mut self) -> Self {
        self.projectile = true;
        self
    }

    /// TST-051 (Q-2562): the event is the start of a swing while moving.
    pub fn moving(mut self) -> Self {
        self.moving_swing = true;
        self
    }

    /// Whether TST-051 compares the event's kind.
    pub fn compared(&self) -> bool {
        COMPARED.contains(&self.kind.as_str())
    }

    /// The kind the comparison matches on: `damage` and `miss` are one kind, as which comes is random (Q-2324).
    pub fn key(&self) -> &str {
        match self.kind.as_str() {
            "miss" => "damage",
            kind => kind,
        }
    }
}

/// One recorded run of the sequence.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Run {
    #[serde(default)]
    pub frames_missed: u32,
    #[serde(default)]
    pub events: Vec<Event>,
}

/// An `events.toml`: `version = 1` and its `[[run]]` tables.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventFile {
    pub version: u32,
    #[serde(default, rename = "run")]
    pub runs: Vec<Run>,
    /// The comment lines the file starts with, which say how its events were read (a per-file rule).
    #[serde(skip)]
    pub header: Vec<String>,
}

impl EventFile {
    pub fn parse(text: &str) -> Result<Self> {
        let mut file: Self = toml::from_str(text)?;
        file.header = text
            .lines()
            .map(str::trim)
            .take_while(|line| line.is_empty() || line.starts_with('#'))
            .filter_map(|line| line.strip_prefix('#'))
            .map(|line| line.trim().to_owned())
            .collect();
        if file.version != 1 {
            return Err(format!("events.toml version {} is not 1", file.version).into());
        }
        for (index, run) in file.runs.iter().enumerate() {
            for event in &run.events {
                if !event.t.is_finite() || event.t < 0.0 {
                    return Err(
                        format!("run {}: event time {} is not a time from 0", index + 1, event.t).into(),
                    );
                }
                if event.kind.trim().is_empty() {
                    return Err(format!("run {}: an event has an empty kind", index + 1).into());
                }
                if let Some(clip) = event.clip.as_deref().filter(|clip| !matches!(*clip, "a" | "b")) {
                    return Err(format!("run {}: clip {clip:?} is not \"a\" or \"b\"", index + 1).into());
                }
                // TST-051A item 7: a join is an action's end and the next one's start.
                if event.join && !matches!(event.kind.as_str(), "action_end" | "action_start") {
                    return Err(format!(
                        "run {}: join = true is taken only by an action_end or an action_start",
                        index + 1
                    )
                    .into());
                }
                // TST-051A item 3: a bow's draw is an action's start.
                if event.draw && event.kind != "action_start" {
                    return Err(
                        format!("run {}: draw = true is taken only by an action_start", index + 1).into(),
                    );
                }
                // TST-051 (Q-2562): a swing while moving is an action's start.
                if event.moving_swing && event.kind != "action_start" {
                    return Err(format!(
                        "run {}: moving_swing = true is taken only by an action_start",
                        index + 1
                    )
                    .into());
                }
                // TST-051A item 10: a periodic tick is a `damage` line.
                if event.periodic && event.kind != "damage" {
                    return Err(
                        format!("run {}: periodic = true is taken only by a damage", index + 1).into(),
                    );
                }
                // TST-051A item 12 (Q-2554): a projectile's hit is a `damage` or a `miss`, with its `mp_used`.
                if event.projectile && !matches!(event.kind.as_str(), "damage" | "miss" | "mp_used") {
                    return Err(format!(
                        "run {}: projectile = true is taken only by a damage, a miss or an mp_used",
                        index + 1
                    )
                    .into());
                }
                // TST-051A: `until` ends an `action_end`'s span, so it is that event's and not before it.
                if let Some(until) = event.until
                    && (event.kind != "action_end" || !until.is_finite() || until < event.t)
                {
                    return Err(format!(
                        "run {}: until = {until} is taken only by an action_end, at or after its t = {}",
                        index + 1,
                        event.t
                    )
                    .into());
                }
            }
        }
        Ok(file)
    }

    pub fn read(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Self::parse(&text).map_err(|error| format!("{}: {error}", path.display()).into())
    }

    /// The file in the reference files' form: one inline table per event.
    pub fn to_toml(&self) -> String {
        let mut text = format!("version = {}\n", self.version);
        for run in &self.runs {
            let _ = write!(
                text,
                "\n[[run]]\nframes_missed = {}\nevents = [\n",
                run.frames_missed
            );
            for event in &run.events {
                let _ = write!(
                    text,
                    "  {{ t = {:.3}, kind = {}",
                    event.t,
                    toml::Value::String(event.kind.clone())
                );
                if let Some(step) = event.step {
                    let _ = write!(text, ", step = {step}");
                }
                if let Some(clip) = &event.clip {
                    let _ = write!(text, ", clip = {}", toml::Value::String(clip.clone()));
                }
                if let Some(message) = &event.message {
                    let _ = write!(text, ", message = {}", toml::Value::String(message.clone()));
                }
                if let Some(until) = event.until {
                    let _ = write!(text, ", until = {until:.3}");
                }
                if event.join {
                    text.push_str(", join = true");
                }
                if event.draw {
                    text.push_str(", draw = true");
                }
                if event.periodic {
                    text.push_str(", periodic = true");
                }
                if event.projectile {
                    text.push_str(", projectile = true");
                }
                if event.moving_swing {
                    text.push_str(", moving_swing = true");
                }
                text.push_str(" },\n");
            }
            text.push_str("]\n");
        }
        text
    }
}

/// The rounding of a time written to 3 decimals, on each of two times compared.
const WRITTEN: f64 = 2.0 * 0.0005;

/// Puts `events` in the event line's order: by time, with each group of events within one frame of its first sorted
/// by kind name (`key`), as the reference files sort a frame's events (Q-2324). A group takes the rounding of times
/// written to 3 decimals, so a line read back from its file groups as it did when recorded (1/30 s apart is 0.034 s
/// there).
pub fn canonical(events: &mut [Event], key: impl Fn(&Event) -> &str) {
    events.sort_by(|a, b| a.t.total_cmp(&b.t));
    let mut rest = events;
    while let Some(first) = rest.first().map(|event| event.t) {
        let size = rest
            .iter()
            .position(|event| event.t - first > FRAME + WRITTEN + 1e-6)
            .unwrap_or(rest.len());
        let (group, tail) = rest.split_at_mut(size);
        group.sort_by(|a, b| key(a).cmp(key(b)).then(a.t.total_cmp(&b.t)));
        rest = tail;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tst_050_event_file_round_trips_in_the_reference_form() {
        let text = r#"# Actions are read from the whole figure.
#
version = 1
[[run]]
frames_missed = 0
events = [
  { t = 1.03, kind = "attack_on", step = 0 },
  { t = 1.07, kind = "action_start", step = 0, clip = "a" },
  { t = 1.5, kind = "action_end" },
  { t = 1.6, kind = "skill_refused", step = 1, message = "Not yet" },
]
"#;
        let file = EventFile::parse(text).unwrap();
        assert_eq!(file.header, ["Actions are read from the whole figure.", ""]);
        assert_eq!(
            file.runs[0].events[1],
            Event::new(1.07, "action_start").with_step(0).with_clip("a")
        );
        assert_eq!(
            file.runs[0].events[3],
            Event::new(1.6, "skill_refused")
                .with_step(1)
                .with_message("Not yet")
        );
        assert_eq!(EventFile::parse(&file.to_toml()).unwrap().runs, file.runs);
        for bad in [
            "version = 2",
            "version = 1\n[[run]]\nevents = [{ t = 1, kind = 'x', clip = 'c' }]",
            "version = 1\n[[run]]\nevents = [{ t = -1, kind = 'x' }]",
            "version = 1\n[[run]]\nevents = [{ t = 1, kind = 'x', extra = 1 }]",
        ] {
            assert!(EventFile::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn tst_051_a_frames_events_are_sorted_by_kind_name() {
        let mut events = vec![
            Event::new(1.0, "attack_on"),
            Event::new(1.02, "action_start"),
            Event::new(1.2, "miss"),
            Event::new(1.2, "attack_off"),
        ];
        canonical(&mut events, |event| event.kind.as_str());
        let kinds: Vec<_> = events.iter().map(|event| event.kind.as_str()).collect();
        assert_eq!(kinds, ["action_start", "attack_on", "attack_off", "miss"]);
    }

    /// TST-051 (Q-2324): events one frame apart are one group whether their times are exact or written to 3
    /// decimals (1.033 and 1.067), so a line read back from its file is in the order it was recorded in.
    #[test]
    fn tst_051_a_frame_s_group_takes_the_written_rounding() {
        let order = |times: [f64; 2]| {
            let mut events = vec![
                Event::new(times[0], "attack_on"),
                Event::new(times[1], "action_start"),
            ];
            canonical(&mut events, |event| event.kind.as_str());
            events.into_iter().map(|event| event.kind).collect::<Vec<_>>()
        };
        assert_eq!(
            order([1.0 + FRAME, 1.0 + 2.0 * FRAME]),
            ["action_start", "attack_on"]
        );
        assert_eq!(order([1.033, 1.067]), ["action_start", "attack_on"]);
        // Two frames apart are two groups.
        assert_eq!(order([1.033, 1.1]), ["attack_on", "action_start"]);
    }

    /// TST-051A item 7 (Q-2369): a join's two events keep `join = true` in a saved line; a reference file without the
    /// key reads as no join, and another kind refuses it.
    #[test]
    fn tst_051a_a_join_is_kept_in_the_file_and_defaults_to_none() {
        let file = EventFile {
            version: 1,
            runs: vec![Run {
                frames_missed: 0,
                events: vec![
                    Event::new(1.9, "action_end").with_until(2.05).joined(),
                    Event::new(1.9, "action_start").with_clip("b").joined(),
                ],
            }],
            header: Vec::new(),
        };
        let text = file.to_toml();
        assert!(
            text.contains("{ t = 1.900, kind = \"action_start\", clip = \"b\", join = true }"),
            "{text}"
        );
        assert_eq!(EventFile::parse(&text).unwrap().runs, file.runs);
        let plain =
            EventFile::parse("version = 1\n[[run]]\nevents = [{ t = 1, kind = 'action_end' }]").unwrap();
        assert!(!plain.runs[0].events[0].join);
        assert!(
            EventFile::parse("version = 1\n[[run]]\nevents = [{ t = 1, kind = 'damage', join = true }]")
                .is_err()
        );
        let written = EventFile {
            runs: vec![Run {
                frames_missed: 0,
                events: vec![Event::new(1.0, "action_end")],
            }],
            ..file
        };
        assert!(!written.to_toml().contains("join"));
    }

    /// TST-051 (Q-2562): a swing while moving keeps `moving_swing = true` in a saved line, for a later `--compare`; a
    /// line without it has none, and no other kind takes it.
    #[test]
    fn tst_051_q_2562_a_moving_swing_is_kept_in_the_file_and_defaults_to_none() {
        let file = EventFile {
            version: 1,
            runs: vec![Run {
                frames_missed: 0,
                events: vec![Event::new(1.2, "action_start").with_clip("a").moving()],
            }],
            header: Vec::new(),
        };
        let text = file.to_toml();
        assert!(
            text.contains("{ t = 1.200, kind = \"action_start\", clip = \"a\", moving_swing = true }"),
            "{text}"
        );
        assert_eq!(EventFile::parse(&text).unwrap().runs, file.runs);
        let plain =
            EventFile::parse("version = 1\n[[run]]\nevents = [{ t = 1, kind = 'action_start' }]").unwrap();
        assert!(!plain.runs[0].events[0].moving_swing);
        assert!(
            EventFile::parse(
                "version = 1\n[[run]]\nevents = [{ t = 1, kind = 'miss', moving_swing = true }]"
            )
            .is_err()
        );
    }

    /// TST-051A item 3 (Q-2383): a bow's draw by a skill's key keeps `draw = true` in a saved line, for a later
    /// comparison; a reference file without the key reads as none, and another kind refuses it.
    #[test]
    fn tst_051a_q_2383_a_draw_is_kept_in_the_file_and_defaults_to_none() {
        let file = EventFile {
            version: 1,
            runs: vec![Run {
                frames_missed: 0,
                events: vec![Event::new(1.2, "action_start").with_step(0).drawn()],
            }],
            header: Vec::new(),
        };
        let text = file.to_toml();
        assert!(
            text.contains("{ t = 1.200, kind = \"action_start\", step = 0, draw = true }"),
            "{text}"
        );
        assert_eq!(EventFile::parse(&text).unwrap().runs, file.runs);
        let plain =
            EventFile::parse("version = 1\n[[run]]\nevents = [{ t = 1, kind = 'action_start' }]").unwrap();
        assert!(!plain.runs[0].events[0].draw);
        assert!(
            EventFile::parse("version = 1\n[[run]]\nevents = [{ t = 1, kind = 'action_end', draw = true }]")
                .is_err()
        );
    }

    /// TST-051A item 10 (Q-2540): a periodic tick's `damage` keeps `periodic = true` in a saved line, for a later
    /// comparison; a line saved without the key (an older report, or a reference file) reads as none, and another
    /// kind, `miss` and `hp_lost` among them, refuses it.
    #[test]
    fn tst_051a_q_2540_a_periodic_tick_is_kept_in_the_file_and_defaults_to_none() {
        let file = EventFile {
            version: 1,
            runs: vec![Run {
                frames_missed: 0,
                events: vec![
                    Event::new(1.5, "damage").with_step(0),
                    Event::new(3.5, "damage").periodic_tick(),
                ],
            }],
            header: Vec::new(),
        };
        let text = file.to_toml();
        assert!(
            text.contains("{ t = 3.500, kind = \"damage\", periodic = true }"),
            "{text}"
        );
        assert!(
            text.contains("{ t = 1.500, kind = \"damage\", step = 0 },"),
            "{text}"
        );
        assert_eq!(EventFile::parse(&text).unwrap().runs, file.runs);
        let plain = EventFile::parse("version = 1\n[[run]]\nevents = [{ t = 1, kind = 'damage' }]").unwrap();
        assert!(!plain.runs[0].events[0].periodic);
        for kind in ["miss", "hp_lost", "action_start"] {
            let bad =
                format!("version = 1\n[[run]]\nevents = [{{ t = 1, kind = '{kind}', periodic = true }}]");
            assert!(EventFile::parse(&bad).is_err(), "{bad}");
        }
    }

    /// TST-051A item 12 (Q-2554): a projectile's `damage`, `miss` or `mp_used` keeps `projectile = true` in a saved
    /// line, for a later comparison; a line saved without the key reads as none, and another kind refuses it.
    #[test]
    fn tst_051a_q_2554_a_projectile_s_hit_is_kept_in_the_file_and_defaults_to_none() {
        let file = EventFile {
            version: 1,
            runs: vec![Run {
                frames_missed: 0,
                events: vec![
                    Event::new(10.6, "damage").projectile_hit(),
                    Event::new(10.7, "miss").projectile_hit(),
                    Event::new(10.7, "mp_used").projectile_hit(),
                    Event::new(11.0, "damage"),
                ],
            }],
            header: Vec::new(),
        };
        let text = file.to_toml();
        assert!(
            text.contains("{ t = 10.600, kind = \"damage\", projectile = true }"),
            "{text}"
        );
        assert!(
            text.contains("{ t = 10.700, kind = \"miss\", projectile = true }"),
            "{text}"
        );
        assert!(
            text.contains("{ t = 10.700, kind = \"mp_used\", projectile = true }"),
            "{text}"
        );
        assert!(text.contains("{ t = 11.000, kind = \"damage\" },"), "{text}");
        assert_eq!(EventFile::parse(&text).unwrap().runs, file.runs);
        let plain = EventFile::parse("version = 1\n[[run]]\nevents = [{ t = 1, kind = 'damage' }]").unwrap();
        assert!(!plain.runs[0].events[0].projectile);
        for kind in ["hp_lost", "regen", "action_start"] {
            let bad =
                format!("version = 1\n[[run]]\nevents = [{{ t = 1, kind = '{kind}', projectile = true }}]");
            assert!(EventFile::parse(&bad).is_err(), "{bad}");
        }
    }

    /// TST-051A: CS's `action_end` carries `until`, the end of its blend, which a saved file keeps for a later
    /// comparison; another kind, or an `until` before its `t`, is refused.
    #[test]
    fn tst_051a_an_action_end_keeps_its_blend_end_in_the_file() {
        let file = EventFile {
            version: 1,
            runs: vec![Run {
                frames_missed: 0,
                events: vec![Event::new(1.5, "action_end").with_until(1.7)],
            }],
            header: Vec::new(),
        };
        let text = file.to_toml();
        assert!(
            text.contains("{ t = 1.500, kind = \"action_end\", until = 1.700 }"),
            "{text}"
        );
        assert_eq!(EventFile::parse(&text).unwrap().runs, file.runs);
        for bad in [
            "version = 1\n[[run]]\nevents = [{ t = 1, kind = 'action_start', until = 1.2 }]",
            "version = 1\n[[run]]\nevents = [{ t = 1, kind = 'action_end', until = 0.9 }]",
        ] {
            assert!(EventFile::parse(bad).is_err(), "{bad}");
        }
    }
}
