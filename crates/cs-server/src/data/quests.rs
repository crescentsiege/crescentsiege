//! Typed runtime data for the profile's quest tables.

use std::{collections::BTreeMap, sync::Arc};

use cs_formats::table::{KeyRef, RowRef, Table, Value};
use cs_profile::{Profile, ProfileValue};
use cs_proto::QuestRewardKind;
use cs_storage::{QuestRecord, QuestStatus};

use super::events::{uint, unsigned_list};

#[derive(Debug, Default)]
pub(crate) struct Quests {
    pub entries: BTreeMap<u32, Quest>,
    pub givers: BTreeMap<u32, Vec<u32>>,
    pub automatic: Vec<u32>,
    pub config: Config,
    pub state_bits: QuestStateBits,
}

/// NQS-070 (Q-1667, Q-1669): the entity state bits a player holds while a quest record has a status
/// (`entities.quest_state_bits`). Only these bits are ever set or cleared from quest records.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct QuestStateBits {
    rows: Vec<QuestStateBit>,
    mask: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct QuestStateBit {
    bit: u32,
    quest: u32,
    status: QuestStatus,
}

impl QuestStateBits {
    /// Reads the profile rows. A row whose quest is not in the content can never match, so it is left out
    /// and its bit is never touched.
    pub(crate) fn load(profile: &Profile, known: impl Fn(u32) -> bool) -> Self {
        let rows: Vec<_> = profile
            .list(cs_profile::engine::server::QUEST_STATE_BITS)
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let ProfileValue::Record(fields) = row else {
                    return None;
                };
                let int = |name| match fields.get(name) {
                    Some(ProfileValue::Int(value)) => Some(*value),
                    _ => None,
                };
                // Q-1669: a status name, read as `quests.offer_requires.status` is.
                let status = match fields.get("status") {
                    Some(ProfileValue::Str(name)) => QuestStatus::parse(name),
                    _ => None,
                };
                let bit = int("bit")
                    .filter(|bit| cs_profile::engine::server::PROFILE_STATE_BITS.contains(bit))
                    .and_then(|bit| u32::try_from(bit).ok())?;
                Some(QuestStateBit {
                    bit: 1 << bit,
                    quest: int("quest").and_then(|quest| u32::try_from(quest).ok())?,
                    status: status?,
                })
            })
            .filter(|row| known(row.quest))
            .collect();
        let mask = rows.iter().fold(0, |mask, row| mask | row.bit);
        Self { rows, mask }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The quest bits `records` hold. Each row decides its own bit.
    pub(crate) fn bits(&self, records: &BTreeMap<u32, QuestRecord>) -> u32 {
        self.rows
            .iter()
            .filter(|row| {
                records
                    .get(&row.quest)
                    .is_some_and(|record| record.status == row.status)
            })
            .fold(0, |bits, row| bits | row.bit)
    }

    /// `state` with its quest bits replaced by the ones `records` hold; every other bit is kept.
    pub(crate) fn apply(&self, state: u32, records: &BTreeMap<u32, QuestRecord>) -> u32 {
        (state & !self.mask) | self.bits(records)
    }
}

#[derive(Debug)]
pub(crate) struct Config {
    pub max_active: usize,
    pub max_records: usize,
    pub party_credit: bool,
    pub share_range: f64,
    pub complete_needs_npc: bool,
    pub npc_list_done: bool,
    pub offer_below: u16,
    pub offer_on_experience: bool,
    pub offer_requires: Option<(u32, QuestStatus)>,
    pub reset_hour: u64,
    pub reset_weekday: u64,
    pub accept: String,
    pub complete: String,
    pub decline: String,
    /// NQS-048 (Q-1946): the start choice label of an offer at an NPC, in place of `accept`.
    pub npc_accept: Option<String>,
    /// NQS-048 (Q-1946): when set, an offer at an NPC adds a decline choice with this label that closes it.
    pub npc_decline: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_active: 50,
            max_records: 4096,
            party_credit: true,
            share_range: 50.0,
            complete_needs_npc: true,
            npc_list_done: true,
            offer_below: 0,
            offer_on_experience: false,
            offer_requires: None,
            reset_hour: 0,
            reset_weekday: 1,
            accept: "quests.accept".to_owned(),
            complete: "quests.complete".to_owned(),
            decline: "quests.decline".to_owned(),
            npc_accept: None,
            npc_decline: None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Quest {
    pub filters: Filters,
    pub givers: Vec<Giver>,
    pub list_order: u32,
    pub requires: Vec<u32>,
    pub start_anywhere: bool,
    pub hidden: bool,
    pub level_min: u16,
    pub level_max: u16,
    pub experience_min: u64,
    pub abandon: bool,
    pub repeat: Repeat,
    pub max_completions: u32,
    pub offer: Offer,
    pub portrait: u32,
    pub title: String,
    pub summary: Option<String>,
    pub scripts: Scripts,
    pub steps: BTreeMap<u8, BTreeMap<u8, Step>>,
}

#[derive(Debug, Default)]
pub(crate) struct Filters {
    pub classes: Vec<u16>,
    pub races: Vec<u16>,
    pub nations: Vec<u8>,
}

#[derive(Debug)]
pub(crate) struct Giver {
    pub template: u32,
    pub filters: Filters,
    /// The entry's own `list_order` (Q-2200): the quest's place in this NPC's list when this is the
    /// first entry for the NPC that fits the character; `None` uses the quest's.
    pub list_order: Option<u32>,
    /// The entry's own `text` (Q-2201): the line above this NPC's quest list when the entry is the
    /// one NQS-005 picks; `None` leaves it to the next listed quest or the template's `quest_text`.
    pub text: Option<String>,
    /// The entry's own `title`, `summary` and `portrait` (NQS-051, Q-2620): those an automatic offer
    /// or a quest dialogue shows a character whom this entry is the first, by `list_order`, to fit;
    /// `None` leaves the quest's.
    pub title: Option<String>,
    pub summary: Option<String>,
    pub portrait: Option<u32>,
}

#[derive(Debug)]
pub(crate) enum Repeat {
    Once,
    Unlimited,
    Daily,
    Weekly,
    Cooldown(u64),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Auto {
    None,
    Popup,
    Start,
}

#[derive(Debug)]
pub(crate) struct Offer {
    pub mode: Auto,
    pub priority: u8,
    pub order: u32,
    pub text: Option<String>,
    pub close: Option<u16>,
    pub sound: u32,
}

#[derive(Debug, Default)]
pub(crate) struct Scripts {
    pub offer: Option<u32>,
    pub start: Option<u32>,
    pub complete: Option<u32>,
    pub abandon: Option<u32>,
}

#[derive(Debug)]
pub(crate) struct Step {
    pub filters: Filters,
    pub npc: Option<u32>,
    pub offer: Option<String>,
    pub active: Option<String>,
    pub ready: Option<String>,
    pub done: Option<String>,
    pub portrait: u32,
    pub auto_ready: bool,
    pub needs: Vec<Need>,
    pub kills: Vec<Kill>,
    pub rewards: Vec<Reward>,
}

#[derive(Debug)]
pub(crate) struct Need {
    pub item: Option<u32>,
    pub count: u64,
    pub consume: bool,
}

#[derive(Debug)]
pub(crate) struct Kill {
    pub templates: Vec<u32>,
    pub count: u32,
}

#[derive(Debug)]
pub(crate) struct Reward {
    pub kind: QuestRewardKind,
    pub item: u32,
    pub count: i64,
    pub pick: bool,
}

impl Reward {
    pub fn name(&self) -> &'static str {
        match self.kind {
            QuestRewardKind::Item => "item",
            QuestRewardKind::Money => "money",
            QuestRewardKind::Experience => "experience",
            QuestRewardKind::StatPoints => "stat_points",
            QuestRewardKind::SkillPoints => "skill_points",
            QuestRewardKind::NationalPoints => "national_points",
        }
    }
}

impl Quests {
    pub(super) fn load(tables: &BTreeMap<String, Arc<Table>>, profile: &Profile) -> Self {
        let setting = |key| profile.int(key).and_then(|value| u64::try_from(value).ok());
        let mut result = Self::default();
        let config = &mut result.config;
        config.max_active = setting("quests.max_active")
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(config.max_active);
        config.max_records = setting("quests.max_records")
            .and_then(|value| usize::try_from(value).ok())
            .unwrap_or(config.max_records);
        config.party_credit = profile.str("quests.kill_credit") != Some("damagers");
        config.share_range = profile.float("party.share_range").unwrap_or(config.share_range);
        config.complete_needs_npc = profile
            .bool("quests.complete_needs_npc")
            .unwrap_or(config.complete_needs_npc);
        config.npc_list_done = profile
            .bool("quests.npc_list_done")
            .unwrap_or(config.npc_list_done);
        config.offer_below = setting("quests.offer_below")
            .and_then(|value| u16::try_from(value).ok())
            .unwrap_or_default();
        config.offer_on_experience = profile.bool("quests.offer_on_experience").unwrap_or_default();
        if let Some(ProfileValue::Record(requirement)) = profile.get("quests.offer_requires") {
            let quest = match requirement.get("quest") {
                Some(ProfileValue::Int(id)) => u32::try_from(*id).ok(),
                _ => None,
            };
            let status = match requirement.get("status") {
                Some(ProfileValue::Str(name)) => QuestStatus::parse(name),
                _ => None,
            };
            config.offer_requires = quest.zip(status);
        }
        config.reset_hour = setting("quests.reset_hour").unwrap_or(config.reset_hour);
        config.reset_weekday = setting("quests.reset_weekday").unwrap_or(config.reset_weekday);
        for (key, label) in [
            ("quests.label_accept", &mut config.accept),
            ("quests.label_complete", &mut config.complete),
            ("quests.label_decline", &mut config.decline),
        ] {
            if let Some(text) = profile.str(key) {
                *label = text.to_owned();
            }
        }
        config.npc_accept = profile.str("quests.label_npc_accept").map(str::to_owned);
        config.npc_decline = profile.str("quests.label_npc_decline").map(str::to_owned);

        for row in tables.get("quests").into_iter().flat_map(|table| table.rows()) {
            let KeyRef::U32(id) = row.key() else { continue };
            let quest = Quest::load(&row);
            for giver in &quest.givers {
                let ids = result.givers.entry(giver.template).or_default();
                if ids.last() != Some(&id) {
                    ids.push(id);
                }
            }
            if quest.offer.mode != Auto::None {
                result.automatic.push(id);
            }
            result.entries.insert(id, quest);
        }
        for row in tables
            .get("quest_scripts")
            .into_iter()
            .flat_map(|table| table.rows())
        {
            let KeyRef::U32(id) = row.key() else { continue };
            if let Some(quest) = result.entries.get_mut(&id) {
                let event = |name| number(&row, name).filter(|&event| event != 0);
                quest.scripts = Scripts {
                    offer: event("offer_event"),
                    start: event("start_event"),
                    complete: event("complete_event"),
                    abandon: event("abandon_event"),
                };
            }
        }
        for row in tables
            .get("quest_steps")
            .into_iter()
            .flat_map(|table| table.rows())
        {
            if let Some((quest, step, variant)) = number(&row, "quest")
                .and_then(|id| result.entries.get_mut(&id))
                .zip(number::<u8>(&row, "step"))
                .zip(number::<u8>(&row, "variant"))
                .map(|((quest, step), variant)| (quest, step, variant))
            {
                quest
                    .steps
                    .entry(step)
                    .or_default()
                    .insert(variant, Step::load(&row));
            }
        }
        result.state_bits = QuestStateBits::load(profile, |quest| result.entries.contains_key(&quest));
        result.automatic.sort_unstable_by_key(|id| {
            result.entries.get(id).map(|quest| {
                use std::cmp::Reverse;
                (
                    Reverse(quest.offer.priority),
                    Reverse(quest.level_min),
                    Reverse(quest.experience_min),
                    Reverse(quest.offer.order),
                    *id,
                )
            })
        });
        result
    }
}

impl Quest {
    fn load(row: &RowRef<'_>) -> Self {
        Self {
            filters: Filters::load(row),
            givers: records(row, "giver").filter_map(Giver::load).collect(),
            list_order: number(row, "list_order").unwrap_or_default(),
            requires: list(row, "requires"),
            start_anywhere: matches!(row.get("start_anywhere"), Some(Value::Bool(true))),
            hidden: enum_name(row.get("list")) == Some("hidden"),
            level_min: number(row, "level_min").unwrap_or(1),
            level_max: number(row, "level_max").unwrap_or_default(),
            experience_min: uint(row, "experience_min").unwrap_or_default(),
            abandon: !matches!(row.get("abandon"), Some(Value::Bool(false))),
            repeat: match enum_name(row.get("repeat")) {
                Some("unlimited") => Repeat::Unlimited,
                Some("daily") => Repeat::Daily,
                Some("weekly") => Repeat::Weekly,
                Some("cooldown") => Repeat::Cooldown(uint(row, "cooldown").unwrap_or_default()),
                _ => Repeat::Once,
            },
            max_completions: number(row, "max_completions").unwrap_or_default(),
            offer: Offer {
                mode: match enum_name(row.get("auto_offer")) {
                    Some("popup") => Auto::Popup,
                    Some("start") => Auto::Start,
                    _ => Auto::None,
                },
                priority: number(row, "offer_priority").unwrap_or_default(),
                order: number(row, "offer_order").unwrap_or_default(),
                text: text(row, "offer_text"),
                close: number(row, "offer_close").filter(|&value| value != 0),
                sound: number(row, "offer_sound").unwrap_or_default(),
            },
            portrait: number(row, "portrait").unwrap_or_default(),
            title: text(row, "title").unwrap_or_default(),
            summary: text(row, "summary"),
            scripts: Scripts::default(),
            steps: BTreeMap::new(),
        }
    }

    pub fn step(&self, step: u8, variant: u8) -> Option<&Step> {
        self.steps.get(&step)?.get(&variant)
    }
}

impl Giver {
    fn load(value: Value<'_>) -> Option<Self> {
        Some(Self {
            template: unsigned(field(&value, "template"))?,
            filters: Filters {
                classes: field_list(field(&value, "classes")),
                nations: field_list(field(&value, "nations")),
                ..Filters::default()
            },
            list_order: unsigned(field(&value, "list_order")),
            text: field_text(&value, "text"),
            title: field_text(&value, "title"),
            summary: field_text(&value, "summary"),
            portrait: unsigned(field(&value, "portrait")),
        })
    }
}

impl Filters {
    fn load(row: &RowRef<'_>) -> Self {
        Self {
            classes: list(row, "classes"),
            races: list(row, "races"),
            nations: list(row, "nations"),
        }
    }
}

impl Step {
    fn load(row: &RowRef<'_>) -> Self {
        Self {
            filters: Filters::load(row),
            npc: number(row, "npc"),
            offer: text(row, "text_offer"),
            active: text(row, "text_active"),
            ready: text(row, "text_ready"),
            done: text(row, "text_done"),
            portrait: number(row, "portrait").unwrap_or_default(),
            auto_ready: !matches!(row.get("auto_ready"), Some(Value::Bool(false))),
            needs: records(row, "needs")
                .filter_map(|record| {
                    Some(Need {
                        item: (enum_name(field(&record, "kind").cloned()) == Some("item"))
                            .then(|| unsigned(field(&record, "item")).unwrap_or_default()),
                        count: unsigned(field(&record, "count"))?,
                        consume: !matches!(field(&record, "consume"), Some(Value::Bool(false))),
                    })
                })
                .collect(),
            kills: records(row, "kills")
                .filter_map(|record| {
                    let Some(Value::List(templates)) = field(&record, "templates") else {
                        return None;
                    };
                    Some(Kill {
                        templates: templates
                            .iter()
                            .filter_map(|value| unsigned(Some(value)))
                            .collect(),
                        count: unsigned(field(&record, "count"))?,
                    })
                })
                .collect(),
            rewards: records(row, "rewards")
                .filter_map(|record| {
                    let kind = match enum_name(field(&record, "kind").cloned())? {
                        "item" => QuestRewardKind::Item,
                        "money" => QuestRewardKind::Money,
                        "experience" => QuestRewardKind::Experience,
                        "stat_points" => QuestRewardKind::StatPoints,
                        "skill_points" => QuestRewardKind::SkillPoints,
                        "national_points" => QuestRewardKind::NationalPoints,
                        _ => return None,
                    };
                    let Some(Value::Int(count)) = field(&record, "count") else {
                        return None;
                    };
                    Some(Reward {
                        kind,
                        item: unsigned(field(&record, "item")).unwrap_or_default(),
                        count: *count,
                        pick: unsigned::<u8>(field(&record, "pick")) == Some(1),
                    })
                })
                .collect(),
        }
    }
}

fn field<'a, 'b>(record: &'b Value<'a>, name: &str) -> Option<&'b Value<'a>> {
    record
        .record_fields()?
        .find_map(|(field, value)| (field == name).then_some(value))
}

fn records<'a>(row: &RowRef<'a>, name: &str) -> impl Iterator<Item = Value<'a>> + use<'a> {
    match row.get(name) {
        Some(Value::List(values)) => values.into_iter(),
        _ => Vec::new().into_iter(),
    }
}

fn unsigned<T: TryFrom<u64>>(value: Option<&Value<'_>>) -> Option<T> {
    match value? {
        Value::UInt(value) => (*value).try_into().ok(),
        _ => None,
    }
}

/// The text of the record field `name`; `None` when it is null or absent (a legacy entry).
fn field_text(record: &Value<'_>, name: &str) -> Option<String> {
    match field(record, name) {
        Some(Value::Text(text) | Value::Str(text)) => Some((*text).to_owned()),
        _ => None,
    }
}

fn field_list<T: TryFrom<u64>>(value: Option<&Value<'_>>) -> Vec<T> {
    match value {
        Some(Value::List(values)) => values.iter().filter_map(|value| unsigned(Some(value))).collect(),
        _ => Vec::new(),
    }
}

fn number<T: TryFrom<u64>>(row: &RowRef<'_>, name: &str) -> Option<T> {
    uint(row, name)?.try_into().ok()
}

fn list<T: TryFrom<u64>>(row: &RowRef<'_>, name: &str) -> Vec<T> {
    unsigned_list(row, name)
        .filter_map(|value| value.try_into().ok())
        .collect()
}

fn text(row: &RowRef<'_>, name: &str) -> Option<String> {
    match row.get(name) {
        Some(Value::Text(value)) => Some(value.to_owned()),
        _ => None,
    }
}

fn enum_name(value: Option<Value<'_>>) -> Option<&str> {
    match value? {
        Value::Enum { name, .. } => Some(name),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use cs_profile::{MANIFEST_ID, MemorySource, PROFILE_API};

    use super::*;

    fn record(status: QuestStatus) -> QuestRecord {
        QuestRecord {
            status,
            step: 1,
            variant: 0,
            counters: [0; 4],
            completions: 0,
            started_at: None,
            completed_at: None,
        }
    }

    // NQS-070 (Q-1667, Q-1669): each row holds its own bit while its quest's record has its status name; a quest
    // not in the content never matches; bits outside the rows are kept.
    #[test]
    fn nqs_070_rows_set_only_their_own_bits() {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                format!("name = 'x'\nversion = '0.0.0'\nprofile_api = '{PROFILE_API}'\n[parts]\nvalues = ['entities']"),
            )
            .with(
                "profile/entities/entities.toml",
                "quest_state_bits = [{ bit = 16, quest = 5, status = 'active' }, \
                 { bit = 17, quest = 5, status = 'done' }, { bit = 18, quest = 6, status = 'ready' }, \
                 { bit = 19, quest = 6, status = 'available' }, { bit = 31, quest = 9, status = 'active' }]",
            );
        let profile = Profile::load(
            &source,
            &cs_profile::engine::profile_schema().unwrap(),
            &cs_profile::engine::engine_tables().unwrap(),
        )
        .unwrap();
        let bits = QuestStateBits::load(&profile, |quest| quest != 9);
        assert!(!bits.is_empty());
        assert!(QuestStateBits::default().is_empty());
        let other = 1 << 31 | 1 << 20 | 1 << 1;
        for (records, expected) in [
            (vec![], 0),
            (vec![(5, QuestStatus::Active)], 1 << 16),
            (vec![(5, QuestStatus::Done)], 1 << 17),
            (vec![(5, QuestStatus::Ready), (6, QuestStatus::Ready)], 1 << 18),
            (
                vec![(5, QuestStatus::Active), (6, QuestStatus::Available)],
                1 << 16 | 1 << 19,
            ),
            // Quest 9 is not in the content: its row never matches and bit 31 is not a quest bit.
            (vec![(9, QuestStatus::Active)], 0),
        ] {
            let records: BTreeMap<_, _> = records
                .into_iter()
                .map(|(id, status)| (id, record(status)))
                .collect();
            assert_eq!(bits.bits(&records), expected, "{records:?}");
            let all = (1 << 16) | (1 << 17) | (1 << 18) | (1 << 19);
            assert_eq!(bits.apply(other | all, &records), other | expected, "{records:?}");
            assert_eq!(bits.apply(other, &records), other | expected, "{records:?}");
        }
    }
}
