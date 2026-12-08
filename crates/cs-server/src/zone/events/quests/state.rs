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
        quests::{Config, Filters, Quest, Repeat, Step},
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
    quest
        .givers
        .iter()
        .any(|giver| giver.template == template && filters(data, character, &giver.filters).is_ok())
}

fn filters(data: &ServerData, character: &Character, filters: &Filters) -> Result<(), QuestCode> {
    let class = character.class;
    if (!filters.classes.is_empty()
        && !filters.classes.contains(&class)
        && !data
            .classes
            .as_ref()
            .and_then(|table| table.get(u32::from(class)))
            .and_then(|row| uint(&row, "line"))
            .and_then(|line| u16::try_from(line).ok())
            .is_some_and(|line| filters.classes.contains(&line)))
        || (!filters.races.is_empty() && !filters.races.contains(&character.race))
    {
        return Err(QuestCode::Class);
    }
    if !filters.nations.is_empty() && !filters.nations.contains(&character.nation) {
        return Err(QuestCode::Nation);
    }
    Ok(())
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
