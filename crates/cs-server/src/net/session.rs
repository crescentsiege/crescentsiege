use std::net::IpAddr;
use std::sync::{
    Arc, Mutex, OnceLock, PoisonError,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;

use cs_net::limits::{Violation, chain};
use cs_net::{
    CloseInfo, ConnectionHandle, Event, Inbound, Incoming, LimitsPhase, PreDecodeDecision, PreDecodeHook,
    SendOutcome, TrySendError,
};
use cs_proto::{
    ClientMessage, CreateAccountResult, DisconnectReason, EntityId, Hello, HelloReject, HelloRejectReason,
    Login, LoginFail, LoginFailReason, LoginOk, MessageClass, MessageInfo, Role, ServerList, ServerMessage,
    SessionState, StateCheck, TargetHp, WorldPopulation, WorldSummary, WorldTicket, check_client_state,
    state_after_server_message,
};
use cs_storage::{Account, AccountId, GmLevel, WorldId};
use tokio::sync::{Notify, broadcast, watch};
use tokio::time::{Instant, sleep_until, timeout};
use tracing::{debug, info, warn};
use zeroize::Zeroizing;

use super::{HostedWorld, Route, Service};
use crate::config::WorldStatus;
use crate::extensions::{ExtensionPeer, PeerSlot};
use crate::login::{BanEvent, IssueError, SessionLease, TicketStore, login_failure, now};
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

/// MSG-031, LIM-011 (Q-1705): the metadata a client message is limited by. A `Question` from a
/// sender with a GM level counts as class `gm` (GM-013) instead of the schema's `chat`; every
/// other message, and a player's `Question`, keeps its schema class.
fn effective_info(info: MessageInfo, gm_sender: bool) -> MessageInfo {
    if gm_sender && info.name == "Question" {
        MessageInfo {
            class: MessageClass::Gm,
            ..info
        }
    } else {
        info
    }
}

/// Runs `stages` on each message with the class [`effective_info`] gives it, so the class
/// buckets and every later stage see the same class.
fn classify(gm_sender: Arc<AtomicBool>, mut stages: PreDecodeHook) -> PreDecodeHook {
    Box::new(move |id, info| stages(id, effective_info(info, gm_sender.load(Ordering::Relaxed))))
}

/// GM-013 (Q-1700): the GM bucket's verdicts (LIM-011) on the `GmCommand`s, and a GM's
/// `Question`s (MSG-031, Q-1705), that reach the session, in arrival order, each with its
/// message ID: `true` for one over the limit. The bucket does not drop a
/// command; the session answers it `rate limited` and audits it. Both hooks run on the reader
/// task: the limits stage notes the verdict and the last stage queues it, so a command a later
/// stage drops leaves none behind.
#[derive(Default)]
struct GmVerdicts {
    checked: Option<bool>,
    queued: std::collections::VecDeque<(u16, bool)>,
}

impl GmVerdicts {
    /// Whether the message with `id` that reached the session was over the GM bucket. Only a
    /// message the bucket judged has a verdict: a `Question` classed chat (a player's) has none.
    fn over(&mut self, id: u16) -> bool {
        if self.queued.front().is_some_and(|&(queued, _)| queued == id) {
            self.queued.pop_front().is_some_and(|(_, over)| over)
        } else {
            false
        }
    }
}

type SharedGmVerdicts = Arc<Mutex<GmVerdicts>>;

fn lock_verdicts(verdicts: &SharedGmVerdicts) -> std::sync::MutexGuard<'_, GmVerdicts> {
    verdicts.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The last pre-decode stage: a class-gm message every stage accepted is decoded and
/// dispatched, so its verdict joins the queue.
fn gm_verdict_stage(verdicts: SharedGmVerdicts) -> PreDecodeHook {
    Box::new(move |id, info| {
        if info.class == MessageClass::Gm {
            let mut verdicts = lock_verdicts(&verdicts);
            if let Some(over) = verdicts.checked.take() {
                verdicts.queued.push_back((id, over));
            }
        }
        PreDecodeDecision::Accept
    })
}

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
    /// MSG-031 (Q-1705): whether the session's character has a GM level, so its `Question`
    /// requests count as class `gm`.
    gm_sender: Arc<AtomicBool>,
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
    /// Resolves once the connection is closing, whatever ended it (SRV-010A: a session waiting
    /// on its zone gives up then).
    pub(crate) async fn closing(&self) {
        self.handle.closing().await;
    }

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
                    tokio::time::sleep(Duration::from_millis(5)).await;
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

    /// MSG-031 (Q-1705): the session's character has `level`; from the next message on, its
    /// `Question` requests count as class `gm` when the level is above player.
    pub(crate) fn set_gm_level(&self, level: GmLevel) {
        self.gm_sender.store(level > GmLevel::Player, Ordering::Relaxed);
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

    /// SRV-010A: sends `messages`, in order, as [`Self::send`] would send each in turn, but under
    /// one lock of the connection's queue and one wake of its writer: one zone tick's moves to
    /// one viewer. Messages that change the session's state, and replies held for a landing,
    /// take the one-by-one path. False when one of them could not be queued; as with `send`,
    /// nothing after it is then queued.
    pub(crate) fn send_all(&self, role: Role, messages: Vec<ServerMessage>) -> bool {
        if LANDING_REPLIES.try_with(|_| ()).is_ok()
            || messages
                .iter()
                .any(|message| state_after_server_message(message.id(), role).is_some())
        {
            let mut sent = true;
            for message in messages {
                sent &= self.send(role, message);
            }
            return sent;
        }
        #[cfg(feature = "test-hooks")]
        let messages: Vec<ServerMessage> = if self.full_for_test.load(Ordering::Relaxed) {
            messages
                .into_iter()
                .filter(|message| message.reliable())
                .collect()
        } else {
            messages
        };
        let mut queue = Vec::with_capacity(messages.len());
        {
            let mut seals = self
                .seal_visibility
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            for message in messages {
                let (records, after) = seals.observe(&message);
                if after {
                    queue.push(message);
                    queue.extend(records);
                } else {
                    queue.extend(records);
                    queue.push(message);
                }
            }
        }
        self.handle.try_send_batch_with_grace(queue).is_ok()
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

    /// The connection's counters (SRV-010A hook).
    #[cfg(feature = "test-hooks")]
    pub(crate) fn connection_stats(&self) -> cs_net::ConnectionStats {
        self.handle.stats()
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
    let gm_verdicts = SharedGmVerdicts::default();
    let gm_checked = gm_verdicts.clone();
    let limits: PreDecodeHook = Box::new(move |id, info| {
        // Q-1402: `chat_rate` 0 turns the chat bucket off, so chat skips it and its flood count.
        if !chat_bucket && info.class == MessageClass::Chat {
            return PreDecodeDecision::Accept;
        }
        // GM-013 answers a command in the world. Outside it there is nothing to answer, and
        // the bucket drops as for every class, before the state check (LIM-011, T-LIM-02).
        let gm_in_world = info.class == MessageClass::Gm
            && decode_state.lock().unwrap_or_else(PoisonError::into_inner).state == SessionState::InWorld;
        let mut limiter = limiter.lock().unwrap_or_else(PoisonError::into_inner);
        if gm_in_world {
            // GM-013: a command over the bucket still counts as dropped (and towards the flood
            // threshold), but reaches the session to be answered and audited.
            let over = match limiter.check(id, info) {
                PreDecodeDecision::Accept => false,
                PreDecodeDecision::Drop => true,
                PreDecodeDecision::ProtocolError => return PreDecodeDecision::ProtocolError,
            };
            drop(limiter);
            lock_verdicts(&gm_checked).checked = Some(over);
            return PreDecodeDecision::Accept;
        }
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
    let gm_sender = Arc::<AtomicBool>::default();
    let (handle, mut inbound) = incoming.split_with_extensions(
        Some(classify(
            gm_sender.clone(),
            chain([
                limits,
                state_check(state.clone(), service.world_drops.clone()),
                gm_verdict_stage(gm_verdicts.clone()),
            ]),
        )),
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
            gm_sender,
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
        handoff: None,
        redeemed: None,
        extension_peer,
        gm_verdicts,
        shutdown: shutdown.clone(),
    };
    // #175: how the connection ended, for the logout line.
    let mut closed = None;
    // SRV-003 and SRV-030 hook: listed until the transport teardown below has finished.
    let registered = session.service.connections.register(session.output.clone());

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
            // Before the zone's health: a zone that hands the character to another (a zone change, or an event
            // room moving its players out as it closes) publishes the transfer and may stop right after; the
            // session follows the transfer rather than taking the stop as its zone failing (ROM-032, ROM-041).
            hit = session.world_state.combat_event() => {
                if !session.world_hit(hit) {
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
                        closed = Some(reason);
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
    let finished = finish(&mut inbound, &session.output).await;
    drop(registered);
    if let Some(handed_off) = session.log_logout(&closed.or(finished).unwrap_or_default()) {
        drop(inbound);
        handed_off.end(shutdown).await;
    }
}

/// Recheck what the reader still queued, then take the transport's terminal event: why the
/// connection ended (`None` once it has been taken).
async fn finish(inbound: &mut Inbound<ClientMessage>, output: &SessionOutput) -> Option<CloseInfo> {
    loop {
        match inbound.recv_with_close_info().await? {
            Event::Message(message) => {
                output.check_world_request(&message);
            }
            Event::Closed { reason } => return Some(reason),
        }
    }
}

/// A world ticket the login session handed its player to (SES-006).
struct Handoff {
    ticket: [u8; 32],
    expiry: Instant,
}

/// ACC-008 (#177): a player session that a login session handed to a world ticket, after the
/// login connection has closed. A redeemed ticket's world session logs its logout; this logs it
/// for a ticket never redeemed, when the ticket expires or the server shuts down first.
struct HandedOff {
    tickets: Arc<TicketStore>,
    handoff: Handoff,
    account: Account,
    ip: IpAddr,
}

impl HandedOff {
    async fn end(self, mut shutdown: watch::Receiver<bool>) {
        let reason = tokio::select! {
            biased;
            () = async { let _ = shutdown.wait_for(|stopping| *stopping).await; } => "shutdown",
            () = sleep_until(self.handoff.expiry) => "ticket_expired",
        };
        if self.tickets.unused(&self.handoff.ticket) {
            let Self { account, ip, .. } = self;
            info!(event = "logout", account = ?account.name, account_id = %account.id, %ip, time = now(),
                role = "login", reason, "account logged out");
        }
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
    /// Login role: the world ticket this session queued, which hands the player session on.
    handoff: Option<Handoff>,
    /// World role: the account whose ticket this session redeemed. The player session is this
    /// session's from then on, even if admission then fails.
    redeemed: Option<AccountId>,
    /// The negotiated operator extensions, set when `HelloOk` is sent (VER-007).
    extension_peer: PeerSlot,
    /// GM-013: which `GmCommand`s on their way here were over the GM bucket.
    gm_verdicts: SharedGmVerdicts,
    /// SRV-003: whether the server is stopping, for a request waiting on its zone (SRV-010A).
    shutdown: watch::Receiver<bool>,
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

    /// ACC-008 (#177): one `logout` line per player session, the login session's `login` line
    /// being its start. A login session that handed its player to a world logs none: the world
    /// session that redeems the ticket logs it; one never redeemed is returned, to be logged when
    /// the ticket expires or the server stops ([`HandedOff::end`]). #175: the line says how the
    /// connection ended (`reason`, [`cs_net::CloseCause`]), the `Disconnect` reason (`disconnect`,
    /// the peer's own for `peer_disconnect`) and whether this side's `Disconnect` was written
    /// (`goodbye`).
    fn log_logout(self, close: &CloseInfo) -> Option<HandedOff> {
        let ip = self.ip;
        let role = if self.role == Some(Role::World) {
            "world"
        } else {
            "login"
        };
        let (reason, disconnect, goodbye) = (close.cause.as_str(), close.reason, close.goodbye);
        match (self.authenticated, self.handoff) {
            (Some(authenticated), Some(handoff)) => {
                let account = authenticated.account;
                debug!(account = ?account.name, account_id = %account.id, %ip, reason, ?disconnect, goodbye,
                    "login session handed off to a world");
                return Some(HandedOff {
                    tickets: self.service.login.tickets.clone(),
                    handoff,
                    account,
                    ip,
                });
            }
            (Some(Authenticated { account, .. }), None) => {
                info!(event = "logout", account = ?account.name, account_id = %account.id, %ip, time = now(),
                    role, reason, ?disconnect, goodbye, "account logged out");
            }
            (None, _) => {
                if let Some(account_id) = self.redeemed {
                    info!(event = "logout", %account_id, %ip, time = now(), role, reason, ?disconnect, goodbye,
                        "account logged out");
                }
            }
        }
        None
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
        let keep = self.dispatch_message(message).await;
        // WLD-098 (Q-2171): counted once the message is handled, so a regeneration tick it
        // triggers follows its effects (a cast's cost first, then the recovery).
        self.world_state.client_message();
        keep
    }

    async fn dispatch_message(&mut self, message: ClientMessage) -> bool {
        match &message {
            ClientMessage::GmCommand(command) if lock_verdicts(&self.gm_verdicts).over(message.id()) => {
                return self.gm_rate_limited(&command.line);
            }
            ClientMessage::Question(request) if lock_verdicts(&self.gm_verdicts).over(message.id()) => {
                return self.question_rate_limited(request);
            }
            _ => {}
        }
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
                        shutdown: &self.shutdown,
                        lease: self
                            .authenticated
                            .as_ref()
                            .map(|authenticated| &authenticated.lease),
                        bans: &self.service.login.bans,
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
                shutdown: &self.shutdown,
                lease: self
                    .authenticated
                    .as_ref()
                    .map(|authenticated| &authenticated.lease),
                bans: &self.service.login.bans,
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
            shutdown: &self.shutdown,
            lease: self
                .authenticated
                .as_ref()
                .map(|authenticated| &authenticated.lease),
            bans: &self.service.login.bans,
        })
    }

    /// GM-013: a GM command over the GM bucket, answered and audited by the world session.
    fn gm_rate_limited(&mut self, line: &str) -> bool {
        let (Some(world), Some(authenticated)) = (&self.world, &self.authenticated) else {
            return true;
        };
        self.world_state.gm_rate_limited(
            &WorldContext {
                data: &self.service.world_data,
                world,
                output: &self.output,
                storage: &self.service.storage,
                account: authenticated.account.id,
                shutdown: &self.shutdown,
                lease: self
                    .authenticated
                    .as_ref()
                    .map(|authenticated| &authenticated.lease),
                bans: &self.service.login.bans,
            },
            line,
        )
    }

    /// GM-013, MSG-031 (Q-1705): a GM's `Question` over the GM bucket, audited and answered by
    /// the world session.
    fn question_rate_limited(&mut self, request: &cs_proto::Question) -> bool {
        let (Some(world), Some(authenticated)) = (&self.world, &self.authenticated) else {
            return true;
        };
        self.world_state.question_rate_limited(
            &WorldContext {
                data: &self.service.world_data,
                world,
                output: &self.output,
                storage: &self.service.storage,
                account: authenticated.account.id,
                shutdown: &self.shutdown,
                lease: self
                    .authenticated
                    .as_ref()
                    .map(|authenticated| &authenticated.lease),
                bans: &self.service.login.bans,
            },
            request,
        )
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
                shutdown: &self.shutdown,
                lease: self
                    .authenticated
                    .as_ref()
                    .map(|authenticated| &authenticated.lease),
                bans: &self.service.login.bans,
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
        if world.status() != WorldStatus::Open && self.closed_to_ticket_holder(world, ticket).await {
            // SES-001 (Q-1695): no entry, and the ticket stays valid for when the world opens
            // (SES-006). The reason is flushed before the close, as at selection.
            self.handle.close_after_flush(DisconnectReason::Maintenance);
            return false;
        }
        let id = match login.tickets.consume_in_world(ticket, self.ip, world.config.id) {
            Ok(id) => {
                self.redeemed = Some(id);
                id
            }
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
            shutdown: &self.shutdown,
            lease: self
                .authenticated
                .as_ref()
                .map(|authenticated| &authenticated.lease),
            bans: &self.service.login.bans,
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

    /// SES-001 (Q-1695): whether a world in `locked` or `maintenance` refuses the holder of
    /// `ticket`, an account with GM level 0, without using the ticket. A ticket the world would
    /// refuse anyway, or an account that cannot be read now, is left to redemption, which
    /// answers it as for an open world.
    async fn closed_to_ticket_holder(&self, world: &HostedWorld, ticket: &[u8]) -> bool {
        let Ok(id) = self
            .service
            .login
            .tickets
            .peek_in_world(ticket, self.ip, world.config.id)
        else {
            return false;
        };
        let Ok(reply) = self.service.storage.get_account_by_id(id) else {
            return false;
        };
        let Ok(Some(account)) = reply.await else {
            return false;
        };
        if account.gm_level.as_u8() != 0 || account.is_banned_at(now()) {
            return false;
        }
        debug!(account = %account.id, world = world.config.id, status = world.status().as_str(),
            "world closed to the account at entry; its ticket stays valid");
        true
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
            // SES-001 (Q-1695): a world in `maintenance` or `locked` accepts the world `Hello`
            // and decides after `Ticket` (`redeem`); only `full` is refused here.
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

    async fn apply_ban_event(&mut self, event: Result<BanEvent, broadcast::error::RecvError>) -> bool {
        let Some(authenticated) = &self.authenticated else {
            return false;
        };
        let account = &authenticated.account;
        match self.service.login.check_ban(account.id, event).await {
            Ok(Some(ban)) => {
                info!(event = "login_ban", account = ?account.name, account_id = %account.id, ip = %self.ip,
                    time = now(), until = ?ban.until, "banned account disconnected");
                self.handle.close(DisconnectReason::Banned);
                // GM-010 (Q-1700): out of party, trade and any group at once, with no grace.
                self.world_state.banned();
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

    fn select_world(&mut self, id: WorldId) -> bool {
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
        self.handoff = Some(Handoff {
            ticket,
            expiry: Instant::now() + Duration::from_secs(u64::from(tickets.lifetime_secs())),
        });
        self.handle.close_after_flush(DisconnectReason::Other);
        false
    }
}

#[cfg(test)]
mod tests {
    use cs_proto::client_message_info;

    use super::*;

    fn info(name: &str) -> MessageInfo {
        ClientMessage::IDS
            .iter()
            .filter_map(|&id| client_message_info(id))
            .find(|info| info.name == name)
            .unwrap()
    }

    /// GM-013, MSG-031 (Q-1705): the GM bucket's verdicts reach the session with the messages
    /// they judged, `GmCommand`s and a GM's `Question`s alike, in arrival order; a message the
    /// GM bucket did not judge (a player's `Question`) takes none of them.
    #[test]
    fn gm_013_msg_031_q_1705_gm_verdicts_follow_their_commands_and_questions() {
        let (question, command) = (info("Question"), info("GmCommand"));
        let verdicts = SharedGmVerdicts::default();
        let mut last = gm_verdict_stage(verdicts.clone());
        let judged = |last: &mut PreDecodeHook, info: MessageInfo, over: bool| {
            lock_verdicts(&verdicts).checked = Some(over);
            last(info.id, info);
        };
        let gm_question = effective_info(question, true);
        judged(&mut last, command, false);
        judged(&mut last, gm_question, true);
        judged(&mut last, command, true);
        // A player's question is not judged by the GM bucket: no verdict is queued.
        last(question.id, question);
        {
            let mut verdicts = lock_verdicts(&verdicts);
            assert!(!verdicts.over(command.id));
            assert!(verdicts.over(question.id));
            assert!(verdicts.over(command.id));
            assert!(
                !verdicts.over(question.id),
                "the player's question has no verdict"
            );
            assert!(verdicts.queued.is_empty());
        }
        // An unjudged question does not take the verdict of the command after it.
        judged(&mut last, command, true);
        let mut verdicts = lock_verdicts(&verdicts);
        assert!(!verdicts.over(question.id));
        assert!(verdicts.over(command.id));
        assert!(verdicts.queued.is_empty());
    }

    /// MSG-031, LIM-011 (Q-1705): a `Question` from a sender with a GM level counts as class
    /// `gm`; a player's stays class `chat`, as the schema says, and no other message changes
    /// class for either sender. The hook hands every later stage the class it decided, and
    /// follows the sender's level from the next message on.
    #[test]
    fn msg_031_lim_011_q_1705_a_gm_senders_question_counts_as_class_gm_and_nothing_else_changes() {
        let question = info("Question");
        assert_eq!(question.class, MessageClass::Chat);
        assert_eq!(effective_info(question, false), question);
        assert_eq!(
            effective_info(question, true),
            MessageInfo {
                class: MessageClass::Gm,
                ..question
            }
        );
        for info in ClientMessage::IDS
            .iter()
            .filter_map(|&id| client_message_info(id))
            .filter(|info| info.name != "Question")
        {
            assert_eq!(effective_info(info, true), info, "{}", info.name);
            assert_eq!(effective_info(info, false), info, "{}", info.name);
        }

        let gm_sender = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = seen.clone();
        let mut hook = classify(
            gm_sender.clone(),
            Box::new(move |id, info| {
                record.lock().unwrap().push((id, info.class));
                PreDecodeDecision::Accept
            }),
        );
        let (chat, report, command) = (info("ChatSend"), info("Report"), info("GmCommand"));
        assert_eq!(hook(question.id, question), PreDecodeDecision::Accept);
        gm_sender.store(true, Ordering::Relaxed);
        for message in [question, chat, report, command] {
            hook(message.id, message);
        }
        gm_sender.store(false, Ordering::Relaxed);
        hook(question.id, question);
        assert_eq!(
            *seen.lock().unwrap(),
            [
                (question.id, MessageClass::Chat),
                (question.id, MessageClass::Gm),
                (chat.id, MessageClass::Chat),
                (report.id, MessageClass::Chat),
                (command.id, MessageClass::Gm),
                (question.id, MessageClass::Chat),
            ]
        );
    }
}
