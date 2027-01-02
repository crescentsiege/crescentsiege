//! A load bot's play in the world (SRV-010, `examples/load.rs`): it walks to random points of its
//! area at the ground height, strikes the nearest target it may strike, keeps its party
//! ([`crate::party`]) and, for a soak, chats, asks to trade and walks through gates. The
//! [`Walker`] is a state machine with no I/O and no clock of its own: the caller gives it the
//! time, hands it what the server sent and sends the messages it queues
//! ([`Walker::take_messages`]).
//!
//! A bot that dies sends `RespawnRequest` at once and again every [`RESPAWN_RETRY`] until the
//! server places it (WLD-097: a dead player's request is always taken; the server offers no
//! revive in place besides items), then wanders its area again. With `--revive`, revived in the
//! zone of its area but outside the area (the zone's bind or start), it walks back with the
//! walker below and picks a target as soon as it is inside the area again; revived in another
//! zone, it stays there, as a zone change is only through a gate.
//!
//! A hunt lasts while it makes progress: each own strike on the target, or each step that brings
//! the bot nearer to it than it has been, renews it for [`HUNT_LIMIT`]. It ends after
//! [`HUNT_LIMIT`] with neither (the bot then leaves the target alone for as long), on a refused
//! step, or when the target is dead or gone, so a boss of millions of hit points is struck until
//! it falls.
//!
//! A bot never retries a refused step (engine #79). It tests each step as the server does when
//! it has the release ([`Ground::step`]). When a step is refused all the same (a correction, or
//! its own test), it walks on in another direction, more than a right angle from each direction
//! refused at that point, and plans later walks clear of the points where it was refused. After
//! [`REST_AFTER`] refusals in a row at one point it stands still for a while and walks back the
//! way it came; after [`WINDOW_CORRECTIONS`] corrections within [`CORRECTION_WINDOW`] it stands
//! still, so the server's count of repeated corrections (WLD-012) never makes it a suspect. A
//! correction of a step sent before the bot applied the previous one changes nothing: that step
//! was in flight.
//!
//! It strikes from where the server's reach test passes (WLD-080): it closes on its target to
//! `combat.approach_margin` inside the server's reach with its own `SelfStats.attack_reach`, and
//! steps in and sends `AttackStart` again when no strike of its own has come for
//! `combat.stall_intervals` attack intervals (INP-063, INP-064, Q-1753).
//!
//! **Area** (engine #93). A bot picks targets whose body reaches into its area (a large boss
//! whose centre lies outside it included). Any placement by the server that the bot did not walk
//! into (a GM `summon`, a teleport or zone change the server sends) centres the area on the new
//! point, in the new zone, with the same half-widths ([`LoadArgs::placed_area`]): the bot fights
//! there, and with `--revive` walks back there.
//!
//! **Roles** (engine #93, [`crate::skills`]). While in reach of its target the bot casts its
//! `--skill`s in turn every `--skill-interval`; every interval it first casts its next `--heal`
//! at the party member (or itself) with the lowest hp fraction under `--heal-below`, when there
//! is one. It stands still while a main cast of its own runs. `--skill-tabs` spends its free
//! skill points. Each cast's answer is logged as `cast <skill> at <target>: <result>`.
//!
//! **Event rooms** (engine #261, [`crate::event`]). In a room the bot strikes its [`Goals`] instead of `--targets`,
//! wherever they are in view: an objective or the nearest enemy first by its role. It walks on the walkable NPCs in
//! view (ZON-105, [`crate::surfaces`]): each step is tested with their faces as the server tests it, a leaning one
//! (ENT-084) is taken as solid only half a second after its lean's time, and in a room a step that drops more than
//! [`ROOM_DROP`] is not taken, so a bot waits at a gap whose bridge is not down yet instead of walking into it. A
//! correction within a walkable NPC's circle is counted apart. After a respawn it walks back to where it last fought.
//! When the result is in it stands still (ROM-032). Outside a room, in an event run, it strikes nothing.
//!
//! **Repairs** (engine #240, [`crate::repair`], `--repair`, off by default). After the plan's
//! strikes of its own the bot walks to the nearest repair NPC in view, opens its repair window
//! through the NPC's menu and repairs each item its copy shows worn, at the price worked out from
//! that copy; then it fights again. With no such NPC in view it fights on and looks again.

use std::collections::{BTreeMap, VecDeque};
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};
use std::sync::Arc;
use std::time::Duration;

use cs_proto::{
    AttackStart, AttackStop, ChatChannel, ChatSend, ClientMessage, EnterWorld, EntityId, EntityKind,
    EntitySpawn, MoveCorrection, MoveInput, MoveMode, RespawnRequest, SelfStats, ServerMessage, SkillCast,
    TradeAnswer, TradeAsk, TradeDecide, TradePhase, entity_state_bits,
};

use crate::event::Goals;
use crate::ground::Ground;
use crate::load::{self, Area, LoadArgs, Rng};
use crate::party::Party;
use crate::reach::Reach;
use crate::repair::{Need, REPAIR_REACH, RepairBook, Repairer};
use crate::skills::{self, Caster, Members, Rotation, SkillBook, SkillCount, SkillTabs};
use crate::surfaces::Copies;

/// The client's report interval while moving (INP-095): the walker acts once per interval.
pub const REPORT: Duration = Duration::from_millis(100);
/// A bot gives up a target after this long without striking it or getting nearer to it.
pub const HUNT_LIMIT: Duration = Duration::from_secs(30);
/// A bot that has not reached a gate in this time walks on.
pub const TRAVEL_LIMIT: Duration = Duration::from_secs(60);
/// The farthest player a bot asks to trade.
pub const TRADE_REACH: f32 = 6.0;
/// The time between respawn requests while dead.
pub const RESPAWN_RETRY: Duration = Duration::from_secs(3);
/// Refusals of a bot's steps within this distance of the first of them are at one point.
pub const REFUSAL_RADIUS: f32 = 1.0;
/// After this many refusals in a row at one point a bot stands still for [`REST`] before it walks
/// on elsewhere.
pub const REST_AFTER: u32 = 2;
/// How long a bot stands still after [`REST_AFTER`] refusals at one point; each further refusal
/// there doubles it, up to [`REST_LIMIT`].
pub const REST: Duration = Duration::from_secs(3);
pub const REST_LIMIT: Duration = Duration::from_secs(30);
/// A bot corrected [`WINDOW_CORRECTIONS`] times within this span stands still until the first of
/// them is this long ago: WLD-012 counts repeated corrections within `move.suspect_window` (10 s)
/// and suspects a character at `move.suspect_count` (5).
pub const CORRECTION_WINDOW: Duration = Duration::from_secs(10);
pub const WINDOW_CORRECTIONS: usize = 3;
/// The attack interval a bot assumes until the server sends `SelfStats.attack_interval`.
pub const ATTACK_INTERVAL: Duration = Duration::from_secs(2);
/// How much nearer than its closest yet a hunting bot must get to renew the hunt.
const CLOSER: f32 = 0.1;
/// The earlier refusal points a bot remembers in a zone.
const WALLS: usize = 16;
/// Within this distance of the point of its last refusals a bot picks only goals that lead away
/// from the directions refused there, and no nearer ones.
const NEAR: f32 = 2.0 * REFUSAL_RADIUS;
/// Random goals a bot tries for one that leads away from the directions refused at its point.
const GOAL_TRIES: usize = 48;
/// The run reports a bot keeps: their headings name a refused step, their points the way back.
const TRAIL: usize = 32;
/// How far back along its own trail a bot walks after [`REST_AFTER`] refusals at one point.
const BACK: f32 = 2.0;
/// In an event room a bot takes no step that drops more than this: it waits at a gap for its bridge.
pub const ROOM_DROP: f32 = 3.0;

/// What a walker did and saw since its tally was last taken.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tally {
    pub moves: u64,
    pub corrections: u64,
    /// Of those, the corrections within a walkable NPC's circle (ZON-105).
    pub surface_corrections: u64,
    pub attacks: u64,
    /// The bot's own strikes (`AttackResult` with it as the attacker).
    pub strikes: u64,
    /// Of those, the strikes on players.
    pub player_strikes: u64,
    pub kills: u64,
    pub deaths: u64,
    pub respawns: u64,
    pub casts: u64,
    pub cast_failures: u64,
    /// Casts, fires and refusals by skill.
    pub skills: BTreeMap<u32, SkillCount>,
    /// Zone changes and in-zone gate trips ended by the server placing the bot.
    pub travels: u64,
    /// GM moves: a teleport or zone change the bot did not walk into.
    pub summons: u64,
    pub chats: u64,
    pub trade_asks: u64,
    /// Repairs answered `ok` (`--repair`); refusals are errors.
    pub repairs: u64,
    /// How trades ended, by `TradeState` reason.
    pub trades: Vec<String>,
    pub errors: Vec<String>,
    /// Lines for the log: deaths, revives, placements, party events, casts and skill point
    /// spends, in order.
    pub events: Vec<String>,
}

/// An entity the bot has in view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Seen {
    pub kind: EntityKind,
    pub template: u32,
    pub nation: u8,
    pub position: [f32; 3],
    pub dead: bool,
    /// The radius the server's reach test uses for an NPC or monster (`EntitySpawn.reach_radius`);
    /// `None` for a player, whose radius is `combat.player_radius`.
    pub radius: Option<f32>,
}

impl Seen {
    pub fn of(spawn: &EntitySpawn) -> Self {
        Self {
            kind: spawn.kind,
            template: spawn.template,
            nation: spawn.nation,
            position: spawn.position,
            dead: spawn.state & entity_state_bits::DEAD != 0,
            radius: spawn.reach_radius,
        }
    }
}

/// What the walker is doing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    /// Walking to a point of the area.
    Wander([f32; 3]),
    /// Closing on a target and striking it, until the time given.
    Hunt { target: EntityId, until: Duration },
    /// Walking into the zone's gate, until the time given.
    Travel { goal: [f32; 3], until: Duration },
}

/// How one step went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Moving,
    Arrived,
    /// The server would refuse the step (no ground there, or a wall on the way): the bot did not
    /// move.
    Blocked,
}

/// The refusals in a row at one point (engine #79): where the first was, how many there have
/// been within [`REFUSAL_RADIUS`] of it, and the headings refused there.
#[derive(Debug, Clone, Default, PartialEq)]
struct Refusals {
    at: Option<[f32; 3]>,
    count: u32,
    headings: Vec<f32>,
}

/// The horizontal distance from `point` to the segment from `a` to `b`.
fn segment_distance(a: [f32; 3], b: [f32; 3], point: [f32; 3]) -> f32 {
    let (dx, dz) = (b[0] - a[0], b[2] - a[2]);
    let length = dx * dx + dz * dz;
    let t = if length > 0.0 {
        (((point[0] - a[0]) * dx + (point[2] - a[2]) * dz) / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    load::distance([a[0] + dx * t, 0.0, a[2] + dz * t], point)
}

/// The angle between two headings, 0 to π.
fn turn(a: f32, b: f32) -> f32 {
    ((a - b + PI).rem_euclid(TAU) - PI).abs()
}

/// Whether `later` is a newer sequence number than `earlier` (WLD-010's wrapping order).
fn newer(later: u16, earlier: u16) -> bool {
    (1..=32767).contains(&later.wrapping_sub(earlier))
}

/// Where and as what a bot entered the world (`EnterWorld`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entered {
    pub me: EntityId,
    pub nation: u8,
    pub zone: u16,
    pub position: [f32; 3],
    pub tick: u32,
    pub tick_rate: u16,
    pub dead: bool,
}

impl Entered {
    pub fn of(enter: &EnterWorld) -> Self {
        Self {
            me: enter.entity,
            nation: enter.self_state.nation,
            zone: enter.zone,
            position: enter.position,
            tick: enter.tick,
            tick_rate: enter.tick_rate,
            dead: enter.self_state.hp == 0,
        }
    }
}

/// One bot's state in the world. See the module documentation.
pub struct Walker {
    pub index: usize,
    pub me: EntityId,
    /// The character's nation, from `EnterWorld`.
    pub nation: u8,
    pub zone: u16,
    pub position: [f32; 3],
    pub area: Area,
    pub mode: Mode,
    pub dead: bool,
    /// Entities in view by ID: monsters, NPCs and players.
    pub seen: BTreeMap<EntityId, Seen>,
    pub attacking: Option<EntityId>,
    tally: Tally,
    out: Vec<ClientMessage>,
    ground: Option<Arc<dyn Ground>>,
    rng: Rng,
    seq: u16,
    /// The server tick at a time, and the tick rate (INP-095).
    tick: (u32, u16, Duration),
    moving: bool,
    next_respawn: Duration,
    next_skill: Duration,
    next_chat: Option<Duration>,
    next_trade: Option<Duration>,
    next_travel: Option<Duration>,
    lines: u32,
    /// The heading of the last step the walker took or tried.
    heading: f32,
    /// The last run reports: sequence number, point and heading.
    trail: VecDeque<(u16, [f32; 3], f32)>,
    refusals: Refusals,
    /// The earlier points of refusals in the zone, oldest first: walks are planned clear of them.
    walls: VecDeque<Refusals>,
    /// The walker stands still until then.
    rest_until: Option<Duration>,
    /// The times of the corrections within [`CORRECTION_WINDOW`].
    corrected: VecDeque<Duration>,
    /// The last sequence number sent when the last correction was applied: a correction of an
    /// earlier report answers a step sent before the walker stood back at the corrected point.
    corrected_through: Option<u16>,
    /// The release's reach settings (WLD-080, INP-064).
    reach: Reach,
    /// `SelfStats.attack_reach` and `attack_interval` once the server has sent them (Q-1753).
    attack_reach: Option<f32>,
    attack_interval: Option<Duration>,
    /// The last own `AttackResult`, or the last `AttackStart`, whichever is later (INP-063).
    last_swing: Duration,
    /// How much nearer than the approach distance the walker closes after stalls (INP-063).
    step_in: f32,
    /// Targets the walker could not reach, until when it leaves them alone.
    given_up: BTreeMap<EntityId, Duration>,
    /// The bot's party (`--party`).
    party: Option<Party>,
    /// The zone the bot died in, until it is revived.
    died_in: Option<u16>,
    /// Revived outside its area, the bot walks back to it.
    pub returning: bool,
    /// The hunted target and the nearest the bot has been to it: getting nearer renews the hunt.
    closest: Option<(EntityId, f32)>,
    /// The bot's casts (`--skill`, `--heal`).
    caster: Caster,
    /// The last `SkillCast.seq` sent.
    cast_seq: u16,
    /// Free skill point spending (`--skill-tabs`).
    tabs: SkillTabs,
    /// The party members' vitals, for heals.
    pub members: Members,
    /// The bot's own hp and hp maximum, and mana, from `SelfStats`.
    pub hp: Option<(u32, u32)>,
    pub mp: Option<u32>,
    /// The repair step (`--repair`).
    repairer: Option<Repairer>,
    /// The walkable NPCs in view (ZON-105).
    copies: Copies,
    /// In an event room: what the bot goes for, and whether the result is in.
    room: Option<Room>,
    /// An event run: outside a room the bot strikes nothing.
    event_run: bool,
    /// The coming zone change is an event's move into or out of a room: not a GM move.
    event_move: bool,
    /// Where the bot last fought: it walks back there after a respawn in a room.
    pub last_fight: Option<[f32; 3]>,
}

/// The walker's event room (engine #261).
#[derive(Debug, Clone, PartialEq)]
struct Room {
    goals: Goals,
    /// The result is in: it stands still (ROM-032).
    hold: bool,
}

impl std::fmt::Debug for Walker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Walker")
            .field("index", &self.index)
            .field("me", &self.me)
            .field("zone", &self.zone)
            .field("position", &self.position)
            .field("mode", &self.mode)
            .field("dead", &self.dead)
            .field("refusals", &self.refusals)
            .field("rest_until", &self.rest_until)
            .finish_non_exhaustive()
    }
}

impl Walker {
    /// A bot that has just entered the world at `now` (the caller's clock) with `entities` in
    /// view (the zone's initial snapshot), walking at the ground heights of `ground` when there is
    /// one. `seed` picks its walk.
    pub fn new(
        index: usize,
        args: &LoadArgs,
        (enter, entities): (Entered, &[EntitySpawn]),
        seed: u64,
        now: Duration,
        ground: Option<Arc<dyn Ground>>,
    ) -> Self {
        let mut walker = Self {
            index,
            me: enter.me,
            nation: enter.nation,
            zone: enter.zone,
            position: enter.position,
            area: args.area_in(enter.zone, enter.position),
            mode: Mode::Wander(enter.position),
            dead: enter.dead,
            seen: BTreeMap::new(),
            attacking: None,
            tally: Tally::default(),
            out: Vec::new(),
            rng: Rng::new(seed),
            seq: 0,
            tick: (enter.tick, enter.tick_rate.max(1), now),
            moving: false,
            next_respawn: now,
            next_skill: now,
            next_chat: None,
            next_trade: None,
            next_travel: None,
            lines: 0,
            heading: 0.0,
            trail: VecDeque::new(),
            refusals: Refusals::default(),
            walls: VecDeque::new(),
            rest_until: None,
            corrected: VecDeque::new(),
            corrected_through: None,
            reach: ground.as_ref().map(|ground| ground.reach()).unwrap_or_default(),
            attack_reach: None,
            attack_interval: None,
            last_swing: now,
            step_in: 0.0,
            given_up: BTreeMap::new(),
            party: None,
            died_in: enter.dead.then_some(enter.zone),
            returning: false,
            closest: None,
            caster: Caster::default(),
            cast_seq: 0,
            tabs: SkillTabs::new(&args.skill_tabs),
            members: Members::default(),
            hp: None,
            mp: None,
            repairer: args.repair.map(Repairer::new),
            copies: Copies::new(ground.as_ref().and_then(|ground| ground.surfaces(enter.zone))),
            room: None,
            event_run: false,
            event_move: false,
            last_fight: None,
            ground,
        };
        walker.see_at(entities, now);
        walker.mode = walker.wander();
        walker.next_chat = walker.after(now, args.chat);
        walker.next_trade = walker.after(now, args.trade);
        walker.next_travel = walker.after(now, args.travel);
        walker
    }

    /// A delay of up to one report interval, so bots report out of step with each other as real
    /// clients do.
    pub fn start_delay(&mut self) -> Duration {
        REPORT.mul_f64(f64::from(self.rng.unit()))
    }

    /// The messages queued since the last call, in order.
    pub fn take_messages(&mut self) -> Vec<ClientMessage> {
        std::mem::take(&mut self.out)
    }

    /// The release's skill data the bot aims its casts by ([`crate::ground::ReleaseGround::skill_book`]).
    pub fn set_skill_book(&mut self, book: Arc<SkillBook>) {
        self.caster = Caster::new(book);
    }

    /// The bot keeps `party` from now on.
    /// The prices the repair step works out (`--repair`, [`crate::ground::ReleaseGround::repair_book`]).
    pub fn set_repair_book(&mut self, book: Arc<RepairBook>) {
        if let Some(repairer) = &mut self.repairer {
            repairer.set_book(book);
        }
    }

    /// The repair step, with `--repair`.
    pub fn repairer(&self) -> Option<&Repairer> {
        self.repairer.as_ref()
    }

    pub fn join_party(&mut self, party: Party) {
        self.party = Some(party);
    }

    /// The bot's party machine, with `--party`.
    pub fn party(&self) -> Option<&Party> {
        self.party.as_ref()
    }

    /// Queues what the party machine queued and logs its lines.
    fn drain_party(&mut self) {
        if let Some(party) = &mut self.party {
            self.out.extend(party.take_messages());
            self.tally.events.extend(party.take_log());
        }
    }

    /// Picks a target in the area to strike, else a point of the area to walk to.
    fn resume(&mut self, args: &LoadArgs, now: Duration) {
        self.mode = match self.pick_target(args) {
            Some(target) => {
                self.step_in = 0.0;
                Mode::Hunt {
                    target,
                    until: now + HUNT_LIMIT,
                }
            }
            None => self.wander(),
        };
    }

    /// The tally since the last call.
    pub fn take_tally(&mut self) -> Tally {
        self.drain_caster();
        std::mem::take(&mut self.tally)
    }

    /// Logs the cast lines and counts of the caster.
    fn drain_caster(&mut self) {
        self.tally.events.extend(self.caster.take_log());
        for (skill, count) in self.caster.take_counts() {
            self.tally.skills.entry(skill).or_default().add(&count);
        }
    }

    /// Takes the entities of a zone's initial snapshot.
    pub fn see(&mut self, entities: &[EntitySpawn]) {
        self.see_at(entities, Duration::ZERO);
    }

    fn see_at(&mut self, entities: &[EntitySpawn], now: Duration) {
        for spawn in entities {
            self.spawned(spawn, now);
        }
    }

    fn spawned(&mut self, spawn: &EntitySpawn, now: Duration) {
        if spawn.id != self.me {
            let seen = Seen::of(spawn);
            if seen.kind != EntityKind::Player {
                self.copies.seen(
                    spawn.id,
                    spawn.template,
                    (spawn.position, spawn.heading),
                    !seen.dead,
                    spawn.state & entity_state_bits::OPEN != 0,
                    now,
                );
            }
            self.seen.insert(spawn.id, seen);
        }
    }

    /// An event run (engine #261): outside a room the bot strikes nothing.
    pub fn set_event_run(&mut self) {
        self.event_run = true;
    }

    /// The coming zone change is an event's move into or out of a room, not a GM move: [`Self::arrive`] keeps the
    /// area for [`Self::enter_room`] or [`Self::leave_room`] to set.
    pub fn expect_event_move(&mut self) {
        self.event_move = true;
    }

    /// In an event room from now on (after [`Self::arrive`]): it goes for `goals` wherever they are in view and walks
    /// in the square of half side `half` around where it arrived.
    pub fn enter_room(&mut self, args: &LoadArgs, now: Duration, goals: Goals, half: f32) {
        self.room = Some(Room { goals, hold: false });
        self.area = Area::around(self.position, half);
        self.given_up.clear();
        self.last_fight = None;
        self.returning = false;
        self.resume(args, now);
    }

    /// The room's result is in (ROM-032): it stops striking and stands still.
    pub fn hold(&mut self, now: Duration) {
        if let Some(room) = &mut self.room {
            room.hold = true;
        }
        self.stop_attack();
        self.stop(now);
        self.mode = Mode::Wander(self.position);
    }

    /// Back from the room (after [`Self::arrive`]): the area of the zone it is in again, and no goals.
    pub fn leave_room(&mut self, args: &LoadArgs) {
        self.room = None;
        self.last_fight = None;
        self.area = args.area_in(self.zone, self.position);
        self.mode = self.wander();
    }

    /// Whether the bot is in an event room.
    pub fn in_room(&self) -> bool {
        self.room.is_some()
    }

    /// The stuck watch found the bot stuck (engine #261): it forgets the targets it gave up and the refusals of its
    /// point and picks a goal afresh, else walks elsewhere.
    pub fn unstick(&mut self, args: &LoadArgs, now: Duration) {
        self.given_up.clear();
        self.rest_until = None;
        self.refusals = Refusals::default();
        self.stop_attack();
        self.resume(args, now);
        if matches!(self.mode, Mode::Wander(_)) {
            self.mode = self.wander();
        }
    }

    /// Whether the bot strikes this entity (`--targets`, `--target-template`).
    pub fn wants(&self, args: &LoadArgs, seen: &Seen) -> bool {
        if seen.dead {
            return false;
        }
        if let Some(room) = &self.room {
            return !room.hold && room.goals.wants(seen);
        }
        if self.event_run {
            return false;
        }
        match seen.kind {
            EntityKind::Monster => {
                args.targets.monsters()
                    && args
                        .target_template
                        .is_none_or(|template| template == seen.template)
            }
            EntityKind::Player => args.targets.players() && seen.nation != self.nation,
            _ => false,
        }
    }

    /// The nearest entity whose body reaches into the walk area (its `reach_radius` around its
    /// centre, engine #93) that the bot strikes and has not given up.
    pub fn pick_target(&self, args: &LoadArgs) -> Option<EntityId> {
        if let Some(room) = &self.room {
            // In a room: its goals wherever they are in view (engine #261).
            if room.hold {
                return None;
            }
            return room.goals.choose(
                self.position,
                self.seen
                    .iter()
                    .filter(|(id, _)| !self.given_up.contains_key(id))
                    .map(|(&id, seen)| (id, seen)),
            );
        }
        let candidates = self
            .seen
            .iter()
            .filter(|(id, seen)| {
                self.area.reaches(seen.position, seen.radius.unwrap_or(0.0))
                    && self.wants(args, seen)
                    && !self.given_up.contains_key(id)
            })
            .map(|(&id, seen)| (id, seen.position));
        load::nearest(self.position, candidates).map(|(id, _)| id)
    }

    /// The reach the server tests the bot's strikes with: its `SelfStats.attack_reach`, else
    /// `--reach`.
    pub fn attack_reach(&self, args: &LoadArgs) -> f32 {
        self.attack_reach.unwrap_or(args.reach)
    }

    /// Takes the hp, mana, reach and attack interval of a `SelfStats` (sent on entry and when
    /// they change, Q-1539, Q-1753); one that leaves the reach or interval out keeps the last
    /// ones.
    pub fn self_stats(&mut self, stats: &SelfStats) {
        self.hp = Some((stats.hp, stats.hp_max));
        self.mp = Some(stats.mp);
        if let Some(reach) = stats
            .attack_reach
            .filter(|reach| reach.is_finite() && *reach >= 0.0)
        {
            self.attack_reach = Some(reach);
        }
        if let Some(interval) = stats
            .attack_interval
            .and_then(|seconds| Duration::try_from_secs_f32(seconds).ok())
        {
            self.attack_interval = Some(interval);
        }
        // Q-1780: the approach also stays inside the centre limit (INP-064).
        self.reach.take_centre_limit(stats.attack_centre_limit);
    }

    /// A walk to a random point of the area clear of the refusals the walker remembers
    /// ([`Self::clearance`] beyond [`REFUSAL_RADIUS`]); near the point of its last refusals, also
    /// more than a right angle from each direction refused there and farther than [`NEAR`]. When
    /// none of the tries is, the one farthest from a refused direction, then clearest.
    fn wander(&mut self) -> Mode {
        let here = self.position;
        let near = self
            .refusals
            .at
            .is_some_and(|at| load::distance(at, here) <= NEAR);
        let mut best: Option<([f32; 3], (f32, f32))> = None;
        for _ in 0..GOAL_TRIES {
            let goal = self.area.random_point(&mut self.rng, here[1]);
            if near && load::distance(here, goal) <= NEAR {
                continue;
            }
            let heading = load::heading(here, goal);
            let away = if near {
                self.refusals
                    .headings
                    .iter()
                    .map(|&refused| turn(heading, refused))
                    .fold(PI, f32::min)
                    .min(FRAC_PI_2 + 0.01)
            } else {
                PI
            };
            let clearance = self.clearance(goal);
            if away > FRAC_PI_2 && clearance > REFUSAL_RADIUS {
                return Mode::Wander(goal);
            }
            if best.is_none_or(|(_, most)| (away, clearance) > most) {
                best = Some((goal, (away, clearance)));
            }
        }
        let goal = best.map_or_else(
            || self.area.random_point(&mut self.rng, here[1]),
            |(goal, _)| goal,
        );
        Mode::Wander(goal)
    }

    /// How near the straight walk from the walker to `goal` passes to a point where its steps
    /// were refused in a direction within a right angle of the walk's; infinite when it passes
    /// none.
    fn clearance(&self, goal: [f32; 3]) -> f32 {
        let here = self.position;
        let heading = load::heading(here, goal);
        self.walls
            .iter()
            .chain(std::iter::once(&self.refusals))
            .filter(|wall| {
                wall.headings
                    .iter()
                    .any(|&refused| turn(heading, refused) <= FRAC_PI_2)
            })
            .filter_map(|wall| wall.at)
            .map(|at| segment_distance(here, goal, at))
            .fold(f32::INFINITY, f32::min)
    }

    /// The point at least [`BACK`] behind the walker on the way it came (its last run reports,
    /// newest first), else the oldest of them; `None` with none.
    fn way_back(&self) -> Option<[f32; 3]> {
        let mut oldest = None;
        for &(_, point, _) in self.trail.iter().rev() {
            if load::distance(point, self.position) >= BACK {
                return Some(point);
            }
            oldest = Some(point);
        }
        oldest.filter(|&point| load::distance(point, self.position) > 0.01)
    }

    /// A step at `heading` was refused, by the server or by the walker's own test of it, with the
    /// walker at its point: it walks on in another direction, more than a right angle from each
    /// refused there. After [`REST_AFTER`] refusals in a row at this point it first stands still,
    /// then walks back the way it came, which the server accepted, unless that way is itself
    /// within 45° of a refused direction.
    fn refused(&mut self, now: Duration, heading: f32) {
        let here = self.position;
        match self.refusals.at {
            Some(at) if load::distance(at, here) <= REFUSAL_RADIUS => {
                self.refusals.count += 1;
                self.refusals.headings.push(heading);
            }
            _ => {
                let earlier = std::mem::replace(
                    &mut self.refusals,
                    Refusals {
                        at: Some(here),
                        count: 1,
                        headings: vec![heading],
                    },
                );
                if earlier.at.is_some() {
                    if self.walls.len() >= WALLS {
                        self.walls.pop_front();
                    }
                    self.walls.push_back(earlier);
                }
            }
        }
        if let Some(extra) = self.refusals.count.checked_sub(REST_AFTER) {
            let rest = REST.saturating_mul(1_u32 << extra.min(8)).min(REST_LIMIT);
            self.rest(now + rest);
            // Not when the way back is itself about a refused direction (it came through a wall
            // that is open only from behind).
            if extra == 0
                && let Some(back) = self.way_back().filter(|&back| {
                    let heading = load::heading(here, back);
                    self.refusals
                        .headings
                        .iter()
                        .all(|&refused| turn(heading, refused) > FRAC_PI_4)
                })
            {
                self.mode = Mode::Wander(back);
                return;
            }
        }
        self.mode = self.wander();
    }

    /// Stands still until `until`, or later if it already does.
    fn rest(&mut self, until: Duration) {
        self.rest_until = Some(self.rest_until.map_or(until, |at| at.max(until)));
    }

    /// The hunt of `target` lasts [`HUNT_LIMIT`] from `now`.
    fn renew(&mut self, now: Duration, target: EntityId) {
        if matches!(self.mode, Mode::Hunt { target: hunted, .. } if hunted == target) {
            self.mode = Mode::Hunt {
                target,
                until: now + HUNT_LIMIT,
            };
        }
    }

    /// Leaves `target` alone for [`HUNT_LIMIT`].
    fn give_up(&mut self, now: Duration, target: EntityId) {
        self.stop_attack();
        self.given_up.insert(target, now + HUNT_LIMIT);
    }

    /// Forgets the refusals and rest of the walker's last point: the server placed it elsewhere.
    fn moved_away(&mut self) {
        self.trail.clear();
        self.refusals = Refusals::default();
        self.rest_until = None;
        self.corrected_through = None;
    }

    /// The next time of a jittered recurring action, `None` when it is off.
    fn after(&mut self, now: Duration, mean: Option<Duration>) -> Option<Duration> {
        mean.map(|mean| now + load::jitter(&mut self.rng, mean))
    }

    /// The server tick at `now`, estimated from `EnterWorld` (INP-095).
    fn tick(&self, now: Duration) -> u32 {
        let (base, rate, at) = self.tick;
        let elapsed = (now.saturating_sub(at).as_secs_f64() * f64::from(rate)) as u32;
        base.wrapping_add(elapsed)
    }

    fn send(&mut self, message: ClientMessage) {
        self.out.push(message);
    }

    fn report(&mut self, now: Duration, mode: MoveMode, speed: f32, heading: f32) {
        self.seq = self.seq.wrapping_add(1);
        self.tally.moves += 1;
        self.moving = mode != MoveMode::Stop;
        if self.moving {
            if self.trail.len() >= TRAIL {
                self.trail.pop_front();
            }
            self.trail.push_back((self.seq, self.position, heading));
        }
        let input = MoveInput {
            seq: self.seq,
            tick: self.tick(now),
            position: self.position,
            heading,
            mode,
            speed: (mode != MoveMode::Stop).then_some(speed),
        };
        self.send(ClientMessage::MoveInput(input));
    }

    /// One report's step towards `goal` at `speed`, at the ground height of the point stepped to,
    /// when the server would accept it.
    fn walk_to(&mut self, now: Duration, goal: [f32; 3], speed: f32) -> Step {
        if speed <= 0.0 {
            // `--speed 0` / `--hold-position` (engine #93): it stands where it was placed.
            self.stop(now);
            return Step::Arrived;
        }
        let heading = load::heading(self.position, goal);
        self.heading = heading;
        let (mut next, arrived) = load::step_toward(self.position, goal, speed * REPORT.as_secs_f32());
        if let Some(ground) = &self.ground {
            // The walker's height is the reference, so it stays on a surface it stands on; the walkable NPCs in
            // view count as the server counts them (ZON-105).
            let step = if self.copies.is_empty() {
                ground.step(self.zone, self.position, next)
            } else {
                ground.step_among(self.zone, self.position, next, &self.copies.poses(now))
            };
            // In a room it waits at a gap rather than drop into it (engine #261).
            let step = step.filter(|&height| self.room.is_none() || height >= self.position[1] - ROOM_DROP);
            match step {
                Some(height) => next[1] = height,
                None => {
                    self.stop(now);
                    return Step::Blocked;
                }
            }
        }
        self.position = next;
        self.report(now, MoveMode::Run, speed, heading);
        if arrived { Step::Arrived } else { Step::Moving }
    }

    fn stop(&mut self, now: Duration) {
        if self.moving {
            self.report(now, MoveMode::Stop, 0.0, 0.0);
        }
    }

    fn stop_attack(&mut self) {
        if self.attacking.take().is_some() {
            self.send(ClientMessage::AttackStop(AttackStop {}));
        }
    }

    /// Chat, trade requests and gate trips, when their time has come.
    fn social(&mut self, args: &LoadArgs, now: Duration) {
        if self.next_chat.is_some_and(|at| now >= at) {
            self.lines += 1;
            let text = format!("soak bot {} line {}", self.index + 1, self.lines);
            self.send(ClientMessage::ChatSend(ChatSend {
                channel: ChatChannel::Say,
                to: None,
                text,
            }));
            self.tally.chats += 1;
            self.next_chat = self.after(now, args.chat);
        }
        if self.next_trade.is_some_and(|at| now >= at) {
            let near = self
                .seen
                .iter()
                .filter(|(_, seen)| seen.kind == EntityKind::Player && !seen.dead)
                .map(|(&id, seen)| (id, seen.position));
            if let Some((partner, _)) =
                load::nearest(self.position, near).filter(|&(_, distance)| distance <= TRADE_REACH)
            {
                self.send(ClientMessage::TradeAsk(TradeAsk { target: partner }));
                self.tally.trade_asks += 1;
            }
            self.next_trade = self.after(now, args.trade);
        }
        if self.next_travel.is_some_and(|at| now >= at)
            && let Some(gate) = args.gates.get(&self.zone)
        {
            self.stop_attack();
            self.mode = Mode::Travel {
                goal: gate.centre(self.position[1]),
                until: now + TRAVEL_LIMIT,
            };
            self.next_travel = None;
        }
    }

    /// One report interval of behaviour at `now`.
    pub fn act(&mut self, args: &LoadArgs, now: Duration) {
        if let Some(party) = &mut self.party {
            party.act(now, !self.dead);
        }
        self.drain_party();
        if self.dead {
            if now >= self.next_respawn {
                self.send(ClientMessage::RespawnRequest(RespawnRequest {}));
                self.next_respawn = now + RESPAWN_RETRY;
            }
            return;
        }
        self.social(args, now);
        self.given_up.retain(|_, until| now < *until);
        self.heal(args, now);
        // A cast of its own is unanswered or its main cast runs: it stands still so as not to
        // interrupt it (SKS-035, engine #93). The server interrupts a moving-cancelled cast on any
        // run report, and on a stop away from where the cast began.
        if self.caster.busy(now) {
            self.stop(now);
            return;
        }
        if self.rest_until.is_some_and(|until| now < until) {
            self.stop(now);
            return;
        }
        self.rest_until = None;
        if self.room.as_ref().is_some_and(|room| room.hold) {
            self.stop(now);
            return;
        }
        if self.repair_step(args, now) {
            return;
        }
        match self.mode {
            Mode::Travel { goal, until } => {
                if now >= until {
                    self.tally
                        .errors
                        .push(format!("zone {} gate: no zone change", self.zone));
                    self.mode = self.wander();
                    self.next_travel = self.after(now, args.travel);
                } else if load::distance(self.position, goal) > 0.01 {
                    if self.walk_to(now, goal, args.speed) == Step::Blocked {
                        self.tally
                            .errors
                            .push(format!("zone {} gate: no walkable way", self.zone));
                        self.next_travel = self.after(now, args.travel);
                        self.refused(now, self.heading);
                    }
                } else {
                    self.stop(now);
                }
            }
            Mode::Wander(_) if self.returning && self.area.contains(self.position) => {
                // Back in its area after a revive: it strikes again.
                self.returning = false;
                let [x, _, z] = self.position;
                self.tally
                    .events
                    .push(format!("is back in its area at ({x:.1}, {z:.1})"));
                self.resume(args, now);
            }
            Mode::Wander(_) if self.room.is_some() && self.pick_target(args).is_some() => {
                // In a room a goal that comes into view is gone for at once (engine #261).
                self.resume(args, now);
                if let Mode::Hunt { target, until } = self.mode {
                    self.hunt(args, now, target, until);
                }
            }
            Mode::Wander(goal) => match self.walk_to(now, goal, args.speed) {
                Step::Moving => {}
                Step::Blocked => self.refused(now, self.heading),
                Step::Arrived => self.resume(args, now),
            },
            Mode::Hunt { target, .. } if self.better_goal(args, target) => {
                // In a room a goal of a higher rank came into view (engine #261).
                self.stop_attack();
                self.resume(args, now);
                if let Mode::Hunt { target, until } = self.mode {
                    self.hunt(args, now, target, until);
                }
            }
            Mode::Hunt { target, until } => self.hunt(args, now, target, until),
        }
    }

    /// In a room: whether a goal of a higher rank than `target` is in view.
    fn better_goal(&self, args: &LoadArgs, target: EntityId) -> bool {
        let Some(room) = &self.room else {
            return false;
        };
        let rank = |id: EntityId| self.seen.get(&id).map_or(0, |seen| room.goals.rank(seen));
        self.pick_target(args)
            .is_some_and(|best| best != target && rank(best) > rank(target))
    }

    /// Engine #240 (`--repair`): a due repair takes the bot to the nearest repair NPC in view and
    /// holds it there until the step ends. True while it does.
    fn repair_step(&mut self, args: &LoadArgs, now: Duration) -> bool {
        let need = match self.repairer.as_mut() {
            Some(repairer) => repairer.need(now, &mut self.tally),
            None => return false,
        };
        let npc = match need {
            Need::Nothing => return false,
            Need::Wait => {
                self.stop(now);
                return true;
            }
            Need::Walk(npc) => npc,
            Need::Find(template) => {
                let here = self.position;
                let found = load::nearest(
                    here,
                    self.seen
                        .iter()
                        .filter(|(_, seen)| {
                            seen.template == template && seen.kind != EntityKind::Player && !seen.dead
                        })
                        .map(|(&id, seen)| (id, seen.position)),
                );
                // None in view: it fights on and looks again.
                let Some((npc, _)) = found else {
                    return false;
                };
                self.stop_attack();
                // Back from the NPC it picks a target afresh.
                self.mode = Mode::Wander(here);
                if let Some(repairer) = &mut self.repairer {
                    repairer.walk(npc, now);
                }
                npc
            }
        };
        let Some(at) = self
            .seen
            .get(&npc)
            .filter(|seen| !seen.dead)
            .map(|seen| seen.position)
        else {
            self.give_up_repair("the NPC went out of view");
            return false;
        };
        if load::distance(self.position, at) <= REPAIR_REACH {
            self.stop(now);
            if let Some(repairer) = &mut self.repairer {
                repairer.reached(npc, now, &mut self.out);
            }
            return true;
        }
        if args.speed <= 0.0 {
            self.give_up_repair("the NPC is out of reach of a bot that holds its position");
            return false;
        }
        let near = load::step_toward(at, self.position, REPAIR_REACH / 2.0).0;
        if self.walk_to(now, [near[0], at[1], near[2]], args.speed) == Step::Blocked {
            self.give_up_repair("no walkable way to the NPC");
            self.refused(now, self.heading);
        }
        true
    }

    fn give_up_repair(&mut self, why: &str) {
        if let Some(repairer) = &mut self.repairer {
            repairer.give_up(&mut self.tally, why);
        }
    }

    /// Whether no own strike has come for `combat.stall_intervals` attack intervals (INP-063).
    fn stalled(&self, now: Duration) -> bool {
        let interval = self.attack_interval.unwrap_or(ATTACK_INTERVAL);
        self.reach.stall_intervals > 0
            && now.saturating_sub(self.last_swing) >= interval.saturating_mul(self.reach.stall_intervals)
    }

    fn hunt(&mut self, args: &LoadArgs, now: Duration, target: EntityId, until: Duration) {
        let Some((at, radius)) = self
            .seen
            .get(&target)
            .filter(|seen| self.wants(args, seen))
            .map(|seen| (seen.position, seen.radius))
        else {
            // Dead or gone.
            self.stop_attack();
            self.mode = self.wander();
            return;
        };
        if now >= until {
            // No strike landed and the bot got no nearer for a whole hunt limit.
            self.give_up(now, target);
            self.mode = self.wander();
            return;
        }
        if self.room.is_some() {
            self.last_fight = Some(at);
        }
        // WLD-080, INP-064: close to inside the server's reach, and nearer after stalls.
        let approach = self.reach.approach(radius, self.attack_reach(args));
        let range = (approach - self.step_in).max(0.0);
        let gap = load::distance(self.position, at);
        // Nearer than it has been to this target: the hunt goes on.
        match self.closest {
            Some((hunted, closest)) if hunted == target && gap >= closest - CLOSER => {}
            _ => {
                self.closest = Some((target, gap));
                self.renew(now, target);
            }
        }
        if gap > range {
            let short = load::step_toward(at, self.position, range * 0.8).0;
            if self.walk_to(now, [short[0], at[1], short[2]], args.speed) == Step::Blocked {
                self.give_up(now, target);
                self.refused(now, self.heading);
            }
            return;
        }
        self.stop(now);
        if self.attacking != Some(target) {
            self.send(ClientMessage::AttackStart(AttackStart { target }));
            self.attacking = Some(target);
            self.tally.attacks += 1;
            self.last_swing = now;
        } else if self.stalled(now) {
            // INP-063 (Q-1753): no strike of its own for the stall span while in reach as the
            // walker judges it: `AttackStart` again, and a step nearer by the approach margin.
            self.send(ClientMessage::AttackStart(AttackStart { target }));
            self.tally.attacks += 1;
            self.last_swing = now;
            self.step_in = (self.step_in + self.reach.approach_margin).min(approach);
        }
        // Engine #93: the next of its skills in turn, as cooldowns and mana allow.
        if now >= self.next_skill
            && !args.skills.is_empty()
            && !self.caster.busy(now)
            && let Some(skill) = self.caster.next(Rotation::Strike, &args.skills, now, self.mp)
        {
            self.cast(now, skill, target, at);
            self.next_skill = now + args.skill_interval;
        }
    }

    /// Sends a cast of `skill` at `target` (at `position`), aimed as the release's data says.
    fn cast(&mut self, now: Duration, skill: u32, target: EntityId, position: [f32; 3]) {
        // It stops first, so the cast begins where it stands and no run report follows it.
        self.stop(now);
        let aimed = skills::aim(self.caster.info(skill), self.me, target, position);
        self.cast_seq = self.cast_seq.wrapping_add(1);
        self.send(ClientMessage::SkillCast(SkillCast {
            seq: self.cast_seq,
            skill,
            target: aimed.target,
            point: aimed.point,
            power: None,
            status: None,
            familiar: None,
        }));
        self.tally.casts += 1;
        self.caster.sent(self.cast_seq, skill, aimed.at, now);
    }

    /// Engine #93: every skill interval, the next `--heal` at the party member (the bot included)
    /// in view with the lowest hp fraction under `--heal-below`, when there is one.
    fn heal(&mut self, args: &LoadArgs, now: Duration) {
        if args.heals.is_empty() || now < self.next_skill || self.caster.busy(now) {
            return;
        }
        let me = self.me;
        let own = self.hp.map(|(hp, hp_max)| (me, hp, hp_max));
        let members = self.members.0.values().filter_map(|member| {
            let entity = member.entity.filter(|&entity| entity != me && member.online)?;
            self.seen
                .get(&entity)
                .filter(|seen| !seen.dead)
                .map(|_| (entity, member.hp, member.hp_max))
        });
        let Some(target) = skills::heal_target(own.into_iter().chain(members), args.heal_below) else {
            return;
        };
        let Some(skill) = self.caster.next(Rotation::Heal, &args.heals, now, self.mp) else {
            return;
        };
        let position = match self.seen.get(&target) {
            Some(seen) if target != me => seen.position,
            _ => self.position,
        };
        self.cast(now, skill, target, position);
        self.next_skill = now + args.skill_interval;
    }

    /// The server placed the bot at `position` in its zone (a gate, a GM move, a push): it stands
    /// there. A bot walking into a gate keeps its area. Any other placement centres the area on
    /// the new point with the same half-widths (engine #93), so a summoned bot fights where it was
    /// put instead of walking back, and returns there after a revive.
    fn placed(&mut self, args: &LoadArgs, now: Duration, position: [f32; 3]) {
        let travelling = matches!(self.mode, Mode::Travel { .. });
        self.position = position;
        self.moving = false;
        self.stop_attack();
        self.moved_away();
        if travelling {
            self.tally.travels += 1;
            self.next_travel = self.after(now, args.travel);
        } else {
            self.tally.summons += 1;
            self.area = args.placed_area(self.zone, self.area, position);
            self.placed_event();
        }
        self.mode = self.wander();
    }

    /// Logs where a server placement put the bot and its area.
    fn placed_event(&mut self) {
        let [x, _, z] = self.position;
        let Area { min, max } = self.area;
        self.tally.events.push(format!(
            "placed in zone {} at ({x:.1}, {z:.1}): walks and fights in ({:.1}, {:.1}) to ({:.1}, {:.1})",
            self.zone, min[0], min[1], max[0], max[1]
        ));
    }

    /// Applies one server message at `now`, answering trades. Returns the zone and position of a
    /// `ZoneChange`: the caller completes it (`ZoneReady`) and then calls [`Self::arrive`].
    pub fn apply(
        &mut self,
        args: &LoadArgs,
        now: Duration,
        message: ServerMessage,
    ) -> Option<(u16, [f32; 3])> {
        if let Some(party) = &mut self.party {
            party.apply(&message);
            self.drain_party();
        }
        self.members.apply(&message);
        // Its own hp between `SelfStats`, from the strikes and skill hits it is sent.
        if let Some((hp, hp_max)) = &mut self.hp {
            for (entity, percent) in skills::hp_seen(&message) {
                if entity == self.me {
                    *hp = skills::scaled(*hp_max, percent);
                }
            }
        }
        if self.caster.apply(self.me, &message, args.skill_interval, now) {
            self.tally.cast_failures += 1;
        }
        self.drain_caster();
        if let Some(repairer) = &mut self.repairer {
            repairer.apply(self.me, &message, now, &mut self.out, &mut self.tally);
        }
        match message {
            ServerMessage::EntitySpawn(spawn) => self.spawned(&spawn, now),
            ServerMessage::EntityMove(moved) => {
                if let Some(seen) = self.seen.get_mut(&moved.id) {
                    seen.position = moved.position;
                }
                self.copies.moved(moved.id, moved.position, moved.heading, now);
            }
            ServerMessage::EntityState(state) => {
                let dead = state.state & entity_state_bits::DEAD != 0;
                if let Some(seen) = self.seen.get_mut(&state.id) {
                    seen.dead = dead;
                }
                self.copies.state(
                    state.id,
                    dead,
                    state.state & entity_state_bits::OPEN != 0,
                    None,
                    now,
                );
            }
            ServerMessage::EntityDespawn(gone) => {
                self.seen.remove(&gone.id);
                self.copies.gone(gone.id);
            }
            ServerMessage::Death(death) if death.id == self.me => {
                self.tally.deaths += 1;
                self.dead = true;
                self.moving = false;
                self.attacking = None;
                self.returning = false;
                self.died_in = Some(self.zone);
                // WLD-097: the server takes a dead player's request at once.
                self.next_respawn = now;
                let [x, _, z] = self.position;
                let killer = death
                    .killer
                    .map_or_else(|| "nothing".to_owned(), |killer| format!("entity {killer}"));
                self.tally.events.push(format!(
                    "died in zone {} at ({x:.1}, {z:.1}), killed by {killer}",
                    self.zone
                ));
            }
            ServerMessage::Death(death) => {
                if let Some(seen) = self.seen.get_mut(&death.id) {
                    seen.dead = true;
                }
                self.copies.state(death.id, true, false, None, now);
                if death.killer == Some(self.me) {
                    self.tally.kills += 1;
                }
                if self.attacking == Some(death.id) {
                    self.attacking = None;
                }
            }
            ServerMessage::Respawn(respawn) => self.revived(args, now, respawn.zone, respawn.position),
            ServerMessage::MoveCorrection(correction) => self.corrected(args, now, &correction),
            ServerMessage::SelfStats(stats) => self.self_stats(&stats),
            ServerMessage::Teleport(teleport) => self.placed(args, now, teleport.position),
            ServerMessage::ZoneChange(change) => {
                self.position = change.position;
                self.seen.clear();
                self.copies = Copies::new(None);
                self.given_up.clear();
                self.walls.clear();
                self.attacking = None;
                self.moving = false;
                self.moved_away();
                return Some((change.zone, change.position));
            }
            ServerMessage::AttackResult(result) if result.attacker == self.me => {
                self.tally.strikes += 1;
                self.last_swing = now;
                // A strike on the hunted target renews the hunt.
                self.renew(now, result.target);
                if self
                    .seen
                    .get(&result.target)
                    .is_some_and(|seen| seen.kind == EntityKind::Player)
                {
                    self.tally.player_strikes += 1;
                }
            }
            ServerMessage::SkillPoints(points) => {
                let (requests, log) = self.tabs.apply(&points);
                self.out.extend(requests);
                self.tally.events.extend(log);
                // Spent points may make refused skills known (SKS-020).
                if points.reason == cs_proto::SkillPointsReason::Spend {
                    self.caster.forgive();
                }
            }
            // Soak bots take every trade they are offered and agree to it as soon as it opens.
            ServerMessage::TradeAsked(_) => {
                self.send(ClientMessage::TradeAnswer(TradeAnswer { accept: true }))
            }
            ServerMessage::TradeState(state) => {
                if state.state == TradePhase::Open && !state.decided_self {
                    self.send(ClientMessage::TradeDecide(TradeDecide {}));
                }
                if let Some(reason) = state.reason.filter(|_| state.state == TradePhase::None) {
                    self.tally.trades.push(format!("{reason:?}"));
                }
            }
            _ => {}
        }
        None
    }

    /// The server revived the bot at `position` of `zone` (WLD-097; after the zone change when it
    /// differs). In the zone of its area it strikes again from inside the area, walking back to
    /// it first; in another zone it stays.
    fn revived(&mut self, args: &LoadArgs, now: Duration, zone: u16, position: [f32; 3]) {
        self.tally.respawns += 1;
        self.dead = false;
        self.moving = false;
        self.position = position;
        self.moved_away();
        let died_in = self.died_in.take().unwrap_or(zone);
        let [x, _, z] = position;
        let place = format!("revived in zone {zone} at ({x:.1}, {z:.1})");
        if self.room.is_some() {
            // ROM-022: at the team's arrival in the room: it goes for its goals, else back to where it fought.
            self.returning = false;
            self.resume(args, now);
            match (self.mode, self.last_fight) {
                (Mode::Wander(_), Some(fight)) => {
                    let [fx, _, fz] = fight;
                    self.tally
                        .events
                        .push(format!("{place}: walks back to the fight at ({fx:.1}, {fz:.1})"));
                    self.mode = Mode::Wander(fight);
                }
                _ => self.tally.events.push(place),
            }
        } else if !args.revive {
            // Without `--revive`, as before: it wanders its area again.
            self.tally.events.push(place);
            self.returning = false;
            self.mode = self.wander();
        } else if zone != died_in {
            self.tally.events.push(format!(
                "{place}, away from zone {died_in} where it died: it stays in this zone"
            ));
            self.returning = false;
            self.resume(args, now);
        } else if self.area.contains(position) {
            self.tally.events.push(place);
            self.returning = false;
            self.resume(args, now);
        } else {
            self.tally
                .events
                .push(format!("{place}, outside its area: walks back"));
            self.returning = true;
            self.mode = self.wander();
        }
    }

    /// The server kept the bot at its last accepted point (WLD-010): it stands there and walks on
    /// in another direction, and gives up a target or gate it was walking to. A correction of a
    /// report sent before the last one was applied answers a step taken before the walker stood
    /// back at that point, so it changes nothing.
    fn corrected(&mut self, args: &LoadArgs, now: Duration, correction: &MoveCorrection) {
        self.tally.corrections += 1;
        // ZON-105: a correction of a step on or beside a walkable NPC (its refused point or where it was kept).
        let refused_at = self
            .trail
            .iter()
            .find(|&&(seq, _, _)| seq == correction.seq)
            .map(|&(_, point, _)| point);
        if self.copies.near(correction.position) || refused_at.is_some_and(|point| self.copies.near(point)) {
            self.tally.surface_corrections += 1;
            let [x, _, z] = correction.position;
            self.tally.events.push(format!(
                "corrected on a walkable NPC in zone {} at ({x:.1}, {z:.1})",
                self.zone
            ));
        }
        if self
            .corrected_through
            .is_some_and(|through| !newer(correction.seq, through))
        {
            return;
        }
        self.corrected_through = Some(self.seq);
        self.position = correction.position;
        self.moving = false;
        // The refused step's own heading; it and the steps after it were never walked.
        let heading = self
            .trail
            .iter()
            .find(|&&(seq, _, _)| seq == correction.seq)
            .map_or(self.heading, |&(_, _, heading)| heading);
        self.trail.retain(|&(seq, _, _)| newer(correction.seq, seq));
        match self.mode {
            Mode::Wander(_) => {}
            Mode::Hunt { target, .. } => self.give_up(now, target),
            Mode::Travel { .. } => {
                self.tally
                    .errors
                    .push(format!("zone {} gate: a step on the way was refused", self.zone));
                self.next_travel = self.after(now, args.travel);
            }
        }
        self.refused(now, heading);
        // WLD-012: never as many corrections within the suspect window as make a suspect.
        while self
            .corrected
            .front()
            .is_some_and(|&at| now.saturating_sub(at) >= CORRECTION_WINDOW)
        {
            self.corrected.pop_front();
        }
        self.corrected.push_back(now);
        if self.corrected.len() >= WINDOW_CORRECTIONS
            && let Some(&first) = self.corrected.front()
        {
            self.rest(first + CORRECTION_WINDOW);
        }
    }

    /// Starts over in `zone` at `position` once the zone has loaded, with its initial snapshot
    /// `entities`, and the area as [`Self::placed`] has it (centred on the new point, engine
    /// #93), the zone's own area for a gate trip.
    pub fn arrive(
        &mut self,
        args: &LoadArgs,
        now: Duration,
        (zone, position): (u16, [f32; 3]),
        entities: &[EntitySpawn],
    ) {
        let travelling = matches!(self.mode, Mode::Travel { .. });
        self.zone = zone;
        self.position = position;
        self.seen.clear();
        self.given_up.clear();
        self.walls.clear();
        self.moved_away();
        self.copies = Copies::new(self.ground.as_ref().and_then(|ground| ground.surfaces(zone)));
        self.see_at(entities, now);
        if std::mem::take(&mut self.event_move) {
            // The event sets the area (`enter_room`, `leave_room`).
            self.mode = Mode::Wander(position);
            return;
        }
        if travelling {
            self.area = args.area_in(zone, position);
            self.tally.travels += 1;
            self.next_travel = self.after(now, args.travel);
        } else {
            self.area = args.placed_area(zone, self.area, position);
            self.tally.summons += 1;
            self.placed_event();
        }
        self.mode = self.wander();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

    use cs_proto::{AttackKind, AttackOutcome, AttackResult, Death, Teleport, ZoneChange};

    use crate::skills::SkillBook;

    use super::*;
    use crate::load::{Command, parse_args};

    const ME: EntityId = 1000;

    fn args(extra: &str) -> LoadArgs {
        let line = format!("--addr 127.0.0.1:1 --realm r --pin A --radius 10 {extra}");
        match parse_args(line.split_whitespace().map(str::to_owned)).unwrap() {
            Command::Run(args) => *args,
            other => panic!("{other:?}"),
        }
    }

    fn walker(args: &LoadArgs, position: [f32; 3], ground: Option<Arc<dyn Ground>>) -> Walker {
        let entered = Entered {
            me: ME,
            nation: 1,
            zone: 1,
            position,
            tick: 100,
            tick_rate: 20,
            dead: false,
        };
        Walker::new(0, args, (entered, &[]), 7, Duration::ZERO, ground)
    }

    fn seen(kind: EntityKind, template: u32, nation: u8, x: f32, z: f32) -> Seen {
        Seen {
            kind,
            template,
            nation,
            position: [x, 0.0, z],
            dead: false,
            radius: None,
        }
    }

    fn moves(messages: &[ClientMessage]) -> Vec<MoveInput> {
        messages
            .iter()
            .filter_map(|message| match message {
                ClientMessage::MoveInput(input) => Some(input.clone()),
                _ => None,
            })
            .collect()
    }

    /// A slope rising 0.5 m per metre of x, with no ground east of x = 70.
    fn slope() -> Arc<dyn Ground> {
        Arc::new(|zone: u16, [x, _, _]: [f32; 3]| (zone == 1 && x <= 70.0).then_some(x * 0.5))
    }

    /// A synthetic world view around a bot at (50, 50) of nation 1, area 40 – 60.
    fn view(walker: &mut Walker) {
        let entities = [
            (1, seen(EntityKind::Monster, 7, 0, 56.0, 50.0)),
            (2, seen(EntityKind::Monster, 8, 0, 53.0, 50.0)),
            (3, seen(EntityKind::Player, 0, 2, 58.0, 50.0)),
            (4, seen(EntityKind::Player, 0, 1, 51.0, 50.0)),
            (5, seen(EntityKind::Npc, 9, 0, 50.5, 50.0)),
            // Dead, and out of the area: never picked.
            (
                6,
                Seen {
                    dead: true,
                    ..seen(EntityKind::Monster, 8, 0, 50.2, 50.0)
                },
            ),
            (
                7,
                Seen {
                    dead: true,
                    ..seen(EntityKind::Player, 0, 2, 50.2, 50.0)
                },
            ),
            (8, seen(EntityKind::Monster, 8, 0, 70.0, 50.0)),
            (9, seen(EntityKind::Player, 0, 2, 70.0, 50.0)),
        ];
        walker.seen.extend(entities);
    }

    #[test]
    fn srv_010_targets_pick_the_nearest_live_monster_enemy_player_or_template_in_the_area() {
        let at = [50.0, 0.0, 50.0];
        let pick = |extra: &str| {
            let args = args(extra);
            let mut walker = walker(&args, at, None);
            view(&mut walker);
            walker.pick_target(&args)
        };
        // Monsters (the default): the nearest live one in the area, never a player or an NPC.
        assert_eq!(pick(""), Some(2));
        assert_eq!(pick("--targets monsters"), Some(2));
        // Players: the nearest living player of another nation, never one of the bot's own.
        assert_eq!(pick("--targets players"), Some(3));
        // Both: whichever is nearest.
        assert_eq!(pick("--targets both"), Some(2));
        // A template: only its monsters.
        assert_eq!(pick("--target-template 7"), Some(1));
        assert_eq!(pick("--targets both --target-template 7"), Some(1));
        assert_eq!(pick("--target-template 99"), None);

        // Nothing wanted in view: no target.
        let args = args("--targets players");
        let mut walker = walker(&args, at, None);
        walker.seen.insert(4, seen(EntityKind::Player, 0, 1, 51.0, 50.0));
        assert_eq!(walker.pick_target(&args), None);
    }

    fn item(serial: u64, durability: u32) -> cs_proto::ItemInst {
        cs_proto::ItemInst {
            serial,
            item: 1001,
            count: 1,
            durability,
            state: 0,
            expires: None,
            props: Vec::new(),
        }
    }

    fn own_strike() -> ServerMessage {
        ServerMessage::AttackResult(AttackResult {
            attacker: ME,
            target: 2,
            result: AttackOutcome::Hit,
            damage: 5,
            target_hp_pct: 90,
            kind: Some(AttackKind::Strike),
        })
    }

    /// Acts every report interval from `now` until the walker sends `Interact`; its target.
    fn walk_until_asked(walker: &mut Walker, args: &LoadArgs, now: &mut Duration) -> EntityId {
        for _ in 0..100 {
            *now += REPORT;
            walker.act(args, *now);
            if let Some(target) = walker.take_messages().iter().find_map(|message| match message {
                ClientMessage::Interact(cs_proto::Interact { target }) => Some(*target),
                _ => None,
            }) {
                return target;
            }
        }
        panic!("no Interact: {walker:?}");
    }

    /// Engine #240 (`--repair`, off by default): after its strikes the bot walks to the nearest
    /// repair NPC in view, asks for its menu, picks the repair choice and repairs each worn item
    /// of its copy (the server's exact update applied) at the default price worked out from that
    /// copy, closes the window and fights again. A refusal counts as an error.
    #[test]
    fn srv_010_a_repairing_walker_strikes_then_repairs_at_the_price_of_its_copy() {
        use cs_proto::{
            Inventory, InventoryReason, InventoryUpdate, ItemCode, ItemResult, ItemSlot, NpcMenu,
            NpcMenuChoice, NpcWindow, NpcWindowClose, Pos, Repair, RepairOpen, SlotChange,
        };

        // Without --repair there is no repair step.
        assert!(walker(&args(""), [50.0, 0.0, 50.0], None).repairer().is_none());

        let args = args("--release rel --repair 2:11:2");
        let mut walker = walker(&args, [50.0, 0.0, 50.0], None);
        walker.set_repair_book(Arc::new(RepairBook::new(2, |number| {
            (number == 1001).then_some((51, 100))
        })));
        view(&mut walker);
        walker.seen.insert(10, seen(EntityKind::Npc, 11, 0, 54.0, 50.0));
        let at = |area, index| Pos { area, index };
        let mut now = Duration::ZERO;
        walker.apply(
            &args,
            now,
            ServerMessage::Inventory(Inventory {
                money: 100,
                weight: 0,
                capacity: 0,
                areas: Vec::new(),
                slots: vec![
                    ItemSlot {
                        pos: at(0, 0),
                        inst: item(101, 89),
                    },
                    ItemSlot {
                        pos: at(1, 0),
                        inst: item(102, 100),
                    },
                ],
            }),
        );
        // It hunts as before until two strikes of its own have landed.
        walker.mode = Mode::Hunt {
            target: 2,
            until: HUNT_LIMIT,
        };
        walker.act(&args, now);
        assert!(matches!(walker.mode, Mode::Hunt { target: 2, .. }), "{walker:?}");
        walker.apply(&args, now, own_strike());
        walker.act(&args, now);
        assert!(matches!(walker.mode, Mode::Hunt { .. }), "{walker:?}");
        walker.take_messages();
        walker.apply(&args, now, own_strike());

        // It walks to the NPC and asks it, then waits for the answer.
        assert_eq!(walk_until_asked(&mut walker, &args, &mut now), 10);
        assert!(load::distance(walker.position, [54.0, 0.0, 50.0]) <= REPAIR_REACH);
        walker.act(&args, now + REPORT);
        assert!(
            moves(&walker.take_messages())
                .iter()
                .all(|input| input.mode == MoveMode::Stop)
        );
        walker.apply(
            &args,
            now,
            ServerMessage::NpcMenu(NpcMenu {
                npc: 10,
                menu: 3,
                mall_shown: None,
            }),
        );
        assert_eq!(
            walker.take_messages(),
            [ClientMessage::NpcMenuChoice(NpcMenuChoice {
                npc: 10,
                menu: 3,
                choice: 2,
            })]
        );
        // The server's exact durability comes before `RepairOpen` (ISV-041, Q-2590).
        walker.apply(
            &args,
            now,
            ServerMessage::InventoryUpdate(InventoryUpdate {
                reason: InventoryReason::Wear,
                changes: vec![SlotChange {
                    pos: at(0, 0),
                    inst: Some(item(101, 85)),
                }],
                money: None,
                weight: None,
                areas: None,
                notice: None,
            }),
        );
        let open = ServerMessage::RepairOpen(RepairOpen {
            npc: 10,
            price_percent: 150,
        });
        walker.apply(&args, now, open.clone());
        // ⌈51 × 15 ÷ 100 × 150 ÷ 100 ÷ 2⌉ = ⌈5.74⌉; the item at its maximum is left alone.
        let repair = ClientMessage::Repair(Repair {
            seq: 1,
            npc: 10,
            at: at(0, 0),
            serial: 101,
            price: 6,
        });
        assert_eq!(walker.take_messages(), [repair]);
        let answer = |seq, code| {
            ServerMessage::ItemResult(ItemResult {
                seq,
                code,
                detail: None,
            })
        };
        let close = ClientMessage::NpcWindowClose(NpcWindowClose {
            npc: 10,
            window: NpcWindow::Repair,
            code: None,
            detail: None,
        });
        walker.apply(&args, now, answer(1, ItemCode::Ok));
        assert_eq!(walker.take_messages(), std::slice::from_ref(&close));
        let tally = walker.take_tally();
        assert_eq!((tally.repairs, tally.errors.len()), (1, 0));

        // It fights again; after two more strikes it repairs again, and a refusal is an error.
        walker.act(&args, now + REPORT);
        assert!(
            !walker
                .take_messages()
                .iter()
                .any(|message| matches!(message, ClientMessage::Interact(_)))
        );
        walker.apply(&args, now, own_strike());
        walker.apply(&args, now, own_strike());
        assert_eq!(walk_until_asked(&mut walker, &args, &mut now), 10);
        walker.apply(
            &args,
            now,
            ServerMessage::NpcMenu(NpcMenu {
                npc: 10,
                menu: 3,
                mall_shown: None,
            }),
        );
        walker.apply(&args, now, open);
        let seq = walker
            .take_messages()
            .iter()
            .find_map(|message| match message {
                ClientMessage::Repair(repair) => Some(repair.seq),
                _ => None,
            })
            .unwrap();
        assert_eq!(seq, 2);
        walker.apply(&args, now, answer(2, ItemCode::PriceChanged));
        assert_eq!(walker.take_messages(), [close]);
        let tally = walker.take_tally();
        assert_eq!(tally.repairs, 0);
        assert_eq!(tally.errors, ["repair refused: PriceChanged"]);
    }

    #[test]
    fn srv_010_a_player_hunting_walker_closes_strikes_and_counts_player_strikes() {
        let args = args("--targets players --reach 2.5");
        let mut walker = walker(&args, [50.0, 0.0, 50.0], None);
        view(&mut walker);
        walker.mode = Mode::Hunt {
            target: 3,
            until: HUNT_LIMIT,
        };
        let mut now = Duration::ZERO;
        let mut started = false;
        for _ in 0..40 {
            now += REPORT;
            walker.act(&args, now);
            if walker
                .take_messages()
                .iter()
                .any(|message| matches!(message, ClientMessage::AttackStart(AttackStart { target: 3 })))
            {
                started = true;
                break;
            }
        }
        assert!(started, "{walker:?}");
        // Inside the server's reach of 2.5 m with both players' radii (WLD-080, INP-064).
        let range = Reach::default().approach(None, 2.5);
        assert!(load::distance(walker.position, [58.0, 0.0, 50.0]) <= range);
        walker.apply(
            &args,
            now,
            ServerMessage::AttackResult(AttackResult {
                attacker: ME,
                target: 3,
                result: AttackOutcome::Hit,
                damage: 5,
                target_hp_pct: 90,
                kind: Some(AttackKind::Strike),
            }),
        );
        let tally = walker.take_tally();
        assert_eq!((tally.attacks, tally.strikes, tally.player_strikes), (1, 1, 1));
        // The target dies: the walker gives it up and wanders.
        walker.apply(
            &args,
            now,
            ServerMessage::Death(Death {
                id: 3,
                killer: Some(ME),
            }),
        );
        walker.act(&args, now + REPORT);
        assert!(matches!(walker.mode, Mode::Wander(_)), "{:?}", walker.mode);
        assert_eq!(walker.take_tally().kills, 1);
    }

    #[test]
    fn wld_010_walkers_report_the_ground_height_of_every_point_they_walk_to() {
        let args = args("--area 40,40,75,60");
        let mut walker = walker(&args, [50.0, 25.0, 50.0], Some(slope()));
        let mut now = Duration::ZERO;
        let mut reported = Vec::new();
        for _ in 0..2000 {
            now += REPORT;
            walker.act(&args, now);
            reported.extend(moves(&walker.take_messages()));
        }
        assert!(reported.len() > 1500, "{}", reported.len());
        for input in &reported {
            let [x, y, z] = input.position;
            assert!((y - x * 0.5).abs() < 1e-4, "{:?}", input.position);
            // The part of the area with no ground is never walked into.
            assert!(x <= 70.0 && (40.0..=60.0).contains(&z), "{:?}", input.position);
        }
        // The walk covers the slope, not one spot.
        let xs: Vec<f32> = reported.iter().map(|input| input.position[0]).collect();
        assert!(xs.iter().any(|&x| x < 45.0) && xs.iter().any(|&x| x > 65.0));

        // Without a ground source the walker keeps its height, as before.
        let mut flat = self::walker(&args, [50.0, 25.0, 50.0], None);
        flat.act(&args, REPORT);
        assert!(
            moves(&flat.take_messages())
                .iter()
                .all(|input| input.position[1] == 25.0)
        );
    }

    #[test]
    fn wld_010_a_corrected_walker_stands_at_the_corrected_point_and_walks_on_elsewhere() {
        let args = args("");
        let mut walker = walker(&args, [50.0, 0.0, 50.0], Some(slope()));
        let goal = match walker.mode {
            Mode::Wander(goal) => goal,
            other => panic!("{other:?}"),
        };
        walker.act(&args, REPORT);
        walker.take_messages();
        walker.apply(
            &args,
            REPORT,
            ServerMessage::MoveCorrection(MoveCorrection {
                seq: 1,
                position: [50.0, 25.0, 50.0],
                heading: 0.0,
            }),
        );
        assert_eq!(walker.position, [50.0, 25.0, 50.0]);
        assert!(
            matches!(walker.mode, Mode::Wander(next) if next != goal),
            "{:?}",
            walker.mode
        );
        assert_eq!(walker.take_tally().corrections, 1);
        // The next step starts from the corrected point.
        walker.act(&args, REPORT * 2);
        let next = moves(&walker.take_messages());
        assert!(load::distance(next[0].position, [50.0, 0.0, 50.0]) <= 4.5 * 0.1 + 1e-4);
    }

    fn correction(seq: u16, position: [f32; 3]) -> ServerMessage {
        ServerMessage::MoveCorrection(MoveCorrection {
            seq,
            position,
            heading: 0.0,
        })
    }

    /// The walker's reports from `from` to `to` (exclusive), one report interval apart.
    fn run(walker: &mut Walker, args: &LoadArgs, from: u32, to: u32) -> Vec<MoveInput> {
        let mut sent = Vec::new();
        for report in from..to {
            walker.act(args, REPORT * report);
            sent.extend(moves(&walker.take_messages()));
        }
        sent
    }

    /// WLD-010, WLD-012 (engine #79): a walker whose step is refused at a point walks on more than
    /// a right angle away from it; refused again at that point it stands still for [`REST`], then
    /// walks away from both refused directions. It never sends a step in a refused direction from
    /// that point again. A correction of a report sent before the last correction was applied
    /// changes nothing.
    #[test]
    fn wld_010_a_refused_walker_turns_away_rests_and_never_resends_the_refused_step() {
        let args = args("--area 40,40,60,60");
        let here = [50.0, 0.0, 50.0];
        let mut walker = walker(&args, here, None);
        let first = run(&mut walker, &args, 1, 2);
        let refused = first[0].heading;
        walker.apply(&args, REPORT, correction(first[0].seq, here));
        assert_eq!(walker.position, here);

        // The next step leads away from the refused one.
        let second = run(&mut walker, &args, 2, 3);
        assert_eq!(second.len(), 1, "{second:?}");
        assert!(turn(second[0].heading, refused) > FRAC_PI_2, "{second:?}");
        assert!(load::distance(second[0].position, here) <= 4.5 * 0.1 + 1e-4);

        // A correction of a report sent before that one was applied answers a step the walker
        // took before it stood back: it neither moves the walker nor counts as a refusal here.
        let stepped = walker.position;
        walker.apply(&args, REPORT * 2, correction(first[0].seq, here));
        assert_eq!(walker.position, stepped);
        assert_eq!(walker.refusals.count, 1);

        // Refused again within a metre: the walker stands still for the rest, then walks away
        // from both refused directions.
        walker.apply(&args, REPORT * 2, correction(second[0].seq, here));
        assert_eq!(walker.refusals.count, 2);
        let rest = (REST.as_millis() / REPORT.as_millis()) as u32;
        assert!(run(&mut walker, &args, 3, 2 + rest).is_empty());
        let after = run(&mut walker, &args, 2 + rest, 3 + rest);
        assert_eq!(after.len(), 1);
        // More than a right angle from each when the two refused directions leave room for one
        // (they are less than a half turn apart); far from both in any case.
        let apart = turn(refused, second[0].heading);
        for heading in [refused, second[0].heading] {
            let away = turn(after[0].heading, heading);
            assert!(
                away > FRAC_PI_2 || apart > 0.9 * PI && away > FRAC_PI_2 * 0.8,
                "{after:?}"
            );
        }
        assert_eq!(walker.take_tally().corrections, 3);
    }

    /// Engine #79: a correction names the refused step by its sequence number, so the walker counts
    /// that step's direction as refused even when it has turned since; refused a second time at
    /// that point, it rests and then walks back the way it came, which the server accepted.
    #[test]
    fn wld_010_a_walker_refused_twice_at_a_point_walks_back_the_way_it_came() {
        let args = args("--area 0,0,100,100");
        let mut walker = walker(&args, [50.0, 0.0, 50.0], None);
        walker.mode = Mode::Wander([90.0, 0.0, 50.0]);
        let east = run(&mut walker, &args, 1, 11);
        assert!(east.iter().all(|input| (input.heading - FRAC_PI_2).abs() < 1e-5));
        // It turns north before the correction of its last eastward step comes.
        walker.mode = Mode::Wander([walker.position[0], 0.0, 90.0]);
        let north = run(&mut walker, &args, 11, 12);
        let accepted = east[8].position;
        walker.apply(&args, REPORT * 11, correction(east[9].seq, accepted));
        assert_eq!(walker.position, accepted);
        assert_eq!(walker.refusals.headings, vec![east[9].heading]);
        // The northward step was in flight: its correction is no new refusal.
        walker.apply(&args, REPORT * 11, correction(north[0].seq, accepted));
        assert_eq!(walker.refusals.count, 1);

        assert!(
            matches!(walker.mode, Mode::Wander(goal) if turn(load::heading(accepted, goal), FRAC_PI_2) > FRAC_PI_2)
        );
        // It walks south from there, and is refused again (a corner).
        walker.mode = Mode::Wander([accepted[0], 0.0, 10.0]);
        let next = run(&mut walker, &args, 12, 13);
        walker.apply(&args, REPORT * 12, correction(next[0].seq, accepted));
        assert_eq!(walker.refusals.count, 2);
        // Back west along its own trail, to the first point of it 2 m or more behind.
        match walker.mode {
            Mode::Wander([x, _, z]) => {
                assert!(
                    (x - east[3].position[0]).abs() < 1e-4 && (z - 50.0).abs() < 1e-4,
                    "{x} {z}"
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(walker.rest_until.is_some());
    }

    /// WLD-012 (engine #79): a walker corrected [`WINDOW_CORRECTIONS`] times within
    /// [`CORRECTION_WINDOW`], at points apart, stands still until the first of them is that long
    /// ago, so the server's suspect count (5 within 10 s) is never reached.
    #[test]
    fn wld_012_a_walker_corrected_often_stands_still_until_the_window_passes() {
        let args = args("--area 0,0,100,100");
        let mut walker = walker(&args, [50.0, 0.0, 50.0], None);
        let mut report = 1;
        for (index, x) in [20.0f32, 50.0, 80.0].into_iter().enumerate() {
            let sent = run(&mut walker, &args, report, report + 1);
            walker.apply(&args, REPORT * report, correction(sent[0].seq, [x, 0.0, 50.0]));
            report += 10;
            // The first two corrections, at points apart, leave the walker walking.
            if index < 2 {
                assert_eq!(walker.rest_until, None, "{index}");
            }
        }
        // The third, 2 s after the first: still until 10 s after the first (report 1).
        assert_eq!(walker.rest_until, Some(REPORT + CORRECTION_WINDOW));
        assert!(run(&mut walker, &args, report, 101).is_empty());
        assert_eq!(run(&mut walker, &args, 101, 102).len(), 1);
    }

    /// A ground with a wall along x = 55 that the server refuses every step across.
    struct Walled;

    impl Ground for Walled {
        fn height(&self, _: u16, _: [f32; 3]) -> Option<f32> {
            Some(0.0)
        }

        fn step(&self, _: u16, from: [f32; 3], to: [f32; 3]) -> Option<f32> {
            ((from[0] < 55.0) == (to[0] < 55.0)).then_some(0.0)
        }
    }

    /// ZON-102 (engine #79): a walker that tests its steps as the server does never sends one
    /// across a wall the server refuses; it turns away from the wall and keeps walking its side.
    #[test]
    fn zon_102_a_walker_never_sends_a_step_its_ground_refuses() {
        let args = args("--area 40,40,70,60");
        let mut walker = walker(&args, [50.0, 0.0, 50.0], Some(Arc::new(Walled)));
        let sent = run(&mut walker, &args, 1, 3000);
        assert!(sent.len() > 2000, "{}", sent.len());
        assert!(sent.iter().all(|input| input.position[0] < 55.0));
        // It reached the wall and walked along its side, not one spot.
        assert!(sent.iter().any(|input| input.position[0] > 54.0));
        let zs: Vec<f32> = sent.iter().map(|input| input.position[2]).collect();
        assert!(zs.iter().any(|&z| z < 45.0) && zs.iter().any(|&z| z > 55.0));
    }

    fn monster(x: f32, radius: f32) -> Seen {
        Seen {
            radius: Some(radius),
            ..seen(EntityKind::Monster, 7, 0, x, 50.0)
        }
    }

    fn attack_starts(messages: &[ClientMessage]) -> usize {
        messages
            .iter()
            .filter(|message| matches!(message, ClientMessage::AttackStart(_)))
            .count()
    }

    fn stats(reach: f32, interval: f32) -> SelfStats {
        SelfStats {
            hp: 100,
            hp_max: 100,
            mp: 0,
            mp_max: 0,
            stats: Vec::new(),
            experience: 0,
            hp_source: None,
            attack_interval: Some(interval),
            attack_reach: Some(reach),
            attack_centre_limit: None,
        }
    }

    fn strike(target: EntityId) -> ServerMessage {
        ServerMessage::AttackResult(AttackResult {
            attacker: ME,
            target,
            result: AttackOutcome::Hit,
            damage: 1,
            target_hp_pct: 90,
            kind: Some(AttackKind::Strike),
        })
    }

    /// WLD-080, INP-064 (Q-1753): with `SelfStats.attack_reach` 1, a monster of radius 0.5 is in
    /// the server's reach within 1.5 m of its centre; a walker 2.3 m away (in `--reach 2.5` as a
    /// centre distance) closes to 1.25 m before it sends `AttackStart`. While its own strikes
    /// come it sends nothing more.
    #[test]
    fn wld_080_inp_064_a_walker_closes_into_the_servers_reach_before_it_strikes() {
        let args = args("--reach 2.5");
        let mut walker = walker(&args, [50.0, 0.0, 50.0], None);
        assert_eq!(walker.attack_reach(&args), 2.5);
        walker.apply(&args, Duration::ZERO, ServerMessage::SelfStats(stats(1.0, 0.5)));
        assert_eq!(walker.attack_reach(&args), 1.0);
        // A later SelfStats without the reach keeps it.
        let mut unchanged = stats(1.0, 0.5);
        unchanged.attack_reach = None;
        walker.apply(&args, Duration::ZERO, ServerMessage::SelfStats(unchanged));
        assert_eq!(walker.attack_reach(&args), 1.0);

        walker.seen.insert(1, monster(52.3, 0.5));
        walker.mode = Mode::Hunt {
            target: 1,
            until: HUNT_LIMIT,
        };
        let mut started = None;
        for report in 1..40 {
            walker.act(&args, REPORT * report);
            if attack_starts(&walker.take_messages()) > 0 {
                started = Some(report);
                break;
            }
        }
        let started = started.unwrap();
        let distance = load::distance(walker.position, [52.3, 0.0, 50.0]);
        assert!(distance <= 1.25 + 1e-4, "{distance}");
        assert!(Reach::default().in_reach(distance, Some(0.5), 1.0));
        // Strikes every 0.5 s: no further AttackStart.
        for report in started + 1..started + 60 {
            if report % 5 == 0 {
                walker.apply(&args, REPORT * report, strike(1));
            }
            walker.act(&args, REPORT * report);
            assert_eq!(attack_starts(&walker.take_messages()), 0, "{report}");
        }
    }

    /// INP-063 (Q-1753): in reach as the walker judges it but with no own `AttackResult` for
    /// `combat.stall_intervals` (2) × the attack interval (0.5 s), the walker sends `AttackStart`
    /// again and steps nearer by `combat.approach_margin`, at most once per such span.
    #[test]
    fn inp_063_a_stalled_walker_resends_attack_start_and_steps_in() {
        let args = args("");
        let mut walker = walker(&args, [50.0, 0.0, 50.0], None);
        walker.self_stats(&stats(1.0, 0.5));
        // 1.2 m from a monster of radius 0.5: inside the approach distance (1.25 m).
        walker.seen.insert(1, monster(51.2, 0.5));
        walker.mode = Mode::Hunt {
            target: 1,
            until: HUNT_LIMIT,
        };
        walker.act(&args, REPORT);
        assert_eq!(attack_starts(&walker.take_messages()), 1);
        // Nothing for 0.9 s; at 1 s after the start, `AttackStart` again.
        for report in 2..11 {
            walker.act(&args, REPORT * report);
            let sent = walker.take_messages();
            assert_eq!(attack_starts(&sent), 0, "{report}");
            assert!(moves(&sent).is_empty(), "{report}");
        }
        walker.act(&args, REPORT * 11);
        assert_eq!(attack_starts(&walker.take_messages()), 1);
        // Then it steps in by the approach margin (1.2 → 1.0 m from the 1.25 − 0.25 limit).
        let mut stepped = Vec::new();
        for report in 12..16 {
            walker.act(&args, REPORT * report);
            stepped.extend(moves(&walker.take_messages()));
        }
        assert!(!stepped.is_empty());
        let distance = load::distance(walker.position, [51.2, 0.0, 50.0]);
        assert!(distance <= 1.0 + 1e-4, "{distance}");
        assert_eq!(walker.take_tally().attacks, 2);
    }

    /// Engine #79: a walker whose step towards its target is refused gives the target up for
    /// [`HUNT_LIMIT`] and walks away, instead of retrying the step.
    #[test]
    fn wld_010_a_walker_refused_on_the_way_to_its_target_gives_it_up() {
        let args = args("--area 40,40,70,60");
        let mut walker = walker(&args, [50.0, 0.0, 50.0], None);
        walker.seen.insert(1, monster(60.0, 0.5));
        walker.mode = Mode::Hunt {
            target: 1,
            until: HUNT_LIMIT,
        };
        let sent = run(&mut walker, &args, 1, 2);
        walker.apply(&args, REPORT, correction(sent[0].seq, [50.0, 0.0, 50.0]));
        assert!(matches!(walker.mode, Mode::Wander(_)), "{:?}", walker.mode);
        assert_eq!(walker.pick_target(&args), None);
        // Its own test refusing the way gives the target up too.
        let mut walled = self::walker(&args, [50.0, 0.0, 50.0], Some(Arc::new(Walled)));
        walled.seen.insert(1, monster(60.0, 0.5));
        walled.mode = Mode::Hunt {
            target: 1,
            until: HUNT_LIMIT,
        };
        let sent = run(&mut walled, &args, 1, 30);
        assert!(sent.iter().all(|input| input.position[0] < 55.0));
        assert!(matches!(walled.mode, Mode::Wander(_)), "{:?}", walled.mode);
        assert_eq!(walled.pick_target(&args), None);
        // After the hunt limit it may try again.
        walled.act(&args, HUNT_LIMIT * 2);
        assert_eq!(walled.pick_target(&args), Some(1));
    }

    /// Engine #93: any server placement the bot did not walk into (a push, a GM summon in the
    /// zone or into another zone) centres the area on the new point with the area's half-widths,
    /// a zone with its own `--zone-area` (or `--area zone:..`) giving its own; the bot then stays
    /// near the new point. A gate trip walks the zone's own area.
    #[test]
    fn srv_010_a_server_placement_centres_the_area_on_the_new_point_and_a_gate_trip_keeps_the_zone_area() {
        let args = args("--area 40,45,60,55 --area 2:0,0,20,30 --zone-area 4:0,0,8,8");
        assert_eq!(args.zone_areas[&2], Area::new([0.0, 0.0], [20.0, 30.0]));
        let mut walker = walker(&args, [50.0, 0.0, 50.0], None);
        assert_eq!(walker.area, Area::new([40.0, 45.0], [60.0, 55.0]));

        // A push inside the area centres it on the new point, 10 by 5 m each side as before.
        walker.apply(
            &args,
            REPORT,
            ServerMessage::Teleport(Teleport {
                position: [52.0, 1.0, 52.0],
                heading: 0.0,
            }),
        );
        assert_eq!(walker.area, Area::new([42.0, 47.0], [62.0, 57.0]));
        // A summon elsewhere in the zone moves the area there, and every step stays near it.
        walker.apply(
            &args,
            REPORT,
            ServerMessage::Teleport(Teleport {
                position: [200.0, 3.0, 300.0],
                heading: 0.0,
            }),
        );
        assert_eq!(walker.position, [200.0, 3.0, 300.0]);
        assert_eq!(walker.area, Area::new([190.0, 295.0], [210.0, 305.0]));
        for step in 2..200 {
            walker.act(&args, REPORT * step);
        }
        assert!(walker.area.contains(walker.position), "{:?}", walker.position);
        let tally = walker.take_tally();
        assert_eq!(tally.summons, 2);
        assert_eq!(
            tally.events.last().unwrap(),
            "placed in zone 1 at (200.0, 300.0): walks and fights in (190.0, 295.0) to (210.0, 305.0)"
        );

        // A summon into a zone with no area of its own: the bot completes the change and fights
        // around the new point with the same half-widths.
        let change = walker.apply(
            &args,
            REPORT * 200,
            ServerMessage::ZoneChange(ZoneChange {
                zone: 3,
                position: [80.0, 2.0, 90.0],
                heading: 0.0,
            }),
        );
        assert_eq!(change, Some((3, [80.0, 2.0, 90.0])));
        walker.arrive(&args, REPORT * 201, change.unwrap(), &[]);
        assert_eq!((walker.zone, walker.position), (3, [80.0, 2.0, 90.0]));
        assert_eq!(walker.area, Area::new([70.0, 85.0], [90.0, 95.0]));
        // Into a zone with its own area: that area's half-widths around the new point.
        walker.arrive(&args, REPORT * 202, (4, [30.0, 0.0, 30.0]), &[]);
        assert_eq!(walker.area, Area::new([26.0, 26.0], [34.0, 34.0]));

        // A gate trip into zone 2 walks the zone's own area, even from outside it.
        walker.mode = Mode::Travel {
            goal: [30.0, 0.0, 30.0],
            until: REPORT * 1000,
        };
        walker.arrive(&args, REPORT * 203, (2, [30.0, 0.0, 30.0]), &[]);
        assert_eq!(walker.area, Area::new([0.0, 0.0], [20.0, 30.0]));
        let tally = walker.take_tally();
        assert_eq!((tally.summons, tally.travels), (2, 1));
    }

    /// Engine #93: a target whose body reaches into the area is picked though its centre lies
    /// outside it (a large boss next to where a GM summoned the bots); one whose body stays out
    /// is not.
    #[test]
    fn srv_010_a_large_target_whose_body_reaches_into_the_area_is_picked() {
        let args = args("--area 40,40,60,60");
        let mut walker = walker(&args, [50.0, 0.0, 50.0], None);
        walker.seen.insert(1, monster(75.0, 14.0));
        assert_eq!(walker.pick_target(&args), None);
        walker.seen.insert(1, monster(75.0, 16.0));
        assert_eq!(walker.pick_target(&args), Some(1));
        assert!(Area::new([40.0, 40.0], [60.0, 60.0]).reaches([63.0, 0.0, 64.0], 5.0));
        assert!(!Area::new([40.0, 40.0], [60.0, 60.0]).reaches([64.0, 0.0, 64.0], 5.0));
    }

    /// Engine #93, WLD-097: a bot summoned into another zone fights there, and with `--revive`,
    /// revived at that zone's start outside its new area, walks back to the summoned place.
    #[test]
    fn wld_097_a_summoned_bot_revives_back_to_the_summoned_place() {
        let args = args("--revive --area 0,0,20,20");
        let mut walker = walker(&args, [10.0, 0.0, 10.0], None);
        let change = walker.apply(
            &args,
            REPORT,
            ServerMessage::ZoneChange(ZoneChange {
                zone: 2,
                position: [60.0, 0.0, 60.0],
                heading: 0.0,
            }),
        );
        let boss = Seen {
            radius: Some(2.0),
            ..seen(EntityKind::Monster, 7, 0, 63.0, 60.0)
        };
        walker.arrive(&args, REPORT * 2, change.unwrap(), &[]);
        walker.seen.insert(9, boss);
        assert_eq!(walker.area, Area::new([50.0, 50.0], [70.0, 70.0]));
        walker.act(&args, REPORT * 3);
        died(&mut walker, &args, REPORT * 4);
        respawned(&mut walker, &args, REPORT * 5, 2, [4.0, 0.0, 4.0]);
        assert!(walker.returning);
        let mut hunted = false;
        for step in 6..400 {
            walker.act(&args, REPORT * step);
            if matches!(walker.mode, Mode::Hunt { target: 9, .. }) {
                hunted = true;
                break;
            }
        }
        assert!(hunted && walker.area.contains(walker.position), "{walker:?}");
    }

    fn casts(messages: &[ClientMessage]) -> Vec<SkillCast> {
        messages
            .iter()
            .filter_map(|message| match message {
                ClientMessage::SkillCast(cast) => Some(cast.clone()),
                _ => None,
            })
            .collect()
    }

    fn fired(skill: u32, seq: u16, cooldown: f32) -> ServerMessage {
        ServerMessage::SkillFire(cs_proto::SkillFire {
            caster: ME,
            cast: u32::from(seq) + 900,
            skill,
            target: None,
            point: None,
            item: None,
            landing: 0.0,
            seq: Some(seq),
            cooldown: Some(cooldown),
        })
    }

    /// Reach 2, half-second strikes, 50 mana.
    fn caster_stats() -> SelfStats {
        SelfStats {
            mp: 50,
            mp_max: 50,
            ..stats(2.0, 0.5)
        }
    }

    fn book() -> Arc<SkillBook> {
        use crate::skills::{Aim, SkillInfo};
        let info = |aim| SkillInfo {
            aim,
            mp_cost: 1,
            cooldown_group: 0,
        };
        Arc::new(SkillBook::from([
            (11, info(Aim::Target)),
            (12, info(Aim::Ground)),
            (13, info(Aim::AroundSelf)),
            (21, info(Aim::FriendOrSelf)),
            (22, info(Aim::AroundSelf)),
        ]))
    }

    /// Engine #93, SKS-032, SKS-037: in reach of its target a bot casts its `--skill`s in turn
    /// every `--skill-interval`, each aimed as the release's data says, passing one whose
    /// cooldown runs; with no data it names the target and its position. Each fire is logged
    /// and counted.
    #[test]
    fn sks_032_a_hunting_bot_casts_its_skills_in_turn_aimed_by_their_data() {
        let args = args("--skill 11 --skill 12,13 --skill-interval 1s");
        assert_eq!(args.skills, [11, 12, 13]);
        let mut walker = walker(&args, [50.0, 0.0, 50.0], None);
        walker.set_skill_book(book());
        walker.self_stats(&caster_stats());
        walker.seen.insert(1, monster(51.0, 0.5));
        walker.mode = Mode::Hunt {
            target: 1,
            until: HUNT_LIMIT,
        };
        let mut sent = Vec::new();
        for report in 1..=60 {
            let now = REPORT * report;
            walker.act(&args, now);
            for cast in casts(&walker.take_messages()) {
                // 11 has a 3.5 s cooldown; the others none.
                let cooldown = if cast.skill == 11 { 3.5 } else { 0.0 };
                walker.apply(&args, now, fired(cast.skill, cast.seq, cooldown));
                sent.push((report, cast));
            }
        }
        let order: Vec<u32> = sent.iter().map(|(_, cast)| cast.skill).collect();
        // One cast a second; at 3.1 s 11 is still cooling down, so 12 and 13 fill in.
        assert_eq!(order, [11, 12, 13, 12, 13, 11], "{sent:?}");
        assert!(sent.windows(2).all(|pair| pair[1].0 - pair[0].0 >= 10));
        let (_, at_target) = &sent[0];
        assert_eq!((at_target.target, at_target.point), (Some(1), None));
        let (_, at_ground) = &sent[1];
        assert_eq!(
            (at_ground.target, at_ground.point),
            (None, Some([51.0, 0.0, 50.0]))
        );
        let (_, around) = &sent[2];
        assert_eq!((around.target, around.point), (None, None));
        let tally = walker.take_tally();
        assert_eq!((tally.casts, tally.skills[&11].fired), (6, 2));
        assert!(
            tally
                .events
                .contains(&"cast 12 at (51.0, 50.0): fired".to_owned()),
            "{:?}",
            tally.events
        );

        // Without the release's data every cast names the target and its position.
        let mut blind = walker_at(&args, [50.0, 0.0, 50.0]);
        blind.seen.insert(1, monster(51.0, 0.5));
        blind.mode = Mode::Hunt {
            target: 1,
            until: HUNT_LIMIT,
        };
        blind.act(&args, REPORT);
        let cast = casts(&blind.take_messages()).remove(0);
        assert_eq!(
            (cast.skill, cast.target, cast.point),
            (11, Some(1), Some([51.0, 0.0, 50.0]))
        );
        // A refusal is logged and the skill backs off: the rotation moves on to 12.
        blind.apply(
            &args,
            REPORT,
            ServerMessage::SkillFailed(cs_proto::SkillFailed {
                seq: Some(cast.seq),
                cast: None,
                skill: 11,
                code: cs_proto::SkillCode::NotKnown,
                detail: None,
                caster: None,
            }),
        );
        blind.act(&args, REPORT * 11);
        assert_eq!(casts(&blind.take_messages())[0].skill, 12);
        let tally = blind.take_tally();
        assert_eq!(tally.cast_failures, 1);
        assert_eq!(tally.events, ["cast 11 at entity 1: refused not_known"]);
    }

    fn member(id: cs_proto::CharId, entity: EntityId, hp: u32) -> ServerMessage {
        ServerMessage::PartyMember(cs_proto::PartyMember {
            member: cs_proto::Member {
                id,
                entity: Some(entity),
                name: format!("Member{id}"),
                leader: false,
                level: 1,
                class: 1,
                race: 1,
                nation: 1,
                hp,
                hp_max: 100,
                mp: 0,
                mp_max: 0,
                zone: 1,
                online: true,
            },
        })
    }

    /// Engine #93, NQS-065: every skill interval a healer casts its next `--heal` at the party
    /// member in view (or itself) with the lowest hp fraction under `--heal-below`: a single
    /// heal names that member, an area heal around the healer names nothing. With no one under
    /// it the healer strikes and casts its `--skill` at its target.
    #[test]
    fn nqs_065_a_healer_heals_the_lowest_member_under_the_threshold_else_strikes() {
        let args = args("--heal 21 --heal 22 --heal-below 80 --skill 11 --skill-interval 1s");
        assert_eq!((args.heals.clone(), args.heal_below), (vec![21, 22], 80.0));
        let mut walker = walker(&args, [50.0, 0.0, 50.0], None);
        walker.set_skill_book(book());
        walker.self_stats(&caster_stats());
        walker.seen.insert(1, monster(51.0, 0.5));
        for entity in [501, 502] {
            walker
                .seen
                .insert(entity, seen(EntityKind::Player, 0, 1, 52.0, 51.0));
        }
        walker.apply(&args, Duration::ZERO, member(41, 501, 70));
        walker.apply(&args, Duration::ZERO, member(42, 502, 50));
        walker.mode = Mode::Hunt {
            target: 1,
            until: HUNT_LIMIT,
        };
        walker.act(&args, REPORT);
        let first = casts(&walker.take_messages());
        assert_eq!(first.len(), 1, "{first:?}");
        assert_eq!((first[0].skill, first[0].target), (21, Some(502)));
        walker.apply(&args, REPORT, fired(21, first[0].seq, 0.0));
        // Nothing more within the interval; then the area heal, on the healer itself.
        for report in 2..11 {
            walker.act(&args, REPORT * report);
            assert!(casts(&walker.take_messages()).is_empty(), "{report}");
        }
        walker.act(&args, REPORT * 11);
        let second = casts(&walker.take_messages());
        assert_eq!(
            (second[0].skill, second[0].target, second[0].point),
            (22, None, None)
        );
        walker.apply(&args, REPORT * 11, fired(22, second[0].seq, 0.0));
        // Everyone above 80 %: the healer's own role, its skill at the monster.
        walker.apply(
            &args,
            REPORT * 12,
            ServerMessage::PartyVitals(cs_proto::PartyVitals {
                vitals: [41, 42]
                    .map(|id| cs_proto::PartyVital {
                        member: id,
                        hp: 90,
                        hp_max: 100,
                        mp: 0,
                        mp_max: 0,
                    })
                    .to_vec(),
            }),
        );
        walker.act(&args, REPORT * 21);
        let third = casts(&walker.take_messages());
        assert_eq!((third[0].skill, third[0].target), (11, Some(1)));
        // The healer itself under the threshold, from its `SelfStats`.
        walker.apply(&args, REPORT * 21, fired(11, third[0].seq, 0.0));
        let mut hurt = caster_stats();
        hurt.hp = 10;
        walker.self_stats(&hurt);
        walker.act(&args, REPORT * 31);
        let fourth = casts(&walker.take_messages());
        assert_eq!((fourth[0].skill, fourth[0].target), (21, Some(ME)));
        let events = walker.take_tally().events;
        assert!(
            events.contains(&"cast 21 at entity 502: fired".to_owned())
                && events.contains(&"cast 22 at self: fired".to_owned()),
            "{events:?}"
        );
    }

    /// SKS-022 (engine #93): with `--skill-tabs` the bot spends the free points a GM gives it,
    /// logs the spend, and a skill the server refused before is cast again at once.
    #[test]
    fn sks_022_a_bot_spends_free_points_by_its_skill_tabs() {
        let args = args("--skill-tabs 3:5 --skill 11 --skill-interval 1s");
        assert_eq!(args.skill_tabs, [(3, 5)]);
        let mut walker = walker(&args, [50.0, 0.0, 50.0], None);
        let points = |reason, free, held| {
            ServerMessage::SkillPoints(cs_proto::SkillPoints {
                reason,
                free,
                pages: vec![cs_proto::SkillPagePoints {
                    page: 3,
                    points: held,
                }],
            })
        };
        walker.apply(
            &args,
            Duration::ZERO,
            points(cs_proto::SkillPointsReason::Enter, 0, 0),
        );
        assert!(walker.take_messages().is_empty());
        walker.apply(&args, REPORT, points(cs_proto::SkillPointsReason::Gm, 9, 0));
        assert!(matches!(
            walker.take_messages().as_slice(),
            [ClientMessage::SkillPointSpend(cs_proto::SkillPointSpend {
                page: 3,
                points: 5
            })]
        ));
        walker.apply(&args, REPORT, points(cs_proto::SkillPointsReason::Spend, 4, 5));
        assert!(walker.take_messages().is_empty());
        let events = walker.take_tally().events;
        assert_eq!(
            events.last().unwrap(),
            "spent 5 skill points on page 3: the page holds 5, 4 free"
        );
    }

    fn respawn_requests(messages: &[ClientMessage]) -> usize {
        messages
            .iter()
            .filter(|message| matches!(message, ClientMessage::RespawnRequest(_)))
            .count()
    }

    fn died(walker: &mut Walker, args: &LoadArgs, now: Duration) {
        walker.apply(
            args,
            now,
            ServerMessage::Death(Death {
                id: ME,
                killer: Some(77),
            }),
        );
    }

    fn respawned(walker: &mut Walker, args: &LoadArgs, now: Duration, zone: u16, position: [f32; 3]) {
        walker.apply(
            args,
            now,
            ServerMessage::Respawn(cs_proto::Respawn {
                zone,
                position,
                heading: 0.0,
                hp: 100,
                mp: 50,
            }),
        );
    }

    /// #85, WLD-097: with or without `--revive` a dead bot asks to respawn at once and again
    /// every [`RESPAWN_RETRY`] until the server places it, as does one that enters dead. Revived
    /// outside its area, only a `--revive` bot is set to walk back and strike on its return; one
    /// without wanders its area as before.
    #[test]
    fn wld_097_a_dead_bot_always_asks_to_respawn_and_revive_adds_the_walk_back() {
        for flags in ["--area 40,40,60,60", "--area 40,40,60,60 --revive"] {
            let args = args(flags);
            let mut walker = walker(&args, [50.0, 0.0, 50.0], None);
            walker.take_messages();
            died(&mut walker, &args, REPORT * 10);
            walker.act(&args, REPORT * 10);
            assert_eq!(respawn_requests(&walker.take_messages()), 1, "{flags}");
            // Nothing else while dead; again after the retry time.
            let mut sent = Vec::new();
            for step in 11..(10 + RESPAWN_RETRY.as_millis() as u32 / 100) {
                walker.act(&args, REPORT * step);
                sent.extend(walker.take_messages());
            }
            assert!(sent.is_empty(), "{flags}: {sent:?}");
            walker.act(&args, REPORT * 10 + RESPAWN_RETRY);
            assert_eq!(respawn_requests(&walker.take_messages()), 1, "{flags}");

            respawned(&mut walker, &args, REPORT * 50, 1, [10.0, 0.0, 50.0]);
            assert!(!walker.dead);
            assert!(matches!(walker.mode, Mode::Wander(goal) if walker.area.contains(goal)));
            assert_eq!(walker.returning, args.revive, "{flags}");
            let events = walker.take_tally().events;
            assert!(
                events[0].starts_with("died in zone 1 at (50.0, 50.0), killed by entity 77"),
                "{events:?}"
            );
            assert_eq!(
                events[1].ends_with("outside its area: walks back"),
                args.revive,
                "{flags}: {events:?}"
            );

            // A bot that enters dead asks at once too.
            let entered = Entered {
                me: ME,
                nation: 1,
                zone: 1,
                position: [50.0, 0.0, 50.0],
                tick: 100,
                tick_rate: 20,
                dead: true,
            };
            let mut walker = Walker::new(0, &args, (entered, &[]), 7, Duration::ZERO, None);
            walker.act(&args, Duration::ZERO);
            assert_eq!(respawn_requests(&walker.take_messages()), 1, "{flags}");
        }
    }

    /// #85: a boss of millions of hit points is struck for many hunt limits: each own strike
    /// renews the hunt, and a far target is chased while the bot keeps getting nearer. With no
    /// strike and no step nearer for a hunt limit the bot gives the target up and leaves it alone.
    #[test]
    fn srv_010_a_hunt_lasts_while_strikes_land_or_the_bot_gets_nearer() {
        let args = args("--area 0,0,300,300");
        let strike = |target: EntityId| {
            ServerMessage::AttackResult(AttackResult {
                attacker: ME,
                target,
                result: AttackOutcome::Hit,
                damage: 1,
                target_hp_pct: 99,
                kind: Some(AttackKind::Strike),
            })
        };
        let mut walker = walker(&args, [50.0, 0.0, 50.0], None);
        walker.seen.insert(1, seen(EntityKind::Monster, 7, 0, 51.0, 50.0));
        walker.mode = Mode::Hunt {
            target: 1,
            until: HUNT_LIMIT,
        };
        // Four hunt limits of strikes landing every half second.
        let reports = 4 * HUNT_LIMIT.as_millis() as u32 / 100;
        for report in 1..=reports {
            let now = REPORT * report;
            walker.act(&args, now);
            if report % 5 == 0 {
                walker.apply(&args, now, strike(1));
            }
            assert!(
                matches!(walker.mode, Mode::Hunt { target: 1, .. }),
                "report {report}: {:?}",
                walker.mode
            );
        }
        // The strikes stop: one hunt limit later it gives up and leaves the target alone.
        let quiet = REPORT * reports;
        let mut report = reports;
        while matches!(walker.mode, Mode::Hunt { .. }) {
            report += 1;
            walker.act(&args, REPORT * report);
        }
        // The stall rule's steps in (INP-063) bring it nearer a few times first, which counts.
        let gave_up = REPORT * report - quiet;
        assert!(gave_up >= HUNT_LIMIT && gave_up < HUNT_LIMIT * 3, "{gave_up:?}");
        assert_eq!(walker.pick_target(&args), None);

        // A target 250 m off, more than a hunt limit away at 4.5 m/s: chased all the way.
        let mut walker = walker_at(&args, [10.0, 0.0, 10.0]);
        walker
            .seen
            .insert(2, seen(EntityKind::Monster, 7, 0, 260.0, 10.0));
        walker.mode = Mode::Hunt {
            target: 2,
            until: HUNT_LIMIT,
        };
        let mut report = 0;
        while load::distance(walker.position, [260.0, 0.0, 10.0]) > 1.5 {
            report += 1;
            assert!(report < 1000);
            walker.act(&args, REPORT * report);
            assert!(
                matches!(walker.mode, Mode::Hunt { target: 2, .. }),
                "{:?}",
                walker.mode
            );
        }
        assert!(REPORT * report > HUNT_LIMIT);
        for more in 1..=5 {
            walker.act(&args, REPORT * (report + more));
        }
        assert!(
            walker
                .take_messages()
                .iter()
                .any(|message| matches!(message, ClientMessage::AttackStart(start) if start.target == 2))
        );
    }

    fn walker_at(args: &LoadArgs, position: [f32; 3]) -> Walker {
        walker(args, position, None)
    }

    /// #85, WLD-097: a bot revived at the zone's start outside its area walks back with its
    /// walker and strikes a target as soon as it is inside; one revived inside strikes at once;
    /// one revived in another zone stays there.
    #[test]
    fn wld_097_a_revived_bot_walks_back_to_its_area_and_strikes_again() {
        let args = args("--revive --area 40,40,60,60");
        let mut walker = walker(&args, [50.0, 0.0, 50.0], None);
        walker.seen.insert(1, seen(EntityKind::Monster, 7, 0, 56.0, 50.0));
        died(&mut walker, &args, REPORT);
        respawned(&mut walker, &args, REPORT * 2, 1, [10.0, 0.0, 50.0]);
        assert!(walker.returning && !walker.dead);
        assert!(matches!(walker.mode, Mode::Wander(goal) if walker.area.contains(goal)));
        let mut back = None;
        for step in 3..200 {
            walker.act(&args, REPORT * step);
            if back.is_none() && !walker.returning {
                back = Some(walker.position);
            }
            if matches!(walker.mode, Mode::Hunt { .. }) {
                break;
            }
        }
        let back = back.unwrap();
        // It turned to the target on its first step inside the area.
        assert!(walker.area.contains(back) && back[0] < 41.0, "{back:?}");
        assert!(
            matches!(walker.mode, Mode::Hunt { target: 1, .. }),
            "{:?}",
            walker.mode
        );
        let moves = moves(&walker.take_messages());
        // Every step went towards the area: x only grew.
        assert!(
            moves
                .windows(2)
                .all(|pair| pair[1].position[0] >= pair[0].position[0] - 1e-3)
        );
        let tally = walker.take_tally();
        assert_eq!((tally.deaths, tally.respawns), (1, 1));
        assert!(
            tally.events[1].contains("outside its area: walks back"),
            "{:?}",
            tally.events
        );
        assert!(
            tally.events[2].starts_with("is back in its area"),
            "{:?}",
            tally.events
        );

        // Revived inside its area: it hunts at once.
        died(&mut walker, &args, REPORT * 300);
        respawned(&mut walker, &args, REPORT * 301, 1, [45.0, 0.0, 45.0]);
        assert!(!walker.returning);
        assert!(matches!(walker.mode, Mode::Hunt { target: 1, .. }));

        // Revived in another zone (after the zone change): it stays there.
        died(&mut walker, &args, REPORT * 400);
        let change = walker.apply(
            &args,
            REPORT * 401,
            ServerMessage::ZoneChange(ZoneChange {
                zone: 2,
                position: [5.0, 0.0, 5.0],
                heading: 0.0,
            }),
        );
        walker.arrive(&args, REPORT * 402, change.unwrap(), &[]);
        respawned(&mut walker, &args, REPORT * 403, 2, [5.0, 0.0, 5.0]);
        assert!(!walker.returning && !walker.dead);
        assert!(walker.area.contains(walker.position));
        let events = walker.take_tally().events;
        assert!(
            events.last().unwrap().contains("it stays in this zone"),
            "{events:?}"
        );
    }

    /// #85: a walker with a party sends its party machine's invitations and answers and logs its
    /// lines; a dead walker invites no one, and a death leaves its party as it is.
    #[test]
    fn nqs_061_a_walker_carries_its_partys_messages_and_keeps_it_through_death() {
        use crate::party::{Party, Plan, Roster};

        let args = args("--revive --party --bots 2");
        let plan = Plan {
            bots: 2,
            size: 8,
            outside: Vec::new(),
            join: None,
        };
        let roster = Roster::new(2);
        let mut leader = walker(&args, [50.0, 0.0, 50.0], None);
        leader.join_party(Party::new(0, &plan, roster.clone(), (500, "Lead"), Duration::ZERO).unwrap());
        let mut member = walker(&args, [52.0, 0.0, 50.0], None);
        member.join_party(Party::new(1, &plan, roster, (501, "Follow"), Duration::ZERO).unwrap());

        died(&mut leader, &args, Duration::ZERO);
        leader.act(&args, REPORT);
        let sent = leader.take_messages();
        assert!(
            !sent
                .iter()
                .any(|message| matches!(message, ClientMessage::PartyInvite(_))),
            "{sent:?}"
        );
        respawned(&mut leader, &args, REPORT * 2, 1, [50.0, 0.0, 50.0]);
        leader.act(&args, REPORT * 3);
        let invites: Vec<String> = leader
            .take_messages()
            .into_iter()
            .filter_map(|message| match message {
                ClientMessage::PartyInvite(invite) => Some(invite.name),
                _ => None,
            })
            .collect();
        assert_eq!(invites, ["Follow"]);

        member.apply(
            &args,
            REPORT * 3,
            ServerMessage::PartyInvited(cs_proto::PartyInvited {
                from: 500,
                name: "Lead".into(),
                level: 1,
                class: 1,
                expires: 60,
            }),
        );
        assert!(member.take_messages().iter().any(|message| matches!(
            message,
            ClientMessage::PartyAnswer(answer) if answer.from == 500 && answer.accept
        )));
        assert!(
            member
                .take_tally()
                .events
                .iter()
                .any(|line| line == "accepts the party invitation of Lead")
        );
        member.apply(
            &args,
            REPORT * 4,
            ServerMessage::PartyInfo(cs_proto::PartyInfo {
                party: 3,
                leader: 500,
                loot: cs_proto::PartyLootMode::Taker,
                max_size: 8,
            }),
        );
        died(&mut member, &args, REPORT * 5);
        assert_eq!(member.party().unwrap().formed().unwrap().id, 3);
    }
}

#[cfg(test)]
mod room_tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

    use cs_proto::{Death, EntitySpawn, EntityState};

    use super::*;
    use crate::event::{EventPlan, Goals};
    use crate::load::{Command, parse_args};
    use crate::surfaces::{Lean, Shape, SurfaceBook};

    const ME: EntityId = 1000;

    fn args() -> LoadArgs {
        let line = "--addr 127.0.0.1:1 --realm r --pin A --radius 10 --event 4";
        match parse_args(line.split_whitespace().map(str::to_owned)).unwrap() {
            Command::Run(args) => *args,
            other => panic!("{other:?}"),
        }
    }

    /// Flat ground at 0 west of x = 30, a chasm 20 m down east of it; zone 1's template 70 is a walkable slab.
    struct Chasm;

    impl Ground for Chasm {
        fn height(&self, _: u16, [x, _, _]: [f32; 3]) -> Option<f32> {
            Some(if x < 30.0 { 0.0 } else { -20.0 })
        }

        fn surfaces(&self, zone: u16) -> Option<Arc<SurfaceBook>> {
            let mut book = SurfaceBook::default();
            book.add(
                70,
                Shape::new(
                    &[
                        [-2.0, 0.0, 0.0, 2.0, 10.0, 0.0, 2.0, 0.0, 0.0],
                        [-2.0, 0.0, 0.0, -2.0, 10.0, 0.0, 2.0, 10.0, 0.0],
                    ],
                    1.0,
                    Some(Lean {
                        degrees: 90.0,
                        speed: 45.0,
                    }),
                ),
            );
            (zone == 1).then(|| Arc::new(book))
        }
    }

    fn walker(args: &LoadArgs, position: [f32; 3]) -> Walker {
        let entered = Entered {
            me: ME,
            nation: 1,
            zone: 1,
            position,
            tick: 100,
            tick_rate: 20,
            dead: false,
        };
        let mut walker = Walker::new(0, args, (entered, &[]), 7, Duration::ZERO, Some(Arc::new(Chasm)));
        walker.set_event_run();
        walker
    }

    fn spawn(
        id: EntityId,
        kind: EntityKind,
        template: u32,
        nation: u8,
        [x, z]: [f32; 2],
        state: u32,
    ) -> ServerMessage {
        ServerMessage::EntitySpawn(EntitySpawn {
            id,
            kind,
            template,
            name: format!("e{id}"),
            position: [x, 0.0, z],
            heading: 0.0,
            nation,
            level: 1,
            hp_pct: 100,
            state,
            appearance: Vec::new(),
            equipment: Vec::new(),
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
        })
    }

    fn goals(index: usize) -> Goals {
        let plan = EventPlan {
            event: 4,
            boss: vec![50],
            ..EventPlan::default()
        };
        Goals::new(index, 1, &plan, None)
    }

    /// Engine #261: in an event run a bot strikes nothing outside a room; in one it goes for its goals wherever they
    /// are in view, by role (an objective bot for the boss far outside its area, a fighter for the enemy player); at
    /// the result it stops striking and stands still; back out of the room it strikes nothing again.
    #[test]
    fn rom_030_in_a_room_the_bot_goes_for_its_goals_and_holds_at_the_result() {
        let args = args();
        let mut walker = walker(&args, [10.0, 0.0, 10.0]);
        let s = Duration::from_secs;
        for message in [
            spawn(1, EntityKind::Monster, 50, 0, [200.0, 10.0], 0),
            spawn(2, EntityKind::Player, 0, 2, [14.0, 10.0], 0),
            spawn(3, EntityKind::Monster, 9, 0, [11.0, 10.0], 0),
        ] {
            walker.apply(&args, s(0), message);
        }
        assert_eq!(walker.pick_target(&args), None, "outside a room: nothing");
        walker.enter_room(&args, s(1), goals(1), 80.0);
        assert!(walker.in_room());
        assert!(
            matches!(walker.mode, Mode::Hunt { target: 1, .. }),
            "{:?}",
            walker.mode
        );
        walker.enter_room(&args, s(1), goals(0), 80.0);
        assert!(
            matches!(walker.mode, Mode::Hunt { target: 2, .. }),
            "{:?}",
            walker.mode
        );
        walker.act(&args, s(1));
        assert_eq!(walker.last_fight, Some([14.0, 0.0, 10.0]));
        walker.hold(s(2));
        walker.take_messages();
        assert_eq!(walker.pick_target(&args), None);
        for report in 0..10 {
            walker.act(&args, s(2) + REPORT * report);
        }
        assert!(
            walker.take_messages().iter().all(|message| !matches!(
                message,
                ClientMessage::AttackStart(_) | ClientMessage::MoveInput(_)
            )),
            "ROM-032: no strike and no step after the result"
        );
        walker.leave_room(&args);
        assert!(!walker.in_room());
        assert_eq!(walker.pick_target(&args), None);

        // A fighter striking a monster turns to an enemy player that comes into view; wandering, it goes for a goal
        // as soon as one is in view.
        let mut walker = self::walker(&args, [10.0, 0.0, 10.0]);
        walker.apply(&args, s(0), spawn(3, EntityKind::Monster, 9, 0, [11.0, 10.0], 0));
        walker.enter_room(&args, s(0), goals(0), 80.0);
        assert!(matches!(walker.mode, Mode::Hunt { target: 3, .. }));
        walker.apply(&args, s(1), spawn(2, EntityKind::Player, 0, 2, [30.0, 10.0], 0));
        walker.act(&args, s(1));
        assert!(
            matches!(walker.mode, Mode::Hunt { target: 2, .. }),
            "{:?}",
            walker.mode
        );
        let mut walker = self::walker(&args, [10.0, 0.0, 10.0]);
        walker.enter_room(&args, s(0), goals(0), 80.0);
        assert!(matches!(walker.mode, Mode::Wander(_)));
        walker.apply(&args, s(1), spawn(2, EntityKind::Player, 0, 2, [30.0, 10.0], 0));
        walker.act(&args, s(1));
        assert!(
            matches!(walker.mode, Mode::Hunt { target: 2, .. }),
            "{:?}",
            walker.mode
        );
    }

    /// ROM-022, engine #261: revived at the team's arrival, a bot with no goal in view walks back to where it last
    /// fought.
    #[test]
    fn rom_022_a_bot_revived_in_the_room_walks_back_to_the_fight() {
        let args = args();
        let mut walker = walker(&args, [10.0, 0.0, 10.0]);
        let s = Duration::from_secs;
        walker.apply(&args, s(0), spawn(2, EntityKind::Player, 0, 2, [20.0, 10.0], 0));
        walker.enter_room(&args, s(0), goals(0), 80.0);
        walker.act(&args, s(0));
        assert_eq!(walker.last_fight, Some([20.0, 0.0, 10.0]));
        walker.apply(
            &args,
            s(1),
            ServerMessage::Death(Death {
                id: ME,
                killer: Some(2),
            }),
        );
        walker.apply(
            &args,
            s(1),
            ServerMessage::EntityDespawn(cs_proto::EntityDespawn {
                id: 2,
                reason: cs_proto::EntityDespawnReason::OutOfRange,
            }),
        );
        walker.apply(
            &args,
            s(11),
            ServerMessage::Respawn(cs_proto::Respawn {
                zone: 1,
                position: [2.0, 0.0, 2.0],
                heading: 0.0,
                hp: 100,
                mp: 50,
            }),
        );
        assert_eq!(walker.mode, Mode::Wander([20.0, 0.0, 10.0]));
        let tally = walker.take_tally();
        assert!(
            tally
                .events
                .iter()
                .any(|line| line.contains("walks back to the fight")),
            "{:?}",
            tally.events
        );
    }

    /// Engine #261, ZON-105: in a room a bot takes no step down into a chasm (it is refused and turns away) but
    /// outside a room it would; a correction beside a walkable NPC counts apart, one elsewhere does not.
    #[test]
    fn zon_105_a_room_bot_waits_at_a_gap_and_counts_corrections_on_walkable_npcs() {
        let args = args();
        let s = Duration::from_secs;
        let mut outside = walker(&args, [29.9, 0.0, 10.0]);
        outside.mode = Mode::Wander([40.0, 0.0, 10.0]);
        outside.act(&args, s(0));
        assert!(
            outside.position[1] < -10.0,
            "outside a room it steps down: {:?}",
            outside.position
        );

        let mut walker = walker(&args, [29.9, 0.0, 10.0]);
        walker.enter_room(&args, s(0), goals(0), 80.0);
        walker.mode = Mode::Wander([40.0, 0.0, 10.0]);
        walker.act(&args, s(0));
        assert_eq!(walker.position, [29.9, 0.0, 10.0], "it waits at the gap");
        assert_ne!(
            walker.mode,
            Mode::Wander([40.0, 0.0, 10.0]),
            "and walks elsewhere"
        );

        // A slab at (10, 10) upright, then open: its circle reaches about 10.2 m.
        walker.apply(&args, s(1), spawn(5, EntityKind::Npc, 70, 0, [10.0, 10.0], 0));
        walker.apply(
            &args,
            s(2),
            ServerMessage::EntityState(EntityState {
                id: 5,
                hp_pct: 100,
                state: entity_state_bits::OPEN,
            }),
        );
        walker.position = [10.0, 0.0, 14.0];
        walker.mode = Mode::Wander([10.0, 0.0, 18.0]);
        walker.act(&args, s(5));
        let seq = walker.seq;
        walker.apply(
            &args,
            s(5),
            ServerMessage::MoveCorrection(MoveCorrection {
                seq,
                position: [10.0, 0.0, 14.0],
                heading: 0.0,
            }),
        );
        walker.position = [-20.0, 0.0, 10.0];
        walker.mode = Mode::Wander([-25.0, 0.0, 10.0]);
        walker.act(&args, s(6));
        let seq = walker.seq;
        walker.apply(
            &args,
            s(6),
            ServerMessage::MoveCorrection(MoveCorrection {
                seq,
                position: [-20.0, 0.0, 10.0],
                heading: 0.0,
            }),
        );
        let tally = walker.take_tally();
        assert_eq!(
            (tally.corrections, tally.surface_corrections),
            (2, 1),
            "{:?}",
            tally.events
        );
    }
}
