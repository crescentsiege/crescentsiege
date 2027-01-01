use std::collections::BTreeMap;

use cs_formats::table::Value as Cell;
use cs_proto::{EntityId, SkillCode, SkillHit, SkillHitResult};
use cs_script::Value;
use tracing::debug;

use crate::{
    data::skills::{
        Affects, EffectCenter, EffectKind, EffectStat, HitMode, Skill, SkillEffect, SkillFlag, StatusEnd,
    },
    net::LandingReplies,
    zone::{
        Placement, Zone,
        entity::{EntityRef, Vitals},
        inventory::WearEvent,
        kills::KillCause,
        npc::{Npc, combat, death},
        rules::{EntityView, HitGrade, StrikeKind},
    },
};

use super::{
    checks::Relation,
    distance,
    flight::Flight,
    row_view,
    statuses::{EffectSource, Modifier, PendingStatus, Schedule},
};

const RECIPIENTS_MAX: usize = 256;

/// Whether `effect` lands on an area: a radius above 0, unless the ground cast met an enemy and
/// lands on it alone (SKS-038, Q-2464).
fn area(flight: &Flight, effect: &SkillEffect<'_>) -> bool {
    effect.radius > 0.0 && flight.first_hit.is_none()
}

struct Entry {
    target: EntityId,
    before: Vitals,
    result: Option<SkillHitResult>,
    strike_failed: bool,
}

impl Entry {
    fn wire(self, after: Vitals) -> SkillHit {
        let delta =
            |a, b| (i64::from(b) - i64::from(a)).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        SkillHit {
            target: self.target,
            result: self.result.unwrap_or(SkillHitResult::Hit),
            hp: delta(self.before.hp, after.hp),
            mp: delta(self.before.mp, after.mp),
            hp_pct: after.hp_percent(),
        }
    }

    fn record(&mut self, next: SkillHitResult) {
        let precedence = |result| match result {
            SkillHitResult::Immune => 5,
            SkillHitResult::Refused => 4,
            SkillHitResult::Resisted => 3,
            SkillHitResult::Critical => 2,
            SkillHitResult::Hit => 1,
            _ => 0,
        };
        if self
            .result
            .is_none_or(|current| precedence(next) > precedence(current))
        {
            self.result = Some(next);
        }
    }
}

struct Application {
    grade: HitGrade,
    damage: combat::Damage,
    heal_hp: u32,
    heal_mp: u32,
}

#[derive(Default)]
struct Landing {
    entries: Vec<Entry>,
    deaths: Vec<(EntityId, KillCause)>,
    any_strike: bool,
    any_strike_hit: bool,
    failure: Option<SkillCode>,
    warps: BTreeMap<EntityId, Placement>,
    extended: bool,
    choices: Vec<u16>,
    /// An effect of the cast took hold on a target: its result there was `hit` or `critical`
    /// (not `miss`, `immune`, `refused` or `resisted`), for `skill_cost.on_effect` (Q-2375); a
    /// status on an NPC other than a familiar never does (Q-2438).
    took_hold: bool,
}

impl Zone {
    /// Lands the flight: at its fire when `fired_now`, else on the current tick or a hit report.
    /// A landing at the fire happens at the fire's own moment, `flight.offset` into the tick, and
    /// what it times (a status's end and periodic ticks, a guard's lifetime) counts from there
    /// (SKS-034, Q-2534); any other landing counts from the tick's boundary.
    pub(super) async fn apply_effects(&mut self, flight: Flight, fired_now: bool) {
        self.landing_moment = if fired_now {
            flight.offset
        } else {
            std::time::Duration::ZERO
        };
        let straight = flight.straight.map(|_| (flight.cast, flight.cooldown));
        let strikes = self.land_flight(flight, fired_now).await;
        self.landing_moment = std::time::Duration::ZERO;
        // SKS-037, SKS-038 (Q-2650): a straight shot's projectile counts toward its cast's strikes.
        if let Some((cast, cooldown)) = straight {
            self.end_straight(cast, cooldown, strikes);
        }
    }

    /// Lands the flight; returns whether a strike was resolved and whether one hit (SKS-037).
    async fn land_flight(&mut self, flight: Flight, fired_now: bool) -> (bool, bool) {
        // SKS-036 (Q-2465): costs held for the landing are checked and taken first.
        let Some(landing_paid) = self.take_landing_cost(&flight).await else {
            // Q-2650: a straight shot that can no longer pay ends its other projectiles too.
            if flight.straight.is_some() {
                self.drop_straight(flight.cast.id);
            }
            return (false, false);
        };
        // SKS-036, SKS-038 (Q-2650): a straight shot's costs are the cast's, once: the first projectile that
        // lands took them for all.
        if flight.straight.is_some() && flight.landing_cost.is_some() {
            self.flights.settle(flight.cast.id, true, false);
        }
        // SKS-039 (Q-2436): a shot whose target was lost lands where the target last was and
        // hits nothing.
        if flight.cast.lost_target {
            self.send_landing_vitals(flight.cast.caster, landing_paid);
            self.send_skill_effect(flight.cast, None, false, &[]);
            return (false, false);
        }
        let simulation = self.simulation.clone();
        let Some(skill) = simulation
            .data
            .skills
            .skills
            .as_ref()
            .and_then(|skills| skills.get(flight.cast.input.skill))
        else {
            return (false, false);
        };
        let caster = flight.cast.caster;
        let effects = || {
            simulation
                .data
                .skills
                .effects
                .iter()
                .flat_map(|table| table.for_skill(skill.id))
        };
        let pending_dismissal = effects()
            .filter(|effect| effect.kind == EffectKind::Familiar)
            .find_map(|effect| self.familiar_effect_dismissal(caster, effect.familiar_action?));
        let mut dismissal = if let Some((id, reason)) = pending_dismissal {
            match self.save_companion_dismissal(id, reason).await {
                Ok(record) => Some((id, reason, record)),
                Err(_) => {
                    self.skill_failed(
                        caster,
                        flight.cast.input,
                        Some(flight.cast.id),
                        SkillCode::Other.into(),
                    );
                    return (false, false);
                }
            }
        } else {
            None
        };
        let source = EffectSource {
            entity: Some(caster),
            character: flight.character,
            view: combat::view(self, caster).or_else(|| EntityView::from_value(flight.source.clone())),
        };
        let (landing, replies) = LandingReplies::collect(|| {
            if fired_now {
                self.end_statuses(caster, StatusEnd::Attack);
                self.end_statuses(caster, StatusEnd::Cast);
            }
            self.land(&flight, &skill, &source)
        });
        let strikes = (landing.any_strike, landing.any_strike_hit);
        let entries: Vec<_> = landing
            .entries
            .into_iter()
            .filter_map(|entry| {
                let after = self.entity_ref(entry.target)?.vitals();
                Some(entry.wire(after))
            })
            .collect();
        self.flush_familiar_wear().await;
        // Q-2389: the held-back mp is taken after the entries are read (a caster that is also a
        // target shows the landing's own change) and sent just before the `SkillEffect`.
        if landing.took_hold {
            self.take_on_effect_mp(&flight).await;
            // Q-2650: a straight shot's held mana is the cast's, taken once.
            if flight.straight.is_some() && flight.mp_on_effect > 0 {
                self.flights.settle(flight.cast.id, false, true);
            }
        }
        self.send_landing_vitals(caster, landing_paid);
        self.send_skill_effect(flight.cast, flight.projectile(), false, &entries);
        replies.send();
        for list in landing.choices {
            self.open_form_choice(caster, flight.cast.input.skill, list);
        }
        if let Some(code) = landing.failure {
            self.skill_failed(caster, flight.cast.input, Some(flight.cast.id), code.into());
        }
        // SKS-037 (Q-2650): a straight shot's strikes are judged after its last projectile ([`Self::end_straight`]).
        if flight.straight.is_none()
            && self.simulation.skills.miss_resets_cooldown
            && landing.any_strike
            && !landing.any_strike_hit
        {
            self.reset_missed_cooldown(flight.cast.caster, flight.cast.id, flight.cooldown);
        }
        for effect in effects() {
            match effect.kind {
                EffectKind::Familiar => {
                    if let Some(action) = effect.familiar_action {
                        let replaced = action == crate::data::skills::FamiliarAction::Summon;
                        let committed = dismissal.take_if(|(_, reason, _)| {
                            replaced == (*reason == cs_proto::CompanionGoneReason::Replaced)
                        });
                        let already_replaced = committed.is_some() && replaced;
                        if let Some((id, reason, record)) = committed {
                            self.publish_companion_dismissal(id, reason, record);
                        }
                        if replaced {
                            self.summon_familiar(caster, already_replaced).await;
                        }
                    }
                }
                EffectKind::Summon => {
                    if let Some(kind) = effect.companion {
                        self.summon_guard(caster, kind, effect.duration);
                    }
                }
                _ => {}
            }
        }
        for (target, cause) in landing.deaths {
            if matches!(cause, KillCause::Skill { .. }) {
                death::kill_from_effect(target, &source, cause, self).await;
            } else {
                death::kill(target, None, cause, self).await;
            }
        }
        for (target, destination) in landing.warps {
            if self.residents.get(&target).is_some_and(|player| player.alive()) {
                // WAR-103 (Q-2410): a skill's landing is no warp and pays no castle entry fee.
                let _ = self
                    .place(target, destination, super::super::ZoneEntry::Free)
                    .await;
            }
        }
        strikes
    }

    /// SKS-110 `skill_cost.on_effect` (Q-2375): the cast's `mp`, checked before it fired, is
    /// taken once, at the landing where an effect first took hold on a target, from the caster
    /// still in the zone (a dead caster there pays). Mana spent meanwhile leaves it at 0 and the
    /// effect stands (Q-2389). The caster's own vitals update goes after its `SkillFire` and just
    /// before the cast's `SkillEffect` (Q-2389).
    async fn take_on_effect_mp(&mut self, flight: &Flight) {
        if flight.mp_on_effect == 0 {
            return;
        }
        let cost = super::checks::Cost {
            mp: flight.mp_on_effect,
            ..Default::default()
        };
        if let Ok(true) = self.pay_skill_cost(flight.cast.caster, cost, None).await
            && let Some(player) = self.residents.get(&flight.cast.caster)
        {
            player.send_vitals(None);
        }
    }

    /// SKS-036 `skill_cost.at_landing` (Q-2465): the costs a cast with a flight held for its
    /// landing are checked again and taken from the caster; `Some(true)` when a player's hp or mp
    /// changed, whose vitals the caller sends just before the `SkillEffect`. A caster gone or dead
    /// by then pays nothing and the landing goes on. One who can no longer pay gets `SkillFailed`
    /// with the check's code, the cast's `SkillEffect` goes out with no entries, and `None` ends
    /// the landing there, with no effect.
    async fn take_landing_cost(&mut self, flight: &Flight) -> Option<bool> {
        let Some(cost) = flight.landing_cost else {
            return Some(false);
        };
        let caster = flight.cast.caster;
        let payable = match self.entity_ref(caster).filter(|entity| entity.alive()) {
            None => return Some(false),
            Some(source) => self.cost_payable(&source, &cost, None),
        };
        let paid = match payable {
            Ok(()) => {
                self.pay_skill_cost(caster, cost, flight.cast.input.item_place)
                    .await
            }
            Err(code) => Err(code.into()),
        };
        match paid {
            Ok(paid) => Some(paid),
            Err(failure) => {
                self.skill_failed(caster, flight.cast.input, Some(flight.cast.id), failure);
                self.send_skill_effect(flight.cast, flight.projectile(), false, &[]);
                None
            }
        }
    }

    fn send_landing_vitals(&self, caster: EntityId, paid: bool) {
        if paid && let Some(player) = self.residents.get(&caster) {
            player.send_vitals(None);
        }
    }

    fn land(&mut self, flight: &Flight, skill: &Skill<'_>, source: &EffectSource) -> Landing {
        let simulation = self.simulation.clone();
        let mut landing = Landing::default();
        let mut indices = BTreeMap::<EntityId, usize>::new();
        let max = if skill.max_targets == 0 {
            RECIPIENTS_MAX
        } else {
            usize::from(skill.max_targets).min(RECIPIENTS_MAX)
        };
        for effect in simulation
            .data
            .skills
            .effects
            .iter()
            .flat_map(|table| table.for_skill(flight.cast.input.skill))
        {
            if effect.kind == EffectKind::Choice {
                if let Some(list) = effect.choice_list {
                    landing.choices.push(list);
                }
                continue;
            }
            let mut selected = 0;
            for target in self.effect_targets(flight, skill, &effect) {
                let index = match indices.get(&target).copied() {
                    Some(index) => index,
                    None if indices.len() == RECIPIENTS_MAX => continue,
                    None => {
                        let Some(before) = self.entity_ref(target).map(|entity| entity.vitals()) else {
                            continue;
                        };
                        let index = landing.entries.len();
                        indices.insert(target, index);
                        landing.entries.push(Entry {
                            target,
                            before,
                            result: None,
                            strike_failed: false,
                        });
                        index
                    }
                };
                selected += 1;
                if let Some(entry) = landing.entries.get_mut(index)
                    && !(effect.after_hit && entry.strike_failed)
                {
                    let mut result = SkillHitResult::Hit;
                    if matches!(
                        effect.kind,
                        EffectKind::Strike | EffectKind::Spell | EffectKind::OverTime
                    ) && let Some(application) =
                        self.resolve_skill_application(flight, skill, &effect, target)
                    {
                        let strike = effect.kind == EffectKind::Strike;
                        let missed = application.grade == HitGrade::Miss;
                        let (hit, lost) = self.land_vitals(
                            flight,
                            target,
                            &effect,
                            application,
                            source,
                            &mut landing.deaths,
                        );
                        result = hit;
                        if strike {
                            entry.strike_failed |= lost == 0 || missed;
                            landing.any_strike = true;
                            landing.any_strike_hit |= !missed;
                        }
                    }
                    let additional = match effect.kind {
                        EffectKind::Status | EffectKind::Transform => {
                            Some(self.land_status(flight, skill, &effect, target, source))
                        }
                        EffectKind::OverTime
                            if effect.total != 0
                                && self.entity_ref(target).is_some_and(|entity| entity.alive()) =>
                        {
                            Some(self.land_status(flight, skill, &effect, target, source))
                        }
                        EffectKind::Cure => {
                            self.cure_statuses(target, &effect);
                            None
                        }
                        EffectKind::Resurrect => {
                            let revival = self
                                .effect_args(flight, skill, &effect, target)
                                .ok_or(SkillCode::BadTarget)
                                .and_then(|args| self.resurrect(target, &effect, args));
                            Some(revival.map(|()| SkillHitResult::Hit))
                        }
                        EffectKind::Warp => {
                            if let std::collections::btree_map::Entry::Vacant(entry) =
                                landing.warps.entry(target)
                            {
                                if let Some(destination) =
                                    self.skill_warp_destination(flight, target, &effect)
                                {
                                    entry.insert(destination);
                                } else {
                                    result = SkillHitResult::Refused;
                                }
                            }
                            None
                        }
                        EffectKind::Taunt => {
                            if let Some(caster) = source.present(self) {
                                self.taunt_npc(target, caster);
                            }
                            None
                        }
                        EffectKind::Wear => {
                            self.wear_items(target, WearEvent::Skill, effect.amount.unsigned_abs());
                            None
                        }
                        EffectKind::Script => Some(self.land_script(
                            flight,
                            skill,
                            &effect,
                            target,
                            source,
                            &mut landing.deaths,
                        )),
                        EffectKind::Extend => {
                            if target == flight.cast.caster
                                && let Some(instance) = flight.cast.input.status
                            {
                                if !landing.extended
                                    && let Err(code) = self.check_extension(target, Some(instance))
                                {
                                    landing.failure.get_or_insert(code);
                                    result = SkillHitResult::Refused;
                                } else {
                                    self.extend_status(target, instance, &effect);
                                    landing.extended = true;
                                }
                            }
                            None
                        }
                        _ => None,
                    };
                    match additional {
                        Some(Ok(SkillHitResult::Hit)) | None => {}
                        Some(Ok(hit)) => result = hit,
                        Some(Err(code)) => {
                            result = SkillHitResult::Refused;
                            if !area(flight, &effect) {
                                landing.failure.get_or_insert(code);
                            }
                        }
                    }
                    debug!(
                        cast = flight.cast.id,
                        skill = skill.id,
                        effect_order = effect.order,
                        kind = ?effect.kind,
                        status = effect.status,
                        caster = %flight.cast.caster,
                        %target,
                        ?result,
                        refusal = ?additional.and_then(Result::err),
                        "skill effect target resolved"
                    );
                    // SKS-110 `skill_cost.on_effect` (Q-2438): a status that lands on an NPC other than a familiar
                    // never takes hold for the cost, whatever its `npc_effect`; it is still held and its entry still
                    // says `hit`. On a player or a familiar it does, and a spell or strike counts on any target.
                    let status_on_npc = matches!(effect.kind, EffectKind::Status | EffectKind::Transform)
                        && self
                            .npcs
                            .entities
                            .get(&target)
                            .is_some_and(Npc::requires_npc_effect);
                    landing.took_hold |=
                        !status_on_npc && matches!(result, SkillHitResult::Hit | SkillHitResult::Critical);
                    entry.record(result);
                }
                if selected == max {
                    break;
                }
            }
            if selected == 0 {
                debug!(
                    cast = flight.cast.id,
                    skill = skill.id,
                    effect_order = effect.order,
                    kind = ?effect.kind,
                    status = effect.status,
                    caster = %flight.cast.caster,
                    "skill effect had no eligible targets"
                );
            }
        }
        landing
    }

    fn land_vitals(
        &mut self,
        flight: &Flight,
        target: EntityId,
        effect: &SkillEffect<'_>,
        application: Application,
        source: &EffectSource,
        deaths: &mut Vec<(EntityId, KillCause)>,
    ) -> (SkillHitResult, u32) {
        let Some(entity) = self.entity_ref(target) else {
            return (SkillHitResult::Miss, 0);
        };
        let mut vitals = entity.vitals();
        let strike = effect.kind == EffectKind::Strike;
        let harmful = if effect.kind == EffectKind::Script {
            application.damage.hp != 0 || application.damage.mp != 0
        } else {
            strike || effect.amount < 0
        };
        if harmful && !self.harmful_target_allowed(flight.cast.caster, target, Some(&flight.source)) {
            return (SkillHitResult::Refused, 0);
        }
        let immune = harmful && combat::immune(self, &entity);
        // SKS-059 `struck` (Q-1607): a harmful skill of a player hostile to the target (it passed
        // harmful_target_allowed) ends its `struck` statuses, a miss included.
        if harmful
            && target != flight.cast.caster
            && flight
                .source
                .field("kind")
                .is_some_and(|kind| kind.as_str() == Some("player"))
        {
            self.end_statuses(target, StatusEnd::Struck);
        }
        let result = if immune {
            SkillHitResult::Immune
        } else {
            match application.grade {
                HitGrade::Miss => SkillHitResult::Miss,
                HitGrade::Critical => SkillHitResult::Critical,
                HitGrade::Normal | HitGrade::Success => SkillHitResult::Hit,
            }
        };
        let mut damage = application.damage;
        if harmful {
            // GM-002 `weaken` (Q-1791): an NPC caster's skill deals its damage percent of the
            // formula's hp, at least 1 when the formula gave any; before `damage_floor`.
            damage.hp = self.weakened(Some(flight.cast.caster), damage.hp);
        }
        if immune {
            damage.hp = 0;
            damage.mp = 0;
            damage.stun = 0.0;
        }
        let initial_hp = vitals.hp;
        let initial_mp = vitals.mp;
        // GM-002 (Q-1779): the hp an immortal character keeps that the hit would have taken; the
        // hit still counts it as lost.
        let mut kept = 0;
        if harmful {
            let struck = vitals.hp.saturating_sub(damage.hp);
            vitals.hp = self.damage_floor(target, struck);
            kept = vitals.hp - struck;
            vitals.mp = vitals.mp.saturating_sub(damage.mp);
        }
        if vitals.hp > 0 {
            vitals.gain(application.heal_hp, application.heal_mp);
        }
        let lost = initial_hp.saturating_sub(vitals.hp) + kept;
        let caster = source.present(self);
        let healed = vitals.hp > initial_hp || vitals.mp > initial_mp;
        self.record_last_striker(target, source.character, lost);
        // specs/32 `SelfStats.hp_source`: the entity whose attack or heal changed hp (a heal
        // names its caster too); `set_vitals` names it only when hp changed.
        combat::apply_skill_vitals(self, target, vitals, caster);
        if vitals.hp != initial_hp
            && let Some(caster) = caster
        {
            combat::push_target_hp(self, caster, target, vitals, initial_hp);
        }
        if initial_hp != 0 && vitals.hp == 0 {
            self.end_statuses(target, StatusEnd::Death);
            deaths.push((
                target,
                KillCause::Skill {
                    skill: flight.cast.input.skill,
                },
            ));
        }
        if let Some(caster) = caster
            && (damage.attacker_hp != 0 || damage.attacker_mp != 0 || damage.attacker_hp_loss != 0)
            && let Some(mut attacker) = self
                .entity_ref(caster)
                .filter(|entity| entity.alive())
                .map(|entity| entity.vitals())
        {
            let before_hp = attacker.hp;
            attacker.gain(damage.attacker_hp, damage.attacker_mp);
            attacker.hp = self.damage_floor(caster, attacker.hp.saturating_sub(damage.attacker_hp_loss));
            combat::apply_skill_vitals(self, caster, attacker, None);
            if attacker.hp != before_hp {
                combat::push_target_hp(self, caster, caster, attacker, before_hp);
            }
            if attacker.hp == 0 {
                self.end_statuses(caster, StatusEnd::Death);
                deaths.push((caster, KillCause::Other));
            }
        }
        if harmful && (strike || application.grade != HitGrade::Miss) {
            if damage.stun > 0.0 && self.residents.get(&target).is_some_and(|player| player.alive()) {
                self.apply_rule_stun(target, source.clone(), Some(flight.cast.input.skill), damage.stun);
            }
            let interrupts = self.skill_interrupts_casts(flight.cast.input.skill);
            combat::finish_skill_hit(
                self,
                target,
                caster,
                source.character,
                lost,
                damage,
                strike,
                interrupts,
            );
        }
        if healed && let Some(caster) = caster {
            self.skill_heal_notice(caster, target);
        }
        (result, lost)
    }

    fn land_status(
        &mut self,
        flight: &Flight,
        skill: &Skill<'_>,
        effect: &SkillEffect<'_>,
        target: EntityId,
        source: &EffectSource,
    ) -> Result<SkillHitResult, SkillCode> {
        let Some(status) = effect.status.and_then(|id| u16::try_from(id).ok()) else {
            return Err(SkillCode::Already);
        };
        let relation = self.relation_from(flight.cast.caster, target, Some(&flight.source));
        let beneficial = effect.beneficial.unwrap_or(relation != Relation::Enemy);
        if !beneficial && !self.harmful_target_allowed(flight.cast.caster, target, Some(&flight.source)) {
            return Ok(SkillHitResult::Refused);
        }
        let Some(entity) = self.entity_ref(target) else {
            return Err(SkillCode::Already);
        };
        let over_time = effect.kind == EffectKind::OverTime;
        let immune = combat::immune(self, &entity);
        if !over_time && !beneficial && immune {
            return Ok(SkillHitResult::Immune);
        }
        let form = if effect.kind == EffectKind::Transform {
            let form = effect.form.ok_or(SkillCode::Form)?;
            let view = combat::view(self, flight.cast.caster)
                .map_or_else(|| flight.source.clone(), |view| view.value());
            let class = view.field("class").and_then(|v| v.as_int());
            let nation = view.field("nation").and_then(|v| v.as_int());
            if let Some(Cell::List(classes)) = self.form_column(form, "classes")
                && !classes.is_empty()
                && !classes
                    .iter()
                    .any(|cell| matches!(cell, Cell::UInt(id) if i64::try_from(*id).ok() == class))
            {
                return Err(SkillCode::Form);
            }
            if let Some(Cell::UInt(required)) = self.form_column(form, "nation")
                && required != 0
                && i64::try_from(required).ok() != nation
            {
                return Err(SkillCode::Form);
            }
            Some(form)
        } else {
            None
        };
        let effect_args = || self.effect_args(flight, skill, effect, target);
        let schedule = over_time.then(|| {
            let output = effect_args().and_then(|[caster, target, skill, effect]| {
                self.rules.call_override(
                    "skill_over_time",
                    &[caster, target, skill, effect, Value::Rng(self.npcs.rng.clone())],
                )
            });
            let default_count = (effect.duration / effect.interval).floor().clamp(1.0, 10_000.0) as u16;
            let count = output
                .as_ref()
                .and_then(|v| v.field("ticks")?.as_int())
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(default_count);
            let change = output
                .as_ref()
                .and_then(|v| v.field("tick")?.as_int())
                .and_then(|n| i32::try_from(n).ok())
                .unwrap_or(effect.total / i32::from(count));
            // Table decimals are f32. Use their round-trippable decimal value so 0.05 lands at one tick at 20 Hz.
            let interval = output
                .and_then(|v| v.field("interval")?.as_real())
                .unwrap_or_else(|| {
                    effect
                        .interval
                        .to_string()
                        .parse()
                        .unwrap_or(f64::from(effect.interval))
                });
            Schedule::new(interval, count, change, effect.stat, flight.cast.id)
        });
        let output = (!over_time)
            .then(effect_args)
            .flatten()
            .and_then(|args| self.rules.call_override("status_values", &args));
        let duration = schedule
            .map(Schedule::duration)
            .or_else(|| output.as_ref().and_then(|v| v.field("duration")?.as_real()))
            .unwrap_or(f64::from(effect.duration));
        let modifiers = output
            .and_then(|v| match v.field("mods")? {
                Value::List(modifiers) => modifiers.iter().map(Modifier::from_rule).collect(),
                _ => None,
            })
            .unwrap_or_else(|| {
                effect
                    .mods()
                    .map(|m| Modifier {
                        value: m.value.to_owned(),
                        add: m.add,
                        percent: m.percent,
                        overrides: m.overrides,
                    })
                    .collect()
            });
        let status = PendingStatus {
            status,
            skill: Some(skill.id),
            item: flight.cast.input.item,
            beneficial,
            duration,
            modifiers,
            source: source.clone(),
            schedule,
            form,
            relation,
        };
        if flight.cast.caster == target
            && form.is_some_and(|form| {
                matches!(self.form_column(form, "clears_statuses"), Some(Cell::Bool(true)))
            })
        {
            self.clear_statuses(target);
        }
        if self.apply_status(target, status, area(flight, effect)) {
            if immune && schedule.is_some_and(|schedule| schedule.change < 0) {
                Ok(SkillHitResult::Immune)
            } else {
                Ok(SkillHitResult::Hit)
            }
        } else {
            Err(SkillCode::Already)
        }
    }

    fn land_script(
        &mut self,
        flight: &Flight,
        skill: &Skill<'_>,
        effect: &SkillEffect<'_>,
        target: EntityId,
        source: &EffectSource,
        deaths: &mut Vec<(EntityId, KillCause)>,
    ) -> Result<SkillHitResult, SkillCode> {
        let Some((rule, [caster, victim, skill_row, row])) =
            effect.rule.zip(self.effect_args(flight, skill, effect, target))
        else {
            return Ok(SkillHitResult::Hit);
        };
        let Some(output) = self.rules.call_override(
            rule,
            &[caster, victim, skill_row, row, Value::Rng(self.npcs.rng.clone())],
        ) else {
            return Ok(SkillHitResult::Hit);
        };
        let change = |name| {
            output
                .field(name)
                .and_then(|v| v.as_int())
                .and_then(|v| i32::try_from(v).ok())
                .unwrap_or_default()
        };
        let hp = change("hp");
        let mp = change("mp");
        let (vitals_result, _) = self.land_vitals(
            flight,
            target,
            effect,
            Application {
                grade: HitGrade::Normal,
                damage: combat::Damage {
                    hp: hp.min(0).unsigned_abs(),
                    mp: mp.min(0).unsigned_abs(),
                    ..Default::default()
                },
                heal_hp: hp.max(0) as u32,
                heal_mp: mp.max(0) as u32,
            },
            source,
            deaths,
        );
        let code = output.field("result");
        let mut result = match code.as_ref().and_then(Value::as_str) {
            Some("miss") => SkillHitResult::Miss,
            Some("critical") => SkillHitResult::Critical,
            Some("immune") => SkillHitResult::Immune,
            Some("refused") => SkillHitResult::Refused,
            Some("resisted") => SkillHitResult::Resisted,
            _ => SkillHitResult::Hit,
        };
        if matches!(vitals_result, SkillHitResult::Immune | SkillHitResult::Refused) {
            result = vitals_result;
        }
        let relation = self.relation_from(flight.cast.caster, target, Some(&flight.source));
        let beneficial = effect.beneficial.unwrap_or(relation != Relation::Enemy);
        if let Some(Value::List(statuses)) = output.field("statuses") {
            if !beneficial && !self.harmful_target_allowed(flight.cast.caster, target, Some(&flight.source)) {
                return Ok(SkillHitResult::Refused);
            }
            for status in statuses.iter().take(8) {
                let Some(entity) = self.entity_ref(target).filter(|entity| entity.alive()) else {
                    break;
                };
                if !beneficial && combat::immune(self, &entity) {
                    result = SkillHitResult::Immune;
                    continue;
                }
                let Some(incoming) = script_status(status, skill.id, flight, source, relation, beneficial)
                else {
                    continue;
                };
                if !self.apply_status(target, incoming, area(flight, effect)) {
                    return Err(SkillCode::Already);
                }
            }
        }
        Ok(result)
    }

    pub(in crate::zone) fn apply_rule_stun(
        &mut self,
        target: EntityId,
        source: EffectSource,
        skill: Option<u32>,
        duration: f64,
    ) {
        let Some(key) = self.simulation.skills.stun_status.as_deref() else {
            return;
        };
        let Some(status) = self
            .simulation
            .data
            .skills
            .statuses
            .as_ref()
            .into_iter()
            .flat_map(|table| table.iter())
            .find(|row| row.key == key)
            .and_then(|row| u16::try_from(row.id).ok())
        else {
            return;
        };
        let relation = source.entity.map_or(Relation::Enemy, |id| {
            self.relation_from(id, target, source.view.as_ref().map(EntityView::value).as_ref())
        });
        self.apply_status(
            target,
            PendingStatus {
                status,
                skill,
                item: None,
                beneficial: false,
                duration,
                modifiers: Vec::new(),
                source,
                schedule: None,
                form: None,
                relation,
            },
            false,
        );
    }

    pub(super) async fn periodic_effect(
        &mut self,
        target: EntityId,
        schedule: Schedule,
        source: &EffectSource,
        skill: Option<u32>,
        status: u16,
    ) {
        let Some(entity) = self.entity_ref(target).filter(|entity| entity.alive()) else {
            return;
        };
        let before = entity.vitals();
        let mut after = before;
        let caster = source.present(self);
        let change = schedule.change;
        // SKS-054 checks protection and immunity on each scheduled tick.
        let immune = change < 0 && combat::immune(self, &entity);
        // GM-002 `weaken` (Q-1791): an hp tick of a status an NPC applied deals its damage
        // percent, at least 1; the status keeps its source entity for that.
        let harm = if change < 0 && !schedule.mp {
            self.weakened(source.entity, change.unsigned_abs())
        } else {
            change.unsigned_abs()
        };
        let mut kept = 0;
        if !immune {
            if change < 0 {
                if schedule.mp {
                    after.mp = after.mp.saturating_sub(change.unsigned_abs());
                } else {
                    // GM-002 (Q-1779): an immortal character keeps 1 hp, which the tick still
                    // counts as lost.
                    let struck = after.hp.saturating_sub(harm);
                    after.hp = self.damage_floor(target, struck);
                    kept = after.hp - struck;
                }
            } else if schedule.mp {
                after.gain(0, change as u32);
            } else {
                after.gain(change as u32, 0);
            }
        }
        let lost = before.hp.saturating_sub(after.hp) + kept;
        let interrupts = skill.is_some_and(|skill| self.skill_interrupts_casts(skill));
        let ((), replies) = LandingReplies::collect(|| {
            self.record_last_striker(target, source.character, lost);
            // `SelfStats.hp_source` names the source of a heal tick as well as a harm.
            combat::apply_skill_vitals(self, target, after, caster);
            if after.hp != before.hp
                && let Some(caster) = caster
            {
                combat::push_target_hp(self, caster, target, after, before.hp);
            }
            if change < 0 {
                combat::finish_skill_hit(
                    self,
                    target,
                    caster,
                    source.character,
                    lost,
                    combat::Damage {
                        hp: if immune || schedule.mp { 0 } else { harm },
                        ..Default::default()
                    },
                    false,
                    interrupts,
                );
            }
            if (after.hp > before.hp || after.mp > before.mp)
                && let Some(caster) = caster
            {
                self.skill_heal_notice(caster, target);
            }
        });
        if let Some(skill) = skill {
            let entry = Entry {
                target,
                before,
                result: Some(if immune {
                    SkillHitResult::Immune
                } else {
                    SkillHitResult::Hit
                }),
                strike_failed: false,
            };
            let vitals = self.entity_ref(target).map_or(after, |entity| entity.vitals());
            self.send_effect_entries(
                schedule.cast,
                skill,
                caster,
                None,
                false,
                None,
                &[entry.wire(vitals)],
            );
        }
        replies.send();
        if after.hp == 0 {
            death::kill_from_effect(target, source, KillCause::OverTime { status }, self).await;
        }
    }

    /// SKS-001 `flags` `interrupts_casts` (SKS-035, Q-1605).
    fn skill_interrupts_casts(&self, skill: u32) -> bool {
        self.skill_row(skill)
            .is_some_and(|row| row.flags.contains(SkillFlag::InterruptsCasts))
    }

    pub(super) fn effect_args(
        &self,
        flight: &Flight,
        skill: &Skill<'_>,
        effect: &SkillEffect<'_>,
        target: EntityId,
    ) -> Option<[Value; 4]> {
        let source =
            combat::view(self, flight.cast.caster).map_or_else(|| flight.source.clone(), |view| view.value());
        Some([
            source,
            combat::view(self, target)?.value(),
            row_view(skill.columns()),
            row_view(effect.columns()),
        ])
    }

    fn effect_targets(&self, flight: &Flight, skill: &Skill<'_>, effect: &SkillEffect<'_>) -> Vec<EntityId> {
        let cast = flight.cast;
        let settings = &self.simulation.skills;
        let affects = effect.affects.unwrap_or(skill.affects);
        let acceptable = |target| {
            let entity = self.entity_ref(target)?;
            if self.npcs.hidden_corpse(target)
                || (affects != Affects::DeadFriends
                    && !(effect.radius == 0.0 && effect.kind == EffectKind::Resurrect)
                    && !entity.alive())
                || matches!(&entity, EntityRef::Player(player) if player.frozen)
                || !self.affects(cast.caster, target, affects, Some(&flight.source))
            {
                return None;
            }
            Some(entity)
        };
        // SKS-038 (Q-2464): a ground cast that met an enemy lands on it alone, as on a cast's
        // target, and searches no area.
        if let Some(id) = flight.first_hit {
            return acceptable(id).map(|_| id).into_iter().collect();
        }
        if effect.radius == 0.0 {
            if affects == Affects::Owner {
                return self
                    .companion_owner(cast.caster)
                    .filter(|&id| {
                        acceptable(id).is_some() && self.companion_effect_in_range(cast.caster, id, skill)
                    })
                    .into_iter()
                    .collect();
            }
            if cast.input.familiar && affects == Affects::SelfOnly {
                return acceptable(cast.caster).map(|_| cast.caster).into_iter().collect();
            }
            return cast
                .target
                .filter(|&id| acceptable(id).is_some())
                .into_iter()
                .collect();
        }
        let origin = self
            .entity_ref(cast.caster)
            .map_or(flight.origin, |caster| caster.position());
        let centre = match effect.center {
            EffectCenter::Caster => Some(origin),
            EffectCenter::Aim => cast
                .point
                .or_else(|| {
                    cast.target
                        .and_then(|target| self.entity_ref(target))
                        .map(|target| target.position())
                })
                .or_else(|| matches!(skill.aim, crate::data::skills::Aim::AroundSelf).then_some(origin)),
        };
        let Some(centre) = centre else { return Vec::new() };
        let gm = self
            .residents
            .get(&cast.caster)
            .map_or(cs_storage::GmLevel::Player, |player| player.gm_level);
        let mut candidates: Vec<_> = self
            .residents
            .keys()
            .chain(self.npcs.entities.keys())
            .filter_map(|&id| {
                let entity = acceptable(id)?;
                if (id != cast.caster && (!entity.visible_to(gm) || self.hidden_from(cast.caster, id)))
                    || (settings.area_skip_protected
                        && matches!(&entity, EntityRef::Player(player)
                    if player.spawn.state & cs_proto::entity_state_bits::PROTECTED != 0))
                {
                    return None;
                }
                let distance = distance(centre, entity.position());
                let radius = f64::from(effect.radius)
                    + if settings.area_target_radius {
                        self.skill_radius(&entity)
                    } else {
                        0.0
                    };
                (distance <= radius).then_some((distance, id))
            })
            .collect();
        order_area_targets(&mut candidates);
        candidates.into_iter().map(|(_, id)| id).collect()
    }

    fn resolve_skill_application(
        &self,
        flight: &Flight,
        skill: &Skill<'_>,
        effect: &SkillEffect<'_>,
        target: EntityId,
    ) -> Option<Application> {
        let args = self.effect_args(flight, skill, effect, target)?;
        let spell = effect.kind != EffectKind::Strike;
        if spell && effect.amount >= 0 {
            let heal = if effect.amount == 0 {
                0
            } else {
                self.rules
                    .call_override("skill_heal", &args)
                    .and_then(|value| value.as_int())
                    .and_then(|value| u32::try_from(value).ok())
                    .unwrap_or(effect.amount as u32)
            };
            return Some(Application {
                grade: HitGrade::Normal,
                damage: combat::Damage::default(),
                heal_hp: if effect.stat == EffectStat::Hp { heal } else { 0 },
                heal_mp: if effect.stat == EffectStat::Mp { heal } else { 0 },
            });
        }

        let rng = Value::Rng(self.npcs.rng.clone());
        let [source, victim, skill_view, row] = &args;
        let hit_args = [
            source.clone(),
            victim.clone(),
            skill_view.clone(),
            row.clone(),
            rng.clone(),
        ];
        let action = Value::record([
            ("kind", StrikeKind::Skill.value()),
            ("action", Value::Int(flight.cast.input.skill.into())),
        ]);
        let combat_rule = |name, action| {
            self.rules
                .call_registered(name, &[source.clone(), victim.clone(), action, rng.clone()])
                .ok()
                .flatten()
        };
        let chance = || {
            self.npcs
                .rng
                .int_in(1, 100)
                .is_some_and(|roll| roll <= i64::from(effect.hit_percent))
        };
        let grade = self
            .rules
            .call_override("skill_hit", &hit_args)
            .as_ref()
            .and_then(HitGrade::from_value)
            .unwrap_or_else(|| match effect.hit_mode {
                HitMode::Always => HitGrade::Normal,
                HitMode::Absolute => {
                    if chance() {
                        HitGrade::Normal
                    } else {
                        HitGrade::Miss
                    }
                }
                HitMode::Relative => {
                    let grade = combat_rule("hit_chance", action.clone())
                        .as_ref()
                        .and_then(HitGrade::from_value)
                        .unwrap_or(HitGrade::Normal);
                    if grade != HitGrade::Miss && chance() {
                        grade
                    } else {
                        HitGrade::Miss
                    }
                }
            });
        if spell && grade == HitGrade::Miss {
            return Some(Application {
                grade,
                damage: combat::Damage::default(),
                heal_hp: 0,
                heal_mp: 0,
            });
        }
        let power = flight
            .cast
            .input
            .power
            .map_or(Value::Nil, |power| Value::Int(power.into()));
        let [source, target, skill, row] = args.clone();
        let damage = self.rules.call_override(
            "skill_damage",
            &[source, target, skill, row, grade.value(), power, rng.clone()],
        );
        let damage = if let Some(damage) = damage.as_ref() {
            let damage = combat::Damage::from_value(damage);
            if spell {
                let loss = match effect.stat {
                    EffectStat::Hp => combat::Damage {
                        hp: damage.hp,
                        ..Default::default()
                    },
                    EffectStat::Mp => combat::Damage {
                        mp: damage.mp,
                        ..Default::default()
                    },
                };
                combat::Damage {
                    stun: damage.stun,
                    ..loss
                }
            } else {
                damage
            }
        } else if grade == HitGrade::Miss {
            combat::Damage::default()
        } else if effect.kind == EffectKind::Strike {
            let action = Value::record([
                ("kind", StrikeKind::Skill.value()),
                ("action", Value::Int(flight.cast.input.skill.into())),
                ("grade", grade.value()),
            ]);
            let mut base = combat_rule("damage", action)
                .as_ref()
                .map(combat::Damage::from_value)
                .unwrap_or_default();
            let scaled = i64::from(base.hp) * i64::from(effect.percent) / 100 + i64::from(effect.amount);
            base.hp = scaled.clamp(0, i64::from(u32::MAX)) as u32;
            base
        } else {
            let mut damage = combat::Damage::default();
            match effect.stat {
                EffectStat::Hp => damage.hp = effect.amount.unsigned_abs(),
                EffectStat::Mp => damage.mp = effect.amount.unsigned_abs(),
            }
            damage
        };
        Some(Application {
            grade,
            damage,
            heal_hp: 0,
            heal_mp: 0,
        })
    }
}

fn script_status(
    value: &Value,
    skill: u32,
    flight: &Flight,
    source: &EffectSource,
    relation: Relation,
    beneficial: bool,
) -> Option<PendingStatus> {
    let Value::List(mods) = value.field("mods")? else {
        return None;
    };
    let modifiers = mods.iter().map(Modifier::from_rule).collect::<Option<Vec<_>>>()?;
    let duration = value.field("duration")?.as_real()?;
    if !cs_profile::rules::check_status_values_duration(duration) {
        return None;
    }
    Some(PendingStatus {
        status: u16::try_from(value.field("status")?.as_int()?).ok()?,
        skill: Some(skill),
        item: flight.cast.input.item,
        beneficial,
        duration,
        modifiers,
        source: source.clone(),
        form: None,
        schedule: None,
        relation,
    })
}

fn order_area_targets(candidates: &mut [(f64, EntityId)]) {
    candidates.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
}

#[cfg(test)]
mod tests {
    use super::order_area_targets;

    #[test]
    fn t_sks_07_ties_are_independent_of_candidate_enumeration() {
        let expected = [(1.0, 4), (2.0, 1), (2.0, 9), (3.0, 2)];
        for mut candidates in [
            [(2.0, 9), (3.0, 2), (2.0, 1), (1.0, 4)],
            [(1.0, 4), (2.0, 1), (3.0, 2), (2.0, 9)],
        ] {
            order_area_targets(&mut candidates);
            assert_eq!(candidates, expected);
        }
    }
}
