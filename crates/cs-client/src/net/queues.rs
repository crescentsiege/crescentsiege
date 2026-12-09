//! The network thread's queues, round-trip pings and backlog warning (ENG-090, ENG-091, ENG-093, ENG-095).
//!
//! Each decision is a plain function of explicit instants, so tests step the clock by hand. The runtime thread
//! and the frame thread share these structures behind locks; neither waits on the other while holding one.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// Bytes in a mebibyte, for the `*_mib` keys.
pub const MIB: usize = 1024 * 1024;

/// The frame bytes of a `Ping` or `Pong`: the frame header and a `u32` body.
pub(crate) const PING_FRAME_BYTES: usize = cs_proto::FRAME_HEADER_LEN + 4;

/// The backlog warning is logged at most once per this interval (ENG-093).
pub(crate) const BACKLOG_WARN_EVERY: Duration = Duration::from_secs(60);

/// Round-trip pings run this far ahead of the transport's own idle `Ping` (NET-030), so that every `Pong` the
/// client counts answers one of its round-trip pings.
pub(crate) const RTT_PING_LEAD: Duration = Duration::from_secs(1);

/// A refused round-trip ping is tried again after this long.
pub(crate) const PING_RETRY: Duration = Duration::from_millis(100);

/// Round-trip pings that may wait for their `Pong` at once; older ones are forgotten.
const RTT_OUTSTANDING_MAX: usize = 64;

/// Network-thread settings from the `engine.*` configuration keys (ENG-140).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetConfig {
    /// `engine.rtt_interval`: the longest gap between round-trip pings while connected (ENG-090).
    pub rtt_interval: Duration,
    /// `engine.recv_queue_max`: messages and connection events in the receive queue (ENG-091).
    pub recv_queue_max: usize,
    /// `engine.recv_queue_mib`, in bytes: frame bytes in the receive queue (ENG-091).
    pub recv_queue_bytes: usize,
    /// `engine.backlog_warn_s`: the oldest queued message's wait that counts as a backlog (ENG-093).
    pub backlog_warn: Duration,
    /// `engine.send_queue_mib`, in bytes: frame bytes in the outbound queue (ENG-095).
    pub send_queue_bytes: usize,
    /// `engine.send_stall_s`: how long the outbound queue may stay full before the connection closes (ENG-095).
    pub send_stall: Duration,
}

impl Default for NetConfig {
    /// The ENG-140 defaults.
    fn default() -> Self {
        Self {
            rtt_interval: Duration::from_secs(5),
            recv_queue_max: 4096,
            recv_queue_bytes: 16 * MIB,
            backlog_warn: Duration::from_secs(2),
            send_queue_bytes: MIB,
            send_stall: Duration::from_secs(5),
        }
    }
}

/// Network statistics of one connection (ENG-121, network group).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NetStats {
    /// Messages and connection events in the receive queue.
    pub recv_depth: usize,
    /// Frame bytes in the receive queue.
    pub recv_bytes: usize,
    /// How long the oldest queued message has waited.
    pub oldest_age: Option<Duration>,
    /// Whether the oldest queued message has waited longer than `engine.backlog_warn_s` (ENG-093).
    pub backlog: bool,
    /// Frame bytes in the outbound queue, including messages the transport has not yet written.
    pub send_bytes: usize,
    /// The last round-trip time measured.
    pub rtt_last: Option<Duration>,
    /// The mean of the round-trip times measured on this connection.
    pub rtt_mean: Option<Duration>,
}

/// A frame's bytes for a body of `body` bytes, uncompressed.
pub(crate) fn frame_bytes(body: usize) -> usize {
    cs_proto::FRAME_HEADER_LEN.saturating_add(body)
}

#[derive(Debug)]
struct Queued<T> {
    item: T,
    bytes: usize,
    at: Instant,
}

/// The receive queue from the network thread to the frame thread (ENG-091): first in, first out, bounded in
/// messages and in frame bytes. A full queue refuses the entry, which the network thread holds while it stops
/// reading the socket; nothing is dropped or reordered.
#[derive(Debug)]
pub(crate) struct RecvQueue<T> {
    entries: VecDeque<Queued<T>>,
    bytes: usize,
    max_messages: usize,
    max_bytes: usize,
    closed: bool,
}

impl<T> RecvQueue<T> {
    pub(crate) fn new(config: &NetConfig) -> Self {
        Self {
            entries: VecDeque::new(),
            bytes: 0,
            max_messages: config.recv_queue_max.max(1),
            max_bytes: config.recv_queue_bytes,
            closed: false,
        }
    }

    /// Whether an entry of `bytes` frame bytes fits. An empty queue takes any one entry, so a frame larger than
    /// the byte bound still passes, alone.
    pub(crate) fn fits(&self, bytes: usize) -> bool {
        self.entries.is_empty()
            || (self.entries.len() < self.max_messages && self.bytes.saturating_add(bytes) <= self.max_bytes)
    }

    /// Queue `item` at `now`, or give it back when it does not fit.
    pub(crate) fn push(&mut self, item: T, bytes: usize, now: Instant) -> Result<(), T> {
        if !self.fits(bytes) {
            return Err(item);
        }
        self.bytes = self.bytes.saturating_add(bytes);
        self.entries.push_back(Queued { item, bytes, at: now });
        Ok(())
    }

    /// The oldest entry and how long it waited.
    pub(crate) fn pop(&mut self, now: Instant) -> Option<(T, Duration)> {
        let entry = self.entries.pop_front()?;
        self.bytes = self.bytes.saturating_sub(entry.bytes);
        Some((entry.item, now.saturating_duration_since(entry.at)))
    }

    /// How long the oldest entry has waited (ENG-093).
    pub(crate) fn oldest_age(&self, now: Instant) -> Option<Duration> {
        self.entries
            .front()
            .map(|entry| now.saturating_duration_since(entry.at))
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    /// The network thread has finished with this connection: nothing more will be queued.
    pub(crate) fn close(&mut self) {
        self.closed = true;
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed
    }
}

/// What the transport did with one message of a batch handed to it (ENG-094).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Forward {
    /// Queued for writing.
    Queued,
    /// Not queued and not to be retried: refused for its state, dropped, or the connection is closing.
    Discarded,
}

/// The transport's answer to a batch (ENG-094): what became of each message it took, in order, and the messages
/// its queue had no room for, from the first that did not fit to the end of the batch, in order. Those go back to
/// the front of the outbound queue, to be handed over first next time.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Handed<T> {
    pub taken: Vec<Forward>,
    pub rest: Vec<T>,
}

#[derive(Debug, Clone, Copy)]
struct Full {
    since: Instant,
    /// The smallest message refused since `since`.
    needed: usize,
}

/// The outbound queue (ENG-095): frame bytes from the frame thread until the transport has written them, bounded
/// by `engine.send_queue_mib`. Messages wait here, then in the transport's own queue; both count.
#[derive(Debug)]
pub(crate) struct SendQueue<T> {
    waiting: VecDeque<(T, usize)>,
    /// The sizes of the messages the transport holds, oldest first.
    handed: VecDeque<usize>,
    bytes: usize,
    max_bytes: usize,
    full: Option<Full>,
}

impl<T> SendQueue<T> {
    pub(crate) fn new(config: &NetConfig) -> Self {
        Self {
            waiting: VecDeque::new(),
            handed: VecDeque::new(),
            bytes: 0,
            max_bytes: config.send_queue_bytes,
            full: None,
        }
    }

    /// An empty queue takes any one message, so one larger than the bound still passes, alone.
    fn fits(&self, bytes: usize) -> bool {
        self.bytes == 0 || self.bytes.saturating_add(bytes) <= self.max_bytes
    }

    /// Queue a message from the frame thread at `now`. One that does not fit is given back, and the queue counts
    /// as full from the first refusal until a message of that size fits again.
    pub(crate) fn offer(&mut self, item: T, bytes: usize, now: Instant) -> Result<(), T> {
        if !self.fits(bytes) {
            let full = self.full.get_or_insert(Full {
                since: now,
                needed: bytes,
            });
            full.needed = full.needed.min(bytes);
            return Err(item);
        }
        self.full = None;
        self.bytes = self.bytes.saturating_add(bytes);
        self.waiting.push_back((item, bytes));
        Ok(())
    }

    /// Hand every waiting message to the transport in one batch, in order (ENG-094). The messages it took leave
    /// the waiting line: a queued one still counts until written, a discarded one frees its bytes at once. The
    /// rest it gives back stay at the front, in order, with their bytes still counted (ENG-095).
    pub(crate) fn forward(&mut self, send: impl FnOnce(Vec<T>) -> Handed<T>) {
        if self.waiting.is_empty() {
            return;
        }
        let (batch, sizes): (Vec<T>, Vec<usize>) = self.waiting.drain(..).unzip();
        let Handed { taken, rest } = send(batch);
        debug_assert_eq!(taken.len().saturating_add(rest.len()), sizes.len());
        let mut sizes = sizes.into_iter();
        for (outcome, bytes) in taken.into_iter().zip(sizes.by_ref()) {
            match outcome {
                Forward::Queued => self.handed.push_back(bytes),
                Forward::Discarded => self.bytes = self.bytes.saturating_sub(bytes),
            }
        }
        // The rest are the batch's last messages; anything unaccounted for is gone.
        let lost = sizes.len().saturating_sub(rest.len());
        for bytes in sizes.by_ref().take(lost) {
            self.bytes = self.bytes.saturating_sub(bytes);
        }
        self.waiting.extend(rest.into_iter().zip(sizes));
    }

    /// The network thread queued a message of its own (a round-trip `Ping`) in the transport.
    pub(crate) fn handed_own(&mut self, bytes: usize) {
        self.bytes = self.bytes.saturating_add(bytes);
        self.handed.push_back(bytes);
    }

    /// The transport still holds `queued` messages; the others it was handed have been written.
    pub(crate) fn written(&mut self, queued: usize) {
        while self.handed.len() > queued {
            let Some(bytes) = self.handed.pop_front() else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(bytes);
        }
    }

    /// Whether the queue has stayed full for `stall` at `now` (ENG-095). A queue that can take the refused
    /// message again is no longer full.
    pub(crate) fn stalled(&mut self, now: Instant, stall: Duration) -> bool {
        let Some(full) = self.full else { return false };
        if self.fits(full.needed) {
            self.full = None;
            return false;
        }
        now.saturating_duration_since(full.since) >= stall
    }

    /// Whether the network thread must look at the queue again soon: messages wait, the transport has some
    /// not yet written, or the queue is full.
    pub(crate) fn is_busy(&self) -> bool {
        !self.waiting.is_empty() || !self.handed.is_empty() || self.full.is_some()
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }
}

/// The interval of the round-trip pings: `engine.rtt_interval`, or less so that they always come before the
/// transport's idle `Ping` after `ping_after` (NET-030). More often still meets "at least every" (ENG-090).
pub(crate) fn rtt_period(rtt_interval: Duration, ping_after: Duration) -> Duration {
    let before_idle = ping_after.saturating_sub(RTT_PING_LEAD);
    if before_idle.is_zero() {
        rtt_interval
    } else {
        rtt_interval.min(before_idle)
    }
}

/// When the next round-trip `Ping` is due, and its value (ENG-090).
#[derive(Debug)]
pub(crate) struct PingSchedule {
    period: Duration,
    next: Instant,
    value: u32,
}

impl PingSchedule {
    /// The first ping is due one period after `connected`.
    pub(crate) fn new(period: Duration, connected: Instant) -> Self {
        Self {
            period,
            next: connected + period,
            value: 0,
        }
    }

    pub(crate) fn next_due(&self) -> Instant {
        self.next
    }

    /// The value for the next ping.
    pub(crate) fn value(&self) -> u32 {
        self.value.wrapping_add(1)
    }

    /// The ping was queued at `now`.
    pub(crate) fn sent(&mut self, now: Instant) {
        self.value = self.value.wrapping_add(1);
        self.next = now + self.period;
    }

    /// The transport refused the ping at `now`; try again shortly.
    pub(crate) fn refused(&mut self, now: Instant) {
        self.next = now + PING_RETRY.min(self.period);
    }
}

/// Round-trip times from the client's pings and the server's `Pong`s, which come back in order (NET-030).
#[derive(Debug, Default)]
pub(crate) struct RttProbe {
    outstanding: VecDeque<Instant>,
    /// `Pong`s still to come for pings forgotten when too many were outstanding.
    skip: usize,
    last: Option<Duration>,
    total: Duration,
    samples: u32,
}

impl RttProbe {
    /// A round-trip ping was queued at `now`.
    pub(crate) fn sent(&mut self, now: Instant) {
        if self.outstanding.len() >= RTT_OUTSTANDING_MAX {
            self.outstanding.pop_front();
            self.skip += 1;
        }
        self.outstanding.push_back(now);
    }

    /// A `Pong` arrived at `now`: the round-trip time of the oldest outstanding ping, if any.
    pub(crate) fn pong(&mut self, now: Instant) -> Option<Duration> {
        if self.skip > 0 {
            self.skip -= 1;
            return None;
        }
        let sent = self.outstanding.pop_front()?;
        let rtt = now.saturating_duration_since(sent);
        self.last = Some(rtt);
        self.total = self.total.saturating_add(rtt);
        self.samples = self.samples.saturating_add(1);
        Some(rtt)
    }

    pub(crate) fn last(&self) -> Option<Duration> {
        self.last
    }

    pub(crate) fn mean(&self) -> Option<Duration> {
        (self.samples > 0).then(|| self.total / self.samples)
    }
}

/// The backlog warning (ENG-093): when the oldest queued message has waited longer than `engine.backlog_warn_s`,
/// at most once per [`BACKLOG_WARN_EVERY`].
#[derive(Debug)]
pub(crate) struct BacklogWarning {
    after: Duration,
    last: Option<Instant>,
    suppressed: u64,
}

impl BacklogWarning {
    pub(crate) fn new(after: Duration) -> Self {
        Self {
            after,
            last: None,
            suppressed: 0,
        }
    }

    pub(crate) fn is_backlog(&self, age: Duration) -> bool {
        age > self.after
    }

    /// Whether to log a warning at `now` for a message that waited `age`; if so, the number of warnings
    /// suppressed since the last one.
    pub(crate) fn check(&mut self, age: Duration, now: Instant) -> Option<u64> {
        if !self.is_backlog(age) {
            return None;
        }
        if self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < BACKLOG_WARN_EVERY)
        {
            self.suppressed += 1;
            return None;
        }
        self.last = Some(now);
        Some(std::mem::take(&mut self.suppressed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> NetConfig {
        NetConfig {
            recv_queue_max: 3,
            recv_queue_bytes: 100,
            send_queue_bytes: 100,
            ..NetConfig::default()
        }
    }

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    /// ENG-140: the defaults of the network keys.
    #[test]
    fn eng_140_net_config_defaults() {
        let config = NetConfig::default();
        assert_eq!(config.rtt_interval, Duration::from_secs(5));
        assert_eq!(config.recv_queue_max, 4096);
        assert_eq!(config.recv_queue_bytes, 16 * 1024 * 1024);
        assert_eq!(config.backlog_warn, Duration::from_secs(2));
        assert_eq!(config.send_queue_bytes, 1024 * 1024);
        assert_eq!(config.send_stall, Duration::from_secs(5));
    }

    /// ENG-091: the receive queue keeps arrival order and refuses an entry past either bound, giving it back
    /// unchanged; space frees as the frame thread takes entries.
    #[test]
    fn eng_091_receive_queue_is_bounded_in_messages_and_bytes_and_keeps_order() {
        let start = Instant::now();
        let mut queue = RecvQueue::new(&config());
        assert_eq!(queue.push(1, 10, start), Ok(()));
        assert_eq!(queue.push(2, 10, start), Ok(()));
        assert_eq!(queue.push(3, 10, start), Ok(()));
        // The message bound.
        assert_eq!(queue.push(4, 10, start), Err(4));
        assert_eq!((queue.len(), queue.bytes()), (3, 30));
        assert_eq!(queue.pop(start).map(|(item, _)| item), Some(1));
        assert_eq!(queue.push(4, 70, start), Ok(()));
        assert_eq!(queue.bytes(), 90);
        // The byte bound, with a message slot free.
        assert_eq!(queue.pop(start).map(|(item, _)| item), Some(2));
        assert_eq!(queue.push(5, 21, start), Err(5));
        assert_eq!(queue.push(5, 20, start), Ok(()));
        assert_eq!(queue.bytes(), 100);
        let order: Vec<_> = std::iter::from_fn(|| queue.pop(start).map(|(item, _)| item)).collect();
        assert_eq!(order, [3, 4, 5]);
        assert_eq!(queue.bytes(), 0);
    }

    /// ENG-091: a frame larger than the byte bound passes alone, so it can never block the queue for good.
    #[test]
    fn eng_091_one_frame_over_the_byte_bound_passes_alone() {
        let start = Instant::now();
        let mut queue = RecvQueue::new(&config());
        assert_eq!(queue.push("big", 500, start), Ok(()));
        assert_eq!(queue.push("small", 1, start), Err("small"));
        assert_eq!(queue.pop(start).map(|(item, _)| item), Some("big"));
        assert_eq!(queue.push("small", 1, start), Ok(()));
    }

    /// ENG-093: the queue reports the oldest entry's age, and each entry's wait when taken.
    #[test]
    fn eng_093_oldest_age_and_wait() {
        let start = Instant::now();
        let mut queue = RecvQueue::new(&config());
        assert_eq!(queue.oldest_age(start), None);
        queue.push('a', 1, start).unwrap();
        queue.push('b', 1, start + ms(500)).unwrap();
        assert_eq!(queue.oldest_age(start + ms(2500)), Some(ms(2500)));
        assert_eq!(queue.pop(start + ms(2500)), Some(('a', ms(2500))));
        assert_eq!(queue.oldest_age(start + ms(2500)), Some(ms(2000)));
        assert_eq!(queue.pop(start + ms(3000)), Some(('b', ms(2500))));
        assert_eq!(queue.oldest_age(start + ms(3000)), None);
    }

    /// ENG-093: a wait longer than `backlog_warn_s` warns at most once per minute, counting the rest.
    #[test]
    fn eng_093_backlog_warning_is_rate_limited_to_once_per_minute() {
        let start = Instant::now();
        let mut warning = BacklogWarning::new(Duration::from_secs(2));
        assert_eq!(
            warning.check(Duration::from_secs(2), start),
            None,
            "not longer than"
        );
        assert!(!warning.is_backlog(Duration::from_secs(2)));
        assert!(warning.is_backlog(ms(2001)));
        assert_eq!(warning.check(ms(2001), start), Some(0));
        assert_eq!(
            warning.check(Duration::from_secs(9), start + Duration::from_secs(1)),
            None
        );
        assert_eq!(
            warning.check(Duration::from_secs(9), start + Duration::from_secs(59)),
            None
        );
        assert_eq!(
            warning.check(Duration::from_secs(1), start + Duration::from_secs(59)),
            None
        );
        assert_eq!(
            warning.check(Duration::from_secs(3), start + Duration::from_secs(60)),
            Some(2)
        );
        assert_eq!(
            warning.check(Duration::from_secs(3), start + Duration::from_secs(61)),
            None
        );
    }

    /// ENG-095: the outbound queue counts frame bytes until the transport writes them, hands messages over in
    /// order, and keeps a message the transport could not take at the front.
    #[test]
    fn eng_095_outbound_queue_counts_bytes_until_written() {
        let start = Instant::now();
        let mut queue = SendQueue::new(&config());
        for (item, bytes) in [(1, 30), (2, 30), (3, 30)] {
            queue.offer(item, bytes, start).unwrap();
        }
        assert_eq!(queue.offer(4, 20, start), Err(4));
        let mut sent = Vec::new();
        queue.forward(|mut batch| {
            let rest = batch.split_off(2);
            sent.extend(batch);
            Handed {
                taken: vec![Forward::Queued; 2],
                rest,
            }
        });
        assert_eq!(sent, [1, 2]);
        // Handed but not written: still counted.
        assert_eq!(queue.bytes(), 90);
        assert_eq!(queue.offer(4, 20, start), Err(4));
        queue.written(1);
        assert_eq!(queue.bytes(), 60);
        queue.forward(|batch| {
            let taken = vec![Forward::Discarded; batch.len()];
            sent.extend(batch);
            Handed {
                taken,
                rest: Vec::new(),
            }
        });
        assert_eq!(sent, [1, 2, 3]);
        assert_eq!(queue.bytes(), 30);
        queue.handed_own(PING_FRAME_BYTES);
        assert_eq!(queue.bytes(), 30 + PING_FRAME_BYTES);
        queue.written(0);
        assert_eq!(queue.bytes(), 0);
        assert!(!queue.stalled(start, Duration::from_secs(5)), "room again");
        assert!(!queue.is_busy());
        // An empty queue takes one message over the bound.
        assert_eq!(queue.offer(5, 1000, start), Ok(()));
    }

    /// ENG-095: a queue that stays full for `send_stall_s` is stalled; one that can take the refused message again
    /// in time is not.
    #[test]
    fn eng_095_full_outbound_queue_stalls_after_send_stall_s() {
        let stall = Duration::from_secs(5);
        let start = Instant::now();
        let mut queue = SendQueue::new(&config());
        queue.offer('a', 60, start).unwrap();
        queue.offer('b', 40, start).unwrap();
        queue.forward(|batch| Handed {
            taken: vec![Forward::Queued; batch.len()],
            rest: Vec::new(),
        });
        assert!(
            !queue.stalled(start + Duration::from_secs(60), stall),
            "not full yet"
        );
        assert_eq!(queue.offer('c', 50, start), Err('c'));
        assert_eq!(queue.offer('d', 30, start + ms(100)), Err('d'));
        assert!(queue.is_busy());
        assert!(!queue.stalled(start + ms(4999), stall));
        assert!(queue.stalled(start + Duration::from_secs(5), stall));

        // The transport writes 'a': the smallest refused message would fit again, so the queue is not full.
        queue.written(1);
        assert!(!queue.stalled(start + Duration::from_secs(6), stall));
        queue.offer('c', 50, start + Duration::from_secs(6)).unwrap();
        assert_eq!(queue.offer('d', 30, start + Duration::from_secs(6)), Err('d'));
        assert!(!queue.stalled(start + Duration::from_secs(10), stall));
        assert!(queue.stalled(start + Duration::from_secs(11), stall));
    }

    /// ENG-090: round-trip pings come every `rtt_interval`, ahead of the transport's idle ping.
    #[test]
    fn eng_090_rtt_ping_is_due_every_rtt_interval() {
        let ping_after = Duration::from_secs(10);
        assert_eq!(
            rtt_period(Duration::from_secs(5), ping_after),
            Duration::from_secs(5)
        );
        assert_eq!(
            rtt_period(Duration::from_secs(1), ping_after),
            Duration::from_secs(1)
        );
        assert_eq!(
            rtt_period(Duration::from_secs(10), ping_after),
            Duration::from_secs(9)
        );
        assert_eq!(
            rtt_period(Duration::from_secs(3), ms(500)),
            Duration::from_secs(3)
        );

        let start = Instant::now();
        let mut schedule = PingSchedule::new(Duration::from_secs(5), start);
        assert_eq!(schedule.next_due(), start + Duration::from_secs(5));
        assert_eq!(schedule.value(), 1);
        schedule.sent(start + Duration::from_secs(5));
        assert_eq!(schedule.value(), 2);
        assert_eq!(schedule.next_due(), start + Duration::from_secs(10));
        schedule.refused(start + Duration::from_secs(10));
        assert_eq!(schedule.value(), 2);
        assert_eq!(schedule.next_due(), start + Duration::from_secs(10) + PING_RETRY);
    }

    /// ENG-090: each `Pong` measures the oldest outstanding ping; the statistic keeps the last and the mean.
    #[test]
    fn eng_090_rtt_from_pings_and_pongs_in_order() {
        let start = Instant::now();
        let mut probe = RttProbe::default();
        assert_eq!(probe.pong(start), None, "a Pong for no ping is ignored");
        assert_eq!((probe.last(), probe.mean()), (None, None));
        probe.sent(start);
        probe.sent(start + ms(100));
        assert_eq!(probe.pong(start + ms(40)), Some(ms(40)));
        assert_eq!(probe.pong(start + ms(180)), Some(ms(80)));
        assert_eq!(probe.last(), Some(ms(80)));
        assert_eq!(probe.mean(), Some(ms(60)));

        // Past the outstanding cap the oldest ping is forgotten and its Pong skipped, keeping the pairing.
        let mut probe = RttProbe::default();
        for n in 0..=RTT_OUTSTANDING_MAX as u64 {
            probe.sent(start + ms(n));
        }
        assert_eq!(probe.pong(start + ms(1000)), None);
        assert_eq!(probe.pong(start + ms(1000)), Some(ms(999)));
    }
}
