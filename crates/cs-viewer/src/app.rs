//! Main windowed viewer loop: routes input between `egui` and the camera, drives the
//! [`SceneRenderer`] and `egui-wgpu` overlay, and handles `--smoke-test`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use cs_engine::assets::{Assets, Result, RuntimeProfile};
use cs_engine::scene::camera::{Aabb, Camera, CameraMode};
use cs_engine::scene::{
    CLEAR, DebugViews, Object, Preview, SceneRenderer, View, WorldEntry, WorldFrame, WorldScene,
    zones_for_release,
};
use cs_platform::clock::{FrameTimer, monotonic_now};
use cs_platform::input::{
    ButtonState, CursorPosition, InputEvent, KeyCode, Modifiers, MouseButton, PhysicalKey,
};
use cs_platform::window::{App, PixelSize, PlatformEvent, WindowContext, WindowEvent};
use cs_render::passes::PreparedScene;
use cs_render::{FrameResult, RenderOptions, RenderSettings, WindowRenderer};
use cs_world::zone::Zones;
use glam::Vec3;

use crate::browser::AssetCatalog;
use crate::controller;
use crate::package::OpenedPackage;
use crate::renderer::Overlay;
use crate::ui::{self, EguiBridge};

const SMOKE_TEST_TIMEOUT: Duration = Duration::from_secs(120);
const DEFAULT_CAMERA_SAVE_NAME: &str = "viewer-camera.toml";
const ORBIT_RADIANS_PER_PIXEL: f32 = 0.006;

/// Configuration passed into [`ViewerApp::new`].
#[derive(Debug)]
pub struct ViewerAppConfig {
    pub package: OpenedPackage,
    #[cfg(feature = "dev")]
    pub folder_reload: Option<crate::reload::FolderReload>,
    pub stats_file: Option<crate::stats::Csv>,
    pub developer: bool,
    pub camera: Camera,
    pub camera_path: Option<PathBuf>,
    pub smoke_test: Option<u64>,
    pub initial_zone: Option<u32>,
    pub max_step: Duration,
    pub render_settings: RenderSettings,
    pub profile: RuntimeProfile,
    pub grid_half_extent: i32,
    pub fly_speed: f32,
}

/// The windowed `cs-viewer` application.
#[derive(Debug)]
pub struct ViewerApp {
    package: OpenedPackage,
    #[cfg(feature = "dev")]
    folder_reload: Option<crate::reload::FolderReload>,
    catalog: AssetCatalog,
    camera: Camera,
    camera_save_path: PathBuf,
    search_query: String,
    status_message: Option<String>,
    window: Option<WindowRenderer>,
    profile: Option<RuntimeProfile>,
    render_settings: RenderSettings,
    assets: Option<Assets>,
    renderer: Option<SceneRenderer>,
    overlay: Option<Overlay>,
    current: Option<Object>,
    zones: Option<Zones>,
    world: Option<WorldScene>,
    initial_zone: Option<u32>,
    debug: DebugViews,
    frame_pending: bool,
    preserve_camera: bool,
    egui: Option<EguiBridge>,
    smoke_test: Option<u64>,
    grid_half_extent: i32,
    fly_speed: f32,
    frame_timer: FrameTimer,
    last_dt_secs: f32,
    pending_dt: Duration,
    max_step: Duration,
    started_at: Duration,
    frames: u64,
    stats_file: Option<crate::stats::Csv>,
    developer: bool,
    stats_level: u8,
    stats_window: crate::stats::Window,
    stats_clock: Option<Duration>,
    stats_pending: Option<(Duration, cs_render::passes::FrameStats)>,

    error: Option<String>,
    held_keys: HashSet<KeyCode>,
    modifiers: Modifiers,
    left_drag: bool,
    middle_drag: bool,
    right_drag: bool,
    last_cursor: Option<CursorPosition>,
    ime_enabled: bool,
}

impl ViewerApp {
    /// Creates the viewer application shell for an opened content package.
    pub fn new(cfg: ViewerAppConfig) -> Self {
        let mut catalog = AssetCatalog::from_resolver(&cfg.package.resolver);
        if cfg.smoke_test.is_some()
            && cfg.initial_zone.is_none()
            && let Some(mesh_id) = catalog.select_first_mesh()
        {
            tracing::info!(asset = %mesh_id, "smoke test selected first mesh");
        }
        let preserve_camera = cfg.camera_path.is_some();
        let camera_save_path = cfg
            .camera_path
            .unwrap_or_else(|| PathBuf::from(DEFAULT_CAMERA_SAVE_NAME));
        let now = monotonic_now();
        Self {
            package: cfg.package,
            #[cfg(feature = "dev")]
            folder_reload: cfg.folder_reload,
            catalog,
            camera: cfg.camera,
            camera_save_path,
            search_query: String::new(),
            status_message: None,
            window: None,
            profile: Some(cfg.profile),
            render_settings: cfg.render_settings,
            assets: None,
            overlay: None,
            current: None,
            zones: None,
            world: None,
            initial_zone: cfg.initial_zone,
            debug: DebugViews {
                grid: true,
                ..Default::default()
            },
            frame_pending: false,
            preserve_camera,
            renderer: None,
            egui: None,
            smoke_test: cfg.smoke_test,
            grid_half_extent: cfg.grid_half_extent,
            fly_speed: cfg.fly_speed,
            frame_timer: FrameTimer::with_max_step(cfg.max_step),
            last_dt_secs: 1.0 / 60.0,
            pending_dt: Duration::ZERO,
            max_step: cfg.max_step,
            started_at: now,
            frames: 0,
            stats_file: cfg.stats_file,
            developer: cfg.developer,
            stats_level: 0,
            stats_window: crate::stats::Window::default(),
            stats_clock: None,
            stats_pending: None,
            error: None,
            held_keys: HashSet::new(),
            modifiers: Modifiers::default(),
            left_drag: false,
            middle_drag: false,
            right_drag: false,
            last_cursor: None,
            ime_enabled: false,
        }
    }

    #[cfg(feature = "dev")]
    fn reload_folder(
        &mut self,
        gpu: &cs_render::GpuDevice,
        size: PixelSize,
        options: RenderOptions,
    ) -> Result<()> {
        let Some(snapshot) = self
            .folder_reload
            .as_mut()
            .and_then(crate::reload::FolderReload::poll)
        else {
            return Ok(());
        };
        let (resolver, profile) = snapshot?;
        let mut catalog = AssetCatalog::from_resolver(&resolver);
        if let Some(id) = self.catalog.selected_id() {
            catalog.select(id.clone());
        }
        let zones = zones_for_release(&resolver, &profile)?;
        let mut assets = Assets::new(gpu.clone(), resolver.clone(), profile, &self.render_settings)?;
        let mut world = None;
        let mut camera = self.camera.clone();
        if let Some(id) = self.world.as_ref().map(WorldScene::id) {
            let zones = zones
                .as_ref()
                .ok_or("developer package has no usable zones table")?;
            WorldScene::enter(
                &mut world,
                zones,
                id,
                &mut assets,
                &mut camera,
                WorldEntry {
                    options,
                    size,
                    preserve_camera: true,
                    capture: None,
                    objects: &[],
                },
            )?;
        }
        let (current, status) = match catalog.selected() {
            Some(selected) => match Preview::load(&mut assets, &selected.id, selected.kind) {
                Ok(preview) => (Some(preview.into()), None),
                Err(error) if self.current.is_none() => (None, Some(error.to_string())),
                Err(error) => return Err(error),
            },
            None => (None, None),
        };
        crate::reload::log_changes(&self.package.resolver, &resolver);
        self.package.resolver = resolver;
        self.assets = Some(assets);
        self.catalog = catalog;
        self.zones = zones;
        self.world = world;
        self.current = current;
        self.status_message = status;
        Ok(())
    }

    fn record_statistics(&mut self) -> Result<()> {
        let Some((start, render)) = self.stats_pending.take() else {
            return Ok(());
        };
        let now = monotonic_now();
        let clock = *self.stats_clock.get_or_insert(start);
        let begin = start.saturating_sub(clock);
        let end = now.saturating_sub(clock);
        let frame_ms = now.saturating_sub(start).as_secs_f64() * 1000.0;
        if self.stats_level != 0 {
            self.stats_window
                .push(end, crate::stats::Sample::windowed(frame_ms, render));
        }
        if let (Some(file), Some(assets)) = (&mut self.stats_file, &self.assets) {
            let entities = usize::from(self.current.as_ref().is_some_and(|object| {
                self.world.is_none() && matches!(object.preview, Preview::Character(_))
            }));
            file.record(
                begin,
                end,
                crate::stats::Sample::windowed(frame_ms, render),
                || crate::stats::Gauges::read(assets, self.world.as_ref(), entities).windowed(),
            )?;
        }
        Ok(())
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    fn fail(&mut self, ctx: &mut WindowContext<'_>, message: String) {
        tracing::error!("{message}");
        if self.error.is_none() {
            self.error = Some(message);
        }
        ctx.exit();
    }

    fn frame_current_asset(&mut self) {
        if let Some(world) = &self.world {
            self.status_message = world
                .reset_camera(&mut self.camera)
                .err()
                .map(|error| error.to_string());
            return;
        }
        let bounds = self
            .current
            .as_ref()
            .map(|object| object.preview.bounds())
            .unwrap_or_else(|| Aabb::new(Vec3::new(-1.0, 0.0, -1.0), Vec3::new(1.0, 2.0, 1.0)));
        self.camera.frame_bounds(bounds);
        self.status_message = Some("Framed bounds".to_owned());
    }

    fn load_selection(&mut self) -> bool {
        self.world = None;
        self.current = None;
        let (Some(selected), Some(assets)) = (self.catalog.selected(), self.assets.as_mut()) else {
            return true;
        };
        assets.prune();
        match Preview::load(assets, &selected.id, selected.kind) {
            Ok(preview) => {
                let bounds = preview.bounds();
                self.current = Some(preview.into());
                if !self.preserve_camera {
                    self.camera.frame_bounds(bounds);
                }
                self.preserve_camera = false;
                self.status_message = None;
                true
            }
            Err(error) => {
                let message = format!("{}: {error}", selected.id);
                tracing::warn!("{message}");
                self.status_message = Some(message);
                false
            }
        }
    }

    fn load_zone(&mut self, id: u32, size: PixelSize, options: RenderOptions) -> Result<()> {
        let zones = self.zones.as_ref().ok_or("release has no usable zones table")?;
        let assets = self.assets.as_mut().ok_or("viewer assets are unavailable")?;
        WorldScene::enter(
            &mut self.world,
            zones,
            id,
            assets,
            &mut self.camera,
            WorldEntry {
                options,
                size,
                preserve_camera: self.preserve_camera,
                capture: None,
                objects: &[],
            },
        )
        .map_err(|error| format!("zone {id}: {error}"))?;
        self.catalog.clear_selection();
        self.current = None;
        self.preserve_camera = false;
        self.status_message = None;
        Ok(())
    }

    fn save_camera(&mut self) {
        match self.camera.save_file(&self.camera_save_path) {
            Ok(()) => {
                let msg = format!("Saved camera to {}", self.camera_save_path.display());
                tracing::info!(path = %self.camera_save_path.display(), "saved camera state");
                self.status_message = Some(msg);
            }
            Err(e) => {
                let msg = format!("Camera save failed: {e}");
                tracing::error!(error = %e, "failed to save camera state");
                self.status_message = Some(msg);
            }
        }
    }

    fn handle_camera_input(&mut self, input: &InputEvent) {
        let ui_wants_pointer = self.egui.as_ref().is_some_and(EguiBridge::wants_pointer);
        let ui_wants_keyboard = self.egui.as_ref().is_some_and(EguiBridge::wants_keyboard);

        match input {
            InputEvent::MouseButton {
                button,
                state,
                position,
                ..
            } => {
                let pressed = *state == ButtonState::Pressed;
                if pressed && ui_wants_pointer {
                    return;
                }
                self.last_cursor = Some(*position);
                match button {
                    MouseButton::Left => self.left_drag = pressed,
                    MouseButton::Middle => self.middle_drag = pressed,
                    MouseButton::Right => self.right_drag = pressed,
                    _ => {}
                }
            }
            InputEvent::CursorMoved(pos) => {
                if let Some(prev) = self.last_cursor {
                    let dx = (pos.x - prev.x) as f32;
                    let dy = (pos.y - prev.y) as f32;
                    if self.left_drag || self.right_drag {
                        self.camera
                            .rotate(-dx * ORBIT_RADIANS_PER_PIXEL, -dy * ORBIT_RADIANS_PER_PIXEL);
                    } else if self.middle_drag {
                        self.camera.pan(dx, dy);
                    }
                }
                self.last_cursor = Some(*pos);
            }
            InputEvent::CursorLeft => {
                self.last_cursor = None;
            }
            InputEvent::Wheel(steps) if !ui_wants_pointer => match self.camera.mode {
                CameraMode::Orbit => self.camera.zoom(steps.y),
                CameraMode::FreeFly => {
                    self.fly_speed = (self.fly_speed * 1.15_f32.powf(steps.y)).clamp(0.2, 500.0);
                }
            },
            InputEvent::Key(key) => {
                let PhysicalKey::Code(code) = key.physical else {
                    return;
                };
                if key.state == ButtonState::Released {
                    self.held_keys.remove(&code);
                    return;
                }
                if ui_wants_keyboard {
                    return;
                }
                self.held_keys.insert(code);
                if key.repeat {
                    return;
                }
                match code {
                    KeyCode::Tab if self.world.is_none() => {
                        self.camera.toggle_mode();
                        tracing::debug!(mode = ?self.camera.mode, "toggled camera mode");
                    }
                    KeyCode::KeyF => self.frame_current_asset(),
                    KeyCode::KeyC => self.save_camera(),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

impl App for ViewerApp {
    fn started(&mut self, ctx: &mut WindowContext<'_>) {
        self.started_at = monotonic_now();
        self.frame_timer.reset();
        let Some(profile) = &self.profile else { return };
        match WindowRenderer::new(ctx, &self.render_settings, profile.render) {
            Ok(window) => self.window = Some(window),
            Err(error) => self.fail(ctx, error.to_string()),
        }
    }

    fn event(&mut self, ctx: &mut WindowContext<'_>, event: PlatformEvent) {
        if let Some(egui) = self.egui.as_mut() {
            egui.on_event(&event);
        }
        match &event {
            PlatformEvent::Window(WindowEvent::CloseRequested) => {
                tracing::info!("close requested");
                ctx.exit();
            }
            PlatformEvent::Window(WindowEvent::FocusChanged { focused: false }) => {
                self.held_keys.clear();
                self.modifiers = Modifiers::default();
                self.left_drag = false;
                self.middle_drag = false;
                self.right_drag = false;
            }
            PlatformEvent::Input(InputEvent::Modifiers(modifiers)) => self.modifiers = *modifiers,
            PlatformEvent::Input(input) => {
                if let InputEvent::Key(key) = input
                    && key.physical == PhysicalKey::Code(KeyCode::KeyF)
                    && key.state == ButtonState::Pressed
                    && !key.repeat
                    && self.modifiers.control
                    && self.modifiers.shift
                {
                    self.stats_level = (self.stats_level + 1) % if self.developer { 4 } else { 3 };
                } else {
                    self.handle_camera_input(input);
                }
            }
            _ => {}
        }
    }

    fn update(&mut self, ctx: &mut WindowContext<'_>) {
        let step = self.frame_timer.tick();
        self.pending_dt = self.pending_dt.saturating_add(step.dt).min(self.max_step);
        self.last_dt_secs = step.dt.as_secs_f32();
        let size = ctx.size();
        if let Some(assets) = &self.assets
            && !size.is_empty()
        {
            let tick = tick_scene(
                assets,
                &mut self.camera,
                self.world.as_mut(),
                self.current.as_mut_slice(),
                (size, self.debug),
                step.dt.min(self.max_step),
            );
            if let Err(error) = tick {
                if let Some(id) = self.world.as_ref().map(WorldScene::id) {
                    return self.fail(ctx, format!("zone {id}: {error}"));
                }
                if self.smoke_test.is_some() {
                    return self.fail(ctx, error.to_string());
                }
                self.current = None;
                self.status_message = Some(format!("Preview failed: {error}"));
            }
        }

        // Sync OS IME state with whether egui currently has a text widget focused.
        let want_ime = self.egui.as_ref().is_some_and(EguiBridge::wants_keyboard);
        if want_ime != self.ime_enabled {
            self.ime_enabled = want_ime;
            ctx.set_text_input(want_ime);
        }

        if self.camera.mode == CameraMode::FreeFly && !want_ime {
            let forward = f32::from(self.held_keys.contains(&KeyCode::KeyW))
                - f32::from(self.held_keys.contains(&KeyCode::KeyS));
            let right = f32::from(self.held_keys.contains(&KeyCode::KeyD))
                - f32::from(self.held_keys.contains(&KeyCode::KeyA));
            let up = f32::from(
                self.held_keys.contains(&KeyCode::KeyE) || self.held_keys.contains(&KeyCode::Space),
            ) - f32::from(
                self.held_keys.contains(&KeyCode::KeyQ) || self.held_keys.contains(&KeyCode::ControlLeft),
            );
            let boost = if self.held_keys.contains(&KeyCode::ShiftLeft)
                || self.held_keys.contains(&KeyCode::ShiftRight)
            {
                3.0
            } else {
                1.0
            };
            self.camera
                .fly_move(forward, right, up, self.fly_speed * boost, self.last_dt_secs);
        }

        if self.smoke_test.is_some() && monotonic_now().saturating_sub(self.started_at) > SMOKE_TEST_TIMEOUT {
            let msg = format!(
                "smoke test timed out after {}s with {} frames rendered",
                SMOKE_TEST_TIMEOUT.as_secs(),
                self.frames
            );
            self.fail(ctx, msg);
        }
    }

    fn render(&mut self, ctx: &mut WindowContext<'_>) {
        let Some(window) = self.window.as_mut() else {
            return;
        };
        match window.poll_frame() {
            Ok(Some(result)) => {
                self.frame_pending = false;
                if result == FrameResult::Presented {
                    self.frames += 1;
                    if let Err(error) = self.record_statistics() {
                        return self.fail(ctx, error.to_string());
                    }
                } else {
                    self.stats_pending = None;
                }
            }
            Ok(None) => {}
            Err(error) => return self.fail(ctx, error.to_string()),
        }
        if self.smoke_test.is_some_and(|target| self.frames >= target) {
            tracing::info!(frames = self.frames, "smoke test done; closing the window");
            ctx.exit();
            return;
        }
        let Some(window) = self.window.as_ref() else {
            return;
        };
        if self.frame_pending || window.gpu().is_none() || !window.retry_delay().is_zero() {
            std::thread::sleep(window.retry_delay());
            return;
        }
        let Some(gpu) = window.gpu().cloned() else { return };
        let options = window.options();
        if let Some(profile) = self.profile.take() {
            let assets = Assets::new(
                gpu.clone(),
                self.package.resolver.clone(),
                profile,
                &self.render_settings,
            );
            let renderer = SceneRenderer::new(&gpu, options);
            match (assets, renderer) {
                (Ok(assets), Ok(renderer)) => {
                    match zones_for_release(&self.package.resolver, &assets.profile) {
                        Ok(zones) => self.zones = zones,
                        Err(error) if self.initial_zone.is_some() => {
                            return self.fail(ctx, error.to_string());
                        }
                        Err(error) => {
                            tracing::warn!(%error, "could not open zones table");
                            self.status_message = Some(error.to_string());
                        }
                    }
                    self.assets = Some(assets);
                    self.renderer = Some(renderer);
                }
                (Err(error), _) | (_, Err(error)) => return self.fail(ctx, error.to_string()),
            }
            self.overlay = Some(Overlay::new(&gpu, options));
            self.egui = Some(EguiBridge::new(
                ctx.size(),
                ctx.scale_factor(),
                gpu.device().limits().max_texture_dimension_2d as usize,
            ));
            if self.initial_zone.is_none() && !self.load_selection() && self.smoke_test.is_some() {
                return self.fail(ctx, self.status_message.clone().unwrap_or_default());
            }
        }
        let size = ctx.size();
        if size.is_empty() || !ctx.is_rendering() {
            return;
        }
        if let Some(id) = self.initial_zone.take()
            && let Err(error) = self.load_zone(id, size, options)
        {
            return self.fail(ctx, error.to_string());
        }
        #[cfg(feature = "dev")]
        if let Err(error) = self.reload_folder(&gpu, size, options) {
            tracing::warn!(%error, "could not reload developer package");
            self.status_message = Some(error.to_string());
        }
        let (Some(assets), Some(renderer), Some(egui), Some(overlay)) = (
            &mut self.assets,
            &mut self.renderer,
            &mut self.egui,
            &mut self.overlay,
        ) else {
            return;
        };
        let frame_start = monotonic_now();
        let status = self.status_message.as_deref();
        let mut actions = ui::UiActions::default();
        let mut character_action = None;
        let mut world_control_error = None;
        let active_zone = self.world.as_ref().map(WorldScene::id);
        let elapsed = monotonic_now().saturating_sub(self.started_at).as_secs_f64();
        let full_output = egui.run(elapsed, self.last_dt_secs, |ui| {
            if self.stats_level != 0 {
                self.stats_window.draw(ui, self.stats_level);
            }
            actions = ui::draw_viewer_ui(
                ui,
                &self.package.origin,
                ui::BrowserSelection {
                    catalog: &self.catalog,
                    zones: self.zones.as_ref(),
                    active_zone,
                },
                &mut self.search_query,
                &self.camera,
                status,
            );
            if let Some(world) = self.world.as_mut() {
                world_control_error = controller::draw_world_controls(ui, world).err();
                return;
            }
            let character = self
                .current
                .as_mut()
                .and_then(|object| match &mut object.preview {
                    Preview::Character(character) => Some(character.as_mut()),
                    Preview::Geometry(_) => None,
                });
            character_action =
                controller::draw_preview_controls(ui, &mut self.debug, character, &assets.part_ids);
        });
        if let Some(error) = world_control_error {
            self.status_message = Some(error.to_string());
        }
        if let Some(action) = character_action
            && let Some(Object {
                preview: Preview::Character(character),
                ..
            }) = self.current.as_mut()
        {
            self.status_message = character
                .apply(assets, action)
                .err()
                .map(|error| error.to_string());
        }
        let overlay = overlay.prepare(&gpu, size, full_output, egui.context());
        // The time since the last draw, for the texture animation clocks; the tick advanced everything else.
        let dt = std::mem::take(&mut self.pending_dt);
        let prepared = if let Some(world) = self.world.as_mut() {
            let id = world.id();
            match draw_world(world, size, assets, &mut self.camera) {
                Ok(prepared) => prepared,
                Err(error) => return self.fail(ctx, format!("zone {id}: {error}")),
            }
        } else {
            let view = View::preview(&self.camera, size, dt, self.debug);
            match draw_preview(
                renderer,
                size,
                assets,
                self.current.as_mut_slice(),
                &view,
                self.grid_half_extent,
            ) {
                Ok(prepared) => prepared,
                Err(error) if self.current.is_some() && self.smoke_test.is_none() => {
                    self.current = None;
                    self.status_message = Some(format!("Preview failed: {error}"));
                    match renderer.prepare(size, assets, &mut [], &view, self.grid_half_extent) {
                        Ok(prepared) => prepared,
                        Err(error) => return self.fail(ctx, error.to_string()),
                    }
                }
                Err(error) => return self.fail(ctx, error.to_string()),
            }
        };
        let Some(window) = self.window.as_mut() else {
            return;
        };
        let stats = prepared.stats();
        match window.request_frame(ctx, CLEAR, move |pass, _| {
            prepared.present(pass);
            overlay.draw(pass);
        }) {
            Ok(requested) => {
                self.frame_pending = requested;
                if requested && (self.stats_level != 0 || self.stats_file.is_some()) {
                    self.stats_pending = Some((frame_start, stats));
                }
            }
            Err(error) => return self.fail(ctx, error.to_string()),
        }
        if let Some(asset_id) = actions.select_asset
            && self.catalog.select(asset_id)
        {
            self.load_selection();
        }
        if let Some(id) = actions.select_zone
            && let Err(error) = self.load_zone(id, size, options)
        {
            tracing::warn!(%error, "zone load failed");
            self.status_message = Some(error.to_string());
        }
        if actions.toggle_camera_mode && self.world.is_none() {
            self.camera.toggle_mode();
        }
        if actions.frame_camera {
            self.frame_current_asset();
        }
        if actions.save_camera {
            self.save_camera();
        }
    }

    fn stopping(&mut self) {
        self.world = None;
        self.current = None;
        self.assets = None;
        self.renderer = None;
        self.overlay = None;
        self.window = None;
        self.egui = None;
    }
}

/// ENG-013: the viewer's own tick at F6, once per loop turn by the clamped frame step `dt`. An entered zone advances
/// its stages and effects here (ENG-011 steps 4 and 5); a previewed character advances its animation controllers and
/// pulse clock and simulates its cloak at the update LOD from this turn's camera (ANI-050). The draw only draws them.
fn tick_scene(
    assets: &Assets,
    camera: &mut Camera,
    world: Option<&mut WorldScene>,
    objects: &mut [Object],
    (size, debug): (PixelSize, DebugViews),
    dt: Duration,
) -> Result<()> {
    if let Some(world) = world {
        return world.settle_frame(size, assets, camera, dt);
    }
    let view = View::preview(camera, size, dt, debug);
    for object in objects {
        if let Preview::Character(character) = &mut object.preview {
            character.update_preview(assets, &view, object.placement, dt)?;
        }
    }
    Ok(())
}

/// The viewer's draw of an entered zone (F9, ENG-012): it only prepares draw data from the state the tick left.
fn draw_world(
    world: &mut WorldScene,
    size: PixelSize,
    assets: &Assets,
    camera: &mut Camera,
) -> Result<PreparedScene> {
    world.prepare_with(
        size,
        assets,
        camera,
        Duration::ZERO,
        WorldFrame {
            draw_only: true,
            ..WorldFrame::default()
        },
    )
}

/// The viewer's draw of a previewed asset (F9). A character's controllers, pulse clock and cloak are left to the tick
/// (ANI-050), also on a draw before the tick has first reached a newly loaded character; `view.elapsed` only drives
/// the texture animation clocks.
fn draw_preview(
    renderer: &mut SceneRenderer,
    size: PixelSize,
    assets: &Assets,
    objects: &mut [Object],
    view: &View,
    grid: i32,
) -> Result<PreparedScene> {
    for object in &mut *objects {
        if let Preview::Character(character) = &mut object.preview {
            character.hold_preview();
        }
    }
    renderer.prepare(size, assets, objects, view, grid)
}

#[cfg(test)]
#[cfg(feature = "gpu")]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use cs_pack_core::{AssetKind, Limits};
    use cs_platform::config::LoadOptions;
    use cs_render::GpuDevice;

    use super::*;

    // ENG-013, ANI-050: the viewer's tick (F6) advances a previewed character's animation and simulates its cloak
    // once per frame; its draw (F9), given the frame's elapsed time, advances neither, also before the first tick.
    #[test]
    fn ani_050_the_viewer_tick_simulates_the_cloak_and_its_draw_does_not() {
        const DT: Duration = Duration::from_millis(50);
        let size = PixelSize::new(128, 96);
        let folder = tempfile::tempdir().unwrap();
        cs_testdata::generate(folder.path()).unwrap();
        let package = crate::package::open_folder(folder.path(), Limits::default()).unwrap();
        let config = crate::config::registry()
            .unwrap()
            .load_with_env(LoadOptions::default(), &BTreeMap::new(), &[])
            .unwrap();
        let settings = crate::config::ViewerSettings::from_config(&config)
            .unwrap()
            .render_settings();
        let profile = RuntimeProfile::load(&package.resolver, &[]).unwrap();
        let gpu = GpuDevice::headless().unwrap();
        let mut assets = Assets::new(gpu.clone(), Arc::clone(&package.resolver), profile, &settings).unwrap();
        let mut renderer = SceneRenderer::new(&gpu, settings.render_options(assets.profile.render)).unwrap();
        let id = "characters/hero/hero.cschr".parse().unwrap();
        let preview = Preview::load(&mut assets, &id, AssetKind::Character).unwrap();
        let mut camera = Camera::default();
        camera.frame_bounds(preview.bounds());
        let mut objects = vec![Object::from(preview)];
        let state = |objects: &[Object]| match &objects[0].preview {
            Preview::Character(character) => (character.cloak_positions(), character.frame()),
            Preview::Geometry(_) => unreachable!("a character preview"),
        };
        let draw = |objects: &mut [Object], renderer: &mut SceneRenderer, camera: &Camera| {
            let view = View::preview(camera, size, DT, DebugViews::default());
            drop(draw_preview(renderer, size, &assets, objects, &view, 0).unwrap());
        };
        let initial = state(&objects);
        assert!(!initial.0.is_empty(), "the fixture character wears a cloak");
        draw(&mut objects, &mut renderer, &camera);
        assert_eq!(
            state(&objects),
            initial,
            "a draw before the first tick advanced the character"
        );
        for frame in 1..=3 {
            let before = state(&objects);
            tick_scene(
                &assets,
                &mut camera,
                None,
                &mut objects,
                (size, DebugViews::default()),
                DT,
            )
            .unwrap();
            let ticked = state(&objects);
            assert_ne!(
                ticked.0[0], before.0[0],
                "frame {frame}: the tick did not simulate the cloak"
            );
            assert_ne!(
                ticked.1, before.1,
                "frame {frame}: the tick did not advance the animation"
            );
            draw(&mut objects, &mut renderer, &camera);
            assert_eq!(
                state(&objects),
                ticked,
                "frame {frame}: the draw advanced the character"
            );
        }
    }

    // REN-061: every mesh and character of a folder package renders to PNGs without a window, one per mesh and one
    // per sampled clip frame of a character; a zone mode without the zone fails without rendering.
    #[test]
    fn ren_061_render_all_writes_a_png_per_mesh_and_per_character_clip_sample() {
        use cs_pack_core::Role;

        use crate::args::{Bench, CrowdMode, FlyThrough, Headless};

        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("content");
        cs_testdata::generate(&folder).unwrap();
        let package = crate::package::open_folder(&folder, Limits::default()).unwrap();
        let config = crate::config::registry()
            .unwrap()
            .load_with_env(LoadOptions::default(), &BTreeMap::new(), &[])
            .unwrap();
        let mut settings = crate::config::ViewerSettings::from_config(&config)
            .unwrap()
            .render_settings();
        settings.resolution = PixelSize::new(48, 36);
        let profile = || RuntimeProfile::load(&package.resolver, &[]).unwrap();
        let out = root.path().join("shots");
        crate::headless::run(
            Headless::RenderAll { out_dir: out.clone() },
            None,
            Arc::clone(&package.resolver),
            profile(),
            settings.clone(),
        )
        .unwrap();
        let mut meshes = 0;
        let mut characters = 0;
        for asset in package.resolver.assets_for(Role::Both) {
            let entry = asset.entry();
            let png = match entry.kind {
                AssetKind::Mesh => {
                    meshes += 1;
                    out.join(format!("{}.png", entry.id))
                }
                AssetKind::Character => {
                    characters += 1;
                    out.join(format!("{}/clip-0000-start.png", entry.id))
                }
                _ => continue,
            };
            let (image, _) = cs_engine::capture::images::read_png(&png).unwrap();
            assert_eq!((image.width, image.height), (48, 36), "{}", png.display());
            let (pixels, _) = image.rgba.as_chunks::<4>();
            assert!(
                pixels.iter().any(|pixel| *pixel != pixels[0]),
                "{} is flat",
                png.display()
            );
        }
        assert!(
            meshes > 0 && characters > 0,
            "{meshes} meshes, {characters} characters"
        );

        for mode in [
            Headless::FlyThrough {
                selection: FlyThrough::Zone(65_535),
                frames: 1,
            },
            Headless::Bench(Bench {
                zone: 65_535,
                size: PixelSize::new(48, 36),
                frames: Some(1),
                crowd: None,
                crowd_mode: CrowdMode::Representative,
            }),
        ] {
            let error = crate::headless::run(
                mode,
                None,
                Arc::clone(&package.resolver),
                profile(),
                settings.clone(),
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("zone"), "{error}");
        }
    }
}
