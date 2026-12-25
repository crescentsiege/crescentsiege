//! Load progress screen (GST-150 to GST-156).

use cs_engine::{
    loading::{LoadState, LoadingPhase},
    sets::LoadClass,
};
use cs_formats::strings::format::Value;
use cs_profile::ProfileValue;
use cs_ui::{NodeId, controls::ControlState, draw::UiDrawList, windows::WindowId};

use crate::front::{
    FrontRuntime, LoadingOverride, Screen,
    messages::{ClientMessage, ServerMessage, SessionRole},
    roles::{LoadingDisplay, LoadingWindow},
};

/// Load request IDs of zone assets in the loading tracker, apart from other requests' IDs.
const ZONE_ASSET_IDS: u64 = 1 << 63;

/// The role of the error box a zone set that failed to load posts (ZON-091, GST-190): OK style, behaviour none,
/// given the zone row's ID as `zone`. Its text is the role's string ID (GST-013).
pub const ZONE_LOAD_FAILED: &str = "zone.load_failed";

/// A texture or mesh zone entry requested (ENG-077), or the world set's effect preload (ENG-067), whose state the
/// loading screen reads each frame.
pub trait ZoneAsset: Send {
    /// `Ready` once resident; `Failed` also counts as done, since the asset then has its stand-in (ENG-056): a
    /// texture its placeholder, a mesh nothing drawn.
    fn load_state(&self) -> LoadState;
}

impl ZoneAsset for cs_render::TextureAsset {
    fn load_state(&self) -> LoadState {
        match self.state() {
            cs_render::LoadState::Loading => LoadState::Loading,
            cs_render::LoadState::Ready => LoadState::Ready,
            cs_render::LoadState::Failed => LoadState::Failed,
        }
    }
}

impl ZoneAsset for cs_render::mesh::MeshHandle {
    fn load_state(&self) -> LoadState {
        match self.state() {
            cs_render::mesh::MeshLoadState::Loading => LoadState::Loading,
            cs_render::mesh::MeshLoadState::Ready => LoadState::Ready,
            cs_render::mesh::MeshLoadState::Failed => LoadState::Failed,
        }
    }
}

impl ZoneAsset for cs_engine::scene::PreloadProgress {
    fn load_state(&self) -> LoadState {
        self.state()
    }
}

pub(in crate::front) struct ZoneLoading {
    zone: u16,
    pub(in crate::front) display: LoadingDisplay,
    messages: u64,
    ready_sent: bool,
    pub(in crate::front) entered: bool,
    next_phase: LoadingPhase,
    window_root: Option<NodeId>,
    /// Zone textures and meshes still loading, by their request ID in the tracker.
    assets: Vec<(u64, Box<dyn ZoneAsset>)>,
    asset_requests: u64,
    /// Whether the zone set failed to load (ZON-091): the loading screen then stands still and never sends
    /// `ZoneReady`.
    failed: bool,
    /// Whether the host was given the world windows' textures ([`FrontRuntime::take_world_window_textures`]).
    world_windows_taken: bool,
}

impl FrontRuntime {
    pub fn loading_phase(&self) -> Option<LoadingPhase> {
        self.zone_loading.as_ref().map(|zone| zone.display.phase)
    }

    pub(in crate::front) fn enter_loading(&mut self) {
        self.front_audio.stop_music(&mut self.audio.mixer);
        if let (Some(target), Some(player)) = (self.pending_zone.take(), &mut self.player) {
            player.zone = target.zone;
            player.position = target.position;
            player.heading = target.heading;
        }
        let zone = self.player.as_ref().map_or(0, |player| player.zone);
        let tracked_war = self
            .war
            .status
            .war_for_zone(&self.content.profile, zone)
            .and_then(|id| self.war.status.war(id));
        let winner = tracked_war.and_then(|war| war.last_winner).unwrap_or_else(|| {
            if tracked_war.is_some() {
                0
            } else {
                self.last_winner
            }
        });
        let open = tracked_war.map_or(self.war_open, |war| {
            war.phase != crate::session::war::WarPhase::Closed
        });
        let window =
            LoadingWindow::choose_with_wars(&self.content.profile, zone, self.nation, (winner, open), |id| {
                self.war.status.war(id).map_or((0, false), |war| {
                    (
                        war.last_winner.unwrap_or(0),
                        war.phase != crate::session::war::WarPhase::Closed,
                    )
                })
            });
        let id = self.open_window(&window.name, false, false);
        if let Some(id) = id {
            self.init_loading_window(id, &window);
        }
        self.zone_loading = Some(ZoneLoading {
            zone,
            messages: 0,
            ready_sent: false,
            entered: false,
            next_phase: LoadingPhase::Start,
            window_root: id.and_then(|id| self.ui.windows.window(id)?.tree.root()),
            assets: Vec::new(),
            asset_requests: 0,
            failed: false,
            world_windows_taken: false,
            display: LoadingDisplay {
                window,
                phase: LoadingPhase::Start,
                fraction: 0.0,
                bar: 0.0,
                text: String::new(),
                page: 1,
                count: 1,
            },
        });
        self.update_loading(LoadingPhase::Start, 0.0, 0);
    }

    /// Whether the zone set of this loading screen failed to load (ZON-091); the host then stops loading the zone.
    pub fn zone_load_failed(&self) -> bool {
        self.zone_loading.as_ref().is_some_and(|zone| zone.failed)
    }

    /// ZON-091, ENG-075: the zone, terrain or environment of the zone set failed to load. The zone is not entered:
    /// the loading screen stands still without sending `ZoneReady`, and the error box shows. Closing it returns to
    /// character selection (see [`Self::leave_failed_zone`]). Does nothing outside a loading screen or a second time.
    pub fn fail_zone_load(&mut self, error: &dyn std::fmt::Display) {
        let Some(zone) = self.zone_loading.as_mut().filter(|zone| !zone.failed) else {
            return;
        };
        zone.failed = true;
        let row = zone.zone;
        tracing::error!(zone = row, %error, "the zone could not be loaded");
        self.post_box(ZONE_LOAD_FAILED, &[("zone", Value::UInt(u64::from(row)))]);
    }

    /// ZON-091: the zone error box was closed. Whether the server holds the character in `zone_loading` (a
    /// `ZoneChange`) or in `entering` (the first zone after `EnterWorld`), the client asks to return to character
    /// selection (MSG-003, Q-1684, Q-1686) and waits there for `CharacterList`, as the exit menu's return does.
    pub(in crate::front) fn leave_failed_zone(&mut self) {
        if self.zone_load_failed() {
            self.return_to_character_select();
        }
    }

    /// Makes `ZoneReady` wait for the textures and meshes zone entry requested (ENG-077, ENG-053's complete
    /// readiness for the zone set, ENG-075): each becomes a `blocking` request of phase `zone`, weighted by its
    /// manifest size (ENG-072), and is done once ready or failed. Outside a loading screen nothing waits
    /// (ENG-071).
    pub fn wait_for_zone_assets<T: ZoneAsset + 'static>(
        &mut self,
        assets: impl IntoIterator<Item = (T, u64)>,
    ) {
        self.wait_for_assets(LoadingPhase::Zone, assets);
    }

    /// Makes the loading screen wait for the world set's effect preload (FXR-100, ENG-067): a `blocking` request of
    /// phase `effects` (GST-153), weighted by `size` (ENG-072), done once ready or failed. A failed preload does not
    /// fail zone entry: its rows then have no visual (ENG-056). Outside a loading screen nothing waits.
    pub fn wait_for_effect_preload<T: ZoneAsset + 'static>(&mut self, preload: T, size: u64) {
        self.wait_for_assets(LoadingPhase::Effects, [(preload, size)]);
    }

    /// ENG-067 (Q-2279): once, on the first loading screen after `EnterWorld`, the textures the windows open when the
    /// world first shows draw: those the images of their layouts name, for world entry's window set (HUD-150's
    /// minimap with it when it starts shown). Their layouts are the front end's, loaded at start-up. The host holds
    /// each as `blocking` and passes it to [`Self::wait_for_world_windows`]. Empty on a later loading screen, outside
    /// one and after the first call.
    pub fn take_world_window_textures(&mut self) -> Vec<String> {
        let Some(zone) = self
            .zone_loading
            .as_mut()
            .filter(|zone| !zone.world_windows_taken)
        else {
            return Vec::new();
        };
        zone.world_windows_taken = true;
        if self.hud.is_some() {
            // A zone change: the world has shown already, and windows opened later keep the placeholder rule.
            return Vec::new();
        }
        let profile = &self.content.profile;
        let textures: std::collections::BTreeSet<&str> =
            cs_profile::engine::hud::WindowRole::entry_set(profile, true)
                .into_iter()
                .flat_map(|role| self.content.window_textures(role.name()))
                .collect();
        textures.into_iter().map(str::to_owned).collect()
    }

    /// ENG-067 (Q-2279): makes the loading screen wait for the world windows' textures the host holds
    /// ([`Self::take_world_window_textures`]): each a `blocking` request of phase `effects` (GST-153), weighted by
    /// `size` (ENG-072), done once ready or failed (a failed one has its stand-in, ENG-056). Outside a loading screen
    /// nothing waits.
    pub fn wait_for_world_windows<T: ZoneAsset + 'static>(
        &mut self,
        textures: impl IntoIterator<Item = (T, u64)>,
    ) {
        self.wait_for_assets(LoadingPhase::Effects, textures);
    }

    fn wait_for_assets<T: ZoneAsset + 'static>(
        &mut self,
        phase: LoadingPhase,
        assets: impl IntoIterator<Item = (T, u64)>,
    ) {
        let Some(zone) = &mut self.zone_loading else {
            return;
        };
        for (asset, size) in assets {
            let id = ZONE_ASSET_IDS | zone.asset_requests;
            zone.asset_requests += 1;
            if self.loading.request(id, LoadClass::Blocking(phase), size) {
                zone.assets.push((id, Box::new(asset)));
            }
        }
        self.poll_zone_assets();
    }

    /// Whether zone textures or meshes still hold the loading screen, so the host keeps uploading them.
    pub fn zone_assets_pending(&self) -> bool {
        self.zone_loading
            .as_ref()
            .is_some_and(|zone| !zone.assets.is_empty())
    }

    fn poll_zone_assets(&mut self) {
        let Some(zone) = &mut self.zone_loading else {
            return;
        };
        let loading = &mut self.loading;
        zone.assets.retain(|(id, asset)| {
            let state = asset.load_state();
            if matches!(state, LoadState::Ready | LoadState::Failed) {
                loading.set_state(*id, state);
                return false;
            }
            true
        });
    }

    pub(in crate::front) fn version(&self) -> String {
        let profile = &self.content.profile;
        match profile.str("front.loading.version_source") {
            Some("content") => self.options.content_release.to_string(),
            Some("fixed") => profile
                .str("front.loading.version_value")
                .unwrap_or_default()
                .to_owned(),
            _ => self.options.build.clone(),
        }
    }

    fn init_loading_window(&mut self, id: WindowId, window: &LoadingWindow) {
        let profile = &self.content.profile;
        let version = self.version();
        let text_id = profile
            .str("front.loading.version")
            .unwrap_or("front.loading.version");
        let text = self.content.format(
            &self.options.language,
            text_id,
            &[("version", Value::Text(&version))],
        );
        let version_node = self.control(id, "version");
        self.ui.windows.set_passive(id);
        self.place_loading_window(id);
        let sizes = std::sync::Arc::clone(&self.content.image_sizes);
        if let Some(ui) = self.ui.windows.window_mut(id) {
            for (path, asset) in &window.pictures {
                // LAY-022 (Q-1942): the picture keeps the authored `uv`'s fraction of the authored texture.
                if let Some(node) = ui
                    .tree
                    .find(path.split('/'))
                    .and_then(|node| ui.tree.node_mut(node))
                {
                    node.set_image_texture(Some(asset.clone()), |id| sizes.size_of(id));
                }
            }
            if let Some(node) = version_node.and_then(|node| ui.tree.node_mut(node)) {
                node.text = Some(text);
            }
        }
    }

    pub(in crate::front) fn place_loading(&mut self) {
        if let Some(zone) = &self.zone_loading
            && let Some(id) = self.ui.windows.named_window(&zone.display.window.name)
        {
            let root = self.ui.windows.window(id).and_then(|window| window.tree.root());
            if root == zone.window_root {
                self.place_loading_window(id);
                return;
            }
            let window = zone.display.window.clone();
            self.init_loading_window(id, &window);
            if let Some(zone) = &mut self.zone_loading {
                zone.window_root = root;
            }
            self.sync_loading_controls();
        }
    }

    pub(in crate::front) fn draw_loading(
        &mut self,
        list: &mut UiDrawList,
        mut ready: impl FnMut(&str) -> bool,
    ) {
        self.place_loading();
        let window = self.zone_loading.as_ref().and_then(|zone| {
            let id = self.ui.windows.named_window(&zone.display.window.name)?;
            let window = self.ui.windows.window(id)?;
            let textures = window
                .layout_asset()
                .into_iter()
                .flat_map(|asset| self.content.layout_textures(asset))
                .chain(zone.display.window.pictures.values().map(String::as_str));
            textures.into_iter().all(&mut ready).then_some(id)
        });
        self.ui.draw_single_window(window, &mut self.controls, list);
    }

    fn place_loading_window(&mut self, id: WindowId) {
        let Some(ui) = self.ui.windows.window(id) else {
            return;
        };
        let [left, top, right, bottom] = ui.rect();
        let [width, height] = self
            .ui
            .windows
            .viewport()
            .map(|value| i32::try_from(value).unwrap_or(i32::MAX));
        self.ui.windows.move_to(
            id,
            [
                (width - right.saturating_sub(left)).div_euclid(2),
                (height - bottom.saturating_sub(top)).div_euclid(2),
            ],
        );

        let [x, y] = match self.content.profile.list("front.loading.version_position") {
            Some([ProfileValue::Int(x), ProfileValue::Int(y)]) => [*x as i32, *y as i32],
            _ => [10, 10],
        };
        let [x, y] = [x, y].map(|value| self.ui.windows.scale().pixels(value));
        let version = self.control(id, "version");
        if let Some(node) = version.and_then(|node| self.ui.windows.window_mut(id)?.tree.node_mut(node)) {
            let [left, top, right, bottom] = node.rect;
            node.rect = [
                x,
                y,
                x.saturating_add(right.saturating_sub(left)),
                y.saturating_add(bottom.saturating_sub(top)),
            ];
        }
    }

    pub(in crate::front) fn loading_message(&mut self, message: &ServerMessage) {
        self.loading_packet(match message {
            ServerMessage::ZoneEntered { zone } => Some(*zone),
            _ => None,
        });
    }

    pub(in crate::front) fn loading_packet(&mut self, entered_zone: Option<u16>) {
        let Some(state) = &mut self.zone_loading else {
            return;
        };
        if !state.ready_sent || state.entered {
            return;
        }
        if let Some(zone) = entered_zone {
            state.entered = zone == state.zone;
        } else {
            state.messages = state.messages.saturating_add(1);
        }
    }

    fn update_loading(&mut self, phase: LoadingPhase, fraction: f64, messages: u64) {
        let Some(zone) = &mut self.zone_loading else {
            return;
        };
        zone.display
            .update(&self.content, &self.options.language, phase, fraction, messages);
        self.sync_loading_controls();
    }

    fn sync_loading_controls(&mut self) {
        let Some(zone) = &self.zone_loading else { return };
        let text = zone.display.text.clone();
        let bar = zone.display.bar;
        let Some(id) = self.ui.windows.named_window(&zone.display.window.name) else {
            return;
        };
        let info = self.control(id, "info");
        let progress = self.control(id, "progress");
        if let Some(window) = self.ui.windows.window_mut(id) {
            if let Some(info) = info.and_then(|id| window.tree.node_mut(id)) {
                info.text = Some(text);
            }
            if let Some(progress) = progress.and_then(|id| window.tree.node_mut(id))
                && let ControlState::Progress(value) = &mut progress.control
            {
                value.set_exact(0, 100, bar);
            }
        }
    }

    pub(in crate::front) fn tick_loading(&mut self) {
        if let Some(state) = self.loading_override {
            let (phase, fraction, messages) = match state {
                LoadingOverride::Progress { phase, percent } => {
                    (phase, f64::from(percent.min(100)) / 100.0, 0)
                }
                LoadingOverride::WorldData { page, count } => (
                    LoadingPhase::WorldData,
                    0.0,
                    page.saturating_sub(1)
                        .saturating_mul(100)
                        .saturating_add(u64::from(count.clamp(1, 100) - 1)),
                ),
            };
            self.update_loading(phase, fraction, messages);
            return;
        }
        self.poll_zone_assets();
        let Some(zone) = self.zone_loading.as_mut().filter(|zone| !zone.failed) else {
            return;
        };
        let phase = zone.next_phase;
        let fraction = if phase == LoadingPhase::WorldData {
            0.0
        } else {
            self.loading.fraction(phase)
        };
        let mut ready = None;
        if phase == LoadingPhase::WorldData {
            if self.world_connected && !zone.ready_sent {
                zone.ready_sent = true;
                ready = Some(zone.zone);
            }
        } else if self.loading.phase_done(phase) {
            let next = LoadingPhase::ALL.iter().copied().find(|next| *next > phase);
            if next != Some(LoadingPhase::WorldData) || self.loading.blocking_done() {
                zone.next_phase = next.unwrap_or(LoadingPhase::WorldData);
            }
        }
        let messages = zone.messages;
        let entered = zone.entered;
        if let Some(zone) = ready {
            let _ = self.queue_front(SessionRole::World, ClientMessage::ZoneReady { zone });
        }
        self.update_loading(phase, fraction, messages);
        if entered && self.world_connected {
            self.request_screen(Screen::World);
        }
    }

    #[cfg(feature = "dev")]
    pub(crate) fn draw_held_loading(
        &mut self,
        state: LoadingOverride,
        list: &mut UiDrawList,
        ready: impl FnMut(&str) -> bool,
    ) {
        let saved = self.zone_loading.as_ref().map(|zone| zone.display.clone());
        let previous = self.loading_override.replace(state);
        self.tick_loading();
        self.draw_loading(list, ready);
        self.loading_override = previous;
        if let (Some(zone), Some(saved)) = (&mut self.zone_loading, saved) {
            zone.display = saved;
            self.sync_loading_controls();
        }
    }
}
