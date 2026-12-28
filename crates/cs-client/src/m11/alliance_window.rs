//! The alliance in a window of its own (CSC-052, Q-2447): `alliance_window` in place of the alliance pages, with its
//! clans and their officers, the count, the alliance's notice and its editor, and a confirm before a clan is removed.

use std::{cell::OnceCell, sync::Arc};

use cs_formats::{layout::NodeKind, strings::format::Value};
use cs_profile::engine::ui_bindings::social::{
    ALLIANCE_WINDOW, AllianceWindow, CLAN_WINDOW, ClanEditor, alliance_window,
};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::ControlState,
    tree::ButtonVisual,
    windows::{WindowId, WindowManager},
};

use super::{AllianceClan, Request, SocialCode};
use crate::{
    front::FrontRuntime,
    m11::clan::{label, row},
    session::social::ClanId,
};

/// The most bytes of the alliance's notice (specs/32 `Text1k`).
const NOTICE_BYTES: u16 = 1024;

/// CSC-052: the group open in the window, which takes its presses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Open {
    Notice(NodeId),
    /// The remove confirm and the clan it asks about.
    Confirm(NodeId, ClanId),
}

impl Open {
    fn group(self) -> NodeId {
        match self {
            Self::Notice(group) | Self::Confirm(group, _) => group,
        }
    }
}

/// CSC-052 (Q-2447): what the last `AllianceList` said beyond its clans, the selected clan and the open group.
#[derive(Debug, Default)]
pub(super) struct State {
    /// `alliances.window`, read once a world entry.
    config: OnceCell<Option<Arc<AllianceWindow>>>,
    /// The window, once opened.
    id: Option<WindowId>,
    /// The leading clan of the last `AllianceList`.
    leader: ClanId,
    /// The alliance's notice in the last `AllianceList`.
    notice: String,
    /// The selected clan, kept while it is in the list.
    selected: Option<ClanId>,
    open: Option<Open>,
    /// A notice sent from the open editor, its answer awaited (CSS-072A).
    notice_sent: bool,
}

impl State {
    /// CSC-052, CSC-020: Escape over the focused alliance window closes its open group first, then the window.
    pub(super) fn escape(&self, ui: &mut WindowManager) -> bool {
        let Some(id) = self.id.filter(|&id| {
            ui.focused() == Some(id) && ui.window(id).is_some_and(|window| window.accepts_input())
        }) else {
            return false;
        };
        if let Some(open) = self.open
            && let Some(window) = ui.window_mut(id)
            && window.tree.is_visible(open.group())
        {
            window.tree.set_hidden(open.group(), true);
            return true;
        }
        ui.hide(id);
        true
    }
}

impl FrontRuntime {
    /// CSC-052: `alliances.window` while the package has the window `alliance_window`; otherwise the alliance pages
    /// stay.
    fn alliance_window_config(&self) -> Option<Arc<AllianceWindow>> {
        let config = self
            .clan
            .ally_window
            .config
            .get_or_init(|| alliance_window(&self.content.profile).map(Arc::new))
            .clone()?;
        self.clan_window(ALLIANCE_WINDOW).is_some().then_some(config)
    }

    /// CSC-052: in an alliance, the clans of the last list, the leading clan first, then the list's order; none
    /// outside an alliance.
    fn alliance_clans(&self) -> Vec<AllianceClan> {
        if self
            .clan
            .record
            .as_ref()
            .is_none_or(|record| record.alliance == 0)
        {
            return Vec::new();
        }
        let leader = self.clan.ally_window.leader;
        let clans = self.clan.alliance.iter().flatten();
        clans
            .clone()
            .filter(|clan| clan.clan == leader)
            .chain(clans.filter(|clan| clan.clan != leader))
            .cloned()
            .collect()
    }

    /// CSC-052: the own clan leads the alliance it is in: the list's leader once a list came, before it the record's.
    fn alliance_leading(&self) -> bool {
        let leader = self.clan.ally_window.leader;
        self.clan.record.as_ref().is_some_and(|record| {
            record.alliance != 0
                && if leader == 0 {
                    record.alliance_leader
                } else {
                    record.id == leader
                }
        })
    }

    /// CSC-052 (Q-2447): `btn_union` and `window:alliance` show the alliance window in the place of the window they
    /// came from, `clan_window` or `status`, which hides; a showing asks for the list (CSC-050). False without the
    /// window, so the alliance pages show.
    pub(super) fn alliance_window_open(&mut self) -> bool {
        if self.alliance_window_config().is_none() {
            return false;
        }
        let Some(window) = self.clan_window(ALLIANCE_WINDOW) else {
            return false;
        };
        if !self.clan_visible(ALLIANCE_WINDOW) {
            let from = if self.clan_visible(CLAN_WINDOW) {
                self.clan_editor_close();
                self.clan_window(CLAN_WINDOW)
            } else {
                self.clan_status_id().filter(|_| self.clan_visible("status"))
            };
            if let Some(from) = from {
                self.clan_place(window, from);
                self.ui.windows.hide(from);
            }
            self.alliance_groups_close();
            self.ui.windows.show(window, false);
            self.clan.ally_window.id = Some(window);
            self.clan_alliance_request();
        }
        self.alliance_window_render();
        true
    }

    /// CSC-052: the action `window` with `alliance` opens the alliance window, or closes it when shown unless the
    /// action only opens. False without the window, so the action does what it did.
    pub(in crate::front) fn alliance_window_action(&mut self, toggle: bool) -> bool {
        if self.alliance_window_config().is_none() {
            return false;
        }
        if self.clan_visible(ALLIANCE_WINDOW) {
            if toggle {
                self.clan_hide(ALLIANCE_WINDOW);
            }
        } else if self.clan_can_view_alliance() {
            self.alliance_window_open();
        }
        true
    }

    /// CSC-052: `clan_tab` and `btn_knights` return to the clan, `clan_window` or the clan page of `status`, in the
    /// alliance window's place.
    fn alliance_to_clan(&mut self) {
        let Some(window) = self.clan_window(ALLIANCE_WINDOW) else {
            return;
        };
        self.alliance_groups_close();
        if self.clan_window_config().is_some() {
            self.clan_window_open();
            if let Some(clan) = self.clan_window(CLAN_WINDOW) {
                self.clan_place(clan, window);
            }
            self.ui.windows.hide(window);
            return;
        }
        if let Some(status) = self.clan_status_id() {
            self.clan_place(status, window);
        }
        self.ui.windows.hide(window);
        self.open_clan_page();
    }

    /// CSC-052: a tab of the window hides it and shows `status` where it was, on that tab (CSC-025).
    fn alliance_window_tab(&mut self, control: &str) {
        let (Some(window), Some(status)) = (self.clan_window(ALLIANCE_WINDOW), self.clan_status_id()) else {
            return;
        };
        self.alliance_groups_close();
        self.clan_place(status, window);
        self.ui.windows.hide(window);
        self.clan_show_status_tab(status, control);
    }

    /// CSC-052: `status` shown on an alliance page gives way to the window; `status` or `clan_window` shown otherwise
    /// while the window is open takes its place. The shown window follows the record each frame.
    pub(super) fn alliance_window_sync(&mut self, status_on_alliance_page: bool) {
        if self.alliance_window_config().is_none() {
            return;
        }
        if self.clan_visible("status") && status_on_alliance_page {
            // An open window moves to where `status` now is.
            self.clan_hide(ALLIANCE_WINDOW);
            self.alliance_window_open();
        } else if self.clan_visible(ALLIANCE_WINDOW)
            && (self.clan_visible("status") || self.clan_visible(CLAN_WINDOW))
        {
            self.alliance_groups_close();
            self.clan_hide(ALLIANCE_WINDOW);
        }
        self.alliance_window_render();
    }

    /// CSC-052, CSS-072A: what an `AllianceList` says beyond its clans. The selection stays while its clan is in the
    /// list, as does a confirm; a list after a sent notice closes its editor, the notice being set.
    pub(super) fn alliance_window_list(&mut self, leader: ClanId, notice: &str) {
        let state = &mut self.clan.ally_window;
        state.leader = leader;
        notice.clone_into(&mut state.notice);
        let listed = |clan: ClanId| {
            self.clan
                .alliance
                .iter()
                .flatten()
                .any(|entry| entry.clan == clan)
        };
        let selected = self.clan.ally_window.selected.filter(|&clan| listed(clan));
        let confirm_gone =
            matches!(self.clan.ally_window.open, Some(Open::Confirm(_, clan)) if !listed(clan));
        let notice_set = self.clan.ally_window.notice_sent;
        self.clan.ally_window.selected = selected;
        if confirm_gone || notice_set {
            self.alliance_groups_close();
        }
    }

    /// CSC-052: a change of clan or alliance forgets the list's leader, notice and selection and closes the groups.
    pub(super) fn alliance_window_reset(&mut self) {
        let state = &mut self.clan.ally_window;
        state.leader = 0;
        state.notice.clear();
        state.selected = None;
        self.alliance_groups_close();
    }

    /// CSC-052: hides the notice editor and the remove confirm.
    fn alliance_groups_close(&mut self) {
        let Some(config) = self.alliance_window_config() else {
            return;
        };
        let groups = config
            .notice
            .iter()
            .map(|editor| &editor.group)
            .chain(config.remove_confirm.iter().map(|confirm| &confirm.group));
        for group in groups {
            self.clan_control_show(ALLIANCE_WINDOW, group, false);
        }
        let state = &mut self.clan.ally_window;
        state.notice_sent = false;
        if matches!(state.open.take(), Some(Open::Notice(_)))
            && let Some(tree) = self.clan_tree(ALLIANCE_WINDOW)
        {
            tree.focus_entry(None);
        }
    }

    /// CSC-052 (Q-2447): the fields of `alliance_leader`, the clans and their officers, the count, the notice and the
    /// buttons. An entry or officer without data hides its group; outside an alliance `count` shows 0 and all else is
    /// empty.
    pub(super) fn alliance_window_render(&mut self) {
        let Some(config) = self.alliance_window_config() else {
            return;
        };
        if !self.clan_visible(ALLIANCE_WINDOW) {
            return;
        }
        self.clan_render_page(ALLIANCE_WINDOW);
        let clans = self.alliance_clans();
        let text = self.clan_text();
        let selected = self.clan.ally_window.selected;
        let mut cells = Vec::new();
        let mut groups = Vec::new();
        let mut selects = Vec::new();
        for (index, entry) in config.clans.iter().enumerate() {
            let clan = clans.get(index);
            groups.push((entry.group.as_str(), clan.is_some()));
            selects.push((
                entry.select.as_str(),
                clan.is_some_and(|clan| Some(clan.clan) == selected),
            ));
            cells.push((
                entry.name.as_str(),
                clan.map(|clan| clan.name.clone()).unwrap_or_default(),
            ));
            for (slot, officer) in entry.officers.iter().enumerate() {
                let data = clan.and_then(|clan| clan.officers.get(slot));
                groups.push((officer.group.as_str(), data.is_some()));
                let duty = data
                    .and_then(|data| label(row(&self.content.tables, "clan_duties", data.duty), "label"))
                    .and_then(|id| text.optional_format(id, &[]))
                    .unwrap_or_default();
                cells.push((officer.duty.as_str(), duty));
                cells.push((
                    officer.name.as_str(),
                    data.map(|data| data.name.clone()).unwrap_or_default(),
                ));
            }
        }
        let count = u64::try_from(clans.len()).unwrap_or(u64::MAX);
        let count_text = config.count_text.as_deref().map_or_else(
            || count.to_string(),
            |id| {
                text.optional_format(id, &[("count", Value::UInt(count))])
                    .unwrap_or_default()
            },
        );
        let in_alliance = !clans.is_empty();
        let notice = if in_alliance {
            self.clan.ally_window.notice.clone()
        } else {
            String::new()
        };
        for (path, value) in cells {
            self.clan_set_text(ALLIANCE_WINDOW, path, value);
        }
        for (path, shown) in groups {
            self.clan_control_show(ALLIANCE_WINDOW, path, shown);
        }
        for (path, pressed) in selects {
            self.alliance_pressed(path, pressed);
        }
        // CSC-052 (Q-2512): `clan_tab` is drawn down while the window shows, as a chosen tab is; the `tabs` are not.
        // Checked as well, so a hover pass keeps it pressed.
        if let Some(path) = &config.clan_tab {
            self.alliance_pressed(path, true);
        }
        if let Some(path) = &config.count {
            self.clan_set_text(ALLIANCE_WINDOW, path, count_text);
        }
        if let Some(path) = &config.notice_text {
            self.clan_set_text(ALLIANCE_WINDOW, path, notice);
        }
        // CSC-052: removing and the notice are the leading clan's, leaving the other clans'; each needs `alliance`.
        let allowed = in_alliance && self.clan_permission("alliance");
        let leading = self.alliance_leading();
        let own = self.clan.record.as_ref().map(|record| record.id);
        let other = selected.is_some_and(|clan| Some(clan) != own);
        self.clan_control_show(ALLIANCE_WINDOW, "btn_remove", allowed && leading);
        self.alliance_enabled("btn_remove", other);
        self.clan_control_show(ALLIANCE_WINDOW, "btn_knights_leave", allowed && !leading);
        if let Some(editor) = &config.notice {
            self.clan_control_show(ALLIANCE_WINDOW, &editor.button, allowed && leading);
        }
    }

    /// A button's checked state and its look together: the hover pass (UIS-030) and a hide draw a checked button
    /// pressed.
    fn alliance_pressed(&mut self, path: &str, pressed: bool) {
        if let Some(id) = self.clan_node(ALLIANCE_WINDOW, path)
            && let Some(node) = self.clan_tree(ALLIANCE_WINDOW).and_then(|tree| tree.node_mut(id))
        {
            node.set_checked(pressed);
            node.button_visual = if pressed {
                ButtonVisual::Pressed
            } else {
                ButtonVisual::Normal
            };
        }
    }

    fn alliance_enabled(&mut self, path: &str, enabled: bool) {
        if let Some(id) = self.clan_node(ALLIANCE_WINDOW, path)
            && let Some(node) = self.clan_tree(ALLIANCE_WINDOW).and_then(|tree| tree.node_mut(id))
        {
            node.disabled = !enabled;
        }
    }

    /// CSC-052 (Q-2447): the window's presses: its tabs, `clan_tab` and `btn_knights` back to the clan, `btn_close`
    /// (a clan dialog first, as CSC-020), `btn_refresh`, a clan's `select`, `btn_remove`, `btn_knights_leave` and the
    /// notice's button. While the notice editor or the remove confirm is open the rest of the window takes no press.
    pub(super) fn alliance_window_input(&mut self, frame: &UiFrame) {
        let Some(config) = self.alliance_window_config() else {
            return;
        };
        if !self.clan_visible(ALLIANCE_WINDOW) {
            return;
        }
        if let (Some(id), Some(text), Some(bar)) = (
            self.clan_window(ALLIANCE_WINDOW),
            config
                .notice_text
                .as_deref()
                .and_then(|path| self.clan_node(ALLIANCE_WINDOW, path)),
            self.clan_node(ALLIANCE_WINDOW, "scrollbar_notice"),
        ) {
            self.nqp_scroll_controls(id, text, bar, frame, frame.input.wheel[1] + frame.camera_wheel[1]);
        }
        if self.alliance_group_input(frame, &config) {
            return;
        }
        let clans = self.alliance_clans();
        for event in &frame.events {
            let UiEvent::Click { node } = *event else { continue };
            let hit = |path: &str| self.clan_hit(ALLIANCE_WINDOW, path, node);
            if hit("btn_close") {
                if !super::State::dismiss_dialog(&mut self.ui.windows) {
                    self.alliance_groups_close();
                    self.clan_hide(ALLIANCE_WINDOW);
                }
                return;
            }
            if let Some(tab) = config
                .tabs
                .iter()
                .find(|(button, _)| hit(button.as_str()))
                .map(|(_, tab)| tab)
            {
                self.alliance_window_tab(tab);
                return;
            }
            if config.clan_tab.as_deref().is_some_and(&hit) || hit("btn_knights") {
                self.alliance_to_clan();
                return;
            }
            if hit("btn_refresh") {
                self.clan_alliance_request();
            } else if let Some(clan) = config
                .clans
                .iter()
                .zip(&clans)
                .find(|(entry, _)| hit(entry.select.as_str()))
                .map(|(_, clan)| clan.clan)
            {
                // CSC-052: a second press on the selected clan clears the selection.
                let selected = &mut self.clan.ally_window.selected;
                *selected = (*selected != Some(clan)).then_some(clan);
            } else if hit("btn_remove") {
                self.alliance_remove_press(&config, &clans);
            } else if hit("btn_knights_leave") {
                self.clan_leave_alliance();
            } else if let Some(editor) = config
                .notice
                .as_ref()
                .filter(|editor| hit(editor.button.as_str()))
                && self.alliance_leading()
                && self.clan_permission("alliance")
            {
                self.alliance_notice_open(editor);
            }
        }
        self.alliance_window_render();
    }

    /// CSC-052: `btn_remove` for a selected clan other than the own: with `remove_confirm` its group asks with
    /// `message` (`{clan}`), without it `AllianceRemove` goes at once.
    fn alliance_remove_press(&mut self, config: &AllianceWindow, clans: &[AllianceClan]) {
        let own = self.clan.record.as_ref().map(|record| record.id);
        let Some(clan) = self
            .clan
            .ally_window
            .selected
            .filter(|&clan| Some(clan) != own)
            .and_then(|selected| clans.iter().find(|clan| clan.clan == selected))
            .filter(|_| self.alliance_leading() && self.clan_permission("alliance"))
        else {
            return;
        };
        let Some(confirm) = &config.remove_confirm else {
            self.clan_send(Request::AllianceRemove { clan: clan.clan });
            return;
        };
        let Some(group) = self.clan_node(ALLIANCE_WINDOW, &confirm.group) else {
            return;
        };
        let message = self
            .clan_string(&confirm.message, &[("clan", Value::Text(&clan.name))])
            .unwrap_or_default();
        self.clan_set_text(ALLIANCE_WINDOW, &confirm.text, message);
        self.clan_control_show(ALLIANCE_WINDOW, &confirm.group, true);
        self.clan.ally_window.open = Some(Open::Confirm(group, clan.clan));
    }

    /// CSC-052, CSC-025: the notice editor opens with the alliance's notice in its entry, at most 1,024 bytes.
    fn alliance_notice_open(&mut self, editor: &ClanEditor) {
        let (Some(group), Some(entry)) = (
            self.clan_node(ALLIANCE_WINDOW, &editor.group),
            self.clan_node(ALLIANCE_WINDOW, &editor.entry),
        ) else {
            return;
        };
        let value = self.clan.ally_window.notice.clone();
        let Some(tree) = self.clan_tree(ALLIANCE_WINDOW) else {
            return;
        };
        tree.set_hidden(group, false);
        if let Some(node) = tree.node_mut(entry)
            && let NodeKind::Entry(spec) = &mut node.kind
        {
            spec.max_bytes = NOTICE_BYTES;
            spec.replace_on_first_key = false;
            node.control = ControlState::Entry(Default::default());
            node.text = Some(value);
        }
        tree.focus_entry(Some(entry));
        self.clan.ally_window.open = Some(Open::Notice(group));
        self.alliance_notice_count(editor);
    }

    fn alliance_notice_count(&mut self, editor: &ClanEditor) {
        if let Some(count) = &editor.count {
            let used = self
                .clan_entry(ALLIANCE_WINDOW, &editor.entry)
                .map_or(0, |text| text.len());
            self.clan_set_text(ALLIANCE_WINDOW, count, used.to_string());
        }
    }

    /// CSC-052: the open group takes the window's presses. The confirm's `ok` sends `AllianceRemove` and closes;
    /// the notice's `ok` sends `AllianceNoticeSet` and keeps the editor with its text until the answer (CSS-072A);
    /// `cancel` closes either. Whether a group is open; one Escape hid is closed.
    fn alliance_group_input(&mut self, frame: &UiFrame, config: &AllianceWindow) -> bool {
        let Some(open) = self.clan.ally_window.open else {
            return false;
        };
        let shown = self
            .clan_window(ALLIANCE_WINDOW)
            .and_then(|id| self.ui.windows.window(id))
            .is_some_and(|window| window.tree.is_visible(open.group()));
        if !shown {
            self.alliance_groups_close();
            return false;
        }
        for event in &frame.events {
            let UiEvent::Click { node } = *event else { continue };
            let hit = |path: &str| self.clan_hit(ALLIANCE_WINDOW, path, node);
            match open {
                Open::Confirm(_, clan) => {
                    let Some(confirm) = &config.remove_confirm else {
                        continue;
                    };
                    if hit(confirm.ok.as_str()) {
                        self.alliance_groups_close();
                        self.clan_send(Request::AllianceRemove { clan });
                        return true;
                    }
                    if hit(confirm.cancel.as_str()) {
                        self.alliance_groups_close();
                        return true;
                    }
                }
                Open::Notice(_) => {
                    let Some(editor) = &config.notice else {
                        continue;
                    };
                    if hit(editor.ok.as_str()) {
                        let text = self
                            .clan_entry(ALLIANCE_WINDOW, &editor.entry)
                            .unwrap_or_default();
                        if self.clan_send(Request::AllianceNoticeSet { text }) {
                            self.clan.ally_window.notice_sent = true;
                        }
                        return true;
                    }
                    if hit(editor.cancel.as_str()) {
                        self.alliance_groups_close();
                        return true;
                    }
                }
            }
        }
        if let (Open::Notice(_), Some(editor)) = (open, &config.notice) {
            self.alliance_notice_count(editor);
        }
        true
    }

    /// CSS-072A (Q-2447): a refused notice is answered as `SocialResult { alliance_notice, code }`, its line printed
    /// as any clan result's; the editor stays open with its text and takes the keys again.
    pub(super) fn alliance_notice_answer(&mut self, code: SocialCode) {
        if code == SocialCode::Ok || !std::mem::take(&mut self.clan.ally_window.notice_sent) {
            return;
        }
        let Some(Open::Notice(_)) = self.clan.ally_window.open else {
            return;
        };
        let entry = self
            .alliance_window_config()
            .and_then(|config| config.notice.as_ref().map(|editor| editor.entry.clone()))
            .and_then(|entry| self.clan_node(ALLIANCE_WINDOW, &entry));
        if let Some(entry) = entry
            && let Some(tree) = self.clan_tree(ALLIANCE_WINDOW)
        {
            tree.focus_entry(Some(entry));
        }
    }
}
