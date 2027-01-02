use std::{collections::BTreeSet, time::Duration};

use tokio::time::Instant;

use cs_profile::Profile;
use cs_proto::{
    AttackKind, AttackOutcome, AttackResult, ClientMessage, EntityId, Role, ServerMessage,
    entity_state_bits::{PROTECTED, SITTING},
};
use cs_script::{Rng, Value};
use cs_storage::{CharId, GmLevel};
use tracing::{debug, info, warn};

use super::{Cadence, Npc, Zone, behaviour, death, reactions, ticks};
use crate::data::{
    NpcFlag,
    skills::{StatusEnd, StatusState},
};
use crate::zone::{
    Resident,
    entity::EntityRef,
    kills::KillCause,
    log_gate::LogGate,
    rules::{EntityView, HitGrade, M6Call, Rules, StrikeKind},
    skills::Automatic,
    skills::Input,
    skills::statuses::EffectSource,
};

#[cfg(feature = "test-hooks")]
pub(in crate::zone) mod test_hooks;

#[derive(Debug)]
pub(crate) enum Request {
    Target(Option<EntityId>),
    AttackStart(EntityId),
    AttackStop,
    Respawn,
    QueryTargetHp(EntityId),
}

impl Request {
    pub(crate) fn from_client(message: &ClientMessage) -> Option<Self> {
        Some(match message {
            ClientMessage::Target(input) => Self::Target(input.target),
            ClientMessage::AttackStart(input) => Self::AttackStart(input.target),
            ClientMessage::AttackStop(_) => Self::AttackStop,
            ClientMessage::RespawnRequest(_) => Self::Respawn,
            ClientMessage::TargetHpRequest(input) => Self::QueryTargetHp(input.target),
            _ => return None,
        })
    }
}

#[derive(Debug)]
pub(in crate::zone) struct Settings {
    radius_share: f64,
    pub(in crate::zone) player_radius: f64,
    reach_slack: f64,
    gm_immune: bool,
    pub(in crate::zone) protect_own_nation: bool,
    pub(in crate::zone) damage_list_size: usize,
    count_npc_overkill: bool,
    player_regen: f64,
    npc_regen: f64,
    combat_window: f64,
    pause_protected: bool,
    /// WLD-098 (Q-2008): `regen.check = client`, with `regen.alive_interval` in seconds.
    client_regen: Option<f64>,
    target_hp_push: bool,
    target_hp_zero_reply: bool,
    /// `combat.stand_on_miss` (WLD-081 step 6, Q-1609): a `miss` also stands a sitting target.
    stand_on_miss: bool,
}

impl Settings {
    pub(in crate::zone) fn load(profile: &Profile) -> Self {
        let player_regen = profile.float("regen.interval").unwrap_or(3.0);
        let npc_regen = profile.float("regen.npc_interval").unwrap_or(0.0);
        Self {
            radius_share: profile.float("combat.radius_share").unwrap_or(0.5),
            player_radius: profile.float("combat.player_radius").unwrap_or(0.5),
            reach_slack: profile.float("combat.reach_slack").unwrap_or(0.0),
            gm_immune: profile.bool("combat.gm_immune").unwrap_or(true),
            protect_own_nation: profile.bool("combat.protect_own_nation").unwrap_or(true),
            count_npc_overkill: profile.bool("npc.count_npc_overkill").unwrap_or(false),
            damage_list_size: profile
                .int("npc.damage_list_size")
                .and_then(|n| usize::try_from(n).ok())
                .unwrap_or(5),
            player_regen,
            npc_regen: if npc_regen == 0.0 { player_regen } else { npc_regen },
            combat_window: profile.float("regen.combat_window").unwrap_or(5.0),
            pause_protected: profile.bool("regen.pause_protected").unwrap_or(true),
            client_regen: (profile.str("regen.check") == Some("client"))
                .then(|| profile.float("regen.alive_interval").unwrap_or(10.0)),
            target_hp_push: profile.bool("combat.target_hp_push").unwrap_or(false),
            target_hp_zero_reply: profile.str("combat.target_hp_reply_change") == Some("zero"),
            stand_on_miss: profile.bool("combat.stand_on_miss").unwrap_or(true),
        }
    }

    fn record_npc_damage(&self, npc: &mut Npc, source_character: Option<CharId>, damage: u32, lost: u32) {
        let credited_hp = if source_character.is_none() && self.count_npc_overkill {
            damage
        } else {
            lost
        };
        npc.record_damage(source_character, credited_hp, self.damage_list_size);
    }
}

pub(in crate::zone) struct RegenTimers {
    players: Cadence,
    npcs: Cadence,
    combat_window: u64,
    /// WLD-098 (Q-2008) `regen.check = client`: `regen.interval` and `regen.alive_interval` in ticks.
    client: Option<ClientRegen>,
}

#[derive(Clone, Copy)]
struct ClientRegen {
    interval: u64,
    alive: u64,
}

impl RegenTimers {
    pub(in crate::zone) fn new(settings: &Settings, hz: u16) -> Self {
        Self {
            players: Cadence::new(settings.player_regen, hz),
            npcs: Cadence::new(settings.npc_regen, hz),
            combat_window: ticks(settings.combat_window, hz),
            client: settings.client_regen.map(|alive| ClientRegen {
                interval: ticks(settings.player_regen, hz),
                alive: ticks(alive, hz).max(1),
            }),
        }
    }
}

/// WLD-098 (Q-2008): one player's regeneration clock for `regen.check = client`, in the zone's ticks.
/// Entering the game counts as a tick; a zone change keeps the clock.
#[derive(Clone, Copy)]
pub(in crate::zone) struct PlayerRegen {
    /// The tick the player entered the game, and of its last regeneration tick (negative when they
    /// came before this zone's tick 0).
    entered: i64,
    last: i64,
    /// Modelled alive messages counted so far, and the session's client message count last seen.
    alive_seen: u64,
    messages_seen: u64,
}

impl PlayerRegen {
    /// The clock of a player entering this zone at `tick`: the one carried from the previous zone,
    /// otherwise a fresh one (entering the game).
    pub(in crate::zone) fn arrive(carried: Option<Self>, tick: u64, messages: u64) -> Self {
        let now = i64::try_from(tick).unwrap_or(i64::MAX);
        match carried {
            // Carried as ages: `entered` and `last` count back from the arrival tick.
            Some(ages) => Self {
                entered: now - ages.entered,
                last: now - ages.last,
                ..ages
            },
            None => Self {
                entered: now,
                last: now,
                alive_seen: 0,
                messages_seen: messages,
            },
        }
    }

    /// The clock to carry to the next zone, leaving this one at `tick`.
    pub(in crate::zone) fn depart(self, tick: u64) -> Self {
        let now = i64::try_from(tick).unwrap_or(i64::MAX);
        Self {
            entered: now - self.entered,
            last: now - self.last,
            ..self
        }
    }

    /// Whether the player's regeneration tick comes at `tick`: a client message (real, or the
    /// modelled one at every whole alive interval since entering) more than `regen.interval` after
    /// the previous tick.
    fn due(&mut self, tick: u64, messages: u64, settings: ClientRegen) -> bool {
        let now = i64::try_from(tick).unwrap_or(i64::MAX);
        let alive = u64::try_from(now - self.entered).unwrap_or(0) / settings.alive;
        let message = alive > self.alive_seen || messages != self.messages_seen;
        self.alive_seen = alive;
        self.messages_seen = messages;
        let since = u64::try_from(now - self.last).unwrap_or(0);
        if message && since > settings.interval {
            self.last = now;
            return true;
        }
        false
    }
}

#[derive(Default)]
pub(in crate::zone) struct Targeting {
    selected: Option<EntityId>,
    attacking: bool,
    paused: Option<&'static str>,
    /// The tick the last swing ran in.
    last_swing: Option<u64>,
    /// WLD-080, SKS-039 (Q-2435, Q-2553): the swings the next interval counts from.
    chain: Option<Chain>,
    /// SKS-039 (Q-2553): the moment the next automatic cast is due to start between ticks, on
    /// the zone clock and as a moment, while the zone's timer waits for it (`Zone::due_shots`).
    armed: Option<(Instant, Beat)>,
    /// SKS-039 (Q-2436, Q-2446): auto-attack goes off when the shot kept at a lost target lands;
    /// until then it stays on (the selection does not wait, WLD-035).
    end_after_shot: bool,
    /// SKS-039 (Q-2536): the first half of a switch-on that ends the own main cast, waiting for
    /// the other.
    cast_switch: Option<CastSwitch>,
    /// SKS-039 (Q-2565): the main skill held behind an automatic cast, to start instead of the
    /// next one.
    held: Option<Input>,
    /// SKS-039 (Q-2565): held skills dropped or replaced, still to be answered `busy`
    /// (`settle_held_skills`).
    dropped: Vec<Input>,
    last_combat: Option<u64>,
    /// Q-1560: rate limit of the `info` line for a due swing that did not happen.
    pause_log: LogGate,
}

/// A moment on the zone clock: a tick and how far after its boundary, less than one period
/// (WLD-080, SKS-039, Q-2553). Moments order by time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::zone) struct Beat {
    tick: u64,
    offset: Duration,
}

impl Beat {
    /// `seconds` after the boundary of `tick`. A time over a boundary by less than 10 µs, or by
    /// less than a millionth of itself, is on it, as every count of seconds in ticks is
    /// ([`ticks`], SKS-039, Q-2435); a time that is not above 0 is the boundary itself.
    pub(in crate::zone) fn after(tick: u64, seconds: f64, hz: u16) -> Self {
        const NANOS: u128 = 1_000_000_000;
        if seconds.is_nan() || seconds <= 0.0 {
            return Self {
                tick,
                offset: Duration::ZERO,
            };
        }
        let exact = seconds * 1e9;
        if exact >= u64::MAX as f64 {
            return Self {
                tick: tick.saturating_add(ticks(seconds, hz)),
                offset: Duration::ZERO,
            };
        }
        let nanos = exact.round() as u128;
        let hz = u128::from(hz.max(1));
        // In units of a nanosecond × hz: a tick is `NANOS` of them.
        let scaled = nanos * hz;
        let slack = (nanos / 1_000_000).max(10_000) * hz;
        let over = match scaled % NANOS {
            over if over < slack => 0,
            over => over,
        };
        let whole = u64::try_from(scaled / NANOS).unwrap_or(u64::MAX);
        Self {
            tick: tick.saturating_add(whole),
            offset: Duration::from_nanos(u64::try_from(over / hz).unwrap_or(0)),
        }
    }

    /// The moment `offset` after the boundary of `tick` (a request's moment: its offset may pass
    /// a boundary when the zone is late).
    pub(in crate::zone) fn at(tick: u64, offset: Duration, hz: u16) -> Self {
        Self::after(tick, offset.as_secs_f64(), hz)
    }

    /// The moment being handled now: on a tick's boundary while it runs, a command's arrival
    /// while one is handled (Q-2367).
    pub(in crate::zone) fn now(ctx: &Zone) -> Self {
        Self::at(ctx.tick, ctx.request_offset, ctx.hz)
    }

    /// `seconds` after it.
    fn plus(self, seconds: f64, hz: u16) -> Self {
        Self::after(self.tick, self.offset.as_secs_f64() + seconds, hz)
    }

    /// The first tick boundary at or after it: where a tick takes what falls due at it.
    fn boundary(self) -> u64 {
        self.tick.saturating_add(u64::from(!self.offset.is_zero()))
    }

    /// It on the zone clock, counted from the current tick's boundary; `None` before that tick.
    fn instant(self, ctx: &Zone) -> Option<Instant> {
        let period = Duration::from_secs_f64(1.0 / f64::from(ctx.hz.max(1)));
        let ticks = u32::try_from(self.tick.checked_sub(ctx.tick)?).ok()?;
        ctx.tick_due
            .checked_add(period.checked_mul(ticks)?)?
            .checked_add(self.offset)
    }

    /// Whether it comes before `at` on the zone clock, also from a tick before the current one.
    fn before(self, at: Instant, ctx: &Zone) -> bool {
        let moment = match ctx.tick.checked_sub(self.tick) {
            Some(back) => {
                let period = Duration::from_secs_f64(1.0 / f64::from(ctx.hz.max(1)));
                u32::try_from(back)
                    .ok()
                    .and_then(|back| ctx.tick_due.checked_sub(period.checked_mul(back)?))
                    .and_then(|boundary| boundary.checked_add(self.offset))
            }
            None => self.instant(ctx),
        };
        moment.is_some_and(|moment| moment < at)
    }
}

/// WLD-080, SKS-039 (Q-2435, Q-2553): a chain of swings, basic strikes or automatic casts: the
/// moment of its first swing, the interval it runs at and the swings counted since (at least
/// one). With that interval the next falls due at the first moment + `count` × the interval, so
/// the rounding of one never adds to the next; with another (a weapon change, Q-2463) one such
/// interval after its last swing, at the first moment + (`count` − 1) × its own interval. A swing
/// taken on the first tick at or after its due moment counts from that moment and goes on with the
/// chain; one later than that (a pause, a target out of reach), a shot that fell due while the last
/// one was still casting (SKS-039, Q-2640), and a first swing while an `AttackStart` is handled,
/// count from their own moment and start a new chain.
#[derive(Clone, Copy, Debug)]
struct Chain {
    first: Beat,
    interval: f64,
    count: u32,
    /// The last swing played its action: a basic strike, or an automatic cast that fired. One
    /// that was refused, or cancelled before its fire, is followed after the plain interval
    /// (SKS-039, Q-2553).
    played: bool,
    /// The last swing was an automatic cast: a main skill sent behind it may be held (SKS-039,
    /// Q-2565).
    shot: bool,
    /// The next swing fell due while the last one, an automatic cast, was still casting, before
    /// its fire's own moment: it starts right after that fire and counts from its own start
    /// (SKS-039, Q-2640).
    due_in_cast: bool,
}

/// What a swing was (WLD-080, SKS-039).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Swung {
    /// A basic strike: it plays its action.
    Strike,
    /// An automatic cast: it plays its action once it fires (Q-2553).
    Shot,
    /// A skill held behind an automatic cast, started instead of the next one (Q-2565): its own
    /// cast, not a shot, so the next shot follows after the plain interval.
    Held,
}

impl Chain {
    fn new(first: Beat, interval: f64, swung: Swung) -> Self {
        Self {
            first,
            interval,
            count: 1,
            played: swung == Swung::Strike,
            shot: swung == Swung::Shot,
            due_in_cast: false,
        }
    }

    /// The moment of its last swing.
    fn last(&self, hz: u16) -> Beat {
        self.first
            .plus(f64::from(self.count.saturating_sub(1)) * self.interval, hz)
    }

    /// When the next swing of `interval` seconds falls due.
    fn due(&self, interval: f64, hz: u16) -> Beat {
        let from = self.first.offset.as_secs_f64();
        let seconds = if interval.to_bits() == self.interval.to_bits() {
            from + f64::from(self.count) * self.interval
        } else {
            from + f64::from(self.count.saturating_sub(1)) * self.interval + interval
        };
        Beat::after(self.first.tick, seconds, hz)
    }
}

/// SKS-039 (Q-2536): one half of a switch-on that ends the caster's own main cast with a cast
/// time before its fire, at the moment the zone handled it. SKC-057 has the client send a
/// `SkillCancel` with the `AttackStart`, in either order, from the same frame; the zone takes
/// two halves handled less than one tick period apart for one frame's.
#[derive(Clone, Copy, Debug)]
enum CastSwitch {
    /// A `SkillCancel` ended the own main cast while it was casting.
    Cancelled(Moment),
    /// An accepted `AttackStart` switched automatic casts on while the own main cast was casting.
    Started(Moment),
}

/// When a request was handled: its arrival on the zone clock, and its tick and offset into it.
#[derive(Clone, Copy, Debug)]
struct Moment {
    at: Instant,
    tick: u64,
    offset: Duration,
}

impl Moment {
    fn of_request(ctx: &Zone) -> Self {
        Self {
            at: ctx
                .tick_due
                .checked_add(ctx.request_offset)
                .unwrap_or(ctx.tick_due),
            tick: ctx.tick,
            offset: ctx.request_offset,
        }
    }

    /// From the same client frame: handled less than one tick period apart (SKC-057, Q-2536).
    fn same_frame(self, other: Self, hz: u16) -> bool {
        let period = Duration::from_secs_f64(1.0 / f64::from(hz.max(1)));
        self.at.max(other.at).duration_since(self.at.min(other.at)) < period
    }
}

impl Targeting {
    pub(in crate::zone) fn selected(&self) -> Option<EntityId> {
        self.selected
    }

    fn select(&mut self, target: Option<EntityId>) {
        if self.selected != target {
            self.stop();
            self.end_after_shot = false;
        }
        self.selected = target;
    }

    /// Auto-attack goes off, and a skill held behind its automatic cast is dropped (SKS-039,
    /// Q-2565).
    pub(in crate::zone) fn stop(&mut self) {
        self.attacking = false;
        self.paused = None;
        self.drop_held();
    }

    /// SKS-039 (Q-2565): the held skill, if any, is dropped, to be answered `busy`.
    fn drop_held(&mut self) {
        if let Some(held) = self.held.take() {
            self.dropped.push(held);
        }
    }

    pub(super) fn died(&mut self) {
        self.stop();
        self.last_swing = None;
        self.chain = None;
        self.armed = None;
        self.end_after_shot = false;
        self.last_combat = None;
    }

    /// WLD-080, SKS-039 (Q-2435, Q-2463, Q-2553): when the next swing, of `interval` seconds
    /// (the worn weapon's), falls due; `None` before the first.
    fn next_due(&self, interval: f64, hz: u16) -> Option<Beat> {
        self.chain.map(|chain| chain.due(interval, hz))
    }

    /// WLD-080, SKS-039 (Q-2435, Q-2553): a swing of `interval` seconds taken at `now`, due at
    /// `due` (`None` for one that counts from its own moment, as the first while an `AttackStart`
    /// is handled does). Taken by the first tick boundary at or after its due moment, it counts
    /// from that moment, and with the chain's interval it is the chain's next; otherwise it
    /// starts a new chain. One that fell due while the last shot was still casting counts from
    /// its own moment, right after that shot's fire (Q-2640).
    fn swung(&mut self, now: Beat, due: Option<Beat>, interval: f64, swung: Swung, hz: u16) {
        let in_cast = self.chain.is_some_and(|chain| chain.due_in_cast);
        let counted = due
            .filter(|due| {
                !in_cast
                    && now
                        <= Beat {
                            tick: due.boundary(),
                            offset: Duration::ZERO,
                        }
            })
            .unwrap_or(now);
        let next = self.chain.filter(|chain| {
            chain.interval.to_bits() == interval.to_bits() && chain.due(interval, hz) == counted
        });
        let fresh = Chain::new(counted, interval, swung);
        self.chain = Some(match next {
            Some(chain) => Chain {
                first: chain.first,
                count: chain.count.saturating_add(1),
                ..fresh
            },
            None => fresh,
        });
    }

    /// SKS-039 (Q-2565): whether a main skill sent at `now` finds the last automatic cast in
    /// progress (`casting`), or its action or the interval behind it still running, while
    /// auto-attack is on.
    fn behind_shot(&self, now: Beat, casting: bool, automatic: Automatic, hz: u16) -> bool {
        if !self.attacking || self.end_after_shot {
            return false;
        }
        let Some(chain) = self.chain.filter(|chain| chain.shot) else {
            return false;
        };
        let interval = self
            .next_due(self.shot_interval(automatic), hz)
            .is_some_and(|due| now < due);
        let action = chain.played && now < chain.last(hz).plus(automatic.action, hz);
        casting || interval || action
    }

    /// SKS-039 (Q-2565): when the held skill, whose own interval is `interval` seconds, starts:
    /// one such interval after the last automatic cast started, and never before that shot's
    /// action has ended while it is still `casting` or once it fired. `None` when the last swing
    /// was no automatic cast.
    fn held_due(&self, interval: f64, automatic: Automatic, casting: bool, hz: u16) -> Option<Beat> {
        let chain = self.chain.filter(|chain| chain.shot)?;
        let last = chain.last(hz);
        let due = last.plus(interval, hz);
        Some(if casting || chain.played {
            due.max(last.plus(automatic.action, hz))
        } else {
            due
        })
    }

    /// SKS-039 (Q-2543, Q-2553): the interval to the next automatic cast: behind a shot whose
    /// action plays to its end (or a basic strike) never shorter than the shot's own action;
    /// behind one that was refused, or cancelled before its fire, the plain one, counted from
    /// its start.
    fn shot_interval(&self, automatic: Automatic) -> f64 {
        if self.chain.is_some_and(|chain| !chain.played) {
            automatic.plain
        } else {
            automatic.interval
        }
    }

    /// SKS-039 (Q-2536): the first automatic cast, of `interval` seconds, is lost to the main cast
    /// a switch-on at `at` ends: the chain counts as if it had started then, so the first one
    /// falls due one interval after the `AttackStart`, unless a running interval (a chain of
    /// casts, or of strikes) makes it later still.
    fn lose_first_shot(&mut self, at: Moment, interval: f64, hz: u16) {
        // The lost cast never started: the chain counts on as if a swing that played its action
        // had been taken then, behind which nothing is held.
        let lost = Chain::new(Beat::at(at.tick, at.offset, hz), interval, Swung::Strike);
        let running = self.next_due(interval, hz);
        if running.is_none_or(|due| due < lost.due(interval, hz)) {
            self.chain = Some(lost);
        }
    }

    pub(super) fn attack_target(&self) -> Option<EntityId> {
        self.selected.filter(|_| self.attacking)
    }
}

pub(in crate::zone) async fn request(player: EntityId, request: Request, ctx: &mut Zone) {
    if matches!(request, Request::Respawn) {
        ctx.respawn(player).await;
        return;
    }
    if matches!(request, Request::AttackStart(_) | Request::AttackStop)
        && let Some(resident) = ctx.residents.get_mut(&player)
    {
        // SKS-034 (Q-2289): either command ends the client's cast action, accepted or not, and the
        // strike pause after a main fire with it.
        resident.casts.end_action();
        // SKS-039 (Q-2565): either drops a skill held behind an automatic cast (answered `busy` as
        // the command finishes).
        resident.targeting.drop_held();
    }
    let started = match request {
        Request::AttackStart(target) => Some(target),
        _ => None,
    };
    let zone = ctx.map.server.id;
    let Some(resident) = ctx.residents.get(&player).filter(|r| !r.frozen && r.alive()) else {
        // WLD-032 limits combat requests to respawn while dead.
        debug!(zone, %player, ?request, reason = "no_live_resident", "combat request refused");
        return;
    };
    // WLD-030 (Q-1753): a repeated `AttackStart` on the target already under auto-attack changes
    // nothing.
    let repeated = started.is_some_and(|target| resident.targeting.attack_target() == Some(target));
    let targeting = match request {
        Request::Target(target) => {
            let selected = target.filter(|&id| ctx.in_interest(player, id));
            if let Some(target) = target.filter(|_| selected.is_none()) {
                debug!(zone, %player, %target, reason = "outside_interest", "target selection refused");
            }
            if resident.targeting.attacking && selected != resident.targeting.selected {
                debug!(zone, %player, target = ?resident.targeting.selected, reason = "selection_changed", "auto-attack stopped");
            }
            Some((
                selected,
                resident.targeting.attacking && selected == resident.targeting.selected,
            ))
        }
        Request::AttackStart(target) => {
            match check_attack_start(ctx, resident, target) {
                Ok(()) => {
                    if resident.targeting.attack_target() != Some(target) {
                        debug!(zone, %player, %target, "auto-attack started");
                    }
                    Some((Some(target), true))
                }
                Err(reason) => {
                    // WLD-035 ignores an ineligible AttackStart without a wire reply.
                    info!(zone, %player, %target, reason, "AttackStart refused");
                    None
                }
            }
        }
        Request::AttackStop => {
            debug!(zone, %player, target = ?resident.targeting.selected, reason = "attack_stop", "auto-attack stopped");
            Some((resident.targeting.selected, false))
        }
        Request::QueryTargetHp(target) => {
            if ctx.in_interest(player, target)
                && let Some(entity) = ctx.entity_ref(target)
            {
                let vitals = entity.vitals();
                resident.output.reply_target_hp(
                    target,
                    vitals.hp,
                    vitals.hp_max,
                    ctx.simulation.combat.target_hp_zero_reply,
                );
            } else {
                debug!(zone, %player, %target, reason = "target_outside_interest_or_missing", "TargetHpRequest refused");
            }
            None
        }
        Request::Respawn => None,
    };
    if let Some((selected, attacking)) = targeting
        && let Some(resident) = ctx.residents.get_mut(&player)
    {
        resident.targeting.select(selected);
        if !attacking {
            resident.targeting.stop();
        }
        resident.targeting.attacking = attacking;
    }
    // SKS-039 (Q-2435), WLD-080 (Q-2553): with no interval and no pause running, the first swing
    // (an automatic cast, or a basic strike when auto-attack goes on) falls while the accepted
    // `AttackStart` is handled, counted from the message's moment as a requested `SkillCast` is.
    if let Some(target) = started
        && matches!(targeting, Some((_, true)))
    {
        let automatic = ctx
            .residents
            .get(&player)
            .is_some_and(|resident| ctx.automatic_skill(resident).is_some());
        if automatic {
            automatic_switch_on(ctx, player);
        }
        if automatic || !repeated {
            swing(ctx, player, target, SwingAt::Start).await;
        }
    }
}

/// SKS-039 (Q-2536): an accepted `AttackStart` that switches automatic casts on. With a
/// `SkillCancel` of the own main cast from the same frame before it, the first automatic cast is
/// lost to that cast; while that cast is still casting, it waits for the cancel.
fn automatic_switch_on(ctx: &mut Zone, player: EntityId) {
    let now = Moment::of_request(ctx);
    let hz = ctx.hz;
    let Some(resident) = ctx.residents.get(&player) else {
        return;
    };
    let interval = ctx.automatic_skill(resident).map(|automatic| automatic.interval);
    let casting = resident.casts.own_main_casting();
    let Some(resident) = ctx.residents.get_mut(&player) else {
        return;
    };
    let targeting = &mut resident.targeting;
    match (targeting.cast_switch.take(), interval) {
        (Some(CastSwitch::Cancelled(cancel)), Some(interval)) if cancel.same_frame(now, hz) => {
            targeting.lose_first_shot(now, interval, hz);
        }
        _ if casting => targeting.cast_switch = Some(CastSwitch::Started(now)),
        _ => {}
    }
}

/// SKS-039 (Q-2536): a `SkillCancel` ended the player's own main cast while it was casting. With
/// an `AttackStart` from the same frame before it that switched automatic casts on, and auto-attack
/// still on, the first automatic cast is lost to the cast: it falls due one interval after that
/// `AttackStart`. Otherwise the cancel waits for an `AttackStart` after it.
pub(in crate::zone) fn own_cast_cancelled(ctx: &mut Zone, player: EntityId) {
    let now = Moment::of_request(ctx);
    let hz = ctx.hz;
    let Some(resident) = ctx.residents.get(&player) else {
        return;
    };
    let interval = ctx
        .automatic_skill(resident)
        .map(|automatic| automatic.interval)
        .filter(|_| resident.targeting.attacking);
    let Some(resident) = ctx.residents.get_mut(&player) else {
        return;
    };
    let targeting = &mut resident.targeting;
    match (targeting.cast_switch.take(), interval) {
        (Some(CastSwitch::Started(start)), Some(interval)) if start.same_frame(now, hz) => {
            targeting.lose_first_shot(start, interval, hz);
        }
        _ => targeting.cast_switch = Some(CastSwitch::Cancelled(now)),
    }
}

type StrikeCheck = Result<(), &'static str>;

fn check_attack_start(ctx: &Zone, resident: &Resident, target: EntityId) -> StrikeCheck {
    let player = resident.spawn.id;
    if resident.locks.in_room {
        return Err("chat_room");
    }
    strike_eligibility(ctx, player, target)?;
    if ctx.skill_active(player, StatusState::Stunned) {
        return Err("stunned");
    }
    if ctx.automatic_skill(resident).is_none() {
        check_basic_strike(ctx, player, target)?;
    }
    Ok(())
}

/// WLD-035 clears selection and auto-attack on a loss of interest or despawn.
pub(in crate::zone) fn interest_lost(viewer: EntityId, target: EntityId, ctx: &mut Zone) {
    ctx.cast_target_lost(viewer, target);
    if let Some(player) = ctx.residents.get(&viewer)
        && player.targeting.selected == Some(target)
    {
        if player.targeting.attacking {
            debug!(zone = ctx.map.server.id, player = %viewer, %target, reason = "target_left_interest", "auto-attack stopped");
        }
        end_attack(ctx, viewer, true);
    }
}

pub(in crate::zone) fn despawned(target: EntityId, ctx: &mut Zone) {
    ctx.cast_target_gone(target, false);
    let selecting: Vec<_> = ctx
        .residents
        .iter()
        .filter(|(_, player)| player.targeting.selected == Some(target))
        .map(|(&id, player)| (id, player.targeting.attacking))
        .collect();
    for (id, attacking) in selecting {
        if attacking {
            debug!(zone = ctx.map.server.id, player = %id, %target, reason = "target_despawned", "auto-attack stopped");
        }
        end_attack(ctx, id, true);
    }
}

/// WLD-035, SKS-039 (Q-2436, Q-2446): ends `id`'s auto-attack, with `deselect` clearing its
/// selection too. The selection clears at once; the attack goes off at once too, or, while an
/// automatic cast it kept at its lost target under `skills.auto_attack_target_lost = fires` is
/// still casting or in flight, when that shot lands (`settle_held_ends`).
pub(in crate::zone) fn end_attack(ctx: &mut Zone, id: EntityId, deselect: bool) {
    let held = ctx
        .residents
        .get(&id)
        .is_some_and(|player| player.targeting.attacking)
        && ctx.lost_shot_pending(id);
    let Some(player) = ctx.residents.get_mut(&id) else {
        return;
    };
    if held {
        if deselect {
            // Q-2446: only the attack going off waits; the target's ring and bar go now.
            player.targeting.selected = None;
        }
        player.targeting.end_after_shot = true;
    } else if deselect {
        player.targeting.select(None);
    } else {
        player.targeting.stop();
    }
}

/// SKS-039 (Q-2436, Q-2446): auto-attack held on for a kept shot goes off once the shot has
/// landed (or failed, or was interrupted). The zone tick lands flights before it swings, so this is the
/// landing's tick.
fn settle_held_ends(ctx: &mut Zone) {
    let held: Vec<_> = ctx
        .residents
        .iter()
        .filter(|(_, player)| player.targeting.end_after_shot)
        .map(|(&id, _)| id)
        .collect();
    for id in held {
        if ctx.lost_shot_pending(id) {
            continue;
        }
        if let Some(player) = ctx.residents.get_mut(&id)
            && std::mem::take(&mut player.targeting.end_after_shot)
        {
            player.targeting.stop();
        }
    }
}

pub(in crate::zone) fn player_npc_opposed(ctx: &Zone, player: &Resident, npc: &super::Npc) -> bool {
    ctx.war_npc_links
        .get(&npc.id)
        .and_then(|link| {
            ctx.simulation.wars.castle_monument_opposed(
                &player.character,
                ctx.map.server.id,
                *link,
                ctx.simulation.clans(ctx.world),
            )
        })
        .unwrap_or(!ctx.simulation.combat.protect_own_nation || player.character.nation != npc.nation)
}

pub(in crate::zone) fn can_strike(ctx: &Zone, attacker: EntityId, target: EntityId) -> bool {
    strike_eligibility(ctx, attacker, target).is_ok()
}

fn strike_eligibility(ctx: &Zone, attacker: EntityId, target: EntityId) -> StrikeCheck {
    let (Some(source), Some(victim)) = (ctx.entity_ref(attacker), ctx.entity_ref(target)) else {
        return Err("entity_missing");
    };
    if attacker == target {
        return Err("self_target");
    }
    if ctx.room_decided {
        // ROM-032: striking stops at an event room's result.
        return Err("room_decided");
    }
    if !source.alive() {
        return Err("attacker_dead");
    }
    if !victim.alive() {
        return Err("target_dead");
    }
    let mapped_attacker = ctx.companion_owner(attacker).unwrap_or(attacker);
    let mapped_target = ctx.companion_owner(target).unwrap_or(target);
    if mapped_attacker != attacker || mapped_target != target {
        return strike_eligibility(ctx, mapped_attacker, mapped_target);
    }
    if ctx.simulation.wars.arena_spectator(ctx.world, attacker)
        || ctx.simulation.wars.arena_spectator(ctx.world, target)
    {
        return Err("arena_spectator");
    }
    match (source, victim) {
        (EntityRef::Player(player), EntityRef::Npc(npc)) => {
            let definition = ctx
                .simulation
                .data
                .npc(npc.template)
                .ok_or("npc_template_missing")?;
            if !definition.template.attackable {
                return Err("npc_not_attackable");
            }
            if !player_npc_opposed(ctx, player, npc) {
                return Err("npc_not_opposed");
            }
            Ok(())
        }
        (EntityRef::Player(player), EntityRef::Player(target)) => {
            check_hostile_strike(ctx, player, target, false)
        }
        // NPC callers choose their targets under WLD-062 to WLD-074.
        (EntityRef::Npc(_), _) => Ok(()),
    }
}

fn check_basic_strike(ctx: &Zone, player: EntityId, npc: EntityId) -> StrikeCheck {
    const RULE: &str = "npc_strike_allowed";
    if !matches!(
        (ctx.entity_ref(player), ctx.entity_ref(npc)),
        (Some(EntityRef::Player(_)), Some(EntityRef::Npc(_)))
    ) || !ctx.rules.is_scripted("npc_strike_allowed")
    {
        return Ok(());
    }

    let (Some(player), Some(npc)) = (view(ctx, player), view(ctx, npc)) else {
        return Err("rule_entity_view_unavailable");
    };
    npc_strike_allowed(&ctx.rules, &player, &npc)
        .then_some(())
        .ok_or(RULE)
}

fn npc_strike_allowed(rules: &Rules, player: &EntityView, npc: &EntityView) -> bool {
    rules
        .call_override("npc_strike_allowed", &[player.value(), npc.value()])
        .and_then(|value| value.as_bool())
        != Some(false)
}

pub(in crate::zone) fn hostile_player(ctx: &Zone, attacker: &Resident, target: &Resident) -> bool {
    let fighter = |player: &Resident| crate::war::Fighter {
        id: player.spawn.id,
        nation: player.character.nation,
        gm: player.gm_level,
        alive: player.alive(),
        position: player.spawn.position,
    };
    let same_party = ctx
        .loot_party(attacker.character.id)
        .is_some_and(|party| party.contains(target.character.id));
    ctx.simulation.wars.hostile_players_in_room(
        ctx.world,
        (ctx.map.server.id, ctx.room_hostility()),
        ctx.map.areas(),
        fighter(attacker),
        fighter(target),
        (
            same_party,
            ctx.simulation
                .clans(ctx.world)
                .map_or(crate::clans::api::ClanRelation::None, |clans| {
                    clans.war_relation(attacker.character.id, target.character.id)
                }),
        ),
    )
}

/// WLD-083 between players; `skill` (WAR-120 `strike_allowed`, Q-1604) is true for a harmful skill
/// and false for a basic strike.
fn check_hostile_strike(ctx: &Zone, attacker: &Resident, target: &Resident, skill: bool) -> StrikeCheck {
    if !hostile_player(ctx, attacker, target) {
        return Err("player_not_hostile");
    }
    if !ctx.rules.is_scripted("strike_allowed") {
        return Ok(());
    }
    let (Some(attacker), Some(target)) = (view(ctx, attacker.spawn.id), view(ctx, target.spawn.id)) else {
        return Err("rule_entity_view_unavailable");
    };
    let allowed = ctx
        .rules
        .call_override(
            "strike_allowed",
            &[attacker.value(), target.value(), Value::Bool(skill)],
        )
        .and_then(|value| value.as_bool().or_else(|| value.field("allowed")?.as_bool()))
        .unwrap_or(true);
    allowed.then_some(()).ok_or("strike_allowed")
}

pub(in crate::zone) fn skill_hostile_player(
    ctx: &Zone,
    source: EntityId,
    target: EntityId,
    departed: Option<&Value>,
) -> bool {
    let target = ctx.companion_owner(target).unwrap_or(target);
    let source = ctx.companion_owner(source).unwrap_or(source);
    let Some(target) = ctx.residents.get(&target) else {
        return false;
    };
    match ctx.entity_ref(source) {
        // SKS-032's player-target test: a harmful skill (WAR-120 `skill`, Q-1604).
        Some(EntityRef::Player(source)) => check_hostile_strike(ctx, source, target, true).is_ok(),
        Some(EntityRef::Npc(_)) => true,
        None => departed
            .and_then(|view| view.field("kind"))
            .is_some_and(|kind| matches!(kind.as_str(), Some("npc" | "monster"))),
    }
}

/// WLD-080's reach measurement: the attacker's position, the point clients draw for the target
/// (an NPC on a step is measured where it is drawn, Q-1129, Q-1560) and the numbers of both tests.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::zone) struct Reach {
    attacker: [f32; 3],
    /// The point both tests measure.
    target: [f32; 3],
    /// The target's server position (an NPC's step end).
    held: [f32; 3],
    /// Horizontal centre distance to `target`.
    distance: f64,
    /// `distance` less `combat.radius_share` × the two radii.
    gap: f64,
    /// `attack_reach` + `combat.reach_slack`.
    reach: f64,
    /// `attack_centre_limit` (0 for none).
    centre_limit: f64,
}

impl Reach {
    pub(in crate::zone) fn new(
        settings: &Settings,
        attacker: [f32; 3],
        target: [f32; 3],
        target_radius: f64,
        stats: (f64, f64),
    ) -> Self {
        let (attack_reach, centre_limit) = stats;
        let [x, _, z] = attacker;
        let [tx, _, tz] = target;
        let distance = (f64::from(x) - f64::from(tx)).hypot(f64::from(z) - f64::from(tz));
        Self {
            attacker,
            target,
            held: target,
            distance,
            gap: distance - settings.radius_share * (settings.player_radius + target_radius),
            reach: attack_reach + settings.reach_slack,
            centre_limit,
        }
    }

    /// Both WLD-080 tests on the measured point: the centre limit, then the reach.
    pub(in crate::zone) fn check(&self) -> StrikeCheck {
        if self.centre_limit > 0.0 && self.distance >= self.centre_limit {
            return Err("attack_centre_limit");
        }
        (self.gap <= self.reach).then_some(()).ok_or("out_of_reach")
    }
}

fn measure_reach(ctx: &Zone, attacker: &Resident, target: EntityId) -> Result<Reach, &'static str> {
    let Some(target) = ctx.entity_ref(target) else {
        return Err("target_missing");
    };
    let settings = &ctx.simulation.combat;
    let (target_radius, point, held) = match &target {
        EntityRef::Player(player) => (
            settings.player_radius,
            player.spawn.position,
            player.spawn.position,
        ),
        EntityRef::Npc(npc) => {
            let Some(definition) = ctx.simulation.data.npc(npc.template) else {
                return Err("npc_template_missing");
            };
            (
                // Q-1561: the template's `reach_radius`, else its `body_radius`.
                f64::from(definition.template.strike_radius()),
                npc.shown_position(ctx.tick, ctx.hz, ctx.simulation.npc.pace),
                npc.position,
            )
        }
    };
    let stats = &attacker.rule_stats;
    Ok(Reach {
        held,
        ..Reach::new(
            settings,
            attacker.spawn.position,
            point,
            target_radius,
            (stats.attack_reach, stats.attack_centre_limit),
        )
    })
}

fn check_reach(ctx: &Zone, attacker: &Resident, target: EntityId) -> StrikeCheck {
    measure_reach(ctx, attacker, target)?.check()
}

/// Q-1560 diagnostics: a swing that was due and did not happen, with the reach numbers.
/// The caller rate-limits it per character ([`LogGate`]).
fn log_paused_swing(ctx: &Zone, id: EntityId, target: EntityId, reason: &'static str, suppressed: u32) {
    let zone = ctx.map.server.id;
    let Some(player) = ctx.residents.get(&id) else {
        return;
    };
    let character = player.character.name.as_str();
    match measure_reach(ctx, player, target) {
        Ok(reach) => info!(
            zone,
            attacker = %id,
            character,
            %target,
            reason,
            distance = reach.distance,
            gap = reach.gap,
            reach = reach.reach,
            centre_limit = reach.centre_limit,
            attacker_position = ?reach.attacker,
            target_drawn = ?reach.target,
            target_server = ?reach.held,
            suppressed,
            "auto-attack swing paused"
        ),
        Err(measure) => info!(
            zone,
            attacker = %id,
            character,
            %target,
            reason,
            measure,
            attacker_position = ?player.spawn.position,
            suppressed,
            "auto-attack swing paused"
        ),
    }
}

/// `basic` asks for the reach test and the disarmed state; `automatic` says the swing is an automatic
/// cast, which no automatic cast's own pause holds (SKS-034, Q-2435).
fn check_swing_ready(
    ctx: &Zone,
    player: &Resident,
    target: EntityId,
    basic: bool,
    automatic: bool,
) -> StrikeCheck {
    if basic && ctx.skill_active(player.spawn.id, StatusState::Disarmed) {
        return Err("disarmed");
    }
    if player.spawn.state & PROTECTED != 0 {
        return Err("protected");
    }
    if player.spawn.state & SITTING != 0 {
        return Err("sitting");
    }
    if player.locks.in_room {
        return Err("chat_room");
    }
    if player.casts.swings_paused(ctx.tick, automatic) {
        return Err("casting");
    }
    if player.inventory.trading() {
        return Err("trading");
    }
    if basic {
        check_reach(ctx, player, target)?;
    }
    Ok(())
}

pub(super) async fn tick(ctx: &mut Zone) {
    settle_held_ends(ctx);
    let attackers: Vec<_> = ctx
        .residents
        .iter_mut()
        .filter_map(|(&id, player)| {
            if let Some(last) = player.targeting.last_combat
                && !recent(ctx.tick, ctx.regen.combat_window, Some(last))
            {
                player.targeting.last_combat = None;
                player
                    .combat
                    .send_if_modified(|state| std::mem::replace(&mut state.active, false));
            }
            if player.frozen || !player.alive() {
                return None;
            }
            player.targeting.attack_target().map(|target| (id, target))
        })
        .collect();
    for (id, target) in attackers {
        swing(ctx, id, target, SwingAt::Tick).await;
    }
    tick_regen(ctx);
}

/// Where a swing is tried (WLD-080, SKS-039).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SwingAt {
    /// On a tick's boundary, for every attacker.
    Tick,
    /// While an accepted `AttackStart` is handled: a first swing counts from that message's
    /// moment (Q-2435, Q-2553).
    Start,
    /// Between ticks, at this moment: the start of an automatic cast the zone's timer was set
    /// for (SKS-039, Q-2553).
    Due(Beat),
}

/// One due swing of `id` at `target`: a basic strike, or the cast of a matching `skills.auto_attack`
/// row (WLD-080, SKS-039). The tick runs it for every attacker; an accepted `AttackStart` runs it
/// at once, and the swing then counts from that message's moment (Q-2435, Q-2553).
async fn swing(ctx: &mut Zone, id: EntityId, target: EntityId, at: SwingAt) {
    let zone = ctx.map.server.id;
    // Earlier strikes in this tick can kill an attacker or its target.
    let Some(player) = ctx.residents.get(&id) else {
        debug!(zone, attacker = %id, %target, reason = "attacker_left", "queued swing dropped");
        return;
    };
    if player.targeting.attack_target() != Some(target) {
        debug!(zone, attacker = %id, %target, reason = "attack_ended", "queued swing dropped");
        return;
    }
    if player.targeting.end_after_shot {
        // SKS-039 (Q-2436): auto-attack ends when the shot at the lost target lands.
        return;
    }
    let automatic = ctx.automatic_skill(player);
    let eligible = strike_eligibility(ctx, id, target).and_then(|()| {
        if automatic.is_none() {
            check_basic_strike(ctx, id, target)?;
        }
        if ctx.skill_active(id, StatusState::Stunned) {
            return Err("stunned");
        }
        Ok(())
    });
    if let Err(reason) = eligible {
        info!(zone, attacker = %id, %target, reason, "auto-attack ended before swing");
        if let Some(player) = ctx.residents.get_mut(&id) {
            player.targeting.stop();
        }
        return;
    }
    // SKS-039 (Q-2565): a skill held behind the last automatic cast starts instead of the next.
    let held = automatic.and(player.targeting.held);
    // WLD-080, SKS-039 (Q-2435, Q-2463, Q-2553): the chain's first moment + k × the interval, or
    // one interval of the worn weapon after the last swing; never before it.
    let (seconds, due) = match automatic {
        Some(automatic) => next_start(ctx, player, automatic),
        None => {
            let seconds = player.rule_stats.attack_interval;
            (seconds, player.targeting.next_due(seconds, ctx.hz))
        }
    };
    let now = match at {
        SwingAt::Due(moment) => moment,
        SwingAt::Tick | SwingAt::Start => Beat::now(ctx),
    };
    if seconds.is_finite()
        && let Some(due) = due.filter(|&due| now < due)
    {
        // SKS-039 (Q-2553): an automatic cast starts between ticks at the moment it is due.
        if automatic.is_some() {
            arm_shot(ctx, id, due);
        }
        return;
    }
    let ready = if seconds.is_finite() {
        // WLD-080: the reach test applies to automatic casts too, unless
        // `skills.auto_attack_on_fail = continue` (SKS-039, Q-1293); a held skill has its own
        // range check (SKS-031, Q-2565).
        let reach_test =
            automatic.is_none() || (held.is_none() && !ctx.simulation.skills.auto_attack_continue);
        check_swing_ready(ctx, player, target, reach_test, automatic.is_some())
    } else {
        Err("attack_interval_unavailable")
    };
    let mut paused_log = None;
    // What a command starts counts from its arrival; zero while a tick runs (Q-2367, Q-2435).
    let offset = ctx.request_offset;
    if let Some(player) = ctx.residents.get_mut(&id) {
        let previous = std::mem::replace(&mut player.targeting.paused, ready.err());
        if let Err(reason) = ready {
            if previous != Some(reason) {
                debug!(zone, attacker = %id, %target, reason, "auto-attack paused before swing");
            }
            paused_log = player
                .targeting
                .pause_log
                .admit(ctx.tick, ctx.hz)
                .map(|suppressed| (reason, suppressed));
        } else {
            player.targeting.last_swing = Some(ctx.tick);
            // WLD-080, SKS-039 (Q-2553): a first swing counts from the `AttackStart`'s moment, a
            // later one from its due moment; a basic strike's chain is the one the next automatic
            // cast counts from (Q-2463).
            let due = due.filter(|_| at != SwingAt::Start);
            // SKS-039 (Q-2553): a shot plays its action once it fires.
            let swung = match (automatic, held) {
                (None, _) => Swung::Strike,
                (Some(_), None) => Swung::Shot,
                (Some(_), Some(_)) => Swung::Held,
            };
            // SKS-039 (Q-2565): the chain counts on from the held skill's start, also when it is
            // refused.
            player.targeting.swung(now, due, seconds, swung, ctx.hz);
            match swung {
                // SKS-034 (Q-2435): the new shot ends what is left of the last one's pause.
                Swung::Shot => player.casts.end_shot(),
                Swung::Held => player.targeting.held = None,
                Swung::Strike => {}
            }
        }
    }
    if let Some((reason, suppressed)) = paused_log {
        log_paused_swing(ctx, id, target, reason, suppressed);
    }
    if ready.is_err() {
        return;
    }
    if let Some(input) = held {
        // Q-2565: the held skill's start on the zone clock, for a replay to check.
        debug!(
            zone,
            attacker = %id,
            %target,
            tick = ctx.tick,
            boundary = ctx.clock_seconds(ctx.tick_due),
            offset = offset.as_secs_f64(),
            "auto-attack starting the held skill"
        );
        disarm_shot(ctx, id);
        ctx.cast_held(id, input).await;
        rearm_shot(ctx, id, None);
        return;
    }
    if let Some(Automatic { skill, .. }) = automatic {
        // Q-2553: the automatic cast's start on the zone clock, for a replay to check.
        debug!(
            zone,
            attacker = %id,
            %target,
            skill,
            tick = ctx.tick,
            boundary = ctx.clock_seconds(ctx.tick_due),
            offset = offset.as_secs_f64(),
            "auto-attack invoking skill"
        );
        disarm_shot(ctx, id);
        ctx.cast_automatic(id, skill, target).await;
        rearm_shot(ctx, id, None);
        return;
    }
    resolve_strike(
        id,
        target,
        Action {
            kind: StrikeKind::Strike,
            number: 0,
        },
        ctx,
    )
    .await;
}

/// SKS-039 (Q-2553): the automatic cast of `id` the zone's timer was set for at `at` comes due
/// between ticks. It starts at `moment` (its due moment, or right after it when the zone was
/// busy), as a requested cast starts while its request is handled: the caster's waiting move
/// reports applied first, then the checks of the tick's swing. Whether there was one to try.
pub(in crate::zone) async fn start_due_shot(
    ctx: &mut Zone,
    id: EntityId,
    at: Instant,
    moment: Instant,
) -> bool {
    ctx.due_shots.remove(&(at, id));
    let Some(player) = ctx.residents.get_mut(&id) else {
        return false;
    };
    let Some((_, due)) = player.targeting.armed.filter(|&(armed, _)| armed == at) else {
        return false;
    };
    player.targeting.armed = None;
    let target = player.targeting.attack_target();
    let Some(target) = target.filter(|_| !player.frozen && player.alive()) else {
        return false;
    };
    ctx.request_offset = moment.saturating_duration_since(ctx.tick_due);
    let beat = if moment == at {
        due
    } else {
        due.max(Beat::now(ctx))
    };
    ctx.apply_moves_before_request(id).await;
    swing(ctx, id, target, SwingAt::Due(beat)).await;
    ctx.request_offset = Duration::ZERO;
    true
}

/// SKS-039 (Q-2553): `caster`'s automatic cast, whose fire was due at `fire_due`, fired: its
/// action plays, so the next one counts the interval held to the shot's action (Q-2543), and the
/// zone's timer waits for that; a next one that fell due before `fire_due` starts right after
/// this fire (Q-2640).
pub(in crate::zone) fn shot_fired(ctx: &mut Zone, caster: EntityId, fire_due: Option<Instant>) {
    let Some(chain) = ctx
        .residents
        .get_mut(&caster)
        .and_then(|player| player.targeting.chain.as_mut())
    else {
        return;
    };
    chain.played = true;
    rearm_shot(ctx, caster, fire_due);
}

/// SKS-039 (Q-2553): sets the zone's timer for `id`'s next automatic cast, due at `due`.
fn arm_shot(ctx: &mut Zone, id: EntityId, due: Beat) {
    let Some(at) = due.instant(ctx) else {
        return;
    };
    let Some(player) = ctx.residents.get_mut(&id) else {
        return;
    };
    if player.targeting.armed.is_some_and(|(armed, _)| armed == at) {
        return;
    }
    if let Some((old, _)) = player.targeting.armed.replace((at, due)) {
        ctx.due_shots.remove(&(old, id));
    }
    ctx.due_shots.insert((at, id));
}

/// SKS-039 (Q-2553): `id`'s next automatic cast is no longer waited for between ticks.
fn disarm_shot(ctx: &mut Zone, id: EntityId) {
    if let Some(player) = ctx.residents.get_mut(&id)
        && let Some((old, _)) = player.targeting.armed.take()
    {
        ctx.due_shots.remove(&(old, id));
    }
}

/// SKS-039 (Q-2641): `caster`'s automatic shot, whose fire was due at `fire_due`, was refused at
/// its fire: a next one already due then starts right away, as after a fire (Q-2640); the run
/// that fired it goes on to that start, and in a tick the tick's swing takes it.
pub(in crate::zone) fn shot_refused(ctx: &mut Zone, caster: EntityId, fire_due: Option<Instant>) {
    rearm_shot(ctx, caster, fire_due);
}

/// SKS-039 (Q-2641): `caster`'s automatic shot, whose fire was due at `fire_due`, was cancelled
/// before it by the `SkillCancel` being handled: a next one already due starts right away, at
/// that request's moment, and counts from that start.
pub(in crate::zone) async fn shot_cancelled(ctx: &mut Zone, caster: EntityId, fire_due: Option<Instant>) {
    if !rearm_shot(ctx, caster, fire_due) {
        return;
    }
    let Some((at, _)) = ctx
        .residents
        .get(&caster)
        .and_then(|player| player.targeting.armed)
    else {
        return;
    };
    let offset = ctx.request_offset;
    start_due_shot(ctx, caster, at, at).await;
    ctx.request_offset = offset;
}

/// SKS-039 (Q-2553): after an automatic cast, sets the zone's timer for the next one, while
/// auto-attack is on and that one is still to come. After the fire of a shot due at `fire_due`, a
/// next one that fell due before that moment, while the shot was still casting, starts right
/// after the fire, between ticks, and counts from its start (Q-2640); so after a refusal at that
/// fire or a cancel before it (Q-2641). Whether it set the timer for the moment being handled.
fn rearm_shot(ctx: &mut Zone, id: EntityId, fire_due: Option<Instant>) -> bool {
    let Some(player) = ctx.residents.get(&id) else {
        return false;
    };
    if player.targeting.attack_target().is_none() {
        return false;
    }
    let Some(automatic) = ctx.automatic_skill(player) else {
        return false;
    };
    let (seconds, due) = next_start(ctx, player, automatic);
    let Some(due) = due.filter(|_| seconds.is_finite()) else {
        return false;
    };
    let now = Beat::now(ctx);
    if now < due {
        arm_shot(ctx, id, due);
        return false;
    }
    if !fire_due.is_some_and(|fire| due.before(fire, ctx)) {
        return false;
    }
    if let Some(chain) = ctx
        .residents
        .get_mut(&id)
        .and_then(|player| player.targeting.chain.as_mut())
    {
        chain.due_in_cast = true;
    }
    arm_shot(ctx, id, now);
    true
}

/// SKS-039 (Q-2553, Q-2565): the next automatic start of `player`, whose matching row gives
/// `automatic`, and the interval it counts: a held skill's, at its own interval after the last
/// automatic cast's start (never before that shot's action has ended), or else the next shot's.
fn next_start(ctx: &Zone, player: &Resident, automatic: Automatic) -> (f64, Option<Beat>) {
    let targeting = &player.targeting;
    if let Some(held) = targeting.held {
        let seconds = ctx.held_interval(player, held);
        let casting = player.casts.automatic_casting();
        let due = targeting
            .held_due(seconds, automatic, casting, ctx.hz)
            .or_else(|| targeting.next_due(seconds, ctx.hz));
        return (seconds, due);
    }
    let seconds = targeting.shot_interval(automatic);
    (seconds, targeting.next_due(seconds, ctx.hz))
}

/// SKS-039 (Q-2565): a `SkillCast` of `player`'s, a main skill that finds an automatic cast in
/// progress, or its action or the interval behind it still running, is held when its class is in
/// `skills.queue_classes` and the skill is not `no_queue`, not the one being cast and not cooling
/// down. One is held at a time: one held before is answered `busy`. Nothing is answered for the
/// held one; it starts instead of the chain's next automatic cast (at once when that moment has
/// passed). Whether it was held.
pub(in crate::zone) async fn hold_skill(ctx: &mut Zone, player: EntityId, input: Input) -> bool {
    let Some(resident) = ctx.residents.get(&player).filter(|r| !r.frozen && r.alive()) else {
        return false;
    };
    let Some(automatic) = ctx.automatic_skill(resident) else {
        return false;
    };
    let casting = resident.casts.automatic_casting();
    if !resident
        .targeting
        .behind_shot(Beat::now(ctx), casting, automatic, ctx.hz)
        || !ctx.holdable(resident, input, automatic)
    {
        return false;
    }
    let Some(target) = resident.targeting.attack_target() else {
        return false;
    };
    let replaced = ctx
        .residents
        .get_mut(&player)
        .and_then(|resident| resident.targeting.held.replace(input));
    if let Some(replaced) = replaced {
        ctx.held_dropped(player, replaced);
    }
    debug!(zone = ctx.map.server.id, %player, "skill held behind the automatic cast");
    // Its moment: the timer is set for it, or it starts now when that has passed.
    swing(ctx, player, target, SwingAt::Due(Beat::now(ctx))).await;
    true
}

/// SKS-039 (Q-2565): a held skill is dropped when auto-attack is off (for any cause), the player
/// is dead or leaving, or no `skills.auto_attack` row matches any more (a worn change); every
/// dropped or replaced one is answered `SkillFailed` with `busy` and its `seq`. Run as each
/// command and each tick finishes.
pub(in crate::zone) fn settle_held_skills(ctx: &mut Zone) {
    let holding: Vec<_> = ctx
        .residents
        .iter()
        .filter(|(_, player)| player.targeting.held.is_some() || !player.targeting.dropped.is_empty())
        .map(|(&id, player)| {
            let keep = player.targeting.attacking
                && !player.frozen
                && player.alive()
                && ctx.automatic_skill(player).is_some();
            (id, keep)
        })
        .collect();
    for (id, keep) in holding {
        let Some(player) = ctx.residents.get_mut(&id) else {
            continue;
        };
        if !keep {
            player.targeting.drop_held();
        }
        for input in std::mem::take(&mut player.targeting.dropped) {
            ctx.held_dropped(id, input);
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Action {
    pub(super) kind: StrikeKind,
    pub(super) number: u32,
}

#[derive(Default)]
pub(in crate::zone) struct Damage {
    pub(in crate::zone) hp: u32,
    pub(in crate::zone) mp: u32,
    pub(in crate::zone) attacker_hp: u32,
    pub(in crate::zone) attacker_mp: u32,
    pub(in crate::zone) attacker_hp_loss: u32,
    pub(in crate::zone) stun: f64,
    pub(in crate::zone) defence_wear_amount: Option<u32>,
}

fn vital_output(value: &Value, name: &str) -> u32 {
    value
        .field(name)
        .and_then(|v| v.as_int())
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0)
}

impl Damage {
    pub(in crate::zone) fn from_value(value: &Value) -> Self {
        Self {
            hp: vital_output(value, "hp"),
            mp: vital_output(value, "mp"),
            attacker_hp: vital_output(value, "attacker_hp"),
            attacker_mp: vital_output(value, "attacker_mp"),
            attacker_hp_loss: vital_output(value, "attacker_hp_loss"),
            stun: value.field("stun").and_then(|v| v.as_real()).unwrap_or(0.0),
            defence_wear_amount: value
                .field("defence_wear_amount")
                .and_then(|value| value.as_int())
                .and_then(|amount| u32::try_from(amount).ok()),
        }
    }
}

pub(super) fn rule(ctx: &Zone, call: M6Call<'_>) -> Option<Value> {
    ctx.call_rule(call)
        .inspect_err(|error| warn!(%error, "zone combat rule failed"))
        .ok()
        .flatten()
}

pub(in crate::zone) fn view(ctx: &Zone, id: EntityId) -> Option<EntityView> {
    ctx.entity_view(id)
        .inspect_err(|error| warn!(entity = id, %error, "combat entity view failed"))
        .ok()
        .flatten()
}

pub(in crate::zone) fn immune(ctx: &Zone, target: &EntityRef<'_>) -> bool {
    immunity_reason(ctx, target).is_some()
}

fn immunity_reason(ctx: &Zone, target: &EntityRef<'_>) -> Option<&'static str> {
    let id = match target {
        EntityRef::Player(player) => player.spawn.id,
        EntityRef::Npc(npc) => npc.id,
    };
    if ctx.skill_active(id, StatusState::Invulnerable) {
        return Some("target_invulnerable_status");
    }
    match target {
        EntityRef::Player(player) if player.spawn.state & PROTECTED != 0 => Some("target_protected"),
        EntityRef::Player(player)
            if ctx.simulation.combat.gm_immune && player.gm_level >= GmLevel::GameMaster =>
        {
            Some("target_gm_immune")
        }
        EntityRef::Player(_) => None,
        EntityRef::Npc(npc) => ctx
            .simulation
            .data
            .npc(npc.template)
            .filter(|definition| definition.combat.flags.contains(NpcFlag::Invulnerable))
            .map(|_| "npc_invulnerable"),
    }
}

fn roll_strike(
    rules: &Rules,
    rng: &Rng,
    attacker: &EntityView,
    target: &EntityView,
    action: Action,
) -> Option<(HitGrade, Damage)> {
    let call = |input| {
        rules
            .call(input, rng)
            .inspect_err(|error| warn!(%error, "zone combat rule failed"))
            .ok()
            .flatten()
    };
    let grade = HitGrade::from_value(&call(M6Call::HitChance {
        attacker,
        target,
        kind: action.kind,
        action: action.number,
    })?)?;
    let output = call(M6Call::Damage {
        attacker,
        target,
        kind: action.kind,
        grade,
        action: action.number,
    })?;
    Some((grade, Damage::from_value(&output)))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum BasicStrikeResult {
    Refused,
    Miss,
    NoDamage,
    Damaged,
}

/// Resolve a basic player strike against a stationary NPC snapshot, without applying side effects.
pub(crate) fn probe_basic_strike(
    rules: &Rules,
    rng: &Rng,
    attacker: &EntityView,
    target: &EntityView,
    definition: crate::data::NpcDefinition<'_>,
) -> BasicStrikeResult {
    use BasicStrikeResult::*;
    if !npc_strike_allowed(rules, attacker, target) {
        return Refused;
    }
    let Some((grade, damage)) = roll_strike(rules, rng, attacker, target, super::fight::STRIKE) else {
        return Miss;
    };
    if damage.hp > 0 && !definition.combat.flags.contains(NpcFlag::Invulnerable) {
        Damaged
    } else if grade == HitGrade::Miss {
        Miss
    } else {
        NoDamage
    }
}

/// WLD-081. The player swing clock and NPC action timers share this strike path.
pub(super) async fn resolve_strike(attacker: EntityId, target: EntityId, action: Action, ctx: &mut Zone) {
    strike(attacker, target, action, None, ctx).await;
}

/// REF-020A (Q-2352, replay `remote_attack` at the character): a basic strike that always lands as a hit taking
/// exactly `hp`, whatever the hit chance, damage and result rules, the strike's reach and interval, or GM-002's
/// weaken and immunity would give. Everything else, from the target's vitals and statuses to the broadcast
/// `AttackResult`, follows as for any resolved strike.
#[cfg(feature = "test-hooks")]
pub(super) async fn resolve_fixed_strike(attacker: EntityId, target: EntityId, hp: u32, ctx: &mut Zone) {
    strike(attacker, target, super::fight::STRIKE, Some(hp), ctx).await;
}

/// [`resolve_strike`], or with `fixed` [`resolve_fixed_strike`]'s blow of that many hit points.
async fn strike(attacker: EntityId, target: EntityId, action: Action, fixed: Option<u32>, ctx: &mut Zone) {
    let zone = ctx.map.server.id;
    let log_refusal = |reason: &str| {
        debug!(zone, %attacker, %target, kind = ?action.kind, action = action.number, reason, "strike refused");
    };
    let (Some(source), Some(victim)) = (ctx.entity_ref(attacker), ctx.entity_ref(target)) else {
        log_refusal("entity_missing");
        return;
    };
    let eligible = strike_eligibility(ctx, attacker, target).and_then(|()| {
        if ctx.skill_active(attacker, StatusState::Stunned) {
            return Err("stunned");
        }
        if ctx.skill_active(attacker, StatusState::Disarmed) {
            return Err("disarmed");
        }
        if matches!(&source, EntityRef::Player(p) if p.frozen) {
            return Err("attacker_frozen");
        }
        if matches!(&source, EntityRef::Player(p) if p.spawn.state & PROTECTED != 0) {
            return Err("protected");
        }
        if matches!(&victim, EntityRef::Player(p) if p.frozen) {
            return Err("target_frozen");
        }
        if matches!(action.kind, StrikeKind::Strike) && fixed.is_none() {
            check_basic_strike(ctx, attacker, target)?;
        }
        Ok(())
    });
    if let Err(reason) = eligible {
        log_refusal(reason);
        return;
    }
    let (Some(attacker_view), Some(target_view)) = (view(ctx, attacker), view(ctx, target)) else {
        log_refusal("rule_entity_view_unavailable");
        return;
    };

    let grade = if fixed.is_some() {
        Some(HitGrade::Normal)
    } else {
        rule(
            ctx,
            M6Call::HitChance {
                attacker: &attacker_view,
                target: &target_view,
                kind: action.kind,
                action: action.number,
            },
        )
        .as_ref()
        .and_then(HitGrade::from_value)
    };
    let Some(grade) = grade else {
        log_refusal("hit_chance_unavailable");
        return;
    };
    let mut damage = if let Some(hp) = fixed {
        Damage {
            hp,
            ..Damage::default()
        }
    } else {
        let Some(output) = rule(
            ctx,
            M6Call::Damage {
                attacker: &attacker_view,
                target: &target_view,
                kind: action.kind,
                grade,
                action: action.number,
            },
        ) else {
            log_refusal("damage_unavailable");
            return;
        };
        let mut damage = Damage::from_value(&output);
        // GM-002 `weaken` (Q-1791): an NPC's strike deals its damage percent of the formula's hp,
        // at least 1 when the formula gave any; before `damage_floor`.
        damage.hp = ctx.weakened(Some(attacker), damage.hp);
        damage
    };
    let immunity = if fixed.is_some() {
        None
    } else {
        immunity_reason(ctx, &victim)
    };
    if immunity.is_some() {
        damage.hp = 0;
        damage.mp = 0;
        damage.stun = 0.0;
    }

    let player_striker = matches!(source, EntityRef::Player(_));
    let player = match source {
        EntityRef::Player(player) => Some(player.character.id),
        EntityRef::Npc(npc) => npc
            .owner
            .and_then(|owner| ctx.residents.get(&owner))
            .map(|player| player.character.id),
    };
    let mut target_vitals = victim.vitals();
    let mut attacker_vitals = source.vitals();
    let lost = damage.hp.min(target_vitals.hp);
    let result = (!matches!(action.kind, StrikeKind::Skill)).then(|| {
        if fixed.is_some() {
            return AttackOutcome::Hit;
        }
        let result = rule(
            ctx,
            M6Call::AttackResult {
                attacker: &attacker_view,
                target: &target_view,
                kind: action.kind,
                action: action.number,
                grade,
                hp_lost: lost,
            },
        );
        match result.as_ref().and_then(Value::as_str) {
            Some("miss") => AttackOutcome::Miss,
            Some("hit") => AttackOutcome::Hit,
            Some("critical") => AttackOutcome::Critical,
            Some("block") => AttackOutcome::Block,
            _ => match grade {
                HitGrade::Miss => AttackOutcome::Miss,
                HitGrade::Critical => AttackOutcome::Critical,
                HitGrade::Normal | HitGrade::Success => AttackOutcome::Hit,
            },
        }
    });
    let reason = immunity.unwrap_or(if lost > 0 {
        "damage_applied"
    } else if grade == HitGrade::Miss {
        "miss"
    } else {
        "zero_hp_damage"
    });
    debug!(zone, %attacker, %target, kind = ?action.kind, action = action.number, ?grade, hp_lost = lost, reason, "strike resolved");
    ctx.record_last_striker(target, player, lost);
    let target_hp_before = target_vitals.hp;
    // GM-002 (Q-1779): an immortal character keeps 1 hp; the strike still shows its whole loss.
    target_vitals.hp = ctx.damage_floor(target, target_vitals.hp - lost);
    target_vitals.mp = target_vitals.mp.saturating_sub(damage.mp);
    attacker_vitals.gain(damage.attacker_hp, damage.attacker_mp);
    attacker_vitals.hp = ctx.damage_floor(
        attacker,
        attacker_vitals.hp.saturating_sub(damage.attacker_hp_loss),
    );

    let target_update = set_vitals(ctx, target, target_vitals, Some(attacker));
    let attacker_update = set_vitals(ctx, attacker, attacker_vitals, Some(attacker));
    ctx.end_statuses(attacker, StatusEnd::Attack);
    // SKS-059 `struck` (Q-1607): a player's strike that passed WLD-083 ends the target's
    // `struck` statuses whatever its grade; a monster's strike does not.
    if player_striker {
        ctx.end_statuses(target, StatusEnd::Struck);
    }
    if lost > 0 {
        ctx.end_statuses(target, StatusEnd::Damage);
    }
    if damage.attacker_hp_loss > 0 {
        ctx.end_statuses(attacker, StatusEnd::Damage);
    }
    // WLD-081 step 6 (Q-1609): every resolved strike stands a sitting player, a `miss` too
    // unless `combat.stand_on_miss` is false.
    let stands = ctx.simulation.combat.stand_on_miss || !matches!(grade, HitGrade::Miss);
    let stood = if stands && let Some(player) = ctx.residents.get_mut(&target) {
        let sitting = player.spawn.state & SITTING != 0;
        player.spawn.state &= !SITTING;
        sitting
    } else {
        false
    };
    record_combat(ctx, attacker, false);
    record_combat(ctx, target, true);
    if damage.stun > 0.0 {
        if target_vitals.hp != 0 && ctx.npcs.entities.contains_key(&target) {
            behaviour::faint(target, damage.stun, ctx);
        } else if target_vitals.hp != 0 {
            ctx.apply_rule_stun(
                target,
                EffectSource {
                    entity: Some(attacker),
                    character: player,
                    view: Some(attacker_view),
                },
                None,
                damage.stun,
            );
        }
    }
    use crate::zone::inventory::WearEvent;
    if player.is_some()
        && matches!(action.kind, StrikeKind::Strike | StrikeKind::Ranged)
        && !matches!(grade, HitGrade::Miss)
    {
        ctx.wear_items(attacker, WearEvent::Attack, lost);
    }
    // SKS-035 `hit` (Q-1605): under `strikes_and_flagged` every resolved strike rolls, a miss too.
    if target_vitals.hp > 0 && (lost > 0 || ctx.simulation.skills.interrupt_on_strikes) {
        ctx.cast_hit(target, attacker);
    }
    if lost > 0 {
        ctx.wear_items(
            target,
            WearEvent::Defence,
            damage.defence_wear_amount.unwrap_or(lost),
        );
    }
    ctx.flush_familiar_wear().await;
    let (kind, cause) = match action.kind {
        StrikeKind::Strike => (Some(AttackKind::Strike), KillCause::Strike),
        StrikeKind::Ranged => (Some(AttackKind::Ranged), KillCause::Strike),
        StrikeKind::Special => (Some(AttackKind::Special), KillCause::Strike),
        // Skill callers report damage through SkillEffect (specs/32).
        StrikeKind::Skill => (None, KillCause::Skill { skill: action.number }),
    };
    if let (Some(kind), Some(result)) = (kind, result) {
        broadcast_attack(
            ctx,
            AttackResult {
                attacker,
                target,
                result,
                damage: lost,
                target_hp_pct: ctx
                    .entity_ref(target)
                    .map_or(0, |entity| entity.vitals().hp_percent()),
                kind: Some(kind),
            },
        );
        push_target_hp(ctx, attacker, target, target_vitals, target_hp_before);
    }
    if (target_update || stood) && target_vitals.hp != 0 {
        publish_vitals(ctx, target);
    }
    if attacker_update && attacker_vitals.hp != 0 {
        publish_vitals(ctx, attacker);
    }

    if let Some(npc) = ctx.npcs.entities.get_mut(&target) {
        ctx.simulation
            .combat
            .record_npc_damage(npc, player, damage.hp, lost);
        if ctx.companion_owner(target).is_none() {
            reactions::on_struck(target, attacker, lost, ctx);
        }
    }
    ctx.react_companions(attacker, target);
    if target_vitals.hp == 0 {
        death::kill(target, Some(attacker), cause, ctx).await;
    }
    if attacker_vitals.hp == 0 {
        death::kill(attacker, None, KillCause::Other, ctx).await;
    }
}

pub(in crate::zone) fn push_target_hp(
    ctx: &Zone,
    source: EntityId,
    target: EntityId,
    after: crate::zone::entity::Vitals,
    before_hp: u32,
) {
    if ctx.simulation.combat.target_hp_push
        && let Some(player) = ctx.residents.get(&source).filter(|player| !player.frozen)
    {
        player
            .output
            .send_target_hp(target, after.hp, after.hp_max, before_hp);
    }
}

fn broadcast_attack(ctx: &Zone, attack: AttackResult) {
    let attacker = attack.attacker;
    let target = attack.target;
    let mut viewers = ctx.neighbours(attacker);
    viewers.extend(ctx.neighbours(target));
    viewers.extend([attacker, target]);
    let message = ServerMessage::AttackResult(attack);
    for id in viewers {
        if !ctx.hidden_from(id, attacker)
            && !ctx.hidden_from(id, target)
            && let Some(player) = ctx.residents.get(&id).filter(|r| !r.frozen)
            && ctx
                .entity_ref(attacker)
                .is_some_and(|e| e.visible_to(player.gm_level))
            && ctx
                .entity_ref(target)
                .is_some_and(|e| e.visible_to(player.gm_level))
        {
            player.output.send(Role::World, message.clone());
        }
    }
}

fn record_combat(ctx: &mut Zone, entity: EntityId, struck: bool) {
    if let Some(player) = ctx.residents.get_mut(&entity) {
        player.targeting.last_combat = Some(ctx.tick);
        let active = ctx.regen.combat_window != 0 && player.alive();
        player.combat.send_if_modified(|state| {
            let changed = std::mem::replace(&mut state.active, active) != active;
            if struck {
                state.hit_sequence = state.hit_sequence.wrapping_add(1);
            }
            changed || struck
        });
    } else if let Some(npc) = ctx.npcs.entities.get_mut(&entity) {
        npc.last_combat = Some(ctx.tick);
    }
}

fn recent(now: u64, window: u64, last: Option<u64>) -> bool {
    last.is_some_and(|last| now.saturating_sub(last) < window)
}

/// WLD-098 (Q-2252): with `regen.check = client`, a player's cast with a cast time counts as a
/// client message again when it fires, after its cost is taken, standing for the message a
/// client sends then. The zone counts it straight away: the fire runs in the tick's casts,
/// before this tick's [`tick_regen`], so the first check after the fire is this tick's, as the
/// first check after a real message queued behind its command is the next tick's (Q-2171), and a
/// recovery it brings follows the cost. The interval still applies.
pub(in crate::zone) fn count_cast_fire(ctx: &Zone, caster: EntityId) {
    if ctx.regen.client.is_some()
        && let Some(player) = ctx.residents.get(&caster)
    {
        player.session.client_message();
    }
}

fn tick_regen(ctx: &mut Zone) {
    let tick = ctx.tick;
    // WLD-098 (Q-2008): with `regen.check = client` each player has their own clock, checked every tick.
    let client_due: BTreeSet<EntityId> = match ctx.regen.client {
        Some(settings) => ctx
            .residents
            .iter_mut()
            .filter_map(|(&id, player)| {
                let messages = player.session.client_messages();
                player.regen_clock.due(tick, messages, settings).then_some(id)
            })
            .collect(),
        None => BTreeSet::new(),
    };
    let players = ctx.regen.client.is_none() && ctx.regen.players.due(tick);
    let npcs = ctx.regen.npcs.due(tick);
    if !players && !npcs && client_due.is_empty() {
        return;
    }
    let pause_protected = ctx.simulation.combat.pause_protected;
    let mut due = BTreeSet::new();
    due.extend(ctx.residents.iter().filter_map(|(&id, player)| {
        ((players || client_due.contains(&id))
            && !player.frozen
            && player.alive()
            && (!pause_protected || player.spawn.state & PROTECTED == 0))
            .then_some((id, player.targeting.last_combat))
    }));
    if npcs {
        due.extend(ctx.npcs.entities.values().filter_map(|npc| {
            (npc.alive() && (npc.vitals.hp < npc.vitals.hp_max || npc.vitals.mp < npc.vitals.mp_max))
                .then_some((npc.id, npc.last_combat))
        }));
    }
    for (id, last) in due {
        let (Some(source), Some(entity)) = (ctx.entity_ref(id), view(ctx, id)) else {
            continue;
        };
        let mut vitals = source.vitals();
        let in_combat = recent(ctx.tick, ctx.regen.combat_window, last);
        if let Some(output) = rule(
            ctx,
            M6Call::Regen {
                entity: &entity,
                in_combat,
            },
        ) {
            vitals.gain(vital_output(&output, "hp"), vital_output(&output, "mp"));
            if set_vitals(ctx, id, vitals, None) {
                publish_vitals(ctx, id);
            }
        }
    }
}

// Player vitals have a persisted snapshot and a wire view. NPCs own only their local vitals.
fn set_vitals(
    ctx: &mut Zone,
    id: EntityId,
    vitals: crate::zone::entity::Vitals,
    source: Option<EntityId>,
) -> bool {
    let hp_pct = vitals.hp_percent();
    if let Some(player) = ctx.residents.get_mut(&id) {
        let old_pct = player.spawn.hp_pct;
        let state = &mut player.character.state;
        let hp_changed = state.hp != vitals.hp;
        if hp_changed || state.mp != vitals.mp {
            state.hp = vitals.hp;
            state.mp = vitals.mp;
            player.spawn.hp_pct = hp_pct;
            if vitals.hp != 0 {
                if hp_changed {
                    player.rederive(&ctx.simulation.stats, &ctx.rules);
                }
                player.refresh_inventory_capacity(&ctx.simulation.inventory, &ctx.rules);
            }
            player.publish_snapshot();
            player.send_vitals(source.filter(|_| hp_changed));
        }
        return player.spawn.hp_pct != old_pct;
    }
    if let Some(npc) = ctx.npcs.entities.get_mut(&id) {
        let changed = npc.vitals.hp_percent() != hp_pct;
        npc.vitals = vitals;
        return changed;
    }
    false
}

pub(in crate::zone) fn apply_skill_vitals(
    ctx: &mut Zone,
    target: EntityId,
    vitals: crate::zone::entity::Vitals,
    source: Option<EntityId>,
) {
    let hp_lost = ctx
        .entity_ref(target)
        .is_some_and(|entity| entity.vitals().hp > vitals.hp);
    if set_vitals(ctx, target, vitals, source) && vitals.hp != 0 {
        publish_vitals(ctx, target);
    }
    if hp_lost {
        ctx.end_statuses(target, StatusEnd::Damage);
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the hit's target, source, loss and its skill's two flags are independent inputs"
)]
pub(in crate::zone) fn finish_skill_hit(
    ctx: &mut Zone,
    target: EntityId,
    source: Option<EntityId>,
    source_character: Option<CharId>,
    lost: u32,
    damage: Damage,
    weapon_strike: bool,
    interrupts_casts: bool,
) {
    if let Some(source) = source {
        ctx.react_companions(source, target);
        record_combat(ctx, source, false);
        // SKS-035 `hit` (Q-1605): under `strikes_and_flagged` only `interrupts_casts` skills roll,
        // whatever the hp lost; otherwise any hp loss does.
        let rolls = if ctx.simulation.skills.interrupt_on_strikes {
            interrupts_casts
        } else {
            lost > 0
        };
        if rolls && ctx.entity_ref(target).is_some_and(|entity| entity.alive()) {
            ctx.cast_hit(target, source);
        }
    }
    record_combat(ctx, target, true);
    if lost > 0 && weapon_strike {
        ctx.wear_items(
            target,
            crate::zone::inventory::WearEvent::Defence,
            damage.defence_wear_amount.unwrap_or(lost),
        );
    }
    if let Some(npc) = ctx.npcs.entities.get_mut(&target) {
        ctx.simulation
            .combat
            .record_npc_damage(npc, source_character, damage.hp, lost);
        if npc.vitals.hp != 0 {
            if damage.stun > 0.0 {
                behaviour::faint(target, damage.stun, ctx);
            }
            if let Some(source) = source
                && ctx.companion_owner(target).is_none()
            {
                reactions::on_struck(target, source, lost, ctx);
            }
        }
    }
}

/// Q-2054: a replay placement's starting HP, published as a regen would.
#[cfg(feature = "test-hooks")]
pub(in crate::zone) fn set_npc_vitals(ctx: &mut Zone, id: EntityId, vitals: crate::zone::entity::Vitals) {
    if set_vitals(ctx, id, vitals, None) {
        publish_vitals(ctx, id);
    }
}

fn publish_vitals(ctx: &Zone, id: EntityId) {
    if let Some(entity) = ctx.entity_ref(id) {
        ctx.publish_state_at(id, entity.position());
    }
}

#[cfg(test)]
mod regen_clock_tests {
    use super::{ClientRegen, PlayerRegen};

    /// WLD-098 (Q-2008): a zone change keeps the clock: a player who entered the game at tick 50
    /// of one zone and moved at its tick 120 to a zone at tick 7 has its next modelled alive
    /// message 100 ticks after entering, and its last tick still counts.
    #[test]
    fn wld_098_q_2008_a_zone_change_keeps_the_regen_clock() {
        let settings = ClientRegen {
            interval: 30,
            alive: 100,
        };
        let mut clock = PlayerRegen::arrive(None, 50, 4);
        assert!(
            !clock.due(79, 5, settings),
            "29 ticks after entering is not more than 30"
        );
        assert!(clock.due(81, 6, settings));
        let mut moved = PlayerRegen::arrive(Some(clock.depart(120)), 7, 6);
        // Tick 7 here is tick 120 there; entering was tick -63, the last tick -32.
        assert!(!moved.due(8, 6, settings), "no message");
        assert!(!moved.due(36, 6, settings), "the alive message is not yet due");
        assert!(
            moved.due(37, 6, settings),
            "the alive message at 100 ticks after entering"
        );
        assert!(
            !moved.due(60, 7, settings),
            "a message 23 ticks after the last tick"
        );
        assert!(moved.due(68, 8, settings), "a message 31 ticks after it");
    }

    /// WLD-098 (Q-2008): a carried clock keeps the age of the last regeneration tick, so a message
    /// soon after a zone change is no tick yet; and a message exactly `regen.interval` after the last
    /// tick is not more than it.
    #[test]
    fn wld_098_q_2008_a_carried_clock_keeps_the_last_tick_age_and_the_interval_excludes_its_end() {
        let settings = ClientRegen {
            interval: 30,
            alive: 1_000,
        };
        let mut clock = PlayerRegen::arrive(None, 0, 0);
        assert!(clock.due(31, 1, settings), "a message 31 ticks after entering");
        // Left at tick 40, 9 ticks after the last tick; arrived at tick 5 here, so the last tick is -4.
        let mut moved = PlayerRegen::arrive(Some(clock.depart(40)), 5, 1);
        assert!(
            !moved.due(20, 2, settings),
            "a message 24 ticks after the last tick"
        );
        assert!(!moved.due(26, 3, settings), "a message exactly 30 ticks after it");
        assert!(moved.due(27, 4, settings), "a message 31 ticks after it");
    }
}

#[cfg(test)]
mod shot_chain_tests {
    use std::time::Duration;

    use tokio::time::Instant;

    use super::{Automatic, Beat, Moment, Swung, Targeting};

    fn beat(tick: u64, millis: u64) -> Beat {
        Beat {
            tick,
            offset: Duration::from_millis(millis),
        }
    }

    /// Whether the next swing of `interval` seconds is still to come on `tick`'s boundary.
    fn waiting(targeting: &Targeting, tick: u64, interval: f64) -> bool {
        targeting
            .next_due(interval, 20)
            .is_some_and(|due| beat(tick, 0) < due)
    }

    /// A swing of `interval` seconds on `tick`'s boundary, the first tick at or after its due
    /// moment.
    fn on_tick(targeting: &mut Targeting, tick: u64, interval: f64) {
        let due = targeting.next_due(interval, 20);
        targeting.swung(beat(tick, 0), due, interval, Swung::Strike, 20);
    }

    /// SKS-039 (Q-2435, Q-2463, Q-2553): a chain at 0.5 s from tick 100 (17 ms in) falls due on
    /// 111 and 121; after its second cast (on 111, counted from its due moment 17 ms after 110) a
    /// weapon of 1.5 s is due 1.5 s after that moment, on 141, not on the old chain's 121, and a
    /// cast there starts a new chain. One of 0.5 s worn during a 1.5 s chain falls due 0.5 s after
    /// the chain's first moment, on 111 rather than 131, and at once when that has passed. A basic
    /// strike since the chain makes its own moment count instead.
    #[test]
    fn sks_039_q_2463_a_weapon_change_counts_the_worn_interval_from_the_last_cast() {
        let mut chain = Targeting::default();
        chain.swung(beat(100, 17), None, 0.5, Swung::Strike, 20);
        assert!(waiting(&chain, 110, 0.5) && !waiting(&chain, 111, 0.5));
        on_tick(&mut chain, 111, 0.5);
        assert!(waiting(&chain, 120, 0.5) && !waiting(&chain, 121, 0.5));
        assert!(waiting(&chain, 140, 1.5) && !waiting(&chain, 141, 1.5));
        on_tick(&mut chain, 141, 1.5);
        assert!(waiting(&chain, 170, 1.5) && !waiting(&chain, 171, 1.5));

        let mut slow = Targeting::default();
        slow.swung(beat(100, 17), None, 1.5, Swung::Strike, 20);
        assert!(waiting(&slow, 110, 0.5) && !waiting(&slow, 111, 0.5));
        assert!(!waiting(&slow, 125, 0.5), "at once once it has passed");

        // A basic strike of 0.25 s on 130's boundary.
        slow.swung(beat(130, 0), None, 0.25, Swung::Strike, 20);
        assert!(waiting(&slow, 139, 0.5) && !waiting(&slow, 140, 0.5));
    }

    /// WLD-080, SKS-039 (Q-2553): swings taken on the first tick at or after they are due count
    /// from their due moments, so the rounding of one never adds to the next: from a first swing
    /// 17 ms after boundary 100, the k-th of 0.33 s is due 0.017 + 0.33 × k s after it, a hundred
    /// swings on. Counted from the ticks they ran in, each would add up to a tick.
    #[test]
    fn wld_080_sks_039_q_2553_a_chain_counts_from_its_due_moments() {
        let mut chain = Targeting::default();
        chain.swung(beat(100, 17), None, 0.33, Swung::Strike, 20);
        for k in 1..=100_u32 {
            let due = chain.next_due(0.33, 20).unwrap();
            assert_eq!(due, Beat::after(100, 0.017 + 0.33 * f64::from(k), 20), "{k}");
            on_tick(&mut chain, due.boundary(), 0.33);
        }
        // Taken late (a pause), a swing counts from its own moment and starts a new chain.
        let due = chain.next_due(0.33, 20).unwrap();
        chain.swung(beat(due.boundary() + 3, 0), Some(due), 0.33, Swung::Strike, 20);
        assert_eq!(
            chain.next_due(0.33, 20),
            Some(Beat::after(due.boundary() + 3, 0.33, 20))
        );
    }

    /// SKS-039 (Q-2543, Q-2553): behind a shot that played its action the next one counts the
    /// interval held to that action (1.5 s); behind one that did not (refused, or cancelled
    /// before its fire) the plain interval (1 s), from its start.
    #[test]
    fn sks_039_q_2553_the_action_floor_holds_only_behind_a_shot_that_played() {
        let automatic = Automatic {
            skill: 34,
            interval: 1.5,
            plain: 1.0,
            action: 1.5,
        };
        let mut chain = Targeting::default();
        assert_eq!(chain.shot_interval(automatic), 1.5);
        chain.swung(beat(100, 17), None, 1.5, Swung::Shot, 20);
        assert_eq!(chain.shot_interval(automatic), 1.0);
        assert!(waiting(&chain, 120, 1.0) && !waiting(&chain, 121, 1.0));
        if let Some(shot) = chain.chain.as_mut() {
            shot.played = true;
        }
        assert_eq!(chain.shot_interval(automatic), 1.5);
        assert!(waiting(&chain, 130, 1.5) && !waiting(&chain, 131, 1.5));
    }

    /// SKS-039 (Q-2565): a shot of 1 s (its action 0.8 s) started 17 ms into tick 100. A skill sent
    /// while it casts, in its action after the fire (to 116, 17 ms in) or in the interval behind
    /// it (to 120, 17 ms in) finds it, and one sent later, or behind no shot, or with auto-attack
    /// off, does not. The held skill starts one interval of its own after the shot's start (1.5 s:
    /// on 130, 17 ms in), never before the shot's action has ended while it casts or once it fired
    /// (0.5 s gives 116, not 110), and behind a shot that did not play after its own interval
    /// alone. Once it started, the next shot follows after the plain interval, and nothing is held
    /// behind it, as it is no shot.
    #[test]
    fn sks_039_q_2565_a_skill_waits_behind_a_shot_for_its_own_interval() {
        let automatic = Automatic {
            skill: 34,
            interval: 1.0,
            plain: 1.0,
            action: 0.8,
        };
        let mut shot = Targeting {
            attacking: true,
            ..Targeting::default()
        };
        assert!(
            !shot.behind_shot(beat(100, 0), false, automatic, 20),
            "no shot yet"
        );
        shot.swung(beat(100, 17), None, 1.0, Swung::Shot, 20);
        assert!(shot.behind_shot(beat(105, 17), true, automatic, 20), "the draw");
        assert_eq!(shot.held_due(1.5, automatic, true, 20), Some(beat(130, 17)));
        assert_eq!(shot.held_due(0.5, automatic, true, 20), Some(beat(116, 17)));
        assert_eq!(
            shot.held_due(0.5, automatic, false, 20),
            Some(beat(110, 17)),
            "refused"
        );
        if let Some(chain) = shot.chain.as_mut() {
            chain.played = true;
        }
        assert_eq!(
            shot.held_due(0.5, automatic, false, 20),
            Some(beat(116, 17)),
            "fired"
        );
        assert!(shot.behind_shot(beat(116, 0), false, automatic, 20), "the action");
        assert!(shot.behind_shot(beat(120, 0), false, automatic, 20), "the gap");
        assert!(
            !shot.behind_shot(beat(120, 17), false, automatic, 20),
            "the next is due"
        );

        let mut off = Targeting::default();
        off.swung(beat(100, 17), None, 1.0, Swung::Shot, 20);
        assert!(
            !off.behind_shot(beat(105, 17), true, automatic, 20),
            "auto-attack off"
        );
        let mut strike = Targeting {
            attacking: true,
            ..Targeting::default()
        };
        strike.swung(beat(100, 17), None, 1.0, Swung::Strike, 20);
        assert!(
            !strike.behind_shot(beat(105, 17), false, automatic, 20),
            "behind a strike"
        );

        shot.swung(beat(130, 20), Some(beat(130, 17)), 1.5, Swung::Held, 20);
        assert_eq!(shot.shot_interval(automatic), 1.0);
        assert_eq!(shot.next_due(1.0, 20), Some(beat(150, 17)));
        assert!(!shot.behind_shot(beat(131, 0), false, automatic, 20));
        assert_eq!(shot.held_due(1.5, automatic, false, 20), None);
    }

    /// WLD-080, SKS-039 (Q-2435, Q-2553): a moment just over a tick boundary counts as on it, and
    /// one between boundaries keeps its offset.
    #[test]
    fn wld_080_q_2553_moments_between_ticks_and_on_boundaries() {
        assert_eq!(Beat::after(10, 0.5, 20), beat(20, 0));
        assert_eq!(Beat::after(10, 0.5 + 9e-6, 20), beat(20, 0));
        assert_eq!(Beat::after(10, 0.517, 20), beat(20, 17));
        assert_eq!(Beat::after(10, 0.517, 20).boundary(), 21);
        assert_eq!(beat(20, 0).boundary(), 20);
        assert_eq!(Beat::at(3, Duration::from_millis(117), 20), beat(5, 17));
        assert_eq!(Beat::after(7, 0.0, 20), beat(7, 0));
        assert!(beat(20, 17) < beat(21, 0) && beat(20, 0) < beat(20, 17));
    }

    /// SKS-039 (Q-2565): behind the third shot of a 0.5 s chain from 17 ms into tick 100 (due 17 ms
    /// after 110 and 120), a held skill of 1.5 s starts one such interval after that third shot's
    /// start, 17 ms after boundary 150: the last shot's moment is the first + 2 × 0.5 s.
    #[test]
    fn sks_039_q_2565_a_held_skill_counts_from_the_last_shot_of_a_chain() {
        let automatic = Automatic {
            skill: 34,
            interval: 0.5,
            plain: 0.5,
            action: 0.4,
        };
        let mut shots = Targeting {
            attacking: true,
            ..Targeting::default()
        };
        shots.swung(beat(100, 17), None, 0.5, Swung::Shot, 20);
        for (tick, due) in [(111, beat(110, 17)), (121, beat(120, 17))] {
            assert_eq!(shots.next_due(0.5, 20), Some(due));
            shots.swung(beat(tick, 0), Some(due), 0.5, Swung::Shot, 20);
        }
        assert_eq!(shots.held_due(1.5, automatic, false, 20), Some(beat(150, 17)));
    }

    /// SKS-039 (Q-2565): with no floor to the interval (0.5 s) a shot's action (0.8 s) can outlast
    /// it: a skill sent after the next shot fell due but within the fired shot's action finds the
    /// shot, up to the action's end (17 ms after 116); one behind a shot that has not played does
    /// not.
    #[test]
    fn sks_039_q_2565_a_skill_sent_in_a_fired_shot_s_action_finds_it() {
        let automatic = Automatic {
            skill: 34,
            interval: 0.5,
            plain: 0.5,
            action: 0.8,
        };
        let mut shot = Targeting {
            attacking: true,
            ..Targeting::default()
        };
        shot.swung(beat(100, 17), None, 0.5, Swung::Shot, 20);
        assert!(
            !shot.behind_shot(beat(112, 0), false, automatic, 20),
            "not played"
        );
        if let Some(chain) = shot.chain.as_mut() {
            chain.played = true;
        }
        assert_eq!(shot.next_due(0.5, 20), Some(beat(110, 17)));
        assert!(shot.behind_shot(beat(112, 0), false, automatic, 20), "the action");
        assert!(
            shot.behind_shot(beat(116, 16), false, automatic, 20),
            "its last moment"
        );
        assert!(!shot.behind_shot(beat(116, 17), false, automatic, 20), "its end");
    }

    /// SKS-039 (Q-2543, Q-2553): a swing that goes on with a chain is what it is itself: a shot
    /// that has not played (not yet fired) after a basic strike of the same chain is followed after
    /// the plain interval (1 s), not the one held to its action (1.5 s), and a skill sent behind it
    /// finds a shot.
    #[test]
    fn sks_039_q_2553_a_shot_going_on_with_a_strike_chain_has_not_played() {
        let automatic = Automatic {
            skill: 34,
            interval: 1.5,
            plain: 1.0,
            action: 1.5,
        };
        let mut chain = Targeting {
            attacking: true,
            ..Targeting::default()
        };
        chain.swung(beat(100, 17), None, 1.0, Swung::Strike, 20);
        assert_eq!(chain.shot_interval(automatic), 1.5, "behind a strike");
        let due = chain.next_due(1.0, 20);
        assert_eq!(due, Some(beat(120, 17)));
        chain.swung(beat(121, 0), due, 1.0, Swung::Shot, 20);
        assert_eq!(chain.shot_interval(automatic), 1.0, "behind a shot not played");
        assert_eq!(chain.next_due(1.0, 20), Some(beat(140, 17)), "the same chain");
        assert_eq!(chain.held_due(0.5, automatic, false, 20), Some(beat(130, 17)));
    }

    /// SKS-039 (Q-2640): a shot that fell due while the last one was still casting counts from its
    /// own start, right after that fire, though taken before the boundary after its due moment: in
    /// a 0.5 s chain from 17 ms into tick 100 the next is due 17 ms after 110; started 40 ms after
    /// it, the one after is due 40 ms after 120. That one, taken on time, counts from its due
    /// moment again.
    #[test]
    fn sks_039_q_2640_a_shot_due_in_the_last_cast_counts_from_its_start() {
        let mut shots = Targeting::default();
        shots.swung(beat(100, 17), None, 0.5, Swung::Shot, 20);
        if let Some(chain) = shots.chain.as_mut() {
            chain.due_in_cast = true;
        }
        let due = shots.next_due(0.5, 20);
        assert_eq!(due, Some(beat(110, 17)));
        shots.swung(beat(110, 40), due, 0.5, Swung::Shot, 20);
        let due = shots.next_due(0.5, 20);
        assert_eq!(due, Some(beat(120, 40)));
        shots.swung(beat(120, 45), due, 0.5, Swung::Shot, 20);
        assert_eq!(shots.next_due(0.5, 20), Some(beat(130, 40)));
    }

    /// WLD-080, SKS-039 (Q-2435, Q-2553): the slack that puts a moment on a boundary is 10 µs, or a
    /// millionth of the time when that is more, and a moment that far over is no longer on it: at
    /// 20 Hz 0.50001 s is 10 µs past boundary 20; 20.000015 s is on boundary 400 (within 20 µs)
    /// and 20.000025 s is 25 µs past it. At 30 Hz 0.0335 s is 166.666 µs past boundary 1, its
    /// sub-millisecond part (0.5 ms) not counting as slack.
    #[test]
    fn wld_080_q_2553_a_moment_on_a_boundary_is_within_10_us_or_a_millionth() {
        let past = |tick, nanos| Beat {
            tick,
            offset: Duration::from_nanos(nanos),
        };
        assert_eq!(Beat::after(10, 0.500_01, 20), past(20, 10_000));
        assert_eq!(Beat::after(0, 20.000_015, 20), beat(400, 0));
        assert_eq!(Beat::after(0, 20.000_025, 20), past(400, 25_000));
        assert_eq!(Beat::after(0, 0.0335, 30), past(1, 166_666));
    }

    fn moment(tick: u64, millis: u64) -> Moment {
        Moment {
            at: Instant::now(),
            tick,
            offset: Duration::from_millis(millis),
        }
    }

    /// SKS-039 (Q-2536): a switch-on that ends the own main cast loses the first automatic cast
    /// to it: the chain counts from the `AttackStart` (17 ms into tick 100), so the first one of
    /// 0.5 s falls due on 111, the first boundary at or after one interval later, and the next
    /// on 121. A running chain or a last strike due before that gives way; one due later still
    /// (on 115, or 114 after a strike on 104) is kept.
    #[test]
    fn sks_039_q_2536_a_switch_on_that_ends_a_cast_loses_the_first_shot() {
        let mut fresh = Targeting::default();
        fresh.lose_first_shot(moment(100, 17), 0.5, 20);
        assert!(waiting(&fresh, 110, 0.5) && !waiting(&fresh, 111, 0.5));
        on_tick(&mut fresh, 111, 0.5);
        assert!(waiting(&fresh, 120, 0.5) && !waiting(&fresh, 121, 0.5));

        let mut chain = Targeting::default();
        chain.swung(beat(95, 0), None, 0.5, Swung::Strike, 20);
        chain.lose_first_shot(moment(100, 17), 0.5, 20);
        assert!(waiting(&chain, 110, 0.5) && !waiting(&chain, 111, 0.5));
        let mut swung = Targeting::default();
        swung.swung(beat(98, 0), None, 0.25, Swung::Strike, 20);
        swung.lose_first_shot(moment(100, 17), 0.5, 20);
        assert!(waiting(&swung, 110, 0.5) && !waiting(&swung, 111, 0.5));

        let mut later = Targeting::default();
        later.swung(beat(105, 0), None, 0.5, Swung::Strike, 20);
        later.lose_first_shot(moment(100, 17), 0.5, 20);
        assert!(waiting(&later, 114, 0.5) && !waiting(&later, 115, 0.5));
        let mut later_swing = Targeting::default();
        later_swing.swung(beat(104, 0), None, 0.25, Swung::Strike, 20);
        later_swing.lose_first_shot(moment(100, 17), 0.5, 20);
        assert!(waiting(&later_swing, 113, 0.5) && !waiting(&later_swing, 114, 0.5));
    }

    /// SKS-039 (Q-2536): a running chain whose next cast falls due at the same moment as the lost
    /// one's is kept, with what it was: a shot that was refused stays one, followed after the
    /// plain interval (0.5 s, not the 1.5 s held to an action that played).
    #[test]
    fn sks_039_q_2536_a_chain_due_with_the_lost_shot_is_kept() {
        let automatic = Automatic {
            skill: 34,
            interval: 1.5,
            plain: 0.5,
            action: 1.5,
        };
        let mut refused = Targeting::default();
        refused.swung(beat(100, 17), None, 0.5, Swung::Shot, 20);
        refused.lose_first_shot(moment(100, 17), 0.5, 20);
        assert_eq!(refused.shot_interval(automatic), 0.5);
        assert_eq!(refused.next_due(0.5, 20), Some(beat(110, 17)));
    }

    /// SKS-039, SKC-057 (Q-2536): a `SkillCancel` and an `AttackStart` count as one frame's when
    /// the zone handles them less than one tick period apart, in either order.
    #[test]
    fn sks_039_q_2536_halves_less_than_a_tick_apart_are_one_frame_s() {
        let base = Instant::now();
        let at = |millis| Moment {
            at: base + Duration::from_millis(millis),
            tick: 0,
            offset: Duration::ZERO,
        };
        assert!(at(0).same_frame(at(0), 20));
        assert!(at(0).same_frame(at(49), 20) && at(49).same_frame(at(0), 20));
        assert!(!at(0).same_frame(at(50), 20) && !at(50).same_frame(at(0), 20));
        assert!(at(0).same_frame(at(33), 30) && !at(0).same_frame(at(34), 30));
    }
}
