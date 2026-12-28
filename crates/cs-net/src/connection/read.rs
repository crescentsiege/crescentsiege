use std::collections::HashMap;
use std::fmt;
use std::net::IpAddr;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::Ordering;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant as StdInstant};

use cs_platform::crash::catch_panic;
use cs_proto::{Frame, FrameReader, WireError};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, timeout, timeout_at};

use crate::message::{Control, Message};
use crate::{
    ConnectionConfig, DisconnectReason, ExtensionFrame, ExtensionHook, PeerAddresses, PreDecodeDecision,
    PreDecodeHook,
};

use super::{CloseCause, End, Hooks, Settings};

pub(super) struct Reader<'a, R> {
    io: BufReader<R>,
    config: &'a ConnectionConfig,
    settings: &'a Settings,
    peer: PeerAddresses,
    first_deadline: Option<Instant>,
    last_received: Instant,
    reject_proxy: bool,
}

impl<'a, R: AsyncRead + Unpin> Reader<'a, R> {
    pub(super) fn new(
        io: R,
        config: &'a ConnectionConfig,
        settings: &'a Settings,
        peer: PeerAddresses,
        established: Instant,
        reject_proxy: bool,
    ) -> Self {
        Self {
            io: BufReader::new(io),
            config,
            settings,
            peer,
            first_deadline: Some(established + config.first_message_timeout),
            last_received: established,
            reject_proxy,
        }
    }

    pub(super) async fn run<I: Message>(
        &mut self,
        inbound: &mpsc::Sender<I>,
        pongs: mpsc::Sender<u32>,
        install: oneshot::Receiver<Hooks>,
    ) -> End {
        let Hooks {
            pre_decode: mut hook,
            mut extension,
        } = match timeout_at(self.deadline(), install).await {
            Ok(Ok(hooks)) => hooks,
            Ok(Err(_)) => return End::notify(DisconnectReason::Other, CloseCause::ApplicationClosed),
            Err(_) => return self.timed_out(),
        };
        let mut codec = FrameReader::new(I::DIRECTION, self.config.frame_limits.before_login);
        loop {
            let message = match self.next::<I>(&mut codec, &mut hook, &mut extension).await {
                Ok(message) => message,
                Err(end) => return end,
            };
            let Some(message) = message else {
                continue;
            };
            self.last_received = Instant::now();
            self.settings.counters.received.fetch_add(1, Ordering::Relaxed);
            self.first_deadline = None;
            match message.control() {
                Some(Control::Ping(value)) => match timeout_at(self.deadline(), pongs.send(value)).await {
                    Ok(Ok(())) => (),
                    Ok(Err(_)) => return End::silent(DisconnectReason::Other, CloseCause::Internal),
                    Err(_) => return self.timed_out(),
                },
                Some(Control::Pong(_)) => {}
                Some(Control::Disconnect(reason)) => return End::silent(reason, CloseCause::PeerDisconnect),
                None => {
                    if let Err(end) = self.deliver(inbound, message).await {
                        return end;
                    }
                }
            }
        }
    }

    /// NET-033: after the server's goodbye, discard what the peer still sends, the bytes already
    /// read ahead of the frame reader included ([`super::drain_after_goodbye`]).
    pub(super) async fn drain(&mut self) -> usize {
        let buffered = self.io.buffer().len();
        self.io.consume(buffered);
        super::drain_after_goodbye(&mut self.io, buffered).await
    }

    async fn deliver<I>(&mut self, inbound: &mpsc::Sender<I>, message: I) -> Result<(), End> {
        let waiting = Instant::now();
        let result = timeout(self.config.application_stall_timeout, inbound.send(message)).await;
        // The peer could have sent a complete frame while we were blocked on the
        // application. Resume the network clock when we can read again.
        self.last_received += waiting.elapsed();
        match result {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(End::notify(
                DisconnectReason::Other,
                CloseCause::ApplicationClosed,
            )),
            Err(_) => {
                tracing::warn!(peer = %self.peer.client, "application stalled");
                Err(End::notify(
                    DisconnectReason::Other,
                    CloseCause::ApplicationStalled,
                ))
            }
        }
    }

    async fn next<I: Message>(
        &mut self,
        codec: &mut FrameReader,
        hook: &mut Option<PreDecodeHook>,
        extension: &mut Option<ExtensionHook>,
    ) -> Result<Option<I>, End> {
        let mut length = [0; 4];
        match self.read_bytes(&mut length).await? {
            0 => return Err(End::silent(DisconnectReason::Other, CloseCause::PeerClosed)),
            4 => (),
            _ => return Err(self.invalid(None, "truncated frame length")),
        }
        let check_proxy =
            std::mem::take(&mut self.reject_proxy) && crate::proxy::SIGNATURE.starts_with(&length);
        let limit = self
            .config
            .frame_limits
            .limit(I::DIRECTION, self.settings.after_login.load(Ordering::Acquire));
        codec
            .set_limit(limit)
            .map_err(|error| self.invalid(None, error))?;
        let declared = u32::from_le_bytes(length) as usize;
        // The frame codec can reject the length without waiting for the ID or body.
        // Include an ID when the socket read already supplied it.
        let buffered_id = self
            .io
            .buffer()
            .first_chunk::<3>()
            .filter(|_| declared >= 3)
            .map(|[_, low, high]| u16::from_le_bytes([*low, *high]));
        codec
            .read(&mut length.as_slice())
            .map_err(|error| self.malformed(buffered_id, error))?;

        let mut metadata = [0; 3];
        if self.read_bytes(&mut metadata).await? != metadata.len() {
            return Err(self.invalid(None, "truncated frame header"));
        }
        let [_, low, high] = metadata;
        let id = u16::from_le_bytes([low, high]);

        // A PROXY header is ordinarily rejected by the frame size check above.
        // For a dev listener with a very large limit check the full signature, keeping
        // any extra bytes for the codec if it was the prefix of a normal frame.
        let mut lookahead = [0; 5];
        let mut prefix = &[][..];
        if check_proxy && crate::proxy::SIGNATURE.get(4..7) == Some(&metadata) {
            if self.read_bytes(&mut lookahead).await? != lookahead.len() {
                return Err(self.invalid(Some(id), "truncated frame body"));
            }
            if crate::proxy::SIGNATURE.ends_with(&lookahead) {
                return Err(self.malformed(Some(id), "PROXY v2 preface from an unlisted peer"));
            }
            prefix = &lookahead;
        }

        let frame = codec
            .read(&mut metadata.as_slice())
            .map_err(|error| self.malformed(Some(id), error))?;
        let info = match (I::info(id), extension.as_mut()) {
            (Some(info), _) => info,
            (None, Some(extension)) if crate::is_extension_id(id) => {
                let frame = match frame {
                    Some(frame) => frame,
                    None => self.read_body(codec, id, prefix).await?,
                };
                return self.extension_frame(extension, frame);
            }
            (None, _) => return Err(self.malformed(Some(id), WireError::UnknownMessage)),
        };
        let minor = self.settings.minor.load(Ordering::Acquire);
        if let Some(hook) = hook {
            match catch_panic(AssertUnwindSafe(|| hook(id, info))) {
                Ok(PreDecodeDecision::Accept) => {}
                Ok(PreDecodeDecision::Drop) => {
                    self.skip(declared - metadata.len() - prefix.len(), id).await?;
                    if frame.is_none() {
                        *codec = FrameReader::new(I::DIRECTION, limit);
                    }
                    self.settings
                        .counters
                        .pre_decode_dropped
                        .fetch_add(1, Ordering::Relaxed);
                    return Ok(None);
                }
                Ok(PreDecodeDecision::ProtocolError) => return Err(self.invalid(Some(id), "pre-decode hook")),
                Err(_) => {
                    tracing::error!(peer = %self.peer.client, message_id = id, "pre-decode hook panicked");
                    return Err(End::notify(DisconnectReason::Other, CloseCause::HookPanicked));
                }
            }
        }
        let frame = match frame {
            Some(frame) => frame,
            None => self.read_body(codec, id, prefix).await?,
        };
        I::decode(frame.id, &frame.body, minor)
            .map(Some)
            .map_err(|error| self.malformed(Some(error.id), error.reason))
    }

    /// Offer an operator extension frame (VER-007) to the session's hook.
    fn extension_frame<I>(&mut self, hook: &mut ExtensionHook, frame: Frame) -> Result<Option<I>, End> {
        let id = frame.id;
        let Some(extension) = ExtensionFrame::new(id, frame.body) else {
            return Err(self.malformed(Some(id), WireError::UnknownMessage));
        };
        match catch_panic(AssertUnwindSafe(|| hook(extension))) {
            Ok(PreDecodeDecision::Accept) => {
                // A frame the session took counts as traffic for liveness (NET-030).
                self.last_received = Instant::now();
                self.settings.counters.received.fetch_add(1, Ordering::Relaxed);
                self.first_deadline = None;
            }
            Ok(PreDecodeDecision::Drop) => {
                self.settings
                    .counters
                    .pre_decode_dropped
                    .fetch_add(1, Ordering::Relaxed);
            }
            Ok(PreDecodeDecision::ProtocolError) => return Err(self.invalid(Some(id), "extension hook")),
            Err(_) => {
                tracing::error!(peer = %self.peer.client, message_id = id, "extension hook panicked");
                return Err(End::notify(DisconnectReason::Other, CloseCause::HookPanicked));
            }
        }
        Ok(None)
    }

    async fn read_body(&mut self, codec: &mut FrameReader, id: u16, mut prefix: &[u8]) -> Result<Frame, End> {
        if !prefix.is_empty()
            && let Some(frame) = codec
                .read(&mut prefix)
                .map_err(|error| self.malformed(Some(id), error))?
        {
            return Ok(frame);
        }
        loop {
            if !self.fill().await? {
                return Err(self.invalid(Some(id), "truncated frame body"));
            }
            let mut bytes = self.io.buffer();
            let available = bytes.len();
            let frame = codec
                .read(&mut bytes)
                .map_err(|error| self.malformed(Some(id), error))?;
            self.io.consume(available - bytes.len());
            if let Some(frame) = frame {
                return Ok(frame);
            }
        }
    }

    async fn skip(&mut self, mut remaining: usize, id: u16) -> Result<(), End> {
        while remaining != 0 {
            if !self.fill().await? {
                return Err(self.invalid(Some(id), "truncated frame body"));
            }
            let count = remaining.min(self.io.buffer().len());
            self.io.consume(count);
            remaining -= count;
        }
        Ok(())
    }

    async fn read_bytes(&mut self, bytes: &mut [u8]) -> Result<usize, End> {
        let mut filled = 0;
        while filled < bytes.len() && self.fill().await? {
            let buffered = self.io.buffer();
            let count = (bytes.len() - filled).min(buffered.len());
            let target = bytes.get_mut(filled..filled + count).ok_or_else(End::protocol)?;
            let source = buffered.get(..count).ok_or_else(End::protocol)?;
            target.copy_from_slice(source);
            self.io.consume(count);
            filled += count;
        }
        Ok(filled)
    }

    async fn fill(&mut self) -> Result<bool, End> {
        let deadline = self.deadline();
        if Instant::now() >= deadline {
            return Err(self.timed_out());
        }
        if !self.io.buffer().is_empty() {
            return Ok(true);
        }
        match timeout_at(deadline, self.io.fill_buf()).await {
            Ok(Ok([])) => Ok(false),
            Ok(Ok(_)) => Ok(true),
            Ok(Err(_)) => Err(End::silent(DisconnectReason::Other, CloseCause::ReadError)),
            Err(_) => Err(self.timed_out()),
        }
    }

    fn deadline(&self) -> Instant {
        let idle = self.last_received + self.config.idle_timeout;
        self.first_deadline.map_or(idle, |first| first.min(idle))
    }

    /// The close at [`Self::deadline`]: the first-message time when it came first (NET-031),
    /// otherwise the idle time (NET-030).
    fn timed_out(&self) -> End {
        let idle = self.last_received + self.config.idle_timeout;
        End::timeout(match self.first_deadline {
            Some(first) if first <= idle => CloseCause::FirstMessageTimeout,
            _ => CloseCause::IdleTimeout,
        })
    }

    /// A frame over the limit or one that does not decode: clients never send one, so the peer's
    /// client address takes a strike (LIM-004) before the connection closes as [`Self::invalid`].
    fn malformed(&self, id: Option<u16>, reason: impl fmt::Display) -> End {
        if let Some(hook) = &self.config.on_malformed_frame
            && catch_panic(AssertUnwindSafe(|| hook(self.peer))).is_err()
        {
            tracing::error!(peer = %self.peer.client, "malformed frame hook panicked");
        }
        self.invalid(id, reason)
    }

    fn invalid(&self, id: Option<u16>, reason: impl fmt::Display) -> End {
        let admitted = REJECT_LOG
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .admit(self.peer.client.ip(), StdInstant::now());
        if let Some(suppressed) = admitted {
            tracing::warn!(peer = %self.peer.client, message_id = ?id, reason = %reason, suppressed, "inbound frame rejected");
        }
        End::protocol()
    }
}

/// At most one "inbound frame rejected" line per peer address per interval (LIM-020).
const REJECT_LOG_INTERVAL: Duration = Duration::from_secs(60);
/// Addresses tracked individually; the rest share one line per interval.
const REJECT_LOG_ADDRESSES: usize = 4096;

static REJECT_LOG: LazyLock<Mutex<RejectLog>> = LazyLock::new(Mutex::default);

#[derive(Debug, Default)]
struct RejectLog {
    /// Per address: when it may log again, and lines suppressed since its last line.
    addresses: HashMap<IpAddr, (StdInstant, u64)>,
    /// The shared slot for addresses beyond the cap.
    overflow: Option<(StdInstant, u64)>,
    next_sweep: Option<StdInstant>,
}

impl RejectLog {
    /// Whether the address may log now; if so, the number of lines suppressed since
    /// its last one.
    fn admit(&mut self, ip: IpAddr, now: StdInstant) -> Option<u64> {
        if !self.addresses.contains_key(&ip)
            && self.addresses.len() >= REJECT_LOG_ADDRESSES
            && self.next_sweep.is_none_or(|next| now >= next)
        {
            // Forget addresses whose interval is over. Their suppressed counts are lost.
            self.addresses.retain(|_, (next, _)| now < *next);
            self.next_sweep = Some(now + Duration::from_secs(1));
        }
        let slot = if self.addresses.contains_key(&ip) || self.addresses.len() < REJECT_LOG_ADDRESSES {
            self.addresses.entry(ip).or_insert((now, 0))
        } else {
            self.overflow.get_or_insert((now, 0))
        };
        if now >= slot.0 {
            slot.0 = now + REJECT_LOG_INTERVAL;
            Some(std::mem::take(&mut slot.1))
        } else {
            slot.1 += 1;
            None
        }
    }
}

#[cfg(test)]
mod reject_log_tests {
    use super::*;

    #[test]
    fn one_line_per_address_per_interval_with_a_bounded_table() {
        let mut log = RejectLog::default();
        let start = StdInstant::now();
        let ip = |n: u32| IpAddr::from(n.to_be_bytes());
        assert_eq!(log.admit(ip(1), start), Some(0));
        assert_eq!(log.admit(ip(1), start), None);
        assert_eq!(log.admit(ip(1), start + Duration::from_secs(59)), None);
        assert_eq!(log.admit(ip(2), start), Some(0));
        assert_eq!(log.admit(ip(1), start + REJECT_LOG_INTERVAL), Some(2));
        // Beyond the cap, new addresses share one line per interval.
        for n in 3..=u32::try_from(REJECT_LOG_ADDRESSES).unwrap_or(u32::MAX) {
            assert_eq!(log.admit(ip(n), start), Some(0));
        }
        assert_eq!(log.addresses.len(), REJECT_LOG_ADDRESSES);
        assert_eq!(log.admit(ip(100_000), start), Some(0));
        assert_eq!(log.admit(ip(100_001), start), None);
        assert_eq!(log.addresses.len(), REJECT_LOG_ADDRESSES);
        // Once intervals end, the table makes room again.
        let later = start + REJECT_LOG_INTERVAL * 3;
        assert_eq!(log.admit(ip(100_002), later), Some(0));
        assert_eq!(log.addresses.len(), 1);
    }
}
