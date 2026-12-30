//! The clan in a window of its own (CSC-025, Q-2425): `clan_window` in place of the clan pages, with its tabs back to
//! `status`, member rows of several columns and the notice and note editors.

use std::{cell::OnceCell, sync::Arc};

use cs_formats::{layout::NodeKind, strings::format::Value};
use cs_profile::engine::{
    hud::{ListRow, ListRows},
    ui_bindings::social::{CLAN_WINDOW, ClanEditor, ClanWindow, LastText, clan_window},
};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::{ControlState, list::Row},
    windows::{WindowId, WindowManager},
};

use super::{ClanMember, Request, SocialCode};
use crate::{
    front::FrontRuntime,
    hud::{
        Text,
        row_list::{RowControls, RowList},
    },
    m11::clan::{self, label, number, row, uint_field},
};

/// The most bytes of a member's note (specs/32 `ClanMemberNoteSet`).
const NOTE_BYTES: u64 = 128;

/// CSC-025: the window's two editors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Editor {
    Notice,
    Note,
}

/// CSC-025 (Q-2425): the clan window's rows, its open editor and what the last `ClanMembers` said of the player.
#[derive(Debug, Default)]
pub(super) struct State {
    /// `clans.window`, read once a world entry.
    config: OnceCell<Option<Arc<ClanWindow>>>,
    rows: RowList,
    /// The window, once opened.
    id: Option<WindowId>,
    /// The open editor and its group.
    editor: Option<(Editor, NodeId)>,
    /// Members online in the last `ClanMembers`.
    online: usize,
    /// The player's own note in the last `ClanMembers`.
    own_note: String,
    /// A note sent from the open note editor, its answer awaited (CSS-050A, Q-2443).
    note_sent: bool,
}

impl State {
    /// CSC-025, CSC-020: Escape over the focused clan window closes its open editor first, then the window.
    pub(super) fn escape(&self, ui: &mut WindowManager) -> bool {
        let Some(id) = self.id.filter(|&id| {
            ui.focused() == Some(id) && ui.window(id).is_some_and(|window| window.accepts_input())
        }) else {
            return false;
        };
        if let Some((_, group)) = self.editor
            && let Some(window) = ui.window_mut(id)
            && window.tree.is_visible(group)
        {
            window.tree.set_hidden(group, true);
            return true;
        }
        ui.hide(id);
        true
    }
}

impl FrontRuntime {
    /// CSC-025: `clans.window` while the package has the window `clan_window`; otherwise the clan pages stay.
    pub(super) fn clan_window_config(&self) -> Option<Arc<ClanWindow>> {
        let config = self
            .clan
            .window
            .config
            .get_or_init(|| clan_window(&self.content.profile).map(Arc::new))
            .clone()?;
        self.clan_window(CLAN_WINDOW).is_some().then_some(config)
    }

    pub(super) fn clan_status_id(&self) -> Option<WindowId> {
        let id = self.hud.as_ref()?.item_windows.id("status")?;
        self.ui.windows.window(id)?.tree.root()?;
        Some(id)
    }

    /// CSC-025: each of the two windows opens where the other was: `moved` takes `at`'s top-left corner.
    pub(super) fn clan_place(&mut self, moved: WindowId, at: WindowId) {
        let ui = &mut self.ui.windows;
        if let (Some([x, y, _, _]), Some([to_x, to_y, _, _])) = (
            ui.window(moved).map(|window| window.rect()),
            ui.window(at).map(|window| window.rect()),
        ) {
            ui.offset_window(moved, [to_x - x, to_y - y]);
        }
    }

    /// CSC-025 (Q-2425): the clan tab of `status` and `window:clan` hide `status` and show `clan_window` where it was;
    /// a showing refreshes the fields and asks for the member list (CSC-020). False without the window, so the clan
    /// pages show.
    pub(super) fn clan_window_open(&mut self) -> bool {
        if self.clan_window_config().is_none() {
            return false;
        }
        let Some(window) = self.clan_window(CLAN_WINDOW) else {
            return false;
        };
        if !self.clan_visible(CLAN_WINDOW) {
            if let Some(status) = self.clan_status_id() {
                self.clan_place(window, status);
                self.ui.windows.hide(status);
            }
            self.clan_editor_close();
            self.ui.windows.show(window, false);
            self.clan.window.id = Some(window);
            self.clan_members_request(false);
        }
        self.clan_render_page(CLAN_WINDOW);
        self.clan_window_rows();
        true
    }

    /// CSC-025: hides the shown clan window and puts `status` where it was, for a tab or the alliance pages.
    pub(super) fn clan_window_leave(&mut self) {
        if !self.clan_visible(CLAN_WINDOW) {
            return;
        }
        let (Some(window), Some(status)) = (self.clan_window(CLAN_WINDOW), self.clan_status_id()) else {
            return;
        };
        self.clan_editor_close();
        self.clan_place(status, window);
        self.ui.windows.hide(window);
    }

    /// CSC-025: only one of `status` and `clan_window` is open at a time. `status` on a clan page gives way to the
    /// window; `status` opened otherwise while the window is shown takes the window's place. The shown window's
    /// fields follow the record each frame (CSC-024).
    pub(super) fn clan_window_sync(&mut self, status_on_clan_page: bool) {
        if self.clan_window_config().is_none() {
            return;
        }
        if self.clan_visible("status") {
            if status_on_clan_page {
                self.clan_window_open();
            } else {
                self.clan_window_leave();
            }
        }
        if self.clan_visible(CLAN_WINDOW) {
            self.clan_render_page(CLAN_WINDOW);
        }
    }

    /// CSC-025: a tab of the window hides it and shows `status` where it was, on the tab of that status control.
    fn clan_window_tab(&mut self, control: &str) {
        let Some(status) = self.clan_status_id() else {
            return;
        };
        self.clan_window_leave();
        self.clan_show_status_tab(status, control);
    }

    /// CSC-025, CSC-052: shows `status` on the tab of `control`, for a tab of the clan or the alliance window.
    pub(super) fn clan_show_status_tab(&mut self, status: WindowId, control: &str) {
        self.ui.windows.show(status, false);
        if let Some(hud) = &mut self.hud {
            let info = &mut hud.item_info;
            info.status
                .select_tab_control(&hud.item_windows, &mut self.ui.windows, &info.rows, control);
        }
    }

    /// CSC-025: what a `ClanMembers` says for the window: the members online, and the player's own note.
    pub(super) fn clan_window_members(&mut self, members: &[ClanMember]) {
        // CSS-050A (Q-2443): a note is set when the new member list comes; the list closes its editor.
        if self.clan.window.note_sent {
            self.clan_editor_close();
        }
        let note = members
            .iter()
            .find(|member| self.clan_is_self(&member.name))
            .map(|member| member.note.clone());
        self.clan.window.online = members.iter().filter(|member| member.online).count();
        self.clan.window.own_note = note.unwrap_or_default();
    }

    /// CSC-025: `Text_clan_online` (`online_text`, `{count}` the members online, empty until a member list) and the
    /// editors' buttons: the notice's while `me:clan_perm:notice`, the note's always; neither without a clan (CSC-021).
    pub(super) fn clan_window_fields(&mut self) {
        let Some(config) = self.clan_window_config() else {
            return;
        };
        if let Some(id) = &config.online_text {
            let online = u64::try_from(self.clan.window.online).unwrap_or(u64::MAX);
            let value = self
                .clan
                .members
                .as_ref()
                .filter(|_| self.clan.record.is_some())
                .and_then(|_| {
                    self.clan_text()
                        .optional_format(id, &[("count", Value::UInt(online))])
                })
                .unwrap_or_default();
            self.clan_set_text(CLAN_WINDOW, "Text_clan_online", value);
        }
        let notice = self.clan_permission("notice");
        let in_clan = self.clan.record.is_some();
        for (editor, shown) in [(&config.notice, notice), (&config.note, in_clan)] {
            if let Some(editor) = editor {
                self.clan_control_show(CLAN_WINDOW, &editor.button, shown);
            }
        }
    }

    /// CSC-025, UIS-035A: the rows' controls as a list of rows: a row's name is its label, `select` its button and
    /// `group` is hidden with it. `None`, as a missing list, when one is missing or of another kind.
    fn clan_window_row_controls(&self, config: &ClanWindow) -> Option<RowControls> {
        let binding = ListRows {
            rows: config
                .rows
                .iter()
                .map(|row| ListRow {
                    label: row.name.clone(),
                    button: Some(row.select.clone()),
                    group: Some(row.group.clone()),
                    marks: Default::default(),
                })
                .collect(),
            select: None,
            below: None,
        };
        let tree = &self.ui.windows.window(self.clan_window(CLAN_WINDOW)?)?.tree;
        RowControls::resolve(&binding, tree, |path| self.clan_node(CLAN_WINDOW, path))
    }

    /// CSC-025, CSC-022: the members fill the rows in the order received, from the first shown, in the online or
    /// offline colour; an offline member keeps duty, level and picture. A row shows its duty, name, level, note and
    /// last login, and of its class pictures `<picture><suffix>` the first matching `class_pictures` row's, the others
    /// hidden. Rows without a member are hidden; `scrollbar_list` ranges over rows − visible rows.
    pub(super) fn clan_window_rows(&mut self) {
        let Some(config) = self.clan_window_config() else {
            return;
        };
        let (Some(id), Some(controls)) = (
            self.clan_window(CLAN_WINDOW),
            self.clan_window_row_controls(&config),
        ) else {
            return;
        };
        let text = self.clan_text();
        let colours = text.profile.get("clans.member_colours");
        let online = uint_field(colours, "online").unwrap_or(0xff00ff00);
        let offline = uint_field(colours, "offline").unwrap_or(0xff808080);
        let now = self.social_utc();
        let nation = self.clan.record.as_ref().map_or(0, |record| record.nation);
        let members = self
            .clan
            .members
            .as_ref()
            .map_or(&[][..], |(_, _, rows)| rows.as_slice());
        // Each member's colour, its duty, level, note and last login, and its picture's suffix.
        let cells: Vec<(u32, [String; 4], Option<&str>)> = members
            .iter()
            .map(|member| {
                let duty = label(row(&self.content.tables, "clan_duties", member.duty), "label")
                    .and_then(|id| text.optional_format(id, &[]))
                    .unwrap_or_default();
                let last = config
                    .last_text
                    .as_ref()
                    .map(|strings| last_login(text, strings, member, now))
                    .unwrap_or_default();
                let picture = config
                    .class_pictures
                    .iter()
                    .find(|picture| picture.matches(member.class, nation))
                    .map(|picture| picture.suffix.as_str());
                let colour = if member.online { online } else { offline };
                (
                    colour,
                    [duty, member.level.to_string(), member.note.clone(), last],
                    picture,
                )
            })
            .collect();
        let entries: Vec<Row> = members
            .iter()
            .zip(&cells)
            .map(|(member, (colour, _, _))| Row {
                text: member.name.clone(),
                colour: *colour,
                tooltip: None,
            })
            .collect();
        let columns: Vec<[Option<NodeId>; 4]> = config
            .rows
            .iter()
            .map(|row| {
                [
                    Some(&row.duty),
                    Some(&row.level),
                    row.note.as_ref(),
                    row.last.as_ref(),
                ]
                .map(|path| path.and_then(|path| self.clan_node(CLAN_WINDOW, path)))
            })
            .collect();
        let suffixes = config.picture_suffixes();
        let pictures: Vec<Vec<(&str, Option<NodeId>)>> = config
            .rows
            .iter()
            .map(|row| {
                row.picture.as_ref().map_or_else(Vec::new, |prefix| {
                    suffixes
                        .iter()
                        .map(|suffix| (*suffix, self.clan_node(CLAN_WINDOW, &format!("{prefix}{suffix}"))))
                        .collect()
                })
            })
            .collect();
        let max = entries.len().saturating_sub(controls.rows.len());
        let (first, selected) = (self.clan.member_scroll.first, self.clan.selected);
        let list = &mut self.clan.window.rows;
        list.set_entries(entries);
        list.set_first(first.min(max));
        list.set_selected(selected);
        let first = list.first();
        if let Some(tree) = self.ui.windows.window_mut(id).map(|window| &mut window.tree) {
            self.clan.window.rows.sync(tree, &controls);
            for (index, (columns, pictures)) in columns.iter().zip(&pictures).enumerate() {
                let cell = cells.get(first + index);
                for (slot, node) in columns.iter().enumerate() {
                    let Some(node) = node.and_then(|id| tree.node_mut(id)) else {
                        continue;
                    };
                    node.text = Some(
                        cell.and_then(|(_, values, _)| values.get(slot).cloned())
                            .unwrap_or_default(),
                    );
                    if let (Some((colour, _, _)), NodeKind::Text(text)) = (cell, &mut node.kind) {
                        text.colour = *colour;
                    }
                    if let ControlState::Text(state) = &mut node.control {
                        state.spans = None;
                        state.first_line = 0;
                    }
                }
                let shown = cell.and_then(|(_, _, picture)| *picture);
                for (suffix, node) in pictures {
                    if let Some(node) = *node {
                        tree.set_hidden(node, shown != Some(*suffix));
                    }
                }
            }
        }
        self.clan_scrollbar(CLAN_WINDOW, first, max, false);
    }

    /// CSC-025, UIS-035A: a press on a row's `select` selects its member; `scrollbar_list` and the wheel over the rows
    /// scroll them one line, keeping the selection (CSC-020, CSC-022).
    fn clan_window_rows_input(&mut self, frame: &UiFrame, config: &ClanWindow) {
        let (Some(id), Some(controls)) = (
            self.clan_window(CLAN_WINDOW),
            self.clan_window_row_controls(config),
        ) else {
            return;
        };
        let bar = self.clan_node(CLAN_WINDOW, "scrollbar_list");
        let over = frame.input.cursor.is_some_and(|point| {
            crate::items::core::window_at(&self.ui.windows, point, |_| true) == Some(id)
        });
        let messages_free = self.ui.messages.focused().is_none();
        let Some(tree) = self.ui.windows.window(id).map(|window| &window.tree) else {
            return;
        };
        let list = &mut self.clan.window.rows;
        let max = list.entries().len().saturating_sub(controls.rows.len());
        if let Some(first) = frame.events.iter().rev().find_map(|event| match *event {
            UiEvent::ValueChanged { node, value }
                if bar.is_some()
                    && (Some(node) == bar || tree.node(node).and_then(|node| node.parent()) == bar) =>
            {
                usize::try_from(value).ok()
            }
            _ => None,
        }) {
            list.set_first(first.min(max));
        }
        // The window's own wheel, not what the camera keeps: while the window has the focus the windows take the
        // wheel from the camera, and the rows must still scroll under it.
        let wheel = if over && max > 0 && messages_free {
            frame.input.wheel[1]
        } else {
            0.0
        };
        list.input(tree, &controls, frame, wheel);
        self.clan.selected = list.selected();
        self.clan.member_scroll.first = list.first();
        self.clan_window_rows();
    }

    /// CSC-025 (Q-2425): the window's presses: its tabs, `btn_close` (a clan dialog first, as CSC-020), the editors'
    /// buttons, the rows and the page buttons of CSC-023. While an editor is open the rest of the window takes no
    /// press.
    pub(super) fn clan_window_input(&mut self, frame: &UiFrame) {
        let Some(config) = self.clan_window_config() else {
            return;
        };
        if !self.clan_visible(CLAN_WINDOW) || self.clan_editor_input(frame, &config) {
            return;
        }
        self.clan_window_rows_input(frame, &config);
        for event in &frame.events {
            let UiEvent::Click { node } = *event else { continue };
            if self.clan_hit(CLAN_WINDOW, "btn_close", node) {
                if !super::State::dismiss_dialog(&mut self.ui.windows) {
                    self.clan_hide(CLAN_WINDOW);
                }
                return;
            }
            if let Some(tab) = config
                .tabs
                .iter()
                .find(|(button, _)| self.clan_hit(CLAN_WINDOW, button, node))
                .map(|(_, tab)| tab)
            {
                self.clan_window_tab(tab);
                return;
            }
            if let Some(notice) = config
                .notice
                .as_ref()
                .filter(|editor| self.clan_hit(CLAN_WINDOW, &editor.button, node))
            {
                if self.clan_permission("notice") {
                    self.clan_editor_open(Editor::Notice, notice);
                }
                return;
            }
            if let Some(note) = config
                .note
                .as_ref()
                .filter(|editor| self.clan_hit(CLAN_WINDOW, &editor.button, node))
            {
                if self.clan.record.is_some() {
                    self.clan_editor_open(Editor::Note, note);
                }
                return;
            }
            if let Some(control) = clan::PAGE
                .iter()
                .find(|control| self.clan_hit(CLAN_WINDOW, control, node))
            {
                self.clan_page_button(control);
            }
        }
        if self.clan_visible(CLAN_WINDOW) {
            self.clan_render_page(CLAN_WINDOW);
        }
    }

    /// CSC-025: opens an editor's group with the present notice, or the player's own note, in its entry, whose limit
    /// is `clans.notice_max` bytes for the notice and 128 bytes on one line for the note.
    fn clan_editor_open(&mut self, kind: Editor, editor: &ClanEditor) {
        let (Some(group), Some(entry)) = (
            self.clan_node(CLAN_WINDOW, &editor.group),
            self.clan_node(CLAN_WINDOW, &editor.entry),
        ) else {
            return;
        };
        let (value, limit) = match kind {
            Editor::Notice => (
                self.clan
                    .record
                    .as_ref()
                    .map(|record| record.notice.clone())
                    .unwrap_or_default(),
                number(&self.content.profile, "clans.notice_max", 256),
            ),
            Editor::Note => (self.clan.window.own_note.clone(), NOTE_BYTES),
        };
        let Some(tree) = self.clan_tree(CLAN_WINDOW) else {
            return;
        };
        tree.set_hidden(group, false);
        if let Some(node) = tree.node_mut(entry)
            && let NodeKind::Entry(spec) = &mut node.kind
        {
            spec.max_bytes = u16::try_from(limit).unwrap_or(u16::MAX);
            spec.replace_on_first_key = false;
            if kind == Editor::Note {
                spec.multi_line = false;
                spec.text.single_line = true;
            }
            node.control = ControlState::Entry(Default::default());
            node.text = Some(value);
        }
        tree.focus_entry(Some(entry));
        self.clan.window.editor = Some((kind, group));
        self.clan_editor_count(editor);
    }

    /// CSC-025: the open editor takes the window's presses: `ok` sends (`ClanNoticeSet` as CSC-038, closing the
    /// notice editor, or `ClanMemberNoteSet`, keeping the note editor until the answer), `cancel` closes, and `count`
    /// shows the bytes used. Whether one is open; one
    /// whose group Escape hid is closed.
    fn clan_editor_input(&mut self, frame: &UiFrame, config: &ClanWindow) -> bool {
        let Some((kind, group)) = self.clan.window.editor else {
            return false;
        };
        let editor = match kind {
            Editor::Notice => config.notice.as_ref(),
            Editor::Note => config.note.as_ref(),
        };
        let open = self
            .clan_window(CLAN_WINDOW)
            .and_then(|id| self.ui.windows.window(id))
            .is_some_and(|window| window.tree.is_visible(group));
        let Some(editor) = editor.filter(|_| open) else {
            self.clan.window.editor = None;
            self.clan.window.note_sent = false;
            return false;
        };
        for event in &frame.events {
            let UiEvent::Click { node } = *event else { continue };
            if self.clan_hit(CLAN_WINDOW, &editor.ok, node) {
                let text = self.clan_entry(CLAN_WINDOW, &editor.entry).unwrap_or_default();
                match kind {
                    Editor::Notice => {
                        self.clan_editor_close();
                        self.clan_command("clan_notice", &text);
                    }
                    // CSS-050A (Q-2443): the note editor stays open with its text until the answer: the new member
                    // list closes it, a refusal keeps it. The text goes as it is, never cut.
                    Editor::Note => {
                        if self.clan_send(Request::ClanMemberNoteSet { text }) {
                            self.clan.window.note_sent = true;
                        }
                    }
                }
                return true;
            }
            if self.clan_hit(CLAN_WINDOW, &editor.cancel, node) {
                self.clan_editor_close();
                return true;
            }
        }
        self.clan_editor_count(editor);
        true
    }

    /// CSC-025: `count` shows the bytes the entry uses.
    fn clan_editor_count(&mut self, editor: &ClanEditor) {
        if let Some(count) = &editor.count {
            let used = self
                .clan_entry(CLAN_WINDOW, &editor.entry)
                .map_or(0, |text| text.len());
            self.clan_set_text(CLAN_WINDOW, count, used.to_string());
        }
    }

    /// CSC-025: hides both editors' groups.
    pub(super) fn clan_editor_close(&mut self) {
        let config = self.clan_window_config();
        for editor in config
            .iter()
            .flat_map(|config| [&config.notice, &config.note])
            .flatten()
        {
            self.clan_control_show(CLAN_WINDOW, &editor.group, false);
        }
        self.clan.window.note_sent = false;
        if self.clan.window.editor.take().is_some()
            && let Some(tree) = self.clan_tree(CLAN_WINDOW)
        {
            tree.focus_entry(None);
        }
    }

    /// CSS-050A (Q-2443): a refusal is answered as `SocialResult { clan_notice, code }`, the line printed as any clan
    /// result's. While a sent note waits in the open note editor the refusal is the note's: the editor stays open with
    /// its text and takes the keys again. Otherwise it is the notice's, whose editor closed at `ok`.
    pub(super) fn clan_note_answer(&mut self, code: SocialCode) {
        if code == SocialCode::Ok || !std::mem::take(&mut self.clan.window.note_sent) {
            return;
        }
        let Some((Editor::Note, _)) = self.clan.window.editor else {
            return;
        };
        let entry = self
            .clan_window_config()
            .and_then(|config| config.note.as_ref().map(|note| note.entry.clone()))
            .and_then(|entry| self.clan_node(CLAN_WINDOW, &entry));
        if let Some(entry) = entry
            && let Some(tree) = self.clan_tree(CLAN_WINDOW)
        {
            tree.focus_entry(Some(entry));
        }
    }
}

/// CSC-025: a row's last login: `online` for a member in the world; else by the time since `last_online`, `hours`
/// with `{count}` the full hours (at least 1) under 24 hours, `days` with the full days from there; `unknown` without
/// a time.
fn last_login(text: Text<'_>, strings: &LastText, member: &ClanMember, now: u64) -> String {
    let (id, count) = if member.online {
        (&strings.online, None)
    } else {
        match member.last_online {
            None => (&strings.unknown, None),
            Some(at) => {
                let elapsed = now.saturating_sub(at);
                if elapsed < 86_400 {
                    (&strings.hours, Some((elapsed / 3_600).max(1)))
                } else {
                    (&strings.days, Some(elapsed / 86_400))
                }
            }
        }
    };
    text.optional_format(id, &[("count", count.map_or(Value::Blank, Value::UInt))])
        .unwrap_or_default()
}
