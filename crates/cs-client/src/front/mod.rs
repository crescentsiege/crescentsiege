//! Front-end screen and session interfaces (GST-001, GST-195 to GST-197).

pub mod actions;
#[path = "../skills/buffs/runtime.rs"]
pub(crate) mod buff_runtime;
#[path = "../m11/clan_runtime.rs"]
pub(crate) mod clan_runtime;
#[path = "../skills/class_window/runtime.rs"]
mod class_window_runtime;
pub mod cursor;
#[path = "../hud/runtime.rs"]
mod hud_runtime;
#[path = "../items/runtime.rs"]
pub(crate) mod item_runtime;
pub mod messages;
#[path = "../m10/runtime.rs"]
mod nqp_runtime;
#[path = "../m11/runtime.rs"]
mod social_runtime;
#[path = "../m12/runtime.rs"]
mod war_runtime;
pub use crate::m10::{EndScreen, ServerClock};
#[path = "../world/pick.rs"]
pub mod pick;
pub mod roles;
pub mod screens;
pub mod session;
#[path = "../skills/window/runtime.rs"]
pub(crate) mod skill_window_runtime;
#[cfg(test)]
pub(crate) mod social_test;
mod stats_runtime;
pub mod stub;
#[path = "../items/trade/runtime.rs"]
mod trade_runtime;
pub mod window_icon;
mod window_settings;

pub use actions::ScreenAction;
pub use session::SessionPort;

/// The active screen (GST-001). The world list and character overlays live on their parent screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Startup,
    Splash,
    Login,
    NationSelect,
    CharacterSelect,
    Loading,
    World,
}

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc,
        mpsc::{self, Receiver, SyncSender},
    },
    time::Duration,
};

use cs_engine::{
    clock::FrameTime,
    frame::{FrameHost, FrameStep, HeadlessAudio},
    loading::{ApplyBudget, LoadState, Loading, LoadingContext, LoadingPhase, ResultUploads},
};
use cs_formats::{layout::Rect, strings::format::Value};
use cs_platform::window::WindowEvent;
use cs_profile::{Profile, engine::front as config};
use cs_render::resources::UploadBudget;
use cs_ui::{
    CursorShape, ImePurpose, UiEvent, UiPlatform, UiRuntime,
    controls::{ControlSettings, Controls},
    input::{InputEvent, InputSampler},
    message_box::BoxControls,
    placement::UiScale,
    text::{AtlasConfig, TextEngine, WrapMode},
    windows::{WindowId, WindowManager},
};

use crate::{
    input::routing::{ClientInput, UiScope, WindowRequest},
    settings::{
        store::SettingsStore,
        window::{DisplayEdit, Service, SettingsWindows, Strings as SettingsStrings},
    },
};
use messages::*;
use roles::{ContentError, ControlRoles, FrontContent, LoadingDisplay, PostedBox};
use screens::{
    create::CreateDraft,
    handover::Handover,
    loading::ZoneLoading,
    login::LoginState,
    rename::Rename,
    select::SelectState,
    splash::Splash,
    world::{LeavingWorld, WorldPlayer, ZoneChange},
    world_list::WorldList,
};

impl Screen {
    pub fn name(self) -> &'static str {
        match self {
            Self::Startup => "startup",
            Self::Splash => "splash",
            Self::Login => "login",
            Self::NationSelect => "nation_select",
            Self::CharacterSelect => "character_select",
            Self::Loading => "loading",
            Self::World => "world",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrontState {
    pub screen: Screen,
    pub visible_windows: Vec<String>,
    pub boxes: Vec<PostedBox>,
    pub slots: Vec<Option<CharacterSummary>>,
    pub camera_path: Option<String>,
    pub camera_time: f64,
    pub nation: Option<u8>,
    pub cursor_nation: u32,
    pub ui_input_enabled: bool,
    pub loading: Option<LoadingDisplay>,
    pub exit_code: Option<u8>,
}

/// The states a REF-014 capture may hold the loading window at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadingOverride {
    Progress { phase: LoadingPhase, percent: u8 },
    WorldData { page: u64, count: u8 },
}

#[derive(Debug, Clone)]
pub struct StartupChecks {
    pub developer: bool,
    pub manifests_match: bool,
    pub launch_token_valid: bool,
}

impl StartupChecks {
    /// A fresh load tracker. A wait requested in play fails its assertion only in developer mode (ENG-071,
    /// ENG-081, Q-1563); a developer build without it returns at once and logs, as a release build does.
    pub fn loading(&self) -> Loading {
        Loading::with_developer_checks(self.developer)
    }

    pub fn failure(&self) -> Option<&'static str> {
        if self.developer {
            None
        } else if !self.manifests_match {
            Some("startup.outdated")
        } else if !self.launch_token_valid {
            Some("startup.use_launcher")
        } else {
            None
        }
    }
}

#[derive(Debug, Clone)]
pub struct FrontOptions {
    pub startup: StartupChecks,
    pub language: String,
    pub viewport: [u32; 2],
    pub scale: UiScale,
    pub build: String,
    pub content_release: u64,
    pub release_hash: [u8; 32],
    pub realm: String,
    pub login_host: String,
    pub login_port: u16,
    pub website: Option<String>,
    pub allow_registration: bool,
    /// How long F3 may wait for `blocking` requests in a loading context: `engine.loading_wait_ms` (ENG-070).
    pub loading_wait: Duration,
    /// F3's apply budgets and F4's dispatch limits (ENG-048, ENG-092).
    pub limits: FrameLimits,
}

/// The frame thread's F3 and F4 limits and its late-sound limit (ENG-048, ENG-068, ENG-092, ENG-140).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameLimits {
    /// Time F3 may spend applying results in play: `engine.apply_ms` (ENG-048).
    pub apply: Duration,
    /// Time F3 may spend applying results in a loading context: `engine.apply_loading_ms` (ENG-048).
    pub apply_loading: Duration,
    /// Messages F4 dispatches at most in one frame: `engine.dispatch_max` (ENG-092).
    pub dispatch_max: u32,
    /// Time after which F4 stops dispatching in play, checked after each message: `engine.dispatch_ms` (ENG-092).
    pub dispatch: Duration,
    /// The same in a loading context: `engine.dispatch_loading_ms` (ENG-092).
    pub dispatch_loading: Duration,
    /// How long after its request a sound whose asset was not ready still starts; later, it is dropped and
    /// counted: `engine.sound_late_max` (ENG-068).
    pub sound_late_max: Duration,
    /// Bytes a frame may upload to the GPU in play: REN-003's per-frame budget, `render.upload_budget_mib`
    /// (ENG-048).
    pub upload: usize,
    /// Bytes a frame may upload to the GPU in a loading context: `engine.upload_loading_mib` (ENG-048).
    pub upload_loading: usize,
}

impl FrameLimits {
    /// ENG-140's defaults.
    pub const DEFAULT: Self = Self {
        apply: Duration::from_millis(2),
        apply_loading: Duration::from_millis(25),
        dispatch_max: 2_000,
        dispatch: Duration::from_millis(2),
        dispatch_loading: Duration::from_millis(8),
        sound_late_max: cs_audio::mixer::DEFAULT_LATE_MAX,
        upload: cs_render::settings::DEFAULT_UPLOAD_BUDGET,
        upload_loading: Loading::DEFAULT_UPLOAD_LOADING,
    };

    /// F3's budget in `context`, with `wait` (`engine.loading_wait_ms`) as the loading wait (ENG-048, ENG-070).
    pub fn apply_budget(&self, context: LoadingContext, wait: Duration) -> ApplyBudget {
        ApplyBudget {
            apply: if context == LoadingContext::Play {
                self.apply
            } else {
                self.apply_loading
            },
            wait,
        }
    }

    /// The upload budget of a frame in `context`: REN-003's in play, `engine.upload_loading_mib` in a loading
    /// context (ENG-048). F3's loop and every cache of the frame share it (Q-1650).
    pub fn upload_budget(&self, context: LoadingContext) -> usize {
        if context == LoadingContext::Play {
            self.upload
        } else {
            self.upload_loading
        }
    }

    /// F4's time limit in `context` (ENG-092).
    pub fn dispatch_time(&self, context: LoadingContext) -> Duration {
        if context == LoadingContext::Play {
            self.dispatch
        } else {
            self.dispatch_loading
        }
    }
}

impl Default for FrameLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Default for FrontOptions {
    fn default() -> Self {
        Self {
            startup: StartupChecks {
                developer: false,
                manifests_match: true,
                launch_token_valid: false,
            },
            language: String::new(),
            viewport: [1024, 768],
            scale: UiScale::resolve(Some(1.0), 1.0),
            build: env!("CARGO_PKG_VERSION").into(),
            content_release: 0,
            release_hash: [0; 32],
            realm: String::new(),
            login_host: String::new(),
            login_port: 1,
            website: None,
            allow_registration: true,
            loading_wait: Loading::DEFAULT_WAIT,
            limits: FrameLimits::DEFAULT,
        }
    }
}

/// Commands for the application services around the shared screen runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrontCommand {
    OpenOptions,
    OpenExitMenuOptions,
    SettingsService(Service),
    OpenHomepage,
    SaveHotkeys,
    SaveSettings,
    SaveWorldGroup(u8),
    HideGameWindow,
    ShowEndScreen,
    Exit(u8),
}

/// Owns the active screen and applies all requested transitions at F1. The headless
/// executable, tests and future window/capture hosts use the same frame entry points.
pub struct FrontRuntime {
    pub content: FrontContent,
    pub ui: UiRuntime,
    pub cursor: cursor::FrontCursor,
    pub controls: Controls,
    pub(crate) settings: SettingsWindows,
    pub input: ClientInput,
    pub loading: Loading,
    roles: ControlRoles,
    pub(crate) options: FrontOptions,
    startup_failure: Option<(&'static str, Option<String>)>,
    port: Box<dyn SessionPort>,
    audio: HeadlessAudio,
    front_audio: cs_audio::game::front::FrontAudio,
    /// The client's worker pool, on which the splash sound and front-end music open and decode (ENG-041, AUD-003).
    /// Without it (tests, captures) they open and decode as the mixer renders, as before.
    sound_tasks: Option<cs_engine::tasks::TaskSender>,
    /// The client's asset manager (ENG-050): its finished loads are applied at F3, and the statistics read it.
    assets: Option<cs_engine::assets::manager::AssetManager>,
    /// The provider UI sounds play from ([`Self::play_ui_sound`]); without one they are not played.
    ui_sound_assets: Option<Box<dyn cs_audio::game::events::SoundAssets>>,
    /// Story scene and arena lobby tracks for the world's music player (AUD-053, WKC-075).
    world_music: Vec<cs_audio::game::music::MusicRequest>,
    ui_sounds: UiSounds,
    splash: Splash,
    screen: Screen,
    pending_screen: Option<Screen>,
    entered: f64,
    pub(crate) time: FrameTime,
    boxes: Vec<PostedBox>,
    windows: Vec<WindowId>,
    slots: Vec<Option<CharacterSummary>>,
    nation: Option<u8>,
    pending_nation: Option<u8>,
    camera_path: Option<String>,
    camera_time: f64,
    select_slot: u8,
    select: SelectState,
    help_tab: screens::HelpTab,
    rename: Option<Rename>,
    create: Option<CreateDraft>,
    create_pending: Option<u8>,
    settings_world: Option<u16>,
    handover: Option<Handover>,
    follow_chosen_clip: bool,
    player: Option<WorldPlayer>,
    camera_adjustments: Option<crate::world::camera::Adjustments>,
    pub(crate) world_controls: Option<crate::world::controls::WorldControls>,
    pub(crate) world_entities: Option<crate::world::entities::WorldEntities>,
    // Boxed to keep FrontRuntime small: debug builds copy it on the stack several times
    // per frame of the capture runner, which overflowed a 2 MiB test thread.
    pub(crate) hud: Option<Box<crate::hud::Hud>>,
    nqp: nqp_runtime::State,
    social: social_runtime::State,
    war: war_runtime::State,
    clan: clan_runtime::State,
    pending_zone: Option<ZoneChange>,
    zone_loading: Option<ZoneLoading>,
    loading_override: Option<LoadingOverride>,
    completion_tx: SyncSender<(u64, LoadState)>,
    completions: Receiver<(u64, LoadState)>,
    /// A completion F3 took whose upload did not fit the frame's upload budget; the next F3 applies it first
    /// (ENG-048, Q-1650).
    held_completion: Option<(u64, LoadState)>,
    /// The frame's one upload budget, made at F1 for the frame's loading context: F3's loop, the UI texture cache
    /// and the world's caches all draw from it (ENG-048, REN-003, Q-1650).
    frame_upload: UploadBudget,
    last_winner: u8,
    war_open: bool,
    login: LoginState,
    world_list: WorldList,
    last_world_group: u8,
    login_connected: bool,
    world_connected: bool,
    leaving_world: LeavingWorld,
    world_messages: Vec<(SystemMessageStyle, String)>,
    world_inbox: VecDeque<crate::session::messages::ServerMessage>,
    ui_enabled: bool,
    exit_menu: bool,
    inputs: Vec<InputEvent>,
    actions: VecDeque<ScreenAction>,
    #[cfg(feature = "dev")]
    pub(crate) capture_action_tick: Option<u64>,
    #[cfg(feature = "dev")]
    pub(crate) capture_window_refusal: Option<(String, &'static str)>,
    pub(crate) capture_create_slide_end: Option<u32>,
    outbox: Vec<(SessionRole, ClientMessage)>,
    commands: Vec<FrontCommand>,
    exit_code: Option<u8>,
    settings_scale: Option<toml::Value>,
    settings_cursor: Option<toml::Value>,
    settings_revision: u64,
    window_settings: window_settings::WindowSettings,
    /// ENG-120's counters and timers and the snapshot they publish at F10.
    pub(crate) stats: crate::stats::ClientStats,
    stats_overlay: crate::stats::overlay::StatsOverlay,
    /// `--stats-file` (ENG-122), in developer mode.
    stats_file: Option<crate::stats::file::StatsFile>,
    /// The worker pool whose figures the snapshot reads (ENG-121), read without waiting for its lock.
    stats_tasks: Option<cs_engine::tasks::TaskSender>,
    /// The process-wide logger's warning, error and dropped-line counts (ENG-121); absent without a logger.
    log_counters: Option<cs_platform::log::LogCounters>,
}

impl FrontRuntime {
    pub(crate) fn note_window_refusal(&mut self, window: &str, rule: &'static str) {
        #[cfg(feature = "dev")]
        {
            self.capture_window_refusal = Some((window.to_owned(), rule));
        }
        #[cfg(not(feature = "dev"))]
        let _ = (window, rule);
    }

    pub(crate) fn world_character_id(&self) -> Option<crate::session::messages::CharId> {
        self.player.as_ref().map(|player| player.character.summary.id)
    }

    pub fn new(
        options: FrontOptions,
        fallback: Profile,
        content: Result<FrontContent, ContentError>,
        port: Box<dyn SessionPort>,
    ) -> cs_engine::assets::Result<Self> {
        let mut startup_failure = options.startup.failure().map(|role| (role, None));
        let mut content = match content {
            Ok(content) => content,
            Err(error) => {
                if startup_failure.is_none() {
                    tracing::error!(%error, "front-end startup data failed");
                    let diagnostic = matches!(error, ContentError::Strings(_)).then(|| error.to_string());
                    startup_failure = Some(("startup.invalid_data", diagnostic));
                }
                FrontContent::empty(fallback)?
            }
        };
        let profile = &content.profile;
        let mut registry = profile.front_data().windows.clone();
        crate::m10::apply_window_styles(&mut registry, &mut content.layouts);
        crate::m11::apply_window_styles(&mut registry);
        crate::m11::rankings::apply_window_styles(profile, &mut registry);
        crate::m13::apply_window_layouts(profile, &mut registry);
        let mut windows = WindowManager::new(registry, options.viewport, options.scale)?
            .with_copy_reverses_children(
                profile
                    .bool(cs_profile::engine::ui::COPY_REVERSES_CHILDREN)
                    .unwrap_or(false),
            );
        for (id, layout) in &content.layouts {
            windows.insert_layout(id.clone(), layout.clone());
        }
        let mut ui = UiRuntime::new(
            windows,
            InputSampler::new(
                Duration::from_millis(500),
                profile
                    .int(cs_profile::engine::ui::DOUBLE_CLICK_PX)
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(5),
            ),
        );
        ui.messages.modal = profile.bool("ui.message_box_modal").unwrap_or(false);
        let mut text = TextEngine::with_font_assets_and_capture_raster(
            content.font_roles.clone(),
            content.default_face.as_deref(),
            |id| {
                content
                    .fonts
                    .get(cs_engine::sets::FrontSet::FrontEnd, &id.parse().ok()?)
                    .cloned()
            },
            AtlasConfig::default(),
            content.capture_raster.clone(),
        )?;
        if profile.str(cs_profile::engine::ui::TEXT_WRAP) == Some("carry") {
            text = text.with_wrap_mode(WrapMode::Carry);
        }
        text = text.with_control_text_options(
            cs_profile::engine::ui::unknown_markup(profile),
            profile
                .bool(cs_profile::engine::ui::SHADOW_MULTILINE_REGULAR)
                .unwrap_or(false),
        );
        let mut controls = Controls::new(
            text,
            ControlSettings {
                caret_period: profile.float(cs_profile::engine::ui::CARET_PERIOD).unwrap_or(0.4),
                blink_period: profile.float(cs_profile::engine::ui::BLINK_PERIOD).unwrap_or(0.5),
                ime_inline: profile.bool(cs_profile::engine::ui::IME_INLINE).unwrap_or(true),
                ..ControlSettings::default()
            },
        );
        controls.set_strings(layout_strings(
            Arc::clone(&content.strings),
            options.language.clone(),
        ));
        let slots = vec![None; usize::from(config::character_slots(profile))];
        let mut audio = HeadlessAudio::from_profile(profile)?;
        // ENG-068: the one mixer plays every sound (AUD-001), so its late limit covers them all.
        audio.mixer.set_late_max(options.limits.sound_late_max);
        let mut input = ClientInput::new(profile, options.startup.developer);
        let settings = SettingsWindows::new(profile, options.startup.developer);
        let settings_revision = settings.store.revision();
        input.apply_settings(&settings.store);
        let settings_scale = settings.value("ui.scale").cloned();
        let settings_cursor = settings.value("interface.cursor").cloned();
        let (completion_tx, completions) = mpsc::sync_channel(1024);
        let loading = options.startup.loading();
        let frame_upload = UploadBudget::new(options.limits.upload_budget(LoadingContext::Startup));
        let mut runtime = Self {
            content,
            ui,
            cursor: cursor::FrontCursor::default(),
            controls,
            settings,
            input,
            roles: ControlRoles::default(),
            options,
            startup_failure,
            port,
            audio,
            front_audio: Default::default(),
            sound_tasks: None,
            assets: None,
            ui_sound_assets: None,
            world_music: Vec::new(),
            ui_sounds: Default::default(),
            splash: Splash::default(),
            slots,
            screen: Screen::Startup,
            pending_screen: None,
            entered: 0.0,
            time: FrameTime {
                number: 0,
                now: 0.0,
                dt: 0.0,
                clamped: false,
                fixed: false,
            },
            boxes: Vec::new(),
            windows: Vec::new(),
            nation: None,
            pending_nation: None,
            camera_path: None,
            camera_time: 0.0,
            select_slot: 0,
            select: SelectState::default(),
            help_tab: screens::HelpTab::default(),
            rename: None,
            create: None,
            create_pending: None,
            settings_world: None,
            handover: None,
            follow_chosen_clip: false,
            player: None,
            camera_adjustments: None,
            world_controls: None,
            world_entities: None,
            hud: None,
            nqp: Default::default(),
            social: Default::default(),
            war: Default::default(),
            clan: Default::default(),
            pending_zone: None,
            zone_loading: None,
            loading_override: None,
            loading,
            completion_tx,
            completions,
            held_completion: None,
            frame_upload,
            last_winner: 0,
            war_open: false,
            login: LoginState::default(),
            world_list: WorldList::default(),
            last_world_group: 0,
            login_connected: false,
            world_connected: false,
            leaving_world: LeavingWorld::default(),
            world_messages: Vec::new(),
            world_inbox: VecDeque::new(),
            ui_enabled: true,
            exit_menu: false,
            inputs: Vec::new(),
            actions: VecDeque::new(),
            #[cfg(feature = "dev")]
            capture_action_tick: None,
            #[cfg(feature = "dev")]
            capture_window_refusal: None,
            capture_create_slide_end: None,
            commands: Vec::new(),
            outbox: Vec::new(),
            exit_code: None,
            settings_scale,
            settings_cursor,
            settings_revision,
            window_settings: Default::default(),
            stats: Default::default(),
            stats_overlay: Default::default(),
            stats_file: None,
            stats_tasks: None,
            log_counters: cs_platform::log::log_counters(),
        };
        runtime.bind_front_cursor();
        runtime.set_front_cursor_mode(
            runtime.settings_cursor.as_ref().and_then(toml::Value::as_str) == Some("image"),
        );
        runtime.apply_profile_audio();
        Ok(runtime)
    }

    /// Refresh the loaded UI data while keeping the current screen and session.
    #[cfg(feature = "dev")]
    pub fn reload_folder_ui(&mut self, source: &dyn cs_profile::ProfileSource) -> Result<(), ContentError> {
        let strings = FrontContent::load_strings(&self.content.profile, source)?;
        let mut layouts = self.content.load_layouts(source)?;
        let mut registry = self.content.profile.front_data().windows.clone();
        crate::m10::apply_window_styles(&mut registry, &mut layouts);
        crate::m11::apply_window_styles(&mut registry);
        crate::m11::rankings::apply_window_styles(&self.content.profile, &mut registry);
        crate::m13::apply_window_layouts(&self.content.profile, &mut registry);
        self.ui.windows.reload_layouts(registry, layouts.clone());
        self.content.layouts = layouts;
        self.roles = ControlRoles::default();
        self.content.strings = Arc::clone(&strings);
        self.controls
            .set_strings(layout_strings(strings, self.options.language.clone()));
        self.bind_front_cursor();
        Ok(())
    }

    pub fn state(&self) -> FrontState {
        FrontState {
            screen: self.screen,
            visible_windows: self
                .visible_windows()
                .map(|(_, window)| window.name().to_owned())
                .collect(),
            boxes: self.boxes.clone(),
            slots: self.slots.clone(),
            camera_path: self.camera_path.clone(),
            camera_time: self.camera_time,
            nation: self.nation,
            cursor_nation: self.cursor_nation(),
            ui_input_enabled: self.ui_enabled,
            loading: self.zone_loading.as_ref().map(|zone| zone.display.clone()),
            exit_code: self.exit_code,
        }
    }

    pub(crate) fn visible_windows(&self) -> impl Iterator<Item = (WindowId, &cs_ui::windows::UiWindow)> {
        self.ui
            .windows
            .visible()
            .filter(|(_, window)| !self.story_hides_window(window))
    }

    pub fn screen(&self) -> Screen {
        self.screen
    }

    pub fn front_time(&self) -> FrameTime {
        self.time
    }

    pub fn audio_sample_frame(&self) -> u64 {
        self.audio.mixer.frame()
    }

    /// The window host services this mixer through the platform audio output at F7.
    pub fn mixer(&mut self) -> &mut cs_audio::mixer::Mixer {
        &mut self.audio.mixer
    }

    /// Queues a story scene's or the arena lobby's track for the world's music player.
    pub(crate) fn request_world_music(&mut self, request: cs_audio::game::music::MusicRequest) {
        self.world_music.push(request);
    }

    /// Takes the story scene and arena lobby tracks the world plays on its music player
    /// (AUD-053, WKC-075).
    pub fn take_world_music(&mut self) -> Vec<cs_audio::game::music::MusicRequest> {
        std::mem::take(&mut self.world_music)
    }

    pub fn active_slot(&self) -> u8 {
        self.select_slot
    }

    pub fn worlds(&self) -> &[WorldSummary] {
        self.world_list.worlds()
    }

    pub fn offline_notices(&self) -> &[(String, String)] {
        self.port.notices()
    }

    pub fn queue_action(&mut self, action: ScreenAction) {
        self.actions.push_back(action);
    }

    pub fn queue_input(&mut self, event: InputEvent) {
        self.inputs.push(event);
    }

    /// Hosts deliver the window event after its buffered platform input.
    pub fn window_event(&mut self, event: &WindowEvent, fullscreen: bool) {
        if self.exit_code.is_some() {
            return;
        }
        match self
            .input
            .window_event(event, self.screen == Screen::World, fullscreen)
        {
            Some(WindowRequest::CloseWorld { open_exit_menu }) => self.close_world(open_exit_menu),
            Some(WindowRequest::FocusLossExit) => self.request_focus_loss_exit(),
            Some(WindowRequest::Quit) => self.quit(),
            None => {}
        }
    }

    /// Opens and decodes the splash sound and front-end music on the client's worker pool from now on (ENG-041,
    /// ENG-042, AUD-003), as UI sounds load there.
    pub fn install_sound_tasks(&mut self, tasks: cs_engine::tasks::TaskSender) {
        self.sound_tasks = Some(tasks);
    }

    /// The client's asset manager (ENG-050): from the next F3 its finished loads are applied there (ENG-048,
    /// ENG-051), and the statistics read its figures (ENG-121).
    pub fn install_assets(&mut self, assets: cs_engine::assets::manager::AssetManager) {
        self.assets = Some(assets);
    }

    /// The provider [`Self::play_ui_sound`] takes UI sounds' clips from: the window host's, which loads them through
    /// the asset manager (ENG-050, ENG-068).
    pub fn install_ui_sounds(&mut self, sounds: Box<dyn cs_audio::game::events::SoundAssets>) {
        self.ui_sound_assets = Some(sounds);
    }

    pub fn install_settings_store(&mut self, mut store: SettingsStore) {
        store.poll();
        self.settings.store = store;
        self.window_settings = Default::default();
        self.settings_revision = self.settings.store.revision();
        self.input.apply_settings(&self.settings.store);
        self.sync_front_settings();
    }

    pub fn settings_store(&mut self) -> &mut SettingsStore {
        &mut self.settings.store
    }

    /// Display changes are handed to the host's confirmation transaction (SET-059).
    pub fn take_display_edits(&mut self) -> Vec<DisplayEdit> {
        std::mem::take(&mut self.settings.effects.display)
    }

    pub fn current_setting(&self, key: &str) -> Option<&toml::Value> {
        self.settings.value(key)
    }

    /// The pacing settings in use this frame (ENG-030, ENG-141); a missing value is its schema default.
    pub fn player_pacing(&self) -> cs_engine::pacing::PlayerPacing {
        let defaults = cs_engine::pacing::PlayerPacing::default();
        let rate = |key, default| {
            self.current_setting(key)
                .and_then(toml::Value::as_integer)
                .and_then(|value| u16::try_from(value).ok())
                .unwrap_or(default)
        };
        cs_engine::pacing::PlayerPacing {
            vsync: self
                .current_setting("video.vsync")
                .and_then(toml::Value::as_bool)
                .unwrap_or(defaults.vsync),
            frame_cap: rate("video.frame_cap", defaults.frame_cap),
            background_fps: rate("video.background_fps", defaults.background_fps),
        }
    }

    /// Whether this frame is play rather than a loading context (ENG-003, ENG-033).
    pub fn in_play(&self) -> bool {
        self.loading_context() == LoadingContext::Play
    }

    /// Effective row width for the HUD buff bar (HUD-041).
    pub fn buffs_per_row(&self) -> u16 {
        let maximum = cs_profile::engine::hud::HudSettings::buffs_per_row(&self.content.profile);
        self.current_setting("interface.buffs_per_row")
            .and_then(toml::Value::as_integer)
            .and_then(|value| u16::try_from(value).ok())
            .filter(|&value| value != 0)
            .unwrap_or(maximum)
    }

    pub fn open_settings_window(&mut self, name: &str) -> bool {
        self.show_settings(name, self.cursor_nation(), None)
    }

    #[cfg(feature = "dev")]
    pub(crate) fn open_capture_options(
        &mut self,
        window: &str,
        page: &str,
        player: CharacterSummary,
    ) -> bool {
        let nation = player.nation;
        self.screen = Screen::World;
        self.nation = Some(nation);
        if let Some(slot) = self.slots.first_mut() {
            *slot = Some(player);
        }
        self.show_settings(window, u32::from(nation), Some(page))
    }

    fn show_settings(&mut self, name: &str, nation: u32, page: Option<&str>) -> bool {
        let text = SettingsStrings::new(&self.content, &self.options.language);
        self.settings
            .open(&mut self.ui.windows, name, nation, page, &text)
    }

    fn open_options(&mut self, trigger: &str) {
        let name = self.settings.for_trigger(trigger).map(str::to_owned);
        if !name.is_some_and(|name| self.open_settings_window(&name)) {
            self.commands.push(FrontCommand::OpenOptions);
        }
    }

    pub fn take_commands(&mut self) -> Vec<FrontCommand> {
        std::mem::take(&mut self.commands)
    }

    pub fn completion_sender(&self) -> SyncSender<(u64, LoadState)> {
        self.completion_tx.clone()
    }

    pub fn request_screen(&mut self, screen: Screen) {
        if screen != self.screen && self.pending_screen.is_none() && self.exit_code.is_none() {
            self.pending_screen = Some(screen);
        }
    }

    pub fn resize_ui(&mut self, viewport: [u32; 2], scale: UiScale) {
        let roots = self.hud.as_ref().map(|hud| hud.roots(&self.ui.windows));
        let changed = self.ui.windows.viewport() != viewport || self.ui.windows.scale() != scale;
        if changed && let Some(hud) = &mut self.hud {
            hud.items
                .inventory
                .before_resize(&mut self.ui.windows, &hud.item_windows);
        }
        self.ui.resize(viewport, scale);
        if changed && let Some(roots) = roots {
            self.resize_hud(roots);
        }
        if self.screen == Screen::Login
            && let Some(login) = self.ui.windows.named_window("login")
        {
            self.place_world_panels(login);
            self.place_world_entries();
        }
        self.bind_front_cursor();
    }

    /// Ends the target hold when a status pick sends its request (SKC-047).
    pub fn skill_target_picked(&mut self) {
        self.input.world.skill_targeting = false;
        self.input.world.ground_aiming = false;
        self.cursor.skill_picked();
    }

    pub fn set_ui_input_enabled(&mut self, enabled: bool) {
        self.ui_enabled = enabled;
    }

    pub fn set_camera_path(&mut self, path: Option<String>, time: f64) {
        self.camera_path = path;
        self.camera_time = time;
    }

    pub fn set_loading_override(&mut self, state: Option<LoadingOverride>) {
        self.loading_override = state;
    }

    pub fn loading_context(&self) -> LoadingContext {
        match self.screen {
            Screen::Startup => LoadingContext::Startup,
            Screen::Loading => LoadingContext::ZoneEntry,
            Screen::CharacterSelect if !self.select.loaded => LoadingContext::SelectBlack,
            _ => LoadingContext::Play,
        }
    }

    /// Starts the frame's one upload budget for the current loading context: REN-003's in play,
    /// `engine.upload_loading_mib` in a loading context (ENG-048). F1 calls it; a host that skips F1 for a frame
    /// calls it instead.
    pub fn begin_upload_frame(&mut self) {
        self.frame_upload = UploadBudget::new(self.options.limits.upload_budget(self.loading_context()));
    }

    /// The frame's one upload budget, which F3's loop, the UI texture cache and the world's caches draw from in
    /// turn, each checking it before each upload job (ENG-048, REN-003, Q-1650).
    pub fn frame_upload(&mut self) -> &mut UploadBudget {
        &mut self.frame_upload
    }

    pub fn control(&mut self, window: WindowId, role: &str) -> Option<cs_ui::NodeId> {
        let window = self.ui.windows.window(window)?;
        self.roles
            .resolve(&self.content.profile, window.name(), &window.tree, role)
    }

    pub fn post_box<'a>(&mut self, role: &str, args: &[(&str, Value<'a>)]) -> bool {
        let Some(posted) = PostedBox::resolve(
            &self.content,
            &self.options.language,
            role,
            args,
            self.screen == Screen::Login,
        ) else {
            return false;
        };
        self.post_resolved_box(posted);
        true
    }

    pub fn settings_information<'a>(&self, role: &str, args: &[(&str, Value<'a>)]) -> Option<String> {
        let id = self.settings.message_id(role);
        let fallback = cs_profile::engine::fonts::default_language(&self.content.profile);
        self.content
            .strings
            .get(&self.options.language, id)
            .or_else(|| self.content.strings.get(fallback, id))?;
        Some(self.content.format(&self.options.language, id, args))
    }

    /// SET-076: offer to open the logs folder for a report from a previous run.
    pub fn offer_crash_report(&mut self, file: &str) {
        use config::{MessageBehaviour, MessageStyle};
        const ROLE: &str = "settings.crash_found";
        let text = self
            .settings_information(ROLE, &[("file", Value::Text(file))])
            .unwrap_or_else(|| format!("Crash report {file} was found. Open the logs folder?"));
        self.close_box(ROLE);
        self.post_resolved_box(PostedBox {
            role: ROLE.into(),
            text_id: self.settings.message_id(ROLE).to_owned(),
            title_id: None,
            text,
            title: None,
            style: MessageStyle::YesNo,
            behaviour: MessageBehaviour::None,
        });
        if !self.ui.messages.visible().any(|message| {
            message.request().role == ROLE
                && message.has_answer(cs_ui::BoxAnswer::Yes)
                && message.has_answer(cs_ui::BoxAnswer::No)
        }) {
            self.close_box(ROLE);
        }
    }

    pub fn display_notice(&mut self, notice: crate::settings::display::DisplayNotice) {
        use crate::settings::display::DisplayNotice;
        use config::{MessageBehaviour, MessageStyle};
        const CONFIRM: &str = "settings.display_confirm";
        let (role, style, seconds) = match notice {
            DisplayNotice::Confirm(seconds) => (CONFIRM, MessageStyle::YesNo, Some(seconds)),
            DisplayNotice::CloseConfirmation => {
                self.close_box(CONFIRM);
                return;
            }
            DisplayNotice::Failed => ("settings.display_failed", MessageStyle::Ok, None),
            DisplayNotice::Recovered => ("settings.display_recovered", MessageStyle::Ok, None),
        };
        let id = self.settings.message_id(role);
        let text = if let Some(seconds) = seconds {
            self.settings_information(role, &[("seconds", Value::UInt(seconds))])
                .unwrap_or_else(|| format!("Keep these display settings? ({seconds})"))
        } else {
            self.content.format(&self.options.language, id, &[])
        };
        let id = id.to_owned();
        self.close_box(role);
        self.post_resolved_box(PostedBox {
            role: role.into(),
            text_id: id,
            title_id: None,
            text,
            title: None,
            style,
            behaviour: MessageBehaviour::None,
        });
    }

    fn post_resolved_box(&mut self, posted: PostedBox) {
        let [message, title, entry, ok, yes, no, cancel] =
            cs_profile::engine::ui_bindings::hud::message_box_paths(&self.content.profile);
        let controls = BoxControls {
            message: &message,
            title: &title,
            entry: &entry,
            ok: &ok,
            yes: &yes,
            no: &no,
            cancel: &cancel,
        };
        let mut request = posted.request();
        request.ignore_keys = posted.role == crate::hud::RESPAWN_PROMPT;
        self.ui
            .messages
            .post(&self.ui.windows, self.cursor_nation(), request, controls);
        self.boxes.retain(|entry| entry.text != posted.text);
        self.boxes.push(posted);
    }

    fn close_box(&mut self, role: &str) -> Option<PostedBox> {
        let index = self.boxes.iter().rposition(|posted| posted.role == role)?;
        let posted = self.boxes.remove(index);
        self.ui.messages.hide(&posted.text);
        Some(posted)
    }

    fn clear_boxes(&mut self) {
        self.boxes.clear();
        self.ui.messages.clear();
    }

    pub(crate) fn close_merchant_box(&mut self, role: &str) {
        self.close_box(role);
    }

    pub(crate) fn merchant_box_is_open(&self, role: &str) -> bool {
        self.boxes.iter().any(|posted| posted.role == role)
    }

    fn default_nation(&self) -> u32 {
        self.content
            .profile
            .front_data()
            .creation
            .default_nation(&self.content.profile)
            .unwrap_or(config::DEFAULT_NATION)
    }

    fn cursor_nation(&self) -> u32 {
        self.nation.map_or_else(|| self.default_nation(), u32::from)
    }

    pub fn open_window(&mut self, name: &str, by_nation: bool, capturing: bool) -> Option<WindowId> {
        if self.merchant_refuses_window(name) {
            return None;
        }
        if name == "exit_menu" {
            self.close_stall_before_exit();
        }
        let nation = if name == "exit_menu" {
            self.player.as_ref().map_or_else(
                || self.default_nation(),
                |player| u32::from(player.character.summary.nation),
            )
        } else if by_nation {
            self.cursor_nation()
        } else {
            self.default_nation()
        };
        self.open_window_for_nation(name, nation, capturing)
    }

    fn open_window_for_nation(&mut self, name: &str, nation: u32, capturing: bool) -> Option<WindowId> {
        let id = self.ui.windows.create(name, nation)?;
        if !self.windows.contains(&id) {
            self.windows.push(id);
        }
        self.restore_registered_windows(Some(id));
        self.ui.windows.show(id, true);
        if capturing {
            self.ui.windows.set_capturing(id, true);
            self.ui.windows.focus(id);
        }
        Some(id)
    }

    pub fn close_window(&mut self, name: &str) {
        if let Some(id) = self.ui.windows.named_window(name) {
            if self.screen == Screen::World && self.ui.windows.saved_windows().any(|(key, _)| key == name) {
                self.ui.windows.hide_immediately(id);
                self.save_registered_windows();
            }
            self.ui.windows.drop_window(id);
            self.windows.retain(|window| *window != id);
        }
    }

    pub fn quit(&mut self) {
        if self.exit_code.is_some() {
            return;
        }
        self.save_registered_windows();
        self.leave_nqp_scenes();
        self.exit_code = Some(0);
        self.pending_screen = None;
        self.input.leave_world();
        self.input.keys.release_all();
        self.input.frame = Default::default();
        self.inputs.clear();
        self.actions.clear();
        self.outbox.clear();
        for (role, open) in [
            (SessionRole::Login, self.login_connected),
            (SessionRole::World, self.world_connected),
        ] {
            if open {
                let _ = self.port.send(
                    role,
                    ClientMessage::Disconnect {
                        reason: DisconnectReason::Other,
                        detail: None,
                    },
                );
            }
            self.close_session(role);
        }
        self.settings.screen_change(
            &mut self.ui.windows,
            &SettingsStrings::new(&self.content, &self.options.language),
        );
        self.commands.push(FrontCommand::SaveSettings);
        if self
            .content
            .profile
            .front_data()
            .windows
            .contains_key("end_screen")
        {
            self.commands.push(FrontCommand::ShowEndScreen);
        }
        self.commands.push(FrontCommand::Exit(0));
    }

    fn begin(&mut self, time: FrameTime, placement_world: Option<PlacementWorld<'_>>) {
        self.time = time;
        let zone = self
            .world_entities
            .as_ref()
            .map(crate::world::entities::WorldEntities::zone);
        crate::crash_context::frame(time.number, self.screen, zone);
        self.settings.store.poll();
        if self.settings_revision != self.settings.store.revision() {
            self.settings_revision = self.settings.store.revision();
            self.input.apply_settings(&self.settings.store);
            self.sync_front_settings();
        }
        self.port.advance(time.now);
        // Q-977: apply queued entry messages before Loading chooses its window.
        if self.pending_screen == Some(Screen::Loading)
            && self.handover.is_some()
            && !self.receive(placement_world)
        {
            return;
        }
        let Some(screen) = self.pending_screen.take() else {
            return;
        };
        self.save_registered_windows();
        self.window_settings = Default::default();
        self.settings.screen_change(
            &mut self.ui.windows,
            &SettingsStrings::new(&self.content, &self.options.language),
        );
        self.clear_boxes();
        self.ui_enabled = true;
        self.world_list.drop_entries(&mut self.ui.windows);
        if self.screen == Screen::Splash {
            self.front_audio.stop_logo(&mut self.audio.mixer, Duration::ZERO);
        }
        if self.screen == Screen::World && screen != Screen::World {
            self.leave_nqp_scenes();
            self.close_arena_screen();
            if screen != Screen::Loading {
                self.clear_social_whispers();
                self.close_social_room();
            }
        }
        for id in self.windows.drain(..) {
            self.ui.windows.drop_window(id);
        }
        self.camera_path = None;
        self.camera_time = 0.0;
        self.pending_nation = None;
        self.create = None;
        self.create_pending = None;
        let has_list = self.select.has_list && screen != Screen::World;
        self.select = SelectState::default();
        self.select.has_list = has_list;
        self.rename = None;
        self.handover = None;
        if !matches!(screen, Screen::Loading | Screen::World) {
            self.leaving_world.clear_battle();
            self.player = None;
            if let Some(controls) = self.world_controls.take() {
                self.camera_adjustments = Some(controls.camera.adjustments);
            }
            self.world_entities = None;
            self.hud = None;
            self.world_inbox.clear();
            self.pending_zone = None;
            // Leaving the world releases its music player and everything on it.
            self.world_music.clear();
        }
        self.exit_menu = false;
        if self.screen == Screen::Loading {
            self.zone_loading = None;
            self.loading = self.options.startup.loading();
        }
        self.entered = time.now;
        if self.screen == Screen::World {
            self.input.leave_world();
            self.cursor.leave_world();
            self.world_messages.clear();
        }
        if matches!(screen, Screen::Login | Screen::CharacterSelect)
            && matches!(self.screen, Screen::World | Screen::Loading)
            && let Err(error) = self.settings.store.return_to_character_select()
        {
            tracing::warn!(%error, "character settings transition failed");
        }
        self.screen = screen;
        match screen {
            Screen::Splash => self.enter_splash(),
            Screen::Login => self.enter_login(),
            Screen::NationSelect => self.enter_nation(),
            Screen::CharacterSelect => {
                self.start_front_music();
                self.enter_select();
            }
            Screen::Loading => self.enter_loading(),
            Screen::World => self.enter_world(),
            Screen::Startup => {}
        }
        self.ui.cursor.nation = self.nation.map(u32::from);
    }

    fn tick(&mut self) {
        match self.screen {
            Screen::Startup => {
                if let Some((role, diagnostic)) = self.startup_failure.take() {
                    if let Some(diagnostic) = diagnostic {
                        if let Some(mut posted) =
                            PostedBox::resolve(&self.content, &self.options.language, role, &[], false)
                        {
                            posted.text = format!("{}\n{diagnostic}", posted.text_id);
                            self.post_resolved_box(posted);
                        }
                    } else {
                        self.post_box(role, &[]);
                    }
                } else if self.boxes.is_empty() && self.loading.blocking_done() {
                    self.request_screen(
                        if self
                            .content
                            .profile
                            .structured_file(config::SPLASH_FILE)
                            .is_some()
                        {
                            Screen::Splash
                        } else {
                            Screen::Login
                        },
                    );
                }
            }
            Screen::Splash => self.tick_splash(),
            Screen::Login => self.tick_login(),
            Screen::CharacterSelect => {
                self.tick_select();
                self.tick_handover();
            }
            Screen::Loading => self.tick_loading(),
            Screen::NationSelect | Screen::World => {}
        }
    }

    /// Runs UIS-001 steps 1–5 and then consumes the scripted actions queued for this frame.
    pub fn run_ui(&mut self, platform: &mut dyn UiPlatform) -> cs_ui::UiFrame {
        self.run_ui_with_held_cursor_motion(platform, None)
    }

    /// Runs the input frame with accelerated cursor pixels sampled during a native cursor hold.
    pub fn run_ui_with_held_cursor_motion(
        &mut self,
        platform: &mut dyn UiPlatform,
        held_cursor_motion: Option<[f64; 2]>,
    ) -> cs_ui::UiFrame {
        if self.exit_code.is_some() {
            return cs_ui::UiFrame::default();
        }
        let now = Duration::from_secs_f64(self.time.now);
        if self.screen == Screen::Splash && screens::splash::mouse_pressed(&self.inputs) {
            self.queue_action(ScreenAction::SplashClick);
        }
        let held_cursor = self.input.cursor_hold();
        self.input.collect_motion(&self.inputs);
        let mut input = self.ui.input.sample(now, self.inputs.drain(..));
        if let Some(position) = held_cursor.filter(|_| !input.right.press) {
            input.cursor = Some(position);
        }
        let scene_active = self.scene_active();
        let story_blocks_keyboard =
            self.screen == Screen::World && (self.story_windows_shown() || scene_active);
        if story_blocks_keyboard {
            self.input.keys.release_all();
            if self.story_overlay_skippable()
                && input.keyboard.iter().any(crate::input::routing::escape_press)
            {
                self.skip_story_overlay();
            }
            input
                .keyboard
                .retain(|key| scene_active && crate::input::routing::escape_press(key));
        }
        let scope = if !self.ui_enabled {
            UiScope::Disabled
        } else if self.screen == Screen::Login {
            UiScope::Login(self.login_tab_binding())
        } else if self.screen == Screen::World && !self.arena_lobby_active() {
            UiScope::World
        } else {
            UiScope::Front
        };
        let text = SettingsStrings::new(&self.content, &self.options.language);
        self.settings.set_gm_level(self.input.world.gm_level);
        let box_owns_keys = self.ui.messages.focused().is_some() && !self.ui.typing_chat_or_command();
        self.settings.before_input(
            &mut self.ui.windows,
            &mut input,
            &mut self.input.keys,
            self.time.now,
            box_owns_keys,
            &text,
        );
        if !self.ui_enabled {
            self.route_screen_keys(&input.keyboard);
        }
        self.war_siege_wheel(&mut input);
        self.advance_clan();
        self.hud_before_input();
        self.ui.box_keys_enabled = self.social_boxes_take_keys();
        self.prepare_buffs();
        self.item_before_input(&input);
        self.refresh_familiars();
        self.refresh_merchants();
        self.apply_skill_reset_hotkeys();
        self.refresh_skill_window(None);
        self.restore_registered_windows(None);
        let in_world = self.screen == Screen::World;
        self.cursor.set_targeting(
            in_world
                && (self.input.world.skill_targeting
                    || self.input.world.ground_aiming
                        && self.ground_aim().is_none_or(|aim| aim.fixed_at.is_none())),
        );
        if input.left.press || input.left.release {
            self.cursor.left_button(input.left.held);
        }
        self.ui.cursor.nation = self.nation.map(u32::from);
        let elapsed = Duration::from_secs_f32(self.time.dt);
        self.cursor.apply(&mut self.ui.cursor, elapsed);
        let mut item_effects = Vec::new();
        let item_modal = self.ui.messages.focused().is_some();
        let box_blocks_window_keys = item_modal && !self.ui.typing_chat_or_command();
        let trade_active = in_world && self.trade_active();
        let suspended = if trade_active {
            self.restrict_trade_pointer()
        } else {
            Vec::new()
        };
        self.sync_story_windows();
        let obscured = self
            .nqp
            .obscured_windows()
            .map(|id| (id, self.ui.windows.suspend_pointer(id, true)))
            .collect::<Vec<_>>();
        let mut nqp_escape = None;
        let mut war_escape = None;
        let war_windows = self.war_escape_windows();
        let catapult = self.war_window("catapult");
        let ruler_pointer = self.block_ruler_pointer();
        let text = SettingsStrings::new(&self.content, &self.options.language);
        let mut social_escape = None;
        let mut war_key = self.war_navigation_keys();
        let merchant_keys = self.hud.as_ref().map(|hud| {
            hud.items
                .merchants
                .key_windows(&self.ui.windows, &hud.windows.m13)
        });
        let status_page = self.hud.as_ref().and_then(|hud| {
            hud.item_info
                .status
                .active_page(&hud.item_windows, &self.ui.windows)
        });
        let (party_members, party_showing) = self.hud_party();
        self.input.hud_restore_context = crate::input::routing::HudRestoreContext {
            party_members,
            party_showing,
            target: self.world_target().is_some(),
            familiar: self
                .hud
                .as_ref()
                .is_some_and(|hud| hud.items.familiars.own().is_some()),
            tracker: self.hud_tracker_has_quests(),
        };
        let mut item_key = Self::item_key_hook(&mut self.hud, &mut item_effects, &self.content.profile);
        let mut frame = self.input.run_ui(
            &mut self.ui,
            input,
            elapsed,
            platform,
            &mut self.controls,
            (
                scope,
                trade_active,
                |windows: &mut WindowManager| {
                    if scene_active || (in_world && self.clan.escape(windows)) {
                        return true;
                    }
                    if in_world
                        && status_page.is_some_and(|page| windows.focused() == Some(page))
                        && let Some(status) = windows.named_window("status")
                    {
                        return windows.hide(status);
                    }
                    if let Some(id) = windows
                        .focused()
                        .filter(|&id| windows.named_window("notice") == Some(id))
                    {
                        if windows.window(id).is_some_and(|window| window.allows_hover()) {
                            windows.hide(id);
                        }
                        return true;
                    }
                    if let Some(id) = windows.focused().filter(|id| war_windows.contains(id)) {
                        if Some(id) != catapult {
                            war_escape = Some(id);
                        }
                        return true;
                    }
                    if let Some(id) = windows.focused().filter(|&id| self.social.owns_escape(id)) {
                        social_escape = Some(id);
                        return true;
                    }
                    if !item_modal
                        && windows.focused_target().is_some_and(|focus| {
                            merchant_keys
                                .as_ref()
                                .is_some_and(|ids| ids.contains(&Some(focus)))
                        })
                    {
                        return true;
                    }
                    if let Some(id) = windows.focused().filter(|&id| {
                        self.nqp.owns_escape(id)
                            || self.nqp.story_escape(windows, id)
                            || nqp_runtime::party_window_owns_escape(windows, id)
                            || windows.named_window("task_bar_sub") == Some(id)
                            || windows.named_window("world_map") == Some(id)
                    }) {
                        nqp_escape = Some(id);
                        return true;
                    }
                    (self
                        .content
                        .profile
                        .bool("controls.chat_escape_closes")
                        .unwrap_or(false)
                        && hud_runtime::escape_chat(windows))
                        || self.settings.escape(windows, &text)
                },
                move |key, windows| {
                    (!item_modal && (Self::war_takes_key(windows, key) || war_key(key, windows)))
                        || item_key(key, windows)
                },
            ),
        );
        if story_blocks_keyboard {
            self.input.frame.actions.clear();
        }
        if box_blocks_window_keys {
            // Binding dispatch has used the key routes. Window-specific frame handlers must skip those keys.
            frame.unhandled_keyboard.clear();
            frame.input.keyboard.clear();
            frame.key_routes.clear();
        } else if frame.key_routes.contains(&cs_ui::KeyRoute::Suppressed) {
            let keyboard = std::mem::take(&mut frame.input.keyboard);
            for (key, route) in keyboard.into_iter().zip(std::mem::take(&mut frame.key_routes)) {
                if route != cs_ui::KeyRoute::Suppressed {
                    frame.input.keyboard.push(key);
                    frame.key_routes.push(route);
                }
            }
        }
        self.cancel_inactive_skill_pick();
        for (id, previous) in obscured {
            self.ui.windows.suspend_pointer(id, previous);
        }
        for (id, previous) in ruler_pointer {
            self.ui.windows.suspend_pointer(id, previous);
        }
        for id in suspended {
            self.ui.windows.suspend_pointer(id, false);
        }
        if trade_active {
            let mut actions = std::mem::take(&mut self.input.frame.actions);
            actions.retain(|action| {
                let window = match action.as_str() {
                    "hud.minimap" => Some("minimap"),
                    "hud.world_map" => Some("world_map"),
                    _ => action.split_once(':').and_then(|(verb, name)| {
                        matches!(verb, "window" | "window_open" | "window_keep").then_some(name)
                    }),
                };
                window.is_none_or(|name| !self.trade_blocks_window(name))
            });
            self.input.frame.actions = actions;
        }
        self.item_effects(item_effects);
        if self.ui_enabled {
            self.class_window_input(&frame, item_modal);
            self.skill_window_input(&mut frame, item_modal);
            self.buff_input(&mut frame, trade_active);
            if !item_modal && !trade_active {
                self.mail_drop_before_items(&frame);
            }
            self.item_after_input(&mut frame, item_modal);
        }
        let trade_camera_wheel = trade_active.then_some(frame.camera_wheel);
        if trade_active {
            // Some HUD and settings controls also read pointer state directly from the frame.
            frame.input.left = Default::default();
            frame.input.middle = Default::default();
            frame.input.right = Default::default();
            frame.input.wheel = [0.0; 2];
            frame.camera_wheel = [0.0; 2];
        }
        if in_world {
            if let Some(delta) = held_cursor_motion {
                self.input.apply_held_cursor_motion(delta);
            }
            let camera_accepts_drag = self.world_connected
                && self.world_controls.as_ref().is_some()
                && !self.merchant_own_open()
                && !self.nqp.movement_held(self.time.now)
                && !self.arena_lobby_active();
            self.input.update_cursor_hold(camera_accepts_drag);
            let routed = &self.input.frame;
            if routed.actions.iter().any(|action| action == "gm_cursor") {
                self.cursor.toggle_gm_hidden();
            }
            self.cursor.set_drag_hidden(self.input.cursor_hold().is_some());
            if self.ui.cursor.hidden != self.cursor.hidden() {
                self.ui.cursor.hidden = self.cursor.hidden();
                self.ui
                    .cursor
                    .update(self.input.cursor_hold().or(frame.input.cursor), platform);
            }
            if routed.mouse.right.release {
                self.cursor.right_release();
            }
        }
        self.skill_ready_audio(&mut frame);
        if !item_modal && !trade_active {
            self.clan_input(&frame);
            self.symbol_input(&frame);
        }
        self.ranking_input(item_modal || trade_active || !self.ui_enabled);
        self.war_sounds(&mut frame);
        self.hud_after_input(&mut frame, platform);
        self.refresh_skill_window(frame.input.cursor);
        self.social_input(&mut frame, social_escape, item_modal || trade_active);
        self.nqp_input(&mut frame, nqp_escape, item_modal || trade_active);
        self.advance_war(&frame, war_escape, item_modal || trade_active);
        self.helper_help_input(&frame);
        // A client window can consume the wheel after the shared UI has offered it to the camera.
        self.input
            .frame
            .mouse
            .retain_camera_wheel(trade_camera_wheel.unwrap_or(frame.camera_wheel));
        let text = SettingsStrings::new(&self.content, &self.options.language);
        let version = self.version();
        let short = self.stats.snapshot().frame.short;
        self.settings.frame(
            &mut self.ui.windows,
            &frame,
            self.time.now,
            crate::settings::window::StatsLine {
                fps: short.fps,
                frame_ms: short.mean_ms.unwrap_or_default(),
                version: &version,
            },
            |key| self.input.keys.code(key).down,
            &text,
        );
        let nation = self.cursor_nation();
        self.settings
            .window_actions(&mut self.ui.windows, &self.input.frame.actions, nation, &text);
        self.stats_actions();
        if let Some(action) = self.input.exit_menu_action(&self.ui.windows, &mut self.exit_menu) {
            self.queue_action(action);
        }
        if self.ui_enabled {
            self.route_screen_keys(&frame.unhandled_keyboard);
            self.route_front_ui(&frame);
            self.exit_menu_input(&frame);
        }
        for event in &frame.events {
            if let UiEvent::BoxAnswered { role, answer, text } = event {
                self.dispatch(ScreenAction::BoxAnswer {
                    role: role.clone(),
                    answer: *answer,
                    text: text.clone(),
                });
            }
        }
        while let Some(action) = self.actions.pop_front() {
            self.dispatch(action);
        }
        self.refresh_merchants();
        self.send_stall_advert();
        self.save_registered_windows();
        self.restore_registered_windows(None);
        self.finish_settings(!platform.window_focused());
        self.sync_story_windows();
        frame
    }

    fn finish_settings(&mut self, background: bool) {
        for posted in std::mem::take(&mut self.settings.effects.boxes) {
            self.post_resolved_box(posted);
        }
        self.commands.extend(
            self.settings
                .effects
                .services
                .drain(..)
                .map(FrontCommand::SettingsService),
        );
        if std::mem::take(&mut self.settings.effects.clear_glyphs) {
            self.controls.text.clear_glyphs();
        }
        self.apply_scene_audio_settings(background);
    }

    fn sync_front_settings(&mut self) {
        if let Some(group) = self
            .settings
            .store
            .applied("state.last_world_group")
            .and_then(toml::Value::as_integer)
        {
            self.last_world_group = u8::try_from(group).unwrap_or_default();
        }
        let cursor = self.settings.value("interface.cursor");
        if cursor != self.settings_cursor.as_ref() {
            let image = cursor.and_then(toml::Value::as_str) == Some("image");
            self.settings_cursor = cursor.cloned();
            self.set_front_cursor_mode(image);
        }
        let choice = self.settings.value("ui.scale");
        if choice != self.settings_scale.as_ref() {
            let scale = choice.and_then(crate::settings::window::number);
            self.settings_scale = choice.cloned();
            self.resize_ui(self.ui.windows.viewport(), UiScale::resolve(scale, 1.0));
        }
        let background = self.audio.mixer.settings().background;
        self.apply_scene_audio_settings(background);
        crate::crash_context::display(|key| self.settings.value(key));
    }

    fn route_screen_keys(&mut self, events: &[cs_ui::input::KeyboardEvent]) {
        use cs_ui::input::{ButtonState, KeyboardEvent, LogicalKey};

        for event in events {
            let KeyboardEvent::Key(key) = event else {
                continue;
            };
            if key.state != ButtonState::Pressed || key.repeat || key.synthetic {
                continue;
            }
            let action = match (self.screen, &key.logical) {
                (Screen::Splash, _) => ScreenAction::SplashSkip,
                (Screen::CharacterSelect, LogicalKey::Named(key)) => {
                    if *key == cs_ui::input::NamedKey::Enter && self.handover.is_some() {
                        self.queue_action(ScreenAction::HandoverSkip);
                        continue;
                    }
                    let Some(action) = self.select_key(key) else {
                        continue;
                    };
                    action
                }
                (Screen::Login | Screen::NationSelect, LogicalKey::Named(key)) => {
                    let action = if self.screen == Screen::Login {
                        self.login_key(key)
                    } else {
                        self.nation_key(key)
                    };
                    let Some(action) = action else { continue };
                    action
                }
                _ => continue,
            };
            self.queue_action(action);
        }
    }

    #[cfg(feature = "dev")]
    pub(crate) fn sample_capture_pointer(&mut self, event: InputEvent) {
        self.queue_input(event);
        let dt = std::mem::replace(&mut self.time.dt, 0.0);
        self.run_ui(&mut HeadlessPlatform);
        self.time.dt = dt;
    }

    pub fn draw_ui(&mut self, list: &mut cs_ui::draw::UiDrawList) {
        self.draw_ui_with_loading_textures(list, |_| false);
    }

    /// Paints the loading window after every dependency is ready or has failed with a stand-in.
    pub fn draw_ui_with_loading_textures(
        &mut self,
        list: &mut cs_ui::draw::UiDrawList,
        ready: impl FnMut(&str) -> bool,
    ) {
        if self.screen == Screen::Splash {
            self.draw_splash(list);
        } else if self.screen == Screen::Loading {
            self.draw_loading(list, ready);
        } else {
            if self.arena_lobby_active() {
                self.draw_arena_lobby(list);
            } else if self.screen == Screen::World {
                self.draw_hud(list);
                for quad in &mut list.quads {
                    if let cs_ui::draw::UiTexture::Asset(id) = &quad.texture
                        && clan_runtime::symbols::preview::dynamic(id)
                    {
                        quad.texture = cs_ui::draw::UiTexture::MappedAsset {
                            id: id.clone(),
                            angle: 0.0,
                        };
                        quad.uv = [0.0, 0.0, 1.0, 1.0];
                        quad.filter = cs_ui::draw::UiFilter::Point;
                    }
                }
                self.draw_tips(list);
                self.draw_scene_fade(list);
            } else {
                self.ui.draw(&mut self.controls, list);
            }
            self.draw_handover(list);
        }
    }
}

pub(crate) type PlacementWorld<'a> = (u32, &'a dyn cs_world::movement::MovementWorld);

impl FrontRuntime {
    pub(crate) fn step_with_placement_world(
        &mut self,
        step: FrameStep,
        time: FrameTime,
        placement_world: Option<PlacementWorld<'_>>,
    ) {
        match step {
            FrameStep::Begin => {
                self.begin(time, placement_world);
                self.begin_upload_frame();
            }
            FrameStep::Completions => {
                let context = self.loading_context();
                let budget = self
                    .options
                    .limits
                    .apply_budget(context, self.options.loading_wait);
                // F3 draws first from the frame's upload budget, checking it before each result (ENG-048, Q-1650).
                // These results are load-state changes, which upload nothing to the GPU; the textures and meshes
                // upload in the renderer's caches, which draw from the same budget after F3.
                let uploads = ResultUploads {
                    frame: &mut self.frame_upload,
                    held: &mut self.held_completion,
                    bytes: |_: &(u64, LoadState)| 0,
                };
                self.loading.apply_completions_within(
                    context,
                    budget,
                    &self.completions,
                    uploads,
                    |loading, (id, state)| {
                        loading.set_state(id, state);
                    },
                );
                // ENG-048, ENG-051, ENG-062 to ENG-065: the asset manager's finished loads become ready or failed
                // here, by its own apply budget, and keep times, eviction and held loads follow the frame clock.
                if let Some(assets) = &self.assets {
                    let now = Duration::try_from_secs_f64(time.now).unwrap_or_default();
                    assets.apply(now, budget.apply);
                }
            }
            FrameStep::Network => {
                self.receive(placement_world);
            }
            FrameStep::Ui => {
                self.run_ui(&mut HeadlessPlatform);
            }
            FrameStep::Screen => {
                if self.exit_code.is_none() {
                    self.tick();
                    self.tick_logout_countdown();
                    self.tick_focus_loss_exit();
                }
            }
            FrameStep::Audio => self.audio.advance(time),
            FrameStep::Send => self.flush_outbox(),
            FrameStep::End => self.publish_stats(time),
            FrameStep::Platform | FrameStep::Render => {}
        }
    }
}

impl FrameHost for FrontRuntime {
    fn step(&mut self, step: FrameStep, time: FrameTime) {
        self.step_with_placement_world(step, time, None);
    }

    fn in_play(&self) -> bool {
        FrontRuntime::in_play(self)
    }

    fn player_pacing(&self) -> cs_engine::pacing::PlayerPacing {
        FrontRuntime::player_pacing(self)
    }
}

struct HeadlessPlatform;

impl UiPlatform for HeadlessPlatform {
    fn set_ime_allowed(&mut self, _allowed: bool) {}
    fn set_ime_purpose(&mut self, _purpose: ImePurpose) {}
    fn set_ime_cursor_area(&mut self, _rect: Rect) {}
    fn clipboard_text(&mut self) -> Option<String> {
        None
    }
    fn set_clipboard_text(&mut self, _text: &str) {}
    fn set_cursor_shape(&mut self, _shape: CursorShape) {}
}

impl std::fmt::Debug for FrontRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrontRuntime")
            .field("screen", &self.screen)
            .field("time", &self.time)
            .finish_non_exhaustive()
    }
}

impl FrontRuntime {
    /// Plays a UI sound event (`PlaySound`, `PlayUiOneShot`) on the front end's mixer, with its clip from the
    /// installed provider: at once when it is loaded, else when it becomes ready within `engine.sound_late_max`
    /// (ENG-068). A failure is logged.
    pub fn play_ui_sound(&mut self, event: &UiEvent) {
        let Some((asset, play)) = self.ui_sound_play(event) else {
            return;
        };
        let Some(sounds) = self.ui_sound_assets.as_mut() else {
            return;
        };
        if let Err(error) = sounds
            .clip(asset)
            .and_then(|clip| self.audio.mixer.play_load(play, clip))
        {
            tracing::warn!(%asset, %error, "could not play UI sound");
        }
    }

    /// Resolve a UI playback event using the profile's per-channel gain.
    pub fn ui_sound_play<'a>(&mut self, event: &'a UiEvent) -> Option<(&'a str, cs_audio::mixer::Play)> {
        self.ui_sounds
            .play(&self.content.profile, self.content.tables.get("sound"), event)
    }
}

#[derive(Default)]
struct UiSounds {
    assets: BTreeMap<String, u32>,
    assigned: u32,
}

impl UiSounds {
    fn id_for_asset(&mut self, table: Option<&cs_formats::table::Table>, asset: &str) -> Option<u32> {
        if let Some(&id) = self.assets.get(asset) {
            return Some(id);
        }
        // Layout sounds name assets directly. Keep their replay IDs distinct from table sound IDs.
        while let Some(id) = u32::MAX.checked_sub(self.assigned).filter(|&id| id != 0) {
            self.assigned += 1;
            if table.is_none_or(|table| table.get(id).is_none()) {
                self.assets.insert(asset.to_owned(), id);
                return Some(id);
            }
        }
        None
    }

    fn play<'a>(
        &mut self,
        profile: &Profile,
        table: Option<&cs_formats::table::Table>,
        event: &'a UiEvent,
    ) -> Option<(&'a str, cs_audio::mixer::Play)> {
        use cs_audio::mixer::{Group, Play, VoiceTarget};

        let (asset, sound, max_instances, target) = match event {
            UiEvent::PlaySound { asset } => (asset, self.id_for_asset(table, asset)?, 0, VoiceTarget::Ui),
            UiEvent::PlayUiOneShot {
                asset,
                sound,
                max_instances,
            } => (asset, *sound, *max_instances, VoiceTarget::UiOneShot),
            _ => return None,
        };
        let mut play = Play::new(sound, target, Group::Effects);
        play.gain = profile
            .float(cs_profile::engine::audio::UI_CHANNEL_GAIN)
            .unwrap_or(1.0) as f32;
        play.max_instances = max_instances;
        Some((asset, play))
    }
}

/// LAY-002 (Q-1564): the lookup for layout text and tooltips, the same in every build. With any strings loaded it
/// is STR-004's, so an ID that does not resolve shows `[the.id]` and the catalog logs it once; with none loaded at
/// all a control shows nothing.
fn layout_strings(
    catalog: Arc<cs_formats::strings::Catalog>,
    language: String,
) -> impl FnMut(&cs_formats::strings::StringId) -> Option<String> + 'static {
    move |id| {
        catalog
            .layout_text(&language, id.as_str())
            .map(std::borrow::Cow::into_owned)
    }
}

#[cfg(test)]
mod audio_tests {
    use super::*;
    use cs_audio::{
        SoundBuffer,
        mixer::{Clip, Config, Mixer, SAMPLE_RATE, Settings},
    };
    use cs_profile::engine::{engine_tables, profile_schema};

    struct Tone;

    impl SoundBuffer for Tone {
        fn sample_rate(&self) -> u32 {
            SAMPLE_RATE
        }
        fn channels(&self) -> u16 {
            1
        }
        fn samples(&self) -> &[f32] {
            &[1.0; 8]
        }
        fn loop_points(&self) -> Option<std::ops::Range<u64>> {
            None
        }
    }

    impl cs_audio::PcmSource for Tone {
        fn sample_rate(&self) -> u32 {
            SAMPLE_RATE
        }
        fn channels(&self) -> u16 {
            1
        }
        fn loop_points(&self) -> Option<std::ops::Range<u64>> {
            None
        }
        fn read_frames(&mut self, destination: &mut [f32]) -> std::io::Result<usize> {
            destination.fill(1.0);
            Ok(destination.len())
        }
        fn seek_frame(&mut self, _: u64) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn audio_profile() -> cs_profile::Profile {
        let source = cs_profile::MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name='sound-fixture'\nversion='1.0.0'\nprofile_api='1.2'\n[parts]\nvalues=['audio']",
            )
            .with("profile/audio.toml", "ui_channel_gain=0.5");
        cs_profile::Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
    }

    #[test]
    fn t_aud_03_ui_output_uses_its_channel_gain() {
        let profile = audio_profile();
        let event = UiEvent::PlaySound {
            asset: "audio/fixture.cssound".into(),
        };
        let (_, play) = UiSounds::default().play(&profile, None, &event).unwrap();
        let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
        mixer
            .play_clip(play, Clip::new(std::sync::Arc::new(Tone)).unwrap())
            .unwrap();
        let mut stereo = [[0.0; 2]];
        mixer.render(&mut stereo);
        assert_eq!(stereo, [[0.5, 0.5]]);

        let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
        use cs_audio::mixer::{Group, Play, VoiceTarget};
        let mut play = Play::new(2, VoiceTarget::Stream { slot: 0 }, Group::Music);
        play.gain = 0.6;
        mixer.play_stream(play, Box::new(Tone)).unwrap();
        mixer.render(&mut stereo);
        assert_eq!(stereo, [[0.6, 0.6]]);
    }

    #[test]
    fn t_aud_02_same_popup_sound_overlaps() {
        let profile = audio_profile();
        let event = UiEvent::PlayUiOneShot {
            asset: "audio/fixture.cssound".into(),
            sound: 5,
            max_instances: 0,
        };
        let (_, play) = UiSounds::default().play(&profile, None, &event).unwrap();
        let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
        let clip = Clip::new(std::sync::Arc::new(Tone)).unwrap();
        let first = mixer.play_clip(play, clip.clone()).unwrap().unwrap();
        let second = mixer.play_clip(play, clip).unwrap().unwrap();
        assert_ne!(first, second);
        let mut stereo = [[0.0; 2]];
        mixer.render(&mut stereo);
        assert_eq!(stereo, [[1.0, 1.0]]);
    }

    #[test]
    fn t_aud_02_ui_replay_is_pending_per_asset() {
        let profile = audio_profile();
        let mut sounds = UiSounds::default();
        let mut mixer = Mixer::new(Config::default(), Settings::default()).unwrap();
        let clip = Clip::new(std::sync::Arc::new(Tone)).unwrap();
        let mut play = |asset: &str| {
            let event = UiEvent::PlaySound { asset: asset.into() };
            let (_, request) = sounds.play(&profile, None, &event).unwrap();
            mixer.play_clip(request, clip.clone()).unwrap().unwrap()
        };
        let first = play("audio/first.cssound");
        assert_eq!(first, play("audio/first.cssound"));
        assert_ne!(first, play("audio/second.cssound"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_engine::clock::FrameClock;
    use cs_profile::engine::{engine_tables, profile_schema};
    use session::{SessionError, SessionEvent};
    use std::{cell::RefCell, rc::Rc, time::Duration};

    #[derive(Debug, Clone, PartialEq)]
    enum PortCall {
        Send(SessionRole, ClientMessage),
        Close(SessionRole),
    }

    /// Records what the frame thread hands to the network side, in order.
    #[derive(Default)]
    struct RecordingPort(Rc<RefCell<Vec<PortCall>>>);

    impl SessionPort for RecordingPort {
        fn connect(&mut self, _: SessionRole, _: &str, _: u16) -> Result<(), SessionError> {
            Ok(())
        }

        fn send(&mut self, role: SessionRole, message: ClientMessage) -> Result<(), SessionError> {
            self.0.borrow_mut().push(PortCall::Send(role, message));
            Ok(())
        }

        fn close(&mut self, role: SessionRole) {
            self.0.borrow_mut().push(PortCall::Close(role));
        }

        fn poll(&mut self) -> Option<SessionEvent> {
            None
        }
    }

    fn recording_front() -> (FrontRuntime, Rc<RefCell<Vec<PortCall>>>) {
        let defaults = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let content = FrontContent::empty(defaults.clone()).unwrap();
        let port = RecordingPort::default();
        let calls = Rc::clone(&port.0);
        let front =
            FrontRuntime::new(FrontOptions::default(), defaults, Ok(content), Box::new(port)).unwrap();
        (front, calls)
    }

    #[test]
    fn lay_002_q1564_loaded_strings_bracket_unresolved_ids_and_no_strings_show_nothing() {
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let id = |id: &str| id.parse::<cs_formats::strings::StringId>().unwrap();

        // A package with strings: STR-004's `[the.id]` for a missing ID, in every build.
        let source = cs_profile::MemorySource::new().with("strings/en/ui.toml", "ui.ok = 'OK'");
        let loaded = FrontContent::load_strings(&profile, &source).unwrap();
        let mut lookup = layout_strings(loaded, "en".into());
        assert_eq!(lookup(&id("ui.ok")).as_deref(), Some("OK"));
        assert_eq!(lookup(&id("ui.missing")).as_deref(), Some("[ui.missing]"));
        assert_eq!(lookup(&id("other.missing")).as_deref(), Some("[other.missing]"));

        // A package without strings, and the empty content a front end starts from: layouts show nothing.
        let absent = FrontContent::load_strings(&profile, &cs_profile::MemorySource::new()).unwrap();
        assert_eq!(layout_strings(absent, "en".into())(&id("ui.missing")), None);
        let empty = FrontContent::empty(profile).unwrap().strings;
        assert_eq!(layout_strings(empty, "en".into())(&id("ui.missing")), None);
    }

    /// Hands F4 `left` world-list updates, each taking `delay` to read, and counts those read.
    struct SlowPort {
        left: usize,
        delay: Duration,
        read: Rc<std::cell::Cell<usize>>,
    }

    impl SessionPort for SlowPort {
        fn connect(&mut self, _: SessionRole, _: &str, _: u16) -> Result<(), SessionError> {
            Ok(())
        }

        fn send(&mut self, _: SessionRole, _: ClientMessage) -> Result<(), SessionError> {
            Ok(())
        }

        fn close(&mut self, _: SessionRole) {}

        fn poll(&mut self) -> Option<SessionEvent> {
            self.left = self.left.checked_sub(1)?;
            std::thread::sleep(self.delay);
            self.read.set(self.read.get() + 1);
            Some(SessionEvent::Message {
                role: SessionRole::Login,
                message: ServerMessage::ServerList {
                    worlds: Vec::new(),
                    rulers: None,
                },
            })
        }
    }

    /// A front end with `limits` whose port holds `messages` updates, and the count of those F4 has read.
    fn slow_front(
        limits: FrameLimits,
        messages: usize,
        delay: Duration,
    ) -> (FrontRuntime, Rc<std::cell::Cell<usize>>) {
        let defaults = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let content = FrontContent::empty(defaults.clone()).unwrap();
        let read = Rc::default();
        let port = SlowPort {
            left: messages,
            delay,
            read: Rc::clone(&read),
        };
        let options = FrontOptions {
            limits,
            ..FrontOptions::default()
        };
        let front = FrontRuntime::new(options, defaults, Ok(content), Box::new(port)).unwrap();
        (front, read)
    }

    /// Runs F1 and F4 of one frame; returns the messages F4 dispatched.
    fn dispatch_frame(
        front: &mut FrontRuntime,
        clock: &mut FrameClock,
        read: &std::cell::Cell<usize>,
    ) -> usize {
        let before = read.get();
        let time = clock.begin();
        front.step(FrameStep::Begin, time);
        front.step(FrameStep::Network, time);
        read.get() - before
    }

    /// ENG-092, ENG-140: F4 dispatches at most `engine.dispatch_max` messages in a frame, fixed-step runs included;
    /// the rest wait, in order, for the next frames.
    #[test]
    fn eng_092_140_dispatch_max_caps_the_messages_of_a_frame() {
        let limits = FrameLimits {
            dispatch_max: 3,
            ..FrameLimits::DEFAULT
        };
        let (mut front, read) = slow_front(limits, 10, Duration::ZERO);
        let mut clock = FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap()));
        let counts: Vec<_> = (0..5)
            .map(|_| dispatch_frame(&mut front, &mut clock, &read))
            .collect();
        assert_eq!(counts, [3, 3, 3, 1, 0]);
    }

    /// ENG-092, ENG-140: F4 stops once `engine.dispatch_loading_ms` has passed in a loading context and
    /// `engine.dispatch_ms` in play, checked after each message, so each frame dispatches at least one.
    #[test]
    fn eng_092_140_dispatch_time_follows_the_loading_context() {
        // Each message takes 3 ms to read: far more than 0.1 ms and far less than 50 ms.
        let limits = FrameLimits {
            dispatch: Duration::from_millis(50),
            dispatch_loading: Duration::from_micros(100),
            ..FrameLimits::DEFAULT
        };
        let (mut front, read) = slow_front(limits, 100, Duration::from_millis(3));
        let mut clock = FrameClock::new(Duration::from_millis(100), None);
        assert_eq!(front.loading_context(), LoadingContext::Startup);
        for _ in 0..2 {
            assert_eq!(dispatch_frame(&mut front, &mut clock, &read), 1);
        }
        front.request_screen(Screen::Login);
        let dispatched = dispatch_frame(&mut front, &mut clock, &read);
        assert_eq!(front.loading_context(), LoadingContext::Play);
        assert!(dispatched >= 2, "{dispatched} dispatched in play");
    }

    /// ENG-048, ENG-070, ENG-140: F3 applies for `engine.apply_ms` in play and `engine.apply_loading_ms` in every
    /// loading context, and waits for `engine.loading_wait_ms`.
    #[test]
    fn eng_048_140_f3_takes_the_apply_budget_of_its_context() {
        let limits = FrameLimits {
            apply: Duration::from_millis(1),
            apply_loading: Duration::from_millis(7),
            ..FrameLimits::DEFAULT
        };
        let wait = Duration::from_millis(30);
        for context in [
            LoadingContext::Startup,
            LoadingContext::ZoneEntry,
            LoadingContext::SelectBlack,
            LoadingContext::CaptureSetup,
            LoadingContext::ViewerOpen,
            LoadingContext::Play,
        ] {
            let apply = if context == LoadingContext::Play {
                limits.apply
            } else {
                limits.apply_loading
            };
            assert_eq!(limits.apply_budget(context, wait).apply, apply, "{context:?}");
            assert_eq!(limits.apply_budget(context, wait).wait, wait, "{context:?}");
        }
        assert_eq!(FrontOptions::default().limits, FrameLimits::DEFAULT);
    }

    /// ENG-048, ENG-140 (Q-1650): the frame's one upload budget is REN-003's per-frame budget in play and
    /// `engine.upload_loading_mib` in every loading context. F1 makes it afresh for the frame's context, which
    /// follows the screen; F3 draws from the same budget the frame's caches draw from, and nothing spent in one
    /// frame carries over to the next.
    #[test]
    fn eng_048_140_the_frame_takes_the_upload_budget_of_its_context() {
        let limits = FrameLimits {
            upload: 3 << 20,
            upload_loading: 40 << 20,
            ..FrameLimits::DEFAULT
        };
        for context in [
            LoadingContext::Startup,
            LoadingContext::ZoneEntry,
            LoadingContext::SelectBlack,
            LoadingContext::CaptureSetup,
            LoadingContext::ViewerOpen,
            LoadingContext::Play,
        ] {
            let upload = if context == LoadingContext::Play {
                3 << 20
            } else {
                40 << 20
            };
            assert_eq!(limits.upload_budget(context), upload, "{context:?}");
        }
        let (mut front, read) = slow_front(limits, 0, Duration::ZERO);
        let mut clock = FrameClock::new(Duration::from_millis(100), None);
        assert_eq!(front.loading_context(), LoadingContext::Startup);
        dispatch_frame(&mut front, &mut clock, &read);
        assert_eq!(*front.frame_upload(), UploadBudget::new(40 << 20));
        // A cache draws from the frame's budget; F3 of the same frame sees what it left and starts nothing anew.
        front.frame_upload().spend(5 << 20);
        front.step(FrameStep::Completions, front.time);
        assert_eq!(front.frame_upload().left(), 35 << 20);
        front.request_screen(Screen::Login);
        dispatch_frame(&mut front, &mut clock, &read);
        assert_eq!(front.loading_context(), LoadingContext::Play);
        assert_eq!(*front.frame_upload(), UploadBudget::new(3 << 20));
    }

    /// ENG-041, ENG-042, AUD-003: once the client's pool is installed, the splash sound opens on it: its voice waits
    /// on the mixer while a worker sets up its decoder and decodes ahead, then plays. Without a pool (tests,
    /// captures) it starts at once, decoded as the mixer renders.
    #[test]
    fn eng_041_the_splash_sound_opens_on_the_clients_pool() {
        use cs_engine::tasks::{CompletionSource, PoolConfig, TaskPool};

        const LOGO: &str = "sound/logo.flac";
        let tone: Arc<[u8]> =
            Arc::from(&include_bytes!("../../../cs-audio/fuzz/corpus/decode/sine.flac")[..]);
        let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
        for pooled in [false, true] {
            let (mut front, _) = recording_front();
            front
                .content
                .front_audio
                .insert(LOGO.to_owned(), Arc::clone(&tone));
            if pooled {
                front.install_sound_tasks(pool.sender());
            }
            front.splash.logo = Some(LOGO.to_owned());
            front.tick_splash();
            let mixer = front.mixer();
            if !pooled {
                assert_eq!((mixer.opening(), mixer.voice_counts().0), (0, 1));
                continue;
            }
            assert_eq!(
                (mixer.opening(), mixer.voice_counts().0),
                (1, 0),
                "the splash sound waits for its open"
            );
            let start = std::time::Instant::now();
            let mut frames = [[0.0; 2]; 256];
            loop {
                mixer.render(&mut frames);
                if mixer.opening() == 0 {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(30),
                    "the splash sound never opened"
                );
                std::thread::yield_now();
            }
            assert!(
                frames.iter().any(|frame| *frame != [0.0; 2]),
                "the splash sound plays once opened"
            );
            assert!(mixer.take_stream_error().is_none());
        }
        // The pool posts a task's completion after its last stage hands the chunk over, so wait for it.
        let mut completions = Vec::new();
        let found = loop {
            let Some(completion) = pool.next_timeout(Duration::from_secs(30)) else {
                break false;
            };
            let hit = completion.description() == format!("stream {LOGO}");
            completions.push(completion);
            if hit {
                break true;
            }
        };
        assert!(found, "{completions:?}");
    }

    /// ENG-050, ENG-051, ENG-068, ENG-121: with the client's asset manager installed, a UI sound's clip is a `sound`
    /// entry loaded on the client's pool: its play waits until the pool's drain has handed the finished load to the
    /// manager and F3 has made the entry ready, then plays; a second play shares the entry; F10's snapshot shows
    /// the entry and its charge.
    #[test]
    fn eng_050_ui_sounds_load_through_the_clients_asset_manager() {
        use cs_engine::{
            assets::manager::{AssetManager, AssetSource, AssetState, Budget, Failure, Reason, Resolved},
            sounds::{PooledSounds, ReadSound},
            tasks::PoolConfig,
        };
        use cs_pack_core::{AssetId, AssetKind};
        use std::sync::atomic::{AtomicUsize, Ordering};

        const CLICK: &str = "sound/click.flac";
        const TONE: &[u8] = include_bytes!("../../../cs-audio/fuzz/corpus/decode/sine.flac");
        /// A release with one sound, counting its reads.
        #[derive(Default)]
        struct Click(AtomicUsize);
        impl AssetSource for Click {
            fn resolve(&self, id: &AssetId) -> Result<Resolved, Failure> {
                (id.as_str() == CLICK)
                    .then_some(Resolved {
                        kind: Some(AssetKind::Sound),
                        size: Some(TONE.len() as u64),
                    })
                    .ok_or_else(|| Failure::new(Reason::Missing, id.as_str()))
            }
            fn read_asset(&self, _: &AssetId, _: u64) -> Result<Vec<u8>, Failure> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(TONE.to_vec())
            }
        }

        let tasks = crate::tasks::ClientTasks::start(
            &PoolConfig::new(2, 65_536, 512).unwrap(),
            cs_engine::assets::manager::AssetConfig::default(),
        )
        .unwrap();
        let assets = tasks.assets();
        let source = Arc::new(Click::default());
        assets.set_source(Arc::clone(&source) as Arc<dyn AssetSource>);
        let (mut front, _) = recording_front();
        front.install_assets(assets.clone());
        let elsewhere: ReadSound =
            Arc::new(|asset: &str| Err(std::io::Error::other(format!("{asset} read elsewhere"))));
        front.install_ui_sounds(Box::new(
            PooledSounds::new(tasks.sender(), elsewhere).managed(assets.clone()),
        ));
        let click = UiEvent::PlaySound { asset: CLICK.into() };
        front.play_ui_sound(&click);
        assert_eq!(front.mixer().waiting(), 1, "the play waits for its clip");

        let start = std::time::Instant::now();
        let ready = |assets: &AssetManager| assets.stats().entries(AssetKind::Sound, AssetState::Ready) == 1;
        while !ready(&assets) {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "the sound never became ready"
            );
            std::thread::yield_now();
            // Between frames the host drains the pool; at F3 the manager applies what it was given.
            tasks.drain();
            front.step(FrameStep::Completions, front.time);
        }
        // The mixer starts the play whose clip is now ready; no mixer time passed while it loaded.
        front.mixer().render(&mut [[0.0; 2]; 16]);
        assert_eq!(front.mixer().waiting(), 0);
        assert_eq!(front.mixer().voice_counts().0, 1, "the UI sound plays");
        front.play_ui_sound(&click);
        assert_eq!(
            source.0.load(Ordering::SeqCst),
            1,
            "the second play shares the entry"
        );
        front.step(FrameStep::End, front.time);
        let stats = front.stats_snapshot().assets.clone().unwrap();
        assert_eq!(stats.entries(AssetKind::Sound, AssetState::Ready), 1);
        assert!(stats.charge(Budget::Sound).referenced > 0);
        tasks.quit();
    }

    /// ENG-068, ENG-140: the front end's mixer, which plays every sound of the client (AUD-001), drops sounds later
    /// than `engine.sound_late_max`.
    #[test]
    fn eng_068_140_the_mixer_takes_sound_late_max() {
        assert_eq!(FrameLimits::DEFAULT.sound_late_max, Duration::from_millis(500));
        for late_max in [
            Duration::ZERO,
            Duration::from_millis(1_250),
            Duration::from_secs(5),
        ] {
            let limits = FrameLimits {
                sound_late_max: late_max,
                ..FrameLimits::DEFAULT
            };
            let (mut front, _) = slow_front(limits, 0, Duration::ZERO);
            assert_eq!(front.mixer().late_max(), late_max);
        }
    }

    #[test]
    fn eng_094_frame_outbox_is_handed_over_whole_at_f8_in_order() {
        use FrameStep::*;

        let (mut front, calls) = recording_front();
        let mut clock = FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap()));
        let time = clock.begin();
        let produced = [
            (SessionRole::Login, ClientMessage::ServerListRequest),
            (SessionRole::World, ClientMessage::SelectServer { world: 7 }),
            (SessionRole::Login, ClientMessage::SelectServer { world: 3 }),
        ];
        // Handlers at F4, F5 and F6 each add one message; none reaches the port before F8.
        front.step(Begin, time);
        for (step, message) in [Network, Ui, Screen].into_iter().zip(produced.iter().cloned()) {
            front.outbox.push(message);
            front.step(step, time);
            assert!(calls.borrow().is_empty(), "{step:?} sent early");
        }
        front.step(Audio, time);
        assert!(calls.borrow().is_empty());
        front.step(Send, time);
        let expected: Vec<_> = produced
            .into_iter()
            .map(|(role, message)| PortCall::Send(role, message))
            .collect();
        assert_eq!(*calls.borrow(), expected);
        assert!(front.outbox.is_empty());
        front.step(Send, time);
        assert_eq!(calls.borrow().len(), expected.len());
    }

    #[test]
    fn eng_010_013_front_screen_ticks_at_f6_and_its_change_applies_at_the_next_f1() {
        use FrameStep::{Audio, Begin, Completions, End, Network, Send, Ui};

        let defaults = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let options = FrontOptions {
            startup: StartupChecks {
                developer: true,
                ..FrontOptions::default().startup
            },
            ..FrontOptions::default()
        };
        let content = FrontContent::empty(defaults.clone()).unwrap();
        let mut front =
            FrontRuntime::new(options, defaults, Ok(content), Box::new(RecordingPort::default())).unwrap();
        let mut clock = FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap()));
        let time = clock.begin();
        for step in [Begin, Completions, Network, Ui] {
            front.step(step, time);
            assert_eq!(front.pending_screen, None, "{step:?} ran the screen tick");
        }
        // The start-up screen's tick, at F6, asks for the first screen; the rest of the frame keeps the old one.
        front.step(FrameStep::Screen, time);
        assert_eq!(front.pending_screen, Some(Screen::Login));
        for step in [Audio, Send, End] {
            front.step(step, time);
            assert_eq!(front.screen, Screen::Startup, "{step:?}");
        }
        front.step(Begin, clock.begin());
        assert_eq!(front.screen, Screen::Login);
        assert_eq!(front.pending_screen, None);
    }

    /// T-ENG-01, ENG-012: a sound started at F6 (in the world, the HUD at F6.6 is its last part) first mixes at F7 of
    /// the same frame: no step before F7 renders the mixer, F7 renders the frame's samples with the new voice among
    /// them, and no later step renders again.
    #[test]
    fn t_eng_01_a_sound_started_at_f6_first_mixes_at_f7_of_the_same_frame() {
        use FrameStep::{Audio, Begin, Completions, End, Network, Platform, Render, Screen, Send, Ui};
        use cs_audio::{
            SoundBuffer,
            mixer::{Clip, Group, Play, SAMPLE_RATE, VoiceTarget},
        };

        /// Eight samples: the voice ends within the first block that mixes it.
        struct Click;

        impl SoundBuffer for Click {
            fn sample_rate(&self) -> u32 {
                SAMPLE_RATE
            }
            fn channels(&self) -> u16 {
                1
            }
            fn samples(&self) -> &[f32] {
                &[1.0; 8]
            }
            fn loop_points(&self) -> Option<std::ops::Range<u64>> {
                None
            }
        }

        let (mut front, _) = recording_front();
        let mut clock = FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap()));
        let steps = [
            Begin,
            Platform,
            Completions,
            Network,
            Ui,
            Screen,
            Audio,
            Send,
            Render,
            End,
        ];
        // A first frame, so that the next one has a step to mix (T-ENG-02: the first frame's dt is 0).
        let time = clock.begin();
        for step in steps {
            front.step(step, time);
        }
        let time = clock.begin();
        let start = front.mixer().frame();
        for step in [Begin, Platform, Completions, Network, Ui, Screen] {
            front.step(step, time);
            assert_eq!(front.mixer().frame(), start, "{step:?} mixed");
        }
        let voice = front
            .mixer()
            .play_clip(
                Play::new(1, VoiceTarget::Ui, Group::Effects),
                Clip::new(std::sync::Arc::new(Click)).unwrap(),
            )
            .unwrap()
            .expect("the voice starts");
        assert!(front.mixer().is_playing(voice));
        front.step(Audio, time);
        let mixed = front.mixer().frame() - start;
        let step = (f64::from(time.dt) * f64::from(SAMPLE_RATE)) as u64;
        assert!(
            step > 0 && mixed.abs_diff(step) <= 1,
            "F7 mixed {mixed} frames for a step of {step}"
        );
        assert!(!front.mixer().is_playing(voice), "F7 mixed the voice to its end");
        for step in [Send, Render, End] {
            front.step(step, time);
            assert_eq!(front.mixer().frame(), start + mixed, "{step:?} mixed again");
        }
    }

    /// ENG-030, ENG-141: the loop paces by the video settings in use: their defaults at start, and a committed change
    /// from the next frame boundary (SET-003 `frame`).
    #[test]
    fn eng_030_pacing_follows_the_video_settings_in_use_from_the_next_frame() {
        use cs_engine::pacing::PlayerPacing;
        let (mut front, _) = recording_front();
        let defaults = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        front.install_settings_store(crate::settings::store::SettingsStore::in_memory(&defaults, false));
        assert_eq!(front.player_pacing(), PlayerPacing::default());
        let store = front.settings_store();
        store.commit("video.vsync", toml::Value::Boolean(false)).unwrap();
        store.commit("video.frame_cap", toml::Value::Integer(60)).unwrap();
        store
            .commit("video.background_fps", toml::Value::Integer(0))
            .unwrap();
        assert_eq!(front.player_pacing(), PlayerPacing::default());
        front.settings_store().poll();
        assert_eq!(
            front.player_pacing(),
            PlayerPacing {
                vsync: false,
                frame_cap: 60,
                background_fps: 0,
            }
        );
    }

    #[test]
    fn eng_096_quit_sends_disconnect_on_each_open_connection_before_closing_it() {
        let (mut front, calls) = recording_front();
        front.login_connected = true;
        front.quit();
        let disconnect = ClientMessage::Disconnect {
            reason: DisconnectReason::Other,
            detail: None,
        };
        assert_eq!(
            *calls.borrow(),
            [
                PortCall::Send(SessionRole::Login, disconnect),
                PortCall::Close(SessionRole::Login),
                PortCall::Close(SessionRole::World),
            ]
        );
        assert!(!front.login_connected);
        assert!(matches!(
            front.take_commands().last(),
            Some(FrontCommand::Exit(0))
        ));
    }

    #[test]
    fn eng_003_client_wait_context_follows_the_active_screen_and_select_readiness() {
        let defaults = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let options = FrontOptions {
            startup: StartupChecks {
                developer: true,
                ..FrontOptions::default().startup
            },
            loading_wait: Duration::ZERO,
            ..FrontOptions::default()
        };
        let port = stub::StubConfig::default().into_port(3, "|").unwrap();
        let content = FrontContent::empty(defaults.clone()).unwrap();
        let mut front = FrontRuntime::new(options, defaults, Ok(content), Box::new(port)).unwrap();
        let mut clock = FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap()));
        assert_eq!(front.loading_context(), LoadingContext::Startup);

        for (screen, expected) in [
            (Screen::Splash, LoadingContext::Play),
            (Screen::Login, LoadingContext::Play),
            (Screen::NationSelect, LoadingContext::Play),
            (Screen::CharacterSelect, LoadingContext::SelectBlack),
            (Screen::Loading, LoadingContext::ZoneEntry),
            (Screen::World, LoadingContext::Play),
        ] {
            front.request_screen(screen);
            front.step(FrameStep::Begin, clock.begin());
            assert_eq!(front.loading_context(), expected, "{screen:?}");
            if screen == Screen::CharacterSelect {
                front.select.has_list = true;
                front
                    .loading
                    .request(1, cs_engine::sets::LoadClass::Blocking(LoadingPhase::Start), 4);
                front.step(FrameStep::Screen, front.time);
                assert_eq!(front.loading_context(), LoadingContext::SelectBlack);
                front.completion_sender().try_send((1, LoadState::Ready)).unwrap();
                front.step(FrameStep::Completions, front.time);
                front.step(FrameStep::Screen, front.time);
                assert_eq!(front.loading_context(), LoadingContext::Play);
            }
        }
    }

    /// Whether a wait requested in play fails ENG-071's assertion on this tracker.
    fn play_wait_asserts(loading: &mut Loading) -> bool {
        let (_sender, completions) = mpsc::channel::<u64>();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            loading.wait_all(LoadingContext::Play, Duration::ZERO, &completions, |_, _| {});
        }))
        .is_err()
    }

    #[test]
    fn eng_071_q1563_play_wait_asserts_only_in_developer_mode() {
        for developer in [false, true] {
            let defaults = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
            let options = FrontOptions {
                startup: StartupChecks {
                    developer,
                    manifests_match: true,
                    launch_token_valid: true,
                },
                loading_wait: Duration::ZERO,
                ..FrontOptions::default()
            };
            let port = stub::StubConfig::default().into_port(3, "|").unwrap();
            let content = FrontContent::empty(defaults.clone()).unwrap();
            let mut front = FrontRuntime::new(options, defaults, Ok(content), Box::new(port)).unwrap();
            let mut clock = FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap()));
            // Whatever the `dev` feature, developer mode alone decides (a developer build without it is a
            // release build here). Each site that makes a fresh tracker must replace a contrary one.
            let mut sites = vec![(Screen::Startup, play_wait_asserts(&mut front.loading))];
            for screen in [Screen::CharacterSelect, Screen::Loading, Screen::World] {
                front.loading = Loading::with_developer_checks(!developer);
                front.request_screen(screen);
                front.step(FrameStep::Begin, clock.begin());
                assert_eq!(front.screen, screen);
                if screen != Screen::Loading {
                    sites.push((screen, play_wait_asserts(&mut front.loading)));
                }
            }
            assert_eq!(
                sites,
                [
                    (Screen::Startup, developer),
                    (Screen::CharacterSelect, developer),
                    (Screen::World, developer),
                ],
                "developer mode {developer}"
            );
        }
    }
}
