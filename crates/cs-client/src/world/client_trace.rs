//! A developer trace of the own player's targeting, facing, auto-attack, skill casts and ammunition, one group of lines
//! per client frame (`CS_CAPTURE_LOG=cs_client::replay_client_trace=debug`, developer mode only).
//!
//! Off by default. The log is asked once per frame, at the frame's start ([`begin_frame`]); every other call site only
//! reads a thread-local flag, so the trace costs one branch per site when it is off. Each line starts with the replay
//! step (0 outside a replay) and the frame's time in ms, so it can be read beside the replay's `replay_sync` and
//! `sequence_trace` lines.
//!
//! Lines by kind:
//! - `frame`: the frame's number and dt, every frame (it also ends the log's own filter state, see [`begin_frame`]);
//! - `player`, `target`, `attack`, `skills`, `bar`: the state at the frame's end, logged when it changed;
//! - `heading`: each change of the own heading with its cause;
//! - `facing`: each requested heading (the smooth turn the player then makes) with its origin;
//! - `nearest`: each select-nearest key press, its candidates and distances, and what it chose and why;
//! - `select`: each change of the selection and what made it;
//! - `auto`: auto-attack switching on or off, `AttackStart` and `AttackStop` going out, the sight test's holds;
//! - `skill`: each skill trigger's outcome (sent, queued, held, refused and why), each own cast's start, fire,
//!   turn and stop;
//! - `ammo`: each change of a carried ammunition count, with the own fires since the last change;
//! - `recv`, `send`: the server messages and requests that touch the target, facing, attack, skills or ammunition.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    fmt,
};

/// The log target, at debug level.
pub const CLIENT_TRACE: &str = "cs_client::replay_client_trace";

#[derive(Debug, Default)]
struct State {
    now: f64,
    step: u64,
    /// The own heading the last `heading` line left.
    heading: Option<f32>,
    /// The last value of each on-change line, by kind.
    last: BTreeMap<&'static str, String>,
    /// The ammunition items watched: those the skills seen so far consume or require.
    ammo_items: BTreeSet<u32>,
    /// Each watched item's last count.
    ammo: BTreeMap<u32, u64>,
    /// The own fires since the last ammunition change: (time in ms, skill, automatic).
    fires: Vec<(f64, u32, bool)>,
}

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Whether the trace is on for this frame. Cheap: a thread-local read.
#[inline]
pub(crate) fn on() -> bool {
    ON.get()
}

/// Starts a client frame at `now` (seconds): asks the log once whether the trace is wanted (developer mode only) and,
/// when it is, logs the `frame` line at once. That line also ends the state a per-layer filtered subscriber keeps
/// after being asked, so the next event on the thread is filtered afresh.
pub(crate) fn begin_frame(developer: bool, now: f64, number: u64, dt: f32) {
    let on = developer && tracing::enabled!(target: CLIENT_TRACE, tracing::Level::DEBUG);
    ON.set(on);
    if on {
        STATE.with_borrow_mut(|state| {
            state.now = now;
            state.step = replay_step();
        });
        line(
            "frame",
            format_args!("number {number} dt {:.1} ms", f64::from(dt) * 1000.0),
        );
    }
}

#[cfg(feature = "dev")]
fn replay_step() -> u64 {
    crate::capture::load_log::step()
}

#[cfg(not(feature = "dev"))]
fn replay_step() -> u64 {
    0
}

/// Logs one line of `kind`. Call through [`client_trace!`], which skips the formatting when the trace is off.
pub(crate) fn line(kind: &str, args: fmt::Arguments<'_>) {
    if !on() {
        return;
    }
    let (step, now) = STATE.with_borrow(|state| (state.step, state.now));
    tracing::debug!(target: CLIENT_TRACE, "step {step} at {:.0} ms {kind}: {args}", now * 1000.0);
}

/// Logs `value` as a line of `kind` when it differs from that kind's last value.
pub(crate) fn changed(kind: &'static str, value: String) {
    if !on() {
        return;
    }
    let new = STATE.with_borrow_mut(|state| {
        if state.last.get(kind) == Some(&value) {
            false
        } else {
            state.last.insert(kind, value.clone());
            true
        }
    });
    if new {
        line(kind, format_args!("{value}"));
    }
}

/// Logs a change of the own heading to `heading` (radians) with its `cause`, when it moved since the last line.
pub(crate) fn heading(heading: f32, cause: fmt::Arguments<'_>) {
    if !on() {
        return;
    }
    let from = STATE.with_borrow_mut(|state| state.heading.replace(heading));
    if from.is_none_or(|from| (from - heading).abs() > 1e-5) {
        let from = from.map_or_else(|| "none".to_owned(), |from| format!("{from:.4}"));
        line(
            "heading",
            format_args!(
                "{from} -> {heading:.4} ({:.1} deg) by {cause}",
                heading.to_degrees()
            ),
        );
    }
}

/// Adds the ammunition items a skill consumes or requires to the watched ones.
pub(crate) fn watch_ammo(items: impl IntoIterator<Item = u32>) {
    if on() {
        STATE.with_borrow_mut(|state| state.ammo_items.extend(items));
    }
}

/// The ammunition items watched so far.
pub(crate) fn ammo_items() -> Vec<u32> {
    STATE.with_borrow(|state| state.ammo_items.iter().copied().collect())
}

/// Notes an own fire of `skill` (the automatic shot's or a pressed skill's), to name it at the next ammunition change.
pub(crate) fn own_fire(skill: u32, automatic: bool) {
    if on() {
        STATE.with_borrow_mut(|state| {
            let now = state.now * 1000.0;
            if state.fires.len() >= 64 {
                state.fires.remove(0);
            }
            state.fires.push((now, skill, automatic));
        });
    }
}

/// Logs each watched item whose carried count changed from its last, with the own fires since the last change.
pub(crate) fn ammo_counts(counts: impl IntoIterator<Item = (u32, u64)>) {
    if !on() {
        return;
    }
    let (changes, fires) = STATE.with_borrow_mut(|state| {
        let changes: Vec<_> = counts
            .into_iter()
            .filter_map(|(item, count)| {
                let before = state.ammo.insert(item, count);
                (before != Some(count)).then_some((item, before, count))
            })
            .collect();
        let fires: Vec<_> = if changes.is_empty() {
            Vec::new()
        } else {
            state
                .fires
                .drain(..)
                .map(|(at, skill, automatic)| {
                    let by = if automatic { "auto-shot" } else { "skill" };
                    format!("{by} {skill} at {at:.0} ms")
                })
                .collect()
        };
        (changes, fires)
    });
    let fires = if fires.is_empty() {
        "none".to_owned()
    } else {
        fires.join(", ")
    };
    for (item, before, count) in changes {
        let before = before.map_or_else(|| "unknown".to_owned(), |before| before.to_string());
        line(
            "ammo",
            format_args!("item {item}: {before} -> {count}; own fires since the last change: {fires}"),
        );
    }
}

/// A message's variant name, from its debug form.
pub(crate) fn message_name(message: &impl fmt::Debug) -> String {
    format!("{message:?}")
        .split([' ', '(', '{'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Logs a line of `kind` when the trace is on; the arguments are formatted only then.
macro_rules! client_trace {
    ($kind:expr, $($arg:tt)*) => {
        if $crate::world::client_trace::on() {
            $crate::world::client_trace::line($kind, format_args!($($arg)*));
        }
    };
}
pub(crate) use client_trace;

#[cfg(test)]
mod tests {
    use super::*;

    /// The [`CLIENT_TRACE`] lines logged on this thread while `run` runs, each without its replay step.
    fn captured(run: impl FnOnce()) -> Vec<String> {
        struct Lines(std::sync::Mutex<Vec<String>>);
        struct Message(String);

        impl tracing::field::Visit for Message {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
                if field.name() == "message" {
                    self.0 = format!("{value:?}");
                }
            }
        }

        impl tracing::Subscriber for Lines {
            fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
                metadata.target() == CLIENT_TRACE
            }
            fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
                tracing::span::Id::from_u64(1)
            }
            fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
            fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
            fn event(&self, event: &tracing::Event<'_>) {
                let mut message = Message(String::new());
                event.record(&mut message);
                if let Ok(mut lines) = self.0.lock() {
                    lines.push(message.0);
                }
            }
            fn enter(&self, _: &tracing::span::Id) {}
            fn exit(&self, _: &tracing::span::Id) {}
        }

        let lines = std::sync::Arc::new(Lines(std::sync::Mutex::new(Vec::new())));
        tracing::subscriber::with_default(std::sync::Arc::clone(&lines), run);
        let lines = lines.0.lock().map(|lines| lines.clone()).unwrap_or_default();
        lines
            .into_iter()
            .map(|line| {
                line.split_once(" at ")
                    .map_or(line.clone(), |(_, rest)| rest.to_owned())
            })
            .collect()
    }

    /// The trace is off unless a frame found it wanted, and then logs nothing.
    #[test]
    fn the_trace_is_off_without_a_frame_that_wants_it() {
        let lines = captured(|| {
            begin_frame(false, 1.0, 1, 0.1);
            assert!(!on());
            changed("player", "x".into());
            heading(1.0, format_args!("a turn"));
            client_trace!("skill", "a cast");
        });
        assert!(lines.is_empty(), "{lines:?}");
        assert!(STATE.with_borrow(|state| state.last.is_empty() && state.heading.is_none()));
    }

    /// A wanted trace logs each frame, a heading change with its cause once, an on-change group once per value, and
    /// each ammunition change with the own fires before it; a frame that no longer wants it logs nothing.
    #[test]
    fn a_wanted_trace_logs_frames_changes_and_ammunition() {
        let lines = captured(|| {
            begin_frame(true, 1.25, 7, 0.1);
            assert!(on());
            heading(0.5, format_args!("a test turn"));
            heading(0.5, format_args!("no turn"));
            changed("player", "a".into());
            changed("player", "a".into());
            watch_ammo([9]);
            ammo_counts(ammo_items().into_iter().map(|item| (item, 10)));
            own_fire(3, true);
            ammo_counts([(9, 10)]);
            ammo_counts([(9, 9)]);
            begin_frame(false, 1.35, 8, 0.1);
            client_trace!("skill", "not logged");
        });
        assert_eq!(
            lines,
            [
                "1250 ms frame: number 7 dt 100.0 ms",
                "1250 ms heading: none -> 0.5000 (28.6 deg) by a test turn",
                "1250 ms player: a",
                "1250 ms ammo: item 9: unknown -> 10; own fires since the last change: none",
                "1250 ms ammo: item 9: 10 -> 9; own fires since the last change: auto-shot 3 at 1250 ms",
            ]
        );
    }
}
