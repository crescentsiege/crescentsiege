use std::{collections::BTreeSet, time::Duration};

use tokio::time::Instant;

use cs_proto::{
    ClientMessage, Cooldowns, EntityId, ItemDetail, ItemUse, MoveInput, MoveMode, ProjectileHit, Role,
    ServerMessage, SkillCast, SkillCastStart, SkillCode, SkillFailed, SkillFire, SkillInterrupted,
    SkillInterruptedReason as Reason, StatusCancel, entity_state_bits::SITTING,
};
use cs_script::Value;
use cs_storage::{CooldownKey, ItemPlace};

use crate::{
    data::skills::{Aim, CastSlot, Skill, SkillFlag, StatusEnd, StatusState, WeaponHand},
    zone::{
        Resident, Zone, ZoneError,
        entity::EntityRef,
        inventory,
        npc::{SkillAction, combat},
    },
};

use super::{checks, distance, flight::Flight, persistence::Clock, seconds, settings::Settings, ticks_from};

#[derive(Debug)]
pub(crate) enum Request {
    Cast(SkillCast),
    Cancel,
    Hit(ProjectileHit),
    StatusCancel(StatusCancel),
}

impl Request {
    pub(crate) fn from_client(message: &ClientMessage) -> Option<Self> {
        Some(match message {
            ClientMessage::SkillCast(input) => Self::Cast(input.clone()),
            ClientMessage::SkillCancel(_) => Self::Cancel,
            ClientMessage::ProjectileHit(input) => Self::Hit(input.clone()),
            ClientMessage::StatusCancel(input) => Self::StatusCancel(input.clone()),
            _ => return None,
        })
    }
}

#[derive(Clone, Copy)]
pub(in crate::zone) struct Input {
    pub(super) skill: u32,
    pub(super) seq: Option<u16>,
    pub(super) target: Option<EntityId>,
    pub(super) point: Option<[f32; 3]>,
    pub(super) power: Option<u8>,
    pub(super) status: Option<u32>,
    pub(super) item: Option<u32>,
    /// An item cast that consumed nothing at acceptance (`use_consume` 0): its used place, which
    /// pays the skill's `item` cost first at fire (SKS-039, Q-2242). `None` for an item cast that
    /// paid `use_consume`, whose skill `item` cost is skipped.
    pub(super) item_place: Option<ItemPlace>,
    pub(super) extra: Option<ExtraCast>,
    pub(super) familiar: bool,
    pub(super) automatic: bool,
    pub(super) gm: bool,
    npc_action: Option<SkillAction>,
}

#[derive(Clone, Copy)]
pub(super) enum ExtraCast {
    Choice(Option<u32>),
    Fortune,
}

impl Input {
    /// The cast of an item use; `item_place` as [`Self::item_place`]. Its aim point is settled
    /// here, once, as a `SkillCast`'s (SKS-050, Q-2570).
    pub(in crate::zone) fn item(
        skill: u32,
        item: u32,
        item_place: Option<ItemPlace>,
        input: &ItemUse,
        settings: &Settings,
    ) -> Self {
        Self {
            skill,
            seq: None,
            target: input.target,
            point: input.point.map(|point| settings.accepted_point(point)),
            status: input.status,
            power: None,
            item: Some(item),
            item_place,
            extra: None,
            familiar: false,
            automatic: false,
            gm: false,
            npc_action: None,
        }
    }

    fn automatic(skill: u32, target: EntityId) -> Self {
        Self {
            skill,
            target: Some(target),
            seq: None,
            point: None,
            status: None,
            power: None,
            item: None,
            item_place: None,
            extra: None,
            familiar: false,
            automatic: true,
            gm: false,
            npc_action: None,
        }
    }

    pub(super) fn aim(self, skill: &Skill<'_>) -> Aim {
        if self.around_self() {
            Aim::AroundSelf
        } else {
            skill.aim
        }
    }

    pub(super) fn around_self(self) -> bool {
        matches!(self.npc_action, Some(SkillAction::Special { area: true, .. }))
    }

    pub(super) fn slot(self, skill: &Skill<'_>) -> CastSlot {
        if self.npc_action.is_some() {
            CastSlot::Main
        } else {
            skill.cast_slot
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::zone) struct Cast {
    pub(super) caster: EntityId,
    pub(super) id: u32,
    pub(super) input: Input,
    pub(super) target: Option<EntityId>,
    pub(super) point: Option<[f32; 3]>,
    slot: CastSlot,
    started_at: [f32; 3],
    /// The first tick at or after the moment the cast is due: it fires in that tick's casts at
    /// the latest (SKS-034).
    ready: u64,
    /// A player's main cast: the moment it is due, when it fires between ticks if the zone is
    /// free then (SKS-034, Q-2534). `None` for an NPC's cast, a background cast and an instant
    /// one, which fire on `ready`'s boundary (or at once).
    due: Option<Instant>,
    duration: f64,
    began_silenced: bool,
    /// SKS-039 (Q-2436): an automatic cast that lost its target under
    /// `skills.auto_attack_target_lost = fires`; it fires at `point` and hits nothing.
    pub(super) lost_target: bool,
    /// Where the cast's target entity was when last seen: the aim of a lost target's shot.
    target_seen: Option<[f32; 3]>,
    /// SKS-036 (Q-2453): a player caster's `attack_reach` when the cast began (`None` for an
    /// NPC), which a `reach` range uses at fire under `skills.weapon_at_fire = false`.
    pub(super) began_reach: Option<f64>,
}

#[derive(Default)]
pub(in crate::zone) struct Casts {
    main: Option<Cast>,
    background: Vec<Cast>,
    /// With `skills.busy_through_action`, the tick at which the last main fire's cast action ends
    /// (SKS-034, Q-1261).
    action_until: u64,
    /// As `action_until`, for the last automatic cast's own fire (SKS-039): it holds basic
    /// strikes, never the next automatic cast (SKS-034, Q-2435).
    shot_until: u64,
}

impl Casts {
    pub(in crate::zone) fn main_active(&self) -> bool {
        self.main.is_some()
    }

    /// The caster's own main cast (a requested one, not an automatic cast) is casting, before
    /// its fire (SKS-039, Q-2536).
    pub(in crate::zone) fn own_main_casting(&self) -> bool {
        self.main.is_some_and(|cast| !cast.input.automatic)
    }

    /// An automatic cast (SKS-039) is casting, before its fire (Q-2565).
    pub(in crate::zone) fn automatic_casting(&self) -> bool {
        self.main.is_some_and(|cast| cast.input.automatic)
    }

    /// Swings pause while a main cast is casting and, with `skills.busy_through_action`, until its
    /// action ends after fire (SKS-034, WLD-080). The strike interval keeps running. An automatic
    /// cast's own pause holds basic strikes, never the next `automatic` swing (Q-2435).
    pub(in crate::zone) fn swings_paused(&self, tick: u64, automatic: bool) -> bool {
        self.main_active() || tick < self.action_until || (!automatic && tick < self.shot_until)
    }

    /// The client's cast action ended early (SKS-034, Q-2289): a mode-changing `MoveInput`, an
    /// `AttackStart` or an `AttackStop`. Only the pause after fire ends; a main cast still casting
    /// keeps pausing swings.
    pub(in crate::zone) fn end_action(&mut self) {
        self.action_until = 0;
        self.shot_until = 0;
    }

    /// SKS-034 (Q-2435): the next automatic cast ends what is left of the shot before it.
    pub(in crate::zone) fn end_shot(&mut self) {
        self.shot_until = 0;
    }

    /// A cast of `skill` is waiting in either slot (SKS-031 step 5).
    pub(super) fn pending(&self, skill: u32) -> bool {
        self.main.is_some_and(|cast| cast.input.skill == skill)
            || self.background.iter().any(|cast| cast.input.skill == skill)
    }

    pub(super) fn busy(&self, skill: u32, slot: CastSlot, max: usize) -> bool {
        match slot {
            CastSlot::Main => self.main_active(),
            CastSlot::Background => {
                self.background.len() >= max || self.background.iter().any(|cast| cast.input.skill == skill)
            }
        }
    }
}

pub(in crate::zone) struct Failure {
    pub(in crate::zone) code: SkillCode,
    pub(in crate::zone) detail: Option<ItemDetail>,
}

impl From<SkillCode> for Failure {
    fn from(code: SkillCode) -> Self {
        Self { code, detail: None }
    }
}

impl Zone {
    pub(in crate::zone) async fn skill_request(&mut self, caster: EntityId, request: Request) {
        match request {
            Request::Cast(input) => {
                if self
                    .residents
                    .get(&caster)
                    .is_none_or(|player| player.locks.in_room)
                {
                    return;
                }
                // SKS-050 (Q-2570): the aim point is settled once, here: the held skill (SKS-039),
                // the range test, the flight, the landing, the area and every message use it.
                let input = Input {
                    skill: input.skill,
                    seq: Some(input.seq),
                    target: input.target,
                    point: input
                        .point
                        .map(|point| self.simulation.skills.accepted_point(point)),
                    power: input.power,
                    status: input.status,
                    item: None,
                    item_place: None,
                    extra: None,
                    familiar: input.familiar.unwrap_or(false),
                    automatic: false,
                    gm: false,
                    npc_action: None,
                };
                let caster = if input.familiar {
                    let familiar = self.active_familiar(caster);
                    if !self.residents.get(&caster).is_some_and(|player| player.alive()) {
                        self.skill_failed(familiar.unwrap_or(caster), input, None, SkillCode::Dead.into());
                        return;
                    }
                    let Some(id) = familiar else {
                        self.skill_failed(
                            caster,
                            input,
                            None,
                            Failure {
                                code: SkillCode::NotAllowed,
                                detail: Some(crate::zone::familiars::detail("familiars.none")),
                            },
                        );
                        return;
                    };
                    id
                } else {
                    // SKS-039 (Q-2565): a main skill sent behind an automatic cast may be held, to
                    // start instead of the next one; nothing is answered while it is held.
                    if combat::hold_skill(self, caster, input).await {
                        return;
                    }
                    caster
                };
                let _ = self.request_cast(caster, input).await;
            }
            Request::Cancel => {
                // SKS-039 (Q-2536): a cancel of the own main cast before its fire may be half of a
                // switch-on that loses the first automatic cast to it.
                let own = self
                    .residents
                    .get(&caster)
                    .is_some_and(|player| player.casts.own_main_casting());
                // SKS-039 (Q-2641): an automatic shot cancelled before its fire lets a next one
                // already due start right away.
                let shot = self.main_cast(caster).filter(|cast| cast.input.automatic);
                self.interrupt_main(caster, Reason::Cancelled);
                if own {
                    combat::own_cast_cancelled(self, caster);
                }
                if let Some(shot) = shot {
                    combat::shot_cancelled(self, caster, shot.due).await;
                }
            }
            Request::Hit(report) => self.projectile_hit(caster, report).await,
            Request::StatusCancel(input) => self.cancel_status(caster, input.instance),
        }
    }

    pub(in crate::zone) async fn cast_form_choice(
        &mut self,
        caster: EntityId,
        skill: u32,
        item: Option<u32>,
    ) -> bool {
        let point = self
            .skill_row(skill)
            .and_then(|row| self.npc_skill_point(Some(caster), row.aim));
        self.request_cast(
            caster,
            Input {
                automatic: false,
                extra: Some(ExtraCast::Choice(item)),
                point,
                ..Input::automatic(skill, caster)
            },
        )
        .await
    }

    pub(in crate::zone) async fn cast_fortune(&mut self, caster: EntityId, skill: u32) {
        self.request_cast(
            caster,
            Input {
                automatic: false,
                extra: Some(ExtraCast::Fortune),
                ..Input::automatic(skill, caster)
            },
        )
        .await;
    }

    async fn request_cast(&mut self, caster: EntityId, input: Input) -> bool {
        match self.prepare_cast(caster, input) {
            Ok(cast) => self.begin_cast(cast).await,
            Err(failure) => {
                self.skill_failed(caster, input, None, failure);
                self.finish_npc_cast(caster, input, false);
                false
            }
        }
    }

    pub(in crate::zone) async fn gm_cast(
        &mut self,
        caster: EntityId,
        skill: u32,
        target: Option<EntityId>,
    ) -> Result<(), ZoneError> {
        let row = self
            .skill_row(skill)
            .ok_or(ZoneError::GmCast(SkillCode::Unknown))?;
        let target = target.or(Some(caster));
        let point = self.npc_skill_point(target, row.aim);
        let input = Input {
            skill,
            seq: None,
            target,
            point,
            power: None,
            status: None,
            item: None,
            item_place: None,
            extra: None,
            familiar: false,
            automatic: false,
            gm: true,
            npc_action: None,
        };
        let cast = self
            .prepare_cast(caster, input)
            .map_err(|failure| ZoneError::GmCast(failure.code))?;
        if self.begin_cast(cast).await {
            Ok(())
        } else {
            Err(ZoneError::GmCast(SkillCode::Other))
        }
    }

    pub(in crate::zone) fn prepare_cast(&mut self, caster: EntityId, input: Input) -> Result<Cast, Failure> {
        let source = self.entity_ref(caster).ok_or(SkillCode::Other)?;
        let skill = self.skill_row(input.skill).ok_or(SkillCode::Unknown)?;
        if !input.gm
            && input.item.is_none()
            && input.extra.is_none()
            && let EntityRef::Player(player) = &source
            && !super::skill_known(&player.inventory_rule_view(), skill, |name, args| {
                self.rules.call_override(name, args)
            })
        {
            return Err(SkillCode::NotKnown.into());
        }
        let check = self.cast_check(caster, input, &skill, true, None)?;
        if !matches!(input.extra, Some(ExtraCast::Fortune)) {
            self.rule_skill_check(caster, &skill, check.target, check.point)?;
        }

        let timing = self.skill_timing(&source, &skill);
        let mut duration = timing.duration;
        if input.extra.is_some() {
            duration = 0.0;
        }
        let slot = input.slot(&skill);
        // A forced cast can fire while its slot is busy without displacing a pending cast.
        if input.gm
            && let EntityRef::Player(player) = &source
            && player
                .casts
                .busy(input.skill, slot, self.simulation.skills.background_max)
        {
            duration = 0.0;
        }
        let mut id = self.next_cast;
        // A wrapped ID can still belong to a long-lived cast or flight.
        while self.casts_in_use.contains_key(&id) || self.flights.contains(id) {
            id = id.wrapping_add(1);
        }
        let input = Input {
            status: (input.aim(&skill) == Aim::OwnStatus)
                .then_some(input.status)
                .flatten(),
            ..input
        };
        // A requested cast counts from its arrival, not from the tick boundary before it (Q-2367).
        // A main cast fires `fire_delay` later, the blend of its action (SKS-034, Q-2390), and at
        // least 0.05 s after its request (Q-2534); a background cast has no action and fires when
        // its time has passed.
        let offset = self.cast_offset(input);
        let (delay, due) = if duration > 0.0 {
            let fire_time = match slot {
                CastSlot::Main => (duration * timing.fire_at + timing.fire_delay).max(FIRE_MIN),
                CastSlot::Background => duration,
            };
            // SKS-034 (Q-2534): a player's main cast fires at the moment it is due, between ticks;
            // an NPC's, and a familiar's, on the boundary.
            let due = (slot == CastSlot::Main
                && input.npc_action.is_none()
                && matches!(source, EntityRef::Player(_)))
            .then(|| {
                Duration::try_from_secs_f64(fire_time.clamp(0.0, FIRE_MAX))
                    .ok()
                    .and_then(|time| self.tick_due.checked_add(offset)?.checked_add(time))
            })
            .flatten();
            (ticks_after(offset, fire_time, self.hz), due)
        } else {
            (0, None)
        };
        let cast = Cast {
            caster,
            id,
            input,
            target: check.target,
            point: check.point,
            slot,
            started_at: source.position(),
            ready: self.tick.saturating_add(delay),
            due,
            duration,
            began_silenced: self.skill_active(caster, StatusState::Silenced),
            lost_target: false,
            target_seen: check
                .target
                .and_then(|target| self.entity_ref(target))
                .map(|target| target.position()),
            began_reach: match &source {
                EntityRef::Player(player) => Some(player.rule_stats.attack_reach),
                EntityRef::Npc(_) => None,
            },
        };
        self.next_cast = id.wrapping_add(1);
        Ok(cast)
    }

    /// `at` on the zone clock: the seconds since the zone's tick timer started (Q-2553).
    pub(in crate::zone) fn clock_seconds(&self, at: Instant) -> f64 {
        at.saturating_duration_since(self.clock_start).as_secs_f64()
    }

    /// How far into the current tick a cast starts, or fires (SKS-034, SKC-052, Q-2367, Q-2373):
    /// a requested cast at its request's arrival, and so an automatic cast that an `AttackStart`
    /// starts (SKS-039, Q-2435); zero while a tick runs. An NPC's cast on the tick boundary.
    fn cast_offset(&self, input: Input) -> Duration {
        if input.npc_action.is_some() {
            Duration::ZERO
        } else {
            self.request_offset
        }
    }

    pub(in crate::zone) async fn begin_cast(&mut self, cast: Cast) -> bool {
        if let Some(player) = self.residents.get_mut(&cast.caster)
            && player.spawn.state & SITTING != 0
        {
            player.spawn.state &= !SITTING;
            let position = player.spawn.position;
            self.publish_state_at(cast.caster, position);
        }
        if let Some(action) = cast.input.npc_action {
            self.npc_skill_started(cast.caster, action);
        }
        if cast.duration == 0.0 {
            return self.fire_cast(cast).await;
        }
        if self.residents.contains_key(&cast.caster) {
            // Q-2553: the cast's start and due moment on the zone clock, for a replay to check.
            tracing::debug!(
                zone = self.map.server.id,
                caster = %cast.caster,
                cast = cast.id,
                skill = cast.input.skill,
                automatic = cast.input.automatic,
                tick = self.tick,
                boundary = self.clock_seconds(self.tick_due),
                offset = self.cast_offset(cast.input).as_secs_f64(),
                cast_time = cast.duration,
                due = cast.due.map(|due| self.clock_seconds(due)),
                "player cast began"
            );
        }

        let Some(casts) = self.caster_casts_mut(cast.caster) else {
            return false;
        };
        match cast.slot {
            CastSlot::Main => casts.main = Some(cast),
            CastSlot::Background => casts.background.push(cast),
        }
        self.casts_in_use.insert(cast.id, cast.caster);
        if let Some(due) = cast.due {
            self.due_casts.insert((due, cast.id));
        }
        self.skill_presentation(cast.caster, |own| {
            ServerMessage::SkillCastStart(SkillCastStart {
                caster: cast.caster,
                cast: cast.id,
                skill: cast.input.skill,
                target: cast.target,
                point: cast.point,
                cast_time: cast.duration as f32,
                seq: if own { cast.input.seq } else { None },
            })
        });
        true
    }

    pub(in crate::zone) fn skill_failed(
        &mut self,
        caster: EntityId,
        input: Input,
        cast: Option<u32>,
        failure: Failure,
    ) {
        let companion_owner = self.companion_owner(caster);
        let owner = companion_owner.unwrap_or(caster);
        if let Some(player) = self.residents.get_mut(&owner) {
            // SKS-039 (Q-1293): `skills.auto_attack_on_fail` decides whether the failure ends auto-attack.
            if input.automatic && !self.simulation.skills.auto_attack_continue {
                player.targeting.stop();
            }
            player.output.send(
                Role::World,
                ServerMessage::SkillFailed(SkillFailed {
                    seq: if cast.is_none() { input.seq } else { None },
                    cast,
                    skill: input.skill,
                    code: failure.code,
                    detail: failure.detail,
                    caster: (input.familiar && companion_owner.is_some()).then_some(caster),
                }),
            );
        }
    }

    pub(in crate::zone) async fn tick_casts(&mut self) {
        // Presentation and fire share a deterministic zone order. Take only one
        // cast at a time so consequences of its landing can interrupt the rest.
        let casters: BTreeSet<_> = self.casts_in_use.values().copied().collect();
        for caster in casters {
            self.check_main_interruption(caster);
            while let Some(cast) = self.take_ready_cast(caster) {
                self.fire_cast(cast).await;
            }
        }
        self.tick_flights().await;
    }

    fn take_ready_cast(&mut self, caster: EntityId) -> Option<Cast> {
        let tick = self.tick;
        let casts = self.caster_casts_mut(caster)?;
        let cast = if casts.main.is_some_and(|cast| cast.ready <= tick) {
            casts.main.take()?
        } else {
            let index = casts.background.iter().position(|cast| cast.ready <= tick)?;
            casts.background.remove(index)
        };
        self.forget_cast(cast);
        Some(cast)
    }

    /// The cast left its slot (fired or ended): it is no longer in use or due.
    fn forget_cast(&mut self, cast: Cast) {
        self.casts_in_use.remove(&cast.id);
        if let Some(due) = cast.due {
            self.due_casts.remove(&(due, cast.id));
        }
    }

    /// SKS-034 (Q-2534, Q-2553), SKS-039 (Q-2553): what `run` finds due between ticks, in the
    /// order it fell due (a cast's fire before a start due with it): each player main cast fires
    /// and each automatic cast starts at its moment. Whether it handled any.
    pub(in crate::zone) async fn run_due(&mut self, run: DueRun) -> bool {
        let mut handled = false;
        loop {
            let (cast, shot) = match run {
                DueRun::Waited { since, .. } => (
                    self.due_casts.range((since, 0)..).next().copied(),
                    self.due_shots.iter().find(|&&(at, _)| at >= since).copied(),
                ),
                DueRun::Test(_) | DueRun::Timer { .. } => {
                    (self.due_casts.first().copied(), self.due_shots.first().copied())
                }
            };
            let shot = match (cast, shot) {
                (Some((fire, _)), Some(shot)) => (shot.0 < fire).then_some(shot),
                (None, Some(shot)) => Some(shot),
                (_, None) => None,
            };
            let Some(due) = shot.map(|(at, _)| at).or(cast.map(|(at, _)| at)) else {
                break;
            };
            // Never before its moment.
            let Some(moment) = run.moment(due) else {
                break;
            };
            handled |= match (shot, cast) {
                (Some((at, player)), _) => combat::start_due_shot(self, player, at, moment).await,
                (None, Some((due, id))) => self.fire_due_cast(due, id, moment).await,
                (None, None) => false,
            };
        }
        self.request_offset = Duration::ZERO;
        handled
    }

    /// SKS-034 (Q-2534): fires the player main cast `id` due at `due` between ticks, at `moment`,
    /// as an instant cast fires while its request is handled: at its fire's own moment into the
    /// tick, after the caster's waiting move reports are applied and SKS-035's checks have run,
    /// its targets judged where they then stand. Whether it was still waiting to fire.
    async fn fire_due_cast(&mut self, due: Instant, id: u32, moment: Instant) -> bool {
        self.due_casts.remove(&(due, id));
        let Some(&caster) = self.casts_in_use.get(&id) else {
            return false;
        };
        if !self
            .main_cast(caster)
            .is_some_and(|cast| cast.id == id && cast.due == Some(due))
        {
            return false;
        }
        self.request_offset = moment.saturating_duration_since(self.tick_due);
        self.apply_moves_before_request(caster).await;
        self.check_main_interruption(caster);
        if let Some(cast) = self
            .caster_casts_mut(caster)
            .and_then(|casts| casts.main.take_if(|cast| cast.id == id))
        {
            self.forget_cast(cast);
            self.fire_cast(cast).await;
        }
        self.request_offset = Duration::ZERO;
        true
    }

    async fn fire_cast(&mut self, mut cast: Cast) -> bool {
        let plan = (|| {
            let skill = self.skill_row(cast.input.skill).ok_or(SkillCode::Unknown)?;
            let source = self.entity_ref(cast.caster).ok_or(SkillCode::Other)?;
            let mut input = cast.input;
            input.target = cast.target;
            input.point = cast.point;
            // SKS-039 (Q-2436): a shot that lost its target checks only its caster.
            let check = if cast.lost_target {
                self.lost_shot_check(cast.caster, input, &skill)?
            } else {
                // SKS-036 (Q-2453): with `skills.weapon_at_fire = false` a `reach` range is the
                // reach of the weapon worn when the cast began, not of the one worn now.
                let began_reach = cast
                    .began_reach
                    .filter(|_| !self.simulation.skills.weapon_at_fire);
                self.cast_check(cast.caster, input, &skill, false, began_reach)?
            };
            let timing = self.skill_timing(&source, &skill);
            let (cooldown, action_time) = (timing.cooldown, timing.action_time);
            let speed = if input.extra.is_some() {
                0.0
            } else {
                self.flight_speed(&source, &skill, input.power)
            };
            let key = checks::cooldown_key(input.skill, skill.cooldown_group);
            Ok((check, (cooldown, action_time), key, speed))
        })();
        // An instant requested cast fires while its request is handled, part-way into the tick:
        // its landing and its pause count from that moment (SKC-052, Q-2373). A fire in a tick has
        // offset zero.
        let offset = self.cast_offset(cast.input);
        if cast.duration > 0.0 && self.residents.contains_key(&cast.caster) {
            // Q-2553: the fire's moment against its due moment and the zone clock's now.
            tracing::debug!(
                zone = self.map.server.id,
                caster = %cast.caster,
                cast = cast.id,
                skill = cast.input.skill,
                tick = self.tick,
                boundary = self.clock_seconds(self.tick_due),
                offset = offset.as_secs_f64(),
                due = cast.due.map(|due| self.clock_seconds(due)),
                now = self.clock_seconds(Instant::now()),
                "player cast fire"
            );
        }
        let result = match plan {
            Ok((mut check, timing, key, speed)) => {
                // SKS-110 (Q-2375): an `on_effect` mp cost, checked again above, waits for an
                // effect that takes hold; hp and items are taken now.
                let mp_on_effect = if check.cost.on_effect {
                    std::mem::take(&mut check.cost.mp)
                } else {
                    0
                };
                // SKS-036 (Q-2465): with `at_landing` (and no `on_effect`, which goes before it) a
                // cast with a flight, its costs checked above, pays them at its landing.
                let at_landing = check.cost.at_landing
                    && !check.cost.on_effect
                    && self.has_flight(
                        &Cast {
                            target: check.target,
                            ..cast
                        },
                        speed,
                        offset,
                    );
                let landing_cost = at_landing.then(|| std::mem::take(&mut check.cost));
                self.pay_skill_cost(cast.caster, check.cost, cast.input.item_place)
                    .await
                    .map(|paid| (timing, key, speed, check.target, paid, mp_on_effect, landing_cost))
            }
            Err(failure) => Err(failure),
        };
        let ((cooldown, action_time), key, speed, target, vitals_paid, mp_on_effect, landing_cost) =
            match result {
                Ok(plan) => {
                    // WLD-098 (Q-2252): a player's own cast with a cast time is a client message again
                    // at fire, once its cost is taken; an instant cast counted once, at its request.
                    if cast.duration > 0.0 && !cast.input.automatic && !cast.input.gm {
                        combat::count_cast_fire(self, cast.caster);
                    }
                    // SKS-039 (Q-2553, Q-2640): an automatic shot that fires plays its action,
                    // and a next one that fell due before its fire's own moment starts after it.
                    if cast.input.automatic {
                        combat::shot_fired(self, cast.caster, cast.due);
                    }
                    plan
                }
                Err(failure) => {
                    self.skill_failed(
                        cast.caster,
                        cast.input,
                        (cast.duration > 0.0).then_some(cast.id),
                        failure,
                    );
                    if cast.duration > 0.0 {
                        self.send_interrupted(cast, Reason::Failed);
                    }
                    self.finish_npc_cast(cast.caster, cast.input, false);
                    // SKS-039 (Q-2641): a next shot already due starts right away.
                    if cast.input.automatic {
                        combat::shot_refused(self, cast.caster, cast.due);
                    }
                    return false;
                }
            };
        // SKS-036 (Q-2162): the aim resolved again at fire decides the target.
        cast.target = target;
        if let Some(target) = cast.target
            && self.skill_enemies(cast.caster, target)
        {
            self.react_companions(cast.caster, target);
        }
        self.finish_npc_cast(cast.caster, cast.input, true);
        if cast.slot == CastSlot::Main && self.simulation.skills.busy_through_action {
            let until = self
                .tick
                .saturating_add(ticks_after_fire(offset, action_time, self.hz));
            if let Some(casts) = self.caster_casts_mut(cast.caster) {
                // SKS-034 (Q-2435): an automatic cast's own pause holds basic strikes only.
                let pause = if cast.input.automatic {
                    &mut casts.shot_until
                } else {
                    &mut casts.action_until
                };
                *pause = (*pause).max(until);
            }
        }
        let cooldown = if matches!(cast.input.extra, Some(ExtraCast::Fortune)) {
            None
        } else {
            self.start_cast_cooldown(cast, key, cooldown, offset)
        };
        let mut flight = Flight::new(self, cast, speed, offset, cooldown.map(|_| key));
        flight.ready = self.flights.landing_tick(&flight, self.tick);
        flight.mp_on_effect = mp_on_effect;
        flight.landing_cost = landing_cost;
        self.skill_presentation(cast.caster, |own| {
            ServerMessage::SkillFire(SkillFire {
                caster: cast.caster,
                cast: cast.id,
                skill: cast.input.skill,
                target: cast.target,
                point: cast.point,
                item: cast.input.item.or(match cast.input.extra {
                    Some(ExtraCast::Choice(item)) => item,
                    _ => None,
                }),
                landing: landing_seconds(flight.ready.saturating_sub(self.tick), offset, self.hz),
                seq: if own && cast.duration == 0.0 {
                    cast.input.seq
                } else {
                    None
                },
                cooldown: if own { cooldown } else { None },
            })
        });
        // SKS-036 (Q-2184): the caster's own vitals update carrying the cost follows its
        // `SkillFire`, so the cast's "Using" line comes before its cost line.
        if vitals_paid && let Some(player) = self.residents.get(&cast.caster) {
            player.send_vitals(None);
        }
        if flight.ready == self.tick {
            self.apply_effects(flight, true).await;
        } else {
            self.end_statuses(cast.caster, StatusEnd::Attack);
            self.end_statuses(cast.caster, StatusEnd::Cast);
            // SKS-038 (Q-2650): a straight shot flies as its projectiles, each a landing of its own.
            for flight in self.straight_projectiles(flight) {
                self.flights.insert(flight);
            }
        }
        true
    }

    /// Takes the cast's costs, the item from `from` first (an item cast's used place, Q-2242);
    /// `Ok(true)` when a player's hp or mp changed, whose own vitals update the caller sends after
    /// `SkillFire` (Q-2184).
    pub(super) async fn pay_skill_cost(
        &mut self,
        caster: EntityId,
        cost: checks::Cost,
        from: Option<ItemPlace>,
    ) -> Result<bool, Failure> {
        if let Some(owner) = self.companion_owner(caster)
            && let Some(item) = cost.item.filter(|_| cost.count > 0)
        {
            self.consume_familiar_cast_item(caster, owner, item, u32::from(cost.count))
                .await?;
        }
        if let Some(npc) = self.npcs.entities.get_mut(&caster) {
            let position = npc.position;
            let before = npc.vitals.hp_percent();
            npc.vitals.hp = npc.vitals.hp.saturating_sub(cost.hp);
            npc.vitals.mp = npc.vitals.mp.saturating_sub(cost.mp);
            if npc.vitals.hp_percent() != before {
                self.publish_state_at(caster, position);
            }
            return Ok(false);
        }
        let player = self.residents.get(&caster).ok_or(SkillCode::Other)?;
        if let Some(item) = cost.item.filter(|_| cost.count > 0) {
            let character = player.character.id;
            self.edit_inventory(
                character,
                inventory::Edit::TakeNumber {
                    item,
                    count: u32::from(cost.count),
                    source: inventory::ConsumeSource::Skill,
                    from,
                },
            )
            .map_err(|_| SkillCode::NoItem)?;
        }
        if (cost.hp != 0 || cost.mp != 0)
            && let Some(player) = self.residents.get_mut(&caster)
        {
            let state = &mut player.character.state;
            if cost.hp > 0 {
                state.hp = state.hp.saturating_sub(cost.hp).max(1);
            }
            state.mp = state.mp.saturating_sub(cost.mp);
            player.spawn.hp_pct = player.vitals().hp_percent();
            player.publish_snapshot();
            if cost.hp != 0 {
                let position = player.spawn.position;
                self.publish_state_at(caster, position);
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// SKS-037: the cast's cooldown and the global cooldown, counted from the fire's own moment,
    /// `offset` into the current tick: each ends on the first boundary at or after it + its time
    /// (SKS-034, Q-2534), an instant cast's included.
    fn start_cast_cooldown(
        &mut self,
        cast: Cast,
        key: CooldownKey,
        duration: f64,
        offset: Duration,
    ) -> Option<f32> {
        if self.skill_active(cast.caster, StatusState::NoCooldown) {
            return None;
        }
        let delay = u32::try_from(ticks_from(
            offset,
            self.simulation.skills.global_cooldown,
            self.hz,
        ))
        .unwrap_or(u32::MAX);
        let clock = Clock::sample(self.tick, self.hz);
        let duration = duration as f32;
        if let Some(npc) = self.npcs.entities.get_mut(&cast.caster) {
            npc.skill_timers.advance(self.tick);
            npc.skill_timers.start_global(cast.input.skill, delay);
            let kept = npc
                .skill_timers
                .start_cooldown(key, duration, cast.id, offset, clock);
            if cast.input.familiar {
                self.npcs.status_owners.insert(cast.caster);
                self.send_familiar_cooldowns(cast.caster);
            }
            return kept.then_some(duration);
        }
        let player = self.residents.get_mut(&cast.caster)?;
        player.skill_timers.start_global(cast.input.skill, delay);
        let kept = player
            .skill_timers
            .start_cooldown(key, duration, cast.id, offset, clock);
        player.publish_skill_timers(
            &self.simulation.data.skills,
            clock,
            self.simulation.skill_cooldowns_persist,
        );
        kept.then_some(duration)
    }

    /// SKS-037: frees `caster`'s cooldown `key` started by cast `id`, when that fire still owns it.
    pub(super) fn reset_missed_cooldown(&mut self, caster: EntityId, id: u32, key: Option<CooldownKey>) {
        let Some(key) = key else { return };
        if let Some(npc) = self.npcs.entities.get_mut(&caster) {
            npc.skill_timers.advance(self.tick);
            npc.skill_timers.reset_cooldown(key, id);
            return;
        }
        let Some(player) = self.residents.get_mut(&caster) else {
            return;
        };
        let Some(entry) = player.skill_timers.reset_cooldown(key, id) else {
            return;
        };
        player.publish_skill_timers(
            &self.simulation.data.skills,
            Clock::sample(self.tick, self.hz),
            self.simulation.skill_cooldowns_persist,
        );
        if !player.frozen {
            player.output.send(
                Role::World,
                ServerMessage::Cooldowns(Cooldowns {
                    full: false,
                    entries: vec![entry],
                }),
            );
        }
    }

    pub(in crate::zone) fn cast_moved(&mut self, caster: EntityId, input: &MoveInput) {
        let Some(cast) = self.residents.get(&caster).and_then(|player| player.casts.main) else {
            return;
        };
        if self
            .skill_row(cast.input.skill)
            .is_some_and(|skill| skill.cancel_on_move)
            && (input.mode != MoveMode::Stop
                || distance(input.position, cast.started_at) > self.simulation.skills.move_tolerance)
        {
            self.interrupt_main(caster, Reason::Moved);
        }
    }

    pub(in crate::zone) fn cast_hit(&mut self, caster: EntityId, source: EntityId) {
        let Some(cast) = self.main_cast(caster) else {
            return;
        };
        if cast.input.npc_action.is_some() && !self.simulation.npc.cast_interruptible {
            return;
        }
        let Some(skill) = self.skill_row(cast.input.skill) else {
            return;
        };
        let uninterruptible = self
            .residents
            .get(&caster)
            .and_then(|player| player.spawn.form)
            .and_then(|form| self.form_column(form, "uninterruptible"));
        if !matches!(uninterruptible, Some(cs_formats::table::Value::Bool(true)))
            && self.relation(caster, source) == checks::Relation::Enemy
            && self
                .npcs
                .rng
                .int_in(1, 100)
                .is_some_and(|roll| roll > i64::from(skill.cast_keep))
        {
            self.interrupt_main(caster, Reason::Hit);
        }
    }

    pub(in crate::zone) fn check_main_interruption(&mut self, caster: EntityId) {
        let Some(cast) = self.main_cast(caster) else {
            return;
        };
        if !cast.input.gm && self.skill_active(caster, StatusState::Stunned) {
            self.interrupt_main(caster, Reason::Stunned);
            return;
        }
        let silenced = self.skill_active(caster, StatusState::Silenced);
        if silenced && !cast.began_silenced {
            self.interrupt_main(caster, Reason::Silenced);
            return;
        }
        let seen = cast
            .target
            .and_then(|target| self.entity_ref(target))
            .map(|target| target.position());
        if let Some(active) = self
            .caster_casts_mut(caster)
            .and_then(|casts| casts.main.as_mut())
        {
            active.began_silenced = silenced;
            active.target_seen = seen.or(active.target_seen);
        }
        if let Some(target) = cast.target
            && target != caster
            && (!self.entity_ref(target).is_some_and(|entity| entity.alive())
                || !self.in_interest(caster, target))
        {
            if self.entity_ref(target).is_none_or(|entity| !entity.alive()) {
                self.cast_target_death(caster, target);
            }
            if !self.in_interest(caster, target) {
                self.cast_target_lost(caster, target);
            }
        }
    }

    pub(in crate::zone) fn cast_target_lost(&mut self, caster: EntityId, target: EntityId) {
        if let Some(cast) = self.main_cast(caster)
            && cast.target == Some(target)
            && self
                .skill_row(cast.input.skill)
                .is_some_and(|skill| cast.input.aim(&skill) != Aim::PartyPick)
            && !self.keep_lost_shot(caster, target)
        {
            self.interrupt_main(caster, Reason::TargetLost);
        }
    }

    fn cast_target_death(&mut self, caster: EntityId, target: EntityId) {
        if let Some(cast) = self.main_cast(caster)
            && cast.target == Some(target)
            && self
                .skill_row(cast.input.skill)
                .is_some_and(|skill| skill.affects != crate::data::skills::Affects::DeadFriends)
            && !self.keep_lost_shot(caster, target)
        {
            self.interrupt_main(caster, Reason::TargetLost);
        }
    }

    pub(in crate::zone) fn cast_target_gone(&mut self, target: EntityId, died: bool) {
        let casters: BTreeSet<_> = self.casts_in_use.values().copied().collect();
        for caster in casters {
            if died {
                self.cast_target_death(caster, target);
            } else if self
                .main_cast(caster)
                .is_some_and(|cast| cast.target == Some(target))
                && !self.keep_lost_shot(caster, target)
            {
                self.interrupt_main(caster, Reason::TargetLost);
            }
        }
    }

    /// SKS-039 (Q-2436): whether a shot `caster` kept at a lost target is still casting or in
    /// flight; auto-attack ends when it lands.
    pub(in crate::zone) fn lost_shot_pending(&self, caster: EntityId) -> bool {
        self.main_cast(caster).is_some_and(|cast| cast.lost_target) || self.flights.lost_shot(caster)
    }

    /// SKS-039 (Q-2436): with `skills.auto_attack_target_lost = fires`, the caster's automatic
    /// main cast at `target`, which died or vanished, goes on instead of SKS-035's `target_lost`:
    /// it keeps no target entity and is aimed where the target last was, fires as due (its costs
    /// taken) and hits nothing. A requested cast keeps `target_lost`. True when it was kept.
    fn keep_lost_shot(&mut self, caster: EntityId, target: EntityId) -> bool {
        if !self.simulation.skills.auto_attack_target_lost_fires {
            return false;
        }
        let seen = self.entity_ref(target).map(|entity| entity.position());
        let Some(cast) = self
            .caster_casts_mut(caster)
            .and_then(|casts| casts.main.as_mut())
            .filter(|cast| cast.input.automatic && cast.target == Some(target))
        else {
            return false;
        };
        cast.target = None;
        cast.point = seen.or(cast.target_seen);
        cast.lost_target = true;
        true
    }

    pub(in crate::zone) fn interrupt_main(&mut self, caster: EntityId, reason: Reason) {
        if let Some(cast) = self.caster_casts_mut(caster).and_then(|casts| casts.main.take()) {
            self.forget_cast(cast);
            self.send_interrupted(cast, reason);
            self.finish_npc_cast(caster, cast.input, false);
        }
    }

    pub(in crate::zone) fn interrupt_all_casts(&mut self, caster: EntityId, reason: Reason) {
        self.interrupt_main(caster, reason);
        if let Some(casts) = self.caster_casts_mut(caster) {
            for cast in std::mem::take(&mut casts.background) {
                self.casts_in_use.remove(&cast.id);
                self.send_interrupted(cast, reason);
            }
        }
    }

    fn send_interrupted(&self, cast: Cast, reason: Reason) {
        self.skill_presentation(cast.caster, |_| {
            ServerMessage::SkillInterrupted(SkillInterrupted {
                caster: cast.caster,
                cast: cast.id,
                reason,
            })
        });
    }

    fn skill_presentation(&self, caster: EntityId, message: impl Fn(bool) -> ServerMessage) {
        let owner = self.companion_owner(caster).unwrap_or(caster);
        if let Some(player) = self.residents.get(&owner).filter(|player| !player.frozen) {
            player.output.send(Role::World, message(true));
        }
        let mut viewers = self.neighbours(caster);
        viewers.remove(&owner);
        self.send_entity_update(caster, &viewers, &message(false));
    }

    fn main_cast(&self, caster: EntityId) -> Option<Cast> {
        match self.entity_ref(caster)? {
            EntityRef::Player(player) => player.casts.main,
            EntityRef::Npc(npc) => npc.casts.main,
        }
    }

    fn caster_casts_mut(&mut self, caster: EntityId) -> Option<&mut Casts> {
        if let Some(player) = self.residents.get_mut(&caster) {
            Some(&mut player.casts)
        } else {
            Some(&mut self.npcs.entities.get_mut(&caster)?.casts)
        }
    }

    pub(in crate::zone) async fn cast_npc(
        &mut self,
        caster: EntityId,
        skill: u32,
        target: EntityId,
        action: SkillAction,
    ) {
        let Some(npc) = self.npcs.entities.get_mut(&caster) else {
            return;
        };
        npc.skill_timers.advance(self.tick);
        let point = self
            .skill_row(skill)
            .and_then(|row| self.npc_skill_point(Some(target), row.aim));
        self.request_cast(
            caster,
            Input {
                skill,
                seq: None,
                target: Some(target),
                point,
                power: None,
                status: None,
                item: None,
                item_place: None,
                extra: None,
                familiar: false,
                automatic: false,
                gm: false,
                npc_action: Some(action),
            },
        )
        .await;
    }

    fn finish_npc_cast(&mut self, caster: EntityId, input: Input, fired: bool) {
        if let Some(action) = input.npc_action {
            self.npc_skill_finished(caster, action, fired);
        }
    }

    pub(in crate::zone) fn automatic_skill(&self, player: &Resident) -> Option<Automatic> {
        let settings = &self.simulation.skills;
        if settings.auto_attack.is_empty() {
            return None;
        }
        let [right, left] = self.weapon_kinds(player, false);
        let row = settings.auto_attack.iter().find(|row| {
            let matches = |kind: Option<u16>| kind.is_some_and(|kind| row.weapon_kinds.contains(&kind));
            let hand_matches = match row.hand {
                WeaponHand::Right => matches(right),
                WeaponHand::Left => matches(left),
                WeaponHand::Either => matches(right) || matches(left),
                WeaponHand::LeftFirst => matches(left.or(right)),
            };
            // SKS-039: a row matches only a listed class; an empty list matches none.
            hand_matches && row.classes.contains(&player.character.class)
        })?;
        let timing = self
            .skill_row(row.skill)
            .map(|skill| self.skill_timing(&EntityRef::Player(player), &skill));
        let duration = timing.as_ref().map_or(0.0, |timing| timing.duration);
        let speed = super::factor(player, "attack_speed");
        let interval = (duration + settings.auto_attack_gap) / speed;
        // SKS-039 (Q-2543): with `skills.busy_through_action` the interval is never shorter than
        // the shot's own action, which attack speed does not shorten.
        let action = timing.as_ref().map_or(0.0, shot_action);
        let floor = if settings.busy_through_action { action } else { 0.0 };
        Some(Automatic {
            skill: row.skill,
            interval: interval.max(floor),
            plain: interval,
            action,
        })
    }

    pub(in crate::zone) async fn cast_automatic(&mut self, caster: EntityId, skill: u32, target: EntityId) {
        self.request_cast(caster, Input::automatic(skill, target)).await;
    }

    /// SKS-039 (Q-2565): whether `input`, a `SkillCast` of `player`'s, may be held behind its
    /// automatic cast `automatic`: the player's class is in `skills.queue_classes`, and the skill
    /// is a main one, not `no_queue`, not the automatic skill (the one being cast) and not cooling
    /// down; no cast of the player's own is in progress (that one is `busy` as before).
    pub(in crate::zone) fn holdable(&self, player: &Resident, input: Input, automatic: Automatic) -> bool {
        let Some(skill) = self.skill_row(input.skill) else {
            return false;
        };
        let slot = input.slot(&skill);
        let casting = player.casts.main.map(|cast| cast.input);
        self.simulation
            .skills
            .queue_classes
            .contains(&player.character.class)
            && !input.familiar
            && slot == CastSlot::Main
            && !skill.flags.contains(SkillFlag::NoQueue)
            && input.skill != automatic.skill
            && casting.is_none_or(|cast| cast.automatic && cast.skill != input.skill)
            && !self.cooling_down(&player.skill_timers, input.skill, &skill, slot)
    }

    /// SKS-039 (Q-2565): the interval a skill held behind an automatic cast counts from that
    /// cast's start: its own cast time (`skill_timing`, SKS-034) + `skills.auto_attack_gap`,
    /// divided by the `attack_speed` modifier.
    pub(in crate::zone) fn held_interval(&self, player: &Resident, input: Input) -> f64 {
        let duration = self.skill_row(input.skill).map_or(0.0, |skill| {
            self.skill_timing(&EntityRef::Player(player), &skill).duration
        });
        (duration + self.simulation.skills.auto_attack_gap) / super::factor(player, "attack_speed")
    }

    /// SKS-039 (Q-2565): the held skill starts instead of the next automatic cast, at the moment
    /// being handled: every check of SKS-031 runs now; a refusal answers with its code and the
    /// request's `seq`, and auto-attack goes on.
    pub(in crate::zone) async fn cast_held(&mut self, caster: EntityId, input: Input) {
        let _ = self.request_cast(caster, input).await;
    }

    /// SKS-039 (Q-2565): a held skill that was dropped or replaced is answered `busy`, with its
    /// request's `seq`.
    pub(in crate::zone) fn held_dropped(&mut self, caster: EntityId, input: Input) {
        self.skill_failed(caster, input, None, SkillCode::Busy.into());
    }

    pub(super) fn flight_speed(
        &self,
        source: &EntityRef<'_>,
        skill: &crate::data::skills::Skill<'_>,
        power: Option<u8>,
    ) -> f64 {
        let args = [
            self.skill_caster_view(source),
            super::row_view(skill.columns()),
            power.map_or(Value::Nil, |power| Value::Int(power.into())),
        ];
        self.rules
            .call_override("skill_flight_speed", &args)
            .and_then(|result| result.as_real())
            .unwrap_or(f64::from(skill.flight_speed))
    }
}

/// A main cast of skill 1 by `caster` in flight until `ready`, for the flight tests.
#[cfg(test)]
pub(super) fn test_flight(caster: EntityId, id: u32, ready: u64) -> Flight {
    Flight {
        cast: Cast {
            caster,
            id,
            input: Input::automatic(1, caster),
            target: Some(caster),
            point: None,
            slot: CastSlot::Main,
            started_at: [0.0; 3],
            ready: 1,
            due: None,
            duration: 0.0,
            began_silenced: false,
            lost_target: false,
            target_seen: None,
            began_reach: None,
        },
        ready,
        origin: [0.0; 3],
        source: Value::Nil,
        character: None,
        session: None,
        cooldown: None,
        mp_on_effect: 0,
        landing_cost: None,
        fired: 0,
        offset: Duration::ZERO,
        speed: 0.0,
        first_hit: None,
        straight: None,
    }
}

/// SKS-039: the automatic cast of a player's matching `skills.auto_attack` row and its intervals.
#[derive(Clone, Copy, Debug)]
pub(in crate::zone) struct Automatic {
    pub(in crate::zone) skill: u32,
    /// The interval behind a shot whose action plays to its end: (cast time + gap) ÷ attack
    /// speed, and with `skills.busy_through_action` never shorter than the shot's own action
    /// (Q-2543).
    pub(in crate::zone) interval: f64,
    /// The plain interval, (cast time + gap) ÷ attack speed: behind a shot that was refused, or
    /// cancelled before its fire (Q-2553).
    pub(in crate::zone) plain: f64,
    /// The shot's own action, its cast time × `fire_at` + `fire_delay` + `action_time`: a skill
    /// held behind it never starts before that has run from the shot's start (Q-2565).
    pub(in crate::zone) action: f64,
}

/// How a run of what falls due between ticks takes its moments (SKS-034, Q-2534, Q-2553).
///
/// Tokio wakes a timer on the first millisecond of its wheel at or after the deadline, and a
/// virtual clock (a replay's, a played sequence's, specs/61) moves in steps, so the zone can wake
/// after the moment it waits for: what fell due while it waited still happens at its own moment.
#[derive(Clone, Copy, Debug)]
pub(in crate::zone) enum DueRun {
    /// Under manual ticks, the test clock's moment (`CombatTestCommand::FireDue`): what is due by
    /// then happens at it.
    #[cfg_attr(
        not(feature = "test-hooks"),
        expect(dead_code, reason = "only the test hooks' `FireDue` runs it")
    )]
    Test(Instant),
    /// The zone's timer woke at `woke`, the zone having waited since `since`: what fell due while
    /// it waited happens at its own moment; what fell due while it was busy, right after: now.
    Timer { since: Instant, woke: Instant },
    /// Before a command, or a tick whose boundary is `before`, that the zone takes after waiting
    /// since `since`: what fell due while it waited, before `before`, happens first, at its own
    /// moment; a client step's request at or after that moment comes after it (Q-2553). What fell
    /// due while the zone was busy is left to the timer or the tick.
    Waited { since: Instant, before: Instant },
}

impl DueRun {
    /// The moment at which what is due at `due` happens in this run (`None`: not in this run,
    /// and nothing due later is either).
    pub(in crate::zone) fn moment(self, due: Instant) -> Option<Instant> {
        match self {
            Self::Test(now) => (due <= now).then_some(now),
            Self::Timer { since, woke } => {
                let now = Instant::now();
                if due > now {
                    None
                } else if since <= due && due <= woke {
                    Some(due)
                } else {
                    Some(now)
                }
            }
            Self::Waited { since, before } => {
                (since <= due && due < before && due <= Instant::now()).then_some(due)
            }
        }
    }
}

/// The longest time from a cast's start to its fire: the 60 s cast time and the 5 s `fire_delay`
/// (SKS-034, Q-2390).
const FIRE_MAX: f64 = 65.0;

/// The shortest time from a main cast's request to its fire, when it has a cast time: 0.05 s
/// (SKS-034, Q-2534), as a strike at the very start (`fire_at` 0) has.
const FIRE_MIN: f64 = 0.05;

/// SKS-039 (Q-2543): an automatic shot's own action, the lower bound of its interval under
/// `skills.busy_through_action`: its cast time × `fire_at` + `fire_delay` + `action_time`
/// (SKS-034), unrounded.
fn shot_action(timing: &super::checks::Timing) -> f64 {
    timing.duration * timing.fire_at + timing.fire_delay + timing.action_time
}

/// The ticks after the current one at which a cast that started `offset` after the current
/// tick's boundary has run `time` seconds: the first boundary at or after that moment, never
/// rounded down, and at least one (SKS-034, Q-2367). A cast a tick starts has offset zero. A
/// moment over a boundary by less than 10 µs, or by less than a millionth of its time, counts as
/// on it, as every count of seconds in ticks does (SKS-039, Q-2435): so 0.15 s, even from an f32
/// column, is 3 ticks at 20 Hz. The time is at most [`FIRE_MAX`]: a 60 s cast time and a 5 s
/// `fire_delay` (SKS-034, Q-2390).
fn ticks_after(offset: Duration, time: f64, hz: u16) -> u64 {
    crate::zone::npc::ticks(offset.as_secs_f64() + time.clamp(0.0, FIRE_MAX), hz).max(1)
}

/// The ticks after the fire's tick at which `time` seconds after a fire `offset` into it have
/// run (SKS-038 landing, SKS-034 pause; SKC-052, Q-2373): [`ticks_after`] for a time above 0,
/// never shorter than the time; 0 when there is no time. With offset zero it is [`ticks`].
pub(super) fn ticks_after_fire(offset: Duration, time: f64, hz: u16) -> u64 {
    if time > 0.0 {
        ticks_after(offset, time, hz)
    } else {
        0
    }
}

/// `SkillFire.landing`: the seconds from the fire's own moment, `offset` into its tick, to the
/// landing `ticks` boundaries after that tick (specs/32 "from now"; SKC-052, Q-2373), within
/// 0 – 60 s. A landing at the fire is 0.
fn landing_seconds(ticks: u64, offset: Duration, hz: u16) -> f32 {
    if ticks == 0 {
        return 0.0;
    }
    (seconds(ticks, hz) - offset.as_secs_f32()).clamp(0.0, 60.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zone::skills::{Flights, ticks};

    fn flight(caster: EntityId, id: u32) -> Flight {
        Flight {
            cast: Cast {
                caster,
                id,
                input: Input::automatic(1, caster),
                target: Some(caster),
                point: None,
                slot: CastSlot::Main,
                started_at: [0.0; 3],
                ready: 1,
                due: None,
                duration: 0.0,
                began_silenced: false,
                lost_target: false,
                target_seen: None,
                began_reach: None,
            },
            ready: 50,
            origin: [0.0; 3],
            source: Value::Nil,
            character: None,
            session: None,
            cooldown: None,
            mp_on_effect: 0,
            landing_cost: None,
            fired: 0,
            offset: Duration::ZERO,
            speed: 0.0,
            first_hit: None,
            straight: None,
        }
    }

    fn waiting(skill: u32, slot: CastSlot) -> Cast {
        Cast {
            caster: 7,
            id: skill,
            input: Input::automatic(skill, 7),
            target: None,
            point: None,
            slot,
            started_at: [0.0; 3],
            ready: 40,
            due: None,
            duration: 2.0,
            began_silenced: false,
            lost_target: false,
            target_seen: None,
            began_reach: None,
        }
    }

    /// SKS-034 (Q-2367): a cast counts its time from its arrival within the tick, and fires on
    /// the first boundary at or after arrival + time, never rounded down; at a boundary it is
    /// ⌈time × hz⌉ ticks, and always at least one.
    #[test]
    fn sks_034_q_2367_the_fire_tick_counts_from_the_arrival_within_the_tick() {
        let ms = Duration::from_millis;
        // On the boundary: 0.75 s is 15 ticks, 0.733 s rounds up to 15, 0.55 s and 0.15 s from an
        // f32 column are 11 and 3 (their representation is not a tick).
        assert_eq!(ticks_after(Duration::ZERO, 0.75, 20), 15);
        assert_eq!(ticks_after(Duration::ZERO, 0.733, 20), 15);
        assert_eq!(ticks_after(Duration::ZERO, 0.55, 20), 11);
        assert_eq!(ticks_after(Duration::ZERO, 0.275, 20), 6);
        assert_eq!(ticks_after(Duration::ZERO, f64::from(0.15_f32), 20), 3);
        // Part-way in: 17 ms + 0.75 s is past boundary 15, so 16; 50 ms on is boundary 1 + 15.
        assert_eq!(ticks_after(ms(17), 0.75, 20), 16);
        assert_eq!(ticks_after(ms(1), 0.733, 20), 15);
        assert_eq!(ticks_after(ms(18), 0.733, 20), 16);
        assert_eq!(ticks_after(ms(49), 0.05, 20), 2);
        assert_eq!(ticks_after(ms(50), 0.75, 20), 16);
        // A late command (the tick overdue) counts the whole wait.
        assert_eq!(ticks_after(ms(120), 0.75, 20), 18);
        // At least one tick: a strike at the start (fire_at 0), on a boundary or not.
        assert_eq!(ticks_after(Duration::ZERO, 0.0, 20), 1);
        assert_eq!(ticks_after(ms(30), 0.0, 20), 1);
        // Another rate: 1/30 s ticks; 0.1 s is 3 ticks on the boundary, 4 from 1 ms in.
        assert_eq!(ticks_after(Duration::ZERO, 0.1, 30), 3);
        assert_eq!(ticks_after(ms(1), 0.1, 30), 4);
        // Out-of-range times stay within the 65 s bound (a 60 s cast time and a 5 s
        // `fire_delay`, Q-2390) and never wrap.
        assert_eq!(ticks_after(Duration::ZERO, f64::NAN, 20), 1);
        assert_eq!(ticks_after(Duration::ZERO, 65.0, 20), 1_300);
        assert_eq!(ticks_after(Duration::ZERO, 1e9, 20), 1_300);
        assert_eq!(ticks_after(Duration::MAX, 60.0, u16::MAX), u64::MAX);
    }

    /// SKC-052, SKS-034, SKS-038 (Q-2373): what follows a fire counts from the fire's own moment
    /// and is never shorter than its time: the first boundary at or after fire + time. A fire on
    /// the boundary keeps [`ticks`]; no time is no wait. `SkillFire.landing` is the time from the
    /// fire's own moment to that boundary, never below the flight time.
    #[test]
    fn skc_052_q_2373_landing_and_pause_count_from_the_fire_moment() {
        let ms = Duration::from_millis;
        for time in [
            0.0,
            0.01,
            0.05,
            0.5,
            0.733,
            1.0,
            f64::from(0.15_f32),
            60.0,
            f64::NAN,
        ] {
            assert_eq!(
                ticks_after_fire(Duration::ZERO, time, 20),
                ticks(time, 20),
                "{time}"
            );
        }
        assert_eq!(ticks_after_fire(ms(17), 0.0, 20), 0);
        assert_eq!(ticks_after_fire(ms(17), 1.0, 20), 21);
        assert_eq!(ticks_after_fire(ms(50), 1.0, 20), 21);
        assert_eq!(ticks_after_fire(ms(51), 1.0, 20), 22);
        assert_eq!(ticks_after_fire(ms(17), 0.5, 20), 11);
        assert_eq!(ticks_after_fire(ms(1), 0.01, 20), 1);

        assert_eq!(landing_seconds(0, ms(17), 20), 0.0);
        assert_eq!(landing_seconds(20, Duration::ZERO, 20), 1.0);
        let landing = landing_seconds(21, ms(17), 20);
        assert!((landing - 1.033).abs() < 1e-5 && landing >= 1.0, "{landing}");
        assert_eq!(landing_seconds(u64::MAX, Duration::ZERO, 20), 60.0);
        assert_eq!(landing_seconds(1, ms(120), 20), 0.0);
    }

    /// SKS-034, SKS-037 (Q-2534): what a fire times (its cooldowns, a status's end) counts from
    /// the fire's own moment and ends on the first boundary at or after it + its time, never
    /// shorter. On the boundary it is [`ticks`] as before; no time is no wait.
    #[test]
    fn sks_034_q_2534_timers_count_from_the_fire_moment() {
        let ms = Duration::from_millis;
        for time in [
            0.0,
            0.01,
            0.05,
            0.5,
            1.0,
            f64::from(0.51_f32),
            86_400.0,
            f64::NAN,
            -1.0,
        ] {
            assert_eq!(ticks_from(Duration::ZERO, time, 20), ticks(time, 20), "{time}");
        }
        assert_eq!(ticks_from(ms(17), 1.0, 20), 21);
        assert_eq!(ticks_from(ms(17), 0.5, 20), 11);
        assert_eq!(ticks_from(ms(17), f64::from(0.51_f32), 20), 11);
        assert_eq!(ticks_from(ms(40), f64::from(0.51_f32), 20), 11);
        assert_eq!(ticks_from(ms(45), f64::from(0.51_f32), 20), 12);
        assert_eq!(ticks_from(ms(1), 0.01, 20), 1);
        assert_eq!(ticks_from(ms(1), 60.0, 20), 1_201);
        // A fire a period late (a busy zone) counts the whole wait.
        assert_eq!(ticks_from(ms(50), 0.5, 20), 11);
        assert_eq!(ticks_from(ms(120), 0.5, 20), 13);
        assert_eq!(ticks_from(ms(17), 0.0, 20), 0);
        assert_eq!(ticks_from(ms(17), f64::NAN, 20), 0);
        assert_eq!(ticks_from(ms(17), -1.0, 20), 0);
        // Another rate: 1/30 s ticks; 0.1 s from 1 ms in is 4.
        assert_eq!(ticks_from(ms(1), 0.1, 30), 4);
    }

    /// SKS-038: a `ProjectileHit` is the skill request that reports a flight's landing.
    #[test]
    fn sks_038_a_projectile_hit_message_is_a_hit_report() {
        let report = ProjectileHit {
            cast: 12,
            target: Some(30),
            point: [1.0, 2.0, 3.0],
            projectile: 2,
        };
        let Some(Request::Hit(hit)) = Request::from_client(&ClientMessage::ProjectileHit(report.clone()))
        else {
            panic!("a ProjectileHit is a hit report");
        };
        assert_eq!(hit, report);
    }

    /// SKS-034, WLD-080 (Q-1261): swings pause while a main cast is casting, and after fire until
    /// the tick its action ends, that tick itself no longer paused; a waiting background cast
    /// does not pause them. A manual cast's pause holds automatic casts too (Q-2390).
    #[test]
    fn sks_034_swings_pause_while_casting_and_until_the_action_end_tick() {
        let mut casts = Casts::default();
        assert!(!casts.swings_paused(0, false));
        casts.background.push(waiting(5, CastSlot::Background));
        assert!(!casts.swings_paused(0, false));
        casts.main = Some(waiting(4, CastSlot::Main));
        assert!(casts.swings_paused(0, false) && casts.swings_paused(100, false));
        assert!(casts.swings_paused(0, true) && casts.swings_paused(100, true));
        casts.main = None;
        casts.action_until = 10;
        assert!(casts.swings_paused(0, false) && casts.swings_paused(9, false));
        assert!(casts.swings_paused(9, true));
        assert!(!casts.swings_paused(10, false) && !casts.swings_paused(11, false));
        assert!(!casts.swings_paused(10, true));
    }

    /// SKS-034 (Q-2435): an automatic cast's own pause after fire holds basic strikes until its
    /// action ends, never the next automatic cast; the next one ends what is left of it.
    #[test]
    fn sks_034_q_2435_an_automatic_cast_s_own_pause_never_holds_the_next_one() {
        let mut casts = Casts {
            shot_until: 10,
            ..Casts::default()
        };
        assert!(casts.swings_paused(9, false));
        assert!(!casts.swings_paused(9, true));
        assert!(!casts.swings_paused(10, false));
        casts.end_shot();
        assert!(!casts.swings_paused(5, false));
        // An early action end ends it as it ends a manual cast's.
        casts.shot_until = 10;
        casts.end_action();
        assert!(!casts.swings_paused(5, false));
    }

    /// SKS-034 (Q-2289): the action ending early ends only the pause after fire; a main cast still
    /// casting keeps pausing swings.
    #[test]
    fn sks_034_q_2289_an_early_action_end_ends_only_the_pause_after_fire() {
        let mut casts = Casts {
            action_until: 10,
            ..Casts::default()
        };
        casts.end_action();
        assert!(!casts.swings_paused(5, false));
        casts.main = Some(waiting(4, CastSlot::Main));
        casts.action_until = 10;
        casts.end_action();
        assert!(casts.swings_paused(5, false) && casts.swings_paused(20, false));
    }

    /// SKS-031 step 5: a cast of the skill waiting in either slot is pending; another skill's is
    /// not.
    #[test]
    fn sks_031_a_cast_of_the_skill_waiting_in_either_slot_is_pending() {
        let mut casts = Casts::default();
        assert!(!casts.pending(4));
        casts.main = Some(waiting(4, CastSlot::Main));
        assert!(casts.pending(4) && !casts.pending(5));
        casts.main = None;
        casts.background.push(waiting(5, CastSlot::Background));
        assert!(casts.pending(5) && !casts.pending(4) && !casts.pending(6));
    }

    #[test]
    fn sks_130_seventeenth_landing_for_a_caster_lands_at_fire() {
        let mut pending = Flights::default();
        for id in 0..16 {
            let next = flight(1, id);
            assert_eq!(pending.landing_tick(&next, 1), 50);
            pending.insert(next);
        }
        assert_eq!(pending.landing_tick(&flight(1, 16), 1), 1);
        assert_eq!(pending.landing_tick(&flight(2, 16), 1), 50);
    }

    #[test]
    fn sks_130_twenty_thousand_and_first_zone_landing_lands_at_fire() {
        let mut pending = Flights::default();
        for id in 0..20_000 {
            let next = flight(id / 16, id);
            assert_eq!(pending.landing_tick(&next, 1), 50);
            pending.insert(next);
        }
        assert_eq!(pending.landing_tick(&flight(20_000, 20_000), 1), 1);
    }
}
