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
//! - `recv`, `send`: the server messages and requests that touch the target, facing, attack, skills or ammunition;
//! - `flight`: each hit-tested projectile's segment this frame, with its heights above the terrain (FXR-094 step 5),
//!   so the flight can be read against a hill;
//! - `projectile`: each own projectile that met the ground or solid collision and reported no target (FXR-094 steps
//!   4 and 5, Q-2666), with the point and its height above the terrain; and each that hit a character, with the point
//!   measured from the centre of the character's box along its heading and across it (Q-2673);
//! - `aim`: each frame of each flying own projectile, the point it aimed at when it started and the skill's
//!   `projectile_aim` value that chose it (Q-2698), its segment this frame (the plain one and the one `npc_lead` times
//!   as long that monsters and NPCs meet) and its cast target as the hit test places it this frame: position, heading,
//!   scale and box (FXR-094 step 3, Q-2673).

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use cs_world::{
    effects::hit::{EffectEntity, ShotAim},
    movement::Vec3,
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

/// The height of a TER-037 ground hit above the terrain under it (the hit point is 0.1 m above the terrain).
const GROUND_HIT_LIFT: f32 = 0.1;

/// Logs a hit-tested projectile's segment from `start` to `end` this frame, with each end's height above the terrain
/// (`terrain` gives the terrain height under a point, `None` outside).
pub(crate) fn projectile_flight(start: Vec3, end: Vec3, terrain: impl Fn(Vec3) -> Option<f32>) {
    if !on() {
        return;
    }
    let above = |point: Vec3| {
        terrain(point).map_or_else(
            || "none".to_owned(),
            |height| format!("{:.2} m", point.y - height),
        )
    };
    line(
        "flight",
        format_args!(
            "{} -> {}, above the terrain {} -> {}",
            point(start),
            point(end),
            above(start),
            above(end)
        ),
    );
}

/// Logs an own projectile (the client's cast token `cast`, its index `projectile`) that stopped at `at` without a
/// target, with `terrain` the terrain height under the point. A point the terrain test gave (TER-037: 0.1 m above the
/// terrain) is named the ground; any other, solid collision.
pub(crate) fn projectile_stop(cast: u32, projectile: u8, at: Vec3, terrain: Option<f32>) {
    if !on() {
        return;
    }
    let above = terrain.map(|height| at.y - height);
    let by = if above.is_some_and(|above| (above - GROUND_HIT_LIFT).abs() <= 1e-3) {
        "the ground"
    } else {
        "solid collision"
    };
    let above = above.map_or_else(
        || "outside the terrain".to_owned(),
        |above| format!("{above:.2} m above the terrain"),
    );
    line(
        "projectile",
        format_args!(
            "cast token {cast} projectile {projectile} stopped by {by} at {}, {above}",
            point(at)
        ),
    );
}

/// Logs an own projectile's frame (FXR-094 step 3, Q-2673): the cast token and projectile index of its `cast` (when it
/// has one), the point it aimed at when it started with the `projectile_aim` value that chose it (`aim`, Q-2698), its
/// segment from `start` to `end` and the longer one to `lead_end` that monsters and NPCs meet, and its cast `target`:
/// the entity's ID and, when the hit test sees it this frame, its position, heading, scale and box (model-space corners
/// times the scale, turned by the heading about the position) with the box's centre.
pub(crate) fn projectile_aim(
    cast: Option<(u32, u8)>,
    target: Option<(u32, Option<EffectEntity>)>,
    aim: ShotAim,
    start: Vec3,
    end: Vec3,
    lead_end: Vec3,
) {
    if !on() {
        return;
    }
    let shot = cast.map_or_else(
        || "uncast projectile".to_owned(),
        |(cast, projectile)| format!("cast token {cast} projectile {projectile}"),
    );
    let target = match target {
        None => "no target entity".to_owned(),
        Some((id, None)) => format!("target {id} not among the characters tested"),
        Some((id, Some(entity))) => {
            let (min, max) = entity.scaled_box();
            format!(
                "target {id} at {} heading {:.4} scale {} box {} to {} centre {}",
                point(entity.position),
                entity.heading,
                point(entity.scale),
                point(min),
                point(max),
                point(entity.box_centre())
            )
        }
    };
    line(
        "aim",
        format_args!(
            "{shot} aimed at {} by projectile_aim {}, segment {} -> {} ({:.2} m), npc_lead -> {} ({:.2} m); {target}",
            point(aim.point),
            aim.aim.name(),
            point(start),
            point(end),
            start.distance(end),
            point(lead_end),
            start.distance(lead_end)
        ),
    );
}

/// Logs an own projectile (the client's cast token `cast`, its index `projectile`) that hit the character `target` at
/// `at`, with the point measured from the centre of the target's box as the hit test placed it (Q-2673): behind the
/// centre along the heading (negative: ahead of it), across it (the box's x axis) and above it, and how far the box
/// reaches behind its centre.
pub(crate) fn projectile_hit(cast: u32, projectile: u8, target: EffectEntity, at: Vec3) {
    if !on() {
        return;
    }
    let offset = target.box_offset(at);
    let (min, max) = target.scaled_box();
    line(
        "projectile",
        format_args!(
            "cast token {cast} projectile {projectile} hit entity {} at {}, {:.2} m behind its box centre, {:.2} m \
             across and {:.2} m above it; the box reaches {:.2} m behind the centre",
            target.id,
            point(at),
            -offset.z,
            offset.x,
            offset.y,
            (max.z - min.z) * 0.5
        ),
    );
}

fn point(point: Vec3) -> String {
    format!("({:.2}, {:.2}, {:.2})", point.x, point.y, point.z)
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

    /// FXR-094 steps 4 and 5 (Q-2666): a projectile's flight is logged with its heights above the terrain, and a stop
    /// without a target is named the ground when it lies the TER-037 lift above the terrain, else solid collision.
    #[test]
    fn fxr_094_q_2666_projectile_flights_and_stops_are_traced_against_the_terrain() {
        let lines = captured(|| {
            begin_frame(true, 2.0, 9, 0.05);
            projectile_flight(Vec3::new(0.0, 6.0, 1.0), Vec3::new(0.0, 6.5, 2.5), |point| {
                (point.z < 2.0).then_some(4.5)
            });
            projectile_stop(3, 1, Vec3::new(1.0, 12.6, 43.0), Some(12.5));
            projectile_stop(3, 2, Vec3::new(1.0, 7.0, 30.0), Some(5.0));
            projectile_stop(4, 0, Vec3::new(1.0, 7.0, 30.0), None);
        });
        assert_eq!(
            lines,
            [
                "2000 ms frame: number 9 dt 50.0 ms",
                "2000 ms flight: (0.00, 6.00, 1.00) -> (0.00, 6.50, 2.50), above the terrain 1.50 m -> none",
                "2000 ms projectile: cast token 3 projectile 1 stopped by the ground at (1.00, 12.60, 43.00), 0.10 m \
                 above the terrain",
                "2000 ms projectile: cast token 3 projectile 2 stopped by solid collision at (1.00, 7.00, 30.00), 2.00 m \
                 above the terrain",
                "2000 ms projectile: cast token 4 projectile 0 stopped by solid collision at (1.00, 7.00, 30.00), outside \
                 the terrain",
            ]
        );
    }

    /// FXR-094 step 3 (Q-2673): an own projectile's frame is logged with the point it aimed at and the `projectile_aim`
    /// value that chose it (Q-2698), its plain and `npc_lead` segments and its cast target's box as the hit test places
    /// it, and a hit with the point measured from the box's centre along the target's heading and across it.
    #[test]
    fn fxr_094_q_2673_own_projectile_aims_and_hits_are_traced_against_the_target_box() {
        use cs_world::effects::{hit::EntityKind, request::ProjectileAim};
        // Facing +x (heading a quarter turn), drawn at scale 2: the box spans 1 m along the heading, centred 1 m up.
        let monster = EffectEntity {
            id: 7,
            kind: EntityKind::Monster,
            position: Vec3::new(10.0, 0.0, 5.0),
            heading: std::f32::consts::FRAC_PI_2,
            scale: Vec3::splat(2.0),
            bounds: cs_formats::mesh::Bounds {
                min: [-0.5, 0.0, -0.25],
                max: [0.5, 1.0, 0.25],
            },
            radius: 1.0,
            height: 2.0,
        };
        let lines = captured(|| {
            begin_frame(true, 3.0, 11, 0.1);
            let (start, end, lead) = (
                Vec3::new(0.0, 1.0, 5.0),
                Vec3::new(2.5, 1.0, 5.0),
                Vec3::new(3.0, 1.0, 5.0),
            );
            let aim = |point, aim| ShotAim { point, aim };
            let middle = aim(monster.box_centre(), ProjectileAim::Middle);
            projectile_aim(Some((3, 0)), Some((7, Some(monster))), middle, start, end, lead);
            let joint = aim(Vec3::new(10.0, 1.8, 5.0), ProjectileAim::Joint);
            projectile_aim(None, Some((8, None)), joint, start, end, lead);
            let ground = aim(Vec3::new(6.0, 0.0, 5.0), ProjectileAim::Default);
            projectile_aim(Some((3, 1)), None, ground, start, end, lead);
            // 0.3 m behind the box's centre along +x and 0.1 m across it.
            projectile_hit(3, 0, monster, Vec3::new(9.7, 1.0, 4.9));
        });
        assert_eq!(
            lines,
            [
                "3000 ms frame: number 11 dt 100.0 ms",
                "3000 ms aim: cast token 3 projectile 0 aimed at (10.00, 1.00, 5.00) by projectile_aim middle, segment \
                 (0.00, 1.00, 5.00) -> (2.50, 1.00, 5.00) (2.50 m), npc_lead -> (3.00, 1.00, 5.00) (3.00 m); target 7 \
                 at (10.00, 0.00, 5.00) heading 1.5708 scale (2.00, 2.00, 2.00) box (-1.00, 0.00, -0.50) to (1.00, \
                 2.00, 0.50) centre (10.00, 1.00, 5.00)",
                "3000 ms aim: uncast projectile aimed at (10.00, 1.80, 5.00) by projectile_aim joint, segment (0.00, \
                 1.00, 5.00) -> (2.50, 1.00, 5.00) (2.50 m), npc_lead -> (3.00, 1.00, 5.00) (3.00 m); target 8 not \
                 among the characters tested",
                "3000 ms aim: cast token 3 projectile 1 aimed at (6.00, 0.00, 5.00) by projectile_aim default, segment \
                 (0.00, 1.00, 5.00) -> (2.50, 1.00, 5.00) (2.50 m), npc_lead -> (3.00, 1.00, 5.00) (3.00 m); no target \
                 entity",
                "3000 ms projectile: cast token 3 projectile 0 hit entity 7 at (9.70, 1.00, 4.90), 0.30 m behind its box \
                 centre, 0.10 m across and 0.00 m above it; the box reaches 0.50 m behind the centre",
            ]
        );
    }
}
