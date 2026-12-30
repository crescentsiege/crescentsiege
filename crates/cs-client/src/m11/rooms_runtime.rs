use std::collections::{BTreeMap, VecDeque};

use cs_formats::{
    layout::{NodeKind, WindowStyle},
    strings::{format::Value, player::fold_case},
    table::Value as Column,
};
use cs_ui::{UiEvent, UiFrame, placement::contains, text::TextMetrics, windows::WindowId};
use cs_world::entities::{EntityId, Kind, Life};

use super::{FrontRuntime, int, text_rows};
use crate::session::{
    m11::ClientMessage,
    messages::{ServerMessage, state_bits},
    social::{RoomEventKind, SocialAction, SocialCode},
};

const CREATE: &str = "room_create";
const ROOM: &str = "room";
const ENTER: &str = "room_enter";
const MENU: &str = "room_menu";
const TITLE: &str = "room_title";

#[derive(Default)]
pub(super) struct Rooms {
    current: Option<Room>,
    enter: Option<(EntityId, bool)>,
    menu: Option<String>,
    titles: BTreeMap<EntityId, WindowId>,
    no_move_at: Option<f64>,
    leaving: bool,
    /// CSC-151 (Q-2581): the `hides_others` window that hid the room window while the player stayed in the room.
    hidden_by: Option<WindowId>,
}

struct Room {
    name: String,
    owner_id: EntityId,
    limit: u8,
    locked: bool,
    members: Vec<String>,
    lines: Vec<(String, u32)>,
    chat_first: usize,
    member_first: usize,
    recent: VecDeque<(f64, String)>,
    muted_until: f64,
    folded: bool,
    resize: Option<([i32; 4], [f64; 2])>,
}

impl FrontRuntime {
    pub(in crate::front) fn in_social_room(&self) -> bool {
        self.social.rooms.current.is_some()
    }

    pub(super) fn open_room_create(&mut self) {
        if self.in_social_room() {
            return;
        }
        if self.social_blocked_by("rooms.blocked_by") {
            self.show_social_result("room_create", "busy", None, None, None);
            return;
        }
        if self.social_centre(CREATE, 0).is_none() {
            return;
        }
        self.social_entry_rules(
            CREATE,
            "edit_room_name",
            int(&self.content.profile, "rooms.name_max", 20usize),
            false,
            false,
        );
        self.social_entry_rules(CREATE, "edit_limit", 2, true, false);
        self.room_password_entry(CREATE, "edit_password");
        if !self.ui.chat_entry_focused {
            self.social_focus(CREATE, "edit_room_name");
        }
    }

    fn room_password_entry(&mut self, name: &str, path: &str) {
        let digits = self.content.profile.bool("rooms.password_digits").unwrap_or(true);
        self.social_entry_rules(
            name,
            path,
            int(&self.content.profile, "rooms.password_max", 4usize),
            digits,
            false,
        );
    }

    pub(super) fn observe_rooms(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::RoomState {
                name,
                owner_id,
                limit,
                locked,
                members,
                ..
            } => {
                let first = !self.in_social_room();
                if let Some(room) = &mut self.social.rooms.current {
                    room.name.clone_from(name);
                    room.owner_id = *owner_id;
                    room.limit = *limit;
                    room.locked = *locked;
                    room.members.clone_from(members);
                } else {
                    self.social.rooms.current = Some(Room {
                        name: name.clone(),
                        owner_id: *owner_id,
                        limit: *limit,
                        locked: *locked,
                        members: members.clone(),
                        lines: Vec::new(),
                        chat_first: 0,
                        member_first: 0,
                        recent: VecDeque::new(),
                        muted_until: 0.0,
                        folded: false,
                        resize: None,
                    });
                }
                let id = self.social_show(ROOM);
                if first {
                    self.social_hide(CREATE);
                    self.social_hide(ENTER);
                    self.social.rooms.enter = None;
                    self.social.rooms.no_move_at = None;
                    if let Some(id) = id {
                        let y = self.content.profile.float("rooms.window_y").unwrap_or(0.3);
                        self.social_place(id, [0, (f64::from(self.social_viewport()[1]) * y) as i32]);
                    }
                    self.social_entry_rules(
                        ROOM,
                        "edit_chat",
                        int(&self.content.profile, "rooms.text_max", 100usize),
                        false,
                        false,
                    );
                    self.room_password_entry(ROOM, "exit_room_secret");
                    self.social_set(ROOM, "edit_chat", String::new());
                    self.social_set(ROOM, "exit_room_secret", String::new());
                }
            }
            ServerMessage::RoomEvent { kind, name } => {
                if *kind == RoomEventKind::Closed
                    || *kind == RoomEventKind::Kicked
                        && name
                            .as_deref()
                            .is_some_and(|name| fold_case(name) == fold_case(self.social_name()))
                {
                    self.close_social_room();
                    return;
                }
                let Some(room) = &mut self.social.rooms.current else {
                    return;
                };
                let kind = match kind {
                    RoomEventKind::Joined => {
                        if let Some(name) = name
                            && !room
                                .members
                                .iter()
                                .any(|member| fold_case(member) == fold_case(name))
                        {
                            room.members.push(name.clone());
                        }
                        self.social_sound("rooms.join_sound", true);
                        "joined"
                    }
                    RoomEventKind::Left | RoomEventKind::Kicked => {
                        if let Some(name) = name {
                            room.members.retain(|member| fold_case(member) != fold_case(name));
                            if self
                                .social
                                .rooms
                                .menu
                                .as_ref()
                                .is_some_and(|target| fold_case(target) == fold_case(name))
                            {
                                self.hide_room_menu();
                            }
                        }
                        if *kind == RoomEventKind::Left {
                            "left"
                        } else {
                            "kicked"
                        }
                    }
                    RoomEventKind::PasswordSet => {
                        room.locked = true;
                        "password_set"
                    }
                    RoomEventKind::PasswordCleared => {
                        room.locked = false;
                        "password_cleared"
                    }
                    RoomEventKind::Closed => return,
                };
                let line = self.social_format(
                    &format!("rooms.event.{kind}"),
                    &[("name", Value::Text(name.as_deref().unwrap_or_default()))],
                );
                self.room_line(
                    line,
                    int(&self.content.profile, "rooms.event_colour", 0xffffff00u32),
                );
            }
            ServerMessage::RoomLine { from, text } => {
                let text = self
                    .hud
                    .as_ref()
                    .map_or_else(|| text.clone(), |hud| hud.chat.filter_text(text));
                let line = self.social_chat_line(from, &text);
                self.room_line(line, int(&self.content.profile, "rooms.line_colour", u32::MAX));
            }
            ServerMessage::SocialResult {
                action: SocialAction::RoomLeave,
                code,
                ..
            } => {
                self.social.rooms.leaving = false;
                if *code == SocialCode::Ok {
                    self.close_social_room();
                }
            }
            _ => return,
        }
        self.render_room();
    }

    fn room_line(&mut self, line: String, colour: u32) {
        if !line.is_empty()
            && let Some(room) = &mut self.social.rooms.current
        {
            if room.lines.len() >= 512 {
                room.lines.remove(0);
            }
            room.lines.push((line, colour));
            room.chat_first = usize::MAX;
        }
    }

    pub(in crate::front) fn close_social_room(&mut self) {
        self.social.rooms.current = None;
        self.social.rooms.enter = None;
        self.social.rooms.leaving = false;
        self.social.rooms.hidden_by = None;
        for name in [ROOM, ENTER, MENU, CREATE] {
            self.social_hide(name);
        }
        self.hide_room_menu();
        for (_, id) in std::mem::take(&mut self.social.rooms.titles) {
            self.ui.windows.drop_window(id);
        }
    }

    pub(in crate::front) fn leave_social_room(&mut self) {
        if self.in_social_room()
            && !self.social.rooms.leaving
            && self.social_send(ClientMessage::RoomLeave {})
        {
            self.social.rooms.leaving = true;
        }
    }

    /// CSC-151 (Q-2581): the room window while the player is in the room. Escape there, where the registry does not
    /// give it `ignores_escape` (INP-025), is the room's: [Self::rooms_escape] leaves as `btn_cancel` does.
    pub(in crate::front) fn social_room_window(&self) -> Option<WindowId> {
        self.social_window(ROOM).filter(|_| self.in_social_room())
    }

    /// CSC-151 (Q-2581): Escape on the room window acts as its `btn_cancel` and so leaves the room; the window stays
    /// until the room is left.
    pub(super) fn rooms_escape(&mut self, escape: Option<WindowId>) {
        if escape.is_some() && escape == self.social_room_window() {
            self.leave_social_room();
        }
    }

    /// CSC-151 (Q-2581): the player is never left in a room without its window. When another window's `hides_others`
    /// hid it, it shows again as soon as that window closes, if the player is still in the room. While another shown
    /// window has `hides_others`, the room stays hidden behind it. A room hidden by hide-all, or by anything that is
    /// not a `hides_others` window, is left alone.
    pub(super) fn keep_room_window(&mut self) {
        let Some(id) = self.social_window(ROOM) else {
            return;
        };
        let windows = &self.ui.windows;
        let Some(window) = windows.window(id) else {
            return;
        };
        if !self.in_social_room() || window.accepts_input() || window.hidden_by_hide_all() {
            self.social.rooms.hidden_by = None;
            return;
        }
        let hides = |other: WindowId| {
            other != id
                && windows.window(other).is_some_and(|window| {
                    window.accepts_input() && window.has_style(WindowStyle::HidesOthers)
                })
        };
        let hider = self
            .social
            .rooms
            .hidden_by
            .filter(|&other| hides(other))
            .or_else(|| {
                windows
                    .visible()
                    .map(|(other, _)| other)
                    .find(|&other| hides(other))
            });
        match hider {
            Some(other) => self.social.rooms.hidden_by = Some(other),
            None => {
                if self.social.rooms.hidden_by.take().is_some() {
                    self.ui.windows.show_by_engine(id, true);
                }
            }
        }
    }

    pub(in crate::front) fn social_room_movement(&mut self) -> bool {
        if !self.in_social_room() {
            return false;
        }
        if self.input.frame.actions.iter().any(|action| action == "sit") {
            self.leave_social_room();
        }
        if self
            .input
            .frame
            .actions
            .iter()
            .any(|action| matches!(action.as_str(), "move_forward" | "move_back" | "auto_run"))
            && self.social.rooms.no_move_at.is_none_or(|at| {
                self.time.now - at
                    >= self
                        .content
                        .profile
                        .float("rooms.no_move_interval")
                        .unwrap_or(10.0)
            })
        {
            self.social.rooms.no_move_at = Some(self.time.now);
            self.social_line("rooms.no_move", &[], 0xffffff00);
        }
        true
    }

    pub(in crate::front) fn social_room_warp(&mut self) -> bool {
        if !self.in_social_room() {
            return false;
        }
        self.social_line("rooms.no_zone", &[], 0xffffff00);
        true
    }

    fn room_owner(&self) -> bool {
        self.social
            .rooms
            .current
            .as_ref()
            .is_some_and(|room| self.world_entities().and_then(|store| store.own()) == Some(room.owner_id))
    }

    fn room_entry_is_submit(&self, frame: &UiFrame, name: &str, path: &str) -> bool {
        self.social_control(name, path)
            .is_some_and(|node| frame.events.contains(&UiEvent::Submit { node }))
    }

    pub(super) fn rooms_input(&mut self, frame: &UiFrame) {
        self.room_title_input(frame);
        if self.social_showing(CREATE) {
            self.social_tab_input(CREATE, &["edit_room_name", "edit_limit", "edit_password"], frame);
            if self.social_clicked(frame, CREATE, "btn_cancel") {
                self.social_set(CREATE, "edit_room_name", String::new());
                self.social_set(CREATE, "edit_password", String::new());
                self.social_hide(CREATE);
            } else if self.social_clicked(frame, CREATE, "btn_ok") {
                self.create_social_room();
            }
        }
        if self.social_showing(ENTER) {
            if self.social_clicked(frame, ENTER, "bt_cancel") {
                self.social.rooms.enter = None;
                self.social_hide(ENTER);
            } else if (self.social_clicked(frame, ENTER, "bt_ok")
                || self.room_entry_is_submit(frame, ENTER, "edit_secret_num"))
                && let Some((owner, locked)) = self.social.rooms.enter
            {
                let password = if locked {
                    self.social_entry(ENTER, "edit_secret_num")
                } else {
                    String::new()
                };
                if self.valid_room_password(&password) {
                    self.social_send(ClientMessage::RoomEnter { owner, password });
                }
            }
        }
        if self.social_showing(ROOM) {
            if self.social_clicked(frame, ROOM, "btn_cancel") {
                self.leave_social_room();
            }
            if self.social_clicked(frame, ROOM, "btn_small")
                && let Some(room) = &mut self.social.rooms.current
            {
                room.folded = !room.folded;
            }
            if self.social_clicked(frame, ROOM, "btn_secret_change") {
                if self.room_owner() {
                    let password = self.social_entry(ROOM, "exit_room_secret");
                    if self.valid_room_password(&password) {
                        self.social_send(ClientMessage::RoomSetPassword { password });
                    }
                } else {
                    self.social_line("rooms.owner_only", &[], 0xffffff00);
                }
            }
            if self.room_entry_is_submit(frame, ROOM, "edit_chat") {
                self.say_in_room();
            }
            self.room_resize(frame);
            self.room_scroll(frame, false);
            self.room_scroll(frame, true);
            self.room_member_menu(frame);
            self.render_room();
        }
    }

    fn create_social_room(&mut self) {
        let name = self.social_entry(CREATE, "edit_room_name");
        let password = self.social_entry(CREATE, "edit_password");
        let limit = self.social_entry(CREATE, "edit_limit").parse::<u8>().ok();
        let max = int(&self.content.profile, "rooms.max_members", 15u8);
        let code = match limit {
            None => Some("name_invalid"),
            Some(limit) if limit > max => Some("amount_too_high"),
            Some(limit) if limit < 2 => Some("amount_too_low"),
            _ if self
                .content
                .name_filter
                .is_blocked(cs_formats::strings::player::NameUse::Room, &name)
                || name.trim().is_empty()
                || name.len() > int(&self.content.profile, "rooms.name_max", 20usize)
                || !self.valid_room_password(&password) =>
            {
                Some("name_invalid")
            }
            _ => None,
        };
        if let Some(code) = code {
            self.show_social_result("room_create", code, Some(&name), limit.map(u64::from), None);
        } else if let Some(limit) = limit {
            self.social_send(ClientMessage::RoomCreate {
                name,
                limit,
                password,
            });
        }
    }

    fn valid_room_password(&self, password: &str) -> bool {
        password.len() <= int(&self.content.profile, "rooms.password_max", 4usize)
            && (!self.content.profile.bool("rooms.password_digits").unwrap_or(true)
                || password.bytes().all(|digit| digit.is_ascii_digit()))
    }

    fn say_in_room(&mut self) {
        let text = self.social_entry(ROOM, "edit_chat");
        if text.trim().is_empty() || text.len() > int(&self.content.profile, "rooms.text_max", 100usize) {
            return;
        }
        self.social_set(ROOM, "edit_chat", String::new());
        let now = self.time.now;
        let profile = &self.content.profile;
        let repeat = profile.float("rooms.repeat_interval").unwrap_or(1.0);
        let spam = profile.float("rooms.spam_window").unwrap_or(1.5);
        let max = int(profile, "rooms.spam_lines", 3usize);
        let mute = profile.float("rooms.spam_mute").unwrap_or(10.0);
        let key = fold_case(&text).into_owned();
        let Some(room) = &mut self.social.rooms.current else {
            return;
        };
        if now < room.muted_until {
            return;
        }
        room.recent.retain(|(at, _)| now - *at < spam.max(repeat));
        if room
            .recent
            .iter()
            .any(|(at, last)| now - *at < repeat && *last == key)
        {
            return;
        }
        if room.recent.iter().filter(|(at, _)| now - *at < spam).count() >= max {
            room.muted_until = now + mute;
            let line = self.social_format("rooms.spam_text", &[]);
            self.room_line(line, 0xffff0000);
        } else if self.social_send(ClientMessage::RoomSay { text })
            && let Some(room) = &mut self.social.rooms.current
        {
            room.recent.push_back((now, key));
        }
    }

    fn render_room(&mut self) {
        let Some(room) = &self.social.rooms.current else {
            return;
        };
        let owner = self.room_owner();
        let fields = [
            ("text_room_name", room.name.clone()),
            (
                "text_user_now_count",
                self.social_format(
                    "rooms.count_text",
                    &[
                        ("count", Value::UInt(room.members.len() as u64)),
                        ("max", Value::UInt(room.limit.into())),
                    ],
                ),
            ),
        ];
        let folded = room.folded;
        let own = fold_case(self.social_name());
        let own_colour = int(&self.content.profile, "rooms.own_colour", 0xffffff00u32);
        let members = room
            .members
            .iter()
            .skip(room.member_first)
            .take(self.room_visible_rows("exit_user_name"))
            .map(|name| {
                (
                    name.clone(),
                    if fold_case(name) == own {
                        own_colour
                    } else {
                        u32::MAX
                    },
                )
            })
            .collect::<Vec<_>>();
        let shown = self.room_visible_rows("text_chat");
        let first = room.chat_first.min(room.lines.len().saturating_sub(shown));
        let chat = room
            .lines
            .iter()
            .skip(first)
            .take(shown)
            .cloned()
            .collect::<Vec<_>>();
        for (path, text) in fields {
            self.social_set(ROOM, path, text);
        }
        for path in [
            "btn_secret_change",
            "exit_room_secret",
            "text_secret",
            "img_seret_bg",
        ] {
            self.social_hidden(ROOM, path, !owner);
        }
        for path in ["edit_chat", "text_chat", "scr_main"] {
            self.social_hidden(ROOM, path, folded);
        }
        for (path, rows) in [("exit_user_name", members), ("text_chat", chat)] {
            if let Some(node) = self.social_node_mut(ROOM, path) {
                text_rows(node, rows);
            }
        }
    }

    fn room_visible_rows(&self, path: &str) -> usize {
        let Some(window) = self.social_window(ROOM).and_then(|id| self.ui.windows.window(id)) else {
            return 0;
        };
        let Some(node) = self
            .social_control(ROOM, path)
            .and_then(|id| window.tree.node(id))
        else {
            return 0;
        };
        let NodeKind::Text(spec) = &node.kind else {
            return 0;
        };
        let height = window.tree.scale().factor() * f64::from(spec.font.size);
        ((f64::from(node.rect[3] - node.rect[1]) / height.max(1.0)) as usize).max(1)
    }

    fn room_scroll(&mut self, frame: &UiFrame, members: bool) {
        let (bar, text) = if members {
            ("scr_id", "exit_user_name")
        } else {
            ("scr_main", "text_chat")
        };
        let Some(id) = self.social_window(ROOM) else {
            return;
        };
        let Some((node, text_rect)) = self.social_control(ROOM, bar).zip(self.social_rect(ROOM, text)) else {
            return;
        };
        let page = self.room_visible_rows(text);
        let Some(window) = self.ui.windows.window_mut(id) else {
            return;
        };
        let Some(slider) = super::slider(&window.tree, node) else {
            return;
        };
        let Some(room) = &mut self.social.rooms.current else {
            return;
        };
        let (first, count) = if members {
            (&mut room.member_first, room.members.len())
        } else {
            (&mut room.chat_first, room.lines.len())
        };
        let max = count.saturating_sub(page);
        let changed = frame.events.iter().find_map(|event| match event {
            UiEvent::ValueChanged { node, value } if *node == slider => usize::try_from(*value).ok(),
            _ => None,
        });
        let wheel = frame
            .input
            .cursor
            .filter(|point| contains(text_rect, *point))
            .map_or(0.0, |_| frame.input.wheel[1] + frame.camera_wheel[1]);
        if let Some(changed) = changed {
            *first = changed.min(max);
        } else if wheel != 0.0 {
            *first = (*first)
                .min(max)
                .saturating_add_signed(if wheel > 0.0 { -1 } else { 1 })
                .min(max);
        }
        if let Some(node) = window.tree.node_mut(slider)
            && let cs_ui::controls::ControlState::Slider(slider) = &mut node.control
        {
            slider.page = page as i32;
            slider.set(0, max as i32, (*first).min(max) as i32);
        }
    }

    fn room_resize(&mut self, frame: &UiFrame) {
        let Some(id) = self.social_window(ROOM) else {
            return;
        };
        let grip = self.social_rect(ROOM, "img_size_change");
        let move_area = self.social_rect(ROOM, "img_move");
        let scale = self.ui.windows.scale();
        let [max_w, max_h] =
            cs_profile::engine::hud::chat_max_size(&self.content.profile).map(|n| scale.pixels(n as i32));
        let [width, height] = self.social_viewport();
        let Some(window) = self.ui.windows.window_mut(id) else {
            return;
        };
        let rect = window.rect();
        let Some(root) = window.tree.root() else { return };
        let Some([_, _, min_w, min_h]) = window.tree.layout_rect(root) else {
            return;
        };
        if let Some(root) = window.tree.node_mut(root) {
            root.drag = move_area;
        }
        let Some(room) = &mut self.social.rooms.current else {
            return;
        };
        if !frame.input.left.held {
            room.resize = None;
        }
        if let Some(point) = frame.input.cursor {
            if frame.input.left.press && grip.is_some_and(|rect| contains(rect, point)) {
                room.resize = Some((rect, [point.x, point.y]));
            }
            if let Some(([l, t, r, b], [x, y])) = room.resize {
                let max_right = width.min(l.saturating_add(max_w)).max(l);
                let max_bottom = height.min(t.saturating_add(max_h)).max(t);
                let right = r
                    .saturating_add((point.x - x) as i32)
                    .clamp(l.saturating_add(min_w).min(max_right), max_right);
                let bottom = b
                    .saturating_add((point.y - y) as i32)
                    .clamp(t.saturating_add(min_h).min(max_bottom), max_bottom);
                self.room_region(id, [l, t, right, bottom], [min_w, min_h]);
            }
        }
        if self.ui.windows.dragged_window() == Some(id) {
            let [l, t, _, _] = rect;
            self.social_place(id, [l, t]);
        }
    }

    fn room_region(&mut self, id: WindowId, rect: [i32; 4], [min_w, min_h]: [i32; 2]) {
        let [l, t, r, b] = rect;
        let dx = r - l - min_w;
        let dy = b - t - min_h;
        for (path, x, y) in [
            ("text_chat", 1, 1),
            ("edit_chat", 1, 2),
            ("scr_main", 2, 1),
            ("exit_user_name", 2, 1),
            ("scr_id", 2, 1),
            ("text_user_now_count", 2, 0),
            ("btn_cancel", 2, 0),
            ("btn_small", 2, 0),
            ("img_size_change", 2, 2),
        ] {
            let Some(node) = self.social_control(ROOM, path) else {
                continue;
            };
            let Some(tree) = self.ui.windows.window_mut(id).map(|window| &mut window.tree) else {
                continue;
            };
            let Some([left, top, right, bottom]) = tree.layout_rect(node) else {
                continue;
            };
            if let Some(node) = tree.node_mut(node) {
                node.rect = [
                    l + left + if x == 2 { dx } else { 0 },
                    t + top + if y == 2 { dy } else { 0 },
                    l + right + if x != 0 { dx } else { 0 },
                    t + bottom + if y != 0 { dy } else { 0 },
                ];
                if matches!(node.kind, NodeKind::Button { hit: None, .. }) {
                    node.hit = Some(node.rect);
                }
            }
        }
        self.ui.windows.set_region(id, rect);
    }

    fn hide_room_menu(&mut self) {
        self.social.rooms.menu = None;
        self.social_hide(MENU);
    }

    fn room_member_menu(&mut self, frame: &UiFrame) {
        if !self.social_showing(MENU) {
            self.social.rooms.menu = None;
        }
        let owner = self.room_owner();
        let kick = owner && self.content.profile.bool("rooms.kick").unwrap_or(true);
        if let Some(name) = self.social.rooms.menu.clone() {
            if self.social_clicked(frame, MENU, "btn_add_friend") {
                self.social_add_friend(Some(&name));
            }
            if self.social_clicked(frame, MENU, "btn_wisper") {
                self.choose_social_whisper(&name);
            }
            if kick && self.social_clicked(frame, MENU, "btn_out") {
                self.social_send(ClientMessage::RoomKick { name });
            }
            if frame.input.left.press
                && frame.input.cursor.is_some_and(|point| {
                    self.social_window(MENU)
                        .and_then(|id| self.ui.windows.window(id))
                        .is_none_or(|window| !window.tree.hit_root(point))
                })
            {
                self.hide_room_menu();
            }
        }
        let Some(point) = frame.input.cursor.filter(|_| frame.input.right.press) else {
            return;
        };
        let Some(rect) = self
            .social_rect(ROOM, "exit_user_name")
            .filter(|rect| contains(*rect, point))
        else {
            return;
        };
        let Some(room) = &self.social.rooms.current else {
            return;
        };
        let Some(window) = self.social_window(ROOM).and_then(|id| self.ui.windows.window(id)) else {
            return;
        };
        let Some(node) = self
            .social_control(ROOM, "exit_user_name")
            .and_then(|id| window.tree.node(id))
        else {
            return;
        };
        let NodeKind::Text(spec) = &node.kind else { return };
        let cell = self
            .controls
            .text_metrics()
            .measure(&spec.font, window.tree.scale().factor() as f32, "M")
            .line_height;
        let shown = room
            .members
            .len()
            .saturating_sub(room.member_first)
            .min(self.room_visible_rows("exit_user_name"));
        let index = ((f64::from(rect[3]) - point.y) / f64::from(cell.max(1.0))).max(0.0) as usize;
        let Some(index) = shown.checked_sub(index + 1) else {
            return;
        };
        let Some(name) = room
            .members
            .get(room.member_first + index)
            .filter(|name| fold_case(name) != fold_case(self.social_name()))
            .cloned()
        else {
            return;
        };
        if let Some(id) = self.social_show(MENU) {
            self.social.rooms.menu = Some(name);
            self.social_hidden(MENU, "btn_out", !kick);
            self.social_place(id, [point.x as i32, point.y as i32]);
        }
    }

    pub(in crate::front) fn project_social_room_titles(
        &mut self,
        camera: &cs_engine::scene::camera::Camera,
        size: cs_platform::window::PixelSize,
    ) {
        let Some(store) = self.world_entities() else {
            return;
        };
        let Some(own) = store.own_entity() else { return };
        let [width, height] = [size.width as f32, size.height as f32];
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let matrix = camera.projection_matrix(width / height) * camera.view_matrix();
        let profile = &self.content.profile;
        let settings = cs_profile::engine::hud::HudSettings::from_profile(profile);
        let raise = self
            .ui
            .windows
            .scale()
            .pixels(int(profile, "rooms.title_raise", 70i32));
        let garble = profile.bool("rooms.garble_enemy").unwrap_or(false);
        let readable = self
            .player
            .as_ref()
            .and_then(|player| self.content.tables.get("zones")?.get(u32::from(player.zone)))
            .and_then(|row| row.get("room_titles_readable"))
            == Some(Column::Bool(true));
        let titles = std::iter::once(own)
            .chain(store.remote())
            .filter_map(|entity| {
                if entity.kind != Kind::Player || entity.hidden_enemy() || entity.life != Life::Alive {
                    return None;
                }
                let room = entity.social.as_ref()?.room.as_ref()?;
                let position = entity.motion.displayed.position
                    + cs_world::movement::Vec3::Y * entity.traits.height * (1.0 + settings.plate_head_raise);
                let clip = matrix * position.extend(1.0);
                if clip.w <= 0.0 || clip.x.abs() > clip.w || clip.y.abs() > clip.w {
                    return None;
                }
                let x = ((clip.x / clip.w + 1.0) * width * 0.5) as i32;
                let y = ((1.0 - clip.y / clip.w) * height * 0.5) as i32 - raise;
                let enemy = entity.nation != own.nation
                    && (entity.state | own.state) & state_bits::GM == 0
                    && self.input.world.gm_level == 0;
                let title = if garble && enemy && !readable {
                    room.title
                        .chars()
                        .enumerate()
                        .map(|(index, ch)| char::from(b'!' + ((ch as usize ^ index) % 10) as u8))
                        .collect()
                } else {
                    room.title.clone()
                };
                Some((entity.id, title, room.locked, x, y))
            })
            .collect::<Vec<_>>();
        let mut previous = std::mem::take(&mut self.social.rooms.titles);
        for (owner, title, locked, x, y) in titles {
            // Q-2477: each title is built from its layout file, never copied, so `ui.copy_reverses_children` leaves
            // its children in their authored order (UIS-028) and the frame's images stay under `str_room_name`.
            let window = previous.remove(&owner).or_else(|| {
                let id = self.ui.windows.instantiate_layout(TITLE, self.cursor_nation())?;
                // Placed over its owner every frame, so a press on it never starts a move.
                self.ui.windows.set_locked(id, true);
                Some(id)
            });
            let Some(id) = window else { continue };
            if let Some(window) = self.ui.windows.window_mut(id) {
                let root = window.tree.root();
                if root.is_none() {
                    self.ui.windows.drop_window(id);
                    continue;
                }
                if let Some(node) =
                    crate::m11::instance_control(&window.tree, &self.content.profile, TITLE, "str_room_name")
                        .and_then(|id| window.tree.node_mut(id))
                {
                    node.text = Some(title);
                }
                if let Some(node) =
                    crate::m11::instance_control(&window.tree, &self.content.profile, TITLE, "img_secret")
                {
                    window.tree.set_hidden(node, !locked);
                }
            }
            let width = |id| {
                self.ui.windows.window(id).map(|window| {
                    let [l, _, r, _] = window.rect();
                    r - l
                })
            };
            let reference = if matches!(
                self.content.profile.str("rooms.title_centre"),
                Some("enter_window" | "screen")
            ) {
                self.social_window(ENTER).and_then(width)
            } else {
                None
            };
            let centre = reference.or_else(|| width(id)).unwrap_or_default();
            self.ui.windows.move_to(id, [x - centre / 2, y]);
            if self.input.hud_hidden() {
                self.ui.windows.hide_immediately(id);
            } else {
                // Q-2477: a window like any other for the pointer, so a press on it is the window's and never the
                // world's. UIS-023 (Q-2253): the engine shows it, `never_focus`, so it takes no keys or focus, hides
                // nothing, and goes over the HUD windows but under an open one.
                self.ui.windows.show_by_engine(id, true);
            }
            self.social.rooms.titles.insert(owner, id);
        }
        for (_, id) in previous {
            self.ui.windows.drop_window(id);
        }
    }

    /// CSC-153 (Q-2477): a double click on a title is the title window's own. The window takes the press like any
    /// other (UIS-020), so the world never sees it; the double click counts when the title is the front window under
    /// the cursor.
    fn room_title_input(&mut self, frame: &UiFrame) {
        if !frame.input.left.double {
            return;
        }
        let Some(point) = frame.input.cursor else { return };
        let Some((id, _)) = self
            .ui
            .windows
            .visible()
            .find(|(_, window)| window.accepts_input() && window.tree.hit_root(point))
        else {
            return;
        };
        let owner = self
            .social
            .rooms
            .titles
            .iter()
            .find_map(|(owner, title)| (*title == id).then_some(*owner));
        if let Some(owner) = owner {
            self.enter_by_room_title(owner);
        }
    }

    /// CSC-153: what a double click on `owner`'s title does. False when it does nothing.
    fn enter_by_room_title(&mut self, owner: EntityId) -> bool {
        if self.in_social_room() {
            return false;
        }
        let Some(store) = self.world_entities() else {
            return false;
        };
        let Some((entity, own, tag)) = store.get(owner).and_then(|entity| {
            Some((
                entity,
                store.own_entity()?,
                entity.social.as_ref()?.room.as_ref()?,
            ))
        }) else {
            return false;
        };
        if owner == own.id {
            return true;
        }
        let distance = entity
            .motion
            .displayed
            .position
            .distance(own.motion.displayed.position);
        if f64::from(distance) > self.content.profile.float("rooms.enter_range").unwrap_or(5.0) {
            self.social_line("rooms.too_far", &[], 0xffffff00);
            return true;
        }
        let locked = tag.locked;
        let title = tag.title.clone();
        if self.social_centre(ENTER, 0).is_some() {
            self.social.rooms.enter = Some((owner, locked));
            self.social_set(ENTER, "str_room_name", title);
            self.social_set(ENTER, "edit_secret_num", String::new());
            self.room_password_entry(ENTER, "edit_secret_num");
            for path in ["edit_secret_num", "img_secret_bg", "text_secret"] {
                self.social_hidden(ENTER, path, !locked);
            }
            if locked {
                self.social_focus(ENTER, "edit_secret_num");
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use cs_proto::{self as p, ClientMessage as Request, ServerMessage as Reply};

    use super::*;
    use crate::front::social_test::Fixture;

    fn fixture(config: &str) -> Fixture {
        Fixture::new(
            config,
            &[
                (
                    CREATE,
                    &[
                        "edit_room_name",
                        "edit_limit",
                        "edit_password",
                        "btn_ok",
                        "btn_cancel",
                    ],
                ),
                (
                    ROOM,
                    &[
                        "edit_chat",
                        "text_chat",
                        "btn_cancel",
                        "btn_secret_change",
                        "exit_room_secret",
                        "text_room_name",
                    ],
                ),
                (
                    ENTER,
                    &[
                        "str_room_name",
                        "edit_secret_num",
                        "img_secret_bg",
                        "text_secret",
                        "bt_ok",
                        "bt_cancel",
                    ],
                ),
                (TITLE, &["str_room_name", "img_secret"]),
            ],
            |source| {
                source.insert(
                    "strings/en/rooms.toml",
                    r#"
"rooms.no_move" = "Stand before moving"
"rooms.no_zone" = "Stand before warping"
"rooms.spam_text" = "Wait before sending"
"rooms.owner_only" = "Only the host"
"rooms.too_far" = "Too far away"
"#,
                );
                source.insert(
                    "strings/en/social.toml",
                    r#"
"social.code.amount_too_high" = "{amount} exceeds {max}"
"social.code.amount_too_low" = "{amount} is too small"
"social.code.name_invalid" = "Invalid room entry"
"#,
                );
            },
        )
    }

    fn state(f: &mut Fixture, owner_id: u32) {
        f.reply(Reply::RoomState(p::RoomState {
            room: 7,
            name: "Reading bench".into(),
            owner: if owner_id == 1 { "Aster" } else { "Mica" }.into(),
            owner_id,
            limit: 8,
            locked: false,
            members: vec!["Aster".into(), "Mica".into()],
        }));
    }

    fn line(f: &Fixture) -> &str {
        &f.front.hud().unwrap().lines().back().unwrap().text
    }

    #[test]
    fn t_csc_150_room_create_validates_limit_and_password_before_send() {
        let mut f = fixture("rooms.max_members=8\nrooms.name_max=18\nrooms.password_max=4");
        f.front.social_action("room_create");
        for (path, limit, digits) in [
            ("edit_room_name", 18, false),
            ("edit_limit", 2, true),
            ("edit_password", 4, true),
        ] {
            assert!(
                matches!(&f.node(CREATE, path).kind, cs_formats::layout::NodeKind::Entry(entry) if entry.max_bytes == limit && entry.digits == digits)
            );
        }
        f.set_entry(CREATE, "edit_room_name", "Reading bench");
        f.set_entry(CREATE, "edit_password", "0042");
        for (limit, expected) in [
            ("x", "Invalid room entry"),
            ("1", "1 is too small"),
            ("9", "9 exceeds 8"),
        ] {
            f.set_entry(CREATE, "edit_limit", limit);
            f.front.rooms_input(&f.click(CREATE, "btn_ok"));
            assert_eq!(line(&f), expected);
            assert!(f.requests().is_empty());
        }
        f.set_entry(CREATE, "edit_limit", "8");
        f.front.rooms_input(&f.click(CREATE, "btn_ok"));
        assert_eq!(
            f.requests(),
            [Request::RoomCreate(p::RoomCreate {
                name: "Reading bench".into(),
                password: "0042".into(),
                limit: 8
            })]
        );
        f.front.rooms_input(&f.click(CREATE, "btn_cancel"));
        assert!(!f.visible(CREATE));
        assert_eq!(f.text(CREATE, "edit_room_name"), "");
        assert_eq!(f.text(CREATE, "edit_password"), "");
    }

    #[test]
    fn t_csc_152_room_chat_suppresses_repeats_and_uses_stepped_mute() {
        let mut f = fixture("rooms.spam_lines=2\nrooms.spam_window=2\nrooms.spam_mute=4");
        state(&mut f, 1);
        let entry = f.control(ROOM, "edit_chat");
        for (text, now) in [
            ("Read", 0.0),
            ("READ", 0.2),
            ("Write", 0.4),
            ("Draw", 0.5),
            ("Wait", 4.4),
        ] {
            f.at(now);
            f.set_entry(ROOM, "edit_chat", text);
            f.front.rooms_input(&UiFrame {
                events: vec![UiEvent::Submit { node: entry }],
                ..Default::default()
            });
        }
        let room = f.front.social.rooms.current.as_ref().unwrap();
        assert_eq!(
            room.lines.last().unwrap(),
            &("Wait before sending".into(), 0xffff0000)
        );
        assert_eq!(
            f.requests(),
            [
                Request::RoomSay(p::RoomSay { text: "Read".into() }),
                Request::RoomSay(p::RoomSay { text: "Write".into() })
            ]
        );
        f.at(4.5);
        f.set_entry(ROOM, "edit_chat", "Draw");
        f.front.rooms_input(&UiFrame {
            events: vec![UiEvent::Submit { node: entry }],
            ..Default::default()
        });
        f.set_entry(ROOM, "exit_room_secret", "0182");
        f.front.rooms_input(&f.click(ROOM, "btn_secret_change"));
        assert_eq!(
            f.requests(),
            [
                Request::RoomSay(p::RoomSay { text: "Draw".into() }),
                Request::RoomSetPassword(p::RoomSetPassword {
                    password: "0182".into()
                })
            ]
        );
    }

    #[test]
    fn t_csc_154_room_blocks_movement_and_warp_then_leaves_once() {
        let mut f = fixture("");
        assert!(!f.front.social_room_movement());
        assert!(!f.front.social_room_warp());
        state(&mut f, 1);
        f.front.input.frame.actions.push("move_forward".into());
        for now in [0.0, 9.9, 10.0] {
            f.at(now);
            assert!(f.front.social_room_movement());
        }
        let hud = f.front.hud().unwrap();
        assert_eq!(
            hud.lines()
                .iter()
                .filter(|line| line.text == "Stand before moving")
                .count(),
            2
        );
        assert!(f.front.social_room_warp());
        assert_eq!(line(&f), "Stand before warping");
        f.front.input.frame.actions.push("sit".into());
        f.front.social_room_movement();
        f.front.social_room_movement();
        assert_eq!(f.requests(), [Request::RoomLeave(p::RoomLeave {})]);
    }

    fn room_spawn(
        f: &mut Fixture,
        id: u32,
        nation: u8,
        state: u32,
        position: [f32; 3],
        title: &str,
        locked: bool,
    ) {
        f.reply(Reply::EntitySpawn(p::EntitySpawn {
            id,
            kind: p::EntityKind::Player,
            template: 0,
            name: format!("Host {id}"),
            position,
            heading: 0.0,
            nation,
            level: 10,
            hp_pct: 100,
            state,
            appearance: vec![],
            equipment: vec![],
            zone_object: None,
            form: None,
            player: Some(p::PlayerLooks { race: 1, class: 1 }),
            wear: None,
            social: Some(p::SocialTag {
                clan: None,
                mark: 0,
                room: Some(p::SocialRoom {
                    room: id,
                    title: title.into(),
                    locked,
                }),
            }),
            standing: None,
            companion: None,
            reach_radius: None,
            arrival: None,
            npc_type: None,
        }));
    }

    /// Owner → (shown title, lock icon shown, title window rect).
    fn titles(f: &mut Fixture) -> std::collections::BTreeMap<u32, (String, bool, [i32; 4])> {
        f.front.project_social_room_titles(
            &cs_engine::scene::camera::Camera::default(),
            cs_platform::window::PixelSize::new(640, 480),
        );
        let profile = &f.front.content.profile;
        f.front
            .social
            .rooms
            .titles
            .iter()
            .map(|(&owner, &id)| {
                let window = f.front.ui.windows.window(id).unwrap();
                let node = |path| {
                    let id = crate::m11::instance_control(&window.tree, profile, TITLE, path).unwrap();
                    window.tree.node(id).unwrap()
                };
                let title = node("str_room_name").text.clone().unwrap_or_default();
                (owner, (title, !node("img_secret").hidden, window.rect()))
            })
            .collect()
    }

    fn titled(config: &str) -> Fixture {
        let mut f = fixture(&format!(
            "rooms.garble_enemy=true\nrooms.enter_range=2.5\n{config}"
        ));
        room_spawn(&mut f, 2, 1, 0, [2.0, 0.0, 0.0], "Reading bench", true);
        room_spawn(&mut f, 3, 2, 0, [-2.0, 0.0, 0.0], "Quiet corner", false);
        room_spawn(
            &mut f,
            4,
            2,
            crate::session::messages::state_bits::GM,
            [0.0, 0.0, -3.0],
            "Lamp post",
            false,
        );
        f
    }

    #[test]
    fn t_csc_153_room_titles_garble_raise_centre_and_enter_within_range() {
        let base = titles(&mut titled("rooms.title_raise=0"));
        let mut f = titled("rooms.title_raise=40\nrooms.title_centre='enter_window'");
        let enter = f.window(ENTER);
        f.front.ui.windows.set_region(enter, [0, 0, 300, 120]);
        let shown = titles(&mut f);
        assert_eq!(shown.keys().copied().collect::<Vec<_>>(), [2, 3, 4]);
        // Same nation and GM owners are readable; another nation's title is garbled character by character.
        assert_eq!((shown[&2].0.as_str(), shown[&2].1), ("Reading bench", true));
        assert_eq!((shown[&4].0.as_str(), shown[&4].1), ("Lamp post", false));
        let garbled = &shown[&3].0;
        assert_ne!(garbled, "Quiet corner");
        assert_eq!(garbled.chars().count(), "Quiet corner".chars().count());
        assert!(garbled.chars().all(|ch| ('!'..='*').contains(&ch)), "{garbled}");
        assert!(!shown[&3].1);
        // Raised by rooms.title_raise and centred by the enter window's width (300) instead of its own (160).
        for owner in [2, 3, 4] {
            let ([left, top, ..], [base_left, base_top, ..]) = (shown[&owner].2, base[&owner].2);
            assert_eq!((left - base_left, top - base_top), (-70, -40), "owner {owner}");
        }

        // The pointer's path to these calls (the title window's own double click) is in world_session's m11 tests.
        let click = |f: &mut Fixture, owner: u32| {
            titles(f);
            assert!(f.front.enter_by_room_title(owner));
        };
        click(&mut f, 3);
        assert!(f.visible(ENTER));
        assert_eq!(f.text(ENTER, "str_room_name"), "Quiet corner");
        assert!(f.node(ENTER, "edit_secret_num").hidden);
        f.front.rooms_input(&f.click(ENTER, "bt_cancel"));
        assert!(!f.visible(ENTER));
        click(&mut f, 2);
        assert!(!f.node(ENTER, "edit_secret_num").hidden);
        assert!(!f.node(ENTER, "img_secret_bg").hidden);
        f.set_entry(ENTER, "edit_secret_num", "0042");
        f.front.rooms_input(&f.click(ENTER, "bt_ok"));
        assert_eq!(
            f.requests(),
            [Request::RoomEnter(p::RoomEnter {
                owner: 2,
                password: "0042".into()
            })]
        );
        f.front.rooms_input(&f.click(ENTER, "bt_cancel"));
        // Farther than rooms.enter_range prints rooms.too_far and opens nothing.
        click(&mut f, 4);
        assert_eq!(line(&f), "Too far away");
        assert!(!f.visible(ENTER));
        // While in a room a double click does nothing.
        state(&mut f, 1);
        titles(&mut f);
        assert!(!f.front.enter_by_room_title(3));
    }

    // Q-2477 (UIS-028): with `ui.copy_reverses_children`, a title is still built from its layout, so its frame's
    // images draw first and `str_room_name` over them; a reversed copy would draw the frame over the title.
    #[test]
    fn csc_153_q2477_the_title_draws_over_its_frame_when_copies_reverse() {
        use std::sync::Arc;

        use cs_formats::{
            font::roles,
            layout::{self, Layout, LayoutNode},
        };
        use cs_ui::{
            controls::Controls,
            draw::{UiDrawList, UiTexture},
            text::TextEngine,
        };

        const FRAME: [&str; 3] = [
            "ui/title_left.ktx2",
            "ui/title_middle.ktx2",
            "ui/title_right.ktx2",
        ];
        fn node(id: &str, rect: layout::Rect, kind: NodeKind) -> LayoutNode {
            LayoutNode {
                id: id.into(),
                rect,
                kind,
                children: vec![],
                drag: None,
                role: 0,
                tooltip: None,
                sounds: Default::default(),
                resident: Default::default(),
                hidden: false,
            }
        }
        fn image(id: &str, rect: layout::Rect, texture: &str) -> LayoutNode {
            node(
                id,
                rect,
                NodeKind::Image {
                    texture: Some(texture.into()),
                    uv: [0.0, 0.0, 1.0, 1.0],
                    animated: false,
                    fps: 0.0,
                },
            )
        }
        let text = layout::Text {
            font: layout::Font {
                role: "ui".into(),
                size: 12.0,
                bold: false,
                italic: false,
            },
            colour: u32::MAX,
            text: None,
            line_spacing: 0,
            single_line: true,
            align: Default::default(),
            valign: Default::default(),
            shadow: false,
        };
        // The authored order: the frame, then the title over it, then the lock beside it.
        let mut root = node("root", [0, 0, 120, 22], NodeKind::Window { styles: vec![] });
        root.children = vec![
            image("img_left", [0, 0, 10, 22], FRAME[0]),
            image("img_middle", [10, 0, 100, 22], FRAME[1]),
            image("img_right", [100, 0, 120, 22], FRAME[2]),
            node("str_room_name", [10, 2, 100, 20], NodeKind::Text(text)),
            image("img_secret", [100, 2, 120, 20], "ui/title_lock.ktx2"),
        ];
        let title = layout::write(&Layout {
            format: layout::FORMAT_VERSION,
            design_size: [640, 480],
            root,
        })
        .unwrap();
        let mut f = Fixture::new("", &[(TITLE, &["str_room_name", "img_secret"])], |source| {
            source.insert(
                cs_profile::MANIFEST_ID,
                "name='social-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['social','hud','ui']",
            );
            source.insert("profile/ui.toml", "copy_reverses_children = true");
            source.insert(format!("ui/{TITLE}.cslayout"), title);
        });
        assert_eq!(
            f.front
                .content
                .profile
                .bool(cs_profile::engine::ui::COPY_REVERSES_CHILDREN),
            Some(true)
        );
        room_spawn(&mut f, 2, 1, 0, [2.0, 0.0, 0.0], "Reading bench", false);
        let shown = titles(&mut f);
        assert_eq!(shown[&2].0, "Reading bench");
        let id = f.front.social.rooms.titles[&2];
        let tree = &f.front.ui.windows.window(id).unwrap().tree;
        let name =
            crate::m11::instance_control(tree, &f.front.content.profile, TITLE, "str_room_name").unwrap();
        let [l, t, r, b] = tree.node(name).unwrap().rect.map(|axis| axis as f32);
        let font =
            Arc::<[u8]>::from(&include_bytes!("../../../cs-testdata/fixtures/captures/regular.ttf")[..]);
        let font_roles = roles::read(b"[roles.ui]\nregular='fonts/fixture.ttf'").unwrap();
        let mut controls = Controls::new(
            TextEngine::new(font_roles, |_| Some(font.clone())).unwrap(),
            Default::default(),
        );
        let mut list = UiDrawList::default();
        controls.draw_layout(tree, &mut list).unwrap();
        // In drawing order: `None` for a glyph of the title, the texture of an image.
        let drawn: Vec<Option<&str>> = list
            .quads
            .iter()
            .filter_map(|quad| match &quad.texture {
                UiTexture::GlyphAtlas(_) => {
                    let [ql, qt, qr, qb] = quad.rect;
                    let [x, y] = [(ql + qr) / 2.0, (qt + qb) / 2.0];
                    (x >= l && x < r && y >= t && y < b).then_some(None)
                }
                texture => texture.asset_id().map(Some),
            })
            .collect();
        let first_glyph = drawn.iter().position(Option::is_none);
        assert!(first_glyph.is_some(), "the title draws its text: {drawn:?}");
        let frame: Vec<_> = drawn.iter().flatten().copied().collect();
        assert_eq!(
            frame, FRAME,
            "the frame in its authored order, the lock hidden: {drawn:?}"
        );
        assert!(
            drawn[first_glyph.unwrap()..].iter().all(Option::is_none),
            "no frame image draws over the title: {drawn:?}"
        );
    }
}
