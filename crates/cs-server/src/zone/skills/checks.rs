use std::collections::BTreeMap;

use cs_formats::table::{KeyRef, Value as Cell};
use cs_proto::{EntityId, ItemDetail, SkillCode, entity_state_bits::PROTECTED};
use cs_script::{Value, View};
use cs_storage::{CooldownKey, GmLevel};
use cs_world::items::SlotRole;

use crate::{
    data::skills::{
        Affects, Aim, CastSlot, Caster, EffectKind, RangeMode, Skill, SkillFlag, StatusState, WeaponHand,
    },
    inventory::{column, from_slots},
    zone::{
        Resident, Zone,
        entity::EntityRef,
        npc::{State, combat},
    },
};

use super::casting::{ExtraCast, Failure, Input};
use super::persistence::LiveTimers;
use super::{distance, factor, row_view};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Relation {
    Same,
    Friend,
    Enemy,
}

#[derive(Default, Clone, Copy)]
pub(super) struct Cost {
    pub(super) hp: u32,
    pub(super) mp: u32,
    pub(super) item: Option<u32>,
    pub(super) count: u16,
    /// SKS-110 `skill_cost.on_effect` (Q-2375): `mp` is checked before the cast as always but
    /// taken only when an effect of the skill took hold on its target.
    pub(super) on_effect: bool,
    /// SKS-036 `skill_cost.at_landing` (Q-2465): a cast with a flight is checked at fire and pays
    /// at its landing; `on_effect` goes before it.
    pub(super) at_landing: bool,
}

pub(super) struct Checked {
    pub(super) target: Option<EntityId>,
    pub(super) point: Option<[f32; 3]>,
    pub(super) cost: Cost,
}

pub(super) struct Timing {
    pub(super) duration: f64,
    pub(super) cooldown: f64,
    pub(super) fire_at: f64,
    /// The cast action's blend before its first frame moves, added to a main cast's fire time
    /// (SKS-034, Q-2390), 0 – 5 s; 0 for a cast time of 0.
    pub(super) fire_delay: f64,
    /// The rest of the caster's cast action after fire (SKS-034, Q-1261), 0 – 60 s.
    pub(super) action_time: f64,
}

/// SKS-033: the range r a skill cast by `source` allows, `None` for `unlimited`. `reach` is a
/// player's `attack_reach` × `range_scale`, from `began_reach` when given (the reach when the cast
/// began, used at fire under `skills.weapon_at_fire = false`, SKS-036, Q-2453), else the current
/// one; an NPC's is its `attack_range`.
pub(super) fn skill_range(
    source: &EntityRef<'_>,
    skill: &Skill<'_>,
    began_reach: Option<f64>,
) -> Option<f64> {
    Some(match skill.range_mode {
        RangeMode::Fixed => f64::from(skill.range),
        RangeMode::Reach => match source {
            EntityRef::Player(player) => {
                began_reach.unwrap_or(player.rule_stats.attack_reach) * f64::from(skill.range_scale)
            }
            EntityRef::Npc(npc) => npc.attack_range(),
        },
        RangeMode::Unlimited => return None,
    })
}

pub(super) fn cooldown_key(skill: u32, group: u16) -> CooldownKey {
    match group {
        0 => CooldownKey::Skill(skill),
        group => CooldownKey::Group(group),
    }
}

impl Zone {
    pub(super) fn skill_row(&self, id: u32) -> Option<Skill<'_>> {
        self.simulation.data.skills.skills.as_ref()?.get(id)
    }

    /// SKS-058: whether `silenced` lets this skill be cast (`usable_silenced`).
    pub(in crate::zone) fn usable_silenced(&self, id: u32) -> bool {
        self.skill_row(id)
            .is_some_and(|skill| skill.flags.contains(SkillFlag::UsableSilenced))
    }

    /// SKS-031 at the request, SKS-036 at fire (`request` false). `began_reach`, given only at
    /// fire, is the reach a `reach` range uses instead of the caster's current one (Q-2453).
    pub(super) fn cast_check(
        &self,
        caster: EntityId,
        input: Input,
        skill: &Skill<'_>,
        request: bool,
        began_reach: Option<f64>,
    ) -> Result<Checked, Failure> {
        let source = self.entity_ref(caster).ok_or(SkillCode::Other)?;
        let aim = input.aim(skill);
        let usable_dead = skill.flags.contains(SkillFlag::UsableDead);
        if !input.gm
            && !source.alive()
            && !(usable_dead && self.aim_target(caster, input.target, aim, skill.affects) == Some(caster))
        {
            return Err(SkillCode::Dead.into());
        }
        let effects = || {
            self.simulation
                .data
                .skills
                .effects
                .iter()
                .flat_map(|table| table.for_skill(input.skill))
        };
        let strikes = || effects().any(|effect| effect.kind == EffectKind::Strike);
        if matches!(input.extra, Some(ExtraCast::Fortune)) {
            self.check_cast_state(caster, &source, skill, strikes)?;
            return Ok(Checked {
                target: Some(caster),
                point: None,
                cost: Cost::default(),
            });
        }
        if input.familiar {
            self.validate_familiar_cast(caster, skill)?;
        } else if skill.caster == Caster::Familiar {
            return Err(SkillCode::NotAllowed.into());
        }
        for effect in effects() {
            match effect.kind {
                EffectKind::Familiar => self
                    .validate_familiar_effect(caster, effect.familiar_action.ok_or(SkillCode::NotAllowed)?)?,
                EffectKind::Summon => {
                    self.validate_guard_effect(caster, effect.companion.ok_or(SkillCode::NotAllowed)?)?
                }
                _ => {}
            }
        }
        let cost = if input.gm {
            Cost::default()
        } else {
            self.check_cast_requirements(caster, &source, input, skill, request, strikes)?
        };
        let target = self.aim_target(caster, input.target, aim, skill.affects);
        if aim == Aim::OwnStatus {
            self.check_extension(caster, input.status)?;
        }
        let point = self.check_aim(caster, target, input.point, aim, skill)?;
        // SKS-033, SKS-039 (Q-2440): an automatic cast's start, which no message carried, has no
        // latency to absorb, so no tolerance; its fire, as every request and fire, has it.
        let tolerance = if request && input.automatic {
            0.0
        } else {
            self.simulation.skills.range_tolerance
        };
        let range = skill_range(&source, skill, began_reach);
        if !self.skill_in_range(&source, range, aim, target, point, tolerance) {
            return Err(SkillCode::TooFar.into());
        }
        Ok(Checked { target, point, cost })
    }

    /// SKS-039, SKS-036 (Q-2436): the fire checks of an automatic cast whose target was lost under
    /// `skills.auto_attack_target_lost = fires`: the caster's (alive, its state, zone, form and,
    /// as `skills.weapon_at_fire` says, weapon) and its costs, none of the target's and no range.
    /// It keeps no target entity and fires at its aim point.
    pub(super) fn lost_shot_check(
        &self,
        caster: EntityId,
        input: Input,
        skill: &Skill<'_>,
    ) -> Result<Checked, Failure> {
        let source = self.entity_ref(caster).ok_or(SkillCode::Other)?;
        if !source.alive() {
            return Err(SkillCode::Dead.into());
        }
        let strikes = || {
            self.simulation
                .data
                .skills
                .effects
                .iter()
                .flat_map(|table| table.for_skill(input.skill))
                .any(|effect| effect.kind == EffectKind::Strike)
        };
        let cost = self.check_cast_requirements(caster, &source, input, skill, false, strikes)?;
        Ok(Checked {
            target: None,
            point: input.point,
            cost,
        })
    }

    fn check_cast_requirements(
        &self,
        caster: EntityId,
        source: &EntityRef<'_>,
        input: Input,
        skill: &Skill<'_>,
        request: bool,
        strikes: impl FnOnce() -> bool,
    ) -> Result<Cost, Failure> {
        let (player, casts, timers) = match source {
            EntityRef::Player(player) => (Some(*player), &player.casts, &player.skill_timers),
            EntityRef::Npc(npc) => (None, &npc.casts, &npc.skill_timers),
        };
        self.check_cast_state(caster, source, skill, strikes)?;
        let settings = &self.simulation.skills;
        let needs_weapon = player.is_some() && (skill.weapon_any || !skill.weapon.is_empty());
        if request {
            let slot = input.slot(skill);
            if casts.busy(input.skill, slot, settings.background_max) {
                return Err(SkillCode::Busy.into());
            }
            let busy = |remaining: u32| self.cooldown_busy(remaining);
            if self.cooling_down(timers, input.skill, skill, slot) {
                return Err(SkillCode::Cooldown.into());
            }
            // Q-1262: a waiting or cooling `locks_background` skill refuses every background skill.
            if slot == CastSlot::Background
                && self
                    .simulation
                    .data
                    .skills
                    .locks_background
                    .iter()
                    .any(|&(id, group)| {
                        casts.pending(id) || busy(timers.cooldown_remaining(cooldown_key(id, group)))
                    })
            {
                return Err(SkillCode::Cooldown.into());
            }
        }
        if !skill.zones.is_empty() && !skill.zones.iter().any(|zone| zone == self.map.server.id) {
            return Err(SkillCode::Zone.into());
        }
        if let Some(player) = player {
            // SKS-080 (Q-995): form and weapon permissions apply to player casters.
            let form = player.spawn.form.filter(|&form| form != 0);
            let allowed_form = form_allowed(
                form,
                !skill.forms.is_empty(),
                skill.no_form,
                |form| skill.forms.iter().any(|id| id == form),
                |form| {
                    matches!(
                        self.form_column(form, "skill_mode"),
                        Some(Cell::Enum { name: "listed", .. })
                    )
                },
            );
            if !allowed_form {
                return Err(SkillCode::Form.into());
            }
            // SKS-036 (Q-2436): with `skills.weapon_at_fire = false` the fire leaves the weapon
            // out, so a weapon changed during the cast does not end it.
            if needs_weapon && (request || settings.weapon_at_fire) && !self.skill_weapon(player, skill) {
                return Err(SkillCode::Weapon.into());
            }
        }
        Ok(self.skill_cost(source, skill, input)?)
    }

    /// SKS-031 step 5 (SKS-037): `skill`'s cooldown (or its group's) or, in the main slot, the
    /// global cooldown has more than `skills.cooldown_tolerance` to run on `timers`.
    pub(super) fn cooling_down(
        &self,
        timers: &LiveTimers,
        id: u32,
        skill: &Skill<'_>,
        slot: CastSlot,
    ) -> bool {
        let remaining = timers.cooldown_remaining(cooldown_key(id, skill.cooldown_group));
        let global = if slot == CastSlot::Main {
            timers.global_remaining(id)
        } else {
            0
        };
        self.cooldown_busy(remaining.max(global))
    }

    /// Whether `remaining` ticks of a cooldown are more than `skills.cooldown_tolerance`.
    fn cooldown_busy(&self, remaining: u32) -> bool {
        f64::from(remaining) / f64::from(self.hz) > self.simulation.skills.cooldown_tolerance
    }

    fn check_cast_state(
        &self,
        caster: EntityId,
        source: &EntityRef<'_>,
        skill: &Skill<'_>,
        strikes: impl FnOnce() -> bool,
    ) -> Result<(), Failure> {
        let settings = &self.simulation.skills;
        if matches!(source, EntityRef::Player(player) if player.spawn.state & PROTECTED != 0)
            && !settings.cast_while_protected
        {
            return Err(SkillCode::NotAllowed.into());
        }
        if self.skill_active(caster, StatusState::Stunned)
            || matches!(source, EntityRef::Npc(npc) if npc.state == State::Fainting)
        {
            return Err(SkillCode::Stunned.into());
        }
        if self.skill_active(caster, StatusState::Silenced)
            && !skill.flags.contains(SkillFlag::UsableSilenced)
        {
            return Err(SkillCode::Silenced.into());
        }
        let needs_weapon =
            matches!(source, EntityRef::Player(_)) && (skill.weapon_any || !skill.weapon.is_empty());
        if self.skill_active(caster, StatusState::Disarmed) && (needs_weapon || strikes()) {
            return Err(SkillCode::State.into());
        }
        Ok(())
    }

    /// SKS-032: the target an aim resolves to, at the request and again at fire (SKS-036).
    fn aim_target(
        &self,
        caster: EntityId,
        named: Option<EntityId>,
        aim: Aim,
        affects: Affects,
    ) -> Option<EntityId> {
        if affects == Affects::Owner
            && let Some(owner) = self.companion_owner(caster)
        {
            return Some(owner);
        }
        match aim {
            Aim::SelfOnly | Aim::OwnStatus => Some(caster),
            Aim::Target | Aim::PartyPick => named,
            Aim::FriendOrSelf | Aim::TargetOrSelf => {
                let Some(target) = named.filter(|&target| target != caster) else {
                    return Some(caster);
                };
                // Q-2162: a named target that is gone or out of the interest area stays named, so
                // the aim check refuses it `no_target` instead of falling back to the caster.
                if !self.in_interest(caster, target) {
                    return Some(target);
                }
                // Q-2162: at fire too, a target that no longer qualifies gives the caster.
                let qualifies = if aim == Aim::FriendOrSelf {
                    self.relation(caster, target) == Relation::Friend
                } else {
                    self.affects(caster, target, affects, None)
                };
                Some(if qualifies { target } else { caster })
            }
            Aim::Ground | Aim::AroundSelf => None,
        }
    }

    fn check_aim(
        &self,
        caster: EntityId,
        target: Option<EntityId>,
        point: Option<[f32; 3]>,
        aim: Aim,
        skill: &Skill<'_>,
    ) -> Result<Option<[f32; 3]>, SkillCode> {
        match aim {
            Aim::Ground => {
                let point = point.ok_or(SkillCode::NoTarget)?;
                return self
                    .map
                    .contains(point)
                    .then_some(Some(point))
                    .ok_or(SkillCode::BadTarget);
            }
            Aim::AroundSelf | Aim::OwnStatus => return Ok(None),
            _ => {}
        }
        let target = target.ok_or(SkillCode::NoTarget)?;
        let entity = self.entity_ref(target).ok_or(SkillCode::NoTarget)?;
        let selectable = match &entity {
            EntityRef::Player(player) => {
                !player.frozen
                    && (caster == target
                        || player.gm_level < GmLevel::GameMaster
                        || (skill.affects == Affects::Owner && self.companion_owner(caster) == Some(target)))
            }
            EntityRef::Npc(_) => !self.npcs.hidden_corpse(target),
        };
        let living = entity.alive()
            || skill.affects == Affects::DeadFriends
            || (caster == target && skill.flags.contains(SkillFlag::UsableDead));
        if !selectable
            || !living
            || (aim != Aim::PartyPick && caster != target && !self.in_interest(caster, target))
        {
            return Err(SkillCode::NoTarget);
        }
        // SKS-032 (Q-1434): `party_pick` takes the caster, in a party or not, or a member of its party.
        if (aim == Aim::PartyPick && caster != target && !self.same_party(caster, target))
            || (aim == Aim::FriendOrSelf
                && target != caster
                && self.relation(caster, target) != Relation::Friend)
            || !self.affects(caster, target, skill.affects, None)
        {
            return Err(SkillCode::BadTarget);
        }
        Ok(None)
    }

    /// An entity's own radius: a caster's under SKS-033, a candidate's under SKS-050. An NPC's is
    /// its `body_radius`.
    pub(super) fn skill_radius(&self, entity: &EntityRef<'_>) -> f64 {
        match entity {
            EntityRef::Player(_) => self.simulation.combat.player_radius,
            EntityRef::Npc(npc) => self
                .simulation
                .data
                .npc(npc.template)
                .map_or(0.0, |row| f64::from(row.template.body_radius)),
        }
    }

    /// SKS-033: the radius a cast measures to is WLD-080's, so an NPC target's is its template's
    /// `reach_radius`, else its `body_radius` (Q-1561).
    pub(super) fn skill_target_radius(&self, entity: &EntityRef<'_>) -> f64 {
        match entity {
            EntityRef::Player(_) => self.simulation.combat.player_radius,
            EntityRef::Npc(npc) => self
                .simulation
                .data
                .npc(npc.template)
                .map_or(0.0, |row| f64::from(row.template.strike_radius())),
        }
    }

    pub(in crate::zone) fn npc_skill_in_range(&self, caster: EntityId, target: EntityId, id: u32) -> bool {
        let (Some(source), Some(skill)) = (self.entity_ref(caster), self.skill_row(id)) else {
            return false;
        };
        let point = self.npc_skill_point(Some(target), skill.aim);
        let target = self.aim_target(caster, Some(target), skill.aim, skill.affects);
        let tolerance = self.simulation.skills.range_tolerance;
        let range = skill_range(&source, &skill, None);
        self.skill_in_range(&source, range, skill.aim, target, point, tolerance)
    }

    pub(super) fn npc_skill_point(&self, target: Option<EntityId>, aim: Aim) -> Option<[f32; 3]> {
        if aim != Aim::Ground {
            return None;
        }
        Some(self.entity_ref(target?)?.position())
    }

    /// SKS-033: whether the target or point is within `range` ([`skill_range`]; `None`, unlimited,
    /// always is), with `tolerance` metres of slack (`skills.range_tolerance`, or 0 at an automatic
    /// cast's start, Q-2440).
    fn skill_in_range(
        &self,
        source: &EntityRef<'_>,
        range: Option<f64>,
        aim: Aim,
        target: Option<EntityId>,
        point: Option<[f32; 3]>,
        tolerance: f64,
    ) -> bool {
        if matches!(
            aim,
            Aim::SelfOnly | Aim::AroundSelf | Aim::PartyPick | Aim::OwnStatus
        ) {
            return true;
        }
        let Some(range) = range else {
            return true;
        };
        let settings = &self.simulation.skills;
        let range = range + tolerance;
        if let Some(point) = point {
            return distance(source.position(), point) <= range + settings.ground_margin;
        }
        let Some(target) = target.and_then(|target| self.entity_ref(target)) else {
            return false;
        };
        let mut range = range + settings.range_margin;
        if settings.target_radius {
            range += self.skill_target_radius(&target);
        }
        if settings.caster_radius {
            range += self.skill_radius(source);
        }
        distance(source.position(), target.position()) <= range
    }

    pub(super) fn companion_effect_in_range(
        &self,
        caster: EntityId,
        target: EntityId,
        skill: &Skill<'_>,
    ) -> bool {
        let tolerance = self.simulation.skills.range_tolerance;
        self.entity_ref(caster).is_some_and(|source| {
            let range = skill_range(&source, skill, None);
            self.skill_in_range(&source, range, Aim::Target, Some(target), None, tolerance)
        })
    }

    pub(in crate::zone) fn skill_enemies(&self, a: EntityId, b: EntityId) -> bool {
        self.relation(a, b) == Relation::Enemy
    }

    pub(in crate::zone) fn relation_is_enemy(
        &self,
        a: EntityId,
        b: EntityId,
        source: Option<&Value>,
    ) -> bool {
        self.relation_from(a, b, source) == Relation::Enemy
    }

    pub(super) fn relation(&self, a: EntityId, b: EntityId) -> Relation {
        self.relation_from(a, b, None)
    }

    pub(super) fn relation_from(&self, a: EntityId, b: EntityId, departed: Option<&Value>) -> Relation {
        let (a_owner, b_owner) = (
            self.companion_owner(a).unwrap_or(a),
            self.companion_owner(b).unwrap_or(b),
        );
        if a_owner != b_owner
            && self
                .simulation
                .wars
                .stadium_in_use(self.world, self.map.server.id)
            && self.residents.contains_key(&a_owner)
            && self.residents.contains_key(&b_owner)
        {
            return if combat::skill_hostile_player(self, a_owner, b_owner, departed) {
                Relation::Enemy
            } else {
                Relation::Friend
            };
        }
        if self.rules.is_scripted("relation") {
            let source = combat::view(self, a).map(|view| view.value());
            let target = combat::view(self, b).map(|view| view.value());
            if let (Some(source), Some(target)) = (source.as_ref().or(departed), target)
                && let Some(kind) = self.rules.call_override("relation", &[source.clone(), target])
            {
                match kind.as_str() {
                    Some("self") => return Relation::Same,
                    Some("friend") => return Relation::Friend,
                    Some("enemy") => return Relation::Enemy,
                    _ => {}
                }
            }
        }
        if a == b {
            return Relation::Same;
        }
        if a_owner == b_owner {
            return Relation::Friend;
        }
        let (a, b) = (a_owner, b_owner);
        let opposed = |player_nation, npc_nation| {
            !self.simulation.combat.protect_own_nation || player_nation != npc_nation
        };
        let player_npc = |player: &crate::zone::Resident, npc: &crate::zone::npc::Npc| {
            self.simulation
                .data
                .npc(npc.template)
                .is_some_and(|row| row.template.attackable && combat::player_npc_opposed(self, player, npc))
        };
        let friend = match (self.entity_ref(a), self.entity_ref(b)) {
            (Some(EntityRef::Player(a)), Some(EntityRef::Player(b))) => {
                if self.simulation.wars.siege_open_in(self.world, self.map.server.id) {
                    !combat::hostile_player(self, a, b)
                } else {
                    a.character.nation == b.character.nation
                }
            }
            (Some(EntityRef::Player(a)), Some(EntityRef::Npc(b))) => !player_npc(a, b),
            (Some(EntityRef::Npc(a)), Some(EntityRef::Player(b))) => !player_npc(b, a),
            (Some(EntityRef::Npc(a)), Some(EntityRef::Npc(b))) => a.nation == b.nation,
            (None, Some(target)) => {
                let nation = departed
                    .and_then(|view| view.field("nation"))
                    .and_then(|v| v.as_int())
                    .and_then(|n| u8::try_from(n).ok());
                match target {
                    EntityRef::Player(player) if departed.is_some_and(is_npc_view) => {
                        let attackable = departed
                            .and_then(|view| view.field("template"))
                            .and_then(|template| template.field("attackable"))
                            .and_then(|value| value.as_bool())
                            .unwrap_or(false);
                        !attackable || nation.is_some_and(|nation| !opposed(player.character.nation, nation))
                    }
                    EntityRef::Player(player) => nation == Some(player.character.nation),
                    EntityRef::Npc(npc) if departed.is_some_and(is_npc_view) => nation == Some(npc.nation),
                    EntityRef::Npc(npc) => nation.is_some_and(|nation| {
                        !self
                            .simulation
                            .data
                            .npc(npc.template)
                            .is_some_and(|row| row.template.attackable && opposed(nation, npc.nation))
                    }),
                }
            }
            _ => false,
        };
        if friend { Relation::Friend } else { Relation::Enemy }
    }

    fn same_party(&self, caster: EntityId, target: EntityId) -> bool {
        self.residents
            .get(&caster)
            .zip(self.residents.get(&target))
            .is_some_and(|(a, b)| {
                self.loot_party(a.character.id)
                    .is_some_and(|party| party.contains(b.character.id))
            })
    }

    pub(super) fn harmful_target_allowed(
        &self,
        caster: EntityId,
        target: EntityId,
        departed: Option<&Value>,
    ) -> bool {
        if self.room_decided && caster != target {
            // ROM-032: striking stops at an event room's result.
            return false;
        }
        if self
            .simulation
            .wars
            .arena_spectator(self.world, self.companion_owner(caster).unwrap_or(caster))
            || self
                .simulation
                .wars
                .arena_spectator(self.world, self.companion_owner(target).unwrap_or(target))
        {
            return false;
        }
        caster == target
            || !self.residents.contains_key(&target)
            || combat::skill_hostile_player(self, caster, target, departed)
    }

    pub(super) fn affects(
        &self,
        caster: EntityId,
        target: EntityId,
        affects: Affects,
        departed: Option<&Value>,
    ) -> bool {
        let relation = || self.relation_from(caster, target, departed);
        match affects {
            Affects::SelfOnly | Affects::Clan => caster == target,
            Affects::Party => caster == target || self.same_party(caster, target),
            Affects::Friends => relation() != Relation::Enemy,
            Affects::FriendsOther => relation() == Relation::Friend,
            Affects::Enemies => {
                caster != target
                    && relation() == Relation::Enemy
                    && self.harmful_target_allowed(caster, target, departed)
            }
            Affects::Npcs => self.npcs.entities.contains_key(&target),
            Affects::Everyone => true,
            Affects::DeadFriends => {
                self.residents.get(&target).is_some_and(|player| !player.alive())
                    && relation() == Relation::Friend
            }
            Affects::Owner => self.companion_owner(caster) == Some(target),
        }
    }

    pub(super) fn weapon_kinds(&self, player: &Resident, use_form_hands: bool) -> [Option<u16>; 2] {
        let profile = &self.simulation.inventory;
        let equipped = |role| {
            let slot = profile.catalog.slots().iter().find(|slot| slot.role == role)?;
            player
                .character
                .state
                .inventory
                .iter()
                .find(|item| item.place.area == profile.worn() && item.place.index == u16::from(slot.id))
                .map(|item| item.item.item)
        };
        let form = player.spawn.form.filter(|&form| use_form_hands && form != 0);
        let own_hands =
            form.filter(|&form| matches!(self.form_column(form, "keep_animations"), Some(Cell::Bool(false))));
        let hand = |role, field| {
            let number = if let Some(form) = own_hands {
                match self.form_column(form, field)? {
                    Cell::UInt(item) => u32::try_from(item).ok(),
                    _ => None,
                }
            } else {
                equipped(role)
            }?;
            let item = profile.catalog.resolve(number)?;
            u16::try_from(column(item, "kind")).ok()
        };
        [
            hand(SlotRole::RightHand, "right_hand"),
            hand(SlotRole::LeftHand, "left_hand"),
        ]
    }

    pub(super) fn form_column(&self, id: u32, name: &str) -> Option<Cell<'_>> {
        self.simulation
            .skills_forms
            .as_ref()?
            .get(KeyRef::U32(id))?
            .get(name)
    }

    fn skill_weapon(&self, player: &Resident, skill: &Skill<'_>) -> bool {
        let [right, left] = self.weapon_kinds(player, true);
        if skill.weapon_any && right.is_none() && left.is_none() {
            return false;
        }
        if skill.weapon.is_empty() {
            return true;
        }
        let matches = |kind: Option<u16>| kind.is_some_and(|kind| skill.weapon.iter().any(|id| id == kind));
        match skill.weapon_hand {
            WeaponHand::Either => matches(right) || matches(left),
            WeaponHand::Right => matches(right),
            WeaponHand::Left => matches(left),
            WeaponHand::LeftFirst => matches(left.or(right)),
        }
    }

    fn skill_cost(&self, source: &EntityRef<'_>, skill: &Skill<'_>, input: Input) -> Result<Cost, SkillCode> {
        let args = [self.skill_caster_view(source), row_view(skill.columns())];
        let output = self.rules.call_override("skill_cost", &args);
        let field = |name| output.as_ref()?.field(name)?.as_int();
        let player = match source {
            EntityRef::Player(player) => Some(*player),
            EntityRef::Npc(npc) => npc.owner.and_then(|owner| self.residents.get(&owner)),
        };
        let override_item = match input.extra {
            Some(ExtraCast::Choice(item)) => item,
            _ => None,
        };
        let cost = Cost {
            hp: field("hp")
                .and_then(|hp| u32::try_from(hp).ok())
                .unwrap_or(skill.hp_cost),
            mp: if player.is_some() || self.simulation.npc.skill_mp {
                field("mp")
                    .and_then(|mp| u32::try_from(mp).ok())
                    .unwrap_or(skill.mp_cost)
            } else {
                0
            },
            // SKS-039 (Q-2242): an item cast that paid its `use_consume` skips the `item` cost.
            item: if (input.item.is_some() && input.item_place.is_none()) || player.is_none() {
                None
            } else if override_item.is_some() {
                override_item
            } else if output.is_some() {
                field("item").and_then(|item| u32::try_from(item).ok())
            } else {
                skill.item
            },
            count: if override_item.is_some() {
                1
            } else {
                field("item_count")
                    .and_then(|count| u16::try_from(count).ok())
                    .unwrap_or(skill.item_count)
            },
            // SKS-110 (Q-2375): absent, or the default rule, is false.
            on_effect: output
                .as_ref()
                .and_then(|output| output.field("on_effect")?.as_bool())
                .unwrap_or(false),
            // SKS-036 (Q-2465): likewise.
            at_landing: output
                .as_ref()
                .and_then(|output| output.field("at_landing")?.as_bool())
                .unwrap_or(false),
        };
        self.cost_payable(source, &cost, skill.require_item)?;
        Ok(cost)
    }

    /// SKS-036: whether `source` can pay `cost` (mp at least `mp`, hp above a positive `hp`, the
    /// item carried) and carries `require_item`; at the request, at fire and, under
    /// `skill_cost.at_landing`, at the landing (Q-2465).
    pub(super) fn cost_payable(
        &self,
        source: &EntityRef<'_>,
        cost: &Cost,
        require_item: Option<u32>,
    ) -> Result<(), SkillCode> {
        let vitals = source.vitals();
        if vitals.mp < cost.mp {
            return Err(SkillCode::NoMp);
        }
        if cost.hp > 0 && vitals.hp <= cost.hp {
            return Err(SkillCode::NoHp);
        }
        let player = match source {
            EntityRef::Player(player) => Some(*player),
            EntityRef::Npc(npc) => npc.owner.and_then(|owner| self.residents.get(&owner)),
        };
        if let Some(player) = player
            && (cost.item.is_some() || require_item.is_some())
        {
            let places = from_slots(&player.character.state.inventory);
            let has = |id, count| match source {
                EntityRef::Player(_) => self.simulation.inventory.has(&places, id, count),
                EntityRef::Npc(_) => self.simulation.inventory.familiar_has(&places, id, count),
            };
            if cost.item.is_some_and(|id| !has(id, u32::from(cost.count)))
                || require_item.is_some_and(|id| !has(id, 1))
            {
                return Err(SkillCode::NoItem);
            }
        }
        Ok(())
    }

    pub(super) fn skill_caster_view(&self, source: &EntityRef<'_>) -> Value {
        match source {
            EntityRef::Player(player) => player.inventory_rule_view(),
            EntityRef::Npc(npc) => combat::view(self, npc.id).map_or(Value::Nil, |view| view.value()),
        }
    }

    pub(super) fn skill_timing(&self, source: &EntityRef<'_>, skill: &Skill<'_>) -> Timing {
        let args = [self.skill_caster_view(source), row_view(skill.columns())];
        let output = self.rules.call_override("skill_timing", &args);
        let time = |name| output.as_ref()?.field(name)?.as_real();
        let base = f64::from(skill.cast_time);
        let duration = time("cast_time").unwrap_or_else(|| {
            if base == 0.0 {
                0.0
            } else {
                match source {
                    EntityRef::Player(player) => base / factor(player, "cast_speed"),
                    EntityRef::Npc(npc) => {
                        let effects = npc.skill_timers.effects(
                            &self.simulation.data.skills,
                            self.hz,
                            npc.requires_npc_effect(),
                        );
                        base / effects.factor("cast_speed")
                    }
                }
            }
        });
        let duration = match source {
            EntityRef::Player(_) => duration,
            EntityRef::Npc(_) => duration.max(self.simulation.npc.cast_min),
        };
        let duration = if duration > 0.0 {
            duration.clamp(0.05, 60.0)
        } else {
            0.0
        };
        Timing {
            duration,
            cooldown: time("cooldown").unwrap_or(f64::from(skill.cooldown)),
            fire_at: time("fire_at").filter(|f| (0.0..=1.0).contains(f)).unwrap_or(1.0),
            fire_delay: if duration > 0.0 {
                time("fire_delay")
                    .filter(|d| (0.0..=5.0).contains(d))
                    .unwrap_or(0.0)
            } else {
                0.0
            },
            action_time: time("action_time")
                .filter(|t| (0.0..=60.0).contains(t))
                .unwrap_or(0.0),
        }
    }

    pub(super) fn rule_skill_check(
        &self,
        caster: EntityId,
        skill: &Skill<'_>,
        target: Option<EntityId>,
        point: Option<[f32; 3]>,
    ) -> Result<(), Failure> {
        if !self.rules.is_scripted("skill_check") {
            return Ok(());
        }
        let source = self.entity_ref(caster).ok_or(SkillCode::Other)?;
        let mut fields = match self.skill_caster_view(&source) {
            Value::View(view) => view
                .fields()
                .map(|(key, value)| (key.to_owned(), value.clone()))
                .collect::<BTreeMap<_, _>>(),
            _ => return Ok(()),
        };
        let counts = match source {
            EntityRef::Player(player) => self
                .simulation
                .inventory
                .carried_counts(&from_slots(&player.character.state.inventory)),
            EntityRef::Npc(_) => BTreeMap::new(),
        };
        fields.insert("carried_counts".to_owned(), Value::Map(counts));
        let args = [
            Value::View(View::new(fields)),
            row_view(skill.columns()),
            target
                .and_then(|id| combat::view(self, id))
                .map_or(Value::Nil, |target| target.value()),
            point.map_or(Value::Nil, |[x, y, z]| {
                Value::record([
                    ("x", Value::Real(x.into())),
                    ("y", Value::Real(y.into())),
                    ("z", Value::Real(z.into())),
                ])
            }),
        ];
        let Some(output) = self.rules.call_override("skill_check", &args) else {
            return Ok(());
        };
        let Some(kind) = output.field("kind") else {
            return Ok(());
        };
        let code = match kind.as_str() {
            Some("unknown") => SkillCode::Unknown,
            Some("not_known") => SkillCode::NotKnown,
            Some("dead") => SkillCode::Dead,
            Some("stunned") => SkillCode::Stunned,
            Some("silenced") => SkillCode::Silenced,
            Some("state") => SkillCode::State,
            Some("busy") => SkillCode::Busy,
            Some("cooldown") => SkillCode::Cooldown,
            Some("zone") => SkillCode::Zone,
            Some("form") => SkillCode::Form,
            Some("weapon") => SkillCode::Weapon,
            Some("no_mp") => SkillCode::NoMp,
            Some("no_hp") => SkillCode::NoHp,
            Some("no_item") => SkillCode::NoItem,
            Some("no_target") => SkillCode::NoTarget,
            Some("bad_target") => SkillCode::BadTarget,
            Some("too_far") => SkillCode::TooFar,
            Some("already") => SkillCode::Already,
            Some("not_allowed") => SkillCode::NotAllowed,
            Some("other") => SkillCode::Other,
            _ => return Ok(()),
        };
        let detail = output
            .field("detail")
            .filter(|detail| !matches!(detail, Value::Nil));
        let detail = if let Some(detail) = detail {
            let Some(text) = detail
                .field("text")
                .and_then(|value| value.as_str().map(str::to_owned))
            else {
                return Ok(());
            };
            if !cs_formats::table::ids::is_valid_string_id(&text) {
                return Ok(());
            }
            let args = match detail.field("args") {
                Some(Value::List(values)) => values
                    .iter()
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .collect(),
                _ => Vec::new(),
            };
            Some(ItemDetail { text, args })
        } else {
            None
        };
        Err(Failure { code, detail })
    }
}

fn is_npc_view(view: &Value) -> bool {
    view.field("kind")
        .is_some_and(|kind| matches!(kind.as_str(), Some("npc" | "monster")))
}

/// SKS-031 step 7 (Q-1023). `form` is the caster's current form, if any.
/// - With `forms` non-empty, the caster must be in one of them, or in no form when `no_form` is also set.
/// - With `forms` empty and `no_form`, the caster must be in no form.
/// - With both empty, the caster must be in no form or in a form whose `skill_mode` is `all`.
fn form_allowed(
    form: Option<u32>,
    has_forms: bool,
    no_form: bool,
    listed_in_skill: impl Fn(u32) -> bool,
    form_mode_listed: impl Fn(u32) -> bool,
) -> bool {
    match form {
        None => !has_forms || no_form,
        Some(form) if has_forms => listed_in_skill(form),
        Some(form) => !no_form && !form_mode_listed(form),
    }
}

#[cfg(test)]
mod form_tests {
    use super::form_allowed;

    fn allowed(form: Option<u32>, forms: &[u32], no_form: bool, listed_mode: bool) -> bool {
        form_allowed(
            form,
            !forms.is_empty(),
            no_form,
            |f| forms.contains(&f),
            |_| listed_mode,
        )
    }

    #[test]
    fn sks_031_step_7_follows_q_1023() {
        // `forms` non-empty: one of them, or no form only with `no_form` (Q-1023).
        assert!(allowed(Some(5), &[5, 6], false, false));
        assert!(allowed(Some(5), &[5, 6], true, true));
        assert!(!allowed(Some(7), &[5, 6], false, false));
        assert!(!allowed(Some(7), &[5, 6], true, false));
        assert!(!allowed(None, &[5, 6], false, false));
        assert!(allowed(None, &[5, 6], true, false));
        // `forms` empty and `no_form`: no form only.
        assert!(allowed(None, &[], true, false));
        assert!(!allowed(Some(5), &[], true, false));
        // Both empty: no form, or a form whose `skill_mode` isn't `listed`.
        assert!(allowed(None, &[], false, false));
        assert!(allowed(Some(5), &[], false, false));
        assert!(!allowed(Some(5), &[], false, true));
    }
}
