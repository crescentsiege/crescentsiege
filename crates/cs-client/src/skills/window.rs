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
    /// SKC-013 (Q-2048): the colour of the flat quad blended over a known icon failing the light check.
    cover: Option<u32>,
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
                    // UIS-030A (#234): the shown tree's tab is checked and every other one cleared, a tab authored as a
                    // toggle that a click flipped included, so exactly the shown one draws pressed; a click on the
                    // shown tab leaves it checked.
                    node.set_checked(Some(tab) == self.tree);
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
            let (asset, cover) = if known {
                (
                    name(row, "icon"),
                    (!context.light(self, row)).then_some(self.settings.disabled_colour),
                )
            } else {
                (self.options.unknown_icon.as_deref(), None)
            };
            self.icons.push(Icon {
                slot,
                skill,
                asset: asset.map(str::to_owned),
                cover,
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
        for icon in &self.icons {
            let (Some(node), Some(id)) = (tree.node(icon.slot), icon.asset.clone()) else {
                continue;
            };
            let rect = node.rect.map(|coord| coord as f32);
            list.quads.push(UiQuad {
                texture: UiTexture::MappedAsset { id, angle: 0.0 },
                rect,
                uv,
                colour: u32::MAX,
                filter: UiFilter::Point,
            });
            // SKC-013 (Q-2048): the cover goes right over its own icon, under the cooldown covers drawn later.
            if let Some(colour) = icon.cover {
                super::hotbar::draw_disabled_cover(list, rect, colour);
            }
        }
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

#[cfg(test)]
mod tests {
    use cs_formats::{
        layout,
        strings::Catalog,
        table::{NoResolver, RowInput, Table, TableBuilder},
    };
    use cs_profile::{
        MANIFEST_ID, MemorySource,
        engine::{engine_tables, items_ui, profile_schema, skills_ui},
    };

    use super::*;
    use crate::{
        front::{
            messages::{CharacterState, CharacterSummary},
            screens::world::WorldPlayer,
        },
        items::core::Player,
    };

    const LAYOUT: &str = "format=1\ndesign_size=[100,100]\n[root]\nkind='window'\nrect=[0,0,100,100]\n\
        [[root.children]]\nid='slot_0'\nkind='area'\narea_kind='fixture'\nrect=[0,0,30,30]\n\
        [[root.children]]\nid='slot_1'\nkind='area'\narea_kind='fixture'\nrect=[30,0,60,30]\n\
        [[root.children]]\nid='slot_2'\nkind='area'\narea_kind='fixture'\nrect=[60,0,90,30]\n";

    /// One draw of the skill window's icons: per quad, the asset (or `solid`), rectangle and colour.
    type Drawn = Vec<(String, [f32; 4], u32)>;

    fn draw_icons(values: &str) -> Result<Drawn, Box<dyn std::error::Error>> {
        let definitions = engine_tables()?;
        let mut trees = TableBuilder::new(definitions.get(TREES).ok_or("missing skill_trees schema")?);
        assert!(trees.push_row(RowInput::new(()).with("id", 1u32).with("label", "skills.tree")));
        let mut skills = TableBuilder::new(definitions.get(SKILLS).ok_or("missing skills schema")?);
        let skill = |id: u32, icon: &str| {
            RowInput::new(())
                .with("id", id)
                .with("name", "skills.fixture")
                .with("icon", icon)
                .with("tree", 1u32)
                .with("order", id as u16)
        };
        for row in [
            // Lit.
            skill(1, "icons/lit.ktx2"),
            // Known, failing the light check's `zone` (the player is in zone 1).
            skill(2, "icons/dark.ktx2").with("zones", vec![5u16]),
            // Not known (level 1 below 99): the unknown icon, never covered.
            skill(3, "icons/hidden.ktx2")
                .with("required", 99u16)
                .with("zones", vec![5u16]),
        ] {
            assert!(skills.push_row(row));
        }
        let tables = BTreeMap::from([
            (
                TREES.to_owned(),
                Table::from_bytes(trees.finish(&NoResolver)?.bytes())?,
            ),
            (
                SKILLS.to_owned(),
                Table::from_bytes(skills.finish(&NoResolver)?.bytes())?,
            ),
        ]);
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='skill-window'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['skills']",
            )
            .with(skills_ui::FILE, values)
            .with("strings/en/skills.toml", "skills.class.offer='Change class?'")
            .with("icons/unknown.ktx2", Vec::<u8>::new());
        let profile = Profile::load(&source, &profile_schema()?, &definitions)?;
        let catalog = Catalog::new("en")?;
        let player = Player::default();
        let rows = items_ui::Rows::from_profile(&profile);
        let options = items_ui::Options::from_profile(&profile);
        let data = Data {
            profile: &profile,
            item_profile: None,
            tables: &tables,
            catalog: &catalog,
            language: "en",
            player: &player,
            rows: &rows,
            options: &options,
        };
        let world = WorldPlayer {
            zone: 1,
            position: [0.0; 3],
            heading: 0.0,
            character: Box::new(CharacterState {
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
                hp: 1,
                hp_max: 1,
                mp: 0,
                mp_max: 0,
                stats: vec![],
                experience: 0,
                experience_next: 1,
                flags: 0,
                social: None,
            }),
            time_of_day: 12.0,
            tick: 0,
            tick_rate: 20,
        };
        let copy = Copy::default();
        let context = rules::Context::new(&data, &copy, &world, None, None, 0, None);
        let layout = layout::read(LAYOUT.as_bytes())?;
        let mut tree = UiTree::new(&layout.root, Default::default());
        let control = |tree: &UiTree, name: &str| tree.find([name]);
        let mut window = SkillWindow::new(&profile, 1, 1);
        window.rebuild(&data);
        window.fill(&mut tree, &control, &context, None);
        let mut list = UiDrawList::default();
        window.draw(&tree, &profile, &mut list);
        Ok(list
            .quads
            .into_iter()
            .map(|quad| {
                let texture = match &quad.texture {
                    UiTexture::Solid => "solid".to_owned(),
                    texture => texture.asset_id().unwrap_or("other").to_owned(),
                };
                (texture, quad.rect, quad.colour)
            })
            .collect())
    }

    /// The renderer's UI blend (src alpha, one minus src alpha) of `cover` over one 8-bit channel `lit`.
    fn blend(cover: u32, lit: u8) -> u8 {
        let alpha = f64::from(cover >> 24) / 255.0;
        let colour = f64::from((cover >> 16) & 0xff);
        (colour * alpha + f64::from(lit) * (1.0 - alpha)).round() as u8
    }

    // SKC-013 (Q-2048): a known icon failing the light check (SKC-045) is drawn lit, then covered by one flat quad
    // of `skills.window.disabled_colour` (default 0xa0282828) over the icon's own rectangle; a lit icon and an
    // unknown one get no cover. Blended, each channel becomes 0.373 × lit + 25.
    #[test]
    fn skc_013_disabled_icon_is_drawn_lit_then_covered_by_a_blended_quad()
    -> Result<(), Box<dyn std::error::Error>> {
        const UNKNOWN: &str = "[window]\nunknown_icon='icons/unknown.ktx2'";
        let lit = [0.0, 0.0, 30.0, 30.0];
        let dark = [30.0, 0.0, 60.0, 30.0];
        let hidden = [60.0, 0.0, 90.0, 30.0];
        let drawn = draw_icons(UNKNOWN)?;
        assert_eq!(
            drawn,
            [
                ("icons/lit.ktx2".to_owned(), lit, u32::MAX),
                ("icons/dark.ktx2".to_owned(), dark, u32::MAX),
                ("solid".to_owned(), dark, 0xa028_2828),
                ("icons/unknown.ktx2".to_owned(), hidden, u32::MAX),
            ]
        );
        let cover = drawn[2].2;
        assert_eq!(
            (blend(cover, 0), blend(cover, 214), blend(cover, 255)),
            (25, 105, 120)
        );

        // An explicit `disabled_colour` is the cover's colour.
        let drawn = draw_icons(&format!("{UNKNOWN}\ndisabled_colour=0x80102030"))?;
        assert_eq!(drawn[1], ("icons/dark.ktx2".to_owned(), dark, u32::MAX));
        assert_eq!(drawn[2], ("solid".to_owned(), dark, 0x8010_2030));
        assert_eq!(drawn.len(), 4);
        Ok(())
    }

    // UIS-030A (#234): a behaviour that draws a button pressed as a selection sets its checked state, whose look comes
    // with it (`UiNode::set_checked`). A pressed look written alone lasts until the next pass, which draws the
    // button's own state: a toggle a click flipped then draws as the click left it. A pressed or normal look written
    // over the state just set cancels what it gave: hover under the pointer, a held press. So every write of a pressed
    // look in the client's sources follows a `set_checked` call in the lines just before it, or is a flash that marks no
    // selection; and no write of a pressed or normal look follows one, unless it is a blink or disabled look's reset.
    #[test]
    fn uis_030a_234_a_pressed_look_comes_with_the_checked_state() {
        // Split, so that this test is not one of the writes it looks for.
        const WRITE: &str = concat!("button_visual", " =");
        const PRESSED: &str = concat!("ButtonVisual::", "Pressed");
        const NORMAL: &str = concat!("ButtonVisual::", "Normal");
        const CHECKED: &str = concat!("set_checked", "(");
        // Pictures alternated over time that mark no selection.
        const FLASHES: &[&str] = &["m11/whispers.rs"];
        // Looks that are the behaviour's own (UIS-030A): a statement naming one resets a blink or a disabled look.
        const OWN: &[&str] = &[
            concat!("ButtonVisual::", "Blinking"),
            concat!("ButtonVisual::", "Disabled"),
        ];
        fn scan(dir: &std::path::Path, found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    scan(&path, found);
                    continue;
                }
                if path.extension().is_none_or(|extension| extension != "rs")
                    || FLASHES.iter().any(|flash| path.ends_with(flash))
                {
                    continue;
                }
                let source = std::fs::read_to_string(&path).unwrap();
                for (at, _) in source.match_indices(WRITE) {
                    let rest = &source[at + WRITE.len()..];
                    if rest.starts_with('=') {
                        continue;
                    }
                    let statement = &rest[..rest.find(';').unwrap_or(rest.len())];
                    let before = &source[..at];
                    let from = before.rmatch_indices('\n').nth(6).map_or(0, |(line, _)| line);
                    let checked = before[from..].contains(CHECKED);
                    let place = format!("{}:{}", path.display(), before.lines().count());
                    if statement.contains(PRESSED) && !checked {
                        found.push(format!("{place} (pressed without the checked state)"));
                    } else if checked
                        && (statement.contains(PRESSED) || statement.contains(NORMAL))
                        && !OWN.iter().any(|own| statement.contains(own))
                    {
                        found.push(format!("{place} (written over the checked state)"));
                    }
                }
            }
        }
        let mut found = Vec::new();
        scan(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        );
        assert!(
            found.is_empty(),
            "a pressed look written without the checked state, or a look written over it (use UiNode::set_checked \
             alone): {found:?}"
        );
    }
}
