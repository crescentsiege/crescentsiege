//! Random play (specs/60 TST-053): a seeded generator of timed player inputs, a player that
//! turns them into requests and keeps what it sent and saw, the rules that always hold, checked
//! on that log, and delta debugging that cuts a failing sequence down.
//!
//! Like the walker ([`crate::walk`]) this has no I/O and no clock of its own. A driver sends
//! what [`Player::act`] and [`Player::report`] return, feeds every server message to
//! [`Player::saw`] with the time it arrived, carries out the server-side inputs
//! ([`Action::Stun`], [`Action::Kill`]) through its server's test hooks, logging them with
//! [`Player::hooked`], and at the end reads the server's state into an [`EndState`] for
//! [`check`].
//!
//! **Time.** Every time is the driver's clock since the run began. The link adds a one-way delay
//! in `one_way ..= one_way + jitter` to each frame and keeps each direction's order
//! (`cs_net::LinkDelay`). A request sent at `t` is handled by the server in
//! `t + one_way ..= t + one_way + jitter + tick` (it waits at most a tick to be handled); a
//! message that arrived at `r` was sent in `r - one_way - jitter ..= r - one_way`. A check
//! reports a fault only when every timing those bounds allow breaks a rule: an order that the
//! delay could explain is never a fault.
//!
//! **The rules** ([`Check`]):
//! 1. every `SkillCast` gets exactly one answer (`SkillFailed`, an instant `SkillFire`, or
//!    `SkillCastStart`), and every started cast ends exactly once (`SkillFire` or
//!    `SkillInterrupted`); a strike is due in each stretch where auto-attack is surely on;
//! 2. no two strikes come closer than the attack interval (WLD-080);
//! 3. no cast fires after something that cancels it (SKS-035: a move under `cancel_on_move`,
//!    `SkillCancel`, a stun, the target's death), and no strike lands while auto-attack is surely
//!    off, the player surely sits or a main cast surely runs (WLD-035, WLD-080, SKS-034);
//! 4. at the end the server's mana, cooldowns, selection, auto-attack and posture are what the
//!    messages the client got say (SKS-036, SKS-037, WLD-035);
//! 5. every refusal and interruption is one the spec calls for and the state then explains
//!    (SKS-031's checks, SKS-035's reasons); any other is a finding.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::time::Duration;

use cs_proto::{
    AttackStart, AttackStop, ClientMessage, CooldownKey as WireKey, EntityId, ItemCode, ItemMove, MoveInput,
    MoveMode, Pos, Posture, ServerMessage, SkillCancel, SkillCast, SkillCode, SkillInterruptedReason, Target,
    entity_state_bits,
};

/// How a [`Action::Move`] moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Gait {
    Walk,
    Run,
    Back,
}

/// One input of random play: the player's own (TST-052's inputs) and two the server's test hooks
/// carry out, so that a stun and a target's death fall at random too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// `AttackStart` on the selected target (nothing without one).
    AttackOn,
    /// `AttackStop`.
    AttackOff,
    /// `SkillCast` of the setup's skill at this index, at the selected target when it aims at one.
    Cast(u8),
    /// `SkillCancel`.
    Cancel,
    /// Start (or turn) moving in this gait, towards one of eight headings.
    Move(Gait, u8),
    /// `MoveInput` with mode `stop`.
    Stop,
    /// `Target` naming the setup's target at this index, or none.
    Target(Option<u8>),
    /// Stop if moving, then `Posture { sitting: true }`.
    Sit,
    /// `Posture { sitting: false }`.
    Stand,
    /// `ItemMove` of the other weapon into the hand (the held one swaps into its place).
    Weapon,
    /// Server side: the first target strikes the player with a stun ([`Setup::stun`]).
    Stun,
    /// Server side: the target at this index dies.
    Kill(u8),
}

/// An action after a wait, in milliseconds since the previous step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub wait_ms: u16,
    pub action: Action,
}

impl Step {
    pub const fn new(wait_ms: u16, action: Action) -> Self {
        Self { wait_ms, action }
    }
}

/// Write `steps` as the Rust literal a named regression test keeps.
pub fn literal(steps: &[Step]) -> String {
    let mut out = String::from("&[\n");
    for step in steps {
        let _ = writeln!(out, "    Step::new({}, Action::{:?}),", step.wait_ms, step.action);
    }
    out.push(']');
    out.replace("Action::Move(", "Action::Move(Gait::")
}

/// The splitmix64 generator: small, fixed, and the same on every platform.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed ^ 0x5DEE_CE66_D1CE_4E5B)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number in `0..n` (0 when `n` is 0).
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next_u64() % n }
    }
}

/// What the generator draws from.
#[derive(Debug, Clone, Copy)]
pub struct Draw {
    pub skills: u8,
    pub targets: u8,
    /// Draw [`Action::Stun`] and [`Action::Kill`] too.
    pub server_inputs: bool,
}

/// `count` random steps for `seed`. Waits are mostly short (inside a swing or a cast), some none
/// (the same frame), some long enough for an interval or a cooldown to pass.
pub fn generate(seed: u64, count: usize, draw: Draw) -> Vec<Step> {
    let mut rng = Rng::new(seed);
    (0..count)
        .map(|_| {
            let wait_ms = match rng.below(10) {
                0 => 0,
                1..=5 => 20 + rng.below(330),
                6..=8 => 350 + rng.below(650),
                _ => 1_000 + rng.below(1_500),
            };
            let action = match rng.below(if draw.server_inputs { 100 } else { 94 }) {
                0..=11 => Action::AttackOn,
                12..=16 => Action::AttackOff,
                17..=44 => Action::Cast(rng.below(u64::from(draw.skills)) as u8),
                45..=49 => Action::Cancel,
                50..=63 => {
                    let gait = match rng.below(3) {
                        0 => Gait::Walk,
                        1 => Gait::Run,
                        _ => Gait::Back,
                    };
                    Action::Move(gait, rng.below(8) as u8)
                }
                64..=71 => Action::Stop,
                72..=80 => match rng.below(u64::from(draw.targets) + 1) {
                    0 => Action::Target(None),
                    n => Action::Target(Some((n - 1) as u8)),
                },
                81..=84 => Action::Sit,
                85..=88 => Action::Stand,
                89..=93 => Action::Weapon,
                94..=96 => Action::Stun,
                _ => Action::Kill(rng.below(u64::from(draw.targets)) as u8),
            };
            Step {
                wait_ms: wait_ms as u16,
                action,
            }
        })
        .collect()
}

/// A skill of the setup, as its table row has it.
#[derive(Debug, Clone)]
pub struct SkillSpec {
    pub id: u32,
    pub cast_time: Duration,
    pub cooldown: Duration,
    /// The cooldown key: the group when not 0, else the skill (SKS-037).
    pub group: u16,
    pub mp_cost: u32,
    pub cancel_on_move: bool,
    /// Weapon kinds one of which a hand must hold; empty for none (SKS-031 step 8).
    pub weapons: Vec<u16>,
    /// `aim = target`: the cast names the selected target.
    pub aimed: bool,
}

impl SkillSpec {
    pub fn key(&self) -> Key {
        if self.group == 0 {
            Key::new(WireKey::Skill, self.id)
        } else {
            Key::new(WireKey::Group, u32::from(self.group))
        }
    }
}

/// A cooldown key as `Cooldowns` and the test hook name it: a group's or a skill's id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    pub group: bool,
    pub id: u32,
}

impl Key {
    pub fn new(key: WireKey, id: u32) -> Self {
        Self {
            group: matches!(key, WireKey::Group),
            id,
        }
    }
}

/// A weapon the player owns: one is held at [`Setup::hand`], the other waits in the bag.
#[derive(Debug, Clone)]
pub struct Weapon {
    pub serial: u64,
    pub kind: u16,
    /// Where it lies when not held.
    pub bag: Pos,
}

/// The fixture as the player sees it.
#[derive(Debug, Clone)]
pub struct Setup {
    pub me: EntityId,
    pub start: [f32; 3],
    /// The template of each target slot; [`Player::saw`] follows its live copy.
    pub target_templates: Vec<u32>,
    /// Entities of the target templates at the start, by slot.
    pub targets: Vec<EntityId>,
    pub skills: Vec<SkillSpec>,
    pub attack_interval: Duration,
    /// The held weapon first.
    pub weapons: [Weapon; 2],
    pub hand: Pos,
    pub mp: u32,
    /// The ground the player walks in: x and z bounds, all inside reach of every target.
    pub area: [[f32; 2]; 2],
    /// Walk, run and back speeds (m/s); the player moves at [`MOVE_SHARE`] of them.
    pub speeds: [f32; 3],
    /// How long a stun from [`Action::Stun`] lasts.
    pub stun: Duration,
    pub link: Link,
    /// The zone's tick.
    pub tick: Duration,
}

/// Share of the mode's speed the player moves at: well inside WLD-010's bound under jitter.
pub const MOVE_SHARE: f32 = 0.6;
/// How often a moving player reports its position (INP-095 allows every 100 ms).
pub const REPORT_EVERY: Duration = Duration::from_millis(200);

/// The link's delay bounds (`cs_net::LinkDelay`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub one_way: Duration,
    pub jitter: Duration,
}

/// One logged event.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Sent(ClientMessage),
    Got(ServerMessage),
    /// A server-side input, carried out at exactly this time.
    Hook(Action, Option<EntityId>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub at: Duration,
    pub event: Event,
}

/// The client side of a run: turns actions into requests and keeps the log.
#[derive(Debug)]
pub struct Player {
    setup: Setup,
    log: Vec<Entry>,
    position: [f32; 3],
    heading: f32,
    moving: Option<(Gait, [f32; 2])>,
    last_report: Duration,
    move_seq: u16,
    skill_seq: u16,
    item_seq: u16,
    selected: Option<u8>,
    /// Which of [`Setup::weapons`] the client shows held, and where each lies.
    held: usize,
    places: [Pos; 2],
    /// Live entity of each target slot.
    live: Vec<Option<EntityId>>,
}

impl Player {
    pub fn new(setup: Setup) -> Self {
        let places = [setup.hand.clone(), setup.weapons[1].bag.clone()];
        Self {
            position: setup.start,
            heading: 0.0,
            moving: None,
            last_report: Duration::ZERO,
            move_seq: 0,
            skill_seq: 0,
            item_seq: 0,
            selected: None,
            held: 0,
            places,
            live: setup.targets.iter().copied().map(Some).collect(),
            log: Vec::new(),
            setup,
        }
    }

    pub fn setup(&self) -> &Setup {
        &self.setup
    }

    pub fn log(&self) -> &[Entry] {
        &self.log
    }

    /// The live entity of target slot `slot`.
    pub fn target(&self, slot: u8) -> Option<EntityId> {
        self.live.get(usize::from(slot)).copied().flatten()
    }

    fn selected_entity(&self) -> Option<EntityId> {
        self.selected.and_then(|slot| self.target(slot))
    }

    /// The requests that carry out `action` at `now` (none for a server-side input).
    pub fn act(&mut self, action: Action, now: Duration) -> Vec<ClientMessage> {
        let mut out = Vec::new();
        match action {
            Action::AttackOn => {
                if let Some(target) = self.selected_entity() {
                    out.push(ClientMessage::AttackStart(AttackStart { target }));
                }
            }
            Action::AttackOff => out.push(ClientMessage::AttackStop(AttackStop {})),
            Action::Cast(index) => {
                if let Some(skill) = self.setup.skills.get(usize::from(index)) {
                    self.skill_seq = self.skill_seq.wrapping_add(1);
                    out.push(ClientMessage::SkillCast(SkillCast {
                        seq: self.skill_seq,
                        skill: skill.id,
                        target: if skill.aimed { self.selected_entity() } else { None },
                        point: None,
                        power: None,
                        status: None,
                        familiar: None,
                    }));
                }
            }
            Action::Cancel => out.push(ClientMessage::SkillCancel(SkillCancel {})),
            Action::Move(gait, direction) => {
                self.advance(now);
                let angle = f32::from(direction % 8) * std::f32::consts::FRAC_PI_4;
                let (sin, cos) = angle.sin_cos();
                self.heading = angle;
                let dir = if gait == Gait::Back {
                    [-sin, -cos]
                } else {
                    [sin, cos]
                };
                self.moving = Some((gait, dir));
                out.push(self.input(now));
            }
            Action::Stop => {
                if self.moving.is_some() {
                    self.advance(now);
                    self.moving = None;
                    out.push(self.input(now));
                }
            }
            Action::Target(slot) => {
                self.selected = slot;
                out.push(ClientMessage::Target(Target {
                    target: self.selected_entity(),
                }));
            }
            Action::Sit => {
                if self.moving.is_some() {
                    // The stop is logged by its own call.
                    let mut stop = self.act(Action::Stop, now);
                    stop.extend(self.act(Action::Sit, now));
                    return stop;
                }
                out.push(ClientMessage::Posture(Posture { sitting: true }));
            }
            Action::Stand => out.push(ClientMessage::Posture(Posture { sitting: false })),
            Action::Weapon => {
                let other = 1 - self.held;
                let (from, serial) = if other == 0 {
                    (self.places[0].clone(), self.setup.weapons[0].serial)
                } else {
                    (self.places[1].clone(), self.setup.weapons[1].serial)
                };
                self.item_seq = self.item_seq.wrapping_add(1);
                out.push(ClientMessage::ItemMove(ItemMove {
                    seq: self.item_seq,
                    from,
                    to: self.setup.hand.clone(),
                    serial,
                    count: 0,
                }));
                self.places.swap(0, 1);
                self.held = other;
            }
            Action::Stun | Action::Kill(_) => {}
        }
        for message in &out {
            self.log.push(Entry {
                at: now,
                event: Event::Sent(message.clone()),
            });
        }
        out
    }

    /// When the next position report is due, while moving.
    pub fn report_due(&self) -> Option<Duration> {
        self.moving.map(|_| self.last_report + REPORT_EVERY)
    }

    /// A position report when moving and one is due.
    pub fn report(&mut self, now: Duration) -> Option<ClientMessage> {
        if self.moving.is_none() || now < self.last_report + REPORT_EVERY {
            return None;
        }
        self.advance(now);
        let input = self.input(now);
        self.log.push(Entry {
            at: now,
            event: Event::Sent(input.clone()),
        });
        Some(input)
    }

    /// Log a server-side input carried out at `now` on `entity`.
    pub fn hooked(&mut self, action: Action, entity: Option<EntityId>, now: Duration) {
        self.log.push(Entry {
            at: now,
            event: Event::Hook(action, entity),
        });
    }

    fn advance(&mut self, now: Duration) {
        let elapsed = now.saturating_sub(self.last_report).as_secs_f32();
        self.last_report = now;
        let Some((gait, [dx, dz])) = self.moving else {
            return;
        };
        let [walk, run, back] = self.setup.speeds;
        let speed = match gait {
            Gait::Walk => walk,
            Gait::Run => run,
            Gait::Back => back,
        } * MOVE_SHARE;
        let [[x0, x1], [z0, z1]] = self.setup.area;
        self.position[0] = (self.position[0] + dx * speed * elapsed).clamp(x0, x1);
        self.position[2] = (self.position[2] + dz * speed * elapsed).clamp(z0, z1);
    }

    fn input(&mut self, now: Duration) -> ClientMessage {
        self.last_report = now;
        self.move_seq = self.move_seq.wrapping_add(1);
        ClientMessage::MoveInput(MoveInput {
            seq: self.move_seq,
            tick: u32::MAX,
            position: self.position,
            heading: self.heading,
            mode: match self.moving {
                None => MoveMode::Stop,
                Some((Gait::Walk, _)) => MoveMode::Walk,
                Some((Gait::Run, _)) => MoveMode::Run,
                Some((Gait::Back, _)) => MoveMode::Back,
            },
            speed: None,
        })
    }

    /// Note a server message that arrived at `now`.
    pub fn saw(&mut self, message: &ServerMessage, now: Duration) {
        match message {
            ServerMessage::EntitySpawn(spawn) => {
                for (slot, template) in self.setup.target_templates.iter().enumerate() {
                    if *template == spawn.template
                        && let Some(live) = self.live.get_mut(slot)
                        && live.is_none()
                    {
                        *live = Some(spawn.id);
                    }
                }
            }
            ServerMessage::Death(death) => self.lose(death.id),
            ServerMessage::EntityDespawn(despawn) => self.lose(despawn.id),
            ServerMessage::MoveCorrection(correction) => {
                self.position = correction.position;
            }
            ServerMessage::ItemResult(result) if result.code != ItemCode::Ok => {
                // The swap did not happen: show the weapons where they were.
                self.places.swap(0, 1);
                self.held = 1 - self.held;
            }
            _ => {}
        }
        if relevant(message, self.setup.me) {
            self.log.push(Entry {
                at: now,
                event: Event::Got(message.clone()),
            });
        }
    }

    fn lose(&mut self, id: EntityId) {
        for live in &mut self.live {
            if *live == Some(id) {
                *live = None;
            }
        }
    }

    /// Whether the client still waits for a cast's end: a `SkillCast` without an answer, or a
    /// started cast that has not fired or been interrupted.
    pub fn waiting(&self) -> bool {
        let casts = Casts::read(&self.log);
        casts.requests.values().any(|request| request.answer.is_none())
            || casts.started.values().any(|started| started.end.is_none())
    }
}

/// Whether the checks need `message`: what concerns the player's own actions and its targets.
fn relevant(message: &ServerMessage, me: EntityId) -> bool {
    match message {
        ServerMessage::AttackResult(result) => result.attacker == me,
        ServerMessage::SkillCastStart(start) => start.caster == me,
        ServerMessage::SkillFire(fire) => fire.caster == me,
        ServerMessage::SkillInterrupted(interrupted) => interrupted.caster == me,
        ServerMessage::EntityState(state) => state.id == me,
        ServerMessage::SkillFailed(_)
        | ServerMessage::SelfStats(_)
        | ServerMessage::Cooldowns(_)
        | ServerMessage::Death(_)
        | ServerMessage::EntityDespawn(_)
        | ServerMessage::EntitySpawn(_)
        | ServerMessage::MoveCorrection(_)
        | ServerMessage::ItemResult(_)
        | ServerMessage::StatusUpdate(_) => true,
        _ => false,
    }
}

/// The server's state at the end of a run, read through its test hooks at `at`.
#[derive(Debug, Clone, PartialEq)]
pub struct EndState {
    pub at: Duration,
    pub mp: u32,
    pub state: u32,
    /// Each running cooldown and its remaining time.
    pub cooldowns: Vec<(Key, Duration)>,
    pub selected: Option<EntityId>,
    pub attacking: bool,
}

/// Which rule a finding breaks (the numbers of the module documentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Check {
    /// 1: an accepted request lost or done twice.
    Lost,
    /// 2: strikes closer than the attack interval.
    Interval,
    /// 3: a cast fired, or a strike landed, after what cuts it.
    AfterCut,
    /// 4: the end state differs from the client's view.
    EndState,
    /// 5: a refusal or interruption the spec does not call for.
    Refusal,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    pub check: Check,
    pub at: Duration,
    pub what: String,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} at {} ms: {}", self.check, self.at.as_millis(), self.what)
    }
}

/// A `SkillCast` and what answered it.
#[derive(Debug, Clone)]
struct Request {
    at: Duration,
    skill: u32,
    target: Option<EntityId>,
    answer: Option<(Duration, Answer)>,
    answers: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Answer {
    Failed(SkillCode),
    Fired { cooldown: Option<f32> },
    Started(u32),
}

/// A cast that sent `SkillCastStart`.
#[derive(Debug, Clone)]
struct Started {
    seq: u16,
    at: Duration,
    skill: u32,
    target: Option<EntityId>,
    end: Option<(Duration, End)>,
    ends: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum End {
    Fired { cooldown: Option<f32> },
    Interrupted(SkillInterruptedReason),
}

#[derive(Debug, Default)]
struct Casts {
    requests: BTreeMap<u16, Request>,
    started: BTreeMap<u32, Started>,
    /// Failures at fire: cast, time, code.
    fire_failures: Vec<(u32, Duration, SkillCode)>,
    findings: Vec<Finding>,
}

impl Casts {
    fn read(log: &[Entry]) -> Self {
        let mut casts = Self::default();
        for entry in log {
            match &entry.event {
                Event::Sent(ClientMessage::SkillCast(cast)) => {
                    casts.requests.insert(
                        cast.seq,
                        Request {
                            at: entry.at,
                            skill: cast.skill,
                            target: cast.target,
                            answer: None,
                            answers: 0,
                        },
                    );
                }
                Event::Got(ServerMessage::SkillFailed(failed)) if failed.caster.is_none() => {
                    if let Some(cast) = failed.cast
                        && casts.started.contains_key(&cast)
                    {
                        casts.fire_failures.push((cast, entry.at, failed.code));
                    } else if let Some(seq) = failed.seq {
                        casts.answer(seq, entry.at, Answer::Failed(failed.code));
                    }
                }
                Event::Got(ServerMessage::SkillCastStart(start)) => {
                    if let Some(seq) = start.seq {
                        casts.answer(seq, entry.at, Answer::Started(start.cast));
                        let previous = casts.started.insert(
                            start.cast,
                            Started {
                                seq,
                                at: entry.at,
                                skill: start.skill,
                                target: start.target,
                                end: None,
                                ends: 0,
                            },
                        );
                        if previous.is_some() {
                            casts.findings.push(Finding {
                                check: Check::Lost,
                                at: entry.at,
                                what: format!("cast {} started twice", start.cast),
                            });
                        }
                    }
                }
                Event::Got(ServerMessage::SkillFire(fire)) => {
                    let fired = End::Fired {
                        cooldown: fire.cooldown,
                    };
                    if let Some(started) = casts.started.get_mut(&fire.cast) {
                        started.ends += 1;
                        started.end.get_or_insert((entry.at, fired));
                    } else if let Some(seq) = fire.seq {
                        casts.answer(
                            seq,
                            entry.at,
                            Answer::Fired {
                                cooldown: fire.cooldown,
                            },
                        );
                    }
                }
                Event::Got(ServerMessage::SkillInterrupted(interrupted)) => {
                    if let Some(started) = casts.started.get_mut(&interrupted.cast) {
                        started.ends += 1;
                        started
                            .end
                            .get_or_insert((entry.at, End::Interrupted(interrupted.reason)));
                    }
                }
                _ => {}
            }
        }
        casts
    }

    fn answer(&mut self, seq: u16, at: Duration, answer: Answer) {
        if let Some(request) = self.requests.get_mut(&seq) {
            request.answers += 1;
            request.answer.get_or_insert((at, answer));
        } else {
            self.findings.push(Finding {
                check: Check::Lost,
                at,
                what: format!("an answer {answer:?} to seq {seq}, which was never sent"),
            });
        }
    }
}

/// The bounds of the timing model ([module documentation](self)).
#[derive(Debug, Clone, Copy)]
struct Bounds {
    one_way: Duration,
    jitter: Duration,
    tick: Duration,
}

impl Bounds {
    /// Earliest and latest time the server handles a request sent at `t`.
    fn handled(self, t: Duration) -> (Duration, Duration) {
        (t + self.one_way, t + self.one_way + self.jitter + self.tick)
    }

    /// Earliest and latest time the server sent a message that arrived at `r`.
    fn sent(self, r: Duration) -> (Duration, Duration) {
        (
            r.saturating_sub(self.one_way + self.jitter),
            r.saturating_sub(self.one_way),
        )
    }
}

/// The rules of the module documentation on a run's `log`, with the server's state at the end.
pub fn check(setup: &Setup, log: &[Entry], end: &EndState) -> Vec<Finding> {
    let bounds = Bounds {
        one_way: setup.link.one_way,
        jitter: setup.link.jitter,
        tick: setup.tick,
    };
    let casts = Casts::read(log);
    let mut findings = casts.findings.clone();
    let world = World::read(setup, log, bounds);
    answers(&casts, &mut findings);
    strikes(setup, log, bounds, &world, &casts, &mut findings);
    cuts(setup, log, bounds, &world, &casts, &mut findings);
    refusals(setup, log, bounds, &world, &casts, &mut findings);
    end_state(setup, log, bounds, &world, &casts, end, &mut findings);
    findings.sort();
    findings
}

/// Rule 1 for casts.
fn answers(casts: &Casts, findings: &mut Vec<Finding>) {
    for (seq, request) in &casts.requests {
        match request.answers {
            0 => findings.push(Finding {
                check: Check::Lost,
                at: request.at,
                what: format!("SkillCast seq {seq} (skill {}) got no answer", request.skill),
            }),
            1 => {}
            n => findings.push(Finding {
                check: Check::Lost,
                at: request.at,
                what: format!("SkillCast seq {seq} (skill {}) got {n} answers", request.skill),
            }),
        }
    }
    for (cast, started) in &casts.started {
        match started.ends {
            0 => findings.push(Finding {
                check: Check::Lost,
                at: started.at,
                what: format!("cast {cast} (skill {}) started and never ended", started.skill),
            }),
            1 => {}
            n => findings.push(Finding {
                check: Check::Lost,
                at: started.at,
                what: format!("cast {cast} (skill {}) ended {n} times", started.skill),
            }),
        }
    }
}

/// One stretch in which an entity was dead or despawned: when it went (the earliest and latest
/// server time), and when it came back, if it did (an NPC respawns under its own id).
#[derive(Debug, Clone, Copy)]
struct Gone {
    went: Span,
    back: Option<Span>,
    /// Despawned (not only dead) in this stretch.
    despawned: Option<Span>,
}

impl Gone {
    fn back_latest(&self) -> Duration {
        self.back.map_or(Duration::MAX, |(_, latest)| latest)
    }

    fn back_earliest(&self) -> Duration {
        self.back.map_or(Duration::MAX, |(earliest, _)| earliest)
    }
}

/// What the server side did that the checks need: stuns, deaths, despawns and accepted moves.
#[derive(Debug, Default)]
struct World {
    /// Server time windows (exact for hooks) of stuns.
    stuns: Vec<(Duration, Duration)>,
    /// Each entity's stretches of being gone, in order.
    gone: BTreeMap<EntityId, Vec<Gone>>,
    /// Move seqs the server corrected.
    corrected: BTreeSet<u16>,
}

impl World {
    fn read(setup: &Setup, log: &[Entry], bounds: Bounds) -> Self {
        let mut world = Self::default();
        for entry in log {
            match &entry.event {
                Event::Hook(Action::Stun, _) => {
                    world.stuns.push((entry.at, entry.at + setup.stun + setup.tick))
                }
                Event::Hook(Action::Kill(_), Some(id)) => world.went(*id, (entry.at, entry.at)),
                Event::Got(ServerMessage::Death(death)) => world.went(death.id, bounds.sent(entry.at)),
                Event::Got(ServerMessage::EntityDespawn(despawn)) => {
                    let span = bounds.sent(entry.at);
                    world.went(despawn.id, span);
                    if let Some(last) = world.gone.get_mut(&despawn.id).and_then(|list| list.last_mut()) {
                        last.despawned.get_or_insert(span);
                    }
                }
                Event::Got(ServerMessage::EntitySpawn(spawn)) => {
                    if let Some(last) = world.gone.get_mut(&spawn.id).and_then(|list| list.last_mut())
                        && last.back.is_none()
                    {
                        last.back = Some(bounds.sent(entry.at));
                    }
                }
                Event::Got(ServerMessage::MoveCorrection(correction)) => {
                    world.corrected.insert(correction.seq);
                }
                _ => {}
            }
        }
        world
    }

    /// Note that `id` went at `span`, unless it is already gone (a hook's kill, then its `Death`).
    fn went(&mut self, id: EntityId, span: Span) {
        let list = self.gone.entry(id).or_default();
        if list.last().is_some_and(|last| last.back.is_none()) {
            return;
        }
        list.push(Gone {
            went: span,
            back: None,
            despawned: None,
        });
    }

    fn stretches(&self, id: EntityId) -> &[Gone] {
        self.gone.get(&id).map_or(&[], Vec::as_slice)
    }

    /// Whether a stun could be on at some time in `from..=to`.
    fn maybe_stunned(&self, (from, to): (Duration, Duration)) -> bool {
        self.stuns.iter().any(|&(start, end)| start <= to && end >= from)
    }

    /// Whether `id` could be gone at some time in `from..=to`.
    fn maybe_gone(&self, id: EntityId, (from, to): Span) -> bool {
        self.stretches(id)
            .iter()
            .any(|gone| gone.went.0 <= to && gone.back_latest() >= from)
    }

    /// Whether `id` was surely gone all through `from..=to`.
    fn surely_gone(&self, id: EntityId, (from, to): Span) -> bool {
        self.stretches(id)
            .iter()
            .any(|gone| gone.went.1 < from && gone.back_earliest() > to)
    }
}

fn skill(setup: &Setup, id: u32) -> Option<&SkillSpec> {
    setup.skills.iter().find(|skill| skill.id == id)
}

/// One stretch in which the server surely, or perhaps, does something, in server time.
type Span = (Duration, Duration);

/// The spans in which a main cast of the player may run (`maybe`) and surely runs (`sure`).
fn casting_spans(casts: &Casts, bounds: Bounds) -> (Vec<Span>, Vec<Span>) {
    let mut maybe = Vec::new();
    let mut sure = Vec::new();
    for (seq, request) in &casts.requests {
        let started = casts.started.values().find(|started| started.seq == *seq);
        let (from, _) = bounds.handled(request.at);
        match (request.answer, started) {
            (Some((_, Answer::Started(_))), Some(started)) => {
                let end = started.end.map_or(Duration::MAX, |(at, _)| bounds.sent(at).1);
                maybe.push((from, end));
                let surely_from = bounds.sent(started.at).1;
                let surely_to = started.end.map_or(Duration::MAX, |(at, _)| bounds.sent(at).0);
                if surely_from < surely_to {
                    sure.push((surely_from, surely_to));
                }
            }
            (None, _) => maybe.push((from, Duration::MAX)),
            _ => {}
        }
    }
    (maybe, sure)
}

fn overlaps(spans: &[Span], (from, to): Span) -> bool {
    spans.iter().any(|&(start, end)| start <= to && end >= from)
}

/// Strikes and their server-time windows.
fn strike_times(setup: &Setup, log: &[Entry], bounds: Bounds) -> Vec<(Duration, EntityId, Span)> {
    log.iter()
        .filter_map(|entry| match &entry.event {
            Event::Got(ServerMessage::AttackResult(result)) if result.attacker == setup.me => {
                Some((entry.at, result.target, bounds.sent(entry.at)))
            }
            _ => None,
        })
        .collect()
}

/// The auto-attack state the client asked for, request by request: `(sent, Some(target))` turns
/// it on at `target`, `(sent, None)` turns it off.
fn attack_requests(log: &[Entry]) -> Vec<(Duration, Option<EntityId>, bool)> {
    let mut out = Vec::new();
    let mut selected = None;
    for entry in log {
        match &entry.event {
            Event::Sent(ClientMessage::AttackStart(start)) => {
                selected = Some(start.target);
                out.push((entry.at, Some(start.target), true));
            }
            Event::Sent(ClientMessage::AttackStop(_)) => out.push((entry.at, None, false)),
            Event::Sent(ClientMessage::Target(target)) => {
                // A `Target` naming the same entity leaves auto-attack as it is (WLD-035).
                if target.target != selected || target.target.is_none() {
                    out.push((entry.at, None, false));
                }
                selected = target.target;
            }
            _ => {}
        }
    }
    out
}

/// Spans in which the player surely sits, and in which it may sit, in server time, and whether
/// the last sit may still be in force at the end (`Some(true)` sure, `Some(false)` perhaps).
///
/// A `Posture` first applies the move reports sent before it (ARCH-082, Q-2329), so a sit after
/// the stop that [`Player`] sends first is judged as stopped and sits. A sit whose span a stun
/// crosses only perhaps sits (see the stun below).
fn sitting_spans(log: &[Entry], bounds: Bounds, casts: &Casts) -> (Vec<Span>, Vec<Span>, Option<bool>) {
    let mut maybe = Vec::new();
    let mut sure = Vec::new();
    let mut since: Option<(Span, bool)> = None;
    for entry in log {
        let handled = bounds.handled(entry.at);
        let stands = match &entry.event {
            Event::Sent(ClientMessage::Posture(Posture { sitting: true })) => {
                since.get_or_insert((handled, true));
                None
            }
            Event::Sent(ClientMessage::Posture(Posture { sitting: false })) => Some(handled),
            Event::Sent(ClientMessage::MoveInput(input)) => (input.mode != MoveMode::Stop).then_some(handled),
            Event::Sent(ClientMessage::SkillCast(cast))
                if !matches!(
                    casts.requests.get(&cast.seq).and_then(|request| request.answer),
                    Some((_, Answer::Failed(_)))
                ) =>
            {
                Some(handled)
            }
            // A strike resolved on a sitting player stands it (WLD-081 step 6); a sit handled
            // after the strike still sits, and one handled around it may do either.
            Event::Hook(Action::Stun, _) => match since {
                Some(((_, sit_last), _)) if sit_last < entry.at => Some((entry.at, entry.at)),
                Some(((sit_first, _), _)) if sit_first <= entry.at => {
                    maybe.push((sit_first, Duration::MAX));
                    since = since.map(|(span, _)| (span, false));
                    None
                }
                _ => None,
            },
            _ => None,
        };
        if let Some((stand_first, stand_last)) = stands
            && let Some(((sit_first, sit_last), certain)) = since.take()
        {
            maybe.push((sit_first, stand_last));
            if certain && sit_last < stand_first {
                sure.push((sit_last, stand_first));
            }
        }
    }
    let open = since.map(|((sit_first, sit_last), certain)| {
        maybe.push((sit_first, Duration::MAX));
        if certain {
            sure.push((sit_last, Duration::MAX));
        }
        certain
    });
    (maybe, sure, open)
}

/// Rules 1 (strikes due) and 2 (interval).
fn strikes(
    setup: &Setup,
    log: &[Entry],
    bounds: Bounds,
    world: &World,
    casts: &Casts,
    findings: &mut Vec<Finding>,
) {
    let strikes = strike_times(setup, log, bounds);
    for pair in strikes.windows(2) {
        let [(first_at, _, _), (second_at, _, _)] = pair else {
            continue;
        };
        // The closest the two can have been sent: the later as early as possible after the
        // earlier as late as possible.
        let gap = (*second_at + bounds.jitter).saturating_sub(*first_at);
        if gap + Duration::from_millis(1) < setup.attack_interval {
            findings.push(Finding {
                check: Check::Interval,
                at: *second_at,
                what: format!(
                    "strikes arrived {} ms apart; the interval is {} ms and the jitter {} ms",
                    second_at.saturating_sub(*first_at).as_millis(),
                    setup.attack_interval.as_millis(),
                    bounds.jitter.as_millis()
                ),
            });
        }
    }
    // A strike is due in each stretch of at least an interval and two ticks in which
    // auto-attack is surely on at a live target, and nothing may pause swings.
    let (casting, _) = casting_spans(casts, bounds);
    let (sitting, _, _) = sitting_spans(log, bounds, casts);
    let requests = attack_requests(log);
    let last = log.last().map_or(Duration::ZERO, |entry| entry.at);
    for (index, &(sent, target, _)) in requests.iter().enumerate() {
        let Some(target) = target else { continue };
        let from = bounds.handled(sent).1;
        // Judge only up to where the client watched long enough for a strike to arrive.
        let watched = last.saturating_sub(bounds.one_way + bounds.jitter);
        let next = requests
            .get(index + 1)
            .map_or(watched, |&(at, _, _)| bounds.handled(at).0.min(watched));
        let to = world
            .stretches(target)
            .iter()
            .filter(|gone| gone.back_latest() >= from && gone.went.0 <= next)
            .fold(next, |to, gone| to.min(gone.went.0));
        let need = setup.attack_interval + bounds.tick * 2;
        if to <= from || to - from < need {
            continue;
        }
        let span = (from.saturating_sub(setup.attack_interval), to);
        if overlaps(&casting, span) || overlaps(&sitting, span) || world.maybe_stunned(span) {
            continue;
        }
        let struck = strikes
            .iter()
            .any(|&(_, hit, (earliest, latest))| hit == target && latest >= from && earliest <= to);
        if !struck {
            findings.push(Finding {
                check: Check::Lost,
                at: sent,
                what: format!(
                    "AttackStart on {target} sent at {} ms: no strike from {} to {} ms",
                    sent.as_millis(),
                    from.as_millis(),
                    to.as_millis()
                ),
            });
        }
    }
}

/// Rule 3.
fn cuts(
    setup: &Setup,
    log: &[Entry],
    bounds: Bounds,
    world: &World,
    casts: &Casts,
    findings: &mut Vec<Finding>,
) {
    for (cast, started) in &casts.started {
        let Some((fired_at, End::Fired { .. })) = started.end else {
            continue;
        };
        let Some(spec) = skill(setup, started.skill) else {
            continue;
        };
        if !casts.requests.contains_key(&started.seq) {
            continue;
        }
        let fired = bounds.sent(fired_at);
        let start = bounds.sent(started.at);
        let later = log
            .iter()
            .skip_while(|entry| {
                !matches!(&entry.event, Event::Sent(ClientMessage::SkillCast(sent)) if sent.seq == started.seq)
            })
            .skip(1);
        for entry in later {
            let cut = match &entry.event {
                Event::Sent(ClientMessage::SkillCancel(_)) => {
                    Some(("SkillCancel", bounds.handled(entry.at).1))
                }
                Event::Sent(ClientMessage::MoveInput(input))
                    if spec.cancel_on_move
                        && input.mode != MoveMode::Stop
                        && !world.corrected.contains(&input.seq) =>
                {
                    Some(("a move", bounds.handled(entry.at).1))
                }
                // A stun that surely began while the cast ran.
                Event::Hook(Action::Stun, _) if entry.at > start.1 => Some(("a stun", entry.at)),
                _ => None,
            };
            if let Some((what, latest)) = cut
                && fired.0 > latest
            {
                findings.push(Finding {
                    check: Check::AfterCut,
                    at: fired_at,
                    what: format!(
                        "cast {cast} (skill {}) fired after {what} at {} ms",
                        started.skill,
                        entry.at.as_millis()
                    ),
                });
                break;
            }
        }
        if let Some(target) = started.target
            && world
                .stretches(target)
                .iter()
                .any(|gone| gone.went.1 < fired.0 && gone.went.1 > start.1 && gone.back_earliest() > fired.1)
        {
            findings.push(Finding {
                check: Check::AfterCut,
                at: fired_at,
                what: format!(
                    "cast {cast} (skill {}) fired after its target {target} was gone",
                    started.skill
                ),
            });
        }
    }
    // Strikes while auto-attack is surely off, the player surely sits or surely casts.
    let requests = attack_requests(log);
    let (_, casting) = casting_spans(casts, bounds);
    let (_, sitting, _) = sitting_spans(log, bounds, casts);
    for (at, target, (earliest, latest)) in strike_times(setup, log, bounds) {
        let mut off_since = None;
        for &(sent, on, _) in &requests {
            let (handled_first, handled_last) = bounds.handled(sent);
            if handled_first > latest {
                break;
            }
            off_since = match on {
                Some(_) => None,
                None => Some(handled_last),
            };
        }
        let gone = world.surely_gone(target, (earliest, latest));
        let reason = if off_since.is_some_and(|since| since < earliest) {
            Some("auto-attack was off")
        } else if gone {
            Some("its target was gone")
        } else if casting.iter().any(|&(from, to)| from < earliest && to > latest) {
            Some("a main cast ran")
        } else if sitting.iter().any(|&(from, to)| from < earliest && to > latest) {
            Some("the player sat")
        } else {
            None
        };
        if let Some(reason) = reason {
            findings.push(Finding {
                check: Check::AfterCut,
                at,
                what: format!(
                    "a strike on {target} arrived at {} ms while {reason}",
                    at.as_millis()
                ),
            });
        }
    }
}

/// The mana the client last saw by each time.
fn mana_seen(setup: &Setup, log: &[Entry]) -> Vec<(Duration, u32)> {
    let mut out = vec![(Duration::ZERO, setup.mp)];
    for entry in log {
        if let Event::Got(ServerMessage::SelfStats(stats)) = &entry.event {
            out.push((entry.at, stats.mp));
        }
    }
    out
}

/// The kinds the held weapon may have when the server handles the `SkillCast` with `seq`: after
/// every `ItemMove` the client sent before it that the server accepted (the server handles
/// requests in order). With `until`, every kind held from then up to that time.
fn held_kinds(setup: &Setup, log: &[Entry], seq: u16, until: Option<Duration>) -> BTreeSet<u16> {
    let refused: BTreeSet<u16> = log
        .iter()
        .filter_map(|entry| match &entry.event {
            Event::Got(ServerMessage::ItemResult(result)) if result.code != ItemCode::Ok => Some(result.seq),
            _ => None,
        })
        .collect();
    let mut held = setup.weapons[0].kind;
    let mut kinds = BTreeSet::new();
    let mut reached = false;
    for entry in log {
        match &entry.event {
            Event::Sent(ClientMessage::SkillCast(cast)) if cast.seq == seq => {
                reached = true;
                kinds.insert(held);
                if until.is_none() {
                    break;
                }
            }
            Event::Sent(ClientMessage::ItemMove(item)) if !refused.contains(&item.seq) => {
                if reached && until.is_some_and(|until| entry.at > until) {
                    break;
                }
                if let Some(weapon) = setup.weapons.iter().find(|weapon| weapon.serial == item.serial) {
                    held = weapon.kind;
                    if reached {
                        kinds.insert(held);
                    }
                }
            }
            _ => {}
        }
    }
    kinds
}

fn lacks_weapon(spec: &SkillSpec, kinds: &BTreeSet<u16>) -> bool {
    !spec.weapons.is_empty() && kinds.iter().any(|kind| !spec.weapons.contains(kind))
}

/// Rule 5: why the state at `handled` may explain `code` for a cast of `spec` at `target`.
#[allow(clippy::too_many_arguments)]
fn explained(
    setup: &Setup,
    log: &[Entry],
    bounds: Bounds,
    world: &World,
    casts: &Casts,
    spec: &SkillSpec,
    target: Option<EntityId>,
    seq: u16,
    sent: Duration,
    handled: Span,
) -> bool {
    match code_of(casts, seq) {
        Some(SkillCode::Stunned) => world.maybe_stunned(handled),
        Some(SkillCode::Busy) => casts.requests.iter().any(|(other, request)| {
            *other < seq
                && match casts.started.values().find(|started| started.seq == *other) {
                    Some(started) => started.end.is_none_or(|(end, _)| bounds.sent(end).1 >= handled.0),
                    None => request.answer.is_none(),
                }
        }),
        Some(SkillCode::Cooldown) => {
            let key = spec.key();
            let mut fires = casts
                .requests
                .values()
                .filter_map(|request| match request.answer {
                    Some((at, Answer::Fired { cooldown })) => Some((request.skill, at, cooldown)),
                    _ => None,
                })
                .chain(casts.started.values().filter_map(|started| match started.end {
                    Some((at, End::Fired { cooldown })) => Some((started.skill, at, cooldown)),
                    _ => None,
                }));
            fires.any(|(skill_id, at, cooldown)| {
                let same = skill(setup, skill_id).is_some_and(|other| other.key() == key);
                let (fire_first, fire_last) = bounds.sent(at);
                let length = Duration::from_secs_f32(cooldown.unwrap_or(0.0));
                same && fire_first <= handled.1 && fire_last + length + bounds.tick >= handled.0
            })
        }
        Some(SkillCode::NoMp) => {
            let seen = mana_seen(setup, log);
            let horizon = handled.1 + bounds.one_way + bounds.jitter + bounds.tick;
            let before = seen
                .iter()
                .take_while(|(at, _)| *at <= sent)
                .last()
                .map_or(setup.mp, |&(_, mp)| mp);
            let lowest = seen
                .iter()
                .filter(|(at, _)| *at > sent && *at <= horizon)
                .map(|&(_, mp)| mp)
                .chain([before])
                .min()
                .unwrap_or(before);
            lowest < spec.mp_cost
        }
        Some(SkillCode::Weapon) => lacks_weapon(spec, &held_kinds(setup, log, seq, None)),
        Some(SkillCode::NoTarget) => {
            spec.aimed && target.is_none_or(|target| world.maybe_gone(target, handled))
        }
        _ => false,
    }
}

fn code_of(casts: &Casts, seq: u16) -> Option<SkillCode> {
    match casts.requests.get(&seq)?.answer? {
        (_, Answer::Failed(code)) => Some(code),
        _ => None,
    }
}

/// Rule 5.
fn refusals(
    setup: &Setup,
    log: &[Entry],
    bounds: Bounds,
    world: &World,
    casts: &Casts,
    findings: &mut Vec<Finding>,
) {
    for (seq, request) in &casts.requests {
        let Some((at, Answer::Failed(code))) = request.answer else {
            continue;
        };
        let Some(spec) = skill(setup, request.skill) else {
            continue;
        };
        let handled = bounds.handled(request.at);
        if !explained(
            setup,
            log,
            bounds,
            world,
            casts,
            spec,
            request.target,
            *seq,
            request.at,
            handled,
        ) {
            findings.push(Finding {
                check: Check::Refusal,
                at,
                what: format!(
                    "SkillCast seq {seq} (skill {}) sent at {} ms refused with {code:?}, which the state does not explain",
                    request.skill,
                    request.at.as_millis()
                ),
            });
        }
    }
    for &(cast, at, code) in &casts.fire_failures {
        let Some(started) = casts.started.get(&cast) else {
            continue;
        };
        let Some(spec) = skill(setup, started.skill) else {
            continue;
        };
        let fire = bounds.sent(at);
        let ok = match code {
            SkillCode::Stunned => world.maybe_stunned(fire),
            SkillCode::NoMp => {
                let seen = mana_seen(setup, log);
                seen.iter()
                    .filter(|(seen_at, _)| *seen_at <= at)
                    .map(|&(_, mp)| mp)
                    .min()
                    .is_some_and(|mp| mp < spec.mp_cost)
            }
            SkillCode::Weapon => lacks_weapon(spec, &held_kinds(setup, log, started.seq, Some(at))),
            SkillCode::NoTarget => started.target.is_none_or(|target| world.maybe_gone(target, fire)),
            _ => false,
        };
        if !ok {
            findings.push(Finding {
                check: Check::Refusal,
                at,
                what: format!(
                    "cast {cast} (skill {}) failed at fire with {code:?}, unexplained",
                    started.skill
                ),
            });
        }
    }
    for (cast, started) in &casts.started {
        let Some((at, End::Interrupted(reason))) = started.end else {
            continue;
        };
        let Some(spec) = skill(setup, started.skill) else {
            continue;
        };
        if !casts.requests.contains_key(&started.seq) {
            continue;
        }
        let window = (bounds.sent(started.at).0, bounds.sent(at).1);
        // Sent after the request (in log order: the link keeps it) and before the answer.
        let after = |test: &dyn Fn(&Event) -> bool| {
            log.iter()
                .skip_while(|entry| {
                    !matches!(&entry.event, Event::Sent(ClientMessage::SkillCast(sent)) if sent.seq == started.seq)
                })
                .skip(1)
                .take_while(|entry| entry.at <= at)
                .any(|entry| test(&entry.event))
        };
        let ok = match reason {
            // An accepted report sent after the request, not in `stop` or away from where the
            // cast started (SKS-035). The reports sent before it are applied before it and never
            // interrupt it (ARCH-082, Q-2329). A stop counts when it is away from the report
            // before it, or a correction may have moved the start.
            SkillInterruptedReason::Moved => {
                let mut previous: Option<[f32; 3]> = None;
                let mut corrected = false;
                let mut after_request = false;
                let mut moved = false;
                for entry in log.iter().take_while(|entry| entry.at <= at) {
                    match &entry.event {
                        Event::Sent(ClientMessage::SkillCast(sent)) if sent.seq == started.seq => {
                            after_request = true;
                        }
                        Event::Sent(ClientMessage::MoveInput(input)) => {
                            let away = input.mode != MoveMode::Stop
                                || corrected
                                || previous.is_some_and(|p| p != input.position);
                            moved |= after_request && away;
                            previous = Some(input.position);
                        }
                        Event::Got(ServerMessage::MoveCorrection(_)) => corrected = true,
                        _ => {}
                    }
                }
                spec.cancel_on_move && moved
            }
            SkillInterruptedReason::Cancelled => {
                after(&|event| matches!(event, Event::Sent(ClientMessage::SkillCancel(_))))
            }
            SkillInterruptedReason::Stunned => world.maybe_stunned(window),
            SkillInterruptedReason::TargetLost => started
                .target
                .is_some_and(|target| world.maybe_gone(target, window)),
            SkillInterruptedReason::Failed => {
                casts.fire_failures.iter().any(|&(failed, _, _)| failed == *cast)
            }
            _ => false,
        };
        if !ok {
            findings.push(Finding {
                check: Check::Refusal,
                at,
                what: format!(
                    "cast {cast} (skill {}) interrupted with {reason:?}, which nothing explains",
                    started.skill
                ),
            });
        }
    }
}

/// Rule 4.
fn end_state(
    setup: &Setup,
    log: &[Entry],
    bounds: Bounds,
    world: &World,
    casts: &Casts,
    end: &EndState,
    findings: &mut Vec<Finding>,
) {
    let mut differ = |what: String| {
        findings.push(Finding {
            check: Check::EndState,
            at: end.at,
            what,
        });
    };
    let mp = mana_seen(setup, log).last().map_or(setup.mp, |&(_, mp)| mp);
    if mp != end.mp {
        differ(format!("the client saw {mp} mp, the server has {}", end.mp));
    }
    // Cooldowns: each key's latest fire as the client saw it, against the server's timers.
    let mut ends: BTreeMap<Key, Span> = BTreeMap::new();
    let mut fires: Vec<(Duration, u32, Option<f32>)> = casts
        .requests
        .values()
        .filter_map(|request| match request.answer {
            Some((at, Answer::Fired { cooldown })) => Some((at, request.skill, cooldown)),
            _ => None,
        })
        .chain(casts.started.values().filter_map(|started| match started.end {
            Some((at, End::Fired { cooldown })) => Some((at, started.skill, cooldown)),
            _ => None,
        }))
        .collect();
    fires.sort_by_key(|&(at, _, _)| at);
    for (at, skill_id, cooldown) in fires {
        let Some(spec) = skill(setup, skill_id) else {
            continue;
        };
        let Some(cooldown) = cooldown else { continue };
        let length = Duration::from_secs_f32(cooldown);
        let (first, last) = bounds.sent(at);
        ends.insert(spec.key(), (first + length, last + length + bounds.tick));
    }
    let server: BTreeMap<Key, Duration> = end
        .cooldowns
        .iter()
        .map(|&(key, remaining)| (key, end.at + remaining))
        .collect();
    let slack = bounds.tick + Duration::from_millis(1);
    for (key, &(first, last)) in &ends {
        let running = server.get(key);
        if last + slack <= end.at {
            if let Some(server_end) = running
                && *server_end > end.at + slack
            {
                differ(format!(
                    "cooldown {key:?}: the client saw it end by {} ms, the server runs it to {} ms",
                    last.as_millis(),
                    server_end.as_millis()
                ));
            }
            continue;
        }
        if first > end.at + slack {
            match running {
                None => differ(format!(
                    "cooldown {key:?}: the client saw it run to {}..{} ms, the server has none",
                    first.as_millis(),
                    last.as_millis()
                )),
                Some(server_end) if *server_end + slack < first || *server_end > last + slack => {
                    differ(format!(
                        "cooldown {key:?}: the client saw it end at {}..{} ms, the server at {} ms",
                        first.as_millis(),
                        last.as_millis(),
                        server_end.as_millis()
                    ));
                }
                Some(_) => {}
            }
        }
    }
    for (key, server_end) in &server {
        if !ends.contains_key(key) && *server_end > end.at + slack {
            differ(format!(
                "cooldown {key:?} runs on the server to {} ms; the client never saw it start",
                server_end.as_millis()
            ));
        }
    }
    // Selection and auto-attack, from the client's last requests and what became of the target
    // after the server handled them.
    let mut selected = None;
    let mut attacking = false;
    let mut selected_at = Duration::ZERO;
    let mut attack_at = Duration::ZERO;
    for entry in log {
        match &entry.event {
            Event::Sent(ClientMessage::AttackStart(start)) => {
                selected = Some(start.target);
                attacking = true;
                selected_at = entry.at;
                attack_at = entry.at;
            }
            Event::Sent(ClientMessage::AttackStop(_)) => attacking = false,
            Event::Sent(ClientMessage::Target(target)) => {
                if target.target != selected || target.target.is_none() {
                    attacking = false;
                }
                selected = target.target;
                selected_at = entry.at;
            }
            _ => {}
        }
    }
    let mut selection_known = true;
    let mut attack_known = true;
    if let Some(target) = selected {
        // Gone after the server handled the request: a death ends auto-attack, a despawn the
        // selection (WLD-035). Gone around it: the request may have been ignored.
        let handled = bounds.handled(attack_at);
        // A stun turns auto-attack off (SKS-058); one around the request may also refuse it,
        // and a refused `AttackStart` is ignored whole, the selection too (WLD-035).
        for &(start, stop) in &world.stuns {
            if selected_at == attack_at && start <= handled.1 && stop >= handled.0 {
                selection_known = false;
            }
            if !attacking || stop < handled.0 {
                continue;
            }
            if start > handled.1 {
                attacking = false;
            } else {
                attack_known = false;
            }
        }
        for gone in world.stretches(target) {
            if !attacking || gone.back_latest() < handled.0 {
                continue;
            }
            if gone.went.0 > handled.1 {
                attacking = false;
            } else {
                attack_known = false;
            }
        }
        let handled = bounds.handled(selected_at);
        for gone in world.stretches(target) {
            if gone.back_latest() < handled.0 {
                continue;
            }
            if gone.went.0 > handled.1 {
                match gone.despawned {
                    Some((despawned, _)) if despawned > handled.1 => selected = None,
                    Some(_) => selection_known = false,
                    // Dead and not seen to despawn: the despawn may be on its way at the end.
                    None if gone.back.is_none() => selection_known = false,
                    None => {}
                }
            } else {
                selection_known = false;
            }
        }
    }
    if selection_known && selected != end.selected {
        differ(format!(
            "the client selected {selected:?}, the server has {:?}",
            end.selected
        ));
    }
    if attack_known && attacking != end.attacking {
        differ(format!(
            "the client asked for auto-attack {}, the server has it {}",
            on(attacking),
            on(end.attacking)
        ));
    }
    // Posture.
    let (_, sure_sitting, open) = sitting_spans(log, bounds, casts);
    let sitting = open.is_some();
    // A `Posture` may be refused in a state the profile forbids (specs/32): not judged under a stun.
    let refused_sit = open == Some(false)
        || (sitting
            && sure_sitting.last().is_some_and(|&(from, _)| {
                world.maybe_stunned((from.saturating_sub(bounds.jitter + bounds.tick), from))
            }));
    if !refused_sit && sitting != (end.state & entity_state_bits::SITTING != 0) {
        differ(format!(
            "the client sat {sitting}, the server's state is {:#x}",
            end.state
        ));
    }
}

fn on(value: bool) -> &'static str {
    if value { "on" } else { "off" }
}

/// Delta debugging (Zeller's ddmin) over `steps`: the shortest sub-sequence found for which
/// `fails` still holds. Keep `fails` deterministic for a candidate by running it several times
/// and calling it failing when any run fails the same way.
pub fn shrink(steps: &[Step], mut fails: impl FnMut(&[Step]) -> bool) -> Vec<Step> {
    let mut current = steps.to_vec();
    let mut parts = 2;
    while current.len() >= 2 {
        let chunk = current.len().div_ceil(parts);
        let mut reduced = false;
        for start in (0..current.len()).step_by(chunk) {
            let end = (start + chunk).min(current.len());
            // The complement of this chunk; its first step keeps the removed chunk's waits.
            let removed: u32 = current
                .get(start..end)
                .unwrap_or_default()
                .iter()
                .map(|step| u32::from(step.wait_ms))
                .sum();
            let mut candidate: Vec<Step> = current
                .get(..start)
                .unwrap_or_default()
                .iter()
                .chain(current.get(end..).unwrap_or_default())
                .copied()
                .collect();
            if let Some(next) = candidate.get_mut(start) {
                next.wait_ms = u16::try_from(u32::from(next.wait_ms) + removed).unwrap_or(u16::MAX);
            }
            if !candidate.is_empty() && fails(&candidate) {
                current = candidate;
                parts = (parts - 1).max(2);
                reduced = true;
                break;
            }
        }
        if !reduced {
            if parts >= current.len() {
                break;
            }
            parts = (parts * 2).min(current.len());
        }
    }
    current
}

#[cfg(test)]
mod tests;
