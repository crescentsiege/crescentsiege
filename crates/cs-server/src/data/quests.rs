//! Typed runtime data for the profile's quest tables.

use std::{collections::BTreeMap, sync::Arc};

use cs_formats::table::{ColumnType, KeyRef, KeyType, RowRef, ScalarType, Schema, SchemaError, Table, Value};
use cs_profile::{Profile, ProfileValue};
use cs_proto::QuestRewardKind;
use cs_storage::QuestStatus;

use super::events::{uint, unsigned_list};

/// The previous quest schema remains readable for signed releases built before the audit.
pub(crate) fn legacy_schema(schema: &Schema) -> Result<Schema, SchemaError> {
    let columns = schema.columns().iter().filter_map(|column| {
        let mut column = column.clone();
        match column.name.as_str() {
            "list_order" | "offer_sound" => return None,
            "giver" => {
                column.ty = ColumnType::List {
                    item: ScalarType::reference("npc_templates", KeyType::U32),
                    max_items: 8,
                }
            }
            _ => {}
        }
        Some(column)
    });
    Schema::with_constraints(
        columns.collect(),
        None,
        schema.unique_sets().to_vec(),
        schema.references().to_vec(),
    )
}

#[derive(Debug, Default)]
pub(crate) struct Quests {
    pub entries: BTreeMap<u32, Quest>,
    pub givers: BTreeMap<u32, Vec<u32>>,
    pub automatic: Vec<u32>,
    pub config: Config,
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
        // Previously compiled quest tables store an unfiltered list of template IDs.
        if let Some(template) = unsigned(Some(&value)) {
            return Some(Self {
                template,
                filters: Filters::default(),
            });
        }
        Some(Self {
            template: unsigned(field(&value, "template"))?,
            filters: Filters {
                classes: field_list(field(&value, "classes")),
                nations: field_list(field(&value, "nations")),
                ..Filters::default()
            },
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
