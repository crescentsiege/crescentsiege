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
    last_swing: Option<u64>,
    /// SKS-039 (Q-2435): where the running chain of automatic casts counts from.
    shot_anchor: Option<ShotAnchor>,
    /// SKS-039 (Q-2436, Q-2446): auto-attack goes off when the shot kept at a lost target lands;
    /// until then it stays on (the selection does not wait, WLD-035).
    end_after_shot: bool,
    /// SKS-039 (Q-2536): the first half of a switch-on that ends the own main cast, waiting for
    /// the other.
    cast_switch: Option<CastSwitch>,
    last_combat: Option<u64>,
    /// Q-1560: rate limit of the `info` line for a due swing that did not happen.
    pause_log: LogGate,
}

/// SKS-039 (Q-2435): the moment the first automatic cast of a chain started (its tick and how far
/// into it, the `AttackStart`'s moment for one started while that message was handled), the
/// interval in force and the casts started since. The next falls due at that moment + `count` ×
/// the interval, on the first tick at or after it, so the rounding of one interval never adds to
/// the next. A cast that starts later than its due tick (a pause, a target out of reach) starts a
/// new chain, and so does a change of the interval: a weapon change counts the worn weapon's
/// interval from the start of the chain's last cast (Q-2463).
#[derive(Clone, Copy, Debug)]
struct ShotAnchor {
    tick: u64,
    offset: Duration,
    interval: f64,
    count: u32,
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

impl ShotAnchor {
    /// The tick on which the next automatic cast of `interval` seconds falls due. With the
    /// chain's own interval: its first moment + `count` × the interval. With another one (a
    /// weapon change, SKS-039, Q-2463): one such interval after the chain's last cast started (the
    /// first one's moment, or a later one's due tick, on which it started), never the rest of the
    /// old interval.
    fn due(&self, interval: f64, hz: u16) -> u64 {
        if interval.to_bits() == self.interval.to_bits() {
            let after = self.offset.as_secs_f64() + f64::from(self.count) * self.interval;
            return self.tick.saturating_add(ticks(after, hz));
        }
        let (tick, offset) = match self.count {
            0 | 1 => (self.tick, self.offset),
            count => (
                Self {
                    count: count - 1,
                    ..*self
                }
                .due(self.interval, hz),
                Duration::ZERO,
            ),
        };
        tick.saturating_add(ticks(offset.as_secs_f64() + interval, hz))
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

    pub(in crate::zone) fn stop(&mut self) {
        self.attacking = false;
        self.paused = None;
    }

    pub(super) fn died(&mut self) {
        self.stop();
        self.last_swing = None;
        self.shot_anchor = None;
        self.end_after_shot = false;
        self.last_combat = None;
    }

    /// SKS-039 (Q-2435, Q-2463): whether the next automatic cast, of `interval` seconds (the worn
    /// weapon's), is still to come on `tick`. Without a chain (none yet, or a basic strike since)
    /// the last swing's interval counts.
    fn shot_waiting(&self, tick: u64, interval: f64, hz: u16) -> bool {
        match self.shot_anchor {
            Some(anchor) => tick < anchor.due(interval, hz),
            None => self
                .last_swing
                .is_some_and(|last| tick.saturating_sub(last) < ticks(interval, hz)),
        }
    }

    /// SKS-039 (Q-2536): the first automatic cast, of `interval` seconds, is lost to the main cast
    /// a switch-on at `at` ends: the chain counts as if it had started then, so the first one
    /// falls due one interval after the `AttackStart`, unless a running interval (a chain, or the
    /// last swing) makes it later still.
    fn lose_first_shot(&mut self, at: Moment, interval: f64, hz: u16) {
        let lost = ShotAnchor {
            tick: at.tick,
            offset: at.offset,
            interval,
            count: 1,
        };
        let running = match self.shot_anchor {
            Some(anchor) => Some(anchor.due(interval, hz)),
            None => self
                .last_swing
                .map(|last| last.saturating_add(ticks(interval, hz))),
        };
        if running.is_none_or(|due| due < lost.due(interval, hz)) {
            self.shot_anchor = Some(lost);
        }
    }

    /// SKS-039 (Q-2435): an automatic cast started on `tick`, `offset` into it: on its due tick
    /// with the same interval it is the chain's next, otherwise the first of a new one.
    fn shot_started(&mut self, tick: u64, offset: Duration, interval: f64, hz: u16) {
        let next = self.shot_anchor.filter(|anchor| {
            anchor.interval.to_bits() == interval.to_bits() && tick == anchor.due(interval, hz)
        });
        self.shot_anchor = Some(match next {
            Some(anchor) => ShotAnchor {
                count: anchor.count.saturating_add(1),
                ..anchor
            },
            None => ShotAnchor {
                tick,
                offset,
                interval,
                count: 1,
            },
        });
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
    // SKS-039 (Q-2435): with no interval and no pause running, the first automatic cast starts
    // while the accepted `AttackStart` is handled, counted from the message's moment as a
    // requested `SkillCast` is; a basic strike still waits for the tick.
    if let Some(target) = started
        && matches!(targeting, Some((_, true)))
        && ctx
            .residents
            .get(&player)
            .is_some_and(|resident| ctx.automatic_skill(resident).is_some())
    {
        automatic_switch_on(ctx, player);
        swing(ctx, player, target).await;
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
    let interval = ctx.automatic_skill(resident).map(|(_, seconds)| seconds);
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
        .map(|(_, seconds)| seconds)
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
    ctx.simulation.wars.hostile_players(
        ctx.world,
        ctx.map.server.id,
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
        swing(ctx, id, target).await;
    }
    tick_regen(ctx);
}

/// One due swing of `id` at `target`: a basic strike, or the cast of a matching `skills.auto_attack`
/// row (WLD-080, SKS-039). The tick runs it for every attacker; an accepted `AttackStart` runs it
/// at once for an automatic cast, which then counts from that message's moment (Q-2435).
async fn swing(ctx: &mut Zone, id: EntityId, target: EntityId) {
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
    let seconds = automatic.map_or(player.rule_stats.attack_interval, |(_, seconds)| seconds);
    let waiting = match automatic {
        // SKS-039 (Q-2435): the chain's first moment + k × the interval.
        Some(_) => player.targeting.shot_waiting(ctx.tick, seconds, ctx.hz),
        None => player
            .targeting
            .last_swing
            .is_some_and(|last| ctx.tick.saturating_sub(last) < ticks(seconds, ctx.hz)),
    };
    if seconds.is_finite() && waiting {
        return;
    }
    let ready = if seconds.is_finite() {
        // WLD-080: the reach test applies to automatic casts too, unless
        // `skills.auto_attack_on_fail = continue` (SKS-039, Q-1293).
        let reach_test = automatic.is_none() || !ctx.simulation.skills.auto_attack_continue;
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
            if automatic.is_none() {
                // SKS-039 (Q-2463): after a basic strike the next automatic cast counts from that
                // swing, not from an earlier chain.
                player.targeting.shot_anchor = None;
            } else {
                player.targeting.shot_started(ctx.tick, offset, seconds, ctx.hz);
                // SKS-034 (Q-2435): the new shot ends what is left of the last one's pause.
                player.casts.end_shot();
            }
        }
    }
    if let Some((reason, suppressed)) = paused_log {
        log_paused_swing(ctx, id, target, reason, suppressed);
    }
    if ready.is_err() {
        return;
    }
    if let Some((skill, _)) = automatic {
        debug!(zone, attacker = %id, %target, skill, "auto-attack invoking skill");
        ctx.cast_automatic(id, skill, target).await;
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

    use super::{Moment, Targeting};

    /// SKS-039 (Q-2435, Q-2463): a chain at 0.5 s from tick 100 (17 ms in) falls due on 111 and
    /// 121; after its second cast (on 111) a weapon of 1.5 s is due 30 ticks after that start,
    /// on 141, not on the old chain's 121, and a cast there starts a new chain. One of 0.5 s worn
    /// during a 1.5 s chain falls due 10 ticks after the chain's first moment, on 111 rather than
    /// 131, and at once when that has passed. A basic strike since the chain makes the last swing
    /// count instead.
    #[test]
    fn sks_039_q_2463_a_weapon_change_counts_the_worn_interval_from_the_last_cast() {
        let offset = Duration::from_millis(17);
        let mut chain = Targeting::default();
        chain.shot_started(100, offset, 0.5, 20);
        assert!(chain.shot_waiting(110, 0.5, 20) && !chain.shot_waiting(111, 0.5, 20));
        chain.shot_started(111, Duration::ZERO, 0.5, 20);
        assert!(chain.shot_waiting(120, 0.5, 20) && !chain.shot_waiting(121, 0.5, 20));
        assert!(chain.shot_waiting(140, 1.5, 20) && !chain.shot_waiting(141, 1.5, 20));
        chain.shot_started(141, Duration::ZERO, 1.5, 20);
        assert!(chain.shot_waiting(170, 1.5, 20) && !chain.shot_waiting(171, 1.5, 20));

        let mut slow = Targeting::default();
        slow.shot_started(100, offset, 1.5, 20);
        assert!(slow.shot_waiting(110, 0.5, 20) && !slow.shot_waiting(111, 0.5, 20));
        assert!(!slow.shot_waiting(125, 0.5, 20), "at once once it has passed");

        slow.last_swing = Some(130);
        slow.shot_anchor = None;
        assert!(slow.shot_waiting(139, 0.5, 20) && !slow.shot_waiting(140, 0.5, 20));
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
    /// on 121. A running chain or a last swing due before that gives way; one due later still
    /// (on 115, or 114 after a swing on 104) is kept.
    #[test]
    fn sks_039_q_2536_a_switch_on_that_ends_a_cast_loses_the_first_shot() {
        let mut fresh = Targeting::default();
        fresh.lose_first_shot(moment(100, 17), 0.5, 20);
        assert!(fresh.shot_waiting(110, 0.5, 20) && !fresh.shot_waiting(111, 0.5, 20));
        fresh.shot_started(111, Duration::ZERO, 0.5, 20);
        assert!(fresh.shot_waiting(120, 0.5, 20) && !fresh.shot_waiting(121, 0.5, 20));

        let mut chain = Targeting::default();
        chain.shot_started(95, Duration::ZERO, 0.5, 20);
        chain.lose_first_shot(moment(100, 17), 0.5, 20);
        assert!(chain.shot_waiting(110, 0.5, 20) && !chain.shot_waiting(111, 0.5, 20));
        let mut swung = Targeting {
            last_swing: Some(98),
            ..Targeting::default()
        };
        swung.lose_first_shot(moment(100, 17), 0.5, 20);
        assert!(swung.shot_waiting(110, 0.5, 20) && !swung.shot_waiting(111, 0.5, 20));

        let mut later = Targeting::default();
        later.shot_started(105, Duration::ZERO, 0.5, 20);
        later.lose_first_shot(moment(100, 17), 0.5, 20);
        assert!(later.shot_waiting(114, 0.5, 20) && !later.shot_waiting(115, 0.5, 20));
        let mut later_swing = Targeting {
            last_swing: Some(104),
            ..Targeting::default()
        };
        later_swing.lose_first_shot(moment(100, 17), 0.5, 20);
        assert!(later_swing.shot_waiting(113, 0.5, 20) && !later_swing.shot_waiting(114, 0.5, 20));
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
