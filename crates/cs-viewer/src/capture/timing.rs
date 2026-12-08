use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use cs_engine::assets::{Result, RuntimeProfile, read_kind};
use cs_engine::capture::model::{Capture, TICKS_PER_SECOND, Timing, TimingKind, tick_at};
use cs_engine::scene::character::{AnimationSource, step_capture};
use cs_formats::character::{EventKind, descriptor};
use cs_pack_core::{AssetKind, Resolver};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::scene::{Unavailable, looks, object_asset, side_file};
use super::{References, settings::Settings, sound};

const MAX_CSV_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Event {
    #[serde(rename = "sound_mark_0")]
    SoundMark0,
    #[serde(rename = "sound_mark_1")]
    SoundMark1,
    #[serde(rename = "strike_mark_0")]
    StrikeMark0,
    #[serde(rename = "strike_mark_1")]
    StrikeMark1,
    TrailStart,
    TrailEnd,
}

impl Event {
    fn marker(self) -> bool {
        !matches!(self, Self::TrailStart | Self::TrailEnd)
    }

    pub(super) fn from_runtime(kind: EventKind) -> Self {
        match kind {
            EventKind::Sound0 => Self::SoundMark0,
            EventKind::Sound1 => Self::SoundMark1,
            EventKind::Hit0 => Self::StrikeMark0,
            EventKind::Hit1 => Self::StrikeMark1,
            EventKind::TrailStart => Self::TrailStart,
            EventKind::TrailEnd => Self::TrailEnd,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Row {
    t: f64,
    event: Event,
    frame_before: f32,
    frame_after: f32,
}

#[derive(Debug, Serialize)]
pub(super) struct Comparison {
    pub expected_markers: usize,
    pub actual_markers: usize,
    pub max_time_error: f64,
    pub tolerance: f64,
    pub reason: Option<String>,
    #[serde(flatten)]
    pub rows: Rows,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(super) enum Rows {
    Animation {
        expected: Vec<Row>,
        observed: Vec<Row>,
    },
    Sound {
        expected: Vec<sound::SoundRow>,
        observed: Vec<sound::SoundEvent>,
    },
    Effect {
        expected: Vec<sound::EffectRow>,
        observed: Vec<sound::EffectEvent>,
    },
}

impl Rows {
    pub fn noun(&self) -> &'static str {
        match self {
            Self::Animation { .. } => "markers",
            Self::Sound { .. } => "sounds",
            Self::Effect { .. } => "effect triggers",
        }
    }
}

pub(super) fn run(
    capture: &Capture,
    folder: &Path,
    resolver: &Resolver,
    profile: &RuntimeProfile,
    settings: &Settings,
    references: &References<'_>,
) -> Result<Comparison> {
    let timing = capture.timing.as_ref().ok_or("missing timing table")?;
    match timing.kind() {
        Some(TimingKind::Animation) => animation(capture, folder, timing, resolver, profile),
        Some(TimingKind::Sound) => sound::character(capture, folder, timing, resolver, profile, settings),
        Some(TimingKind::EffectTrigger) => {
            sound::effect(capture, folder, timing, resolver, profile, settings, references)
        }
        None => Err(Unavailable("timing columns require an unavailable capture runtime").into()),
    }
}

fn animation(
    capture: &Capture,
    folder: &Path,
    timing: &Timing,
    resolver: &Resolver,
    profile: &RuntimeProfile,
) -> Result<Comparison> {
    let mut sources = Vec::new();
    for object in &capture.scene.objects {
        looks(object, resolver, &profile.profile)?;
        if object.trigger.is_some()
            || object.pose.is_some()
            || object.clip.is_none() && object.frame.is_none()
        {
            continue;
        }
        let (id, kind) = object_asset(resolver, &object.asset)?;
        if kind != AssetKind::Character && object.clip.is_none() {
            continue;
        }
        let descriptor = descriptor::parse(&read_kind(resolver, &id, AssetKind::Character)?)?;
        sources.push((object, AnimationSource::load(resolver, profile, &descriptor)?));
    }
    if sources.is_empty() {
        return Err("animation timing capture needs a character with a clip".into());
    }
    let mut animations = sources
        .iter()
        .map(|(object, source)| source.capture_playback(object.clip.as_ref(), object.frame, object.play))
        .collect::<Result<Vec<_>>>()?;
    let expected = read_rows(folder, timing, TimingKind::Animation, animation_time)?;
    let span = expected.last().map_or(0.0, |row| row.t) + timing.tolerance;
    let ticks = tick_at(span)?;

    let mut observed = Vec::new();
    for tick in 1..=ticks {
        let t = f64::from(tick) / f64::from(TICKS_PER_SECOND);
        for runtime in animations.iter_mut().flatten() {
            step_capture(runtime, 1.0 / TICKS_PER_SECOND as f32)?;
            let controller = *runtime.main();
            observed.extend(runtime.drain_events().map(|event| Row {
                t,
                event: Event::from_runtime(event.event.kind),
                frame_before: controller.previous_frame,
                frame_after: controller.frame,
            }));
        }
    }
    Ok(compare(expected, observed, timing.tolerance))
}

pub(super) fn read_rows<R: DeserializeOwned>(
    folder: &Path,
    timing: &Timing,
    kind: TimingKind,
    row_time: impl Fn(&R) -> Result<f64>,
) -> Result<Vec<R>> {
    let mut bytes = Vec::new();
    File::open(side_file(folder, &timing.file)?)?
        .take(MAX_CSV_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CSV_BYTES {
        return Err("timing CSV exceeds 16 MiB".into());
    }
    parse(&bytes[..], kind, row_time)
}

fn parse<R: DeserializeOwned>(
    read: impl io::Read,
    kind: TimingKind,
    row_time: impl Fn(&R) -> Result<f64>,
) -> Result<Vec<R>> {
    let mut reader = csv::Reader::from_reader(read);
    let columns = kind.columns();
    if !reader.headers()?.iter().eq(columns.iter().copied()) {
        return Err(format!("timing CSV header must be {}", columns.join(",")).into());
    }
    let mut previous = 0.0;
    let mut rows = Vec::new();
    for row in reader.deserialize() {
        let row = row?;
        let time = row_time(&row)?;
        tick_at(time)?;
        if time < previous {
            return Err("timing CSV rows must be ordered by time".into());
        }
        previous = time;
        rows.push(row);
    }
    Ok(rows)
}

fn animation_time(row: &Row) -> Result<f64> {
    if !row.frame_before.is_finite() || !row.frame_after.is_finite() || !row.event.marker() {
        return Err("animation timing CSV needs finite frames and sound/strike markers".into());
    }
    Ok(row.t)
}

fn compare(expected: Vec<Row>, observed: Vec<Row>, tolerance: f64) -> Comparison {
    let span = expected.last().map_or(0.0, |row| row.t) + tolerance;
    let actual = observed
        .iter()
        .filter(|row| row.event.marker() && row.t <= span + time_rounding(row.t, span));
    let expected_markers = expected.len();
    let actual_markers = actual.clone().count();
    let mut max_time_error: f64 = 0.0;
    let mut reason = None;
    for (index, (expected, actual)) in expected.iter().zip(actual).enumerate() {
        max_time_error = max_time_error.max((actual.t - expected.t).abs());
        if reason.is_none()
            && (actual.event != expected.event
                || (actual.t - expected.t).abs() > tolerance + time_rounding(actual.t, expected.t))
        {
            reason = Some(format!(
                "marker {} expected {:?} at {:.6}s, observed {:?} at {:.6}s",
                index + 1,
                expected.event,
                expected.t,
                actual.event,
                actual.t
            ));
        }
    }
    if reason.is_none() && actual_markers != expected_markers {
        reason = Some(format!(
            "expected {expected_markers} markers, observed {actual_markers} through {span:.6}s"
        ));
    }
    Comparison {
        expected_markers,
        actual_markers,
        max_time_error,
        tolerance,
        reason,
        rows: Rows::Animation { expected, observed },
    }
}

// Decimal CSV timestamps and rational simulation ticks round separately to f64.
pub(super) fn time_rounding(a: f64, b: f64) -> f64 {
    4.0 * f64::EPSILON * a.abs().max(b.abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(t: f64, event: Event) -> Row {
        Row {
            t,
            event,
            frame_before: 5.0,
            frame_after: 6.0,
        }
    }

    #[test]
    fn t_ani_06_csv_validation_and_tolerance_boundaries() {
        let csv = b"t,event,frame_before,frame_after\n0.1,sound_mark_0,5,6\n0.2,strike_mark_1,8,9\n";
        let expected = || parse(&csv[..], TimingKind::Animation, animation_time).unwrap();
        let matches = compare(
            expected(),
            vec![
                row(0.125, Event::SoundMark0),
                row(0.15, Event::TrailStart),
                row(0.175, Event::StrikeMark1),
                row(0.226, Event::SoundMark1),
            ],
            0.025,
        );
        assert!(matches.reason.is_none(), "{matches:?}");

        for events in [
            vec![row(0.126, Event::SoundMark0), row(0.2, Event::StrikeMark1)],
            vec![row(0.1, Event::StrikeMark1), row(0.2, Event::SoundMark0)],
            vec![row(0.1, Event::SoundMark0)],
            vec![
                row(0.1, Event::SoundMark0),
                row(0.2, Event::StrikeMark1),
                row(0.225, Event::SoundMark1),
            ],
        ] {
            assert!(compare(expected(), events, 0.025).reason.is_some());
        }
        assert!(
            compare(Vec::new(), vec![row(0.0, Event::SoundMark1)], 0.0)
                .reason
                .is_some()
        );

        for bad in [
            "event,t,frame_before,frame_after\n",
            "t,event,frame_before,frame_after\nNaN,sound_mark_0,4,5\n",
            "t,event,frame_before,frame_after\n0.1,sound0,4,5\n",
            "t,event,frame_before,frame_after\n0.1,sound_mark_0,4\n",
            "t,event,frame_before,frame_after\n0.2,sound_mark_0,4,5\n0.1,strike_mark_0,5,6\n",
        ] {
            assert!(
                parse(bad.as_bytes(), TimingKind::Animation, animation_time).is_err(),
                "{bad}"
            );
        }
    }
}
