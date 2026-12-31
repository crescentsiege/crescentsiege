use std::collections::BTreeMap;

use cs_proto::{
    QuestCode, QuestCounter, QuestRecord as WireRecord, QuestStatus as WireStatus, QuestUpdate,
    QuestUpdateReason, ServerMessage,
};
use cs_storage::{Character, QuestRecord, QuestStatus};

use crate::{
    data::{
        ServerData,
        events::uint,
        quests::{Config, Filters, Giver, Quest, Repeat, Step},
    },
    inventory::{InventoryProfile, Places},
};

/// Quest times in UTC seconds, on the simulation's quest clock.
pub(super) fn now(simulation: &crate::zone::Simulation) -> u64 {
    u64::try_from(simulation.quest_time()).unwrap_or_default()
}

pub(super) fn wire_status(status: QuestStatus) -> WireStatus {
    match status {
        QuestStatus::Available => WireStatus::Available,
        QuestStatus::Active => WireStatus::Active,
        QuestStatus::Ready => WireStatus::Ready,
        QuestStatus::Done => WireStatus::Done,
    }
}

pub(super) fn wire(quest: u32, record: QuestRecord) -> WireRecord {
    WireRecord {
        quest,
        status: wire_status(record.status),
        step: record.step,
        variant: record.variant,
        counters: record.counters.to_vec(),
        completions: record.completions,
        completed_at: record.completed_at,
    }
}

pub(in crate::zone) fn update(
    quest: u32,
    record: QuestRecord,
    reason: QuestUpdateReason,
    deleted: bool,
) -> QuestUpdate {
    QuestUpdate {
        record: wire(quest, record),
        deleted,
        reason,
    }
}

pub(super) fn start_variant(
    data: &ServerData,
    character: &Character,
    quest: &Quest,
    id: u32,
    force: bool,
    now: u64,
) -> Result<u8, QuestCode> {
    let records = &character.state.events.quests;
    let record = records.get(&id);
    let config = &data.quests.config;
    if !force {
        if let Some(record) = record {
            match record.status {
                QuestStatus::Available => {}
                QuestStatus::Done => can_repeat(config, quest, record, now)?,
                QuestStatus::Active | QuestStatus::Ready => return Err(QuestCode::WrongState),
            }
        }
        let level = character.state.level;
        if level < quest.level_min
            || (quest.level_max != 0 && level > quest.level_max)
            || (level == quest.level_min && character.state.experience < quest.experience_min)
        {
            return Err(QuestCode::Level);
        }
        filters(data, character, &quest.filters)?;
        if quest.requires.iter().any(|required| {
            !records
                .get(required)
                .is_some_and(|record| record.status == QuestStatus::Done)
        }) {
            return Err(QuestCode::Requirements);
        }
    }
    if (record.is_none() && records.len() >= config.max_records)
        || (!record.is_some_and(|record| record.status.in_progress())
            && records
                .values()
                .filter(|record| record.status.in_progress())
                .count()
                >= config.max_active)
    {
        return Err(QuestCode::TooMany);
    }
    variant(data, character, quest, 1, force).ok_or(QuestCode::Class)
}

pub(super) fn variant(
    data: &ServerData,
    character: &Character,
    quest: &Quest,
    step: u8,
    force: bool,
) -> Option<u8> {
    let variants = quest.steps.get(&step)?;
    variants
        .iter()
        .find_map(|(&variant, step)| filters(data, character, &step.filters).is_ok().then_some(variant))
        .or_else(|| {
            force
                .then(|| variants.first_key_value().map(|(&variant, _)| variant))
                .flatten()
        })
}

pub(super) fn terminal_step(
    data: &ServerData,
    character: &Character,
    quest: &Quest,
    record: &QuestRecord,
) -> Option<(u8, u8)> {
    if record.status != QuestStatus::Done || !repeat_exhausted(quest, record) {
        return None;
    }
    let (&step, _) = quest.steps.last_key_value()?;
    let variant = if step == record.step {
        record.variant
    } else {
        variant(data, character, quest, step, false)?
    };
    Some((step, variant))
}

pub(super) fn giver_matches(data: &ServerData, character: &Character, quest: &Quest, template: u32) -> bool {
    fitting_giver(data, character, quest, template).is_some()
}

/// The first `giver` entry of `quest` for the NPC template `template` that counts for `character`
/// (Q-1142); its `list_order` places the quest in that NPC's list (NQS-005, Q-2200).
pub(super) fn fitting_giver<'a>(
    data: &ServerData,
    character: &Character,
    quest: &'a Quest,
    template: u32,
) -> Option<&'a Giver> {
    quest
        .givers
        .iter()
        .find(|giver| giver.template == template && giver_entry_fits(data, character, giver))
}

/// NQS-005's `text` of the NPC template `template`'s quest list `listed` for `character` (Q-2201):
/// the first listed quest's first fitting `giver` entry's `text`, else the first non-null `text`
/// of a fitting entry of the other listed quests in list order; `None` leaves the template's
/// `quest_text`.
pub(super) fn giver_list_text<'a>(
    data: &'a ServerData,
    character: &Character,
    listed: &[u32],
    template: u32,
) -> Option<&'a str> {
    let (first, rest) = listed.split_first()?;
    let quest = |id: &u32| data.quests.entries.get(id);
    quest(first)
        .and_then(|quest| fitting_giver(data, character, quest, template))
        .and_then(|giver| giver.text.as_deref())
        .or_else(|| {
            rest.iter().filter_map(quest).find_map(|quest| {
                quest
                    .givers
                    .iter()
                    .filter(|giver| giver.template == template && giver_entry_fits(data, character, giver))
                    .find_map(|giver| giver.text.as_deref())
            })
        })
}

/// NQS-005's `list_order` of `quest` in the list of the NPC template `template` for `character`:
/// that of its first fitting `giver` entry for the template when the entry has one, else the
/// quest's own (Q-2200).
pub(super) fn giver_list_order(
    data: &ServerData,
    character: &Character,
    quest: &Quest,
    template: u32,
) -> u32 {
    fitting_giver(data, character, quest, template)
        .and_then(|giver| giver.list_order)
        .unwrap_or(quest.list_order)
}

/// The first `giver` entry of `quest` that counts for `character` (Q-1142), whatever its template,
/// the entries taken by `list_order` (an entry without one has the quest's own), ties in their
/// order (NQS-051, as NQP-048; Q-2620). `None` when no entry fits.
pub(super) fn character_giver<'a>(
    data: &ServerData,
    character: &Character,
    quest: &'a Quest,
) -> Option<&'a Giver> {
    quest
        .givers
        .iter()
        .filter(|giver| giver_entry_fits(data, character, giver))
        .min_by_key(|giver| giver.list_order.unwrap_or(quest.list_order))
}

/// A quest's title, summary and portrait as one character is shown them (NQS-048, NQS-051).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Shown<'a> {
    pub title: &'a str,
    pub summary: Option<&'a str>,
    pub portrait: u32,
}

/// NQS-051 (Q-2620): `quest`'s title, summary and portrait for `character`: each that of
/// [`character_giver`]'s entry where it gives one, else the quest's own, field by field.
pub(super) fn shown<'a>(data: &ServerData, character: &Character, quest: &'a Quest) -> Shown<'a> {
    let giver = character_giver(data, character, quest);
    Shown {
        title: giver
            .and_then(|giver| giver.title.as_deref())
            .unwrap_or(&quest.title),
        summary: giver
            .and_then(|giver| giver.summary.as_deref())
            .or(quest.summary.as_deref()),
        portrait: giver.and_then(|giver| giver.portrait).unwrap_or(quest.portrait),
    }
}

/// True when the `giver` entry `giver` counts for `character`: its classes and nations fit (Q-1142).
pub(super) fn giver_entry_fits(data: &ServerData, character: &Character, giver: &Giver) -> bool {
    filters(data, character, &giver.filters).is_ok()
}

fn filters(data: &ServerData, character: &Character, filters: &Filters) -> Result<(), QuestCode> {
    let misses = misses(data, character, filters);
    if misses.classes || misses.races {
        return Err(QuestCode::Class);
    }
    if misses.nations {
        return Err(QuestCode::Nation);
    }
    Ok(())
}

/// The class line the `classes` table names for `class`: `None` when the table, the row or its
/// `line` is absent.
pub(super) fn class_line(data: &ServerData, class: u16) -> Option<u16> {
    data.classes
        .as_ref()
        .and_then(|table| table.get(u32::from(class)))
        .and_then(|row| uint(&row, "line"))
        .and_then(|line| u16::try_from(line).ok())
}

/// The fields of a quest's, a `giver` entry's or a step variant's [`Filters`] that leave a
/// character out. Its `Display` (for NQS-005's list diagnostics) names them, or `none`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Misses {
    pub classes: bool,
    pub races: bool,
    pub nations: bool,
}

impl Misses {
    pub(super) fn any(self) -> bool {
        self.classes || self.races || self.nations
    }
}

impl std::fmt::Display for Misses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names = [
            (self.classes, "classes"),
            (self.races, "races"),
            (self.nations, "nations"),
        ];
        let mut first = true;
        for (_, name) in names.iter().filter(|(miss, _)| *miss) {
            if !first {
                f.write_str(",")?;
            }
            f.write_str(name)?;
            first = false;
        }
        if first {
            f.write_str("none")?;
        }
        Ok(())
    }
}

/// Which fields of `filters` leave `character` out: `classes` fit by the class or by its line.
pub(super) fn misses(data: &ServerData, character: &Character, filters: &Filters) -> Misses {
    let class = character.class;
    Misses {
        classes: !filters.classes.is_empty()
            && !filters.classes.contains(&class)
            && !class_line(data, class).is_some_and(|line| filters.classes.contains(&line)),
        races: !filters.races.is_empty() && !filters.races.contains(&character.race),
        nations: !filters.nations.is_empty() && !filters.nations.contains(&character.nation),
    }
}

fn repeat_exhausted(quest: &Quest, record: &QuestRecord) -> bool {
    matches!(quest.repeat, Repeat::Once)
        || (quest.max_completions != 0 && record.completions >= quest.max_completions)
}

fn can_repeat(config: &Config, quest: &Quest, record: &QuestRecord, now: u64) -> Result<(), QuestCode> {
    if repeat_exhausted(quest, record) {
        return Err(QuestCode::WrongState);
    }
    let Some(completed) = record.completed_at else {
        return Ok(());
    };
    let reset = config.reset_hour * 3600;
    let next = match quest.repeat {
        Repeat::Once | Repeat::Unlimited => return Ok(()),
        Repeat::Cooldown(seconds) => completed.saturating_add(seconds),
        Repeat::Daily => next_reset(completed, reset, 86_400),
        Repeat::Weekly => next_reset(
            completed,
            ((config.reset_weekday + 3) % 7) * 86_400 + reset,
            604_800,
        ),
    };
    if now < next {
        Err(QuestCode::Cooldown)
    } else {
        Ok(())
    }
}

fn next_reset(completed: u64, offset: u64, period: u64) -> u64 {
    if completed < offset {
        offset
    } else {
        completed.saturating_add(period - (completed - offset) % period)
    }
}

pub(super) fn blank(step: u8, variant: u8, status: QuestStatus) -> QuestRecord {
    QuestRecord {
        status,
        step,
        variant,
        counters: [0; 4],
        completions: 0,
        started_at: None,
        completed_at: None,
    }
}

fn carried_count(profile: &InventoryProfile, places: &Places, item: u32) -> u64 {
    places
        .iter()
        .filter(|(place, slot)| {
            slot.item == item
                && profile
                    .areas
                    .get(&place.area)
                    .is_some_and(|area| area.kind.carried())
                && profile.exists(**place, places, false)
        })
        .map(|(_, slot)| u64::from(slot.count))
        .sum()
}

pub(super) fn met(
    profile: &InventoryProfile,
    places: &Places,
    money: u64,
    step: &Step,
    record: &QuestRecord,
) -> bool {
    step.kills
        .iter()
        .zip(record.counters)
        .all(|(kill, count)| count >= kill.count)
        && step.needs.iter().all(|need| {
            need.count
                <= need
                    .item
                    .map_or(money, |item| carried_count(profile, places, item))
        })
}

pub(super) fn readiness(
    profile: &InventoryProfile,
    places: &Places,
    money: u64,
    step: &Step,
    record: &mut QuestRecord,
) -> Option<QuestUpdateReason> {
    if !record.status.in_progress() || !step.auto_ready {
        return None;
    }
    match (record.status, met(profile, places, money, step, record)) {
        (QuestStatus::Active, true) => {
            record.status = QuestStatus::Ready;
            Some(QuestUpdateReason::Ready)
        }
        (QuestStatus::Ready, false) => {
            record.status = QuestStatus::Active;
            Some(QuestUpdateReason::Unready)
        }
        _ => None,
    }
}

pub(super) fn kill_progress(
    data: &ServerData,
    profile: &InventoryProfile,
    places: &Places,
    money: u64,
    records: &mut BTreeMap<u32, QuestRecord>,
    template: u32,
    mut notify: impl FnMut(ServerMessage),
) -> bool {
    let mut any_changed = false;
    for (&id, record) in records {
        if record.status != QuestStatus::Active {
            continue;
        }
        let Some(step) = data
            .quests
            .entries
            .get(&id)
            .and_then(|quest| quest.step(record.step, record.variant))
        else {
            continue;
        };
        let mut changed = false;
        for (index, (kill, value)) in step.kills.iter().zip(&mut record.counters).enumerate() {
            if kill.templates.contains(&template) && *value < kill.count {
                *value += 1;
                changed = true;
                notify(ServerMessage::QuestCounter(QuestCounter {
                    quest: id,
                    index: u8::try_from(index).unwrap_or_default(),
                    value: *value,
                }));
            }
        }
        if changed {
            any_changed = true;
            if let Some(reason) = readiness(profile, places, money, step, record) {
                notify(ServerMessage::QuestUpdate(update(id, *record, reason, false)));
            }
        }
    }
    any_changed
}

pub(in crate::zone) fn inventory_readiness(
    data: &ServerData,
    profile: &InventoryProfile,
    previous: &[cs_storage::InventorySlot],
    old_money: u64,
    current: &Places,
    money: u64,
    records: &mut std::collections::BTreeMap<u32, QuestRecord>,
) -> Vec<QuestUpdate> {
    if records.is_empty() {
        return Vec::new();
    }
    let previous = crate::inventory::from_slots(previous);
    records
        .iter_mut()
        .filter_map(|(&id, record)| {
            let step = data.quests.entries.get(&id)?.step(record.step, record.variant)?;
            if !record.status.in_progress()
                || !step.auto_ready
                || !step.needs.iter().any(|need| {
                    need.item.map_or(old_money != money, |item| {
                        carried_count(profile, &previous, item) != carried_count(profile, current, item)
                    })
                })
            {
                return None;
            }
            readiness(profile, current, money, step, record).map(|reason| update(id, *record, reason, false))
        })
        .collect()
}

/// REF (Q-1937): the readiness a kill runs ([`kill_progress`]) for every `active` record whose
/// step counts kills, on the counters as they are: an `auto_ready` step whose kill counts and
/// needs are met becomes `ready`; one still short stays `active`. For the capture replay's
/// seeded quests, where the counters are set without a kill.
#[cfg(feature = "test-hooks")]
pub(in crate::zone) fn kill_readiness(
    data: &ServerData,
    profile: &InventoryProfile,
    places: &Places,
    money: u64,
    records: &mut BTreeMap<u32, QuestRecord>,
) -> Vec<QuestUpdate> {
    records
        .iter_mut()
        .filter(|(_, record)| record.status == QuestStatus::Active)
        .filter_map(|(&id, record)| {
            let step = data.quests.entries.get(&id)?.step(record.step, record.variant)?;
            if step.kills.is_empty() {
                return None;
            }
            readiness(profile, places, money, step, record).map(|reason| update(id, *record, reason, false))
        })
        .collect()
}

#[cfg(test)]
#[path = "state_checks.rs"]
mod checks;

#[cfg(test)]
mod tests {
    use super::next_reset;

    #[test]
    fn reset_boundary_is_strictly_after_completion() {
        assert_eq!(next_reset(3_599, 3_600, 86_400), 3_600);
        assert_eq!(next_reset(3_600, 3_600, 86_400), 90_000);
        assert_eq!(next_reset(3_601, 3_600, 86_400), 90_000);
        assert_eq!(next_reset(345_600, 345_600, 604_800), 950_400);
    }
}
