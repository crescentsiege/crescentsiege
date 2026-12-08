//! Connects the chat model to the active world session and the front runtime.

use cs_profile::engine::hud::{self, Action, ActionArgument, HudString};
use cs_ui::{UiFrame, controls::ControlState};
use cs_world::entities::Kind;

use crate::{
    front::FrontRuntime,
    hud::{
        Text,
        chat::{Intent, Preferences, command::Invocation},
    },
    session::messages::ClientMessage,
};

const VIEWS: [&str; 2] = ["interface.chat_view", "interface.info_view"];
const ENABLED: [&str; 2] = ["interface.chat_enabled", "interface.info_enabled"];
const BLOCK: &str = "social.block_whispers";
const GEOMETRY: &str = "state.windows";

impl FrontRuntime {
    /// Supplies the account's block list once social data is available.
    pub fn set_chat_blocked_names(&mut self, names: &[String]) {
        if let Some(hud) = &mut self.hud {
            hud.chat.set_blocked_names(names);
        }
    }

    pub(super) fn load_chat(&mut self) {
        if let Some(hud) = &mut self.hud {
            hud.chat.load_filter(self.content.tables.get(hud::CHAT_FILTER));
        }
    }

    pub(super) fn chat_before_input(&mut self) {
        let setting = |key| self.current_setting(key).and_then(toml::Value::as_bool);
        let prefs = Preferences {
            views: VIEWS.map(|key| {
                self.current_setting(key)
                    .and_then(toml::Value::as_integer)
                    .and_then(|view| usize::try_from(view).ok())
                    .unwrap_or_default()
            }),
            enabled: ENABLED.map(|key| setting(key).unwrap_or(true)),
        };
        let block = setting(BLOCK).unwrap_or(false);
        let geometry = self
            .current_setting(GEOMETRY)
            .and_then(toml::Value::as_table)
            .cloned();
        let clan_alt = self.clan_feature("alt_page");
        let Some(hud) = &mut self.hud else { return };
        let text = text!(self);
        hud.chat.set_time(self.time.now);
        hud.chat.set_clan_alt(clan_alt);
        hud.chat
            .preferences(&mut self.ui.windows, &hud.windows, text, prefs);
        hud.chat
            .restore(&mut self.ui.windows, &hud.windows, text, geometry.as_ref());
        let block = hud.chat.sync_block(block);
        hud.chat.before_input(&mut self.ui.windows, &hud.windows, text);
        self.ui.chat_entry_focused = hud.chat.focused(&self.ui.windows, &hud.windows, text);
        hud.chat.render(
            &mut self.ui.windows,
            &hud.windows,
            text,
            None,
            self.controls.text_metrics(),
        );
        if let Some(message) = block {
            self.chat_send(message);
        }
    }

    pub(super) fn chat_after_input(&mut self, frame: &mut UiFrame) {
        let player = self.hud_player();
        let target = self.chat_target().map(str::to_owned);
        let can_change_block = self.settings.store.can_change(BLOCK);
        let mut geometry = self
            .settings
            .store
            .effective(GEOMETRY)
            .and_then(|entry| entry.value.as_table())
            .cloned()
            .unwrap_or_default();
        let Some(hud) = &mut self.hud else { return };
        let text = text!(self);
        let command = hud.command_list_input(&mut self.ui.windows, text, frame, player, target.is_some());
        let views = hud.chat.view_indices();
        let intents = hud.chat.input(
            &mut self.ui.windows,
            &hud.windows,
            text,
            frame,
            &self.input.frame.actions,
            player,
            target.as_deref(),
            can_change_block,
        );
        let changed = hud.chat.view_indices();
        let save_geometry = hud.chat.save(
            &self.ui.windows,
            &hud.windows,
            frame.input.left.held,
            &mut geometry,
        );
        hud.chat.render(
            &mut self.ui.windows,
            &hud.windows,
            text,
            Some(frame),
            self.controls.text_metrics(),
        );
        for ((key, previous), current) in VIEWS.into_iter().zip(views).zip(changed) {
            if current != previous {
                self.save_hud_setting(key, toml::Value::Integer(current as i64));
            }
        }
        if save_geometry {
            self.save_hud_setting(GEOMETRY, toml::Value::Table(geometry));
        }
        for intent in intents {
            match intent {
                Intent::Send(message) => {
                    if let ClientMessage::WhisperBlock { blocked } = message {
                        self.save_hud_setting(BLOCK, toml::Value::Boolean(blocked));
                    }
                    self.chat_send(message);
                }
                Intent::Command(command) => self.chat_action(command),
                Intent::WhisperPartner(partner) => self.choose_social_whisper(&partner),
            }
        }
        if let Some(command) = command {
            self.chat_action(command);
        }
    }

    pub(in crate::front) fn arena_prefixed_chat(&mut self, value: &str) -> bool {
        let command = value.starts_with(hud::chat_command_prefix(&self.content.profile));
        let player = self.hud_player();
        let Some(hud) = &mut self.hud else { return false };
        if !command && !hud.chat.has_channel_prefix(value) {
            return false;
        }
        match hud.chat.submit(text!(self), value.into(), player) {
            Some(Intent::Send(message)) => {
                self.chat_send(message);
            }
            Some(Intent::Command(command)) => self.chat_action(command),
            Some(Intent::WhisperPartner(partner)) => self.choose_social_whisper(&partner),
            None => {}
        }
        true
    }

    fn chat_target_entity(&self) -> Option<&cs_world::entities::Entity> {
        let entities = self.world_entities.as_ref()?;
        let target = entities.store.get(entities.selected?)?;
        (!target.hidden_enemy()).then_some(target)
    }

    fn chat_target(&self) -> Option<&str> {
        self.chat_target_entity()
            .filter(|entity| entity.kind == Kind::Player)
            .map(|entity| entity.name.as_str())
    }

    pub(in crate::front) fn chat_send(&mut self, message: ClientMessage) -> bool {
        let (sent, block) = match &message {
            ClientMessage::ChatSend { to, .. } => (to.clone(), None),
            ClientMessage::WhisperBlock { blocked } => (None, Some(*blocked)),
            _ => (None, None),
        };
        match self.send_world(message) {
            Ok(()) => {
                if let Some(hud) = &mut self.hud {
                    if let Some(to) = sent {
                        hud.chat.sent_whisper(to);
                    }
                    if let Some(block) = block {
                        hud.chat.block_sent(block);
                    }
                }
                true
            }
            Err(error) => {
                tracing::warn!(%error, "chat send failed");
                false
            }
        }
    }

    pub(in crate::front) fn chat_action(&mut self, invocation: Invocation) {
        if self.merchant_refuses_action(invocation.action, invocation.argument.as_ref()) {
            return;
        }
        let player = self.hud_player();
        let text = text!(self);
        let target = self.chat_target().map(str::to_owned);
        let argument = match &invocation.argument {
            Some(ActionArgument::Text(value)) => value,
            _ => "",
        };
        if self.helper_town_only() && !(invocation.action == Action::Server && argument == "town") {
            return;
        }
        match invocation.action {
            Action::Companion => self.familiar_chat_command(argument),
            Action::Duel | Action::ArenaLeave | Action::Report | Action::ReportList | Action::Question => {
                let name = invocation.rest.trim();
                self.war_command(invocation.action, (!name.is_empty()).then_some(name));
            }
            Action::WhisperTarget => {
                if let Some(target) = target {
                    self.choose_social_whisper(&target);
                } else {
                    self.hud_line(text.format(HudString::NoTarget.id(), &[]), 0xffff0000);
                }
            }
            Action::WhisperName => {
                if let Some(name) = invocation.words.first() {
                    self.choose_social_whisper(name);
                }
            }
            Action::FreeCamera if player.gm => {
                if let Some(controls) = &mut self.world_controls {
                    controls.camera.set_free(!controls.camera.is_free(), true);
                    self.input.world.free_camera = controls.camera.is_free();
                }
            }
            Action::FreeFactor if player.gm => {
                if let Some(controls) = self
                    .world_controls
                    .as_mut()
                    .filter(|controls| controls.camera.is_free())
                    && let Some(value) = invocation
                        .words
                        .first()
                        .and_then(|value| value.parse::<f32>().ok())
                        .filter(|n| n.is_finite())
                {
                    let mut factors = controls.camera.factors();
                    match argument {
                        "move" => factors.movement = value,
                        "turn" => factors.turn = value,
                        "zoom" => factors.zoom = value,
                        _ => return,
                    }
                    controls.camera.set_factors(factors, true);
                }
            }
            Action::GmTemplate => {
                let target = self
                    .chat_target_entity()
                    .map(|entity| self.content.entity_name(text.language, entity));
                if let Some(line) = self.hud.as_ref().and_then(|hud| {
                    hud.chat
                        .expand_command(argument, &invocation, player.zone, target.as_deref())
                }) {
                    self.hud_action(Action::Gm, Some(ActionArgument::Text(line)));
                }
            }
            Action::Ruler => self.ruler_command(argument, &invocation.rest),
            Action::Social if argument == "clan_chat" => {
                if let Some(hud) = &mut self.hud
                    && let Some(Intent::Send(message)) =
                        hud.chat
                            .send_clan(&mut self.ui.windows, &hud.windows, text, &invocation.rest, player)
                {
                    self.chat_send(message);
                }
            }
            Action::Social if self.clan_command(argument, &invocation.rest) => {}
            Action::Server if self.party_server_action(argument, &invocation.words) => {}
            _ => self.hud_action(invocation.action, invocation.argument),
        }
    }
}

pub(in crate::front) fn escape_chat(windows: &mut cs_ui::windows::WindowManager) -> bool {
    let Some(window) = windows
        .keyboard_target()
        .and_then(|id| windows.window_mut(id))
        .filter(|window| window.name() == "chat")
    else {
        return false;
    };
    let Some(node) = window
        .tree
        .focused_entry()
        .and_then(|id| window.tree.node_mut(id))
    else {
        return false;
    };
    if let ControlState::Entry(entry) = &mut node.control {
        node.text = Some(String::new());
        let newline = entry.newline.take();
        let placeholder = entry.placeholder.take();
        *entry = Default::default();
        entry.newline = newline;
        entry.placeholder = placeholder;
    }
    window.tree.focus_entry(None);
    true
}
