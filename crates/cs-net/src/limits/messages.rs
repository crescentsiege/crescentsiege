use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use cs_proto::{MessageClass, MessageInfo};

use super::admission::Violation;
use super::clock::{Clock, SystemClock};
use super::config::LimitsConfig;
use super::{nanos, ticks};
use crate::{PreDecodeDecision, PreDecodeHook};

/// The message classes, in the order used by [`RateCounters`].
pub const CLASSES: [MessageClass; 8] = [
    MessageClass::Movement,
    MessageClass::Chat,
    MessageClass::Combat,
    MessageClass::Gm,
    MessageClass::Items,
    MessageClass::Social,
    MessageClass::War,
    MessageClass::Other,
];

/// LIM-011's sliding window for the disconnect threshold.
pub const FLOOD_WINDOW: Duration = Duration::from_secs(10);

/// One token, in the buckets' fixed-point units: refilling `rate` tokens per second
/// adds exactly `rate` units per elapsed nanosecond.
const TOKEN: u128 = 1_000_000_000;
/// Dropped-message counts are reported to the address table at most this often.
const REPORT_INTERVAL: Duration = Duration::from_secs(1);

fn slot(class: MessageClass) -> usize {
    match class {
        MessageClass::Movement => 0,
        MessageClass::Chat => 1,
        MessageClass::Combat => 2,
        MessageClass::Gm => 3,
        MessageClass::Items => 4,
        MessageClass::Social => 5,
        MessageClass::War => 6,
        MessageClass::Other => 7,
    }
}

/// Per-class counters of one connection's limiter, shared with the session layer
/// (for example to answer `ChatFail { rate_limited }`, LIM-013).
#[derive(Debug, Default)]
pub struct RateCounters {
    dropped: [AtomicU64; 8],
}

impl RateCounters {
    /// Messages of the class dropped by its bucket so far. The count only grows.
    pub fn dropped(&self, class: MessageClass) -> u64 {
        self.dropped
            .get(slot(class))
            .map_or(0, |count| count.load(Ordering::Relaxed))
    }

    pub fn total_dropped(&self) -> u64 {
        self.dropped
            .iter()
            .map(|count| count.load(Ordering::Relaxed))
            .fold(0, u64::saturating_add)
    }
}

type Reporter = Box<dyn FnMut(Violation) + Send>;

/// Per-connection token buckets by message class (LIM-011). Run it as a stage of
/// the connection's pre-decode hook. A message within its bucket is accepted; one
/// over it is dropped and counted. A connection that sends more than
/// 5 × (10 × rate + burst) messages of one class, dropped or not, within any 10 s
/// is refused with a protocol error.
///
/// The 10 s window is exact: each class keeps the receive times of the messages in
/// its current window (microsecond resolution), at most its threshold of them.
pub struct MessageLimiter {
    clock: Arc<dyn Clock>,
    epoch: Instant,
    classes: [ClassState; 8],
    costs: Arc<[(u16, u32)]>,
    counters: Arc<RateCounters>,
    reporter: Option<Reporter>,
    unreported_drops: u64,
    last_report: u64,
    flooded: bool,
}

impl fmt::Debug for MessageLimiter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageLimiter")
            .field("counters", &self.counters)
            .field("flooded", &self.flooded)
            .finish_non_exhaustive()
    }
}

struct ClassState {
    /// Capacity and contents in units of `1 / TOKEN` tokens.
    capacity: u128,
    tokens: u128,
    per_sec: u128,
    refilled_at: u64,
    /// Strictly more messages than this in the window disconnect.
    flood_limit: usize,
    /// Receive times in the window, microseconds modulo 2^32, oldest first.
    window: VecDeque<u32>,
    last_seen: Option<u64>,
}

impl ClassState {
    fn new(per_sec: u32, burst: u32, flood_limit: u64) -> Self {
        let capacity = u128::from(burst) * TOKEN;
        Self {
            capacity,
            tokens: capacity,
            per_sec: u128::from(per_sec),
            refilled_at: 0,
            flood_limit: usize::try_from(flood_limit).unwrap_or(usize::MAX),
            window: VecDeque::new(),
            last_seen: None,
        }
    }

    /// Record a message and report whether the class exceeds its threshold.
    fn flooded(&mut self, now: u64) -> bool {
        let window = nanos(FLOOD_WINDOW);
        // Every stored time is within one window of the previous message. After a
        // longer gap, start over, so the 32-bit times never become ambiguous.
        if self
            .last_seen
            .is_none_or(|last| now.saturating_sub(last) >= window)
        {
            self.window.clear();
        }
        self.last_seen = Some(now);
        let now_us = micros(now);
        let window_us = micros(window);
        while self
            .window
            .front()
            .is_some_and(|&seen| now_us.wrapping_sub(seen) >= window_us)
        {
            self.window.pop_front();
        }
        if self.window.len() >= self.flood_limit {
            return true;
        }
        self.window.push_back(now_us);
        false
    }

    fn take(&mut self, now: u64, cost: u32) -> bool {
        let elapsed = u128::from(now.saturating_sub(self.refilled_at));
        self.refilled_at = self.refilled_at.max(now);
        self.tokens = self
            .tokens
            .saturating_add(elapsed.saturating_mul(self.per_sec))
            .min(self.capacity);
        let cost = u128::from(cost) * TOKEN;
        if self.tokens >= cost {
            self.tokens -= cost;
            true
        } else {
            false
        }
    }
}

fn micros(nanos: u64) -> u32 {
    // Truncation is intended: times are compared with wrapping arithmetic.
    #[allow(clippy::cast_possible_truncation)]
    let micros = (nanos / 1000) as u32;
    micros
}

impl MessageLimiter {
    /// A standalone limiter on the system clock that reports to nobody.
    pub fn new(config: &LimitsConfig) -> Self {
        Self::with_clock(config, Arc::new(SystemClock))
    }

    /// A standalone limiter reading time from `clock`.
    pub fn with_clock(config: &LimitsConfig, clock: Arc<dyn Clock>) -> Self {
        let costs = config
            .message_costs
            .iter()
            .map(|(&id, &cost)| (id, cost))
            .collect();
        Self::build(config, clock, costs, None)
    }

    pub(super) fn build(
        config: &LimitsConfig,
        clock: Arc<dyn Clock>,
        costs: Arc<[(u16, u32)]>,
        reporter: Option<Reporter>,
    ) -> Self {
        let classes = CLASSES.map(|class| {
            let rate = config.rate(class);
            ClassState::new(rate.per_sec, rate.burst, rate.flood_limit())
        });
        let epoch = clock.now();
        Self {
            clock,
            epoch,
            classes,
            costs,
            counters: Arc::default(),
            reporter,
            unreported_drops: 0,
            last_report: 0,
            flooded: false,
        }
    }

    /// The connection's drop counters. They stay readable after the limiter is
    /// moved into a hook.
    pub fn counters(&self) -> Arc<RateCounters> {
        self.counters.clone()
    }

    /// The token cost of a message ID: from the cost table, else 1.
    pub fn cost(&self, id: u16) -> u32 {
        self.costs
            .binary_search_by_key(&id, |&(id, _)| id)
            .ok()
            .and_then(|index| self.costs.get(index))
            .map_or(1, |&(_, cost)| cost)
    }

    /// Decide one message, classified by its schema metadata.
    pub fn check(&mut self, id: u16, info: MessageInfo) -> PreDecodeDecision {
        self.check_class(id, info.class)
    }

    /// Decide one operator-extension message (MSG-002, VER-007). LIM-011 counts these as
    /// everything else (Q-1528): they share that bucket, its drops and its flood threshold with
    /// the schema's everything-else messages.
    pub fn check_extension(&mut self, id: u16) -> PreDecodeDecision {
        self.check_class(id, MessageClass::Other)
    }

    fn check_class(&mut self, id: u16, class: MessageClass) -> PreDecodeDecision {
        let now = ticks(self.clock.now(), self.epoch);
        let cost = self.cost(id);
        let index = slot(class);
        let Some(state) = self.classes.get_mut(index) else {
            return PreDecodeDecision::Accept;
        };
        if self.flooded || state.flooded(now) {
            if !self.flooded {
                self.flooded = true;
                self.report(Violation::FloodDisconnect);
                self.flush_drops(now);
            }
            return PreDecodeDecision::ProtocolError;
        }
        if state.take(now, cost) {
            return PreDecodeDecision::Accept;
        }
        if let Some(count) = self.counters.dropped.get(index) {
            count.fetch_add(1, Ordering::Relaxed);
        }
        self.unreported_drops += 1;
        if now.saturating_sub(self.last_report) >= nanos(REPORT_INTERVAL) {
            self.flush_drops(now);
        }
        PreDecodeDecision::Drop
    }

    /// Wrap the limiter as a pre-decode hook. Combine it with other stages using [`chain`].
    pub fn into_hook(mut self) -> PreDecodeHook {
        Box::new(move |id, info| self.check(id, info))
    }

    fn flush_drops(&mut self, now: u64) {
        self.last_report = now;
        if self.unreported_drops > 0 {
            let count = std::mem::take(&mut self.unreported_drops);
            self.report(Violation::MessagesDropped(count));
        }
    }

    fn report(&mut self, violation: Violation) {
        if let Some(reporter) = &mut self.reporter {
            reporter(violation);
        }
    }
}

impl Drop for MessageLimiter {
    fn drop(&mut self) {
        if self.unreported_drops > 0 {
            let count = std::mem::take(&mut self.unreported_drops);
            self.report(Violation::MessagesDropped(count));
        }
    }
}

/// Run pre-decode stages in order. The first decision other than `Accept` wins and
/// later stages do not see the message, so put the rate limiter first if every
/// message must count towards its buckets.
pub fn chain(stages: impl IntoIterator<Item = PreDecodeHook>) -> PreDecodeHook {
    let mut stages: Vec<PreDecodeHook> = stages.into_iter().collect();
    Box::new(move |id, info| {
        for stage in &mut stages {
            match stage(id, info) {
                PreDecodeDecision::Accept => {}
                decision => return decision,
            }
        }
        PreDecodeDecision::Accept
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use cs_proto::{ClientMessage, client_message_info};

    use super::*;
    use crate::limits::{ManualClock, SYMBOL_UPLOAD_ID};

    /// CSS-175: every client message of the NPC, quest and party, clan and social ranges is of
    /// class `social`, except `RoomSay` (chat). The class is one bucket of 5 per second with a
    /// burst of 10 that all those messages share, and `SymbolUpload` takes 10 tokens of it.
    #[test]
    fn css_175_social_ranges_share_one_bucket_of_five_per_second_and_a_symbol_upload_costs_ten() {
        let config = LimitsConfig::default();
        let rate = config.rate(MessageClass::Social);
        assert_eq!((rate.per_sec, rate.burst), (5, 10));

        let social: Vec<_> = ClientMessage::IDS
            .iter()
            .filter(|id| (0x0A00..=0x0CFF).contains(*id))
            .filter_map(|&id| client_message_info(id))
            .collect();
        assert!(social.len() > 60, "{}", social.len());
        let mut chat = Vec::new();
        for info in &social {
            if info.class != MessageClass::Social {
                assert_eq!(info.class, MessageClass::Chat, "{}", info.name);
                chat.push(info.name);
            }
        }
        assert_eq!(chat, ["RoomSay"]);
        let ordinary: Vec<_> = social
            .iter()
            .filter(|info| info.class == MessageClass::Social && info.id != SYMBOL_UPLOAD_ID)
            .collect();
        // One of each range, so the test shows the ranges share the bucket.
        let pick = |range: std::ops::RangeInclusive<u16>| {
            **ordinary
                .iter()
                .find(|info| range.contains(&info.id))
                .unwrap_or_else(|| panic!("no social message in {range:?}"))
        };
        let mixed = [
            pick(0x0A00..=0x0AFF),
            pick(0x0B00..=0x0BFF),
            pick(0x0C00..=0x0CFF),
        ];

        let clock = ManualClock::new();
        let mut limiter = MessageLimiter::with_clock(&config, Arc::new(clock.clone()));
        let dropped = limiter.counters();
        let drops = || dropped.dropped[slot(MessageClass::Social)].load(Ordering::Relaxed);
        // The burst: ten messages, whichever of the three ranges they come from.
        for index in 0..10 {
            let info = mixed[index % 3];
            assert_eq!(
                limiter.check(info.id, info),
                PreDecodeDecision::Accept,
                "{}",
                info.name
            );
        }
        // The eleventh is dropped and counted, whichever range it is from.
        for info in mixed {
            assert_eq!(
                limiter.check(info.id, info),
                PreDecodeDecision::Drop,
                "{}",
                info.name
            );
        }
        assert_eq!(drops(), 3);
        // The room line is in the chat class: the empty social bucket does not stop it.
        let say = *social.iter().find(|info| info.name == "RoomSay").unwrap();
        assert_eq!(limiter.check(say.id, say), PreDecodeDecision::Accept);

        // Five tokens come back each second.
        clock.advance(Duration::from_secs(1));
        for _ in 0..5 {
            assert_eq!(limiter.check(mixed[0].id, mixed[0]), PreDecodeDecision::Accept);
        }
        assert_eq!(limiter.check(mixed[1].id, mixed[1]), PreDecodeDecision::Drop);

        // A symbol upload costs the whole burst: a full bucket takes one, and nothing after it.
        let upload = client_message_info(SYMBOL_UPLOAD_ID).unwrap();
        assert_eq!(upload.name, "SymbolUpload");
        assert_eq!(limiter.cost(SYMBOL_UPLOAD_ID), 10);
        assert_eq!(limiter.cost(mixed[0].id), 1);
        clock.advance(Duration::from_secs(1));
        assert_eq!(
            limiter.check(upload.id, upload),
            PreDecodeDecision::Drop,
            "five tokens are not enough for an upload"
        );
        clock.advance(Duration::from_secs(2));
        assert_eq!(limiter.check(upload.id, upload), PreDecodeDecision::Accept);
        assert_eq!(limiter.check(mixed[2].id, mixed[2]), PreDecodeDecision::Drop);
        assert_eq!(drops(), 6);
    }

    type Reports = Arc<std::sync::Mutex<Vec<Violation>>>;

    /// A chat limiter on a manual clock whose reports `seen` collects, as an address's limits do.
    fn reporting(seen: &Reports) -> (MessageLimiter, ManualClock) {
        let clock = ManualClock::new();
        let record = seen.clone();
        let limiter = MessageLimiter::build(
            &LimitsConfig::default(),
            Arc::new(clock.clone()),
            Arc::from([]),
            Some(Box::new(move |violation| record.lock().unwrap().push(violation))),
        );
        (limiter, clock)
    }

    /// The number of `count` chat messages the limiter drops.
    fn chat_drops(limiter: &mut MessageLimiter, count: usize) -> usize {
        (0..count)
            .filter(|_| limiter.check_class(0x7FF0, MessageClass::Chat) == PreDecodeDecision::Drop)
            .count()
    }

    /// LIM-011 with LIM-020: dropped messages are reported for the connection's address with
    /// their count, at most once a second; the drops not yet reported are reported when the
    /// limiter ends, and a limiter that dropped nothing reports nothing.
    #[test]
    fn lim_020_drops_are_reported_with_their_count_at_most_once_a_second_and_at_the_end() {
        let seen = Reports::default();
        let (mut limiter, clock) = reporting(&seen);
        // The burst of 5 passes; the 3 after it are dropped and wait for the next report.
        assert_eq!(chat_drops(&mut limiter, 8), 3);
        assert!(seen.lock().unwrap().is_empty());
        // A second on, 2 tokens are back; the drop after them reports all 4.
        clock.advance(Duration::from_secs(1));
        assert_eq!(chat_drops(&mut limiter, 3), 1);
        assert_eq!(*seen.lock().unwrap(), [Violation::MessagesDropped(4)]);
        // Within the second the next drops wait again, and the limiter's end reports them.
        clock.advance(Duration::from_millis(400));
        assert_eq!(chat_drops(&mut limiter, 2), 2);
        assert_eq!(seen.lock().unwrap().len(), 1);
        let debug = format!("{limiter:?}");
        assert!(debug.starts_with("MessageLimiter {"), "{debug}");
        assert!(debug.contains("flooded: false"), "{debug}");
        drop(limiter);
        assert_eq!(
            *seen.lock().unwrap(),
            [Violation::MessagesDropped(4), Violation::MessagesDropped(2)]
        );

        let quiet = Reports::default();
        let (mut limiter, _clock) = reporting(&quiet);
        assert_eq!(chat_drops(&mut limiter, 5), 0);
        drop(limiter);
        assert!(quiet.lock().unwrap().is_empty());
    }

    /// LIM-011 with LIM-020: past the 10 s threshold the connection is refused; the flood is
    /// reported, then the drops not yet reported, and nothing more when the limiter ends.
    #[test]
    fn lim_020_a_flood_reports_the_disconnect_then_the_unreported_drops() {
        let seen = Reports::default();
        let (mut limiter, _clock) = reporting(&seen);
        let threshold = LimitsConfig::default().rate(MessageClass::Chat).flood_limit();
        let mut dropped: u64 = 0;
        let refused = loop {
            match limiter.check_class(0x7FF0, MessageClass::Chat) {
                PreDecodeDecision::Drop => dropped += 1,
                PreDecodeDecision::Accept => {}
                PreDecodeDecision::ProtocolError => break dropped,
            }
            assert!(dropped <= threshold, "no flood after {dropped} drops");
        };
        assert_eq!(
            refused,
            threshold - 5,
            "everything after the burst of 5 was dropped"
        );
        assert!(format!("{limiter:?}").contains("flooded: true"));
        assert_eq!(
            limiter.check_class(0x7FF0, MessageClass::Movement),
            PreDecodeDecision::ProtocolError,
            "a flooded connection refuses every class"
        );
        drop(limiter);
        assert_eq!(
            *seen.lock().unwrap(),
            [Violation::FloodDisconnect, Violation::MessagesDropped(refused)]
        );
    }
}
