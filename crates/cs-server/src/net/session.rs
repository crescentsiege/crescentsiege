use std::net::IpAddr;
use std::sync::{
    Arc, Mutex, OnceLock, PoisonError,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use cs_net::limits::{Violation, chain};
use cs_net::{
    ConnectionHandle, Event, Inbound, Incoming, LimitsPhase, PreDecodeDecision, PreDecodeHook, SendOutcome,
    TrySendError,
};
use cs_proto::{
    ClientMessage, CreateAccountResult, DisconnectReason, EntityId, Hello, HelloReject, HelloRejectReason,
    Login, LoginFail, LoginFailReason, LoginOk, MessageClass, Role, ServerList, ServerMessage, SessionState,
    StateCheck, TargetHp, WorldPopulation, WorldSummary, WorldTicket, check_client_state,
    state_after_server_message,
};
use cs_storage::{Account, WorldId};
use tokio::sync::{Notify, broadcast, watch};
use tokio::time::{Instant, sleep_until, timeout};
use tracing::{debug, info, warn};
use zeroize::Zeroizing;

use super::{HostedWorld, Route, Service};
use crate::config::WorldStatus;
use crate::extensions::{ExtensionPeer, PeerSlot};
use crate::login::{BanEvent, IssueError, SessionLease, login_failure, now};
use crate::world::{WorldContext, WorldSession};

struct DecodeState {
    state: SessionState,
    left_world: bool,
    interaction_token: u32,
}

impl DecodeState {
    /// MSG-003 and SES-030. `check_client_state` drops and counts a request valid only in
    /// `in_world` that arrives in `entering` (before `ZoneEntered`, Q-1559, engine #36), in
    /// `zone_loading`, or in `character_select` after the world was left. Messages of other
    /// phases stay protocol errors.
    fn check(&self, id: u16, drops: &AtomicU64) -> StateCheck {
        let decision = check_client_state(id, self.state, self.left_world);
        if decision == StateCheck::DropAndCount {
            drops.fetch_add(1, Ordering::Relaxed);
            debug!(message_id = id, phase = ?self.state, "ignored stale in-world request");
        }
        decision
    }
}

type SessionHandle = ConnectionHandle<ServerMessage>;

fn state_check(state: Arc<Mutex<DecodeState>>, drops: Arc<AtomicU64>) -> PreDecodeHook {
    Box::new(move |id, _| {
        let state = state.lock().unwrap_or_else(PoisonError::into_inner);
        match state.check(id, &drops) {
            StateCheck::Accept => PreDecodeDecision::Accept,
            StateCheck::DropAndCount => PreDecodeDecision::Drop,
            StateCheck::ProtocolError => PreDecodeDecision::ProtocolError,
        }
    })
}

#[derive(Clone)]
pub(crate) struct SessionOutput {
    handle: SessionHandle,
    state: Arc<Mutex<DecodeState>>,
    drops: Arc<AtomicU64>,
    whisper_block: Arc<AtomicBool>,
    last_target_hp: Arc<Mutex<Option<(EntityId, u32)>>>,
    seal_visibility: Arc<Mutex<crate::zone::item_extras::records::Visibility>>,
    /// A simulated full outbound queue (TST-007): unreliable messages are dropped.
    #[cfg(feature = "test-hooks")]
    full_for_test: Arc<AtomicBool>,
}

tokio::task_local! {
    static LANDING_REPLIES: std::cell::RefCell<Vec<(SessionOutput, Role, ServerMessage)>>;
}

pub(crate) struct LandingReplies(Vec<(SessionOutput, Role, ServerMessage)>);

impl LandingReplies {
    pub(crate) fn collect<T>(land: impl FnOnce() -> T) -> (T, Self) {
        let replies = std::cell::RefCell::new(Vec::new());
        // The zone actor runs the whole landing before publishing its result.
        // The scope is local to the actor, so unrelated session traffic still sends normally.
        let result = LANDING_REPLIES.sync_scope(replies, || {
            let result = land();
            let replies = LANDING_REPLIES.with(|replies| replies.take());
            (result, replies)
        });
        (result.0, Self(result.1))
    }

    pub(crate) fn send(self) {
        for (output, role, message) in self.0 {
            output.send(role, message);
        }
    }
}

impl SessionOutput {
    pub(crate) fn next_interaction_token(&self) -> Option<u32> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.interaction_token = state.interaction_token.checked_add(1)?;
        Some(state.interaction_token)
    }

    pub(crate) fn count_interaction_drop(&self) {
        self.drops.fetch_add(1, Ordering::Relaxed);
    }

    /// Simulates a full outbound queue (`full`) or a drained one: while full, every unreliable
    /// message is dropped as NET-032 drops it above half the queue's capacity; reliable ones are
    /// queued as before.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn set_full_for_test(&self, full: bool) {
        self.full_for_test.store(full, Ordering::Relaxed);
    }

    /// A multi-page reply waits for queue space. The transport closes stalled connections.
    pub(crate) async fn send_gm_page(&self, result: cs_proto::GmResult) -> bool {
        let mut message = ServerMessage::GmResult(result);
        loop {
            match self.handle.try_send(message) {
                Ok(_) => return true,
                Err(TrySendError::Closed(_)) => return false,
                Err(TrySendError::Full(pending)) => {
                    message = *pending;
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            }
        }
    }

    pub(crate) fn reply_target_hp(&self, id: EntityId, hp: u32, hp_max: u32, zero_change: bool) {
        let mut last = self.last_target_hp.lock().unwrap_or_else(PoisonError::into_inner);
        let before = last
            .filter(|(previous, _)| !zero_change && *previous == id)
            .map_or(hp, |(_, before)| before);
        if self.send_target_hp(id, hp, hp_max, before) {
            *last = Some((id, hp));
        }
    }

    pub(crate) fn send_target_hp(&self, id: EntityId, hp: u32, hp_max: u32, before: u32) -> bool {
        // Q: TargetHp.change is i32, while the HP values themselves are u32.
        let Ok(change) = i32::try_from(i64::from(hp) - i64::from(before)) else {
            tracing::debug!(%id, "target HP delta exceeds the wire range");
            return false;
        };
        self.send(
            Role::World,
            ServerMessage::TargetHp(TargetHp {
                id,
                hp,
                hp_max,
                change,
            }),
        )
    }

    pub(crate) fn set_whisper_block(&self, blocked: bool) {
        self.whisper_block.store(blocked, Ordering::Relaxed);
    }

    pub(crate) fn blocks_whispers(&self) -> bool {
        self.whisper_block.load(Ordering::Relaxed)
    }

    pub(crate) fn close_after_flush(&self, reason: DisconnectReason) -> bool {
        self.handle.close_after_flush(reason)
    }

    pub(crate) fn init_seal_records(&self, catalog: crate::zone::item_extras::records::Records) {
        self.seal_visibility
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .reset(catalog);
    }

    pub(crate) fn visible_seal_item(&self, serial: u64) -> Option<cs_proto::ItemInst> {
        self.seal_visibility
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .items(serial)
    }

    pub(crate) fn close_storage_seals(&self) {
        let replies = self
            .seal_visibility
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .close_storage();
        for reply in replies {
            self.send(Role::World, reply);
        }
    }

    pub(crate) fn leave_stall_seals(&self) {
        let replies = self
            .seal_visibility
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .leave_stall();
        for reply in replies {
            self.send(Role::World, reply);
        }
    }

    pub(crate) fn send(&self, role: Role, message: ServerMessage) -> bool {
        self.send_outcome(role, message).is_some()
    }

    /// Sends as [`Self::send`] does and says what became of `message`: `None` when it could not be
    /// queued, `Some(Dropped)` when the transport dropped it as unreliable under load (NET-032,
    /// MSG-066). A reply held for a landing counts as queued.
    pub(crate) fn send_outcome(&self, role: Role, message: ServerMessage) -> Option<SendOutcome> {
        let mut message = Some(message);
        if LANDING_REPLIES
            .try_with(|replies| {
                if let Some(message) = message.take() {
                    replies.borrow_mut().push((self.clone(), role, message));
                }
            })
            .is_ok()
        {
            return Some(SendOutcome::Queued);
        }
        let message = message?;
        #[cfg(feature = "test-hooks")]
        if !message.reliable() && self.full_for_test.load(Ordering::Relaxed) {
            return Some(SendOutcome::Dropped);
        }
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(next) = state_after_server_message(message.id(), role) {
            if next == SessionState::InWorld {
                state.left_world = false;
            } else if next == SessionState::CharacterSelect && state.state == SessionState::InWorld {
                state.left_world = true;
            }
            state.state = next;
        }
        let (records, after) = self
            .seal_visibility
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .observe(&message);
        let mut records = records.into_iter();
        if after {
            let outcome = self.handle.try_send_with_grace(message).ok()?;
            records
                .all(|record| self.handle.try_send_with_grace(record).is_ok())
                .then_some(outcome)
        } else if records.all(|record| self.handle.try_send_with_grace(record).is_ok()) {
            self.handle.try_send_with_grace(message).ok()
        } else {
            None
        }
    }

    pub(crate) fn begin_world_departure(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.state = SessionState::CharacterSelect;
        state.left_world = true;
    }

    /// Recheck requests the reader queued before a phase transition.
    pub(crate) fn check_world_request(&self, message: &ClientMessage) -> StateCheck {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.check(message.id(), &self.drops)
    }

    pub(crate) fn close(&self, reason: DisconnectReason) {
        if reason == DisconnectReason::Other {
            self.handle.close_on_output_failure();
        } else {
            self.handle.close(reason);
        }
    }

    /// The connection's protocol state, for the status line (SRV-030 hook).
    pub(crate) fn state(&self) -> SessionState {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).state
    }

    /// Messages waiting in the connection's outbound queue (SRV-030 hook).
    pub(crate) fn outbound_queued(&self) -> usize {
        self.handle.stats().outbound_queued
    }
}

async fn at(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

async fn zone_unavailable(health: Option<watch::Receiver<bool>>) {
    if let Some(mut health) = health {
        let _ = health.wait_for(|available| !*available).await;
    } else {
        std::future::pending().await
    }
}

pub(super) async fn run(
    incoming: Incoming,
    route: Route,
    service: Arc<Service>,
    mut shutdown: watch::Receiver<bool>,
) {
    let ip = incoming.peer.client.ip();
    let state = Arc::new(Mutex::new(DecodeState {
        state: SessionState::Hello,
        left_world: false,
        interaction_token: 0,
    }));
    let limiter = service.limits.message_limiter(incoming.peer);
    let rate_drops = limiter.counters();
    // One set of buckets per connection: operator-extension messages spend the
    // everything-else bucket too (LIM-011, Q-1528). Both hooks run on the reader task.
    let limiter = Arc::new(Mutex::new(limiter));
    let extension_limiter = limiter.clone();
    let chat_dropped = Arc::new(Notify::new());
    let notify = chat_dropped.clone();
    let decode_state = state.clone();
    let chat_bucket = service.chat_bucket;
    let limits: PreDecodeHook = Box::new(move |id, info| {
        // Q-1402: `chat_rate` 0 turns the chat bucket off, so chat skips it and its flood count.
        if !chat_bucket && info.class == MessageClass::Chat {
            return PreDecodeDecision::Accept;
        }
        let mut limiter = limiter.lock().unwrap_or_else(PoisonError::into_inner);
        if info.name != "ChatSend" {
            return limiter.check(id, info);
        }
        let before = rate_drops.dropped(MessageClass::Chat);
        let decision = limiter.check(id, info);
        drop(limiter);
        if rate_drops.dropped(MessageClass::Chat) != before
            && decode_state.lock().unwrap_or_else(PoisonError::into_inner).state == SessionState::InWorld
        {
            notify.notify_one();
        }
        decision
    });
    let extension_peer = PeerSlot::new(OnceLock::new());
    let (handle, mut inbound) = incoming.split_with_extensions(
        Some(chain([
            limits,
            state_check(state.clone(), service.world_drops.clone()),
        ])),
        crate::extensions::hook(extension_peer.clone(), extension_limiter),
    );
    let mut bans = service.login.bans.subscribe();
    let drops = service.world_drops.clone();
    let mut session = Session {
        service,
        route,
        output: SessionOutput {
            handle: handle.clone(),
            state,
            drops,
            whisper_block: Arc::default(),
            last_target_hp: Arc::default(),
            seal_visibility: Arc::default(),
            #[cfg(feature = "test-hooks")]
            full_for_test: Arc::default(),
        },
        handle,
        world: None,
        world_state: WorldSession::default(),
        role: None,
        ip,
        authenticated: None,
        extension_peer,
    };
    // SRV-003 and SRV-030 hook: listed until the transport teardown below has finished.
    let _registered = session.service.connections.register(session.output.clone());

    loop {
        let deadline = session.world_state.deadline();
        let health = session.world_state.zone_health();
        tokio::select! {
            biased;
            () = async { let _ = shutdown.wait_for(|stopping| *stopping).await; } => {
                // SRV-003 hook: save the character through the world's departure path, then
                // tell the client the server is going away. While it saves, the character is
                // listed, so a shutdown that times out can name it.
                let saving = session.world_state.resident().map(|id| session.service.connections.saving(id));
                session.finish_world().await;
                drop(saving);
                session.handle.close_after_flush(DisconnectReason::Shutdown);
                break;
            }
            reason = end_requested(&mut session.authenticated) => {
                session.handle.close(reason);
                break;
            }
            event = bans.recv(), if session.authenticated.is_some() => {
                if session.apply_ban_event(event).await {
                    break;
                }
            }
            () = zone_unavailable(health) => {
                session.finish_world().await;
                session.output.close(DisconnectReason::Other);
                break;
            }
            () = at(deadline) => {
                if !session.world_timer().await {
                    break;
                }
            }
            hit = session.world_state.combat_event() => {
                if !session.world_hit(hit) {
                    break;
                }
            }
            () = chat_dropped.notified() => {
                if !session.chat_bucket_drop() {
                    break;
                }
            }
            event = inbound.recv_with_close_info() => {
                match event {
                    Some(Event::Message(message)) => {
                        if !session.dispatch(message).await {
                            break;
                        }
                    }
                    Some(Event::Closed { reason }) => {
                        session.closed_by_transport(&reason);
                        break;
                    }
                    None => break,
                }
            }
        }
    }

    // A close request is asynchronous. Keep the account registered until all queued
    // writes and the transport teardown have finished.
    session.finish_world().await;
    finish(&mut inbound, &session.output).await;
    if let Some(authenticated) = session.authenticated {
        info!(event = "logout", account = ?authenticated.account.name, account_id = %authenticated.account.id,
            %ip, time = now(), "account logged out");
    }
}

async fn finish(inbound: &mut Inbound<ClientMessage>, output: &SessionOutput) {
    while let Some(Event::Message(message)) = inbound.recv().await {
        output.check_world_request(&message);
    }
}

struct Authenticated {
    account: Account,
    lease: SessionLease,
}

async fn end_requested(authenticated: &mut Option<Authenticated>) -> DisconnectReason {
    match authenticated {
        Some(authenticated) => authenticated.lease.end_requested().await,
        None => std::future::pending().await,
    }
}

struct Session {
    service: Arc<Service>,
    handle: SessionHandle,
    output: SessionOutput,
    route: Route,
    world: Option<Arc<HostedWorld>>,
    world_state: WorldSession,
    role: Option<Role>,
    ip: IpAddr,
    authenticated: Option<Authenticated>,
    /// The negotiated operator extensions, set when `HelloOk` is sent (VER-007).
    extension_peer: PeerSlot,
}

impl Session {
    /// LIM-003, LIM-004, LIM-020: a connection that the transport cut at a NET-031 timeout
    /// before its login completed (first message, login deadline, a frame left unfinished, a
    /// client that stops reading) counts against its client address, the PROXY source behind a
    /// listed forwarder (NET-005), as a strike. A peer's own `Disconnect` and a player's idle
    /// timeout after login do not.
    fn closed_by_transport(&self, close: &cs_net::CloseInfo) {
        if close.reason == DisconnectReason::Timeout
            && close.peer_disconnect.is_none()
            && self.authenticated.is_none()
        {
            self.service.limits.report(self.ip, Violation::Timeout);
        }
    }

    async fn finish_world(&mut self) {
        if let Some(world) = &self.world
            && self.world_state.has_resident()
        {
            self.output.begin_world_departure();
            self.world_state
                .finish(&self.service.storage, world.config.save_retry)
                .await;
        }
    }

    async fn dispatch(&mut self, message: ClientMessage) -> bool {
        match message {
            ClientMessage::Hello(hello) if self.role.is_none() => return self.hello(hello),
            ClientMessage::Hello(_) => return self.close(DisconnectReason::ProtocolError),
            _ => {}
        }
        if let Some(world) = &self.world {
            if let ClientMessage::Ticket(ticket) = message {
                if self.authenticated.is_some() {
                    return self.close(DisconnectReason::ProtocolError);
                }
                return self.redeem(&ticket.ticket).await;
            }
            let Some(authenticated) = &self.authenticated else {
                return self.close(DisconnectReason::ProtocolError);
            };
            return self
                .world_state
                .dispatch(
                    WorldContext {
                        data: &self.service.world_data,
                        world,
                        output: &self.output,
                        storage: &self.service.storage,
                        account: authenticated.account.id,
                    },
                    message,
                )
                .await;
        }
        match message {
            ClientMessage::Login(login) if self.authenticated.is_none() => self.login(login).await,
            ClientMessage::CreateAccount(request) => {
                let result = self
                    .service
                    .login
                    .register(request.account, Zeroizing::new(request.password), self.ip)
                    .await;
                self.send(ServerMessage::CreateAccountResult(CreateAccountResult { result }))
            }
            ClientMessage::ServerListRequest(_) if self.authenticated.is_some() => self.server_list().await,
            ClientMessage::SelectServer(request) if self.authenticated.is_some() => {
                self.select_world(request.world)
            }
            _ => self.close(DisconnectReason::ProtocolError),
        }
    }

    fn send(&self, message: ServerMessage) -> bool {
        self.output.send(self.role.unwrap_or(Role::Login), message)
    }

    async fn world_timer(&mut self) -> bool {
        let (Some(world), Some(authenticated)) = (&self.world, &self.authenticated) else {
            return self.close(DisconnectReason::Other);
        };
        self.world_state
            .timer(WorldContext {
                data: &self.service.world_data,
                world,
                output: &self.output,
                storage: &self.service.storage,
                account: authenticated.account.id,
            })
            .await
    }

    fn chat_bucket_drop(&mut self) -> bool {
        let (Some(world), Some(authenticated)) = (&self.world, &self.authenticated) else {
            return true;
        };
        self.world_state.chat_bucket_drop(WorldContext {
            data: &self.service.world_data,
            world,
            output: &self.output,
            storage: &self.service.storage,
            account: authenticated.account.id,
        })
    }

    fn world_hit(&mut self, hit: bool) -> bool {
        let (Some(world), Some(authenticated)) = (&self.world, &self.authenticated) else {
            return self.close(DisconnectReason::Other);
        };
        self.world_state.on_hit(
            WorldContext {
                data: &self.service.world_data,
                world,
                output: &self.output,
                storage: &self.service.storage,
                account: authenticated.account.id,
            },
            hit,
        )
    }

    async fn redeem(&mut self, ticket: &[u8]) -> bool {
        let Some(world) = &self.world else {
            return self.close(DisconnectReason::ProtocolError);
        };
        let login = &self.service.login;
        let storage = &self.service.storage;
        let id = match login.tickets.consume_in_world(ticket, self.ip, world.config.id) {
            Ok(id) => id,
            Err(reason) => {
                warn!(event = "world_ticket_rejected", %reason, ip = %self.ip, time = now(), world = world.config.id,
                    "world ticket redemption failed");
                return self.close(DisconnectReason::Kicked);
            }
        };
        let Ok(reply) = storage.get_account_by_id(id) else {
            return self.close(DisconnectReason::Other);
        };
        let Ok(Some(account)) = reply.await else {
            return self.close(DisconnectReason::Kicked);
        };
        if account.is_banned_at(now()) {
            return self.close(DisconnectReason::Banned);
        }

        self.handle.set_limits_phase(LimitsPhase::AfterLogin);
        self.handle.clear_login_deadline();
        let lease = timeout(self.service.takeover_timeout, async {
            loop {
                match login.sessions.claim_world(id).await {
                    Ok(lease) => return lease,
                    Err(existing) => {
                        existing.disconnect_duplicate();
                        existing.wait_finished().await;
                    }
                }
            }
        })
        .await;
        let Ok(lease) = lease else {
            return self.close(DisconnectReason::Timeout);
        };
        let Ok(reply) = storage.get_account_by_id(id) else {
            return self.close(DisconnectReason::Other);
        };
        let Ok(Some(account)) = reply.await else {
            return self.close(DisconnectReason::Kicked);
        };
        if account.is_banned_at(now()) {
            return self.close(DisconnectReason::Banned);
        }
        let ctx = WorldContext {
            data: &self.service.world_data,
            world,
            output: &self.output,
            storage,
            account: id,
        };
        match ctx.list().await {
            Ok(true) => {
                lease.activate();
                self.authenticated = Some(Authenticated { account, lease });
                true
            }
            Ok(false) => false,
            Err(error) => {
                warn!(account = %id, %error, "could not list characters after ticket redemption");
                self.close(DisconnectReason::Other)
            }
        }
    }

    fn close(&self, reason: DisconnectReason) -> bool {
        self.output.close(reason);
        false
    }

    fn hello(&mut self, request: Hello) -> bool {
        // VER-007: a name listed twice is a protocol error.
        let Ok(extensions) = self.service.extensions.negotiate(&request.extensions) else {
            return self.close(DisconnectReason::ProtocolError);
        };
        let version = match self.service.hello.protocol.negotiate(request.protocol) {
            Ok(version) => version,
            Err(_) => return self.reject_hello(HelloRejectReason::Version, DisconnectReason::Version),
        };
        if request.realm != self.service.realm {
            return self.reject_hello(HelloRejectReason::Realm, DisconnectReason::Other);
        }
        if self.service.login.maintenance() {
            return self.reject_hello(HelloRejectReason::Maintenance, DisconnectReason::Maintenance);
        }
        let world = match (&self.route, request.role) {
            (Route::Login(_), Role::Login) => None,
            (Route::Login(Some(world)) | Route::World(world), Role::World) => Some(world),
            _ => return self.close(DisconnectReason::ProtocolError),
        };
        if let Some(world) = world {
            // SES-001: on the world role, `maintenance` answers a world whose status is
            // `maintenance`, whoever asks; a ticket stays valid for when it opens (SES-006).
            if world.status() == WorldStatus::Maintenance {
                return self.reject_hello(HelloRejectReason::Maintenance, DisconnectReason::Maintenance);
            }
            if world.population() == WorldPopulation::Full {
                return self.reject_hello(HelloRejectReason::Full, DisconnectReason::Other);
            }
            self.world = Some(world.clone());
        }
        self.role = Some(request.role);
        self.handle.set_protocol_version(version);
        let listed = extensions.list().to_vec();
        let sent = self.send(ServerMessage::HelloOk(cs_proto::HelloOk {
            extensions: listed,
            // Q-1666: the login role's open registration; the world role never registers.
            registration: request.role == Role::Login && self.service.login.open_registration(),
            ..self.service.hello.clone()
        }));
        // Only once HelloOk is queued: an extension message read before then is a protocol
        // error, and no handler can queue a reply ahead of HelloOk (VER-007, Q-1528). A client
        // sends its first one only after reading HelloOk, so it always finds the slot set.
        let _ = self
            .extension_peer
            .set(ExtensionPeer::new(self.handle.clone(), extensions, request.role));
        sent
    }

    fn reject_hello(&self, reason: HelloRejectReason, close_reason: DisconnectReason) -> bool {
        let min_client_build =
            (reason == HelloRejectReason::Version).then(|| self.service.min_client_build.clone());
        self.send(ServerMessage::HelloReject(HelloReject {
            reason,
            min_client_build,
        }));
        self.handle.close_after_flush(close_reason);
        false
    }

    async fn login(&mut self, request: Login) -> bool {
        let Login {
            account: name,
            password,
        } = request;
        let password = Zeroizing::new(password);
        let login = &self.service.login;
        let account = match login.authenticate(&name, password, self.ip).await {
            Ok(account) => account,
            Err(failure) => return self.reject_login(&name, failure),
        };

        let lease = match login.sessions.claim(account.id).await {
            Ok(lease) => lease,
            Err(existing) => {
                let sent = self.reject_login(&name, login_failure(LoginFailReason::AlreadyOnline));
                existing.disconnect_duplicate();
                return sent;
            }
        };
        let (account, time) = match login.record_login(account.id, self.ip).await {
            Ok(result) => result,
            Err(failure) => return self.reject_login(&name, failure),
        };

        // The transport can write LoginOk on a different worker. Complete authentication
        // there first so the login timer cannot expire after success has been published.
        self.handle.set_limits_phase(LimitsPhase::AfterLogin);
        self.handle.clear_login_deadline();
        let ok = LoginOk {
            account_id: account.id.as_u64(),
            gm_level: account.gm_level.as_u8(),
        };
        if !self.send(ServerMessage::LoginOk(ok)) {
            return false;
        }
        login.reset_failures(&account.name);
        info!(event = "login", account = ?account.name, account_id = %account.id, ip = %self.ip, time, "account logged in");
        lease.activate();
        self.authenticated = Some(Authenticated { account, lease });
        true
    }

    fn reject_login(&self, name: &str, failure: LoginFail) -> bool {
        self.service.login.audit_failure(self.ip, name, &failure);
        self.send(ServerMessage::LoginFail(failure))
    }

    async fn apply_ban_event(&self, event: Result<BanEvent, broadcast::error::RecvError>) -> bool {
        let Some(authenticated) = &self.authenticated else {
            return false;
        };
        let account = &authenticated.account;
        match self.service.login.check_ban(account.id, event).await {
            Ok(Some(ban)) => {
                info!(event = "login_ban", account = ?account.name, account_id = %account.id, ip = %self.ip,
                    time = now(), until = ?ban.until, "banned account disconnected");
                self.handle.close(DisconnectReason::Banned);
                true
            }
            Ok(None) => false,
            Err(()) => {
                self.handle.close(DisconnectReason::Other);
                true
            }
        }
    }

    async fn server_list(&self) -> bool {
        let Some(authenticated) = &self.authenticated else {
            return self.close(DisconnectReason::ProtocolError);
        };
        let mut worlds = Vec::with_capacity(self.service.worlds.len());
        for world in &self.service.worlds {
            let config = &world.config;
            let Ok(characters) = self
                .service
                .login
                .character_count(authenticated.account.id, config.id)
                .await
            else {
                return self.close(DisconnectReason::Other);
            };
            worlds.push(WorldSummary {
                id: config.id,
                name: config.name.clone(),
                population: world.population(),
                status: match world.status() {
                    WorldStatus::Open => cs_proto::WorldStatus::Open,
                    WorldStatus::Locked => cs_proto::WorldStatus::Locked,
                    WorldStatus::Maintenance => cs_proto::WorldStatus::Maintenance,
                },
                characters,
            });
        }
        let rulers = self
            .service
            .world_data
            .simulation
            .wars
            .ruler_summaries(&self.service.storage)
            .await;
        self.send(ServerMessage::ServerList(ServerList {
            worlds,
            rulers: (!rulers.is_empty()).then_some(rulers),
        }))
    }

    fn select_world(&self, id: WorldId) -> bool {
        let (Some(authenticated), Some(world)) = (
            &self.authenticated,
            self.service.worlds.iter().find(|world| world.config.id == id),
        ) else {
            return self.close(DisconnectReason::ProtocolError);
        };
        // SES-006 (Q-1693): a locked or maintenance world is closed to accounts with GM level 0:
        // no ticket, and `Disconnect { maintenance }` on this connection. GM accounts get one.
        if world.status() != WorldStatus::Open && authenticated.account.gm_level.as_u8() == 0 {
            debug!(account = %authenticated.account.id, world = id, status = world.status().as_str(),
                "world closed to the account");
            self.handle.close_after_flush(DisconnectReason::Maintenance);
            return false;
        }
        let tickets = &self.service.login.tickets;
        let ticket = match tickets.issue(&authenticated.lease, self.ip, id) {
            Ok(ticket) => ticket,
            Err(IssueError::Full) => return self.close(DisconnectReason::Other),
            Err(IssueError::SessionEnding) => return self.close(DisconnectReason::DuplicateLogin),
            Err(error) => {
                warn!(%error, "failed to issue world ticket");
                return self.close(DisconnectReason::Other);
            }
        };
        if !self.send(ServerMessage::WorldTicket(WorldTicket {
            ticket: ticket.to_vec(),
            host: world.config.ticket_host().to_owned(),
            port: world.config.ticket_port(),
            expires_in: tickets.lifetime_secs(),
        })) {
            tickets.revoke(&ticket);
            return false;
        }
        self.handle.close_after_flush(DisconnectReason::Other);
        false
    }
}
