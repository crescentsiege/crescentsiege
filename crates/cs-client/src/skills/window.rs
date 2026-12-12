//! Skill window, point spending and reset state (SKC-010–018).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use cs_formats::{
    strings::format::Value as Format,
    table::{KeyRef, RowRef, Value},
};
use cs_profile::{
    Profile,
    engine::skills_ui::{HotkeyPolicy, Options, Rows, Settings, SkillString},
};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::ControlState,
    draw::{UiDrawList, UiFilter, UiQuad, UiTexture},
    input::CursorPosition,
    tree::{ButtonVisual, UiTree},
};

use crate::{
    items::core::{Copy, Data},
    session::messages::{ClientMessage, EntityId, ServerMessage, SkillPointsReason, StatusEntry},
};

pub(crate) mod rules;
mod tooltip;
use crate::front::skill_window_runtime::Reset;

pub(crate) const NAME: &str = "skills";
const TREES: &str = "skill_trees";
const SKILLS: &str = "skills";
const PAGES: &str = "skill_pages";

#[derive(Debug)]
pub(crate) struct SkillWindow {
    pub(crate) settings: Settings,
    pub(crate) feedback: super::cast::Feedback,
    pub(crate) options: Options,
    rows: Rows,
    free: u16,
    points: BTreeMap<u8, u16>,
    pending_spends: VecDeque<u8>,
    class: u16,
    level: u16,
    form: Option<u32>,
    pub(crate) quests: BTreeSet<u32>,
    statuses: BTreeMap<u32, StatusEntry>,
    tree: Option<u32>,
    page: usize,
    tabs: BTreeMap<u8, u32>,
    list: Vec<u32>,
    pub(crate) dirty: bool,
    icons: Vec<Icon>,
    tips: BTreeSet<NodeId>,
    pub(crate) reset: Option<Reset>,
    pub(crate) reset_hotkeys_pending: bool,
}

#[derive(Debug)]
struct Icon {
    slot: NodeId,
    skill: u32,
    asset: Option<String>,
    colour: u32,
}

impl SkillWindow {
    pub(crate) fn new(profile: &Profile, class: u16, level: u16) -> Self {
        Self {
            settings: Settings::from_profile(profile),
            feedback: Default::default(),
            options: Options::from_profile(profile),
            rows: Rows::from_profile(profile),
            free: 0,
            points: BTreeMap::new(),
            pending_spends: VecDeque::new(),
            class,
            level,
            form: None,
            quests: BTreeSet::new(),
            statuses: BTreeMap::new(),
            tree: None,
            page: 0,
            tabs: BTreeMap::new(),
            list: Vec::new(),
            dirty: true,
            icons: Vec::new(),
            tips: BTreeSet::new(),
            reset: None,
            reset_hotkeys_pending: false,
        }
    }

    pub(crate) fn observe(&mut self, message: &ServerMessage, own: Option<EntityId>) {
        match message {
            ServerMessage::SkillPoints { reason, free, pages } => {
                self.free = *free;
                self.points = pages.iter().map(|entry| (entry.page, entry.points)).collect();
                // Replies have no sequence number and arrive in send order.
                let spend = matches!(reason, SkillPointsReason::Spend | SkillPointsReason::Refused)
                    && self.pending_spends.pop_front().is_some();
                self.invalidate(spend);
            }
            ServerMessage::LevelChange { id, level, .. } if Some(*id) == own && self.level != *level => {
                self.level = *level;
                self.invalidate(false);
            }
            ServerMessage::ClassChanged { id, class } if Some(*id) == own && self.class != *class => {
                self.class = *class;
                self.invalidate(false);
            }
            ServerMessage::EntityLooks { id, form, .. } if Some(*id) == own => {
                let form = (*form != 0).then_some(*form);
                if form != self.form {
                    self.form = form;
                    self.invalidate(false);
                }
            }
            ServerMessage::StatusUpdate { full, set, removed } => {
                if *full {
                    self.statuses.clear();
                }
                for id in removed {
                    self.statuses.remove(id);
                }
                self.statuses
                    .extend(set.iter().map(|entry| (entry.instance, *entry)));
            }
            ServerMessage::ZoneChange { .. } => {
                self.statuses.clear();
            }
            _ => {}
        }
    }

    pub(crate) fn invalidate(&mut self, keep_page: bool) {
        if !keep_page && !self.settings.rebuild_keeps_page {
            self.tree = None;
            self.page = 0;
        }
        self.dirty = true;
    }

    pub(crate) fn rebuild(&mut self, data: &Data<'_>) {
        self.dirty = false;
        let matching: Vec<_> = data
            .tables
            .get(TREES)
            .into_iter()
            .flat_map(|table| table.rows())
            .filter(|row| allows(*row, "classes", u32::from(self.class)))
            .collect();
        let form_matches = |row| self.form.is_some_and(|form| includes(row, "forms", form));
        let form_tabs = matching.iter().copied().any(form_matches);
        self.tabs.clear();
        for row in matching {
            if (if form_tabs {
                form_matches(row)
            } else {
                empty(row, "forms")
            }) && let (Some(button), Some(id)) = (number(row, "button"), key(row))
                && let Ok(button) = u8::try_from(button)
            {
                self.tabs.entry(button).or_insert(id);
            }
        }
        if self
            .tree
            .is_none_or(|tree| !self.tabs.values().any(|&id| id == tree))
        {
            self.tree = self.tabs.values().next().copied();
            self.page = 0;
        }
        self.list = data
            .tables
            .get(SKILLS)
            .filter(|_| self.tree.is_some())
            .into_iter()
            .flat_map(|table| table.rows())
            .filter(|row| {
                number(*row, "tree") == self.tree
                    && !flag(*row, "hidden")
                    && name(*row, "caster") != Some("familiar")
                    // SKC-013 (Q-1741): the forms SKS-031 step 7 allows, so a `no_form` skill whose list holds only
                    // transformation forms (archery skills) is listed in no form as well.
                    && (empty(*row, "forms")
                        || crate::skills::listed_forms_allow(
                            form_matches(*row),
                            self.form.unwrap_or(0),
                            boolean(*row, "no_form"),
                        ))
            })
            .filter_map(|row| Some((number(row, "order")?, key(row)?)))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|(_, id)| id)
            .collect();
        self.page = self.page.min(self.page_count() - 1);
    }

    #[cfg(feature = "dev")]
    pub(crate) fn selected_tree(&self) -> Option<u32> {
        self.tree
    }

    pub(crate) fn page_count(&self) -> usize {
        if self.settings.pages == 0 {
            self.list.len().div_ceil(usize::from(self.settings.slots)).max(1)
        } else {
            usize::from(self.settings.pages)
        }
    }

    pub(crate) fn turn(&mut self, previous: bool) {
        if self.tree.is_none() {
            return;
        }
        self.page = if previous {
            self.page.saturating_sub(1)
        } else {
            (self.page + 1).min(self.page_count() - 1)
        };
    }

    pub(crate) fn free_points(&self) -> u16 {
        self.free.saturating_sub(self.pending_spends.len() as u16)
    }

    pub(crate) fn point_count(&self, page: u8) -> u16 {
        let pending = self.pending_spends.iter().filter(|&&spent| spent == page).count() as u16;
        self.points
            .get(&page)
            .copied()
            .unwrap_or_default()
            .saturating_add(pending)
    }

    fn page_row<'a>(&self, data: &'a Data<'_>, page: u8) -> Option<RowRef<'a>> {
        data.tables.get(PAGES)?.get(u32::from(page))
    }

    pub(crate) fn spend(&self, data: &Data<'_>, page: u8) -> Result<Option<ClientMessage>, SkillString> {
        if rules::listed(self.form, data) {
            return Ok(None);
        }
        if self.free_points() == 0 {
            return Err(SkillString::PointsNone);
        }
        let row = self.page_row(data, page).ok_or(SkillString::PointsNotAvailable)?;
        if !includes(row, "classes", u32::from(self.class)) {
            return Err(SkillString::PointsNoClass);
        }
        let points = self.point_count(page);
        if boolean(row, "cap_level") && points >= self.level {
            return Err(SkillString::PointsLevelCap);
        }
        let max = number(row, "max").unwrap_or_default();
        if (max > 0 && u32::from(points) >= max) || points == u16::MAX {
            return Err(SkillString::PointsMax);
        }
        Ok(Some(ClientMessage::SkillPointSpend { page, points: 1 }))
    }

    pub(crate) fn spent(&mut self, page: u8) {
        self.pending_spends.push_back(page);
        self.invalidate(true);
    }

    pub(crate) fn clicks(
        &mut self,
        tree: &UiTree,
        control: &impl Fn(&UiTree, &str) -> Option<NodeId>,
        frame: &UiFrame,
    ) -> (bool, Option<u8>) {
        let clicked = |id: &str| {
            control(tree, id)
                .is_some_and(|node| tree.is_visible(node) && frame.events.contains(&UiEvent::Click { node }))
        };
        if clicked("close") {
            return (true, None);
        }
        let selected = self.tabs.iter().find_map(|(&button, &id)| {
            (clicked(&format!("tab_{button}")) && Some(id) != self.tree).then_some(id)
        });
        if let Some(id) = selected {
            self.tree = Some(id);
            self.page = 0;
            self.dirty = true;
        } else if clicked("prev") {
            self.turn(true);
        } else if clicked("next") {
            self.turn(false);
        }
        (false, (1..=15).find(|page| clicked(&format!("spend_{page}"))))
    }

    pub(crate) fn fill(
        &mut self,
        tree: &mut UiTree,
        control: &impl Fn(&UiTree, &str) -> Option<NodeId>,
        context: &rules::Context<'_, '_>,
        hover: Option<CursorPosition>,
    ) {
        let data = context.data;
        for row in &self.rows.show {
            for id in &row.controls {
                hide(tree, control(tree, id), true);
            }
        }
        for row in self
            .rows
            .show
            .iter()
            .filter(|row| row.classes.contains(&self.class))
        {
            for id in &row.controls {
                hide(tree, control(tree, id), false);
            }
        }

        set_text(tree, control(tree, "points_free"), self.free_points().to_string());
        let page_label = self
            .tree
            .map_or_else(String::new, |_| (self.page + 1).to_string());
        set_text(tree, control(tree, "page_number"), page_label);
        for page in 1..=15 {
            set_text(
                tree,
                control(tree, &format!("page_points_{page}")),
                self.point_count(page).to_string(),
            );
            let blink = self.free_points() > 0
                && self.options.blink_pages.as_ref().map_or_else(
                    || {
                        self.page_row(data, page)
                            .is_some_and(|row| includes(row, "classes", u32::from(self.class)))
                    },
                    |pages| pages.contains(&page),
                );
            if let Some(button) = control(tree, &format!("spend_{page}")).and_then(|id| tree.node_mut(id)) {
                if blink {
                    button.button_visual = ButtonVisual::Blinking;
                } else if button.button_visual == ButtonVisual::Blinking {
                    button.button_visual = ButtonVisual::Normal;
                }
            }
        }

        let mut tab_tip = None;
        for button in 0..32 {
            let Some(node) = control(tree, &format!("tab_{button}")) else {
                continue;
            };
            let tab = self.tabs.get(&button).copied();
            tree.set_hidden(node, tab.is_none());
            if let Some(tab) = tab {
                let visible = tree.is_visible(node);
                if let Some(node) = tree.node_mut(node) {
                    node.disabled = false;
                    if Some(tab) == self.tree {
                        node.button_visual = ButtonVisual::Pressed;
                    } else if node.button_visual == ButtonVisual::Pressed {
                        node.button_visual = ButtonVisual::Normal;
                    }
                    if visible && hover.is_some_and(|point| node.icon_hit_test(point)) {
                        tab_tip = data
                            .tables
                            .get(TREES)
                            .and_then(|table| table.get(tab))
                            .and_then(|row| name(row, "description"));
                    }
                }
            }
        }

        self.icons.clear();
        let mut hovered = None;
        let slots = usize::from(self.settings.slots);
        for index in 0..slots {
            let label = control(tree, &format!("slot_name_{index}"));
            let entry = self
                .list
                .get(self.page * slots + index)
                .and_then(|&skill| Some((skill, data.tables.get(SKILLS)?.get(skill)?)));
            hide(tree, label, entry.is_none());
            let Some((skill, row)) = entry else {
                set_text(tree, label, String::new());
                continue;
            };
            set_text(
                tree,
                label,
                tooltip::localize(data, name(row, "name").unwrap_or_default()),
            );
            let Some(slot) = control(tree, &format!("slot_{index}")).filter(|&id| tree.is_visible(id)) else {
                continue;
            };
            let known = context.known(self, row);
            let (asset, colour) = if known {
                (
                    name(row, "icon"),
                    if context.light(self, row) {
                        u32::MAX
                    } else {
                        self.settings.disabled_colour
                    },
                )
            } else {
                (self.options.unknown_icon.as_deref(), u32::MAX)
            };
            self.icons.push(Icon {
                slot,
                skill,
                asset: asset.map(str::to_owned),
                colour,
            });
            if hover.is_some_and(|point| tree.node(slot).is_some_and(|node| node.icon_hit_test(point))) {
                hovered = Some(row);
            }
        }
        self.present_tip(tree, control, context, tab_tip, hovered);
    }

    /// Occupied, visible slots from the latest fill of the current page.
    pub(crate) fn visible_slots(&self) -> impl Iterator<Item = (NodeId, u32)> + '_ {
        self.icons.iter().map(|icon| (icon.slot, icon.skill))
    }

    pub(crate) fn draw(&self, tree: &UiTree, profile: &cs_profile::Profile, list: &mut UiDrawList) {
        let uv = cs_profile::engine::skills_ui::icon_uv(profile);
        list.quads.extend(self.icons.iter().filter_map(|icon| {
            let node = tree.node(icon.slot)?;
            Some(UiQuad {
                texture: UiTexture::MappedAsset {
                    id: icon.asset.clone()?,
                    angle: 0.0,
                },
                rect: node.rect.map(|coord| coord as f32),
                uv,
                colour: icon.colour,
                filter: UiFilter::Point,
            })
        }));
    }

    pub(crate) fn keep_hotkey(
        &self,
        context: &rules::Context<'_, '_>,
        policy: HotkeyPolicy,
        skill: u32,
    ) -> bool {
        match policy {
            HotkeyPolicy::Keep => true,
            HotkeyPolicy::Clear => false,
            HotkeyPolicy::Validate => context
                .data
                .tables
                .get(SKILLS)
                .and_then(|table| table.get(skill))
                .is_some_and(|row| {
                    name(row, "caster") != Some("familiar")
                        && (flag(row, "hidden") || !empty(row, "forms") || context.known(self, row))
                }),
        }
    }
}

fn hide(tree: &mut UiTree, node: Option<NodeId>, hidden: bool) {
    if let Some(node) = node {
        tree.set_hidden(node, hidden);
    }
}

fn set_text(tree: &mut UiTree, node: Option<NodeId>, value: String) {
    if let Some(node) = node.and_then(|node| tree.node_mut(node))
        && let ControlState::Text(text) = &mut node.control
    {
        text.markup = false;
        text.spans = None;
        node.text = Some(value);
    }
}

fn key(row: RowRef<'_>) -> Option<u32> {
    match row.key() {
        KeyRef::U32(id) => Some(id),
        _ => None,
    }
}

fn name<'a>(row: RowRef<'a>, column: &str) -> Option<&'a str> {
    match row.get(column)? {
        Value::Str(text) | Value::Text(text) | Value::Asset(text) | Value::Enum { name: text, .. } => {
            Some(text)
        }
        _ => None,
    }
}

/// The player's stats for a rule view's `stats` (WLD-110): keyed by the `stats` table's `key`, so base and bonus
/// rows stay separate entries. A stat without a keyed row is left out.
pub(crate) fn stat_values<'a>(data: &Data<'a>) -> impl Iterator<Item = (&'a str, cs_script::Value)> + 'a {
    let table = data.tables.get("stats");
    data.player.stats.iter().filter_map(move |(&id, &value)| {
        let row = table?.get(u32::from(id))?;
        Some((name(row, "key")?, cs_script::Value::Int(value.into())))
    })
}

fn number(row: RowRef<'_>, column: &str) -> Option<u32> {
    unsigned(&row.get(column)?)
}

fn unsigned(value: &Value<'_>) -> Option<u32> {
    match value {
        Value::UInt(value) => u32::try_from(*value).ok(),
        Value::Int(value) => u32::try_from(*value).ok(),
        _ => None,
    }
}

fn boolean(row: RowRef<'_>, column: &str) -> bool {
    row.get(column) == Some(Value::Bool(true))
}

fn flag(row: RowRef<'_>, flag: &str) -> bool {
    matches!(row.get("flags"), Some(Value::Flags(flags)) if flags.names().any(|name| name == flag))
}

fn includes(row: RowRef<'_>, column: &str, id: u32) -> bool {
    matches!(row.get(column), Some(Value::List(values)) if values.iter().any(|value| unsigned(value) == Some(id)))
}

fn empty(row: RowRef<'_>, column: &str) -> bool {
    !matches!(row.get(column), Some(Value::List(values)) if !values.is_empty())
}

fn allows(row: RowRef<'_>, column: &str, id: u32) -> bool {
    empty(row, column) || includes(row, column, id)
}

pub(crate) fn price_arg(price: u64) -> [(&'static str, Format<'static>); 1] {
    [("price", Format::UInt(price))]
}
