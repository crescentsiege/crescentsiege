//! Character creation overlay (GST-110 to GST-123), or its own screen (GST-114A).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use cs_engine::{
    assets::{Assets, LOAD_TIMEOUT, ReleaseProfile, Result, RuntimeProfile},
    capture::model::{ClipRef, Play},
    front_scene::{SelectScene, SelectSlot},
    scene::{
        Character, Object, Placement, Preview, SceneRenderer, View,
        camera::Camera,
        character::{AnimationSource, CharacterAction, OutfitReader, OutfitReads, PoseRequest},
    },
};
use cs_formats::{
    character::{Skeleton, descriptor},
    layout::{ButtonMode, NodeKind, registry::WindowLayout},
    strings::player::NameRule,
    table::{KeyRef, RowRef, Value},
};
use cs_platform::window::PixelSize;
use cs_profile::{
    Profile, ProfileValue, SourceError, TableOpenError,
    engine::{
        fonts,
        front::{self, CreationRow, CreationTables},
        looks,
    },
};
use cs_render::RenderOptions;
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::ControlState,
    input::CursorPosition,
    tree::{ButtonVisual, UiTree},
    windows::WindowId,
};

use cs_world::{
    animation::{Action, ActionBindings, CharacterKind},
    items::{ItemCatalog, SlotRole, outfit::Outfit},
    looks::{Appearance, LookDimensions, LookSource, LooksError, LooksTable},
    movement::Vec3,
};

use cs_pack_core::{AssetId, Resolver};

use crate::items::preview::pool::{LoadLog, PoolLoad};

use crate::front::{
    FrontRuntime, ScreenAction,
    messages::{CharacterSummary, ClientMessage, CreateResult, SessionRole, StatPoints},
};

const CREATE: &str = "character_create";

/// GST-114A: the draw-list key of the create screen's model texture in `preview_area`. This is outside the asset ID
/// syntax.
pub const PREVIEW_TEXTURE: &str = "@create-preview";

/// GST-114A: the turn, in degrees a second, while the cursor is inside `preview_area` (one turn in 9 s), and back.
pub const PREVIEW_TURN_SPEED: f32 = 40.0;

/// GST-114A: where the create screen draws its model, and the angle it is turned to (degrees in IWN-023's `turn`
/// sense).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CreateArea {
    pub rect: cs_formats::layout::Rect,
    pub angle: f32,
}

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
    /// GST-114A: create is its own screen (`front.create.form = "screen"`).
    screen: bool,
    /// GST-114A: the preview's `turn` (degrees), and how far it has turned from it towards the viewer's left, in
    /// [0, 360).
    turn: f32,
    turned: f32,
    /// GST-120A: the radians the overlay's turn buttons have added to the preview's `create_heading` since create
    /// opened.
    heading_turn: f32,
    /// GST-114A: the text `description` keeps: the nation's `create_text`, then the last text hovered.
    help: Option<String>,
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
    /// GST-114A: the area the create screen draws its model in.
    preview_area: Option<NodeId>,
    /// GST-120A: the overlay's `turn_left` (−1) and `turn_right` (+1) buttons.
    turns: Vec<(NodeId, f32)>,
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
    /// GST-117A: `class_disabled.{slot}` is bound to the empty path, so the button stays shown, disabled, for a class
    /// the race may not take.
    kept: bool,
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
        // GST-010 (Q-2158): the create overlay takes the player's nation's layout.
        let window = self.open_window(CREATE, true, true);
        let ui = self.bind_create(window);
        if let Some(window) = window.and_then(|id| self.ui.windows.window_mut(id)) {
            window.tree.focus_entry(ui.name);
        }
        let profile = &self.content.profile;
        let screen = front::create_screen(profile);
        let turn =
            front::CreatePreviewSettings::from_profile(profile).map_or(-18.0, |settings| settings.turn);
        let help = table_text(
            &profile.front_data().creation,
            "nations",
            self.cursor_nation(),
            "create_text",
        )
        .map(str::to_owned);
        if screen && let Some(window) = window {
            centre_window(&mut self.ui.windows, window);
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
            screen,
            turn,
            turned: 0.0,
            heading_turn: 0.0,
            help,
        });
        self.sync_create(0.0, false);
    }

    fn bind_create(&mut self, window: Option<WindowId>) -> CreateUi {
        let tables = &self.content.profile.front_data().creation;
        let nation = self.cursor_nation();
        // GST-115 (Q-2165): in a layout per nation (Q-2158), a role tied to another nation is not required: a missing
        // control is not reported, and one the layout does hold is still hidden. A shared layout reports them all.
        let by_nation = matches!(
            self.content
                .profile
                .front_data()
                .windows
                .get(CREATE)
                .and_then(|entry| entry.layout.as_ref()),
            Some(WindowLayout::ByNation(_))
        );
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
        let has_classes = tables.table("classes").is_some();
        let classes: Vec<_> = slots
            .into_iter()
            .map(|slot| {
                let class = tables.class_for_slot(nation, slot);
                // A slot of the classes table with no class of the player's nation and none without a nation holds
                // only the other nation's classes (GST-117), so it is tied to that nation.
                let foreign = has_classes && class.is_none();
                // GST-117A: `class_disabled.{slot}` bound to the empty path keeps the button.
                let kept =
                    front::screen_path(&self.content.profile, CREATE, &format!("class_disabled.{slot}"))
                        .is_some_and(|path| path.is_empty());
                (slot, class.and_then(|id| u16::try_from(id).ok()), foreign, kept)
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
        let screen = front::create_screen(&self.content.profile);
        let name_rule = fonts::name_rule(&self.content.profile);
        let quiet = |front: &Self, role: &str| window.and_then(|id| front.control_unreported(id, role));
        let foreign_races: Vec<_> = races
            .iter()
            .filter(|(_, shown)| by_nation && !shown)
            .map(|&(id, _)| (id, quiet(self, &format!("race_button.{id}"))))
            .collect();
        let foreign_slots: Vec<_> = classes
            .iter()
            .filter(|&&(_, _, foreign, _)| by_nation && foreign)
            .map(|&(slot, _, _, _)| {
                (
                    slot,
                    quiet(self, &format!("class_button.{slot}")),
                    quiet(self, &format!("class_disabled.{slot}")),
                )
            })
            .collect();
        let mut resolve = |role: &str| window.and_then(|id| self.control(id, role));
        let mut ui = CreateUi {
            window,
            name: resolve("name"),
            description: resolve("description"),
            points: resolve("points"),
            preview_area: resolve(front::PREVIEW_AREA),
            ..CreateUi::default()
        };
        // GST-120A: the turn buttons belong to the overlay form.
        if !screen {
            for (role, sign) in [(front::TURN_LEFT, -1.0), (front::TURN_RIGHT, 1.0)] {
                if let Some(node) = resolve(role) {
                    ui.turns.push((node, sign));
                }
            }
        }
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
            let node = match foreign_races.iter().find(|(race, _)| *race == id) {
                Some(&(_, node)) => node,
                None => resolve(&format!("race_button.{id}")),
            };
            ui.races.push(RaceButton { id, shown, node });
        }
        for (slot, id, _, kept) in classes {
            let (node, disabled) = match foreign_slots.iter().find(|(foreign, _, _)| *foreign == slot) {
                Some(&(_, node, disabled)) => (node, disabled),
                None => (
                    resolve(&format!("class_button.{slot}")),
                    resolve(&format!("class_disabled.{slot}")),
                ),
            };
            ui.classes.push(ClassButton {
                id,
                node,
                disabled,
                kept,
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
        let screen = self.create.as_ref().is_some_and(|draft| draft.screen);
        self.close_window(CREATE);
        self.create = None;
        if screen {
            // GST-114A: back to character select on `first_slot`, whichever slot was being filled, with no camera move.
            self.cut_to_first_slot();
        }
        self.show_select_bar();
        self.refresh_select_labels();
    }

    /// GST-114A: whether create is open as its own screen, whose frame draws no scene.
    pub fn create_screen_open(&self) -> bool {
        self.create.as_ref().is_some_and(|draft| draft.screen)
    }

    /// GST-120A: the radians the overlay's turn buttons have added to the preview's `create_heading` since create
    /// opened (0 with create closed, or none bound).
    pub fn create_turn(&self) -> f32 {
        self.create.as_ref().map_or(0.0, |draft| draft.heading_turn)
    }

    /// GST-117: the points the row in use leaves unspent, as the `points` text shows them; `None` with create closed
    /// or before a race is chosen.
    pub fn create_points_left(&self) -> Option<u16> {
        let draft = self.create.as_ref()?;
        let tables = &self.content.profile.front_data().creation;
        draft.race?;
        Some(draft.points_left(tables))
    }

    /// GST-114A: the create screen's `preview_area` and the angle its model is turned to, once a race is chosen
    /// (nothing is drawn before); `None` in the overlay form, or while the area is not bound or hidden.
    pub fn create_screen_preview(&self) -> Option<CreateArea> {
        let draft = self.create.as_ref().filter(|draft| draft.screen)?;
        draft.race?;
        let tree = &self
            .ui
            .windows
            .window(draft.ui.window?)
            .filter(|window| window.visible())?
            .tree;
        let area = draft.ui.preview_area.filter(|&id| tree.is_visible(id))?;
        Some(CreateArea {
            rect: tree.node(area)?.rect,
            angle: draft.angle(),
        })
    }

    /// GST-114A: the create screen's model quad over `preview_area`, drawn after the window and before message boxes
    /// and the cursor.
    pub(in crate::front) fn create_screen_quad(&self) -> Option<cs_ui::draw::UiQuad> {
        let area = self.create_screen_preview()?;
        Some(cs_ui::draw::UiQuad {
            texture: cs_ui::draw::UiTexture::MappedAsset {
                id: PREVIEW_TEXTURE.into(),
                angle: 0.0,
            },
            rect: area.rect.map(|value| value as f32),
            uv: [0.0, 0.0, 1.0, 1.0],
            colour: u32::MAX,
            filter: cs_ui::draw::UiFilter::Point,
        })
    }

    pub(super) fn tick_create(&mut self) {
        self.sync_create(self.time.dt, true);
    }

    fn sync_create(&mut self, dt: f32, advance: bool) {
        let viewport = self.ui.windows.viewport();
        let nation = self.cursor_nation();
        let Some(draft) = &mut self.create else { return };
        let Some(window_id) = draft.ui.window else { return };
        if draft.screen {
            // GST-114A: centred (LAY-041 `centre`), also after the viewport changes; there is no slide-in.
            centre_window(&mut self.ui.windows, window_id);
        }
        let focused = self.ui.windows.focused_target() == Some(window_id) && self.boxes.is_empty();
        let Some(window) = self.ui.windows.window_mut(window_id) else {
            return;
        };
        let tree = &mut window.tree;
        let profile = &self.content.profile;
        let tables = &profile.front_data().creation;
        if draft.screen {
            if advance {
                let inside = draft.cursor.is_some_and(|cursor| {
                    draft
                        .ui
                        .preview_area
                        .filter(|&id| tree.is_visible(id))
                        .and_then(|id| tree.node(id))
                        .is_some_and(|node| node.hit_test(cursor))
                });
                draft.turned = preview_turned(draft.turned, inside, dt);
            }
            draft.hold_help(tables, tree);
        } else {
            draft
                .ui
                .slide
                .place(tree, viewport, dt, advance, self.capture_create_slide_end);
            if advance && self.boxes.is_empty() {
                draft.turn_preview(tree, front::create_turn_rate(profile), dt);
            }
        }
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
            // GST-114A: before a race is chosen every slot of the create screen shows `class_disabled`.
            let allowed = (!self.screen && self.race.is_none())
                || class.id.is_some_and(|id| self.class_allowed(tables, id));
            if class.kept {
                // GST-117A: the button stays shown, in its disabled state and taking no press.
                show(tree, class.node, true);
                enable(tree, class.node, allowed);
            } else {
                show(tree, class.node, allowed);
            }
            show(tree, class.disabled, !allowed);
            radio(tree, class.node, class.id.is_some() && class.id == self.class);
        }
        // GST-114A: before a race is chosen the create screen's stat values and points show 0.
        let unset = || {
            if self.screen && self.race.is_none() {
                "0".to_owned()
            } else {
                String::new()
            }
        };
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
                    .map_or_else(unset, |base| {
                        (i64::from(*base) + i64::from(self.spent(stat.id))).to_string()
                    }),
            );
        }
        set_text(
            tree,
            self.ui.points,
            row.as_ref().map_or_else(unset, |row| {
                row.points.saturating_sub(self.total_spent()).to_string()
            }),
        );
    }

    /// GST-114A: the angle the create screen's model is turned to, degrees in IWN-023's `turn` sense: `turn`, less
    /// what it has turned towards the viewer's left.
    fn angle(&self) -> f32 {
        self.turn - self.turned
    }

    /// GST-120A: while `turn_right` or `turn_left` is held with the cursor on it, the preview's heading grows or
    /// shrinks by `rate` radians a second for the frame's `dt`.
    fn turn_preview(&mut self, tree: &UiTree, rate: f32, dt: f32) {
        let Some(cursor) = self.cursor else { return };
        for &(id, sign) in &self.ui.turns {
            let held = tree.is_visible(id)
                && tree
                    .node(id)
                    .is_some_and(|node| node.button_visual == ButtonVisual::Pressed && node.hit_test(cursor));
            if held {
                self.heading_turn += sign * rate * dt.max(0.0);
            }
        }
    }

    /// GST-114A: `description` keeps the last text hovered (a race button, a class button or a `stat_area`, in
    /// GST-118's order where they overlap): leaving changes nothing, and a class slot showing `class_disabled` gives
    /// no text. A hovered control whose row has no help shows nothing.
    fn hold_help(&mut self, tables: &CreationTables, tree: &UiTree) {
        let Some(cursor) = self.cursor else { return };
        let hits = |id: Option<NodeId>| {
            id.is_some_and(|id| tree.is_visible(id))
                && id
                    .and_then(|id| tree.node(id))
                    .is_some_and(|node| node.hit_test(cursor))
        };
        let hovered = if let Some(race) = self.ui.races.iter().find(|race| hits(race.node)) {
            Some(table_text(tables, "races", u32::from(race.id), "help"))
        } else if let Some(id) = self
            .ui
            .classes
            .iter()
            .find(|class| {
                class.id.is_some()
                    && hits(class.node)
                    && !(class.kept
                        && class
                            .node
                            .and_then(|id| tree.node(id))
                            .is_some_and(|node| node.disabled))
            })
            .and_then(|class| class.id)
        {
            Some(table_text(tables, "classes", u32::from(id), "help"))
        } else {
            self.ui
                .stats
                .iter()
                .find(|stat| hits(stat.area))
                .map(|stat| table_text(tables, "creation_stats", u32::from(stat.id), "help"))
        };
        if let Some(help) = hovered {
            self.help = help.map(str::to_owned);
        }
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

    fn description<'a>(&'a self, tables: &'a CreationTables, tree: &UiTree, nation: u32) -> Option<&'a str> {
        if self.screen {
            return self.help.as_deref();
        }
        let text = |table, id, col| table_text(tables, table, id, col);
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

/// A text column's string ID, if the row has one.
fn table_text<'a>(tables: &'a CreationTables, table: &str, id: u32, column: &str) -> Option<&'a str> {
    match table_row(tables, table, id)?.get(column)? {
        Value::Text(id) => Some(id),
        _ => None,
    }
}

/// GST-114A: the turn from `turn` after `dt` seconds: towards the viewer's left at [`PREVIEW_TURN_SPEED`] while the
/// cursor is `inside` the area, wrapping at 360°, and otherwise back at the same speed until it is at `turn` again.
fn preview_turned(turned: f32, inside: bool, dt: f32) -> f32 {
    let step = PREVIEW_TURN_SPEED * dt.max(0.0);
    if inside {
        (turned + step).rem_euclid(360.0)
    } else {
        (turned - step).max(0.0)
    }
}

/// GST-114A: places window `id` centred in the viewport by LAY-041's `centre`, its layout's root w × h at
/// ((W − w) ÷ 2, (H − h) ÷ 2), whatever its registry rule.
/// Centres a window on the viewport at its layout size.
pub(crate) fn centre_window(windows: &mut cs_ui::windows::WindowManager, id: WindowId) {
    let Some(window) = windows.window(id) else { return };
    let Some(layout) = window.layout_asset().and_then(|asset| windows.layout(asset)) else {
        return;
    };
    let scale = windows.scale();
    let [x, y, _, _] = cs_ui::placement::place_root(
        &cs_formats::layout::registry::Placement::Centre { offset: [0, 0] },
        scale.rect(layout.root.rect),
        windows.viewport(),
        scale,
        None,
        false,
    );
    let [left, top, _, _] = window.rect();
    let offset = [x.saturating_sub(left), y.saturating_sub(top)];
    if offset != [0, 0] {
        windows.offset_window(id, offset);
    }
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
        && let NodeKind::Button { mode, .. } = &mut node.kind
    {
        // The draft owns the radio state even when the authored button is a toggle.
        *mode = ButtonMode::Push;
        node.set_checked(selected);
    }
}

/// GST-117A: a kept class button's disabled state: drawn disabled and taking no press, or back to normal.
fn enable(tree: &mut UiTree, node: Option<NodeId>, enabled: bool) {
    if let Some(node) = node.and_then(|id| tree.node_mut(id)) {
        node.disabled = !enabled;
        if !enabled {
            node.button_visual = ButtonVisual::Disabled;
        } else if node.button_visual == ButtonVisual::Disabled {
            node.button_visual = ButtonVisual::Normal;
        }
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
    /// GST-116A: `cross = "centre"`, a left or right group centred on the other axis.
    centre: bool,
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
                            let group = SlideGroup::new(
                                row.get("group")?.as_str()?,
                                row.get("from")?.as_str()?,
                                margin
                                    .as_float()
                                    .or_else(|| margin.as_integer().map(|v| v as f64))?,
                                cross_margin.unwrap_or(30.0),
                                row.get("pace")?.as_str()?,
                            );
                            Some(SlideGroup {
                                centre: row.get("cross").and_then(|value| value.as_str()) == Some("centre"),
                                ..group
                            })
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
                // GST-116A: a centred group has y = ⌊H ÷ 2⌋ − ⌊h ÷ 2⌋, its `cross_margin` unused.
                let cross_y = if group.centre {
                    height.div_euclid(2).saturating_sub(geometry.height.div_euclid(2))
                } else {
                    height
                        .saturating_sub(geometry.height)
                        .saturating_sub(cross_margin)
                };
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
            centre: false,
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
///
/// With the client's worker pool (ENG-041, ENG-042), a race or class change reads the new model's descriptor,
/// animation, parts and plugs on the pool, and a face or hair change its part: the frame thread builds them from
/// memory once they are there and never waits for them (ENG-071). Until then the previous model, if any, stays drawn
/// (none where there was none); a newer change drops an older one's load. A host with no pool (captures, tools) loads
/// in place, whole.
#[derive(Debug, Default)]
pub struct CreatePreview {
    key: Option<PreviewKey>,
    appearance: [u16; 2],
    catalog: Option<Arc<PreviewCatalog>>,
    dressing: Option<PreviewDressing>,
    /// The newest race or class's model loading on the pool.
    model: Option<ModelLoad>,
    /// The newest face or hair change's parts loading on the pool.
    parts: Option<PartsLoad>,
    /// What the drawn model was built from on the frame thread, which it is built again from when some of its
    /// streamed textures or plug meshes fail; `None` for a model loaded in place.
    built: Option<Box<Built>>,
    log: LoadLog,
    /// GST-114A: the create screen's renderer for the model in `preview_area`, made at its first draw.
    area: Option<SceneRenderer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PreviewKey {
    slot: u8,
    race: u16,
    class: u16,
    revision: u64,
    window: Option<WindowId>,
}

/// A look's character, its descriptor and the row's starting equipment ([`PreviewCatalog::descriptor`]).
type LookDescriptor = (AssetId, descriptor::Character, Vec<(u8, u32)>);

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
    /// The dressed model's height and radius at uniform scale 1 (CHR-004), which frame the create screen's model.
    dimensions: LookDimensions,
}

/// A race or class's model to show (GST-120): the look and creation row it is dressed by, and the create slot.
#[derive(Debug, Clone)]
struct ModelRequest {
    key: PreviewKey,
    look: u32,
    slot: SelectSlot,
    row: Option<CreationRow>,
    appearance: [u16; 2],
}

/// A model loading on the pool: the tables (once) and the model's descriptor, animation, parts and plugs. Its
/// result is `None` when there are no looks to dress it by, and holds no model when the look shows none.
#[derive(Debug)]
struct ModelLoad {
    request: ModelRequest,
    load: PoolLoad<Option<(Arc<PreviewCatalog>, Option<ReadModel>)>>,
}

/// A model as its load read it.
#[derive(Debug)]
struct ReadModel {
    id: AssetId,
    dressing: PreviewDressing,
    animation: AnimationSource,
    outfit: Outfit,
    reads: OutfitReads,
}

/// A face or hair change's parts loading on the pool (GST-119): the slots it changes, and the appearance it shows.
#[derive(Debug)]
struct PartsLoad {
    appearance: [u16; 2],
    changes: Vec<(String, Option<AssetId>)>,
    load: PoolLoad<OutfitReads>,
}

/// What the drawn model was built from: its pieces as read, those of later part changes included, and the pieces
/// that failed so far; `streaming` while some of its textures or plug meshes have not finished.
#[derive(Debug)]
struct Built {
    id: AssetId,
    animation: Arc<AnimationSource>,
    slot: SelectSlot,
    reads: OutfitReads,
    failed: BTreeSet<String>,
    streaming: bool,
}

/// The model of a race or class to draw, once loaded.
struct Loaded {
    request: ModelRequest,
    model: Option<(PreviewDressing, Object)>,
}

impl CreatePreview {
    /// Update the actor after a front frame and before drawing. Use a fresh instance for a new
    /// select scene.
    pub fn update(
        &mut self,
        front: &FrontRuntime,
        scene: &mut SelectScene,
        assets: &mut Assets,
        step: Duration,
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
            self.model = None;
            self.parts = None;
            if self.key.take().is_some() {
                scene.set_create_preview(assets, None)?;
                self.dressing = None;
                self.built = None;
            }
            return Ok(());
        };
        let quality = assets.texture_groups.characters;
        // A new race or class: the model to show, if any.
        let wanted = (self.key != Some(key)).then(|| {
            let row = tables.creation(u32::from(key.race), u32::from(key.class));
            let look = row
                .as_ref()
                .and_then(|row| row.looks)
                .or_else(|| tables.looks(u32::from(key.race), u32::from(key.class)));
            // GST-114A (Q-2272): the create screen draws its model at the area's own origin, so it needs no slot of the
            // select scene; the overlay form draws none without one (GST-080).
            let slot = scene.camera().descriptor().slot(key.slot).copied().or_else(|| {
                front::create_screen(&front.content.profile)
                    .then(|| SelectSlot::new(key.slot, [0.0; 3], 0.0, 0.0, [0.0; 3]))
            });
            look.zip(slot).map(|(look, slot)| ModelRequest {
                key,
                look,
                slot,
                row,
                appearance,
            })
        });
        if assets.tasks.is_none() {
            // No worker pool (captures, tools): in place, as before the first frame.
            if let Some(wanted) = wanted {
                let loaded = match wanted {
                    Some(request) => assets.with_texture_quality(quality, |assets| {
                        if self.catalog.is_none() {
                            self.catalog =
                                PreviewCatalog::load(&assets.profile, &assets.resolver)?.map(Arc::new);
                        }
                        let Some(catalog) = &self.catalog else {
                            return Ok(None);
                        };
                        catalog.build(
                            assets,
                            request.look,
                            request.slot,
                            request.row.as_ref(),
                            appearance,
                        )
                    })?,
                    None => None,
                };
                self.show(scene, assets, key, appearance, loaded)?;
            }
        } else {
            // Before a new model is built this frame, so that its textures upload from the next frame on.
            self.settle(scene, assets)?;
            match wanted {
                // The model drawn is the newest race and class: a load of an older one is stale.
                None => self.model = None,
                Some(_) if self.model.as_ref().is_some_and(|model| model.request.key == key) => {}
                Some(Some(request)) => self.start_model(assets, request),
                Some(None) => {
                    self.model = None;
                    self.show(scene, assets, key, appearance, None)?;
                }
            }
            if let Some(loaded) = self.finish_model(assets)? {
                let Loaded { request, model } = loaded;
                self.show(scene, assets, request.key, request.appearance, model)?;
            }
        }
        // GST-114A (Q-2278): the create screen's model stands at the area's origin, turned by the front's angle, so
        // that the scene's update leaves its glows and attached effects where the area draws it.
        if let Some(area) = front.create_screen_preview()
            && let Some(object) = scene.create_preview_mut()
        {
            object.placement = area_placement(area.angle);
        } else if !front.create_screen_open()
            && let Some(slot) = scene.camera().descriptor().slot(key.slot).copied()
            && let Some(object) = scene.create_preview_mut()
        {
            // GST-120A: the overlay's preview faces `create_heading` turned by the turn buttons, whatever race, class,
            // face or hair it was built for.
            object.placement.heading = slot.create_heading + front.create_turn();
        }
        if let Some(object) = scene.create_preview_mut()
            && let Preview::Character(character) = &mut object.preview
        {
            if self.appearance != appearance && self.model.is_none() {
                if self.built.is_some() {
                    self.change_parts(assets, character, appearance)?;
                } else if let (Some(catalog), Some(dressing)) = (&self.catalog, &self.dressing) {
                    assets.with_texture_quality(quality, |assets| {
                        catalog.change_parts(assets, character, dressing, self.appearance, appearance)
                    })?;
                    self.appearance = appearance;
                }
            }
            if matches!(object.pose, Some(PoseRequest::CapturePlayback)) {
                character.step_capture(step.as_secs_f32())?;
            }
        }
        Ok(())
    }

    /// GST-114A: the create screen's model drawn for `preview_area` (IWN-023's rule, with `front.create.preview` in
    /// place of `iwn.preview`): an orthographic view of the area's size whose height is F = h × `fit` + `margin`, looking
    /// at F ÷ 2 above the model's origin, pitched down by `pitch`, the model turned by the front's angle, lit by the one
    /// point light and `ambient`. It draws the select scene's GST-120 actor, which the scene keeps updating (it is
    /// not drawn) at the area's origin ([`Self::update`]), with its hand items' glows and attached effects as in the
    /// world (Q-2278; none with `weapon_effects` off); nothing advances in the draw. `None` while the front draws none
    /// (the overlay form, no race chosen) or no model is built.
    pub fn prepare_area(
        &mut self,
        front: &FrontRuntime,
        scene: &mut SelectScene,
        assets: &Assets,
        options: RenderOptions,
        ambient: [f32; 3],
        weapon_effects: bool,
    ) -> Result<Option<cs_render::wgpu::TextureView>> {
        let Some(area) = front.create_screen_preview() else {
            return Ok(None);
        };
        let [left, top, right, bottom] = area.rect;
        let size = PixelSize {
            width: right.saturating_sub(left).max(0) as u32,
            height: bottom.saturating_sub(top).max(0) as u32,
        };
        if size.is_empty() {
            return Ok(None);
        }
        let (Some(dressing), Some(object)) = (&self.dressing, scene.create_preview_mut()) else {
            return Ok(None);
        };
        let settings = front::CreatePreviewSettings::from_profile(&front.content.profile)
            .ok_or("missing front.create.preview")?;
        let camera = create_camera(dressing.dimensions, settings);
        let view = View::area_model(
            &camera,
            size,
            Duration::from_secs_f32(front.front_time().dt.max(0.0)),
            ambient,
            settings.light,
            settings.filter,
        );
        if let Preview::Character(character) = &mut object.preview {
            character.hold_preview();
        }
        let renderer = match &mut self.area {
            Some(renderer) => renderer,
            None => self.area.insert(SceneRenderer::new(&assets.gpu, options)?),
        };
        // Where the update placed it (`area_placement`), whose glows and attached effects it left there.
        object.placement = area_placement(area.angle);
        let prepared = scene.prepare_create_area(renderer, size, assets, &camera, &view, weapon_effects)?;
        Ok(prepared.map(cs_render::passes::PreparedScene::into_texture))
    }

    /// Shows `model` at the create slot for `key` with `appearance`, or none.
    fn show(
        &mut self,
        scene: &mut SelectScene,
        assets: &mut Assets,
        key: PreviewKey,
        appearance: [u16; 2],
        model: Option<(PreviewDressing, Object)>,
    ) -> Result<()> {
        if let Some((dressing, object)) = model {
            scene.set_create_preview(assets, Some(object))?;
            self.dressing = Some(dressing);
        } else {
            scene.set_create_preview(assets, None)?;
            self.dressing = None;
            self.built = None;
        }
        self.key = Some(key);
        self.appearance = appearance;
        self.parts = None;
        Ok(())
    }

    /// Queues `request`'s model on the pool (ENG-042): the tables when they were not read yet, then the model's
    /// descriptor, animation, parts and plugs. An older request's load is dropped, which cancels it.
    fn start_model(&mut self, assets: &Assets, request: ModelRequest) {
        let catalog = self.catalog.clone();
        let reader = OutfitReader::new(assets);
        let task = request.clone();
        let load = PoolLoad::start(
            assets.tasks.as_ref(),
            &self.log,
            format!("create preview look {}", request.look),
            move || {
                let catalog = match catalog {
                    Some(catalog) => catalog,
                    None => match PreviewCatalog::load(reader.profile(), reader.resolver())? {
                        Some(catalog) => Arc::new(catalog),
                        None => return Ok(None),
                    },
                };
                let model = catalog.read(&reader, task.look, task.row.as_ref(), task.appearance)?;
                Ok(Some((catalog, model)))
            },
        );
        self.model = Some(ModelLoad { request, load });
    }

    /// The newest request's model once its load has finished, built on the frame thread from what the load read
    /// (ENG-041); `None` while it is queued or running, without waiting for it. Its textures and plug meshes stream
    /// in, drawn as stand-ins until uploaded.
    fn finish_model(&mut self, assets: &mut Assets) -> Result<Option<Loaded>> {
        let Some(mut loading) = self.model.take() else {
            return Ok(None);
        };
        let Some(result) = loading.load.poll() else {
            self.model = Some(loading);
            return Ok(None);
        };
        let request = loading.request;
        let Some((catalog, model)) = result? else {
            return Ok(Some(Loaded { request, model: None }));
        };
        let catalog = self.catalog.get_or_insert(catalog);
        let Some(model) = model else {
            self.built = None;
            return Ok(Some(Loaded { request, model: None }));
        };
        let ReadModel {
            id,
            dressing,
            animation,
            outfit,
            reads,
        } = model;
        let animation = Arc::new(animation);
        let failed = BTreeSet::new();
        let object = assets.with_texture_quality(assets.texture_groups.characters, |assets| {
            let character = Character::build_outfit(
                assets,
                &id,
                dressing.descriptor.clone(),
                Arc::clone(&animation),
                outfit,
                &reads,
                &failed,
            )?;
            catalog.object(character, request.slot)
        })?;
        self.built = Some(Box::new(Built {
            id,
            animation,
            slot: request.slot,
            reads,
            failed,
            streaming: true,
        }));
        Ok(Some(Loaded {
            request,
            model: Some((dressing, object)),
        }))
    }

    /// GST-119 on the pool: reads the parts a face or hair change shows, then puts them on `character` without
    /// waiting for their textures; until then the previous parts stay drawn. A newer change drops an older one's
    /// load.
    fn change_parts(
        &mut self,
        assets: &mut Assets,
        character: &mut Character,
        appearance: [u16; 2],
    ) -> Result<()> {
        let (Some(catalog), Some(dressing), Some(built)) = (&self.catalog, &self.dressing, &mut self.built)
        else {
            return Ok(());
        };
        if self
            .parts
            .as_ref()
            .is_none_or(|parts| parts.appearance != appearance)
        {
            let changes = catalog.part_changes(character, dressing, self.appearance, appearance)?;
            if changes.is_empty() {
                self.parts = None;
                self.appearance = appearance;
                return Ok(());
            }
            let reader = OutfitReader::new(assets);
            let ids: Vec<String> = changes
                .iter()
                .filter_map(|(_, id)| Some(id.as_ref()?.as_str().to_owned()))
                .collect();
            let load = PoolLoad::start(
                assets.tasks.as_ref(),
                &self.log,
                "create preview parts",
                move || Ok(reader.parts(ids.iter().map(String::as_str))),
            );
            self.parts = Some(PartsLoad {
                appearance,
                changes,
                load,
            });
        }
        let Some(mut parts) = self.parts.take() else {
            return Ok(());
        };
        let Some(reads) = parts.load.poll() else {
            self.parts = Some(parts);
            return Ok(());
        };
        let reads = reads?;
        assets.with_texture_quality(assets.texture_groups.characters, |assets| {
            for (slot, id) in parts.changes {
                character.set_part(assets, &slot, id, &reads)?;
            }
            Ok(())
        })?;
        built.reads = built.reads.with(&reads);
        built.streaming = true;
        self.appearance = parts.appearance;
        Ok(())
    }

    /// A model built from pool reads (ENG-041): uploads what has arrived within the frame's budget (REN-003,
    /// ENG-048) and, once every texture and plug mesh has finished, builds the model again with the pieces that failed,
    /// which fall back to their slots' defaults as a model loaded in place does (a piece with no other default fails
    /// the preview, as it does there).
    fn settle(&mut self, scene: &mut SelectScene, assets: &mut Assets) -> Result<()> {
        let (Some(built), Some(catalog), Some(dressing)) = (&mut self.built, &self.catalog, &self.dressing)
        else {
            return Ok(());
        };
        if !built.streaming {
            return Ok(());
        }
        assets.upload_pending()?;
        let Some(object) = scene.create_preview_mut() else {
            return Ok(());
        };
        let Preview::Character(character) = &object.preview else {
            return Ok(());
        };
        let Some(failed) = character.failed_pieces() else {
            return Ok(());
        };
        built.streaming = false;
        let Some(outfit) = catalog
            .outfit(dressing, self.appearance)
            .filter(|_| !failed.is_empty())
        else {
            return Ok(());
        };
        built.failed.extend(failed);
        built.streaming = true;
        let object = assets.with_texture_quality(assets.texture_groups.characters, |assets| {
            let character = Character::build_outfit(
                assets,
                &built.id,
                dressing.descriptor.clone(),
                Arc::clone(&built.animation),
                outfit,
                &built.reads,
                &built.failed,
            )?;
            catalog.object(character, built.slot)
        })?;
        scene.set_create_preview(assets, Some(object))
    }
}

impl PreviewCatalog {
    fn load(profile: &RuntimeProfile, resolver: &Resolver) -> Result<Option<Self>> {
        let source = ReleaseProfile(resolver);
        let looks = match LooksTable::open_from(profile.profile.tables(), &source) {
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
            items: profile.client_items(&source)?,
            bindings: ActionBindings::from_profile(&profile.profile)?,
        }))
    }

    /// The model of `look` dressed by `row` and `appearance` (GST-120), read through `reader` on a pool task: its
    /// descriptor, animation and every part and plug it may draw. `None` when the look shows no model.
    fn read(
        &self,
        reader: &OutfitReader,
        look: u32,
        row: Option<&CreationRow>,
        appearance: [u16; 2],
    ) -> Result<Option<ReadModel>> {
        let Some((id, descriptor, equipment)) =
            self.descriptor(&reader.profile().profile, look, row, |id| reader.descriptor(id))?
        else {
            return Ok(None);
        };
        let animation = reader.animation(&descriptor)?;
        let mut dressing = PreviewDressing {
            look,
            descriptor,
            skeleton: animation.skeleton().clone(),
            equipment,
            dimensions: LookDimensions::defaults(&reader.profile().profile),
        };
        let Some(outfit) = self.outfit(&dressing, appearance) else {
            return Ok(None);
        };
        dressing.dimensions = outfit.dimensions;
        let reads = reader.outfit(&dressing.descriptor, &outfit);
        Ok(Some(ReadModel {
            id,
            dressing,
            animation,
            outfit,
            reads,
        }))
    }

    /// The character of `look`, its descriptor as read by `read` at uniform scale 1 and without a hair slot when the
    /// look has no hair rule, and the row's starting equipment (GST-120); `None` for a look the table lacks.
    fn descriptor(
        &self,
        profile: &Profile,
        look: u32,
        row: Option<&CreationRow>,
        read: impl FnOnce(&AssetId) -> Result<descriptor::Character>,
    ) -> Result<Option<LookDescriptor>> {
        let Some(look_row) = self.looks.get(look) else {
            return Ok(None);
        };
        let id = look_row.character.parse()?;
        let mut descriptor = read(&id)?;
        descriptor.scale = [1.0; 3];
        if look_row.hair_pattern.is_none() {
            descriptor
                .parts
                .remove(profile.str(looks::HAIR_SLOT).unwrap_or(looks::DEFAULT_HAIR_SLOT));
        }
        let equipment = starting_equipment(profile, &self.items, row);
        Ok(Some((id, descriptor, equipment)))
    }

    /// `character` posed at the create slot `slot`, looping the action `preview` (else `idle`, GST-120).
    fn object(&self, mut character: Character, slot: SelectSlot) -> Result<Object> {
        let pose = self.pose(&mut character)?;
        Ok(Object {
            // GST-090A: at the slot's `create_position` and `create_scale`.
            placement: slot.create_placement(),
            pose: Some(pose),
            ..Object::from(Preview::Character(Box::new(character)))
        })
    }

    fn pose(&self, character: &mut Character) -> Result<PoseRequest> {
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
        Ok(if let Some(clip) = clip {
            character.capture_pose(Some(&ClipRef::Index(clip)), None, 0.0, Some(Play::Loop))?
        } else {
            PoseRequest::Bind
        })
    }

    /// The model of `look` dressed by `row` and `appearance` at the create slot `slot`, loaded in place (a host with no
    /// worker pool): its pieces read, and its textures waited for.
    fn build(
        &self,
        assets: &mut Assets,
        look: u32,
        slot: SelectSlot,
        row: Option<&CreationRow>,
        appearance: [u16; 2],
    ) -> Result<Option<(PreviewDressing, Object)>> {
        let Some((id, descriptor, equipment)) =
            self.descriptor(&assets.profile.profile, look, row, |id| {
                Character::read_descriptor(assets, id)
            })?
        else {
            return Ok(None);
        };
        let animation = AnimationSource::load(&assets.resolver, &assets.profile, &descriptor)?;
        let mut dressing = PreviewDressing {
            look,
            descriptor,
            skeleton: animation.skeleton().clone(),
            equipment,
            dimensions: LookDimensions::defaults(&assets.profile.profile),
        };
        let Some(outfit) = self.outfit(&dressing, appearance) else {
            return Ok(None);
        };
        dressing.dimensions = outfit.dimensions;
        let mut character =
            Character::load_outfit(assets, &id, dressing.descriptor.clone(), animation, outfit)?;
        let pose = self.pose(&mut character)?;
        assets.textures.finish_pending(LOAD_TIMEOUT)?;
        character.check()?;
        let object = Object {
            // GST-090A: at the slot's `create_position` and `create_scale`.
            placement: slot.create_placement(),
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

    /// GST-119: the face and hair slots whose part changes from appearance `old` to `new` on `character`, with the
    /// part each then shows (or none).
    fn part_changes(
        &self,
        character: &Character,
        dressing: &PreviewDressing,
        old: [u16; 2],
        new: [u16; 2],
    ) -> Result<Vec<(String, Option<AssetId>)>> {
        let Some(outfit) = self.outfit(dressing, new) else {
            return Ok(Vec::new());
        };
        let profile = self.items.profile().profile();
        let slots = [
            profile.str(looks::FACE_SLOT).unwrap_or(looks::DEFAULT_FACE_SLOT),
            profile.str(looks::HAIR_SLOT).unwrap_or(looks::DEFAULT_HAIR_SLOT),
        ];
        let mut changes = Vec::new();
        for ((slot, old), new) in slots.into_iter().zip(old).zip(new) {
            if old == new {
                continue;
            }
            let id = outfit.parts.get(slot).map(|asset| asset.parse()).transpose()?;
            if character
                .part_slots()
                .any(|(name, current)| name == slot && current != id.as_ref())
            {
                changes.push((slot.to_owned(), id));
            }
        }
        Ok(changes)
    }

    /// GST-119 in place (a host with no worker pool): the changed parts are read, and their textures waited for.
    fn change_parts(
        &self,
        assets: &mut Assets,
        character: &mut Character,
        dressing: &PreviewDressing,
        old: [u16; 2],
        new: [u16; 2],
    ) -> Result<()> {
        for (slot, id) in self.part_changes(character, dressing, old, new)? {
            character.apply(assets, CharacterAction::Part { slot, id })?;
        }
        Ok(())
    }
}

/// GST-114A: where the create screen's model stands: at the area's origin, turned by `angle` degrees.
fn area_placement(angle: f32) -> Placement {
    Placement {
        heading: angle.to_radians(),
        ..Placement::default()
    }
}

/// GST-114A: IWN-023's orthographic framing with `front.create.preview`: the fitted height F = h × `fit` + `margin`,
/// the camera looking at F ÷ 2 above the model's origin from in front of it, pitched down by `pitch`.
fn create_camera(dimensions: LookDimensions, settings: front::CreatePreviewSettings) -> Camera {
    let height = dimensions.height * settings.fit + settings.margin;
    let target = Vec3::Y * (height * 0.5);
    // The eye distance only sets depth. Leave room for the actor on both sides of the pivot.
    let distance = target.y + dimensions.radius + 1.0;
    Camera {
        target,
        distance,
        far: 2.0 * distance,
        yaw: std::f32::consts::PI,
        pitch: -settings.pitch.to_radians(),
        orthographic_height: Some(height),
        ..Camera::default()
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

#[cfg(test)]
mod screen_tests {
    use super::*;

    // GST-114A: IWN-023's framing with `front.create.preview`'s defaults: F = 1.38 h (Q-2278), looking at F ÷ 2 from in
    // front of the model, pitched down by 11.31°; a profile's `margin` adds to it.
    #[test]
    fn gst_114a_the_preview_frames_the_model_height_plus_its_margin() {
        let profile = cs_profile::Profile::defaults(
            &cs_profile::engine::profile_schema().unwrap(),
            &cs_profile::engine::engine_tables().unwrap(),
        );
        let settings = front::CreatePreviewSettings::from_profile(&profile).unwrap();
        assert_eq!(
            [settings.fit, settings.margin, settings.pitch, settings.turn],
            [1.38, 0.0, 11.31, -18.0]
        );
        let dimensions = LookDimensions {
            scale: [1.0; 3],
            radius: 0.5,
            height: 1.8,
        };
        let camera = create_camera(dimensions, settings);
        assert!((camera.orthographic_height.unwrap() - 2.484).abs() < 1e-5);
        assert!((camera.target.y - 1.242).abs() < 1e-5);
        assert_eq!([camera.target.x, camera.target.z], [0.0, 0.0]);
        assert_eq!(camera.yaw, std::f32::consts::PI);
        assert!((camera.pitch + 11.31_f32.to_radians()).abs() < 1e-6);
        let fitted = front::CreatePreviewSettings {
            fit: 1.5,
            margin: 0.0,
            ..settings
        };
        assert!((create_camera(dimensions, fitted).orthographic_height.unwrap() - 2.7).abs() < 1e-6);
        let margined = front::CreatePreviewSettings {
            fit: 1.0,
            margin: 0.2,
            ..settings
        };
        assert!((create_camera(dimensions, margined).orthographic_height.unwrap() - 2.0).abs() < 1e-6);
    }

    // GST-114A: 40° a second while inside, wrapping at 360°; back at the same speed outside, stopping at `turn`.
    #[test]
    fn gst_114a_the_turn_wraps_and_returns_to_turn() {
        assert!((preview_turned(0.0, true, 0.5) - 20.0).abs() < 1e-6);
        assert!((preview_turned(350.0, true, 0.5) - 10.0).abs() < 1e-4);
        assert!((preview_turned(30.0, false, 0.5) - 10.0).abs() < 1e-6);
        assert_eq!(preview_turned(10.0, false, 0.5), 0.0);
        assert_eq!(preview_turned(0.0, false, 1.0), 0.0);
        assert_eq!(PREVIEW_TURN_SPEED * 9.0, 360.0);
    }
}

#[cfg(test)]
#[cfg(all(feature = "gpu", feature = "dev"))]
mod preview_tests {
    use std::time::Instant;

    use cs_engine::tasks::{Next, Owner, PoolConfig, Stage, Task, TaskClass, TaskPool};
    use cs_platform::config::{Player, Registry};
    use cs_render::{GpuDevice, settings::RenderSettings};

    use super::*;

    /// Synthetic assets with the looks fixture whose loads run on a pool of two workers, as the client's do.
    fn pooled() -> (tempfile::TempDir, TaskPool, Assets) {
        let folder = tempfile::tempdir().unwrap();
        cs_testdata::generate_with_looks(folder.path()).unwrap();
        let resolver = crate::capture::Content::open(folder.path())
            .unwrap()
            .resolver()
            .unwrap();
        let profile = RuntimeProfile::load(&resolver, &[]).unwrap();
        let config = Registry::<Player>::new(cs_render::settings::config_keys())
            .unwrap()
            .load_with_env(Default::default(), &Default::default(), &[])
            .unwrap();
        let render = RenderSettings::from_config(&config).unwrap();
        let mut assets = Assets::new(GpuDevice::headless().unwrap(), resolver, profile, &render).unwrap();
        let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
        assets.tasks = Some(pool.sender());
        (folder, pool, assets)
    }

    /// Holds both of `pool`'s workers, for at most 30 s, until the returned sender is dropped.
    fn hold(pool: &TaskPool) -> std::sync::mpsc::Sender<()> {
        use std::sync::{Mutex, mpsc};

        let (release, wait) = mpsc::channel::<()>();
        let wait = Arc::new(Mutex::new(wait));
        let (started, running) = mpsc::channel();
        for _ in 0..2 {
            let (wait, started) = (Arc::clone(&wait), started.clone());
            let stage = Stage::new(move || {
                started.send(()).unwrap();
                let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(30));
                Next::done(())
            });
            let task = Task::new(Owner("test hold"), TaskClass::Blocking, "hold", stage).detached();
            pool.submit(task).unwrap();
        }
        for _ in 0..2 {
            running.recv_timeout(Duration::from_secs(30)).unwrap();
        }
        release
    }

    /// The model of look `look` (race `look`) with `appearance`, at a synthetic create slot.
    fn request(look: u32, appearance: [u16; 2]) -> ModelRequest {
        ModelRequest {
            key: PreviewKey {
                slot: 0,
                race: look as u16,
                class: 1,
                revision: 0,
                window: None,
            },
            look,
            slot: SelectSlot::new(0, [1.5, 0.25, -3.0], 0.0, 0.8, [0.0, 2.0, 0.0]),
            row: None,
            appearance,
        }
    }

    /// Runs `step`, which must not wait.
    fn timed<T>(step: impl FnOnce() -> T) -> T {
        let started = Instant::now();
        let value = step();
        let took = started.elapsed();
        assert!(took < Duration::from_secs(5), "the frame waited {took:?}");
        value
    }

    /// Frames until the newest request's model is built.
    fn finish(preview: &mut CreatePreview, assets: &mut Assets) -> Loaded {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(loaded) = timed(|| preview.finish_model(assets)).unwrap() {
                return loaded;
            }
            assert!(Instant::now() < deadline, "the model did not load");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn character(loaded: &Loaded) -> &Character {
        let Some((_, object)) = &loaded.model else {
            panic!("no model for look {}", loaded.request.look);
        };
        let Preview::Character(character) = &object.preview else {
            panic!("the preview is not a character");
        };
        character
    }

    fn part(character: &Character, slot: &str) -> Option<String> {
        character
            .part_slots()
            .find(|(name, _)| *name == slot)
            .and_then(|(_, id)| Some(id?.as_str().to_owned()))
    }

    fn worker_threads(preview: &CreatePreview) -> Vec<String> {
        let threads = preview.log.threads();
        assert!(
            threads.iter().all(|thread| thread.starts_with("cs-worker-")),
            "loads ran on {threads:?}"
        );
        // ENG-067 (Q-2138, Q-2154): the create preview's reads are `high`; only the select scene's slots block.
        let classes = preview.log.classes();
        assert!(
            classes.iter().all(|class| *class == TaskClass::High),
            "loads ran as {classes:?}"
        );
        threads
    }

    /// ENG-041, ENG-071, GST-120: a race or class change reads the tables (once) and the model's descriptor,
    /// animation, parts and plugs on the worker pool, never on the calling (frame) thread, and the frame does not wait
    /// for them: no model is there until they arrive (the drawn one stays). It is built in the frame they arrive from
    /// memory, with its textures still streaming in (no wait for them).
    #[test]
    fn eng_041_gst_120_a_race_or_class_change_is_read_on_the_pool_and_never_waited_for() {
        let (_folder, pool, mut assets) = pooled();
        let mut preview = CreatePreview::default();

        let release = hold(&pool);
        timed(|| preview.start_model(&assets, request(1, [0, 0])));
        assert!(timed(|| preview.finish_model(&mut assets)).unwrap().is_none());
        assert!(preview.log.threads().is_empty(), "{:?}", preview.log.threads());
        drop(release);
        let loaded = finish(&mut preview, &mut assets);
        assert_eq!(loaded.request.look, 1);
        let player = character(&loaded);
        assert_eq!(
            part(player, "face").as_deref(),
            Some("looks/parts/face00.part.glb")
        );
        assert_eq!(
            part(player, "upper").as_deref(),
            Some("characters/hero/upper.part.glb")
        );
        assert_eq!(
            player.failed_pieces(),
            None,
            "the frame waited for the model's textures"
        );
        assert!(
            assets.textures.has_pending_work(),
            "the frame waited for the model's textures"
        );
        assert!(preview.catalog.is_some());
        let first = worker_threads(&preview).len();
        assert_eq!(first, 1);

        // Another race: its model too is read on the pool, the tables are not read again.
        let release = hold(&pool);
        timed(|| preview.start_model(&assets, request(3, [0, 0])));
        assert!(timed(|| preview.finish_model(&mut assets)).unwrap().is_none());
        drop(release);
        let loaded = finish(&mut preview, &mut assets);
        assert_eq!(loaded.request.look, 3);
        let whole = character(&loaded);
        assert_eq!(
            part(whole, "upper").as_deref(),
            Some("looks/parts/whole.part.glb")
        );
        assert_eq!(
            whole.failed_pieces(),
            None,
            "the frame waited for the model's textures"
        );
        assert!(
            assets.textures.has_pending_work(),
            "the frame waited for the model's textures"
        );
        assert_eq!(worker_threads(&preview).len(), first + 1);
    }

    /// ENG-041, ENG-046, GST-117: two race changes in a row show only the second: the first one's load, though it
    /// has finished reading, is dropped unseen when the second replaces it.
    #[test]
    fn eng_041_gst_117_a_newer_race_supersedes_an_older_ones_load() {
        let (_folder, pool, mut assets) = pooled();
        let mut preview = CreatePreview::default();
        let release = hold(&pool);
        preview.start_model(&assets, request(3, [0, 0]));
        drop(release);
        let deadline = Instant::now() + Duration::from_secs(30);
        while preview.log.threads().is_empty() {
            assert!(Instant::now() < deadline, "the first change was not read");
            std::thread::sleep(Duration::from_millis(2));
        }
        std::thread::sleep(Duration::from_millis(200));
        timed(|| preview.start_model(&assets, request(1, [0, 0])));
        let loaded = finish(&mut preview, &mut assets);
        assert_eq!(loaded.request.look, 1, "the first change was shown");
        assert_eq!(
            part(character(&loaded), "upper").as_deref(),
            Some("characters/hero/upper.part.glb")
        );
        assert!(timed(|| preview.finish_model(&mut assets)).unwrap().is_none());
        worker_threads(&preview);
    }

    /// ENG-041, GST-119: a face and hair change reads the new parts on the worker pool and puts them on the drawn
    /// model without waiting for them; the previous parts stay drawn until they arrive.
    #[test]
    fn eng_041_gst_119_a_face_or_hair_change_reads_its_parts_on_the_pool() {
        let (_folder, pool, mut assets) = pooled();
        let mut preview = CreatePreview::default();
        preview.start_model(&assets, request(1, [0, 0]));
        let Loaded { request, model } = finish(&mut preview, &mut assets);
        let (dressing, mut object) = model.unwrap();
        preview.dressing = Some(dressing);
        preview.key = Some(request.key);
        let Preview::Character(character) = &mut object.preview else {
            panic!("the preview is not a character");
        };
        let ran = preview.log.threads().len();

        let release = hold(&pool);
        timed(|| preview.change_parts(&mut assets, character, [7, 7])).unwrap();
        assert_eq!(
            part(character, "face").as_deref(),
            Some("looks/parts/face00.part.glb")
        );
        assert_eq!(
            part(character, "hair").as_deref(),
            Some("looks/parts/hair00.part.glb")
        );
        assert_eq!(preview.log.threads().len(), ran);
        drop(release);
        let deadline = Instant::now() + Duration::from_secs(30);
        while preview.appearance != [7, 7] {
            assert!(Instant::now() < deadline, "the parts did not load");
            std::thread::sleep(Duration::from_millis(2));
            timed(|| preview.change_parts(&mut assets, character, [7, 7])).unwrap();
        }
        assert_eq!(
            part(character, "face").as_deref(),
            Some("looks/parts/face07.part.glb")
        );
        assert_eq!(
            part(character, "hair").as_deref(),
            Some("looks/parts/hair07.part.glb")
        );
        assert_eq!(
            character.failed_pieces(),
            None,
            "the frame waited for the parts' textures"
        );
        assert!(
            assets.textures.has_pending_work(),
            "the frame waited for the parts' textures"
        );
        assert_eq!(worker_threads(&preview).len(), ran + 1);
    }
}
