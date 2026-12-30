//! The character page, its stat values, and its increment requests (IWN-030 to IWN-033).

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::{
    strings::format::{Formatter, Value as Argument},
    table::{Table, Value as Column},
};
use cs_profile::{
    Profile,
    engine::items_ui::{Rows, Settings, StatusText},
    items::condition::{Context, Value},
};
use cs_ui::{
    NodeId, UiEvent,
    input::CursorPosition,
    tree::ButtonVisual,
    windows::{WindowId, WindowManager},
};

use crate::{
    front::messages::CharacterState,
    hud::{Line, Text},
    session::messages::{ClientMessage, EntityId, ServerMessage},
};

use super::{Windows, core::Core, durability::Durability, tooltip::Tooltip};

const FRAME: &str = "status";
const PAGE: &str = "status_page";

#[derive(Clone, Copy)]
pub(crate) struct Presentation<'a> {
    pub(crate) rows: &'a Rows,
    pub(crate) settings: &'a Settings,
    pub(crate) text: Text<'a>,
}

#[derive(Debug)]
pub(crate) struct ItemInfo {
    pub(crate) rows: Rows,
    pub(crate) settings: Settings,
    pub(crate) status: Status,
    pub(crate) tooltip: Tooltip,
    pub(crate) durability: Durability,
}

impl ItemInfo {
    pub(crate) fn observe(&mut self, message: &ServerMessage, own: Option<EntityId>) {
        self.status.observe(message, own);
        self.tooltip.observe(message);
    }

    pub(crate) fn new(profile: &Profile) -> Self {
        Self {
            rows: Rows::from_profile(profile),
            settings: Settings::from_profile(profile),
            status: Status::default(),
            tooltip: Tooltip::new(profile),
            durability: Durability::default(),
        }
    }
}

#[derive(Debug, Default)]
pub struct Status {
    changes: BTreeMap<u16, i32>,
    /// The stat values `EnterWorld` gave, the baseline for the first `SelfStats` of each stat.
    entered: BTreeMap<u16, i32>,
    retest: Retest,
    tab: Option<String>,
    m11_page: Option<WindowId>,
    pending: Option<(u16, f64)>,
}

/// IWN-033: which warning rows the next refresh tests (Q-1600).
#[derive(Debug, Default)]
struct Retest {
    /// Entry, an own `LevelChange` or an own `ClassChanged`: every row.
    all: bool,
    /// Stat IDs a `SelfStats` changed: the rows whose `when` names one of them.
    stats: BTreeSet<u16>,
}

/// A warning row whose condition held at a test (IWN-033).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Warning {
    /// An information line.
    Line(Line),
    /// An OK message box (UIS-051) for the row at `row`.
    OkBox { row: usize, text: String },
}

pub(crate) struct PlayerValues<'a> {
    pub(super) character: &'a CharacterState,
    tables: &'a BTreeMap<String, Table>,
    profile: &'a Profile,
    pub(super) money: u64,
    pub(super) weight: u32,
    pub(super) capacity: u32,
    changes: &'a BTreeMap<u16, i32>,
}

impl<'a> PlayerValues<'a> {
    pub(super) fn table(&self, name: &str) -> Option<&'a Table> {
        self.tables
            .get(name)
            .or_else(|| self.profile.front_data().creation.table(name))
    }

    fn raw_stat(&self, id: u16) -> i32 {
        self.changes.get(&id).copied().unwrap_or_else(|| {
            self.character
                .stats
                .iter()
                .rev()
                .find_map(|&(key, value)| (key == id).then_some(value))
                .unwrap_or_default()
        })
    }

    pub(crate) fn stat_ids(&self, key: &str) -> Option<(u16, Option<u16>)> {
        let row = self
            .table("stats")?
            .rows()
            .find(|row| row.get("key") == Some(Column::Str(key)))?;
        let id = column_id(row.get("id"))?;
        Some((id, column_id(row.get("bonus"))))
    }

    /// The stat IDs a `stat.` field reads: `key` both parts, `key.base` or `key.bonus` one (IWN-031).
    fn stat_part_ids(&self, field: &str) -> Option<[Option<u16>; 2]> {
        let (key, part) = field
            .rsplit_once('.')
            .filter(|(_, part)| matches!(*part, "base" | "bonus"))
            .unwrap_or((field, ""));
        let (base, bonus) = self.stat_ids(key)?;
        Some(match part {
            "base" => [Some(base), None],
            "bonus" => [None, bonus],
            _ => [Some(base), bonus],
        })
    }

    pub(crate) fn stat(&self, key: &str) -> i64 {
        let (key, part) = key
            .rsplit_once('.')
            .filter(|(_, part)| matches!(*part, "base" | "bonus"))
            .unwrap_or((key, ""));
        let Some((base, bonus)) = self.stat_ids(key) else {
            return 0;
        };
        let base = i64::from(self.raw_stat(base));
        let bonus = bonus.map_or(0, |id| i64::from(self.raw_stat(id)));
        // CHA-010 publishes the parts separately. Promote before adding.
        match part {
            "base" => base,
            "bonus" => bonus,
            _ => base + bonus,
        }
    }

    pub(crate) fn argument(&self, field: &str) -> Option<Argument<'_>> {
        let player = self.character;
        let summary = &player.summary;
        let number = match field {
            "name" => return Some(Argument::Text(&summary.name)),
            "level" => u64::from(summary.level),
            "class" => u64::from(summary.class),
            "race" => u64::from(summary.race),
            "nation" => u64::from(summary.nation),
            "experience" => player.experience,
            "experience_next" => player.experience_next,
            "hp" => u64::from(player.hp),
            "hp_max" => u64::from(player.hp_max),
            "mp" => u64::from(player.mp),
            "mp_max" => u64::from(player.mp_max),
            "weight" => u64::from(self.weight),
            "capacity" => u64::from(self.capacity),
            "money" => self.money,
            _ => {
                return field
                    .strip_prefix("stat.")
                    .map(|stat| Argument::Int(self.stat(stat)));
            }
        };
        Some(Argument::UInt(number))
    }

    fn format(&self, text: Text<'_>, id: &str) -> String {
        self.format_with(text, id, false)
    }

    /// A status line's text (IWN-031): as [Self::format], with `{weight}` and `{capacity}` scaled as IWN-008 (Q-2057).
    fn format_line(&self, text: Text<'_>, id: &str) -> String {
        self.format_with(text, id, true)
    }

    fn format_with(&self, text: Text<'_>, id: &str, scaled_weight: bool) -> String {
        if id.is_empty() {
            return String::new();
        }
        let class = self
            .table("classes")
            .and_then(|table| table.get(u32::from(self.character.summary.class)))
            .and_then(|row| match row.get("name") {
                Some(Column::Text(id)) => text.optional_format(id, &[]),
                _ => None,
            });
        let Some(resolved) = text.optional_string(id) else {
            return String::new();
        };
        let (divisor, decimals) = super::core::weight_scale(self.profile);
        let formatter = Formatter::new(resolved.language);
        let formatter = if scaled_weight {
            formatter.with_default_float_precision(decimals)
        } else {
            formatter
        };
        formatter.format(&resolved.text, |field| {
            match (field, scaled_weight) {
                ("class", _) => return Some(Argument::Text(class.as_deref().unwrap_or_default())),
                ("weight", true) => return Some(Argument::Float(f64::from(self.weight) / divisor)),
                ("capacity", true) => return Some(Argument::Float(f64::from(self.capacity) / divisor)),
                _ => {}
            }
            self.argument(field)
        })
    }
}

impl Context for PlayerValues<'_> {
    fn value(&self, field: &str) -> Option<Value<'_>> {
        argument_value(self.argument(field)?)
    }
}

pub(super) fn argument_value(argument: Argument<'_>) -> Option<Value<'_>> {
    Some(match argument {
        Argument::Int(n) => Value::Int(n.into()),
        Argument::UInt(n) | Argument::Shown { number: n, .. } => Value::Int(n.into()),
        Argument::WideUInt(n) => Value::Int(i128::try_from(n).ok()?),
        Argument::Float(n) => Value::Float(n),
        Argument::Text(text) => Value::Name(text),
        Argument::Time(_) | Argument::Blank => return None,
    })
}

pub(super) fn holds(profile: &Profile, condition: &str, ctx: &impl Context) -> bool {
    condition.trim().is_empty()
        || profile
            .item_conditions()
            .get(condition)
            .is_some_and(|condition| condition.evaluate(ctx))
}

/// The `stat.` fields a condition text names, without the prefix (IWN-033).
fn named_stats(condition: &str) -> impl Iterator<Item = &str> {
    let field = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.');
    condition
        .match_indices("stat.")
        .filter(move |(at, _)| !condition[..*at].ends_with(field))
        .map(move |(at, prefix)| {
            let rest = &condition[at + prefix.len()..];
            &rest[..rest.find(|c: char| !field(c)).unwrap_or(rest.len())]
        })
        .filter(|name| !name.is_empty())
}

fn column_id(value: Option<Column<'_>>) -> Option<u16> {
    match value? {
        Column::UInt(id) => u16::try_from(id).ok(),
        _ => None,
    }
}

impl Status {
    pub(crate) fn observe(&mut self, message: &ServerMessage, own: Option<EntityId>) {
        match message {
            ServerMessage::EnterWorld { character, .. } => {
                self.entered = character.stats.iter().map(|stat| (stat.id, stat.value)).collect();
                self.changes.clear();
                self.retest.all = true;
            }
            ServerMessage::LevelChange { id, .. } | ServerMessage::ClassChanged { id, .. }
                if own == Some(*id) =>
            {
                self.retest.all = true;
            }
            ServerMessage::SelfStats { stats, .. } => {
                for stat in stats {
                    let before = self
                        .changes
                        .get(&stat.id)
                        .or_else(|| self.entered.get(&stat.id))
                        .copied()
                        .unwrap_or_default();
                    if before != stat.value {
                        self.retest.stats.insert(stat.id);
                    }
                    self.changes.insert(stat.id, stat.value);
                }
            }
            ServerMessage::ItemResult { seq, .. } if self.pending.is_some_and(|(id, _)| id == *seq) => {
                self.pending = None;
            }
            _ => {}
        }
    }

    pub(crate) fn values<'a>(
        &'a self,
        character: &'a CharacterState,
        tables: &'a BTreeMap<String, Table>,
        profile: &'a Profile,
        money: u64,
        weight: u32,
        capacity: u32,
    ) -> PlayerValues<'a> {
        PlayerValues {
            character,
            tables,
            profile,
            money,
            weight,
            capacity,
            changes: &self.changes,
        }
    }

    pub(crate) fn points(player: &PlayerValues<'_>, profile: &Profile) -> bool {
        profile
            .str("stats.points_stat")
            .and_then(|key| player.stat_ids(key))
            .is_some_and(|(id, _)| player.raw_stat(id) > 0)
    }

    pub(crate) fn clear_request(&mut self, seq: u16) {
        if self.pending.is_some_and(|(id, _)| id == seq) {
            self.pending = None;
        }
    }

    pub(crate) fn timeout(&mut self, now: f64) -> bool {
        if self.pending.is_some_and(|(_, until)| now >= until) {
            self.pending = None;
            return true;
        }
        false
    }

    fn page_id(windows: &Windows, ui: &WindowManager, page: &str) -> Option<WindowId> {
        let id = windows.id(page).or_else(|| ui.named_window(page))?;
        ui.window(id)?.tree.root()?;
        Some(id)
    }

    pub(crate) fn tab(&self) -> Option<&str> {
        self.tab.as_deref()
    }

    pub(crate) fn active_page(&self, windows: &Windows, ui: &WindowManager) -> Option<WindowId> {
        self.m11_page.or_else(|| Self::page_id(windows, ui, self.tab()?))
    }

    pub(crate) fn select_m11_tab(
        &mut self,
        windows: &Windows,
        ui: &mut WindowManager,
        name: &str,
        page: WindowId,
    ) {
        if self.tab.as_deref() != Some(name) {
            if let Some(old) = self.m11_page.take().or_else(|| {
                self.tab
                    .as_deref()
                    .and_then(|tab| Self::page_id(windows, ui, tab))
            }) {
                ui.hide(old);
            }
            self.tab = Some(name.to_owned());
        }
        self.m11_page = Some(page);
        if let Some(frame) = windows.id(FRAME) {
            ui.follow_anchor(page, frame);
            // UIS-020 (Q-2059): the clan tab's page is asked for the mouse as a child of the frame.
            ui.set_mouse_parent(page, Some(frame));
        }
        ui.show(page, true);
    }

    /// Hides the shown tab's page and makes `window` the tab, as a press on its tab control does.
    fn switch_tab(&mut self, windows: &Windows, ui: &mut WindowManager, window: &str) {
        if self.tab.as_deref() != Some(window) {
            if let Some(id) = self.m11_page.take().or_else(|| {
                self.tab
                    .as_deref()
                    .and_then(|old| Self::page_id(windows, ui, old))
            }) {
                ui.hide(id);
            }
            self.tab = Some(window.to_owned());
        }
    }

    /// CSC-025 (Q-2425): selects the tab whose control (or active image) is `control`, as a press on it would, for a
    /// tab of the clan window; false when no tab has it.
    pub(crate) fn select_tab_control(
        &mut self,
        windows: &Windows,
        ui: &mut WindowManager,
        rows: &Rows,
        control: &str,
    ) -> bool {
        let Some(tab) = rows.status_tabs.iter().find(|tab| {
            tab.control.eq_ignore_ascii_case(control)
                || tab
                    .active
                    .as_deref()
                    .is_some_and(|active| active.eq_ignore_ascii_case(control))
        }) else {
            return false;
        };
        self.switch_tab(windows, ui, &tab.window);
        true
    }

    pub(crate) fn pages(&mut self, windows: &Windows, ui: &mut WindowManager, rows: &Rows, nation: u8) {
        let frame = windows.id(FRAME);
        let window = frame.and_then(|id| ui.window(id));
        let showing = window.is_some_and(|window| window.accepts_input());
        if showing && self.tab.is_none() {
            self.tab = Some(PAGE.into());
        }
        if !window.is_some_and(|window| window.visible())
            && let Some(tab) = self.tab.take()
        {
            if let Some(id) = self.m11_page.take().or_else(|| Self::page_id(windows, ui, &tab)) {
                ui.hide(id);
            }
            return;
        }
        let Some(tab) = &self.tab else { return };
        for row in &rows.status_tabs {
            let selected = *tab == row.window;
            let active = row
                .active
                .as_deref()
                .and_then(|name| windows.control(ui, FRAME, name));
            let idle = windows.control(ui, FRAME, &row.control);
            if let Some(tree) = windows
                .id(FRAME)
                .and_then(|id| ui.window_mut(id))
                .map(|w| &mut w.tree)
            {
                // UIS-030A (#234): the look goes with the checked state, so a tab authored as a toggle that a click
                // flipped draws as its tab is. With a second button the shown one of the pair is the selection and
                // neither stays checked; without one the selected tab is checked and every other one cleared.
                if let Some(active) = active {
                    tree.set_hidden(active, !selected);
                    if let Some(node) = tree.node_mut(active) {
                        node.set_checked(false);
                    }
                }
                if let Some(idle) = idle {
                    if active.is_some() {
                        tree.set_hidden(idle, selected);
                    }
                    if let Some(node) = tree.node_mut(idle) {
                        node.set_checked(selected && active.is_none());
                    }
                }
            }
        }
        let id = self
            .m11_page
            .or_else(|| Self::page_id(windows, ui, tab))
            .or_else(|| {
                rows.status_tabs
                    .iter()
                    .any(|row| row.window == *tab)
                    .then(|| ui.create(tab, u32::from(nation)))
                    .flatten()
            });
        if let Some(id) = id.filter(|&id| ui.window(id).is_some_and(|window| window.tree.root().is_some())) {
            if let Some(frame) = frame {
                ui.follow_anchor(id, frame);
                // UIS-020 (Q-2059): a tab's page is asked for the mouse as a child of the frame, so the tab row
                // still works where a page as large as the frame covers it.
                ui.set_mouse_parent(id, Some(frame));
            }
            ui.show(id, true);
        }
    }

    pub(crate) fn activate(
        &mut self,
        windows: &Windows,
        ui: &mut WindowManager,
        rows: &Rows,
        clicked: impl Iterator<Item = NodeId>,
        stat_ids: &BTreeMap<&str, u16>,
    ) -> Option<u16> {
        let frame = windows.id(FRAME)?;
        if !ui.window(frame)?.accepts_input() {
            return None;
        }
        for node in clicked {
            if windows.control(ui, FRAME, "btn_close") == Some(node) {
                ui.hide(frame);
                return None;
            }
            if let Some(tab) = rows.status_tabs.iter().find(|tab| {
                windows.control(ui, FRAME, &tab.control) == Some(node)
                    || tab
                        .active
                        .as_deref()
                        .and_then(|id| windows.control(ui, FRAME, id))
                        == Some(node)
            }) {
                self.switch_tab(windows, ui, &tab.window);
                continue;
            }
            if self.tab.as_deref() == Some(PAGE)
                && self.pending.is_none()
                && let Some(stat) = rows.status_raise.iter().find_map(|raise| {
                    (windows.control(ui, PAGE, &raise.control) == Some(node))
                        .then(|| stat_ids.get(raise.stat.as_str()).copied())
                        .flatten()
                })
            {
                return Some(stat);
            }
        }
        None
    }

    pub(crate) fn spend(&mut self, core: &mut Core, stat: u16, until: f64) -> ClientMessage {
        let seq = core.sequence();
        self.pending = Some((seq, until));
        ClientMessage::SpendStatPoint { seq, stat, points: 1 }
    }

    pub(crate) fn clicked(events: &[UiEvent]) -> impl Iterator<Item = NodeId> + '_ {
        events.iter().filter_map(|event| match event {
            UiEvent::Click { node } => Some(*node),
            _ => None,
        })
    }

    /// IWN-033: tests the warning rows an event since the last call asked for (entry, an own
    /// `LevelChange` or `ClassChanged`, or a `SelfStats` that changed a stat the row's `when` names)
    /// and returns one warning per row whose condition holds. A row fires again at every such test
    /// (Q-1600).
    pub(crate) fn warnings(
        &mut self,
        rows: &Rows,
        text: Text<'_>,
        player: &CharacterState,
        tables: &BTreeMap<String, Table>,
        [money, weight, capacity]: [u64; 3],
        (colour, excluded_zone): (u32, bool),
    ) -> Vec<Warning> {
        let retest = std::mem::take(&mut self.retest);
        if !retest.all && retest.stats.is_empty() {
            return Vec::new();
        }
        let player = self.values(
            player,
            tables,
            text.profile,
            money,
            weight as u32,
            capacity as u32,
        );
        rows.status_warnings
            .iter()
            .enumerate()
            .filter(|(_, warning)| {
                (retest.all
                    || named_stats(&warning.when)
                        .filter_map(|key| player.stat_part_ids(key))
                        .flatten()
                        .flatten()
                        .any(|id| retest.stats.contains(&id)))
                    && !(warning.zone_rule_not && excluded_zone)
                    && holds(text.profile, &warning.when, &player)
            })
            .map(|(row, warning)| {
                let text = player.format(text, &warning.text);
                if warning.open_box {
                    Warning::OkBox { row, text }
                } else {
                    Warning::Line(Line { text, colour })
                }
            })
            .collect()
    }

    pub(crate) fn render(
        &self,
        windows: &Windows,
        ui: &mut WindowManager,
        rows: &Rows,
        text: Text<'_>,
        player: &PlayerValues<'_>,
    ) {
        let Some(id) = windows
            .id(PAGE)
            .filter(|&id| ui.window(id).is_some_and(|window| window.accepts_input()))
        else {
            return;
        };
        for row in &rows.status_lines {
            let id = match &row.text {
                StatusText::Text(id) => id.as_str(),
                StatusText::Rules(rules) => rules
                    .iter()
                    .find(|rule| holds(text.profile, &rule.when, player))
                    .map_or("", |rule| rule.text.as_str()),
            };
            let colour = row
                .colours
                .iter()
                .find(|rule| holds(text.profile, &rule.when, player))
                .map(|rule| rule.colour);
            if let Some(node) = text_node(windows, ui, &row.control, colour) {
                node.text = Some(player.format_line(text, id));
            }
        }
        for row in &rows.status_titles {
            let holds = holds(text.profile, &row.when, player);
            if row.show {
                // IWN-032 (Q-2056): shown only while `when` holds, never recoloured.
                if let Some(node) = windows
                    .control(ui, PAGE, &row.control)
                    .and_then(|node| ui.window_mut(id)?.tree.node_mut(node))
                {
                    node.hidden = !holds;
                }
            } else {
                text_node(windows, ui, &row.control, row.colour.filter(|_| holds));
            }
        }
        let points = Self::points(player, text.profile);
        for row in &rows.status_raise {
            let Some(node) = windows
                .control(ui, PAGE, &row.control)
                .and_then(|node| ui.window_mut(id)?.tree.node_mut(node))
            else {
                continue;
            };
            node.hidden = !points;
            node.disabled = self.pending.is_some() || player.stat_ids(&row.stat).is_none();
            node.button_visual = if node.disabled {
                ButtonVisual::Disabled
            } else {
                ButtonVisual::Blinking
            };
        }
    }

    pub(crate) fn title<'a>(
        windows: &Windows,
        ui: &WindowManager,
        rows: &'a Rows,
        id: WindowId,
        point: CursorPosition,
    ) -> Option<&'a str> {
        if windows.id(PAGE) != Some(id) {
            return None;
        }
        let window = ui.window(id)?;
        rows.status_titles.iter().find_map(|row| {
            let node = windows.control(ui, PAGE, &row.control)?;
            (!row.tooltip.is_empty()
                && window.tree.is_visible(node)
                && window.tree.node(node)?.icon_hit_test(point))
            .then_some(row.tooltip.as_str())
        })
    }
}

fn text_node<'a>(
    windows: &Windows,
    ui: &'a mut WindowManager,
    control: &str,
    colour: Option<u32>,
) -> Option<&'a mut cs_ui::tree::UiNode> {
    use cs_formats::layout::NodeKind;
    let id = windows.id(PAGE)?;
    let node = windows.control(ui, PAGE, control)?;
    let default = ui
        .window(id)?
        .layout_asset()
        .and_then(|asset| ui.layout(asset))
        .and_then(|layout| {
            let path = windows.bindings(PAGE)?.controls.get(control)?.first()?;
            let layout = path
                .iter()
                .try_fold(&layout.root, |root, &index| root.children.get(index))?;
            match &layout.kind {
                NodeKind::Text(spec) => Some(spec.colour),
                _ => None,
            }
        });
    let node = ui.window_mut(id)?.tree.node_mut(node)?;
    if let NodeKind::Text(spec) = &mut node.kind
        && let Some(colour) = colour.or(default)
    {
        spec.colour = colour;
    }
    Some(node)
}

#[cfg(test)]
mod tests {
    use cs_formats::strings::{self, Catalog};
    use cs_profile::{
        MANIFEST_ID, MemorySource,
        engine::{engine_tables, profile_schema},
    };

    use super::*;
    use crate::front::messages::CharacterSummary;

    /// IWN-031 (Q-2057): a status line's `{weight}` and `{capacity}` are divided by `iwn.weight_divisor` and shown with
    /// `iwn.weight_decimals` decimals, as IWN-008's weight text; the other placeholders and a warning's text (IWN-033)
    /// keep the raw values.
    #[test]
    fn iwn_031_status_lines_scale_weight_and_capacity_as_iwn_008() {
        let source = "fx.load = '{weight}/{capacity}'\nfx.hp = '{hp} / {hp_max}'";
        let table = strings::parse_source("en", "fx", source.as_bytes()).unwrap();
        let mut catalog = Catalog::new("en").unwrap();
        catalog
            .insert("strings/en/fx.csstr", strings::write(&table).unwrap())
            .unwrap();
        let profile = |items: &str| {
            let source = MemorySource::new()
                .with(
                    MANIFEST_ID,
                    "name='status-fixture'\nversion='1.0.0'\nprofile_api='3.0'",
                )
                .with("profile/ui/items.toml", items)
                .with(
                    "strings/en/items.toml",
                    "items.cannot_equip = 'Cannot equip'\nitems.destroy_confirm = 'Destroy?'\n\
                     [items.count]\nquantity = 'Quantity'",
                );
            Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
        };
        let character = CharacterState {
            summary: CharacterSummary {
                id: 1,
                name: "Fixture".into(),
                nation: 1,
                race: 1,
                class: 1,
                level: 1,
                zone: 1,
                appearance: vec![],
                equipment: vec![],
            },
            hp: 10,
            hp_max: 20,
            mp: 0,
            mp_max: 0,
            stats: vec![],
            experience: 0,
            experience_next: 0,
            flags: 0,
            social: None,
        };
        let status = Status::default();
        let tables = BTreeMap::new();
        let lines = |items: &str| {
            let profile = profile(items);
            let text = Text {
                profile: &profile,
                catalog: &catalog,
                language: "en",
            };
            let values = status.values(&character, &tables, &profile, 0, 1_234, 5_000);
            [
                values.format_line(text, "fx.load"),
                values.format_line(text, "fx.hp"),
                values.format(text, "fx.load"),
            ]
        };
        assert_eq!(
            lines("[iwn]\nweight_divisor = 10\nweight_decimals = 1"),
            ["123.4/500.0", "10 / 20", "1234/5000"]
        );
        assert_eq!(
            lines("[iwn]\nweight_divisor = 1000\nweight_decimals = 2"),
            ["1.23/5.00", "10 / 20", "1234/5000"]
        );
        assert_eq!(lines(""), ["1234/5000", "10 / 20", "1234/5000"], "the defaults");
    }
}
