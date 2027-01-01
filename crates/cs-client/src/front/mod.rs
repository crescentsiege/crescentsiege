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
mod outbox;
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
    input::routing::{ClientInput, EscapeFront, UiScope, WindowRequest},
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
    nation::NationPages,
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
    /// F3's apply budgets, F4's dispatch limits and F8's outbox cap (ENG-048, ENG-092, ENG-094).
    pub limits: FrameLimits,
}

/// The frame thread's F3, F4 and F8 limits and its late-sound limit (ENG-048, ENG-068, ENG-092, ENG-094, ENG-140).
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
    /// Messages the frame's outbox holds at most; one beyond is refused to its sender: `engine.send_batch_max`
    /// (ENG-094).
    pub send_batch_max: u32,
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
        send_batch_max: 256,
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
    /// The last login-role `HelloOk`'s `registration` (Q-1666); `None` before the first one.
    hello_registration: Option<bool>,
    pub(crate) options: FrontOptions,
    startup_failure: Option<(&'static str, Option<String>)>,
    port: Box<dyn SessionPort>,
    audio: HeadlessAudio,
    front_audio: cs_audio::game::front::FrontAudio,
    /// The client's worker pool, on which the splash sound and front-end music open and decode (ENG-041, AUD-003).
    /// Without it (tests, captures) they open and decode as the mixer renders, as before.
    sound_tasks: Option<cs_engine::tasks::TaskSender>,
    /// The client's asset manager (ENG-050): its finished loads are applied at F3, and the statistics read it. With
    /// the pool too, the front end's streams are its entries and the loaded layouts hold their sounds there.
    assets: Option<cs_engine::assets::manager::AssetManager>,
    /// The sounds each loaded layout names, held by that layout while it is loaded (ENG-053, ENG-067, Q-1654).
    layout_sounds: BTreeMap<String, Vec<cs_engine::assets::manager::Handle<cs_audio::mixer::Clip>>>,
    /// The presentation random source's seed (ENG-100): `effects.seed` as the host resolved it at start-up. The HUD
    /// and the entity store seed their generators with it.
    presentation_seed: u64,
    /// The front end's generator of the presentation random source (ENG-100, stream 2⁶³ + 9): the login screen's
    /// nation layout (GST-040) and the end-screen set (BLC-020). It is apart from the HUD's, so its draws never shift
    /// the HUD's.
    front_random: cs_world::effects::random::Pcg32,
    /// The front-end music's streamed entry, held by the front-end set while a front-end screen is active (ENG-063,
    /// ENG-067, Q-1656).
    front_music_hold: Option<cs_engine::assets::manager::Handle<cs_engine::sounds::StreamBytes>>,
    /// Whether the front-end set is held (ENG-063), and with it the sounds of the layouts only front-end windows name:
    /// from start-up until the front end is left for the loading screen `EnterWorld` starts (GST-160), and again from
    /// the return to a front-end screen (Q-1692).
    front_end_set: bool,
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
    /// GST-071A: the nation page shown and a page turn under way.
    nation_pages: NationPages,
    camera_path: Option<String>,
    camera_time: f64,
    select_slot: u8,
    select: SelectState,
    /// The scene host builds the select scene's slot models on its worker pool (ENG-041, ENG-067, Q-2154): selection's
    /// loading state then also waits for the scene ([`Self::set_select_scene_ready`]). The host sets it each frame.
    select_scene_host: bool,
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
    /// IWN-023 (Q-2040): world entries (`EnterWorld`) and zone changes so far, each of which restarts the inventory
    /// preview's `idle` clip.
    preview_restarts: u64,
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
    /// Whether a message box holds the mouse (UIS-052), followed between frames.
    box_pointer: BoxPointer,
    inputs: Vec<InputEvent>,
    actions: VecDeque<ScreenAction>,
    #[cfg(feature = "dev")]
    pub(crate) capture_action_tick: Option<u64>,
    #[cfg(feature = "dev")]
    pub(crate) capture_window_refusal: Option<(String, &'static str)>,
    pub(crate) capture_create_slide_end: Option<u32>,
    /// REF-018 (Q-2306): a capture's `login_nation`, the login layout's nation in place of GST-040's random choice.
    #[cfg(feature = "dev")]
    pub(crate) capture_login_nation: Option<u32>,
    /// GM-015: whether `GmResult` answers show in the chat window; the capture runner turns it off.
    pub(crate) show_gm_replies: bool,
    /// The frame's outbox, handed over at F8 (ENG-094).
    outbox: outbox::Outbox,
    /// Between F1 and F10 of a frame: messages produced then wait for F8 (ENG-094).
    frame_open: bool,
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
            )
            .with_tree_built(crate::hud::runtime_text::RuntimeText::new(profile, &content.tables).hook());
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
                    .get(cs_engine::sets::FrontSet::Session, &id.parse().ok()?)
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
        let outbox = outbox::Outbox::new(options.limits.send_batch_max);
        let mut runtime = Self {
            content,
            ui,
            cursor: cursor::FrontCursor::default(),
            controls,
            settings,
            input,
            roles: ControlRoles::default(),
            hello_registration: None,
            options,
            startup_failure,
            port,
            audio,
            front_audio: Default::default(),
            sound_tasks: None,
            assets: None,
            layout_sounds: BTreeMap::new(),
            presentation_seed: 0,
            front_random: front_random(0),
            front_music_hold: None,
            front_end_set: true,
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
            nation_pages: NationPages::default(),
            camera_path: None,
            camera_time: 0.0,
            select_slot: 0,
            select: SelectState::default(),
            select_scene_host: false,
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
            preview_restarts: 0,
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
            box_pointer: BoxPointer::default(),
            inputs: Vec::new(),
            actions: VecDeque::new(),
            #[cfg(feature = "dev")]
            capture_action_tick: None,
            #[cfg(feature = "dev")]
            capture_window_refusal: None,
            capture_create_slide_end: None,
            #[cfg(feature = "dev")]
            capture_login_nation: None,
            show_gm_replies: true,
            commands: Vec::new(),
            outbox,
            frame_open: false,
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
        // LAY-022 (Q-1942): the authored textures' sizes are read again, from the content's source, on their next swap.
        self.content.image_sizes.clear();
        self.content.world_layouts = self.content.world_window_layouts();
        self.content.front_end_layouts = self.content.front_end_window_layouts();
        self.hold_layout_sounds();
        self.roles = ControlRoles::default();
        self.content.strings = Arc::clone(&strings);
        self.controls
            .set_strings(layout_strings(strings, self.options.language.clone()));
        self.bind_front_cursor();
        Ok(())
    }

    /// ENG-085, ENG-086: reads the font roles and fonts from `source` again; the next draw uses them, its glyph cache
    /// cleared. A font that does not load keeps the ones before.
    pub fn reload_folder_fonts(
        &mut self,
        source: &dyn cs_profile::ProfileSource,
    ) -> Result<(), ContentError> {
        let mut content = FrontContent::empty(self.content.profile.clone())
            .map_err(|error| ContentError::Data(error.into()))?;
        content.load_fonts(source)?;
        self.controls
            .text
            .reload_fonts(
                content.font_roles.clone(),
                content.default_face.as_deref(),
                |id| {
                    content
                        .fonts
                        .get(cs_engine::sets::FrontSet::FrontEnd, &id.parse().ok()?)
                        .cloned()
                },
            )
            .map_err(|error| ContentError::Data(error.into()))?;
        self.content.fonts = content.fonts;
        self.content.font_roles = content.font_roles;
        self.content.default_face = content.default_face;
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
    /// ENG-042, AUD-003), as UI sounds load there; with the asset manager installed too, they and the loaded layouts'
    /// sounds are its entries ([`Self::install_assets`], Q-1654, Q-1656).
    pub fn install_sound_tasks(&mut self, tasks: cs_engine::tasks::TaskSender) {
        self.sound_tasks = Some(tasks);
        self.manage_front_sounds();
    }

    /// The client's asset manager (ENG-050): from the next F3 its finished loads are applied there (ENG-048,
    /// ENG-051), and the statistics read its figures (ENG-121). With the pool installed too, the front end's streams
    /// and the loaded layouts' sounds go through it.
    pub fn install_assets(&mut self, assets: cs_engine::assets::manager::AssetManager) {
        self.assets = Some(assets);
        self.manage_front_sounds();
    }

    /// Seeds the presentation random source (ENG-100) with `seed`, `effects.seed` as the host resolved it once at
    /// start-up (FXR-120: 0 replaced by a clock seed). The HUD and the world's entities made from now on use it, and
    /// the front end's own generator starts again from it; a runtime never given one uses 0.
    pub fn set_presentation_seed(&mut self, seed: u64) {
        self.presentation_seed = seed;
        self.front_random = front_random(seed);
    }

    /// A uniform choice of 0..count from the front end's generator (ENG-100's front-end stream), drawing one word;
    /// `None`, drawing nothing, when `count` is 0.
    pub(crate) fn front_choice(&mut self, count: usize) -> Option<usize> {
        let count = u32::try_from(count).ok().filter(|count| *count > 0)?;
        Some(self.front_random.integer(count) as usize)
    }

    /// The presentation random source's seed ([`Self::set_presentation_seed`]).
    pub fn presentation_seed(&self) -> u64 {
        self.presentation_seed
    }

    /// The asset manager and pool the front end's sounds go through, once both are installed (ENG-050).
    fn managed_sounds(
        &self,
    ) -> Option<(
        &cs_engine::tasks::TaskSender,
        &cs_engine::assets::manager::AssetManager,
    )> {
        self.sound_tasks.as_ref().zip(self.assets.as_ref())
    }

    /// With the pool and the asset manager both installed, the front end's sounds are the manager's entries: the
    /// splash sound and front-end music are requested there when they start (Q-1656), so the copies read at start-up
    /// are dropped, and the loaded layouts hold the sounds they name (ENG-053).
    fn manage_front_sounds(&mut self) {
        if self.managed_sounds().is_some() {
            self.content.front_audio.clear();
            self.hold_layout_sounds();
        }
    }

    /// Holds the sounds each loaded layout names, as `high` entries of kind `sound`, for as long as the layout is
    /// loaded (ENG-053, ENG-067, Q-1654): its sounds stay referenced while no voice plays them, and a layout no
    /// longer loaded lets its sounds go, to their keep time (ENG-062). The layouts only world windows name are the
    /// world set's (ENG-063): their sounds are held from entering the world (`EnterWorld`) until leaving it, by
    /// returning to character select, logging out or losing the connection, when ENG-076's release frees them. The
    /// layouts only front-end windows name are the front-end set's: their sounds are held while a front-end screen is
    /// active, let go when the front end is left for the world (GST-160) and requested again on the return to
    /// character select (Q-1692). The other loaded layouts are the session set's, held throughout. The new holds are taken before the
    /// old ones are dropped, so a sound still named keeps its entry. Without the asset manager nothing is held.
    pub(crate) fn hold_layout_sounds(&mut self) {
        let Some((_, assets)) = self.managed_sounds() else {
            self.layout_sounds.clear();
            return;
        };
        let in_world = self.world_entities.is_some();
        let front_end = self.front_end_set;
        let (world_layouts, front_end_layouts) =
            (&self.content.world_layouts, &self.content.front_end_layouts);
        let held = self
            .content
            .layouts
            .iter()
            .filter(|(id, _)| in_world || !world_layouts.contains(*id))
            .filter(|(id, _)| front_end || !front_end_layouts.contains(*id))
            .map(|(id, layout)| {
                let sounds = layout_sound_ids(layout)
                    .into_iter()
                    .filter_map(|asset| match cs_engine::sounds::hold_sound(assets, asset) {
                        Ok(handle) => Some(handle),
                        Err(error) => {
                            tracing::warn!(layout = %id, %asset, %error, "layout sound not held");
                            None
                        }
                    })
                    .collect::<Vec<_>>();
                (id.clone(), sounds)
            })
            .filter(|(_, sounds)| !sounds.is_empty())
            .collect();
        self.layout_sounds = held;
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
        let registration = self.registration_allowed();
        let window = self.ui.windows.window(window)?;
        let options = &self.options;
        self.roles.resolve(
            &self.content.profile,
            window.name(),
            &window.tree,
            role,
            |condition| match condition {
                config::RoleCondition::Website => options.website.is_some(),
                config::RoleCondition::Registration => registration,
            },
        )
    }

    /// The control `role` resolves to in `window`, without GST-012's report when it does not resolve: for a role the
    /// open layout need not hold (GST-115, Q-2165).
    pub(crate) fn control_unreported(&self, window: WindowId, role: &str) -> Option<cs_ui::NodeId> {
        let window = self.ui.windows.window(window)?;
        ControlRoles::find(&self.content.profile, window.name(), &window.tree, role)
    }

    /// GST-041's registration condition (SES-004): what the login role's last `HelloOk` said, and
    /// `FrontOptions::allow_registration` before the first one (Q-1666).
    pub fn registration_allowed(&self) -> bool {
        self.hello_registration.unwrap_or(self.options.allow_registration)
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
        self.post_placed_box(
            posted,
            self.cursor_nation(),
            cs_ui::message_box::BoxPlacement::Screen,
        );
    }

    /// [`Self::post_resolved_box`] from `nation`'s message-box layout at `placement` (UIS-051; IWN-088, Q-2021).
    fn post_placed_box(
        &mut self,
        posted: PostedBox,
        nation: u32,
        placement: cs_ui::message_box::BoxPlacement,
    ) {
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
            .post_placed(&self.ui.windows, nation, request, controls, placement);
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

    /// Q-1745 (REF-020A): closes the newest open IWN-033 status warning box as its OK does (its behaviour is none)
    /// and returns its text.
    #[cfg(feature = "dev")]
    pub(crate) fn close_status_warning_box(&mut self) -> Option<String> {
        let role = self
            .boxes
            .iter()
            .rev()
            .find(|posted| posted.role.starts_with(crate::items::STATUS_WARNING_BOX))?
            .role
            .clone();
        self.close_box(&role).map(|posted| posted.text)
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
        crate::world::client_trace::begin_frame(
            self.options.startup.developer && self.screen == Screen::World,
            time.now,
            time.number,
            time.dt,
        );
        if let Some(entities) = &mut self.world_entities {
            entities.begin_frame(time);
        }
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
        if self.screen == Screen::Login {
            // GST-040A: leaving the login screen stops its scene's sound; the next screen's music follows its own rule.
            self.leave_login_scene();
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
        self.nation_pages = NationPages::default();
        self.create = None;
        self.create_pending = None;
        let has_list = self.select.has_list && screen != Screen::World;
        self.select = SelectState::default();
        self.select.has_list = has_list;
        self.rename = None;
        self.handover = None;
        let mut front_end_requested = false;
        if matches!(screen, Screen::Loading | Screen::World) {
            // Leaving the front end for the world (GST-160) releases the front-end set (ENG-063): its hold on the
            // front-end music and on the front-end windows' sounds. The select scene goes with the screen (the host's
            // Scene::release_select); zone entry's release then frees what only they held (ENG-075 step 3).
            self.front_music_hold = None;
            if std::mem::take(&mut self.front_end_set) {
                self.hold_layout_sounds();
            }
        } else {
            self.leaving_world.clear_battle();
            self.player = None;
            if let Some(controls) = self.world_controls.take() {
                self.camera_adjustments = Some(controls.camera.adjustments);
            }
            let left_world = self.world_entities.take().is_some();
            // ENG-063 (Q-1692): a front-end screen after the world requests the front-end set again.
            front_end_requested = !std::mem::replace(&mut self.front_end_set, true);
            if left_world || front_end_requested {
                // ENG-063, ENG-076: leaving the world drops the world set's hold on the world windows' sounds, and the
                // front-end set holds the front-end windows' sounds again.
                self.hold_layout_sounds();
            }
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
                if front_end_requested {
                    // Behind character selection's loading state (ENG-063, ENG-067, GST-162).
                    self.wait_for_front_end_set();
                }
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
                    self.request_screen(if screens::splash::splash_file(&self.content.profile).is_some() {
                        Screen::Splash
                    } else {
                        Screen::Login
                    });
                }
            }
            Screen::Splash => self.tick_splash(),
            Screen::Login => self.tick_login(),
            Screen::CharacterSelect => {
                self.tick_select();
                self.tick_handover();
            }
            Screen::Loading => self.tick_loading(),
            Screen::NationSelect => self.tick_nation(),
            Screen::World => {}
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
        // UIS-050A: a box whose entry took the text focus since the last frame (one a command posted from the
        // command prompt, say) has the keyboard before this frame's gates read who is typing.
        self.ui.settle_entry_focus();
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
        // UIS-050: a visible box takes the keys and the wheel. UIS-052 (Q-1842): it takes the mouse only while it
        // holds the cursor, or every click with `ui.message_box_modal`, so the windows outside it keep the rest.
        let box_keys = self.ui.messages.focused().is_some();
        let box_blocks_window_keys = box_keys && !self.ui.typing_chat_or_command();
        let box_gate = BoxGate {
            keys: box_keys,
            pointer: self.box_pointer.sample(&self.ui.messages, &input),
        };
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
        let room_window = self.social_room_window();
        let lobby_front = self.arena_lobby_front();
        let mut lobby_escape = false;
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
            top_notice: self.hud.as_ref().is_some_and(|hud| hud.top_notice_active()),
        };
        // The key hooks borrow the HUD and the item effects; the block ends those borrows once the close button has
        // had its Escape (LAY-040, Q-2471).
        let mut frame = {
            let mut item_key = Self::item_key_hook(&mut self.hud, &mut item_effects, &self.content.profile);
            // INP-025: what Escape does for the window in front after its controls decline it. A close button's Escape
            // (LAY-040, Q-2471) runs it too, with its window in front.
            let mut after_window_escape = |windows: &mut WindowManager, front: EscapeFront| {
                if scene_active || (in_world && self.clan.escape(windows)) {
                    return true;
                }
                if in_world
                    && status_page.is_some_and(|page| front.window == Some(page))
                    && let Some(status) = windows.named_window("status")
                {
                    return windows.hide(status);
                }
                if let Some(id) = front
                    .window
                    .filter(|&id| windows.named_window("notice") == Some(id))
                {
                    if windows.window(id).is_some_and(|window| window.allows_hover()) {
                        windows.hide(id);
                    }
                    return true;
                }
                if let Some(id) = front.window.filter(|id| war_windows.contains(id)) {
                    if Some(id) != catapult {
                        war_escape = Some(id);
                    }
                    return true;
                }
                if let Some(id) = front
                    .window
                    .filter(|&id| self.social.owns_escape(id) || Some(id) == room_window)
                {
                    social_escape = Some(id);
                    return true;
                }
                if !box_keys
                    && front.target.is_some_and(|focus| {
                        merchant_keys
                            .as_ref()
                            .is_some_and(|ids| ids.contains(&Some(focus)))
                    })
                {
                    return true;
                }
                if let Some(id) = front.window.filter(|&id| {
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
            };
            let mut focused_window_key =
                move |key: &cs_ui::input::KeyboardEvent, windows: &mut WindowManager| {
                    (!box_keys && (Self::war_takes_key(windows, key) || war_key(key, windows)))
                        || item_key(key, windows)
                };
            let mut frame = self.input.run_ui(
                &mut self.ui,
                input,
                elapsed,
                platform,
                &mut self.controls,
                (
                    scope,
                    trade_active,
                    &mut after_window_escape,
                    &mut focused_window_key,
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
                // WKC-002 (Q-2581): an Escape the focused lobby's styles stopped is still the lobby's, whatever
                // those styles are.
                lobby_escape = lobby_front.is_some()
                    && frame
                        .input
                        .keyboard
                        .iter()
                        .zip(&frame.key_routes)
                        .any(|(key, route)| {
                            *route == cs_ui::KeyRoute::Suppressed && crate::input::routing::escape_press(key)
                        });
                let keyboard = std::mem::take(&mut frame.input.keyboard);
                for (key, route) in keyboard.into_iter().zip(std::mem::take(&mut frame.key_routes)) {
                    if route != cs_ui::KeyRoute::Suppressed {
                        frame.input.keyboard.push(key);
                        frame.key_routes.push(route);
                    }
                }
            }
            if !story_blocks_keyboard {
                self.input.close_button_escape(
                    &mut self.ui,
                    &mut frame,
                    scope,
                    &mut after_window_escape,
                    &mut focused_window_key,
                );
            }
            frame
        };
        if lobby_escape {
            war_escape = lobby_front;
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
            self.behind_boxes(&mut frame, box_gate, |front, frame| {
                front.class_window_input(frame);
                front.skill_window_input(frame);
            });
            self.buff_input(&mut frame, trade_active);
            // TST-050: the box keeps the binding actions from the bar below, which then sees no press.
            #[cfg(feature = "dev")]
            if box_gate.keys {
                self.trace_hotkey_taken_by_box();
            }
            self.behind_boxes(&mut frame, box_gate, |front, frame| {
                if !trade_active {
                    front.mail_drop_before_items(frame);
                }
                front.item_after_input(frame);
            });
        } else {
            #[cfg(feature = "dev")]
            self.trace_hotkey_taken("nothing: the client's window input is off (a screen change or loading)");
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
        if !trade_active {
            self.behind_boxes(&mut frame, box_gate, |front, frame| {
                front.clan_input(frame);
                front.symbol_input(frame);
            });
        }
        // Rankings open by key only (UIS-050).
        self.ranking_input(box_keys || trade_active || !self.ui_enabled);
        self.war_sounds(&mut frame);
        self.hud_after_input(&mut frame, platform);
        self.refresh_skill_window(frame.input.cursor);
        // Boxes that take no keys (CSC-127's `whisper.boxes_take_keys`) leave them to the social windows.
        let social_gate = BoxGate {
            keys: box_keys && self.ui.box_keys_enabled,
            ..box_gate
        };
        self.behind_boxes(&mut frame, social_gate, |front, frame| {
            front.social_input(frame, social_escape, trade_active);
        });
        self.behind_boxes(&mut frame, box_gate, |front, frame| {
            front.nqp_input(frame, nqp_escape, trade_active);
        });
        self.behind_boxes(&mut frame, box_gate, |front, frame| {
            front.advance_war(frame, war_escape, box_gate.pointer || trade_active);
        });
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
                    // A symbol image whose texture behaviour swapped draws mapped (LAY-022, Q-1942).
                    if let cs_ui::draw::UiTexture::Asset(id) | cs_ui::draw::UiTexture::MappedAsset { id, .. } =
                        &quad.texture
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
            } else if self.create_screen_open() {
                // GST-114A: the create window, then its model over `preview_area`, then message boxes and the cursor.
                let preview = self.create_screen_quad();
                self.ui.draw_with_overlay(
                    &mut self.controls,
                    list,
                    |controls, tree, list| {
                        if let Some(tree) = tree {
                            cs_ui::UiBehaviour::draw_tree(controls, tree, list);
                        }
                    },
                    |_, list| list.quads.extend(preview),
                );
            } else if let Some(turn) = self.nation_turn() {
                // GST-071A: during a page turn the nation window draws its two pages crossfading.
                self.ui
                    .draw_with(&mut self.controls, list, |controls, tree, list| {
                        if let Some(tree) = tree {
                            turn.paint(controls, tree, list);
                        }
                    });
            } else {
                // GST-100 (Q-2275): with `front.select.draws` 2 the select window is drawn once just before the UI
                // pass, under every window, and again in its place, both alike.
                let first = (config::select_draws(&self.content.profile) == 2)
                    .then(|| self.ui.windows.named_window("character_select"))
                    .flatten()
                    .and_then(|id| self.ui.windows.window(id))
                    .filter(|window| window.visible())
                    .map(|window| &window.tree);
                self.ui
                    .draw_with(&mut self.controls, list, |controls, tree, list| {
                        if let Some(tree) = tree.or(first) {
                            cs_ui::UiBehaviour::draw_tree(controls, tree, list);
                        }
                    });
            }
            self.draw_handover(list);
        }
    }
}

pub(crate) type PlacementWorld<'a> = (u32, &'a dyn cs_world::movement::MovementWorld);

impl FrontRuntime {
    /// GM-015 (Q-2266): whether answers to GM commands show in the chat window. On by default; the capture runner
    /// turns it off, so its own commands and a replay's typed ones show nothing.
    pub fn set_gm_replies_shown(&mut self, shown: bool) {
        self.show_gm_replies = shown;
    }
}

impl FrontRuntime {
    pub(crate) fn step_with_placement_world(
        &mut self,
        step: FrameStep,
        time: FrameTime,
        placement_world: Option<PlacementWorld<'_>>,
    ) {
        match step {
            FrameStep::Begin => {
                self.frame_open = true;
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
            FrameStep::Send => {
                self.flush_outbox();
            }
            FrameStep::End => {
                self.publish_stats(time);
                self.frame_open = false;
            }
            FrameStep::Platform | FrameStep::Render => {}
        }
    }
}

/// What a visible message box keeps from the window input that follows the shared UI (UIS-050, UIS-052, Q-1842).
#[derive(Clone, Copy, Debug)]
struct BoxGate {
    /// A box takes the keys: the binding actions and the wheel.
    keys: bool,
    /// A box holds the mouse: the buttons.
    pointer: bool,
}

/// UIS-052's test of whether the boxes use the mouse, made before the shared UI runs the frame.
#[derive(Debug, Default)]
struct BoxPointer {
    /// A visible box's rectangle held the cursor last frame.
    over: bool,
    /// A press made while a box held the mouse, until its release.
    pressed: bool,
    /// This frame's answer.
    holds: bool,
}

impl BoxPointer {
    fn sample(&mut self, boxes: &cs_ui::message_box::MessageBoxes, input: &cs_ui::input::UiInput) -> bool {
        let visible = boxes.focused().is_some();
        let over = input
            .cursor
            .is_some_and(|point| boxes.visible().any(|message| message.tree.hit_root(point)));
        let held = std::mem::replace(&mut self.over, over);
        let holds = visible && (over || held || self.pressed);
        self.pressed = input.left.held && (self.pressed || (holds && input.left.press));
        self.holds = visible && (boxes.modal || holds);
        self.holds
    }
}

impl FrontRuntime {
    /// Runs window input with what the boxes keep hidden from it, then puts that back for the rest of the frame.
    fn behind_boxes<R>(
        &mut self,
        frame: &mut cs_ui::UiFrame,
        gate: BoxGate,
        run: impl FnOnce(&mut Self, &mut cs_ui::UiFrame) -> R,
    ) -> R {
        let keys = gate.keys.then(|| {
            (
                std::mem::take(&mut self.input.frame.actions),
                std::mem::take(&mut frame.input.wheel),
            )
        });
        let buttons = gate.pointer.then(|| {
            [
                std::mem::take(&mut frame.input.left),
                std::mem::take(&mut frame.input.middle),
                std::mem::take(&mut frame.input.right),
            ]
        });
        let result = run(self, frame);
        if let Some([left, middle, right]) = buttons {
            frame.input.left = left;
            frame.input.middle = middle;
            frame.input.right = right;
        }
        if let Some((mut actions, wheel)) = keys {
            actions.append(&mut self.input.frame.actions);
            self.input.frame.actions = actions;
            frame.input.wheel = wheel;
        }
        result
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

/// The sound assets `layout` names (ENG-053): every node's open, close, hover, click and typing sounds, each once.
/// The front end's generator on ENG-100's front-end stream, seeded with the presentation seed.
fn front_random(seed: u64) -> cs_world::effects::random::Pcg32 {
    cs_world::effects::random::Pcg32::new(seed, cs_world::effects::random::streams::FRONT)
}

fn layout_sound_ids(layout: &cs_formats::layout::Layout) -> std::collections::BTreeSet<&str> {
    let mut ids = std::collections::BTreeSet::new();
    let mut nodes = vec![&layout.root];
    while let Some(node) = nodes.pop() {
        nodes.extend(&node.children);
        let sounds = &node.sounds;
        ids.extend(
            [
                &sounds.open,
                &sounds.close,
                &sounds.hover,
                &sounds.click,
                &sounds.typing,
            ]
            .into_iter()
            .flatten()
            .map(String::as_str),
        );
    }
    ids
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
                "name='sound-fixture'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['audio']",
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
        Batch(Vec<session::OutboxMessage>),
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

        fn send_batch(
            &mut self,
            batch: Vec<session::OutboxMessage>,
        ) -> Vec<(session::Destination, Result<(), SessionError>)> {
            let results = batch
                .iter()
                .map(|message| (message.destination(), Ok(())))
                .collect();
            self.0.borrow_mut().push(PortCall::Batch(batch));
            results
        }

        fn close(&mut self, role: SessionRole) {
            self.0.borrow_mut().push(PortCall::Close(role));
        }

        fn poll(&mut self) -> Option<SessionEvent> {
            None
        }
    }

    fn recording_front() -> (FrontRuntime, Rc<RefCell<Vec<PortCall>>>) {
        recording_front_with(FrontOptions::default())
    }

    fn recording_front_with(options: FrontOptions) -> (FrontRuntime, Rc<RefCell<Vec<PortCall>>>) {
        let defaults = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let content = FrontContent::empty(defaults.clone()).unwrap();
        let port = RecordingPort::default();
        let calls = Rc::clone(&port.0);
        let front = FrontRuntime::new(options, defaults, Ok(content), Box::new(port)).unwrap();
        (front, calls)
    }

    /// A recording front end that has entered the world, so that in-world requests are accepted.
    fn world_front(options: FrontOptions) -> (FrontRuntime, Rc<RefCell<Vec<PortCall>>>) {
        let (mut front, calls) = recording_front_with(options);
        front.world_connected = true;
        front.screen = Screen::World;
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
        use cs_engine::tasks::{CompletionSource, Next, Owner, PoolConfig, Stage, Task, TaskClass, TaskPool};
        use std::sync::{Mutex, mpsc};

        const LOGO: &str = "sound/logo.flac";
        const PATIENCE: Duration = Duration::from_secs(30);
        let tone: Arc<[u8]> =
            Arc::from(&include_bytes!("../../../cs-audio/fuzz/corpus/decode/sine.flac")[..]);
        let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
        // Holds both workers until the returned sender drops, so a pooled open cannot finish before the test has
        // seen its play wait; an open on the calling thread still plays at once.
        let hold_workers = || {
            let (started, running) = mpsc::channel();
            let (release, held) = mpsc::channel::<()>();
            let held = Arc::new(Mutex::new(held));
            for _ in 0..2 {
                let started = started.clone();
                let held = Arc::clone(&held);
                let stage = Stage::new(move || {
                    let _ = started.send(());
                    let _ = held.lock().unwrap().recv_timeout(PATIENCE);
                    Next::done(())
                });
                pool.submit(Task::new(
                    Owner("splash-test"),
                    TaskClass::Blocking,
                    "hold",
                    stage,
                ))
                .unwrap();
            }
            for _ in 0..2 {
                running.recv_timeout(PATIENCE).unwrap();
            }
            release
        };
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
            let release = pooled.then(hold_workers);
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
            drop(release);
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

    /// ENG-053, ENG-062, ENG-067, Q-1654: with the client's pool and asset manager installed, a loaded layout holds
    /// the sounds it names as `high` entries of kind `sound`. They load and stay referenced with no voice playing
    /// them: a UI sound played from one shares its entry, which stays referenced after the voice ends. Once the
    /// layout is no longer loaded its sounds are unreferenced, kept for `assets.keep_s` and then released. Without
    /// the pool nothing is held.
    #[test]
    fn eng_053_a_loaded_layouts_sounds_stay_held_until_the_layout_unloads() {
        use cs_engine::{
            assets::manager::{AssetManager, AssetSource, AssetState, Failure, Reason, Resolved},
            sounds::{PooledSounds, ReadSound},
            tasks::{CompletionSource, PoolConfig, TaskClass, TaskPool},
        };
        use cs_formats::layout::{self, Layout, LayoutNode, NodeKind, NodeSounds};
        use cs_pack_core::{AssetId, AssetKind};
        use std::sync::atomic::{AtomicUsize, Ordering};

        const CLICK: &str = "sound/click.flac";
        const OPEN: &str = "sound/open.flac";
        const TONE: &[u8] = include_bytes!("../../../cs-audio/fuzz/corpus/decode/sine.flac");
        /// A release with two sounds, counting its reads.
        #[derive(Default)]
        struct Sounds(AtomicUsize);
        impl AssetSource for Sounds {
            fn resolve(&self, id: &AssetId) -> Result<Resolved, Failure> {
                [CLICK, OPEN]
                    .contains(&id.as_str())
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
        let node = |id: &str, kind, sounds, children| LayoutNode {
            kind,
            id: id.into(),
            rect: [0, 0, 64, 32],
            drag: None,
            role: 0,
            tooltip: None,
            sounds,
            resident: Default::default(),
            hidden: false,
            children,
        };
        let button = node(
            "ok",
            NodeKind::Button {
                mode: Default::default(),
                hit: None,
            },
            NodeSounds {
                click: Some(CLICK.into()),
                hover: Some(CLICK.into()),
                ..NodeSounds::default()
            },
            Vec::new(),
        );
        let root = node(
            "held",
            NodeKind::Window { styles: vec![] },
            NodeSounds {
                open: Some(OPEN.into()),
                ..NodeSounds::default()
            },
            vec![button],
        );
        let held = Layout {
            format: layout::FORMAT_VERSION,
            design_size: [1024, 768],
            root,
        };

        let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
        let assets = AssetManager::new(pool.sender());
        let source = Arc::new(Sounds::default());
        assets.set_source(Arc::clone(&source) as Arc<dyn AssetSource>);
        let (click, open): (AssetId, AssetId) = (CLICK.parse().unwrap(), OPEN.parse().unwrap());
        let (mut front, _) = recording_front();
        front.content.layouts.insert("ui/held.cslayout".into(), held);
        front.install_assets(assets.clone());
        assert!(
            !assets.contains(&click, AssetKind::Sound),
            "nothing is held without the pool"
        );
        front.install_sound_tasks(pool.sender());
        assert!(assets.contains(&click, AssetKind::Sound));
        assert!(assets.contains(&open, AssetKind::Sound));
        let mut loads: Vec<_> = (0..2)
            .map(|_| {
                let completion = pool
                    .next_timeout(Duration::from_secs(30))
                    .expect("the layout's sounds never loaded");
                let load = (completion.class(), completion.description().to_owned());
                assert!(assets.accept(completion).is_none(), "{load:?}");
                load
            })
            .collect();
        loads.sort();
        assert_eq!(
            loads,
            [
                (TaskClass::High, format!("sound {CLICK}")),
                (TaskClass::High, format!("sound {OPEN}")),
            ],
            "one `high` load per sound the layout names"
        );
        assets.apply(Duration::ZERO, Duration::from_secs(60));
        assert_eq!(assets.stats().entries(AssetKind::Sound, AssetState::Ready), 2);
        assert!(
            !assets.is_unreferenced(&click, AssetKind::Sound),
            "held with no voice"
        );
        assert!(
            !assets.is_unreferenced(&open, AssetKind::Sound),
            "held with no voice"
        );

        // A UI sound played from the layout shares its entry; its voice's end leaves it held by the layout.
        let elsewhere: ReadSound =
            Arc::new(|asset: &str| Err(std::io::Error::other(format!("{asset} read elsewhere"))));
        front.install_ui_sounds(Box::new(
            PooledSounds::new(pool.sender(), elsewhere).managed(assets.clone()),
        ));
        front.play_ui_sound(&UiEvent::PlaySound { asset: CLICK.into() });
        assert_eq!(
            front.mixer().voice_counts().0,
            1,
            "plays at once: the entry is ready"
        );
        let start = std::time::Instant::now();
        while front.mixer().voice_counts().0 > 0 {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "the UI sound never ended"
            );
            front.mixer().render(&mut [[0.0; 2]; 1024]);
        }
        assets.apply(Duration::from_secs(1), Duration::from_secs(60));
        assert_eq!(source.0.load(Ordering::SeqCst), 2, "the play shared the entry");
        assert!(
            !assets.is_unreferenced(&click, AssetKind::Sound),
            "still held by the layout after its voice ended"
        );

        // The layout unloads: its sounds go to their keep time, then are released.
        front.content.layouts.clear();
        front.hold_layout_sounds();
        assert!(assets.is_unreferenced(&click, AssetKind::Sound));
        assert!(assets.is_unreferenced(&open, AssetKind::Sound));
        // Found unreferenced as of the last F3, at 1 s.
        assets.apply(Duration::from_secs(2), Duration::from_secs(60));
        assets.apply(Duration::from_millis(10_999), Duration::from_secs(60));
        assert!(
            assets.contains(&click, AssetKind::Sound),
            "kept for its keep time"
        );
        assets.apply(Duration::from_secs(11), Duration::from_secs(60));
        assert!(
            !assets.contains(&click, AssetKind::Sound),
            "released when it ends"
        );
        assert!(!assets.contains(&open, AssetKind::Sound));
    }

    /// ENG-063, ENG-076: the layouts only world windows name are the world set's. Their sounds are held from entering
    /// the world (`EnterWorld`) until leaving it, by returning to character select or losing the connection, and are
    /// then unreferenced for ENG-076's release; the other loaded layouts' sounds stay held throughout.
    #[test]
    fn eng_063_the_world_windows_sounds_are_held_from_entering_the_world_until_leaving_it() {
        use cs_engine::{
            assets::manager::{AssetManager, AssetSource, Failure, Reason, Resolved},
            tasks::{PoolConfig, TaskPool},
        };
        use cs_formats::layout::{self, Layout, LayoutNode, NodeKind, NodeSounds};
        use cs_pack_core::{AssetId, AssetKind};

        const FRONT: &str = "sound/front.flac";
        const WORLD: &str = "sound/world.flac";
        const TONE: &[u8] = include_bytes!("../../../cs-audio/fuzz/corpus/decode/sine.flac");
        struct Sounds;
        impl AssetSource for Sounds {
            fn resolve(&self, id: &AssetId) -> Result<Resolved, Failure> {
                [FRONT, WORLD]
                    .contains(&id.as_str())
                    .then_some(Resolved {
                        kind: Some(AssetKind::Sound),
                        size: Some(TONE.len() as u64),
                    })
                    .ok_or_else(|| Failure::new(Reason::Missing, id.as_str()))
            }
            fn read_asset(&self, _: &AssetId, _: u64) -> Result<Vec<u8>, Failure> {
                Ok(TONE.to_vec())
            }
        }
        let window = |sound: &str| Layout {
            format: layout::FORMAT_VERSION,
            design_size: [1024, 768],
            root: LayoutNode {
                kind: NodeKind::Window { styles: vec![] },
                id: "window".into(),
                rect: [0, 0, 64, 32],
                drag: None,
                role: 0,
                tooltip: None,
                sounds: NodeSounds {
                    open: Some(sound.into()),
                    ..NodeSounds::default()
                },
                resident: Default::default(),
                hidden: false,
                children: Vec::new(),
            },
        };

        let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
        let assets = AssetManager::new(pool.sender());
        assets.set_source(Arc::new(Sounds));
        let (front_sound, world_sound): (AssetId, AssetId) = (FRONT.parse().unwrap(), WORLD.parse().unwrap());
        let held = |id: &AssetId| {
            assets.contains(id, AssetKind::Sound) && !assets.is_unreferenced(id, AssetKind::Sound)
        };
        let (mut front, _) = recording_front();
        front
            .content
            .layouts
            .insert("ui/front.cslayout".into(), window(FRONT));
        front
            .content
            .layouts
            .insert("ui/world.cslayout".into(), window(WORLD));
        front.content.world_layouts.insert("ui/world.cslayout".into());
        front.install_assets(assets.clone());
        front.install_sound_tasks(pool.sender());
        assert!(held(&front_sound), "a front-end layout's sound is held");
        assert!(
            !assets.contains(&world_sound, AssetKind::Sound),
            "a world window's sound is not held before entering the world"
        );

        let enter = |front: &mut FrontRuntime| {
            front.player = Some(WorldPlayer {
                zone: 1,
                position: [0.0; 3],
                heading: 0.0,
                character: Box::new(CharacterState {
                    summary: CharacterSummary {
                        id: 1,
                        name: "Player".into(),
                        nation: 1,
                        race: 1,
                        class: 1,
                        level: 1,
                        zone: 1,
                        appearance: vec![],
                        equipment: vec![],
                    },
                    hp: 10,
                    hp_max: 10,
                    mp: 0,
                    mp_max: 0,
                    stats: vec![],
                    experience: 0,
                    experience_next: 0,
                    flags: 0,
                    social: None,
                }),
                time_of_day: 12.0,
                tick: 0,
                tick_rate: 20,
            });
            front.start_world_controls();
            front.screen = Screen::World;
        };
        enter(&mut front);
        assert!(
            held(&world_sound),
            "entering the world holds the world windows' sounds"
        );
        assert!(held(&front_sound));

        front.return_to_character_select();
        front.begin(front.time, None);
        assert!(front.world_entities().is_none());
        assert!(
            assets.is_unreferenced(&world_sound, AssetKind::Sound),
            "returning to character select lets the world windows' sounds go"
        );
        assert!(held(&front_sound), "the front-end layout's sound stays held");

        enter(&mut front);
        assert!(held(&world_sound), "entering the world again holds them again");
        front.close_session(SessionRole::World);
        assert!(
            assets.is_unreferenced(&world_sound, AssetKind::Sound),
            "a lost connection lets the world windows' sounds go"
        );
        assert!(held(&front_sound));
    }

    /// ENG-063, GST-160, GST-162 (Q-1692): the layouts only front-end windows name are the front-end set's. Their
    /// sounds are let go when the front end is left for the loading screen `EnterWorld` starts, so zone entry's
    /// release frees them, and are requested again on the return to character select, whose loading state waits for
    /// them; the session set's layouts keep their sounds throughout, and the world windows' sounds are held only in
    /// the world, as before.
    #[test]
    fn eng_063_gst_160_front_end_set_sounds_are_released_in_the_world_and_awaited_on_return_to_select() {
        use cs_engine::{
            assets::manager::{AssetManager, AssetSource, AssetState, Failure, Reason, Resolved},
            tasks::{CompletionSource, PoolConfig, TaskPool},
        };
        use cs_formats::layout::{self, Layout, LayoutNode, NodeKind, NodeSounds};
        use cs_pack_core::{AssetId, AssetKind};

        const FRONT_END: &str = "sound/front_end.flac";
        const SESSION: &str = "sound/session.flac";
        const WORLD: &str = "sound/world.flac";
        const TONE: &[u8] = include_bytes!("../../../cs-audio/fuzz/corpus/decode/sine.flac");
        struct Sounds;
        impl AssetSource for Sounds {
            fn resolve(&self, id: &AssetId) -> Result<Resolved, Failure> {
                [FRONT_END, SESSION, WORLD]
                    .contains(&id.as_str())
                    .then_some(Resolved {
                        kind: Some(AssetKind::Sound),
                        size: Some(TONE.len() as u64),
                    })
                    .ok_or_else(|| Failure::new(Reason::Missing, id.as_str()))
            }
            fn read_asset(&self, _: &AssetId, _: u64) -> Result<Vec<u8>, Failure> {
                Ok(TONE.to_vec())
            }
        }
        let window = |sound: &str| Layout {
            format: layout::FORMAT_VERSION,
            design_size: [1024, 768],
            root: LayoutNode {
                kind: NodeKind::Window { styles: vec![] },
                id: "window".into(),
                rect: [0, 0, 64, 32],
                drag: None,
                role: 0,
                tooltip: None,
                sounds: NodeSounds {
                    click: Some(sound.into()),
                    ..NodeSounds::default()
                },
                resident: Default::default(),
                hidden: false,
                children: Vec::new(),
            },
        };

        let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
        let assets = AssetManager::new(pool.sender());
        assets.set_source(Arc::new(Sounds));
        let (front_end_sound, session_sound, world_sound): (AssetId, AssetId, AssetId) = (
            FRONT_END.parse().unwrap(),
            SESSION.parse().unwrap(),
            WORLD.parse().unwrap(),
        );
        let held = |id: &AssetId| {
            assets.contains(id, AssetKind::Sound) && !assets.is_unreferenced(id, AssetKind::Sound)
        };
        let ready = || assets.stats().entries(AssetKind::Sound, AssetState::Ready);
        // The pool's finished loads, applied at F3 as the host does.
        let finish = |loads: usize| {
            for _ in 0..loads {
                let completion = pool
                    .next_timeout(Duration::from_secs(30))
                    .expect("a sound never loaded");
                assert!(assets.accept(completion).is_none());
            }
            assets.apply(Duration::ZERO, Duration::from_secs(60));
        };
        let (mut front, _) = recording_front();
        for (id, sound) in [
            ("ui/login.cslayout", FRONT_END),
            ("ui/box.cslayout", SESSION),
            ("ui/world.cslayout", WORLD),
        ] {
            front.content.layouts.insert(id.into(), window(sound));
        }
        front.content.front_end_layouts.insert("ui/login.cslayout".into());
        front.content.world_layouts.insert("ui/world.cslayout".into());
        front.install_assets(assets.clone());
        front.install_sound_tasks(pool.sender());
        finish(2);
        assert_eq!(ready(), 2);
        assert!(
            held(&front_end_sound),
            "the front-end set holds its windows' sounds"
        );
        assert!(held(&session_sound));
        assert!(!assets.contains(&world_sound, AssetKind::Sound));

        // `EnterWorld` (session.rs), then the loading screen it starts.
        front.player = Some(WorldPlayer {
            zone: 1,
            position: [0.0; 3],
            heading: 0.0,
            character: Box::new(CharacterState {
                summary: CharacterSummary {
                    id: 1,
                    name: "Player".into(),
                    nation: 1,
                    race: 1,
                    class: 1,
                    level: 1,
                    zone: 1,
                    appearance: vec![],
                    equipment: vec![],
                },
                hp: 10,
                hp_max: 10,
                mp: 0,
                mp_max: 0,
                stats: vec![],
                experience: 0,
                experience_next: 0,
                flags: 0,
                social: None,
            }),
            time_of_day: 12.0,
            tick: 0,
            tick_rate: 20,
        });
        front.start_world_controls();
        assert!(
            held(&world_sound),
            "entering the world holds the world windows' sounds"
        );
        finish(1);
        front.request_screen(Screen::Loading);
        front.begin(front.time, None);
        assert_eq!(front.screen, Screen::Loading);
        assert!(
            assets.is_unreferenced(&front_end_sound, AssetKind::Sound),
            "entering the world lets the front-end windows' sounds go"
        );
        assert!(held(&session_sound), "the session set's sounds stay held");
        assert!(
            held(&world_sound),
            "the world windows' sounds are held in the world"
        );
        // Zone entry's release (ENG-075 step 3) frees what only the front-end set held.
        assets.release_unreferenced();
        assert!(!assets.contains(&front_end_sound, AssetKind::Sound));
        assert!(held(&session_sound) && held(&world_sound));
        assert_eq!(ready(), 2);
        front.screen = Screen::World;

        // The return to character select requests the front-end set again, behind the screen's loading state.
        front.return_to_character_select();
        front.begin(front.time, None);
        assert_eq!(front.screen, Screen::CharacterSelect);
        assert!(
            held(&front_end_sound),
            "the return to character select requests the front-end windows' sounds again"
        );
        assert!(assets.is_unreferenced(&world_sound, AssetKind::Sound));
        assert!(held(&session_sound));
        front.select.has_list = true;
        for frame in 0..3 {
            front.tick_select();
            assert_eq!(
                front.loading_context(),
                LoadingContext::SelectBlack,
                "frame {frame}: character selection waits for the front-end set"
            );
            assert!(!front.ui_enabled);
        }
        finish(1);
        front.tick_select();
        assert_eq!(
            front.loading_context(),
            LoadingContext::Play,
            "the screen shows once the front-end set is ready"
        );
        assert!(front.ui_enabled);
        assert_eq!(ready(), 3, "the front-end windows' sound is ready again");
        assert!(held(&front_end_sound) && held(&session_sound));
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

    /// ENG-094, ENG-121: front-end messages and in-world requests produced during a frame wait in the outbox; none
    /// reaches the port before F8, which hands them over as one batch in the order they were produced. F10's
    /// statistics show the batch's size, and a frame that produced nothing hands nothing over.
    #[test]
    fn eng_094_frame_outbox_is_handed_over_whole_at_f8_in_order() {
        use crate::session::messages::{ChatChannel, ClientMessage as WorldRequest};
        use FrameStep::*;
        use session::OutboxMessage as Out;

        let (mut front, calls) = world_front(FrontOptions::default());
        let mut clock = FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap()));
        let time = clock.begin();
        let chat = WorldRequest::ChatSend {
            channel: ChatChannel::Say,
            to: None,
            text: "hello".into(),
        };
        let answer = crate::session::m10::ClientMessage::NpcAnswer {
            token: 4,
            choice: 1,
            pick: None,
        };
        front.step(Begin, time);
        front
            .queue_front(SessionRole::Login, ClientMessage::ServerListRequest)
            .unwrap();
        front.step(Completions, time);
        front
            .send_world(WorldRequest::Target { target: Some(9) })
            .unwrap();
        front.step(Network, time);
        front.queue_message(Out::M10(answer.clone())).unwrap();
        front.step(Ui, time);
        front.send_world(chat.clone()).unwrap();
        front
            .queue_front(SessionRole::World, ClientMessage::Logout)
            .unwrap();
        front.step(Audio, time);
        assert!(calls.borrow().is_empty(), "sent before F8: {:?}", calls.borrow());
        front.step(Send, time);
        let produced = vec![
            Out::Front(SessionRole::Login, ClientMessage::ServerListRequest),
            Out::World(WorldRequest::Target { target: Some(9) }),
            Out::M10(answer),
            Out::World(chat),
            Out::Front(SessionRole::World, ClientMessage::Logout),
        ];
        assert_eq!(*calls.borrow(), [PortCall::Batch(produced)]);
        assert!(front.outbox.is_empty());
        front.step(End, time);
        assert_eq!(front.stats_snapshot().network.outbox, 5);
        assert_eq!(front.stats_snapshot().network.messages_out, 5);

        let time = clock.begin();
        for step in [Begin, Completions, Network, Ui, Audio, Send, End] {
            front.step(step, time);
        }
        assert_eq!(calls.borrow().len(), 1, "an empty outbox hands nothing over");
        assert_eq!(front.stats_snapshot().network.outbox, 0);
    }

    /// ENG-094: a message produced between frames (a driver acting between F10 and the next F1) has no F8 to wait
    /// for; it is handed over at once, after anything still waiting, and the port's answer returned.
    #[test]
    fn eng_094_a_request_made_between_frames_is_handed_over_at_once() {
        use crate::session::messages::ClientMessage as WorldRequest;
        use session::OutboxMessage as Out;

        let (mut front, calls) = world_front(FrontOptions::default());
        front.send_world(WorldRequest::RespawnRequest).unwrap();
        assert_eq!(
            *calls.borrow(),
            [PortCall::Batch(vec![Out::World(WorldRequest::RespawnRequest)])]
        );
    }

    /// ENG-094, ENG-140: an outbox holds at most `engine.send_batch_max` messages. A message beyond is refused to its
    /// sender, counted and logged once per message type per minute of the frame clock; F8 hands over the ones held.
    #[test]
    fn eng_094_a_message_beyond_send_batch_max_is_refused_logged_and_counted() {
        // The outbox's warning is shared with other tests (crate::test_process).
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::eng_094_a_message_beyond_send_batch_max_is_refused_logged_and_counted"
        )) {
            return;
        }
        use crate::session::messages::ClientMessage as WorldRequest;
        use FrameStep::*;
        use cs_platform::log::{LogSettings, build_subscriber};

        let options = FrontOptions {
            limits: FrameLimits {
                send_batch_max: 16,
                ..FrameLimits::DEFAULT
            },
            ..FrontOptions::default()
        };
        let (mut front, calls) = world_front(options);
        let mut clock = FrameClock::new(Duration::from_millis(100), Some("0.05".parse().unwrap()));
        let settings = LogSettings {
            console: false,
            ..LogSettings::default()
        };
        let (subscriber, guard) = build_subscriber(&settings).unwrap();
        let target = |n| WorldRequest::Target { target: Some(n) };
        // One frame at t, then one 30 s later and one 61 s later.
        let mut refusals = Vec::new();
        tracing::subscriber::with_default(subscriber, || {
            for (frame, now) in [(0, 0.0), (1, 30.0), (2, 61.0)] {
                let time = cs_engine::clock::FrameTime {
                    number: frame,
                    now,
                    ..clock.begin()
                };
                front.step(Begin, time);
                for n in 0..16 {
                    front.send_world(target(n)).unwrap();
                }
                refusals.push([
                    front.send_world(target(16)).is_err(),
                    front.send_world(target(17)).is_err(),
                    front.send_world(WorldRequest::RespawnRequest).is_err(),
                ]);
                front.step(Send, time);
            }
        });
        assert_eq!(refusals, [[true; 3]; 3]);
        assert_eq!(front.outbox.refused(), 9);
        // `Target` and `RespawnRequest` each log at t = 0 and t = 61, not at t = 30.
        assert_eq!(guard.counters().read().warnings, 4);
        let batches: Vec<_> = calls
            .borrow()
            .iter()
            .map(|call| match call {
                PortCall::Batch(batch) => batch.len(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(batches, [16, 16, 16]);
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

    /// GST-150, SES-011 (Q-2066): the last war winner a `CharacterList` from the network carries becomes the known last
    /// winner, whatever the front knew before, and the next world entry chooses its loading window by it: 2 the
    /// variant for winner 2, 0 the plain `loading` window.
    #[test]
    fn gst_150_ses_011_the_character_lists_last_winner_chooses_the_loading_window() {
        use cs_profile::MemorySource;
        use std::collections::VecDeque;

        struct QueuePort(Rc<RefCell<VecDeque<SessionEvent>>>);

        impl SessionPort for QueuePort {
            fn connect(&mut self, _: SessionRole, _: &str, _: u16) -> Result<(), SessionError> {
                Ok(())
            }

            fn send(&mut self, _: SessionRole, _: ClientMessage) -> Result<(), SessionError> {
                Ok(())
            }

            fn close(&mut self, _: SessionRole) {}

            fn poll(&mut self) -> Option<SessionEvent> {
                self.0.borrow_mut().pop_front()
            }
        }

        use cs_formats::table::{NoResolver, RowInput, TableBuilder};

        const SCENE: &str = "profile/front/scenes/fixture.toml";
        let (schema, tables) = (profile_schema().unwrap(), engine_tables().unwrap());
        // Nations 1 and 2, so that a variant may name winner 2.
        let mut nations = TableBuilder::new(tables.get("nations").unwrap());
        for id in [1u32, 2] {
            nations.push_row(
                RowInput::new(())
                    .with("id", id)
                    .with("name", "front.fixture.nation")
                    .with("history", "front.fixture.nation")
                    .with("king_label", "front.fixture.king")
                    .with("select_scene", SCENE),
            );
        }
        let source = MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name='fixture'\nversion='1.0.0'\nprofile_api='3.0'",
            )
            .with(
                SCENE,
                (0..3)
                    .map(|index| {
                        format!(
                            "[[slots]]\nindex = {index}\nposition = [0, 0, 0]\nheading = 0\ncreate_heading = 0\n\
                             spot_from = [0, 1, 0]\n"
                        )
                    })
                    .collect::<String>(),
            )
            .with(
                "tables/nations.cstbl",
                nations.finish(&NoResolver).unwrap().bytes().to_vec(),
            )
            .with(
                "strings/en/front.toml",
                "'front.fixture.nation' = 'Nation'\n'front.fixture.king' = 'King'\n",
            )
            .with("profile/ui/windows.toml", "[loading]\n[loading_winner]\n")
            .with(
                "profile/front/loading.toml",
                "[[variants]]\nwindow = 'loading_winner'\nwinner = 2\n",
            );
        for (before, listed, window) in [(0, 2, "loading_winner"), (2, 0, "loading")] {
            let profile = Profile::load(&source, &schema, &tables).unwrap();
            let events = Rc::new(RefCell::new(VecDeque::new()));
            let mut front = FrontRuntime::new(
                FrontOptions::default(),
                Profile::defaults(&schema, &tables),
                FrontContent::load(profile, &source),
                Box::new(QueuePort(Rc::clone(&events))),
            )
            .unwrap();
            // What the front knew before the list, as an earlier `WarState` would give it.
            front.last_winner = before;
            let list = cs_proto::ServerMessage::CharacterList(cs_proto::CharacterList {
                slots: vec![None; 2],
                last_winner: listed,
            });
            events
                .borrow_mut()
                .push_back(crate::net::test_wire::received(list).unwrap());
            front.receive(None);
            assert_eq!(front.last_winner, listed, "listed {listed}");
            front.player = Some(WorldPlayer {
                zone: 1,
                position: [0.0; 3],
                heading: 0.0,
                character: Box::new(CharacterState {
                    summary: CharacterSummary {
                        id: 1,
                        name: "Player".into(),
                        nation: 1,
                        race: 1,
                        class: 1,
                        level: 1,
                        zone: 1,
                        appearance: vec![],
                        equipment: vec![],
                    },
                    hp: 10,
                    hp_max: 10,
                    mp: 0,
                    mp_max: 0,
                    stats: vec![],
                    experience: 0,
                    experience_next: 0,
                    flags: 0,
                    social: None,
                }),
                time_of_day: 12.0,
                tick: 0,
                tick_rate: 20,
            });
            front.enter_loading();
            assert_eq!(
                front.state().loading.unwrap().window.name,
                window,
                "listed {listed}"
            );
        }
    }
}
