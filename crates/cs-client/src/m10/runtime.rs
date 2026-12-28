//! World-session integration for NPC services and quests.

#[path = "runtime/dialogue.rs"]
mod dialogue;
#[cfg(test)]
#[path = "helper/tests.rs"]
mod helper_tests;
#[path = "scenes/event_strip.rs"]
mod notices;
#[path = "runtime/npc_names.rs"]
mod npc_names;
#[path = "npc/party/runtime.rs"]
mod party;
#[path = "npc/party_board/runtime.rs"]
mod party_board;
#[path = "runtime/quests.rs"]
mod quests;
pub(in crate::front) use quests::{heading_min_pitch, tree_heading_buttons};
#[path = "helper/recommendations.rs"]
mod recommendations;
#[path = "runtime/services.rs"]
mod services;
#[path = "scenes/story.rs"]
mod story;
#[path = "runtime/strings.rs"]
pub(super) mod strings;
#[path = "helper/task_bar.rs"]
mod task_bar;
#[path = "scenes/tips.rs"]
mod tips;
#[path = "helper/world_map/input.rs"]
mod world_map;

use std::collections::HashMap;

use cs_formats::{layout::NodeKind, strings::format::Value};
use cs_ui::{NodeId, UiEvent, UiFrame, controls::ControlState, message_box::BoxAnswer, windows::WindowId};

use crate::{
    hud::{Line, Text},
    session::{m10::ClientMessage, messages::ServerMessage},
};

use super::{FrontRuntime, Screen};

#[derive(Debug, Clone, Copy)]
struct RealmClock {
    utc: u64,
    offset_minutes: i16,
    received: f64,
}

impl RealmClock {
    fn utc_at(self, now: f64) -> u64 {
        self.utc.saturating_add((now - self.received).max(0.0) as u64)
    }

    fn weekday_hour(self, now: f64) -> (u64, u64) {
        let local = i128::from(self.utc_at(now)) + i128::from(self.offset_minutes) * 60;
        let weekday = (local.div_euclid(86_400) + 4).rem_euclid(7);
        let hour = local.rem_euclid(86_400) / 3_600;
        (weekday as u64, hour as u64)
    }
}

#[derive(Debug, Default)]
pub(super) struct State {
    dialogue: dialogue::State,
    town_seq: u16,
    subbar: task_bar::SubBar,
    map: world_map::State,
    chat_room: bool,
    helper_ready: bool,
    journal_action: Option<&'static str>,
    deferred: Vec<ServerMessage>,
    quests: quests::State,
    party: party::State,
    board: party_board::State,
    services: services::State,
    notices: notices::State,
    tips: tips::State,
    scene: Option<story::Scene>,
    obscured_windows: HashMap<WindowId, NodeId>,
    story_focus: Option<WindowId>,
    unknown_scenes: u64,
    clock: Option<RealmClock>,
    hp: u32,
    hp_max: u32,
    hp_low: bool,
    popup_sounds: Vec<u32>,
    helper_zone: Option<u16>,
    zone_event: Option<u16>,
    top_clans: std::collections::BTreeMap<u8, String>,
    motions: crate::m10::Motions,
    world_clock: crate::m10::WorldClock,
    npc_names: npc_names::State,
}

impl State {
    pub(super) fn obscured_windows(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.obscured_windows.keys().copied()
    }

    pub(super) fn markers(&self) -> &std::collections::BTreeMap<u32, (u64, &'static str)> {
        self.quests.markers()
    }

    pub(super) fn owns_escape(&self, id: WindowId) -> bool {
        self.dialogue.window() == Some(id) || self.services.owns(id) || self.quests.owns(id)
    }

    pub(super) fn story_escape(&self, windows: &cs_ui::windows::WindowManager, id: WindowId) -> bool {
        self.dialogue.overlay_running() && windows.named_window("story_bottom") == Some(id)
    }

    pub(super) fn movement_held(&self, now: f64) -> bool {
        self.services.movement_held(now)
    }
}

impl FrontRuntime {
    pub(in crate::front) fn nqp_overlay(&self) -> crate::m10::overlay::Overlay {
        let root = |id| self.ui.windows.window(id)?.tree.root();
        let mut opacity = [None; 5];
        opacity[0] = self
            .nqp_popup_opacity()
            .and_then(|(id, value)| Some((root(id)?, value)));
        opacity[1] = self
            .nqp_completion_opacity()
            .and_then(|(id, value)| Some((root(id)?, value)));
        let story_opacity = if let Some(alpha) = self.scene_opacity() {
            ["story_top", "story_middle", "story_bottom"]
                .map(|name| self.nqp_window(name).map(|id| (id, alpha)))
        } else {
            self.nqp_story_opacity()
        };
        for (slot, entry) in opacity.iter_mut().skip(2).zip(story_opacity) {
            *slot = entry.and_then(|(id, value)| Some((root(id)?, value)));
        }
        crate::m10::overlay::Overlay {
            opacity,
            arrow: self.nqp_map_arrow(),
            fill: self.scene_fill(),
        }
    }

    /// The game time and date the server last set, run on to now (ENV-001, ENV-003), with the
    /// weather it sent for the current zone; `None` before this world session's first `TimeOfDay`.
    pub fn world_clock(&self) -> Option<crate::m10::ServerClock> {
        self.nqp.world_clock.at(self.time.now)
    }

    pub(super) fn leave_nqp_scenes(&mut self) {
        self.end_scene();
        self.nqp.tips.clear();
        self.drop_nqp_notice_windows();
    }

    pub(super) fn hud_tracker_has_quests(&self) -> bool {
        self.nqp.quests.tracker_has_quests()
    }

    pub(crate) fn party_overlay(&self) -> Vec<(NodeId, cs_ui::draw::UiQuad)> {
        let mut quads = Vec::new();
        self.party_roster_overlay(&mut quads);
        self.party_board_overlay(&mut quads);
        quads
    }

    pub(super) fn enter_nqp(&mut self) {
        if let Some(zone) = self.nqp.zone_event.take() {
            self.raise_nqp_zone_event(zone);
        }
        for message in std::mem::take(&mut self.nqp.deferred) {
            self.observe_nqp(&message);
        }
        self.sync_party_target(true);
    }

    pub(super) fn observe_nqp(&mut self, message: &ServerMessage) {
        if self.screen == Screen::Loading
            && matches!(
                message,
                ServerMessage::NpcDialog { .. }
                    | ServerMessage::NpcPrompt { .. }
                    | ServerMessage::NpcDialogClose { .. }
                    | ServerMessage::NpcQuestList { .. }
                    | ServerMessage::WarpList { .. }
                    | ServerMessage::QuestMapOpen { .. }
                    | ServerMessage::QuestReward { .. }
                    | ServerMessage::StoryScene { .. }
                    | ServerMessage::PartyInfo { .. }
                    | ServerMessage::PartyMember { .. }
                    | ServerMessage::PartyInvited { .. }
                    | ServerMessage::PartyRefused { .. }
                    | ServerMessage::PartyLeader { .. }
                    | ServerMessage::PartyRemoved { .. }
                    | ServerMessage::PartyDisbanded { .. }
                    | ServerMessage::PartyVitals { .. }
                    | ServerMessage::PartyMemberInfo { .. }
                    | ServerMessage::PartyStatus { .. }
                    | ServerMessage::PartyResult { .. }
                    | ServerMessage::BoardList { .. }
                    | ServerMessage::BoardResult { .. }
                    | ServerMessage::BoardJoinAsked { .. }
                    | ServerMessage::BoardJoinDeclined { .. }
            )
        {
            self.nqp.deferred.push(message.clone());
            return;
        }
        match message {
            ServerMessage::EnterWorld { zone, character, .. } => {
                // Q-2234 (REF-020A): the capture replay sets its held quests before the character enters; entering
                // keeps them.
                let replay_held = std::mem::take(&mut self.nqp.quests.replay_held);
                self.nqp = State {
                    unknown_scenes: self.nqp.unknown_scenes,
                    helper_zone: Some(*zone),
                    hp: character.hp,
                    hp_max: character.hp_max,
                    chat_room: character
                        .social
                        .as_ref()
                        .is_some_and(|social| social.room.is_some()),
                    subbar: task_bar::SubBar::new(&self.content.profile),
                    motions: crate::m10::Motions::new(self.content.tables.get("object_motions")),
                    ..State::default()
                };
                self.nqp.quests.replay_held = replay_held;
                self.enter_tips(character.level);
            }
            ServerMessage::ZoneChange { zone, .. } => {
                if self.nqp.services.warp_pending()
                    && let Some(hud) = &mut self.hud
                {
                    hud.mark_warp_arrival();
                }
                self.end_scene();
                self.nqp.tips.clear();
                self.nqp.deferred.clear();
                self.close_all_nqp_dialogue();
                self.close_all_nqp_services();
                self.close_all_nqp_quests();
                self.party_for_zone();
                self.close_board_for_zone();
                self.close_nqp_notices_for_zone();
                if self.nqp.helper_zone.replace(*zone) != Some(*zone) {
                    self.nqp.zone_event = Some(*zone);
                }
                self.nqp.world_clock.zone_changed();
            }
            _ => {
                if let ServerMessage::ServerClock { utc, offset_minutes } = message {
                    self.nqp.clock = Some(RealmClock {
                        utc: *utc,
                        offset_minutes: *offset_minutes,
                        received: self.time.now,
                    });
                }
                if let ServerMessage::TimeOfDay {
                    time,
                    year,
                    month,
                    day,
                    weather,
                    intensity,
                } = message
                {
                    let date = cs_world::environment::Date {
                        year: u64::from(*year),
                        month: u16::from(*month),
                        day: u16::from(*day),
                    };
                    self.nqp.world_clock.receive(
                        cs_world::environment::ClockSettings::from_profile(&self.content.profile),
                        self.time.now,
                        (*time, date),
                        (*weather, *intensity),
                    );
                }
                if self
                    .world_controls
                    .as_ref()
                    .is_some_and(|world| world.mover.locks.dead)
                {
                    self.end_scene();
                }
                if let ServerMessage::QuestUpdate { record, deleted, .. } = message {
                    self.check_tips(Some((record, *deleted)));
                }
                self.observe_nqp_quests(message);
                if matches!(
                    message,
                    ServerMessage::QuestList { .. } | ServerMessage::QuestUpdate { .. }
                ) {
                    self.nqp.helper_ready |= self.nqp_helper_allowed();
                }
                self.helper_observe(message);
                self.observe_nqp_dialogue(message);
                self.observe_nqp_services(message);
                self.observe_party(message);
                self.observe_board(message);
                self.observe_nqp_notice_strip(message);
                if matches!(
                    message,
                    ServerMessage::QuestList { .. }
                        | ServerMessage::QuestUpdate { .. }
                        | ServerMessage::EntitySpawn { .. }
                        | ServerMessage::EntityDespawn { .. }
                        | ServerMessage::LevelChange { .. }
                        | ServerMessage::ServerClock { .. }
                ) {
                    self.refresh_nqp_markers();
                }
                match message {
                    ServerMessage::RankingPage {
                        ranking,
                        page: 0,
                        entries,
                        ..
                    } if self
                        .content
                        .profile
                        .get("rankings.top_clans")
                        .and_then(|row| crate::m10::field(row, "ranking"))
                        == Some(&cs_profile::ProfileValue::Int(i64::from(*ranking))) =>
                    {
                        self.nqp.top_clans = entries
                            .iter()
                            .filter(|row| row.place == 1)
                            .map(|row| {
                                (
                                    row.nation,
                                    row.clan.as_ref().map_or(&row.name, |clan| &clan.name).clone(),
                                )
                            })
                            .collect();
                    }
                    ServerMessage::StoryScene { scene } => self.observe_nqp_scene(*scene),
                    ServerMessage::LevelChange { own: Some(_), .. } => {
                        self.enqueue_helper_event("level_up", None)
                    }
                    ServerMessage::Respawn { hp, .. } => {
                        self.observe_helper_hp(*hp, self.nqp.hp_max);
                        self.enqueue_helper_event("respawn", None);
                    }
                    // NQP-053 (engine#75): a performed service's outcome picks the pool by its
                    // animation; a refusal, a preview or an outcome without animation says nothing.
                    ServerMessage::ServiceResult {
                        service,
                        action: crate::session::messages::ServiceAction::Perform,
                        code: crate::session::messages::ItemCode::Ok,
                        outcome,
                        ..
                    } if self.nqp_item_service_tip(*service) => {
                        if let Some(key) =
                            crate::items::service::helper_key(&self.content.tables, *service, *outcome)
                        {
                            self.enqueue_helper_event("item_service", Some(key));
                        }
                    }
                    ServerMessage::SelfStats { hp, hp_max, .. } => {
                        self.observe_helper_hp(*hp, *hp_max);
                    }
                    _ => {}
                }
            }
        }
    }

    fn nqp_item_service_tip(&self, service: u16) -> bool {
        let Some(services) = self.content.profile.list("nqp.helper.item_services") else {
            return true;
        };
        let key = self
            .content
            .tables
            .get("item_services")
            .and_then(|table| table.get(u32::from(service)))
            .and_then(|row| match row.get("key") {
                Some(cs_formats::table::Value::Str(key)) => Some(key),
                _ => None,
            });
        services
            .iter()
            .any(|value| crate::m10::profile_str(value).is_some_and(|name| Some(name) == key))
    }

    fn observe_helper_hp(&mut self, hp: u32, hp_max: u32) {
        let lost = hp < std::mem::replace(&mut self.nqp.hp, hp);
        self.nqp.hp_max = hp_max;
        let percent = self.content.profile.int("hud.helper.hp_low").unwrap_or(30) as u64;
        let current = u64::from(hp) * 100;
        let threshold = u64::from(hp_max) * percent;
        if current > threshold {
            self.nqp.hp_low = false;
        } else if lost && current < threshold && !self.nqp.hp_low {
            self.nqp.hp_low = true;
            self.enqueue_helper_event("hp_low", None);
        }
    }

    /// Trade blocks these windows; a message box keeps only the keys and the wheel from them, and the buttons while
    /// it holds the mouse, which the front hides (UIS-050, UIS-052, Q-1842).
    pub(super) fn nqp_input(&mut self, frame: &mut UiFrame, escape: Option<WindowId>, trade_active: bool) {
        if self.screen != Screen::World || self.pending_screen.is_some() {
            return;
        }
        self.advance_scene();
        if self.scene_open()
            && frame.input.keyboard.iter().any(|event| {
                use cs_ui::input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey};
                matches!(event, KeyboardEvent::Key(key) if key.logical == LogicalKey::Named(NamedKey::Escape)
                && key.state == ButtonState::Pressed && !key.repeat && !key.synthetic)
            })
        {
            self.skip_scene();
        }
        self.advance_nqp_dialogue();
        self.advance_tips();

        frame.events.extend(
            self.nqp
                .popup_sounds
                .drain(..)
                .filter_map(|sound| ui_sound_event(self.content.tables.get("sound")?, sound, true)),
        );
        self.advance_nqp_quests();
        self.advance_nqp_notices();
        self.advance_party();
        self.advance_board();
        self.close_reset_bills_without_menu();
        let accepts_input = self.ui_enabled && !trade_active;
        self.advance_war_map(accepts_input.then_some(&*frame));
        if !accepts_input {
            return;
        }
        for (window, text, bar) in [
            ("npc_dialogue", "txt_talk", "scroll_bar"),
            ("npc_dialogue_menu", "txt_talk", "scroll"),
            ("quest_viewer", "txt_note", "scroll"),
            ("quest_map", "txt_talk", "scroll_bar"),
        ] {
            self.nqp_scroll(window, text, bar, frame);
        }
        self.helper_subbar(frame, escape);
        self.helper_map_input(frame, escape);
        self.nqp_dialogue_input(frame, escape);
        self.nqp_service_input(frame, escape);
        self.nqp_quest_input(frame, escape);
        self.nqp_notice_input(frame);
        self.party_player_menu_input(frame);
        self.party_input(frame, escape);
        self.board_input(frame, escape);
    }

    fn raise_nqp_zone_event(&mut self, zone: u16) {
        use crate::m10::{field, profile_str};
        use cs_profile::ProfileValue;
        let nation = self
            .player
            .as_ref()
            .map_or(0, |player| player.character.summary.nation);
        let selected = self.content.profile.list("hlp.events.zones").unwrap_or_default().iter().find_map(|row| {
            let listed = |key, value| matches!(field(row, key), Some(ProfileValue::List(items)) if items.contains(&ProfileValue::Int(value)));
            let matches_nation = field(row, "nations").is_none_or(|value| matches!(value, ProfileValue::List(items) if items.is_empty()))
                || listed("nations", i64::from(nation));
            if !listed("zones", i64::from(zone)) || !matches_nation { return None }
            let event = field(row, "event").and_then(profile_str)?.to_owned();
            let clear = matches!(field(row, "clear"), Some(ProfileValue::Bool(true)));
            Some((event, clear))
        });
        if let Some((event, clear)) = selected {
            if clear {
                self.clear_nqp_helper_queue();
            }
            self.enqueue_helper_event(&event, None);
        } else {
            self.enqueue_helper_event("zone_enter", Some(i32::from(zone)));
        }
    }

    pub(super) fn nqp_send(&mut self, message: ClientMessage) -> bool {
        if !self.world_connected || !matches!(self.screen, Screen::Loading | Screen::World) {
            return false;
        }
        match self.queue_message(crate::front::session::OutboxMessage::M10(message)) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, "NPC or quest request failed");
                false
            }
        }
    }

    fn nqp_window(&self, name: &str) -> Option<WindowId> {
        self.ui.windows.named_window(name)
    }

    pub(super) fn nqp_nation(&self) -> u32 {
        self.player.as_ref().map_or_else(
            || self.default_nation(),
            |player| u32::from(player.character.summary.nation),
        )
    }

    fn nqp_control(&self, name: &str, role: &str) -> Option<NodeId> {
        self.hud
            .as_ref()
            .and_then(|hud| hud.m10_control(name, role))
            .or_else(|| {
                let window = self.ui.windows.window(self.nqp_window(name)?)?;
                crate::m10::resolve_control_for_nation(
                    &self.content.profile,
                    &window.tree,
                    name,
                    role,
                    self.nqp_nation(),
                )
            })
    }

    fn nqp_text(&self, id: &str, args: &[(&str, Value<'_>)]) -> String {
        if self.content.strings.get(&self.options.language, id).is_none()
            && let Some(english) = strings::english(id)
        {
            return cs_formats::strings::format::Formatter::new("en").format(english, |name| {
                args.iter()
                    .find_map(|(key, value)| (*key == name).then_some(*value))
            });
        }
        self.content.format(&self.options.language, id, args)
    }

    fn helper_optional_text(&self, id: &str) -> Option<String> {
        Text {
            profile: &self.content.profile,
            catalog: &self.content.strings,
            language: &self.options.language,
        }
        .optional_format(id, &[])
    }

    pub(crate) fn familiar_speech_text(&self, id: &str, owner: &str) -> String {
        let mut args = self.nqp_args(&[]);
        if let Some((_, name)) = args.iter_mut().find(|(key, _)| *key == "self") {
            *name = Value::Text(owner);
        }
        self.nqp_text(id, &args)
    }

    fn nqp_personal(&self, id: &str, args: &[String]) -> String {
        self.nqp_text(id, &self.nqp_args(args))
    }

    fn nqp_spans(&self, id: &str, args: &[String]) -> Vec<cs_formats::strings::markup::Span> {
        let resolved = self.content.strings.resolve(&self.options.language, id);
        let bound = self.nqp_args(args);
        cs_formats::strings::format::Formatter::new(resolved.language)
            .with_unknown_tags(cs_profile::engine::ui::unknown_markup(&self.content.profile))
            .format_markup(&resolved.text, |name| {
                bound
                    .iter()
                    .find_map(|(key, value)| (*key == name).then_some(*value))
            })
    }

    fn nqp_args<'a>(&'a self, args: &'a [String]) -> Vec<(&'static str, Value<'a>)> {
        const POSITIONAL: [&str; 8] = ["arg0", "arg1", "arg2", "arg3", "arg4", "arg5", "arg6", "arg7"];
        let name = self
            .player
            .as_ref()
            .map_or("", |player| player.character.summary.name.as_str());
        let clan = self
            .player
            .as_ref()
            .and_then(|player| self.nqp.top_clans.get(&player.character.summary.nation))
            .map_or("", String::as_str);
        let mut bound = vec![("self", Value::Text(name)), ("top_clan", Value::Text(clan))];
        bound.extend(
            POSITIONAL.into_iter().zip(
                args.iter()
                    .map(|arg| Value::Text(self.content.strings.argument(&self.options.language, arg))),
            ),
        );
        bound
    }

    pub(crate) fn nqp_object_motions(&self) -> &crate::m10::Motions {
        &self.nqp.motions
    }

    pub(crate) fn nqp_object_motion_line(&mut self, id: &str, colour: u32) {
        self.nqp_info(self.nqp_text(id, &[]), colour);
    }

    fn nqp_colour(&self, key: &str) -> u32 {
        self.content.profile.int(key).unwrap_or(i64::from(u32::MAX)) as u32
    }

    fn nqp_info(&mut self, text: String, colour: u32) {
        if let Some(hud) = &mut self.hud {
            hud.information(
                &mut self.ui.windows,
                Text {
                    profile: &self.content.profile,
                    catalog: &self.content.strings,
                    language: &self.options.language,
                },
                Line { text, colour },
            );
        }
    }

    fn nqp_set_text(&mut self, name: &str, role: &str, text: String) {
        let Some(id) = self.nqp_control(name, role) else {
            return;
        };
        let Some(window) = self
            .nqp_window(name)
            .and_then(|id| self.ui.windows.window_mut(id))
        else {
            return;
        };
        if let Some(node) = window.tree.node_mut(id) {
            node.text = Some(text.clone());
            if let ControlState::Text(state) = &mut node.control {
                state.spans = None;
                state.first_line = 0;
            }
        }
        set_button_labels(&mut window.tree, id, &text);
    }

    fn nqp_markup(&mut self, name: &str, role: &str, spans: Option<Vec<cs_formats::strings::markup::Span>>) {
        let Some(id) = self.nqp_control(name, role) else {
            return;
        };
        let gap = self.content.profile.int("nqp.dialogue.line_gap").unwrap_or(5) as i32;
        // NQP-023 (Q-2070): the window's wrap margin, and its text colour in place of the control's when set.
        let setting = |key| match self.nqp_window_setting(name, key) {
            Some(cs_profile::ProfileValue::Int(value)) => Some(*value),
            _ => None,
        };
        let margin = setting("wrap_margin").map_or(0, |margin| margin.clamp(0, 255) as u16);
        let colour = setting("text_colour").and_then(|argb| u32::try_from(argb).ok());
        let Some(window) = self
            .nqp_window(name)
            .and_then(|id| self.ui.windows.window_mut(id))
        else {
            return;
        };
        if let Some(node) = window.tree.node_mut(id)
            && let (NodeKind::Text(spec), ControlState::Text(state)) = (&mut node.kind, &mut node.control)
        {
            state.markup = true;
            state.trim_line_start = true;
            state.cell_pitch = true;
            state.spans = spans;
            state.wrap_margin = margin;
            spec.line_spacing = gap;
            spec.single_line = false;
            if let Some(colour) = colour {
                spec.colour = colour;
            }
        }
    }

    /// `nqp.windows.<name>.<key>`, when set.
    fn nqp_window_setting(&self, name: &str, key: &str) -> Option<&cs_profile::ProfileValue> {
        let windows = self.content.profile.get("nqp.windows")?;
        crate::m10::field(crate::m10::field(windows, name)?, key)
            .filter(|value| !matches!(value, cs_profile::ProfileValue::Unset))
    }

    fn nqp_scroll(&mut self, name: &str, role: &str, scroll: &str, frame: &UiFrame) {
        if let (Some(id), Some(text), Some(scroll)) = (
            self.nqp_window(name),
            self.nqp_control(name, role),
            self.nqp_control(name, scroll),
        ) {
            let wheel = if name == "event_content" {
                frame.input.wheel[1]
            } else {
                frame.camera_wheel[1]
            };
            self.nqp_scroll_controls(id, text, scroll, frame, wheel);
        }
    }

    pub(in crate::front) fn nqp_scroll_controls(
        &mut self,
        id: WindowId,
        node: NodeId,
        scroll: NodeId,
        frame: &UiFrame,
        wheel: f32,
    ) {
        use cs_ui::input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey};
        let focused = self.ui.windows.focused() == Some(id);
        let Some(window) = self
            .ui
            .windows
            .window_mut(id)
            .filter(|window| window.accepts_input())
        else {
            return;
        };
        let wheel = if frame
            .input
            .cursor
            .is_some_and(|cursor| cs_ui::placement::contains(window.rect(), cursor))
            && wheel.is_finite()
        {
            wheel.signum() as isize * isize::from(wheel != 0.0)
        } else {
            0
        };
        let tree = &mut window.tree;
        let slider = tree.node(scroll).and_then(|node| {
            if matches!(node.control, ControlState::Slider(_)) {
                Some(scroll)
            } else {
                node.children().iter().copied().find(|&child| {
                    tree.node(child)
                        .is_some_and(|node| node.role == 0 && matches!(node.control, ControlState::Slider(_)))
                })
            }
        });
        let scale = tree.scale();
        let Some(control) = tree.node_mut(node) else {
            return;
        };
        let (NodeKind::Text(spec), ControlState::Text(state)) = (&control.kind, &mut control.control) else {
            return;
        };
        let (lines, shown) = cs_ui::controls::text::scroll_extent(
            self.controls.text_metrics(),
            spec,
            state,
            control.text.as_deref().unwrap_or_default(),
            control.rect,
            scale,
        );
        let key = |wanted| {
            focused && frame.unhandled_keyboard.iter().any(|event| {
            matches!(event, KeyboardEvent::Key(key) if key.state == ButtonState::Pressed && key.logical == LogicalKey::Named(wanted))
        })
        };
        let offset = isize::from(key(NamedKey::ArrowDown)) - isize::from(key(NamedKey::ArrowUp)) - wheel;
        let changed = frame.events.iter().find_map(|event| match event {
            UiEvent::ValueChanged { node, value } if *node == scroll || Some(*node) == slider => {
                Some((*value).max(0) as usize)
            }
            _ => None,
        });
        let max = lines.saturating_sub(shown);
        state.first_line = changed
            .unwrap_or_else(|| state.first_line.saturating_add_signed(offset))
            .min(max);
        let first = state.first_line as i32;
        if let Some(slider) = slider.and_then(|slider| tree.node_mut(slider))
            && let ControlState::Slider(state) = &mut slider.control
        {
            state.page = shown as i32;
            state.set(0, max as i32, first);
        }
    }

    fn nqp_hidden(&mut self, name: &str, role: &str, hidden: bool) {
        if let Some(node) = self.nqp_control(name, role)
            && let Some(window) = self
                .nqp_window(name)
                .and_then(|id| self.ui.windows.window_mut(id))
        {
            window.tree.set_hidden(node, hidden);
        }
    }

    fn nqp_texture(&mut self, name: &str, role: &str, asset: Option<String>) {
        self.nqp_set_textures(name, role, |_| asset.clone());
    }

    /// NQP-027 (Q-1938): the image `role` and its frames show the textures their layout gives them.
    fn nqp_authored_textures(&mut self, name: &str, role: &str) {
        self.nqp_set_textures(name, role, |image| image.authored_texture().map(str::to_owned));
    }

    /// Puts `texture` of each on the image `role` and, for an animated one, its frames; the image shows when one of
    /// them has a texture.
    fn nqp_set_textures(
        &mut self,
        name: &str,
        role: &str,
        texture: impl Fn(&cs_ui::tree::UiNode) -> Option<String>,
    ) {
        let Some(node) = self.nqp_control(name, role) else {
            return;
        };
        let Some(window) = self
            .nqp_window(name)
            .and_then(|id| self.ui.windows.window_mut(id))
        else {
            return;
        };
        // An animated image draws one of its child images per frame (LAY-002), not its own texture: bind the
        // asset to every frame, so the frame drawn shows it (NQP-024). Each keeps its own `uv`'s fraction of its
        // authored texture, so the same part of the new picture fills the rect (LAY-022, Q-1942).
        let frames = match window.tree.node(node) {
            Some(image) if matches!(image.kind, NodeKind::Image { animated: true, .. }) => {
                image.children().to_vec()
            }
            _ => Vec::new(),
        };
        let sizes = &self.content.image_sizes;
        let mut shown = false;
        for id in frames.into_iter().chain([node]) {
            if let Some(image) = window.tree.node_mut(id) {
                let texture = texture(image);
                shown |= texture.is_some();
                image.set_image_texture(texture, |id| sizes.size_of(id));
            }
        }
        window.tree.set_hidden(node, !shown);
    }

    fn nqp_clicked(&self, frame: &UiFrame, window: &str, role: &str) -> bool {
        self.nqp_control(window, role)
            .is_some_and(|node| frame.events.contains(&UiEvent::Click { node }))
    }
}

fn set_button_labels(tree: &mut cs_ui::tree::UiTree, id: NodeId, label: &str) {
    let Some(node) = tree.node(id) else { return };
    if !matches!(node.kind, NodeKind::Button { .. }) {
        return;
    }
    // A label may sit under the button's state images (one text and its shadow per state), so caption every text
    // node below the button, stopping at nested buttons.
    let mut pending = node.children().to_vec();
    while let Some(child) = pending.pop() {
        let Some(node) = tree.node_mut(child) else {
            continue;
        };
        match node.kind {
            NodeKind::Text(_) => node.text = Some(label.to_owned()),
            NodeKind::Button { .. } => {}
            _ => pending.extend(node.children().iter().copied()),
        }
    }
}

fn enter(frame: &UiFrame) -> bool {
    use cs_ui::input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey};
    frame.unhandled_keyboard.iter().any(|event| {
        matches!(event, KeyboardEvent::Key(key)
            if key.state == ButtonState::Pressed && !key.repeat && !key.synthetic
                && key.logical == LogicalKey::Named(NamedKey::Enter))
    })
}

pub(super) fn party_window_owns_escape(windows: &cs_ui::windows::WindowManager, id: WindowId) -> bool {
    [
        "party",
        "party_board",
        "board_party_dialog",
        "board_seeker_dialog",
        "party_ask",
    ]
    .into_iter()
    .any(|name| windows.named_window(name) == Some(id))
}

pub(crate) fn ui_sound_event(
    table: &cs_formats::table::Table,
    sound: u32,
    one_shot: bool,
) -> Option<UiEvent> {
    use cs_formats::table::Value;
    let row = table.get(sound)?;
    let Value::Asset(asset) = row.get("asset")? else {
        return None;
    };
    let asset = asset.to_owned();
    if one_shot {
        let max_instances = match row.get("max_instances") {
            Some(Value::UInt(count)) => u8::try_from(count).unwrap_or_default(),
            _ => 0,
        };
        Some(UiEvent::PlayUiOneShot {
            asset,
            sound,
            max_instances,
        })
    } else {
        Some(UiEvent::PlaySound { asset })
    }
}

#[cfg(test)]
mod tests {
    use cs_ui::{placement::UiScale, tree::UiTree};

    use super::set_button_labels;

    /// A button whose state images each hold a caption and its shadow, as converted pop-up buttons do, and a nested
    /// button whose own label must stay.
    const LAYOUT: &str = r#"format = 1
design_size = [100, 40]

[root]
kind = "window"
id = ""
rect = [0, 0, 100, 40]

[[root.children]]
kind = "button"
mode = "push"
id = "btn_1"
rect = [0, 0, 100, 20]

[[root.children.children]]
kind = "image"
texture = "ui/state.ktx2"
uv = [0.0, 0.0, 100.0, 20.0]
id = ""
rect = [0, 0, 100, 20]

[[root.children.children.children]]
kind = "text"
id = ""
rect = [2, 2, 98, 18]
font = { role = "ui", size = 10.0 }
text = { literal = "placeholder" }

[[root.children.children.children]]
kind = "text"
id = ""
rect = [1, 1, 97, 17]
font = { role = "ui", size = 10.0 }
text = { literal = "placeholder" }

[[root.children.children]]
kind = "button"
mode = "push"
id = "inner"
rect = [0, 0, 10, 10]

[[root.children.children.children]]
kind = "text"
id = ""
rect = [0, 0, 10, 10]
font = { role = "ui", size = 10.0 }
text = { literal = "inner" }
"#;

    #[test]
    fn button_labels_reach_texts_under_state_images_but_not_nested_buttons() {
        let layout = cs_formats::layout::read(LAYOUT.as_bytes()).unwrap();
        let mut tree = UiTree::new(&layout.root, UiScale::default());
        let button = tree.find(["btn_1"]).unwrap();
        set_button_labels(&mut tree, button, "Yes");
        let image = tree.node(button).unwrap().children()[0];
        for text in tree.node(image).unwrap().children().to_vec() {
            assert_eq!(tree.node(text).unwrap().text.as_deref(), Some("Yes"));
        }
        let inner = tree.find(["btn_1", "inner"]).unwrap();
        let label = tree.node(inner).unwrap().children()[0];
        assert_ne!(tree.node(label).unwrap().text.as_deref(), Some("Yes"));
    }
}
