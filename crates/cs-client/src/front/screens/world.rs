//! Local player, world controls and leaving the world.

use std::{collections::BTreeMap, ops::Range};

use cs_engine::{
    frame::WorldStep,
    scene::{
        CharacterUi, WorldCharacterDraw,
        entities::{EntityFrame, EntityScene},
    },
    stats::WorldStepTimer,
};
use cs_formats::strings::{
    StringId,
    format::{Formatter, Value},
};
use cs_platform::window::PixelSize;
use cs_profile::engine::front::{MessageBehaviour, MessageStyle};
use cs_ui::UiFrame;
use cs_world::{
    entities::{EntityStore, Kind, Life},
    movement::{MovementWorld, ZoneGeometry},
};

use crate::{
    hud::target::TargetMarker,
    session::messages::ServerMessage as WorldMessage,
    world::{
        controls::{Entry, WorldControls},
        entities::{WorldEntities, sync_links},
        pick::RenderedPicks,
    },
};

use crate::front::{
    FrontCommand, FrontRuntime, Screen, ScreenAction,
    hud_runtime::HudEffects,
    messages::{CharacterState, ClientMessage, SessionRole, SystemMessageStyle},
    roles::PostedBox,
};

use super::world_list::clicked;

/// The local player and latest simulated or authoritative placement.
#[derive(Debug, Clone, PartialEq)]
pub struct WorldPlayer {
    pub zone: u16,
    pub position: [f32; 3],
    pub heading: f32,
    pub character: Box<CharacterState>,
    pub time_of_day: f32,
    pub tick: u32,
    pub tick_rate: u16,
}

impl WorldPlayer {
    pub(in crate::front) fn sync_placement(
        &mut self,
        controls: &WorldControls,
        world: Option<&mut WorldEntities>,
    ) {
        self.position = controls.mover.position.to_array();
        self.heading = controls.mover.heading;
        if let Some(world) = world {
            if let Some(own) = world.store.own() {
                world.store.set_posture(own, controls.mover.sitting);
            }
            world.store.place_own(
                controls.mover.position,
                self.heading,
                controls.mover.mode,
                controls.animation().2,
            );
        }
    }
}

/// Log target of the developer-mode per-frame trace of the own character's animation: in developer
/// mode, the client configuration's `log.filter = "cs_client::own_animation=debug"` turns it on.
pub const OWN_ANIMATION_TRACE: &str = "cs_client::own_animation";

pub(in crate::front) struct ZoneChange {
    pub zone: u16,
    pub position: [f32; 3],
    pub heading: f32,
}

#[derive(Default)]
pub(in crate::front) struct LeavingWorld {
    pub(in crate::front) logout_expected: bool,
    close_requested: bool,
    countdown: Option<Countdown>,
    battle_until: f64,
    focus_loss_seconds: Option<u16>,
}

impl LeavingWorld {
    pub(in crate::front) fn clear_battle(&mut self) {
        self.battle_until = 0.0;
        self.focus_loss_seconds = None;
    }
}

struct Countdown {
    ends_at: f64,
    shown: u16,
}

fn remaining_seconds(ends_at: f64, now: f64) -> u16 {
    // Fixed steps are rounded to f32. Allow their rounding error at a whole-second edge.
    (ends_at - now - 0.000_001).ceil().max(0.0) as u16
}

impl FrontRuntime {
    pub fn world_player(&self) -> Option<&WorldPlayer> {
        self.player.as_ref()
    }

    /// IWN-023 (Q-2040): the world entries and zone changes so far; the inventory preview's `idle` clip restarts at
    /// each.
    pub fn preview_restarts(&self) -> u64 {
        self.preview_restarts
    }

    /// The host stops advancing zone audio and simulation once ZoneChange arrives.
    pub fn changing_world_zone(&self) -> bool {
        self.pending_zone.is_some()
    }

    pub(in crate::front) fn enter_world(&mut self) {
        self.slots.fill(None);
        self.enter_hud();
        self.enter_nqp();
        self.enter_social();
        self.enter_clan();
    }

    pub(in crate::front) fn change_world_zone(&mut self, zone: u16, position: [f32; 3], heading: f32) {
        // The server is already in-world after ZoneEntered, even when the next
        // frame has yet to dismiss Loading. It can immediately send a queued transfer.
        let entered =
            self.screen == Screen::World || self.zone_loading.as_ref().is_some_and(|state| state.entered);
        if !entered
            || self.player.is_none()
            || self.exit_code.is_some()
            || !matches!(self.pending_screen, None | Some(Screen::World))
        {
            return;
        }
        self.cancel_skill_pick();
        if let Some(controls) = &mut self.world_controls {
            controls.place(zone, position, heading, self.time.now, true);
        }
        if let Some(entities) = &mut self.world_entities {
            entities.change_zone(zone);
        }
        self.set_logout_countdown(0);
        // IWN-023 (Q-2040): a zone change restarts the inventory preview's `idle` clip.
        self.preview_restarts += 1;
        self.pending_zone = Some(ZoneChange {
            zone,
            position,
            heading,
        });
        self.pending_screen = Some(Screen::Loading);
    }

    pub(in crate::front) fn teleport_player(&mut self, position: [f32; 3], heading: f32) {
        if self.screen == Screen::World
            && self.player.is_some()
            && let Some(controls) = &mut self.world_controls
        {
            controls.teleport(position, heading, self.time.now);
            self.sync_world_placement();
        }
    }

    /// World entry (`EnterWorld`): the own character's controls and entity store.
    pub(in crate::front) fn start_world_controls(&mut self) {
        // IWN-023 (Q-2040): world entry restarts the inventory preview's `idle` clip.
        self.preview_restarts += 1;
        if let Some(player) = self.player.as_ref() {
            let entry = Entry {
                zone: player.zone,
                position: player.position,
                heading: player.heading,
                tick: player.tick,
                tick_rate: player.tick_rate,
                nation: player.character.summary.nation,
            };
            let mut controls = WorldControls::new(
                &self.content.profile,
                entry,
                self.time.now,
                self.current_setting("state.camera_view")
                    .and_then(toml::Value::as_str),
            );
            let adjustments = self
                .world_controls
                .as_ref()
                .map(|controls| controls.camera.adjustments)
                .or(self.camera_adjustments);
            if let Some(adjustments) = adjustments {
                controls.camera.adjustments = adjustments;
            }
            if let Some(id) = self
                .content
                .tables
                .get(cs_profile::engine::server::STATS)
                .and_then(|stats| {
                    stats.rows().find_map(|row| match (row.get("key"), row.key()) {
                        (
                            Some(cs_formats::table::Value::Str("move_speed")),
                            cs_formats::table::KeyRef::U32(id),
                        ) => u16::try_from(id).ok(),
                        _ => None,
                    })
                })
            {
                controls.set_move_speed_stat(id);
                for &(id, value) in &player.character.stats {
                    controls.apply_stat(id, value);
                }
            }
            let mut entities =
                WorldEntities::with_seed(&self.content.profile, player.zone, self.presentation_seed());
            // ENT-080 (Q-1584): a GM at `entities.hidden_gm_level` sees hidden enemies.
            entities.store.set_viewer(None, self.input.world.gm_level);
            let entering = self.world_entities.replace(entities).is_none();
            self.world_controls = Some(controls);
            if entering {
                // ENG-063: entering the world holds the world set's world windows' sounds.
                self.hold_layout_sounds();
            }
        }
    }

    /// Returns false when the world inbox should suppress an echo of our own motion.
    pub(in crate::front) fn observe_world_controls(&mut self, message: &WorldMessage) -> bool {
        if crate::world::client_trace::on() {
            self.trace_server_message(message);
        }
        let Some(controls) = &self.world_controls else {
            return true;
        };
        if let WorldMessage::EntityMove { id, .. } = message
            && controls.owns(*id)
        {
            return false;
        }
        self.observe_battle(message);
        if matches!(message, WorldMessage::Respawn { zone, .. } if self.player.as_ref().is_some_and(|player| player.zone != *zone))
            && let WorldMessage::Respawn {
                zone,
                position,
                heading,
                ..
            } = message
        {
            self.change_world_zone(*zone, *position, *heading);
        }
        if let Some(entities) = &mut self.world_entities
            && !entities.observe(message, &self.content, self.time.now)
        {
            return false;
        }
        if let Some(controls) = &mut self.world_controls {
            controls.observe(message, self.time.now);
            if let WorldMessage::EntityLooks { id, form, .. } = message
                && controls.owns(*id)
            {
                controls.set_form(*form, self.content.tables.get("forms"));
            }
        }
        if let Some(entities) = &mut self.world_entities {
            let attacking = entities.targeting.attacking;
            let action_playing = entities.own_action_playing(&self.content.profile);
            entities.targeting.lifecycle(
                &mut entities.selected,
                &entities.store,
                &self.content.profile,
                message,
                action_playing,
            );
            entities.prune_selection(&self.content.profile);
            if attacking
                && !entities.targeting.attacking
                && let Some(controls) = &mut self.world_controls
            {
                controls.stop_chase();
            }
            self.cursor.set_auto_attack(entities.targeting.attacking);
        }
        if !self.changing_world_zone() {
            self.sync_world_placement();
            self.update_target_bar(false);
        }
        true
    }

    /// The developer client trace: a server message that touches the target, the own facing, auto-attack, the own
    /// skills or the ammunition, as it arrives (the line holds the frame's step and time).
    fn trace_server_message(&self, message: &WorldMessage) {
        let Some(entities) = &self.world_entities else {
            return;
        };
        let own = entities.store.own();
        let mine =
            |id: &crate::session::messages::EntityId| Some(*id) == own || Some(*id) == entities.selected;
        let relevant = match message {
            WorldMessage::MoveCorrection { .. }
            | WorldMessage::Teleport { .. }
            | WorldMessage::ZoneChange { .. }
            | WorldMessage::Respawn { .. }
            | WorldMessage::SelfStats { .. }
            | WorldMessage::Cooldowns { .. }
            | WorldMessage::Inventory { .. }
            | WorldMessage::InventoryUpdate { .. }
            | WorldMessage::ItemResult { .. }
            | WorldMessage::TargetHp { .. } => true,
            WorldMessage::AttackResult { attacker, target, .. } => mine(attacker) || mine(target),
            WorldMessage::Death { id, .. }
            | WorldMessage::EntityDespawn { id, .. }
            | WorldMessage::EntitySpawn { id, .. }
            | WorldMessage::EntityState { id, .. }
            | WorldMessage::EntityAction { id, .. }
            | WorldMessage::EntityStatuses { id, .. } => mine(id),
            WorldMessage::SkillCastStart { caster, target, .. }
            | WorldMessage::SkillFire { caster, target, .. } => {
                mine(caster) || target.as_ref().is_some_and(mine)
            }
            WorldMessage::SkillEffect { caster, .. } | WorldMessage::SkillFailed { caster, .. } => {
                caster.as_ref().is_none_or(mine)
            }
            WorldMessage::SkillInterrupted { caster, .. } => mine(caster),
            _ => false,
        };
        if relevant {
            let mut text = format!("{message:?}");
            if text.len() > 600 {
                let cut = (0..=600).rev().find(|&at| text.is_char_boundary(at)).unwrap_or(0);
                text.truncate(cut);
                text.push_str(" ...");
            }
            crate::world::client_trace::line("recv", format_args!("{text}"));
        }
    }

    /// The active world session's entity and interest state, available during zone loading.
    pub fn world_entities(&self) -> Option<&EntityStore> {
        self.world_entities.as_ref().map(|entities| &entities.store)
    }

    /// Gives a headless scene host access to the same animation store as the rendered scene.
    pub fn world_entities_mut(&mut self) -> Option<&mut EntityStore> {
        self.world_entities.as_mut().map(|entities| &mut entities.store)
    }

    pub fn world_controls(&self) -> Option<&WorldControls> {
        self.world_controls.as_ref()
    }

    pub fn set_world_free_camera(&mut self, enabled: bool) {
        let gm = self.world_gm();
        if let Some(controls) = &mut self.world_controls {
            controls.camera.set_free(enabled, gm);
            self.input.world.free_camera = controls.camera.is_free();
        }
    }

    pub(crate) fn sync_world_placement(&mut self) {
        if let (Some(player), Some(controls)) = (&mut self.player, &self.world_controls) {
            player.sync_placement(controls, self.world_entities.as_mut());
        }
    }

    pub(crate) fn ground_world_placement(
        &mut self,
        zone: u32,
        world: &(impl MovementWorld + ?Sized),
        terrain_loaded: bool,
    ) {
        if let Some(controls) = &mut self.world_controls
            && u32::from(controls.zone()) == zone
            && controls.ground_placement(world, self.time.now, terrain_loaded)
        {
            if let Some(target) = &mut self.pending_zone {
                target.position[1] = controls.mover.position.y;
            } else {
                self.sync_world_placement();
            }
        }
    }

    fn observe_battle(&mut self, message: &WorldMessage) {
        if let WorldMessage::AttackResult { attacker, target, .. } = message
            && self
                .world_controls
                .as_ref()
                .is_some_and(|controls| controls.owns(*attacker) || controls.owns(*target))
        {
            let duration = self.content.profile.float("controls.battle_time").unwrap_or(10.0);
            self.leaving_world.battle_until = self.time.now + duration;
            if self.leaving_world.focus_loss_seconds.take().is_some() {
                self.focus_exit_line("exit_cancelled", &[]);
            }
        }
    }

    pub(in crate::front) fn request_focus_loss_exit(&mut self) {
        self.commands.push(FrontCommand::SaveHotkeys);
        let seconds = remaining_seconds(self.leaving_world.battle_until, self.time.now);
        if seconds == 0 {
            self.quit();
        } else if self.leaving_world.focus_loss_seconds.is_none() {
            self.leaving_world.focus_loss_seconds = Some(seconds);
            self.focus_exit_line("exit_in_battle", &[]);
            self.focus_exit_seconds(seconds);
        }
    }

    pub(in crate::front) fn tick_focus_loss_exit(&mut self) {
        let Some(previous) = self.leaving_world.focus_loss_seconds else {
            return;
        };
        let seconds = remaining_seconds(self.leaving_world.battle_until, self.time.now);
        self.leaving_world.focus_loss_seconds = Some(seconds);
        for left in (seconds..previous).rev() {
            self.focus_exit_seconds(left);
        }
        if seconds == 0 {
            self.quit();
        }
    }

    fn focus_exit_seconds(&mut self, seconds: u16) {
        self.focus_exit_line("exit_countdown", &[("seconds", Value::UInt(u64::from(seconds)))]);
    }

    fn focus_exit_line(&mut self, role: &str, args: &[(&str, Value<'_>)]) {
        if let Some(line) = cs_profile::engine::controls::message(&self.content.profile, role) {
            self.hud_line(
                self.content.format(&self.options.language, &line.text, args),
                line.colour,
            );
        }
    }

    pub(in crate::front) fn receive_logout_countdown(&mut self, seconds: u16) {
        if seconds == 0 {
            if self.leaving_world.close_requested {
                self.quit();
                return;
            }
            self.leaving_world.logout_expected = false;
            self.hud_logout_cancelled();
        }
        self.set_logout_countdown(seconds);
    }

    pub(in crate::front) fn set_logout_countdown(&mut self, seconds: u16) {
        self.leaving_world.countdown = (seconds > 0).then_some(Countdown {
            ends_at: self.time.now + f64::from(seconds),
            shown: seconds,
        });
        if seconds > 0 {
            self.post_countdown(seconds);
        } else {
            self.close_box("logout.countdown");
        }
    }

    pub(in crate::front) fn tick_logout_countdown(&mut self) {
        if let Some(countdown) = &mut self.leaving_world.countdown {
            let seconds = remaining_seconds(countdown.ends_at, self.time.now);
            if seconds != countdown.shown {
                countdown.shown = seconds;
                self.post_countdown(seconds);
            }
        }
    }

    fn post_countdown(&mut self, seconds: u16) {
        self.close_box("logout.countdown");
        self.post_box(
            "logout.countdown",
            &[("seconds", Value::UInt(u64::from(seconds)))],
        );
    }

    pub(in crate::front) fn system_message(
        &mut self,
        id: StringId,
        args: &[String],
        style: SystemMessageStyle,
    ) {
        if style != SystemMessageStyle::Box && self.screen != Screen::World {
            return;
        }
        let resolved = self.content.strings.resolve(&self.options.language, id.as_str());
        // The wire carries positional values, bound to the names the key declares (Q-1721).
        let mut values = crate::hud::arguments::Positional::new(
            &self.content.profile,
            &self.content.strings,
            id.as_str(),
            args,
        );
        let text = Formatter::new(resolved.language).format(&resolved.text, |name| {
            values
                .get(name)
                .map(|value| Value::Text(self.content.strings.argument(&self.options.language, value)))
        });
        if style == SystemMessageStyle::Box {
            self.post_resolved_box(PostedBox {
                role: "system.message".into(),
                text_id: id.as_str().to_owned(),
                title_id: None,
                text,
                title: None,
                style: MessageStyle::Ok,
                behaviour: MessageBehaviour::None,
            });
        } else {
            match style {
                SystemMessageStyle::Chat => self.hud_system_line(text.clone()),
                SystemMessageStyle::Banner => self.hud_system_banner(text.clone(), &id, args),
                SystemMessageStyle::Box => {}
            }
            self.world_messages.push((style, text));
        }
    }

    /// Delivers world-only system messages to the host's chat and banner presentation.
    pub fn take_world_messages(&mut self) -> Vec<(SystemMessageStyle, String)> {
        std::mem::take(&mut self.world_messages)
    }

    pub(in crate::front) fn close_world(&mut self, open_exit_menu: bool) {
        let menu_shown = self
            .ui
            .windows
            .visible()
            .any(|(_, window)| window.name() == "exit_menu");
        if open_exit_menu
            && !self.leaving_world.logout_expected
            && !menu_shown
            && self
                .content
                .profile
                .front_data()
                .windows
                .contains_key("exit_menu")
            && self.exit_menu_action(ScreenAction::ExitMenuOpen)
        {
            return;
        }
        self.exit_menu = false;
        self.close_window("exit_menu");
        if self.world_connected {
            self.leaving_world.close_requested = true;
            self.request_logout();
        } else {
            self.quit();
        }
    }

    pub(in crate::front) fn exit_menu_action(&mut self, action: ScreenAction) -> bool {
        use ScreenAction::*;

        if action == ExitMenuOpen {
            // HUD-118: the `exit` action sends `Logout` when the profile has no `exit_menu` window (the window
            // manager would otherwise open an empty, invisible one).
            if !self
                .content
                .profile
                .front_data()
                .windows
                .contains_key("exit_menu")
            {
                if self.world_connected {
                    self.request_logout();
                }
                return true;
            }
            self.leave_social_room();
            self.exit_menu = self.open_window("exit_menu", false, false).is_some_and(|window| {
                if let Some(chat) = self.ui.windows.named_window("chat") {
                    self.ui.windows.stack_below(window, chat);
                }
                if let Some(tree) = self.ui.windows.window_mut(window).map(|window| &mut window.tree) {
                    let lookup = crate::hud::windows::Lookup::new(
                        &self.content.profile,
                        cs_profile::engine::hud::WindowRole::ExitMenu,
                        tree,
                        None,
                    );
                    if let Some(header) = lookup.find_text(tree, "text_title") {
                        tree.set_hidden(header, true);
                    }
                }
                true
            });
            return self.exit_menu;
        }
        if !self.exit_menu {
            return false;
        }
        self.exit_menu = false;
        self.close_window("exit_menu");
        match action {
            ExitMenuReturnToCharacterSelect => self.return_to_character_select(),
            ExitMenuLogout => self.request_logout(),
            ExitMenuOptions => self.open_exit_menu_options(),
            _ => {}
        }
        true
    }

    /// Asks the world server to return to character selection and shows it, waiting there for `CharacterList`
    /// (GST-195). Leaving the world drops the world and zone sets (ENG-076). The exit menu's return and a zone that
    /// failed to load (ZON-091) both take this path. A first zone that failed in `entering` was never entered, so the
    /// list shown before `EnterWorld` is dropped here too: selection shows only the list that answers.
    pub(in crate::front) fn return_to_character_select(&mut self) {
        let _ = self.queue_front(SessionRole::World, ClientMessage::ReturnToCharacterSelect);
        self.slots.fill(None);
        self.select.has_list = false;
        self.request_screen(Screen::CharacterSelect);
    }

    pub(crate) fn request_logout(&mut self) {
        if !self.leaving_world.logout_expected {
            self.close_stall_before_exit();
            self.leaving_world.logout_expected = true;
            let _ = self.queue_front(SessionRole::World, ClientMessage::Logout);
        }
    }

    fn open_exit_menu_options(&mut self) {
        let name = self.settings.for_trigger("exit_menu").map(str::to_owned);
        let opened = name.is_some_and(|name| {
            if self.open_settings_window(&name) {
                return true;
            }
            // The exit menu also supports a destination declared without a layout.
            let layoutless = self
                .ui
                .windows
                .named_window(&name)
                .and_then(|id| self.ui.windows.window(id))
                .is_some_and(|window| window.layout_asset().is_none());
            layoutless
                && self.open_window(&name, true, false).is_some_and(|id| {
                    self.ui.windows.focus(id);
                    true
                })
        });
        if opened {
            self.commands.push(FrontCommand::OpenExitMenuOptions);
        } else {
            self.commands.push(FrontCommand::OpenOptions);
        }
    }

    pub(in crate::front) fn exit_menu_input(&mut self, frame: &UiFrame) {
        if self.screen != Screen::World || !self.exit_menu {
            return;
        }
        let Some(tree) = self
            .ui
            .windows
            .named_window("exit_menu")
            .and_then(|id| self.ui.windows.window(id))
            .map(|window| &window.tree)
        else {
            return;
        };
        let bindings = cs_profile::engine::ui_bindings::hud::exit_menu_for_nation(
            &crate::hud::windows::BindingTree(tree),
            &self.content.profile,
            tree.nation().unwrap_or_else(|| self.default_nation()),
        )
        .controls();
        let action = [
            ("btn_chr", ScreenAction::ExitMenuReturnToCharacterSelect),
            ("btn_exit", ScreenAction::ExitMenuLogout),
            ("btn_cancel", ScreenAction::ExitMenuCancel),
            ("btn_option", ScreenAction::ExitMenuOptions),
        ]
        .into_iter()
        .find_map(|(control, action)| clicked(frame, *bindings.get(control)?).then_some(action));
        if let Some(action) = action {
            self.queue_action(action);
        }
    }

    pub fn front_music_playing(&self) -> bool {
        self.front_audio.music_playing(&self.audio.mixer)
    }
}

/// A loaded zone and its local player for a renderer that hosts the front runtime.
#[derive(Debug)]
pub struct PlaceholderWorld {
    scene: cs_engine::scene::WorldScene,
    entities: EntityScene,
    own_entity: Option<u32>,
    character_draw: Option<WorldCharacterDraw>,
    selected_entity: Option<u32>,
    camera: cs_engine::scene::camera::Camera,
    npc_other_nation_only: bool,
    draw_player: bool,
    entity_elapsed: std::time::Duration,
    marker_asset: Option<String>,
    target_marker: TargetMarker,
    aim_effects: crate::world::pick::AimEffects,
    skill_effects: crate::skills::cast::SkillEffects,
    /// The move marker's effect in the scene and the serial of the marker it shows.
    marker: Option<(u64, u32)>,
    hud_effects: HudEffects,
    war_markers: crate::m12::event_marks::MarkerEffects,
    stall_models: crate::m13::stall_display::StallModels,
    hide_other_characters: bool,
    /// HUD-014 (Q-2034): this frame's view for world-space text, without REN-028's pixel-centre shift.
    hud_text_view: Option<cs_render::hud::world_text::View>,
    /// REF-033: this frame's view as drawn, with REN-028's pixel-centre shift, for the points a replay presses: a
    /// press must land on what is drawn there (REN-028: picking uses the projection as drawn).
    #[cfg(feature = "dev")]
    drawn_view: Option<cs_render::hud::world_text::View>,
    /// The serial of the last server time the environment applied (ENV-003).
    clock_serial: Option<u64>,
    /// A developer session set the hour itself and keeps its own clock and weather.
    session_clock: bool,
    /// The textures zone entry requested, with their manifest sizes, for the loading screen to wait for (ENG-077).
    zone_textures: Vec<(cs_render::TextureAsset, u64)>,
    /// Times F6's sub-steps and keeps their order (ENG-011, ENG-111).
    steps: WorldStepTimer,
    /// The meshes zone entry requested, with their manifest sizes, for the loading screen to wait for (ENG-077).
    zone_meshes: Vec<(cs_render::mesh::MeshHandle, u64)>,
    /// Q-2023 (REF-030): a capture replay on its virtual clock finishes every texture and mesh the update asked for
    /// before the entities look at their outfits' and before the frame is drawn.
    #[cfg(feature = "dev")]
    settle_loads: bool,
    /// Q-2023: what the replay step diagnostic last told of the world's loads.
    #[cfg(feature = "dev")]
    load_log: crate::capture::load_log::LoadLog,
    /// Test builds only: called after each sub-step, to record what it changed (T-ENG-01).
    #[cfg(test)]
    pub(crate) step_probe: Option<StepProbe>,
}

/// A test's recorder of the world tick, called with each sub-step as it ends (T-ENG-01).
#[cfg(test)]
pub(crate) struct StepProbe(pub(crate) Box<StepRecorder>);

#[cfg(test)]
pub(crate) type StepRecorder = dyn FnMut(WorldStep, &mut PlaceholderWorld, &FrontRuntime);

#[cfg(test)]
impl std::fmt::Debug for StepProbe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StepProbe")
    }
}

/// Each recorded asset once, in asset ID order, with its manifest size (ENG-072's weight; 0 when unknown).
fn with_manifest_sizes<T>(
    resolver: &cs_pack_core::Resolver,
    recorded: Vec<T>,
    id: impl Fn(&T) -> &cs_pack_core::AssetId,
) -> Vec<(T, u64)> {
    let mut assets = std::collections::BTreeMap::new();
    for asset in recorded {
        let manifest = resolver.get(id(&asset)).map_or(0, |entry| entry.entry().size);
        assets.entry(id(&asset).clone()).or_insert((asset, manifest));
    }
    assets.into_values().collect()
}

impl PlaceholderWorld {
    /// Developer mode only: one debug line a frame under [`OWN_ANIMATION_TRACE`] with the own
    /// character's animation (clip, frame, rate, layers) and what drives it (cast lock, mover), so a
    /// playtest log shows what restarted a clip (SKC-050, ENT-050 to ENT-058, INP-088).
    fn trace_own_animation(&self, front: &FrontRuntime) {
        if !front.options.startup.developer
            || !tracing::enabled!(target: OWN_ANIMATION_TRACE, tracing::Level::DEBUG)
        {
            return;
        }
        let (Some(id), Some(store), Some(controls)) =
            (self.own_entity, front.world_entities(), front.world_controls())
        else {
            return;
        };
        let Some(entity) = store.get(id) else { return };
        let (base, overlay) = entity.animation_layers();
        let character = self.entities.character(id);
        let clip = character.map(cs_engine::scene::character::Character::main);
        let clip_name = character
            .zip(clip)
            .and_then(|(character, clip)| character.clips().get(clip))
            .map(|clip| clip.name.as_str());
        let (frame, loops) = character
            .map(cs_engine::scene::character::Character::main_frame)
            .unzip();
        tracing::debug!(
            target: OWN_ANIMATION_TRACE,
            now = front.front_time().now,
            clip = ?clip,
            clip_name = ?clip_name,
            frame = ?frame,
            loops = ?loops,
            rate = entity.motion.displayed.animation_rate,
            displayed = ?entity.motion.displayed.movement,
            base = ?base,
            overlay = ?overlay,
            cast_lock = controls.mover.locks.casting,
            busy_through_action = front.content.profile.bool("skills.busy_through_action") == Some(true),
            mover = ?controls.mover.mode,
            auto_run = controls.mover.auto_run,
            "own animation"
        );
    }

    /// Camera used to render the current world frame.
    pub fn camera(&self) -> &cs_engine::scene::camera::Camera {
        &self.camera
    }

    #[cfg(feature = "dev")]
    pub(crate) fn entity_clips(&self, id: u32) -> Option<(usize, Option<usize>)> {
        self.entities.active_clips(id)
    }

    /// Test builds only: the views this frame's HUD step left, the world-text view (HUD-014) then the drawn view
    /// (REF-033's presses), and the world's 3D camera as drawn with `profile`'s pixel-centre shift (REN-028).
    #[cfg(all(test, feature = "dev", feature = "gpu"))]
    pub(crate) fn frame_views(
        &self,
        size: PixelSize,
        profile: &cs_profile::Profile,
    ) -> (
        Option<cs_render::hud::world_text::View>,
        Option<cs_render::hud::world_text::View>,
        Option<cs_render::shading::Camera>,
    ) {
        let camera = self.scene.render_camera(&self.camera, size, profile).ok();
        (self.hud_text_view, self.drawn_view, camera)
    }

    #[cfg(feature = "dev")]
    pub(crate) fn session_entity_point(&self, entity: &cs_world::entities::Entity) -> Option<[f32; 2]> {
        if self.hide_other_characters && Some(entity.id) != self.own_entity {
            return None;
        }
        let view = self.drawn_view?;
        // REF-033 (ENT-120, INP-051): a linked character is pressed through its zone object.
        if let Some(event) = entity.zone_object {
            return crate::world::pick::linked_object_point(view, self.scene.zone_objects(), event);
        }
        visible_entity_point(view, entity.motion.displayed.position, entity.traits.height)
    }

    /// Q-2210 (REF-020A): the window point where a replay step acts on the zone object `event` at `near`, the zone
    /// object an `object` placement names, as last drawn ([`crate::world::pick::object_shape_point`]); None when no
    /// shape of `event` was drawn in view.
    #[cfg(feature = "dev")]
    pub(crate) fn session_object_point(&self, event: u32, near: [f32; 3]) -> Option<[f32; 2]> {
        crate::world::pick::object_shape_point(
            self.drawn_view?,
            self.scene.zone_objects(),
            event,
            cs_world::movement::Vec3::from_array(near),
        )
    }

    /// TST-042: a window point where a left press selects the character `id` in the world's pick, as last drawn
    /// and with the camera and window `size` the next input step casts its press with; `window_at` names the UI
    /// window that would take a press at a point, which is then skipped. None when the character was not drawn at
    /// the last draw (hidden, outside the view or culled by its detail levels), or outside the world.
    #[cfg(feature = "dev")]
    pub(crate) fn session_entity_press_point(
        &mut self,
        front: &FrontRuntime,
        id: u32,
        size: PixelSize,
        window_at: impl FnMut(cs_platform::input::CursorPosition) -> Option<String>,
    ) -> Option<crate::front::pick::press_point::PressPointSearch> {
        if self.hide_other_characters && Some(id) != self.own_entity {
            return None;
        }
        let press = front.world_press(&self.camera, size)?;
        let entity = press.entities.store.get(id)?;
        let mut picks = RenderedPicks {
            entities: &mut self.entities,
            scene: &self.scene,
            camera: &self.camera,
        };
        let bounds = picks.drawn_bounds(entity)?;
        Some(press.search(&mut picks, id, bounds, window_at))
    }

    /// REF-035 (Q-1993): the developer facing fit draws the character `id` at `heading` (CS radians) from the next
    /// draw on by turning its drawn placement alone; its entity, animation and effects are left as they are, and the
    /// next tick's presentation (F6.3) places it from its entity again. Returns the heading it was drawn at; None
    /// when the character is not drawn.
    #[cfg(feature = "dev")]
    pub(crate) fn session_draw_heading(&mut self, id: u32, heading: f32) -> Option<f32> {
        self.entities
            .with_draws_and_ids(None, true, None, |objects, _, _, ids| {
                let index = ids.iter().position(|&drawn| drawn == id)?;
                let placement = &mut objects.get_mut(index)?.placement;
                Some(std::mem::replace(&mut placement.heading, heading))
            })
    }

    /// Q-2029 (REF-035): the main controller of entity `id`'s loaded character, as last updated or drawn.
    #[cfg(feature = "dev")]
    pub(crate) fn session_main(&self, id: u32) -> Option<cs_world::animation::Controller> {
        self.entities.main_controller(id)
    }

    /// Q-2029 (REF-035): draws entity `id`'s loaded character with `main` as its main controller from the next draw
    /// until its next update; returns the controller replaced, `None` while only a placeholder stands in.
    #[cfg(feature = "dev")]
    pub(crate) fn session_draw_main(
        &mut self,
        id: u32,
        main: cs_world::animation::Controller,
    ) -> Option<cs_engine::assets::Result<cs_world::animation::Controller>> {
        self.entities.replace_main(id, main)
    }

    /// REF-020A (Q-1802): the entered zone's weather presets and whether a zone weather lock holds them, for the
    /// clear weather a replay sets. Changes nothing.
    #[cfg(feature = "dev")]
    pub(crate) fn session_weather_presets(
        &mut self,
    ) -> cs_engine::assets::Result<(Vec<cs_formats::environment::Preset>, bool)> {
        let mut presets = (Vec::new(), false);
        self.scene.edit_controls(|_, state| {
            presets = (state.presets.to_vec(), state.weather_locked);
            cs_engine::scene::WorldControlEdits::default()
        })?;
        Ok(presets)
    }

    #[cfg(feature = "dev")]
    pub(crate) fn session_environment(
        &mut self,
        hour: Option<f64>,
        weather: Option<cs_world::environment::WeatherState>,
    ) -> cs_engine::assets::Result<()> {
        self.session_clock |= hour.is_some();
        self.scene
            .edit_controls(|_, state| cs_engine::scene::WorldControlEdits {
                hour: hour.filter(|_| !state.clock_locked),
                weather,
                ..Default::default()
            })
    }

    /// REF-030 `[session.start]` (Q-1880): a replay fixes both cloud UV sets' offsets at its t = 0 and restarts their
    /// scroll accumulator (ENV-043); the game never sets them.
    #[cfg(feature = "dev")]
    pub(crate) fn session_cloud_offsets(&mut self, offsets: [[f64; 2]; 2]) {
        self.scene.set_cloud_offsets(offsets);
    }

    /// REF-030 `[session.start]` (Q-2071): a replay sets every object effect's time at its t = 0 (each built again and
    /// run so long, seen from the world's camera), and its fit sets them at each time it tries; the game never does.
    #[cfg(feature = "dev")]
    pub(crate) fn session_object_effect_times(
        &mut self,
        profile: &cs_profile::Profile,
        size: PixelSize,
        time: impl FnMut(usize) -> Option<f32>,
        step: f32,
    ) -> cs_engine::assets::Result<()> {
        self.scene
            .restart_object_effects(size, profile, &self.camera, time, step)
    }

    /// Q-2071 (REF-035): the object effect time fit runs the object effects it picks on by its step.
    #[cfg(feature = "dev")]
    pub(crate) fn session_advance_object_effects(
        &mut self,
        profile: &cs_profile::Profile,
        size: PixelSize,
        advance: impl FnMut(usize) -> bool,
        seconds: f32,
        step: f32,
    ) -> cs_engine::assets::Result<()> {
        self.scene
            .advance_object_effects(size, profile, &self.camera, advance, seconds, step)
    }

    /// Q-2071: the object effects by their object's index, with the seconds each has run.
    #[cfg(feature = "dev")]
    pub(crate) fn session_object_effect_clocks(&self) -> Vec<(usize, f32)> {
        self.scene.object_effect_clocks()
    }

    /// ENV-043: both cloud UV sets' offsets as they stand.
    #[cfg(all(test, feature = "dev", feature = "gpu"))]
    pub(crate) fn cloud_offsets(&self) -> [[f64; 2]; 2] {
        self.scene.cloud_offsets()
    }

    /// Q-2037 (REF-033): the zone's world scene, whose sky a capture replay's `[[cloud_phase]]` sets.
    #[cfg(feature = "dev")]
    pub(crate) fn session_sky(&self) -> &cs_engine::scene::WorldScene {
        &self.scene
    }

    /// [`Self::session_sky`], to change.
    #[cfg(feature = "dev")]
    pub(crate) fn session_sky_mut(&mut self) -> &mut cs_engine::scene::WorldScene {
        &mut self.scene
    }

    pub(crate) fn zone(&self) -> u32 {
        self.scene.id()
    }

    pub(crate) fn movement_geometry(&self) -> ZoneGeometry<'_> {
        self.scene
            .movement_geometry(self.camera.eye(), &[], self.npc_other_nation_only)
    }

    pub fn load_zone(
        player: &WorldPlayer,
        assets: &mut cs_engine::assets::Assets,
        options: cs_render::RenderOptions,
        size: cs_platform::window::PixelSize,
        video: cs_engine::front_scene::SelectVideo,
    ) -> cs_engine::assets::Result<Option<Self>> {
        Self::load_zone_with(player, assets, options, size, video, None, None)
    }

    /// [`Self::load_zone`] with the world set (ENG-063): the zone's effects take the effect table and its `preload`
    /// rows from the set's preloaded effects, loaded on the first loading screen after entering the world (FXR-100,
    /// ENG-067), and its entities take ENT-023's placeholder from the set, which reads and builds it at the first
    /// zone entry and holds it until the world is left. Without a world set the scene reads its placeholder itself.
    ///
    /// `settled` is a capture replay's load pool on its virtual clock (Q-2023, REF-030): the entities' outfit loads
    /// run on it, which the replay waits for at each step boundary, and each update finishes the textures and meshes
    /// it asked for. `None` in play.
    pub fn load_zone_with(
        player: &WorldPlayer,
        assets: &mut cs_engine::assets::Assets,
        options: cs_render::RenderOptions,
        size: cs_platform::window::PixelSize,
        video: cs_engine::front_scene::SelectVideo,
        world: Option<&mut cs_engine::sets::WorldSet>,
        settled: Option<cs_engine::tasks::TaskSender>,
    ) -> cs_engine::assets::Result<Option<Self>> {
        let Some(zones) = cs_engine::scene::zones_for_release(&assets.resolver, &assets.profile)? else {
            return Ok(None);
        };
        // ENG-077: every texture and mesh zone entry asks for (terrain, objects, environment, preloads, effects,
        // markers, and the entity placeholder at the first zone) is recorded, so the loading screen holds `ZoneReady` until each is resident or failed.
        assets.textures.start_recording();
        assets.start_mesh_recording();
        // ENG-067, ENG-075: the zone set, its textures and meshes, is requested `blocking`, which the loading screen
        // waits for.
        let world = assets.with_request_class(cs_engine::tasks::TaskClass::Blocking, |assets| {
            Self::enter_zone(player, &zones, assets, (options, size, video), world, settled)
        });
        let textures = assets.textures.finish_recording();
        let meshes = assets.finish_mesh_recording();
        let mut world = world?;
        let resolver = &assets.resolver;
        world.zone_textures = with_manifest_sizes(resolver, textures, |texture| texture.id());
        world.zone_meshes = with_manifest_sizes(resolver, meshes, |mesh| mesh.id());
        Ok(Some(world))
    }

    /// Hands over the textures zone entry requested, with their manifest sizes (ENG-077); empty afterwards.
    pub fn take_zone_textures(&mut self) -> Vec<(cs_render::TextureAsset, u64)> {
        std::mem::take(&mut self.zone_textures)
    }

    /// Hands over the meshes zone entry requested, with their manifest sizes (ENG-077); empty afterwards.
    pub fn take_zone_meshes(&mut self) -> Vec<(cs_render::mesh::MeshHandle, u64)> {
        std::mem::take(&mut self.zone_meshes)
    }

    fn enter_zone(
        player: &WorldPlayer,
        zones: &cs_world::zone::Zones,
        assets: &mut cs_engine::assets::Assets,
        (options, size, video): (
            cs_render::RenderOptions,
            cs_platform::window::PixelSize,
            cs_engine::front_scene::SelectVideo,
        ),
        world: Option<&mut cs_engine::sets::WorldSet>,
        settled: Option<cs_engine::tasks::TaskSender>,
    ) -> cs_engine::assets::Result<Self> {
        use cs_engine::scene::{WorldEntry, WorldScene, camera::Camera};

        let zone = u32::from(player.zone);
        let mut camera = Camera::default();
        let mut scene = None;
        WorldScene::enter(
            &mut scene,
            zones,
            zone,
            assets,
            &mut camera,
            WorldEntry {
                options,
                size,
                preserve_camera: false,
                capture: None,
                objects: &[],
            },
        )?;
        let mut scene = scene.ok_or("the placeholder world did not load")?;
        // AUD-001: every world sound plays on the client's one output mixer.
        scene.use_host_mixer();
        // ENG-041, ENG-067: effects first used in play load on the client's worker pool.
        scene.use_host_pool();
        if let Some(preload) = world.as_ref().and_then(|world| world.effects()) {
            scene.use_effect_preload(preload);
        }
        scene.set_audio_nation(player.character.summary.nation);
        // WRN-001: the view distance applies on entering the zone and every frame after.
        scene.apply_video(video);
        let marker_id = assets
            .profile
            .profile
            .int("controls.move_marker")
            .and_then(|id| u32::try_from(id).ok())
            .filter(|&id| id != 0);
        let marker_asset = match marker_id {
            Some(id) => scene.effects_mut().load_ground_marker(assets, id)?,
            None => None,
        };
        let target_marker = TargetMarker::load(assets)?;
        // ENT-023, ENG-067: the entity placeholder is the world set's, `blocking` at zone entry.
        // Q-2023: a replay on its virtual clock runs the outfit loads on its own pool, which it waits for; the rest of
        // the zone keeps the host's.
        #[cfg(feature = "dev")]
        let settle_loads = settled.is_some();
        let host_tasks = match settled {
            Some(settled) => assets.tasks.replace(settled),
            None => assets.tasks.clone(),
        };
        let entities = match world {
            Some(world) => {
                let placeholder = world.placeholder(assets);
                EntityScene::with_world_placeholder(assets, placeholder)
            }
            None => EntityScene::new(assets),
        };
        assets.tasks = host_tasks;
        Ok(Self {
            scene,
            entities,
            own_entity: None,
            character_draw: None,
            selected_entity: None,
            camera,
            npc_other_nation_only: zones.get(zone).is_some_and(|row| row.npc_collision == 1),
            draw_player: true,
            entity_elapsed: std::time::Duration::ZERO,
            marker_asset,
            target_marker,
            aim_effects: Default::default(),
            skill_effects: Default::default(),
            marker: None,
            hud_effects: Default::default(),
            war_markers: Default::default(),
            stall_models: Default::default(),
            hide_other_characters: false,
            hud_text_view: None,
            #[cfg(feature = "dev")]
            drawn_view: None,
            clock_serial: None,
            session_clock: false,
            zone_textures: Vec::new(),
            steps: WorldStepTimer::default(),
            zone_meshes: Vec::new(),
            #[cfg(feature = "dev")]
            settle_loads,
            #[cfg(feature = "dev")]
            load_log: crate::capture::load_log::LoadLog::default(),
            #[cfg(test)]
            step_probe: None,
        })
    }

    /// F6 on the world screen (ENG-011): the six sub-steps in order, each timed for the frame statistics (ENG-111,
    /// ENG-121). Whatever a sub-step creates is first updated by the next sub-step that handles its kind: later in
    /// this tick, or in the next one (ENG-012).
    pub fn tick(
        &mut self,
        front: &mut FrontRuntime,
        assets: &mut cs_engine::assets::Assets,
        size: PixelSize,
    ) -> cs_engine::assets::Result<()> {
        self.steps.start();
        // ENG-070, ENG-071: the tick's loads stream; an effect, texture or mesh first used here is requested
        // without waiting and draws its placeholder, or nothing, until the host's per-frame uploads make it resident.
        let result = assets.with_streamed_loads(|assets| self.run_steps(front, assets, size));
        // Q-2023: a replay on its virtual clock draws what the update asked for, however long it takes to load.
        #[cfg(feature = "dev")]
        let result = result.and_then(|()| self.finish_loads(assets));
        #[cfg(feature = "dev")]
        self.log_loads(front, assets);
        front.record_world_steps(&self.steps.finish());
        // ENG-121: counting the effects walks their instances, so it is sampled with the gauges.
        if front.stats_gauges_due() {
            front.record_effect_stats(self.scene.effect_counts());
        }
        result
    }

    /// The sub-steps the last tick ran, in the order it ran them, each with its CPU time (ENG-011, ENG-111).
    pub fn world_steps(&self) -> &[(WorldStep, std::time::Duration)] {
        self.steps.ran()
    }

    fn run_steps(
        &mut self,
        front: &mut FrontRuntime,
        assets: &mut cs_engine::assets::Assets,
        size: PixelSize,
    ) -> cs_engine::assets::Result<()> {
        // F6.1: world input handlers, the local player's movement and its reports (INP-020 to INP-098), after the
        // frame's bookkeeping: hostility areas, the server time, outfits and object links that input reads.
        self.steps.begin(WorldStep::Player);
        if let Ok(zone) = u16::try_from(self.scene.id()) {
            front.bind_hostility_areas(zone, &self.scene.zone_asset().areas);
        }
        let now = front.front_time().now;
        let dt = front.front_time().dt;
        let step = std::time::Duration::from_secs_f32(dt);
        self.apply_server_time(front);
        if let Some(entities) = &mut front.world_entities {
            self.entities.prepare_outfits(&mut entities.store, assets, now);
        }
        // Q-2023: the outfits just taken are drawn from this frame in a replay on its virtual clock, as fast as their
        // textures may load.
        #[cfg(feature = "dev")]
        self.finish_loads(assets)?;
        sync_links(&mut self.scene, front)?;
        let world = self
            .scene
            .movement_geometry(self.camera.eye(), &[], self.npc_other_nation_only);
        front.ground_world_placement(self.scene.id(), &world, true);
        let mut picks = RenderedPicks {
            entities: &mut self.entities,
            scene: &self.scene,
            camera: &self.camera,
        };
        front.step_world_with_picks(&world, &mut picks, size, Some(&self.camera));
        self.after_step(front, WorldStep::Player);

        // F6.2: the camera (INP-100 onward) from the own entity's position after F6.1, with shake (FXR-111). A
        // sitting player's anchor (INP-102) uses the pose drawn in the previous frame.
        self.steps.begin(WorldStep::Camera);
        let fixed_camera = front.input.world.zone_camera_flight;
        let own = front.world_entities().and_then(EntityStore::own);
        if let Some(controls) = front.world_controls() {
            if !fixed_camera {
                let sitting_root = own
                    .filter(|_| controls.mover.sitting)
                    .and_then(|id| self.entities.own_root_height(id));
                controls.build_camera_view(&front.content.profile, sitting_root, &mut self.camera);
                self.draw_player = controls.camera.draw_player(&front.content.profile);
            }
            let world = self
                .scene
                .movement_geometry(self.camera.eye(), &[], self.npc_other_nation_only);
            self.skill_effects.finish_follow_camera(
                &controls.camera,
                &world,
                &front.content.profile,
                dt,
                fixed_camera,
                &mut self.camera,
            );
        }
        self.after_step(front, WorldStep::Camera);

        // F6.3: entities (specs/2A) seen from this frame's camera, the skill casts and landings their animation
        // drives, and ENT-110's crowding sum culled with the camera.
        self.steps.begin(WorldStep::Entities);
        self.entity_elapsed = step;
        if let Some(entities) = &mut front.world_entities {
            self.own_entity = entities.store.own();
            self.hide_other_characters = entities.hide_other_characters;
            self.entities
                .set_hide_other_characters(self.hide_other_characters);
            self.entities.present(
                &mut entities.store,
                &mut self.scene,
                assets,
                EntityFrame {
                    now,
                    dt,
                    eye: self.camera.eye(),
                    selected: entities.selected,
                },
                Some(&mut front.audio.mixer),
            )?;
        }
        // HUD-050, ENT-072 (Q-1606, Q-2379): a selection that became a corpse or vanished in this animation is cleared
        // on this frame, and the loss of auto-attack's target cuts the own swing and prints its line on it too.
        let selection_cleared = front.finish_entity_frame();
        if let Some(entities) = &front.world_entities {
            self.selected_entity = entities.selected;
        }
        front.advance_skill_casts();
        front.advance_skill_landings();
        front.trace_client_frame(&self.camera);
        self.trace_own_animation(front);
        let crowding_view = self
            .scene
            .character_view(&self.camera, size, &front.content.profile)?;
        // ANI-050 (Q-1642): the cloaks simulate here, at the update LOD from this frame's camera; F9 only draws them.
        if let Some(store) = front.world_entities() {
            self.entities.update_cloaks(store, assets, &crowding_view, step)?;
        }
        self.stall_models.update_cloaks(assets, &crowding_view, step)?;
        self.character_draw = front.world_entities().map(|store| {
            let setting = front
                .current_setting("video.character_limit")
                .and_then(toml::Value::as_integer)
                .and_then(|value| usize::try_from(value).ok())
                .unwrap_or_default();
            WorldCharacterDraw {
                nearby: self.entities.crowding(store, assets, &crowding_view),
                limit: store.draw_limit(setting),
                ..Default::default()
            }
        });
        self.after_step(front, WorldStep::Entities);

        // F6.4: the zone in ZON-092's order, with the objects linked to entities.
        self.steps.begin(WorldStep::Zone);
        sync_links(&mut self.scene, front)?;
        self.scene.settle_zone(size, assets, &mut self.camera, step)?;
        self.after_step(front, WorldStep::Zone);

        // F6.5: effects (FXR-072): skill visuals and gameplay effects, the ground aim, the move marker and the war
        // markers start or move, then every effect advances. The world's sounds, music rules among them, follow on
        // the mixer, so that this step's effect sounds and battle trigger are heard in this frame.
        self.steps.begin(WorldStep::Effects);
        // FXR-061A: the ground boards' step limit is taken from the own feet.
        self.scene
            .set_own_feet(front.world_controls().map(|controls| controls.mover.position.y));
        self.skill_effects
            .step(front, &mut self.scene, &mut self.entities, assets, &self.camera);
        self.aim_effects
            .update(front.ground_aim(), dt, assets, &mut self.scene)?;
        // INP-081, INP-093 (Q-2339): the scene shows the move marker the controls have on show.
        let shown = front.world_controls().and_then(WorldControls::marker);
        if let Some((effect, serial)) = self.marker
            && shown.is_none_or(|shown| shown.serial != serial)
        {
            self.scene.effects_mut().clear_ground_marker(effect);
            self.marker = None;
        }
        if self.marker.is_none()
            && let Some(shown) = shown
            && let Some(asset) = &self.marker_asset
        {
            let effect = self
                .scene
                .effects_mut()
                .place_ground_marker(asset, shown.position)?;
            self.marker = Some((effect, shown.serial));
        }
        self.war_markers.advance(
            &front.war.marks,
            front.world_entities(),
            &front.content.profile,
            &mut self.entities,
            assets,
            self.scene.effects_mut(),
        )?;
        // The stall counters drawn beside the entities start and advance their attached effects here too
        // (ENG-012): F9 only draws them.
        let (scene, stalls, camera) = (&mut self.scene, &mut self.stall_models, &self.camera);
        self.entities.with_effects(|objects| {
            stalls.with_objects(objects, |objects| {
                scene.settle_effects(size, assets, camera, (step, None), objects)
            })
        })?;
        // The loading screen stays silent; the world's sounds start with the world (AUD-050).
        if front.screen() == Screen::World {
            self.advance_audio(front);
        }
        self.after_step(front, WorldStep::Effects);

        // F6.6: the HUD (specs/29). Effects it starts are first updated in the next frame.
        self.steps.begin(WorldStep::Hud);
        if selection_cleared {
            front.update_target_bar(false);
        }
        self.target_marker.update(front, self.scene.zone_objects());
        if let (Ok(zone), Some(player)) = (u16::try_from(self.scene.id()), front.world_player()) {
            front.update_hud_zone(zone, self.scene.zone_asset(), player.position);
        }
        front.advance_world_labels();
        self.hud_effects
            .tick(front, assets, self.scene.effects_mut(), &self.camera)?;
        // HUD-014 (Q-2034): plates, balloons, floating numbers and the boards placed like them project their
        // anchors without REN-028's pixel-centre shift, which only the 3D view and what must match it keep.
        let view = self.scene.world_text_view(&self.camera, size)?;
        self.hud_text_view = Some(view);
        #[cfg(feature = "dev")]
        {
            let drawn = self
                .scene
                .render_camera(&self.camera, size, &front.content.profile)?;
            self.drawn_view = Some(cs_render::hud::world_text::View::new(drawn, size));
        }
        let drawn = |entity: &cs_world::entities::Entity| {
            let own = Some(entity.id) == self.own_entity;
            (own && self.draw_player) || (!own && !self.hide_other_characters)
        };
        let mut visible_pose = |entity: &cs_world::entities::Entity| {
            drawn(entity)
                .then(|| self.entities.world_text_pose(entity))
                .flatten()
        };
        front.project_stall_board(view, &mut visible_pose);
        front.project_familiar_balloons(view, &mut visible_pose);
        front.update_stall_models(&mut self.stall_models, assets, |entity| {
            let radius = self.entities.radius(entity)?;
            let visible = drawn(entity) && self.entities.world_text_pose(entity).is_some();
            Some((radius, visible))
        });
        self.after_step(front, WorldStep::Hud);
        Ok(())
    }

    /// Q-2023 (REF-030): in a capture replay on its virtual clock, every texture and mesh asked for so far is resident,
    /// or failed, when this returns; in play it does nothing.
    #[cfg(feature = "dev")]
    fn finish_loads(&self, assets: &mut cs_engine::assets::Assets) -> cs_engine::assets::Result<()> {
        if self.settle_loads {
            crate::capture::settle_finish_loads(assets)?;
        }
        Ok(())
    }

    /// Q-2023 (REF-030): in a capture replay on its virtual clock, with the replay step diagnostic on
    /// (`CS_CAPTURE_LOG=replay_sync=debug`), logs what the update changed of the world's loads: looks drawn, their
    /// clips and effects, cache counts, failures and the target. Anywhere else it does nothing, and does not even ask
    /// the log whether the diagnostic is on: asking leaves a subscriber with per-layer filters, as the smoke run's is,
    /// set to skip the thread's next event, which would lose a warning the smoke run counts.
    #[cfg(feature = "dev")]
    fn log_loads(&mut self, front: &FrontRuntime, assets: &cs_engine::assets::Assets) {
        use crate::capture::load_log::{self, Drawn, EntityView, Snapshot};

        if !self.settle_loads || !load_log::enabled() {
            return;
        }
        let entities = front
            .world_entities()
            .map(|store| {
                store
                    .entities()
                    .map(|entity| {
                        let drawn = match self.entities.character(entity.id) {
                            None => Drawn::Nothing,
                            Some(_) if self.entities.active_clips(entity.id).is_none() => Drawn::Placeholder,
                            Some(character) => Drawn::Look {
                                clip: character.main(),
                                upper: character.upper(),
                                frame: character.main_frame(),
                                effect_clocks: character.effect_plug_clocks(),
                                effects: character.live_effect_instances(),
                            },
                        };
                        EntityView {
                            id: entity.id,
                            kind: format!("{:?}", entity.kind),
                            template: entity.template,
                            look: entity.traits.look,
                            model: entity.traits.model.clone(),
                            size: (entity.traits.radius, entity.traits.height),
                            drawn,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let failed = assets
            .textures
            .failed_ids()
            .into_iter()
            .chain(assets.meshes.failed_ids())
            .map(|id| id.to_string())
            .collect();
        self.load_log.log(Snapshot {
            now: front.front_time().now,
            textures: (assets.textures.counts(), assets.textures.pending_count()),
            meshes: assets.meshes.counts(),
            failed,
            entities,
            effects: self.scene.effect_counts(),
            target: self.target_marker.diagnostic(),
        });
    }

    /// The end of a sub-step: a test build's probe records it (T-ENG-01); otherwise nothing.
    fn after_step(&mut self, front: &FrontRuntime, step: WorldStep) {
        #[cfg(test)]
        if let Some(mut probe) = self.step_probe.take() {
            (probe.0)(step, self, front);
            self.step_probe = Some(probe);
        }
        #[cfg(not(test))]
        let _ = (front, step);
    }

    /// The serial and elapsed time of each started gameplay effect (T-ENG-01).
    #[cfg(all(test, feature = "dev"))]
    #[cfg(feature = "gpu")]
    pub(crate) fn gameplay_effect_clocks(&mut self) -> Vec<(u64, f32)> {
        self.scene.effects_mut().gameplay_clocks()
    }

    /// The clocks of the effects each visible stall counter's attached effect plugs show (T-ENG-01).
    #[cfg(all(test, feature = "dev"))]
    #[cfg(feature = "gpu")]
    pub(crate) fn stall_effect_clocks(&self) -> Vec<Vec<f32>> {
        self.stall_models.effect_plug_clocks()
    }

    /// Each cloak's simulated vertex positions on entity `id`'s character (T-ENG-01).
    #[cfg(all(test, feature = "dev"))]
    #[cfg(feature = "gpu")]
    pub(crate) fn entity_cloaks(&self, id: cs_world::entities::EntityId) -> Vec<Vec<[f32; 3]>> {
        self.entities
            .character(id)
            .map(cs_engine::scene::Character::cloak_positions)
            .unwrap_or_default()
    }

    /// The world's effects (T-ENG-01).
    #[cfg(all(test, feature = "dev"))]
    #[cfg(feature = "gpu")]
    pub(crate) fn world_effects(&mut self) -> &mut cs_engine::scene::WorldEffects {
        self.scene.effects_mut()
    }

    /// ENV-003 and ENV-004: each server time reaches the environment once, at the game time it
    /// has run on to. A zone loaded after it gets its time and date, and its weather only when the
    /// message came after the zone change.
    fn apply_server_time(&mut self, front: &FrontRuntime) {
        if self.session_clock {
            return;
        }
        let Some(server) = front.world_clock() else {
            return;
        };
        if self.clock_serial == Some(server.serial) {
            return;
        }
        self.clock_serial = Some(server.serial);
        if let Err(error) = self
            .scene
            .receive_server_time(server.time, server.date, server.weather)
        {
            tracing::warn!(%error, "server time not applied to the environment");
        }
    }

    pub(crate) fn draw_hud_text(
        &mut self,
        front: &mut FrontRuntime,
        list: &mut cs_ui::draw::UiDrawList,
    ) -> BTreeMap<u32, Range<u32>> {
        use cs_render::hud::world_text;

        let Some(view) = self.hud_text_view else {
            return BTreeMap::new();
        };
        let (mut plates, floating) = front.world_label_layers(view, |entity| {
            (Some(entity.id) != self.own_entity || self.draw_player)
                .then(|| self.entities.world_text_pose(entity))
                .flatten()
        });
        let with_characters = front.content.profile.str("hud.world_text.pass") == Some("with_characters");
        let scale = front.ui.windows.scale().factor() as f32;
        let mut frame = front.controls.text_frame(list);
        let mut ranges = BTreeMap::new();
        let overlay = if with_characters {
            floating
        } else {
            plates.extend(floating);
            std::mem::take(&mut plates)
        };
        if let Err(error) = world_text::draw(&mut frame, view, &overlay, scale) {
            tracing::warn!(%error, "world HUD text draw failed");
        }
        for plate in &plates {
            let start = frame.draw_list().quads.len() as u32;
            if let Err(error) =
                world_text::append_labels(&mut frame, view, std::slice::from_ref(plate), scale)
            {
                tracing::warn!(%error, "character HUD text draw failed");
            }
            let end = frame.draw_list().quads.len() as u32;
            if start != end {
                ranges.insert(plate.entity, start..end);
            }
        }
        ranges
    }

    /// Plays the world's music, ambience, weather, birds and effect sounds on the client's output
    /// mixer (AUD-001), heard at the player character's feet (AUD-020), with the zone's tracks
    /// for the player's nation (AUD-052).
    fn advance_audio(&mut self, front: &mut FrontRuntime) {
        if let Some(player) = front.world_player() {
            self.scene.set_audio_nation(player.character.summary.nation);
        }
        let listener = front
            .world_entities()
            .and_then(EntityStore::own_entity)
            .map(|own| {
                let pose = own.motion.displayed;
                cs_audio::listener::Listener {
                    feet: pose.position.to_array(),
                    heading: pose.heading,
                }
            });
        // Story scene and arena lobby tracks replace the zone's music on its player (AUD-053,
        // WKC-075) before this tick's zone rules run.
        for request in front.take_world_music() {
            if let Err(error) = self.scene.request_music(&mut front.audio.mixer, request) {
                tracing::warn!(%error, ?request, "world music request failed");
            }
        }
        if let Err(error) = self.scene.advance_audio(&mut front.audio.mixer, listener) {
            tracing::warn!(%error, "world audio update failed");
        }
    }

    /// Releases the world's voices from the client's mixer before the world is left or dropped.
    pub(crate) fn release_sounds(&mut self, mixer: &mut cs_audio::mixer::Mixer) {
        self.scene.release_sounds(mixer);
    }

    pub fn pick_bundle(&self, ray: cs_world::collision::Ray) -> Option<(u32, cs_world::collision::Hit)> {
        self.entities.pick_bundle(ray)
    }

    pub(crate) fn hold_cloak_symbols(&self, front: &FrontRuntime) {
        let Some(store) = front.world_entities() else {
            return;
        };
        for entity in store.entities().filter(|entity| {
            let own = Some(entity.id) == self.own_entity;
            ((!own && !self.hide_other_characters) || (own && self.draw_player))
                && self.entities.character(entity.id).is_some()
                && entity
                    .back_override
                    .as_ref()
                    .is_some_and(|back| back.material.emblem.is_some())
        }) {
            if let Some(clan) = entity.social.as_ref().and_then(|tag| tag.clan.as_ref()) {
                front.symbol_texture(clan.id, clan.symbol);
            }
        }
    }

    pub(crate) fn global_ambient(&self) -> [f32; 3] {
        self.scene.global_ambient()
    }

    /// ENV-051: the world's support light as it is now (FAM-032A, Q-2567).
    pub(crate) fn support_light(&self) -> cs_world::environment::Light {
        self.scene.support_light()
    }

    pub fn prepare(
        &mut self,
        size: cs_platform::window::PixelSize,
        assets: &cs_engine::assets::Assets,
        video: cs_engine::front_scene::SelectVideo,
        omit: &[cs_engine::capture::model::Omit],
        flag_emblems: &[(std::num::NonZeroU8, cs_world::zone::Emblem)],
        (world_categories, character_ui): (bool, Option<(&EntityStore, &cs_render::ui::PreparedUi)>),
    ) -> cs_engine::assets::Result<cs_render::passes::PreparedScene> {
        // SET-022: a view-distance change sets this frame's far plane, terrain detail and culling.
        self.scene.apply_video(video);
        let world = self
            .scene
            .movement_geometry(self.camera.eye(), &[], self.npc_other_nation_only);
        let target_marker = self
            .target_marker
            .prepare(&assets.gpu, self.camera.eye(), &world)?;
        self.entities.with_draws_and_ids(
            self.own_entity,
            self.draw_player,
            self.selected_entity,
            |objects, own, selected, ids| {
                let entries = character_ui.map(|(store, ui)| {
                    let player_group = |id| if Some(id) == store.own() { 3 } else { 1 };
                    let entities = ids
                        .iter()
                        .map(|&id| {
                            let entity = store.get(id)?;
                            let group = match entity.kind {
                                Kind::Player => player_group(id),
                                Kind::Npc | Kind::Monster => 2,
                                Kind::Item => return None,
                            };
                            Some((id, group))
                        })
                        .collect::<Vec<_>>();
                    let plates_without_models = store
                        .own_entity()
                        .into_iter()
                        .chain(store.remote())
                        .filter(|entity| {
                            entity.kind == Kind::Player
                                && matches!(entity.life, Life::Dying | Life::Corpse)
                                && ids.binary_search(&entity.id).is_err()
                        })
                        .map(|entity| {
                            (
                                entity.id,
                                player_group(entity.id),
                                entity.motion.displayed.position,
                            )
                        })
                        .collect::<Vec<_>>();
                    (ui, entities, plates_without_models)
                });
                let character_ui =
                    entries
                        .as_ref()
                        .map(|(ui, entities, plates_without_models)| CharacterUi {
                            ui,
                            entities,
                            plates_without_models,
                        });
                self.stall_models.with_objects(objects, |objects| {
                    self.scene.prepare_with(
                        size,
                        assets,
                        &mut self.camera,
                        std::time::Duration::ZERO,
                        cs_engine::scene::WorldFrame {
                            objects,
                            flag_emblems,
                            hide_effects: self.hide_other_characters,
                            elapsed: Some(self.entity_elapsed),
                            reduced_detail: video.reduced_character_detail,
                            character_draw: self.character_draw.map(|draw| WorldCharacterDraw {
                                own,
                                selected,
                                ..draw
                            }),
                            omit,
                            world_categories,
                            character_ui,
                            target_marker: target_marker.as_ref(),
                            // ENG-012 (Q-1642): F6.5 advanced the effects; F9 only rebuilds their draw data.
                            draw_only: true,
                            ..Default::default()
                        },
                    )
                })
            },
        )
    }
}

/// REF-033: the screen point a replay step naming a placed entity presses: the entity's mid-height when it is in the
/// viewport, else the middle of the part of its vertical extent (feet to top) that is, so an entity taller than the
/// view (its mid-height above the top edge) is still pressed on itself; None when no part of it is in the viewport.
#[cfg(feature = "dev")]
fn visible_entity_point(
    view: cs_render::hud::world_text::View,
    feet: cs_world::movement::Vec3,
    height: f32,
) -> Option<[f32; 2]> {
    const SAMPLES: u16 = 32;
    let at = |step: u16| {
        let mut point = feet;
        point.y += height * f32::from(step) / f32::from(SAMPLES);
        view.contains(point).then(|| view.project(point)).flatten()
    };
    at(SAMPLES / 2).or_else(|| {
        let visible = (0..=SAMPLES).filter_map(at).collect::<Vec<_>>();
        visible.get(visible.len() / 2).copied()
    })
}

#[cfg(all(test, feature = "dev"))]
mod entity_point_tests {
    use super::visible_entity_point;
    use cs_world::movement::Vec3;

    fn view() -> Result<cs_render::hud::world_text::View, String> {
        let camera = cs_render::shading::Camera::perspective(
            Vec3::new(0.0, 3.0, 8.0),
            Vec3::new(0.0, 2.0, 0.0),
            Vec3::Y,
            1.0,
            4.0 / 3.0,
            0.1,
            100.0,
        )
        .map_err(|error| format!("camera: {error:?}"))?;
        Ok(cs_render::hud::world_text::View::new(
            camera,
            cs_platform::window::PixelSize::new(1024, 768),
        ))
    }

    /// REF-033: an entity whose mid-height is in view is pressed there; one taller than the view is pressed on the
    /// visible part of itself; one wholly outside the view has no point.
    #[test]
    fn ref_033_a_tall_entity_is_pressed_on_its_visible_part() -> Result<(), String> {
        let view = view()?;
        let feet = Vec3::ZERO;
        let mut centre = feet;
        centre.y += 0.9;
        assert_eq!(visible_entity_point(view, feet, 1.8), view.project(centre));
        let mut top_half = feet;
        top_half.y += 20.0;
        assert!(
            !view.contains(top_half),
            "the tall entity's mid-height is above the view"
        );
        let [x, y] = visible_entity_point(view, feet, 40.0).ok_or("no visible part")?;
        let [foot_x, foot_y] = view.project(feet).ok_or("the feet are not in view")?;
        assert!(
            (x - foot_x).abs() < 0.5,
            "on the entity's own vertical line: {x} vs {foot_x}"
        );
        assert!(
            (0.0..foot_y).contains(&y),
            "between the top edge and its feet: {y} vs {foot_y}"
        );
        assert_eq!(
            visible_entity_point(view, Vec3::new(0.0, 0.0, 40.0), 1.8),
            None,
            "behind the camera"
        );
        Ok(())
    }
}
