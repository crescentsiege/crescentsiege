//! Front-end transport boundary for the in-process stub and network adapter (GST-197).

use super::messages::{ClientMessage, ServerMessage, SessionRole};
use crate::{
    items::request::Request as ItemRequest,
    session::messages::{ClientMessage as WorldRequest, ServerMessage as WorldMessage},
};

/// Nonblocking front-end session I/O (GST-195, GST-197, SES-030).
pub trait SessionPort {
    /// Supplies the F1 frame stamp to transports driven by the client clock.
    fn advance(&mut self, _now: f64) {}

    /// Literal offline notices supplied by a capture or developer fixture.
    fn notices(&self) -> &[(String, String)] {
        &[]
    }

    /// Starts connecting to the specified endpoint. Completion is delivered through `poll`.
    fn connect(&mut self, role: SessionRole, host: &str, port: u16) -> Result<(), SessionError>;

    fn send(&mut self, role: SessionRole, message: ClientMessage) -> Result<(), SessionError>;

    /// Sends an in-world request on the connection already opened by the front end.
    fn send_world(&mut self, _message: WorldRequest) -> Result<(), SessionError> {
        Err(SessionError("in-world session is unavailable".into()))
    }

    /// Sends an M10 client-local request through a scripted world session.
    fn send_m10(&mut self, _message: crate::session::m10::ClientMessage) -> Result<(), SessionError> {
        Err(SessionError(
            "M10 requests require a scripted world session".into(),
        ))
    }

    /// Sends an M11 client-local request through a scripted world session.
    fn send_m11(&mut self, _message: crate::session::m11::ClientMessage) -> Result<(), SessionError> {
        Err(SessionError(
            "M11 requests require a scripted world session".into(),
        ))
    }

    /// Sends an M12 client-local request through a scripted world session.
    fn send_m12(&mut self, _message: crate::session::war::ClientMessage) -> Result<(), SessionError> {
        Err(SessionError(
            "M12 requests require a scripted world session".into(),
        ))
    }

    /// Sends an M13 client-local request through a scripted world session.
    fn send_m13(&mut self, _message: crate::session::m13::ClientMessage) -> Result<(), SessionError> {
        Err(SessionError(
            "M13 requests require a scripted world session".into(),
        ))
    }

    /// F8: hands the frame's outbox to the network side as one batch, in order (ENG-094), and returns each message's
    /// destination and result, in the same order. A port that can take the batch at once overrides this; the
    /// default hands each message to its own call.
    fn send_batch(&mut self, batch: Vec<OutboxMessage>) -> Vec<(Destination, Result<(), SessionError>)> {
        batch
            .into_iter()
            .map(|message| (message.destination(), send_one(self, message)))
            .collect()
    }

    fn close(&mut self, role: SessionRole);

    /// Returns the next queued event, if any, without waiting.
    fn poll(&mut self) -> Option<SessionEvent>;

    /// The transport's statistics of the role's connection (ENG-121); `None` for a port without a transport.
    fn stats(&self, _role: SessionRole) -> Option<crate::net::NetStats> {
        None
    }
}

/// Hands one outbox message to the port's call for its kind.
pub fn send_one<P: SessionPort + ?Sized>(port: &mut P, message: OutboxMessage) -> Result<(), SessionError> {
    match message {
        OutboxMessage::Front(role, message) => port.send(role, message),
        OutboxMessage::World(message) => port.send_world(message),
        OutboxMessage::M10(message) => port.send_m10(message),
        OutboxMessage::M11(message) => port.send_m11(message),
        OutboxMessage::M12(message) => port.send_m12(message),
        OutboxMessage::M13(message) => port.send_m13(message),
    }
}

/// One message of the frame's outbox (ENG-094), by the session call that hands it over.
#[derive(Debug, Clone, PartialEq)]
pub enum OutboxMessage {
    /// A front-end message on the role's connection.
    Front(SessionRole, ClientMessage),
    /// The in-world requests, on the world connection.
    World(WorldRequest),
    M10(crate::session::m10::ClientMessage),
    M11(crate::session::m11::ClientMessage),
    M12(crate::session::war::ClientMessage),
    M13(crate::session::m13::ClientMessage),
}

/// Where an outbox message goes: what F8 does when the port refuses it depends on it (ENG-094).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    /// A front-end message: a refusal means the connection is lost.
    Front(SessionRole),
    /// An in-world request on the world connection.
    World,
}

impl Destination {
    pub fn role(self) -> SessionRole {
        match self {
            Self::Front(role) => role,
            Self::World => SessionRole::World,
        }
    }
}

impl OutboxMessage {
    pub fn destination(&self) -> Destination {
        match self {
            Self::Front(role, _) => Destination::Front(*role),
            _ => Destination::World,
        }
    }

    pub fn role(&self) -> SessionRole {
        self.destination().role()
    }

    /// The message's type, as its group and variant (`world.ChatSend`), for ENG-094's refusal log.
    pub fn kind(&self) -> String {
        let (group, name) = match self {
            Self::Front(_, message) => ("front", variant(message)),
            Self::World(message) => ("world", variant(message)),
            Self::M10(message) => ("m10", variant(message)),
            Self::M11(message) => ("m11", variant(message)),
            Self::M12(message) => ("m12", variant(message)),
            Self::M13(message) => ("m13", variant(message)),
        };
        format!("{group}.{name}")
    }
}

/// The variant name a derived `Debug` writes first, without formatting the fields.
fn variant(message: &impl std::fmt::Debug) -> String {
    struct Name(String);
    impl std::fmt::Write for Name {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            for c in text.chars() {
                if !(c.is_alphanumeric() || c == '_') {
                    // Stop at the end of the name: the fields are not needed.
                    return Err(std::fmt::Error);
                }
                self.0.push(c);
            }
            Ok(())
        }
    }
    let mut name = Name(String::new());
    let _ = std::fmt::Write::write_fmt(&mut name, format_args!("{message:?}"));
    name.0
}

/// Immediate failure to start a session operation (GST-043, GST-061, GST-197).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SessionError(pub String);

impl SessionError {
    /// Preserve the platform socket error for GST-043 and GST-061.
    pub fn socket(code: i32) -> Self {
        Self(format!("socket:{code}"))
    }

    pub fn tls() -> Self {
        Self("TLS".into())
    }

    pub(super) fn connection_code(&self) -> u64 {
        if self.0 == "TLS" {
            1
        } else {
            self.0
                .strip_prefix("socket:")
                .and_then(|code| code.parse().ok())
                .unwrap_or_default()
        }
    }
}

/// An asynchronous event from a front-end session (GST-195, GST-197).
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    Connected(SessionRole),
    ConnectionFailed {
        role: SessionRole,
        error: SessionError,
    },
    Message {
        role: SessionRole,
        message: ServerMessage,
    },
    WorldMessage(WorldMessage),
    Closed(SessionRole),
}

impl SessionEvent {
    pub fn role(&self) -> SessionRole {
        match *self {
            Self::Connected(role)
            | Self::Closed(role)
            | Self::ConnectionFailed { role, .. }
            | Self::Message { role, .. } => role,
            Self::WorldMessage(_) => SessionRole::World,
        }
    }
}

use std::time::Instant;

use cs_formats::strings::format::Value;

use super::{FrontRuntime, Screen, messages::*, screens::world::WorldPlayer};

impl FrontRuntime {
    /// Whether world requests go now: the world screen shows, connected, with no screen change pending.
    pub(crate) fn world_requests_open(&self) -> bool {
        self.world_connected && self.screen == Screen::World && self.pending_screen.is_none()
    }

    pub(crate) fn send_m13(
        &mut self,
        message: crate::session::m13::ClientMessage,
    ) -> Result<(), SessionError> {
        if self.world_requests_open() {
            let reply = ItemRequest::Feature(&message).reply_key();
            self.queue_message(OutboxMessage::M13(message))?;
            self.track_item_reply(reply);
            Ok(())
        } else {
            Err(SessionError("the world screen is not active".into()))
        }
    }

    /// Queues a world request after the loading screen has handed control to the player; F8 sends it (ENG-094).
    /// A full outbox refuses it.
    pub fn send_world(&mut self, message: WorldRequest) -> Result<(), SessionError> {
        if self.world_connected && self.screen == Screen::World && self.pending_screen.is_none() {
            if self.in_social_room()
                && matches!(
                    message,
                    WorldRequest::AttackStart { .. } | WorldRequest::SkillCast { .. }
                )
            {
                return Err(SessionError("unavailable while in a chat room".into()));
            }
            let target = match &message {
                WorldRequest::Target { target } => Some(*target),
                _ => None,
            };
            if self
                .hud
                .as_ref()
                .is_some_and(|hud| !hud.permits_world_request(&message))
            {
                return Ok(());
            }
            let respawn = matches!(message, WorldRequest::RespawnRequest);
            let loot = match message {
                WorldRequest::LootOpen { bundle } => Some(bundle),
                _ => None,
            };
            let reset = match message {
                WorldRequest::SkillReset { npc, query, .. } => Some((npc, query)),
                _ => None,
            };
            if reset.is_some() && self.skill_reset_waiting() {
                return Ok(());
            }
            let stat = match message {
                WorldRequest::StatReset { npc, query, .. } => Some((npc, query)),
                _ => None,
            };
            if let Some((_, query)) = stat
                && !self.permit_nqp_stat_reset(query)
            {
                return Ok(());
            }
            let keyword = match &message {
                WorldRequest::ChatSend { text, .. } => Some(text.clone()),
                _ => None,
            };
            let reply = ItemRequest::World(&message).reply_key();
            if crate::world::client_trace::on()
                && matches!(
                    message,
                    WorldRequest::Target { .. }
                        | WorldRequest::AttackStart { .. }
                        | WorldRequest::AttackStop
                        | WorldRequest::SkillCast { .. }
                        | WorldRequest::SkillCancel
                        | WorldRequest::ProjectileHit { .. }
                        | WorldRequest::MoveInput { .. }
                )
            {
                crate::world::client_trace::line("send", format_args!("{message:?}"));
            }
            self.queue_message(OutboxMessage::World(message))?;
            self.track_item_reply(reply);
            if let Some(text) = keyword {
                self.nqp_chat_keyword(&text);
            }
            if let Some((npc, query)) = stat {
                self.nqp_stat_sent(npc, query);
            }
            if let Some((npc, query)) = reset {
                self.skill_reset_sent(npc, query);
            }
            if let Some(bundle) = loot
                && let Some(hud) = &mut self.hud
            {
                hud.items.npc_windows.loot.select(
                    &mut hud.items.core,
                    &mut self.ui.windows,
                    &hud.item_windows,
                    bundle,
                );
            }
            if respawn && let Some(hud) = &mut self.hud {
                hud.respawn_requested();
            }
            if let Some(target) = target
                && let Some(entities) = &mut self.world_entities
            {
                if entities.selected != target {
                    crate::world::client_trace::client_trace!(
                        "select",
                        "{:?} -> {target:?} by the Target request sent",
                        entities.selected
                    );
                }
                entities.selected = target;
            }
            Ok(())
        } else {
            Err(SessionError("the world screen is not active".into()))
        }
    }

    fn track_item_reply(&mut self, reply: Option<(u16, &'static str)>) {
        if let Some((seq, name)) = reply
            && let Some(hud) = &mut self.hud
        {
            hud.items.core.track_reply(seq, name);
        }
    }

    /// Returns the next world message received by the frame loop, including during loading.
    pub fn poll_world(&mut self) -> Option<WorldMessage> {
        self.world_inbox.pop_front()
    }

    pub(super) fn close_session(&mut self, role: SessionRole) {
        self.port.close(role);
        self.outbox.drop_role(role);
        match role {
            SessionRole::Login => self.login_connected = false,
            SessionRole::World => {
                self.world_connected = false;
                self.leaving_world.clear_battle();
                self.world_inbox.clear();
                if self.world_entities.take().is_some() {
                    // ENG-063, ENG-076: a lost connection drops the world set's hold on the world windows' sounds.
                    self.hold_layout_sounds();
                }
                self.select_session_closed();
                self.handover = None;
                self.set_logout_countdown(0);
            }
        }
    }

    /// Adds `message` to the frame's outbox after those produced before it (ENG-094), or refuses it when the outbox
    /// holds `engine.send_batch_max` messages. Outside a frame (a driver acting between frames) there is no F8 to
    /// wait for: the outbox is handed over at once and the port's answer to this message returned.
    pub(crate) fn queue_message(&mut self, message: OutboxMessage) -> Result<(), SessionError> {
        self.nqp_npc_names_request(&message);
        self.outbox.push(message, self.time.now)?;
        if self.frame_open {
            return Ok(());
        }
        self.flush_outbox().unwrap_or(Ok(()))
    }

    /// A front-end message for `role`'s connection, through the frame's outbox. A screen whose message is refused
    /// leaves that step to its own timeouts.
    pub(super) fn queue_front(
        &mut self,
        role: SessionRole,
        message: ClientMessage,
    ) -> Result<(), SessionError> {
        self.queue_message(OutboxMessage::Front(role, message))
    }

    /// F8: hands the whole outbox to the port as one batch, in order (ENG-094); returns the port's answer to the
    /// last message, if there was one. A front-end message the port refuses means its connection is lost; an
    /// in-world request it refuses is dropped (the transport's own queue reports a stall, ENG-095).
    pub(super) fn flush_outbox(&mut self) -> Option<Result<(), SessionError>> {
        let batch = self.outbox.take();
        if batch.is_empty() {
            return None;
        }
        let mut last = None;
        for (destination, result) in self.port.send_batch(batch) {
            match (&result, destination) {
                (Ok(()), _) => self.count_sent(),
                (Err(_), Destination::Front(role)) => {
                    tracing::warn!(?role, "front-end send failed");
                    self.connection_closed(role);
                }
                (Err(error), Destination::World) => {
                    tracing::debug!(%error, "world request not sent");
                }
            }
            last = Some(result);
        }
        last
    }

    /// Returns true if the port had no more events ready to process.
    pub(super) fn receive(&mut self, placement_world: Option<super::PlacementWorld<'_>>) -> bool {
        // NQP-020A (Q-2420): windows opened since the last look, not by a message.
        self.nqp_npc_names(false);
        let start = Instant::now();
        let limits = self.options.limits;
        let budget = limits.dispatch_time(self.loading_context());
        for _ in 0..limits.dispatch_max {
            let Some(event) = self.port.poll() else {
                return true;
            };
            match event {
                SessionEvent::Connected(role) => self.connected(role),
                SessionEvent::ConnectionFailed { role, error } => {
                    self.connection_failed(role, error.connection_code());
                }
                SessionEvent::Message { role, message } => {
                    self.count_received();
                    self.message(role, message);
                }
                SessionEvent::WorldMessage(message) => {
                    self.count_received();
                    self.world_message(message);
                }
                SessionEvent::Closed(role) => self.connection_closed(role),
            }
            if let Some((zone, world)) = placement_world {
                self.ground_world_placement(zone, world, true);
            }
            // A fixed-step run (tests and captures) is deterministic: it drains every
            // due message instead of stopping on wall time, which varies with load.
            if self.exit_code.is_some() || (!self.time.fixed && start.elapsed() >= budget) {
                return false;
            }
        }
        false
    }

    /// Test builds only: applies a world message outside F4, as one created later in the frame would be (T-ENG-01).
    #[cfg(all(test, feature = "dev"))]
    #[cfg(feature = "gpu")]
    pub(crate) fn receive_world_message(&mut self, message: WorldMessage) {
        self.world_message(message);
    }

    fn world_message(&mut self, message: WorldMessage) {
        let front_message = match &message {
            WorldMessage::EnterWorld {
                zone,
                position,
                heading,
                character,
                tick,
                tick_rate,
                time_of_day,
                ..
            } => Some(ServerMessage::EnterWorld {
                zone: *zone,
                position: *position,
                heading: *heading,
                character: Box::new(character.as_ref().clone().into()),
                tick: *tick,
                tick_rate: *tick_rate,
                time_of_day: *time_of_day,
            }),
            WorldMessage::ZoneEntered { zone } => Some(ServerMessage::ZoneEntered { zone: *zone }),
            WorldMessage::ZoneChange {
                zone,
                position,
                heading,
            } => Some(ServerMessage::ZoneChange {
                zone: *zone,
                position: *position,
                heading: *heading,
            }),
            WorldMessage::Teleport { position, heading } => Some(ServerMessage::Teleport {
                position: *position,
                heading: *heading,
            }),
            WorldMessage::SystemMessage { text, args, style } => Some(ServerMessage::SystemMessage {
                text: text.clone(),
                args: args.clone(),
                style: *style,
            }),
            _ => None,
        };
        if let Some(message) = front_message {
            self.message(SessionRole::World, message);
        } else {
            self.loading_packet(None);
        }
        let previous_progress = if matches!(
            message,
            WorldMessage::SelfStats { .. } | WorldMessage::LevelChange { .. }
        ) {
            self.player
                .as_ref()
                .map(|player| (player.character.summary.level, player.character.experience))
        } else {
            None
        };
        let previous_level = match &message {
            WorldMessage::LevelChange { id, .. } => self
                .world_entities()
                .and_then(|store| store.get(*id))
                .map(|entity| entity.level),
            _ => None,
        };
        if self.world_connected && self.player.is_some() && self.observe_world_controls(&message) {
            self.nqp_npc_names_observing(true);
            self.observe_hud(&message, previous_level);
            self.observe_skills(&message);
            self.observe_nqp(&message);
            self.observe_social(&message);
            self.observe_clan(&message);
            self.observe_war(&message);
            // NQP-020A (Q-2420): windows this message opened.
            self.nqp_npc_names_observing(false);
            self.nqp_npc_names(true);
            if let Some(previous) = previous_progress
                && self.player.as_ref().is_some_and(|player| {
                    (player.character.summary.level, player.character.experience) != previous
                })
            {
                self.check_tips(None);
                self.nqp_milestone();
            }
            self.world_inbox.push_back(message);
        }
    }

    fn connected(&mut self, role: SessionRole) {
        self.connected_to(role);
        match role {
            SessionRole::Login => self.login_connected = true,
            SessionRole::World => self.world_connected = true,
        }
        let _ = self.queue_front(
            role,
            ClientMessage::Hello {
                protocol: [1, 0],
                client_build: self.options.build.clone(),
                platform: if cfg!(target_os = "windows") {
                    ClientPlatform::Windows
                } else if cfg!(target_os = "linux") {
                    ClientPlatform::Linux
                } else if cfg!(target_os = "macos") {
                    ClientPlatform::Macos
                } else {
                    ClientPlatform::Other
                },
                realm: self.options.realm.clone(),
                role,
            },
        );
    }

    fn connection_closed(&mut self, role: SessionRole) {
        let was_open = match role {
            SessionRole::Login => self.login_connected,
            SessionRole::World => self.world_connected,
        };
        self.close_session(role);
        if role == SessionRole::World && self.leaving_world.logout_expected {
            self.quit();
        } else if !self.lost_during_login(role) && was_open {
            self.pending_screen = None;
            self.ui_enabled = true;
            self.clear_boxes();
            self.post_box("connection.lost", &[]);
        }
    }

    fn message(&mut self, role: SessionRole, message: ServerMessage) {
        if role == SessionRole::World {
            self.loading_message(&message);
        }
        use ServerMessage::*;
        match message {
            HelloOk {
                content_release,
                release_hash,
                motd,
                registration,
                ..
            } => {
                if role == SessionRole::Login {
                    self.hello_registration = Some(registration);
                }
                self.login_hello(
                    role,
                    content_release,
                    release_hash,
                    motd.as_ref().map(|id| id.as_str()),
                );
            }
            HelloReject { reason, .. } => self.hello_refused(role, reason),
            LoginOk { account_id, gm_level } => {
                if let Err(error) = self.settings.store.login_ok(account_id) {
                    tracing::warn!(%error, "account settings could not be opened");
                }
                self.input.world.gm_level = gm_level;
                self.login_ok();
            }
            LoginFail {
                reason,
                until,
                retry_after,
            } => self.login_failed(reason, until, retry_after),
            CreateAccountResult { result } => self.registration_result(result),
            ServerList { worlds, rulers } => self.install_world_list(worlds, rulers.unwrap_or_default()),
            WorldTicket {
                ticket, host, port, ..
            } => self.use_world_ticket(ticket, &host, port),
            WarState { last_winner, open } => {
                self.last_winner = last_winner;
                self.war_open = open;
            }
            CharacterList { slots, last_winner } => {
                // SES-011: the list's last winner is the known last winner GST-150's loading window choice uses.
                self.last_winner = last_winner;
                self.settings_world = self.login.world_target.or(self.settings_world);
                self.set_logout_countdown(0);
                self.finish_world_login(true, false);
                self.clear_boxes();
                for (target, slot) in self
                    .slots
                    .iter_mut()
                    .zip(slots.into_iter().chain(std::iter::repeat(None)))
                {
                    *target = slot;
                }
                self.select.has_list = true;
                self.after_character_list();
                self.refresh_select_labels();
            }
            CreateCharacterResult { result, summary } if role == SessionRole::World => {
                self.create_result(result, summary);
            }
            CreateCharacterResult { .. } => {}
            DeleteCharacterResult { result } if role == SessionRole::World => self.finish_delete(result),
            DeleteCharacterResult { .. } => {}
            RenameRequired { id } if role == SessionRole::World => self.require_rename(id),
            RenameCharacterResult { id, result } if role == SessionRole::World => {
                self.finish_rename(id, result)
            }
            RenameRequired { .. } | RenameCharacterResult { .. } => {}
            EnterWorld {
                zone,
                position,
                heading,
                character,
                tick,
                tick_rate,
                time_of_day,
            } if role == SessionRole::World && self.start_handover(character.summary.id) => {
                if let Some(world) = self.settings_world
                    && let Err(error) = self.settings.store.select_character(world, character.summary.id)
                {
                    tracing::warn!(%error, "character settings could not be opened");
                }
                self.player = Some(WorldPlayer {
                    zone,
                    position,
                    heading,
                    character,
                    tick,
                    tick_rate,
                    time_of_day,
                });
                self.start_world_controls();
            }
            ZoneChange {
                zone,
                position,
                heading,
            } if role == SessionRole::World => {
                self.change_world_zone(zone, position, heading);
            }
            Teleport { position, heading } if role == SessionRole::World => {
                self.teleport_player(position, heading);
            }
            Disconnect { reason, detail } => {
                if role == SessionRole::World && self.leaving_world.logout_expected {
                    self.quit();
                    return;
                }
                let message_role = if role == SessionRole::World {
                    self.select_disconnect_role(reason)
                } else {
                    reason.message_role()
                };
                self.close_session(role);
                if self.disconnect_during_login(role, reason) {
                    return;
                }
                self.pending_screen = None;
                self.ui_enabled = true;
                self.clear_boxes();
                let detail = detail.map_or_else(String::new, |id| {
                    self.content
                        .strings
                        .resolve(&self.options.language, id.as_str())
                        .text
                        .into_owned()
                });
                self.post_box(message_role, &[("detail", Value::Text(&detail))]);
            }
            LogoutCountdown { seconds } if role == SessionRole::World => {
                self.receive_logout_countdown(seconds)
            }
            SystemMessage { text, args, style } => self.system_message(text, &args, style),
            EnterWorld { .. }
            | ZoneChange { .. }
            | ZoneEntered { .. }
            | Teleport { .. }
            | LogoutCountdown { .. } => {}
        }
    }
}
