mod read;

use std::cell::Cell;
use std::collections::VecDeque;
use std::fmt;
use std::future::pending;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use cs_proto::{ClientMessage, Disconnect, FRAME_HEADER_LEN, FrameWriter, ProtocolVersion, ServerMessage};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::time::{Instant, sleep_until, timeout, timeout_at};
use tracing::instrument::WithSubscriber;

use crate::message::{Control, Message};
use crate::{
    AdmissionPermit, ConnectionConfig, DisconnectReason, ExtensionFrame, ExtensionHook, PeerAddresses,
    PreDecodeHook,
};

/// Which configured frame limits apply when the next frame starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitsPhase {
    BeforeLogin,
    AfterLogin,
}

/// A decoded application message or the single terminal event. The terminal payload
/// is a reason code in [`Inbound::recv`] and [`CloseInfo`] in [`Inbound::recv_with_close_info`].
pub enum Event<M, C = DisconnectReason> {
    Message(M),
    Closed { reason: C },
}

impl<M, C: fmt::Debug> fmt::Debug for Event<M, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message(_) => f.write_str("Message(..)"),
            Self::Closed { reason } => f.debug_struct("Closed").field("reason", reason).finish(),
        }
    }
}

/// Information accompanying a terminal transport event (NET-033).
#[derive(Debug)]
pub struct CloseInfo {
    pub reason: DisconnectReason,
    /// The peer's explicit Disconnect, including its optional detail.
    /// EOF, local failures and locally initiated closes have no peer message.
    pub peer_disconnect: Option<Disconnect>,
    /// What ended the connection, finer than `reason`: a full outbound queue and an idle peer both
    /// close with `Timeout`, for example (NET-030 to NET-033).
    pub cause: CloseCause,
    /// Whether this side's `Disconnect` was written in full before the close (NET-033).
    pub goodbye: bool,
}

impl Default for CloseInfo {
    fn default() -> Self {
        Self {
            reason: DisconnectReason::Other,
            peer_disconnect: None,
            cause: CloseCause::Internal,
            goodbye: false,
        }
    }
}

/// What ended a connection, as [`CloseInfo::cause`] reports it. [`Self::as_str`] names it in
/// snake case, for logs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseCause {
    /// The peer sent `Disconnect` (NET-033).
    PeerDisconnect,
    /// The peer closed its side between frames, with no `Disconnect`.
    PeerClosed,
    /// Reading from the stream failed.
    ReadError,
    /// Writing to the stream failed.
    WriteError,
    /// No first message within the first-message time (NET-031).
    FirstMessageTimeout,
    /// Nothing received within the idle time (NET-030).
    IdleTimeout,
    /// The login was not completed within the login time (NET-031).
    LoginTimeout,
    /// The outbound queue stayed full past its time (NET-032).
    QueueFull,
    /// A frame or message was rejected either way: over a limit, malformed, or one that does not
    /// decode or encode (NET-011, NET-021, NET-022).
    ProtocolError,
    /// The application did not take a received message within its stall time.
    ApplicationStalled,
    /// The application dropped its receive half or never installed its hooks.
    ApplicationClosed,
    /// The application's pre-decode or extension hook panicked.
    HookPanicked,
    /// The application asked for the close ([`ConnectionHandle::close`],
    /// [`ConnectionHandle::close_after_flush`], or a queued `Disconnect`).
    LocalClose,
    /// The application closed after failing to queue its output
    /// ([`ConnectionHandle::close_on_output_failure`]).
    OutputFailure,
    /// The connection task ended in an unexpected way (one of its own channels closed, or it
    /// panicked).
    Internal,
}

impl CloseCause {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PeerDisconnect => "peer_disconnect",
            Self::PeerClosed => "peer_closed",
            Self::ReadError => "read_error",
            Self::WriteError => "write_error",
            Self::FirstMessageTimeout => "first_message_timeout",
            Self::IdleTimeout => "idle_timeout",
            Self::LoginTimeout => "login_timeout",
            Self::QueueFull => "queue_full",
            Self::ProtocolError => "protocol_error",
            Self::ApplicationStalled => "application_stalled",
            Self::ApplicationClosed => "application_closed",
            Self::HookPanicked => "hook_panicked",
            Self::LocalClose => "local_close",
            Self::OutputFailure => "output_failure",
            Self::Internal => "internal",
        }
    }
}

impl fmt::Display for CloseCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The bounded receive half. Dropping it closes the connection.
#[derive(Debug)]
pub struct Inbound<M> {
    messages: mpsc::Receiver<ReadMessage<M>>,
    closed: Option<oneshot::Receiver<CloseInfo>>,
}

impl<M> Inbound<M> {
    /// Read messages in order, then receive one terminal event even if the queue
    /// was full when the connection closed. Subsequent calls return `None`.
    pub async fn recv(&mut self) -> Option<Event<M>> {
        Some(match self.recv_with_close_info().await? {
            Event::Message(message) => Event::Message(message),
            Event::Closed { reason } => Event::Closed {
                reason: reason.reason,
            },
        })
    }

    /// Receive the same ordered events as [`Self::recv`], with the peer's explicit
    /// Disconnect, if any, attached to the terminal event.
    pub async fn recv_with_close_info(&mut self) -> Option<Event<M, CloseInfo>> {
        if let Some(ReadMessage(message)) = self.messages.recv().await {
            return Some(Event::Message(message));
        }
        let reason = self.closed.as_mut()?.await.unwrap_or_default();
        self.closed = None;
        Some(Event::Closed { reason })
    }
}

/// Result of a nonblocking send to the transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendOutcome {
    Queued,
    Dropped,
}

/// A message could not be queued. Both variants return the original message in a box.
pub enum TrySendError<M> {
    Full(Box<M>),
    Closed(Box<M>),
}

impl<M> fmt::Debug for TrySendError<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full(_) => f.write_str("Full(..)"),
            Self::Closed(_) => f.write_str("Closed(..)"),
        }
    }
}

impl<M> fmt::Display for TrySendError<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Full(_) => "outbound queue is full",
            Self::Closed(_) => "connection is closed",
        })
    }
}

impl<M> std::error::Error for TrySendError<M> {}

/// A batch every message of which was taken (ENG-094): `queued` were queued and `dropped`
/// unreliable ones were dropped above half the queue's capacity (NET-032).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatchSent {
    pub queued: usize,
    pub dropped: usize,
}

/// The queue filled part-way through a batch (ENG-094). The `queued` and `dropped` messages came
/// before the one that did not fit; `rest` holds that message and every later one, in order, none
/// of them queued or dropped.
pub struct BatchFull<M> {
    pub rest: Vec<M>,
    pub queued: usize,
    pub dropped: usize,
}

impl<M> fmt::Debug for BatchFull<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "BatchFull {{ rest: {} message(s), queued: {}, dropped: {} }}",
            self.rest.len(),
            self.queued,
            self.dropped
        )
    }
}

/// A batch that could not be taken whole.
pub enum BatchError<M> {
    /// See [`BatchFull`].
    Full(BatchFull<M>),
    /// The connection is closing: nothing was queued, and this is the whole batch in order.
    Closed(Vec<M>),
}

impl<M> fmt::Debug for BatchError<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Full(full) => write!(f, "Full({full:?})"),
            Self::Closed(all) => write!(f, "Closed({} message(s))", all.len()),
        }
    }
}

impl<M> fmt::Display for BatchError<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Full(_) => "outbound queue is full",
            Self::Closed(_) => "connection is closed",
        })
    }
}

impl<M> std::error::Error for BatchError<M> {}

/// Point-in-time transport counters. Frame counts include internal control messages.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionStats {
    pub frames_sent: u64,
    pub frames_received: u64,
    pub outbound_dropped: u64,
    pub pre_decode_dropped: u64,
    pub outbound_queued: usize,
    /// How many times a send woke the connection's writer: once per message queued alone, once
    /// per batch (ENG-094, SRV-010A).
    pub outbound_wakes: u64,
    /// A reliable message found the queue and its reserve full (NET-032): the connection
    /// accepts nothing more and closes at its full-queue deadline.
    pub overflowed: bool,
}

#[derive(Default)]
struct Counters {
    wakes: AtomicU64,
    sent: AtomicU64,
    received: AtomicU64,
    outbound_dropped: AtomicU64,
    pre_decode_dropped: AtomicU64,
}

#[derive(Default)]
struct Settings {
    after_login: AtomicBool,
    minor: AtomicU16,
    authenticated: watch::Sender<Option<Instant>>,
    counters: Counters,
}

/// A cloneable, nonblocking handle for one direction of the connection.
pub struct ConnectionHandle<M> {
    outbox: Arc<Outbox<Outgoing<M>>>,
    settings: Arc<Settings>,
}

impl<M> fmt::Debug for ConnectionHandle<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionHandle")
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

impl<M> Clone for ConnectionHandle<M> {
    fn clone(&self) -> Self {
        Self {
            outbox: self.outbox.clone(),
            settings: self.settings.clone(),
        }
    }
}

impl<M> ConnectionHandle<M> {
    /// Request an immediate, best-effort Disconnect, even if the queue is full.
    /// Returns whether this call initiated the close.
    pub fn close(&self, reason: DisconnectReason) -> bool {
        self.outbox
            .begin_close(End::notify(reason, CloseCause::LocalClose))
            .is_ok()
    }

    /// Stop accepting new messages and send the queued messages in order before
    /// Disconnect. All writes and shutdown share the configured close timeout.
    /// Returns whether this call initiated the close.
    pub fn close_after_flush(&self, reason: DisconnectReason) -> bool {
        self.outbox
            .begin_close(End {
                reason,
                shutdown: Shutdown::Drain,
                cause: CloseCause::LocalClose,
            })
            .is_ok()
    }

    /// Resolves once the connection is closing, whatever ended it: a close requested here, the
    /// peer, a timeout, a full queue or a failed write. A task that waits on something else for
    /// this connection (SRV-010A: a session waiting for room in its zone's queue) gives up then.
    pub async fn closing(&self) {
        let mut status = self.outbox.status.subscribe();
        let _ = status.wait_for(|status| status.closing.is_some()).await;
    }

    /// Select the ceiling for subsequent frames in both directions. Apply the
    /// new phase before allowing the peer to send frames under that ceiling.
    pub fn set_limits_phase(&self, phase: LimitsPhase) {
        self.settings
            .after_login
            .store(phase == LimitsPhase::AfterLogin, Ordering::Release);
    }

    /// Clear the server's login deadline. Call this after successful authentication.
    /// The connector has no login deadline of its own.
    pub fn clear_login_deadline(&self) {
        self.settings.authenticated.send_if_modified(|cleared| {
            if cleared.is_some() {
                return false;
            }
            *cleared = Some(Instant::now());
            true
        });
    }

    /// Select the minor version for subsequent frame codecs. The session layer
    /// negotiates the version. Until then, the codec uses minor zero.
    pub fn set_protocol_version(&self, version: ProtocolVersion) {
        self.settings.minor.store(version.minor, Ordering::Release);
    }

    /// The minor version the frame codecs currently use (VER-004).
    pub fn protocol_minor(&self) -> u16 {
        self.settings.minor.load(Ordering::Acquire)
    }

    /// Queue an operator extension frame (VER-007) without waiting for I/O. Extension frames are
    /// reliable. The transport does not check negotiation: the session layer sends only the
    /// extensions both sides agreed on. A frame too large for the current frame limit is dropped
    /// and counted, not sent.
    pub fn try_send_extension(
        &self,
        frame: ExtensionFrame,
    ) -> Result<SendOutcome, TrySendError<ExtensionFrame>> {
        self.outbox
            .try_send_with(frame, Outgoing::Extension, true, &self.settings.counters, 0)
    }

    pub fn stats(&self) -> ConnectionStats {
        let counters = &self.settings.counters;
        ConnectionStats {
            frames_sent: counters.sent.load(Ordering::Relaxed),
            frames_received: counters.received.load(Ordering::Relaxed),
            outbound_dropped: counters.outbound_dropped.load(Ordering::Relaxed),
            pre_decode_dropped: counters.pre_decode_dropped.load(Ordering::Relaxed),
            outbound_queued: self.outbox.lock().len(),
            outbound_wakes: counters.wakes.load(Ordering::Relaxed),
            overflowed: self.outbox.status.borrow().overflowed,
        }
    }
}

macro_rules! typed_send {
    ($message:ty) => {
        impl ConnectionHandle<$message> {
            /// Queue a typed message without waiting for I/O. Above half capacity,
            /// unreliable messages may be dropped and counted. A reliable message
            /// that cannot be queued is returned in `TrySendError::Full`.
            pub fn try_send(&self, message: $message) -> Result<SendOutcome, TrySendError<$message>> {
                let reliable = is_reliable(&message);
                self.outbox.try_send_with(
                    message,
                    Outgoing::Message,
                    reliable,
                    &self.settings.counters,
                    0,
                )
            }

            /// Queue a frame's outbox as one batch, in order, without waiting for I/O (ENG-094).
            ///
            /// The result is what calling [`Self::try_send`] on each message in turn and stopping
            /// at the first error would give, but the whole batch takes the queue's lock once and
            /// wakes the network task once, so the writer sees all of it together and writes it
            /// with as few socket writes as it can (normally one).
            ///
            /// - Each message keeps its own reliability (NET-032): above half the queue's capacity
            ///   an unreliable message is dropped and counted, here and in
            ///   [`ConnectionStats::outbound_dropped`]; a reliable one never is.
            /// - `Ok(BatchSent { queued, dropped })`: every message was taken.
            /// - `Err(BatchError::Full(BatchFull { rest, queued, dropped }))`: the queue filled. The
            ///   `queued` and `dropped` messages came before the one that did not fit; `rest` holds
            ///   that message and every later one, in order, none of them queued or dropped.
            /// - `Err(BatchError::Closed(all))`: the connection is closing; nothing was queued and
            ///   `all` holds the whole batch in order.
            ///
            /// An empty batch on an open connection returns `Ok` with both counts 0 and wakes nothing.
            pub fn try_send_batch_counted(
                &self,
                messages: impl IntoIterator<Item = $message>,
            ) -> Result<BatchSent, BatchError<$message>> {
                self.outbox.try_send_batch_with(
                    messages,
                    Outgoing::Message,
                    is_reliable,
                    &self.settings.counters,
                    0,
                )
            }
        }
    };
}

/// Whether the schema marks `message` reliable (NET-032). Unknown IDs are treated as reliable.
fn is_reliable<M: Message>(message: &M) -> bool {
    M::info(message.id()).is_none_or(|info| info.reliable)
}

/// The room past its capacity that a server publication's reliable messages may still take once
/// the queue is full (`try_send_with_grace`).
const RELIABLE_RESERVE: usize = 128;

typed_send!(ServerMessage);
typed_send!(ClientMessage);

impl ConnectionHandle<ServerMessage> {
    /// Queue a synchronous server publication, using a bounded reserve for reliable messages
    /// after the saturation timer starts. If the reserve also fills, the transport stops
    /// accepting publications and closes at the original deadline.
    pub fn try_send_with_grace(
        &self,
        message: ServerMessage,
    ) -> Result<SendOutcome, TrySendError<ServerMessage>> {
        let reliable = is_reliable(&message);
        self.outbox.try_send_with(
            message,
            Outgoing::Message,
            reliable,
            &self.settings.counters,
            RELIABLE_RESERVE,
        )
    }

    /// As [`Self::try_send_batch_counted`], with [`Self::try_send_with_grace`]'s reserve for
    /// reliable messages: the result is what calling `try_send_with_grace` on each message in
    /// turn and stopping at the first error would give, under one lock of the queue and one wake
    /// of its writer (SRV-010A: one zone tick's moves to one viewer).
    pub fn try_send_batch_with_grace(
        &self,
        messages: impl IntoIterator<Item = ServerMessage>,
    ) -> Result<BatchSent, BatchError<ServerMessage>> {
        self.outbox.try_send_batch_with(
            messages,
            Outgoing::Message,
            is_reliable,
            &self.settings.counters,
            RELIABLE_RESERVE,
        )
    }

    /// Close with Other after an application failure, honoring any saturation
    /// deadline already set by exhaustion of the reliable reserve.
    pub fn close_on_output_failure(&self) -> bool {
        let _entries = self.outbox.lock();
        let status = *self.outbox.status.borrow();
        if status.closing.is_some() || status.overflowed {
            return false;
        }
        self.outbox.status.send_modify(|status| {
            status.closing = Some(End::notify(DisconnectReason::Other, CloseCause::OutputFailure));
        });
        true
    }
}

#[derive(Clone, Copy, Default)]
struct QueueStatus {
    full_since: Option<Instant>,
    closing: Option<End>,
    overflowed: bool,
}

/// The outbound queue's entries, and the messages the writer has taken from its front to coalesce
/// into the write in progress (ENG-094). Those still count toward the queue until they are written,
/// so coalescing never changes NET-032's limit, drop rule or full timer.
struct Queue<M> {
    entries: VecDeque<M>,
    borrowed: usize,
}

impl<M> Queue<M> {
    /// Messages waiting in the queue, coalesced ones included.
    fn len(&self) -> usize {
        self.entries.len().saturating_add(self.borrowed)
    }
}

impl<M> Default for Queue<M> {
    fn default() -> Self {
        Self {
            entries: VecDeque::new(),
            borrowed: 0,
        }
    }
}

/// Whether a message may join the queue (NET-032).
enum Admission {
    Queue,
    Drop,
    Full,
}

struct Outbox<M> {
    entries: Mutex<Queue<M>>,
    capacity: usize,
    full_timeout: Duration,
    status: watch::Sender<QueueStatus>,
    ready: Notify,
}

impl<M> Outbox<M> {
    fn new(capacity: usize, full_timeout: Duration) -> Self {
        Self {
            entries: Mutex::default(),
            capacity,
            full_timeout,
            status: watch::Sender::new(QueueStatus::default()),
            ready: Notify::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Queue<M>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    fn try_send(
        &self,
        message: M,
        reliable: bool,
        counters: &Counters,
        reserve: usize,
    ) -> Result<SendOutcome, TrySendError<M>> {
        self.try_send_with(message, std::convert::identity, reliable, counters, reserve)
    }

    fn accepts(&self) -> bool {
        let status = *self.status.borrow();
        status.closing.is_none() && !status.overflowed
    }

    /// Apply NET-032 to one message joining `queue`. Call with the lock held.
    fn admit(&self, queue: &Queue<M>, reliable: bool, counters: &Counters, reserve: usize) -> Admission {
        if !reliable && queue.len() > self.capacity / 2 {
            counters.outbound_dropped.fetch_add(1, Ordering::Relaxed);
            return Admission::Drop;
        }
        if queue.len() >= self.capacity.saturating_add(reserve) {
            if reserve != 0 {
                // The rejected publication prevents recovery of this stream. Keep the
                // deadline even if the writer subsequently drains the retained prefix.
                self.status.send_modify(|status| status.overflowed = true);
            }
            return Admission::Full;
        }
        Admission::Queue
    }

    /// Queue an admitted message and start the full timer when it fills the queue. Call with the
    /// lock held; the caller wakes the writer.
    fn push(&self, queue: &mut Queue<M>, message: M) {
        queue.entries.push_back(message);
        if queue.len() == self.capacity {
            self.status.send_if_modified(|status| {
                if status.full_since.is_some() {
                    return false;
                }
                status.full_since = Some(Instant::now());
                true
            });
        }
    }

    /// Queue `message` as `wrap(message)`. A refused message is returned unwrapped.
    fn try_send_with<T>(
        &self,
        message: T,
        wrap: impl FnOnce(T) -> M,
        reliable: bool,
        counters: &Counters,
        reserve: usize,
    ) -> Result<SendOutcome, TrySendError<T>> {
        let mut queue = self.lock();
        if !self.accepts() {
            drop(queue);
            return Err(TrySendError::Closed(Box::new(message)));
        }
        match self.admit(&queue, reliable, counters, reserve) {
            Admission::Drop => return Ok(SendOutcome::Dropped),
            Admission::Full => {
                drop(queue);
                return Err(TrySendError::Full(Box::new(message)));
            }
            Admission::Queue => self.push(&mut queue, wrap(message)),
        }
        drop(queue);
        counters.wakes.fetch_add(1, Ordering::Relaxed);
        self.ready.notify_one();
        Ok(SendOutcome::Queued)
    }

    /// Queue each message as `wrap(message)`, in order, under one lock and with one wake-up
    /// (ENG-094). Each message is admitted as [`Self::try_send_with`] would admit it; at the first
    /// that does not fit, it and all later messages are returned unwrapped, in order.
    fn try_send_batch_with<T>(
        &self,
        messages: impl IntoIterator<Item = T>,
        wrap: impl Fn(T) -> M,
        reliable: impl Fn(&T) -> bool,
        counters: &Counters,
        reserve: usize,
    ) -> Result<BatchSent, BatchError<T>> {
        let mut messages = messages.into_iter();
        let mut queue = self.lock();
        if !self.accepts() {
            drop(queue);
            return Err(BatchError::Closed(messages.collect()));
        }
        let mut queued = 0usize;
        let mut dropped = 0usize;
        let mut full = None;
        for message in messages.by_ref() {
            match self.admit(&queue, reliable(&message), counters, reserve) {
                Admission::Drop => dropped += 1,
                Admission::Full => {
                    full = Some(message);
                    break;
                }
                Admission::Queue => {
                    self.push(&mut queue, wrap(message));
                    queued += 1;
                }
            }
        }
        drop(queue);
        if queued != 0 {
            counters.wakes.fetch_add(1, Ordering::Relaxed);
            self.ready.notify_one();
        }
        match full {
            None => Ok(BatchSent { queued, dropped }),
            Some(first) => Err(BatchError::Full(BatchFull {
                rest: std::iter::once(first).chain(messages).collect(),
                queued,
                dropped,
            })),
        }
    }

    /// Take the first message for a new write. Checks the full timer, and stops it once the
    /// queue is back to half its capacity.
    fn pop(&self) -> Option<M> {
        let mut queue = self.lock();
        if self.status.borrow().closing.is_some() {
            return None;
        }
        let elapsed = self
            .status
            .borrow()
            .full_since
            .is_some_and(|since| since.elapsed() >= self.full_timeout);
        if elapsed {
            self.status
                .send_modify(|status| status.closing = Some(End::timeout(CloseCause::QueueFull)));
            return None;
        }
        let message = queue.entries.pop_front();
        self.recover(&queue);
        message
    }

    /// Take the next queued message to coalesce into the write in progress (ENG-094). It keeps
    /// counting toward the queue until [`Self::release`] says it was written.
    fn borrow_next(&self) -> Option<M> {
        let mut queue = self.lock();
        if self.status.borrow().closing.is_some() {
            return None;
        }
        let message = queue.entries.pop_front()?;
        queue.borrowed = queue.borrowed.saturating_add(1);
        Some(message)
    }

    /// `count` coalesced messages were written: they leave the queue.
    fn release(&self, count: usize) {
        if count == 0 {
            return;
        }
        let mut queue = self.lock();
        queue.borrowed = queue.borrowed.saturating_sub(count);
        self.recover(&queue);
    }

    /// Stop the full timer once the queue is back to half its capacity. Call with the lock held.
    fn recover(&self, queue: &Queue<M>) {
        if queue.len() <= self.capacity / 2 {
            self.status
                .send_if_modified(|status| !status.overflowed && status.full_since.take().is_some());
        }
    }

    // Serialize close initiation with enqueuing and with competing close reasons.
    // The Err value is the close that already won.
    fn begin_close(&self, end: End) -> Result<End, End> {
        let _entries = self.lock();
        if let Some(closing) = self.status.borrow().closing {
            return Err(closing);
        }
        self.status.send_modify(|status| status.closing = Some(end));
        Ok(end)
    }
}

struct Completion<M> {
    outbox: Arc<Outbox<Outgoing<M>>>,
    closed: Option<oneshot::Sender<CloseInfo>>,
    terminal: CloseInfo,
}

impl<M> Completion<M> {
    fn finish(mut self, end: End, peer_disconnect: Option<Disconnect>, goodbye: bool) {
        self.terminal = CloseInfo {
            reason: end.reason,
            peer_disconnect,
            cause: end.cause,
            goodbye,
        };
    }
}

impl<M> Drop for Completion<M> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            tracing::error!("transport connection task panicked");
        }
        let _ = self
            .outbox
            .begin_close(End::silent(self.terminal.reason, self.terminal.cause));
        *self.outbox.lock() = Queue::default();
        if let Some(closed) = self.closed.take() {
            let _ = closed.send(std::mem::take(&mut self.terminal));
        }
    }
}

pub(crate) struct Unsplit<I, O> {
    handle: ConnectionHandle<O>,
    inbound: Inbound<I>,
    install_hook: oneshot::Sender<Hooks>,
}

/// The reader's per-connection hooks, installed before the first frame is read.
pub(crate) struct Hooks {
    pub(crate) pre_decode: Option<PreDecodeHook>,
    pub(crate) extension: Option<ExtensionHook>,
}

/// An outbound queue entry: a typed message or an operator extension frame (VER-007).
enum Outgoing<M> {
    Message(M),
    Extension(ExtensionFrame),
}

impl<M: Message> Outgoing<M> {
    fn control(&self) -> Option<Control> {
        match self {
            Self::Message(message) => message.control(),
            Self::Extension(_) => None,
        }
    }
}

impl<I, O> fmt::Debug for Unsplit<I, O> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Unsplit")
            .field("handle", &self.handle)
            .finish_non_exhaustive()
    }
}

impl<I, O> Unsplit<I, O> {
    pub(crate) fn split(self, hook: Option<PreDecodeHook>) -> (ConnectionHandle<O>, Inbound<I>) {
        self.split_hooks(hook, None)
    }

    pub(crate) fn split_hooks(
        self,
        pre_decode: Option<PreDecodeHook>,
        extension: Option<ExtensionHook>,
    ) -> (ConnectionHandle<O>, Inbound<I>) {
        let _ = self.install_hook.send(Hooks {
            pre_decode,
            extension,
        });
        (self.handle, self.inbound)
    }
}

/// The most a server reads and discards after its `HelloReject` or `Disconnect` before it closes
/// (NET-033, Q-1693), counted from the end of its own half-close: [`CLOSE_DRAIN_TIME`] or
/// [`CLOSE_DRAIN_BYTES`], whichever comes first.
pub const CLOSE_DRAIN_TIME: Duration = Duration::from_secs(1);
/// See [`CLOSE_DRAIN_TIME`]. On TLS the bytes are the decrypted ones the peer's records carried.
pub const CLOSE_DRAIN_BYTES: usize = 64 * 1024;

/// Tell a connection the listener cannot take that it is refused: `Disconnect { other }`, then a
/// half-close. Returns whether the `Disconnect` was written, so the caller drains the peer
/// ([`drain_after_goodbye`]) once it has let go of what the drain must not hold.
pub(crate) async fn reject_server<S: AsyncWrite + Unpin>(
    stream: &mut S,
    config: &ConnectionConfig,
    peer: PeerAddresses,
) -> bool {
    let settings = Settings::default();
    let mut writer = Writer::new(config, &settings, ServerMessage::DIRECTION, peer);
    let disconnect = ServerMessage::from_control(Control::Disconnect(DisconnectReason::Other));
    let sent = timeout(config.disconnect_timeout, async {
        let sent = writer.send(stream, &Outgoing::Message(disconnect)).await.is_ok();
        if sent {
            let _ = stream.shutdown().await;
        }
        sent
    })
    .await;
    sent == Ok(true)
}

/// NET-033, Q-1693: after the server's `HelloReject` or `Disconnect` and its half-close, read and
/// discard what the peer still sends until it closes its side, a read fails, [`CLOSE_DRAIN_BYTES`]
/// were read (`already` of them before the call) or [`CLOSE_DRAIN_TIME`] has passed, so that
/// closing does not reset a connection whose unread bytes would make the peer's stack drop the
/// reason before its client reads it. Returns the bytes read, `already` included. The deadline
/// is fixed when the drain starts: what the peer sends can end the drain sooner, never later.
pub(crate) async fn drain_after_goodbye<R: AsyncRead + Unpin>(io: &mut R, already: usize) -> usize {
    let deadline = Instant::now() + CLOSE_DRAIN_TIME;
    let mut read = already;
    let mut scratch = Vec::new();
    while let Some(want) = CLOSE_DRAIN_BYTES.checked_sub(read).filter(|&left| left > 0) {
        scratch.resize(want.min(8 * 1024), 0);
        match timeout_at(deadline, io.read(&mut scratch)).await {
            Ok(Ok(0) | Err(_)) | Err(_) => break,
            Ok(Ok(count)) => read = read.saturating_add(count),
        }
    }
    read
}

pub(crate) trait IncomingMessage: Message {
    fn disconnect(&self) -> Option<&Disconnect>;
}

impl IncomingMessage for ClientMessage {
    fn disconnect(&self) -> Option<&Disconnect> {
        match self {
            Self::Disconnect(message) => Some(message),
            _ => None,
        }
    }
}

impl IncomingMessage for ServerMessage {
    fn disconnect(&self) -> Option<&Disconnect> {
        match self {
            Self::Disconnect(message) => Some(message),
            _ => None,
        }
    }
}

tokio::task_local! {
    static PEER_DISCONNECT: Cell<Option<Disconnect>>;
}

/// Preserve the terminal control message outside the bounded application queue.
/// The task-local slot is scoped to a single reader future.
struct ReadMessage<M>(M);

impl<M: IncomingMessage> Message for ReadMessage<M> {
    const DIRECTION: cs_proto::Direction = M::DIRECTION;

    fn id(&self) -> u16 {
        self.0.id()
    }

    fn info(id: u16) -> Option<cs_proto::MessageInfo> {
        M::info(id)
    }

    fn encode_into(&self, minor: u16, out: &mut Vec<u8>) -> Result<(), cs_proto::EncodeError> {
        self.0.encode_into(minor, out)
    }

    fn decode(id: u16, body: &[u8], minor: u16) -> Result<Self, cs_proto::DecodeError> {
        M::decode(id, body, minor).map(Self)
    }

    fn control(&self) -> Option<Control> {
        let control = self.0.control();
        if matches!(control, Some(Control::Disconnect(_)))
            && let Some(disconnect) = self.0.disconnect()
        {
            let _ = PEER_DISCONNECT.try_with(|slot| slot.set(Some(disconnect.clone())));
        }
        control
    }

    fn from_control(control: Control) -> Self {
        Self(M::from_control(control))
    }
}

pub(crate) fn start<S, I, O>(
    stream: S,
    config: ConnectionConfig,
    peer: PeerAddresses,
    login_deadline: Option<Instant>,
    admission: [Option<AdmissionPermit>; 2],
    reject_proxy: bool,
) -> Unsplit<I, O>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    I: IncomingMessage,
    O: Message,
{
    let established = Instant::now();
    let (send_inbound, messages) = mpsc::channel(config.inbound_capacity);
    let (send_closed, closed) = oneshot::channel();
    let (install_hook, wait_for_hook) = oneshot::channel();
    let outbox = Arc::new(Outbox::new(config.outbound_capacity, config.queue_full_timeout));
    let settings = Arc::new(Settings::default());
    let handle = ConnectionHandle {
        outbox: outbox.clone(),
        settings: settings.clone(),
    };
    let completion = Completion {
        outbox,
        closed: Some(send_closed),
        terminal: CloseInfo::default(),
    };

    // A panic in the task closes this connection only (ARCH-121): `Completion` ends it.
    tokio::spawn(crate::panics::handled(async move {
        let (read, mut write) = tokio::io::split(stream);
        let mut reader = read::Reader::new(read, &config, &settings, peer, established, reject_proxy);
        let mut writer = Writer::new(&config, &settings, O::DIRECTION, peer);
        let (send_pong, mut pongs) = mpsc::channel(1);
        let receive = PEER_DISCONNECT.scope(Cell::default(), async {
            let end = reader.run(&send_inbound, send_pong, wait_for_hook).await;
            (end, PEER_DISCONNECT.try_with(Cell::take).ok().flatten())
        });
        let (end, peer_disconnect) = tokio::select! {
            biased;
            end = wait_for_close(completion.outbox.status.subscribe()) => (end, None),
            () = wait_for_login(login_deadline, settings.authenticated.subscribe()) => {
                (End::timeout(CloseCause::LoginTimeout), None)
            }
            () = wait_for_full(config.queue_full_timeout, completion.outbox.status.subscribe()) => {
                (End::timeout(CloseCause::QueueFull), None)
            }
            () = send_inbound.closed() => (End::notify(DisconnectReason::Other, CloseCause::ApplicationClosed), None),
            result = receive => result,
            end = writer.run(&mut write, &completion.outbox, &mut pongs, established) => (end, None),
        };
        let end = match completion.outbox.begin_close(end) {
            Ok(end) | Err(end) => end,
        };
        drop(send_inbound);
        let _ = timeout(
            config.disconnect_timeout,
            writer.shutdown(&mut write, &completion.outbox, end),
        )
        .await;
        // NET-033: only the server drains, and only after a goodbye it wrote.
        let drain = writer.said_goodbye && O::DIRECTION == cs_proto::Direction::ServerToClient;
        drop(write);
        // The application learns of the close now; the drain holds only the socket and the
        // admission permits, so a lingering connection still counts against the connection caps
        // (LIM-001, LIM-002) until it is gone.
        completion.finish(end, peer_disconnect, writer.said_goodbye);
        if drain {
            reader.drain().await;
        }
        drop(reader);
        drop(admission);
    }.with_current_subscriber()));

    Unsplit {
        handle,
        inbound: Inbound {
            messages,
            closed: Some(closed),
        },
        install_hook,
    }
}

async fn wait_for_close(mut status: watch::Receiver<QueueStatus>) -> End {
    loop {
        if let Some(reason) = status.borrow_and_update().closing {
            return reason;
        }
        if status.changed().await.is_err() {
            return End::silent(DisconnectReason::Other, CloseCause::Internal);
        }
    }
}

async fn wait_for_login(deadline: Option<Instant>, mut authenticated: watch::Receiver<Option<Instant>>) {
    if let Some(deadline) = deadline {
        loop {
            if let Some(cleared) = *authenticated.borrow_and_update() {
                if cleared <= deadline {
                    break;
                }
                return;
            }
            tokio::select! {
                biased;
                result = authenticated.changed() => {
                    if result.is_err() {
                        return;
                    }
                }
                () = sleep_until(deadline) => return,
            }
        }
    }
    pending().await
}

async fn wait_for_full(limit: Duration, mut status: watch::Receiver<QueueStatus>) {
    loop {
        let since = status.borrow_and_update().full_since;
        if let Some(since) = since {
            tokio::select! {
                biased;
                result = status.changed() => {
                    if result.is_err() {
                        return;
                    }
                }
                () = sleep_until(since + limit) => return,
            }
        } else if status.changed().await.is_err() {
            return;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shutdown {
    Silent,
    Notify,
    Drain,
}

#[derive(Clone, Copy)]
struct End {
    reason: DisconnectReason,
    shutdown: Shutdown,
    cause: CloseCause,
}

impl End {
    fn notify(reason: DisconnectReason, cause: CloseCause) -> Self {
        Self {
            reason,
            shutdown: Shutdown::Notify,
            cause,
        }
    }

    fn silent(reason: DisconnectReason, cause: CloseCause) -> Self {
        Self {
            reason,
            shutdown: Shutdown::Silent,
            cause,
        }
    }

    fn timeout(cause: CloseCause) -> Self {
        Self::notify(DisconnectReason::Timeout, cause)
    }

    fn protocol() -> Self {
        Self::notify(DisconnectReason::ProtocolError, CloseCause::ProtocolError)
    }
}

/// A coalesced write stops taking queued frames once it holds this many bytes (ENG-094): the most
/// plaintext one TLS 1.3 record carries (RFC 8446 §5.1, 2^14 bytes). The frame that reaches the cap
/// is still included, so a write holds at most this plus one frame. TLS cuts a write into records
/// of this size anyway, so stopping after that frame never costs an extra record.
const WRITE_COALESCE_BYTES: usize = 1 << 14;

struct Writer<'a> {
    codec: FrameWriter,
    direction: cs_proto::Direction,
    /// Complete frames of the write in progress; `offset` of them are written.
    bytes: Vec<u8>,
    offset: usize,
    /// Frames in `bytes`, counted as sent once all of `bytes` is written and flushed.
    frames: u64,
    /// Scratch space for a frame coalesced behind others, appended to `bytes` once it is complete.
    frame: Vec<u8>,
    config: &'a ConnectionConfig,
    settings: &'a Settings,
    peer: PeerAddresses,
    /// A `Disconnect` was written in full: the peer has the reason (NET-033).
    said_goodbye: bool,
}

impl<'a> Writer<'a> {
    fn new(
        config: &'a ConnectionConfig,
        settings: &'a Settings,
        direction: cs_proto::Direction,
        peer: PeerAddresses,
    ) -> Self {
        Self {
            codec: FrameWriter::new(direction, config.frame_limits.before_login)
                .with_compression_threshold(config.compression_threshold),
            direction,
            bytes: Vec::new(),
            offset: 0,
            frames: 0,
            frame: Vec::new(),
            config,
            settings,
            peer,
            said_goodbye: false,
        }
    }

    async fn run<W: AsyncWrite + Unpin, O: Message>(
        &mut self,
        io: &mut W,
        outbox: &Outbox<Outgoing<O>>,
        pongs: &mut mpsc::Receiver<u32>,
        established: Instant,
    ) -> End {
        let mut last_sent = established;
        let mut ping_value = 0u32;
        loop {
            let message = if let Ok(value) = pongs.try_recv() {
                Outgoing::Message(O::from_control(Control::Pong(value)))
            } else if let Some(message) = outbox.pop() {
                message
            } else {
                tokio::select! {
                    biased;
                    value = pongs.recv() => match value {
                        Some(value) => Outgoing::Message(O::from_control(Control::Pong(value))),
                        None => return End::silent(DisconnectReason::Other, CloseCause::Internal),
                    },
                    () = outbox.ready.notified() => continue,
                    () = sleep_until(last_sent + self.config.ping_after) => {
                        ping_value = ping_value.wrapping_add(1);
                        Outgoing::Message(O::from_control(Control::Ping(ping_value)))
                    }
                }
            };
            match self.send_batch(io, outbox, message).await {
                Err(end) => return end,
                Ok(Some(reason)) => return End::silent(reason, CloseCause::LocalClose),
                Ok(None) => {}
            }
            last_sent = Instant::now();
        }
    }

    async fn shutdown<W: AsyncWrite + Unpin, O: Message>(
        &mut self,
        io: &mut W,
        outbox: &Outbox<Outgoing<O>>,
        end: End,
    ) {
        if end.shutdown == Shutdown::Silent {
            let _ = io.shutdown().await;
            return;
        }
        // SRV-010A (Q-2454): a connection the server ends gets its goodbye. When draining, the
        // queue has half of `disconnect_timeout`; a reader that has not taken it by then gets the
        // `Disconnect` after the frame being written, in place of the rest of the queue, as a
        // `Notify` close's `Disconnect` never waits for the queue.
        let drain_until = Instant::now() + self.config.disconnect_timeout / 2;
        // Complete any partial write before sending Disconnect. When draining,
        // preserve the in-flight frames even if their first write was blocked.
        if (self.offset != 0 || (end.shutdown == Shutdown::Drain && !self.bytes.is_empty()))
            && self.flush_pending(io).await.is_err()
        {
            return;
        }
        if end.shutdown == Shutdown::Drain {
            loop {
                let message = outbox.lock().entries.pop_front();
                let Some(message) = message else {
                    break;
                };
                match timeout_at(drain_until, self.send(io, &message)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => return,
                    Err(_) => {
                        // The frame cut short is finished; the rest of the queue is not sent.
                        if self.flush_pending(io).await.is_err() {
                            return;
                        }
                        outbox.lock().entries.clear();
                        break;
                    }
                }
                if matches!(message.control(), Some(Control::Disconnect(_))) {
                    self.said_goodbye = true;
                    let _ = io.shutdown().await;
                    return;
                }
            }
        }
        let disconnect = Outgoing::Message(O::from_control(Control::Disconnect(end.reason)));
        if self.send(io, &disconnect).await.is_ok() {
            self.said_goodbye = true;
            let _ = io.shutdown().await;
        }
    }

    /// Write `first` together with the messages already queued behind it (ENG-094): their frames
    /// go into one buffer, in queue order, written with as few writes as the stream takes and one
    /// flush. Coalescing stops when the queue is empty, when the buffer reaches
    /// [`WRITE_COALESCE_BYTES`], or after a Disconnect, whose reason is returned. Frames encoded
    /// before a message that fails to encode are still written, ahead of the close.
    async fn send_batch<W: AsyncWrite + Unpin, O: Message>(
        &mut self,
        io: &mut W,
        outbox: &Outbox<Outgoing<O>>,
        first: Outgoing<O>,
    ) -> Result<Option<DisconnectReason>, End> {
        self.begin();
        let mut borrowed = 0usize;
        let mut message = first;
        let outcome = loop {
            if let Err(end) = self.encode(&message) {
                break Err(end);
            }
            if let Some(Control::Disconnect(reason)) = message.control() {
                break Ok(Some(reason));
            }
            if self.bytes.len() >= WRITE_COALESCE_BYTES {
                break Ok(None);
            }
            let Some(next) = outbox.borrow_next() else {
                break Ok(None);
            };
            borrowed += 1;
            message = next;
        };
        if !self.bytes.is_empty() {
            self.flush_pending(io)
                .await
                .map_err(|_| End::silent(DisconnectReason::Other, CloseCause::WriteError))?;
        }
        outbox.release(borrowed);
        if matches!(outcome, Ok(Some(_))) {
            self.said_goodbye = true;
        }
        outcome
    }

    /// Write one message on its own.
    async fn send<W: AsyncWrite + Unpin, O: Message>(
        &mut self,
        io: &mut W,
        message: &Outgoing<O>,
    ) -> Result<(), End> {
        self.begin();
        self.encode(message)?;
        if self.bytes.is_empty() {
            return Ok(());
        }
        self.flush_pending(io)
            .await
            .map_err(|_| End::silent(DisconnectReason::Other, CloseCause::WriteError))
    }

    fn begin(&mut self) {
        self.bytes.clear();
        self.offset = 0;
        self.frames = 0;
    }

    /// Append the message's complete frame to `bytes`. On failure `bytes` is left as it was: an
    /// operator extension frame that does not fit is dropped and counted; a message that fails to
    /// encode or frame is a protocol error.
    fn encode<O: Message>(&mut self, message: &Outgoing<O>) -> Result<(), End> {
        let limit = self
            .config
            .frame_limits
            .limit(self.direction, self.settings.after_login.load(Ordering::Acquire));
        self.codec.set_limit(limit);
        // The first frame is built in place; later ones in scratch space, as framing needs the
        // header at the start of its buffer.
        let alone = self.bytes.is_empty();
        let out = if alone { &mut self.bytes } else { &mut self.frame };
        out.clear();
        out.resize(FRAME_HEADER_LEN, 0);
        let result = match message {
            Outgoing::Extension(frame) => {
                out.extend_from_slice(frame.body());
                if let Err(error) = self.codec.finish(frame.id(), out) {
                    // An operator's frame must not end the session: drop it and count the drop.
                    tracing::warn!(peer = %self.peer.client, message_id = frame.id(), reason = %error, "outbound extension frame dropped");
                    self.settings
                        .counters
                        .outbound_dropped
                        .fetch_add(1, Ordering::Relaxed);
                    out.clear();
                    return Ok(());
                }
                Ok(())
            }
            Outgoing::Message(message) => {
                let minor = self.settings.minor.load(Ordering::Acquire);
                if let Err(error) = message.encode_into(minor, out) {
                    tracing::warn!(peer = %self.peer.client, message_id = error.id, reason = %error.reason, "outbound message rejected");
                    Err(End::protocol())
                } else if let Err(error) = self.codec.finish(message.id(), out) {
                    tracing::warn!(peer = %self.peer.client, message_id = message.id(), reason = %error, "outbound frame rejected");
                    Err(End::protocol())
                } else {
                    Ok(())
                }
            }
        };
        if result.is_err() {
            out.clear();
            return result;
        }
        if !alone {
            self.bytes.extend_from_slice(&self.frame);
            self.frame.clear();
            self.frame.shrink_to(WRITE_COALESCE_BYTES);
        }
        self.frames += 1;
        Ok(())
    }

    async fn flush_pending(&mut self, io: &mut (impl AsyncWrite + Unpin)) -> std::io::Result<()> {
        while let Some(remaining) = self.bytes.get(self.offset..).filter(|bytes| !bytes.is_empty()) {
            let written = io.write(remaining).await?;
            if written == 0 {
                return Err(std::io::ErrorKind::WriteZero.into());
            }
            self.offset += written;
        }
        io.flush().await?;
        self.settings
            .counters
            .sent
            .fetch_add(self.frames, Ordering::Relaxed);
        self.begin();
        Ok(())
    }
}

#[cfg(test)]
mod tests;
