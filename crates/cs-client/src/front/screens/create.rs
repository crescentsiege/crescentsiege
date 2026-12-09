//! Character creation overlay (GST-110 to GST-123).

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use cs_engine::{
    assets::{Assets, LOAD_TIMEOUT, ReleaseProfile, Result},
    capture::model::{ClipRef, Play},
    front_scene::{SelectScene, SelectSlot},
    scene::{
        Character, Object, Placement, Preview,
        character::{AnimationSource, CharacterAction, PoseRequest},
    },
};
use cs_formats::{
    character::{Skeleton, descriptor},
    layout::{ButtonMode, NodeKind},
    strings::player::NameRule,
    table::{KeyRef, RowRef, Value},
};
use cs_profile::{
    Profile, ProfileValue, SourceError, TableOpenError,
    engine::{
        fonts,
        front::{self, CreationRow, CreationTables},
        items::ItemAudience,
        looks,
    },
};
use cs_ui::{
    NodeId, UiEvent, UiFrame, controls::ControlState, input::CursorPosition, tree::UiTree, windows::WindowId,
};

use cs_world::{
    animation::{Action, ActionBindings, CharacterKind},
    items::{ItemCatalog, SlotRole, outfit::Outfit},
    looks::{Appearance, LookSource, LooksError, LooksTable},
};

use crate::front::{
    FrontRuntime, ScreenAction,
    messages::{CharacterSummary, ClientMessage, CreateResult, SessionRole, StatPoints},
};

const CREATE: &str = "character_create";

pub(in crate::front) struct CreateDraft {
    slot: u8,
    race: Option<u16>,
    class: Option<u16>,
    face: u16,
    hair: u16,
    points: BTreeMap<u16, u16>,
    name: String,
    ui: CreateUi,
    cursor: Option<CursorPosition>,
    preview_revision: u64,
    controls_dirty: bool,
}

#[derive(Default)]
struct CreateUi {
    window: Option<WindowId>,
    races: Vec<RaceButton>,
    classes: Vec<ClassButton>,
    stats: Vec<Stat>,
    buttons: Vec<(NodeId, ScreenAction)>,
    name: Option<NodeId>,
    description: Option<NodeId>,
    points: Option<NodeId>,
    slide: Slide,
}

struct RaceButton {
    id: u16,
    node: Option<NodeId>,
    shown: bool,
}

struct ClassButton {
    id: Option<u16>,
    node: Option<NodeId>,
    disabled: Option<NodeId>,
}

struct Stat {
    id: u16,
    order: u32,
    value: Option<NodeId>,
    plain: Option<NodeId>,
    favoured: Option<NodeId>,
    area: Option<NodeId>,
}

impl FrontRuntime {
    pub(super) fn open_create(&mut self) {
        self.hide_select_bar();
        let window = self.open_window(CREATE, false, true);
        let ui = self.bind_create(window);
        if let Some(window) = window.and_then(|id| self.ui.windows.window_mut(id)) {
            window.tree.focus_entry(ui.name);
        }
        self.create = Some(CreateDraft {
            slot: self.select_slot,
            race: None,
            class: None,
            face: 0,
            hair: 0,
            points: BTreeMap::new(),
            name: String::new(),
            ui,
            cursor: None,
            preview_revision: 0,
            controls_dirty: true,
        });
        self.sync_create(0.0, false);
    }

    fn bind_create(&mut self, window: Option<WindowId>) -> CreateUi {
        let tables = &self.content.profile.front_data().creation;
        let nation = self.cursor_nation();
        let races: Vec<_> = tables
            .race_ids()
            .into_iter()
            .filter_map(|race| {
                Some((
                    u16::try_from(race).ok()?,
                    race_nation(tables, race) == Some(nation),
                ))
            })
            .collect();
        let slots: BTreeSet<_> = tables.table("classes").map_or_else(
            || BTreeSet::from([1]),
            |table| {
                table
                    .rows()
                    .filter_map(|row| number(row, "create_slot"))
                    .collect()
            },
        );
        let classes: Vec<_> = slots
            .into_iter()
            .map(|slot| {
                let id = tables
                    .class_for_slot(nation, slot)
                    .and_then(|id| u16::try_from(id).ok());
                (slot, id)
            })
            .collect();
        let stats: Vec<_> = tables
            .table("creation_stats")
            .into_iter()
            .flat_map(|table| table.rows())
            .filter_map(|row| {
                let (KeyRef::U32(id), Value::Str(key)) = (row.key(), row.get("ui_key")?) else {
                    return None;
                };
                Some((u16::try_from(id).ok()?, key.to_owned(), number(row, "order")?))
            })
            .collect();
        let mut slide = Slide::from_profile(&self.content.profile);
        let name_rule = fonts::name_rule(&self.content.profile);
        let mut resolve = |role: &str| window.and_then(|id| self.control(id, role));
        let mut ui = CreateUi {
            window,
            name: resolve("name"),
            description: resolve("description"),
            points: resolve("points"),
            ..CreateUi::default()
        };
        for (role, action) in [
            ("create", ScreenAction::CreateSubmit),
            ("cancel", ScreenAction::CreateCancel),
            ("face_prev", ScreenAction::CreatePreviousFace),
            ("face_next", ScreenAction::CreateNextFace),
            ("hair_prev", ScreenAction::CreatePreviousHair),
            ("hair_next", ScreenAction::CreateNextHair),
        ] {
            if let Some(node) = resolve(role) {
                ui.buttons.push((node, action));
            }
        }
        for (id, shown) in races {
            ui.races.push(RaceButton {
                id,
                shown,
                node: resolve(&format!("race_button.{id}")),
            });
        }
        for (slot, id) in classes {
            ui.classes.push(ClassButton {
                id,
                node: resolve(&format!("class_button.{slot}")),
                disabled: resolve(&format!("class_disabled.{slot}")),
            });
        }
        for (id, key, order) in stats {
            ui.stats.push(Stat {
                id,
                order,
                value: resolve(&format!("stat_value.{key}")),
                plain: resolve(&format!("stat_plain.{key}")),
                favoured: resolve(&format!("stat_favoured.{key}")),
                area: resolve(&format!("stat_area.{key}")),
            });
            for (role, action) in [
                ("stat_down", ScreenAction::CreateReturnPoint { stat: id }),
                ("stat_up", ScreenAction::CreateSpendPoint { stat: id }),
            ] {
                if let Some(node) = resolve(&format!("{role}.{key}")) {
                    ui.buttons.push((node, action));
                }
            }
        }
        ui.stats.sort_by_key(|stat| stat.order);
        for group in &mut slide.groups {
            group.node = resolve(&group.role);
        }
        ui.slide = slide;
        if let Some(node) = window
            .and_then(|id| self.ui.windows.window_mut(id))
            .and_then(|window| window.tree.node_mut(ui.name?))
            && let (NodeKind::Entry(spec), ControlState::Entry(entry)) = (&mut node.kind, &mut node.control)
        {
            spec.max_bytes = spec
                .max_bytes
                .min(u16::try_from(name_rule.max_bytes).unwrap_or(u16::MAX));
            entry.set_max_graphemes(Some(name_rule.max_graphemes));
            node.text = Some(String::new());
        }
        ui
    }

    pub(in crate::front) fn create_input(&mut self, frame: &UiFrame) {
        let Some(draft) = &mut self.create else { return };
        draft.cursor = frame.input.cursor;
        if !self.boxes.is_empty() {
            return;
        }
        let Some(window) = draft.ui.window.and_then(|id| self.ui.windows.window(id)) else {
            return;
        };
        for event in &frame.events {
            match *event {
                UiEvent::Click { node } if window.tree.is_visible(node) => {
                    if let Some(action) = draft.ui.button_action(node) {
                        self.actions.push_back(action);
                    }
                }
                UiEvent::TextChanged { node } if draft.ui.name == Some(node) => {
                    if let Some(text) = window.tree.node(node).and_then(|node| node.text.as_ref()) {
                        draft.name.clone_from(text);
                    }
                }
                UiEvent::Submit { node } if draft.ui.name == Some(node) => {
                    self.actions.push_back(ScreenAction::CreateSubmit);
                }
                _ => {}
            }
        }
        self.sync_create(0.0, false);
    }

    pub(in crate::front) fn create_action(&mut self, action: ScreenAction) -> bool {
        use ScreenAction::*;
        match action {
            CreateCancel => {
                self.close_create();
                return true;
            }
            CreateSubmit => return self.submit_create(),
            _ => {}
        }
        let Some(draft) = &mut self.create else {
            return false;
        };
        let tables = &self.content.profile.front_data().creation;
        match action {
            CreateChooseRace { race } if draft.race_shown(race) => {
                draft.race = Some(race);
                draft.class = None;
                draft.hair = 0;
                draft.points.clear();
                draft.clamp_appearance(tables);
            }
            CreateChooseClass { class } if draft.class_allowed(tables, class) => {
                draft.class = Some(class);
                draft.hair = 0;
                draft.points.clear();
                draft.preview_revision += 1;
            }
            CreateSpendPoint { stat } if draft.has_stat(stat) => {
                if draft.points_left(tables) != 0 {
                    *draft.points.entry(stat).or_default() += 1;
                }
            }
            CreateReturnPoint { stat } if draft.has_stat(stat) => {
                if let Some(points) = draft.points.get_mut(&stat) {
                    *points = points.saturating_sub(1);
                }
            }
            CreatePreviousFace => draft.face = draft.face.saturating_sub(1),
            CreateNextFace => draft.face = (draft.face + 1).min(draft.face_max(tables)),
            CreatePreviousHair => draft.hair = draft.hair.saturating_sub(1),
            CreateNextHair => draft.hair = (draft.hair + 1).min(draft.hair_max(tables)),
            CreateSetName { name } => draft.name = name,
            CreateSet {
                race,
                class,
                face,
                hair,
                points,
                name,
            } => {
                draft.race = (race != 0 && draft.race_shown(race)).then_some(race);
                draft.class = (class != 0 && draft.class_allowed(tables, class)).then_some(class);
                draft.face = face;
                draft.hair = hair;
                draft.clamp_appearance(tables);
                draft.name = name;
                draft.points.clear();
                let points: BTreeMap<_, _> = points.into_iter().map(|stat| (stat.id, stat.points)).collect();
                let mut remaining = draft.points_left(tables);
                for stat in &draft.ui.stats {
                    let spent = points.get(&stat.id).copied().unwrap_or_default().min(remaining);
                    draft.points.insert(stat.id, spent);
                    remaining -= spent;
                }
            }
            _ => return false,
        }
        draft.controls_dirty = true;
        if let Some(node) = draft
            .ui
            .window
            .and_then(|id| self.ui.windows.window_mut(id))
            .and_then(|window| window.tree.node_mut(draft.ui.name?))
            && node.text.as_deref() != Some(&draft.name)
        {
            node.text = Some(draft.name.clone());
        }
        true
    }

    fn submit_create(&mut self) -> bool {
        let Some(draft) = &self.create else { return false };
        let profile = &self.content.profile;
        let rule = fonts::name_rule(profile);
        let name = NameRule::normalize(&draft.name);
        let tables = &profile.front_data().creation;
        let failed = profile
            .list("front.create.checks")
            .unwrap_or_default()
            .iter()
            .find_map(|check| {
                let ProfileValue::Str(check) = check else {
                    return None;
                };
                Some(match check.as_str() {
                    "name_empty" if name.is_empty() => "create.name_empty",
                    "name_charset" if !name.is_empty() && !rule.charset_ok(&name) => "create.name_charset",
                    "name_forbidden" if rule.is_forbidden(&name) => "create.name_forbidden",
                    "name_blocked"
                        if self
                            .content
                            .name_filter
                            .is_blocked(fonts::NameUse::Character, &name) =>
                    {
                        "create.name_blocked"
                    }
                    "name_length" if !name.is_empty() && !rule.length_ok(&name) => "create.name_length",
                    "race_unset" if draft.race.is_none() => "create.race_unset",
                    "class_unset" if draft.class.is_none() => "create.class_unset",
                    "points_left" if draft.points_left(tables) != 0 => "create.points_left",
                    _ => return None,
                })
            });
        if let Some(role) = failed {
            self.post_box(role, &[]);
            return true;
        }
        self.create_pending = Some(draft.slot);
        self.ui_enabled = false;
        let _ = self.queue_front(
            SessionRole::World,
            ClientMessage::CreateCharacter {
                slot: draft.slot,
                name,
                nation: u8::try_from(self.cursor_nation()).unwrap_or_default(),
                race: draft.race.unwrap_or_default(),
                class: draft.class.unwrap_or_default(),
                appearance: vec![draft.face, draft.hair],
                stats: draft
                    .ui
                    .stats
                    .iter()
                    .map(|stat| StatPoints {
                        id: stat.id,
                        points: draft.spent(stat.id),
                    })
                    .collect(),
            },
        );
        true
    }

    pub(in crate::front) fn create_result(
        &mut self,
        result: CreateResult,
        summary: Option<CharacterSummary>,
    ) {
        let Some(slot) = self.create_pending.take() else {
            return;
        };
        self.ui_enabled = true;
        if result == CreateResult::Ok
            && let Some(target) = self.slots.get_mut(usize::from(slot))
            && let Some(summary) = summary
        {
            *target = Some(summary);
            self.close_create();
        } else {
            self.post_box(
                match result {
                    CreateResult::NameTaken => "create.name_taken",
                    CreateResult::NameInvalid => "create.name_invalid",
                    CreateResult::SlotUsed => "create.slot_used",
                    CreateResult::NotAllowed => "create.not_allowed",
                    CreateResult::Ok | CreateResult::Other => "create.refused",
                },
                &[],
            );
        }
    }

    fn close_create(&mut self) {
        self.close_window(CREATE);
        self.create = None;
        self.show_select_bar();
        self.refresh_select_labels();
    }

    pub(super) fn tick_create(&mut self) {
        self.sync_create(self.time.dt, true);
    }

    fn sync_create(&mut self, dt: f32, advance: bool) {
        let viewport = self.ui.windows.viewport();
        let nation = self.cursor_nation();
        let Some(draft) = &mut self.create else { return };
        let Some(window_id) = draft.ui.window else { return };
        let focused = self.ui.windows.focused_target() == Some(window_id) && self.boxes.is_empty();
        let Some(window) = self.ui.windows.window_mut(window_id) else {
            return;
        };
        let tree = &mut window.tree;
        let profile = &self.content.profile;
        let tables = &profile.front_data().creation;
        draft
            .ui
            .slide
            .place(tree, viewport, dt, advance, self.capture_create_slide_end);
        if focused && tree.focused_entry().is_none() {
            tree.focus_entry(draft.ui.name);
        }

        if draft.controls_dirty {
            draft.sync_controls(tree, tables);
            draft.controls_dirty = false;
        }
        draft.sync_description(tree, nation, &self.content, &self.options.language);
    }

    #[cfg(feature = "dev")]
    pub(crate) fn require_capture_create_slide_end(&self) -> Result<()> {
        if let Some(counter) = self.capture_create_slide_end {
            let slide = &self
                .create
                .as_ref()
                .ok_or("create slide state needs an open create screen")?
                .ui
                .slide;
            if !slide.finished || f64::from(slide.progress.floor()) != f64::from(counter) {
                return Err(
                    format!("create slide did not finish at counter {counter} by the capture frame").into(),
                );
            }
        }
        Ok(())
    }

    #[cfg(feature = "dev")]
    pub fn draw_held_create_slide(
        &mut self,
        lead_x: i32,
        counter: Option<u32>,
        draw: &mut cs_ui::draw::UiDrawList,
    ) -> Result<()> {
        let viewport = self.ui.windows.viewport();
        let nation = self.cursor_nation();
        let draft = self
            .create
            .as_ref()
            .ok_or("create slide state needs an open create screen")?;
        let window = draft
            .ui
            .window
            .ok_or("create slide state needs the character_create window")?;
        let tree = &mut self
            .ui
            .windows
            .window_mut(window)
            .ok_or("missing create window")?
            .tree;
        let slide = &draft.ui.slide;
        let groups = slide.geometry(tree);
        let lead = slide
            .lead(&groups)
            .ok_or("create slide lead path did not resolve")?;
        let progress = match counter {
            Some(counter) if (counter as f32) >= lead.travel => counter as f32,
            Some(_) => return Err("create_slide.counter must reach the lead group's travel".into()),
            None => {
                let offset = match lead.group.edge {
                    Edge::Left => lead_x as f32 + lead.extent,
                    Edge::Right => viewport[0] as f32 - lead_x as f32,
                    Edge::Bottom => return Err("create_slide.lead_x requires a horizontal lead group".into()),
                };
                if !(0.0..=lead.travel).contains(&offset) {
                    return Err("create_slide.lead_x is outside the lead group's travel".into());
                }
                offset
            }
        };
        let held = slide.positions(&groups, viewport, tree.scale().factor(), progress);
        let mut saved = Vec::new();
        for (id, position) in held {
            if let Some(node) = tree.node(id) {
                let [left, top, _, _] = node.rect;
                saved.push((id, [left, top]));
                move_group(tree, id, position);
            }
        }
        draft.sync_description(tree, nation, &self.content, &self.options.language);
        self.draw_ui(draw);
        if let (Some(draft), Some(window)) = (self.create.as_ref(), self.ui.windows.window_mut(window)) {
            for (id, position) in saved.into_iter().rev() {
                move_group(&mut window.tree, id, position);
            }
            draft.sync_description(&mut window.tree, nation, &self.content, &self.options.language);
        }
        Ok(())
    }
}

impl CreateUi {
    fn button_action(&self, node: NodeId) -> Option<ScreenAction> {
        self.buttons
            .iter()
            .find(|(id, _)| *id == node)
            .map(|(_, action)| action.clone())
            .or_else(|| {
                self.races
                    .iter()
                    .find(|race| race.node == Some(node))
                    .map(|race| ScreenAction::CreateChooseRace { race: race.id })
            })
            .or_else(|| {
                let class = self.classes.iter().find(|class| class.node == Some(node))?.id?;
                Some(ScreenAction::CreateChooseClass { class })
            })
    }
}

impl CreateDraft {
    fn sync_controls(&self, tree: &mut UiTree, tables: &CreationTables) {
        let row = self.row(tables);
        let favoured = self
            .class
            .and_then(|id| table_row(tables, "classes", u32::from(id))?.get("favoured"));
        for race in &self.ui.races {
            show(tree, race.node, race.shown);
            radio(tree, race.node, self.race == Some(race.id));
        }
        for class in &self.ui.classes {
            let allowed = self.race.is_none() || class.id.is_some_and(|id| self.class_allowed(tables, id));
            show(tree, class.node, allowed);
            show(tree, class.disabled, !allowed);
            radio(tree, class.node, class.id.is_some() && class.id == self.class);
        }
        for (index, stat) in self.ui.stats.iter().enumerate() {
            let favoured =
                matches!(&favoured, Some(Value::List(ids)) if ids.contains(&Value::UInt(u64::from(stat.id))));
            show(tree, stat.favoured, favoured);
            show(tree, stat.plain, !favoured);
            set_text(
                tree,
                stat.value,
                row.as_ref()
                    .and_then(|row| row.base.get(index))
                    .map_or_else(String::new, |base| {
                        (i64::from(*base) + i64::from(self.spent(stat.id))).to_string()
                    }),
            );
        }
        set_text(
            tree,
            self.ui.points,
            row.as_ref().map_or_else(String::new, |row| {
                row.points.saturating_sub(self.total_spent()).to_string()
            }),
        );
    }

    fn race_shown(&self, id: u16) -> bool {
        self.ui.races.iter().any(|race| race.id == id && race.shown)
    }

    fn class_allowed(&self, tables: &CreationTables, id: u16) -> bool {
        self.race
            .is_some_and(|race| tables.creation(u32::from(race), u32::from(id)).is_some())
            && self.ui.classes.iter().any(|class| class.id == Some(id))
    }

    fn effective_class(&self, tables: &CreationTables) -> Option<u16> {
        self.class
            .or_else(|| u16::try_from(tables.default_class(u32::from(self.race?))?).ok())
    }

    fn row(&self, tables: &CreationTables) -> Option<CreationRow> {
        tables.creation(u32::from(self.race?), u32::from(self.effective_class(tables)?))
    }

    fn has_stat(&self, id: u16) -> bool {
        self.ui.stats.iter().any(|stat| stat.id == id)
    }

    fn spent(&self, id: u16) -> u16 {
        self.points.get(&id).copied().unwrap_or_default()
    }

    fn total_spent(&self) -> u16 {
        self.points.values().copied().sum()
    }

    fn points_left(&self, tables: &CreationTables) -> u16 {
        self.row(tables)
            .map_or(0, |row| row.points.saturating_sub(self.total_spent()))
    }

    fn face_max(&self, tables: &CreationTables) -> u16 {
        self.appearance_max(tables, "face_count")
    }

    fn hair_max(&self, tables: &CreationTables) -> u16 {
        self.appearance_max(tables, "hair_count")
    }

    fn appearance_max(&self, tables: &CreationTables, field: &str) -> u16 {
        self.race
            .and_then(|race| number(table_row(tables, "races", u32::from(race))?, field))
            .and_then(|count| u16::try_from(count).ok())
            .unwrap_or_default()
            .saturating_sub(1)
    }

    fn clamp_appearance(&mut self, tables: &CreationTables) {
        self.face = self.face.min(self.face_max(tables));
        self.hair = self.hair.min(self.hair_max(tables));
    }

    fn sync_description(
        &self,
        tree: &mut UiTree,
        nation: u32,
        content: &crate::front::FrontContent,
        language: &str,
    ) {
        let description = self.description(&content.profile.front_data().creation, tree, nation);
        if let Some(node) = self.ui.description.and_then(|id| tree.node_mut(id)) {
            node.text = Some(description.map_or_else(String::new, |id| content.format(language, id, &[])));
            if let NodeKind::Text(spec) = &mut node.kind {
                spec.colour = content
                    .profile
                    .int("front.create.help_colour")
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(0xffff_ff00);
            }
        }
    }

    fn description<'a>(&self, tables: &'a CreationTables, tree: &UiTree, nation: u32) -> Option<&'a str> {
        let text = |table, id, col| match table_row(tables, table, id)?.get(col)? {
            Value::Text(id) => Some(id),
            _ => None,
        };
        if let Some(cursor) = self.cursor {
            let visible = |id: Option<NodeId>| id.is_some_and(|id| tree.is_visible(id));
            let contains = |id: Option<NodeId>| {
                id.and_then(|id| tree.node(id))
                    .is_some_and(|node| node.hit_test(cursor))
            };
            let hits = |id| visible(id) && contains(id);
            if let Some(race) = self.ui.races.iter().find(|race| hits(race.node)) {
                return text("races", u32::from(race.id), "help");
            }
            if let Some(class) = self.ui.classes.iter().find(|class| {
                class.id.is_some()
                    && (visible(class.node) || visible(class.disabled))
                    && contains(class.node.or(class.disabled))
            }) {
                return class.id.and_then(|id| text("classes", u32::from(id), "help"));
            }
            if let Some(stat) = self.ui.stats.iter().find(|stat| hits(stat.area)) {
                return text("creation_stats", u32::from(stat.id), "help");
            }
        }
        self.class
            .and_then(|class| text("classes", u32::from(class), "help"))
            .or_else(|| self.race.and_then(|race| text("races", u32::from(race), "help")))
            .or_else(|| text("nations", nation, "create_text"))
    }
}

fn table_row<'a>(tables: &'a CreationTables, table: &str, id: u32) -> Option<RowRef<'a>> {
    tables.table(table)?.get(id)
}

fn number(row: RowRef<'_>, field: &str) -> Option<u32> {
    let Value::UInt(value) = row.get(field)? else {
        return None;
    };
    u32::try_from(value).ok()
}

fn race_nation(tables: &CreationTables, race: u32) -> Option<u32> {
    if tables.table("races").is_none() && race == front::DEFAULT_RACE {
        Some(front::DEFAULT_NATION)
    } else {
        number(table_row(tables, "races", race)?, "nation")
    }
}

fn show(tree: &mut UiTree, node: Option<NodeId>, visible: bool) {
    if let Some(node) = node {
        tree.set_hidden(node, !visible);
    }
}

fn radio(tree: &mut UiTree, node: Option<NodeId>, selected: bool) {
    if let Some(node) = node.and_then(|id| tree.node_mut(id))
        && let (NodeKind::Button { mode, .. }, ControlState::Button(button)) =
            (&mut node.kind, &mut node.control)
    {
        // The draft owns the radio state even when the authored button is a toggle.
        *mode = ButtonMode::Push;
        button.set_checked(selected);
    }
}

fn set_text(tree: &mut UiTree, node: Option<NodeId>, value: String) {
    if let Some(node) = node.and_then(|id| tree.node_mut(id)) {
        node.text = Some(value);
    }
}

#[derive(Default)]
struct Slide {
    groups: Vec<SlideGroup>,
    lead: String,
    speed: f32,
    min_step: f32,
    progress: f32,
    finished: bool,
}

struct SlideGroup {
    role: String,
    edge: Edge,
    margin: f32,
    cross_margin: f64,
    follows: Option<String>,
    node: Option<NodeId>,
}

#[derive(Clone, Copy)]
enum Edge {
    Left,
    Right,
    Bottom,
}

impl Slide {
    fn from_profile(profile: &Profile) -> Self {
        let groups = profile
            .structured_file(front::FRONT_FILE)
            .and_then(|doc| doc.get("create")?.get("slide")?.get("groups")?.as_array())
            .map_or_else(
                || {
                    vec![
                        SlideGroup::new("race_group", "left", 50.0, 30.0, "own"),
                        SlideGroup::new("class_group", "right", 50.0, 30.0, "own"),
                        SlideGroup::new("name_group", "bottom", 30.0, 30.0, "with:class_group"),
                    ]
                },
                |rows| {
                    rows.iter()
                        .filter_map(|row| {
                            let margin = row.get("margin")?;
                            let cross_margin = row.get("cross_margin").and_then(|value| {
                                value.as_float().or_else(|| value.as_integer().map(|v| v as f64))
                            });
                            Some(SlideGroup::new(
                                row.get("group")?.as_str()?,
                                row.get("from")?.as_str()?,
                                margin
                                    .as_float()
                                    .or_else(|| margin.as_integer().map(|v| v as f64))?,
                                cross_margin.unwrap_or(30.0),
                                row.get("pace")?.as_str()?,
                            ))
                        })
                        .collect()
                },
            );
        Self {
            groups,
            lead: profile
                .str("front.create.slide.lead")
                .unwrap_or("race_group")
                .to_owned(),
            speed: profile.float("front.create.slide.speed").unwrap_or(1300.0) as f32,
            min_step: profile.float("front.create.slide.min_step").unwrap_or(2.0) as f32,
            ..Self::default()
        }
    }

    fn geometry<'a>(&'a self, tree: &UiTree) -> Vec<SlideGeometry<'a>> {
        self.groups
            .iter()
            .filter_map(|group| {
                let id = group.node?;
                let [left, top, right, bottom] = tree.node(id)?.rect;
                let width = right.saturating_sub(left);
                let height = bottom.saturating_sub(top);
                let extent = match group.edge {
                    Edge::Left | Edge::Right => width,
                    Edge::Bottom => height,
                } as f32;
                Some(SlideGeometry {
                    group,
                    id,
                    width,
                    height,
                    extent,
                    travel: extent + group.margin,
                })
            })
            .collect()
    }

    fn lead<'a>(&self, groups: &'a [SlideGeometry<'_>]) -> Option<&'a SlideGeometry<'a>> {
        groups.iter().find(|geometry| geometry.group.role == self.lead)
    }

    fn place(&mut self, tree: &mut UiTree, viewport: [u32; 2], dt: f32, advance: bool, end: Option<u32>) {
        let groups = self.geometry(tree);
        let Some(lead) = self.lead(&groups) else { return };
        let (mut progress, mut finished) = (self.progress, self.finished);
        if advance && !finished {
            let ease = if lead.extent > 0.0 {
                (lead.extent - progress) / lead.extent
            } else {
                0.0
            };
            progress += self.min_step.max(ease * (dt * self.speed));
            finished = progress.floor() >= lead.travel;
            if finished
                && let Some(counter) = end
                && (counter as f32) >= lead.travel
            {
                progress = counter as f32;
            }
        }
        for (id, position) in self.positions(&groups, viewport, tree.scale().factor(), progress) {
            move_group(tree, id, position);
        }
        self.progress = progress;
        self.finished = finished;
    }

    fn positions(
        &self,
        groups: &[SlideGeometry<'_>],
        [width, height]: [u32; 2],
        scale: f64,
        progress: f32,
    ) -> Vec<(NodeId, [i32; 2])> {
        let width = width.min(i32::MAX as u32) as i32;
        let height = height.min(i32::MAX as u32) as i32;
        groups
            .iter()
            .filter_map(|geometry| {
                let group = geometry.group;
                let travel = geometry.travel;
                let movement = if let Some(follows) = &group.follows {
                    let leader = groups.iter().find(|other| other.group.role == *follows)?;
                    if leader.travel > 0.0 {
                        (travel * progress / leader.travel).floor().min(travel)
                    } else {
                        travel
                    }
                } else {
                    progress.floor().min(travel)
                } as i32;
                let cross_margin = (group.cross_margin * scale).round() as i32;
                let cross_y = height
                    .saturating_sub(geometry.height)
                    .saturating_sub(cross_margin);
                let position = match group.edge {
                    Edge::Left => [movement.saturating_sub(geometry.width), cross_y],
                    Edge::Right => [width.saturating_sub(movement), cross_y],
                    Edge::Bottom => [
                        width.saturating_sub(geometry.width).div_euclid(2),
                        height.saturating_sub(movement),
                    ],
                };
                Some((geometry.id, position))
            })
            .collect()
    }
}

struct SlideGeometry<'a> {
    group: &'a SlideGroup,
    id: NodeId,
    width: i32,
    height: i32,
    extent: f32,
    travel: f32,
}

impl SlideGroup {
    fn new(role: &str, edge: &str, margin: f64, cross_margin: f64, pace: &str) -> Self {
        Self {
            role: role.to_owned(),
            edge: match edge {
                "left" => Edge::Left,
                "right" => Edge::Right,
                _ => Edge::Bottom,
            },
            margin: margin as f32,
            cross_margin,
            follows: pace.strip_prefix("with:").map(str::to_owned),
            node: None,
        }
    }
}

fn move_group(tree: &mut UiTree, id: NodeId, [x, y]: [i32; 2]) {
    let Some(node) = tree.node(id) else { return };
    let [left, top, _, _] = node.rect;
    let offset = [x.saturating_sub(left), y.saturating_sub(top)];
    if offset != [0, 0] {
        translate_group(tree, id, offset);
    }
}

fn translate_group(tree: &mut UiTree, id: NodeId, [x, y]: [i32; 2]) {
    let Some(node) = tree.node_mut(id) else { return };
    fn shift([left, top, right, bottom]: [i32; 4], x: i32, y: i32) -> [i32; 4] {
        [
            left.saturating_add(x),
            top.saturating_add(y),
            right.saturating_add(x),
            bottom.saturating_add(y),
        ]
    }
    node.rect = shift(node.rect, x, y);
    node.hit = node.hit.map(|rect| shift(rect, x, y));
    node.drag = node.drag.map(|rect| shift(rect, x, y));
    for child in node.children().to_vec() {
        translate_group(tree, child, [x, y]);
    }
}

/// Owns the dressing data for the current GST-120 actor. The select scene owns its GPU model.
#[derive(Debug, Default)]
pub struct CreatePreview {
    key: Option<PreviewKey>,
    appearance: [u16; 2],
    catalog: Option<PreviewCatalog>,
    dressing: Option<PreviewDressing>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PreviewKey {
    slot: u8,
    race: u16,
    class: u16,
    revision: u64,
    window: Option<WindowId>,
}

#[derive(Debug)]
struct PreviewCatalog {
    looks: LooksTable,
    items: ItemCatalog,
    bindings: ActionBindings,
}

#[derive(Debug)]
struct PreviewDressing {
    look: u32,
    descriptor: descriptor::Character,
    skeleton: Skeleton,
    equipment: Vec<(u8, u32)>,
}

impl CreatePreview {
    /// Update the actor after a front frame and before drawing. Use a fresh instance for a new
    /// select scene. Capture hosts can phase the preview loop when first building the actor.
    pub fn update(
        &mut self,
        front: &FrontRuntime,
        scene: &mut SelectScene,
        assets: &mut Assets,
        step: Duration,
        loop_phase: f64,
    ) -> Result<()> {
        let tables = &front.content.profile.front_data().creation;
        let selected = front.create.as_ref().and_then(|draft| {
            Some((
                PreviewKey {
                    slot: draft.slot,
                    race: draft.race?,
                    class: draft.effective_class(tables)?,
                    revision: draft.preview_revision,
                    window: draft.ui.window,
                },
                [draft.face, draft.hair],
            ))
        });
        let Some((key, appearance)) = selected else {
            if self.key.take().is_some() {
                scene.set_create_preview(assets, None)?;
                self.dressing = None;
            }
            return Ok(());
        };
        let quality = assets.texture_groups.characters;
        if self.key != Some(key) {
            let row = tables.creation(u32::from(key.race), u32::from(key.class));
            let look = row
                .as_ref()
                .and_then(|row| row.looks)
                .or_else(|| tables.looks(u32::from(key.race), u32::from(key.class)));
            let slot = scene.camera().descriptor().slot(key.slot).copied();
            let loaded = assets.with_texture_quality(quality, |assets| {
                let Some((look, slot)) = look.zip(slot) else {
                    return Ok(None);
                };
                if self.catalog.is_none() {
                    self.catalog = PreviewCatalog::load(assets)?;
                }
                let Some(catalog) = &self.catalog else {
                    return Ok(None);
                };
                catalog.build(assets, look, slot, row.as_ref(), appearance, loop_phase)
            })?;
            if let Some((dressing, object)) = loaded {
                scene.set_create_preview(assets, Some(object))?;
                self.dressing = Some(dressing);
            } else {
                scene.set_create_preview(assets, None)?;
                self.dressing = None;
            }
            self.key = Some(key);
            self.appearance = appearance;
        }
        if let Some(object) = scene.create_preview_mut()
            && let Preview::Character(character) = &mut object.preview
        {
            if self.appearance != appearance
                && let (Some(catalog), Some(dressing)) = (&self.catalog, &self.dressing)
            {
                assets.with_texture_quality(quality, |assets| {
                    catalog.change_parts(assets, character, dressing, self.appearance, appearance)
                })?;
                self.appearance = appearance;
            }
            if matches!(object.pose, Some(PoseRequest::CapturePlayback)) {
                character.step_capture(step.as_secs_f32())?;
            }
        }
        Ok(())
    }
}

impl PreviewCatalog {
    fn load(assets: &Assets) -> Result<Option<Self>> {
        let profile = &assets.profile.profile;
        let source = ReleaseProfile(&assets.resolver);
        let looks = match LooksTable::open_from(profile.tables(), &source) {
            Ok(looks) => looks,
            Err(LooksError::Open(TableOpenError::Source {
                error: SourceError::NotFound(_),
                ..
            })) => {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        Ok(Some(Self {
            looks,
            items: ItemCatalog::open((*assets.profile.items).clone(), &source, ItemAudience::Client)?,
            bindings: ActionBindings::from_profile(profile)?,
        }))
    }

    fn build(
        &self,
        assets: &mut Assets,
        look: u32,
        slot: SelectSlot,
        row: Option<&CreationRow>,
        appearance: [u16; 2],
        loop_phase: f64,
    ) -> Result<Option<(PreviewDressing, Object)>> {
        let profile = &assets.profile.profile;
        let Some(look_row) = self.looks.get(look) else {
            return Ok(None);
        };
        let id = look_row.character.parse()?;
        let mut descriptor = Character::read_descriptor(assets, &id)?;
        descriptor.scale = [1.0; 3];
        if look_row.hair_pattern.is_none() {
            descriptor
                .parts
                .remove(profile.str(looks::HAIR_SLOT).unwrap_or(looks::DEFAULT_HAIR_SLOT));
        }

        let equipment = starting_equipment(profile, &self.items, row);
        let animation = AnimationSource::load(&assets.resolver, &assets.profile, &descriptor)?;
        let dressing = PreviewDressing {
            look,
            descriptor,
            skeleton: animation.skeleton().clone(),
            equipment,
        };
        let Some(outfit) = self.outfit(&dressing, appearance) else {
            return Ok(None);
        };
        let mut character =
            Character::load_outfit(assets, &id, dressing.descriptor.clone(), animation, outfit)?;
        let action = |name| Action {
            kind: CharacterKind::Player,
            name,
            weapon: None,
            variant: 0,
        };
        let clip = match self.bindings.lookup(character.clips(), action("preview"), true)? {
            Some(clip) => Some(clip),
            None => self
                .bindings
                .lookup(character.clips(), action("idle"), false)?
                .or_else(|| character.clips().index_of("idle")),
        };
        let pose = if let Some(clip) = clip {
            let pose = character.capture_pose(Some(&ClipRef::Index(clip)), None, 0.0, Some(Play::Loop))?;
            if matches!(pose, PoseRequest::CapturePlayback) {
                character.phase_capture_loop(loop_phase)?;
            }
            pose
        } else {
            PoseRequest::Bind
        };

        assets.textures.finish_pending(LOAD_TIMEOUT)?;
        character.check()?;
        let object = Object {
            placement: Placement {
                position: slot.position.into(),
                heading: slot.create_heading,
                ..Placement::default()
            },
            pose: Some(pose),
            ..Object::from(Preview::Character(Box::new(character)))
        };
        Ok(Some((dressing, object)))
    }

    fn outfit(&self, dressing: &PreviewDressing, [face, hair]: [u16; 2]) -> Option<Outfit> {
        let source = LookSource::Player {
            race_class_look: Some(dressing.look),
            appearance: Appearance {
                face: Some(u32::from(face)),
                hair: Some(u32::from(hair)),
            },
            form: None,
        };
        let mut outfit = self.looks.dress(
            &self.items,
            source,
            &dressing.equipment,
            &dressing.descriptor,
            &dressing.skeleton,
        )?;
        let profile = self.items.profile().profile();
        let face_slot = profile.str(looks::FACE_SLOT).unwrap_or(looks::DEFAULT_FACE_SLOT);
        if let Some(part) = outfit.default_parts.get(face_slot) {
            outfit.parts.insert(face_slot.to_owned(), part.clone());
        } else {
            outfit.parts.remove(face_slot);
        }
        Some(outfit)
    }

    fn change_parts(
        &self,
        assets: &mut Assets,
        character: &mut Character,
        dressing: &PreviewDressing,
        old: [u16; 2],
        new: [u16; 2],
    ) -> Result<()> {
        let Some(outfit) = self.outfit(dressing, new) else {
            return Ok(());
        };
        let profile = self.items.profile().profile();
        let slots = [
            profile.str(looks::FACE_SLOT).unwrap_or(looks::DEFAULT_FACE_SLOT),
            profile.str(looks::HAIR_SLOT).unwrap_or(looks::DEFAULT_HAIR_SLOT),
        ];
        for ((slot, old), new) in slots.into_iter().zip(old).zip(new) {
            if old == new {
                continue;
            }
            let id = outfit.parts.get(slot).map(|asset| asset.parse()).transpose()?;
            if character
                .part_slots()
                .any(|(name, current)| name == slot && current != id.as_ref())
            {
                character.apply(
                    assets,
                    CharacterAction::Part {
                        slot: slot.to_owned(),
                        id,
                    },
                )?;
            }
        }
        Ok(())
    }
}

fn starting_equipment(profile: &Profile, items: &ItemCatalog, row: Option<&CreationRow>) -> Vec<(u8, u32)> {
    let Some(row) = row else { return Vec::new() };
    let order = profile.list(looks::PART_SLOTS).unwrap_or_default();
    let face = profile.str(looks::FACE_SLOT).unwrap_or(looks::DEFAULT_FACE_SLOT);
    items
        .slots()
        .iter()
        .filter_map(|slot| {
            let item = match slot.role {
                SlotRole::RightHand => row.right_hand,
                SlotRole::LeftHand => row.left_hand,
                SlotRole::Body => {
                    let part = slot.part_slot.as_deref().filter(|part| *part != face)?;
                    let index = order
                        .iter()
                        .position(|value| matches!(value, ProfileValue::Str(name) if name == part))?;
                    *row.parts.get(index)?
                }
                _ => return None,
            };
            items.resolve(item).map(|_| (slot.id, item))
        })
        .collect()
}
