//! NPC arena pages, admission dialogs and result handling (WKC-072–WKC-074).

#[path = "arena_lobby.rs"]
mod lobby;

use cs_formats::layout::WindowStyle;
use cs_ui::{
    UiFrame,
    input::{LogicalKey, NamedKey},
    windows::WindowId,
};

use super::{FrontRuntime, Pending, key, pressed, row_index, timed_out};
use crate::{
    m10::{field, profile_str},
    m12::integer,
    session::{
        messages::{EntityId, ServerMessage},
        war::{ArenaKind, ArenaOp, ArenaRoom, ArenaState, ClientMessage, LobbyAction, WkcCode},
    },
};

const LIST: &str = "arena_list";
const CREATE: &str = "arena_create";
const MESSAGE: &str = "arena_message";
const PASSWORD: &str = "arena_password";
const COUNT: &str = "arena_count";
const LOBBY: &str = "arena_lobby";

#[derive(Default)]
pub(super) struct Arena {
    npc: Option<EntityId>,
    rooms: Vec<ArenaRoom>,
    page: u8,
    pages: u8,
    selected: Option<usize>,
    kind: Option<ArenaKind>,
    dialog: Option<Dialog>,
    pending: Option<Pending<Request>>,
    spectating: bool,
    admitted: bool,
    lobby: Option<lobby::Lobby>,
    restore_windows: Vec<WindowId>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Request {
    Admission(ArenaOp),
    Page(u8),
    Action(LobbyAction),
    Bet { slot: u8, item: Option<(u32, u32)> },
}

#[derive(Clone, Copy)]
enum Dialog {
    Visit(u16),
    Password(u16),
    Notice,
}

impl Arena {
    pub(super) fn npc(&self) -> Option<EntityId> {
        self.npc
    }
}

impl FrontRuntime {
    pub fn arena_lobby_active(&self) -> bool {
        self.screen == super::Screen::World && self.war.competition.arena.lobby.is_some()
    }

    pub(super) fn observe_arena(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::ArenaList {
                npc,
                page,
                pages,
                rooms,
            } => {
                if self.arena_lobby_active()
                    || self.war.competition.arena.pending.as_ref().is_some_and(|p| {
                        self.war.competition.arena.npc == Some(*npc) && p.request != Request::Page(*page)
                    })
                {
                    return;
                }
                if self.war.competition.arena.npc != Some(*npc) || !self.competition_visible(LIST) {
                    if self.competition_show(LIST, &[WindowStyle::HidesOthers]).is_none() {
                        return;
                    }
                    self.war.competition.arena = Arena {
                        npc: Some(*npc),
                        ..Arena::default()
                    };
                }
                let arena = &mut self.war.competition.arena;
                arena.page = *page;
                arena.pages = (*pages).clamp(1, 16);
                arena.rooms = rooms.iter().take(5).cloned().collect();
                arena.selected = (!arena.rooms.is_empty()).then_some(0);
                arena.pending = None;
                self.render_arena_list();
            }
            ServerMessage::ArenaResult { op, code } => self.arena_result(*op, *code),
            _ => self.observe_arena_lobby(message),
        }
    }

    fn arena_result(&mut self, op: ArenaOp, code: WkcCode) {
        let arena = &mut self.war.competition.arena;
        if op != ArenaOp::Leave && arena.npc.is_none() {
            return;
        }
        if arena.pending.as_ref().is_some_and(|p| {
            p.request == Request::Admission(op)
                || (op == ArenaOp::List && matches!(p.request, Request::Page(_)))
        }) {
            arena.pending = None;
        }
        match op {
            ArenaOp::Create | ArenaOp::Join if code == WkcCode::Ok => {
                arena.admitted = arena.lobby.is_none();
                arena.kind = None;
                self.competition_hide(CREATE);
                self.competition_hide(LIST);
                self.dismiss_arena_dialog();
            }
            ArenaOp::Spectate if code == WkcCode::Ok => {
                arena.spectating = true;
                self.competition_hide(LIST);
                self.dismiss_arena_dialog();
            }
            ArenaOp::List => self.close_arena(false),
            ArenaOp::Leave => self.close_arena(false),
            _ => {}
        }
        let key = match op {
            ArenaOp::Create => "create",
            ArenaOp::Join => "join",
            ArenaOp::Spectate => "spectate",
            ArenaOp::List => "list",
            ArenaOp::Leave => "leave",
        };
        self.war_result_to("ArenaResult", Some(key), code, &[], true);
    }

    pub(super) fn arena_zone_change(&mut self) {
        let arena = &self.war.competition.arena;
        if arena.spectating
            || arena
                .pending
                .as_ref()
                .is_some_and(|pending| pending.request == Request::Admission(ArenaOp::Spectate))
        {
            self.competition_hide(LIST);
            self.dismiss_arena_dialog();
        } else {
            self.close_arena(false);
        }
    }

    pub(in crate::front) fn arena_notice(&mut self, text: String) {
        if text.is_empty() || !self.show_arena_message(text) {
            return;
        }
        self.war.competition.arena.dialog = Some(Dialog::Notice);
    }

    fn show_arena_message(&mut self, text: String) -> bool {
        if self.competition_control(MESSAGE, "text_message").is_none()
            || self.competition_control(MESSAGE, "btn_ok").is_none()
        {
            return false;
        }
        self.competition_set_text(MESSAGE, "text_message", text);
        self.competition_show(MESSAGE, &[WindowStyle::AlwaysOnTop, WindowStyle::ExclusiveMouse])
            .is_some()
    }

    /// UIS-023 (Q-2484): the arena window `arena_message` is a child dialog of, the one that opened it: the creation
    /// form or the password dialog whose request it answers, else the lobby, else the list (a visit question, a
    /// refused join). `None` when none of them shows, as for a notice after the list has closed.
    pub(super) fn arena_message_owner(&self) -> Option<WindowId> {
        [CREATE, PASSWORD, LOBBY, LIST].into_iter().find_map(|name| {
            self.war_window(name).filter(|&id| {
                self.ui
                    .windows
                    .window(id)
                    .is_some_and(|window| window.accepts_input())
            })
        })
    }

    fn dismiss_arena_dialog(&mut self) {
        self.war.competition.arena.dialog = None;
        self.competition_hide(MESSAGE);
        self.competition_hide(PASSWORD);
    }

    pub(super) fn close_arena(&mut self, notify: bool) {
        let npc = self.war.competition.arena.npc;
        self.finish_arena_lobby();
        self.war.competition.arena = Arena::default();
        for name in [LIST, CREATE, MESSAGE, PASSWORD, COUNT, LOBBY] {
            self.competition_hide(name);
        }
        if notify && let Some(npc) = npc {
            self.war_close_npc(npc);
        }
    }

    fn arena_send(&mut self, request: Request, message: ClientMessage) {
        if self.war.competition.arena.pending.is_none() && self.war_send(message) {
            self.war.competition.arena.pending = Some(self.war_pending(request));
        }
    }

    pub(super) fn leave_arena(&mut self) {
        if self.arena_lobby_active() || self.war.competition.arena.spectating {
            self.arena_action(LobbyAction::Leave);
        }
    }

    fn arena_action(&mut self, action: LobbyAction) {
        self.arena_send(Request::Action(action), ClientMessage::LobbyAction { action });
    }

    pub(super) fn advance_arena(&mut self, frame: &UiFrame, escape: Option<WindowId>, modal: bool) {
        if timed_out(&mut self.war.competition.arena.pending, self.time.now) {
            self.war_no_reply();
        }
        if modal {
            return;
        }
        if let Some(dialog) = self.war.competition.arena.dialog
            && !self.competition_visible(match dialog {
                Dialog::Password(_) => PASSWORD,
                Dialog::Visit(_) | Dialog::Notice => MESSAGE,
            })
        {
            // UIS-023 (Q-2473, Q-2484): the dialog hid with the window it belongs to, and answers nothing.
            self.war.competition.arena.dialog = None;
        }
        if self.war.competition.arena.kind.is_some() && !self.competition_visible(CREATE) {
            // UIS-023 (Q-2484): the creation form hid with the list, and creates nothing.
            self.war.competition.arena.kind = None;
        }
        if let Some(dialog) = self.war.competition.arena.dialog {
            self.arena_dialog_input(frame, escape, dialog);
        } else if self.arena_lobby_active() {
            self.arena_lobby_input(frame, escape);
        } else if self.war.competition.arena.kind.is_some() {
            self.arena_create_input(frame, escape);
        } else if self.competition_visible(LIST) && self.war.competition.arena.npc.is_some() {
            self.arena_list_input(frame, escape);
        }
    }

    fn arena_list_input(&mut self, frame: &UiFrame, escape: Option<WindowId>) {
        if self.competition_escaped(LIST, escape) {
            self.close_arena(true);
            return;
        }
        let arena = &self.war.competition.arena;
        if arena.pending.is_some() {
            self.render_arena_list();
            return;
        }
        if self.competition_click(frame, LIST, "btn_close") {
            self.close_arena(true);
            return;
        }
        let focused = self.competition_focused(LIST);
        let is_key = |named| focused && key(frame, named);
        let clicked = (0..arena.rooms.len()).find(|&index| {
            self.competition_click(frame, LIST, &self.competition_row(LIST, "btn_game{n}", index + 1))
        });
        let offset = if is_key(NamedKey::ArrowUp) {
            Some(-1)
        } else if is_key(NamedKey::ArrowDown) {
            Some(1)
        } else {
            None
        };
        if let Some(selected) =
            clicked.or_else(|| offset.and_then(|offset| row_index(arena.selected, arena.rooms.len(), offset)))
        {
            self.war.competition.arena.selected = Some(selected);
            self.render_arena_list();
        }
        let arena = &self.war.competition.arena;
        let page = arena.page;
        let paging = self.content.profile.bool("wkc.arena.paging").unwrap_or(true);
        let previous = paging
            && page > 0
            && (is_key(NamedKey::ArrowLeft) || self.competition_click(frame, LIST, "btn_pre"));
        let next = paging
            && page.saturating_add(1) < arena.pages
            && (is_key(NamedKey::ArrowRight) || self.competition_click(frame, LIST, "btn_next"));
        if previous || next || self.competition_click(frame, LIST, "btn_refresh") {
            if let Some(npc) = arena.npc {
                let page = if previous {
                    page - 1
                } else if next {
                    page + 1
                } else {
                    page
                };
                self.arena_send(Request::Page(page), ClientMessage::ArenaListRequest { npc, page });
            }
            return;
        }
        let action = ["create", "visit", "join"].into_iter().find(|action| {
            let shortcut = self
                .content
                .profile
                .get("wkc.arena.keys")
                .and_then(|keys| field(keys, action))
                .and_then(profile_str);
            self.competition_click(frame, LIST, &format!("btn_{action}"))
                || (focused
                    && shortcut.is_some_and(|shortcut| {
                        pressed(frame).any(|key| {
                    matches!(key, LogicalKey::Character(value) if value.eq_ignore_ascii_case(shortcut))
                })
                    }))
        });
        match action {
            Some("create") if self.arena_lobby_available() => self.open_arena_create(),
            Some("visit" | "join") => {
                if action == Some("join") && !self.arena_lobby_available() {
                    return;
                }
                if let Some(room) = arena
                    .selected
                    .and_then(|index| arena.rooms.get(index))
                    .map(|row| (row.room, row.locked))
                {
                    if action == Some("visit") {
                        let text = self.competition_literal("wkc.arena.visit");
                        if self.show_arena_message(text) {
                            self.war.competition.arena.dialog = Some(Dialog::Visit(room.0));
                        }
                    } else if room.1 {
                        self.open_arena_password(room.0);
                    } else {
                        self.join_arena(room.0, false, None);
                    }
                }
            }
            _ => {}
        }
    }

    fn arena_lobby_available(&self) -> bool {
        self.war_window(LOBBY)
            .and_then(|id| self.ui.windows.window(id))
            .is_some_and(|window| window.tree.root().is_some())
    }

    fn render_arena_list(&mut self) {
        let arena = &self.war.competition.arena;
        let rooms = arena.rooms.clone();
        let selected = arena.selected;
        self.competition_set_text(LIST, "text_page", (u16::from(arena.page) + 1).to_string());
        for n in 1..=5 {
            let room = rooms.get(n - 1);
            let kind = room.map(|room| match room.kind {
                ArenaKind::Clan => self.competition_literal("wkc.arena.kind.clan"),
                ArenaKind::Single => self.competition_literal("wkc.arena.kind.single"),
            });
            let state = room.map(|room| match room.state {
                ArenaState::Waiting => "waiting",
                ArenaState::Playing => "playing",
            });
            let button = self.competition_row(LIST, "btn_game{n}", n);
            self.competition_hidden(LIST, &button, room.is_none());
            self.competition_toggle(LIST, &button, selected == Some(n - 1));
            for (path, value) in [
                ("text_gamename{n}", room.map(|room| room.name.clone())),
                ("text_Manager{n}", room.map(|room| room.manager.clone())),
                ("text_battle_type{n}", kind),
                (
                    "text_battle_state{n}",
                    state.map(|state| self.competition_literal(&format!("wkc.arena.state.{state}"))),
                ),
            ] {
                let path = self.competition_row(LIST, path, n);
                self.competition_set_text(LIST, &path, value.unwrap_or_default());
                self.competition_hidden(LIST, &path, room.is_none());
            }
            let colour = state
                .and_then(|state| integer(self.content.profile.get("wkc.arena.state_colour")?, state))
                .unwrap_or(i64::from(u32::MAX)) as u32;
            self.competition_colour(
                LIST,
                &self.competition_row(LIST, "text_battle_state{n}", n),
                colour,
            );
        }
    }

    fn open_arena_create(&mut self) {
        if self
            .competition_show(CREATE, &[WindowStyle::AlwaysOnTop, WindowStyle::ExclusiveMouse])
            .is_some()
        {
            self.war.competition.arena.kind = Some(ArenaKind::Clan);
            self.competition_editor(CREATE, "edit_password", 16, String::new(), false);
            self.competition_editor(CREATE, "edit_name", 32, String::new(), true);
            self.arena_create_kind(ArenaKind::Clan);
        }
    }

    fn arena_create_kind(&mut self, kind: ArenaKind) {
        self.war.competition.arena.kind = Some(kind);
        self.competition_toggle(CREATE, "btn_clan", kind == ArenaKind::Clan);
        self.competition_toggle(CREATE, "btn_individual", kind == ArenaKind::Single);
    }

    fn arena_create_input(&mut self, frame: &UiFrame, escape: Option<WindowId>) {
        if self.competition_escaped(CREATE, escape)
            || (self.war.competition.arena.pending.is_none()
                && self.competition_click(frame, CREATE, "btn_cancel"))
        {
            self.war.competition.arena.kind = None;
            self.competition_hide(CREATE);
            self.competition_focus(LIST);
            return;
        }
        let arena = &self.war.competition.arena;
        if arena.pending.is_some() {
            if let Some(kind) = arena.kind {
                self.arena_create_kind(kind);
            }
            return;
        }
        for (path, kind) in [
            ("btn_clan", ArenaKind::Clan),
            ("btn_individual", ArenaKind::Single),
        ] {
            if self.competition_click(frame, CREATE, path) {
                self.arena_create_kind(kind);
            }
        }
        if self.competition_focused(CREATE)
            && key(frame, NamedKey::Tab)
            && let (Some(window), Some(name), Some(password)) = (
                self.war_window(CREATE),
                self.competition_control(CREATE, "edit_name"),
                self.competition_control(CREATE, "edit_password"),
            )
            && let Some(window) = self.ui.windows.window_mut(window)
        {
            let next = if window.tree.focused_entry() == Some(name) {
                password
            } else {
                name
            };
            window.tree.focus_entry(Some(next));
        }
        let arena = &self.war.competition.arena;
        if self.competition_accept(frame, CREATE, "btn_ok")
            && let (Some(npc), Some(kind), Some(name)) =
                (arena.npc, arena.kind, self.competition_edit(CREATE, "edit_name"))
            && (1..=32).contains(&name.len())
        {
            let password = self
                .competition_edit(CREATE, "edit_password")
                .filter(|text| !text.is_empty());
            if password.is_none_or(|text| text.len() <= 16) {
                self.arena_send(
                    Request::Admission(ArenaOp::Create),
                    ClientMessage::ArenaCreate {
                        npc,
                        kind,
                        name: name.into(),
                        password: password.map(str::to_owned),
                    },
                );
            }
        }
    }

    fn open_arena_password(&mut self, room: u16) {
        if ["text_message", "edit_password", "btn_ok"]
            .iter()
            .any(|path| self.competition_control(PASSWORD, path).is_none())
        {
            return;
        }
        self.competition_set_text(
            PASSWORD,
            "text_message",
            self.competition_literal("wkc.arena.password_prompt"),
        );
        if self
            .competition_show(PASSWORD, &[WindowStyle::AlwaysOnTop, WindowStyle::ExclusiveMouse])
            .is_some()
        {
            self.competition_editor(PASSWORD, "edit_password", 16, String::new(), true);
            self.war.competition.arena.dialog = Some(Dialog::Password(room));
        }
    }

    fn arena_dialog_input(&mut self, frame: &UiFrame, escape: Option<WindowId>, dialog: Dialog) {
        match dialog {
            Dialog::Visit(room) => {
                if self.competition_escaped(MESSAGE, escape)
                    || self.competition_accept(frame, MESSAGE, "btn_ok")
                {
                    self.dismiss_arena_dialog();
                    self.competition_focus(LIST);
                    self.join_arena(room, true, None);
                }
            }
            Dialog::Password(room) => {
                if self.competition_escaped(PASSWORD, escape)
                    || self.competition_click(frame, PASSWORD, "btn_cancel")
                {
                    self.dismiss_arena_dialog();
                    self.competition_focus(LIST);
                } else if self.competition_accept(frame, PASSWORD, "btn_ok")
                    && let Some(password) = self
                        .competition_edit(PASSWORD, "edit_password")
                        .filter(|password| (1..=16).contains(&password.len()))
                {
                    let password = password.to_owned();
                    self.dismiss_arena_dialog();
                    self.competition_focus(LIST);
                    self.join_arena(room, false, Some(password));
                }
            }
            Dialog::Notice
                if self.competition_escaped(MESSAGE, escape)
                    || self.competition_accept(frame, MESSAGE, "btn_ok") =>
            {
                self.dismiss_arena_dialog();
                if let Some(name) = [LOBBY, CREATE, LIST]
                    .into_iter()
                    .find(|name| self.competition_visible(name))
                {
                    self.competition_focus(name);
                }
            }
            Dialog::Notice => {}
        }
    }

    fn join_arena(&mut self, room: u16, spectate: bool, password: Option<String>) {
        let arena = &self.war.competition.arena;
        if let Some(npc) = arena
            .npc
            .filter(|_| arena.rooms.iter().any(|row| row.room == room))
        {
            let op = if spectate {
                ArenaOp::Spectate
            } else {
                ArenaOp::Join
            };
            self.arena_send(
                Request::Admission(op),
                ClientMessage::ArenaJoin {
                    npc,
                    room,
                    spectate,
                    password,
                },
            );
        }
    }
}
