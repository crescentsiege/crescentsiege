use std::collections::BTreeMap;
use std::sync::Arc;

use cs_formats::table::{KeyRef, Value as TableValue};
use cs_profile::engine::{npcs::LEVELS, server::STATS};
use cs_proto::{CharState, EntityId, EntityKind, EntitySpawn, PlayerLooks, SelfStats, SocialTag, StatValue};
use cs_script::{ScriptHost, Value};
use cs_storage::{Character, CharacterState, StatValue as StoredStat, ZoneId};
use tokio::sync::Mutex;
use tracing::warn;

use super::CharacterError;
use crate::content::{ContentBundle, ContentError};
use crate::zone::{
    entity::Vitals,
    rules::{CharacterRuleInput, CharacterRuleView, PlayerRuleStats, Rules},
    skills::statuses::StatusEffects,
};

const MAX_WIRE_STATS: usize = 64;
const MAX_PERSISTED_EXPERIENCE: u64 = i64::MAX as u64;

#[derive(Debug)]
pub(crate) struct Stats {
    host: Arc<Mutex<ScriptHost>>,
    names: BTreeMap<u16, String>,
    raisable: std::collections::BTreeSet<u16>,
    points_stat: Option<u16>,
    /// Stats `SelfStats` always carries (specs/32 "Stats"), with the value sent when nothing sets them.
    carried: Vec<(u16, i32)>,
    war_stats: [Option<u16>; 2],
    wars: std::sync::Weak<crate::war::Wars>,
    items: Option<Arc<crate::inventory::InventoryProfile>>,
    rows: BTreeMap<u16, Row>,
    levels: BTreeMap<u16, u64>,
    hp_floor: u32,
    per_level: bool,
    max_level: u16,
    pub(crate) refill_on_level: bool,
    single_step: bool,
    cap_at_row: bool,
    skip_pending_rewards: bool,
    can_lose: bool,
    lose_min: u16,
    /// NQS-070: state bits held while a quest record has a status, carried by `CharState.flags` and the spawn.
    quest_bits: crate::data::quests::QuestStateBits,
}

#[derive(Debug)]
struct Row {
    key: String,
    bonus: Option<u16>,
}

struct Derived {
    hp: u32,
    mp: u32,
    attack_interval: f64,
    attack_reach: f64,
    attack_centre_limit: f64,
    values: BTreeMap<String, Value>,
}

#[derive(Clone, Debug)]
pub(crate) struct CharacterView {
    pub(crate) state: CharState,
    pub(crate) stats: SelfStats,
    pub(crate) spawn: EntitySpawn,
    pub(crate) rule_stats: PlayerRuleStats,
}

impl Stats {
    pub(crate) fn load(content: &ContentBundle) -> Result<Self, ContentError> {
        let host = content
            .rules
            .clone()
            .ok_or_else(|| ContentError::Profile("server rule host is unavailable".into()))?;
        let rows: BTreeMap<_, _> = content
            .tables
            .get(STATS)
            .into_iter()
            .flat_map(|table| table.rows())
            .filter_map(|row| {
                let KeyRef::U32(id) = row.key() else { return None };
                let TableValue::Str(key) = row.get("key")? else {
                    return None;
                };
                let bonus = super::characters::uint(row, "bonus").and_then(|id| u16::try_from(id).ok());
                Some((
                    u16::try_from(id).ok()?,
                    Row {
                        key: key.to_owned(),
                        bonus,
                    },
                ))
            })
            .collect();
        let mut names: BTreeMap<_, _> = rows.iter().map(|(&id, row)| (id, row.key.clone())).collect();
        for row in content
            .tables
            .get("creation_stats")
            .into_iter()
            .flat_map(|table| table.rows())
        {
            if let (KeyRef::U32(id), Some(TableValue::Str(key))) = (row.key(), row.get("ui_key"))
                && let Ok(id) = u16::try_from(id)
            {
                names.entry(id).or_insert_with(|| key.to_owned());
            }
        }
        let levels = level_rows(content);
        let max_level = content
            .profile
            .int("level.max")
            .and_then(|n| u16::try_from(n).ok())
            .filter(|&level| level != 0)
            .unwrap_or_else(|| levels.last_key_value().map_or(1, |(&level, _)| level + 1));
        let stat_id = |name: &str| names.iter().find_map(|(&id, key)| (key == name).then_some(id));
        let raisable = content
            .profile
            .list("stats.raisable")
            .into_iter()
            .flatten()
            .filter_map(|value| match value {
                cs_profile::ProfileValue::Str(key) => stat_id(key),
                _ => None,
            })
            .collect();
        let points_stat = content.profile.str("stats.points_stat").and_then(stat_id);
        let carried = carried_stats(&rows, points_stat);
        let war_stats = [
            crate::war::points::counter_name(&content.profile),
            content
                .profile
                .str("points.month_stat")
                .unwrap_or("national_points_month"),
        ]
        .map(stat_id);
        Ok(Self {
            host,
            war_stats,
            wars: Default::default(),
            items: Some(content.inventory.clone()),
            rows,
            names,
            raisable,
            points_stat,
            carried,
            levels,
            hp_floor: content
                .profile
                .int("stats.hp_floor")
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(1),
            per_level: per_level(content),
            max_level,
            refill_on_level: content.profile.bool("level.refill").unwrap_or(true),
            single_step: content.profile.bool("level.single_step").unwrap_or(false),
            cap_at_row: content.profile.bool("level.cap_at_row").unwrap_or(false),
            skip_pending_rewards: content
                .profile
                .bool("level.skip_pending_rewards")
                .unwrap_or(false),
            can_lose: content.profile.bool("level.can_lose").unwrap_or(false),
            lose_min: content
                .profile
                .int("level.lose_min")
                .and_then(|n| u16::try_from(n).ok())
                .unwrap_or(2),
            quest_bits: content.server_data.quests.state_bits.clone(),
        })
    }

    fn equipment(&self, character: &Character) -> BTreeMap<String, Value> {
        self.items
            .as_ref()
            .map_or_else(BTreeMap::new, |items| items.equipment(&character.state.inventory))
    }

    /// The stat a rule names by its key, as `stat_reset`'s base stats do (NQS-071).
    pub(crate) fn stat_id(&self, name: &str) -> Option<u16> {
        self.names
            .iter()
            .find_map(|(&id, key)| (key == name).then_some(id))
    }

    pub(crate) fn stat_point_spend(&self, stat: u16) -> Option<(&str, u16)> {
        let pool = self.points_stat?;
        if !self.raisable.contains(&stat) {
            return None;
        }
        Some((self.names.get(&stat)?.as_str(), pool))
    }

    pub(crate) fn move_speed_stat(&self) -> Option<u16> {
        self.rows
            .iter()
            .find_map(|(&id, row)| (row.key == "move_speed").then_some(id))
    }

    pub(super) fn set_wars(&mut self, wars: &Arc<crate::war::Wars>) {
        self.wars = Arc::downgrade(wars);
    }

    fn rule_input(&self, input: CharacterRuleView, character: Option<&Character>) -> Value {
        let input = input.into_value();
        match (self.wars.upgrade(), character) {
            (Some(wars), Some(character)) => wars.character_rule_view(character, input),
            _ => input,
        }
    }

    async fn derive(
        &self,
        input: CharacterRuleView,
        character: Option<&Character>,
    ) -> Result<Derived, CharacterError> {
        let input = self.rule_input(input, character);
        let mut host = self.host.clone().lock_owned().await;
        let output = tokio::task::spawn_blocking(move || {
            // A panic fails this derivation only (`Preparation`), handled (ENG-049).
            let _handled = cs_platform::crash::PanicsHandled::enter();
            host.call("derive_stats", &[input])
        })
        .await
        .map_err(|_| CharacterError::Preparation)?
        .map_err(|error| {
            warn!(%error, "could not run derive_stats");
            CharacterError::Preparation
        })?;
        Self::decode_derived(output)
    }

    fn decode_derived(output: Value) -> Result<Derived, CharacterError> {
        let get = |key| match output.field(key) {
            Some(Value::Int(value)) => u32::try_from(value).ok(),
            _ => None,
        };
        let Some(Value::Map(values)) = output.field("values") else {
            return Err(CharacterError::Preparation);
        };
        Ok(Derived {
            hp: get("hp_max").ok_or(CharacterError::Preparation)?,
            mp: get("mp_max").ok_or(CharacterError::Preparation)?,
            attack_interval: output
                .field("attack_interval")
                .and_then(|v| v.as_real())
                .ok_or(CharacterError::Preparation)?,
            attack_reach: output
                .field("attack_reach")
                .and_then(|v| v.as_real())
                .ok_or(CharacterError::Preparation)?,
            attack_centre_limit: output
                .field("attack_centre_limit")
                .and_then(|v| v.as_real())
                .unwrap_or_default(),
            values,
        })
    }

    fn base_values(&self, values: &[StoredStat]) -> BTreeMap<String, Value> {
        values
            .iter()
            .filter_map(|value| {
                self.names
                    .get(&value.id)
                    .map(|name| (name.clone(), Value::Int(value.value.into())))
            })
            .collect()
    }

    /// CHA-002: the first derivation of a new character in `state` (level 1, no current hp yet).
    pub(crate) async fn vitals(
        &self,
        name: &str,
        race: u16,
        class: u16,
        zone: ZoneId,
        state: &CharacterState,
    ) -> Result<(u32, u32), CharacterError> {
        let base = self.base_values(&state.stats);
        let inventory = &state.inventory;
        let derived = self
            .derive(
                CharacterRuleInput {
                    name,
                    money: state.money,
                    bag_free: self.items.as_ref().map(|profile| profile.bag_free(inventory)),
                    character_id: None,
                    race,
                    class,
                    level: 1,
                    zone,
                    hp: None,
                    base_stats: &base,
                    skill_points: None,
                    quests: None,
                    form: None,
                    state_bits: 0,
                    equipment: self
                        .items
                        .as_ref()
                        .map_or_else(BTreeMap::new, |items| items.equipment(inventory)),
                }
                .for_derivation(),
                None,
            )
            .await?;
        Ok((derived.hp, derived.mp))
    }

    pub(crate) async fn view(
        &self,
        character: &Character,
        entity: EntityId,
    ) -> Result<CharacterView, CharacterError> {
        let base = self.base_values(&character.state.stats);
        let input = CharacterRuleInput::live(
            character,
            &base,
            None,
            0,
            self.equipment(character),
            self.items.as_deref(),
        )
        .for_derivation();
        let derived = self.derive(input, Some(character)).await?;
        let baseline = derived.values.clone();
        Ok(self.project(
            character,
            entity,
            base,
            derived,
            baseline,
            &StatusEffects::default(),
        ))
    }

    pub(crate) fn live_view(
        &self,
        character: &Character,
        entity: EntityId,
        form: Option<u32>,
        bits: u32,
        rules: &Rules,
        effects: &StatusEffects,
    ) -> Result<CharacterView, CharacterError> {
        let base = self.base_values(&character.state.stats);
        let input = CharacterRuleInput::live(
            character,
            &base,
            form,
            bits,
            self.equipment(character),
            self.items.as_deref(),
        );
        let derive = |input: CharacterRuleView| {
            let output = rules
                .call_registered("derive_stats", &[self.rule_input(input, Some(character))])
                .map_err(|error| {
                    warn!(%error, "could not run live derive_stats");
                    CharacterError::Preparation
                })?
                .ok_or(CharacterError::Preparation)?;
            Self::decode_derived(output)
        };
        let baseline = derive(input.for_derivation())?;
        let base_values = baseline.values.clone();
        let mut derived = if effects.modifiers.is_empty() && effects.statuses.is_empty() {
            baseline
        } else {
            derive(input.for_status_derivation(effects))?
        };
        derived.hp = effects.value("hp_max", f64::from(derived.hp)).max(1.0) as u32;
        derived.mp = effects.value("mp_max", f64::from(derived.mp)) as u32;
        derived.attack_interval = final_attack_interval(
            derived.attack_interval,
            effects.value("attack_interval", derived.attack_interval),
            effects.factor("attack_speed"),
        );
        derived.attack_reach = effects.value("attack_reach", derived.attack_reach).max(0.0);
        for (key, value) in &mut derived.values {
            if !matches!(key.as_str(), "move_speed" | "attack_speed" | "cast_speed")
                && effects.modifiers.iter().any(|modifier| modifier.value == *key)
                && let Some(number) = value.as_real()
            {
                *value = Value::Real(effects.value(key, number));
            }
        }
        Ok(self.project(character, entity, base, derived, base_values, effects))
    }

    pub(crate) fn experience_next(&self, level: u16) -> u64 {
        self.levels.get(&level).copied().unwrap_or(0)
    }

    /// ROM-031: the experience at which `level` starts (0 in per-level mode) and the level's requirement: its
    /// `levels` row less that start.
    pub(crate) fn level_requirement(&self, level: u16) -> (u64, u64) {
        let (start, end) = level_span(&self.levels, self.per_level, level);
        (start, end.saturating_sub(start))
    }

    /// Stats with `levels` only, for tests elsewhere.
    #[cfg(test)]
    pub(crate) fn for_levels_test(levels: &[(u16, u64)], per_level: bool) -> Self {
        let mut stats = tests::test_stats();
        stats.levels = levels.iter().copied().collect();
        stats.max_level = levels.iter().map(|(level, _)| level + 1).max().unwrap_or(1);
        stats.per_level = per_level;
        stats
    }

    /// ROM-031: a stored character as player rules see it, derived without a form or statuses (as [`Self::view`]).
    pub(crate) fn stored_rule_view(&self, character: &Character) -> CharacterRuleView {
        let base = self.base_values(&character.state.stats);
        CharacterRuleInput::live(
            character,
            &base,
            None,
            0,
            self.equipment(character),
            self.items.as_deref(),
        )
        .for_derivation()
    }

    pub(crate) fn experience_progress(&self, level: u16, experience: u64) -> u16 {
        let (start, end) = level_span(&self.levels, self.per_level, level);
        let earned = u128::from(experience.saturating_sub(start)) * 10_000;
        let span = u128::from(end.saturating_sub(start));
        earned.checked_div(span).unwrap_or_default().min(10_000) as u16
    }

    pub(crate) fn max_level(&self) -> u16 {
        self.max_level
    }

    pub(crate) fn level_steps(&self, level: u16) -> std::ops::Range<u16> {
        let available = self.max_level.saturating_sub(level);
        0..if self.single_step {
            available.min(1)
        } else {
            available
        }
    }

    pub(crate) fn grants_level_rewards(&self, state: &CharacterState) -> bool {
        !self.skip_pending_rewards || state.last_death_loss == 0
    }

    /// Apply one threshold so the zone can derive and reward each level in order.
    pub(crate) fn advance_level(&self, state: &mut CharacterState) -> bool {
        if state.level < self.max_level
            && let Some(&threshold) = self.levels.get(&state.level)
            && state.experience >= threshold
        {
            state.level += 1;
            if self.per_level {
                state.experience -= threshold;
            }
            return true;
        }
        false
    }

    pub(crate) fn cap_experience(&self, state: &mut CharacterState, previous_level: u16) {
        if state.level >= self.max_level
            && (!self.single_step || previous_level >= self.max_level)
            && let Some(&threshold) = self.levels.get(&self.max_level)
        {
            state.experience = state
                .experience
                .min(threshold.saturating_sub(u64::from(!self.cap_at_row)));
        }
        // TODO: Remove the storage bound when cs-storage can save unsigned experience above i64::MAX.
        state.experience = state.experience.min(MAX_PERSISTED_EXPERIENCE);
    }

    pub(crate) fn add_level_rewards(
        &self,
        character: &mut Character,
        rule_stats: &mut PlayerRuleStats,
        stats: &mut SelfStats,
        rewards: &Value,
    ) {
        let mut changed = false;
        for (reward, pool) in [
            ("stat_points", "free_stat_points"),
            ("skill_points", "free_skill_points"),
        ] {
            let Some(points) = rewards.field(reward).and_then(|value| value.as_int()) else {
                continue;
            };
            if points == 0 {
                continue;
            }
            let Some((&id, _)) = self.rows.iter().find(|(_, row)| row.key == pool) else {
                warn!(pool, "level reward requires a profile stats row");
                continue;
            };
            let values = &mut character.state.stats;
            let cap = i64::from(u16::MAX);
            if let Some(stat) = values.iter_mut().find(|stat| stat.id == id) {
                stat.value = (i64::from(stat.value).clamp(0, cap) + points).min(cap) as i32;
            } else {
                values.push(StoredStat {
                    id,
                    value: points as i32,
                });
            }
            changed = true;
        }
        if changed {
            self.refresh_point_stats(character, rule_stats, stats);
        }
    }

    fn reset_pool_stat(&self) -> Option<u16> {
        self.points_stat.or_else(|| self.stat_pool_stat())
    }

    pub(crate) fn free_stat_points(&self, state: &CharacterState) -> u32 {
        let id = self.reset_pool_stat();
        state
            .stats
            .iter()
            .find(|stat| Some(stat.id) == id)
            .and_then(|stat| u32::try_from(stat.value).ok())
            .unwrap_or(0)
    }

    pub(crate) fn reset_stats(
        &self,
        state: &CharacterState,
        base: Option<Vec<StoredStat>>,
        custom: Option<&Value>,
    ) -> Option<(Vec<StoredStat>, u32)> {
        let mut next = state.stats.clone();
        let (base, free) = if let Some(rule) = custom {
            let Value::Map(values) = rule.field("base_stats")? else {
                return None;
            };
            let mut base = Vec::with_capacity(values.len());
            for (key, value) in values {
                let (&id, _) = self.names.iter().find(|(_, name)| name.as_str() == key)?;
                let value = i32::try_from(value.as_int()?).ok()?;
                base.push(StoredStat { id, value });
            }
            (base, u32::try_from(rule.field("free_points")?.as_int()?).ok()?)
        } else {
            let base = base?;
            let spent = base.iter().fold(0u32, |total, reset| {
                let current = next
                    .iter()
                    .find(|stat| stat.id == reset.id)
                    .map_or(reset.value, |stat| stat.value);
                total.saturating_add(current.abs_diff(reset.value) * u32::from(current > reset.value))
            });
            (base, spent)
        };
        let mut set = |value: StoredStat| {
            if let Some(stat) = next.iter_mut().find(|stat| stat.id == value.id) {
                *stat = value;
            } else {
                next.push(value);
            }
        };
        for stat in base {
            set(stat);
        }
        if let Some(id) = self.reset_pool_stat() {
            set(StoredStat {
                id,
                value: i32::try_from(free).ok()?,
            });
        } else if free != 0 {
            return None;
        }
        Some((next, free))
    }

    pub(crate) fn free_skill_points(&self, state: &CharacterState) -> u16 {
        self.skill_pool_stat()
            .and_then(|id| state.stats.iter().find(|stat| stat.id == id))
            .map_or(0, |stat| stat.value.clamp(0, i32::from(u16::MAX)) as u16)
    }

    pub(crate) fn set_free_skill_points(&self, state: &mut CharacterState, free: u16) -> bool {
        let Some(id) = self.skill_pool_stat() else {
            return free == 0;
        };
        if let Some(stat) = state.stats.iter_mut().find(|stat| stat.id == id) {
            stat.value = free.into();
        } else {
            state.stats.push(StoredStat {
                id,
                value: free.into(),
            });
        }
        true
    }

    /// GM-002 `statpoints` (Q-1578): sets the pool WLD-094's `level_rewards` fills, the stat
    /// `free_stat_points`. False when the profile has no such stat and the pool is not 0.
    pub(crate) fn set_free_stat_points(&self, state: &mut CharacterState, free: u16) -> bool {
        let Some(id) = self.stat_pool_stat() else {
            return free == 0;
        };
        if let Some(stat) = state.stats.iter_mut().find(|stat| stat.id == id) {
            stat.value = free.into();
        } else {
            state.stats.push(StoredStat {
                id,
                value: free.into(),
            });
        }
        true
    }

    fn stat_pool_stat(&self) -> Option<u16> {
        self.rows
            .iter()
            .find_map(|(&id, row)| (row.key == "free_stat_points").then_some(id))
    }

    fn skill_pool_stat(&self) -> Option<u16> {
        self.rows
            .iter()
            .find_map(|(&id, row)| (row.key == "free_skill_points").then_some(id))
    }

    pub(crate) fn refresh_point_stats(
        &self,
        character: &Character,
        rule_stats: &mut PlayerRuleStats,
        stats: &mut SelfStats,
    ) {
        rule_stats.base = self.base_values(&character.state.stats);
        stats.stats = self.wire_stats(character, &rule_stats.derived);
    }

    /// WLD-095. Only an underflow can remove a level, and it removes at most one.
    pub(crate) fn lose_experience(&self, state: &mut CharacterState, amount: u64) -> u64 {
        let previous = state.experience;
        if let Some(experience) = state.experience.checked_sub(amount) {
            state.experience = experience;
            return amount;
        }
        let deficit = amount - state.experience;
        state.experience = 0;
        if self.can_lose && state.level >= self.lose_min {
            state.level -= 1;
            if self.per_level {
                let available = self.experience_next(state.level);
                state.experience = available.saturating_sub(deficit);
                return previous + deficit.min(available);
            }
        }
        previous
    }

    fn wire_stats(&self, character: &Character, derived: &BTreeMap<String, Value>) -> Vec<StatValue> {
        let mut stats = BTreeMap::new();
        for stat in &character.state.stats {
            if let Some(row) = self.rows.get(&stat.id) {
                stats.insert(stat.id, stat.value);
                if let Some(bonus) = row.bonus
                    && let Some(row) = self.rows.get(&bonus)
                {
                    stats
                        .entry(bonus)
                        .or_insert_with(|| derived.get(&row.key).and_then(wire_number).unwrap_or(0));
                }
            }
        }
        for (&id, row) in &self.rows {
            if let Some(value) = derived.get(&row.key).and_then(wire_number) {
                stats.entry(id).or_insert(value);
            }
        }
        // specs/32 "Stats": the speeds and both point pools are always carried, an empty pool as 0.
        for &(id, empty) in &self.carried {
            stats.entry(id).or_insert(empty);
        }
        stats.retain(|id, _| !self.war_stats.contains(&Some(*id)));
        let room = MAX_WIRE_STATS - self.war_stats.iter().flatten().count();
        if stats.len() > room {
            warn!(character = %character.id, "character stats exceed the wire bound");
        }
        // Under the bound the always-carried stats go first, then the rest by id.
        let mut wire: Vec<_> = self
            .carried
            .iter()
            .filter_map(|&(id, _)| stats.remove_entry(&id))
            .collect();
        let rest = room.saturating_sub(wire.len());
        wire.extend(stats.into_iter().take(rest));
        let mut wire = wire
            .into_iter()
            .map(|(id, value)| StatValue { id, value })
            .collect();
        crate::war::insert_stats(&mut wire, self.war_stats, character.state.standing);
        wire.sort_by_key(|stat| stat.id);
        wire
    }

    fn project(
        &self,
        character: &Character,
        entity: EntityId,
        base: BTreeMap<String, Value>,
        mut derived: Derived,
        base_values: BTreeMap<String, Value>,
        effects: &StatusEffects,
    ) -> CharacterView {
        let source = &character.state;
        let shown_equipment = self
            .items
            .as_ref()
            .map_or_else(Vec::new, |items| items.equipment_visible(&source.inventory));
        for key in ["move_speed", "attack_speed"] {
            let speed = if effects.modifiers.iter().any(|modifier| modifier.value == key) {
                Value::Int(
                    (effects.factor(key) * 100.0)
                        .round()
                        .clamp(0.0, f64::from(i32::MAX)) as i64,
                )
            } else {
                derived.values.get(key).cloned().unwrap_or(Value::Int(100))
            };
            derived.values.insert(key.to_owned(), speed);
        }
        let stats = self.wire_stats(character, &derived.values);
        let hp = source.hp.min(derived.hp).max(source.hp.min(self.hp_floor));
        let mp = source.mp.min(derived.mp);
        let vitals = Vitals {
            hp,
            hp_max: derived.hp,
            mp,
            mp_max: derived.mp,
        };
        let state = CharState {
            id: character.id.0,
            name: character.name.clone(),
            nation: character.nation,
            race: character.race,
            class: character.class,
            level: source.level,
            zone: source.zone,
            appearance: character.appearance.clone(),
            equipment: self.items.as_ref().map_or_else(Vec::new, |items| {
                items.equipment_entries(&source.inventory, false)
            }),
            hp,
            hp_max: derived.hp,
            mp,
            mp_max: derived.mp,
            stats: stats.clone(),
            experience: source.experience,
            experience_next: self.experience_next(source.level),
            flags: if hp == 0 {
                cs_proto::entity_state_bits::DEAD
            } else {
                0
            } | self.quest_bits.bits(&source.events.quests),
            social: None,
        };
        let self_stats = SelfStats {
            hp,
            hp_max: derived.hp,
            mp,
            mp_max: derived.mp,
            stats,
            experience: source.experience,
            hp_source: None,
            // The current value; senders keep it only when it differs from the last one sent
            // (ZoneSession::attack_interval_change).
            attack_interval: wire_attack_interval(derived.attack_interval),
            // Q-1753: the reach WLD-080's strike test uses, statuses included; kept only when it differs from
            // the last one sent, and after each entry (ZoneSession::attack_reach_change).
            attack_reach: wire_attack_reach(derived.attack_reach),
            // Q-1780: the centre limit of the same test (0 = off), on the same occasions as the reach
            // (ZoneSession::attack_centre_limit_change).
            attack_centre_limit: wire_attack_centre_limit(derived.attack_centre_limit),
        };
        let spawn = EntitySpawn {
            id: entity,
            kind: EntityKind::Player,
            template: 0,
            name: character.name.clone(),
            position: source.position,
            heading: source.heading,
            nation: character.nation,
            level: source.level,
            hp_pct: vitals.hp_percent(),
            state: state.flags,
            appearance: character.appearance.clone(),
            equipment: shown_equipment,
            zone_object: None,
            form: None,
            player: Some(PlayerLooks {
                race: character.race,
                class: character.class,
            }),
            wear: self
                .items
                .as_ref()
                .and_then(|items| items.shown_wear(&source.inventory)),
            social: Some(SocialTag {
                clan: None,
                mark: 0,
                room: None,
            }),
            standing: Some(crate::war::standing(source.standing)),
            companion: None,
            reach_radius: None,
            arrival: None,
            npc_type: None,
        };
        CharacterView {
            state,
            stats: self_stats,
            spawn,
            rule_stats: PlayerRuleStats {
                inventory_profile: self.items.clone(),
                hp_max: derived.hp,
                mp_max: derived.mp,
                attack_interval: derived.attack_interval,
                attack_reach: derived.attack_reach,
                attack_centre_limit: derived.attack_centre_limit,
                base,
                derived: derived.values,
                equipment: self.equipment(character),
                base_values,
                statuses: effects.statuses.clone(),
                states: effects.state_value(),
                clan_ranking: 0,
            },
        }
    }
}

/// specs/32 "Stats": `move_speed` and `attack_speed` (100 = unchanged), `free_skill_points` and the stat
/// `stats.points_stat` names (0 = an empty pool), each when the stats table has its row.
fn carried_stats(rows: &BTreeMap<u16, Row>, points_stat: Option<u16>) -> Vec<(u16, i32)> {
    let row = |key: &str| rows.iter().find_map(|(&id, row)| (row.key == key).then_some(id));
    let mut carried: Vec<(u16, i32)> = Vec::new();
    let named = [
        (row("move_speed"), 100),
        (row("attack_speed"), 100),
        (row("free_skill_points"), 0),
        (points_stat.filter(|id| rows.contains_key(id)), 0),
    ];
    for (id, empty) in named {
        if let Some(id) = id
            && !carried.iter().any(|&(known, _)| known == id)
        {
            carried.push((id, empty));
        }
    }
    carried
}

/// SKS-057 (Q-1542): the final attack interval: the modified interval divided by the `attack_speed` factor,
/// clamped to 0.1–600 s. A zero factor gives 600 s; a result that isn't a number keeps `derive_stats`'
/// value. This one value times the server's own swings and is what `SelfStats.attack_interval` carries.
pub(crate) fn final_attack_interval(derived: f64, modified: f64, attack_speed: f64) -> f64 {
    // `f64::max` would turn a NaN modifier into 0, so NaN is caught before it.
    let interval = if modified.is_nan() || attack_speed.is_nan() {
        f64::NAN
    } else if attack_speed == 0.0 {
        f64::INFINITY
    } else {
        modified.max(0.0) / attack_speed
    };
    if interval.is_nan() {
        derived
    } else {
        interval.clamp(0.1, 600.0)
    }
}

/// specs/32 `SelfStats.attack_interval` (Q-1539): the final interval in seconds. SKS-057 already clamps it to
/// 0.1 – 600 s (Q-1542); the clamp here only guards the wire range. `None` only for NaN.
pub(crate) fn wire_attack_interval(seconds: f64) -> Option<f32> {
    (!seconds.is_nan()).then(|| seconds.clamp(0.1, 600.0) as f32)
}

/// specs/32 `SelfStats.attack_reach` (Q-1753): the `derive_stats` reach with its statuses, in metres. Statuses
/// keep it at 0 or more (WLD-080); the wire carries 0 – 100 m, so a longer reach is sent as 100 (Q-1762) and the
/// client never falls back to the weapon's reach for it. Only a value that isn't a number is left out.
pub(crate) fn wire_attack_reach(metres: f64) -> Option<f32> {
    (!metres.is_nan()).then(|| metres.clamp(0.0, 100.0) as f32)
}

/// specs/32 `SelfStats.attack_centre_limit` (Q-1780): the `derive_stats` centre limit in metres, 0 = off
/// (WLD-080). `derive_stats` already keeps it to 0 – 1,000 m; the clamp here only guards the wire range, and only
/// a value that isn't a number is left out.
pub(crate) fn wire_attack_centre_limit(metres: f64) -> Option<f32> {
    (!metres.is_nan()).then(|| metres.clamp(0.0, 1_000.0) as f32)
}

fn wire_number(value: &Value) -> Option<i32> {
    match value {
        Value::Int(value) => Some((*value).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32),
        Value::Real(value) => Some(value.round() as i32),
        _ => None,
    }
}

/// SVD-040: the `levels` rows, each level's experience.
pub(crate) fn level_rows(content: &ContentBundle) -> BTreeMap<u16, u64> {
    content
        .tables
        .get(LEVELS)
        .into_iter()
        .flat_map(|table| table.rows())
        .filter_map(|row| {
            let KeyRef::U32(level) = row.key() else {
                return None;
            };
            let TableValue::UInt(experience) = row.get("experience")? else {
                return None;
            };
            Some((u16::try_from(level).ok()?, experience))
        })
        .collect()
}

/// WLD-094's `level.experience_mode`: whether experience restarts at each level.
pub(crate) fn per_level(content: &ContentBundle) -> bool {
    content.profile.str("level.experience_mode") == Some("per_level")
}

/// WLD-094: the experience at which `level` starts and the experience at which it is complete.
fn level_span(levels: &BTreeMap<u16, u64>, per_level: bool, level: u16) -> (u64, u64) {
    let row = |level| levels.get(&level).copied().unwrap_or(0);
    let start = if per_level || level <= 1 {
        0
    } else {
        row(level - 1)
    };
    (start, row(level))
}

/// REF-020A's `experience_percent` (Q-1726, Q-1728): the experience at which HUD-032's experience bar shows
/// `percent` (0 to 100, to the hundredth) for a character of `level`. The bar is ⌊experience × 10,000 ÷
/// experience_next⌋, with experience_next the level's `levels` row as `SelfStats` sends it in both WLD-094 modes,
/// so this is the least experience whose bar is at least `percent` hundredths: ⌈row × hundredths ÷ 10,000⌉
/// (per-level mode: the share of the level's need; cumulative: of the total at which the level is complete). A
/// row of 10,000 or more shows exactly that. In cumulative mode a bar value below the level's start (the row of
/// the level below) is raised to that start, so the character's experience stays within its level (Q-1730). `None`
/// for a level without a `levels` row or a percent outside 0 to 100, and for experience storage cannot hold (above
/// `i64::MAX`).
pub(crate) fn experience_at_percent(
    levels: &BTreeMap<u16, u64>,
    per_level: bool,
    level: u16,
    percent: f64,
) -> Option<u64> {
    if !(0.0..=100.0).contains(&percent) {
        return None;
    }
    let next = u128::from(*levels.get(&level)?);
    // 0 to 10,000 after the range check.
    let hundredths = (percent * 100.0).round() as u128;
    let (start, _) = level_span(levels, per_level, level);
    u64::try_from((next * hundredths).div_ceil(10_000))
        .ok()
        .map(|experience| experience.max(start))
        .filter(|&experience| experience <= MAX_PERSISTED_EXPERIENCE)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use cs_profile::{EngineTables, MemorySource, ProfileSchema};
    use cs_script::{ScriptConfig, Side, profile};

    use super::*;

    #[test]
    fn q_1542_final_attack_interval_is_clamped_and_shared() {
        assert_eq!(final_attack_interval(0.25, 0.25, 1.5), 0.25 / 1.5);
        assert_eq!(final_attack_interval(0.25, 0.2, 0.5), 0.2 / 0.5);
        // A zero attack-speed factor gives 600 s; a tiny one is clamped to 600 s.
        assert_eq!(final_attack_interval(0.25, 0.25, 0.0), 600.0);
        assert_eq!(final_attack_interval(0.25, 0.25, 0.000_1), 600.0);
        // Modifiers below the floor are clamped to 0.1 s.
        assert_eq!(final_attack_interval(0.25, 0.01, 1.0), 0.1);
        assert_eq!(final_attack_interval(0.25, -5.0, 1.0), 0.1);
        // A result that isn't a number keeps derive_stats' value.
        assert_eq!(final_attack_interval(0.25, f64::NAN, 1.0), 0.25);
        assert_eq!(final_attack_interval(0.25, 0.25, f64::NAN), 0.25);
    }

    #[test]
    fn q_1753_q_1762_wire_attack_reach_clamps_to_the_wire_range() {
        for metres in [0.0, 2.0, 3.5, 100.0] {
            assert_eq!(wire_attack_reach(metres), Some(metres as f32), "{metres}");
        }
        for metres in [100.01, 250.0, f64::INFINITY] {
            assert_eq!(wire_attack_reach(metres), Some(100.0), "{metres}");
        }
        assert_eq!(wire_attack_reach(-0.5), Some(0.0));
        assert_eq!(wire_attack_reach(f64::NAN), None);
    }

    #[test]
    fn q_1780_wire_attack_centre_limit_clamps_to_the_wire_range() {
        for metres in [0.0, 5.85, 15.0, 1_000.0] {
            assert_eq!(wire_attack_centre_limit(metres), Some(metres as f32), "{metres}");
        }
        for metres in [1_000.5, 1e9, f64::INFINITY] {
            assert_eq!(wire_attack_centre_limit(metres), Some(1_000.0), "{metres}");
        }
        assert_eq!(wire_attack_centre_limit(-0.5), Some(0.0));
        assert_eq!(wire_attack_centre_limit(f64::NEG_INFINITY), Some(0.0));
        assert_eq!(wire_attack_centre_limit(f64::NAN), None);
    }

    #[test]
    fn q_1539_wire_attack_interval_clamps_to_the_wire_range() {
        assert_eq!(wire_attack_interval(0.1), Some(0.1));
        assert_eq!(wire_attack_interval(1.5), Some(1.5));
        assert_eq!(wire_attack_interval(600.0), Some(600.0));
        for low in [0.0, 0.099_9, -1.0] {
            assert_eq!(wire_attack_interval(low), Some(0.1), "{low}");
        }
        for high in [600.001, 32_000.0, f64::INFINITY] {
            assert_eq!(wire_attack_interval(high), Some(600.0), "{high}");
        }
        assert_eq!(wire_attack_interval(f64::NAN), None);
    }

    #[test]
    fn single_step_keeps_excess_on_reaching_the_cap() {
        let mut stats = test_stats();
        stats.levels = BTreeMap::from([(1, 10), (2, 20), (3, 30)]);
        stats.max_level = 3;
        stats.per_level = true;
        stats.single_step = true;
        stats.cap_at_row = true;
        stats.skip_pending_rewards = true;
        let mut state = CharacterState {
            level: 1,
            experience: 100,
            last_death_loss: 4,
            ..Default::default()
        };

        assert_eq!(stats.level_steps(state.level), 0..1);
        assert!(stats.advance_level(&mut state));
        stats.cap_experience(&mut state, 1);
        assert_eq!((state.level, state.experience), (2, 90));
        assert!(!stats.grants_level_rewards(&state));

        state.last_death_loss = 0;
        assert!(stats.grants_level_rewards(&state));
        assert!(stats.advance_level(&mut state));
        stats.cap_experience(&mut state, 2);
        assert_eq!((state.level, state.experience), (3, 70));
        assert!(stats.level_steps(state.level).is_empty());
        stats.cap_experience(&mut state, 3);
        assert_eq!(state.experience, 30);

        stats.levels.remove(&3);
        state.experience = 70;
        stats.cap_experience(&mut state, 3);
        assert_eq!(state.experience, 70);
    }

    /// HUD-032's experience bar: ⌊experience × 10,000 ÷ experience_next⌋, 0 when experience_next is 0, at most
    /// 10,000.
    fn hud_032_bar(experience: u64, next: u64) -> u16 {
        (u128::from(experience) * 10_000)
            .checked_div(u128::from(next))
            .unwrap_or_default()
            .min(10_000) as u16
    }

    /// REF-020A `experience_percent` (Q-1726, Q-1728, Q-1730): the seeded experience is the least at which
    /// HUD-032's bar, over the `experience_next` that `SelfStats` sends, shows the percent, in both WLD-094 modes. In
    /// cumulative mode that is the share of the level's row, not of the span from the level below's row (the
    /// server's own progress measure), raised to the level's start when the bar value is below it (Q-1730). A level
    /// without a row or a percent outside 0–100 has none.
    #[test]
    fn ref_020a_experience_percent_seeds_the_experience_that_shows_it() {
        let mut stats = test_stats();
        stats.levels = BTreeMap::from([(1, 20_000), (2, 50_000), (3, 3)]);
        // (per_level, level, percent, experience, the bar it shows in hundredths)
        for (per_level, level, percent, experience, shown) in [
            (true, 1, 0.0, 0, 0),
            (true, 1, 37.5, 7_500, 3_750),
            (true, 2, 12.34, 6_170, 1_234),
            (true, 2, 100.0, 50_000, 10_000),
            (false, 1, 50.0, 10_000, 5_000),
            // Q-1730: below level 2's start (20,000, the bar's 40 %) the start is seeded.
            (false, 2, 0.0, 20_000, 4_000),
            (false, 2, 12.34, 20_000, 4_000),
            (false, 2, 40.0, 20_000, 4_000),
            (false, 2, 70.0, 35_000, 7_000),
            (false, 2, 100.0, 50_000, 10_000),
        ] {
            stats.per_level = per_level;
            let case = format!("{per_level} {level} {percent}");
            let seeded = experience_at_percent(&stats.levels, per_level, level, percent);
            assert_eq!(seeded, Some(experience), "{case}");
            let next = stats.experience_next(level);
            assert_eq!(hud_032_bar(experience, next), shown, "{case}");
            // At or above the level's start, the least experience that shows the percent.
            let asked = (percent * 100.0).round() as u16;
            if shown == asked && shown > 0 && experience > level_span(&stats.levels, per_level, level).0 {
                assert!(hud_032_bar(experience - 1, next) < shown, "{case}");
            }
        }
        // Cumulative: 70 % of the bar is 35,000 of 50,000, half of the span from 20,000.
        stats.per_level = false;
        assert_eq!(stats.experience_progress(2, 35_000), 5_000);
        // A small need cannot show every hundredth: the next value up.
        assert_eq!(experience_at_percent(&stats.levels, true, 3, 50.0), Some(2));
        assert_eq!(hud_032_bar(2, 3), 6_666);
        for percent in [-0.01, 100.01, f64::NAN, f64::INFINITY] {
            assert_eq!(
                experience_at_percent(&stats.levels, true, 1, percent),
                None,
                "{percent}"
            );
        }
        assert_eq!(experience_at_percent(&stats.levels, true, 4, 10.0), None);
        // Experience past what storage holds is refused.
        let huge = BTreeMap::from([(1, u64::MAX)]);
        assert_eq!(experience_at_percent(&huge, true, 1, 100.0), None);
        assert_eq!(
            experience_at_percent(&huge, true, 1, 10.0),
            Some(u64::MAX.div_ceil(10))
        );
    }

    /// specs/32 "Stats" (Q-1330): `SelfStats` carries the speeds, `free_skill_points` and the `stats.points_stat`
    /// stat, an empty pool as 0, even when more stats than the wire's 64 have values and the pools have the highest ids.
    #[test]
    fn self_stats_carry_the_pools_within_the_wire_bound() {
        let mut stats = test_stats();
        let key = |id: u16| match id {
            90 => "free_stat_points".to_owned(),
            91 => "free_skill_points".to_owned(),
            92 => "move_speed".to_owned(),
            93 => "attack_speed".to_owned(),
            _ => format!("value_{id}"),
        };
        stats.rows = (20..=93)
            .map(|id| {
                (
                    id,
                    Row {
                        key: key(id),
                        bonus: None,
                    },
                )
            })
            .collect();
        stats.points_stat = Some(90);
        stats.carried = carried_stats(&stats.rows, stats.points_stat);
        let derived: BTreeMap<_, _> = (20..90)
            .chain([92])
            .map(|id| (key(id), Value::Int(id.into())))
            .collect();
        let mut character = Character {
            id: cs_storage::CharId(1),
            account_id: None,
            world: 1,
            slot: None,
            name: "Pool".into(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: Vec::new(),
            state: CharacterState::default(),
            deleted_at: None,
            created_at: 0,
            last_saved_at: 0,
            storage_serial_conflicts: Vec::new(),
            blocked_characters: Vec::new(),
        };
        let value = |wire: &[StatValue], id| wire.iter().find(|stat| stat.id == id).map(|stat| stat.value);
        let wire = stats.wire_stats(&character, &derived);
        assert_eq!(wire.len(), MAX_WIRE_STATS);
        assert!(wire.is_sorted_by_key(|stat| stat.id));
        assert_eq!(
            [90, 91, 92, 93].map(|id| value(&wire, id)),
            [Some(0), Some(0), Some(92), Some(100)]
        );
        assert_eq!(value(&wire, 20), Some(20));

        character.state.stats = vec![StoredStat { id: 90, value: 7 }];
        let wire = stats.wire_stats(&character, &derived);
        assert_eq!((wire.len(), value(&wire, 90)), (MAX_WIRE_STATS, Some(7)));

        // Without `stats.points_stat` only the skill pool and the speeds are always carried.
        stats.points_stat = None;
        stats.carried = carried_stats(&stats.rows, None);
        character.state.stats.clear();
        let wire = stats.wire_stats(&character, &BTreeMap::new());
        assert_eq!(
            wire.iter().map(|stat| (stat.id, stat.value)).collect::<Vec<_>>(),
            [(91, 0), (92, 100), (93, 100)]
        );
    }

    pub(super) fn test_stats() -> Stats {
        let source = MemorySource::new()
            .with(
                "profile/profile.toml",
                "name = 'world-test'\nversion = '1.0.0'\nprofile_api = '3.0'\n",
            )
            .with(
                "profile/rules/derive_stats.luau",
                r#"
return {
    derive_stats = function(character)
        assert(character.name == "Viewer")
        assert(character.hp == 12)
        assert(character.money == 42)
        assert(character.character_id == "9007199254740993")
        assert(character.base_stats.power == 6)
        assert(character.base_stats.free_stat_points == 0)
        assert(character.base_stats.free_skill_points == 0)
        return {
            hp_max = character.stats.power * 2 + character.level,
            mp_max = character.zone * 5,
            attack_interval = 1.5,
            attack_reach = 2,
            values = { attack = 9, proto_omits_this = 80 }
        }
    end
}
"#,
            );
        let (_, host) = profile::load_profile(
            &source,
            &ProfileSchema::new(),
            &EngineTables::new(),
            Side::Server,
            ScriptConfig::default(),
        )
        .unwrap();
        Stats {
            war_stats: [None, None],
            wars: Default::default(),
            points_stat: None,
            carried: Vec::new(),
            raisable: Default::default(),
            host: Arc::new(Mutex::new(host)),
            items: None,
            names: BTreeMap::from([(1, "power".into())]),
            rows: BTreeMap::new(),
            levels: BTreeMap::new(),
            hp_floor: 1,
            per_level: false,
            max_level: 1,
            refill_on_level: true,
            single_step: false,
            cap_at_row: false,
            skip_pending_rewards: false,
            can_lose: false,
            lose_min: 2,
            quest_bits: Default::default(),
        }
    }

    #[tokio::test]
    async fn server_derive_stats_passes_base_stats_level_and_zone_to_the_release_rule() {
        let stats = test_stats();
        let base = stats.base_values(&[StoredStat { id: 1, value: 6 }]);
        let derived = stats
            .derive(
                CharacterRuleInput {
                    name: "Viewer",
                    money: 42,
                    bag_free: None,
                    character_id: Some(cs_storage::CharId(9_007_199_254_740_993)),
                    race: 9,
                    class: 13,
                    level: 3,
                    zone: 4,
                    hp: Some(12),
                    base_stats: &base,
                    skill_points: None,
                    quests: None,
                    form: None,
                    state_bits: 0,
                    equipment: BTreeMap::new(),
                }
                .for_derivation(),
                None,
            )
            .await
            .unwrap();
        assert_eq!((derived.hp, derived.mp), (15, 20));
        assert_eq!(derived.values.get("attack").and_then(wire_number), Some(9));
    }
}
