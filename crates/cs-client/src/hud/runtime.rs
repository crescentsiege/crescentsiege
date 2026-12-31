//! Connects the HUD to the front runtime's world lifecycle and UI frame.

use cs_profile::engine::{
    front::{MessageBehaviour, MessageStyle},
    hud::{self, Action, ActionArgument, HudSettings, HudString},
    npcs::NPC_TEMPLATES,
    zone::ZONES,
};
use cs_ui::{BoxAnswer, NodeId, UiFrame, UiPlatform, draw::UiDrawList};
use cs_world::{
    effects::{
        instance::Placement,
        motion::{Motion, MotionSettings},
    },
    entities::{Entity, Kind},
    movement::Vec3,
};

use crate::{
    front::{FrontRuntime, Screen, ScreenAction, WorldPlayer, roles::PostedBox},
    hud::{
        Confirmation, Event, Hud, Line, MapDraw, PlatePose, Player, Preferences, RESPAWN_PROMPT,
        RESPAWN_REFUSED, Text, WorldTextContext, subject_visible,
    },
    session::messages::{CharState, ClientMessage, ServerMessage},
    world::entities::WorldEntities,
};

macro_rules! text {
    ($runtime:expr) => {
        Text {
            profile: &$runtime.content.profile,
            catalog: &$runtime.content.strings,
            language: &$runtime.options.language,
        }
    };
}

const CONFIRM: &str = "hud.taskbar.confirm";
#[path = "chat/runtime.rs"]
mod chat_runtime;
#[path = "../items/status/runtime.rs"]
mod item_info_runtime;
pub(in crate::front) use chat_runtime::escape_chat;

impl FrontRuntime {
    pub(crate) fn quest_effect_markers(&self) -> std::collections::BTreeMap<u32, (u64, &'static str)> {
        self.nqp.markers().clone()
    }

    pub fn hud(&self) -> Option<&Hud> {
        self.hud.as_deref()
    }

    pub fn take_hud_events(&mut self) -> Vec<Event> {
        self.hud.as_deref_mut().map_or_else(Vec::new, Hud::take_events)
    }

    pub fn refresh_hud_vitals(&mut self) {
        if let Some(hud) = &self.hud {
            let text = text!(self);
            hud.refresh_vitals(&mut self.ui.windows, text);
        }
    }

    pub(in crate::front) fn enter_hud(&mut self) {
        let Some(player) = &self.player else { return };
        if self.hud.is_none() {
            let character = CharState::from(player.character.as_ref().clone());
            self.hud = Some(Box::new(Hud::new(
                &self.content.profile,
                &character,
                player.zone,
                self.presentation_seed(),
            )));
            if let Some(hud) = &mut self.hud {
                hud.chat.load_filter(self.content.tables.get(hud::CHAT_FILTER));
                hud.schedule_entry_banner(self.time.now);
            }
        }
        if let Some(hud) = &mut self.hud {
            let (name, nation, level) = player_identity(player, self.world_entities.as_ref());
            let text = text!(self);
            self.windows.extend(hud.enter(
                &mut self.ui.windows,
                text,
                &self.content.tables,
                name,
                nation,
                level,
            ));
            hud.windows.diagnose_m12(
                &mut self.ui.windows,
                text.profile,
                self.content.tables.get("board_sections"),
                nation.into(),
            );
            let layouts = cs_profile::engine::items_ui::layouts::Layouts::new(text.profile, |name| {
                self.content.tables.get(name)
            });
            self.windows.extend(hud.item_windows.register(
                &mut self.ui.windows,
                layouts,
                u32::from(nation),
                &text.profile.front_data().windows,
            ));
            hud.item_windows.configure_familiar_service(text.profile);
            hud.items.hotkey.sync_layout(
                &mut self.ui.windows,
                &hud.item_windows,
                text.profile,
                &hud.items.rows,
            );
        }
        self.restore_item_hotkeys();
        self.update_hud_location();
        self.sync_mail_indicator();
        self.enter_familiar_windows();
    }

    pub(in crate::front) fn refresh_social_identity(&mut self) {
        if let (Some(hud), Some(player)) = (&self.hud, &self.player) {
            hud.render_identity(
                &mut self.ui.windows,
                text!(self),
                &player.character.summary.name,
                player.character.summary.level,
            );
        }
        self.refresh_item_info(None);
    }

    /// TST-051A item 4 (dev, a played sequence's event line, Q-2386): from now on the HUD keeps each own blow's
    /// result ([`crate::hud::OwnBlow`]); [`Self::take_own_blows`] takes them.
    #[cfg(feature = "dev")]
    pub(crate) fn trace_own_blows(&mut self) {
        if let Some(hud) = &mut self.hud {
            hud.own_blows.get_or_insert_with(Vec::new);
            // TST-051A item 10 (Q-2540): and the entity of each damage line it prints.
            hud.damage_lines.get_or_insert_with(Vec::new);
        }
    }

    /// TST-051A item 10 (dev, Q-2540): the entities of the `hud.target.damaged` lines the HUD printed since the last
    /// call, in print order, while it traces the own blows.
    #[cfg(feature = "dev")]
    pub(crate) fn take_damage_lines(&mut self) -> Vec<crate::session::messages::EntityId> {
        self.hud
            .as_mut()
            .and_then(|hud| hud.damage_lines.as_mut())
            .map(std::mem::take)
            .unwrap_or_default()
    }

    /// TST-051A item 4 (dev): the own blows the HUD took since the last call, in order.
    #[cfg(feature = "dev")]
    pub(crate) fn take_own_blows(&mut self) -> Vec<crate::hud::OwnBlow> {
        self.hud
            .as_mut()
            .and_then(|hud| hud.own_blows.as_mut())
            .map(std::mem::take)
            .unwrap_or_default()
    }

    pub(in crate::front) fn observe_hud(&mut self, message: &ServerMessage, previous_level: Option<u16>) {
        if let ServerMessage::EnterWorld { character, zone, .. } = message {
            self.hud = Some(Box::new(Hud::new(
                &self.content.profile,
                character,
                *zone,
                self.presentation_seed(),
            )));
            self.load_chat();
            if let Some(hud) = &mut self.hud {
                hud.schedule_entry_banner(self.time.now);
            }
        }
        // GM-015 (Q-2266): every answer to a GM command shows in the chat window, except while the capture runner
        // drives the client (its own commands and a replay's typed ones stay hidden).
        if let ServerMessage::GmResult { ok, text } = message
            && self.show_gm_replies
            && let Some(hud) = &mut self.hud
        {
            hud.gm_reply(&self.ui.windows, *ok, text);
        }
        let own_entity = self.world_entities.as_ref().and_then(|world| world.store.own());
        if let Some(hud) = &mut self.hud {
            hud.item_info.observe(message, own_entity);
            hud.observe_social_marks(message);
            let own = self.player.as_ref().map(|player| player.character.summary.id);
            hud.observe_minimap_party(own, message);
        }
        let numbers = self.damage_numbers_enabled();
        let player = self.hud_player();
        let mut notice_box = None;
        if let (Some(hud), Some(entities)) = (&mut self.hud, &mut self.world_entities) {
            hud.damage_numbers(numbers);
            for (id, nation) in entities.store.drain_arrivals() {
                hud.nation_effect("respawn", id, nation);
            }
            let text = text!(self);
            let context = WorldTextContext {
                symbol: &|_, _| None,
                event_player: self.war.marks.player(),
                text,
                now: self.time.now,
                entities: &entities.store,
                hostility: entities.hostility(&self.content),
                gm_level: player.gm_level,
                zone: player.zone,
            };
            hud.observe(
                &mut self.ui.windows,
                context,
                message,
                previous_level,
                &self.content.tables,
            );
            if let ServerMessage::EntitySpawn { id, .. } = message {
                hud.npc_spawned(&mut self.ui.windows, context, &self.content.tables, *id);
            }
            if matches!(
                message,
                ServerMessage::Notice { .. } | ServerMessage::ChatReceive { .. }
            ) {
                hud.update_notices(&mut self.ui.windows, &mut self.controls, text, self.time.now);
            }
            hud.present_chat_notices(text, self.time.now);
            notice_box = hud.notice(
                &mut self.ui.windows,
                text,
                self.content.tables.get(hud::CHAT_FILTER),
                message,
                self.time.now,
            );
            if let Some(player) = &mut self.player {
                if let Some(entity) = entities.store.own_entity() {
                    player.character.summary.level = entity.level;
                }
                hud.sync_character(&mut player.character);
            }
        }
        self.receive_social_whisper();
        if let Some(line) = notice_box {
            self.hud_notice_box("hud.notice", line.text);
        }
        self.observe_class_window(message);
        self.observe_items(message);
        self.sync_own_wear();
        self.observe_familiars(message);
        self.observe_skill_window(message);
        let own = self.world_entities.as_ref().and_then(|world| world.store.own());
        let tick_rate = self.world_player().map_or(20, |player| player.tick_rate);
        if let Some(hud) = &mut self.hud {
            let skills = self.content.tables.get("skills");
            hud.items.hotkey.cooldowns.observe(
                message,
                own,
                |id| crate::skills::cooldown::group(skills?.get(id)?),
                &self.content.profile,
                tick_rate,
                self.time.now,
            );
        }
        self.observe_buffs(message);
        if matches!(message, ServerMessage::Respawn { .. }) {
            self.close_box(RESPAWN_PROMPT);
            self.close_box(RESPAWN_REFUSED);
        }
    }

    pub(crate) fn hud_notice_box(&mut self, role: &str, text: String) {
        self.close_box(role);
        self.post_resolved_box(PostedBox {
            role: role.into(),
            text,
            text_id: role.into(),
            title_id: None,
            title: None,
            style: MessageStyle::Ok,
            behaviour: MessageBehaviour::None,
        });
    }

    pub(in crate::front) fn hud_system_banner(
        &mut self,
        value: String,
        id: &cs_formats::strings::StringId,
        args: &[String],
    ) {
        if let Some(hud) = &mut self.hud {
            hud.update_notices(
                &mut self.ui.windows,
                &mut self.controls,
                text!(self),
                self.time.now,
            );
        }
        if let Some(hud) = &mut self.hud
            && let Some(line) = hud.notice_kind(
                &mut self.ui.windows,
                text!(self),
                self.content.tables.get(hud::CHAT_FILTER),
                ("system", value, None),
                self.time.now,
                Some((id, args, None)),
            )
        {
            self.hud_notice_box("hud.notice", line.text);
        }
    }

    /// Update HUD metadata from the same zone asset used for world simulation.
    pub fn update_hud_zone(&mut self, id: u16, zone: &cs_formats::zone::Zone, position: [f32; 3]) {
        self.bind_hostility_areas(id, &zone.areas);
        self.helper_map_zone(zone);
        self.update_clan_areas(id, zone);
        if let Some(hud) = &mut self.hud {
            hud.update_zone_content(
                &mut self.ui.windows,
                text!(self),
                (id, zone),
                self.content.tables.get(ZONES),
                position,
                self.time.now,
            );
        }
    }

    /// HUD-052A (Q-2433, Q-2518): a ranked player's mark texture, or the nation texture of a player without a mark
    /// or of a king, at the top left of the shown frame's mark area, at the texture's own size, drawn with the
    /// target bar.
    pub(in crate::front) fn target_mark_overlay(&self) -> Option<(cs_ui::NodeId, cs_ui::draw::UiQuad)> {
        use cs_ui::draw::{UiQuad, UiTexture};
        let (window, area, asset) = self.hud.as_ref()?.target_mark()?;
        let window = self.ui.windows.window(window)?;
        if !window.visible() || !window.tree.is_visible(area) {
            return None;
        }
        let root = window.tree.root()?;
        let [left, top, ..] = window.tree.node(area)?.rect.map(|edge| edge as f32);
        let [width, height] = self.content.image_sizes.size_of(asset)?.map(|size| size as f32);
        let scale = window.tree.scale().factor() as f32;
        Some((
            root,
            UiQuad {
                texture: UiTexture::MappedAsset {
                    id: asset.to_owned(),
                    angle: 0.0,
                },
                rect: [left, top, left + width * scale, top + height * scale],
                uv: [0.0, 0.0, 1.0, 1.0],
                colour: u32::MAX,
                filter: window.tree.scale().filter(),
            },
        ))
    }

    pub(in crate::front) fn draw_hud(&mut self, list: &mut UiDrawList) {
        // World labels are prepended separately. Keep the board and its icons below the window stack.
        self.stack_stall_board();
        let nqp = self.nqp_overlay();
        let mut party_overlay = self.party_overlay();
        self.mail_icon_overlay(&mut party_overlay);
        let mut overlay_controls = Vec::new();
        self.mail_count_overlays(&mut overlay_controls);
        self.cloak_shop_overlay(&mut party_overlay);
        party_overlay.extend(self.map_vote_overlay());
        party_overlay.extend(self.target_mark_overlay());
        let symbol_preview = self.symbol_preview_overlay();
        let area_models: Vec<_> = self
            .cloak_shop_model()
            .into_iter()
            .chain(symbol_preview.as_ref().and_then(|preview| preview.model.clone()))
            .collect();
        let world_map = self.helper_map_overlay();
        let war_minimap = self.war_minimap_overlay();
        let minimap_notes = self.minimap_notes();
        let helper = self.helper_paint().cloned();
        let (Some(hud), Some(player)) = (&mut self.hud, &self.player) else {
            self.ui.draw(&mut self.controls, list);
            return;
        };
        hud.buffs
            .draw_tint(list, self.ui.windows.viewport(), self.time.now);
        hud.draw(
            &self.ui,
            &mut self.controls,
            list,
            MapDraw {
                nqp,
                party_overlay: &party_overlay,
                overlay_controls: &overlay_controls,
                area_models: &area_models,
                symbol_preview: symbol_preview.as_ref(),
                world_map: world_map.as_ref(),
                war_minimap: &war_minimap,
                event_player: self.war.marks.player(),
                minimap_notes: &minimap_notes,
                helper: helper.as_ref(),
                text: text!(self),
                zones: self.content.tables.get(ZONES),
                entities: self.world_entities.as_ref().map(|entities| &entities.store),
                hostility: self
                    .world_entities
                    .as_ref()
                    .map(|world| world.hostility(&self.content)),
                npcs: self.content.tables.get(NPC_TEMPLATES),
                party: self
                    .world_entities
                    .as_ref()
                    .map_or(&[], |entities| entities.targeting.party.as_slice()),
                position: player.position,
                heading: player.heading,
                nation: u32::from(player.character.summary.nation),
                gm: i64::from(self.input.world.gm_level)
                    >= self.content.profile.int("controls.gm_level").unwrap_or(1),
            },
            self.time.now,
            &self.content,
        );
        hud.items.hotkey.cooldowns.rendered();
    }

    fn damage_numbers_enabled(&self) -> bool {
        self.current_setting("interface.damage_numbers")
            .and_then(toml::Value::as_bool)
            .unwrap_or_else(|| {
                self.content
                    .profile
                    .bool("effects.damage_numbers")
                    .unwrap_or(false)
            })
    }

    pub(in crate::front) fn hud_logout_cancelled(&mut self) {
        if let Some(hud) = &mut self.hud {
            hud.chat.set_time(self.time.now);
            hud.logout_cancelled(&mut self.ui.windows, text!(self));
        }
    }

    pub(in crate::front) fn advance_world_labels(&mut self) {
        let numbers = self.damage_numbers_enabled();
        if let (Some(hud), Some(entities)) = (&mut self.hud, &self.world_entities) {
            hud.damage_numbers(numbers);
            hud.advance_world_labels(
                &entities.store,
                &self.content.tables,
                self.time.now,
                &entities.targeting.party,
            );
        }
    }

    /// Headless hosts can supply their own camera and sampled pose heights: a sitting root joint's, or a dead
    /// player's held body height (HUD-072).
    pub fn world_labels(
        &mut self,
        view: cs_render::hud::world_text::View,
        root_height: impl Fn(u32) -> Option<f32>,
    ) -> Vec<cs_render::hud::world_text::Label> {
        self.advance_world_labels();
        self.project_stall_board(view, |entity| {
            Some((entity.motion.displayed.position, root_height(entity.id)))
        });
        self.project_familiar_balloons(view, |entity| {
            Some((entity.motion.displayed.position, root_height(entity.id)))
        });
        self.world_labels_with_poses(view, |entity| {
            Some((entity.motion.displayed.position, root_height(entity.id)))
        })
    }

    pub(crate) fn own_plate_name(&self) -> Option<cs_render::hud::world_text::Line> {
        let hud = self.hud.as_ref()?;
        let entities = self.world_entities.as_ref()?;
        let player = self.hud_player();
        hud.own_plate_name(
            crate::hud::plates::PlateMarks {
                entities: &entities.store,
                hostility: entities.hostility(&self.content),
                event_player: self.war.marks.player(),
                party: &entities.targeting.party,
            },
            &self.content.tables,
            text!(self),
            player.zone,
            player.gm_level,
        )
    }

    pub(crate) fn merchant_event_player(&self) -> Option<u32> {
        self.war.marks.player()
    }

    pub(crate) fn world_labels_with_poses(
        &self,
        view: cs_render::hud::world_text::View,
        pose: impl FnMut(&Entity) -> Option<PlatePose>,
    ) -> Vec<cs_render::hud::world_text::Label> {
        let (mut plates, floating) = self.world_label_layers(view, pose);
        plates.extend(floating);
        plates
    }

    pub(crate) fn world_label_layers(
        &self,
        view: cs_render::hud::world_text::View,
        mut pose: impl FnMut(&Entity) -> Option<PlatePose>,
    ) -> (
        Vec<cs_render::hud::world_text::Label>,
        Vec<cs_render::hud::world_text::Label>,
    ) {
        let player = self.hud_player();
        let (Some(hud), Some(entities)) = (&self.hud, &self.world_entities) else {
            return (Vec::new(), Vec::new());
        };
        let free_camera = self
            .world_controls
            .as_ref()
            .is_some_and(|controls| controls.camera.is_free());
        let mut visible_pose = |entity: &Entity| {
            let npc = matches!(entity.kind, Kind::Npc | Kind::Monster);
            ((!free_camera || !npc)
                && (!entities.hide_other_characters || Some(entity.id) == entities.store.own()))
            .then(|| pose(entity))
            .flatten()
        };
        hud.world_labels(
            &self.ui.windows,
            WorldTextContext {
                event_player: self.war.marks.player(),
                entities: &entities.store,
                hostility: entities.hostility(&self.content),
                text: text!(self),
                zone: player.zone,
                gm_level: player.gm_level,
                now: self.time.now,
                symbol: &|clan, version| self.plate_symbol(clan, version),
            },
            &self.content.tables,
            view,
            crate::hud::PartyPlate {
                members: &entities.targeting.party,
                recruit_sign: &|entity| self.party_recruit_sign(entity),
            },
            &mut visible_pose,
        )
    }

    pub(in crate::front) fn update_hud_location(&mut self) {
        if let (Some(hud), Some(player)) = (&self.hud, &self.player) {
            let text = text!(self);
            hud.location(
                &mut self.ui.windows,
                text,
                self.content.tables.get(ZONES),
                player.position,
            );
        }
    }

    pub(in crate::front) fn resize_hud(&mut self, roots: [Option<NodeId>; 4]) {
        if let (Some(hud), Some(player)) = (&mut self.hud, &self.player) {
            let text = text!(self);
            let (name, nation, level) = player_identity(player, self.world_entities.as_ref());
            hud.resize(
                &mut self.ui.windows,
                text,
                roots,
                &self.content.tables,
                name,
                level,
            );
            hud.windows.diagnose_m12(
                &mut self.ui.windows,
                text.profile,
                self.content.tables.get("board_sections"),
                nation.into(),
            );
            for copy in self.war.status.copies.into_iter().flatten() {
                crate::m12::nation_images(
                    &mut self.ui.windows,
                    copy,
                    text.profile,
                    "war_timer",
                    nation.into(),
                );
            }
            hud.item_windows.rebind(&self.ui.windows);
            hud.items.hotkey.sync_layout(
                &mut self.ui.windows,
                &hud.item_windows,
                text.profile,
                &hud.items.rows,
            );
            hud.items.inventory.resized();
        }
        self.update_hud_location();
        self.sync_mail_indicator();
        self.hud_before_input();
    }

    pub(in crate::front) fn hud_before_input(&mut self) {
        if self.screen == Screen::World && !self.arena_lobby_active() {
            self.helper_map_before();
            self.update_hud_location();
            let bool_setting = |key| {
                self.current_setting(key)
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(true)
            };
            let prefs = Preferences {
                names: bool_setting("interface.names"),
            };
            let alpha = self
                .current_setting("interface.minimap_alpha")
                .and_then(toml::Value::as_integer)
                .and_then(|value| i32::try_from(value).ok());
            let player = self.hud_player();
            if let Some(hud) = &mut self.hud {
                let text = text!(self);
                hud.apply_preferences(prefs);
                hud.before_input(&mut self.ui.windows, text, player);
                if let Some(entities) = &self.world_entities {
                    hud.update_shouts(
                        &mut self.ui.windows,
                        WorldTextContext {
                            symbol: &|_, _| None,
                            event_player: self.war.marks.player(),
                            text,
                            now: self.time.now,
                            entities: &entities.store,
                            hostility: entities.hostility(&self.content),
                            gm_level: player.gm_level,
                            zone: player.zone,
                        },
                        &self.content.tables,
                    );
                }
                hud.minimap_alpha(&mut self.ui.windows, text, alpha);
                hud.server_notice_frame(&mut self.ui.windows, text, self.controls.text_metrics(), None);
                hud.settle_notices(
                    &mut self.ui.windows,
                    &mut self.controls,
                    text,
                    self.content.tables.get(ZONES),
                    self.pending_screen.is_none().then_some(player.zone),
                    self.time.now,
                );
            }
            if self.pending_screen.is_none()
                && self
                    .boxes
                    .iter()
                    .all(|dialog| !matches!(dialog.role.as_str(), RESPAWN_PROMPT | RESPAWN_REFUSED))
            {
                self.update_respawn_choice();
            }
            if self.helper_map_shown() {
                self.ui.chat_entry_focused = false;
            } else {
                self.chat_before_input();
            }
            self.refresh_item_info(None);
        } else {
            self.ui.chat_entry_focused = false;
        }
    }

    pub(in crate::front) fn hud_after_input(&mut self, frame: &mut UiFrame, platform: &mut dyn UiPlatform) {
        if self.screen != Screen::World {
            return;
        }
        self.war_command_bindings();
        if self.arena_lobby_active() {
            return;
        }
        self.respawn_choice_input(frame);
        // A box takes the mouse only while it holds it (UIS-052, Q-1842).
        if !self.box_pointer.holds {
            self.skill_status_input(frame);
        }
        let player = self.hud_player();
        let alerts = self
            .current_setting("interface.alerts")
            .and_then(toml::Value::as_bool)
            .unwrap_or_else(|| HudSettings::alerts_enabled(&self.content.profile));
        let Some(hud) = &mut self.hud else {
            self.hud_window_actions();
            return;
        };
        let text = text!(self);
        hud.alerts(
            platform,
            frame,
            alerts,
            &self.content.profile,
            self.content.tables.get("sound"),
        );
        let names = hud.names_visible();
        let alpha = hud.map_alpha();
        let buttons = hud.after_input(
            &mut self.ui.windows,
            text,
            frame,
            &self.input.frame.actions,
            player,
            self.content.tables.get(ZONES),
            self.time.now,
        );
        hud.server_notice_frame(
            &mut self.ui.windows,
            text,
            self.controls.text_metrics(),
            Some(frame),
        );
        let shown = hud.names_visible();
        let changed_alpha = hud.map_alpha();
        if changed_alpha != alpha {
            self.save_hud_setting(
                "interface.minimap_alpha",
                toml::Value::Integer(i64::from(changed_alpha)),
            );
        }
        if shown != names {
            self.save_hud_setting("interface.names", toml::Value::Boolean(shown));
        }
        if self.board_uses_enter(frame)
            || self.social_uses_enter(frame)
            || self.companion_commands_uses_enter(frame)
        {
            self.input
                .frame
                .actions
                .retain(|action| action != "hud.chat_focus");
        }
        self.chat_after_input(frame);
        if self
            .input
            .frame
            .actions
            .iter()
            .any(|action| action == crate::items::trade::NAME)
        {
            self.trade_ask();
        }
        self.hud_window_actions();
        let activated = !buttons.is_empty();
        for button in buttons {
            self.hud_button(button);
        }
        if let Some(hud) = &mut self.hud {
            hud.place_windows(&mut self.ui.windows, text!(self));
        }
        if activated {
            self.hud_before_input();
        }
        self.refresh_item_info(Some(frame));
    }

    fn hud_window_actions(&mut self) {
        let windows: Vec<_> = self
            .input
            .frame
            .actions
            .iter()
            .filter_map(|action| {
                let (action, name) = action.split_once(':')?;
                let action = match action {
                    "window" => Action::Window,
                    "window_keep" => Action::WindowKeep,
                    "window_open" => Action::WindowOpen,
                    _ => return None,
                };
                let journal = name == "helper" && !self.content.profile.front_data().helper.tabs.is_empty();
                (name != "exit_menu"
                    && (journal || !self.settings.handles(name) || action == Action::WindowOpen))
                    .then(|| (action, name.to_owned()))
            })
            .collect();
        for (action, window) in windows {
            self.hud_action(action, Some(ActionArgument::Text(window)));
        }
    }

    pub(crate) fn save_hud_setting(&mut self, key: &str, value: toml::Value) {
        if self.settings.store.can_change(key)
            && let Err(error) = self.settings.store.commit(key, value)
        {
            tracing::warn!(key, %error, "HUD preference was not saved");
        }
    }

    pub(in crate::front) fn hud_button(&mut self, button: hud::TaskbarButton) {
        let confirm = button.confirm.filter(|_| button.action == Action::Server);
        self.hud_action_with_confirm(button.action, button.arg, confirm);
    }

    pub(crate) fn hud_action_with_confirm(
        &mut self,
        action: Action,
        arg: Option<ActionArgument>,
        confirm: Option<String>,
    ) {
        if self.merchant_refuses_action(action, arg.as_ref()) {
            return;
        }
        if action == Action::Server && matches!(&arg, Some(ActionArgument::Text(arg)) if arg == "mall") {
            self.open_mall(confirm.as_deref(), true);
        } else if let Some(id) = confirm {
            self.hud_confirm(id, Confirmation::Action(action, arg));
        } else {
            self.hud_action(action, arg);
        }
    }

    pub(crate) fn hud_player(&self) -> Player {
        use crate::session::messages::state_bits;
        let mover = self.world_controls.as_ref().map(|controls| &controls.mover);
        let own = self.world_entities().and_then(|store| store.own_entity());
        let state = own.map_or(0, |entity| entity.state);
        let in_party = state & state_bits::IN_PARTY != 0;
        let party_leader = state & state_bits::PARTY_LEADER != 0;
        // HLP-020 (Q-2057): a selected player outside the leader's party shows the invite button.
        let outsider = || {
            let entities = self.world_entities.as_ref()?;
            let entity = entities.store.get(entities.selected?)?;
            (entity.kind == Kind::Player
                && Some(entity.id) != entities.store.own()
                && !self.party_has_entity(entity.id))
            .then_some(())
        };
        Player {
            zone: self.player.as_ref().map_or(0, |player| player.zone),
            nation: self.player.as_ref().map_or(0, |player| {
                player_identity(player, self.world_entities.as_ref()).1
            }),
            gm_level: self.input.world.gm_level,
            gm: self.world_gm(),
            sitting: mover.is_some_and(|mover| mover.sitting),
            helper_ready: self.nqp_helper_allowed(),
            party: self.party_chat_enabled(),
            in_party,
            party_leader,
            recruiting: state & state_bits::RECRUIT_MASK != 0,
            still: mover.is_none_or(|mover| mover.mode == cs_world::movement::Mode::Stopped),
            running: mover.map(|mover| mover.running),
            party_invite_shown: !in_party || (party_leader && outsider().is_some()),
            marks: self.own_marks(own),
        }
    }

    /// HUD-011's marks taken for the local player (CSC-010, Q-2483): the clan marks from the own record, the title
    /// and the report flag from the own standing (WKC-031), `event` from the last `EventMarks` (WKC-065), and the
    /// relation marks tested on the own entity as on any other.
    fn own_marks(&self, own: Option<&Entity>) -> crate::hud::OwnMarks {
        let (clan, alliance, duty) = self.clan_own_record();
        let relation = |name| {
            own.zip(self.hud.as_ref())
                .is_some_and(|(own, hud)| hud.social_plate_mark(own, own, name))
        };
        crate::hud::OwnMarks {
            clan,
            alliance,
            duty,
            title: own
                .and_then(|own| own.standing)
                .map_or(0, |standing| standing.title),
            reported: own.is_some_and(crate::m12::standing::reported),
            event: own.is_some_and(|own| self.war.marks.player() == Some(own.id)),
            friend: relation("friend"),
            blocked: relation("blocked"),
            clan_war: relation("clan_war"),
            clan_battle_opponent: relation("clan_battle_opponent"),
        }
    }

    pub(in crate::front) fn hud_window(&mut self, name: &str, toggle: bool) {
        if name == "familiar" {
            self.toggle_familiar(toggle);
            return;
        }
        if name != crate::items::inventory::NAME && self.merchant_refuses_window(name) {
            self.note_window_refusal(name, "mch.stall.refused_windows");
            return;
        }
        if name == "mail" {
            self.toggle_social_mail(toggle);
            return;
        }
        if name == "clan" && !self.trade_active() {
            self.open_clan_page();
            return;
        }
        if name == "party_board"
            && !self
                .ui
                .windows
                .named_window(name)
                .and_then(|id| self.ui.windows.window(id))
                .is_some_and(|window| window.accepts_input())
        {
            self.party_server_action("board", &[]);
            return;
        }
        if name == crate::items::trade::NAME {
            return;
        }
        if self.trade_blocks_window(name) {
            self.note_window_refusal(name, "window is unavailable during a trade");
            return;
        }
        // CSC-090A (Q-2432): the ranking board asks for its ranking when it opens.
        if self.ranking_board_window(name, toggle) {
            return;
        }
        // CSC-052 (Q-2447): with `alliances.window`, `window:alliance` shows the alliance window.
        if name == "alliance" && self.alliance_window_action(toggle) {
            return;
        }
        if name == "preview" {
            self.toggle_item_preview(toggle);
            return;
        }
        if name == "command_list"
            && self
                .hud
                .as_ref()
                .is_some_and(|hud| crate::items::trade::active(&hud.items.core))
        {
            self.note_window_refusal(name, "command list is unavailable during a trade");
            return;
        }
        if name == crate::skills::window::NAME {
            self.toggle_skill_window(toggle);
            return;
        }
        if name == crate::items::inventory::NAME {
            self.inventory_toggle(toggle);
            return;
        }
        if name == "exit_menu" {
            if toggle && self.exit_menu {
                self.exit_menu_action(ScreenAction::ExitMenuCancel);
            } else if !self.exit_menu {
                self.exit_menu_action(ScreenAction::ExitMenuOpen);
            }
            return;
        }
        if !self.content.profile.front_data().windows.contains_key(name) {
            return;
        }
        if self.settings.handles(name) && toggle {
            let nation = self.cursor_nation();
            let text = crate::front::SettingsStrings::new(&self.content, &self.options.language);
            self.settings.toggle(&mut self.ui.windows, name, nation, &text);
            return;
        }
        if let Some(id) = self.ui.windows.named_window(name)
            && self.ui.windows.window(id).is_some_and(|window| window.visible())
        {
            if toggle {
                self.ui.windows.hide(id);
            }
            return;
        }
        if name == "minimap"
            && self
                .hud
                .as_ref()
                .is_none_or(|hud| !hud.has_map(self.content.tables.get(ZONES)))
        {
            self.note_window_refusal(name, "the current zone has no minimap");
            return;
        }
        if self.settings.handles(name) {
            self.open_settings_window(name);
        } else if let Some(id) = self.open_window(name, true, false)
            && self
                .ui
                .windows
                .window(id)
                .is_some_and(|window| window.tree.root().is_none())
        {
            self.ui.windows.hide_immediately(id);
        }
    }

    pub(in crate::front) fn hud_action(&mut self, action: Action, arg: Option<ActionArgument>) {
        use Action::*;
        if self.merchant_refuses_action(action, arg.as_ref()) {
            return;
        }
        if let (Command, Some(ActionArgument::Text(id))) = (action, &arg) {
            let text = text!(self);
            let line = format!(
                "{}{}",
                hud::chat_command_prefix(text.profile),
                text.format(id, &[])
            );
            if let Some(invocation) = self
                .hud
                .as_ref()
                .and_then(|hud| hud.chat.parse(text, &line, self.hud_player()))
            {
                self.chat_action(invocation);
            }
            return;
        }

        let request = match (action, arg) {
            (Posture, _) if self.in_social_room() => {
                self.leave_social_room();
                return;
            }
            (Posture, _) => {
                let Some(sitting) = self
                    .world_controls
                    .as_mut()
                    .and_then(|controls| controls.mover.toggle_sit())
                else {
                    return;
                };
                if sitting {
                    self.cursor.set_auto_attack(false);
                }
                ClientMessage::Posture { sitting }
            }
            (Gait, _) => {
                if let Some(controls) = &mut self.world_controls {
                    controls.mover.toggle_run();
                }
                return;
            }
            (Emote, Some(ActionArgument::Emote(action))) => ClientMessage::Emote { action },
            (Gm, Some(ActionArgument::Text(line))) if self.input.world.gm_level > 0 && line.len() <= 256 => {
                ClientMessage::GmCommand { line }
            }
            (Window | WindowKeep | WindowOpen, Some(ActionArgument::Text(window))) => {
                if window == "helper" && !self.content.profile.front_data().helper.tabs.is_empty() {
                    self.helper_journal_action(match action {
                        WindowKeep => "toggle_keep",
                        WindowOpen => "open",
                        _ => "toggle",
                    });
                } else {
                    self.hud_window(&window, action != WindowOpen);
                }
                return;
            }
            (Social, Some(ActionArgument::Text(action))) if self.clan_command(&action, "") => return,
            (ConfirmWindow, Some(ActionArgument::ConfirmWindow(arg))) => {
                self.hud_confirm(arg.text, Confirmation::Window(arg.window));
                return;
            }
            (Exit, _) => {
                if self
                    .content
                    .profile
                    .front_data()
                    .windows
                    .contains_key("exit_menu")
                {
                    self.hud_window("exit_menu", false);
                } else {
                    self.request_logout();
                }
                return;
            }
            (Print, Some(ActionArgument::Text(id))) => {
                let text = text!(self);
                let colour = self
                    .content
                    .profile
                    .int("hud.cmd.print_colour")
                    .and_then(|value| u32::try_from(value).ok())
                    .unwrap_or(0xffffff00);
                self.hud_line(text.format(&id, &[]), colour);
                return;
            }
            (Location, _) => {
                if let (Some(hud), Some(player)) = (&self.hud, &self.player) {
                    let [x, z] = hud.coordinates(player.position);
                    self.hud_line(
                        text!(self).format(HudString::Location.id(), &[("x", x), ("z", z)]),
                        0xffff0000,
                    );
                }
                return;
            }
            (WhisperTarget, _) => {
                self.hud_line(text!(self).format(HudString::NoTarget.id(), &[]), 0xffff0000);
                return;
            }
            (Server, Some(ActionArgument::Text(action))) if self.helper_server_action(&action) => return,
            (Server, Some(ActionArgument::Text(action))) if self.party_server_action(&action, &[]) => return,
            (Server, Some(ActionArgument::Text(action))) if self.sale_board_action(&action) => return,
            (Server, Some(ActionArgument::Text(action))) if self.merchant_server_action(&action) => return,
            (Social, Some(ActionArgument::Text(action))) if self.social_action(&action) => return,
            (Duel | ArenaLeave | Report | ReportList | Question, arg) => {
                self.war_command(
                    action,
                    match &arg {
                        Some(ActionArgument::Text(name)) => Some(name),
                        _ => std::option::Option::None,
                    },
                );
                return;
            }
            (Companion, Some(ActionArgument::Text(argument))) => {
                self.familiar_chat_command(&argument);
                return;
            }
            // HUD-118 (Q-2057): the next frame routes the action as one press of its key, so its own gate and handlers
            // apply as they do to the key.
            (Input, Some(ActionArgument::Text(name))) => {
                self.input.press(name);
                return;
            }
            (Server | Social | Companion, _) => {
                if let Some(text) = text!(self).optional(HudString::CommandUnavailable) {
                    self.hud_line(text, 0xffffff00);
                }
                return;
            }
            _ => return,
        };
        if let Err(error) = self.send_world(request) {
            tracing::warn!(%error, "HUD action send failed");
        }
    }

    fn hud_confirm(&mut self, id: String, destination: Confirmation) {
        self.close_box(CONFIRM);
        if let Some(hud) = &mut self.hud {
            hud.confirmation = None;
        }
        let Some(question) = text!(self).optional_format(&id, &[]) else {
            return;
        };
        self.post_resolved_box(PostedBox {
            role: CONFIRM.into(),
            text: question,
            text_id: id,
            title_id: None,
            title: None,
            style: MessageStyle::YesNo,
            behaviour: MessageBehaviour::None,
        });
        if self.has_yes_no_controls(CONFIRM) {
            if let Some(hud) = &mut self.hud {
                hud.confirmation = Some(destination);
            }
        } else {
            self.close_box(CONFIRM);
        }
    }

    pub(crate) fn has_yes_no_controls(&self, role: &str) -> bool {
        let Some(dialog) = self
            .ui
            .messages
            .focused()
            .filter(|dialog| dialog.request().role == role && !dialog.request().text.is_empty())
        else {
            return false;
        };
        let bindings = cs_profile::engine::ui_bindings::hud::message_box(
            &crate::hud::windows::BindingTree(&dialog.tree),
            &self.content.profile,
        )
        .controls();
        ["message", "yes", "no"].into_iter().all(|path| {
            bindings
                .get(path)
                .is_some_and(|&node| dialog.tree.is_visible(node))
        })
    }

    pub(in crate::front) fn hud_answer(&mut self, role: &str, answer: BoxAnswer) -> bool {
        if matches!(role, RESPAWN_PROMPT | RESPAWN_REFUSED) {
            if answer == BoxAnswer::Ok
                && let Err(error) = self.send_world(ClientMessage::RespawnRequest)
            {
                tracing::warn!(%error, "respawn request send failed");
            }
            return true;
        }
        if role != CONFIRM {
            return false;
        }
        let arg = self.hud.as_mut().and_then(|hud| hud.confirmation.take());
        if answer == BoxAnswer::Yes {
            match arg {
                Some(Confirmation::Window(window)) => self.hud_window(&window, false),
                Some(Confirmation::Action(action, arg)) => self.hud_action(action, arg),
                None => {}
            }
        }
        true
    }

    pub(in crate::front) fn hud_system_line(&mut self, value: String) {
        self.hud_line(value, crate::hud::system_line_colour(&self.content.profile));
    }

    pub(crate) fn hud_line(&mut self, value: String, colour: u32) {
        if let Some(hud) = &mut self.hud {
            hud.chat.set_time(self.time.now);
            hud.information(&mut self.ui.windows, text!(self), Line { text: value, colour });
        }
    }
}

fn player_identity<'a>(player: &'a WorldPlayer, entities: Option<&'a WorldEntities>) -> (&'a str, u8, u16) {
    entities
        .and_then(|entities| entities.store.own_entity())
        .map_or_else(
            || {
                let summary = &player.character.summary;
                (summary.name.as_str(), summary.nation, summary.level)
            },
            |entity| (entity.name.as_str(), entity.nation, entity.level),
        )
}

/// Active fixed HUD effects use the existing world effect runtime and follow the
/// current subject position through later simulation frames.
#[derive(Debug, Default)]
pub(super) struct HudEffects {
    assets: std::collections::BTreeMap<u32, Option<String>>,
    active: Vec<(crate::session::messages::EntityId, u64, u64, Motion)>,
    layer_active: std::collections::BTreeMap<u32, u64>,
}

impl HudEffects {
    pub(super) fn tick(
        &mut self,
        front: &mut FrontRuntime,
        assets: &mut cs_engine::assets::Assets,
        effects: &mut cs_engine::scene::WorldEffects,
        camera: &cs_engine::scene::camera::Camera,
    ) -> cs_engine::assets::Result<()> {
        let (requests, stopped) = front
            .hud
            .as_deref_mut()
            .map_or_else(Default::default, Hud::take_effects);
        self.layer_active
            .retain(|_, serial| effects.move_point_effect(*serial, None));
        let layers = front
            .hud
            .as_mut()
            .map_or_else(Vec::new, |hud| std::mem::take(&mut hud.buffs.layer_effects));
        let eye = camera.eye();
        let distance = HudSettings::from_profile(&front.content.profile).vitals_effect_distance;
        let point = eye + distance * (camera.look_target() - eye).normalize_or_zero();
        for id in layers {
            if self.layer_active.contains_key(&id) {
                continue;
            }
            if let Some(asset) = effects.load_point_effect(assets, id)? {
                self.layer_active
                    .insert(id, effects.place_point_effect(&asset, point)?);
            }
        }
        let entities = front.world_entities();
        let settings = MotionSettings::from_profile(&front.content.profile);
        let numbers = front.damage_numbers_enabled();
        let right = (camera.look_target() - camera.eye())
            .cross(Vec3::Y)
            .normalize_or_zero();
        let adjust = |entity: &Entity, motion, placement: &mut Placement| {
            placement.position = entity.motion.displayed.position;
            if let Motion::Float { column } = motion {
                placement.position +=
                    Vec3::Y * entity.traits.height + right * settings.float_spacing * column;
                placement.set_direction(right);
                placement.target_scale = entity.traits.height.min(settings.target_scale_max);
            }
        };
        self.active.retain(|&(id, generation, serial, motion)| {
            let entity = entities
                .and_then(|store| store.get(id))
                .filter(|entity| entity.generation == generation);
            if matches!(motion, Motion::Float { .. })
                && (!numbers || stopped.contains(&id) || !entity.is_some_and(subject_visible))
            {
                if numbers {
                    effects.stop_point_effect(serial);
                } else {
                    effects.clear_ground_marker(serial);
                }
                return false;
            }
            effects.move_point_effect_with(serial, |placement| {
                if let Some(entity) = entity {
                    adjust(entity, motion, placement);
                }
            })
        });
        for request in requests {
            let Some(entity) = request.destination.entity().and_then(|id| entities?.get(id)) else {
                continue;
            };
            if matches!(request.motion, Motion::Float { .. }) && (!numbers || !subject_visible(entity)) {
                continue;
            }
            let asset = match self.assets.entry(request.effect_id) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(effects.load_point_effect(assets, request.effect_id)?)
                }
            };
            if let Some(asset) = asset {
                let motion = request.motion;
                match effects.place_point_effect_with(asset, |placement| adjust(entity, motion, placement)) {
                    Ok(serial) => self.active.push((entity.id, entity.generation, serial, motion)),
                    Err(error) if matches!(motion, Motion::Float { .. }) => {
                        tracing::debug!(%error, "floating digit effect could not start");
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod presentation_tests {
    use cs_profile::{
        Profile,
        engine::{engine_tables, profile_schema},
    };
    use cs_world::effects::random::Pcg32;

    use super::*;
    use crate::front::{FrontOptions, roles::FrontContent, stub::StubConfig};

    fn character() -> CharState {
        CharState {
            id: 1,
            name: "Fixture".into(),
            race: 1,
            class: 1,
            nation: 1,
            level: 1,
            zone: 14,
            appearance: vec![],
            equipment: vec![],
            hp: 1,
            hp_max: 1,
            mp: 0,
            mp_max: 0,
            stats: vec![],
            experience: 0,
            experience_next: 1,
            flags: 0,
            social: None,
        }
    }

    /// The HUD's first choices after the world is entered (`EnterWorld`) on a front end seeded with `seed`.
    fn hud_words(seed: u64, tick: u32) -> [u32; 3] {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let content = FrontContent::empty(profile.clone()).unwrap();
        let port = StubConfig::default().into_port(3, "|").unwrap();
        let mut front =
            FrontRuntime::new(FrontOptions::default(), profile, Ok(content), Box::new(port)).unwrap();
        front.set_presentation_seed(seed);
        let enter = ServerMessage::EnterWorld {
            zone: 14,
            position: [0.0; 3],
            heading: 0.0,
            character: Box::new(character()),
            tick,
            tick_rate: 20,
            time_of_day: 12.0,
            entity: 1,
        };
        front.observe_hud(&enter, None);
        let hud = front.hud.as_mut().unwrap();
        [hud.random.next(), hud.random.next(), hud.random.next()]
    }

    /// A runtime entering the world (`EnterWorld`, then the world screen) in `zone`, with `profile/hud.toml` holding
    /// `values` when given. Zone 14 has a map and zone 15 has none; `hp_bar` holds the location group.
    fn minimap_front(values: Option<&str>, zone: u16) -> FrontRuntime {
        use cs_formats::table::{KeyRef, Lookup, Table, source};
        use cs_profile::{MANIFEST_ID, MemorySource};

        use crate::{
            front::{
                messages::{CharacterState, CharacterSummary},
                screens::world::WorldPlayer,
            },
            world::entities::WorldEntities,
        };

        let schemas = engine_tables().unwrap();
        let mut files = MemorySource::new()
            .with(
                MANIFEST_ID,
                format!(
                    "name='minimap-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=[{}]",
                    if values.is_some() { "'hud'" } else { "" }
                ),
            )
            .with(
                cs_formats::layout::registry::ASSET_ID,
                "[hp_bar]\nlayout='ui/hp_bar.cslayout'\n[minimap]\nlayout='ui/minimap.cslayout'\n",
            );
        if let Some(values) = values {
            files = files.with("profile/hud.toml", values);
        }
        let profile = Profile::load(&files, &profile_schema().unwrap(), &schemas).unwrap();
        let mut content = FrontContent::empty(profile.clone()).unwrap();
        for (name, children) in [
            (
                "hp_bar",
                "[[root.children]]\nid='group_minimap'\nkind='window'\nrect=[0,40,200,60]\n",
            ),
            ("minimap", ""),
        ] {
            let layout = format!(
                "format=1\ndesign_size=[800,600]\n[root]\nid='root'\nkind='window'\nrect=[0,0,200,{}]\n{children}",
                if name == "hp_bar" { 60 } else { 200 }
            );
            content.layouts.insert(
                format!("ui/{name}.cslayout"),
                cs_formats::layout::read(layout.as_bytes()).unwrap(),
            );
        }
        let zones = schemas.get(ZONES).unwrap();
        let compiled = source::compile_with_schema(
            zones,
            "tables/zones.toml",
            b"[[row]]\nid=14\nname='zone.mapped'\nlabel='zone.mapped'\nzone='zones/mapped.cszone'\n\
              environment='env/mapped.csenv'\nminimap='tex/mapped.ktx2'\n\
              [[row]]\nid=15\nname='zone.unmapped'\nlabel='zone.unmapped'\nzone='zones/unmapped.cszone'\n\
              environment='env/unmapped.csenv'\n",
            &|_: &str, _: KeyRef<'_>| Lookup::Found,
            &Default::default(),
        )
        .unwrap();
        content.tables.insert(
            ZONES.to_owned(),
            Table::from_bytes_expecting(&compiled.bytes, zones).unwrap(),
        );
        let port = StubConfig::default().into_port(3, "|").unwrap();
        let mut front =
            FrontRuntime::new(FrontOptions::default(), profile, Ok(content), Box::new(port)).unwrap();
        let state = CharacterState {
            summary: CharacterSummary {
                id: 1,
                name: "Fixture".into(),
                nation: 1,
                race: 1,
                class: 1,
                level: 1,
                zone,
                appearance: vec![],
                equipment: vec![],
            },
            hp: 1,
            hp_max: 1,
            mp: 0,
            mp_max: 0,
            stats: vec![],
            experience: 0,
            experience_next: 1,
            flags: 0,
            social: None,
        };
        front.screen = Screen::World;
        front.player = Some(WorldPlayer {
            zone,
            position: [0.0; 3],
            heading: 0.0,
            time_of_day: 12.0,
            tick: 0,
            tick_rate: 20,
            character: Box::new(state),
        });
        let mut entities = WorldEntities::new(&front.content.profile, zone);
        let enter = ServerMessage::EnterWorld {
            zone,
            position: [0.0; 3],
            heading: 0.0,
            character: Box::new(character()),
            tick: 0,
            tick_rate: 20,
            time_of_day: 12.0,
            entity: 1,
        };
        entities.observe(&enter, &front.content, 0.0);
        entities.observe(&ServerMessage::ZoneEntered { zone }, &front.content, 0.0);
        front.world_entities = Some(entities);
        front.observe_hud(&enter, None);
        front.enter_hud();
        front
    }

    /// (minimap shown, `hp_bar`'s location group shown).
    fn minimap_state(front: &FrontRuntime) -> (bool, bool) {
        let hud = front.hud.as_ref().unwrap();
        let tree = hud
            .windows
            .tree(&front.ui.windows, hud::WindowRole::HpBar)
            .unwrap();
        let group = tree.find(["group_minimap"]).unwrap();
        (
            hud.windows.visible(&front.ui.windows, hud::WindowRole::Minimap),
            !tree.node(group).unwrap().hidden,
        )
    }

    /// One frame's `hud.minimap` action, through the HUD's input pass.
    fn toggle_minimap(front: &mut FrontRuntime) {
        front.input.frame.actions = vec!["hud.minimap".to_owned()];
        front.hud_after_input(&mut UiFrame::default(), &mut crate::front::HeadlessPlatform);
        front.input.frame.actions.clear();
    }

    /// A zone change as the client makes it: the HUD sees `ZoneChange`, the loading screen drops the world screen's
    /// windows, and the world screen enters the HUD again.
    fn change_zone(front: &mut FrontRuntime, zone: u16) {
        front.observe_hud(
            &ServerMessage::ZoneChange {
                zone,
                position: [0.0; 3],
                heading: 0.0,
            },
            None,
        );
        for id in std::mem::take(&mut front.windows) {
            front.ui.windows.drop_window(id);
        }
        front.player.as_mut().unwrap().zone = zone;
        front.enter_hud();
    }

    /// HUD-150 (Q-1910, Q-1911): with `hud.minimap.start_visible`, world entry into a zone with a map shows the minimap
    /// through its show path, so `hp_bar`'s location group hides (HUD-026); it stays hidden when the value is false or
    /// absent, or the zone has no map. Only world entry applies it: later zone changes follow HUD-151.
    #[test]
    fn hud_150_start_visible_shows_the_minimap_at_world_entry_only() {
        let on = Some("minimap.start_visible = true");
        let mut front = minimap_front(on, 14);
        assert_eq!(minimap_state(&front), (true, false), "true, zone with a map");
        for values in [Some("minimap.start_visible = false"), None] {
            assert_eq!(
                minimap_state(&minimap_front(values, 14)),
                (false, true),
                "{values:?}"
            );
        }
        assert_eq!(
            minimap_state(&minimap_front(on, 15)),
            (false, true),
            "true, zone without a map"
        );

        // The player closes it; a zone change into a zone with a map keeps it closed (HUD-151).
        toggle_minimap(&mut front);
        assert_eq!(minimap_state(&front), (false, true), "closed by the player");
        change_zone(&mut front, 14);
        assert_eq!(
            minimap_state(&front),
            (false, true),
            "a zone change keeps it closed"
        );
        // Opened again, a zone change keeps it shown (HUD-151).
        toggle_minimap(&mut front);
        assert_eq!(minimap_state(&front), (true, false), "opened by the player");
        change_zone(&mut front, 14);
        assert_eq!(
            minimap_state(&front),
            (true, false),
            "a zone change keeps it shown"
        );

        // A mapless entry zone leaves it hidden in the next zone with a map, until the player opens it.
        let mut front = minimap_front(on, 15);
        change_zone(&mut front, 14);
        assert_eq!(
            minimap_state(&front),
            (false, true),
            "mapless entry, then a zone with a map"
        );
        toggle_minimap(&mut front);
        assert_eq!(minimap_state(&front), (true, false), "the player opens it");
    }

    /// ENG-160 (Q-2220): world entry shows exactly the shared entry set (`WindowRole::entry_set`), which the
    /// viewer's HUD preview draws by default: the windows of the set with a layout, the minimap under HUD-150.
    #[test]
    fn eng_160_q2220_world_entry_shows_the_shared_entry_set() {
        let on = Some("minimap.start_visible = true");
        for (values, zone, has_map) in [(on, 14, true), (on, 15, false), (None, 14, true)] {
            let front = minimap_front(values, zone);
            let hud = front.hud.as_ref().unwrap();
            let shown: Vec<_> = hud::WindowRole::ALL
                .iter()
                .copied()
                .filter(|role| hud.windows.visible(&front.ui.windows, *role))
                .collect();
            let expected: Vec<_> = hud::WindowRole::entry_set(&front.content.profile, has_map)
                .into_iter()
                .filter(|role| hud.windows.has_layout(&front.ui.windows, *role))
                .collect();
            assert!(!expected.is_empty(), "{values:?} {zone}");
            assert_eq!(shown, expected, "{values:?} {zone}");
        }
    }

    /// HUD-118 (Q-2057): a task-bar button with the action `input` runs its INP-030 action as one press of the
    /// action's key: `hud.minimap` toggles the minimap through the key's path on the next frame, once.
    #[test]
    fn hud_118_input_button_presses_the_action_like_its_key() {
        let mut front = minimap_front(
            Some("taskbar.buttons=[{control='btn_map',action='input',arg='hud.minimap'}]"),
            14,
        );
        let button = hud::taskbar_buttons(&front.content.profile)[0].clone();
        assert_eq!(button.action, Action::Input);
        assert_eq!(minimap_state(&front), (false, true), "hidden at entry");
        let frame = |front: &mut FrontRuntime| {
            front.run_ui(&mut crate::front::HeadlessPlatform);
            minimap_state(front)
        };
        front.hud_button(button.clone());
        assert_eq!(frame(&mut front), (true, false), "the press shows it");
        assert_eq!(frame(&mut front), (true, false), "one press only");
        front.hud_button(button);
        assert_eq!(frame(&mut front), (false, true), "a second press hides it");
    }

    /// HUD-170 (Q-2308): the own character's `Death` changes no HP on the client: the HUD's HP (as the world player's
    /// state mirrors it) and the item rules' player HP stay what the server last sent (1 at entry), and the item rules
    /// mark the character dead instead, until `Respawn` brings the server's HP and clears it.
    #[test]
    fn hud_170_q2308_death_keeps_the_hp_the_server_last_sent() {
        let mut front = minimap_front(None, 14);
        let hp = |front: &FrontRuntime| {
            let items = &front.hud.as_ref().unwrap().items.player;
            (front.world_player().unwrap().character.hp, items.hp, items.dead)
        };
        assert_eq!(hp(&front), (1, 1, false), "entered with 1 HP");
        front.observe_hud(&ServerMessage::Death { id: 1, killer: None }, None);
        assert_eq!(hp(&front), (1, 1, true), "dead, the HP as last told");
        front.observe_hud(
            &ServerMessage::Respawn {
                zone: 14,
                position: [0.0; 3],
                heading: 0.0,
                hp: 47,
                mp: 0,
            },
            None,
        );
        assert_eq!(hp(&front), (47, 47, false), "respawned with the server's HP");
    }

    /// T-ENG-03 (ENG-100): the HUD made at `EnterWorld` draws its choices from the HUD stream (2⁶³ + 2) seeded with
    /// the front end's presentation seed, not from the server's tick: the same seed gives the same choices.
    #[test]
    fn t_eng_03_the_hud_draws_from_the_presentation_seed() {
        let mut stream = Pcg32::new(31, (1 << 63) + 2);
        let expected = [stream.next(), stream.next(), stream.next()];
        assert_eq!(hud_words(31, 100), expected);
        assert_eq!(hud_words(31, 900), expected, "the tick does not seed the HUD");
        assert_ne!(hud_words(32, 100), expected, "the choices follow the seed");
    }
}
