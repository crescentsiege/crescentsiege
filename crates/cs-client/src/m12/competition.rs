//! Shared session and window behaviour for the duel, arena, report and map-vote flows.

#[path = "arena_runtime.rs"]
mod arena;
#[path = "duels.rs"]
mod duels;
#[path = "map_vote_runtime.rs"]
mod map_vote;
#[path = "report_runtime.rs"]
mod reports;

use cs_formats::layout::{NodeKind, WindowStyle};
use cs_profile::engine::{
    front::{MessageBehaviour, MessageStyle},
    hud::Action,
};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::ControlState,
    input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey},
    message_box::BoxAnswer,
    tree::UiNode,
    windows::WindowId,
};
use cs_world::entities::Kind;

use super::super::{FrontRuntime, Screen, roles::PostedBox};
use crate::session::{
    messages::{ClientMessage as WorldRequest, EntityId, NpcWindow, ServerMessage},
    war::ClientMessage,
};

const NPC_WINDOWS: &[&str] = &[
    "arena_list",
    "arena_create",
    "arena_message",
    "arena_password",
    "arena_count",
    "arena_lobby",
    "map_vote",
];

#[derive(Default)]
pub(in crate::front) struct State {
    duel: Option<f64>,
    /// WKC-071 (Q-2505): the player's own No or Cancel was sent, and the `none` that follows it has not come
    /// yet.
    duel_refused: bool,
    arena: arena::Arena,
    reports: reports::Reports,
    map_vote: map_vote::Vote,
}

struct Pending<T> {
    request: T,
    deadline: f64,
}

fn timed_out<T>(pending: &mut Option<Pending<T>>, now: f64) -> bool {
    if pending.as_ref().is_some_and(|wait| now >= wait.deadline) {
        *pending = None;
        true
    } else {
        false
    }
}

fn key(frame: &UiFrame, named: NamedKey) -> bool {
    pressed(frame).any(|key| key == &LogicalKey::Named(named))
}

fn pressed(frame: &UiFrame) -> impl Iterator<Item = &LogicalKey> {
    frame.input.keyboard.iter().filter_map(|event| match event {
        KeyboardEvent::Key(key) if key.state == ButtonState::Pressed && !key.synthetic => Some(&key.logical),
        _ => None,
    })
}

fn row_index(current: Option<usize>, size: usize, offset: isize) -> Option<usize> {
    (size != 0).then(|| current.unwrap_or(0).saturating_add_signed(offset).min(size - 1))
}

impl FrontRuntime {
    pub(in crate::front) fn war_command(&mut self, action: Action, name: Option<&str>) {
        if self.screen != Screen::World || (self.arena_lobby_active() && action != Action::ArenaLeave) {
            return;
        }
        if name.is_some_and(|name| name.is_empty() || name.len() > 32) {
            return;
        }
        match action {
            Action::Duel => {
                let target = name.map(str::to_owned).or_else(|| {
                    let world = self.world_entities.as_ref()?;
                    let target = world.store.get(world.selected?)?;
                    (target.kind == Kind::Player && !target.hidden_enemy()).then(|| target.name.clone())
                });
                if let Some(target) = target {
                    self.challenge_duel(target);
                }
            }
            Action::ArenaLeave => self.leave_arena(),
            Action::Report | Action::Question => self.war_report_command(action, name),
            Action::ReportList => self.open_report_check(),
            _ => {}
        }
    }

    pub(in crate::front) fn observe_war_competition(&mut self, message: &ServerMessage) {
        if let ServerMessage::NpcWindowClose {
            npc,
            window: NpcWindow::War,
            code,
            detail,
        } = message
        {
            let arena = self.war.competition.arena.npc() == Some(*npc);
            let vote = self.war.competition.map_vote.npc() == Some(*npc);
            if arena {
                self.close_arena(false);
            }
            if vote {
                self.close_map_vote(false);
            }
            if (arena || vote) && self.war.board.npc != Some(*npc) {
                self.war_npc_close_result(*code, detail.as_ref());
            }
        }
        if matches!(message, ServerMessage::ZoneChange { .. }) {
            self.arena_zone_change();
            self.close_map_vote(false);
        }
        self.observe_duel(message);
        self.observe_arena(message);
        self.observe_reports(message);
        self.observe_map_vote(message);
    }

    pub(in crate::front) fn advance_war_competition(
        &mut self,
        frame: &UiFrame,
        escape: Option<WindowId>,
        modal: bool,
    ) {
        self.advance_duel();
        self.advance_arena(frame, escape, modal);
        self.advance_reports(frame, escape, modal);
        self.advance_map_vote(frame, escape, modal);
    }

    pub(in crate::front) fn close_arena_screen(&mut self) {
        if self.arena_lobby_active() {
            self.close_arena(false);
        }
    }

    pub(in crate::front) fn war_command_bindings(&mut self) {
        for (name, action) in [
            ("wkc.duel", Action::Duel),
            ("wkc.arena.leave", Action::ArenaLeave),
            ("wkc.report_list", Action::ReportList),
        ] {
            if self.input.frame.actions.iter().any(|action| action == name) {
                self.war_command(action, None);
            }
        }
    }

    pub(in crate::front) fn war_navigation_keys(
        &self,
    ) -> impl FnMut(&KeyboardEvent, &mut cs_ui::windows::WindowManager) -> bool + use<> {
        let list = self.war_window("arena_list");
        let reports = self.war_window("report_check");
        let message = self.war_window("arena_message");
        let shortcuts: Vec<_> = ["create", "join", "visit"]
            .into_iter()
            .filter_map(|key| {
                self.content
                    .profile
                    .get("wkc.arena.keys")
                    .and_then(|keys| crate::m10::field(keys, key))
                    .and_then(crate::m10::profile_str)
                    .map(str::to_owned)
            })
            .collect();
        move |event, windows| {
            let KeyboardEvent::Key(key) = event else {
                return false;
            };
            let Some(focus) = windows.focused() else {
                return false;
            };
            match &key.logical {
                LogicalKey::Named(NamedKey::Enter) => message == Some(focus),
                LogicalKey::Named(
                    NamedKey::ArrowUp | NamedKey::ArrowDown | NamedKey::ArrowLeft | NamedKey::ArrowRight,
                ) => list == Some(focus) || reports == Some(focus),
                LogicalKey::Character(letter) => {
                    list == Some(focus)
                        && shortcuts
                            .iter()
                            .any(|shortcut| letter.eq_ignore_ascii_case(shortcut))
                }
                _ => false,
            }
        }
    }

    pub(in crate::front) fn war_escape_windows(&self) -> Vec<WindowId> {
        NPC_WINDOWS
            .iter()
            .chain(&["report_check", "vote_board"])
            .filter_map(|name| self.war_window(name))
            .chain(self.war_dialog_ids())
            .collect()
    }

    pub(in crate::front) fn war_competition_answer(
        &mut self,
        role: &str,
        answer: BoxAnswer,
        text: Option<&str>,
    ) -> bool {
        self.duel_answer(role, answer)
            || self.report_box_answer(role, answer, text)
            || self.siege_box_answer(role, answer, text)
    }

    fn war_send(&mut self, request: ClientMessage) -> bool {
        if !self.world_connected || self.screen != Screen::World || self.pending_screen.is_some() {
            return false;
        }
        match self.queue_message(crate::front::session::OutboxMessage::M12(request)) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, "war request failed");
                let text = self.war_format("wkc.no_reply", &[]);
                self.war_line(text, u32::MAX, false);
                false
            }
        }
    }

    fn war_pending<T>(&self, request: T) -> Pending<T> {
        Pending {
            request,
            deadline: self.time.now + self.content.profile.float("wkc.wait_timeout").unwrap_or(10.0),
        }
    }

    fn war_no_reply(&mut self) {
        let text = self.war_format("wkc.no_reply", &[]);
        self.war_line(text, u32::MAX, false);
    }

    pub(super) fn competition_box(
        &mut self,
        role: &str,
        text: String,
        title: Option<String>,
        style: MessageStyle,
        entry: Option<u16>,
    ) -> bool {
        self.close_box(role);
        self.post_resolved_box(PostedBox {
            role: role.into(),
            text,
            text_id: role.into(),
            title_id: None,
            title,
            style,
            behaviour: MessageBehaviour::None,
        });
        let message_path =
            cs_profile::engine::front::screen_path(&self.content.profile, "message_box", "message")
                .unwrap_or_default();
        let valid = self.ui.messages.focused_mut().is_some_and(|box_| {
            let message = box_
                .tree
                .find(message_path.split('/'))
                .and_then(|node| box_.tree.node(node));
            let accept = match style {
                MessageStyle::YesNo => BoxAnswer::Yes,
                MessageStyle::Cancel => BoxAnswer::Cancel,
                _ => BoxAnswer::Ok,
            };
            message.is_some_and(|node| matches!(node.kind, NodeKind::Text(_)))
                && box_.has_answer(accept)
                && (style != MessageStyle::OkCancel || box_.has_answer(BoxAnswer::Cancel))
                && entry.is_none_or(|limit| box_.configure_prompt(limit))
        });
        if !valid {
            self.close_box(role);
        }
        valid
    }

    fn competition_show(&mut self, name: &str, styles: &[WindowStyle]) -> Option<WindowId> {
        let id = self.war_window(name)?;
        let [l, t, r, b] = self.ui.windows.window(id)?.rect();
        self.ui.windows.window(id)?.tree.root()?;
        for &style in styles {
            self.ui.windows.add_layout_style(id, style);
        }
        // UIS-023 (Q-2473): a child dialog of a shown owner hides no window and hides with its owner.
        let owner = super::dialogs::war_dialog_owner(name).and_then(|owner| self.war_window(owner));
        if !owner.is_some_and(|owner| self.ui.windows.show_child(id, owner, false)) {
            // The list stays under its message and its creation form, which are not its child dialogs: a notice
            // stays when the lobby replaces the list.
            let arena_list = matches!(name, "arena_message" | "arena_create")
                .then(|| self.war_window("arena_list"))
                .flatten()
                .filter(|&id| {
                    self.ui
                        .windows
                        .window(id)
                        .is_some_and(|window| window.accepts_input())
                });
            self.ui.windows.show(id, false);
            if let Some(arena_list) = arena_list {
                self.ui.windows.show_without_opening(arena_list, true);
            }
            self.ui.windows.focus(id);
        }
        let [width, height] = self.ui.windows.viewport().map(|size| size as i32);
        self.ui
            .windows
            .move_to(id, [(width - (r - l)) / 2, (height - (b - t)) / 2]);
        Some(id)
    }

    fn competition_hide(&mut self, name: &str) {
        if let Some(id) = self.war_window(name) {
            self.ui.windows.hide_immediately(id);
        }
    }

    fn competition_focus(&mut self, name: &str) {
        if let Some(id) = self.war_window(name) {
            self.ui.windows.focus(id);
        }
    }

    fn competition_visible(&self, name: &str) -> bool {
        self.war_window(name)
            .and_then(|id| self.ui.windows.window(id))
            .is_some_and(|w| w.visible())
    }

    fn competition_focused(&self, name: &str) -> bool {
        self.war_window(name)
            .is_some_and(|id| self.ui.windows.focused() == Some(id))
    }

    fn competition_escaped(&self, name: &str, escape: Option<WindowId>) -> bool {
        escape.is_some_and(|id| self.war_window(name) == Some(id))
    }

    fn competition_control(&self, name: &str, path: &str) -> Option<NodeId> {
        self.hud.as_ref()?.m12_control(name, path)
    }

    fn competition_row(&self, window: &str, pattern: &str, index: usize) -> String {
        let padded = self
            .content
            .profile
            .get("wkc.windows")
            .and_then(|windows| crate::m10::field(windows, window))
            .and_then(|binding| crate::m10::field(binding, "number"))
            .and_then(crate::m10::profile_str)
            == Some("02");
        crate::m12::indexed(pattern, index, padded)
    }

    fn competition_node(&self, name: &str, path: &str) -> Option<&UiNode> {
        self.ui
            .windows
            .window(self.war_window(name)?)?
            .tree
            .node(self.competition_control(name, path)?)
    }

    fn competition_node_mut(&mut self, name: &str, path: &str) -> Option<&mut UiNode> {
        let id = self.war_window(name)?;
        let node = self.competition_control(name, path)?;
        self.ui.windows.window_mut(id)?.tree.node_mut(node)
    }

    fn competition_set_text(&mut self, name: &str, path: &str, text: String) {
        if let Some(node) = self.competition_node_mut(name, path) {
            node.text = Some(text);
        }
    }

    fn competition_colour(&mut self, name: &str, path: &str, colour: u32) {
        if let Some(node) = self.competition_node_mut(name, path)
            && let NodeKind::Text(style) = &mut node.kind
        {
            style.colour = colour;
        }
    }

    fn competition_toggle(&mut self, name: &str, path: &str, checked: bool) {
        if let Some(node) = self.competition_node_mut(name, path)
            && let ControlState::Button(button) = &mut node.control
        {
            button.set_checked(checked);
        }
    }

    fn competition_hidden(&mut self, name: &str, path: &str, hidden: bool) {
        if let Some(id) = self.war_window(name)
            && let Some(node) = self.competition_control(name, path)
            && let Some(window) = self.ui.windows.window_mut(id)
        {
            window.tree.set_hidden(node, hidden);
        }
    }

    fn competition_image(&mut self, name: &str, path: &str, asset: Option<String>) {
        let hidden = asset.is_none();
        let sizes = std::sync::Arc::clone(&self.content.image_sizes);
        if let Some(node) = self.competition_node_mut(name, path) {
            // LAY-022 (Q-1942): the new picture keeps the authored `uv`'s fraction of the authored texture.
            node.set_image_texture(asset, |id| sizes.size_of(id));
        }
        self.competition_hidden(name, path, hidden);
    }

    fn competition_editor(&mut self, name: &str, path: &str, limit: u16, text: String, focus: bool) {
        let Some(id) = self.war_window(name) else { return };
        let Some(node) = self.competition_control(name, path) else {
            return;
        };
        if let Some(window) = self.ui.windows.window_mut(id)
            && let Some(entry) = window.tree.node_mut(node)
            && let NodeKind::Entry(style) = &mut entry.kind
        {
            style.max_bytes = limit;
            style.password |= path == "edit_password";
            style.multi_line = false;
            style.text.single_line = true;
            entry.control = ControlState::Entry(Default::default());
            entry.text = Some(text);
            if focus {
                window.tree.focus_entry(Some(node));
            }
        }
    }

    fn competition_edit(&self, name: &str, path: &str) -> Option<&str> {
        Some(
            self.competition_node(name, path)?
                .text
                .as_deref()
                .unwrap_or_default(),
        )
    }

    fn competition_click(&self, frame: &UiFrame, name: &str, path: &str) -> bool {
        self.competition_control(name, path)
            .is_some_and(|node| frame.events.contains(&UiEvent::Click { node }))
    }

    fn competition_hit(&self, frame: &UiFrame, name: &str, path: &str) -> bool {
        let Some(tree) = self
            .war_window(name)
            .and_then(|id| self.ui.windows.window(id))
            .map(|window| &window.tree)
        else {
            return false;
        };
        let Some(id) = self.competition_control(name, path) else {
            return false;
        };
        tree.is_visible(id)
            && tree
                .node(id)
                .zip(frame.input.cursor)
                .is_some_and(|(node, point)| node.hit_test(point))
    }

    fn competition_accept(&self, frame: &UiFrame, name: &str, path: &str) -> bool {
        self.competition_click(frame, name, path)
            || (self.competition_focused(name)
                && self.competition_control(name, path).is_some()
                && key(frame, NamedKey::Enter))
    }

    pub(super) fn war_npc_close_result(
        &mut self,
        code: Option<crate::session::messages::ItemCode>,
        detail: Option<&crate::session::messages::ItemDetail>,
    ) {
        if let Some(code) = code.filter(|code| *code != crate::session::messages::ItemCode::Ok)
            && let Some(hud) = &mut self.hud
        {
            let options = cs_profile::engine::items_ui::Options::from_profile(&self.content.profile);
            let data = crate::front::item_runtime::data(
                &self.content,
                &self.options.language,
                &hud.items.player,
                &hud.items.rows,
                &options,
            );
            if let Some(detail) = detail {
                hud.items.core.detail(&data, detail, data.fail_colour());
            } else {
                hud.items.core.fail(&data, code);
            }
        }
    }

    pub(super) fn war_close_npc(&mut self, npc: EntityId) {
        if self.war.board.npc == Some(npc)
            || self.war.competition.arena.npc() == Some(npc)
            || self.war.competition.map_vote.npc() == Some(npc)
        {
            return;
        }
        let menu = self
            .hud
            .as_ref()
            .and_then(|hud| hud.items.npc_windows.npc.menu_for(npc, &hud.item_windows));
        if !menu
            .and_then(|id| self.ui.windows.window(id))
            .is_some_and(|window| window.visible())
        {
            let _ = self.send_world(WorldRequest::NpcWindowClose {
                npc,
                window: NpcWindow::War,
                code: None,
                detail: None,
            });
        }
    }

    fn competition_colour_value(&self, key: &str) -> u32 {
        self.content.profile.int(key).unwrap_or(i64::from(u32::MAX)) as u32
    }

    fn competition_literal(&self, key: &str) -> String {
        self.war_format(key, &[])
    }
}
