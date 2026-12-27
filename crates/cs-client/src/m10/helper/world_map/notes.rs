//! HLP-069 to HLP-076 GM movement, note editing, persistence and minimap hover.

use cs_profile::engine::hud::HudSettings;

use super::*;

impl FrontRuntime {
    pub(super) fn stored_map_notes(&self) -> Vec<Note> {
        self.settings
            .store
            .effective(NOTES)
            .map(|effective| effective.value.clone())
            .and_then(|value| value.try_into().ok())
            .unwrap_or_default()
    }

    fn store_map_notes(&mut self, notes: Vec<Note>) {
        let value = toml::Value::Array(
            notes
                .iter()
                .filter_map(|note| toml::Value::try_from(note).ok())
                .collect(),
        );
        if let Err(error) = self.settings.store.commit(NOTES, value) {
            tracing::warn!(%error, "map notes could not be saved");
        }
    }

    fn map_gm(&self) -> bool {
        i64::from(self.input.world.gm_level)
            >= self.content.profile.int("hlp.world_map.gm_level").unwrap_or(1)
    }

    pub(super) fn map_note_marker(&self, note: &Note, area: [f32; 4], scale: f32) -> Option<map::Marker> {
        if !(0.0..=1.0).contains(&note.u) || !(0.0..=1.0).contains(&note.v) {
            return None;
        }
        let row = map::kind(&self.content.profile, note.kind)?;
        map::marker(row, map::centre(note, area), scale, note.text.clone())
    }

    pub(super) fn note_input(&mut self, frame: &UiFrame, point: Option<[f32; 2]>, page: u16) {
        let Some(point) = point else {
            self.nqp_hidden(MAP, "grp_note_tip", true);
            return;
        };
        let gm = self.map_gm();
        let area = self.map_rect("area_notes");
        let notes = self.stored_map_notes();
        let hit = area.and_then(|area| {
            let tree = self.map_tree()?;
            notes.iter().enumerate().rev().find(|(_, note)| {
                if note.page != page {
                    return false;
                }
                self.map_note_marker(note, area, tree.scale().factor() as f32)
                    .and_then(|marker| marker.quad(marker.pos, area, tree.scale().filter()))
                    .is_some_and(|quad| map::contains(quad.rect, point))
            })
        });
        // The tip's state for this frame is set once: hiding it and showing it again in one frame would set the
        // push buttons beneath it back to normal on every frame the cursor rests on a note (UIS-030, Q-2088).
        let tip = hit
            .filter(|_| !gm && !frame.input.left.press && !frame.input.right.press)
            .zip(area);
        if !tip.is_some_and(|((_, note), area)| {
            self.show_note_tip(MAP, area, map::centre(note, area), &note.text)
        }) {
            self.nqp_hidden(MAP, "grp_note_tip", true);
        }
        if let Some((index, note)) = hit {
            if frame.input.right.press {
                self.open_note_editor(Some(index), note.clone());
                self.position_note_popups();
                return;
            }
        } else if frame.input.right.press {
            if let Some(overview) = self.overview() {
                self.select_map_page(overview);
            }
            return;
        }
        if gm {
            if hit.is_none() && frame.input.left.double {
                self.map_gm_move(page, point);
            }
            return;
        }
        if hit.is_some() || !frame.input.left.press || !self.settings.store.character_ready() {
            return;
        }
        let Some([l, t, r, b]) = area.filter(|&area| map::contains(area, point)) else {
            return;
        };
        let limit = self.content.profile.int("hlp.world_map.max_notes").unwrap_or(256) as usize;
        if limit == 0
            || map::kind(&self.content.profile, 0).is_none()
            || self.nqp_control(MAP, ENTRY).is_none()
        {
            return;
        }
        if notes.len() >= limit {
            self.nqp_info(self.nqp_text("map.notes_full", &[]), u32::MAX);
            return;
        }
        self.open_note_editor(
            None,
            Note {
                page,
                kind: 0,
                u: (point[0] - l) / (r - l),
                v: (point[1] - t) / (b - t),
                text: String::new(),
            },
        );
        self.position_note_popups();
    }

    fn map_gm_move(&mut self, page: u16, point: [f32; 2]) {
        let Some(row) = self.map_page(page) else { return };
        let Some(player) = self.player.as_ref() else {
            return;
        };
        if map::column(row.get("kind")) != Some("zone") || !map::zone_in(row, "zones", player.zone) {
            return;
        }
        let Some(proj) = self
            .map_tree()
            .and_then(|tree| map::projection(&self.content.profile, tree, row, self.nqp_nation()))
        else {
            return;
        };
        if !map::contains(proj.pixels, point) {
            return;
        }
        let [x, z] = proj.inverse(point);
        if !x.is_finite() || !z.is_finite() {
            return;
        }
        let settings = HudSettings::from_profile(&self.content.profile);
        let displayed_z = z * f32::from(settings.coords_z_sign);
        let decimal = |n: f32| format!("{:.1}", (f64::from(n) * 10.0).trunc() / 10.0);
        let line = self
            .content
            .profile
            .str("hlp.world_map.gm_move")
            .unwrap_or("goto {zone} {x} {z}")
            .replace("{zone}", &player.zone.to_string())
            .replace("{x}", &decimal(x))
            .replace("{z}", &decimal(displayed_z));
        if let Err(error) = self.send_world(crate::session::messages::ClientMessage::GmCommand { line }) {
            tracing::warn!(%error, "world map move request failed");
        }
    }

    fn open_note_editor(&mut self, index: Option<usize>, note: Note) {
        let (Some(id), Some(entry)) = (self.nqp_window(MAP), self.nqp_control(MAP, ENTRY)) else {
            return;
        };
        let limit = self.content.profile.int("hlp.world_map.note_bytes").unwrap_or(40) as u16;
        let Some(window) = self.ui.windows.window_mut(id) else {
            return;
        };
        let Some(node) = window.tree.node_mut(entry) else {
            return;
        };
        let NodeKind::Entry(spec) = &mut node.kind else {
            return;
        };
        spec.max_bytes = limit;
        spec.multi_line = true;
        node.text = Some(note.text.clone());
        node.control = ControlState::Entry(Default::default());
        self.nqp.map.editor = Some(Editor { index, note });
        self.nqp_hidden(MAP, "grp_note_tip", true);
        self.nqp_hidden(MAP, "grp_note_edit", false);
        for (role, hidden) in [
            ("btn_save", index.is_some()),
            ("btn_cancel", index.is_some()),
            ("btn_revise", index.is_none()),
            ("btn_delete", index.is_none()),
            (
                "btn_send",
                self.helper_optional_text("map.send_unavailable").is_none(),
            ),
        ] {
            self.nqp_hidden(MAP, &format!("grp_note_edit/{role}"), hidden);
        }
        self.focus_note_entry();
    }

    pub(super) fn focus_note_entry(&mut self) {
        let entry = self.nqp_control(MAP, ENTRY);
        if let Some(window) = self.nqp_window(MAP).and_then(|id| self.ui.windows.window_mut(id)) {
            window.tree.focus_entry(entry);
        }
    }

    pub(super) fn note_editor_input(&mut self, frame: &UiFrame, escape: bool) {
        let clicked = |this: &Self, role: &str| this.nqp_clicked(frame, MAP, role);
        if escape
            || clicked(self, "grp_note_edit/btn_close_edit")
            || clicked(self, "grp_note_edit/btn_cancel")
        {
            self.close_map_popups();
            return;
        }
        if clicked(self, "grp_note_edit/btn_send") {
            self.nqp_set_text(MAP, "grp_msg/txt_msg", self.nqp_text("map.send_unavailable", &[]));
            self.nqp_hidden(MAP, "grp_msg", false);
            if let Some(window) = self.nqp_window(MAP).and_then(|id| self.ui.windows.window_mut(id)) {
                window.tree.focus_entry(None);
            }
            return;
        }
        if clicked(self, "grp_note_edit/btn_kind") {
            self.nqp_hidden(MAP, "grp_kind", self.map_shown("grp_kind"));
            return;
        }
        // HLP-073 and HLP-073A (Q-2411): a kind button in `grp_kind` counts while that popup shows; one inside the
        // editor counts whenever the editor is open (the caller skips this while `grp_msg` shows). Either changes
        // the kind at once and gives `edit_note` the focus again, keeping the editor and its text.
        let kind_popup = self.map_shown("grp_kind");
        let kind = self
            .content
            .profile
            .list("hlp.world_map.note_kinds")
            .unwrap_or_default()
            .iter()
            .find_map(|row| {
                let path = field(row, "button").and_then(profile_str)?;
                let path = cs_profile::engine::ui_bindings::foundation::world_map_note_kind_path(path);
                if !(kind_popup || path.starts_with("grp_note_edit/")) || !clicked(self, &path) {
                    return None;
                }
                row_int(row, "kind").map(|kind| kind as u8)
            });
        if let Some(kind) = kind
            && let Some(editor) = &mut self.nqp.map.editor
        {
            editor.note.kind = kind;
            if kind_popup {
                self.nqp_hidden(MAP, "grp_kind", true);
            }
            self.focus_note_entry();
        }
        let save = clicked(self, "grp_note_edit/btn_save") || clicked(self, "grp_note_edit/btn_revise");
        let delete = clicked(self, "grp_note_edit/btn_delete");
        if (save || delete)
            && let Some(mut editor) = self.nqp.map.editor.take()
        {
            let mut notes = self.stored_map_notes();
            if save {
                if let Some(text) = self
                    .nqp_control(MAP, ENTRY)
                    .and_then(|entry| self.map_tree()?.node(entry)?.text.as_deref())
                {
                    editor.note.text = text.replace(['\n', '\r'], " ");
                }
                if let Some(index) = editor.index {
                    if let Some(note) = notes.get_mut(index) {
                        *note = editor.note;
                    }
                } else {
                    notes.push(editor.note);
                }
            } else if let Some(index) = editor.index.filter(|&index| index < notes.len()) {
                notes.remove(index);
            }
            self.store_map_notes(notes);
            self.close_map_popups();
        }
    }

    pub(super) fn position_note_popups(&mut self) {
        let Some(editor) = &self.nqp.map.editor else {
            return;
        };
        let Some(area) = self.map_rect("area_notes") else {
            return;
        };
        let Some(rect) = self.map_rect("grp_note_edit") else {
            return;
        };
        let scale = self.map_tree().map_or(1.0, |tree| tree.scale().factor() as f32);
        let gap = self.content.profile.int("hlp.world_map.editor_gap").unwrap_or(16) as f32 * scale;
        let target = map::anchored(
            area,
            map::centre(&editor.note, area),
            [rect[2] - rect[0], rect[3] - rect[1]],
            gap,
        );
        self.move_map_popup(MAP, "grp_note_edit", target);
        if self.map_shown("grp_kind")
            && let Some(kind) = self.map_rect("grp_kind")
        {
            let width = kind[2] - kind[0];
            let right = target[0] + (rect[2] - rect[0]) as i32;
            let x = if right as f32 + width <= area[2] {
                right
            } else {
                target[0] - width as i32
            };
            self.move_map_popup(MAP, "grp_kind", [x, target[1]]);
        }
    }

    fn move_map_popup(&mut self, name: &str, role: &str, [x, y]: [i32; 2]) {
        if let Some(control) = self.nqp_control(name, role)
            && let Some(window) = self
                .nqp_window(name)
                .and_then(|id| self.ui.windows.window_mut(id))
            && let Some([l, t, _, _]) = window.tree.node(control).map(|node| node.rect)
        {
            task_bar::translate_subtree(
                &mut window.tree,
                control,
                [x.saturating_sub(l), y.saturating_sub(t)],
            );
        }
    }

    /// Shows the tip with `text` beside `point`; false when it cannot be placed, leaving it as it was.
    fn show_note_tip(&mut self, name: &str, area: [f32; 4], point: [f32; 2], text: &str) -> bool {
        let Some(group) = self.nqp_control(name, "grp_note_tip") else {
            return false;
        };
        let Some(window) = self.nqp_window(name).and_then(|id| self.ui.windows.window(id)) else {
            return false;
        };
        let Some([l, t, r, b]) = map::node_rect(&window.tree, group) else {
            return false;
        };
        let gap = self.content.profile.int("hlp.world_map.editor_gap").unwrap_or(16) as f32
            * window.tree.scale().factor() as f32;
        self.nqp_set_text(name, "grp_note_tip/txt_note", text.to_owned());
        self.nqp_hidden(name, "grp_note_tip", false);
        self.move_map_popup(
            name,
            "grp_note_tip",
            map::anchored(area, point, [r - l, b - t], gap),
        );
        true
    }

    pub(in crate::front) fn minimap_notes(&self) -> Vec<map::Marker> {
        if self.hud.as_deref().is_none_or(crate::hud::Hud::minimap_whole) {
            return Vec::new();
        }
        let Some(tree) = self.map_tree() else {
            return Vec::new();
        };
        let Some(area) = self.map_rect("area_notes") else {
            return Vec::new();
        };
        let Some(zone) = self.player.as_ref().map(|player| player.zone) else {
            return Vec::new();
        };
        let Some(minimap) = self
            .nqp_window("minimap")
            .and_then(|id| self.ui.windows.window(id))
            .filter(|window| window.visible())
        else {
            return Vec::new();
        };
        let scale = minimap.tree.scale().factor() as f32;
        self.stored_map_notes()
            .into_iter()
            .filter_map(|note| {
                let row = self.map_page(note.page)?;
                if !map::zone_in(row, "minimap_zones", zone) {
                    return None;
                }
                let projection = map::projection(&self.content.profile, tree, row, self.nqp_nation())?;
                let world = projection.inverse(map::centre(&note, area));
                projection.point(world)?;
                map::marker(
                    map::kind(&self.content.profile, note.kind)?,
                    world,
                    scale,
                    note.text,
                )
            })
            .collect()
    }

    pub(super) fn minimap_note_tip(&mut self, frame: &UiFrame) {
        const MINI: &str = "minimap";
        // One state per frame, as for the map's tip (UIS-030, Q-2088).
        if let Some((text, at)) = self.minimap_note_hit(frame) {
            self.nqp_set_text(MINI, "grp_note_tip/txt_note", text);
            self.nqp_hidden(MINI, "grp_note_tip", false);
            self.move_map_popup(MINI, "grp_note_tip", at);
        } else {
            self.nqp_hidden(MINI, "grp_note_tip", true);
        }
    }

    /// The text of the minimap note the cursor is on, and where its tip goes.
    fn minimap_note_hit(&self, frame: &UiFrame) -> Option<(String, [i32; 2])> {
        let cursor = frame.input.cursor?;
        let point = [cursor.x as f32, cursor.y as f32];
        let tree = self
            .nqp_window("minimap")
            .and_then(|id| self.ui.windows.window(id))
            .filter(|window| window.allows_hover())
            .map(|window| &window.tree)?;
        let area = self
            .nqp_control("minimap", "area_notes")
            .and_then(|id| map::node_rect(tree, id))?;
        if !map::contains(area, point) {
            return None;
        }
        let (hud, player) = self.hud.as_ref().zip(self.player.as_ref())?;
        let profile = &self.content.profile;
        let markers = self.minimap_notes();
        let (centre, marker) = markers.iter().rev().find_map(|marker| {
            let (centre, quad) = hud.minimap_note(tree, profile, player.position, marker)?;
            map::contains(quad.rect, point).then_some((centre, marker))
        })?;
        let [dx, dy] = match profile.list("hlp.minimap.note_tip_offset") {
            Some([ProfileValue::Int(x), ProfileValue::Int(y)]) => [*x as f32, *y as f32],
            _ => [32.0; 2],
        };
        let scale = tree.scale().factor() as f32;
        let [x, y] = centre;
        let half = marker.size / 2.0;
        Some((
            marker.text.clone(),
            [
                (x - half + dx * scale).round() as i32,
                (y - half + dy * scale).round() as i32,
            ],
        ))
    }
}
