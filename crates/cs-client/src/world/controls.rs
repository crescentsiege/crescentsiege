//! Local player commands, placement and MoveInput reporting (INP-070 to INP-098).

use std::collections::BTreeMap;

use cs_engine::{clock::FrameTime, scene::camera::Camera};
use cs_formats::table::Table;
use cs_platform::window::PixelSize;
use cs_profile::Profile;
use cs_world::{
    looks::LookDimensions,
    movement::{
        Body, CharacterContact, Command, Form, Mode, MovementSettings, MovementWorld, Mover, Outcome, Step,
        Vec2, Vec3, angle_delta, xz,
    },
};

use crate::{
    input::routing::RoutedInput,
    session::messages::{ClientMessage, EntityId, MoveMode, ServerMessage, state_bits},
};

use super::camera::{Anchor, FollowCamera};
use super::client_trace::client_trace;

/// `controls.marker_feet_time`: how long the feet marker stays (INP-083, INP-093), and a move marker after the stop
/// (INP-081, Q-2339).
fn marker_feet_time(profile: &Profile) -> f64 {
    profile.float("controls.marker_feet_time").unwrap_or(2.0)
}

/// State that persists for the character's current world session.
#[derive(Debug)]
pub struct WorldControls {
    pub mover: Mover,
    pub camera: FollowCamera,
    pub body: Body,
    settings: MovementSettings,
    entity: Option<EntityId>,
    zone: u16,
    move_speed_stat: Option<u16>,
    speed_factor: f32,
    wire_state: u32,
    status_states: u32,
    pub blinded: bool,
    pub silenced: bool,
    reports: Reports,
    previous_keys: [bool; 2],
    /// INP-093 (Q-2330): the last frame's movement was blocked, so a key still held gives its command again even
    /// while the own main cast holds the keys (SKC-057).
    blocked_step: bool,
    /// SKC-051, SKC-057 (Q-2537): when the own main cast with a cast time sent its own stop. That cast has stopped the
    /// player, so on the next frame a movement key still held is a movement command again (see `move_command`).
    cast_stop: Option<f64>,
    /// INP-093, ANI-002 (Q-2330): the moving state this frame's command set and its blocked start took back to
    /// `stopped`; the own figure starts both base actions (see `passed_moving`).
    passed_moving: Option<Mode>,
    /// INP-093 (Q-2334): when the feet marker of the blocked steps in a row goes; `None` after an unblocked frame.
    blocked_marker: Option<f64>,
    /// INP-081, INP-093 (Q-2339): the move marker shown, and the serial of the last one shown.
    marker: Option<ShownMarker>,
    marker_serial: u32,
    /// The left button was pressed in the world, a press INP-040 ignored included, and is still
    /// held (INP-082, Q-1573).
    left_hold: bool,
    /// The last left press INP-060 handled in a click-to-move view; kept across releases, `None`
    /// before the first and after a placement or correction (INP-082, Q-1573).
    last_click: Option<f64>,
    left_started: bool,
    corrected_at: Option<f64>,
    clear_target: bool,
    animation_generation: u32,
    placed_at: Option<f64>,
    pub(crate) view_loaded: bool,
    pub(crate) view_dirty: bool,
    follow_positions: BTreeMap<EntityId, Vec3>,
    follow: Option<Follow>,
    facing: Option<f32>,
    /// What asked for [`Self::facing`], for the developer client trace.
    facing_origin: &'static str,
    approach_facing: Option<f32>,
    stop_for_target: bool,
    /// REF-014 (Q-2063): a capture replay's `chase_stop`: a chase or follow of this entity ends at this horizontal
    /// distance from it, its last step cut to land there.
    #[cfg(feature = "dev")]
    chase_stop: Option<(EntityId, f32)>,
}

#[derive(Debug, Clone, Copy)]
struct Follow {
    target: EntityId,
    distance: f32,
    start: bool,
    chase: bool,
    /// INP-063 (Q-1753): a stall's step-in moves exactly the margin, so its last step is cut to the distance.
    exact: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Entry {
    pub zone: u16,
    pub position: [f32; 3],
    pub heading: f32,
    pub tick: u32,
    pub tick_rate: u16,
    pub nation: u8,
}

#[derive(Debug, Default)]
pub struct FrameResult {
    pub messages: Vec<ClientMessage>,
    pub close_move_windows: bool,
    pub close_loot: bool,
    pub cancel_auto_attack: bool,
    pub merchant_question: bool,
    pub reached_follow_target: Option<EntityId>,
    pub marker: Option<MoveMarker>,
    /// The player's movement command of this frame (INP-076 to INP-082), when one was given: SKC-057's end of the
    /// own skill action and ENT-060's own swings follow it (Q-2289).
    pub movement: Option<MovementCommand>,
    /// SKC-057 (Q-2289, Q-2330, Q-2334): the movement state changed in this frame's movement, whatever the cause: by a
    /// movement command, by a command whose start was blocked (against an obstacle a held key's command sets the
    /// moving state and its blocked step stops it again on every frame, INP-093), by the step's own stop (a blocked
    /// step, the arrival at a click-to-move destination, a stun), by following (its start, its reach) or by
    /// `toggle_run` between walking and running. A stop made before the movement (a run-up given up because a main
    /// cast with a cast time holds the lock, INP-085, Q-2337) is none of these; a run-up that goes on through an own
    /// instant cast reports its arrival.
    pub movement_changed: bool,
    /// SKC-057 (Q-2399): this frame's movement command was a press: of `move_forward`, `move_back` or `auto_run`, or a
    /// click-to-move press on the ground. Its step may be blocked (INP-093) or refused by a lock and send nothing; held
    /// keys, a steering hold and a key's release are no press.
    pub movement_press: bool,
}

/// A movement command the player gave in a frame: forward, back or click-to-move (each frame it is given), a stop
/// (a key's release, or a click-to-move press next to the player) or `auto_run`. Following is not one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovementCommand {
    /// The command was the `auto_run` toggle (INP-087).
    pub auto_run: bool,
    /// It changed the movement state: the mover's mode or its auto-run (SKC-057, ENT-060).
    pub changed: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct MoveMarker {
    pub position: Vec3,
    pub duration: Option<f64>,
}

/// The move marker on show (INP-081, INP-083, INP-093): each shown marker has its own serial, and goes at `until`;
/// `None` while the player still runs to it (Q-2339).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShownMarker {
    pub serial: u32,
    pub position: Vec3,
    pub until: Option<f64>,
}

impl FrameResult {
    fn apply(&mut self, outcome: Outcome) {
        if let Some(sitting) = outcome.posture {
            self.messages.push(ClientMessage::Posture { sitting });
        }
        self.close_move_windows |= outcome.movement_command;
        self.merchant_question |= outcome.merchant_question;
    }
}

impl WorldControls {
    pub fn new(profile: &Profile, entry: Entry, now: f64, view: Option<&str>) -> Self {
        let settings = MovementSettings::from_profile(profile);
        let position = Vec3::from_array(entry.position);
        let defaults = LookDimensions::defaults(profile);
        let mut mover = Mover::new(position, entry.heading, &settings);
        mover.place(position, entry.heading, false);
        Self {
            mover,
            camera: FollowCamera::new(profile, view),
            body: Body {
                height: defaults.height,
                radius: defaults.radius,
                nation: entry.nation,
                turns: true,
            },
            settings,
            entity: None,
            zone: entry.zone,
            move_speed_stat: None,
            speed_factor: 1.0,
            wire_state: 0,
            status_states: 0,
            blinded: false,
            silenced: false,
            reports: Reports::new(entry, now),
            previous_keys: [false; 2],
            blocked_step: false,
            cast_stop: None,
            passed_moving: None,
            blocked_marker: None,
            marker: None,
            marker_serial: 0,
            left_hold: false,
            last_click: None,
            left_started: false,
            corrected_at: None,
            clear_target: false,
            animation_generation: 0,
            placed_at: None,
            view_loaded: false,
            view_dirty: false,
            follow_positions: BTreeMap::new(),
            follow: None,
            facing: None,
            facing_origin: "",
            approach_facing: None,
            stop_for_target: false,
            #[cfg(feature = "dev")]
            chase_stop: None,
        }
    }

    pub fn set_move_speed_stat(&mut self, id: u16) {
        self.move_speed_stat = Some(id);
    }

    pub fn apply_stat(&mut self, id: u16, value: i32) {
        // SelfStats already includes status overrides and the applicable speed bonuses.
        if Some(id) == self.move_speed_stat {
            self.speed_factor = value.max(0) as f32 / 100.0;
        }
    }

    #[cfg(feature = "dev")]
    pub(crate) fn speed_factor(&self) -> f32 {
        self.speed_factor
    }

    pub fn animation(&self) -> (u32, &'static str, f32) {
        let action = if self.placed_at.is_some() {
            "idle"
        } else if self.mover.sitting {
            "sitting"
        } else {
            self.mover.mode.action()
        };
        let speed = if self.mover.mode == Mode::Stopped {
            1.0
        } else {
            self.speed_factor
        };
        (self.animation_generation, action, speed)
    }

    pub fn place(&mut self, zone: u16, position: [f32; 3], heading: f32, now: f64, zone_change: bool) {
        if !valid_placement(position, heading) {
            return;
        }
        self.zone = zone;
        self.mover.place(position.into(), heading, zone_change);
        self.trace_heading(format_args!("placement (zone change {zone_change})"));
        if zone_change {
            self.set_form(0, None);
            self.follow_positions.clear();
        }
        self.follow = None;
        self.animation_generation = self.animation_generation.wrapping_add(1);
        self.placed_at = Some(now);
        self.reports.last_time = now;
        self.corrected_at = None;
        self.left_hold = false;
        self.last_click = None;
        self.left_started = false;
        self.facing = None;
        self.approach_facing = None;
        self.stop_for_target = false;
    }

    pub(crate) fn ground_placement(
        &mut self,
        world: &(impl MovementWorld + ?Sized),
        now: f64,
        terrain_loaded: bool,
    ) -> bool {
        if !self
            .mover
            .ground_placement(world, &self.settings, self.zone, terrain_loaded)
        {
            return false;
        }
        self.reports.reset(
            self.mover.position,
            self.mover.heading,
            self.mover.mode,
            self.reports.last_time,
        );
        self.placed_at = Some(now);
        true
    }

    /// The server's tick rate (Hz) the entry gave.
    #[cfg(feature = "dev")]
    pub(crate) fn tick_rate(&self) -> u16 {
        self.reports.tick_rate
    }

    pub(crate) fn zone(&self) -> u16 {
        self.zone
    }

    pub fn teleport(&mut self, position: [f32; 3], heading: f32, now: f64) {
        if valid_placement(position, heading) {
            self.place(self.zone, position, heading, now, false);
            self.clear_target = true;
        }
    }

    /// Applies the local portion of the world stream without consuming another subsystem's inbox.
    pub fn observe(&mut self, message: &ServerMessage, now: f64) {
        match message {
            ServerMessage::EnterWorld {
                entity, character, ..
            } => {
                self.entity = Some(*entity);
                self.apply_state(character.flags);
                for stat in &character.stats {
                    self.apply_stat(stat.id, stat.value);
                }
            }
            ServerMessage::MoveCorrection {
                seq,
                position,
                heading,
            } if valid_placement(*position, *heading) && self.reports.accept_correction(*seq) => {
                self.mover.correct((*position).into(), *heading);
                self.trace_heading(format_args!("server correction (MoveCorrection seq {seq})"));
                self.follow = None;
                // INP-073 (Q-2294): the corrected heading is an immediate turn.
                self.facing = None;
                self.reports
                    .reset(self.mover.position, *heading, Mode::Stopped, now);
                self.corrected_at = Some(now);
                self.previous_keys = [false; 2];
                self.blocked_step = false;
                self.left_hold = false;
                self.last_click = None;
                self.left_started = false;
            }
            ServerMessage::EntityState { id, state, .. } if Some(*id) == self.entity => {
                self.apply_state(*state)
            }
            ServerMessage::Death { id, .. } if Some(*id) == self.entity => self.mover.locks.dead = true,
            ServerMessage::SelfStats { stats, .. } => {
                for stat in stats {
                    self.apply_stat(stat.id, stat.value);
                }
            }
            ServerMessage::Respawn {
                zone,
                position,
                heading,
                ..
            } => {
                self.mover.locks.dead = false;
                self.place(*zone, *position, *heading, now, *zone != self.zone);
            }
            _ => {}
        }
    }

    pub fn owns(&self, id: EntityId) -> bool {
        self.entity == Some(id)
    }

    pub fn set_form(&mut self, id: u32, table: Option<&Table>) {
        self.mover.form = table
            .and_then(|table| table.get(id))
            .map(Form::from_row)
            .unwrap_or_default();
    }

    /// Starts following a target supplied by the target/combat system, using its current reach.
    pub fn follow(&mut self, target: EntityId, distance: f32) {
        if distance.is_finite() && distance >= 0.0 && self.follow_positions.contains_key(&target) {
            self.mover.destination = None;
            self.mover.auto_run = false;
            self.follow = Some(Follow {
                target,
                distance,
                start: true,
                chase: false,
                exact: false,
            });
        }
    }

    /// REF-014 (Q-2063): a capture replay ends a chase or follow of `target` at `distance` metres from it, on the same
    /// line: the steps are the usual ones until the next would pass that point, and the last is cut to land on it.
    /// `None`, or a distance that is not a finite number above 0, leaves every follow its own reach.
    #[cfg(feature = "dev")]
    pub(crate) fn set_chase_stop(&mut self, stop: Option<(EntityId, f32)>) {
        self.chase_stop = stop.filter(|&(_, distance)| distance.is_finite() && distance > 0.0);
    }

    /// REF-014 (Q-2073): the target of the chase that a capture replay's `chase_stop` keeps until its stop point,
    /// whatever INP-085's conditions say (the target attackable, the `chase_after_swing` wait); INP-084's reach gives
    /// way to the stop distance in `stop_distance`. `None` without a `chase_stop`, or for a chase of another entity.
    pub(crate) fn kept_chase(&self) -> Option<EntityId> {
        #[cfg(feature = "dev")]
        if let (Some(follow), Some((target, _))) = (self.follow, self.chase_stop)
            && follow.chase
            && follow.target == target
        {
            return Some(target);
        }
        None
    }

    /// The horizontal distance at which `follow` ends, and whether its last step is cut to land there: its own reach,
    /// cut only for a stall's step-in (INP-063, Q-1753), or a capture replay's `chase_stop` for its target (REF-014,
    /// Q-2063). A step-in keeps its own distance, as it moves by exactly its margin.
    fn stop_distance(&self, follow: &Follow) -> (f32, bool) {
        #[cfg(feature = "dev")]
        if !follow.exact
            && let Some((target, distance)) = self.chase_stop
            && target == follow.target
        {
            return (distance, true);
        }
        (follow.distance, follow.exact)
    }

    pub(crate) fn refresh_follow_distance(&mut self, distance: impl FnOnce(EntityId) -> Option<f32>) {
        if let Some(follow) = &mut self.follow
            && !follow.chase
            && let Some(distance) = distance(follow.target)
        {
            follow.distance = distance;
        }
    }

    /// Chasing uses the same approach and leaves click moves and other follows in control.
    pub fn chase(&mut self, target: EntityId, distance: f32) {
        if let Some(follow) = &mut self.follow {
            if follow.chase && follow.target == target {
                follow.distance = distance;
                follow.exact = false;
            }
        } else if self.mover.destination.is_none()
            && self
                .follow_positions
                .get(&target)
                // INP-085: the chase starts on the horizontal distance (Q-1295, Q-1562).
                .is_some_and(|position| xz(*position - self.mover.position).length() > distance)
        {
            self.follow(target, distance);
            if let Some(follow) = &mut self.follow {
                follow.chase = true;
                self.facing = None;
            }
        }
    }

    /// INP-063 (Q-1753): a stalled auto-attack steps toward the target's drawn position by `margin`: a chase
    /// that stops `margin` nearer than the player is now, which a click move or another follow keeps out.
    pub(crate) fn step_in(&mut self, target: EntityId, margin: f32) {
        if let Some(position) = self.follow_positions.get(&target) {
            let distance = xz(*position - self.mover.position).length();
            self.chase(target, (distance - margin).max(0.0));
            if let Some(follow) = &mut self.follow
                && follow.chase
                && follow.target == target
            {
                follow.exact = true;
            }
        }
    }

    /// SKC-051 (Q-2537): the own main cast with a cast time stops the player (a requested one on the wire before its
    /// `SkillCast`) and stands a sitting player up. A movement key held since before the trigger is a movement command
    /// on the next frame.
    pub(crate) fn stop_for_skill(&mut self, now: f64, messages: &mut Vec<ClientMessage>) {
        self.cast_stop = Some(now);
        if self.mover.sitting {
            self.mover.sitting = false;
            messages.push(ClientMessage::Posture { sitting: false });
        }
        self.stop_with_report(now, messages);
    }

    pub(crate) fn stop_with_report(&mut self, now: f64, messages: &mut Vec<ClientMessage>) {
        self.mover.stop();
        self.follow = None;
        self.stop_for_target = false;
        self.reports.send(&self.mover, 0.0, now, messages);
    }

    /// Stops as [`Self::stop_with_report`], but reports only a stop the server has not been told of (INP-095: never
    /// two stop reports in a row): a player standing where it was last reported or placed (INP-097) sends nothing.
    /// The placed height is not reported, so a repeated stop would move the character on the server by its grounding.
    pub(crate) fn stop_once(&mut self, now: f64, messages: &mut Vec<ClientMessage>) {
        let reported = self.mover.mode == Mode::Stopped
            && self.reports.mode == Mode::Stopped
            && self.mover.position == self.reports.position;
        self.mover.stop();
        self.follow = None;
        self.stop_for_target = false;
        if !reported {
            self.reports.send(&self.mover, 0.0, now, messages);
        }
    }

    pub(crate) fn attack_locked(&self) -> bool {
        self.attack_locked_but_casting() || self.mover.locks.casting
    }

    /// The locks of [`Self::attack_locked`] other than the own main cast's.
    pub(crate) fn attack_locked_but_casting(&self) -> bool {
        let locks = self.mover.locks;
        locks.dead
            || locks.stunned
            || locks.awaiting_placement
            || locks.merchant
            || self.mover.sitting
            || self.mover.form.disables("auto_attack")
    }

    /// The target of the run-up (INP-085) under way, if any.
    pub(crate) fn chasing(&self) -> Option<EntityId> {
        self.follow
            .filter(|follow| follow.chase)
            .map(|follow| follow.target)
    }

    pub(crate) fn face(&mut self, position: Vec3) {
        self.face_from(position, "a facing request");
    }

    /// [`Self::face`], with what asked for the turn (`origin`) kept for the developer client trace.
    pub(crate) fn face_from(&mut self, position: Vec3, origin: &'static str) {
        let delta = xz(position - self.mover.position);
        if delta.length_squared() > 0.0 {
            let heading = delta.x.atan2(delta.y);
            self.facing = Some(heading);
            self.facing_origin = origin;
            client_trace!(
                "facing",
                "smooth turn requested by {origin}: toward {:.4} ({:.1} deg), point {:.2?}, from heading {:.4}",
                heading,
                heading.to_degrees(),
                position.to_array(),
                self.mover.heading
            );
        }
    }

    /// INP-073 (Q-2294): an immediate turn, a skill's turn to its target included, sets the heading and drops the
    /// requested one, so no earlier smooth turn resumes after it.
    pub(crate) fn turn_now(&mut self, heading: f32) {
        self.mover.heading = heading;
        self.trace_heading(format_args!("an immediate turn (turn_now)"));
        if let Some(dropped) = self.facing.take() {
            client_trace!(
                "facing",
                "the request by {} toward {dropped:.4} is dropped by an immediate turn",
                self.facing_origin
            );
        }
    }

    pub(crate) fn face_for_approach(&mut self, position: Vec3) {
        let delta = xz(position - self.mover.position);
        if delta.length_squared() > 0.0 {
            self.facing = None;
            let heading = delta.x.atan2(delta.y);
            self.approach_facing = Some(heading);
            client_trace!(
                "facing",
                "approach turn (INP-063) toward {heading:.4} ({:.1} deg), point {:.2?}",
                heading.to_degrees(),
                position.to_array()
            );
        }
    }

    /// The developer client trace: the own heading now, with what last changed it (`cause`).
    fn trace_heading(&self, cause: std::fmt::Arguments<'_>) {
        if crate::world::client_trace::on() {
            crate::world::client_trace::heading(self.mover.heading, cause);
        }
    }

    /// The developer client trace: the requested smooth turn and what asked for it, and the approach turn.
    pub(crate) fn trace_facing(&self) -> String {
        format!(
            "request {:?} by {:?}, approach {:?}, follow {:?}",
            self.facing.map(|heading| (heading * 10_000.0).round() / 10_000.0),
            self.facing.map(|_| self.facing_origin),
            self.approach_facing,
            self.follow
                .map(|follow| (follow.target, follow.chase, follow.distance))
        )
    }

    /// A left press in a click-to-move view that INP-060 handled without reaching `click` (a
    /// character or a corpse), or that INP-040 ignored only because movement is locked: it times
    /// the hold's steering (INP-082, Q-1577).
    pub(crate) fn consume_click(&mut self, now: f64) {
        self.left_hold = true;
        self.last_click = Some(now);
        self.left_started = false;
    }

    /// Any left press in the world, one INP-040 ignored included, begins a hold; a press INP-060
    /// handles, or one ignored only under a movement lock, times its steering (`consume_click`,
    /// `click`; INP-082, Q-1573, Q-1577).
    pub(crate) fn arm_left_hold(&mut self) {
        self.left_hold = true;
        self.left_started = false;
    }

    pub(crate) fn stop_for_target(&mut self) {
        self.mover.stop();
        self.follow = None;
        self.stop_for_target = true;
    }

    pub(crate) fn stop_click_move(&mut self) {
        self.stop_click_move_except_inner(None);
    }

    pub(crate) fn stop_click_move_except(&mut self, target: EntityId) {
        self.stop_click_move_except_inner(Some(target));
    }

    fn stop_click_move_except_inner(&mut self, keep: Option<EntityId>) {
        if self.mover.destination.is_some() || self.follow.is_some_and(|f| Some(f.target) != keep) {
            self.stop_for_target();
        }
    }

    pub(crate) fn stop_chase(&mut self) {
        self.stop_chase_except(None);
    }

    pub(crate) fn stop_chase_except(&mut self, keep: Option<EntityId>) {
        if self
            .follow
            .is_some_and(|follow| follow.chase && Some(follow.target) != keep)
        {
            self.stop_for_target();
        }
    }

    pub fn set_entity_contacts(
        &mut self,
        contacts: impl Iterator<Item = (EntityId, CharacterContact<'static>)>,
    ) {
        self.set_follow_positions(
            contacts.filter_map(|(id, contact)| contact.alive.then_some((id, contact.position))),
        );
    }

    pub(crate) fn set_follow_positions(&mut self, positions: impl Iterator<Item = (EntityId, Vec3)>) {
        self.follow_positions.clear();
        self.follow_positions.extend(positions);
    }

    pub(crate) fn set_status_states(&mut self, states: u32, blinded: bool) {
        self.status_states = states;
        self.blinded = blinded;
        self.apply_locks();
    }

    fn apply_state(&mut self, state: u32) {
        self.wire_state = state;
        self.mover.locks.dead = state & state_bits::DEAD != 0;
        self.mover.sitting = state & state_bits::SITTING != 0;
        self.apply_locks();
    }

    fn apply_locks(&mut self) {
        let state = self.wire_state | self.status_states;
        self.silenced = state & state_bits::SILENCED != 0;
        self.mover.locks.stunned = state & state_bits::STUNNED != 0;
        self.mover.locks.rooted = state & state_bits::ROOTED != 0;
    }

    pub fn build_camera(
        &self,
        world: &impl MovementWorld,
        profile: &Profile,
        sitting_root_y: Option<f32>,
        camera: &mut Camera,
    ) {
        self.build_camera_view(profile, sitting_root_y, camera);
        self.camera.constrain(world, camera);
    }

    pub(crate) fn build_camera_view(
        &self,
        profile: &Profile,
        sitting_root_y: Option<f32>,
        camera: &mut Camera,
    ) {
        self.camera.build_view(
            profile,
            Anchor {
                position: self.mover.position,
                heading: self.mover.heading,
                height: self.body.height,
                sitting_root_y: sitting_root_y.filter(|_| self.mover.sitting),
            },
            camera,
        );
    }

    pub fn step(
        &mut self,
        world: &impl MovementWorld,
        profile: &Profile,
        input: &RoutedInput,
        frame: FrameTime,
        size: PixelSize,
        gm: bool,
    ) -> FrameResult {
        let mut result = FrameResult::default();
        self.passed_moving = None;
        self.trace_heading(format_args!(
            "a change before the movement step that no traced site saw"
        ));
        if std::mem::take(&mut self.clear_target) {
            result.messages.push(ClientMessage::Target { target: None });
        }
        self.ground_placement(world, frame.now, false);
        if self.mover.placement_pending() {
            return result;
        }
        if self.placed_at != Some(frame.now) {
            self.placed_at = None;
        }
        if self.corrected_at == Some(frame.now) {
            return result;
        }
        // SKC-057 (Q-2334): the movement state this frame's movement starts from; any change of it counts.
        let state = self.mover.mode;
        if self.mover.locks.stunned || self.mover.locks.dead {
            self.follow = None;
            result.cancel_auto_attack = true;
        }

        let action = |name: &str| {
            input.world_handlers
                && input.actions.iter().any(|action| action == name)
                && !self.mover.form.disables(name)
        };
        // INP-076 reads the movement keys' own states whatever their gate (Q-1591): `move_input`
        // takes their edges from these, and skips its steps while the gate is closed or the left
        // button is held anywhere (Q-1596). During the own skill action a key held since before its
        // trigger gives no command (SKC-057), and it is no press when the action ends.
        let keys = input.movement_keys();
        let key = |down: bool, name: &str| down && !self.mover.form.disables(name);
        let actions = PlayerActions {
            // INP-088: `toggle_run` flips the run mode during the own skill action too (Q-1598).
            toggle_run: action("toggle_run"),
            sit: action("sit"),
            next_view: action("next_view"),
            left: action("turn_left"),
            right: action("turn_right"),
            auto_run: action("auto_run"),
            forward: key(keys.forward, "move_forward"),
            back: key(keys.back, "move_back"),
            gated: keys.gated,
            left_held: keys.left,
        };
        if !gm {
            self.camera.set_free(false, false);
        }
        self.camera
            .update_form(profile, self.mover.form.camera_max, frame.dt);
        let yaw = self.camera.input(
            profile,
            input,
            size,
            frame,
            !self.mover.locks.dead,
            self.mover.locks.stunned,
        );
        let mut step = Step {
            dt: frame.dt,
            travel_limit: None,
            zone: self.zone,
            gm,
            gm_turbo: action("gm_turbo"),
            speed_factor: self.speed_factor,
            free_move_factor: if self.camera.is_free() {
                self.camera.factors().movement
            } else {
                0.0
            },
            body: self.body,
        };
        self.apply_keys(world, profile, actions, step, yaw, &mut result);
        self.trace_heading(format_args!(
            "camera or keys (mouse yaw {yaw:.4}, turn keys left {} right {})",
            actions.left, actions.right
        ));
        let approach_facing = self.approach_facing.take();
        if actions.left || actions.right || yaw != 0.0 {
            if let Some(dropped) = self.facing.take() {
                client_trace!(
                    "facing",
                    "the request by {} toward {dropped:.4} is dropped by the camera or turn keys",
                    self.facing_origin
                );
            }
        } else if self.follow.is_none() {
            // The smooth turns apply only while standing; INP-084 turns a follow (a chase
            // included) immediately each frame (INP-063, INP-085, Q-1560).
            if let Some(heading) = approach_facing.filter(|_| self.mover.destination.is_none()) {
                self.mover.turn_toward(heading, world, &self.settings, step);
                self.trace_heading(format_args!("the approach turn toward {heading:.4} (INP-063)"));
            } else if let Some(heading) = self.facing {
                let turned = self.mover.turn_toward(heading, world, &self.settings, step);
                self.trace_heading(format_args!(
                    "the smooth turn toward {heading:.4} requested by {}",
                    self.facing_origin
                ));
                if !turned || angle_delta(heading, self.mover.heading).abs() < 0.000_001 {
                    self.facing = None;
                    client_trace!(
                        "facing",
                        "the request by {} toward {heading:.4} ends ({})",
                        self.facing_origin,
                        if turned { "reached" } else { "refused" }
                    );
                }
            }
        }
        let forced_stop = std::mem::take(&mut self.stop_for_target);
        if forced_stop {
            self.reports
                .send(&self.mover, 0.0, frame.now, &mut result.messages);
        }
        let following = self.follow.map(|follow| (follow.target, follow.chase));
        let outcome = self.move_input(
            world,
            profile,
            input,
            frame,
            &mut step,
            size,
            actions,
            &mut result,
        );
        self.trace_heading(format_args!(
            "the movement command (follow or chase {following:?}: INP-084's turn; else click-to-move or keys)"
        ));
        result.apply(outcome);

        let speed = self.mover.speed(&self.settings, step);
        let trigger = outcome.start
            || self.mover.mode != self.reports.mode
            || self.mover.mode != Mode::Stopped && speed != self.reports.speed
            || outcome.stop && !self.reports.sent_stop;
        let due = self.mover.mode != Mode::Stopped
            && elapsed(frame.now, self.reports.last_time, self.settings.report_interval);
        let mut sent = false;
        if !outcome.blocked
            && (trigger || due)
            && (!self.mover.locks.dead || self.mover.mode == Mode::Stopped)
        {
            self.reports
                .send(&self.mover, speed, frame.now, &mut result.messages);
            sent = true;
        }

        let advanced = self.mover.advance(world, &self.settings, step);
        self.trace_heading(format_args!("the movement step"));
        result.movement_changed |= advanced.stop;
        self.blocked_step = outcome.blocked || advanced.blocked;
        if advanced.blocked {
            // INP-093: the blocked stop also ends a follow (Q-1593).
            self.follow = None;
        }
        // INP-093 (Q-2334): the feet marker shows on the blocked stop; the next blocked frames (a held key's blocked
        // commands) do not restart it, but once it has gone a step still blocked shows it again at once.
        if (outcome.blocked || advanced.blocked) && self.camera.click_to_move(profile) {
            if self.blocked_marker.is_none_or(|until| frame.now >= until) {
                let duration = marker_feet_time(profile);
                result.marker = Some(MoveMarker {
                    position: self.mover.position,
                    duration: Some(duration),
                });
                self.blocked_marker = Some(frame.now + duration);
            }
        } else {
            self.blocked_marker = None;
        }
        if !advanced.blocked
            && self.mover.mode != Mode::Stopped
            && let Some(follow) = self.follow
            && let Some(position) = self.follow_positions.get(&follow.target)
        {
            let delta = xz(*position - self.mover.position);
            if delta.length() <= self.stop_distance(&follow).0 {
                result.reached_follow_target = Some(follow.target);
                self.mover.stop();
                self.follow = None;
            } else if delta.length_squared() > 0.0 && self.body.turns {
                self.mover
                    .turn(delta.x.atan2(delta.y), world, &self.settings, step);
                self.trace_heading(format_args!(
                    "the follow turn toward entity {} (INP-084)",
                    follow.target
                ));
            }
        }
        let stopped = self.mover.mode == Mode::Stopped;
        let changed_position = stopped && self.mover.position != self.reports.position;
        let turned = stopped
            && !self.mover.auto_run
            && !self.mover.locks.dead
            && angle_delta(self.mover.heading, self.reports.heading).abs() > self.settings.turn_report_min
            && elapsed(
                frame.now,
                self.reports.last_time,
                self.settings.turn_report_interval,
            );
        if (advanced.stop || result.reached_follow_target.is_some()) && !self.reports.sent_stop
            || !self.mover.locks.dead && !sent && !outcome.blocked && (changed_position || turned)
        {
            self.reports.send(
                &self.mover,
                self.mover.speed(&self.settings, step),
                frame.now,
                &mut result.messages,
            );
        }
        // SKC-057 (Q-2334): every cause of a change counts: a follow's start and its reach, a stun's stop and
        // `toggle_run` between walking and running as well as the commands and stops above. Following or a click that
        // leaves a moving player moving changes nothing.
        result.movement_changed |= self.mover.mode != state;
        self.passed_moving = outcome.blocked_mode.filter(|_| self.mover.mode == Mode::Stopped);
        result
    }

    /// INP-093, ANI-002 (Q-2330): the moving state (`run`, `walk` or `back`) that this frame's movement command set and
    /// its blocked start took back to `stopped`, as a held key does against an obstacle on every frame; `None` in any
    /// other frame. Both changes start their base action, so the own figure shows that moving clip's first frame.
    pub fn passed_moving(&self) -> Option<Mode> {
        self.passed_moving
    }

    /// INP-081, INP-083, INP-093 (Q-2339): the frame's move marker, if any, replaces the one shown, and a shown marker
    /// whose time is up at `now` goes. A marker shown while the player runs to it (a click-to-move destination) stays
    /// until the player has stopped, by arriving or any other stop, and then for `controls.marker_feet_time`.
    pub fn show_marker(&mut self, profile: &Profile, marker: Option<MoveMarker>, now: f64) {
        if self
            .marker
            .is_some_and(|shown| shown.until.is_some_and(|until| now >= until))
        {
            self.marker = None;
        }
        if let Some(marker) = marker {
            self.marker_serial = self.marker_serial.wrapping_add(1);
            self.marker = Some(ShownMarker {
                serial: self.marker_serial,
                position: marker.position,
                until: marker.duration.map(|duration| now + duration),
            });
        }
        if let Some(shown) = &mut self.marker
            && shown.until.is_none()
            && self.mover.mode == Mode::Stopped
        {
            shown.until = Some(now + marker_feet_time(profile));
        }
    }

    /// The move marker on show (see `show_marker`).
    pub fn marker(&self) -> Option<ShownMarker> {
        self.marker
    }

    /// SKC-057 (Q-2289, Q-2537): while the own main cast counts as casting under `skills.busy_through_action`
    /// (SKC-050), a movement key held since before its trigger changes no state: its held frames give no command and
    /// nothing ends, as long as the skill did not stop the player (an instant skill, or after the fire). Its press
    /// acted, and ended the cast's action or interrupted it. A cast with a cast time stopped the player (SKC-051): on
    /// the next frame the held key gives its command again, see `cast_stop`. After a blocked step it does too (INP-093,
    /// Q-2330): see `blocked_step`.
    fn cast_holds_keys(&self, profile: &Profile) -> bool {
        self.mover.locks.casting && profile.bool("skills.busy_through_action") == Some(true)
    }

    fn apply_keys(
        &mut self,
        world: &impl MovementWorld,
        profile: &Profile,
        actions: PlayerActions,
        step: Step,
        yaw: f32,
        result: &mut FrameResult,
    ) {
        if actions.toggle_run {
            self.mover.toggle_run();
        }
        if actions.sit
            && !self.mover.locks.casting
            && let Some(sitting) = self.mover.toggle_sit()
        {
            result.cancel_auto_attack = true;
            result.messages.push(ClientMessage::Posture { sitting });
        }
        if actions.next_view {
            let from_click = self.camera.click_to_move(profile);
            self.camera.next_view(profile);
            if from_click && !self.camera.click_to_move(profile) {
                if self.settings.view_change_auto_run
                    && self.mover.mode != Mode::Stopped
                    && (self.mover.destination.is_some() || self.follow.is_some())
                {
                    self.mover.destination = None;
                    self.follow = None;
                    self.mover.auto_run = true;
                } else {
                    self.stop_chase();
                }
            }
        }
        let axis = f32::from(i8::from(actions.left) - i8::from(actions.right));
        let factor = self.camera.factors().turn;
        let apply_factor = profile.bool("controls.turn_factor_always").unwrap_or(false)
            || self.camera.is_free() && factor > 0.0;
        let key_turn = axis * self.settings.key_turn_rate * step.dt * if apply_factor { factor } else { 1.0 };
        let turned = if self.mover.locks.dead {
            yaw != 0.0
                && self
                    .mover
                    .turn_from_camera(self.mover.heading + yaw, world, &self.settings, step)
        } else {
            (key_turn != 0.0 || yaw != 0.0)
                && self
                    .mover
                    .turn(self.mover.heading + key_turn + yaw, world, &self.settings, step)
        };
        if turned {
            result.close_loot = !self.mover.locks.dead && axis != 0.0;
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "one input frame and its world projection"
    )]
    fn move_input(
        &mut self,
        world: &impl MovementWorld,
        profile: &Profile,
        input: &RoutedInput,
        frame: FrameTime,
        step: &mut Step,
        size: PixelSize,
        actions: PlayerActions,
        result: &mut FrameResult,
    ) -> Outcome {
        let before = (self.mover.mode, self.mover.auto_run);
        let outcome = self.move_command(world, profile, input, frame, step, size, actions, result);
        let changed = (self.mover.mode, self.mover.auto_run) != before;
        if let Some(command) = &mut result.movement {
            command.changed = changed;
        }
        result.movement_changed |= result.movement.is_some() && changed || outcome.blocked;
        outcome
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "one input frame and its world projection"
    )]
    fn move_command(
        &mut self,
        world: &impl MovementWorld,
        profile: &Profile,
        input: &RoutedInput,
        frame: FrameTime,
        step: &mut Step,
        size: PixelSize,
        actions: PlayerActions,
        result: &mut FrameResult,
    ) -> Outcome {
        // The keys' own edges: `previous_keys` follows them whatever the gate, so a gate closing is
        // no release and its opening with a key still down is no press (Q-1591).
        let [was_forward, was_back] = self.previous_keys;
        self.previous_keys = [actions.forward, actions.back];
        // SKC-051, SKC-057 (Q-2537): the frame after the own cast's stop, a key still held is a new movement command,
        // once: it moves the player on and cancels the cast. On the stop's own frame it waits for the next.
        let renewed = self.cast_stop.take_if(|at| frame.now > *at).is_some();
        let left = input.mouse.left;
        // The routed left button: a hold begun in the world steers (INP-082).
        let left_down = input.world_handlers && (left.held || left.press);
        if left.release {
            // INP-082: the hold ends; the time of the last handled press is kept (Q-1573).
            self.left_hold = false;
            self.left_started = false;
        }
        // INP-076 runs while no gate holds the movement keys (Q-1591) and the left button is not
        // held anywhere, a hold on a window included (Q-1596): otherwise no start, no stop, no
        // auto-run toggle (Q-1597), and a release made meanwhile is never acted on.
        let keyboard = !actions.gated && !actions.left_held;
        // INP-088 (Q-2289): the own skill action locks no movement command; the commands act and end it (SKC-057).
        // A held button that steers (INP-082) keeps `move_back` from its key branch, and releasing
        // `move_forward` while holding sends no stop (Q-1573); a press under `move_forward` or
        // `auto_run` is ignored (INP-040).
        if left_down && !actions.forward && !actions.auto_run {
            return self.click(world, profile, input, frame.now, *step, size, result);
        }
        if keyboard && (actions.forward || actions.back) {
            let (command, pressed) = if actions.forward {
                (Command::Forward, !was_forward)
            } else {
                (Command::Back, !was_back)
            };
            if !pressed && !renewed && !self.blocked_step && self.cast_holds_keys(profile) {
                // SKC-057: a key held since before the own main cast's trigger gives no command during it, except
                // after a blocked step, where it sets the moving state again (INP-093, Q-2330), and after the stop
                // of a cast with a cast time, which stopped the player (SKC-051, Q-2537).
                return Outcome::default();
            }
            result.movement = Some(MovementCommand {
                auto_run: false,
                changed: false,
            });
            // SKC-057 (Q-2399, Q-2537): a held key's command after the cast's stop is a movement command as a press
            // is, so it fails the cast before its fire (`SkillCancel`) on its frame. The press-frame rule of
            // INP-076 step 2 in a click-to-move view stays with the key's own press.
            result.movement_press = pressed || renewed;
            // Retry a held command after a blocked step, while honoring the
            // press-frame rule if a click move or follow was already active.
            let mut start = pressed || self.mover.mode == Mode::Stopped;
            if pressed && self.camera.click_to_move(profile) {
                start = self.mover.destination.is_none() && self.follow.is_none();
                self.mover.destination = None;
                self.follow = None;
                result.cancel_auto_attack = true;
            }
            if self.follow.is_some_and(|follow| follow.chase) {
                self.follow = None;
            }
            return self.mover.command(command, world, &self.settings, *step, start);
        }
        if keyboard && actions.auto_run {
            self.follow = None;
            result.movement = Some(MovementCommand {
                auto_run: true,
                changed: false,
            });
            result.movement_press = true;
            return self
                .mover
                .command(Command::AutoRun, world, &self.settings, *step, true);
        }
        if keyboard && (was_forward || was_back) {
            self.follow = None;
            result.movement = Some(MovementCommand {
                auto_run: false,
                changed: false,
            });
            return self
                .mover
                .command(Command::Stop, world, &self.settings, *step, false);
        }
        if let Some(follow) = self.follow {
            let Some(position) = self.follow_positions.get(&follow.target) else {
                self.follow = None;
                return self
                    .mover
                    .command(Command::Stop, world, &self.settings, *step, false);
            };
            // INP-084 (Q-1560): the heading is set immediately toward the drawn position, the
            // destination's y being the player's; arrival is horizontal, like the attackable
            // test, so a target on a ledge is still reached (Q-1295, Q-1562).
            let delta = xz(*position - self.mover.position);
            let distance = delta.length();
            let moving = follow.start || follow.chase || self.mover.mode != Mode::Stopped;
            if moving && delta.length_squared() > 0.0 && self.body.turns {
                self.facing = None;
                self.mover
                    .turn(delta.x.atan2(delta.y), world, &self.settings, *step);
            }
            let (reach, exact) = self.stop_distance(&follow);
            if distance <= reach {
                self.follow = None;
                result.reached_follow_target = Some(follow.target);
                return self
                    .mover
                    .command(Command::Stop, world, &self.settings, *step, false);
            }
            // INP-084 (Q-2055): the whole step goes along the new heading and is never cut to the reach
            // boundary; reach is checked again next frame, so a chase ends up to one step inside it. Only a
            // stall's step-in (INP-063) is cut, as it moves by exactly the margin, and a capture replay's
            // `chase_stop` (REF-014, Q-2063), which ends the chase on the same line at its distance.
            if moving && exact {
                step.travel_limit = Some(distance - reach + 0.001);
            }
            if follow.start || follow.chase {
                if let Some(follow) = &mut self.follow {
                    follow.start = false;
                }
                if matches!(self.mover.mode, Mode::Walk | Mode::Run) {
                    return Outcome::default();
                }
                let start = follow.start || self.mover.mode == Mode::Stopped;
                let outcome = self
                    .mover
                    .command(Command::Forward, world, &self.settings, *step, start);
                if follow.chase && outcome.blocked {
                    // INP-085 (Q-2336): while the way is blocked from its first step (INP-078), the player stands in
                    // the stance, with no run and no new marker, and starts once the way is free; also a run-up
                    // blocked on its first frame. No moving clip's first frame shows (INP-093's lean is a held key's)
                    // and the movement state does not change. The approach asks again on the next frame.
                    self.follow = None;
                    return Outcome::default();
                }
                return outcome;
            }
        }
        Outcome::default()
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the click uses the current camera and player pose"
    )]
    fn click(
        &mut self,
        world: &impl MovementWorld,
        profile: &Profile,
        input: &RoutedInput,
        now: f64,
        step: Step,
        size: PixelSize,
        result: &mut FrameResult,
    ) -> Outcome {
        let left = input.mouse.left;
        let click_to_move = self.camera.click_to_move(profile);
        let locked = self.mover.locks.dead || self.mover.locks.stunned || self.mover.form.move_locked;
        if left.press {
            // A press in the world begins a hold; in a click-to-move view it times its steering,
            // one ignored under a lock included (INP-082, Q-1577).
            self.arm_left_hold();
            if click_to_move {
                self.last_click = Some(now);
            }
        }
        // INP-082 (Q-1573): a hold begun in the world steers while `move_forward` is not held, once
        // `move.click_hold_delay` has passed since the last handled or lock-ignored press, which a
        // release keeps and a press ignored under `move_forward` or `auto_run` does not set.
        let steer = self.left_hold
            && !self.previous_keys[0]
            && self
                .last_click
                .is_none_or(|press| elapsed(now, press, f64::from(self.settings.click_hold_delay)));
        if !(left.press || steer) || !click_to_move || locked {
            return Outcome::default();
        }
        let mut camera = Camera::default();
        self.build_camera(world, profile, None, &mut camera);
        let pixel_offset = cs_render::settings::pixel_center_offset(profile);
        let Some((point, screen_direction)) =
            ground_click(world, &camera, self.mover.position, input, size, pixel_offset)
        else {
            return Outcome::default();
        };
        let delta = xz(point - self.mover.position);
        let direction = if self.settings.click_ground_direction {
            delta
        } else {
            screen_direction
        };
        if direction.length_squared() > 0.0
            && !self
                .mover
                .turn(direction.x.atan2(direction.y), world, &self.settings, step)
        {
            return Outcome::default();
        }
        result.cancel_auto_attack = true;
        self.facing = None;
        self.follow = None;
        if delta.length() > self.settings.click_min || steer && self.mover.destination.is_some() {
            let start = if left.press {
                self.mover.destination.is_none()
            } else {
                !self.left_started
            };
            let start = start || self.mover.mode == Mode::Stopped;
            result.movement = Some(MovementCommand {
                auto_run: false,
                changed: false,
            });
            result.movement_press = left.press;
            let outcome = self
                .mover
                .command(Command::Forward, world, &self.settings, step, start);
            if self.mover.mode != Mode::Stopped && outcome.movement_command {
                self.mover.auto_run = false;
                self.mover.destination = Some(point.with_y(self.mover.position.y));
                self.left_started = true;
                if delta.length() > self.settings.click_min {
                    result.marker = Some(MoveMarker {
                        position: point,
                        duration: None,
                    });
                }
            }
            return outcome;
        }
        if self.mover.destination.is_some() {
            result.movement = Some(MovementCommand {
                auto_run: false,
                changed: false,
            });
            result.movement_press = left.press;
            return self
                .mover
                .command(Command::Stop, world, &self.settings, step, false);
        }
        Outcome::default()
    }
}

#[derive(Clone, Copy)]
struct PlayerActions {
    toggle_run: bool,
    sit: bool,
    next_view: bool,
    left: bool,
    right: bool,
    auto_run: bool,
    /// A key bound to `move_forward` is down, whatever the gate (Q-1591).
    forward: bool,
    back: bool,
    /// A gate keeps the movement actions from acting: INP-076 does not run (Q-1591).
    gated: bool,
    /// The left button is held anywhere: INP-076 does not run (Q-1596, Q-1597).
    left_held: bool,
}

fn ground_click(
    world: &impl MovementWorld,
    camera: &Camera,
    position: Vec3,
    input: &RoutedInput,
    size: PixelSize,
    pixel_offset: f32,
) -> Option<(Vec3, Vec2)> {
    let cursor = input.mouse.cursor?;
    // The cursor and the player's projection below are both in the unshifted lens's pixels (REN-028).
    let [pixels, window] = super::pick::cursor_pixel(cursor, size, pixel_offset)?;
    let aspect = window.x / window.y;
    let ray = super::pick::cursor_ray(camera, cursor, size, pixel_offset)?;
    let point = world.ground_pick(super::pick::near_ray(camera, ray))?;
    let projected = (camera.projection_matrix(aspect) * camera.view_matrix()).project_point3(position);
    let q = window * (Vec2::new(projected.x, -projected.y) + Vec2::ONE) * 0.5;
    let (sin, cos) = camera.yaw.sin_cos();
    let screen = Vec2::new(-cos, sin) * (pixels.x - q.x) + Vec2::new(sin, cos) * (q.y - pixels.y);
    Some((
        point,
        if screen.is_finite() {
            screen
        } else {
            xz(point - position)
        },
    ))
}

fn valid_placement(position: [f32; 3], heading: f32) -> bool {
    Vec3::from_array(position).is_finite() && heading.is_finite()
}

fn elapsed(now: f64, previous: f64, interval: f64) -> bool {
    now - previous + 0.000_001 >= interval
}

#[derive(Debug)]
struct Reports {
    next_seq: u16,
    correction: Option<u16>,
    anchor_time: f64,
    anchor_tick: u32,
    tick_rate: u16,
    last_time: f64,
    position: Vec3,
    heading: f32,
    mode: Mode,
    speed: f32,
    sent_stop: bool,
}

impl Reports {
    fn new(entry: Entry, now: f64) -> Self {
        Self {
            next_seq: 0,
            correction: None,
            anchor_time: now,
            anchor_tick: entry.tick,
            tick_rate: entry.tick_rate,
            last_time: now,
            position: entry.position.into(),
            heading: entry.heading,
            mode: Mode::Stopped,
            speed: 0.0,
            sent_stop: false,
        }
    }

    fn reset(&mut self, position: Vec3, heading: f32, mode: Mode, now: f64) {
        self.position = position;
        self.heading = heading;
        self.mode = mode;
        self.last_time = now;
    }

    fn accept_correction(&mut self, seq: u16) -> bool {
        if self
            .correction
            .is_some_and(|last| !(1..=32767).contains(&seq.wrapping_sub(last)))
        {
            return false;
        }
        self.correction = Some(seq);
        true
    }

    fn send(&mut self, mover: &Mover, speed: f32, now: f64, out: &mut Vec<ClientMessage>) {
        if mover.locks.dead && mover.mode != Mode::Stopped {
            return;
        }
        let elapsed_ticks =
            ((now - self.anchor_time).max(0.0) * f64::from(self.tick_rate) + 0.000_001).floor();
        let tick = self
            .anchor_tick
            .wrapping_add(elapsed_ticks.rem_euclid(f64::from(u32::MAX) + 1.0) as u32);
        out.push(ClientMessage::MoveInput {
            seq: self.next_seq,
            tick,
            position: mover.position.to_array(),
            heading: mover.heading,
            mode: match mover.mode {
                Mode::Stopped => MoveMode::Stop,
                Mode::Walk => MoveMode::Walk,
                Mode::Run => MoveMode::Run,
                Mode::Back => MoveMode::Back,
            },
            speed: Some(speed),
        });
        self.next_seq = self.next_seq.wrapping_add(1);
        self.last_time = now;
        self.position = mover.position;
        self.heading = mover.heading;
        self.mode = mover.mode;
        self.speed = speed;
        self.sent_stop = self.mode == Mode::Stopped;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::input::routing::MovementKeys;
    use cs_formats::{terrain, zone};
    use cs_profile::engine::{engine_tables, profile_schema};
    use cs_world::{
        assembly::map_collision,
        collision::{CollisionSettings, Hit},
        movement::{ZoneGeometry, facing},
        terrain::{Terrain, TerrainSettings},
        zone::PlacedObjects,
    };

    const FRAME_DT: f32 = 0.05;
    const APPROACH_TARGET: EntityId = 2;

    struct Ground(Option<f32>);

    impl MovementWorld for Ground {
        fn inside(&self, _: Vec2) -> bool {
            true
        }

        fn terrain_height(&self, _: Vec2) -> Option<f32> {
            self.0
        }

        fn terrain_allows(&self, _: Vec2, _: Vec2) -> bool {
            true
        }

        fn surface(&self, _: Vec2, _: f32) -> Option<Hit> {
            None
        }

        fn probe(&self, _: Vec3, _: Vec3, _: f32, _: Option<f32>) -> Option<Hit> {
            None
        }
    }

    fn setup() -> (Profile, WorldControls) {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let controls = WorldControls::new(
            &profile,
            Entry {
                zone: 1,
                position: [2.0, 4.70, 3.0],
                heading: 0.75,
                tick: 0,
                tick_rate: 20,
                nation: 1,
            },
            0.0,
            None,
        );
        (profile, controls)
    }

    #[test]
    fn eng_022_stall_clamps_movement_but_not_the_anchored_clocks() {
        use cs_engine::clock::FrameClock;
        use cs_platform::clock::ManualClock;
        use cs_world::environment::{Clock, ClockSettings, Date};
        use std::time::Duration;

        let source = ManualClock::at(Duration::from_secs(4));
        let mut frames = FrameClock::with_source(&source, Duration::from_millis(100), None);
        let first = frames.begin();
        let (profile, mut controls) = setup();
        let mut game_clock = Clock::new(
            ClockSettings {
                scale: 2.0,
                day_length: 100,
                ..Default::default()
            },
            first.now,
            10.0,
            Date::default(),
        )
        .unwrap();
        let world = Ground(Some(4.70));
        assert!(controls.ground_placement(&world, first.now, true));
        let start = controls.mover.position;
        source.advance(Duration::from_secs(2));
        let stalled = frames.begin();
        let input = RoutedInput {
            actions: vec!["move_forward".into()],
            world_handlers: true,
            ..Default::default()
        };
        let result = controls.step(&world, &profile, &input, stalled, PixelSize::new(800, 600), false);
        let (speed, tick) = result
            .messages
            .iter()
            .find_map(|message| match message {
                ClientMessage::MoveInput { speed, tick, .. } => Some(((*speed)?, *tick)),
                _ => None,
            })
            .unwrap();
        assert!(speed > 0.0);
        // The tick estimate follows the unclamped frame time: 6 s after the entry anchor at 0 s, at 20 per second.
        assert_eq!(tick, 120);
        let distance = xz(controls.mover.position - start).length();
        assert!(
            (distance - speed * 0.1).abs() < 0.0001,
            "traveled {distance} m at {speed} m/s"
        );
        game_clock.advance(stalled.now).unwrap();
        assert_eq!(game_clock.time(), 14.0);
    }

    /// T-ENG-02 (ENG-020 to ENG-023, PLAT-041): on a manual clock, the first frame's dt is 0; across a simulated
    /// 2 s stall the walking own entity moves by at most `engine.max_step` of walking, while the game clock advances
    /// by the 2 s of client time and the tick estimate by 2 × r; the clamped frame is counted.
    #[test]
    fn t_eng_02_a_2_s_stall_clamps_the_walk_but_not_the_game_clock_or_tick_estimate() {
        use cs_engine::{clock::FrameClock, stats::FrameStats};
        use cs_platform::clock::ManualClock;
        use cs_world::environment::{Clock, ClockSettings, Date};
        use std::time::Duration;

        let max_step = Duration::from_millis(100);
        let source = ManualClock::at(Duration::from_secs(4));
        let mut frames = FrameClock::with_source(&source, max_step, None);
        let mut stats = FrameStats::default();
        let first = frames.begin();
        assert_eq!(
            (first.dt, first.clamped),
            (0.0, false),
            "the first frame has dt = 0"
        );
        stats.record(first);

        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let rate: u16 = 20;
        let entry = Entry {
            zone: 1,
            position: [2.0, 4.70, 3.0],
            heading: 0.75,
            tick: 1_000,
            tick_rate: rate,
            nation: 1,
        };
        let mut controls = WorldControls::new(&profile, entry, first.now, None);
        let mut game_clock = Clock::new(
            ClockSettings {
                scale: 1.0,
                ..Default::default()
            },
            first.now,
            600.0,
            Date::default(),
        )
        .unwrap();
        let world = Ground(Some(4.70));
        assert!(controls.ground_placement(&world, first.now, true));
        let walk = RoutedInput {
            actions: vec!["move_forward".into()],
            world_handlers: true,
            ..Default::default()
        };
        let step = |controls: &mut WorldControls, time| {
            let result = controls.step(&world, &profile, &walk, time, PixelSize::new(800, 600), false);
            result
                .messages
                .iter()
                .find_map(|message| match message {
                    ClientMessage::MoveInput { speed, tick, .. } => Some(((*speed)?, *tick)),
                    _ => None,
                })
                .unwrap()
        };

        // A normal frame of 50 ms, walking.
        source.advance(Duration::from_millis(50));
        let normal = frames.begin();
        assert!(!normal.clamped);
        stats.record(normal);
        let (_, before_tick) = step(&mut controls, normal);
        game_clock.advance(normal.now).unwrap();
        let (before_position, before_time) = (controls.mover.position, game_clock.time());

        // The 2 s stall.
        source.advance(Duration::from_secs(2));
        let stalled = frames.begin();
        assert_eq!(stalled.dt, 0.1);
        assert!(stalled.clamped);
        stats.record(stalled);
        let (speed, after_tick) = step(&mut controls, stalled);
        assert!(speed > 0.0);
        let walked = xz(controls.mover.position - before_position).length();
        assert!(
            walked <= speed * 0.1 + 0.0001 && walked > speed * 0.1 - 0.0001,
            "walked {walked} m at {speed} m/s in the stalled frame"
        );
        game_clock.advance(stalled.now).unwrap();
        assert!(
            (game_clock.time() - before_time - 2.0).abs() < 1e-9,
            "the game clock advanced {} s",
            game_clock.time() - before_time
        );
        assert_eq!(
            after_tick.wrapping_sub(before_tick),
            2 * u32::from(rate),
            "2 s of ticks at r = {rate}"
        );
        assert_eq!(stats.figures().clamped, 1, "the clamped frame is counted");
    }

    /// T-ENG-02 (ENG-021, ENG-022, Q-1678): across a simulated 2 s stall an entity's fade-in, begun by the frame's
    /// first step, advances by at most `engine.max_step`; without the stall it runs on the frame time.
    #[test]
    fn t_eng_02_a_2_s_stall_advances_an_entity_fade_by_at_most_the_clamp() {
        use crate::{
            front::{FrontOptions, FrontRuntime, roles::FrontContent, stub::StubConfig},
            session::messages::{EntityKind, ServerMessage},
            world::entities::WorldEntities,
        };
        use cs_engine::{
            clock::FrameClock,
            frame::{FrameHost, FrameStep},
        };
        use cs_platform::clock::ManualClock;
        use std::time::Duration;

        let source = ManualClock::at(Duration::from_secs(4));
        let mut frames = FrameClock::with_source(&source, Duration::from_millis(100), None);
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let content = FrontContent::empty(profile.clone()).unwrap();
        let port = StubConfig::default().into_port(3, "|").unwrap();
        let mut front =
            FrontRuntime::new(FrontOptions::default(), profile, Ok(content), Box::new(port)).unwrap();
        let first = frames.begin();
        front.step(FrameStep::Begin, first);

        let mut entities = WorldEntities::new(&front.content.profile, 1);
        entities.store.entered();
        let spawn = ServerMessage::EntitySpawn {
            id: 7,
            kind: EntityKind::Npc,
            template: 1,
            name: String::new(),
            position: [0.0; 3],
            heading: 0.0,
            nation: 1,
            level: 1,
            hp_pct: 100,
            state: 0,
            appearance: vec![],
            equipment: vec![],
            zone_object: None,
            form: None,
            player: None,
            wear: None,
            social: None,
            standing: None,
            companion: None,
            reach_radius: None,
            arrival: None,
            npc_type: None,
        };
        assert!(entities.observe(&spawn, &front.content, first.now));
        front.world_entities = Some(entities);
        let fade = |front: &FrontRuntime, now: f64| {
            front
                .world_entities
                .as_ref()
                .and_then(|entities| entities.store.get(7))
                .map(|entity| entity.plug_opacity(now, false))
                .unwrap()
        };
        // `entities.fade_in` is 0.25 s.
        assert_eq!(fade(&front, first.now), 0.0);

        source.advance(Duration::from_millis(50));
        let normal = frames.begin();
        front.step(FrameStep::Begin, normal);
        assert!(
            (fade(&front, normal.now) - 0.2).abs() < 1e-5,
            "{}",
            fade(&front, normal.now)
        );

        source.advance(Duration::from_secs(2));
        let stalled = frames.begin();
        assert!(stalled.clamped);
        front.step(FrameStep::Begin, stalled);
        assert!(
            (fade(&front, stalled.now) - 0.6).abs() < 1e-5,
            "the fade ran 0.05 s and the clamped 0.1 s: {}",
            fade(&front, stalled.now)
        );

        source.advance(Duration::from_millis(100));
        let after = frames.begin();
        front.step(FrameStep::Begin, after);
        assert_eq!(fade(&front, after.now), 1.0);
    }

    #[test]
    fn eng_023_move_report_ticks_floor_wrap_and_use_the_entry_anchor() {
        let (_, controls) = setup();
        let entry = Entry {
            zone: 1,
            position: [2.0, 4.7, 3.0],
            heading: 0.75,
            tick: u32::MAX - 1,
            tick_rate: 8,
            nation: 1,
        };
        let mut reports = Reports::new(entry, 10.0);
        let mut messages = Vec::new();
        for (now, expected) in [
            (10.0, u32::MAX - 1),
            (10.124, u32::MAX - 1),
            (10.125, u32::MAX),
            (10.24, u32::MAX), // 1.92 ticks floor to 1, not round to 2.
            (10.25, 0),
            (12.375, 17),
        ] {
            reports.send(&controls.mover, 0.0, now, &mut messages);
            assert!(
                matches!(messages.pop(), Some(ClientMessage::MoveInput { tick, .. }) if tick == expected)
            );
        }
    }

    #[test]
    fn inp_102_follow_camera_exports_the_sitting_anchor_for_the_light() {
        let (profile, mut controls) = setup();
        let mut camera = Camera::default();
        let world = Ground(None);
        let position = controls.mover.position;
        let root = controls.body.height * 0.2;
        controls.build_camera(&world, &profile, Some(root), &mut camera);
        assert_eq!(camera.player_anchor, Some(position));

        controls.mover.sitting = true;
        controls.build_camera(&world, &profile, Some(root), &mut camera);
        let anchor = position + Vec3::Y * (root - controls.body.height * 0.5);
        assert_eq!(camera.player_anchor, Some(anchor));
        assert_eq!(camera.target, anchor + Vec3::Y * 0.8 * controls.body.height);
    }

    fn step(
        controls: &mut WorldControls,
        world: &impl MovementWorld,
        profile: &Profile,
        input: &RoutedInput,
        now: f64,
    ) -> FrameResult {
        controls.step(
            world,
            profile,
            input,
            FrameTime {
                number: (now * 20.0) as u64,
                now,
                dt: FRAME_DT,
                clamped: false,
                fixed: true,
            },
            PixelSize {
                width: 800,
                height: 600,
            },
            false,
        )
    }

    fn with_approach_world(test: impl FnOnce(&mut WorldControls, &ZoneGeometry<'_>, &Profile)) {
        let (profile, mut controls) = setup();
        let samples = terrain::MIN_SAMPLES;
        let extent = (samples - 1) as f32;
        let terrain_asset = terrain::Terrain {
            header: terrain::Header {
                samples_per_side: samples,
                cell_size: 1.0,
                origin: [0.0; 2],
                layer_blend: terrain::LayerBlend::Add,
                colour_map_double_inset: false,
            },
            heights: vec![controls.mover.position.y; samples.pow(2) as usize],
            normals: None,
            cells: vec![
                terrain::Cell {
                    tiles: [terrain::NO_TILE; 2],
                    orientations: [0; 2],
                    colour_map_cell: false,
                };
                (samples - 1).pow(2) as usize
            ],
            tiles: None,
            colour_map: None,
            light_map: None,
            water: None,
        };
        let bytes = terrain::write(&terrain_asset).unwrap();
        let terrain = Terrain::new(
            terrain::read(&bytes).unwrap(),
            TerrainSettings::from_profile(&profile),
        )
        .unwrap();
        let cell_types = vec![zone::CellType::Normal];
        let lists = zone::GridLists::from_lists(&cell_types, 1, [[]]).unwrap();
        let zone_asset = zone::Zone {
            header: zone::Header {
                grid_origin: [0.0; 2],
                sub_cell_size: extent,
                sub_cells_per_cell: 1,
                cells_x: 1,
                cells_z: 1,
                map_min: [0.0; 2],
                map_max: [extent; 2],
                ray_top: 20.0,
                terrain: "terrain/flat.csterrain".into(),
            },
            grid: zone::Grid { cell_types, lists },
            shapes: vec![],
            objects: vec![],
            object_effects: vec![],
            faces: vec![],
            arrival: None,
            areas: vec![],
            sound_sets: vec![],
            sound_areas: vec![],
            lights: vec![],
            flags: vec![],
            birds: vec![],
        };
        let zone = zone::Zone::from_slice(&zone_asset.to_bytes().unwrap()).unwrap();
        let world = ZoneGeometry {
            terrain: &terrain,
            collision: &map_collision(&zone),
            settings: &CollisionSettings::from_profile(&profile).unwrap(),
            objects: &PlacedObjects::new(&zone, |_| None).unwrap(),
            camera: Vec3::ZERO,
            characters: &[],
            npc_other_nation_only: false,
        };
        let target = controls.mover.position + facing(controls.mover.heading) * 8.0;
        controls.set_follow_positions(std::iter::once((APPROACH_TARGET, target)));
        test(&mut controls, &world, &profile);
    }

    fn assert_approach_speed(
        controls: &mut WorldControls,
        world: &ZoneGeometry<'_>,
        profile: &Profile,
        input: &RoutedInput,
        now: f64,
        gait: MoveMode,
    ) {
        let (mode, speed) = match gait {
            MoveMode::Walk => (Mode::Walk, 1.5),
            MoveMode::Run => (Mode::Run, 4.5),
            _ => unreachable!("an approach moves forward"),
        };
        let before = controls.mover.position;
        let result = step(controls, world, profile, input, now);
        assert_eq!(controls.mover.mode, mode);
        assert_eq!(controls.mover.running, gait == MoveMode::Run);
        assert!(
            controls
                .follow
                .is_some_and(|follow| follow.target == APPROACH_TARGET)
        );
        let traveled = xz(controls.mover.position - before).length();
        assert!(
            (traveled - speed * FRAME_DT).abs() < 0.0001,
            "traveled {traveled} m"
        );
        assert!(
            matches!(result.messages.as_slice(), [ClientMessage::MoveInput {
                mode, speed: Some(reported), ..
            }] if *mode == gait && (*reported - speed).abs() < 0.0001),
            "expected {gait:?} at {speed} m/s, got {:?}",
            result.messages,
        );
    }

    fn toggle_run_press() -> RoutedInput {
        RoutedInput {
            actions: vec!["toggle_run".into()],
            world_handlers: true,
            ..Default::default()
        }
    }

    fn check_approach_start(start: fn(&mut WorldControls, EntityId, f32), gait: MoveMode) {
        with_approach_world(|controls, world, profile| {
            let idle = RoutedInput::default();
            let preference = if gait == MoveMode::Walk {
                toggle_run_press()
            } else {
                RoutedInput::default()
            };
            step(controls, world, profile, &preference, 0.05);
            start(controls, APPROACH_TARGET, 0.5);
            assert_approach_speed(controls, world, profile, &idle, 0.10, gait);
        });
    }

    #[test]
    fn approach_speed_chase_while_walking() {
        check_approach_start(WorldControls::chase, MoveMode::Walk);
    }

    #[test]
    fn approach_speed_chase_while_running() {
        check_approach_start(WorldControls::chase, MoveMode::Run);
    }

    #[test]
    fn approach_speed_follow_while_walking() {
        check_approach_start(WorldControls::follow, MoveMode::Walk);
    }

    #[test]
    fn approach_speed_follow_while_running() {
        check_approach_start(WorldControls::follow, MoveMode::Run);
    }

    #[test]
    fn approach_speed_toggle_run_mid_chase() {
        with_approach_world(|controls, world, profile| {
            let idle = RoutedInput::default();
            let toggle = toggle_run_press();
            controls.chase(APPROACH_TARGET, 0.5);
            assert_approach_speed(controls, world, profile, &idle, 0.05, MoveMode::Run);
            controls.chase(APPROACH_TARGET, 0.5);
            assert_approach_speed(controls, world, profile, &toggle, 0.10, MoveMode::Walk);
            step(controls, world, profile, &idle, 0.15);
            assert_eq!(controls.mover.mode, Mode::Walk);
            controls.chase(APPROACH_TARGET, 0.5);
            assert_approach_speed(controls, world, profile, &toggle, 0.20, MoveMode::Run);
        });
    }

    fn bearing(from: Vec3, to: Vec3) -> f32 {
        let delta = xz(to - from);
        delta.x.atan2(delta.y)
    }

    fn frame_time(frame: u32) -> f64 {
        f64::from(frame) * f64::from(FRAME_DT)
    }

    /// What the target system does each frame while auto-attack's target is not attackable.
    fn approach(controls: &mut WorldControls, target: Vec3, distance: f32) {
        controls.set_follow_positions(std::iter::once((APPROACH_TARGET, target)));
        controls.face_for_approach(target);
        controls.chase(APPROACH_TARGET, distance);
    }

    #[test]
    fn q_1560_chase_heads_for_the_drawn_target_each_frame_and_takes_the_whole_step() {
        with_approach_world(|controls, world, profile| {
            let idle = RoutedInput::default();
            controls.place(1, [16.0, 4.70, 16.0], 0.75, 0.0, false);
            let start = controls.mover.position;
            let back = -facing(controls.mover.heading);
            let side = Vec3::new(back.z, 0.0, -back.x);
            let full = 4.5 * FRAME_DT;
            let mut reached = None;
            for frame in 1..=60 {
                // The target starts 8 m behind and walks sideways, so each frame needs a new heading.
                let target = start + back * 8.0 + side * (0.05 * frame as f32);
                approach(controls, target, 0.5);
                let before = controls.mover.position;
                let result = step(controls, world, profile, &idle, frame_time(frame));
                let travel = xz(controls.mover.position - before).length();
                let heading = angle_delta(controls.mover.heading, bearing(controls.mover.position, target));
                if result.reached_follow_target.is_some() {
                    assert!(
                        travel > 0.0 && travel <= full + 0.0001,
                        "arrival frame travelled {travel} m"
                    );
                    assert!((controls.mover.position - target).length() <= 0.5);
                    reached = Some(frame);
                    break;
                }
                assert_eq!(controls.mover.mode, Mode::Run);
                assert!(
                    (travel - full).abs() < 0.0001,
                    "frame {frame} travelled {travel} m, not the whole {full} m step"
                );
                assert!(
                    heading.abs() < 0.0001,
                    "frame {frame} heads {heading} rad off the target"
                );
            }
            // About 7.7 m to close at 0.225 m a frame: no frame is lost to turning on the spot.
            assert!(
                reached.is_some_and(|frame| frame <= 36),
                "reached on frame {reached:?}"
            );
        });
    }

    #[test]
    fn q_2294_a_skill_turn_drops_the_requested_heading_and_a_selection_alone_keeps_it() {
        with_approach_world(|controls, world, profile| {
            let idle = RoutedInput::default();
            step(controls, world, profile, &idle, frame_time(1));
            let start = controls.mover.position;
            let rate = controls.settings.smooth_turn_rate * FRAME_DT;
            // The target key's request toward A, behind the player: the smooth turn starts (INP-073).
            let a = start - facing(controls.mover.heading) * 3.0;
            let toward_a = bearing(start, a);
            controls.face(a);
            step(controls, world, profile, &idle, frame_time(2));
            let after_one = angle_delta(toward_a, controls.mover.heading).abs();
            assert!(
                after_one > rate,
                "the turn toward A is still running ({after_one} rad left)"
            );
            // Selecting B touches no heading, so the request keeps turning the player.
            let before = controls.mover.heading;
            step(controls, world, profile, &idle, frame_time(3));
            assert!((angle_delta(controls.mover.heading, before).abs() - rate).abs() < 0.0001);
            // A cast at B turns to B at once and drops the request: the heading stays on B.
            let b = start + facing(controls.mover.heading + 0.5) * 3.0;
            let toward_b = bearing(start, b);
            controls.turn_now(toward_b);
            for frame in 4..=40 {
                step(controls, world, profile, &idle, frame_time(frame));
                assert!(
                    angle_delta(controls.mover.heading, toward_b).abs() < 0.0001,
                    "frame {frame} heads {} rad off B",
                    angle_delta(controls.mover.heading, toward_b)
                );
            }
        });
    }

    #[test]
    fn q_2294_a_server_correction_drops_the_requested_heading() {
        with_approach_world(|controls, world, profile| {
            let idle = RoutedInput::default();
            step(controls, world, profile, &idle, frame_time(1));
            let start = controls.mover.position;
            controls.face(start - facing(controls.mover.heading) * 3.0);
            step(controls, world, profile, &idle, frame_time(2));
            let corrected = controls.mover.heading + 0.25;
            controls.observe(
                &ServerMessage::MoveCorrection {
                    seq: 1,
                    position: [start.x, start.y, start.z],
                    heading: corrected,
                },
                frame_time(2),
            );
            for frame in 3..=40 {
                step(controls, world, profile, &idle, frame_time(frame));
                assert!(
                    angle_delta(controls.mover.heading, corrected).abs() < 0.0001,
                    "frame {frame} turned off the corrected heading"
                );
            }
        });
    }

    #[test]
    fn q_1560_a_standing_approach_turns_smoothly_and_a_click_move_keeps_its_line() {
        with_approach_world(|controls, world, profile| {
            let idle = RoutedInput::default();
            step(controls, world, profile, &idle, frame_time(1));
            let start = controls.mover.position;
            // In reach but behind: no chase starts, and the turn is the smooth one (INP-063).
            let target = start - facing(controls.mover.heading) * 0.3;
            let wanted = bearing(start, target);
            let rate = controls.settings.smooth_turn_rate * FRAME_DT;
            for frame in 2..=20 {
                approach(controls, target, 0.5);
                let before = controls.mover.heading;
                step(controls, world, profile, &idle, frame_time(frame));
                assert!(controls.follow.is_none());
                assert_eq!(controls.mover.mode, Mode::Stopped);
                assert_eq!(controls.mover.position, start);
                let turned = angle_delta(controls.mover.heading, before).abs();
                let remaining = angle_delta(wanted, before).abs();
                assert!(
                    (turned - rate.min(remaining)).abs() < 0.0001,
                    "frame {frame} turned {turned} rad"
                );
            }
            assert!(angle_delta(controls.mover.heading, wanted).abs() < 0.0001);

            // A click move is not standing: the approach turn leaves its line alone.
            let heading = controls.mover.heading;
            controls.mover.destination = Some(start + facing(heading) * 5.0);
            controls.mover.mode = Mode::Run;
            for frame in 21..=24 {
                let behind = controls.mover.position - facing(heading) * 0.3;
                approach(controls, behind, 0.5);
                step(controls, world, profile, &idle, frame_time(frame));
                assert!(controls.follow.is_none());
                assert!(angle_delta(controls.mover.heading, heading).abs() < 0.0001);
                let along = xz(controls.mover.position - start);
                assert!(angle_delta(along.x.atan2(along.y), heading).abs() < 0.0001);
            }
        });
    }

    #[test]
    fn q_1562_chase_start_and_arrival_stay_horizontal() {
        for sign in [1.0f32, -1.0] {
            with_approach_world(|controls, world, profile| {
                let idle = RoutedInput::default();
                step(controls, world, profile, &idle, frame_time(1));
                let start = controls.mover.position;
                let ahead = facing(controls.mover.heading);
                // Within horizontal reach, 1 m and 20 m above or below: no chase starts, however
                // far the 3-D centre distance (Q-1295, Q-1562).
                for height in [1.0, 20.0] {
                    approach(controls, start + ahead * 0.4 + Vec3::Y * height * sign, 0.5);
                    assert!(controls.follow.is_none(), "chase started {height} m off");
                }
                // Beyond horizontal reach at the same height: it does.
                approach(controls, start + ahead * 0.6, 0.5);
                assert!(
                    controls
                        .follow
                        .is_some_and(|follow| follow.chase && follow.target == APPROACH_TARGET)
                );
                controls.stop_chase();

                // A target on a ledge 20 m up (or down) is reached, at the horizontal reach.
                let target = start + ahead * 3.0 + Vec3::Y * 20.0 * sign;
                let mut reached = false;
                for frame in 2..=40 {
                    approach(controls, target, 0.5);
                    if step(controls, world, profile, &idle, frame_time(frame))
                        .reached_follow_target
                        .is_some()
                    {
                        reached = true;
                        break;
                    }
                    assert!(xz(target - controls.mover.position).length() > 0.5);
                }
                assert!(reached, "the chase never arrived");
                assert_eq!(controls.mover.mode, Mode::Stopped);
                // INP-084 (Q-2055): within reach, at most one whole run step inside it.
                let across = xz(target - controls.mover.position).length();
                assert!(
                    across <= 0.5 && across > 0.5 - 4.5 * FRAME_DT,
                    "stopped {across} m away across"
                );
            });
        }
    }

    /// REF-014 (Q-2063): with a capture replay's `chase_stop`, a chase or follow of its target takes whole run steps
    /// along the line until the next would pass the stop distance, and the last is cut to land on it, whether the
    /// distance lies inside the reach or beyond it. A follow of another entity, and one without the override, ends
    /// where INP-084 ends it: on the whole step that brings it within reach (Q-2055).
    #[cfg(feature = "dev")]
    #[test]
    fn q2063_chase_stop_cuts_the_last_step_to_the_capture_distance() {
        const STOP: f32 = 2.11;
        const AWAY: f32 = 8.0;
        let full = 4.5 * FRAME_DT;
        for chase in [true, false] {
            for (reach, stop) in [
                (0.5, Some(APPROACH_TARGET)),
                (3.0, Some(APPROACH_TARGET)),
                (0.5, None),
                (3.0, None),
                (3.0, Some(APPROACH_TARGET + 1)),
            ] {
                let case = format!("chase {chase}, reach {reach}, stop for {stop:?}");
                with_approach_world(|controls, world, profile| {
                    let idle = RoutedInput::default();
                    controls.set_chase_stop(stop.map(|id| (id, STOP)));
                    let start = controls.mover.position;
                    let target = start + facing(controls.mover.heading) * AWAY;
                    if !chase {
                        controls.follow(APPROACH_TARGET, reach);
                    }
                    let mut whole = 0;
                    let mut last = None;
                    for frame in 1..=60 {
                        if chase {
                            approach(controls, target, reach);
                        }
                        let before = controls.mover.position;
                        let result = step(controls, world, profile, &idle, frame_time(frame));
                        let travel = xz(controls.mover.position - before).length();
                        if result.reached_follow_target.is_some() {
                            last = Some(travel);
                            break;
                        }
                        assert!(
                            (travel - full).abs() < 0.0001,
                            "{case}: frame {frame} travelled {travel} m, not the whole {full} m step"
                        );
                        whole += 1;
                    }
                    let last = last.unwrap_or_else(|| panic!("{case}: the chase never ended"));
                    assert_eq!(controls.mover.mode, Mode::Stopped, "{case}");
                    assert!(controls.follow.is_none(), "{case}");
                    let line = xz(target - start) / AWAY;
                    let along = xz(controls.mover.position - start);
                    let off = (along.x * line.y - along.y * line.x).abs();
                    assert!(off < 0.0001, "{case}: ended {off} m off the line");
                    let left = xz(target - controls.mover.position).length();
                    if stop == Some(APPROACH_TARGET) {
                        assert!((left - STOP).abs() <= 0.002, "{case}: ended {left} m away");
                        // 5.89 m to close at 0.225 m a step: 26 whole steps, then a cut one of 0.04 m.
                        assert_eq!(whole, ((AWAY - STOP) / full) as u32, "{case}");
                        assert!(last > 0.0 && last < full - 0.1, "{case}: last step {last} m");
                    } else {
                        assert!(
                            left <= reach && left > reach - full,
                            "{case}: ended {left} m away"
                        );
                        assert!((last - full).abs() < 0.0001, "{case}: last step {last} m");
                    }
                });
            }
        }
    }

    #[test]
    fn q_1540_back_press_checks_for_click_moving_or_following_before_starting() {
        for (view, click_moving, following, start) in [
            ("orbit", false, false, true),
            ("orbit", true, false, false),
            ("orbit", false, true, false),
            ("behind", false, false, true),
        ] {
            let (profile, mut controls) = setup();
            controls.camera.restore_view(&profile, Some(view));
            let world = Ground(Some(4.70));
            assert!(controls.ground_placement(&world, 0.0, false));
            if click_moving {
                controls.mover.destination = Some(Vec3::new(2.0, 4.70, 10.0));
                controls.mover.mode = Mode::Run;
            }
            if following {
                controls.set_follow_positions([(2, Vec3::new(2.0, 4.70, 10.0))].into_iter());
                controls.follow(2, 0.5);
            }
            let mut result = FrameResult::default();
            let outcome = controls.move_input(
                &world,
                &profile,
                &RoutedInput::default(),
                FrameTime {
                    number: 1,
                    now: 0.05,
                    dt: 0.05,
                    clamped: false,
                    fixed: true,
                },
                &mut Step {
                    dt: 0.05,
                    travel_limit: None,
                    zone: 1,
                    gm: false,
                    speed_factor: 1.0,
                    gm_turbo: false,
                    free_move_factor: 0.0,
                    body: controls.body,
                },
                PixelSize {
                    width: 800,
                    height: 600,
                },
                PlayerActions {
                    toggle_run: false,
                    sit: false,
                    next_view: false,
                    left: false,
                    right: false,
                    auto_run: false,
                    forward: false,
                    back: true,
                    gated: false,
                    left_held: false,
                },
                &mut result,
            );
            assert_eq!(
                outcome.start, start,
                "{view}, click-moving={click_moving}, following={following}"
            );
            assert_eq!(controls.mover.mode, Mode::Back);
            assert!(controls.mover.destination.is_none());
            assert!(controls.follow.is_none());
            assert_eq!(result.cancel_auto_attack, view == "orbit");
        }
    }

    /// One frame's movement keys: their own states (`keys`), the routed actions the bindings would
    /// give (none behind a closed gate), and the routed left button.
    fn movement(keys: MovementKeys, presses: &[&str], left_in_world: bool) -> RoutedInput {
        let mut actions: Vec<String> = presses.iter().map(|&name| name.into()).collect();
        if !keys.gated {
            for (down, name) in [(keys.forward, "move_forward"), (keys.back, "move_back")] {
                if down {
                    actions.push(name.into());
                }
            }
        }
        let mut input = RoutedInput {
            actions,
            world_handlers: true,
            movement: Some(keys),
            ..Default::default()
        };
        input.mouse.left.held = left_in_world;
        input
    }

    fn modes(result: &FrameResult) -> Vec<MoveMode> {
        result
            .messages
            .iter()
            .filter_map(|message| match message {
                ClientMessage::MoveInput { mode, .. } => Some(*mode),
                _ => None,
            })
            .collect()
    }

    const W: MovementKeys = MovementKeys {
        forward: true,
        back: false,
        auto_run: false,
        gated: false,
        left: false,
    };
    const NONE: MovementKeys = MovementKeys { forward: false, ..W };

    #[test]
    fn q_1591_a_chat_line_opened_while_running_keeps_the_run() {
        let (profile, mut controls) = setup();
        let world = Ground(Some(4.70));
        let run = 4.5 * FRAME_DT;
        for frame in 1..=80 {
            let now = frame_time(frame);
            // W held from the start; Enter at 1 s opens the chat line (the gate closes); W is let
            // go at 1.5 s; the line is sent at 3 s (the gate opens).
            let keys = MovementKeys {
                forward: now < 1.5 - 1e-6,
                gated: (1.0 - 1e-6..3.0 - 1e-6).contains(&now),
                ..NONE
            };
            let before = controls.mover.position;
            let result = step(&mut controls, &world, &profile, &movement(keys, &[], false), now);
            if (1.0 - 1e-6..=3.2).contains(&now) {
                assert!(
                    !modes(&result).contains(&MoveMode::Stop),
                    "a stop at {now} s: {:?}",
                    result.messages
                );
                assert!(!result.cancel_auto_attack, "auto-attack cancelled at {now} s");
            }
            if frame > 1 {
                let travel = xz(controls.mover.position - before).length();
                assert!((travel - run).abs() < 1e-4, "{travel} m at {now} s");
            }
        }
        assert_eq!(controls.mover.mode, Mode::Run);
    }

    #[test]
    fn q_1591_escape_closing_a_window_while_running_neither_stops_nor_restarts() {
        let (profile, mut controls) = setup();
        controls.camera.restore_view(&profile, Some("orbit"));
        assert!(controls.camera.click_to_move(&profile));
        let world = Ground(Some(4.70));
        // Running with W; auto-attack is switched on after the press frame cancelled it.
        assert!(step(&mut controls, &world, &profile, &movement(W, &[], false), 0.05).cancel_auto_attack);
        for frame in 2..=40 {
            let now = frame_time(frame);
            // Escape at 1 s closes a window: the UI took a key, closing the gate until 1.5 s,
            // while W stays down throughout.
            let keys = MovementKeys {
                gated: (1.0 - 1e-6..1.5 - 1e-6).contains(&now),
                ..W
            };
            let result = step(&mut controls, &world, &profile, &movement(keys, &[], false), now);
            assert!(!modes(&result).contains(&MoveMode::Stop), "a stop at {now} s");
            assert!(!result.cancel_auto_attack, "auto-attack cancelled at {now} s");
            assert_eq!(controls.mover.mode, Mode::Run, "at {now} s");
        }
    }

    /// A wall at z = 8 across the whole map.
    struct Wall;

    impl MovementWorld for Wall {
        fn inside(&self, point: Vec2) -> bool {
            point.y < 8.0
        }

        fn terrain_height(&self, _: Vec2) -> Option<f32> {
            Some(4.70)
        }

        fn terrain_allows(&self, _: Vec2, _: Vec2) -> bool {
            true
        }

        fn surface(&self, _: Vec2, _: f32) -> Option<Hit> {
            None
        }

        fn probe(&self, _: Vec3, _: Vec3, _: f32, _: Option<f32>) -> Option<Hit> {
            None
        }
    }

    #[test]
    fn q_1593_a_blocked_click_move_drops_its_destination_so_auto_run_keeps_the_new_heading() {
        let (profile, mut controls) = setup();
        let idle = movement(NONE, &[], false);
        step(&mut controls, &Wall, &profile, &idle, frame_time(1));
        // A click move toward a point beyond the wall, along +z.
        controls.mover.heading = 0.0;
        controls.mover.destination = Some(Vec3::new(2.0, 4.70, 14.0));
        controls.mover.mode = Mode::Run;
        let mut frame = 2;
        while controls.mover.mode != Mode::Stopped {
            step(&mut controls, &Wall, &profile, &idle, frame_time(frame));
            frame += 1;
            assert!(frame < 60, "the wall never blocked");
        }
        assert!(
            controls.mover.destination.is_none(),
            "the blocked stop ends the click move"
        );
        assert!(controls.follow.is_none());
        let blocked = controls.mover.position;
        // D turns the player past the wall's line, away from it; E then runs along that heading.
        let right = movement(NONE, &["turn_right"], false);
        while angle_delta(controls.mover.heading, -1.8).abs() > 0.06 {
            step(&mut controls, &Wall, &profile, &right, frame_time(frame));
            frame += 1;
        }
        let heading = controls.mover.heading;
        step(
            &mut controls,
            &Wall,
            &profile,
            &movement(NONE, &["auto_run"], false),
            frame_time(frame),
        );
        for _ in 0..20 {
            frame += 1;
            let result = step(&mut controls, &Wall, &profile, &idle, frame_time(frame));
            assert!(!modes(&result).contains(&MoveMode::Stop));
        }
        assert_eq!(controls.mover.mode, Mode::Run);
        assert!(controls.mover.auto_run);
        assert_eq!(controls.mover.heading, heading);
        let along = xz(controls.mover.position - blocked);
        assert!(along.length() > 4.0, "ran {along:?}");
        assert!(angle_delta(along.x.atan2(along.y), heading).abs() < 1e-3);
    }

    #[test]
    fn q_1596_a_left_hold_on_a_window_keeps_w_from_stopping_or_starting() {
        let (profile, mut controls) = setup();
        let world = Ground(Some(4.70));
        let drag = MovementKeys { left: true, ..W };
        step(
            &mut controls,
            &world,
            &profile,
            &movement(W, &[], false),
            frame_time(1),
        );
        assert_eq!(controls.mover.mode, Mode::Run);
        // A press on a window's title and a drag: the world sees no left button, the raw one is
        // held; W is let go during the drag.
        for frame in 2..=6 {
            step(
                &mut controls,
                &world,
                &profile,
                &movement(drag, &[], false),
                frame_time(frame),
            );
        }
        for frame in 7..=12 {
            let keys = MovementKeys {
                forward: false,
                ..drag
            };
            let result = step(
                &mut controls,
                &world,
                &profile,
                &movement(keys, &[], false),
                frame_time(frame),
            );
            assert!(!modes(&result).contains(&MoveMode::Stop), "frame {frame}");
            assert_eq!(controls.mover.mode, Mode::Run);
        }

        // Stopped, W pressed during a drag starts nothing.
        let (profile, mut controls) = setup();
        step(
            &mut controls,
            &world,
            &profile,
            &movement(NONE, &[], false),
            frame_time(1),
        );
        let start = controls.mover.position;
        for frame in 2..=6 {
            let keys = MovementKeys {
                forward: frame > 3,
                ..drag
            };
            let result = step(
                &mut controls,
                &world,
                &profile,
                &movement(keys, &[], false),
                frame_time(frame),
            );
            assert!(modes(&result).is_empty(), "frame {frame}: {:?}", result.messages);
            assert_eq!(controls.mover.mode, Mode::Stopped);
        }
        assert_eq!(controls.mover.position, start);
    }

    #[test]
    fn q_1597_e_pressed_during_a_left_hold_in_the_world_does_not_toggle_auto_run() {
        let (profile, mut controls) = setup();
        controls.camera.restore_view(&profile, Some("behind"));
        let world = Ground(Some(4.70));
        let held = MovementKeys { left: true, ..NONE };
        step(
            &mut controls,
            &world,
            &profile,
            &movement(held, &[], true),
            frame_time(1),
        );
        let pressed = MovementKeys {
            auto_run: true,
            ..held
        };
        let result = step(
            &mut controls,
            &world,
            &profile,
            &movement(pressed, &["auto_run"], true),
            frame_time(2),
        );
        step(
            &mut controls,
            &world,
            &profile,
            &movement(held, &[], true),
            frame_time(3),
        );
        assert!(modes(&result).is_empty());
        assert!(!controls.mover.auto_run);
        assert_eq!(controls.mover.mode, Mode::Stopped);
    }

    /// INP-095, INP-097 (MCH-020): a stop that the server already knows of is not reported again; a placed player
    /// standing still sends nothing, a moving one one stop report, and a second stop nothing.
    #[test]
    fn inp_095_stop_once_sends_no_second_stop_report() {
        let (profile, mut controls) = setup();
        let world = Ground(Some(4.70));
        step(
            &mut controls,
            &world,
            &profile,
            &movement(NONE, &[], false),
            frame_time(1),
        );
        let mut messages = Vec::new();
        controls.stop_once(1.0, &mut messages);
        assert!(messages.is_empty(), "standing where it was placed");
        step(
            &mut controls,
            &world,
            &profile,
            &movement(NONE, &["auto_run"], false),
            frame_time(2),
        );
        assert_ne!(controls.mover.mode, Mode::Stopped);
        controls.stop_once(2.0, &mut messages);
        assert!(matches!(
            messages.as_slice(),
            [ClientMessage::MoveInput {
                mode: MoveMode::Stop,
                ..
            }]
        ));
        assert_eq!(controls.mover.mode, Mode::Stopped);
        messages.clear();
        controls.stop_once(2.1, &mut messages);
        assert!(messages.is_empty(), "never two stop reports in a row");
    }

    #[test]
    fn q_1599_starting_auto_run_keeps_the_hide_on_move_windows_and_w_closes_them() {
        let (profile, mut controls) = setup();
        let world = Ground(Some(4.70));
        step(
            &mut controls,
            &world,
            &profile,
            &movement(NONE, &[], false),
            frame_time(1),
        );
        let result = step(
            &mut controls,
            &world,
            &profile,
            &movement(NONE, &["auto_run"], false),
            frame_time(2),
        );
        assert!(controls.mover.auto_run);
        assert!(!result.close_move_windows, "auto-run keeps the menus open");
        let result = step(
            &mut controls,
            &world,
            &profile,
            &movement(W, &[], false),
            frame_time(3),
        );
        assert!(result.close_move_windows, "W closes them");
    }

    #[test]
    fn q_1598_toggle_run_flips_the_run_mode_during_the_own_skill_action() {
        let source = cs_profile::MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name = 'busy-test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['skills']",
            )
            .with("profile/skills.toml", "busy_through_action = true");
        let profile = Profile::load(
            &source.with_deferred_references(),
            &profile_schema().unwrap(),
            &engine_tables().unwrap(),
        )
        .unwrap();
        let (_, mut controls) = setup();
        let world = Ground(Some(4.70));
        step(
            &mut controls,
            &world,
            &profile,
            &movement(NONE, &[], false),
            frame_time(1),
        );
        assert!(controls.mover.running);
        controls.mover.locks.casting = true;
        assert!(controls.cast_holds_keys(&profile));
        step(
            &mut controls,
            &world,
            &profile,
            &movement(NONE, &["toggle_run"], false),
            frame_time(2),
        );
        assert!(!controls.mover.running, "T turned run mode off during the cast");
    }

    /// SKC-057 (Q-2334): every change of the movement state in a frame's movement is reported, whatever its cause: a
    /// follow's start from standing, `toggle_run` between running and walking, the follow's reach and a stun's stop.
    /// Following on, and `toggle_run` or a held key's frames that leave the state as it was, report none.
    #[test]
    fn q2334_every_change_of_the_movement_state_is_reported() {
        let (profile, mut controls) = setup();
        let world = Ground(Some(4.70));
        let idle = RoutedInput::default();
        let toggle = movement(NONE, &["toggle_run"], false);
        let mut frame = 0;
        let mut next = |controls: &mut WorldControls, input: &RoutedInput| {
            frame += 1;
            let result = step(controls, &world, &profile, input, frame_time(frame));
            (result.movement_changed, controls.mover.mode)
        };
        assert_eq!(next(&mut controls, &idle), (false, Mode::Stopped));
        assert!(controls.mover.running);
        controls.set_follow_positions([(2, Vec3::new(2.0, 4.70, 13.0))].into_iter());
        controls.follow(2, 0.5);
        assert_eq!(
            next(&mut controls, &idle),
            (true, Mode::Run),
            "the follow's start"
        );
        assert_eq!(next(&mut controls, &idle), (false, Mode::Run), "following on");
        assert_eq!(
            next(&mut controls, &toggle),
            (true, Mode::Walk),
            "running to walking"
        );
        assert_eq!(
            next(&mut controls, &idle),
            (false, Mode::Walk),
            "following on, walking"
        );
        let here = controls.mover.position;
        controls.set_follow_positions([(2, here)].into_iter());
        assert_eq!(
            next(&mut controls, &idle),
            (true, Mode::Stopped),
            "the follow's reach"
        );
        assert_eq!(
            next(&mut controls, &toggle),
            (false, Mode::Stopped),
            "toggle_run standing"
        );
        assert!(controls.mover.running);
        assert_eq!(next(&mut controls, &movement(W, &[], false)), (true, Mode::Run));
        assert_eq!(
            next(&mut controls, &movement(W, &[], false)),
            (false, Mode::Run),
            "held"
        );
        controls.mover.locks.stunned = true;
        assert_eq!(
            next(&mut controls, &movement(W, &[], false)),
            (true, Mode::Stopped),
            "the stun's stop"
        );
    }

    /// SKC-057, ENT-060 (Q-2289): each frame reports the player's movement command and whether it changed the
    /// movement state; during the own main cast under `busy_through_action` a key held since before it gives no
    /// command and leaves the cast's stop standing, while a release, a fresh press and `auto_run` act.
    #[test]
    fn skc_057_movement_commands_report_a_state_change_and_held_keys_give_none_during_the_cast() {
        let source = cs_profile::MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name = 'busy-test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['skills']",
            )
            .with("profile/skills.toml", "busy_through_action = true");
        let profile = Profile::load(
            &source.with_deferred_references(),
            &profile_schema().unwrap(),
            &engine_tables().unwrap(),
        )
        .unwrap();
        let (_, mut controls) = setup();
        let world = Ground(Some(4.70));
        let command = |auto_run, changed| Some(MovementCommand { auto_run, changed });
        let mut frame = 0;
        let mut next = |controls: &mut WorldControls, keys, presses: &[&str]| {
            frame += 1;
            step(
                controls,
                &world,
                &profile,
                &movement(keys, presses, false),
                frame_time(frame),
            )
            .movement
        };
        assert_eq!(next(&mut controls, NONE, &[]), None);
        assert_eq!(
            next(&mut controls, W, &[]),
            command(false, true),
            "the press starts the run"
        );
        assert_eq!(
            next(&mut controls, W, &[]),
            command(false, false),
            "held, a command each frame"
        );

        controls.mover.locks.casting = true;
        controls.stop_with_report(frame_time(3), &mut Vec::new());
        assert_eq!(
            next(&mut controls, W, &[]),
            None,
            "held from before the cast: no command"
        );
        assert_eq!(controls.mover.mode, Mode::Stopped, "the cast's stop stands");
        assert_eq!(
            next(&mut controls, NONE, &[]),
            command(false, false),
            "its release stops, already stopped"
        );
        assert_eq!(
            next(&mut controls, W, &[]),
            command(false, true),
            "a press during the cast acts"
        );
        assert_ne!(controls.mover.mode, Mode::Stopped);
        assert_eq!(
            next(&mut controls, NONE, &[]),
            command(false, true),
            "a release while running stops"
        );
        assert_eq!(next(&mut controls, NONE, &["auto_run"]), command(true, true));
        assert!(controls.mover.auto_run);
    }

    /// SKC-051, SKC-057 (Q-2537): a cast with a cast time stopped the player with its own stop, so a key held since
    /// before its trigger is a movement command on the next frame, once, and a press for the cast's cancel; on the
    /// stop's own frame it gives none. Later frames of the held key give none while the cast holds the keys.
    #[test]
    fn skc_057_q_2537_a_key_held_through_a_casts_own_stop_is_a_command_on_the_next_frame() {
        let source = cs_profile::MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name = 'busy-test'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['skills']",
            )
            .with("profile/skills.toml", "busy_through_action = true");
        let profile = Profile::load(
            &source.with_deferred_references(),
            &profile_schema().unwrap(),
            &engine_tables().unwrap(),
        )
        .unwrap();
        let (_, mut controls) = setup();
        let world = Ground(Some(4.70));
        let held = |controls: &mut WorldControls, frame| {
            step(
                controls,
                &world,
                &profile,
                &movement(W, &[], false),
                frame_time(frame),
            )
        };
        held(&mut controls, 1);
        held(&mut controls, 2);
        assert_ne!(controls.mover.mode, Mode::Stopped, "running");

        controls.mover.locks.casting = true;
        let mut stop = Vec::new();
        controls.stop_for_skill(frame_time(3), &mut stop);
        assert!(matches!(
            stop.as_slice(),
            [ClientMessage::MoveInput {
                mode: MoveMode::Stop,
                ..
            }]
        ));
        let own_frame = held(&mut controls, 3);
        assert_eq!(own_frame.movement, None, "the stop's own frame: no command");
        assert!(!own_frame.movement_press);
        assert_eq!(controls.mover.mode, Mode::Stopped);
        let next = held(&mut controls, 4);
        assert_eq!(
            next.movement,
            Some(MovementCommand {
                auto_run: false,
                changed: true,
            }),
            "the next frame: the held key's command starts the run"
        );
        assert!(next.movement_press, "and fails the cast as a press does");
        assert_ne!(controls.mover.mode, Mode::Stopped);
        let after = held(&mut controls, 5);
        assert_eq!(after.movement, None, "once");
        assert!(!after.movement_press);
    }

    #[test]
    fn t_inp_097_first_step_with_geometry_grounds_before_report_and_camera() {
        let (profile, mut controls) = setup();
        let input = RoutedInput {
            actions: vec!["move_forward".into()],
            world_handlers: true,
            ..Default::default()
        };
        let sent = controls.mover.position;
        let mut provisional = Camera::default();
        controls.build_camera(&Ground(None), &profile, None, &mut provisional);
        let waiting = step(&mut controls, &Ground(None), &profile, &input, 0.05);
        assert!(waiting.messages.is_empty());
        assert_eq!(controls.mover.position, sent);
        assert_eq!(controls.mover.mode, Mode::Stopped);

        let grounded_y = 4.7412;
        let world = Ground(Some(grounded_y));
        let placed = step(&mut controls, &world, &profile, &input, 0.10);
        assert!(matches!(
            placed.messages.as_slice(),
            [ClientMessage::MoveInput { seq: 0, position, heading, .. }]
                if *position == sent.with_y(grounded_y).to_array() && *heading == 0.75
        ));
        assert_eq!(controls.reports.position, sent.with_y(grounded_y));
        assert_ne!(xz(controls.mover.position), xz(sent));
        assert_eq!(controls.mover.position.y, grounded_y);
        let mut camera = Camera::default();
        controls.build_camera(&world, &profile, None, &mut camera);
        assert!((camera.target.y - provisional.target.y - (grounded_y - sent.y)).abs() < 0.0001);
    }

    #[test]
    fn t_inp_097_loaded_placement_resets_report_state_without_a_stop_report() {
        let (profile, mut controls) = setup();
        let world = Ground(Some(4.0));
        controls.teleport([5.0, 4.70, 6.0], 1.0, 0.05);
        assert!(controls.ground_placement(&world, 0.05, true));
        assert_eq!(controls.reports.position, Vec3::new(5.0, 4.0, 6.0));
        assert_eq!(controls.reports.heading, 1.0);
        assert_eq!(controls.reports.last_time, 0.05);
        let idle = step(&mut controls, &world, &profile, &RoutedInput::default(), 0.05);
        assert_eq!(idle.messages, [ClientMessage::Target { target: None }]);
    }
}
