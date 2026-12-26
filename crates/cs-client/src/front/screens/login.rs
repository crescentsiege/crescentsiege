//! Login panel and login-role exchange (GST-040 to GST-048), and the login scene (GST-040A).

use cs_formats::{layout::NodeKind, strings::format::Value};
use cs_ui::{
    NodeId, UiFrame,
    controls::{ControlState, entry::Entry},
    input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey},
    windows::{WindowId, WindowManager},
};

use cs_audio::mixer::{Group, Play, VoiceId, VoiceTarget};
use cs_engine::front_scene::{SelectCamera, SelectDescriptor};

use super::world_list::clicked;
use crate::front::{FrontCommand, FrontRuntime, Screen, ScreenAction, messages::*, roles::FrontContent};

type Credentials = (Credential, Credential);

/// The stream slot of the login scene's sound, apart from the splash sound's and the front-end music's.
const LOGIN_SOUND_SLOT: u64 = u64::MAX - 2;

#[derive(Default)]
pub(in crate::front) struct LoginState {
    panel: bool,
    account_name: Option<Credential>,
    attempt: Option<Attempt>,
    pub(in crate::front) kept: Option<Credentials>,
    pub(in crate::front) world_target: Option<u16>,
    pub(in crate::front) ticket: Option<Ticket>,
    connect_at: Option<(SessionRole, f64)>,
    retry_at: Option<f64>,
    timed_out: bool,
    /// GST-040A: the login scene's camera while the login screen is shown with `front.login.scene`.
    scene: Option<SelectCamera>,
    /// GST-040A: the login scene's sound, played in place of the front-end music.
    sound: Option<LoginSound>,
    /// A login scene that cannot be read is logged once.
    scene_reported: bool,
}

/// GST-040A: the login scene's sound, started on the login screen's first frame and started again from its
/// beginning every `period` seconds.
struct LoginSound {
    asset: String,
    period: f64,
    /// When the sound last started.
    started: f64,
    voice: Option<VoiceId>,
}

/// GST-040A: the asset of the login scene's sound, from the sound table's row its `sound` names, and its period;
/// `None` without a login scene, a sound, or a row with an asset.
pub(in crate::front) fn login_sound(content: &FrontContent) -> Option<(String, f64)> {
    use cs_formats::table::{Nullable, Str};
    let sound = SelectDescriptor::for_login(&content.profile).ok()??.sound()?;
    let table = content.tables.get("sound")?;
    let ids = table.column::<u32>("id").ok()?;
    let assets = table.column::<Nullable<Str>>("asset").ok()?;
    ids.iter()
        .zip(assets.iter())
        .find(|(id, _)| *id == sound.sound && *id != 0)
        .and_then(|(_, asset)| asset)
        .map(|asset| (asset.to_owned(), sound.restart_every))
}

struct Attempt {
    credentials: Credentials,
    registration: bool,
}

impl FrontRuntime {
    /// GST-040A: the login scene's camera while the login screen shows one, which the scene host draws the scene
    /// from.
    pub fn login_camera(&self) -> Option<&SelectCamera> {
        self.login.scene.as_ref()
    }

    /// GST-040A: reads the login scene `front.login.scene` names, if any; one that cannot be read is logged once and
    /// the screen is as without it.
    fn start_login_scene(&mut self) {
        let profile = &self.content.profile;
        let camera = SelectDescriptor::for_login(profile)
            .and_then(|scene| scene.map(|scene| SelectCamera::login(scene, profile)).transpose());
        self.login.scene = match camera {
            Ok(camera) => camera,
            Err(error) => {
                if !std::mem::replace(&mut self.login.scene_reported, true) {
                    tracing::warn!(%error, "login scene not shown");
                }
                None
            }
        };
        let sound = self
            .login
            .scene
            .as_ref()
            .and_then(|camera| camera.descriptor().sound());
        let Some(sound) = sound else {
            self.login.sound = None;
            self.start_front_music();
            return;
        };
        // The scene's sound plays in place of the front-end music, which neither plays nor restarts meanwhile.
        self.front_audio.stop_music(&mut self.audio.mixer);
        let asset = login_sound(&self.content).map(|(asset, _)| asset);
        if asset.is_none() && !std::mem::replace(&mut self.login.scene_reported, true) {
            tracing::warn!(
                sound = sound.sound,
                "login scene sound has no sound row with an asset"
            );
        }
        self.login.sound = asset.map(|asset| LoginSound {
            asset,
            period: sound.restart_every,
            started: self.entered,
            voice: None,
        });
        self.play_login_sound();
    }

    /// Starts the login scene's sound from its beginning, stopping it first if it plays.
    fn play_login_sound(&mut self) {
        let Some(sound) = &mut self.login.sound else {
            return;
        };
        if let Some(voice) = sound.voice.take() {
            self.audio.mixer.stop(voice, std::time::Duration::ZERO);
        }
        let mut assets = super::splash::front_streams(
            &self.content,
            self.sound_tasks.as_ref().zip(self.assets.as_ref()),
            self.sound_tasks.as_ref(),
            &sound.asset,
        );
        let mut play = Play::new(
            0,
            VoiceTarget::Stream {
                slot: LOGIN_SOUND_SLOT,
            },
            Group::Music,
        );
        play.looping = Some(false);
        let started = assets
            .stream(&sound.asset, play.loops())
            .and_then(|stream| self.audio.mixer.play_stream_load(play, stream));
        match started {
            Ok(voice) => sound.voice = voice,
            Err(error) => {
                if !std::mem::replace(&mut self.login.scene_reported, true) {
                    tracing::warn!(asset = sound.asset, %error, "could not play the login scene sound");
                }
            }
        }
    }

    /// GST-040A, once per login-screen frame: the scene's camera follows its opening path, and its sound starts again
    /// from its beginning each `restart_every` seconds after it started.
    fn tick_login_scene(&mut self) {
        if let Some(camera) = &mut self.login.scene {
            camera.advance(std::time::Duration::from_secs_f32(self.time.dt));
        }
        let now = self.time.now;
        let Some(sound) = &mut self.login.sound else {
            return;
        };
        if now - sound.started < sound.period {
            return;
        }
        // A long frame restarts once, at the last restart time it passed.
        sound.started += ((now - sound.started) / sound.period).floor() * sound.period;
        self.play_login_sound();
    }

    /// GST-040A: leaving the login screen stops the scene's sound and drops its camera.
    pub(in crate::front) fn leave_login_scene(&mut self) {
        if let Some(voice) = self.login.sound.take().and_then(|sound| sound.voice) {
            self.audio.mixer.stop(voice, std::time::Duration::ZERO);
        }
        self.login.scene = None;
    }

    pub(in crate::front) fn enter_login(&mut self) {
        self.start_login_scene();
        let nations = self.content.profile.front_data().creation.nation_ids();
        let mut nation = self.default_nation();
        #[cfg(feature = "dev")]
        let pinned = self.capture_login_nation;
        #[cfg(not(feature = "dev"))]
        let pinned = None;
        if let Some(pinned) = pinned {
            // REF-018 (Q-2306): a capture's `login_nation` replaces the random choice, drawing nothing.
            nation = pinned;
        } else if self
            .content
            .profile
            .bool("front.login.random_nation_layout")
            .unwrap_or(false)
            && !nations.is_empty()
        {
            // ENG-100: the front-end stream of the presentation random source.
            if let Some(id) = self
                .front_choice(nations.len())
                .and_then(|index| nations.get(index))
            {
                nation = *id;
            }
        }
        self.world_list.reset();
        self.login.timed_out = false;
        if let Some(window) = self.open_window_for_nation("login", nation, true) {
            // GST-041: a click on the screen's background leaves the entry focus, so Tab still alternates between
            // the two entries (UIS-034 gives focus only on a click inside an entry).
            self.ui.windows.set_keep_entry_focus(window, true);
            self.place_world_panels(window);
            for (role, password, limit) in [("account", false, 20), ("password", true, 128)] {
                let max_bytes = self
                    .content
                    .profile
                    .int(&format!("front.login.{role}_max_bytes"))
                    .unwrap_or(limit) as u16;
                if let Some(node) = self.role_node_mut(window, role)
                    && let NodeKind::Entry(spec) = &mut node.kind
                {
                    spec.max_bytes = max_bytes;
                    spec.password = password;
                    spec.multi_line = false;
                    spec.digits = false;
                    node.text = Some(String::new());
                }
            }
            self.set_role_text(window, "account_status", String::new());
            self.refresh_world_panels();
        }
        self.show_account(self.login.kept.is_none());
        if self.login.kept.is_some() {
            self.start_reentry();
        }
    }

    pub(in crate::front) fn role_node_mut(
        &mut self,
        window: WindowId,
        role: &str,
    ) -> Option<&mut cs_ui::tree::UiNode> {
        let node = self.control(window, role)?;
        self.ui.windows.window_mut(window)?.tree.node_mut(node)
    }

    pub(in crate::front) fn set_role_text(&mut self, window: WindowId, role: &str, text: String) {
        if let Some(node) = self.role_node_mut(window, role) {
            node.text = Some(text);
        }
    }

    pub(in crate::front) fn hide_role(&mut self, window: WindowId, role: &str, hide: bool) {
        if let Some(id) = self.control(window, role)
            && let Some(window) = self.ui.windows.window_mut(window)
        {
            window.tree.set_hidden(id, hide);
        }
    }

    pub(super) fn clear_entry(&mut self, window: WindowId, role: &str, text: String) {
        if let Some(node) = self.role_node_mut(window, role) {
            node.text = Some(text);
            if let ControlState::Entry(state) = &mut node.control {
                *state = Entry::default();
            }
        }
    }

    fn show_account(&mut self, show: bool) {
        self.login.panel = show;
        if let Some(window) = self.ui.windows.named_window("login") {
            self.hide_role(window, "panel", !show);
            // GST-052B: the classic login's copyright line shows from the login on, while the account panel is hidden.
            if cs_profile::engine::front::login_classic(&self.content.profile) {
                self.hide_role(window, cs_profile::engine::front::RIGHTS, show);
            }
            let account = self.control(window, "account");
            if show {
                let name = self
                    .login
                    .account_name
                    .as_ref()
                    .map_or_else(String::new, |name| name.0.clone());
                self.clear_entry(window, "account", name);
                self.clear_entry(window, "password", String::new());
                self.ui.windows.focus(window);
            } else {
                self.clear_entry(window, "account", String::new());
                self.clear_entry(window, "password", String::new());
            }
            if let Some(window) = self.ui.windows.window_mut(window) {
                window.tree.focus_entry(show.then_some(account).flatten());
            }
        }
    }

    pub(in crate::front) fn return_to_account(&mut self) {
        self.login.attempt = None;
        self.login.kept = None;
        self.login.retry_at = None;
        self.world_list.drop_entries(&mut self.ui.windows);
        self.world_list.reset();
        self.refresh_world_panels();
        self.show_account(true);
    }

    pub(in crate::front) fn back_to_login(&mut self) {
        self.close_session(SessionRole::World);
        self.nation = None;
        self.request_screen(Screen::Login);
    }

    pub(in crate::front) fn start_reentry(&mut self) {
        if let Some(credentials) = self.login.kept.clone() {
            self.show_account(false);
            self.login.attempt = Some(Attempt {
                credentials,
                registration: false,
            });
            self.connect_login();
        }
    }

    fn connect_login(&mut self) {
        if self.login.world_target.is_none() {
            self.post_box("login.connecting", &[]);
        }
        let host = self.options.login_host.clone();
        self.connect_at(SessionRole::Login, &host, self.options.login_port);
    }

    fn connect_at(&mut self, role: SessionRole, host: &str, port: u16) {
        self.login.connect_at = Some((role, self.time.now));
        if let Err(error) = self.port.connect(role, host, port) {
            self.connection_failed(role, error.connection_code());
        }
    }

    pub(in crate::front) fn connected_to(&mut self, role: SessionRole) {
        if self
            .login
            .connect_at
            .is_some_and(|(connecting, _)| connecting == role)
        {
            self.login.connect_at = None;
        }
    }

    pub(in crate::front) fn connection_failed(&mut self, role: SessionRole, code: u64) {
        self.login.connect_at = None;
        self.close_session(role);
        tracing::warn!(?role, code, "front-end connection failed");
        if role == SessionRole::Login {
            let host = self.options.login_host.clone();
            self.refuse_login(
                "login.connect_failed",
                &[("server", Value::Text(&host)), ("code", Value::UInt(code))],
            );
        } else {
            self.login.ticket = None;
            self.refuse_world("world.connect_failed", code, false);
        }
    }

    pub(in crate::front) fn lost_during_login(&mut self, role: SessionRole) -> bool {
        if self.screen != Screen::Login {
            return false;
        }
        if role == SessionRole::Login && self.login.attempt.is_some() {
            self.connection_failed(role, 3);
        } else if self.login.world_target.is_some() {
            self.login.ticket = None;
            if role == SessionRole::Login {
                self.refuse_world("world.login_failed", 3, false);
            } else {
                self.refuse_world("connection.lost", 3, false);
            }
        }
        true
    }

    pub(in crate::front) fn disconnect_during_login(
        &mut self,
        role: SessionRole,
        reason: DisconnectReason,
    ) -> bool {
        if self.screen != Screen::Login {
            return false;
        }
        if self.login.world_target.is_none() {
            if role == SessionRole::Login && self.login.attempt.is_some() {
                self.login.connect_at = None;
                self.clear_boxes();
                self.return_to_account();
            }
            return false;
        }
        self.login.connect_at = None;
        let sent_ticket = self.login.ticket.take().is_none();
        match (role, reason) {
            // GST-062, SES-006: a locked or maintenance world refuses `SelectServer` from a non-GM account this way.
            (SessionRole::Login, DisconnectReason::Maintenance) => {
                self.login.attempt = None;
                self.refuse_world("world.closed", reason as u64, false);
                true
            }
            (SessionRole::Login, _) => {
                self.login.attempt = None;
                self.refuse_world("world.login_failed", reason as u64, false);
                true
            }
            // GST-062, SES-001 (Q-1695): a locked or maintenance world admits GMs and refuses others after `Ticket`.
            (_, DisconnectReason::Maintenance) if sent_ticket => {
                self.refuse_world("world.maintenance", reason as u64, false);
                true
            }
            (_, DisconnectReason::Banned) => {
                self.refuse_world("world.banned", reason as u64, true);
                true
            }
            (_, DisconnectReason::Kicked) if sent_ticket => {
                self.refuse_world("world.login_failed", reason as u64, false);
                true
            }
            _ => {
                self.finish_world_login(false, false);
                false
            }
        }
    }

    pub(in crate::front) fn tick_login(&mut self) {
        self.tick_login_scene();
        self.tick_classic_slide();
        let timeout = self.content.profile.float("front.login.timeout").unwrap_or(600.0);
        if !self.login.timed_out && timeout > 0.0 && self.time.now - self.entered >= timeout {
            self.login.timed_out = true;
            self.login.connect_at = None;
            self.close_session(SessionRole::Login);
            self.close_session(SessionRole::World);
            self.login.attempt = None;
            self.login.kept = None;
            self.login.ticket = None;
            self.login.retry_at = None;
            self.show_account(self.login.panel);
            self.finish_world_login(false, false);
            self.clear_boxes();
            self.post_box("login.timeout", &[]);
            return;
        }
        if self.login.retry_at.is_some_and(|retry| self.time.now >= retry) {
            self.login.retry_at = None;
            self.show_account(false);
            self.connect_login();
        }
        let timeout = self
            .content
            .profile
            .float("front.connect_timeout")
            .unwrap_or(15.0);
        if let Some((role, start)) = self.login.connect_at
            && self.time.now - start >= timeout
        {
            self.connection_failed(role, 2);
        }
    }

    pub(in crate::front) fn login_hello(
        &mut self,
        role: SessionRole,
        release: u64,
        release_hash: [u8; 32],
        motd: Option<&str>,
    ) {
        if release != self.options.content_release || release_hash != self.options.release_hash {
            self.hello_refused(role, HelloRejectReason::Version);
        } else if role == SessionRole::World {
            if let Some(ticket) = self.login.ticket.take() {
                let _ = self.queue_front(role, ClientMessage::Ticket { ticket });
            }
        } else if let Some(attempt) = &self.login.attempt {
            let (account, password) = attempt.credentials.clone();
            let registration = attempt.registration;
            if self.login.world_target.is_none() {
                self.set_notices(motd);
            }
            self.show_account(false);
            let _ = self.queue_front(
                role,
                if registration {
                    ClientMessage::CreateAccount { account, password }
                } else {
                    ClientMessage::Login { account, password }
                },
            );
        }
    }

    pub(in crate::front) fn hello_refused(&mut self, role: SessionRole, reason: HelloRejectReason) {
        use HelloRejectReason::*;
        if role == SessionRole::Login {
            self.refuse_login(
                match reason {
                    Version => "startup.outdated",
                    Realm => "login.refused",
                    Maintenance => "login.maintenance",
                    Full => "login.full",
                },
                &[],
            );
        } else {
            self.login.ticket = None;
            self.refuse_world(
                match reason {
                    Version => "startup.outdated",
                    Realm => "world.login_failed",
                    Maintenance => "world.maintenance",
                    Full => "world.full",
                },
                reason as u64,
                reason == Full,
            );
        }
    }

    pub(in crate::front) fn login_ok(&mut self) {
        let Some(attempt) = self.login.attempt.take() else {
            return;
        };
        self.login.kept = self
            .content
            .profile
            .bool("front.login.keep_credentials")
            .unwrap_or(true)
            .then_some(attempt.credentials);
        if self.login.world_target.is_some() {
            self.request_world_ticket();
        } else {
            self.clear_boxes();
            let _ = self.queue_front(SessionRole::Login, ClientMessage::ServerListRequest);
        }
    }

    pub(in crate::front) fn use_world_ticket(&mut self, ticket: Ticket, host: &str, port: u16) {
        if self.login.world_target.is_some() {
            self.close_session(SessionRole::Login);
            self.login.ticket = Some(ticket);
            self.connect_at(SessionRole::World, host, port);
        }
    }

    fn refuse_login(&mut self, message: &str, args: &[(&str, Value<'_>)]) {
        self.login.connect_at = None;
        self.close_session(SessionRole::Login);
        self.finish_world_login(false, false);
        self.clear_boxes();
        self.return_to_account();
        self.post_box(message, args);
    }

    pub(in crate::front) fn login_failed(
        &mut self,
        reason: LoginFailReason,
        until: Option<u64>,
        retry_after: Option<u32>,
    ) {
        use LoginFailReason::*;
        match reason {
            AlreadyOnline => {
                self.clear_boxes();
                self.show_account(true);
                self.post_box("login.already_online", &[]);
            }
            Banned => {
                let until = until
                    .and_then(|n| time::OffsetDateTime::from_unix_timestamp(i64::try_from(n).ok()?).ok())
                    .and_then(|date| date.format(&time::format_description::well_known::Rfc3339).ok())
                    .unwrap_or_default();
                self.refuse_login("login.banned", &[("until", Value::Text(&until))]);
                if self
                    .content
                    .profile
                    .bool("front.login.hide_window_on_ban")
                    .unwrap_or(false)
                {
                    self.commands.push(FrontCommand::HideGameWindow);
                }
            }
            RateLimited => self.refuse_login(
                "login.rate_limited",
                &[("seconds", Value::UInt(u64::from(retry_after.unwrap_or_default())))],
            ),
            BadCredentials => self.refuse_login("login.bad_credentials", &[]),
            Maintenance => self.refuse_login("login.maintenance", &[]),
        }
    }

    pub(in crate::front) fn registration_result(&mut self, result: RegistrationResult) {
        use RegistrationResult::*;
        let role = match result {
            Ok => "register.ok",
            NameTaken => "register.name_taken",
            NameInvalid => "register.name_invalid",
            PasswordWeak => "register.password_weak",
            Disabled => "register.disabled",
            RateLimited => "register.rate_limited",
        };
        self.refuse_login(role, &[]);
    }

    pub(in crate::front) fn answer_retry(&mut self, yes: bool) {
        self.close_session(SessionRole::Login);
        if yes && self.login.attempt.is_some() {
            self.show_account(false);
            self.login.retry_at = Some(
                self.time.now
                    + self
                        .content
                        .profile
                        .float("front.login.retry_delay")
                        .unwrap_or(2.0),
            );
            if self.login.world_target.is_some() {
                self.post_box("world.connecting", &[]);
            }
        } else {
            self.finish_world_login(false, false);
            self.return_to_account();
        }
    }

    pub(in crate::front) fn login_action(&mut self, action: ScreenAction) -> bool {
        use ScreenAction::*;
        if !self.login.panel || self.login.attempt.is_some() {
            return false;
        }
        let registration = matches!(action, LoginRegister { .. });
        match action {
            LoginSubmit { account, password } | LoginRegister { account, password }
                if !account.0.is_empty() && !password.0.is_empty() =>
            {
                if registration && !self.registration_allowed() {
                    return false;
                }
                let profile = &self.content.profile;
                if account.0.len() > profile.int("front.login.account_max_bytes").unwrap_or(20) as usize
                    || password.0.len()
                        > profile.int("front.login.password_max_bytes").unwrap_or(128) as usize
                {
                    return false;
                }
                self.login.account_name = Some(account.clone());
                self.login.attempt = Some(Attempt {
                    credentials: (account, password),
                    registration,
                });
                // GST-052B: sending a login hides the classic account bar at once.
                if cs_profile::engine::front::login_classic(&self.content.profile) {
                    self.show_account(false);
                }
                self.connect_login();
            }
            LoginOptions => {
                if self
                    .content
                    .profile
                    .bool("front.login.options_confirm")
                    .unwrap_or(false)
                {
                    self.post_box("login.options", &[]);
                } else {
                    self.open_options("options");
                }
            }
            LoginHomepage if self.options.website.is_some() => {
                self.commands.push(FrontCommand::OpenHomepage);
                if self
                    .content
                    .profile
                    .bool("front.login.homepage_exits")
                    .unwrap_or(true)
                {
                    self.quit();
                }
            }
            LoginTab => self.login_tab(),
            _ => return false,
        }
        true
    }

    pub(in crate::front) fn login_key(&self, key: &NamedKey) -> Option<ScreenAction> {
        if self.login.panel && *key == NamedKey::Tab {
            Some(ScreenAction::LoginTab)
        } else {
            self.world_list_key(key)
        }
    }

    pub(in crate::front) fn login_tab_binding(&mut self) -> Option<LoginTab> {
        if !self.login.panel || self.login.attempt.is_some() || !self.boxes.is_empty() {
            return None;
        }
        let window = self.ui.windows.named_window("login")?;
        Some(LoginTab {
            window,
            account: self.control(window, "account"),
            password: self.control(window, "password"),
        })
    }

    pub(in crate::front) fn login_input(&mut self, frame: &UiFrame) {
        let Some(window) = self.ui.windows.named_window("login") else {
            return;
        };
        if !self.login.panel {
            if self.boxes.is_empty() {
                self.world_list_input(window, frame);
            }
            return;
        }
        for (role, action) in [
            ("quit", ScreenAction::LoginQuit),
            ("options", ScreenAction::LoginOptions),
            ("homepage", ScreenAction::LoginHomepage),
        ] {
            if let Some(id) = self.control(window, role)
                && clicked(frame, id)
            {
                self.queue_action(action);
                return;
            }
        }
        let account = self.control(window, "account");
        let password = self.control(window, "password");
        let enter = frame.events.iter().any(|event| {
            matches!(event, cs_ui::UiEvent::Submit { node }
            if Some(*node) == account || Some(*node) == password)
        });
        let submit = self
            .control(window, "submit")
            .is_some_and(|id| clicked(frame, id));
        let register = self
            .control(window, "register")
            .is_some_and(|id| clicked(frame, id));
        if enter || submit || register {
            let read = |node| -> Option<Credential> {
                Some(Credential(
                    self.ui
                        .windows
                        .window(window)?
                        .tree
                        .node(node?)?
                        .text
                        .clone()
                        .unwrap_or_default(),
                ))
            };
            if let (Some(account), Some(password)) = (read(account), read(password)) {
                self.queue_action(if register {
                    ScreenAction::LoginRegister { account, password }
                } else {
                    ScreenAction::LoginSubmit { account, password }
                });
            }
        }
    }

    fn login_tab(&mut self) {
        if let Some(tab) = self.login_tab_binding() {
            tab.advance(&mut self.ui.windows);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct LoginTab {
    window: WindowId,
    account: Option<NodeId>,
    password: Option<NodeId>,
}

impl LoginTab {
    fn advance(self, windows: &mut WindowManager) {
        if let Some(window) = windows.window_mut(self.window) {
            let next = if window.tree.focused_entry() == self.account {
                self.password
            } else {
                self.account
            };
            window.tree.focus_entry(next);
        }
    }

    pub(crate) fn key(self, event: &KeyboardEvent, windows: &mut WindowManager) -> bool {
        if windows.focused_target() == Some(self.window) && is_tab(event) {
            self.advance(windows);
            true
        } else {
            false
        }
    }
}

fn is_tab(event: &KeyboardEvent) -> bool {
    matches!(event, KeyboardEvent::Key(key) if !key.repeat && !key.synthetic
        && key.state == ButtonState::Pressed && key.logical == LogicalKey::Named(NamedKey::Tab))
}

impl FrontRuntime {
    pub(in crate::front) fn route_front_ui(&mut self, frame: &UiFrame) {
        match self.screen {
            Screen::Login => self.login_input(frame),
            Screen::NationSelect => self.nation_input(frame),
            Screen::CharacterSelect => self.select_input(frame),
            _ => {}
        }
    }

    /// Apply per-realm front-end preferences before the login screen is entered.
    pub fn apply_front_settings(&mut self, store: &crate::settings::store::SettingsStore) {
        if let Some(group) = store
            .applied("state.last_world_group")
            .and_then(toml::Value::as_integer)
        {
            self.last_world_group = u8::try_from(group).unwrap_or_default();
        }
        self.set_front_cursor_mode(
            store.applied("interface.cursor").and_then(toml::Value::as_str) == Some("image"),
        );
        let background = self.audio.mixer.settings().background;
        crate::settings::window::apply_audio(&mut self.audio.mixer, |key| store.applied(key), background);
    }

    pub fn website(&self) -> Option<&str> {
        self.options.website.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use cs_profile::{
        Profile,
        engine::{engine_tables, front::FRONT_FILE, profile_schema},
    };
    use cs_testdata::front::login;
    use cs_world::effects::random::{Pcg32, streams};

    use std::time::Duration;

    use cs_audio::mixer::VoiceId;
    use cs_engine::{clock::FrameClock, frame::FrameLoop};

    use crate::front::{FrontOptions, FrontRuntime, Screen, roles::FrontContent, stub::StubConfig};

    const INTRO: &str = "profile/front/scenes/intro.toml";
    const SOUND_ROW: u32 = 7;

    /// The login fixture with `front` prepended to its front-end values, the scene `intro` holding `scene` if any,
    /// and a sound table whose row 7 is the fixture's tone.
    fn scene_front(front: &str, scene: Option<&str>) -> FrontRuntime {
        use cs_formats::table::{NoResolver, RowInput, TableBuilder};
        let tables = engine_tables().unwrap();
        let mut sounds = TableBuilder::new(tables.get("sound").unwrap());
        sounds.push_row(
            RowInput::new(())
                .with("id", SOUND_ROW)
                .with("asset", "audio/logo.flac")
                .with("kind", "positional")
                .with("max_instances", 0u8),
        );
        let mut source = login::source(false, false)
            .unwrap()
            .with(FRONT_FILE, format!("{front}\n{}", login::FRONT))
            .with(
                "tables/sound.cstbl",
                sounds.finish(&NoResolver).unwrap().bytes().to_vec(),
            );
        if let Some(scene) = scene {
            source.insert(INTRO, scene);
        }
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        let mut options = FrontOptions::default();
        options.startup.developer = true;
        FrontRuntime::new(
            options,
            Profile::defaults(&schema, &tables),
            FrontContent::load(profile, &source),
            Box::new(StubConfig::default().into_port(3, "|").unwrap()),
        )
        .unwrap()
    }

    fn frames() -> FrameLoop {
        FrameLoop::new(
            FrameClock::new(Duration::from_millis(100), Some("0.033333333".parse().unwrap())),
            true,
        )
    }

    fn until_login(front: &mut FrontRuntime, frames: &mut FrameLoop) {
        while front.screen() != Screen::Login {
            frames.run(front);
            assert!(front.front_time().now < 5.0, "the login screen never showed");
        }
    }

    fn music_playing(front: &FrontRuntime) -> bool {
        front.front_audio.music_playing(&front.audio.mixer)
    }

    fn login_voice(front: &FrontRuntime) -> Option<VoiceId> {
        front.login.sound.as_ref().and_then(|sound| sound.voice)
    }

    /// GST-040A: the login scene's sound starts on the login screen's first frame in place of `front.music`, and is
    /// stopped and started again from its beginning every `restart_every` seconds; `front.music` neither plays nor
    /// restarts meanwhile. Leaving the screen stops it, and the next screen's music follows its own rule.
    #[test]
    fn gst_040a_login_sound_restarts_at_its_period_with_the_front_music_silent() {
        let mut front = scene_front(
            "login.scene = 'intro'",
            Some(&format!("sound = {{ sound = {SOUND_ROW}, restart_every = 2.0 }}")),
        );
        let mut frames = frames();
        until_login(&mut front, &mut frames);
        assert!(front.login_camera().is_some());
        let entered = front.front_time().now;
        let first = login_voice(&front).expect("the sound starts on the first frame");
        assert!(front.audio.mixer.is_playing(first));
        assert!(!music_playing(&front));
        let mut starts = vec![(entered, first)];
        while front.front_time().now < entered + 6.5 {
            frames.run(&mut front);
            assert!(!music_playing(&front), "front.music neither plays nor restarts");
            let voice = login_voice(&front).unwrap();
            if voice != starts.last().unwrap().1 {
                assert!(front.audio.mixer.is_playing(voice), "started again");
                assert!(
                    !front.audio.mixer.is_playing(starts.last().unwrap().1),
                    "stopped first"
                );
                starts.push((front.front_time().now, voice));
            }
        }
        let times: Vec<f64> = starts.iter().map(|(at, _)| at - entered).collect();
        assert_eq!(times.len(), 4, "{times:?}");
        for (n, at) in times.iter().enumerate() {
            let due = 2.0 * n as f64;
            assert!((due..due + 0.034).contains(at), "{times:?}");
        }

        front.request_screen(Screen::CharacterSelect);
        frames.run(&mut front);
        assert_eq!(front.screen(), Screen::CharacterSelect);
        assert!(
            !front.audio.mixer.is_playing(starts.last().unwrap().1),
            "leaving stops it"
        );
        assert!(front.login_camera().is_none());
        assert!(
            music_playing(&front),
            "character select starts the front-end music (GST-082)"
        );
    }

    /// GST-040A: without `front.login.scene` the login screen is as before: no scene, and `front.music` plays
    /// (GST-040). A login scene without a sound leaves the music as it is too.
    #[test]
    fn gst_040a_without_a_login_scene_the_screen_and_music_are_as_before() {
        for (front_values, scene) in [
            ("", None),
            ("login.scene = 'intro'", Some("backdrop = 0xFF000000")),
        ] {
            let mut front = scene_front(front_values, scene);
            let mut frames = frames();
            until_login(&mut front, &mut frames);
            assert_eq!(
                front.login_camera().is_some(),
                scene.is_some(),
                "{front_values:?}"
            );
            assert!(login_voice(&front).is_none());
            assert!(music_playing(&front), "{front_values:?}");
            frames.run(&mut front);
            assert!(music_playing(&front));
        }
        // A login scene the profile lacks is logged and the screen is as without it.
        let mut front = scene_front("login.scene = 'absent'", None);
        let mut frames = frames();
        until_login(&mut front, &mut frames);
        assert!(front.login_camera().is_none());
        assert!(music_playing(&front));
    }

    /// The nation whose login layout each of `entries` entries to the login screen shows, on a front end with two
    /// nations, `front.login.random_nation_layout` and presentation seed `seed`.
    fn login_nations(seed: u64, entries: usize) -> Vec<u32> {
        let mut front = login_front(seed);
        (0..entries).map(|_| entered_nation(&mut front)).collect()
    }

    /// A front end with two nations, `front.login.random_nation_layout` and presentation seed `seed`.
    fn login_front(seed: u64) -> FrontRuntime {
        let source = login::source(true, false).unwrap().with(
            FRONT_FILE,
            format!("login.random_nation_layout = true\n{}", login::FRONT),
        );
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        let mut front = FrontRuntime::new(
            FrontOptions::default(),
            Profile::defaults(&schema, &tables),
            FrontContent::load(profile, &source),
            Box::new(StubConfig::default().into_port(3, "|").unwrap()),
        )
        .unwrap();
        front.set_presentation_seed(seed);
        assert_eq!(front.content.profile.front_data().creation.nation_ids(), [1, 2]);
        front
    }

    /// The nation whose login layout `front` shows on entering the login screen.
    fn entered_nation(front: &mut FrontRuntime) -> u32 {
        front.enter_login();
        let window = front.ui.windows.named_window("login").unwrap();
        front.ui.windows.window(window).unwrap().tree.nation().unwrap()
    }

    /// REF-018 (Q-2306): a capture's `login_nation` is the login layout's nation at every entry, whatever the seed,
    /// in place of GST-040's random choice, which then draws nothing from the front-end stream.
    #[cfg(feature = "dev")]
    #[test]
    fn ref_018_q2306_capture_login_nation_replaces_the_random_choice() {
        let mut stream = Pcg32::new(41, streams::FRONT);
        let expected: Vec<u32> = (0..12).map(|_| [1, 2][stream.integer(2) as usize]).collect();
        for pinned in [1, 2] {
            for seed in [41, 42] {
                let mut front = login_front(seed);
                front.capture_login_nation = Some(pinned);
                let shown: Vec<_> = (0..12).map(|_| entered_nation(&mut front)).collect();
                assert_eq!(shown, [pinned; 12], "seed {seed}");
            }
            // The pinned entries drew nothing: unpinned, the layouts follow the stream from its first word.
            let mut front = login_front(41);
            front.capture_login_nation = Some(pinned);
            entered_nation(&mut front);
            front.capture_login_nation = None;
            let shown: Vec<_> = (0..12).map(|_| entered_nation(&mut front)).collect();
            assert_eq!(shown, expected);
        }
    }

    /// ENG-100, GST-040 (Q-1689): the login screen's random nation layout is drawn from the front-end stream
    /// (2⁶³ + 9) seeded with the presentation seed, one word per entry: the same seed shows the same layouts, and
    /// they follow the stream's next words.
    #[test]
    fn eng_100_gst_040_login_nation_layout_draws_from_the_front_stream() {
        let mut stream = Pcg32::new(41, streams::FRONT);
        let expected: Vec<u32> = (0..12).map(|_| [1, 2][stream.integer(2) as usize]).collect();
        assert!(expected.contains(&1) && expected.contains(&2));
        assert_eq!(login_nations(41, 12), expected);
        assert_eq!(
            login_nations(41, 12),
            expected,
            "the same seed gives the same layouts"
        );
        assert_ne!(login_nations(42, 12), expected, "the layouts follow the seed");
    }
}
