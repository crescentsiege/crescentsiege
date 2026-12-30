//! The arena lobby screen, group controls, chat and authoritative bets (WKC-075, WKC-076).

use std::{collections::VecDeque, time::Duration};

use cs_audio::game::music::MusicRequest;
use cs_formats::{
    layout::{NodeKind, WindowStyle},
    table::Value as Column,
};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::{ControlState, list::Row},
    draw::UiDrawList,
    windows::WindowId,
};

use super::{COUNT, CREATE, FrontRuntime, LIST, LOBBY, MESSAGE, Request};
use crate::{
    front::item_runtime::data,
    items::moves::AreaKind,
    m10::{field, profile_str},
    m11::clan::same_name,
    session::{
        messages::{ItemInst, Pos, ServerMessage},
        war::{ArenaOp, ArenaState, BetSlot, ClientMessage, LobbyAction, LobbyBetOp, LobbyGroup, WkcCode},
    },
};

const BAG: &str = "Inventory";
const BAG_AREA: &str = "Inventory/a{n}";
const BAG_COUNT: &str = "Inventory/s{n}";
const BET_AREA: &str = "ba{n}";
const BET_COUNT: &str = "bs{n}";

pub(super) struct Lobby {
    room: u16,
    manager: String,
    manager_is_you: bool,
    playing: bool,
    groups: Vec<LobbyGroup>,
    slots: Vec<BetSlot>,
    chat: VecDeque<String>,
    scrollback: usize,
    drag: Option<Drag>,
    count: Option<Bet>,
    /// The lobby's track on the world's music player, until the lobby ends.
    track: Option<u32>,
}

#[derive(Clone, Copy)]
enum Drag {
    Bag { at: Pos, serial: u64 },
    Slot(u8),
}

#[derive(Clone, Copy)]
struct Bet {
    slot: u8,
    at: Pos,
    serial: u64,
}

impl FrontRuntime {
    pub(super) fn observe_arena_lobby(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::Lobby {
                room,
                name,
                manager,
                manager_is_you,
                stadium,
                rule,
                stake,
                ..
            } => {
                if !self.open_arena_lobby(*room, manager, *manager_is_you) {
                    return;
                }
                let arena = &mut self.war.competition.arena;
                let Some(lobby) = &mut arena.lobby else { return };
                lobby.manager = manager.clone();
                lobby.manager_is_you = *manager_is_you;
                self.competition_set_text(LOBBY, "text_gamename", name.clone());
                self.competition_set_text(LOBBY, "text_managername", manager.clone());
                let separator = self.content.profile.str("wkc.number.group").unwrap_or(",");
                self.competition_set_text(LOBBY, "text_money", grouped(*stake, separator));
                let profile = &self.content.profile;
                let format = |binding, value: u8| {
                    profile
                        .get(binding)
                        .and_then(|rows| field(rows, &value.to_string()))
                        .and_then(profile_str)
                        .map(|id| self.war_text(id, &[]))
                        .unwrap_or_default()
                };
                let stadium_name = format("wkc.arena.stadium", *stadium);
                let rule_name = format("wkc.arena.rule", *rule);
                let picture = profile
                    .get("wkc.arena.stadium_picture")
                    .and_then(|rows| field(rows, &stadium.to_string()))
                    .and_then(profile_str)
                    .map(str::to_owned);
                self.competition_set_text(LOBBY, "text_stadium", stadium_name);
                self.competition_set_text(LOBBY, "text_gamerule", rule_name);
                self.competition_image(LOBBY, "img_stadium", picture);
                self.render_lobby_groups();
            }
            ServerMessage::LobbyMembers { groups } => {
                if let Some(lobby) = &mut self.war.competition.arena.lobby {
                    lobby.groups = groups.iter().take(2).cloned().collect();
                    self.render_lobby_groups();
                }
            }
            ServerMessage::LobbyResult { action, code } => {
                let arena = &mut self.war.competition.arena;
                if arena.lobby.is_none() && !arena.spectating {
                    return;
                }
                if arena
                    .pending
                    .as_ref()
                    .is_some_and(|pending| pending.request == Request::Action(*action))
                {
                    arena.pending = None;
                }
                if *code == WkcCode::Ok {
                    match action {
                        LobbyAction::Leave => self.close_arena(false),
                        LobbyAction::Start => {
                            if let Some(lobby) = &mut arena.lobby {
                                lobby.playing = true;
                                self.render_lobby_groups();
                            }
                        }
                        _ => {}
                    }
                }
                self.war_result("LobbyResult", Some(action_key(*action)), *code);
            }
            ServerMessage::LobbyChat { from, text } if self.arena_lobby_active() => {
                let line = from.as_deref().map_or_else(
                    || text.clone(),
                    |name| {
                        self.war_text(
                            cs_profile::engine::hud::HudString::ChatLine.id(),
                            &[
                                ("name", cs_formats::strings::format::Value::Text(name)),
                                ("text", cs_formats::strings::format::Value::Text(text)),
                            ],
                        )
                    },
                );
                self.add_lobby_line(line);
            }
            ServerMessage::LobbyBets { slots, code } => {
                let arena = &mut self.war.competition.arena;
                if let Some(lobby) = &mut arena.lobby {
                    lobby.slots = slots.iter().take(4).copied().collect();
                    if arena.pending.as_ref().is_some_and(|pending| {
                        let Request::Bet { slot, item } = pending.request else {
                            return false;
                        };
                        let present = slots
                            .iter()
                            .find(|bet| bet.slot == slot)
                            .map(|bet| (bet.item, bet.count));
                        *code != WkcCode::Ok || present == item
                    }) {
                        arena.pending = None;
                    }
                    self.render_lobby_items();
                    if *code != WkcCode::Ok {
                        self.war_result("LobbyBets", None, *code);
                    }
                }
            }
            ServerMessage::Inventory { .. } | ServerMessage::InventoryUpdate { .. }
                if self.arena_lobby_active() =>
            {
                self.render_lobby_items();
            }
            _ => {}
        }
    }

    fn open_arena_lobby(&mut self, room: u16, manager: &str, manager_is_you: bool) -> bool {
        let arena = &self.war.competition.arena;
        if let Some(lobby) = &arena.lobby {
            return lobby.room == room;
        }
        if !arena.admitted
            && !arena.pending.as_ref().is_some_and(|pending| {
                matches!(
                    pending.request,
                    Request::Admission(ArenaOp::Create | ArenaOp::Join)
                )
            })
        {
            return false;
        }
        let playing = arena
            .rooms
            .iter()
            .any(|row| row.room == room && row.state == ArenaState::Playing);
        let restore: Vec<_> = self
            .ui
            .windows
            .visible()
            .map(|(id, _)| id)
            .filter(|id| {
                ![LIST, CREATE, MESSAGE, LOBBY]
                    .iter()
                    .any(|name| self.war_window(name) == Some(*id))
            })
            .collect();
        if self
            .competition_show(LOBBY, &[WindowStyle::AlwaysOnTop, WindowStyle::ExclusiveMouse])
            .is_none()
        {
            return false;
        }
        for &id in &restore {
            self.ui.windows.hide_immediately(id);
        }
        self.competition_hide(CREATE);
        self.competition_hide(LIST);
        // WKC-075: the lobby's music replaces the zone's on the world's music player.
        let track = self.arena_music();
        if let Some(id) = track {
            self.request_world_music(MusicRequest::Lobby {
                id,
                volume: 1.0,
                fade: self.arena_music_fade(),
            });
        }
        let arena = &mut self.war.competition.arena;
        arena.restore_windows = restore;
        arena.pending = None;
        arena.admitted = false;
        arena.kind = None;
        arena.lobby = Some(Lobby {
            room,
            manager: manager.into(),
            manager_is_you,
            playing,
            groups: Vec::new(),
            slots: Vec::new(),
            chat: VecDeque::new(),
            scrollback: 0,
            drag: None,
            count: None,
            track,
        });
        self.competition_editor(LOBBY, "edit_chat", 256, String::new(), false);
        self.competition_hidden(LOBBY, BAG, false);
        if let Some(group) = self.competition_node_mut(LOBBY, BAG) {
            group.pointer_children = true;
        }
        self.competition_colour(
            LOBBY,
            "text00",
            self.competition_colour_value("wkc.arena.chat_colour"),
        );
        self.render_lobby_chat();
        self.render_lobby_items();
        if self.competition_visible(MESSAGE) {
            self.competition_focus(MESSAGE);
        }
        self.arena_action(LobbyAction::Enter);
        true
    }

    pub(super) fn finish_arena_lobby(&mut self) {
        if let Some(lobby) = self.war.competition.arena.lobby.take() {
            if let Some(id) = lobby.track {
                let fade = self.arena_music_fade();
                self.request_world_music(MusicRequest::Stop { id, fade });
            }
            self.competition_hide(LOBBY);
            for id in std::mem::take(&mut self.war.competition.arena.restore_windows)
                .into_iter()
                .rev()
            {
                self.ui.windows.show_without_opening(id, true);
            }
        }
    }

    fn arena_music_fade(&self) -> Duration {
        Duration::try_from_secs_f64(self.content.profile.float("wkc.arena.music_fade").unwrap_or(0.0))
            .unwrap_or_default()
    }

    /// `wkc.arena.music`, when it names a sound row with an asset.
    fn arena_music(&self) -> Option<u32> {
        let id = u32::try_from(self.content.profile.int("wkc.arena.music")?)
            .ok()
            .filter(|&id| id != 0)?;
        let row = self.content.tables.get("sound")?.get(id)?;
        matches!(row.get("asset"), Some(Column::Asset(_))).then_some(id)
    }

    fn own_arena_group(&self) -> Option<(&LobbyGroup, bool, bool)> {
        let lobby = self.war.competition.arena.lobby.as_ref()?;
        let name = &self.player.as_ref()?.character.summary.name;
        lobby.groups.iter().find_map(|group| {
            let own = group
                .members
                .iter()
                .find(|member| same_name(&member.name, name))?;
            Some((group, own.first, own.ready))
        })
    }

    fn chief_slot(&self, slot: u8) -> bool {
        self.own_arena_group()
            .is_some_and(|(group, chief, _)| chief && slot / 2 == group.group)
    }

    fn render_lobby_groups(&mut self) {
        let Some(lobby) = &self.war.competition.arena.lobby else {
            return;
        };
        let groups = lobby.groups.clone();
        let manager = lobby.manager.clone();
        let playing = lobby.playing;
        let ready = self.own_arena_group().is_some_and(|(_, _, ready)| ready);
        self.competition_toggle(LOBBY, "btn_ready", ready);
        let manager_colour = self.competition_colour_value("wkc.arena.manager_colour");
        let ready_colour = self.competition_colour_value("wkc.arena.ready_colour");
        for group in 0..2 {
            let list = self.competition_row(LOBBY, "list_duelusers_{n}", group);
            let label = self.competition_row(LOBBY, "text_team_{n}", group);
            let colour = self
                .competition_node(LOBBY, &label)
                .and_then(|node| match &node.kind {
                    NodeKind::Text(style) => Some(style.colour),
                    _ => None,
                })
                .unwrap_or(cs_ui::controls::list::INHERIT_COLOUR);
            let snapshot = groups
                .iter()
                .find(|snapshot| usize::from(snapshot.group) == group);
            let rows = snapshot
                .into_iter()
                .flat_map(|snapshot| snapshot.members.iter().take(16))
                .map(|member| Row {
                    text: member.name.clone(),
                    colour: if playing && same_name(&member.name, &manager) {
                        manager_colour
                    } else if member.ready {
                        ready_colour
                    } else {
                        colour
                    },
                    tooltip: None,
                })
                .collect();
            if let Some(node) = self.competition_node_mut(LOBBY, &list)
                && let ControlState::List(list) = &mut node.control
            {
                list.set_rows(rows);
                list.set_first_row(0);
                list.set_selected(None);
            }
            let button = self.competition_row(LOBBY, "btn_groupready_{n}", group);
            self.competition_toggle(LOBBY, &button, snapshot.is_some_and(|snapshot| snapshot.ready));
        }
    }

    /// WKC-002 (Q-2581): the lobby window while it has the focus. An Escape there is the lobby's whatever the
    /// lobby's styles, also when its `ignores_escape` kept it from the window.
    pub(in crate::front) fn arena_lobby_front(&self) -> Option<WindowId> {
        self.war_window(LOBBY)
            .filter(|&id| self.arena_lobby_active() && self.ui.windows.focused() == Some(id))
    }

    pub(super) fn arena_lobby_input(&mut self, frame: &UiFrame, escape: Option<WindowId>) {
        if self.competition_visible(COUNT) {
            self.arena_count_input(frame, escape);
            return;
        }
        self.arena_chat_input(frame);
        // WKC-002 (Q-2581): Escape never closes the lobby. It hides the nested `Inventory` when that is visible and
        // otherwise does nothing; the lobby is left by `btn_exit`.
        if self.competition_escaped(LOBBY, escape) {
            if self.competition_node(LOBBY, BAG).is_some_and(|node| !node.hidden) {
                self.competition_hidden(LOBBY, BAG, true);
            }
            return;
        }
        let arena = &self.war.competition.arena;
        if arena.pending.is_some() {
            return;
        }
        if self.competition_click(frame, LOBBY, "btn_exit") {
            self.leave_arena();
            return;
        }
        let manager = arena.lobby.as_ref().is_some_and(|lobby| lobby.manager_is_you);
        let button = [
            ("btn_stadium_up", LobbyAction::StadiumUp),
            ("btn_stadium_down", LobbyAction::StadiumDown),
            ("btn_game_up", LobbyAction::RuleUp),
            ("btn_game_down", LobbyAction::RuleDown),
            ("btn_money_up", LobbyAction::StakeUp),
            ("btn_money_down", LobbyAction::StakeDown),
            ("btn_start", LobbyAction::Start),
        ]
        .into_iter()
        .find(|(button, _)| self.competition_click(frame, LOBBY, button));
        if let Some((_, action)) = button {
            if manager {
                self.arena_action(action);
            } else {
                let text = self.competition_literal("wkc.arena.not_manager");
                self.war_line(
                    text.clone(),
                    self.competition_colour_value("wkc.arena.chat_colour"),
                    false,
                );
                self.add_lobby_line(text);
            }
            return;
        }
        if self.competition_click(frame, LOBBY, "btn_ready") {
            let ready = self.own_arena_group().is_some_and(|(_, _, ready)| ready);
            self.competition_toggle(LOBBY, "btn_ready", ready);
            self.arena_action(if ready {
                LobbyAction::NotReady
            } else {
                LobbyAction::Ready
            });
            return;
        }
        for group in 0..2 {
            let button = self.competition_row(LOBBY, "btn_groupready_{n}", group);
            if self.competition_click(frame, LOBBY, &button) {
                if self
                    .own_arena_group()
                    .is_some_and(|(own, chief, _)| usize::from(own.group) == group && chief)
                {
                    self.arena_action(LobbyAction::GroupReady);
                }
                self.render_lobby_groups();
                return;
            }
        }
        self.arena_bet_input(frame);
    }

    fn add_lobby_line(&mut self, text: String) {
        if let Some(lobby) = &mut self.war.competition.arena.lobby
            && !text.is_empty()
        {
            if lobby.chat.len() == 256 {
                lobby.chat.pop_front();
            }
            lobby.chat.push_back(text);
            if lobby.scrollback != 0 {
                lobby.scrollback += 1;
            }
            self.render_lobby_chat();
        }
    }

    fn arena_chat_input(&mut self, frame: &UiFrame) {
        if self
            .competition_control(LOBBY, "edit_chat")
            .is_some_and(|node| frame.events.contains(&UiEvent::Submit { node }))
            && let Some(text) = self
                .competition_edit(LOBBY, "edit_chat")
                .filter(|text| !text.trim().is_empty() && text.len() <= 256)
        {
            let text = text.to_owned();
            if !self.arena_prefixed_chat(&text) {
                self.war_send(ClientMessage::LobbyChat { from: None, text });
            }
            self.competition_editor(LOBBY, "edit_chat", 256, String::new(), true);
        }
        let slider = self.arena_chat_slider();
        let capacity = self.arena_chat_capacity();
        if let Some(value) = frame.events.iter().find_map(|event| match event {
            UiEvent::ValueChanged { node, value } if Some(*node) == slider => Some(*value),
            _ => None,
        }) && let Some(lobby) = &mut self.war.competition.arena.lobby
        {
            let max = lobby.chat.len().saturating_sub(capacity);
            lobby.scrollback = max.saturating_sub(value.max(0) as usize);
            self.render_lobby_chat();
        }
    }

    fn arena_chat_slider(&self) -> Option<NodeId> {
        let track = self.competition_control(LOBBY, "scroll_chat")?;
        let tree = &self.ui.windows.window(self.war_window(LOBBY)?)?.tree;
        tree.node(track)?.children().iter().copied().find(|&node| {
            tree.node(node)
                .is_some_and(|node| matches!(node.kind, NodeKind::Slider { .. }))
        })
    }

    fn arena_chat_capacity(&self) -> usize {
        self.competition_node(LOBBY, "text00").map_or(1, |node| {
            let height = node.rect[3] - node.rect[1];
            let line = match &node.kind {
                NodeKind::Text(style) => (style.font.size * self.ui.windows.scale().factor() as f32).max(1.0),
                _ => 1.0,
            };
            (height as f32 / line).floor().max(1.0) as usize
        })
    }

    fn render_lobby_chat(&mut self) {
        let Some(lobby) = &self.war.competition.arena.lobby else {
            return;
        };
        let capacity = self.arena_chat_capacity();
        let max = lobby.chat.len().saturating_sub(capacity);
        let scrollback = lobby.scrollback.min(max);
        let end = lobby.chat.len() - scrollback;
        let text = lobby
            .chat
            .range(end.saturating_sub(capacity)..end)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        self.competition_set_text(LOBBY, "text00", text);
        if let Some(node) = self.competition_node_mut(LOBBY, "text00")
            && let NodeKind::Text(style) = &mut node.kind
        {
            style.single_line = false;
        }
        if let (Some(window), Some(slider)) = (self.war_window(LOBBY), self.arena_chat_slider())
            && let Some(window) = self.ui.windows.window_mut(window)
            && let Some(node) = window.tree.node_mut(slider)
            && let ControlState::Slider(slider) = &mut node.control
        {
            slider.page = capacity.min(i32::MAX as usize) as i32;
            slider.set(0, max as i32, (max - scrollback) as i32);
        }
    }

    fn arena_bag(&self) -> Vec<(Pos, ItemInst)> {
        let Some(hud) = &self.hud else { return Vec::new() };
        let options = cs_profile::engine::items_ui::Options::from_profile(&self.content.profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let copy = &hud.item_core().copy;
        let Some(area) = copy
            .areas(&data)
            .into_iter()
            .find(|area| area.kind == AreaKind::Bag)
        else {
            return Vec::new();
        };
        (0..area.size.min(256))
            .filter_map(|index| {
                let item = copy.slots.get(&(area.id, index))?.clone();
                let path = self.competition_row(LOBBY, BAG_AREA, index.into());
                self.competition_control(LOBBY, &path)?;
                Some((Pos { area: area.id, index }, item))
            })
            .collect()
    }

    fn render_lobby_items(&mut self) {
        let bag = self.arena_bag();
        let slots = self
            .war
            .competition
            .arena
            .lobby
            .as_ref()
            .map(|lobby| lobby.slots.clone())
            .unwrap_or_default();
        for index in 0..256 {
            let path = self.competition_row(LOBBY, BAG_COUNT, index);
            if self.competition_control(LOBBY, &path).is_some() {
                let count = bag
                    .iter()
                    .find(|(at, _)| usize::from(at.index) == index)
                    .map(|(_, item)| item.count);
                self.lobby_count_label(&path, count);
            }
        }
        for slot in 0..4 {
            let path = self.competition_row(LOBBY, BET_COUNT, slot.into());
            let count = slots.iter().find(|bet| bet.slot == slot).map(|bet| bet.count);
            self.lobby_count_label(&path, count);
        }
    }

    fn lobby_count_label(&mut self, path: &str, count: Option<u32>) {
        let count = count.filter(|count| *count > 1);
        self.competition_set_text(
            LOBBY,
            path,
            count.map(|count| count.to_string()).unwrap_or_default(),
        );
        self.competition_hidden(LOBBY, path, count.is_none());
    }

    fn arena_bet_input(&mut self, frame: &UiFrame) {
        if ["btn_ok", "btn_cancel"]
            .into_iter()
            .any(|button| self.competition_click(frame, LOBBY, &format!("{BAG}/{button}")))
        {
            self.competition_hidden(LOBBY, BAG, true);
            return;
        }
        let slot = (0..4).find(|&slot| {
            self.competition_hit(
                frame,
                LOBBY,
                &self.competition_row(LOBBY, BET_AREA, usize::from(slot)),
            )
        });
        if frame.input.left.press {
            let bag_item = self.arena_bag().into_iter().find(|(at, _)| {
                self.competition_hit(
                    frame,
                    LOBBY,
                    &self.competition_row(LOBBY, BAG_AREA, at.index.into()),
                )
            });
            let own_slot = slot.filter(|slot| self.chief_slot(*slot));
            if let Some(lobby) = &mut self.war.competition.arena.lobby {
                lobby.drag = bag_item
                    .map(|(at, item)| Drag::Bag {
                        at,
                        serial: item.serial,
                    })
                    .or_else(|| {
                        let slot = own_slot?;
                        lobby
                            .slots
                            .iter()
                            .any(|bet| bet.slot == slot)
                            .then_some(Drag::Slot(slot))
                    });
            }
        }
        if frame.input.left.release {
            let drag = self
                .war
                .competition
                .arena
                .lobby
                .as_mut()
                .and_then(|lobby| lobby.drag.take());
            match drag {
                Some(Drag::Bag { at, serial }) => {
                    if let Some(slot) = slot.filter(|slot| self.chief_slot(*slot)) {
                        let bet = Bet { slot, at, serial };
                        if let Some(item) = self.available_bet(bet) {
                            if item.count == 1 {
                                self.place_bet(bet, item.item, 1);
                            } else if item.count > 1 {
                                self.open_arena_count(bet, item.count);
                            }
                        }
                    }
                }
                Some(Drag::Slot(from))
                    if slot != Some(from) && frame.input.cursor.is_some() && self.chief_slot(from) =>
                {
                    self.arena_send(
                        Request::Bet {
                            slot: from,
                            item: None,
                        },
                        ClientMessage::LobbyBet {
                            slot: from,
                            op: LobbyBetOp::Remove,
                            at: None,
                            serial: None,
                            count: 0,
                        },
                    );
                }
                _ if slot.is_some_and(|slot| self.chief_slot(slot)) => {
                    self.competition_hidden(LOBBY, BAG, false)
                }
                _ => {}
            }
        } else if !frame.input.left.held
            && let Some(lobby) = &mut self.war.competition.arena.lobby
        {
            lobby.drag = None;
        }
    }

    fn available_bet(&self, bet: Bet) -> Option<ItemInst> {
        if !self.chief_slot(bet.slot)
            || self
                .competition_control(LOBBY, &self.competition_row(LOBBY, BET_AREA, bet.slot.into()))
                .is_none()
        {
            return None;
        }
        self.arena_bag()
            .iter()
            .find(|(at, item)| *at == bet.at && item.serial == bet.serial)
            .map(|(_, item)| item.clone())
    }

    fn place_bet(&mut self, bet: Bet, item: u32, count: u32) {
        self.arena_send(
            Request::Bet {
                slot: bet.slot,
                item: Some((item, count)),
            },
            ClientMessage::LobbyBet {
                slot: bet.slot,
                op: LobbyBetOp::Place,
                at: Some(bet.at),
                serial: Some(bet.serial),
                count,
            },
        );
    }

    fn open_arena_count(&mut self, bet: Bet, count: u32) {
        if ["message", "edit_count", "btn_ok"]
            .iter()
            .any(|path| self.competition_control(COUNT, path).is_none())
        {
            return;
        }
        if self
            .competition_show(COUNT, &[WindowStyle::AlwaysOnTop, WindowStyle::ExclusiveMouse])
            .is_some()
        {
            self.competition_set_text(
                COUNT,
                "message",
                self.competition_literal("wkc.arena.count_prompt"),
            );
            self.competition_editor(COUNT, "edit_count", 10, count.to_string(), true);
            if let Some(lobby) = &mut self.war.competition.arena.lobby {
                lobby.count = Some(bet);
            }
        }
    }

    fn arena_count_input(&mut self, frame: &UiFrame, escape: Option<WindowId>) {
        let cancel =
            self.competition_escaped(COUNT, escape) || self.competition_click(frame, COUNT, "btn_cancel");
        let accept = self.competition_accept(frame, COUNT, "btn_ok");
        if !cancel && !accept {
            return;
        }
        let Some(bet) = self
            .war
            .competition
            .arena
            .lobby
            .as_ref()
            .and_then(|lobby| lobby.count)
        else {
            return;
        };
        if !cancel {
            let count = self
                .competition_edit(COUNT, "edit_count")
                .and_then(|text| text.parse::<u32>().ok());
            let Some((item, count)) = self
                .available_bet(bet)
                .zip(count)
                .filter(|(item, count)| *count > 0 && *count <= item.count)
            else {
                return;
            };
            self.place_bet(bet, item.item, count);
        }
        if let Some(lobby) = &mut self.war.competition.arena.lobby {
            lobby.count = None;
        }
        self.competition_hide(COUNT);
        self.competition_focus(LOBBY);
    }

    pub(in crate::front) fn draw_arena_lobby(&mut self, list: &mut UiDrawList) {
        let ids = [LOBBY, COUNT, MESSAGE, "ruler_box"].map(|name| self.war_window(name));
        let trees = ids.map(|id| {
            id.and_then(|id| self.ui.windows.window(id))
                .map(|window| &window.tree)
        });
        let (icons, labels) = self.arena_item_draw();
        self.ui
            .draw_with(&mut self.controls, list, |controls, tree, list| {
                if let Some(tree) = tree.filter(|tree| {
                    trees
                        .into_iter()
                        .flatten()
                        .any(|allowed| std::ptr::eq(*tree, allowed))
                }) {
                    if trees
                        .first()
                        .copied()
                        .flatten()
                        .is_some_and(|lobby| std::ptr::eq(tree, lobby))
                        && let Some(root) = tree.root()
                    {
                        let _ = controls.draw_control_tree(tree, root, &labels, list);
                        list.quads.extend(icons.quads.iter().cloned());
                        for &label in &labels {
                            let _ = controls.draw_control_tree(tree, label, &[], list);
                        }
                    } else {
                        let _ = controls.draw_layout(tree, list);
                    }
                }
            });
    }

    fn arena_item_draw(&self) -> (UiDrawList, Vec<NodeId>) {
        let Some(lobby) = &self.war.competition.arena.lobby else {
            return Default::default();
        };
        let (Some(hud), Some(window)) = (
            &self.hud,
            self.war_window(LOBBY).and_then(|id| self.ui.windows.window(id)),
        ) else {
            return Default::default();
        };
        let options = cs_profile::engine::items_ui::Options::from_profile(&self.content.profile);
        let data = data(
            &self.content,
            &self.options.language,
            &hud.items.player,
            &hud.items.rows,
            &options,
        );
        let mut list = UiDrawList::default();
        let mut labels = Vec::new();
        let mut draw = |index, area, count, item: &ItemInst| {
            let path = self.competition_row(LOBBY, area, index);
            if let Some(id) = self
                .competition_control(LOBBY, &path)
                .filter(|&id| window.tree.is_visible(id))
                && let Some(node) = window.tree.node(id)
            {
                data.draw_icon(&mut list, item, LOBBY, node.rect.map(|v| v as f32), false);
                let path = self.competition_row(LOBBY, count, index);
                if let Some(id) = self
                    .competition_control(LOBBY, &path)
                    .filter(|&id| window.tree.is_visible(id))
                {
                    labels.push(id);
                }
            }
        };
        for (at, item) in self.arena_bag() {
            draw(usize::from(at.index), BAG_AREA, BAG_COUNT, &item);
        }
        for slot in &lobby.slots {
            draw(
                usize::from(slot.slot),
                BET_AREA,
                BET_COUNT,
                &ItemInst {
                    item: slot.item,
                    count: slot.count,
                    serial: 0,
                    durability: 0,
                    state: 0,
                    expires: None,
                    props: Vec::new(),
                },
            );
        }
        (list, labels)
    }
}

fn grouped(amount: u64, separator: &str) -> String {
    let digits = amount.to_string();
    let mut text = String::new();
    for (index, digit) in digits.bytes().enumerate() {
        if index != 0 && (digits.len() - index).is_multiple_of(3) {
            text.push_str(separator);
        }
        text.push(char::from(digit));
    }
    text
}

fn action_key(action: LobbyAction) -> &'static str {
    match action {
        LobbyAction::Enter => "enter",
        LobbyAction::Leave => "leave",
        LobbyAction::Ready => "ready",
        LobbyAction::NotReady => "not_ready",
        LobbyAction::GroupReady => "group_ready",
        LobbyAction::StadiumUp => "stadium_up",
        LobbyAction::StadiumDown => "stadium_down",
        LobbyAction::RuleUp => "rule_up",
        LobbyAction::RuleDown => "rule_down",
        LobbyAction::StakeUp => "stake_up",
        LobbyAction::StakeDown => "stake_down",
        LobbyAction::Start => "start",
    }
}
