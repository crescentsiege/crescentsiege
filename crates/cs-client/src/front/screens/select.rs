//! Character selection (GST-090 to GST-104, GST-131 and GST-132), with the older select window (GST-092A, GST-100A)
//! and light on hover (GST-080B).

use std::time::Duration;

use cs_engine::{
    assets::manager::AssetState,
    front_scene::{SelectCamera, SelectDescriptor},
    loading::{LoadState, LoadingPhase},
    sets::LoadClass,
};
use cs_formats::{strings::format::Value, table::Value as TableValue};
use cs_profile::engine::front as profile_front;
use cs_ui::{
    UiEvent, UiFrame,
    input::{CursorPosition, NamedKey},
    windows::WindowId,
};

use super::world_list::clicked;

pub(crate) mod slots;
use crate::front::{
    CharacterSummary, FrontRuntime, Screen, ScreenAction,
    messages::{ClientMessage, DeleteResult, SessionRole},
};

/// Load request IDs of the front-end set's entries in character selection's loading tracker, apart from other
/// requests' IDs.
const FRONT_END_SET_IDS: u64 = 1 << 62;

/// The state of an entry of the front-end set requested again on the return to character selection.
type HeldState = Box<dyn Fn() -> AssetState + Send>;

#[derive(Default)]
pub(in crate::front) struct SelectState {
    camera: Option<SelectCamera>,
    skipped_path: bool,
    pub(in crate::front) has_list: bool,
    pub(in crate::front) loaded: bool,
    create_after_move: bool,
    pub(in crate::front) selecting: Option<u64>,
    delete: Option<Deletion>,
    /// The front-end set's entries the loading state still waits for, by request ID (ENG-063, ENG-067).
    front_end_set: Vec<(u64, HeldState)>,
    /// The scene host has built the select scene with every slot model (ENG-067, Q-2154).
    scene_ready: bool,
    /// GST-080B: the cursor at the last frame's input.
    cursor: Option<CursorPosition>,
    /// GST-080A: how many times a `moves` path started the scene's `move_sound`.
    move_sounds: u32,
    /// GST-100B: the `front.select.groups` paths already logged as naming no control.
    unresolved_groups: std::collections::BTreeSet<String>,
}

#[derive(Clone, Copy)]
enum Deletion {
    Confirm { slot: u8, id: u64 },
    Pending { slot: u8, id: u64 },
}

impl FrontRuntime {
    /// The camera sampled at F6, also used by the scene host to drive slot poses.
    pub fn select_camera(&self) -> Option<&SelectCamera> {
        self.select.camera.as_ref()
    }

    /// Whether the scene host builds the select scene's slot models on its worker pool (ENG-041): if so, the
    /// character-select context also waits until the host reports the scene built
    /// ([`Self::set_select_scene_ready`]), its `blocking` slot characters read on the pool while frames keep running
    /// (ENG-067, ENG-070, Q-2154). A host without a pool loads the scene in place once the context has ended.
    pub fn set_select_scene_host(&mut self, pooled: bool) {
        self.select_scene_host = pooled;
    }

    /// The scene host reports, each frame of the character-select context, whether the select scene is built with every
    /// slot model (or has none to build): the context may end once it is (GST-081, ENG-067). A newer list makes it
    /// unbuilt again.
    pub fn set_select_scene_ready(&mut self, ready: bool) {
        self.select.scene_ready = ready;
    }

    /// Whether character selection has its `CharacterList` (GST-081), which the select scene's slot models come from.
    pub fn select_list_arrived(&self) -> bool {
        self.select.has_list
    }

    pub(in crate::front) fn enter_select(&mut self) {
        let profile = &self.content.profile;
        self.select.camera =
            match SelectDescriptor::for_nation(profile, self.cursor_nation()).and_then(|descriptor| {
                descriptor
                    .map(|desc| SelectCamera::new(desc, profile))
                    .transpose()
            }) {
                Ok(camera) => camera,
                Err(error) => {
                    tracing::error!(%error, "could not start character selection camera");
                    None
                }
            };
        self.select_slot = self
            .select_camera()
            .and_then(SelectCamera::in_view)
            .unwrap_or_default();
        self.sync_select_camera();
        self.loading = self.options.startup.loading();
        self.ui_enabled = false;
    }

    /// Makes character selection's loading state wait for the front-end set requested again on the return from the
    /// world (ENG-063, Q-1692): each sound the front-end windows' layouts name and the front-end music's streamed
    /// entry becomes a `blocking` request of phase `start` (ENG-067), done once ready or failed (a failed sound plays
    /// silent, ENG-056). The screen stays black and its UI disabled until then (GST-081, `SelectBlack`).
    pub(in crate::front) fn wait_for_front_end_set(&mut self) {
        let front_end = &self.content.front_end_layouts;
        let sounds = self
            .layout_sounds
            .iter()
            .filter(|(id, _)| front_end.contains(*id))
            .flat_map(|(_, sounds)| sounds)
            .map(|handle| {
                let handle = handle.clone();
                Box::new(move || handle.state()) as HeldState
            });
        let music = self
            .front_music_hold
            .clone()
            .map(|handle| Box::new(move || handle.state()) as HeldState);
        let held: Vec<_> = sounds.chain(music).collect();
        for (index, state) in (0_u64..).zip(held) {
            let id = FRONT_END_SET_IDS | index;
            if self
                .loading
                .request(id, LoadClass::Blocking(LoadingPhase::Start), 1)
            {
                self.select.front_end_set.push((id, state));
            }
        }
        self.poll_front_end_set();
    }

    fn poll_front_end_set(&mut self) {
        let loading = &mut self.loading;
        self.select.front_end_set.retain(|(id, state)| {
            let done = match state() {
                AssetState::Ready => LoadState::Ready,
                AssetState::Failed => LoadState::Failed,
                AssetState::Queued | AssetState::Loading => return true,
            };
            loading.set_state(*id, done);
            false
        });
    }

    pub(in crate::front) fn tick_select(&mut self) {
        if !self.select.loaded {
            self.poll_front_end_set();
            if !self.select.has_list
                || !self.loading.blocking_done()
                || (self.select_scene_host && !self.select.scene_ready)
            {
                return;
            }
            self.select.loaded = true;
            self.ui_enabled = true;
        }
        let was_playing = std::mem::take(&mut self.select.skipped_path) || self.path_playing();
        let hover = self.cursor_in_start_region();
        if let Some(camera) = &mut self.select.camera {
            camera.set_hover(hover);
            camera.advance(Duration::from_secs_f32(self.time.dt));
        }
        self.sync_select_camera();
        // GST-100A: the older select window stays shown and drawn during camera moves.
        if self.select_corners() && self.path_playing() && self.create.is_none() && self.rename.is_none() {
            self.show_select_bar();
        }
        if !self.path_playing() && self.create.is_none() {
            if std::mem::take(&mut self.select.create_after_move) && self.slot_is_empty(self.select_slot) {
                self.open_create();
            } else if self.rename.is_none() {
                self.show_select_bar();
                if !was_playing {
                    self.refresh_select_labels();
                }
            }
        }
        self.place_select_window();
        self.sync_select_info();
        self.tick_create();
    }

    /// GST-080A: how many times character selection has started its scene's `move_sound` (each time a `moves` path
    /// started, when the sound table has the sound's row with an asset).
    pub fn select_move_sounds(&self) -> u32 {
        self.select.move_sounds
    }

    /// GST-080A: plays the scene's `move_sound` once, not positional, on the effects volume, as a UI one-shot. A sound
    /// with no row with an asset is logged.
    fn play_move_sound(&mut self) {
        use cs_formats::table::{Nullable, Str};
        let Some(sound) = self
            .select_camera()
            .and_then(|camera| camera.descriptor().move_sound())
        else {
            return;
        };
        let asset = self.content.tables.get("sound").and_then(|table| {
            let ids = table.column::<u32>("id").ok()?;
            let assets = table.column::<Nullable<Str>>("asset").ok()?;
            ids.iter()
                .zip(assets.iter())
                .find(|(id, _)| *id == sound && *id != 0)
                .and_then(|(_, asset)| asset)
                .map(str::to_owned)
        });
        let Some(asset) = asset else {
            tracing::warn!(
                sound,
                "the select scene's move sound has no sound row with an asset"
            );
            return;
        };
        self.select.move_sounds += 1;
        self.play_ui_sound(&UiEvent::PlayUiOneShot {
            asset,
            sound,
            max_instances: 0,
        });
    }

    /// GST-100A: `front.select.form = "corners"`.
    fn select_corners(&self) -> bool {
        profile_front::select_corners(&self.content.profile)
    }

    /// GST-080B: whether the last frame's cursor is inside the scene's `start_region`.
    fn cursor_in_start_region(&self) -> bool {
        self.start_region_pixels()
            .zip(self.select.cursor)
            .is_some_and(|(region, point)| cs_ui::placement::contains_exclusive(region, point))
    }

    /// GST-100A: the older select window covers the viewport and places its buttons one by one, each as high as its
    /// layout draws it: `delete` centred with its top at y = 20, `exit` centred 10 px above the bottom and `back` with
    /// its bottom 10 px above `exit`'s top (Q-2313), `left` and `right` on `exit`'s row, `left` ending W ÷ 40 px before
    /// `exit`'s left edge and `right` starting W ÷ 40 px after its right edge.
    fn place_select_window(&mut self) {
        if profile_front::select_in_groups(&self.content.profile) {
            self.place_select_groups();
            return;
        }
        if !self.select_corners() {
            return;
        }
        let Some(window) = self.ui.windows.named_window("character_select") else {
            return;
        };
        let [width, height] = self
            .ui
            .windows
            .viewport()
            .map(|n| i32::try_from(n).unwrap_or(i32::MAX));
        let nodes = ["delete", "exit", "back", "left", "right"].map(|role| self.control(window, role));
        let [delete, exit, back, left, right] = nodes;
        let rect = [0, 0, width, height];
        if self.ui.windows.window(window).is_some_and(|w| w.rect() != rect) {
            let [x, y, _, _] = self.ui.windows.window(window).map_or([0; 4], |w| w.rect());
            self.ui.windows.offset_window(window, [-x, -y]);
            self.ui.windows.set_region(window, rect);
        }
        let Some(tree) = self.ui.windows.window_mut(window).map(|window| &mut window.tree) else {
            return;
        };
        let size = |tree: &cs_ui::tree::UiTree, id: Option<cs_ui::NodeId>| {
            id.and_then(|id| tree.node(id)).map(|node| {
                let [l, t, r, b] = node.rect;
                [r - l, b - t]
            })
        };
        let margin = (f64::from(width) / 40.0).round() as i32;
        let exit_bottom = height - 10;
        let exit_top = size(tree, exit).map_or(exit_bottom, |[_, h]| exit_bottom - h);
        let centred = |w: i32| (width - w) / 2;
        // Q-2276: the arrows stand beside `exit`, W ÷ 40 px clear of its edges (the centre line without one).
        let exit_width = size(tree, exit).map_or(0, |[w, _]| w);
        let exit_left = centred(exit_width);
        let exit_right = exit_left + exit_width;
        let mut place = |id: Option<cs_ui::NodeId>, at: &dyn Fn([i32; 2]) -> [i32; 2]| {
            if let (Some(id), Some(dimensions)) = (id, size(tree, id)) {
                super::world_list::translate_to(tree, id, at(dimensions));
            }
        };
        place(delete, &|[w, _]| [centred(w), 20]);
        place(exit, &|[w, h]| [centred(w), exit_bottom - h]);
        // Q-2313: `back` follows `exit`'s top, whatever height the layout draws them at.
        place(back, &|[w, h]| [centred(w), exit_top - 10 - h]);
        place(left, &|[w, _]| [exit_left - margin - w, exit_top]);
        place(right, &|_| [exit_right + margin, exit_top]);
    }

    /// GST-100B: the window in groups covers the viewport W × H, so each part stands at its layout coordinates; then
    /// each `front.select.groups` entry, in list order, places its control (w × h its authored size, an image with
    /// `width` first stretched to ⌊`width` × W⌋ wide) with its top-left at x = ⌊ax × W − px × w⌋ + offset x,
    /// y = ⌊ay × H − py × h⌋ + offset y, its children moving with it. A path naming no control is logged once.
    fn place_select_groups(&mut self) {
        let Some(window) = self.ui.windows.named_window("character_select") else {
            return;
        };
        let viewport = self.ui.windows.viewport();
        let [width, height] = viewport.map(|n| i32::try_from(n).unwrap_or(i32::MAX));
        let rect = [0, 0, width, height];
        if self.ui.windows.window(window).is_some_and(|w| w.rect() != rect) {
            let [x, y, _, _] = self.ui.windows.window(window).map_or([0; 4], |w| w.rect());
            self.ui.windows.offset_window(window, [-x, -y]);
            self.ui.windows.set_region(window, rect);
        }
        let groups = profile_front::SelectGroup::list(&self.content.profile);
        let Some(tree) = self.ui.windows.window_mut(window).map(|window| &mut window.tree) else {
            return;
        };
        let scale = tree.scale().factor();
        let [w_viewport, h_viewport] = viewport.map(f64::from);
        for group in groups {
            let Some((id, [left, top, right, bottom])) = tree
                .find(group.path.split('/'))
                .and_then(|id| Some((id, tree.layout_rect(id)?)))
            else {
                if self.select.unresolved_groups.insert(group.path.clone()) {
                    tracing::warn!(path = %group.path, "a front.select.groups path names no select window control");
                }
                continue;
            };
            let mut w = right.saturating_sub(left);
            let h = bottom.saturating_sub(top);
            if let Some(share) = group.width
                && let Some(node) = tree.node_mut(id)
                && matches!(node.kind, cs_formats::layout::NodeKind::Image { .. })
            {
                w = (share * w_viewport).floor() as i32;
                let [l, t, _, _] = node.rect;
                node.rect = [l, t, l.saturating_add(w), t.saturating_add(h)];
            }
            let offset = group.offset.map(|n| (f64::from(n) * scale).round() as i32);
            let [ax, ay] = group.at;
            let [px, py] = group.pivot;
            let x = (ax * w_viewport - px * f64::from(w)).floor() as i32;
            let y = (ay * h_viewport - py * f64::from(h)).floor() as i32;
            super::world_list::translate_to(
                tree,
                id,
                [x.saturating_add(offset[0]), y.saturating_add(offset[1])],
            );
        }
    }

    /// GST-092A: the one information text is hidden while GST-080B's slot in view is not lit.
    fn sync_select_info(&mut self) {
        if !profile_front::select_info_bound(&self.content.profile) {
            return;
        }
        let lit = self.select_camera().is_none_or(SelectCamera::lit);
        let Some(window) = self.ui.windows.named_window("character_select") else {
            return;
        };
        self.hide_role(window, profile_front::SELECT_INFO_ROLE, !lit);
        // It stays at the layout's own coordinates at every viewport size.
        let authored = profile_front::screen_path(
            &self.content.profile,
            "character_select",
            profile_front::SELECT_INFO_ROLE,
        )
        .and_then(|path| {
            let asset = self.ui.windows.window(window)?.layout_asset()?;
            let layout = self.ui.windows.layout(asset)?;
            layout.root.find_path(path.split('/')).map(|node| node.rect)
        });
        if let Some([left, top, _, _]) = authored
            && let Some(info) = self.control(window, profile_front::SELECT_INFO_ROLE)
            && let Some(tree) = self.ui.windows.window_mut(window).map(|window| &mut window.tree)
        {
            super::world_list::translate_to(tree, info, [left, top]);
        }
    }

    fn sync_select_camera(&mut self) {
        let (path, time) = self
            .select_camera()
            .and_then(SelectCamera::path)
            .map_or((None, 0.0), |(path, time)| (Some(path.to_owned()), time));
        self.set_camera_path(path, time);
    }

    fn path_playing(&self) -> bool {
        self.select_camera().is_some_and(SelectCamera::playing)
    }

    pub(super) fn show_select_bar(&mut self) {
        if let Some(window) = self.ui.windows.named_window("character_select") {
            if self.ui.windows.show(window, true) {
                self.ui.windows.focus(window);
            }
        } else if let Some(window) = self.open_window("character_select", true, true) {
            for role in ["name", "level", "class", profile_front::SELECT_INFO_ROLE] {
                self.set_role_text(window, role, String::new());
            }
            self.place_select_window();
            self.sync_select_info();
        }
    }

    pub(in crate::front) fn refresh_select_labels(&mut self) {
        if !self.path_playing()
            && !self.select.skipped_path
            && let Some(window) = self.ui.windows.named_window("character_select")
        {
            self.update_select_labels(window);
        }
    }

    fn update_select_labels(&mut self, window: WindowId) {
        if profile_front::select_info_bound(&self.content.profile) {
            let info = self.select_info_text();
            self.set_role_text(window, profile_front::SELECT_INFO_ROLE, info);
            return;
        }
        let (name, level, class) = self
            .character_in_view()
            .map_or_else(Default::default, |character| {
                let profile = &self.content.profile;
                let class = profile
                    .front_data()
                    .creation
                    .table("classes")
                    .and_then(|table| table.get(u32::from(character.class)))
                    .and_then(|row| row.get("name"));
                let class = match class {
                    Some(TableValue::Text(id) | TableValue::Str(id)) => {
                        self.content.format(&self.options.language, id, &[])
                    }
                    _ => String::new(),
                };
                let level = self.content.format(
                    &self.options.language,
                    profile.str("front.select.level").unwrap_or("front.select.level"),
                    &[("level", Value::UInt(u64::from(character.level)))],
                );
                (character.name.clone(), level, class)
            });
        for (role, text) in [("name", name), ("level", level), ("class", class)] {
            self.set_role_text(window, role, text);
        }
    }

    /// GST-092A: `front.select.info` (level, class, name) for the used slot in view, else `front.select.empty_hint`.
    fn select_info_text(&self) -> String {
        let profile = &self.content.profile;
        let language = &self.options.language;
        let Some(character) = self.character_in_view() else {
            let id = profile
                .str(profile_front::SELECT_EMPTY_HINT)
                .unwrap_or(profile_front::SELECT_EMPTY_HINT);
            return self.content.format(language, id, &[]);
        };
        let class = match profile
            .front_data()
            .creation
            .table("classes")
            .and_then(|table| table.get(u32::from(character.class)))
            .and_then(|row| row.get("name"))
        {
            Some(TableValue::Text(id) | TableValue::Str(id)) => self.content.format(language, id, &[]),
            _ => String::new(),
        };
        let id = profile
            .str(profile_front::SELECT_INFO)
            .unwrap_or(profile_front::SELECT_INFO);
        self.content.format(
            language,
            id,
            &[
                ("level", Value::UInt(u64::from(character.level))),
                ("class", Value::Text(&class)),
                ("name", Value::Text(&character.name)),
            ],
        )
    }

    fn character_in_view(&self) -> Option<&CharacterSummary> {
        self.slots.get(usize::from(self.select_slot))?.as_ref()
    }

    fn slot_is_empty(&self, slot: u8) -> bool {
        matches!(self.slots.get(usize::from(slot)), Some(None))
    }

    fn select_bar_active(&self) -> bool {
        self.select.loaded
            && self.select.has_list
            && !self.path_playing()
            && !self.select.create_after_move
            && self.create.is_none()
            && self.rename.is_none()
            && self.select.selecting.is_none()
            && self.select.delete.is_none()
            && self.boxes.is_empty()
            && self.ui_enabled
    }

    pub(in crate::front) fn select_key(&mut self, key: &NamedKey) -> Option<ScreenAction> {
        if self.rename.is_some() {
            return self.rename_key(key);
        }
        if self.create.is_some() {
            // GST-114A: on the create screen only `cancel` leaves; Escape does nothing.
            return (*key == NamedKey::Escape && !self.create_screen_open())
                .then_some(ScreenAction::CreateCancel);
        }
        match key {
            NamedKey::Escape if self.path_playing() => Some(ScreenAction::SelectSkipPath),
            // GST-100A: in the older select window Escape acts as `exit` when no path plays.
            NamedKey::Escape if self.select_corners() => Some(ScreenAction::SelectExit),
            NamedKey::ArrowLeft => Some(ScreenAction::SelectMoveLeft),
            NamedKey::ArrowRight => Some(ScreenAction::SelectMoveRight),
            NamedKey::Enter => Some(ScreenAction::SelectStart),
            _ => None,
        }
    }

    pub(in crate::front) fn select_input(&mut self, frame: &UiFrame) {
        self.select.cursor = frame.input.cursor;
        if self.rename.is_some() {
            self.rename_input(frame);
            return;
        }
        if self.create.is_some() {
            self.create_input(frame);
            return;
        }
        if !self.select_bar_active() {
            return;
        }
        let Some(window) = self.ui.windows.named_window("character_select") else {
            return;
        };
        let mut button_pressed = false;
        for (role, action) in [
            ("start", ScreenAction::SelectStart),
            ("create", ScreenAction::SelectCreate),
            ("delete", ScreenAction::SelectDelete),
            ("back", ScreenAction::SelectBack),
            ("exit", ScreenAction::SelectExit),
            ("left", ScreenAction::SelectMoveLeft),
            ("right", ScreenAction::SelectMoveRight),
        ] {
            if let Some(node) = self.control(window, role) {
                if clicked(frame, node) {
                    self.queue_action(action);
                    return;
                }
                button_pressed |= frame.events.contains(&UiEvent::Down { node });
            }
        }
        if frame.input.left.press && !button_pressed && self.in_start_region(frame) {
            self.queue_action(ScreenAction::SelectStart);
        }
    }

    fn in_start_region(&self, frame: &UiFrame) -> bool {
        let Some(region) = self.start_region_pixels() else {
            return false;
        };
        let Some(point) = frame.input.cursor else {
            return false;
        };
        cs_ui::placement::contains_exclusive(region, point)
    }

    /// GST-102: the select scene's `start_region` as the pixel rectangle `[l, t, r, b]` of the current viewport, each
    /// edge floored; the left and top edges are inside it, the right and bottom ones are not. None when the nation
    /// has no select scene or its scene no `start_region` (GST-080, Q-2111).
    pub(crate) fn start_region_pixels(&self) -> Option<[i32; 4]> {
        let [left, top, right, bottom] = self.select_camera()?.descriptor().start_region()?;
        let [width, height] = self.ui.windows.viewport().map(f64::from);
        let edge = |fraction: f64, size: f64| (fraction * size).floor() as i32;
        Some([
            edge(left, width),
            edge(top, height),
            edge(right, width),
            edge(bottom, height),
        ])
    }

    pub(in crate::front) fn select_action(&mut self, action: ScreenAction) -> bool {
        use ScreenAction::*;

        if action == SelectSkipPath {
            if self.select.loaded && self.select.camera.as_mut().is_some_and(SelectCamera::finish_path) {
                self.select.skipped_path = true;
                self.sync_select_camera();
                return true;
            }
            return false;
        }
        if !self.select_bar_active() {
            return false;
        }
        match action {
            SelectMove { slot } => return self.move_slot(slot),
            SelectMoveLeft | SelectMoveRight => return self.step_slot(action == SelectMoveRight),
            SelectStart | SelectStartEmpty => {
                if let Some(id) = self.character_in_view().map(|character| character.id) {
                    self.select.selecting = Some(id);
                    self.ui_enabled = false;
                    let _ = self.queue_front(SessionRole::World, ClientMessage::SelectCharacter { id });
                } else {
                    self.open_create();
                }
            }
            SelectCreate => self.begin_create(),
            SelectDelete => return self.begin_delete(),
            SelectBack => self.back_to_login(),
            SelectExit => return self.post_box("select.exit", &[]),
            _ => return false,
        }
        true
    }

    fn move_slot(&mut self, slot: u8) -> bool {
        if usize::from(slot) >= self.slots.len() || slot == self.select_slot {
            return false;
        }
        if let Some(camera) = &mut self.select.camera
            && !camera.move_to(slot)
        {
            return false;
        }
        self.select_slot = slot;
        self.sync_select_camera();
        // GST-080A: a `moves` path starting plays the scene's turn sound; a cut plays none.
        if self.path_playing() {
            self.play_move_sound();
        }
        // GST-100A: the older select window stays shown during camera moves.
        if self.path_playing() && !self.select_corners() {
            self.hide_select_bar();
        } else {
            self.refresh_select_labels();
        }
        true
    }

    /// GST-114A: leaving the create screen puts `first_slot` in view (slot 0 without a select scene), with no camera
    /// move: a move path to it, if any, ends at once.
    pub(super) fn cut_to_first_slot(&mut self) {
        let slot = self
            .select_camera()
            .and_then(|camera| camera.descriptor().first_slot())
            .unwrap_or_default();
        if let Some(camera) = &mut self.select.camera
            && camera.move_to(slot)
        {
            camera.finish_path();
        }
        self.select_slot = self
            .select_camera()
            .and_then(SelectCamera::in_view)
            .unwrap_or(slot);
        self.select.create_after_move = false;
        self.sync_select_camera();
    }

    fn step_slot(&mut self, right: bool) -> bool {
        let order: Vec<u8> = self.select_camera().map_or_else(
            || (0..self.slots.len() as u8).collect(),
            |camera| camera.descriptor().slot_order().collect(),
        );
        let Some(index) = order.iter().position(|slot| *slot == self.select_slot) else {
            return false;
        };
        let next = if right {
            index.checked_add(1)
        } else {
            index.checked_sub(1)
        };
        next.and_then(|index| order.get(index))
            .is_some_and(|slot| self.move_slot(*slot))
    }

    fn begin_create(&mut self) {
        if self.slot_is_empty(self.select_slot) {
            self.open_create();
            return;
        }
        let slot = if let Some(camera) = self.select_camera() {
            camera
                .descriptor()
                .create_order()
                .find(|slot| self.slot_is_empty(*slot))
        } else {
            (0..self.slots.len() as u8).find(|slot| self.slot_is_empty(*slot))
        };
        if let Some(slot) = slot {
            if self.move_slot(slot) {
                if self.path_playing() {
                    self.select.create_after_move = true;
                } else {
                    self.open_create();
                }
            }
        } else {
            self.post_box("select.no_free_slot", &[]);
        }
    }

    pub(super) fn hide_select_bar(&mut self) {
        if let Some(window) = self.ui.windows.named_window("character_select") {
            self.ui.windows.hide_immediately(window);
        }
    }

    pub(in crate::front) fn choose_select_character(&mut self, id: u64) {
        if self.select.selecting == Some(id)
            && let Some(camera) = &mut self.select.camera
        {
            camera.choose();
        }
    }

    pub(in crate::front) fn select_session_closed(&mut self) {
        self.select.has_list = false;
        self.select.selecting = None;
        self.select.delete = None;
        self.close_rename();
    }

    fn begin_delete(&mut self) -> bool {
        if self.content.profile.str("front.select.delete") == Some("disabled") {
            return self.post_box("select.delete_disabled", &[]);
        }
        let Some(character) = self.character_in_view() else {
            return false;
        };
        let (id, name) = (character.id, character.name.clone());
        if !self.post_box("select.delete_prompt", &[("name", Value::Text(&name))]) {
            return false;
        }
        self.select.delete = Some(Deletion::Confirm {
            slot: self.select_slot,
            id,
        });
        true
    }

    pub(in crate::front) fn answer_delete(&mut self, yes: bool, text: String) {
        let Some(Deletion::Confirm { slot, id }) = self.select.delete else {
            return;
        };
        self.select.delete = yes.then_some(Deletion::Pending { slot, id });
        if yes {
            let _ = self.queue_front(
                SessionRole::World,
                ClientMessage::DeleteCharacter {
                    id,
                    confirm_name: text,
                },
            );
        }
    }

    pub(in crate::front) fn finish_delete(&mut self, result: DeleteResult) {
        let Some(Deletion::Pending { slot, id }) = self.select.delete else {
            return;
        };
        self.select.delete = None;
        let (role, code) = match result {
            DeleteResult::Ok => {
                if let Some(target) = self.slots.get_mut(usize::from(slot))
                    && target.as_ref().is_some_and(|character| character.id == id)
                {
                    *target = None;
                }
                self.refresh_select_labels();
                if self.slots.iter().all(Option::is_none) {
                    let nation = self.nation;
                    self.after_character_list();
                    if self.pending_screen != Some(Screen::NationSelect) {
                        self.nation = nation;
                    }
                }
                return;
            }
            DeleteResult::NameMismatch => ("select.delete_failed.name_mismatch", 1),
            DeleteResult::NotFound => ("select.delete_failed.not_found", 2),
            DeleteResult::LevelTooHigh => ("select.delete_failed.level_too_high", 3),
            DeleteResult::NotAllowed => ("select.delete_failed.not_allowed", 4),
        };
        self.post_box(role, &[("code", Value::UInt(code))]);
    }
}
