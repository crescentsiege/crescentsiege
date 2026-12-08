//! Login panel and login-role exchange (GST-040 to GST-048).

use std::hash::{BuildHasher, RandomState};

use cs_formats::{layout::NodeKind, strings::format::Value};
use cs_ui::{
    NodeId, UiFrame,
    controls::{ControlState, entry::Entry},
    input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey},
    windows::{WindowId, WindowManager},
};

use super::world_list::clicked;
use crate::front::{FrontCommand, FrontRuntime, Screen, ScreenAction, messages::*};

type Credentials = (Credential, Credential);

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
}

struct Attempt {
    credentials: Credentials,
    registration: bool,
}

impl FrontRuntime {
    pub(in crate::front) fn enter_login(&mut self) {
        self.start_front_music();
        let nations = self.content.profile.front_data().creation.nation_ids();
        let mut nation = self.default_nation();
        if self
            .content
            .profile
            .bool("front.login.random_nation_layout")
            .unwrap_or(false)
            && !nations.is_empty()
        {
            let random = RandomState::new();
            let bound = nations.len() as u64;
            let limit = u64::MAX - u64::MAX % bound;
            if let Some(id) = (0u64..)
                .map(|i| random.hash_one(i))
                .find(|n| *n < limit)
                .and_then(|n| nations.get((n % bound) as usize))
            {
                nation = *id;
            }
        }
        self.world_list.reset();
        self.login.timed_out = false;
        if let Some(window) = self.open_window_for_nation("login", nation, true) {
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
            (SessionRole::Login, _) => {
                self.login.attempt = None;
                self.refuse_world("world.login_failed", reason as u64, false);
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
                self.outbox.push((role, ClientMessage::Ticket { ticket }));
            }
        } else if let Some(attempt) = &self.login.attempt {
            let (account, password) = attempt.credentials.clone();
            let registration = attempt.registration;
            if self.login.world_target.is_none() {
                self.set_notices(motd);
            }
            self.show_account(false);
            self.outbox.push((
                role,
                if registration {
                    ClientMessage::CreateAccount { account, password }
                } else {
                    ClientMessage::Login { account, password }
                },
            ));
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
            self.outbox
                .push((SessionRole::Login, ClientMessage::ServerListRequest));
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
                if registration && !self.options.allow_registration {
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
