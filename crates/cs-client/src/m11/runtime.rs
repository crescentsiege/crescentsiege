//! Front runtime integration for player social windows.

#[path = "friends_runtime.rs"]
mod friends_runtime;
#[path = "letters_runtime.rs"]
mod letters_runtime;
#[path = "player_menu.rs"]
mod player_menu;
#[path = "rename_runtime.rs"]
mod rename_runtime;
#[path = "rooms_runtime.rs"]
mod rooms_runtime;
#[path = "whispers.rs"]
mod whispers;

use cs_formats::{
    layout::{NodeKind, Rect},
    strings::format::Value,
};
use cs_profile::{Profile, ProfileValue};
use cs_ui::{NodeId, UiEvent, UiFrame, controls::ControlState, tree::UiNode, windows::WindowId};

use crate::{
    front::{FrontRuntime, Screen, roles::PostedBox},
    hud::Text,
    session::{
        m11::ClientMessage,
        messages::{ItemDetail, ServerMessage},
    },
};

#[derive(Default)]
pub(super) struct State {
    friends: friends_runtime::Friends,
    letters: letters_runtime::Letters,
    menu: player_menu::Menu,
    rename: rename_runtime::Rename,
    rooms: rooms_runtime::Rooms,
    whispers: whispers::Whispers,
    deferred: Vec<ServerMessage>,
    clock: Option<(u64, f64)>,
    alliance_leader: bool,
    clan_relations: Vec<crate::session::social::ClanRelation>,
    sounds: Vec<(u32, bool)>,
}

impl State {
    fn menu_alliance_leader(&self) -> bool {
        self.alliance_leader
    }

    fn menu_clan_relation(&self, id: u32, name: &str) -> bool {
        use crate::session::social::ClanRelationKind;
        self.clan_relations.iter().any(|relation| {
            relation.clan == id
                && matches!(
                    (relation.kind, name),
                    (ClanRelationKind::War, "clan_war") | (ClanRelationKind::Battle, "clan_battle_opponent")
                )
        })
    }

    pub(super) fn owns_escape(&self, id: WindowId) -> bool {
        self.whispers.owns(id) || self.letters.owns_escape(id)
    }
}

impl FrontRuntime {
    /// A focused whisper box or mail alarm (CSC-131) takes Enter, so it does not also open chat.
    pub(in crate::front) fn social_uses_enter(&self, frame: &UiFrame) -> bool {
        unhandled_enter(frame)
            && self
                .ui
                .windows
                .focused()
                .is_some_and(|id| self.social.whispers.owns(id))
            || self.mail_alarm_takes_enter(frame)
    }

    pub(super) fn social_boxes_take_keys(&self) -> bool {
        self.social.whispers.is_empty()
            || self
                .content
                .profile
                .bool("whisper.boxes_take_keys")
                .unwrap_or(true)
    }

    pub(super) fn enter_social(&mut self) {
        if self.social_window("friends").is_some() {
            self.social_refresh_friends();
        }
        for message in std::mem::take(&mut self.social.deferred) {
            self.observe_social(&message);
        }
    }

    pub(super) fn observe_social(&mut self, message: &ServerMessage) {
        use ServerMessage::*;
        match message {
            EnterWorld { .. } => {
                self.clear_social_whispers();
                self.close_social_room();
                self.social = State::default();
            }
            ZoneChange { .. } => {
                self.social.letters.arm_entry_notice(false);
                self.close_social_room();
                if self
                    .content
                    .profile
                    .bool("whisper.clear_on_zone")
                    .unwrap_or(false)
                {
                    self.clear_social_whispers();
                }
            }
            // CSC-131 (Q-2572): the `MailNotify` after this raises the helper event `mail` when letters are unread.
            ZoneEntered { .. } => self.social.letters.arm_entry_notice(true),
            ClanInfo { clan, .. } => {
                self.social.alliance_leader = clan.as_ref().is_some_and(|clan| clan.alliance_leader)
            }
            ClanRelations { relations } => self.social.clan_relations.clone_from(relations),
            ServerClock { utc, .. } => self.social.clock = Some((*utc, self.time.now)),
            EntityName { id, name } => self.rename_social_entity(*id, name),
            EntitySocial { id, social } => self.update_social_entity(*id, social),
            FriendList { .. } | FriendStatus { .. } | BlockList { .. } => self.observe_friends(message),
            MailNotify { .. }
            | MailList { .. }
            | MailBody { .. }
            | RoomState { .. }
            | RoomEvent { .. }
            | RoomLine { .. }
            | NameChangeOpen { .. }
            | ClanMembers { .. }
            | SocialResult { .. } => {
                if self.screen != Screen::World || self.pending_screen.is_some() {
                    self.social.deferred.push(message.clone());
                    return;
                }
                self.observe_letters(message);
                self.observe_rooms(message);
                self.observe_rename(message);
                if let SocialResult {
                    action,
                    code,
                    name,
                    amount,
                    detail,
                    ..
                } = message
                {
                    let key = crate::m11::action_key(*action);
                    // CSC-136 (Q-2515): a letter sent or a full mailbox shows `mail_alarm` alone.
                    let alarm = *action == crate::session::social::SocialAction::MailSend
                        && self.mail_alarm_answers(*code);
                    if !alarm && matches!(key.split('_').next(), Some("friend" | "block" | "mail" | "room")) {
                        self.show_social_result(
                            key,
                            crate::m11::code_key(*code),
                            name.as_deref(),
                            *amount,
                            detail.as_ref(),
                        );
                    }
                }
            }
            _ => {}
        }
    }

    /// Trade blocks the social windows; a message box keeps only the keys and the wheel from them, and the buttons
    /// while it holds the mouse, which the front hides (UIS-050, UIS-052, Q-1842).
    pub(super) fn social_input(&mut self, frame: &mut UiFrame, escape: Option<WindowId>, trade_active: bool) {
        if self.screen != Screen::World || self.pending_screen.is_some() || !self.ui_enabled {
            return;
        }
        frame
            .events
            .extend(self.social.sounds.drain(..).filter_map(|(sound, one_shot)| {
                super::nqp_runtime::ui_sound_event(self.content.tables.get("sound")?, sound, one_shot)
            }));
        self.advance_whispers();
        // CSC-151 (Q-2581): the room window comes back after a window that hid it, and its Escape leaves the room.
        self.keep_room_window();
        self.rooms_escape(escape);
        if trade_active {
            if !self.ui.box_keys_enabled {
                self.whisper_input(frame, escape);
            }
            return;
        }
        let actions: Vec<_> = self
            .input
            .frame
            .actions
            .iter()
            .filter_map(|action| action.strip_prefix("social:"))
            .map(str::to_owned)
            .collect();
        for action in actions {
            self.social_action(&action);
        }
        self.player_menu_input(frame);
        self.friends_input(frame);
        self.letters_escape(escape);
        self.letters_input(frame);
        self.rooms_input(frame);
        self.rename_social_input(frame);
        self.whisper_input(frame, escape);
    }

    pub(crate) fn social_action(&mut self, action: &str) -> bool {
        match action {
            "friend_add" => {
                let target = self.social_target_name();
                self.social_add_friend(target.as_deref());
            }
            "block_add" => {
                let target = self.social_target_name();
                self.social_add_block(target.as_deref());
            }
            "room_create" => self.open_room_create(),
            "room_leave" => self.leave_social_room(),
            "clan_war" | "clan_battle" | "clan_surrender" => return self.clan_command(action, ""),
            _ => return false,
        }
        true
    }

    fn social_send(&mut self, message: ClientMessage) -> bool {
        // MSG-050: social requests are a protocol error while entering, so wait for the World screen as clan_send does.
        if !self.world_connected || self.screen != Screen::World {
            return false;
        }
        match self.queue_message(crate::front::session::OutboxMessage::M11(message)) {
            Ok(()) => true,
            Err(error) => {
                tracing::debug!(%error, "social request unavailable");
                false
            }
        }
    }

    fn social_text(&self) -> Text<'_> {
        Text {
            profile: &self.content.profile,
            catalog: &self.content.strings,
            language: &self.options.language,
        }
    }

    fn social_format(&self, id: &str, args: &[(&str, Value<'_>)]) -> String {
        self.social_text()
            .optional_format(self.social_id(id), args)
            .unwrap_or_default()
    }

    /// CSC-180 with the profile's string bindings (specs/53 binds `mail.page_text` to a string ID, for example): the
    /// string ID a text key's profile entry names, else the key itself as the string ID.
    pub(super) fn social_id<'k>(&'k self, key: &'k str) -> &'k str {
        self.content
            .profile
            .str(key)
            .filter(|id| !id.is_empty())
            .unwrap_or(key)
    }

    fn social_line(&mut self, id: &str, args: &[(&str, Value<'_>)], colour: u32) {
        let value = self.social_format(id, args);
        if !value.is_empty() {
            self.hud_line(value, colour);
        }
    }

    fn social_name(&self) -> &str {
        self.player
            .as_ref()
            .map_or("", |player| player.character.summary.name.as_str())
    }

    fn social_target_name(&self) -> Option<String> {
        let world = self.world_entities.as_ref()?;
        let entity = world.store.get(world.selected?)?;
        (entity.kind == cs_world::entities::Kind::Player && !entity.hidden_enemy())
            .then(|| entity.name.clone())
    }

    fn social_result_text(
        &self,
        action: &str,
        code: &str,
        name: Option<&str>,
        amount: Option<u64>,
        detail: Option<&ItemDetail>,
    ) -> Option<(String, u32, String, Option<String>)> {
        let profile = &self.content.profile;
        let row = profile
            .list("social.results")
            .unwrap_or_default()
            .iter()
            .find(|row| {
                // CSC-002 (Q-2457): as a `code`, `*` stands for every failure, so it never answers `ok`.
                let matches = |key, wanted: &str| match string_field(row, key) {
                    Some("*") => key != "code" || wanted != "ok",
                    value => value == Some(wanted),
                };
                matches("action", action) && matches("code", code)
            });
        // CSC-002 (Q-2515): `ok` with no row prints nothing, a `detail` included.
        if row.is_none() && code == "ok" {
            return None;
        }
        let clan = self
            .player
            .as_ref()
            .and_then(|player| player.character.social.as_ref()?.clan.as_ref())
            .map_or("", |clan| clan.name.as_str());
        let max = match action {
            "friend_add" => profile.int("friends.max").and_then(|max| u64::try_from(max).ok()),
            "block_add" => profile.int("blocks.max").and_then(|max| u64::try_from(max).ok()),
            "mail_send" if code == "mailbox_full" => self.social.letters.count.map(|(_, max)| u64::from(max)),
            "mail_send" if code == "amount_too_high" => profile
                .int("mail.money_max")
                .and_then(|max| u64::try_from(max).ok()),
            "room_create" if code == "amount_too_high" => profile
                .int("rooms.max_members")
                .and_then(|max| u64::try_from(max).ok()),
            _ => None,
        };
        let number = |value: Option<u64>| value.map_or(Value::Blank, Value::UInt);
        let args = [
            ("name", Value::Text(name.unwrap_or_default())),
            ("amount", number(amount)),
            ("cost", number(amount)),
            ("clan", Value::Text(clan)),
            ("max", number(max)),
        ];
        let value = if let Some(detail) = detail {
            self.social_text().positional(&detail.text, &detail.args)
        } else if let Some(id) = row.and_then(|row| string_field(row, "text")) {
            self.social_format(id, &args)
        } else {
            self.social_format(&format!("social.code.{code}"), &args)
        };
        let colour = row.map_or_else(
            || int(profile, "social.fail_colour", 0xffff3b3b),
            |row| {
                int_field(row, "colour")
                    .and_then(|value| u32::try_from(value).ok())
                    .unwrap_or(0xffffff00)
            },
        );
        let show = row
            .and_then(|row| string_field(row, "show"))
            .unwrap_or("line")
            .to_owned();
        let close = row.and_then(|row| string_field(row, "close")).map(str::to_owned);
        Some((value, colour, show, close))
    }

    fn show_social_result(
        &mut self,
        action: &str,
        code: &str,
        name: Option<&str>,
        amount: Option<u64>,
        detail: Option<&ItemDetail>,
    ) {
        let Some((text, colour, show, close)) = self.social_result_text(action, code, name, amount, detail)
        else {
            return;
        };
        if let Some(name) = close {
            self.social_hide(&name);
        }
        if text.is_empty() {
            return;
        }
        match show.as_str() {
            "box" => {
                self.close_box("social.result");
                self.post_resolved_box(PostedBox {
                    role: "social.result".into(),
                    text_id: String::new(),
                    text,
                    title_id: None,
                    title: None,
                    style: cs_profile::engine::front::MessageStyle::Ok,
                    behaviour: cs_profile::engine::front::MessageBehaviour::None,
                });
            }
            "line" => self.hud_line(text, colour),
            _ => {}
        }
    }

    fn social_window(&self, name: &str) -> Option<WindowId> {
        self.hud.as_ref()?.m11_window(name).filter(|&id| {
            self.ui
                .windows
                .window(id)
                .is_some_and(|window| window.tree.root().is_some())
        })
    }

    fn social_control(&self, name: &str, path: &str) -> Option<NodeId> {
        self.hud.as_ref()?.m11_control(name, path)
    }

    fn social_node_mut(&mut self, name: &str, path: &str) -> Option<&mut UiNode> {
        let node = self.social_control(name, path)?;
        let id = self.social_window(name)?;
        self.ui.windows.window_mut(id)?.tree.node_mut(node)
    }

    fn social_set(&mut self, name: &str, path: &str, text: String) {
        if let Some(node) = self.social_node_mut(name, path) {
            node.text = Some(text);
        }
    }

    fn social_hidden(&mut self, name: &str, path: &str, hidden: bool) {
        if let (Some(id), Some(node)) = (self.social_window(name), self.social_control(name, path))
            && let Some(window) = self.ui.windows.window_mut(id)
        {
            window.tree.set_hidden(node, hidden);
        }
    }

    fn social_showing(&self, name: &str) -> bool {
        self.social_window(name)
            .or_else(|| self.ui.windows.named_window(name))
            .and_then(|id| self.ui.windows.window(id))
            .is_some_and(|window| window.accepts_input())
    }

    fn social_clicked(&self, frame: &UiFrame, name: &str, path: &str) -> bool {
        self.social_showing(name)
            && self
                .social_control(name, path)
                .is_some_and(|node| frame.events.contains(&UiEvent::Click { node }))
    }

    fn social_show(&mut self, name: &str) -> Option<WindowId> {
        let id = self.social_window(name)?;
        self.ui.windows.show(id, true);
        Some(id)
    }

    fn social_centre(&mut self, name: &str, above: i32) -> Option<WindowId> {
        let id = self.social_show(name)?;
        let [left, top, right, bottom] = self.ui.windows.window(id)?.rect();
        let [x, y] = self.social_viewport();
        self.social_place(id, [(x - (right - left)) / 2, (y - (bottom - top)) / 2 - above]);
        Some(id)
    }

    fn social_hide(&mut self, name: &str) {
        if let Some(id) = self
            .social_window(name)
            .or_else(|| self.ui.windows.named_window(name))
        {
            self.ui.windows.hide_immediately(id);
        }
    }

    fn social_viewport(&self) -> [i32; 2] {
        self.ui
            .windows
            .viewport()
            .map(|side| i32::try_from(side).unwrap_or(i32::MAX))
    }

    fn social_place(&mut self, id: WindowId, [x, y]: [i32; 2]) {
        if let Some(window) = self.ui.windows.window(id) {
            let [l, t, r, b] = window.rect();
            let [w, h] = self.social_viewport();
            self.ui.windows.move_to(
                id,
                [
                    x.clamp(0, w.saturating_sub(r - l).max(0)),
                    y.clamp(0, h.saturating_sub(b - t).max(0)),
                ],
            );
        }
    }

    fn social_rect(&self, name: &str, path: &str) -> Option<Rect> {
        let window = self.ui.windows.window(self.social_window(name)?)?;
        Some(window.tree.node(self.social_control(name, path)?)?.rect)
    }

    fn social_entry(&self, name: &str, path: &str) -> String {
        self.social_window(name)
            .and_then(|id| self.ui.windows.window(id))
            .and_then(|window| window.tree.node(self.social_control(name, path)?))
            .and_then(|node| node.text.clone())
            .unwrap_or_default()
    }

    fn social_entry_rules(&mut self, name: &str, path: &str, bytes: usize, digits: bool, multiline: bool) {
        if let Some(node) = self.social_node_mut(name, path)
            && let NodeKind::Entry(entry) = &mut node.kind
        {
            entry.max_bytes = u16::try_from(bytes).unwrap_or(u16::MAX);
            entry.digits = digits;
            entry.multi_line = multiline;
        }
    }

    fn social_focus(&mut self, name: &str, path: &str) {
        if let (Some(id), Some(node)) = (self.social_window(name), self.social_control(name, path))
            && let Some(window) = self.ui.windows.window_mut(id)
        {
            window.tree.focus_entry(Some(node));
        }
    }

    fn social_tab_input(&mut self, name: &str, fields: &[&str], frame: &UiFrame) {
        use cs_ui::input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey};
        let Some(id) = self
            .social_window(name)
            .filter(|id| self.ui.windows.focused() == Some(*id))
        else {
            return;
        };
        let Some(tree) = self.ui.windows.window(id).map(|window| &window.tree) else {
            return;
        };
        if !frame.input.keyboard.iter().any(|event| matches!(event, KeyboardEvent::Key(key) if key.state == ButtonState::Pressed && key.logical == LogicalKey::Named(NamedKey::Tab))) { return; }
        let shift = frame.input.modifiers.shift;
        let fields: Vec<_> = fields
            .iter()
            .filter_map(|field| self.social_control(name, field))
            .collect();
        if fields.is_empty() {
            return;
        }
        let current = fields.iter().position(|&node| tree.focused_entry() == Some(node));
        let next = current.map_or(0, |index| {
            (index + if shift { fields.len() - 1 } else { 1 }) % fields.len()
        });
        if let Some(window) = self.ui.windows.window_mut(id) {
            window.tree.focus_entry(fields.get(next).copied());
        }
    }

    fn social_scroll_text(&mut self, name: &str, text: &str, bar: &str, frame: &UiFrame) {
        if let (Some(id), Some(text), Some(bar)) = (
            self.social_window(name),
            self.social_control(name, text),
            self.social_control(name, bar),
        ) {
            self.nqp_scroll_controls(id, text, bar, frame, frame.input.wheel[1] + frame.camera_wheel[1]);
        }
    }

    fn social_blocked_by(&self, key: &str) -> bool {
        self.content
            .profile
            .list(key)
            .unwrap_or_default()
            .iter()
            .filter_map(crate::m10::profile_str)
            .any(|name| self.social_showing(name))
    }

    fn social_sound(&mut self, key: &str, one_shot: bool) {
        let sound = int(&self.content.profile, key, 0u32);
        if sound != 0 {
            self.social.sounds.push((sound, one_shot));
        }
    }

    /// The server's UTC seconds now (`ServerClock`), else the machine's.
    pub(super) fn social_utc(&self) -> u64 {
        self.social.clock.map_or_else(
            || {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_secs())
            },
            |(utc, at)| utc.saturating_add((self.time.now - at).max(0.0) as u64),
        )
    }
}

fn int<T: TryFrom<i64>>(profile: &Profile, key: &str, default: T) -> T {
    profile
        .int(key)
        .and_then(|value| T::try_from(value).ok())
        .unwrap_or(default)
}

fn string_field<'a>(row: &'a ProfileValue, key: &str) -> Option<&'a str> {
    crate::m10::field(row, key).and_then(crate::m10::profile_str)
}

fn int_field(row: &ProfileValue, key: &str) -> Option<i64> {
    match crate::m10::field(row, key)? {
        ProfileValue::Int(value) => Some(*value),
        _ => None,
    }
}

fn text_rows(node: &mut UiNode, rows: impl IntoIterator<Item = (String, u32)>) {
    if let ControlState::Text(state) = &mut node.control {
        state.rows = Some(rows.into_iter().collect());
    }
}

fn text_colour(node: &mut UiNode, colour: u32) {
    if let NodeKind::Text(spec) = &mut node.kind {
        spec.colour = colour;
    }
}

fn slider(tree: &cs_ui::tree::UiTree, id: NodeId) -> Option<NodeId> {
    let node = tree.node(id)?;
    if matches!(node.control, ControlState::Slider(_)) {
        return Some(id);
    }
    node.children().iter().copied().find(|&id| {
        tree.node(id)
            .is_some_and(|node| node.role == 0 && matches!(node.control, ControlState::Slider(_)))
    })
}

fn unhandled_enter(frame: &UiFrame) -> bool {
    use cs_ui::input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey};
    frame.unhandled_keyboard.iter().any(|event| {
        matches!(event, KeyboardEvent::Key(key)
        if key.state == ButtonState::Pressed && key.logical == LogicalKey::Named(NamedKey::Enter))
    })
}
