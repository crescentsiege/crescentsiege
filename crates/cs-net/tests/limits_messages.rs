//! LIM-011 token buckets per message class on an injected clock (T-LIM-02, bucket half).
#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use cs_net::PreDecodeDecision::{self, Accept, Drop, ProtocolError};
use cs_net::PreDecodeHook;
use cs_net::limits::{CLASSES, LimitsConfig, ManualClock, MessageLimiter, SYMBOL_UPLOAD_ID, chain};
use cs_proto::{MessageClass, MessageInfo};

const PLAIN_ID: u16 = 0x7FF0;

fn info(id: u16, class: MessageClass) -> MessageInfo {
    MessageInfo {
        id,
        name: "Synthetic",
        states: &[],
        reliable: true,
        class,
        since: 0,
        max_body_len: 0,
    }
}

fn new_limiter(config: &LimitsConfig) -> (MessageLimiter, ManualClock) {
    let clock = ManualClock::new();
    (MessageLimiter::with_clock(config, Arc::new(clock.clone())), clock)
}

fn send(limiter: &mut MessageLimiter, class: MessageClass, count: u64) -> Vec<PreDecodeDecision> {
    (0..count)
        .map(|_| limiter.check(PLAIN_ID, info(PLAIN_ID, class)))
        .collect()
}

/// The time in which a class refills exactly one token, rounded up to a nanosecond.
fn one_token(per_sec: u32) -> Duration {
    Duration::from_nanos(1_000_000_000u64.div_ceil(u64::from(per_sec)))
}

#[test]
fn spec_defaults_for_every_class() {
    let config = LimitsConfig::default();
    let expected = [
        (MessageClass::Movement, 20, 40),
        (MessageClass::Chat, 2, 5),
        (MessageClass::Combat, 10, 20),
        (MessageClass::Gm, 5, 5),
        (MessageClass::Items, 10, 20),
        (MessageClass::Social, 5, 10),
        (MessageClass::War, 5, 10),
        (MessageClass::Other, 30, 60),
    ];
    for (class, per_sec, burst) in expected {
        let rate = config.rate(class);
        assert_eq!((rate.per_sec, rate.burst), (per_sec, burst), "{class:?}");
        assert_eq!(
            rate.flood_limit(),
            5 * (10 * u64::from(per_sec) + u64::from(burst))
        );
    }
    assert_eq!(config.message_costs.get(&SYMBOL_UPLOAD_ID), Some(&10));
}

#[test]
fn t_lim_02_each_class_drops_excess_over_burst_and_counts_it() {
    let config = LimitsConfig::default();
    for class in CLASSES {
        let (mut limiter, _clock) = new_limiter(&config);
        let counters = limiter.counters();
        let rate = config.rate(class);
        let burst = u64::from(rate.burst);
        let decisions = send(&mut limiter, class, burst + 3);
        assert!(
            decisions[..burst as usize].iter().all(|&d| d == Accept),
            "{class:?}"
        );
        assert!(
            decisions[burst as usize..].iter().all(|&d| d == Drop),
            "{class:?}"
        );
        assert_eq!(counters.dropped(class), 3, "{class:?}");
        assert_eq!(counters.total_dropped(), 3, "{class:?}");
        // The other classes have their own full buckets.
        for other in CLASSES.into_iter().filter(|&other| other != class) {
            assert_eq!(send(&mut limiter, other, 1), [Accept], "{class:?} then {other:?}");
            assert_eq!(counters.dropped(other), 0);
        }
    }
}

#[test]
fn t_lim_02_each_class_refills_at_its_rate_up_to_its_burst() {
    let config = LimitsConfig::default();
    for class in CLASSES {
        let (mut limiter, clock) = new_limiter(&config);
        let rate = config.rate(class);
        let burst = u64::from(rate.burst);
        send(&mut limiter, class, burst);
        assert_eq!(send(&mut limiter, class, 1), [Drop], "{class:?}");

        // Just under one token's time refills nothing; exactly one token's time refills one.
        let token = one_token(rate.per_sec);
        clock.advance(token - Duration::from_nanos(2));
        assert_eq!(send(&mut limiter, class, 1), [Drop], "{class:?}");
        clock.advance(Duration::from_nanos(2));
        assert_eq!(send(&mut limiter, class, 2), [Accept, Drop], "{class:?}");

        // One second refills `rate` tokens.
        clock.advance(Duration::from_secs(1));
        let decisions = send(&mut limiter, class, u64::from(rate.per_sec) + 1);
        assert_eq!(
            decisions.iter().filter(|&&d| d == Accept).count(),
            rate.per_sec as usize,
            "{class:?}"
        );
        assert_eq!(decisions.last(), Some(&Drop));

        // A long pause refills only up to the burst. Wait out the flood window too.
        clock.advance(Duration::from_secs(3600));
        let decisions = send(&mut limiter, class, burst + 1);
        assert_eq!(
            decisions.iter().filter(|&&d| d == Accept).count() as u64,
            burst,
            "{class:?}"
        );
    }
}

#[test]
fn t_lim_02_each_class_disconnects_beyond_its_10_s_threshold() {
    let config = LimitsConfig::default();
    for class in CLASSES {
        let limit = config.rate(class).flood_limit();

        // Exactly the threshold within 10 s is allowed; one more, 1 µs before the
        // first message leaves the window, disconnects.
        let (mut limiter, clock) = new_limiter(&config);
        let counters = limiter.counters();
        let decisions = send(&mut limiter, class, limit);
        assert!(!decisions.contains(&ProtocolError), "{class:?}");
        assert_eq!(
            counters.dropped(class),
            limit - u64::from(config.rate(class).burst)
        );
        clock.advance(Duration::from_secs(10) - Duration::from_micros(1));
        assert_eq!(send(&mut limiter, class, 1), [ProtocolError], "{class:?}");
        // The connection is closed; anything else it sends is refused too.
        assert_eq!(send(&mut limiter, class, 1), [ProtocolError], "{class:?}");
        let other = if class == MessageClass::Other {
            MessageClass::Chat
        } else {
            MessageClass::Other
        };
        assert_eq!(send(&mut limiter, other, 1), [ProtocolError], "{class:?}");

        // At exactly 10 s the first messages have left the window: the window slides.
        let (mut limiter, clock) = new_limiter(&config);
        send(&mut limiter, class, limit);
        clock.advance(Duration::from_secs(10));
        let decisions = send(&mut limiter, class, limit);
        assert!(!decisions.contains(&ProtocolError), "{class:?}");
        assert_eq!(send(&mut limiter, class, 1), [ProtocolError], "{class:?}");

        // Spread over two windows, twice the threshold never disconnects.
        let (mut limiter, clock) = new_limiter(&config);
        for _ in 0..4 {
            assert!(
                !send(&mut limiter, class, limit / 2).contains(&ProtocolError),
                "{class:?}"
            );
            clock.advance(Duration::from_secs(5));
        }
    }
}

#[test]
fn t_lim_02_threshold_counts_messages_of_the_class_only() {
    let config = LimitsConfig::default();
    let (mut limiter, _clock) = new_limiter(&config);
    // Every class at its own threshold: no class's messages count against another's.
    for class in CLASSES {
        let decisions = send(&mut limiter, class, config.rate(class).flood_limit());
        assert!(!decisions.contains(&ProtocolError), "{class:?}");
    }
    assert_eq!(send(&mut limiter, MessageClass::War, 1), [ProtocolError]);
}

#[test]
fn t_lim_02_message_costs_come_from_the_table() {
    let mut config = LimitsConfig::default();
    config.message_costs.insert(PLAIN_ID, 3);
    let (mut limiter, clock) = new_limiter(&config);
    assert_eq!(limiter.cost(SYMBOL_UPLOAD_ID), 10);
    assert_eq!(limiter.cost(PLAIN_ID), 3);
    assert_eq!(limiter.cost(PLAIN_ID + 1), 1);

    // A SymbolUpload empties the social bucket (burst 10); two seconds at 5/s refill it.
    let upload = info(SYMBOL_UPLOAD_ID, MessageClass::Social);
    assert_eq!(limiter.check(SYMBOL_UPLOAD_ID, upload), Accept);
    assert_eq!(limiter.check(SYMBOL_UPLOAD_ID, upload), Drop);
    assert_eq!(
        limiter.check(PLAIN_ID + 1, info(PLAIN_ID + 1, MessageClass::Social)),
        Drop
    );
    clock.advance(Duration::from_millis(1999));
    assert_eq!(limiter.check(SYMBOL_UPLOAD_ID, upload), Drop);
    clock.advance(Duration::from_millis(1));
    assert_eq!(limiter.check(SYMBOL_UPLOAD_ID, upload), Accept);

    // A cost-3 chat message fits once in the chat burst of 5.
    let chat = info(PLAIN_ID, MessageClass::Chat);
    assert_eq!(limiter.check(PLAIN_ID, chat), Accept);
    assert_eq!(limiter.check(PLAIN_ID, chat), Drop);
    assert_eq!(
        limiter.check(PLAIN_ID + 1, info(PLAIN_ID + 1, MessageClass::Chat)),
        Accept
    );
    assert_eq!(limiter.counters().dropped(MessageClass::Chat), 1);
    assert_eq!(limiter.counters().dropped(MessageClass::Social), 3);
}

#[test]
fn t_lim_02_threshold_counts_messages_not_tokens() {
    let config = LimitsConfig::default();
    let (mut limiter, _clock) = new_limiter(&config);
    let upload = info(SYMBOL_UPLOAD_ID, MessageClass::Social);
    let limit = config.rate(MessageClass::Social).flood_limit();
    for _ in 0..limit {
        assert_ne!(limiter.check(SYMBOL_UPLOAD_ID, upload), ProtocolError);
    }
    assert_eq!(limiter.check(SYMBOL_UPLOAD_ID, upload), ProtocolError);
}

#[test]
fn limiter_composes_with_other_pre_decode_stages() {
    let config = LimitsConfig {
        rate_gm_burst: 1,
        ..LimitsConfig::default()
    };
    let (limiter, _clock) = new_limiter(&config);
    let counters = limiter.counters();
    let later = Arc::new(AtomicUsize::new(0));
    let seen = later.clone();
    let mut hook = chain([
        limiter.into_hook(),
        Box::new(move |id, _| {
            seen.fetch_add(1, Ordering::Relaxed);
            if id == PLAIN_ID { Accept } else { Drop }
        }) as PreDecodeHook,
    ]);
    let gm = info(PLAIN_ID, MessageClass::Gm);
    assert_eq!(hook(PLAIN_ID, gm), Accept);
    // The limiter drops the second; the later stage does not see it.
    assert_eq!(hook(PLAIN_ID, gm), Drop);
    assert_eq!(later.load(Ordering::Relaxed), 1);
    // The later stage can drop what the limiter accepts.
    assert_eq!(hook(PLAIN_ID + 1, info(PLAIN_ID + 1, MessageClass::Other)), Drop);
    assert_eq!(later.load(Ordering::Relaxed), 2);
    assert_eq!(counters.dropped(MessageClass::Gm), 1);
    assert_eq!(counters.dropped(MessageClass::Other), 0);
    assert_eq!(chain(Vec::<PreDecodeHook>::new())(PLAIN_ID, gm), Accept);
}

/// Q-1528: LIM-011 counts operator-extension messages (MSG-002, VER-007) as everything else
/// (30 per second, burst 60). A burst of them meets the same drops and flood threshold as
/// a burst of an everything-else message, and the two kinds spend one bucket.
#[test]
fn t_lim_02_extension_messages_are_limited_exactly_as_everything_else() {
    let config = LimitsConfig::default();
    let rate = config.rate(MessageClass::Other);
    assert_eq!((rate.per_sec, rate.burst), (30, 60));
    assert_eq!(rate.flood_limit(), 1800);
    let other = info(PLAIN_ID, MessageClass::Other);
    let (mut typed, clock) = new_limiter(&config);
    let mut extension = MessageLimiter::with_clock(&config, Arc::new(clock.clone()));
    let mut mixed = MessageLimiter::with_clock(&config, Arc::new(clock.clone()));
    let mut decide = |index: u64| {
        let expected = typed.check(PLAIN_ID, other);
        assert_eq!(extension.check_extension(0x7000), expected, "message {index}");
        let interleaved = if index.is_multiple_of(2) {
            mixed.check(PLAIN_ID, other)
        } else {
            mixed.check_extension(0x7fff)
        };
        assert_eq!(interleaved, expected, "message {index}");
        expected
    };
    // The burst passes and the next is dropped; a second refills 30 tokens.
    let mut decisions: Vec<_> = (0..61).map(&mut decide).collect();
    clock.advance(Duration::from_secs(1));
    // 1800 messages within 10 s are allowed, dropped or not; the 1801st disconnects.
    decisions.extend((61..1802).map(&mut decide));
    let mut expected = vec![Accept; 60];
    expected.push(Drop);
    expected.extend([Accept; 30]);
    expected.extend([Drop; 1709]);
    expected.extend([ProtocolError; 2]);
    assert_eq!(decisions, expected);
    for limiter in [&typed, &extension, &mixed] {
        assert_eq!(limiter.counters().dropped(MessageClass::Other), 1710);
        assert_eq!(limiter.counters().total_dropped(), 1710);
    }
}
