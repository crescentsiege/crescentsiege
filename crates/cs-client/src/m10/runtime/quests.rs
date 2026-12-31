#[path = "journal.rs"]
mod journal;

pub(in crate::front) use journal::{heading_min_pitch, tree_heading_buttons};

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::{
    layout::{ButtonMode, LayoutNode, NodeKind, Rect},
    strings::format::Value as Arg,
    table::{KeyPart, KeyTuple, RowRef, Value},
};
use cs_ui::{NodeId, UiEvent, UiFrame, controls::ControlState, tree::RuntimeDraw, windows::WindowId};

use cs_profile::engine::ui_bindings::foundation::{ViewerSection, ViewerSections, viewer_sections};

use crate::{
    front::FrontRuntime,
    hud::row_list::move_layout,
    session::{
        m10::ClientMessage,
        messages::{ItemInst, ServerMessage},
        npc::{DialogQuest, QuestAction, QuestCode, QuestRecord, QuestRewardKind, QuestStatus},
    },
};

const VIEWER: &str = "quest_viewer";
const MAP: &str = "quest_map";
const REWARD: &str = "quest_reward";
const COMPLETE: &str = "quest_complete";
const JOURNAL: &str = "helper";
const TRACKER: &str = "quest_tracker";

#[derive(Debug, Default)]
struct Records {
    current: BTreeMap<u32, QuestRecord>,
    assembling: Option<(u8, u8, BTreeMap<u32, QuestRecord>)>,
    ready: bool,
}

impl Records {
    fn list(&mut self, part: u8, parts: u8, records: &[QuestRecord]) -> bool {
        if parts == 0 || part >= parts {
            return false;
        }
        if part == 0 {
            self.assembling = Some((0, parts, BTreeMap::new()));
        }
        let Some((expected, total, snapshot)) = &mut self.assembling else {
            return false;
        };
        if *expected != part || *total != parts {
            self.assembling = None;
            return false;
        }
        snapshot.extend(records.iter().map(|record| (record.quest, record.clone())));
        *expected += 1;
        if *expected != parts {
            return false;
        }
        self.current = std::mem::take(snapshot);
        self.assembling = None;
        self.ready = true;
        true
    }

    fn update(&mut self, record: &QuestRecord, deleted: bool) {
        let apply = |records: &mut BTreeMap<_, _>| {
            if deleted {
                records.remove(&record.quest);
            } else {
                records.insert(record.quest, record.clone());
            }
        };
        apply(&mut self.current);
        if let Some((_, _, records)) = &mut self.assembling {
            apply(records);
        }
    }

    fn counter(&mut self, quest: u32, index: u8, value: u32) -> bool {
        let set = |records: &mut BTreeMap<_, QuestRecord>| {
            let Some(record) = records.get_mut(&quest) else {
                return false;
            };
            if index >= 4 {
                return false;
            }
            if record.counters.len() <= usize::from(index) {
                record.counters.resize(usize::from(index) + 1, 0);
            }
            let Some(counter) = record.counters.get_mut(usize::from(index)) else {
                return false;
            };
            std::mem::replace(counter, value) != value
        };
        if let Some((_, _, records)) = &mut self.assembling {
            set(records);
        }
        set(&mut self.current)
    }
}

#[derive(Debug)]
struct Viewer {
    window: WindowId,
    quest: Option<u32>,
    journal: bool,
    dialogue: bool,
    location: Option<u32>,
    requirements: Vec<Option<u32>>,
    /// The group of the N-th requirement and of the N-th reward: `group_N` (NQP-044), or a section's (NQP-044A).
    need_groups: Vec<String>,
    reward_groups: Vec<String>,
    picks: BTreeSet<u8>,
    pick: Option<u8>,
    accept: bool,
    abandon: bool,
}

#[derive(Debug)]
struct Map {
    window: WindowId,
    location: u32,
    return_to: Option<WindowId>,
}

#[derive(Debug, Default)]
pub(super) struct State {
    records: Records,
    viewer: Option<Viewer>,
    map: Option<Map>,
    reward: Option<WindowId>,
    viewer_items: Vec<(NodeId, ItemInst)>,
    reward_items: Vec<(NodeId, ItemInst)>,
    complete: Option<(WindowId, f64, [f64; 3])>,
    journal: Option<WindowId>,
    journal_rows: BTreeMap<NodeId, u32>,
    journal_checks: BTreeMap<NodeId, u32>,
    tab: usize,
    keep_journal_talk: bool,
    guide: Vec<u32>,
    guide_page: usize,
    /// The guide's search mode and list of matches (NQP-048, Q-2501).
    search: journal::GuideSearch,
    progress: BTreeMap<u32, Vec<Requirement>>,
    markers: BTreeMap<u32, (u64, &'static str)>,
    tracked: Vec<u32>,
    tracking_loaded: bool,
    folded: BTreeSet<u32>,
    tracker_rows: Vec<NodeId>,
    tracker_buttons: BTreeMap<NodeId, u32>,
    /// NQP-049A (Q-2545): the `btn_line_quest` copies over active quests' titles.
    tracker_titles: BTreeMap<NodeId, u32>,
    /// NQP-049A: the tracker's page, from 1, with `nqp.tracker.per_page`.
    tracker_page: usize,
    /// NQP-049A: `btn_back` has hidden `img_back`; not saved.
    tracker_back_hidden: bool,
    tracker_minimized: bool,
    seq: u16,
    /// REF-020A (Q-2234): the capture replay's held quests, whose NQP-050 strip item is left out; empty outside it.
    pub(super) replay_held: BTreeSet<u32>,
}

impl State {
    pub(in crate::front) fn markers(&self) -> &BTreeMap<u32, (u64, &'static str)> {
        &self.markers
    }

    pub(super) fn tracker_has_quests(&self) -> bool {
        self.tracked.iter().any(|&id| self.record(id).is_some())
    }

    pub(super) fn record(&self, id: u32) -> Option<&QuestRecord> {
        self.records.current.get(&id)
    }

    pub(super) fn pick(&self) -> Option<u8> {
        self.viewer.as_ref()?.pick
    }

    pub(super) fn owns(&self, window: WindowId) -> bool {
        self.viewer.as_ref().is_some_and(|viewer| viewer.window == window)
            || self.map.as_ref().is_some_and(|map| map.window == window)
            || self.reward == Some(window)
            || self.journal == Some(window)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Notice {
    pub(super) style: u8,
    pub(super) order: u16,
    pub(super) label: String,
    pub(super) body: String,
}

#[derive(Debug)]
struct Requirement {
    name: String,
    source: Option<u32>,
    asset: Option<String>,
    display_item: Option<u32>,
    count: u64,
    done: u64,
    kill_name: Option<String>,
    money: bool,
}

#[derive(Debug)]
struct Reward {
    name: String,
    asset: Option<String>,
    display_item: Option<u32>,
    count: Option<u64>,
    pick: bool,
    tag: bool,
    shade: bool,
}

impl FrontRuntime {
    pub(super) fn observe_nqp_quests(&mut self, message: &ServerMessage) {
        let progress = match message {
            ServerMessage::QuestList { part, parts, records } => {
                if self.nqp.quests.records.list(*part, *parts, records) {
                    self.refresh_nqp_records(None, false);
                    self.enqueue_helper_event("greeting", None);
                    self.nqp_milestone();
                    self.start_nqp_intro();
                }
                return;
            }
            ServerMessage::QuestUpdate { record, deleted, .. } => {
                let became_ready = !deleted
                    && record.status == QuestStatus::Ready
                    && self
                        .nqp
                        .quests
                        .record(record.quest)
                        .is_none_or(|prior| prior.status != QuestStatus::Ready);
                self.nqp.quests.records.update(record, *deleted);
                self.refresh_nqp_records(Some(record.quest), became_ready);
                return;
            }
            ServerMessage::QuestCounter { quest, index, value } => {
                if self.nqp.quests.records.counter(*quest, *index, *value) {
                    Some(*quest)
                } else {
                    return;
                }
            }
            ServerMessage::Inventory { .. } | ServerMessage::InventoryUpdate { .. } => None,
            ServerMessage::QuestResult { code, detail, .. } => {
                if *code != QuestCode::Ok {
                    let code = quest_code(*code);
                    self.nqp_result(
                        "quests.result",
                        code,
                        detail,
                        &[],
                        self.nqp_box_code("nqp.quests.box_codes", code),
                    );
                }
                return;
            }
            ServerMessage::QuestReward { rewards, .. } => {
                let rewards = rewards
                    .iter()
                    .map(|reward| {
                        let kind = match reward.kind {
                            QuestRewardKind::Item => "item",
                            QuestRewardKind::Money => "money",
                            QuestRewardKind::Experience => "experience",
                            QuestRewardKind::StatPoints => "stat_points",
                            QuestRewardKind::SkillPoints => "skill_points",
                            QuestRewardKind::NationalPoints => "national_points",
                        };
                        self.nqp_reward(kind, reward.item, Some(reward.count), false)
                    })
                    .collect::<Vec<_>>();
                self.draw_nqp_rewards(&rewards);
                return;
            }
            ServerMessage::QuestMapOpen { location } => {
                self.open_nqp_map(*location);
                return;
            }
            _ => return,
        };
        self.refresh_nqp_records(progress, false);
    }

    fn refresh_nqp_records(&mut self, changed: Option<u32>, ready: bool) {
        if !self.nqp.quests.tracking_loaded && self.settings.store.character_ready() {
            self.nqp.quests.tracking_loaded = true;
            if self.content.profile.bool("nqp.tracker.save").unwrap_or(true) {
                let max = self.nqp_tracker_max();
                self.nqp.quests.tracked = self
                    .settings
                    .value("quests.tracked")
                    .and_then(toml::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|value| u32::try_from(value.as_integer()?).ok())
                    .take(max)
                    .collect();
                // Restored quests start folded (NQP-049, Q-1799), unless `nqp.tracker.starts_folded` is false
                // (NQP-049A).
                self.nqp.quests.folded = if self.nqp_tracker_starts_folded() {
                    self.nqp.quests.tracked.iter().copied().collect()
                } else {
                    BTreeSet::new()
                };
            }
        }
        let keep: BTreeSet<_> = self
            .nqp
            .quests
            .records
            .current
            .values()
            .filter(|record| tracked_status(record.status))
            .map(|record| record.quest)
            .collect();
        let prior = self.nqp.quests.tracked.len();
        if self.nqp.quests.records.ready || changed.is_some() {
            self.nqp.quests.tracked.retain(|id| keep.contains(id));
            self.nqp.quests.folded.retain(|id| keep.contains(id));
        }
        if prior != self.nqp.quests.tracked.len() {
            self.save_nqp_tracked();
        }
        let progress: BTreeMap<_, _> = self
            .nqp
            .quests
            .records
            .current
            .values()
            .filter(|record| tracked_status(record.status))
            .map(|record| (record.quest, self.nqp_progress_rows(record)))
            .collect();
        if ready && let Some(id) = changed {
            if let Some(rows) = progress.get(&id).filter(|rows| !rows.is_empty()) {
                let text = if rows.iter().any(|row| row.kill_name.is_some()) {
                    "quests.progress.kills_done"
                } else {
                    "quests.progress.items_done"
                };
                self.show_nqp_progress(id, vec![self.nqp_text(text, &[])], true);
            }
        } else if self.content.profile.bool("nqp.complete.progress").unwrap_or(true) {
            let notification = progress
                .iter()
                .find(|(id, lines)| {
                    changed.is_none_or(|changed| changed == **id)
                        && self
                            .nqp
                            .quests
                            .record(**id)
                            .is_some_and(|record| record.status == QuestStatus::Active)
                        && self.nqp.quests.progress.get(id).is_some_and(|previous| {
                            previous.iter().zip(*lines).any(|(old, new)| {
                                old.done != new.done
                                    && !new.money
                                    && (new.kill_name.is_some() || new.done <= new.count)
                            })
                        })
                })
                .map(|(id, lines)| (*id, lines.iter().map(|row| self.nqp_progress_line(row)).collect()));
            if let Some((id, lines)) = notification {
                self.show_nqp_progress(id, lines, false);
            }
        }
        let completed: Vec<_> = self
            .nqp
            .quests
            .records
            .current
            .values()
            .filter(|record| record.status == QuestStatus::Done || record.completions > 0)
            .map(|record| record.quest)
            .collect();
        self.set_completed_skill_quests(completed);
        self.nqp.quests.progress = progress;
        if let Some(id) = self
            .nqp
            .quests
            .viewer
            .as_ref()
            .filter(|viewer| !viewer.dialogue)
            .and_then(|viewer| viewer.quest)
        {
            self.draw_journal_viewer(id);
        }
        self.draw_nqp_journal();
        self.draw_nqp_tracker();
        self.update_quest_strip();
    }

    /// The quest's title as the player sees it (NQP-048, Q-2618).
    pub(super) fn nqp_quest_title(&self, id: u32) -> String {
        self.nqp_quest(id)
            .map(|quest| self.nqp_quest_text(quest, GiverValue::Title))
            .unwrap_or_default()
    }

    pub(super) fn nqp_status_suffix(&self, status: Option<QuestStatus>) -> Option<String> {
        let id = match status? {
            QuestStatus::Active => "quests.suffix_active",
            QuestStatus::Ready => "quests.suffix_ready",
            _ => return None,
        };
        Some(self.nqp_text(id, &[]))
    }

    fn nqp_quest(&self, id: u32) -> Option<RowRef<'_>> {
        self.content.tables.get("quests")?.get(id)
    }

    fn nqp_step(&self, id: u32, step: u8, variant: u8) -> Option<RowRef<'_>> {
        let key = KeyTuple::new(&[
            KeyPart::U32(id),
            KeyPart::U32(step.into()),
            KeyPart::U32(variant.into()),
        ])?;
        self.content.tables.get("quest_steps")?.get(key)
    }

    fn nqp_row_text(&self, row: RowRef<'_>, field: &str) -> String {
        match row.get(field) {
            Some(Value::Text(text)) => self.nqp_personal(text, &[]),
            _ => String::new(),
        }
    }

    fn nqp_item_display(&self, item: u32) -> Option<(String, Option<String>)> {
        use cs_world::items::{ItemValue, resolve_rows};
        let profile = self.content.item_profile.as_ref()?;
        let rows = resolve_rows(
            self.content.tables.get("items")?,
            self.content.tables.get("item_variants"),
            profile.variant_divisor(),
            profile.missing_variant_uses_base(),
            item,
        )?;
        let view = rows.view(profile, item);
        let name = match view.get("name") {
            Some(ItemValue::Text(id)) => self.nqp_text(id, &[]),
            _ => String::new(),
        };
        let asset = match view.get("icon") {
            Some(ItemValue::Asset(id)) => Some(id.to_owned()),
            _ => None,
        };
        Some((name, asset))
    }

    fn nqp_reward(&self, kind: &str, item: u32, count: Option<u64>, pick: bool) -> Reward {
        let display = if kind == "item" {
            Some(item)
        } else {
            crate::m10::field(
                self.content
                    .profile
                    .get("nqp.viewer.reward_icons")
                    .unwrap_or(&cs_profile::ProfileValue::Unset),
                kind,
            )
            .and_then(|value| match value {
                cs_profile::ProfileValue::Int(value) => u32::try_from(*value).ok(),
                _ => None,
            })
        };
        let (name, asset) = display
            .and_then(|id| self.nqp_item_display(id))
            .unwrap_or_else(|| {
                (
                    if kind == "item" {
                        String::new()
                    } else {
                        self.nqp_text(&format!("quests.reward.{kind}"), &[])
                    },
                    None,
                )
            });
        Reward {
            name,
            asset,
            display_item: display,
            count,
            pick,
            tag: false,
            shade: false,
        }
    }

    fn nqp_reward_amount(&self, kind: &str, value: Value<'_>) -> Option<u64> {
        let Value::Int(code) = value else {
            return number(Some(value));
        };
        if code >= 0 {
            return u64::try_from(code).ok();
        }
        let (Some(hud), Some(player)) = (&self.hud, &self.player) else {
            return Some(0);
        };
        let options = cs_profile::engine::items_ui::Options::from_profile(&self.content.profile);
        let data = crate::front::item_runtime::data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let context = crate::skills::window::rules::Context::new(
            &data,
            &hud.item_core().copy,
            player,
            self.world_entities()?.own_entity(),
            self.content.rules.as_deref(),
            self.input.world.gm_level,
            None,
        );
        let records = cs_script::Value::map(self.nqp.quests.records.current.iter().map(|(id, record)| {
            let status = match record.status {
                QuestStatus::Available => "available",
                QuestStatus::Active => "active",
                QuestStatus::Done => "done",
                QuestStatus::Ready => "ready",
            };
            (id.to_string(), cs_script::Value::enum_name(status))
        }));
        Some(
            context
                .quest_reward_amount(&hud.skill_window, kind, code, records)
                .unwrap_or_default(),
        )
    }

    fn nqp_reward_tags(&self, kind: &str, item: u32, count: Option<u64>, pick: bool) -> (bool, bool) {
        use crate::m10::{field, profile_str};
        use cs_profile::{
            ProfileValue,
            items::condition::{Condition, FieldKind, Value as Field},
        };
        struct RewardFields<'a> {
            kind: &'a str,
            item: u32,
            count: Option<u64>,
            pick: bool,
        }
        impl cs_profile::items::condition::Context for RewardFields<'_> {
            fn value(&self, field: &str) -> Option<Field<'_>> {
                match field.strip_prefix("reward.").unwrap_or(field) {
                    "kind" => Some(Field::Name(self.kind)),
                    "id" | "item" | "item.id" => Some(Field::Int(self.item.into())),
                    "count" => self.count.map(|count| Field::Int(count.into())),
                    "pick" => Some(Field::Bool(self.pick)),
                    _ => None,
                }
            }
        }
        let fields = RewardFields {
            kind,
            item,
            count,
            pick,
        };
        self.content
            .profile
            .list("nqp.viewer.tags")
            .unwrap_or_default()
            .iter()
            .find_map(|row| {
                let when = field(row, "when").and_then(profile_str)?;
                let condition = Condition::parse(when, |name| {
                    Some(match name.strip_prefix("reward.").unwrap_or(name) {
                        "kind" => FieldKind::Name,
                        "id" | "item" | "item.id" | "count" => FieldKind::Number,
                        "pick" => FieldKind::Bool,
                        _ => return None,
                    })
                })
                .ok()?;
                let flag = |key| matches!(field(row, key), Some(ProfileValue::Bool(true)));
                condition.evaluate(&fields).then(|| (flag("tag"), flag("shade")))
            })
            .unwrap_or_default()
    }

    fn nqp_location(&self, id: u32) -> Option<RowRef<'_>> {
        self.content.tables.get("quest_locations")?.get(id)
    }

    fn nqp_requirements(&self, step: RowRef<'_>, record: Option<&QuestRecord>) -> Vec<Requirement> {
        let kills = list(step, "kills");
        let needs = list(step, "needs");
        let mut rows = Vec::new();
        for (index, kill) in kills.iter().enumerate() {
            let source = number(field(kill, "label")).map(|id| id as u32);
            let location = source.and_then(|id| self.nqp_location(id));
            let name = location
                .map(|row| self.nqp_row_text(row, "name"))
                .filter(|name| !name.is_empty())
                .or_else(|| {
                    let Value::List(templates) = field(kill, "templates")? else {
                        return None;
                    };
                    let id = number(templates.first().cloned())? as u32;
                    let row = self.content.tables.get("npc_templates")?.get(id)?;
                    Some(self.nqp_row_text(row, "name"))
                })
                .unwrap_or_default();
            let item = number(field(kill, "item")).unwrap_or_default() as u32;
            let (display, asset) = self.nqp_item_display(item).unwrap_or_else(|| {
                (
                    name.clone(),
                    self.content
                        .profile
                        .str("nqp.viewer.kill_icon")
                        .map(str::to_owned),
                )
            });
            rows.push(Requirement {
                name: display,
                source,
                asset,
                display_item: (item != 0).then_some(item),
                count: number(field(kill, "count")).unwrap_or_default(),
                done: record
                    .and_then(|record| record.counters.get(index))
                    .copied()
                    .unwrap_or_default()
                    .into(),
                kill_name: Some(name),
                money: false,
            });
        }
        for need in &needs {
            let item = number(field(need, "item")).unwrap_or_default() as u32;
            let kind = enumeration(field(need, "kind")).unwrap_or("item");
            let reward = self.nqp_reward(kind, item, None, false);
            let done = if kind == "money" {
                self.hud.as_ref().map_or(0, |hud| hud.item_core().copy.money)
            } else {
                self.nqp_carried(item)
            };
            rows.push(Requirement {
                name: reward.name,
                source: number(field(need, "source")).map(|id| id as u32),
                asset: reward.asset,
                display_item: reward.display_item,
                count: number(field(need, "count")).unwrap_or_default(),
                done,
                kill_name: None,
                money: kind == "money",
            });
        }
        rows
    }

    fn nqp_carried(&self, item: u32) -> u64 {
        use crate::items::moves::AreaKind;
        let Some(hud) = &self.hud else { return 0 };
        let options = cs_profile::engine::items_ui::Options::from_profile(&self.content.profile);
        let data = crate::front::item_runtime::data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let copy = &hud.item_core().copy;
        copy.areas(&data)
            .into_iter()
            .filter(|area| matches!(area.kind, AreaKind::Bag | AreaKind::Extra | AreaKind::Worn))
            .flat_map(|area| copy.slots.range((area.id, 0)..=(area.id, u16::MAX)))
            .filter(|(_, entry)| entry.item == item)
            .map(|(_, entry)| u64::from(entry.count))
            .sum()
    }

    fn nqp_progress_rows(&self, record: &QuestRecord) -> Vec<Requirement> {
        self.nqp_step(record.quest, record.step, record.variant)
            .map_or_else(Vec::new, |step| self.nqp_requirements(step, Some(record)))
    }

    fn nqp_progress_line(&self, row: &Requirement) -> String {
        self.nqp_text(
            if row.kill_name.is_some() {
                "quests.progress.kill"
            } else {
                "quests.progress.item"
            },
            &[
                ("name", Arg::Text(row.kill_name.as_deref().unwrap_or(&row.name))),
                ("done", Arg::UInt(row.done)),
                ("count", Arg::UInt(row.count)),
            ],
        )
    }

    pub(super) fn draw_dialogue_viewer(
        &mut self,
        selection: Option<&DialogQuest>,
        portrait: u32,
        body: &str,
        choices: &[String],
    ) {
        self.draw_nqp_viewer(selection.cloned(), body.to_owned(), portrait, Some(choices));
    }

    fn draw_journal_viewer(&mut self, id: u32) {
        let Some(quest) = self.nqp_quest(id) else { return };
        let record = self.nqp.quests.record(id);
        let step = record.map(|record| (record.step, record.variant)).or_else(|| {
            (0..16)
                .find(|variant| {
                    self.nqp_step(id, 1, *variant)
                        .is_some_and(|step| self.nqp_filters(step))
                })
                .map(|variant| (1, variant))
        });
        let Some((step, variant)) = step else { return };
        let Some(row) = self.nqp_step(id, step, variant) else {
            return;
        };
        let status = record.map(|record| record.status);
        let mut text = String::new();
        if let Some(record) = record.filter(|record| tracked_status(record.status)) {
            text = self.nqp_quest_text(quest, GiverValue::Description);
            let rows = self.nqp_progress_rows(record);
            let kills = rows.iter().filter(|row| row.kill_name.is_some());
            let needs = rows
                .iter()
                .filter(|row| row.kill_name.is_none() && row.done > 0)
                .take(4);
            for row in kills.chain(needs) {
                text.push_str("<br>");
                text.push_str(&self.nqp_progress_line(row));
            }
            text.push_str("<br>");
        }
        text.push_str(&self.nqp_row_text(
            row,
            match status {
                Some(QuestStatus::Active) => "text_active",
                Some(QuestStatus::Ready) => "text_ready",
                Some(QuestStatus::Done) => "text_done",
                _ => "text_offer",
            },
        ));
        let portrait = self.nqp_quest_portrait(quest, row);
        self.draw_nqp_viewer(
            Some(DialogQuest {
                quest: id,
                step,
                variant,
            }),
            text,
            portrait,
            None,
        );
    }

    fn draw_nqp_viewer(
        &mut self,
        selection: Option<DialogQuest>,
        body: String,
        portrait: u32,
        choices: Option<&[String]>,
    ) {
        let Some(window) = self.nqp_window(VIEWER) else {
            return;
        };
        let resolved = selection.as_ref().and_then(|selection| {
            Some((
                selection.quest,
                self.nqp_quest(selection.quest)?,
                self.nqp_step(selection.quest, selection.step, selection.variant)?,
            ))
        });
        let mut viewer = Viewer {
            window,
            quest: None,
            journal: choices.is_none(),
            dialogue: choices.is_some(),
            location: None,
            requirements: Vec::new(),
            need_groups: Vec::new(),
            reward_groups: Vec::new(),
            picks: BTreeSet::new(),
            pick: None,
            accept: false,
            abandon: false,
        };
        let (title, requirements, rewards) = if let Some((id, quest, step)) = resolved {
            let record = self.nqp.quests.record(id);
            viewer.quest = Some(id);
            viewer.location = number(step.get("location"))
                .map(|id| id as u32)
                .filter(|&id| self.nqp_location(id).is_some());
            viewer.accept = !viewer.dialogue
                && matches!(quest.get("start_anywhere"), Some(Value::Bool(true)))
                && self.nqp_may_start(quest, false);
            viewer.abandon = !viewer.dialogue
                && matches!(quest.get("abandon"), Some(Value::Bool(true)))
                && record.is_some_and(|record| tracked_status(record.status));
            let requirements = self.nqp_requirements(step, record);
            let rewards = list(step, "rewards")
                .iter()
                .map(|row| {
                    let kind = enumeration(field(row, "kind")).unwrap_or("item");
                    let item = number(field(row, "item")).unwrap_or_default() as u32;
                    let count = field(row, "count").and_then(|value| self.nqp_reward_amount(kind, value));
                    let pick = number(field(row, "pick")).unwrap_or_default() != 0;
                    let mut reward = self.nqp_reward(kind, item, count, pick);
                    (reward.tag, reward.shade) = self.nqp_reward_tags(kind, item, count, pick);
                    reward
                })
                .collect();
            (
                self.nqp_quest_text(quest, GiverValue::Title),
                requirements,
                rewards,
            )
        } else {
            (String::new(), Vec::new(), Vec::new())
        };
        self.nqp_set_text(VIEWER, "txt_title", title);
        self.nqp_set_text(VIEWER, "txt_note", body);
        self.nqp_markup(VIEWER, "txt_note", None);
        self.nqp_texture(VIEWER, "img_npc", self.nqp_portrait(portrait).0);
        self.nqp_hidden(VIEWER, "btn_npc", viewer.location.is_none());
        // NQP-044 (Q-1939): with `nqp.viewer.dialogue_close` a dialogue of one choice also shows
        // Close, which closes as `btn_hide` does.
        let dialogue_close = choices.is_some_and(|choices| choices.len() == 1)
            && self
                .content
                .profile
                .bool("nqp.viewer.dialogue_close")
                .unwrap_or(false);
        self.nqp_hidden(
            VIEWER,
            "group_bottom/btn_close",
            viewer.dialogue && !dialogue_close,
        );
        // NQP-044A (Q-2409): sections of their own for the requirements and the rewards, else the shared `group_N`.
        let sections = viewer_sections(&self.content.profile);
        let used = requirements.len().max(rewards.len()).min(4);
        if let Some(sections) = &sections {
            let groups = |section: &ViewerSection| -> Vec<String> {
                (0..section.capacity())
                    .map(|index| section.group(index).unwrap_or_default().to_owned())
                    .collect()
            };
            viewer.need_groups = groups(&sections.needs);
            viewer.reward_groups = groups(&sections.rewards);
        } else {
            viewer.need_groups = (0..4).map(|index| format!("group_{index}")).collect();
            viewer.reward_groups = viewer.need_groups.clone();
            // NQP-044 (Q-1939): `group_middle` (with its headings) shows when a group is used.
            self.nqp_hidden(VIEWER, "group_middle", used == 0);
        }
        self.nqp_hidden(VIEWER, "group_bottom/btn_accept", !viewer.accept);
        self.nqp_hidden(VIEWER, "group_bottom/btn_giveup", !viewer.abandon);
        for index in 0..2 {
            let role = format!("group_bottom/btn_menu_{index}");
            let label = choices.and_then(|choices| choices.get(index));
            self.nqp_hidden(VIEWER, &role, label.is_none());
            self.nqp_set_text(VIEWER, &role, label.cloned().unwrap_or_default());
        }
        let mut need_draws = Vec::new();
        let mut reward_draws = Vec::new();
        let mut overlays = Vec::new();
        let mut items = Vec::new();
        for index in 0..viewer.need_groups.len().max(viewer.reward_groups.len()) {
            let need_group = viewer.need_groups.get(index).cloned();
            let reward_group = viewer.reward_groups.get(index).cloned();
            // NQP-044A: entries past a section's last group are not shown.
            let need = need_group.as_ref().and(requirements.get(index));
            let reward = reward_group.as_ref().and(rewards.get(index));
            let location = need.and_then(|row| row.source).and_then(|id| {
                self.nqp_location(id)
                    .map(|row| (id, self.nqp_row_text(row, "name")))
            });
            viewer.requirements.push(location.as_ref().map(|(id, _)| *id));
            if reward.is_some_and(|reward| reward.pick) {
                viewer.picks.insert(index as u8);
            }
            if sections.is_none()
                && let Some(group) = &need_group
            {
                self.nqp_hidden(VIEWER, group, need.is_none() && reward.is_none());
            }
            let need_group = need_group.unwrap_or_default();
            let reward_group = reward_group.unwrap_or_default();
            let source_name = match need {
                Some(row) if row.money => row.count.to_string(),
                Some(row) if row.kill_name.is_some() => row.kill_name.clone().unwrap_or_default(),
                _ => location.map(|(_, name)| name).unwrap_or_default(),
            };
            if let Some(icon) = need.and_then(|row| {
                self.nqp_icon(
                    VIEWER,
                    &format!("{need_group}/area_needs_{index}"),
                    (row.asset.as_deref(), row.display_item, row.count),
                    &mut items,
                )
            }) {
                need_draws.push(icon);
                need_draws.extend(
                    self.nqp_control(VIEWER, &format!("{need_group}/txt_needs_count_{index}"))
                        .map(RuntimeDraw::Overlay),
                );
            }
            reward_draws.extend(reward.and_then(|row| {
                self.nqp_icon(
                    VIEWER,
                    &format!("{reward_group}/area_return_{index}"),
                    (row.asset.as_deref(), row.display_item, row.count.unwrap_or(1)),
                    &mut items,
                )
            }));
            for (group, role, visible, text) in [
                (
                    &need_group,
                    "txt_needs_count",
                    need.is_some(),
                    need.filter(|row| !row.money)
                        .map(|row| row.count.to_string())
                        .unwrap_or_default(),
                ),
                (
                    &need_group,
                    "txt_needs_first",
                    need.is_some(),
                    need.map(|row| row.name.clone()).unwrap_or_default(),
                ),
                (&need_group, "txt_needs_second", need.is_some(), source_name),
                (
                    &reward_group,
                    "txt_return_first",
                    reward.is_some(),
                    reward.map(|row| row.name.clone()).unwrap_or_default(),
                ),
                (
                    &reward_group,
                    "txt_return_second",
                    reward.is_some(),
                    reward
                        .and_then(|row| row.count)
                        .map(|count| count.to_string())
                        .unwrap_or_default(),
                ),
            ] {
                if group.is_empty() {
                    continue;
                }
                let role = format!("{group}/{role}_{index}");
                self.nqp_hidden(VIEWER, &role, !visible);
                self.nqp_set_text(VIEWER, &role, text);
            }
            if !need_group.is_empty() {
                self.nqp_hidden(VIEWER, &format!("{need_group}/btn_needs_{index}"), need.is_none());
            }
            let button = format!("{reward_group}/btn_return_{index}");
            if !reward_group.is_empty() {
                self.nqp_hidden(VIEWER, &button, reward.is_none());
            }
            if !reward_group.is_empty()
                && let Some(id) = self.nqp_control(VIEWER, &button)
                && let Some(node) = self
                    .ui
                    .windows
                    .window_mut(window)
                    .and_then(|window| window.tree.node_mut(id))
                && let NodeKind::Button { mode, .. } = &mut node.kind
            {
                *mode = if viewer.picks.contains(&(index as u8)) {
                    ButtonMode::Toggle
                } else {
                    ButtonMode::Push
                };
                node.set_checked(false);
            }
            for (kind, shown) in [
                ("tag", reward.is_some_and(|reward| reward.tag)),
                ("shade", reward.is_some_and(|reward| reward.shade)),
            ] {
                let role = format!("img_{kind}_{}", index + 1);
                self.nqp_hidden(VIEWER, &role, !shown);
                if shown {
                    // Redraw from the bound root so a group carries all its visible children.
                    overlays.extend(self.nqp_control(VIEWER, &role).map(RuntimeDraw::Overlay));
                }
            }
        }
        need_draws.extend(reward_draws);
        need_draws.extend(overlays);
        if let Some(window) = self.ui.windows.window_mut(window) {
            window.tree.set_runtime_draws(need_draws);
        }
        // A dialogue filling the viewer while the reward window is shown puts that window's top-left
        // at the viewer's top-right, taken before the viewer is re-centred (NQP-044; Q-1565).
        if viewer.dialogue
            && let Some(reward) = self
                .nqp
                .quests
                .reward
                .filter(|&id| self.ui.windows.window(id).is_some_and(|window| window.visible()))
            && let Some([_, top, right, _]) = self.ui.windows.window(window).map(|view| view.rect())
        {
            self.ui.windows.move_to(reward, [right, top]);
        }
        match &sections {
            Some(sections) => self.nqp_stack_viewer(sections, requirements.len(), rewards.len()),
            None => self.nqp_fit_rows(VIEWER, "group_bottom", used, Some("group_middle")),
        }
        if let Some(bottom) = self.nqp_control(VIEWER, "group_bottom")
            && let Some(view) = self.ui.windows.window(window)
            && let Some(bottom) = view.tree.node(bottom)
        {
            let [left, top, right, _] = view.rect();
            let end = bottom.rect[3].max(top);
            let [width, height] = self.ui.windows.viewport().map(|side| side as i32);
            self.ui.windows.set_region(window, [left, top, right, end]);
            self.ui
                .windows
                .move_to(window, [(width - (right - left)) / 2, (height - (end - top)) / 2]);
        }
        self.nqp.quests.viewer_items = items;
        self.nqp.quests.viewer = Some(viewer);
    }

    fn nqp_icon(
        &self,
        window: &str,
        role: &str,
        (asset, item, count): (Option<&str>, Option<u32>, u64),
        items: &mut Vec<(NodeId, ItemInst)>,
    ) -> Option<RuntimeDraw> {
        let asset = asset?.to_owned();
        let slot = self.nqp_control(window, role)?;
        if let Some(item) = item {
            items.push((
                slot,
                ItemInst {
                    item,
                    count: u32::try_from(count).unwrap_or(u32::MAX),
                    serial: 0,
                    durability: 0,
                    state: 0,
                    expires: None,
                    props: Vec::new(),
                },
            ));
        }
        // Quest icons sample the item icon area like every item window (IWN-004, UIS-065; Q-1565).
        let uv = cs_profile::engine::items_ui::Options::from_profile(&self.content.profile).icon_uv;
        Some(RuntimeDraw::Icon { asset, slot, uv })
    }

    pub(crate) fn quest_hover_item(
        &self,
        point: cs_ui::input::CursorPosition,
    ) -> Option<(WindowId, &ItemInst)> {
        let owner = crate::items::core::window_at(&self.ui.windows, point, |_| true)?;
        let items = match self.ui.windows.window(owner)?.name() {
            VIEWER => &self.nqp.quests.viewer_items,
            REWARD => &self.nqp.quests.reward_items,
            _ => return None,
        };
        let tree = &self.ui.windows.window(owner)?.tree;
        items.iter().rev().find_map(|(slot, item)| {
            (tree.is_visible(*slot) && tree.node(*slot)?.icon_hit_test(point)).then_some((owner, item))
        })
    }

    /// NQP-044A (Q-2409): a section's groups with an entry are shown and the rest hidden, its heading hidden when it
    /// has none; the shown parts are stacked from the top of `needs.heading`'s place without gaps (needs heading, its
    /// groups, rewards heading, its groups), each keeping its height and x, and `group_bottom` goes under the last,
    /// or to that place when none is shown.
    fn nqp_stack_viewer(&mut self, sections: &ViewerSections, needs: usize, rewards: usize) {
        let mut parts = Vec::new();
        for (section, count) in [(&sections.needs, needs), (&sections.rewards, rewards)] {
            let count = count.min(section.capacity());
            if !section.heading.is_empty()
                && let Some(heading) = self.nqp_control(VIEWER, &section.heading)
            {
                parts.push((heading, count > 0));
            }
            let per_group = usize::from(section.per_group.max(1));
            for (index, group) in section.groups.iter().enumerate() {
                if let Some(group) = self.nqp_control(VIEWER, group) {
                    parts.push((group, index * per_group < count));
                }
            }
        }
        let origin = (!sections.needs.heading.is_empty())
            .then(|| self.nqp_control(VIEWER, &sections.needs.heading))
            .flatten();
        let bottom = self.nqp_control(VIEWER, "group_bottom");
        let Some(window) = self
            .nqp_window(VIEWER)
            .and_then(|id| self.ui.windows.window_mut(id))
        else {
            return;
        };
        let tree = &mut window.tree;
        let mut top = origin
            .and_then(|id| tree.layout_rect(id))
            .map(|[_, top, _, _]| top);
        for (id, shown) in parts {
            tree.set_hidden(id, !shown);
            if let Some(at) = top.as_mut().filter(|_| shown)
                && let Some([left, part_top, _, part_bottom]) = tree.layout_rect(id)
            {
                move_layout(tree, id, [left, *at]);
                *at += part_bottom - part_top;
            }
        }
        if let (Some(bottom), Some(top)) = (bottom, top)
            && let Some([left, ..]) = tree.layout_rect(bottom)
        {
            move_layout(tree, bottom, [left, top]);
        }
    }

    fn nqp_fit_rows(&mut self, name: &str, tail: &str, count: usize, empty: Option<&str>) {
        let Some(end) = self.nqp_control(name, tail) else {
            return;
        };
        let row = if count == 0 {
            empty.and_then(|role| self.nqp_control(name, role))
        } else {
            self.nqp_control(name, &format!("group_{}", count - 1))
        };
        if let Some(row) = row
            && let Some(window) = self
                .nqp_window(name)
                .and_then(|id| self.ui.windows.window_mut(id))
            && let Some([_, _, _, bottom]) = window.tree.node(row).map(|node| node.rect)
        {
            let tree = &mut window.tree;
            if let Some(parent) = tree.node(end).and_then(|node| node.parent())
                && let Some([left, top, _, _]) = tree.node(parent).map(|node| node.rect)
                && let Some(x) = tree.node(end).map(|node| node.rect[0])
            {
                tree.move_subtree(end, parent, [x - left, bottom - top]);
            }
        }
    }

    fn draw_nqp_rewards(&mut self, rewards: &[Reward]) {
        let Some(window) = self.nqp_window(REWARD) else {
            return;
        };
        let mut draws = Vec::new();
        let mut items = Vec::new();
        for index in 0..4 {
            let reward = rewards.get(index);
            let group = format!("group_{index}");
            self.nqp_hidden(REWARD, &group, reward.is_none());
            draws.extend(reward.and_then(|row| {
                self.nqp_icon(
                    REWARD,
                    &format!("{group}/area_{index}"),
                    (row.asset.as_deref(), row.display_item, row.count.unwrap_or(1)),
                    &mut items,
                )
            }));
            self.nqp_set_text(
                REWARD,
                &format!("{group}/txt_first_{index}"),
                reward.map(|row| row.name.clone()).unwrap_or_default(),
            );
            self.nqp_set_text(
                REWARD,
                &format!("{group}/txt_second_{index}"),
                reward
                    .and_then(|row| row.count)
                    .filter(|&count| count > 0)
                    .map(|count| count.to_string())
                    .unwrap_or_default(),
            );
        }
        if let Some(window) = self.ui.windows.window_mut(window) {
            window.tree.set_runtime_draws(draws);
        }
        self.nqp.quests.reward_items = items;
        self.nqp_fit_rows(REWARD, "group_bottom", rewards.len().min(4), None);
        if rewards.is_empty() {
            self.nqp.quests.reward = None;
            self.ui.windows.hide_immediately(window);
        } else {
            self.nqp.quests.reward = Some(window);
            self.ui.windows.show(window, false);
            // Every reward list places the window by its rule as if newly shown, by its full layout
            // rectangle; opening it never moves it beside the viewer (NQP-046, NQP-044; Q-1565).
            self.ui.windows.place_as_shown(window);
            self.ui.windows.focus(window);
        }
    }

    fn show_nqp_progress(&mut self, id: u32, lines: Vec<String>, ready: bool) {
        let Some(window) = self.nqp_window(COMPLETE) else {
            return;
        };
        if lines.is_empty() {
            self.nqp.quests.complete = None;
            self.ui.windows.hide_immediately(window);
            return;
        }
        let title = self.nqp_quest_title(id);
        self.nqp_set_text(
            COMPLETE,
            "txt_title",
            self.nqp_text("quests.progress.title", &[("title", Arg::Text(&title))]),
        );
        for index in 0..10 {
            let group = format!("group_{index}");
            self.nqp_hidden(COMPLETE, &group, index >= lines.len());
            self.nqp_set_text(
                COMPLETE,
                &format!("{group}/txt_msg_{index}"),
                lines.get(index).cloned().unwrap_or_default(),
            );
            self.nqp_hidden(
                COMPLETE,
                &format!("{group}/img_msg_{index}"),
                !ready || index != 0,
            );
        }
        self.nqp_fit_rows(COMPLETE, "group_base", lines.len().min(10), Some("group_top"));
        let phases = [
            ("nqp.complete.fade_in", 0.8),
            ("nqp.complete.hold", 2.0),
            ("nqp.complete.fade_out", 0.8),
        ]
        .map(|(key, default)| self.content.profile.float(key).unwrap_or(default));
        self.nqp.quests.complete = Some((window, self.time.now, phases));
        self.ui.windows.show_passive(window);
        if let Some(w) = self.ui.windows.window(window) {
            let [left, _, right, _] = w.rect();
            let y = w
                .tree
                .scale()
                .pixels(self.content.profile.int("nqp.complete.y").unwrap_or(70) as i32);
            self.ui.windows.move_to(
                window,
                [(self.ui.windows.viewport()[0] as i32 - right + left) / 2, y],
            );
        }
    }

    fn open_nqp_map(&mut self, location: u32) {
        if self.nqp_location(location).is_none() {
            return;
        }
        let Some(window) = self.nqp_window(MAP) else {
            return;
        };
        let return_to = self
            .nqp
            .quests
            .map
            .as_ref()
            .and_then(|map| map.return_to)
            .or_else(|| {
                [VIEWER, JOURNAL].iter().find_map(|name| {
                    let id = self.nqp_window(name)?;
                    self.ui.windows.window(id)?.visible().then_some(id)
                })
            });
        if let Some(id) = return_to {
            self.ui.windows.hide_immediately(id);
        }
        self.nqp.quests.map = Some(Map {
            window,
            location,
            return_to,
        });
        self.ui.windows.show(window, false);
        self.ui.windows.focus(window);
        self.draw_nqp_map(true);
    }

    fn draw_nqp_map(&mut self, initial: bool) {
        let Some(map) = &self.nqp.quests.map else { return };
        let Some(location) = self.nqp_location(map.location) else {
            return;
        };
        let id = map.window;
        let portrait = number(location.get("portrait")).unwrap_or_default() as u32;
        let body = self.nqp_row_text(location, "description");
        let caption = self.nqp_row_text(location, "caption");
        let map = number(location.get("zone"))
            .and_then(|zone| self.content.tables.get("quest_maps")?.get(zone as u32));
        let picture = map.and_then(|row| asset(row, "image"));
        let area = map.and_then(|row| {
            let area = list(row, "area");
            let [Value::F32(l), Value::F32(t), Value::F32(r), Value::F32(b)] = area.as_slice() else {
                return None;
            };
            Some([*l, *t, *r, *b])
        });
        let nation = self
            .player
            .as_ref()
            .map_or(0, |player| player.character.summary.nation);
        let points = list(location, "points");
        let point = [nation, 0].iter().find_map(|&nation| {
            points
                .iter()
                .find(|row| number(field(row, "nation")) == Some(u64::from(nation)))
                .and_then(|row| Some([float(field(row, "x"))?, float(field(row, "z"))?]))
        });
        let show = matches!(location.get("show_point"), Some(Value::Bool(true))) && picture.is_some();
        if initial {
            self.nqp_set_text(MAP, "txt_talk", body);
            self.nqp_markup(MAP, "txt_talk", None);
            self.nqp_set_text(MAP, "txt_map_desc", caption);
            self.nqp_texture(MAP, "img_npc", self.nqp_portrait(portrait).0);
            self.nqp_texture(MAP, "img_map", picture);
        }
        let position = area
            .zip(point)
            .and_then(|(area, point)| {
                let image = self.nqp_control(MAP, "img_map")?;
                let rect = self.ui.windows.window(id)?.tree.node(image)?.rect;
                project(area, rect, point)
            })
            .filter(|_| show);
        self.nqp_hidden(MAP, "img_point", position.is_none());
        if let Some([x, y]) = position
            && let Some(pin) = self.nqp_control(MAP, "img_point")
            && let Some(window) = self.ui.windows.window_mut(id)
            && let Some([l, t, r, b]) = window.tree.node(pin).map(|node| node.rect)
        {
            let w = r - l;
            let h = b - t;
            cs_ui::controls::image::set_rect(
                &mut window.tree,
                pin,
                [x - w / 2, y - h / 2, x - w / 2 + w, y - h / 2 + h],
            );
        }
    }

    pub(super) fn nqp_completion_opacity(&self) -> Option<(WindowId, f32)> {
        let (id, started, [fade_in, hold, fade_out]) = self.nqp.quests.complete?;
        let age = self.time.now - started;
        let opacity = if age < fade_in {
            age / fade_in
        } else if age < fade_in + hold {
            1.0
        } else if fade_out > 0.0 {
            1.0 - (age - fade_in - hold) / fade_out
        } else {
            0.0
        };
        Some((id, opacity as f32))
    }

    pub(super) fn nqp_map_arrow(&self) -> Option<(NodeId, crate::m10::overlay::Arrow)> {
        let map = self.nqp.quests.map.as_ref()?;
        let player = self.player.as_ref()?;
        let location = self.nqp_location(map.location)?;
        let zone = number(location.get("zone"))? as u32;
        let row = self.content.tables.get("quest_maps")?.get(zone)?;
        if asset(row, "image").is_none() || !list(row, "zones").contains(&Value::UInt(u64::from(player.zone)))
        {
            return None;
        }
        let area = list(row, "area");
        let [Value::F32(l), Value::F32(t), Value::F32(r), Value::F32(b)] = area.as_slice() else {
            return None;
        };
        let tree = &self.ui.windows.window(map.window)?.tree;
        let root = tree.root()?;
        let image = tree.node(self.nqp_control(MAP, "img_map")?)?;
        let [x, _, z] = player.position;
        let centre = project([*l, *t, *r, *b], image.rect, [x, z])?.map(|coordinate| coordinate as f32);
        let colour = self
            .content
            .profile
            .int("nqp.map.arrow_colour")
            .unwrap_or(0xff00_ff00) as u32;
        Some((
            root,
            crate::m10::overlay::Arrow {
                centre,
                bounds: image.rect.map(|edge| edge as f32),
                heading: player.heading,
                colour,
            },
        ))
    }

    pub(super) fn advance_nqp_quests(&mut self) {
        if let Some((window, started, [fade_in, hold, fade_out])) = self.nqp.quests.complete
            && self.time.now - started >= fade_in + hold + fade_out
        {
            self.ui.windows.hide_immediately(window);
            self.nqp.quests.complete = None;
        }
        self.draw_nqp_map(false);
    }

    pub(super) fn close_all_nqp_quests(&mut self) {
        for name in [VIEWER, MAP, REWARD, COMPLETE, JOURNAL] {
            if let Some(window) = self.nqp_window(name) {
                self.ui.windows.hide_immediately(window);
            }
        }
        self.nqp.quests.viewer = None;
        self.nqp.quests.map = None;
        self.nqp.quests.reward = None;
        self.nqp.quests.complete = None;
        if self.nqp.quests.journal.is_some() {
            self.remember_nqp_tab("other");
        }
        self.nqp.quests.markers.clear();
    }

    pub(super) fn clear_dialogue_viewer(&mut self) {
        if self
            .nqp
            .quests
            .viewer
            .as_ref()
            .is_some_and(|viewer| viewer.dialogue)
        {
            self.nqp.quests.viewer = None;
        }
    }

    fn open_journal_viewer(&mut self, id: u32) {
        self.close_nqp_dialogue(true);
        self.draw_journal_viewer(id);
        if let Some(viewer) = &self.nqp.quests.viewer {
            if let Some(journal) = self.nqp.quests.journal {
                self.ui.windows.hide_immediately(journal);
            }
            self.ui.windows.show(viewer.window, false);
            self.ui.windows.focus(viewer.window);
        }
    }

    fn request_nqp_quest(&mut self, quest: u32, action: QuestAction) {
        let seq = self.nqp.quests.seq.wrapping_add(1);
        if self.nqp_send(ClientMessage::QuestRequest {
            seq,
            action,
            quest,
            npc: None,
            pick: None,
        }) {
            self.nqp.quests.seq = seq;
        }
    }

    pub(super) fn nqp_quest_input(&mut self, frame: &UiFrame, escape: Option<WindowId>) {
        if let Some(map) = &self.nqp.quests.map
            && (escape == Some(map.window)
                || self.nqp_clicked(frame, MAP, "btn_back")
                || self.nqp_clicked(frame, MAP, "btn_close"))
        {
            self.ui.windows.hide_immediately(map.window);
            if let Some(id) = map.return_to {
                self.ui.windows.show(id, true);
                self.ui.windows.focus(id);
            }
            self.nqp.quests.map = None;
            return;
        }
        if let Some(reward) = self.nqp.quests.reward
            && (escape == Some(reward) || self.nqp_clicked(frame, REWARD, "btn_close"))
        {
            self.ui.windows.hide_immediately(reward);
            self.nqp.quests.reward = None;
        }
        if let Some(viewer) = &self.nqp.quests.viewer {
            if !viewer.dialogue
                && (escape == Some(viewer.window)
                    || self.nqp_clicked(frame, VIEWER, "btn_hide")
                    || self.nqp_clicked(frame, VIEWER, "group_bottom/btn_close"))
            {
                self.ui.windows.hide_immediately(viewer.window);
                if viewer.journal
                    && let Some(journal) = self.nqp.quests.journal
                {
                    self.ui.windows.show(journal, true);
                    self.ui.windows.focus(journal);
                }
                self.nqp.quests.viewer = None;
                return;
            }
            if viewer.accept
                && self.nqp_clicked(frame, VIEWER, "group_bottom/btn_accept")
                && let Some(id) = viewer.quest
            {
                self.request_nqp_quest(id, QuestAction::Start);
                return;
            }
            if viewer.abandon
                && self.nqp_clicked(frame, VIEWER, "group_bottom/btn_giveup")
                && let Some(id) = viewer.quest
            {
                self.request_nqp_quest(id, QuestAction::Abandon);
                return;
            }
            if let Some(id) = viewer
                .location
                .filter(|_| self.nqp_clicked(frame, VIEWER, "btn_npc"))
                .or_else(|| {
                    viewer
                        .requirements
                        .iter()
                        .enumerate()
                        .find_map(|(index, location)| {
                            let group = viewer.need_groups.get(index)?;
                            location.filter(|_| {
                                self.nqp_clicked(frame, VIEWER, &format!("{group}/btn_needs_{index}"))
                            })
                        })
                })
            {
                self.open_nqp_map(id);
                return;
            }
            let reward_button = |viewer: &Viewer, index: u8| {
                let group = viewer.reward_groups.get(usize::from(index))?;
                Some(format!("{group}/btn_return_{index}"))
            };
            let picked = viewer.picks.iter().copied().find(|&index| {
                reward_button(viewer, index).is_some_and(|button| self.nqp_clicked(frame, VIEWER, &button))
            });
            if let Some(index) = picked
                && let Some(viewer) = &mut self.nqp.quests.viewer
            {
                viewer.pick = (viewer.pick != Some(index)).then_some(index);
                let selected = viewer.pick;
                let window = viewer.window;
                let buttons: Vec<_> = (0..viewer.reward_groups.len())
                    .filter_map(|index| {
                        let index = u8::try_from(index).ok()?;
                        Some((index, reward_button(&*viewer, index)?))
                    })
                    .collect();
                for (index, button) in buttons {
                    let button = self.nqp_control(VIEWER, &button);
                    if let Some(node) =
                        button.and_then(|button| self.ui.windows.window_mut(window)?.tree.node_mut(button))
                    {
                        node.set_checked(selected == Some(index));
                    }
                }
            }
        }
        self.nqp_journal_input(frame, escape);
        self.nqp_tracker_input(frame);
    }

    /// The `line` of `class` in the `classes` table, a creation table wherever the content holds it; the party
    /// board's class groups read it too (NQS-080).
    pub(super) fn nqp_class_line(&self, class: u16) -> Option<u64> {
        self.content
            .table("classes")
            .and_then(|table| table.get(u32::from(class)))
            .and_then(|row| number(row.get("line")))
    }

    fn nqp_filters(&self, quest: RowRef<'_>) -> bool {
        let Some(player) = &self.player else { return false };
        let player = &player.character.summary;
        matches_quest_filter(
            quest.get("classes"),
            u64::from(player.class),
            self.nqp_class_line(player.class),
        ) && matches_quest_filter(quest.get("races"), u64::from(player.race), None)
            && matches_quest_filter(quest.get("nations"), u64::from(player.nation), None)
    }

    fn nqp_givers(&self, quest: RowRef<'_>) -> impl Iterator<Item = u64> {
        let player = self.player.as_ref().map(|player| &player.character.summary);
        let class_line = player.and_then(|player| self.nqp_class_line(player.class));
        list(quest, "giver").into_iter().filter_map(move |giver| {
            // The legacy schema stores unfiltered template references.
            if let Value::UInt(template) = giver {
                return Some(template);
            }
            let player = player?;
            if !giver_fits(
                &giver,
                u64::from(player.class),
                class_line,
                u64::from(player.nation),
            ) {
                return None;
            }
            number(field(&giver, "template"))
        })
    }

    /// NQP-048 (Q-2617, Q-2618): the first `giver` entry of `quest` that fits the player, by NQS-040's filters (its
    /// `nations`, and its `classes` naming the player's class or its `line` from [`Self::nqp_class_line`]), the
    /// entries taken by `list_order` (an entry without one has the quest's own), ties in their order. `None` without
    /// a player or a fitting entry. A bare template, the legacy schema's entry, fits anyone and gives no values.
    fn nqp_fitting_giver<'a>(&self, quest: RowRef<'a>) -> Option<Value<'a>> {
        let player = &self.player.as_ref()?.character.summary;
        let class_line = self.nqp_class_line(player.class);
        let own = number(quest.get("list_order")).unwrap_or_default();
        list(quest, "giver")
            .into_iter()
            .filter(|giver| {
                giver_fits(
                    giver,
                    u64::from(player.class),
                    class_line,
                    u64::from(player.nation),
                )
            })
            .min_by_key(|giver| number(field(giver, "list_order")).unwrap_or(own))
    }

    /// NQP-048 (Q-2617, Q-2618, Q-2620): `which` value of `quest` the player sees: that of the giver entry that fits
    /// them ([`Self::nqp_fitting_giver`]) where it gives one, else the quest's own. The guide, its order and map
    /// button, the journal, the viewer, its portrait, the tracker and the notices read them here, so for one quest
    /// each nation and class is shown its own text and portrait and sent to its own NPC.
    pub(super) fn nqp_quest_value<'a>(&self, quest: RowRef<'a>, which: GiverValue) -> Option<Value<'a>> {
        let name = which.column();
        let given = |value: &Value<'_>| !matches!(value, Value::Null);
        self.nqp_fitting_giver(quest)
            .and_then(|giver| field(&giver, name))
            .filter(given)
            .or_else(|| quest.get(name))
            .filter(given)
    }

    /// The journal viewer's portrait (specs/2E, NQS-042): the step's, else (0) the quest's as
    /// [`Self::nqp_quest_value`] gives it, the fitting giver entry's where it gives one (Q-2620).
    fn nqp_quest_portrait(&self, quest: RowRef<'_>, step: RowRef<'_>) -> u32 {
        number(step.get("portrait"))
            .filter(|&id| id != 0)
            .or_else(|| number(self.nqp_quest_value(quest, GiverValue::Portrait)))
            .and_then(|id| u32::try_from(id).ok())
            .unwrap_or_default()
    }

    /// The text of [`Self::nqp_quest_value`], personalised; empty without one.
    pub(super) fn nqp_quest_text(&self, quest: RowRef<'_>, which: GiverValue) -> String {
        match self.nqp_quest_value(quest, which) {
            Some(Value::Text(text)) => self.nqp_personal(text, &[]),
            _ => String::new(),
        }
    }

    /// The `quest_locations` row of [`Self::nqp_quest_value`]'s `location`.
    pub(super) fn nqp_quest_location(&self, quest: RowRef<'_>) -> Option<u32> {
        number(self.nqp_quest_value(quest, GiverValue::Location)).and_then(|id| u32::try_from(id).ok())
    }

    pub(super) fn nqp_quest_notices(&self) -> BTreeMap<String, Notice> {
        let style = nqp_notice_style(&self.content.profile);
        let order = self.content.profile.int("nqp.notice.order").unwrap_or_default() as u16;
        self.nqp
            .quests
            .records
            .current
            .values()
            .filter_map(|record| {
                if record.status == QuestStatus::Done || self.nqp.quests.replay_held.contains(&record.quest) {
                    return None;
                }
                let quest = self.nqp_quest(record.quest)?;
                matches!(quest.get("notice"), Some(Value::Bool(true))).then(|| {
                    (
                        format!("quest.{}", record.quest),
                        Notice {
                            style,
                            order,
                            label: self.nqp_quest_text(quest, GiverValue::Title),
                            body: self.nqp_quest_text(quest, GiverValue::Summary),
                        },
                    )
                })
            })
            .collect()
    }

    /// REF-020A (Q-2234): the capture replay's held quests (`quests_held`), whose NQP-050 strip item the replay leaves
    /// out, as the recorded frames show none; their records and everything else about them are unchanged.
    #[cfg(any(test, feature = "dev"))]
    pub(crate) fn set_replay_held_quests(&mut self, quests: impl IntoIterator<Item = u32>) {
        self.nqp.quests.replay_held = quests.into_iter().collect();
    }

    pub(super) fn refresh_nqp_markers(&mut self) {
        let mut by_template = BTreeMap::new();
        let level = self
            .player
            .as_ref()
            .map_or(0, |player| player.character.summary.level);
        let low = u64::from(level)
            .saturating_sub(self.content.profile.int("nqp.markers.below").unwrap_or(5) as u64);
        let hidden_level = self
            .content
            .profile
            .int("nqp.markers.hide_zero_experience_at")
            .unwrap_or(0);
        let hide_zero_experience = hidden_level != 0 && hidden_level == i64::from(level);
        for quest in self
            .content
            .tables
            .get("quests")
            .into_iter()
            .flat_map(|table| table.rows())
        {
            let id = number(quest.get("id")).unwrap_or_default() as u32;
            let record = self.nqp.quests.record(id);
            let hand_in = record
                .and_then(|record| self.nqp_step(id, record.step, record.variant))
                .and_then(|row| number(row.get("npc")));
            let (priority, event) = match record.map(|record| record.status) {
                Some(QuestStatus::Ready) => (3, "quest_ready"),
                Some(QuestStatus::Active) => (1, "quest_active"),
                _ if number(quest.get("level_min")).unwrap_or(1) >= low
                    && (!hide_zero_experience || number(quest.get("experience_min")).unwrap_or(0) > 0)
                    && self.nqp_may_start(quest, false) =>
                {
                    (2, "quest_available")
                }
                _ => continue,
            };
            let givers = (priority == 2)
                .then(|| self.nqp_givers(quest))
                .into_iter()
                .flatten();
            for template in givers.chain(hand_in) {
                let entry = by_template.entry(template as u32).or_insert((0, ""));
                if priority > entry.0 {
                    *entry = (priority, event);
                }
            }
        }
        self.nqp.quests.markers = self
            .world_entities()
            .into_iter()
            .flat_map(|store| store.remote())
            .filter(|entity| entity.kind == cs_world::entities::Kind::Npc)
            .filter_map(|entity| {
                let (_, event) = by_template.get(&entity.template)?;
                Some((entity.id, (entity.generation, *event)))
            })
            .collect();
    }

    fn nqp_can_repeat(&self, quest: RowRef<'_>, record: &QuestRecord) -> bool {
        let max = number(quest.get("max_completions")).unwrap_or_default();
        if max > 0 && u64::from(record.completions) >= max {
            return false;
        }
        let repeat = enumeration(quest.get("repeat"));
        if repeat == Some("unlimited") {
            return true;
        }
        let Some(completed) = record.completed_at else {
            return false;
        };
        let now = self
            .nqp
            .clock
            .map(|clock| clock.utc_at(self.time.now))
            .or_else(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .map(|time| time.as_secs())
            });
        let hour = self.content.profile.int("quests.reset_hour").unwrap_or_default() as u64 * 3600;
        let next = match repeat {
            Some("cooldown") => completed.saturating_add(number(quest.get("cooldown")).unwrap_or_default()),
            Some("daily") => {
                let reset = (completed / 86_400 * 86_400).saturating_add(hour);
                if reset > completed {
                    reset
                } else {
                    reset.saturating_add(86_400)
                }
            }
            Some("weekly") => {
                let day = completed / 86_400;
                let weekday = (day + 4) % 7;
                let reset_day = self.content.profile.int("quests.reset_weekday").unwrap_or(1) as u64;
                let advance = (reset_day + 7 - weekday) % 7;
                let reset = (day + advance).saturating_mul(86_400).saturating_add(hour);
                if reset > completed {
                    reset
                } else {
                    reset.saturating_add(7 * 86_400)
                }
            }
            _ => return false,
        };
        now.is_some_and(|now| now >= next)
    }

    fn nqp_may_start(&self, quest: RowRef<'_>, guide: bool) -> bool {
        let Some(player) = &self.player else { return false };
        let id = number(quest.get("id")).unwrap_or_default() as u32;
        let record = self.nqp.quests.record(id);
        let allowed = record.is_none_or(|record| match record.status {
            QuestStatus::Available => true,
            QuestStatus::Done => self.nqp_can_repeat(quest, record),
            _ => false,
        });
        let level = u64::from(player.character.summary.level);
        let min = number(quest.get("level_min")).unwrap_or(1);
        let max = number(quest.get("level_max")).unwrap_or_default();
        allowed
            && self.nqp_filters(quest)
            && (guide
                || level >= min
                    && (max == 0 || level <= max)
                    && (level != min
                        || player.character.experience
                            >= number(quest.get("experience_min")).unwrap_or_default()))
            && list(quest, "requires")
                .into_iter()
                .filter_map(|value| number(Some(value)))
                .all(|id| {
                    self.nqp
                        .quests
                        .record(id as u32)
                        .is_some_and(|record| record.status == QuestStatus::Done)
                })
            && (0..16).any(|variant| {
                self.nqp_step(id, 1, variant)
                    .is_some_and(|row| self.nqp_filters(row))
            })
    }
}

/// A value a quest's fitting giver entry gives in place of the quest's own (NQS-040, NQP-048, Q-2617, Q-2618,
/// Q-2620).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GiverValue {
    /// The guide's order.
    GuideOrder,
    Title,
    Summary,
    Description,
    /// The `quest_locations` row "See Map" opens.
    Location,
    /// The quest portrait, under a step's own (NQS-042).
    Portrait,
}

impl GiverValue {
    fn column(self) -> &'static str {
        match self {
            Self::GuideOrder => "guide_order",
            Self::Title => "title",
            Self::Summary => "summary",
            Self::Description => "description",
            Self::Location => "location",
            Self::Portrait => "portrait",
        }
    }
}

/// Whether a `giver` entry counts for a character of `class`, whose class line is `class_line`, and `nation`
/// (NQS-040): its `classes` name the class or its line and its `nations` the nation, `[]` being anyone. A bare
/// template, the legacy schema's entry, has no filters.
fn giver_fits(giver: &Value<'_>, class: u64, class_line: Option<u64>, nation: u64) -> bool {
    matches_quest_filter(field(giver, "classes"), class, class_line)
        && matches_quest_filter(field(giver, "nations"), nation, None)
}

fn matches_quest_filter(values: Option<Value<'_>>, id: u64, class_line: Option<u64>) -> bool {
    match values {
        Some(Value::List(values)) => {
            values.is_empty()
                || values
                    .into_iter()
                    .filter_map(|value| number(Some(value)))
                    .any(|value| value == id || Some(value) == class_line)
        }
        _ => true,
    }
}

/// NQP-050 (Q-1775): the quest strip's style. An explicit `nqp.notice.style` wins; without one it is the index of
/// `"quest"` in `wkc.strip.styles`, or 0 when that list has no `"quest"` entry.
fn nqp_notice_style(profile: &cs_profile::Profile) -> u8 {
    const KEY: &str = "nqp.notice.style";
    if !matches!(profile.origin(KEY), None | Some(cs_profile::Origin::Default)) {
        return profile.int(KEY).unwrap_or_default() as u8;
    }
    profile
        .list("wkc.strip.styles")
        .unwrap_or_default()
        .iter()
        .position(|style| crate::m10::profile_str(style) == Some("quest"))
        .and_then(|index| u8::try_from(index).ok())
        .unwrap_or_default()
}

fn tracked_status(status: QuestStatus) -> bool {
    matches!(status, QuestStatus::Active | QuestStatus::Ready)
}

fn layout(id: &str, kind: NodeKind, rect: Rect) -> LayoutNode {
    LayoutNode {
        kind,
        id: id.to_owned(),
        rect,
        drag: None,
        role: 0,
        tooltip: None,
        sounds: Default::default(),
        resident: Default::default(),
        hidden: false,
        children: Vec::new(),
    }
}

fn number(value: Option<Value<'_>>) -> Option<u64> {
    match value? {
        Value::UInt(value) => Some(value),
        Value::Int(value) => u64::try_from(value).ok(),
        _ => None,
    }
}

fn float(value: Option<Value<'_>>) -> Option<f32> {
    if let Value::F32(value) = value? {
        Some(value)
    } else {
        None
    }
}

fn enumeration(value: Option<Value<'_>>) -> Option<&str> {
    if let Value::Enum { name, .. } = value? {
        Some(name)
    } else {
        None
    }
}

fn list<'a>(row: RowRef<'a>, name: &str) -> Vec<Value<'a>> {
    if let Some(Value::List(values)) = row.get(name) {
        values
    } else {
        Vec::new()
    }
}

fn field<'a>(value: &Value<'a>, key: &str) -> Option<Value<'a>> {
    value
        .record_fields()?
        .find_map(|(name, value)| (name == key).then(|| value.clone()))
}

fn asset(row: RowRef<'_>, name: &str) -> Option<String> {
    if let Some(Value::Asset(value)) = row.get(name) {
        Some(value.to_owned())
    } else {
        None
    }
}

fn project([min_x, min_z, max_x, max_z]: [f32; 4], [l, t, r, b]: Rect, [x, z]: [f32; 2]) -> Option<[i32; 2]> {
    if max_x <= min_x || max_z <= min_z || r <= l || b <= t {
        return None;
    }
    let u = (x - min_x) / (max_x - min_x);
    let v = (z - min_z) / (max_z - min_z);
    ((0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v)).then(|| {
        [
            l + ((r - l) as f32 * u).round() as i32,
            t + ((b - t) as f32 * v).round() as i32,
        ]
    })
}

fn quest_code(code: QuestCode) -> &'static str {
    match code {
        QuestCode::Ok => "ok",
        QuestCode::NotAllowed => "not_allowed",
        QuestCode::WrongState => "wrong_state",
        QuestCode::Requirements => "requirements",
        QuestCode::Level => "level",
        QuestCode::Class => "class",
        QuestCode::Nation => "nation",
        QuestCode::TooFar => "too_far",
        QuestCode::TooMany => "too_many",
        QuestCode::Cooldown => "cooldown",
        QuestCode::Choose => "choose",
        QuestCode::TooHeavy => "too_heavy",
        QuestCode::NoSpace => "no_space",
        QuestCode::MoneyLimit => "money_limit",
        QuestCode::Failed => "failed",
        QuestCode::Other => "other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(quest: u32, status: QuestStatus) -> QuestRecord {
        QuestRecord {
            quest,
            status,
            step: 1,
            variant: 0,
            counters: vec![],
            completions: 0,
            completed_at: None,
        }
    }

    #[test]
    fn t_nqp_05_only_complete_snapshots_replace_the_visible_records() {
        let mut records = Records::default();
        assert!(records.list(0, 1, &[record(1, QuestStatus::Active)]));
        assert!(!records.list(0, 2, &[record(2, QuestStatus::Active)]));
        assert!(records.current.contains_key(&1));
        assert!(records.list(1, 2, &[record(3, QuestStatus::Ready)]));
        assert!(!records.current.contains_key(&1));
        assert!(records.counter(2, 1, 4));
        assert!(!records.counter(2, 1, 4));
        assert_eq!(records.current.get(&2).unwrap().counters, [0, 4]);
        records.update(&record(2, QuestStatus::Done), true);
        assert!(!records.current.contains_key(&2));
    }

    #[test]
    fn t_nqp_05_fixed_map_projection_rejects_outside_marks() {
        assert_eq!(
            project([0.0, 0.0, 100.0, 400.0], [20, 30, 420, 230], [25.0, 300.0]),
            Some([120, 180])
        );
        assert_eq!(
            project([0.0, 0.0, 100.0, 400.0], [20, 30, 420, 230], [25.0, -1.0]),
            None
        );
    }

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    /// The item icon area of [`quest_fixture`]'s profile (`iwn.icon_uv`).
    const ICON_UV: [f32; 4] = [0.25, 0.0, 0.75, 0.5];

    /// A world runtime with a 100 × 100 `quest_viewer` and a 120 × 80 `centre_on_show` `quest_reward`
    /// (groups 15 px high, `group_bottom` at 70), one quest (needs item 1, rewards items 2 and 3) and
    /// [`ICON_UV`].
    fn quest_fixture() -> TestResult<FrontRuntime> {
        quest_fixture_with("")
    }

    /// [`quest_fixture`] with `viewer` appended to the profile's `[nqp.viewer]` table. The viewer has
    /// `group_middle` (bottom at 90, so `group_bottom` keeps its place when no group is used) and
    /// `group_bottom`'s `btn_menu_0`, `btn_menu_1` and `btn_close`.
    fn quest_fixture_with(viewer: &str) -> TestResult<FrontRuntime> {
        quest_fixture_items(viewer, None, QUEST_ROWS)
    }

    /// The table rows of [`quest_fixture`]: items 1 to 3 and quest 1, whose step needs item 1 and rewards items
    /// 2 and 3.
    const QUEST_ROWS: &[(&str, &str)] = &[
        (
            "items",
            "[[row]]\nid=1\nname='fixture.need'\nicon='ui/need.ktx2'\n\
             [[row]]\nid=2\nname='fixture.reward'\nicon='ui/reward.ktx2'\n\
             [[row]]\nid=3\nname='fixture.bonus'\nicon='ui/bonus.ktx2'",
        ),
        ("quests", "[[row]]\nid=1\ntitle='fixture.training'"),
        (
            "quest_steps",
            "[[row]]\nquest=1\nstep=1\nvariant=0\nneeds=[{kind='item',item=1,count=3}]\n\
             rewards=[{kind='item',item=2,count=1},{kind='item',item=3,count=1}]",
        ),
    ];

    /// The viewer layout of [`quest_fixture`].
    const VIEWER_LAYOUT: &[u8] = br#"
format=1
design_size=[100,100]
[root]
kind='window'
rect=[0,0,100,100]
[[root.children]]
id='overlays'
kind='window'
rect=[0,0,30,30]
[[root.children.children]]
id='tag'
kind='window'
rect=[0,0,30,30]
[[root.children.children.children]]
kind='image'
texture='ui/tag.ktx2'
rect=[0,0,30,30]
[[root.children.children.children]]
kind='window'
rect=[0,0,30,30]
[[root.children.children.children.children]]
kind='image'
texture='ui/tag-detail.ktx2'
rect=[0,0,30,30]
[[root.children.children.children]]
kind='image'
texture='ui/hidden.ktx2'
rect=[0,0,30,30]
hidden=true
[[root.children.children]]
id='shade'
kind='window'
rect=[0,0,30,30]
[[root.children.children.children]]
kind='image'
texture='ui/shade.ktx2'
rect=[0,0,30,30]
[[root.children]]
id='group_0'
kind='window'
rect=[0,0,30,30]
[[root.children.children]]
id='area_needs_0'
kind='area'
area_kind='fixture'
rect=[0,0,30,30]
[[root.children.children]]
id='txt_needs_count_0'
kind='text'
font={role='ui',size=12}
colour=0xff112233
rect=[0,0,30,30]
[[root.children.children]]
id='area_return_0'
kind='area'
area_kind='fixture'
rect=[0,0,30,30]
[[root.children]]
id='group_1'
kind='window'
rect=[0,0,30,30]
[[root.children.children]]
id='area_return_1'
kind='area'
area_kind='fixture'
rect=[0,0,30,30]
[[root.children]]
id='group_middle'
kind='window'
rect=[0,80,100,90]
[[root.children]]
id='group_bottom'
kind='window'
rect=[0,90,100,100]
[[root.children.children]]
id='btn_menu_0'
kind='button'
rect=[0,90,30,100]
[[root.children.children]]
id='btn_menu_1'
kind='button'
rect=[30,90,60,100]
[[root.children.children]]
id='btn_close'
kind='button'
rect=[60,90,90,100]
[[root.children]]
kind='image'
texture='ui/frame.ktx2'
rect=[0,0,30,30]
"#;

    /// [`quest_fixture_with`] with `items` as `profile/items.toml` and the tables `rows`, compiled in order.
    fn quest_fixture_items(
        viewer: &str,
        items: Option<&str>,
        rows: &[(&str, &str)],
    ) -> TestResult<FrontRuntime> {
        quest_fixture_layout(VIEWER_LAYOUT, viewer, items, rows)
    }

    /// [`quest_fixture_items`] with `viewer_layout` as the viewer's layout.
    fn quest_fixture_layout(
        viewer_layout: &[u8],
        viewer: &str,
        items: Option<&str>,
        rows: &[(&str, &str)],
    ) -> TestResult<FrontRuntime> {
        use crate::front::{FrontOptions, Screen, roles::FrontContent, stub::StubConfig};
        use cs_formats::{
            font::roles,
            layout::{self, registry},
            table::{KeyRef, Lookup, Table, source},
        };
        use cs_profile::{
            MemorySource, Profile,
            engine::{self, items::ItemProfile},
        };

        const LAYOUT_ASSET: &str = "ui/viewer.cslayout";
        const REWARD_ASSET: &str = "ui/reward.cslayout";
        let layout = layout::read(viewer_layout)?;
        let layout = layout::write(&layout)?;
        let mut reward =
            String::from("format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,120,80]\n");
        for index in 0..4 {
            let [top, bottom] = [index * 15, index * 15 + 15];
            reward.push_str(&format!(
                "[[root.children]]\nid='group_{index}'\nkind='window'\nrect=[0,{top},120,{bottom}]\n\
                 [[root.children.children]]\nid='area_{index}'\nkind='area'\narea_kind='fixture'\n\
                 rect=[0,{top},15,{bottom}]\n"
            ));
        }
        reward.push_str("[[root.children]]\nid='group_bottom'\nkind='window'\nrect=[0,70,120,80]\n");
        let reward = layout::write(&layout::read(reward.as_bytes())?)?;
        let tables = engine::engine_tables()?;
        let parts = if items.is_some() {
            "'quests_party_ui','items'"
        } else {
            "'quests_party_ui'"
        };
        let mut source = MemorySource::new();
        if let Some(items) = items {
            source.insert("profile/items.toml", items);
        }
        let profile = Profile::load(
            &source
                .with(
                    cs_profile::MANIFEST_ID,
                    format!(
                        "name='viewer-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=[{parts}]"
                    ),
                )
                .with(
                    registry::ASSET_ID,
                    "[quest_viewer]\nlayout='ui/viewer.cslayout'\n\
                     [quest_reward]\nlayout='ui/reward.cslayout'\nplace='centre_on_show'",
                )
                .with(LAYOUT_ASSET, layout.as_bytes())
                .with(REWARD_ASSET, reward.as_bytes())
                .with("profile/ui/items.toml", "[iwn]\nicon_uv=[0.25,0,0.75,0.5]")
                .with(
                    "strings/en/items.toml",
                    "'items.cannot_equip'='-'\n'items.destroy_confirm'='-'\n'items.count.quantity'='-'",
                )
                .with(
                    "profile/ui/quests_party.toml",
                    format!(
                        r#"
[nqp.windows.quest_viewer.ids]
img_tag_1='overlays/tag'
img_shade_1='overlays/shade'
[nqp.viewer]
tags=[{{when='id = 2',tag=true,shade=true}}]
{viewer}
"#
                    ),
                ),
            &engine::profile_schema()?,
            &tables,
        )?;
        let mut content = FrontContent::empty(profile.clone())?;
        content.item_profile = Some(ItemProfile::from_profile(profile.clone(), &tables)?);
        content
            .layouts
            .insert(LAYOUT_ASSET.into(), layout::read(layout.as_bytes())?);
        content
            .layouts
            .insert(REWARD_ASSET.into(), layout::read(reward.as_bytes())?);
        content.font_roles = roles::read(b"[roles.ui]\nregular='fonts/fixture.ttf'")?;
        content.fonts.hold(
            cs_engine::sets::FrontSet::Session,
            "fonts/fixture.ttf".parse()?,
            (&include_bytes!("../../../../cs-testdata/fixtures/captures/regular.ttf")[..]).into(),
        );
        for &(name, rows) in rows {
            let schema = tables.get(name).ok_or("missing quest table schema")?;
            let compiled = source::compile_with_schema(
                schema,
                &format!("tables/{name}.toml"),
                rows.as_bytes(),
                &|table: &str, key: KeyRef<'_>| {
                    if content
                        .tables
                        .get(table)
                        .is_some_and(|table| table.get(key).is_some())
                    {
                        Lookup::Found
                    } else {
                        Lookup::Missing
                    }
                },
                &Default::default(),
            )
            .map_err(|errors| format!("{name}: {errors:?}"))?;
            content
                .tables
                .insert(name.into(), Table::from_bytes_expecting(&compiled.bytes, schema)?);
        }
        let mut front = FrontRuntime::new(
            FrontOptions::default(),
            profile,
            Ok(content),
            Box::new(StubConfig::default().into_port(3, "|")?),
        )?;
        front.screen = Screen::World;
        Ok(front)
    }

    #[test]
    fn quest_viewer_draws_group_overlays_above_reward_icons() -> TestResult {
        use cs_ui::draw::{UiDrawList, UiTexture};

        let mut front = quest_fixture()?;
        let window = front.ui.windows.create(VIEWER, 1).ok_or("missing quest viewer")?;
        front.ui.windows.show(window, false);
        let selection = DialogQuest {
            quest: 1,
            step: 1,
            variant: 0,
        };
        for selection in [Some(&selection), None] {
            front.draw_dialogue_viewer(selection, 0, "", &[]);
            let tree = &front
                .ui
                .windows
                .window(window)
                .ok_or("missing quest viewer")?
                .tree;
            for group in ["tag", "shade"] {
                let root = tree.find(["overlays", group]).ok_or("missing overlay group")?;
                let &image = tree
                    .node(root)
                    .and_then(|node| node.children().first())
                    .ok_or("missing overlay child")?;
                assert!(
                    tree.node(image)
                        .ok_or("missing overlay image")?
                        .control_id
                        .is_empty()
                );
                assert_eq!(tree.is_visible(root), selection.is_some());
                assert_eq!(tree.is_visible(image), selection.is_some());
            }
            let mut list = UiDrawList::default();
            front.draw_ui(&mut list);
            let layers: Vec<_> = list
                .quads
                .iter()
                .filter_map(|quad| match &quad.texture {
                    UiTexture::GlyphAtlas(_) if quad.colour == 0xff112233 => Some("count"),
                    texture => texture.asset_id(),
                })
                .collect();
            let expected = if selection.is_some() {
                [
                    "ui/tag.ktx2",
                    "ui/tag-detail.ktx2",
                    "ui/shade.ktx2",
                    "count",
                    "ui/frame.ktx2",
                    "ui/need.ktx2",
                    "count",
                    "ui/reward.ktx2",
                    "ui/bonus.ktx2",
                    "ui/tag.ktx2",
                    "ui/tag-detail.ktx2",
                    "ui/shade.ktx2",
                ]
                .as_slice()
            } else {
                ["ui/frame.ktx2"].as_slice()
            };
            assert_eq!(layers, expected);
        }
        Ok(())
    }

    /// The viewer and reward windows of [`quest_fixture`], the viewer shown at `viewer_at`.
    fn quest_windows(front: &mut FrontRuntime, viewer_at: [i32; 2]) -> TestResult<(WindowId, WindowId)> {
        let viewer = front.ui.windows.create(VIEWER, 1).ok_or("missing quest viewer")?;
        let reward = front.ui.windows.create(REWARD, 1).ok_or("missing quest reward")?;
        front.ui.windows.show(viewer, false);
        front.ui.windows.move_to(viewer, viewer_at);
        Ok((viewer, reward))
    }

    fn origin(front: &FrontRuntime, id: WindowId) -> TestResult<[i32; 2]> {
        let [x, y, _, _] = front.ui.windows.window(id).ok_or("missing window")?.rect();
        Ok([x, y])
    }

    /// The `centre_on_show` origin of the 120 × 80 reward layout in the fixture's viewport.
    fn reward_centre(front: &FrontRuntime) -> [i32; 2] {
        let [width, height] = front.ui.windows.viewport().map(|side| side as i32);
        [(width - 120) / 2, (height - 80) / 2]
    }

    fn item_rewards(front: &FrontRuntime, items: &[u32]) -> Vec<Reward> {
        items
            .iter()
            .map(|&item| front.nqp_reward("item", item, Some(1), false))
            .collect()
    }

    #[test] // NQP-046, LAY-041 (Q-1565): every reward list centres the window by its full layout.
    fn nqp_046_reward_window_is_centred_on_every_reward_list() -> TestResult {
        let mut front = quest_fixture()?;
        let (_, reward) = quest_windows(&mut front, [7, 9])?;
        // A dialogue fill while the reward window is hidden: the viewer is open and filled.
        front.draw_dialogue_viewer(None, 0, "", &[]);
        let centre = reward_centre(&front);
        let [x, y] = centre;
        for (items, bottom) in [(&[2][..], 15), (&[2, 3][..], 30)] {
            let rewards = item_rewards(&front, items);
            front.draw_nqp_rewards(&rewards);
            let window = front.ui.windows.window(reward).ok_or("missing quest reward")?;
            assert!(window.visible());
            assert_eq!(window.rect(), [x, y, x + 120, y + 80], "{items:?}");
            // `group_bottom` moved under the last group without changing the placed rectangle.
            let group_bottom = front
                .nqp_control(REWARD, "group_bottom")
                .ok_or("missing group_bottom")?;
            let moved = window.tree.node(group_bottom).ok_or("missing group_bottom")?.rect;
            assert_eq!(moved[1], y + bottom, "{items:?}");
            // The player drags it away; the next reward list, while it is still open, places it again.
            front.ui.windows.move_to(reward, [5, 5]);
        }
        Ok(())
    }

    #[test] // NQP-044 (Q-1565): only a dialogue fill while the reward window is shown moves it.
    fn nqp_044_reward_moves_beside_the_viewer_only_on_a_dialogue_fill_while_shown() -> TestResult {
        let mut front = quest_fixture()?;
        let (viewer, reward) = quest_windows(&mut front, [7, 9])?;
        let centre = reward_centre(&front);
        let [width, height] = front.ui.windows.viewport().map(|side| side as i32);
        // The viewer re-centres for its height, which ends at `group_bottom` (100 px when no group is used).
        let viewer_centre = [(width - 100) / 2, (height - 100) / 2];
        // Opening the reward window next to an open, filled viewer leaves it centred.
        front.draw_dialogue_viewer(None, 0, "", &[]);
        front.ui.windows.move_to(viewer, [7, 9]);
        let rewards = item_rewards(&front, &[2]);
        front.draw_nqp_rewards(&rewards);
        assert_eq!(origin(&front, reward)?, centre);
        // A journal or guide fill does not move it.
        front.draw_nqp_viewer(None, String::new(), 0, None);
        assert_eq!(origin(&front, reward)?, centre);
        assert_eq!(origin(&front, viewer)?, viewer_centre);
        // A dialogue fill does: top-left at the viewer's top-right from before the viewer re-centres.
        front.ui.windows.move_to(viewer, [7, 9]);
        front.draw_dialogue_viewer(None, 0, "", &[]);
        assert_eq!(origin(&front, reward)?, [7 + 100, 9]);
        assert_eq!(origin(&front, viewer)?, viewer_centre);
        // Not while the reward window is hidden.
        front.ui.windows.hide_immediately(reward);
        front.ui.windows.move_to(reward, [3, 4]);
        front.ui.windows.move_to(viewer, [7, 9]);
        front.draw_dialogue_viewer(None, 0, "", &[]);
        assert_eq!(origin(&front, reward)?, [3, 4]);
        Ok(())
    }

    /// Whether the viewer control `role` is shown.
    fn viewer_shows(front: &FrontRuntime, role: &str) -> TestResult<bool> {
        let window = front.nqp_window(VIEWER).ok_or("missing quest viewer")?;
        let node = front.nqp_control(VIEWER, role).ok_or("missing viewer control")?;
        let tree = &front
            .ui
            .windows
            .window(window)
            .ok_or("missing quest viewer")?
            .tree;
        Ok(tree.is_visible(node))
    }

    #[test] // NQP-044 (Q-1939): `group_middle` is hidden only when no group is used, shown otherwise.
    fn q1939_viewer_group_middle_shows_when_a_group_is_used() -> TestResult {
        let mut front = quest_fixture()?;
        quest_windows(&mut front, [0, 0])?;
        let selection = DialogQuest {
            quest: 1,
            step: 1,
            variant: 0,
        };
        front.draw_dialogue_viewer(Some(&selection), 0, "", &[]);
        assert!(viewer_shows(&front, "group_middle")?);
        front.draw_dialogue_viewer(None, 0, "", &[]);
        assert!(!viewer_shows(&front, "group_middle")?);
        // The journal's fill of the quest, then of nothing.
        front.draw_nqp_viewer(Some(selection), String::new(), 0, None);
        assert!(viewer_shows(&front, "group_middle")?);
        front.draw_nqp_viewer(None, String::new(), 0, None);
        assert!(!viewer_shows(&front, "group_middle")?);
        Ok(())
    }

    #[test] // NQP-044 (Q-1939): with `nqp.viewer.dialogue_close` a one-choice dialogue also shows Close.
    fn q1939_viewer_dialogue_close_shows_close_on_a_one_choice_dialogue() -> TestResult {
        let one = ["Accept".to_owned()];
        let two = ["Accept".to_owned(), "Later".to_owned()];
        for (setting, shown) in [
            ("", false),
            ("dialogue_close=false", false),
            ("dialogue_close=true", true),
        ] {
            let mut front = quest_fixture_with(setting)?;
            quest_windows(&mut front, [0, 0])?;
            front.draw_dialogue_viewer(None, 0, "", &one);
            assert_eq!(
                viewer_shows(&front, "group_bottom/btn_close")?,
                shown,
                "{setting:?}"
            );
            assert!(viewer_shows(&front, "group_bottom/btn_menu_0")?);
            // Two choices or none: Close stays hidden.
            for choices in [&two[..], &[]] {
                front.draw_dialogue_viewer(None, 0, "", choices);
                assert!(
                    !viewer_shows(&front, "group_bottom/btn_close")?,
                    "{setting:?} {choices:?}"
                );
            }
            // The journal's viewer always shows Close.
            front.draw_nqp_viewer(None, String::new(), 0, None);
            assert!(viewer_shows(&front, "group_bottom/btn_close")?, "{setting:?}");
        }
        Ok(())
    }

    #[test] // ITM-002A (Q-2198): needs, kills and rewards naming a variant show that variant's name and icon.
    fn itm_002a_quest_viewer_shows_variant_needs_and_rewards() -> TestResult {
        use cs_ui::draw::{UiDrawList, UiTexture};

        // Base 10 has variant set 1: variant 0 (row 10) changes nothing, variant 2 (row 12) replaces the name and
        // the icon.
        let mut front = quest_fixture_items(
            "",
            Some("variant_divisor = 10"),
            &[
                (
                    "items",
                    "[[row]]\nid=10\nname='fixture.base'\nicon='ui/base.ktx2'\nvariant_set=1",
                ),
                (
                    "item_variants",
                    "[[row]]\nid=10\n[[row]]\nid=12\nname='fixture.variant'\nname_mode='replace'\n\
                     icon='ui/variant.ktx2'",
                ),
                ("quests", "[[row]]\nid=1\ntitle='fixture.training'"),
                (
                    "quest_steps",
                    "[[row]]\nquest=1\nstep=1\nvariant=0\nneeds=[{kind='item',item=12,count=3}]\n\
                     kills=[{templates=[],count=2,item=12}]\n\
                     rewards=[{kind='item',item=12,count=1},{kind='item',item=10,count=1}]",
                ),
            ],
        )?;
        let step = front.nqp_step(1, 1, 0).ok_or("missing quest step")?;
        let shown = |rows: Vec<Requirement>| {
            rows.into_iter()
                .map(|row| (row.name, row.asset, row.display_item))
                .collect::<Vec<_>>()
        };
        let variant = (
            "[fixture.variant]".to_owned(),
            Some("ui/variant.ktx2".to_owned()),
            Some(12),
        );
        assert_eq!(
            shown(front.nqp_requirements(step, None)),
            [variant.clone(), variant.clone()]
        );
        let rewards = item_rewards(&front, &[12, 10]);
        let shown: Vec<_> = rewards
            .iter()
            .map(|row| (row.name.clone(), row.asset.clone(), row.display_item))
            .collect();
        assert_eq!(
            shown,
            [
                variant,
                (
                    "[fixture.base]".to_owned(),
                    Some("ui/base.ktx2".to_owned()),
                    Some(10)
                ),
            ]
        );

        let (_, reward) = quest_windows(&mut front, [0, 0])?;
        let selection = DialogQuest {
            quest: 1,
            step: 1,
            variant: 0,
        };
        front.draw_dialogue_viewer(Some(&selection), 0, "", &[]);
        front.draw_nqp_rewards(&rewards);
        front.ui.windows.move_to(reward, [600, 600]);
        let mut list = UiDrawList::default();
        front.draw_ui(&mut list);
        let icons: Vec<_> = list
            .quads
            .iter()
            .filter_map(|quad| match &quad.texture {
                UiTexture::MappedAsset { id, .. } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        // The viewer has one need area (the kill, row 0) and two return areas; then the reward window's two.
        assert_eq!(
            icons,
            [
                "ui/variant.ktx2",
                "ui/variant.ktx2",
                "ui/base.ktx2",
                "ui/variant.ktx2",
                "ui/base.ktx2",
            ]
        );
        Ok(())
    }

    #[test] // UIS-065, IWN-004 (Q-1565): quest window icons sample `iwn.icon_uv`, never the whole texture.
    fn uis_065_quest_window_icons_sample_the_item_icon_uv() -> TestResult {
        use cs_ui::draw::{UiDrawList, UiTexture};

        let mut front = quest_fixture()?;
        let (_, reward) = quest_windows(&mut front, [0, 0])?;
        let selection = DialogQuest {
            quest: 1,
            step: 1,
            variant: 0,
        };
        front.draw_dialogue_viewer(Some(&selection), 0, "", &[]);
        let rewards = item_rewards(&front, &[2]);
        front.draw_nqp_rewards(&rewards);
        // Keep the two windows apart so both draw every icon.
        front.ui.windows.move_to(reward, [600, 600]);
        let mut list = UiDrawList::default();
        front.draw_ui(&mut list);
        let icons: Vec<_> = list
            .quads
            .iter()
            .filter_map(|quad| match &quad.texture {
                UiTexture::MappedAsset { id, .. } => Some((id.as_str(), quad.uv)),
                _ => None,
            })
            .collect();
        assert_eq!(
            icons,
            [
                ("ui/need.ktx2", ICON_UV),
                ("ui/reward.ktx2", ICON_UV),
                ("ui/bonus.ktx2", ICON_UV),
                ("ui/reward.ktx2", ICON_UV),
            ]
        );
        Ok(())
    }

    #[test]
    fn t_nqp_06_available_markers_respect_zero_experience_level() {
        use crate::{
            front::{
                FrontOptions,
                messages::{CharacterState, CharacterSummary},
                roles::FrontContent,
                screens::world::WorldPlayer,
                stub::StubConfig,
            },
            session::messages::EntityKind,
            world::entities::WorldEntities,
        };
        use cs_formats::table::{KeyRef, Lookup, Table, source};
        use cs_profile::{Profile, engine};

        let tables = engine::engine_tables().unwrap();
        let profile = Profile::defaults(&engine::profile_schema().unwrap(), &tables);
        let mut content = FrontContent::empty(profile.clone()).unwrap();
        for (name, rows) in [
            (
                "quests",
                "[[row]]\nid=1\ntitle='fixture.training'\ngiver=[{template=7}]",
            ),
            ("quest_steps", "[[row]]\nquest=1\nstep=1\nvariant=0"),
        ] {
            let schema = tables.get(name).unwrap();
            let compiled = source::compile_with_schema(
                schema,
                &format!("tables/{name}.toml"),
                rows.as_bytes(),
                &|_: &str, _: KeyRef<'_>| Lookup::Found,
                &Default::default(),
            )
            .unwrap();
            content.tables.insert(
                name.to_owned(),
                Table::from_bytes_expecting(&compiled.bytes, schema).unwrap(),
            );
        }
        let mut world = WorldEntities::new(&profile, 1);
        for (id, template) in [(11, 7), (12, 8)] {
            let spawn = ServerMessage::EntitySpawn {
                id,
                kind: EntityKind::Npc,
                template,
                name: format!("NPC {id}"),
                position: [0.0; 3],
                heading: 0.0,
                nation: 1,
                level: 1,
                hp_pct: 100,
                state: 0,
                appearance: vec![],
                equipment: vec![],
                zone_object: None,
                form: None,
                player: None,
                wear: None,
                social: None,
                standing: None,
                companion: None,
                reach_radius: None,
                arrival: None,
                npc_type: None,
            };
            assert!(world.observe(&spawn, &content, 0.0));
        }
        let generation = world.store.get(11).unwrap().generation;
        let mut front = FrontRuntime::new(
            FrontOptions::default(),
            profile,
            Ok(content),
            Box::new(StubConfig::default().into_port(3, "|").unwrap()),
        )
        .unwrap();
        front.player = Some(WorldPlayer {
            zone: 1,
            position: [0.0; 3],
            heading: 0.0,
            time_of_day: 12.0,
            tick: 0,
            tick_rate: 20,
            character: Box::new(CharacterState {
                summary: CharacterSummary {
                    id: 1,
                    name: "Player".into(),
                    nation: 1,
                    race: 1,
                    class: 1,
                    level: 1,
                    zone: 1,
                    appearance: vec![],
                    equipment: vec![],
                },
                hp: 1,
                hp_max: 1,
                mp: 0,
                mp_max: 0,
                stats: vec![],
                experience: 0,
                experience_next: 0,
                flags: 0,
                social: None,
            }),
        });
        front.world_entities = Some(world);
        front.refresh_nqp_markers();
        assert_eq!(
            front.nqp.quests.markers,
            BTreeMap::from([(11, (generation, "quest_available"))])
        );
        let source = cs_profile::MemorySource::new()
            .with(cs_profile::MANIFEST_ID,
                "name='marker-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['quests_party_ui']")
            .with("profile/ui/quests_party.toml", "[nqp.markers]\nhide_zero_experience_at=1");
        front.content.profile = Profile::load(&source, &engine::profile_schema().unwrap(), &tables).unwrap();
        front.refresh_nqp_markers();
        assert!(front.nqp.quests.markers.is_empty());
        front.player.as_mut().unwrap().character.summary.level = 2;
        front.refresh_nqp_markers();
        assert_eq!(
            front.nqp.quests.markers,
            BTreeMap::from([(11, (generation, "quest_available"))])
        );
    }

    /// specs/2E viewer, NQS-042 (Q-2620): the journal viewer's quest portrait is the step's, else that of the giver
    /// entry, by `list_order`, that fits the player, else the quest's: for quest 1 nation 1 sees its entry's 31, nation
    /// 2 (whose entry gives none) and nation 3 (no entry) the quest's 5; quest 2's step portrait 8 wins over the
    /// entry's; quest 3's entries carry no portrait, as a source written before the field, and show the quest's 7.
    #[test]
    fn nqp_048_q2620_the_quest_portrait_follows_the_fitting_giver_entry() {
        let (mut front, _) = super::super::helper_tests::front(
            "",
            "",
            &[
                (
                    "quests",
                    "[[row]]\nid=1\ntitle='fixture.title'\nportrait=5\n\
                     giver=[{template=7,nations=[1],list_order=2,portrait=31},{template=7,nations=[2]},\
                     {template=7,nations=[1],list_order=4,portrait=39}]\n\
                     [[row]]\nid=2\ntitle='fixture.title'\nportrait=6\ngiver=[{template=7,portrait=32}]\n\
                     [[row]]\nid=3\ntitle='fixture.title'\nportrait=7\ngiver=[{template=7,nations=[1]},{template=7}]",
                ),
                (
                    "quest_steps",
                    "[[row]]\nquest=1\nstep=1\nvariant=0\n[[row]]\nquest=2\nstep=1\nvariant=0\nportrait=8\n\
                     [[row]]\nquest=3\nstep=1\nvariant=0",
                ),
            ],
        );
        let mut seen = Vec::new();
        for nation in 1..=3 {
            if let Some(player) = front.player.as_mut() {
                player.character.summary.nation = nation;
            }
            for id in 1..=3 {
                let quest = front.nqp_quest(id).unwrap();
                let step = front.nqp_step(id, 1, 0).unwrap();
                seen.push((nation, id, front.nqp_quest_portrait(quest, step)));
            }
        }
        assert_eq!(
            seen,
            [
                (1, 1, 31),
                (1, 2, 8),
                (1, 3, 7),
                (2, 1, 5),
                (2, 2, 8),
                (2, 3, 7),
                (3, 1, 5),
                (3, 2, 8),
                (3, 3, 7),
            ]
        );
    }

    #[test]
    fn hlp_011_hiding_sets_the_remembered_tab_by_cause() {
        let (mut front, _) = super::super::helper_tests::front(
            "",
            "[nqp.helper]\ntabs=[{tab='quests',groups=['quests']},{tab='help',groups=['list']}]\n\
             reopen={close='first_keep_talk',escape='keep'}",
            &[],
        );
        // (cause, next tab, talk kept) from tab 1. Defaults: `first`, except `toggle_keep` and `other` (`keep`).
        for (cause, tab, keep_talk) in [
            ("close", 0, true),
            ("escape", 1, true),
            ("toggle", 0, false),
            ("toggle_keep", 1, true),
            ("other", 1, true),
        ] {
            front.nqp.quests.tab = 1;
            front.remember_nqp_tab(cause);
            assert_eq!(front.nqp.quests.tab, tab, "{cause}");
            assert_eq!(front.nqp.quests.keep_journal_talk, keep_talk, "{cause}");
            assert_eq!(front.nqp.quests.journal, None, "{cause}");
        }
    }

    /// Q-2234 (REF-020A): in the capture replay a held quest's active record keeps no NQP-050 strip item; another
    /// quest's notice and the held quest's record are unchanged, and outside the replay (no held quests) it shows.
    #[test]
    fn q2234_a_held_quest_keeps_no_strip_item_in_the_replay() {
        let (mut front, _) = super::super::helper_tests::front(
            "",
            "",
            &[(
                "quests",
                "[[row]]\nid=91\ntitle='fixture.title'\nsummary='fixture.goal'\nnotice=true\n\
                 [[row]]\nid=92\ntitle='fixture.title'\nsummary='fixture.goal'\nnotice=true",
            )],
        );
        let records = [record(91, QuestStatus::Active), record(92, QuestStatus::Active)];
        assert!(front.nqp.quests.records.list(0, 1, &records));
        let keys = |front: &FrontRuntime| front.nqp_quest_notices().into_keys().collect::<Vec<_>>();
        assert_eq!(keys(&front), ["quest.91", "quest.92"], "no held quests");
        front.set_replay_held_quests([91]);
        assert_eq!(keys(&front), ["quest.92"], "quest 91 held");
        assert_eq!(
            front
                .nqp
                .quests
                .records
                .current
                .get(&91)
                .map(|record| record.status),
            Some(QuestStatus::Active),
            "the held quest's record stays"
        );
        front.set_replay_held_quests([]);
        assert_eq!(keys(&front), ["quest.91", "quest.92"]);

        // The session sets them before the character enters, and entering the world keeps them.
        front.set_replay_held_quests([91]);
        front.observe_nqp(&crate::session::messages::ServerMessage::EnterWorld {
            zone: 14,
            position: [0.0; 3],
            heading: 0.0,
            character: Box::new(crate::session::messages::CharState::from(
                super::super::helper_tests::character(),
            )),
            tick: 0,
            tick_rate: 20,
            time_of_day: 12.0,
            entity: 1,
        });
        assert!(front.nqp.quests.records.list(0, 1, &records));
        assert_eq!(
            keys(&front),
            ["quest.92"],
            "quest 91 held across entering the world"
        );
    }

    /// NQP-050 (Q-1775): a quest notice's strip style defaults to the index of `"quest"` in `wkc.strip.styles`
    /// (0 when the list has none), so the quest strip uses the `event_strip_quest` window; an explicit
    /// `nqp.notice.style` wins.
    #[test]
    fn q_1775_quest_strip_style_defaults_to_the_quest_entry_of_the_strip_styles() {
        let (mut front, _) = super::super::helper_tests::front(
            "",
            "",
            &[(
                "quests",
                "[[row]]\nid=91\ntitle='fixture.title'\nsummary='fixture.goal'\nnotice=true",
            )],
        );
        assert!(
            front
                .nqp
                .quests
                .records
                .list(0, 1, &[record(91, QuestStatus::Active)])
        );
        let tables = cs_profile::engine::engine_tables().unwrap();
        for (styles, explicit, style, window) in [
            ("['premium','quest','notice']", "", 1, Some("quest")),
            (
                "['premium','quest','notice']",
                "[nqp.notice]\nstyle=2\n",
                2,
                Some("notice"),
            ),
            ("['premium','notice']", "", 0, Some("premium")),
            (
                "['premium','notice']",
                "[nqp.notice]\nstyle=1\n",
                1,
                Some("notice"),
            ),
            ("[]", "", 0, None),
        ] {
            let source = cs_profile::MemorySource::new()
                .with(
                    cs_profile::MANIFEST_ID,
                    "name='strip-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\n\
                     values=['quests_party_ui','wkc']",
                )
                .with("profile/ui/quests_party.toml", explicit)
                .with("profile/wkc.toml", format!("[wkc.strip]\nstyles={styles}\n"));
            front.content.profile =
                cs_profile::Profile::load(&source, &cs_profile::engine::profile_schema().unwrap(), &tables)
                    .unwrap();
            let notices = front.nqp_quest_notices();
            let notice = &notices["quest.91"];
            assert_eq!(notice.style, style, "{styles} {explicit:?}");
            // The strip's window for the notice, as the strip names it: `event_strip_` and the style's name.
            let name = front
                .content
                .profile
                .list("wkc.strip.styles")
                .unwrap_or_default()
                .get(usize::from(notice.style))
                .and_then(crate::m10::profile_str)
                .map(|name| format!("{}{name}", crate::m10::STRIP_PREFIX));
            assert_eq!(
                name,
                window.map(|style| format!("event_strip_{style}")),
                "{styles} {explicit:?}"
            );
        }
    }

    /// NQP-044A (Q-2409): the sections of [`sections_layout`], two entries a group.
    const SECTIONS: &str = "sections={needs={heading='head_needs',groups=['need_0','need_1','need_2'],per_group=2},\
                            rewards={heading='head_rewards',groups=['gift_0','gift_1','gift_2'],per_group=2}}";

    /// A 200 × 220 viewer in sections: `head_needs` (10 px high) at 40, the requirement groups `need_0` to `need_2`
    /// (20 px, two entries each), `head_rewards` (10 px), the reward groups `gift_0` to `gift_2` (20 px, two each),
    /// in that order without gaps, and `group_bottom` (20 px) at 200, below a gap, with the dialogue buttons.
    fn sections_layout() -> String {
        /// A 20 px group `id` at `top` holding entries `first` and `first + 1`, each its `controls`.
        fn group(layout: &mut String, id: &str, top: usize, controls: &[(&str, &str)], first: usize) {
            layout.push_str(&format!(
                "[[root.children]]\nid='{id}'\nkind='window'\nrect=[0,{top},200,{}]\n",
                top + 20
            ));
            for entry in first..first + 2 {
                let left = (entry - first) * 100;
                for (control, kind) in controls {
                    layout.push_str(&format!(
                        "[[root.children.children]]\nid='{control}_{entry}'\n{kind}\nrect=[{left},0,{},20]\n",
                        left + 100
                    ));
                }
            }
        }
        let text = "kind='text'\nfont={role='ui',size=12}";
        let area = "kind='area'\narea_kind='fixture'";
        let needs = [
            ("area_needs", area),
            ("txt_needs_count", text),
            ("txt_needs_first", text),
            ("txt_needs_second", text),
            ("btn_needs", "kind='button'"),
        ];
        let rewards = [
            ("area_return", area),
            ("txt_return_first", text),
            ("txt_return_second", text),
            ("btn_return", "kind='button'"),
        ];
        let mut layout = String::from(
            "format=1\ndesign_size=[200,220]\n[root]\nkind='window'\nrect=[0,0,200,220]\n\
             [[root.children]]\nid='head_needs'\nkind='window'\nrect=[0,40,200,50]\n",
        );
        for index in 0..3 {
            group(
                &mut layout,
                &format!("need_{index}"),
                50 + 20 * index,
                &needs,
                2 * index,
            );
        }
        layout.push_str("[[root.children]]\nid='head_rewards'\nkind='window'\nrect=[0,110,200,120]\n");
        for index in 0..3 {
            group(
                &mut layout,
                &format!("gift_{index}"),
                120 + 20 * index,
                &rewards,
                2 * index,
            );
        }
        layout.push_str("[[root.children]]\nid='group_bottom'\nkind='window'\nrect=[0,200,200,220]\n");
        for (index, id) in ["btn_menu_0", "btn_menu_1", "btn_close"].into_iter().enumerate() {
            let left = index * 60;
            layout.push_str(&format!(
                "[[root.children.children]]\nid='{id}'\nkind='button'\nrect=[{left},0,{},20]\n",
                left + 60
            ));
        }
        layout
    }

    /// The quest table rows for the viewer cases `(requirements, rewards)`: quest q + 1 has the q-th case's counts.
    /// Requirements past five are kills (a step has at most five needs and four rewards).
    fn section_rows(cases: &[(usize, usize)]) -> Vec<(&'static str, String)> {
        let mut items = String::new();
        for id in 1..=5 {
            items.push_str(&format!(
                "[[row]]\nid={id}\nname='fixture.need'\nicon='ui/need.ktx2'\n"
            ));
        }
        for id in 11..=14 {
            items.push_str(&format!(
                "[[row]]\nid={id}\nname='fixture.reward'\nicon='ui/reward.ktx2'\n"
            ));
        }
        let mut quests = String::new();
        let mut steps = String::new();
        for (index, &(requirements, rewards)) in cases.iter().enumerate() {
            let quest = index + 1;
            quests.push_str(&format!("[[row]]\nid={quest}\ntitle='fixture.training'\n"));
            let needs: Vec<_> = (1..=requirements.min(5))
                .map(|item| format!("{{kind='item',item={item},count=1}}"))
                .collect();
            let kills: Vec<_> = (5..requirements)
                .map(|_| "{templates=[],count=1}".to_owned())
                .collect();
            let gifts: Vec<_> = (1..=rewards)
                .map(|item| format!("{{kind='item',item={},count=1}}", 10 + item))
                .collect();
            steps.push_str(&format!(
                "[[row]]\nquest={quest}\nstep=1\nvariant=0\nneeds=[{}]\nkills=[{}]\nrewards=[{}]\n",
                needs.join(","),
                kills.join(","),
                gifts.join(",")
            ));
        }
        vec![("items", items), ("quests", quests), ("quest_steps", steps)]
    }

    /// The viewer control `path`'s top, relative to the window's, when it is shown.
    fn viewer_top(front: &FrontRuntime, path: &str) -> TestResult<Option<i32>> {
        let window = front.nqp_window(VIEWER).ok_or("missing quest viewer")?;
        let view = front.ui.windows.window(window).ok_or("missing quest viewer")?;
        let node = front.nqp_control(VIEWER, path).ok_or("missing viewer control")?;
        let rect = view.tree.node(node).ok_or("missing viewer node")?.rect;
        Ok(view.tree.is_visible(node).then_some(rect[1] - view.rect()[1]))
    }

    #[test] // NQP-044A (Q-2409): requirements and rewards fill their own sections' groups, two to a group.
    fn nqp_044a_q2409_viewer_sections_stack_without_gaps_for_every_entry_count() -> TestResult {
        let cases = [
            (0, 0),
            (1, 1),
            (2, 2),
            (3, 3),
            (6, 4),
            (1, 1),
            (3, 0),
            (0, 2),
            (0, 0),
        ];
        let rows = section_rows(&cases);
        let rows: Vec<_> = rows.iter().map(|(name, rows)| (*name, rows.as_str())).collect();
        let layout = sections_layout();
        let mut front = quest_fixture_layout(layout.as_bytes(), SECTIONS, None, &rows)?;
        quest_windows(&mut front, [0, 0])?;
        let groups = |count: usize| count.min(6).div_ceil(2);
        let section = |count: usize| {
            if count == 0 {
                0
            } else {
                10 + 20 * groups(count) as i32
            }
        };
        for (index, &(requirements, rewards)) in cases.iter().enumerate() {
            let case = format!("{requirements} requirements, {rewards} rewards");
            let selection = DialogQuest {
                quest: index as u32 + 1,
                step: 1,
                variant: 0,
            };
            // The journal's fill and a dialogue's place the parts alike.
            if index % 2 == 0 {
                front.draw_nqp_viewer(Some(selection), String::new(), 0, None);
            } else {
                front.draw_dialogue_viewer(Some(&selection), 0, "", &[]);
            }
            let rewards_top = 40 + section(requirements);
            let end = rewards_top + section(rewards);
            // The heading of a section with no entry is hidden; the shown parts follow each other from 40.
            assert_eq!(
                viewer_top(&front, "head_needs")?,
                (requirements > 0).then_some(40),
                "{case}"
            );
            assert_eq!(
                viewer_top(&front, "head_rewards")?,
                (rewards > 0).then_some(rewards_top),
                "{case}"
            );
            for group in 0..3 {
                assert_eq!(
                    viewer_top(&front, &format!("need_{group}"))?,
                    (group < groups(requirements)).then_some(50 + 20 * group as i32),
                    "{case}: need_{group}"
                );
                assert_eq!(
                    viewer_top(&front, &format!("gift_{group}"))?,
                    (group < groups(rewards)).then_some(rewards_top + 10 + 20 * group as i32),
                    "{case}: gift_{group}"
                );
            }
            // Each entry uses the controls of its index in its group; a shown group's unused ones are hidden.
            for entry in 0..6 {
                let group = entry / 2;
                if group < groups(requirements) {
                    assert_eq!(
                        viewer_top(&front, &format!("need_{group}/btn_needs_{entry}"))?.is_some(),
                        entry < requirements,
                        "{case}: requirement {entry}"
                    );
                    assert_eq!(
                        viewer_top(&front, &format!("need_{group}/txt_needs_first_{entry}"))?.is_some(),
                        entry < requirements,
                        "{case}: requirement {entry}"
                    );
                }
                if group < groups(rewards) {
                    assert_eq!(
                        viewer_top(&front, &format!("gift_{group}/btn_return_{entry}"))?.is_some(),
                        entry < rewards,
                        "{case}: reward {entry}"
                    );
                }
            }
            // `group_bottom` goes under the last part shown (to 40 when none is), and the window ends with it.
            assert_eq!(viewer_top(&front, "group_bottom")?, Some(end), "{case}");
            let window = front.nqp_window(VIEWER).ok_or("missing quest viewer")?;
            let [_, top, _, bottom] = front
                .ui
                .windows
                .window(window)
                .ok_or("missing quest viewer")?
                .rect();
            assert_eq!(bottom - top, end + 20, "{case}");
        }
        Ok(())
    }

    #[test] // NQP-044A (Q-2409): a requirement's map button and a reward's pick are found in their sections.
    fn nqp_044a_q2409_section_reward_buttons_are_found_in_their_groups_and_pick() -> TestResult {
        let rows = section_rows(&[(6, 4)]);
        let mut rows: Vec<_> = rows.iter().map(|(name, rows)| (*name, rows.clone())).collect();
        // The third reward is picked.
        if let Some((_, steps)) = rows.iter_mut().find(|(name, _)| *name == "quest_steps") {
            *steps = steps.replace("item=13,count=1}", "item=13,count=1,pick=1}");
        }
        let rows: Vec<_> = rows.iter().map(|(name, rows)| (*name, rows.as_str())).collect();
        let layout = sections_layout();
        let mut front = quest_fixture_layout(layout.as_bytes(), SECTIONS, None, &rows)?;
        quest_windows(&mut front, [0, 0])?;
        let selection = DialogQuest {
            quest: 1,
            step: 1,
            variant: 0,
        };
        front.draw_nqp_viewer(Some(selection), String::new(), 0, None);
        let viewer = front.nqp.quests.viewer.as_ref().ok_or("missing viewer")?;
        assert_eq!(
            viewer.need_groups,
            ["need_0", "need_0", "need_1", "need_1", "need_2", "need_2"]
        );
        assert_eq!(
            viewer.reward_groups,
            ["gift_0", "gift_0", "gift_1", "gift_1", "gift_2", "gift_2"]
        );
        assert_eq!(viewer.picks, BTreeSet::from([2]));
        let button = front
            .nqp_control(VIEWER, "gift_1/btn_return_2")
            .ok_or("missing reward button")?;
        let checked = |front: &FrontRuntime| -> TestResult<bool> {
            let window = front.nqp_window(VIEWER).ok_or("missing quest viewer")?;
            let node = front
                .ui
                .windows
                .window(window)
                .and_then(|view| view.tree.node(button))
                .ok_or("missing reward button")?;
            let ControlState::Button(state) = &node.control else {
                return Err("not a button".into());
            };
            Ok(state.checked())
        };
        let mut frame = UiFrame::default();
        frame.events.push(UiEvent::Click { node: button });
        front.nqp_quest_input(&frame, None);
        assert_eq!(
            front.nqp.quests.viewer.as_ref().and_then(|viewer| viewer.pick),
            Some(2)
        );
        assert!(checked(&front)?);
        front.nqp_quest_input(&frame, None);
        assert_eq!(
            front.nqp.quests.viewer.as_ref().and_then(|viewer| viewer.pick),
            None
        );
        assert!(!checked(&front)?);
        Ok(())
    }
}
