use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use cs_proto::{
    EntityId, EntityStatus, EntityStatuses, Role, ServerMessage, SkillCode, SkillInterruptedReason,
    StatusEntry, StatusUpdate,
    entity_state_bits::{HIDDEN, ROOTED, SILENCED, STUNNED},
};
use cs_script::{Value, View};
use cs_storage::{CharId, StatusInstance};
use serde::{Deserialize, Serialize};

use crate::data::skills::{
    CureOverTime, CureSide, EffectStat, SkillEffect, SkillFlag, SkillTables, Status, StatusCancellable,
    StatusEnd, StatusPersist, StatusRepeat, StatusState,
};
use crate::zone::{Zone, ZoneError, npc::Npc, rules::EntityView};

use super::checks::Relation;
use super::persistence::{Clock, LiveTimers, StatusDuration};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Modifier {
    pub(crate) value: String,
    pub(crate) add: i32,
    pub(crate) percent: u16,
    #[serde(default, rename = "override")]
    pub(crate) overrides: bool,
}

impl Modifier {
    pub(super) fn from_rule(value: &Value) -> Option<Self> {
        Some(Self {
            value: value.field("value")?.as_str()?.to_owned(),
            add: i32::try_from(value.field("add")?.as_int()?).ok()?,
            percent: u16::try_from(value.field("percent")?.as_int()?).ok()?,
            overrides: value
                .field("override")
                .and_then(|flag| flag.as_bool())
                .unwrap_or(false),
        })
    }

    fn rule_value(&self) -> Value {
        let fields = [
            ("value", Value::str(&self.value)),
            ("add", Value::Int(self.add.into())),
            ("percent", Value::Int(self.percent.into())),
        ];
        Value::record(
            fields
                .into_iter()
                .chain(self.overrides.then_some(("override", Value::Bool(true)))),
        )
    }

    fn valid(&self) -> bool {
        self.value.len() <= 255 && self.percent <= 10_000
    }
}

#[derive(Clone, Default)]
pub(in crate::zone) struct EffectSource {
    pub(in crate::zone) entity: Option<EntityId>,
    pub(in crate::zone) character: Option<CharId>,
    pub(in crate::zone) view: Option<EntityView>,
}

impl EffectSource {
    pub(in crate::zone) fn present(&self, zone: &Zone) -> Option<EntityId> {
        self.character
            .and_then(|id| zone.characters.get(&id).copied())
            .or(self.entity)
            .filter(|&id| zone.entity_ref(id).is_some())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub(super) struct Schedule {
    interval: f64,
    count: u16,
    next: u16,
    pub(super) change: i32,
    pub(super) mp: bool,
    pub(super) cast: u32,
    #[serde(default)]
    tail: u64,
    /// How far into the tick it was put on the status started, in seconds: its periodic ticks and
    /// its end count from that moment, as everything timed from a fire does (SKS-034, Q-2534).
    /// Zero for one put on in a tick, and in a payload saved before it was kept.
    #[serde(default)]
    lead: f64,
}

impl Schedule {
    pub(super) fn new(interval: f64, count: u16, change: i32, stat: EffectStat, cast: u32) -> Self {
        Self {
            interval,
            count,
            next: 1,
            change,
            mp: stat == EffectStat::Mp,
            cast,
            tail: 0,
            lead: 0.0,
        }
    }

    fn valid(self) -> bool {
        (0.05..=600.0).contains(&self.interval)
            && (1..=10_000).contains(&self.count)
            && (1..=self.count + 1).contains(&self.next)
            && self.lead.is_finite()
            && self.lead >= 0.0
    }

    /// The ticks from the tick it was put on to its `index`th periodic tick: the first boundary
    /// at or after its start + `index` intervals (SKS-054; from the fire's own moment, SKS-034,
    /// Q-2534), a time over a boundary by less than 10 µs, or by less than a millionth of itself,
    /// counting as on it, as in every rule that turns seconds into ticks (SKS-039, Q-2435).
    fn offset(self, index: u16, hz: u16) -> u32 {
        let ticks = super::super::npc::ticks(self.lead + self.interval * f64::from(index), hz);
        u32::try_from(ticks).unwrap_or(u32::MAX)
    }

    pub(super) fn duration(self) -> f64 {
        self.interval * f64::from(self.count)
    }
}

#[derive(Default, Deserialize, Serialize)]
pub(super) struct StatusPayload {
    modifiers: Vec<Modifier>,
    total: Option<f64>,
    schedule: Option<Schedule>,
    source_character: Option<u64>,
    pub(super) online_remaining_ms: Option<u64>,
}

pub(super) struct PendingStatus {
    pub(super) status: u16,
    pub(super) skill: Option<u32>,
    pub(super) item: Option<u32>,
    pub(super) beneficial: bool,
    pub(super) duration: f64,
    pub(super) modifiers: Vec<Modifier>,
    pub(super) source: EffectSource,
    pub(super) schedule: Option<Schedule>,
    pub(super) form: Option<u32>,
    pub(super) relation: Relation,
}

pub(super) struct LiveStatus {
    pub(super) id: u32,
    pub(super) saved: StatusInstance<Option<StatusDuration>>,
    pub(super) modifiers: Vec<Modifier>,
    total: Option<f64>,
    pub(super) schedule: Option<Schedule>,
    pub(super) source: EffectSource,
    preserve_payload: bool,
}

impl StatusPayload {
    pub(super) fn read(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }
}

impl LiveStatus {
    pub(super) fn restore(
        saved: StatusInstance<Option<StatusDuration>>,
        hz: u16,
        realtime: bool,
        payload: Option<StatusPayload>,
    ) -> Self {
        let preserve_payload = payload.is_none() && !saved.mods.is_empty();
        let mut payload = payload.unwrap_or_default();
        payload.modifiers.truncate(16);
        payload.modifiers.retain(Modifier::valid);
        let remaining = saved.time.map(|time| time.ticks as f64 / f64::from(hz));
        let total = payload
            .total
            .filter(|total| total.is_finite() && *total >= 0.0)
            .or(remaining);
        let mut schedule = payload
            .schedule
            .filter(|schedule| schedule.valid() && remaining.is_some());
        if realtime && let (Some(schedule), Some(time)) = (&mut schedule, saved.time) {
            // UTC time advances while logged out. Already elapsed ticks are not replayed.
            while schedule.next <= schedule.count && schedule_due(*schedule, time.ticks, hz) {
                schedule.next += 1;
            }
        }
        Self {
            id: 0,
            saved,
            modifiers: payload.modifiers,
            preserve_payload,
            total,
            schedule,
            source: EffectSource {
                character: payload.source_character.map(CharId),
                ..Default::default()
            },
        }
    }

    pub(super) fn encode_payload(&self, online_remaining_ms: Option<u64>) -> Vec<u8> {
        if self.preserve_payload {
            return self.saved.mods.clone();
        }
        serde_json::to_vec(&StatusPayload {
            modifiers: self.modifiers.clone(),
            total: self.total,
            schedule: self.schedule,
            source_character: self.source.character.map(|id| id.0),
            online_remaining_ms,
        })
        .unwrap_or_default()
    }

    /// A new instance put on `moment` into the current tick (zero in a tick): its end and its
    /// periodic ticks count from that moment, on the first boundary at or after it + their time
    /// (SKS-034, Q-2534).
    fn new(id: u32, mut incoming: PendingStatus, moment: Duration, hz: u16) -> Self {
        if let Some(schedule) = &mut incoming.schedule {
            schedule.lead = moment.as_secs_f64();
        }
        let total = (incoming.duration >= 0.0).then_some(incoming.duration);
        let time = total.map(|duration| {
            StatusDuration::from_ticks(incoming.schedule.map_or_else(
                || super::ticks_from(moment, duration, hz),
                |schedule| u64::from(schedule.offset(schedule.count, hz)),
            ))
        });
        let source_name = incoming
            .source
            .view
            .as_ref()
            .and_then(|view| Some(view.value().field("name")?.as_str()?.to_owned()));
        Self {
            id,
            saved: StatusInstance {
                status: incoming.status,
                skill: incoming.skill,
                item: incoming.item,
                beneficial: incoming.beneficial,
                time,
                mods: Vec::new(),
                form: incoming.form,
                source_name,
                extended: false,
            },
            modifiers: incoming.modifiers,
            preserve_payload: false,
            total,
            schedule: incoming.schedule,
            source: incoming.source,
        }
    }

    pub(super) fn due(&self, hz: u16) -> bool {
        self.schedule
            .zip(self.saved.time)
            .is_some_and(|(schedule, time)| {
                schedule.next <= schedule.count && schedule_due(schedule, time.ticks, hz)
            })
    }

    fn remaining(&self, hz: u16) -> Option<f32> {
        self.saved
            .time
            .map(|time| super::seconds(time.ticks, hz).min(604_800.0))
    }

    fn wire(&self, row: Status<'_>, hz: u16) -> StatusEntry {
        StatusEntry {
            instance: self.id,
            status: self.saved.status,
            skill: self.saved.skill,
            item: self.saved.item,
            beneficial: self.saved.beneficial,
            remaining: self.remaining(hz),
            total: self.total.map(|v| v as f32),
            cancellable: cancellable(row, self.saved.beneficial),
            form: self.saved.form,
            extended: self.saved.extended,
        }
    }
}

fn schedule_due(schedule: Schedule, remaining: u64, hz: u16) -> bool {
    remaining
        <= schedule.tail.saturating_add(u64::from(
            schedule
                .offset(schedule.count, hz)
                .saturating_sub(schedule.offset(schedule.next, hz)),
        ))
}

fn cancellable(row: Status<'_>, beneficial: bool) -> bool {
    match row.cancellable {
        StatusCancellable::Never => false,
        StatusCancellable::Beneficial => beneficial,
        StatusCancellable::Always => true,
    }
}

fn strength(modifiers: &[Modifier]) -> u64 {
    modifiers
        .iter()
        .map(|m| u64::from(m.add.unsigned_abs()) + u64::from(m.percent.abs_diff(100)))
        .sum()
}

fn mods_value(modifiers: &[Modifier]) -> Value {
    Value::List(modifiers.iter().map(Modifier::rule_value).collect())
}

#[derive(Default)]
pub(crate) struct StatusEffects {
    pub(crate) modifiers: Vec<Modifier>,
    pub(crate) statuses: Vec<Value>,
    pub(crate) states: Vec<StatusState>,
}

impl StatusEffects {
    pub(crate) fn state_value(&self) -> Value {
        Value::Flags(
            self.states
                .iter()
                .map(|state| state.symbol().to_owned())
                .collect(),
        )
    }

    pub(crate) fn factor(&self, key: &str) -> f64 {
        if matches!(key, "move_speed" | "attack_speed" | "cast_speed")
            && let Some(factor) = self.override_factor(key)
        {
            return factor;
        }
        self.modifiers
            .iter()
            .filter(|modifier| modifier.value == key)
            .map(|modifier| f64::from(modifier.percent) / 100.0)
            .product()
    }

    pub(super) fn override_factor(&self, key: &str) -> Option<f64> {
        // Modifiers are collected in instance order, oldest first.
        self.modifiers
            .iter()
            .rfind(|modifier| modifier.value == key && modifier.overrides)
            .map(|modifier| f64::from(modifier.percent) / 100.0)
    }

    pub(crate) fn value(&self, key: &str, base: f64) -> f64 {
        let add: f64 = self
            .modifiers
            .iter()
            .filter(|modifier| modifier.value == key)
            .map(|modifier| f64::from(modifier.add))
            .sum();
        base * self.factor(key) + add
    }

    pub(crate) fn base_inputs(&self, base: &BTreeMap<String, Value>) -> BTreeMap<String, Value> {
        let mut inputs = base.clone();
        for modifier in &self.modifiers {
            if let Some(key) = modifier.value.strip_prefix("base.") {
                let input = inputs.entry(key.to_owned()).or_insert(Value::Int(0));
                let value = input.as_int().unwrap_or_default() * i64::from(modifier.percent) / 100
                    + i64::from(modifier.add);
                *input = Value::Int(value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)));
            }
        }
        inputs
    }

    pub(in crate::zone) fn bits(&self) -> u32 {
        self.states.iter().fold(0, |bits, state| {
            bits | match state {
                StatusState::Stunned => STUNNED,
                StatusState::Rooted => ROOTED,
                StatusState::Silenced => SILENCED,
                StatusState::Stealth => HIDDEN,
                _ => 0,
            }
        })
    }
}

impl LiveTimers {
    pub(in crate::zone) fn detection(
        &self,
        tables: &crate::data::skills::SkillTables,
        requires_npc_effect: bool,
    ) -> Option<f64> {
        self.statuses
            .iter()
            .filter_map(|status| {
                let row = tables.status(status.saved.status)?;
                ((!requires_npc_effect || row.npc_effect) && row.states.contains(StatusState::Detect))
                    .then_some(f64::from(row.detect_range))
            })
            .max_by(f64::total_cmp)
    }

    pub(in crate::zone) fn effects(
        &self,
        tables: &SkillTables,
        hz: u16,
        requires_npc_effect: bool,
    ) -> StatusEffects {
        let mut effects = StatusEffects::default();
        for status in &self.statuses {
            let Some(row) = tables
                .status(status.saved.status)
                .filter(|row| !requires_npc_effect || row.npc_effect)
            else {
                continue;
            };
            for state in row.states.iter() {
                if !effects.states.contains(&state) {
                    effects.states.push(state);
                }
            }
            effects.modifiers.extend(status.modifiers.iter().cloned());
            effects.statuses.push(Value::record([
                ("status", Value::str(row.key)),
                (
                    "skill",
                    status
                        .saved
                        .skill
                        .map_or(Value::Nil, |skill| Value::Int(skill.into())),
                ),
                ("mods", mods_value(&status.modifiers)),
                ("beneficial", Value::Bool(status.saved.beneficial)),
                (
                    "remaining",
                    status
                        .remaining(hz)
                        .map_or(Value::Nil, |remaining| Value::Real(remaining.into())),
                ),
            ]));
        }
        effects
    }

    pub(in crate::zone) fn form(&self) -> Option<u32> {
        self.statuses.iter().rev().find_map(|status| status.saved.form)
    }

    fn layers(&self, tables: &SkillTables) -> BTreeSet<u8> {
        self.statuses
            .iter()
            .filter(|status| !status.saved.beneficial)
            .filter_map(|status| tables.status(status.saved.status).map(|row| row.layer))
            .filter(|&layer| layer != 0)
            .collect()
    }

    pub(in crate::zone) fn full_statuses(&self, tables: &SkillTables, hz: u16) -> StatusUpdate {
        StatusUpdate {
            full: true,
            set: self
                .statuses
                .iter()
                .filter_map(|status| Some(status.wire(tables.status(status.saved.status)?, hz)))
                .collect(),
            removed: Vec::new(),
        }
    }
}

impl Zone {
    pub(in crate::zone) fn gm_apply_status(
        &mut self,
        target: EntityId,
        status: u16,
        duration: f64,
        caller: CharId,
    ) -> Result<(), ZoneError> {
        let entity = self.resident_in_zone(caller).map(|player| player.spawn.id);
        let relation = entity.map_or(Relation::Friend, |source| self.relation(source, target));
        let source = EffectSource {
            entity,
            character: Some(caller),
            view: entity.and_then(|id| self.entity_view(id).ok().flatten()),
        };
        let incoming = PendingStatus {
            status,
            skill: None,
            item: None,
            beneficial: relation != Relation::Enemy,
            duration,
            modifiers: Vec::new(),
            source,
            schedule: None,
            form: None,
            relation,
        };
        self.apply_status(target, incoming, false)
            .then_some(())
            .ok_or(ZoneError::GmArgument("status was refused"))
    }

    /// Turns the entity's layer `layer` (SKS-070) on or off through its harmful instances, for
    /// the capture replay (REF-020A): on applies an untimed harmful instance, with no mods and
    /// no source, of the lowest-id status whose `layer` is `layer`, by `apply_status` and the
    /// row's enemy `repeat`; off ends every harmful instance of a status with that layer. The
    /// layer change then reaches the party as any other does (`PartyStatus`, NQS-065), when the
    /// entity has one. A layer already in the asked state is left as it is.
    ///
    /// Q-1749: true when an instance was applied or ended, false for a no-op (nothing sent).
    #[cfg(feature = "test-hooks")]
    pub(in crate::zone) fn replay_layer(
        &mut self,
        target: EntityId,
        layer: u8,
        on: bool,
    ) -> Result<bool, ZoneError> {
        if layer == 0 {
            return Err(ZoneError::GmArgument("party status kind 0 is not a layer"));
        }
        let tables = &self.simulation.data.skills;
        let Some(status) = tables
            .statuses
            .as_ref()
            .and_then(|rows| rows.iter().find(|row| row.layer == layer))
            .and_then(|row| u16::try_from(row.id).ok())
        else {
            return Err(ZoneError::GmArgument("no status has that layer"));
        };
        if self.status_layers(target).contains(&layer) == on {
            return Ok(false);
        }
        if !on {
            let ids: Vec<_> = self
                .status_timers(target)
                .into_iter()
                .flat_map(|timers| &timers.statuses)
                .filter(|instance| {
                    !instance.saved.beneficial
                        && tables
                            .status(instance.saved.status)
                            .is_some_and(|row| row.layer == layer)
                })
                .map(|instance| instance.id)
                .collect();
            self.change_statuses(target, &ids, None);
            return Ok(!ids.is_empty());
        }
        let incoming = PendingStatus {
            status,
            skill: None,
            item: None,
            beneficial: false,
            duration: -1.0,
            modifiers: Vec::new(),
            source: EffectSource {
                entity: None,
                character: None,
                view: None,
            },
            schedule: None,
            form: None,
            relation: Relation::Enemy,
        };
        self.apply_status(target, incoming, false)
            .then_some(true)
            .ok_or(ZoneError::GmArgument("status was refused"))
    }

    pub(in crate::zone) fn gm_end_statuses(&mut self, target: EntityId, status: Option<u16>) {
        self.end_statuses_matching(target, |row| status.is_none_or(|id| row.id == u32::from(id)));
    }

    fn status_timers(&self, id: EntityId) -> Option<&LiveTimers> {
        self.residents
            .get(&id)
            .map(|player| &player.skill_timers)
            .or_else(|| self.npcs.entities.get(&id).map(|npc| &npc.skill_timers))
    }

    pub(super) fn status_timers_mut(&mut self, id: EntityId) -> Option<&mut LiveTimers> {
        if let Some(player) = self.residents.get_mut(&id) {
            Some(&mut player.skill_timers)
        } else {
            self.npcs.entities.get_mut(&id).map(|npc| &mut npc.skill_timers)
        }
    }

    pub(in crate::zone) fn skill_active(&self, id: EntityId, state: StatusState) -> bool {
        self.residents
            .get(&id)
            .is_some_and(|player| state == StatusState::Stunned && player.locks.stunned)
            || self.status_timers(id).is_some_and(|timers| {
                timers.has_state(
                    &self.simulation.data.skills,
                    state,
                    self.npcs.entities.get(&id).is_some_and(Npc::requires_npc_effect),
                )
            })
    }

    pub(super) fn apply_status(&mut self, target: EntityId, incoming: PendingStatus, area: bool) -> bool {
        let tables = &self.simulation.data.skills;
        let Some(row) = tables.status(incoming.status) else {
            return false;
        };
        let Some(timers) = self.status_timers(target) else {
            return false;
        };
        if row.states.contains(StatusState::Stealth) && self.skill_active(target, StatusState::BlocksStealth)
        {
            return false;
        }
        let slot = row.slot.unwrap_or(incoming.status);
        let held: Vec<_> = timers
            .statuses
            .iter()
            .filter(|status| {
                tables
                    .status(status.saved.status)
                    .is_some_and(|other| other.slot.unwrap_or(status.saved.status) == slot)
            })
            .collect();
        let default = if incoming.relation == Relation::Enemy {
            row.repeat
        } else {
            row.repeat_friendly.unwrap_or(row.repeat)
        };
        let policy = self
            .status_policy(target, &incoming, slot, area, &held)
            .unwrap_or(default);
        let remove = match policy {
            _ if held.is_empty() => Vec::new(),
            StatusRepeat::Refuse => return false,
            StatusRepeat::RefuseSameKind
                if held
                    .iter()
                    .any(|status| status.saved.beneficial == incoming.beneficial) =>
            {
                return false;
            }
            StatusRepeat::KeepStronger
                if held
                    .iter()
                    .any(|status| strength(&status.modifiers) >= strength(&incoming.modifiers)) =>
            {
                return false;
            }
            StatusRepeat::Separate => held
                .iter()
                .take(
                    held.len()
                        .saturating_add(1)
                        .saturating_sub(usize::from(row.max_instances)),
                )
                .map(|status| status.id)
                .collect(),
            _ => held.iter().map(|status| status.id).collect(),
        };
        let retained = |status: &&LiveStatus| !remove.contains(&status.id);
        let settings = &self.simulation.skills;
        if timers.statuses.iter().filter(retained).count() >= settings.statuses_max
            || (incoming.schedule.is_some()
                && timers
                    .statuses
                    .iter()
                    .filter(retained)
                    .filter(|status| status.schedule.is_some())
                    .count()
                    >= settings.over_time_max)
        {
            return false;
        }
        let Some(id) = self.population.allocate_status() else {
            return false;
        };
        let now = self.tick;
        if let Some(timers) = self.status_timers_mut(target) {
            timers.advance(now);
        }
        let status = LiveStatus::new(id, incoming, self.landing_moment, self.hz);
        let instant = status.saved.time.is_some_and(|time| time.ticks == 0);
        self.change_statuses(target, &remove, Some(status));
        if instant {
            self.change_statuses(target, &[id], None);
        }
        true
    }

    fn status_policy(
        &self,
        target: EntityId,
        incoming: &PendingStatus,
        slot: u16,
        area: bool,
        held: &[&LiveStatus],
    ) -> Option<StatusRepeat> {
        if !self.rules.is_scripted("status_repeat") {
            return None;
        }
        let instance = |status, beneficial, duration, modifiers: &[Modifier], relation| {
            let fields = [
                ("status", Value::Int(i64::from(status))),
                ("slot", Value::Int(slot.into())),
                ("beneficial", Value::Bool(beneficial)),
                ("duration", Value::Real(f64::min(duration, 604_800.0))),
                ("mods", mods_value(modifiers)),
            ];
            Value::View(View::new(fields.into_iter().chain(relation)))
        };
        let held = Value::List(
            held.iter()
                .map(|status| {
                    instance(
                        status.saved.status,
                        status.saved.beneficial,
                        status.total.unwrap_or(-1.0),
                        &status.modifiers,
                        None,
                    )
                })
                .collect(),
        );
        let relation = match incoming.relation {
            Relation::Same => "self",
            Relation::Friend => "friend",
            Relation::Enemy => "enemy",
        };
        let new = instance(
            incoming.status,
            incoming.beneficial,
            incoming.duration,
            &incoming.modifiers,
            Some(("relation", Value::enum_name(relation))),
        );
        let value = self.rules.call_override(
            "status_repeat",
            &[
                self.entity_view(target).ok()??.value(),
                held,
                new,
                Value::Bool(area),
            ],
        )?;
        let policy = value.field("policy").unwrap_or(value);
        StatusRepeat::from_name(policy.as_str()?)
    }

    pub(in crate::zone) fn cancel_companion_status(&mut self, target: EntityId, kind: u32) -> bool {
        let Ok(kind) = u16::try_from(kind) else {
            return false;
        };
        let instance = self.status_timers(target).and_then(|timers| {
            timers
                .statuses
                .iter()
                .rev()
                .find(|status| {
                    status.saved.status == kind
                        && self
                            .simulation
                            .data
                            .skills
                            .status(kind)
                            .is_some_and(|row| cancellable(row, status.saved.beneficial))
                })
                .map(|status| status.id)
        });
        if let Some(id) = instance {
            self.cancel_status(target, id);
        }
        instance.is_some()
    }

    pub(super) fn cancel_status(&mut self, target: EntityId, id: u32) {
        if self.status_timers(target).is_some_and(|timers| {
            timers.statuses.iter().any(|status| {
                status.id == id
                    && self
                        .simulation
                        .data
                        .skills
                        .status(status.saved.status)
                        .is_some_and(|row| cancellable(row, status.saved.beneficial))
            })
        }) {
            self.change_statuses(target, &[id], None);
        }
    }

    pub(in crate::zone) fn end_statuses(&mut self, entity: EntityId, event: StatusEnd) {
        self.end_statuses_matching(entity, |row| row.ends_on.contains(event));
    }

    pub(in crate::zone) fn end_logout_statuses(&mut self, entity: EntityId) {
        self.end_statuses_matching(entity, |row| row.persist == StatusPersist::None);
    }

    fn end_statuses_matching(&mut self, entity: EntityId, matches: impl Fn(Status<'_>) -> bool) {
        let Some(timers) = self.status_timers(entity) else {
            return;
        };
        let ids: Vec<_> = timers
            .statuses
            .iter()
            .filter(|status| {
                self.simulation
                    .data
                    .skills
                    .status(status.saved.status)
                    .is_some_and(&matches)
            })
            .map(|status| status.id)
            .collect();
        self.change_statuses(entity, &ids, None);
    }

    pub(super) fn cure_statuses(&mut self, entity: EntityId, effect: &SkillEffect<'_>) {
        let limit = if effect.cure_max == 0 {
            usize::MAX
        } else {
            usize::from(effect.cure_max)
        };
        let ids: Vec<_> = self
            .status_timers(entity)
            .into_iter()
            .flat_map(|timers| &timers.statuses)
            .filter(|status| {
                (match effect.cure_side {
                    CureSide::Any => true,
                    CureSide::Harmful => !status.saved.beneficial,
                    CureSide::Beneficial => status.saved.beneficial,
                }) && (match effect.cure_over_time {
                    CureOverTime::Any => true,
                    CureOverTime::Only => status.schedule.is_some(),
                    CureOverTime::None => status.schedule.is_none(),
                }) && (effect.cure_statuses.is_empty()
                    || effect.cure_statuses.iter().any(|id| id == status.saved.status))
            })
            .take(limit)
            .map(|status| status.id)
            .collect();
        self.change_statuses(entity, &ids, None);
    }

    pub(super) fn clear_statuses(&mut self, entity: EntityId) {
        self.end_statuses_matching(entity, |_| true);
    }

    pub(super) fn check_extension(&self, entity: EntityId, instance: Option<u32>) -> Result<(), SkillCode> {
        let status = self
            .status_timers(entity)
            .and_then(|timers| timers.statuses.iter().find(|status| Some(status.id) == instance))
            .ok_or(SkillCode::NoTarget)?;
        if status.total.is_none()
            || !status
                .saved
                .skill
                .and_then(|skill| self.skill_row(skill))
                .is_some_and(|skill| skill.flags.contains(SkillFlag::Extendable))
        {
            return Err(SkillCode::BadTarget);
        }
        if status.saved.extended {
            return Err(SkillCode::Already);
        }
        Ok(())
    }

    pub(super) fn extend_status(&mut self, entity: EntityId, instance: u32, effect: &SkillEffect<'_>) {
        let tables = &self.simulation.data.skills;
        let Some(player) = self.residents.get_mut(&entity) else {
            return;
        };
        let Some(status) = player.skill_timers.statuses.iter_mut().find(|s| s.id == instance) else {
            return;
        };
        let (Some(total), Some(time), Some(row)) = (
            status.total,
            &mut status.saved.time,
            tables.status(status.saved.status),
        ) else {
            return;
        };
        let added = total * f64::from(effect.percent) / 100.0 + f64::from(effect.duration.max(0.0));
        let ticks = super::ticks(added, self.hz);
        time.ticks = time.ticks.saturating_add(ticks);
        if let Some(schedule) = &mut status.schedule {
            schedule.tail = schedule.tail.saturating_add(ticks);
        }
        status.total = Some((total + added).min(f64::from(f32::MAX)));
        status.saved.extended = true;
        let entry = status.wire(row, self.hz);
        player.output.send(
            Role::World,
            ServerMessage::StatusUpdate(StatusUpdate {
                full: false,
                set: vec![entry],
                removed: Vec::new(),
            }),
        );
        player.refresh_status_effects(tables, self.hz);
        player
            .rule_stats
            .statuses
            .clone_from(&player.status_effects.statuses);
        player.publish_skill_timers(
            tables,
            Clock::sample(self.tick, self.hz),
            self.simulation.skill_cooldowns_persist,
        );
    }

    pub(in crate::zone) fn status_layers(&self, entity: EntityId) -> BTreeSet<u8> {
        self.status_timers(entity).map_or_else(BTreeSet::new, |timers| {
            timers.layers(&self.simulation.data.skills)
        })
    }

    fn party_status(&self, entity: EntityId, layer: u8, on: bool) {
        if let Some(player) = self.residents.get(&entity)
            && let Some(parties) = self.simulation.parties(self.world)
        {
            parties.status(player.character.id, layer, on);
        }
    }

    fn change_statuses(&mut self, entity: EntityId, removed: &[u32], incoming: Option<LiveStatus>) {
        if removed.is_empty() && incoming.is_none() {
            return;
        }
        let before = self.entity_statuses(entity);
        let old_form = self.status_timers(entity).and_then(LiveTimers::form);
        let layers = self.status_layers(entity);
        let was_hidden = self.skill_active(entity, StatusState::Stealth);
        let detection = self.detect_range(entity);
        let was_stunned = self.skill_active(entity, StatusState::Stunned);
        let was_silenced = self.skill_active(entity, StatusState::Silenced);
        let was_locked = self.movement_locked(entity);
        let hz = self.hz;
        let Some(timers) = self.status_timers_mut(entity) else {
            return;
        };
        timers.statuses.retain(|status| !removed.contains(&status.id));
        let added = incoming.as_ref().map(|status| status.id);
        timers.statuses.extend(incoming);
        self.note_stealth(entity);
        let tables = &self.simulation.data.skills;
        let set = added
            .and_then(|id| {
                let status = self
                    .status_timers(entity)?
                    .statuses
                    .iter()
                    .find(|status| status.id == id)?;
                Some(status.wire(tables.status(status.saved.status)?, hz))
            })
            .into_iter()
            .collect();
        if let Some(player) = self.residents.get_mut(&entity) {
            player.output.send(
                Role::World,
                ServerMessage::StatusUpdate(StatusUpdate {
                    full: false,
                    set,
                    removed: removed.to_vec(),
                }),
            );
            let previous = player.current_stats();
            let old_state = player.spawn.state;
            player.refresh_status_effects(tables, hz);
            let speed =
                player.base_speed * player.gm_speed * player.status_effects.factor("move_speed") as f32;
            player
                .movement
                .set_factor(self.tick, self.tick_at, speed, &self.simulation.movement);
            player.rederive(&self.simulation.stats, &self.rules);
            player.update_saved_skill_timers(
                tables,
                Clock::sample(self.tick, hz),
                self.simulation.skill_cooldowns_persist,
            );
            player.publish_snapshot();
            if previous != player.current_stats() {
                player.send_stats();
            }
            let position = player.spawn.position;
            let state_changed = old_state != player.spawn.state
                || previous.hp != player.stats.hp
                || previous.hp_max != player.stats.hp_max;
            if state_changed {
                self.publish_state_at(entity, position);
            }
        } else {
            self.refresh_npc_statuses(entity);
        }
        if was_hidden != self.skill_active(entity, StatusState::Stealth)
            || detection != self.detect_range(entity)
        {
            self.refresh_stealth_interest(entity);
        }
        if old_form != self.status_timers(entity).and_then(LiveTimers::form) {
            self.publish_form_looks(entity);
        }
        let after_layers = self.status_layers(entity);
        for &layer in layers.symmetric_difference(&after_layers) {
            self.party_status(entity, layer, after_layers.contains(&layer));
        }
        self.note_movement_lock(entity, was_locked);
        if !was_stunned && self.skill_active(entity, StatusState::Stunned) {
            if let Some(player) = self.residents.get_mut(&entity) {
                player.targeting.stop();
                player.pending_move = None;
                player.movement.place(self.tick, self.tick_at);
            }
            self.interrupt_main(entity, SkillInterruptedReason::Stunned);
        } else if !was_silenced && self.skill_active(entity, StatusState::Silenced) {
            self.interrupt_main(entity, SkillInterruptedReason::Silenced);
        }
        let after = self.entity_statuses(entity);
        if before != after {
            self.send_entity_update(
                entity,
                &self.neighbours(entity),
                &ServerMessage::EntityStatuses(after),
            );
        }
    }

    pub(in crate::zone) fn entity_statuses(&self, id: EntityId) -> EntityStatuses {
        let statuses = self
            .status_timers(id)
            .into_iter()
            .flat_map(|timers| &timers.statuses)
            .filter_map(|status| {
                self.simulation
                    .data
                    .skills
                    .status(status.saved.status)
                    .filter(|row| row.visible)?;
                Some(EntityStatus {
                    status: status.saved.status,
                    skill: status.saved.skill,
                })
            })
            .collect();
        EntityStatuses { id, statuses }
    }

    pub(in crate::zone) fn spawn_statuses(
        &self,
        entity: EntityId,
        send: impl FnOnce(ServerMessage) -> bool,
    ) -> bool {
        let statuses = self.entity_statuses(entity);
        statuses.statuses.is_empty() || send(ServerMessage::EntityStatuses(statuses))
    }

    pub(in crate::zone) async fn tick_statuses(&mut self) {
        let clock = Clock::sample(self.tick, self.hz);
        let mut active = Vec::new();
        for (&id, player) in self.residents.iter_mut().filter(|(_, player)| !player.frozen) {
            if player.skill_timers.advance(self.tick) {
                player.rule_stats.statuses = player
                    .skill_timers
                    .effects(&self.simulation.data.skills, self.hz, false)
                    .statuses;
                player
                    .status_effects
                    .statuses
                    .clone_from(&player.rule_stats.statuses);
                player.publish_skill_timers(
                    &self.simulation.data.skills,
                    clock,
                    self.simulation.skill_cooldowns_persist,
                );
                if !player.skill_timers.statuses.is_empty() {
                    active.push(id);
                }
            }
        }
        self.npcs.status_owners.retain(|id| {
            let Some(npc) = self.npcs.entities.get_mut(id) else {
                return false;
            };
            if npc.skill_timers.advance(self.tick) {
                active.push(*id);
            }
            true
        });
        for entity in active {
            let Some(timers) = self.status_timers(entity) else {
                continue;
            };
            let ids: Vec<_> = timers
                .statuses
                .iter()
                .filter(|status| status.due(self.hz) || status.saved.time.is_some_and(|time| time.ticks == 0))
                .map(|status| status.id)
                .collect();
            for id in ids {
                self.tick_status(entity, id).await;
            }
        }
    }

    async fn tick_status(&mut self, entity: EntityId, id: u32) {
        loop {
            let hz = self.hz;
            let Some(status) = self
                .status_timers_mut(entity)
                .and_then(|timers| timers.statuses.iter_mut().find(|status| status.id == id))
            else {
                return;
            };
            if status.due(hz)
                && let Some(schedule) = &mut status.schedule
            {
                schedule.next += 1;
                let (schedule, source, skill, row) = (
                    *schedule,
                    status.source.clone(),
                    status.saved.skill,
                    status.saved.status,
                );
                let change_vitals = !self
                    .npcs
                    .entities
                    .get(&entity)
                    .is_some_and(Npc::requires_npc_effect)
                    || self
                        .simulation
                        .data
                        .skills
                        .status(row)
                        .is_some_and(|row| row.npc_effect);
                if let Some(player) = self.residents.get_mut(&entity) {
                    player.publish_skill_timers(
                        &self.simulation.data.skills,
                        Clock::sample(self.tick, self.hz),
                        self.simulation.skill_cooldowns_persist,
                    );
                }
                if change_vitals {
                    self.periodic_effect(entity, schedule, &source, skill, row).await;
                }
            } else {
                if status.saved.time.is_some_and(|time| time.ticks == 0) {
                    self.change_statuses(entity, &[id], None);
                }
                return;
            }
        }
    }
}

impl super::super::Resident {
    pub(in crate::zone) fn refresh_status_effects(&mut self, tables: &SkillTables, hz: u16) {
        self.status_effects = self.skill_timers.effects(tables, hz, false);
        self.spawn.form = self.skill_timers.form();
        self.spawn.state =
            (self.spawn.state & !(STUNNED | ROOTED | SILENCED | HIDDEN)) | self.status_effects.bits();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]

    use super::*;

    fn modifier(value: &str, percent: u16) -> Modifier {
        Modifier {
            value: value.to_owned(),
            add: 1,
            percent,
            overrides: false,
        }
    }

    fn saved(ticks: Option<u64>, mods: Vec<u8>) -> StatusInstance<Option<StatusDuration>> {
        StatusInstance {
            status: 1,
            skill: Some(9),
            item: None,
            beneficial: true,
            time: ticks.map(StatusDuration::from_ticks),
            mods,
            form: None,
            source_name: None,
            extended: false,
        }
    }

    /// SKS-057: a restored instance keeps at most 16 mods, then drops each whose value is past
    /// 255 bytes or whose percent is past 10,000 (both edges kept).
    #[test]
    fn sks_057_restored_mods_keep_at_most_16_within_their_bounds() {
        let mut modifiers = vec![
            modifier(&"v".repeat(256), 100),
            modifier("attack", 10_001),
            modifier(&"w".repeat(255), 10_000),
        ];
        modifiers.extend((3..18).map(|i| modifier(&format!("m{i}"), 100)));
        let payload = StatusPayload {
            modifiers,
            ..Default::default()
        };
        let status = LiveStatus::restore(saved(Some(40), Vec::new()), 20, false, Some(payload));
        assert_eq!(status.modifiers.len(), 14);
        assert_eq!(status.modifiers[0].value.len(), 255);
        assert_eq!(status.modifiers[0].percent, 10_000);
        assert_eq!(status.modifiers[13].value, "m15");
    }

    fn schedule(interval: f64, count: u16, next: u16) -> Schedule {
        Schedule {
            next,
            ..Schedule::new(interval, count, -5, EffectStat::Hp, 3)
        }
    }

    fn restored(ticks: Option<u64>, realtime: bool, payload: StatusPayload) -> LiveStatus {
        LiveStatus::restore(saved(ticks, Vec::new()), 20, realtime, Some(payload))
    }

    fn with_schedule(schedule: Schedule) -> StatusPayload {
        StatusPayload {
            schedule: Some(schedule),
            ..Default::default()
        }
    }

    /// SKS-054: a restored over-time schedule is kept only within the rule's bounds (interval
    /// 0.05 - 600 s, 1 - 10,000 ticks, the next tick at most one past the last) and only on a
    /// timed instance; each bound is checked on its own.
    #[test]
    fn sks_054_restored_schedules_keep_the_over_time_bounds() {
        for (interval, count, next, kept) in [
            (0.05, 1, 1, true),
            (600.0, 10_000, 10_001, true),
            (1.0, 4, 5, true),
            (0.04, 4, 1, false),
            (600.5, 4, 1, false),
            (1.0, 0, 1, false),
            (1.0, 10_001, 1, false),
            (1.0, 4, 0, false),
            (1.0, 4, 6, false),
        ] {
            let status = restored(Some(80), false, with_schedule(schedule(interval, count, next)));
            assert_eq!(status.schedule.is_some(), kept, "{interval} {count} {next}");
        }
        let untimed = restored(None, false, with_schedule(schedule(1.0, 4, 1)));
        assert!(untimed.schedule.is_none());
    }

    /// SKS-054: tick k of a schedule falls ceil(hz x k x interval) ticks after the apply tick; a
    /// product that is a whole number but for float noise is that whole number. The schedule's
    /// duration is interval x n.
    #[test]
    fn sks_054_over_time_ticks_fall_at_the_ceiling_of_their_offset() {
        assert_eq!(schedule(0.11, 4, 1).offset(1, 20), 3);
        assert_eq!(schedule(0.07, 5, 1).offset(5, 20), 7);
        assert_eq!(schedule(0.5, 4, 1).offset(3, 20), 30);
        assert!((schedule(0.5, 4, 1).duration() - 2.0).abs() < 1e-9);
        assert!((schedule(3.0, 5, 1).duration() - 15.0).abs() < 1e-9);
    }

    /// SKS-054, SKS-039 (Q-2435): a periodic tick over a boundary by less than 10 µs (or a
    /// millionth of its time) falls on that boundary, also for a status put on in a tick: 0.500005
    /// s is 10 ticks at 20 Hz, an interval of 1.35 s read as `f32` (1.350000024 s) 27; 0.50002 s
    /// (20 µs over) is 11.
    #[test]
    fn sks_054_q_2435_a_periodic_tick_just_over_a_boundary_falls_on_it() {
        assert_eq!(schedule(0.500_005, 4, 1).offset(1, 20), 10);
        assert_eq!(schedule(f64::from(1.35_f32), 4, 1).offset(1, 20), 27);
        assert_eq!(schedule(0.500_02, 4, 1).offset(1, 20), 11);
    }

    /// SKS-034, SKS-054 (Q-2534): a status put on part-way into a tick (at a fire's own moment)
    /// counts its periodic ticks and its end from that moment: each on the first boundary at or
    /// after it + its time. On the boundary they keep their ticks; a schedule saved before the
    /// moment was kept reads as one put on at the boundary.
    #[test]
    fn sks_034_q_2534_a_status_counts_from_the_moment_it_is_put_on() {
        let ms = Duration::from_millis;
        let pending = |duration, schedule| PendingStatus {
            status: 1,
            skill: Some(3),
            item: None,
            beneficial: false,
            duration,
            modifiers: Vec::new(),
            source: EffectSource::default(),
            schedule,
            form: None,
            relation: Relation::Enemy,
        };
        let ticks = |status: &LiveStatus| status.saved.time.map(|time| time.ticks);
        let offsets = |status: &LiveStatus| {
            let schedule = status.schedule.unwrap();
            (1..=schedule.count)
                .map(|index| schedule.offset(index, 20))
                .collect::<Vec<_>>()
        };
        // Its end: 0.5 s from the boundary is 10 ticks; from 17 ms in, 11; from 45 ms in, 0.51 s is 12.
        assert_eq!(
            ticks(&LiveStatus::new(1, pending(0.5, None), Duration::ZERO, 20)),
            Some(10)
        );
        assert_eq!(
            ticks(&LiveStatus::new(1, pending(0.5, None), ms(17), 20)),
            Some(11)
        );
        assert_eq!(
            ticks(&LiveStatus::new(
                1,
                pending(f64::from(0.51_f32), None),
                ms(45),
                20
            )),
            Some(12)
        );
        // Untimed stays untimed; no time ends at once.
        assert_eq!(ticks(&LiveStatus::new(1, pending(-1.0, None), ms(17), 20)), None);
        assert_eq!(
            ticks(&LiveStatus::new(1, pending(0.0, None), ms(17), 20)),
            Some(0)
        );

        // Its periodic ticks: 0.5 s apart from the boundary on 10, 20; from 17 ms in on 11, 21,
        // which is also its end; 0.51 s apart from 17 ms in on 11, 21.
        let periodic = |interval, count, moment| {
            LiveStatus::new(1, pending(1.0, Some(schedule(interval, count, 1))), moment, 20)
        };
        let boundary = periodic(0.5, 2, Duration::ZERO);
        assert_eq!((offsets(&boundary), ticks(&boundary)), (vec![10, 20], Some(20)));
        let late = periodic(0.5, 2, ms(17));
        assert_eq!((offsets(&late), ticks(&late)), (vec![11, 21], Some(21)));
        assert!(!late.due(20));
        let fraction = periodic(0.51, 2, ms(17));
        assert_eq!((offsets(&fraction), ticks(&fraction)), (vec![11, 21], Some(21)));
        // The 0.125 s steps of SKS-054 from 17 ms in: 0.142, 0.267, 0.392, 0.517 s.
        assert_eq!(offsets(&periodic(0.125, 4, ms(17))), [3, 6, 8, 11]);

        // A payload saved before the moment was kept: a schedule from the boundary.
        let saved: Schedule = serde_json::from_str(
            r#"{"interval":0.5,"count":2,"next":1,"change":-5,"mp":false,"cast":3,"tail":0}"#,
        )
        .unwrap();
        assert_eq!((saved.offset(1, 20), saved.offset(2, 20)), (10, 20));
        assert!(saved.valid());
        let mut negative = saved;
        negative.lead = -0.1;
        assert!(!negative.valid());
        negative.lead = f64::INFINITY;
        assert!(!negative.valid());
    }

    /// SKS-054, SKS-091: with real time, the ticks that fell due while logged out are skipped,
    /// not replayed; a schedule with nothing elapsed keeps its next tick, and online time keeps
    /// every tick.
    #[test]
    fn sks_054_091_real_time_restore_skips_the_elapsed_ticks() {
        // 4 ticks a second apart at 20 Hz: offsets 20, 40, 60, 80; 50 ticks left = 30 elapsed.
        let partly = restored(Some(50), true, with_schedule(schedule(1.0, 4, 1)));
        assert_eq!(partly.schedule.unwrap().next, 2);
        let fresh = restored(Some(80), true, with_schedule(schedule(1.0, 4, 1)));
        assert_eq!(fresh.schedule.unwrap().next, 1);
        let online = restored(Some(50), false, with_schedule(schedule(1.0, 4, 1)));
        assert_eq!(online.schedule.unwrap().next, 1);
    }

    /// SKS-091: a restored total that is negative or not finite falls back to the remaining
    /// time (ticks / hz); the payload's source character is kept; a stored payload is re-encoded
    /// and only a status saved with unreadable mods keeps its bytes as they are.
    #[test]
    fn sks_091_restored_totals_sources_and_payload_bytes() {
        for total in [None, Some(-1.0), Some(f64::INFINITY), Some(f64::NAN)] {
            let payload = StatusPayload {
                total,
                ..Default::default()
            };
            let status = restored(Some(50), false, payload);
            assert_eq!(status.total, Some(2.5), "{total:?}");
        }
        let kept = restored(
            Some(50),
            false,
            StatusPayload {
                total: Some(0.0),
                source_character: Some(77),
                ..Default::default()
            },
        );
        assert_eq!(kept.total, Some(0.0));
        assert_eq!(kept.source.character, Some(CharId(77)));
        let raw = b"not a payload".to_vec();
        let opaque = LiveStatus::restore(saved(Some(50), raw.clone()), 20, false, None);
        assert_eq!(opaque.encode_payload(None), raw);
        let read = LiveStatus::restore(
            saved(Some(50), raw.clone()),
            20,
            false,
            Some(StatusPayload::default()),
        );
        let encoded = read.encode_payload(Some(9));
        assert_ne!(encoded, raw);
        assert_eq!(
            StatusPayload::read(&encoded).unwrap().online_remaining_ms,
            Some(9)
        );
        let empty = LiveStatus::restore(saved(Some(50), Vec::new()), 20, false, None);
        assert!(StatusPayload::read(&empty.encode_payload(None)).is_some());
    }

    fn effects(modifiers: Vec<Modifier>) -> StatusEffects {
        StatusEffects {
            modifiers,
            ..Default::default()
        }
    }

    fn overriding(value: &str, percent: u16) -> Modifier {
        Modifier {
            overrides: true,
            ..modifier(value, percent)
        }
    }

    /// SKS-056: `keep_stronger` compares strength, the sum over the mods of |add| plus the
    /// percent's distance from 100.
    #[test]
    fn sks_056_strength_sums_add_and_the_percent_distance_from_100() {
        let one = |add, percent| Modifier {
            add,
            ..modifier("attack", percent)
        };
        assert_eq!(strength(&[one(-3, 120)]), 23);
        assert_eq!(strength(&[one(30, 90), one(0, 100)]), 40);
        assert_eq!(strength(&[]), 0);
    }

    /// SKS-057 (Q-1133): while an instance holds an `override` mod for a speed, the factor is
    /// the newest such mod's percent alone; overrides of another value or plain mods of the speed
    /// don't count; without an override the factor is the product.
    #[test]
    fn sks_057_the_newest_speed_override_replaces_the_product() {
        let held = effects(vec![
            overriding("move_speed", 50),
            overriding("move_speed", 80),
            modifier("move_speed", 200),
            overriding("attack_speed", 300),
            modifier("cast_speed", 150),
            modifier("cast_speed", 200),
        ]);
        assert_eq!(held.override_factor("move_speed"), Some(0.8));
        assert!((held.factor("move_speed") - 0.8).abs() < 1e-9);
        assert_eq!(held.override_factor("cast_speed"), None);
        assert!((held.factor("cast_speed") - 3.0).abs() < 1e-9);
        assert_eq!(held.override_factor("attack_speed"), Some(3.0));
    }

    /// SKS-057: a `base.` mod changes the rule input before derivation: input x percent / 100
    /// (truncated) + add; a missing input counts as 0.
    #[test]
    fn sks_057_base_mods_scale_and_add_to_the_rule_inputs() {
        let held = effects(vec![
            Modifier {
                add: 2,
                ..modifier("base.strength", 150)
            },
            Modifier {
                add: 7,
                ..modifier("base.missing", 300)
            },
        ]);
        let base = BTreeMap::from([("strength".to_owned(), Value::Int(50))]);
        let inputs = held.base_inputs(&base);
        assert_eq!(inputs["strength"].as_int(), Some(77));
        assert_eq!(inputs["missing"].as_int(), Some(7));
    }

    fn tables(rows: &str) -> SkillTables {
        let statuses = crate::data::skills::test_table("statuses", rows);
        let mut problems = Vec::new();
        let tables = SkillTables::load(&BTreeMap::from([("statuses".into(), statuses)]), &mut problems);
        assert!(problems.is_empty(), "{problems:?}");
        tables
    }

    fn held(statuses: &[u16]) -> LiveTimers {
        let mut timers = LiveTimers::new(0);
        timers.statuses = statuses
            .iter()
            .map(|&status| {
                LiveStatus::restore(
                    StatusInstance {
                        status,
                        ..saved(None, Vec::new())
                    },
                    20,
                    false,
                    None,
                )
            })
            .collect();
        timers
    }

    /// SKS-058, SKS-084: the detection range is the largest `detect_range` of the held `detect`
    /// statuses; a status without `detect` gives none, and an NPC that needs `npc_effect` counts
    /// only the statuses that have it.
    #[test]
    fn sks_058_084_detection_counts_detect_statuses_with_npc_effect() {
        let tables = tables(
            "
[[row]]
id=1
key='sight'
states=['detect']
detect_range=12.0
npc_effect=false
ends_on=[]

[[row]]
id=2
key='stun'
states=['stunned']
detect_range=30.0
npc_effect=true
ends_on=[]

[[row]]
id=3
key='npc_sight'
states=['detect']
detect_range=5.0
npc_effect=true
ends_on=[]
",
        );
        let timers = held(&[1, 2, 3]);
        assert_eq!(timers.detection(&tables, false), Some(12.0));
        assert_eq!(timers.detection(&tables, true), Some(5.0));
        assert_eq!(held(&[2]).detection(&tables, false), None);
    }
}
