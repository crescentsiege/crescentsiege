use std::sync::{Arc, atomic::Ordering};

use cs_proto::MoveInput;
use tokio::sync::mpsc;

use super::simulation::TickClock;

/// The sending half belongs to one world session and cannot fill other sessions' queues.
pub(crate) struct MoveReports {
    send: mpsc::Sender<MoveInput>,
    clock: Arc<TickClock>,
}

pub(super) struct MoveInbox {
    receive: mpsc::Receiver<MoveInput>,
}

impl MoveReports {
    pub(super) fn channel(cap: usize, clock: Arc<TickClock>) -> (Self, MoveInbox) {
        // Leave room for a burst to exceed the per-tick cap without sharing any capacity.
        let (send, receive) = mpsc::channel(cap.saturating_mul(2));
        (Self { send, clock }, MoveInbox { receive })
    }

    pub(crate) fn send(&self, input: MoveInput) {
        if let Err(mpsc::error::TrySendError::Full(_)) = self.send.try_send(input) {
            self.clock.input_overflow.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl MoveInbox {
    pub(super) fn batch(&mut self, cap: usize, clock: &TickClock) -> Vec<MoveInput> {
        let pending = self.receive.len();
        let mut reports = Vec::with_capacity(pending.min(cap));
        for index in 0..pending {
            let Ok(report) = self.receive.try_recv() else {
                break;
            };
            if index < cap {
                reports.push(report);
            } else {
                clock.dropped_inputs.fetch_add(1, Ordering::Relaxed);
            }
        }
        reports
    }

    pub(super) fn discard(&mut self) {
        for _ in 0..self.receive.len() {
            let _ = self.receive.try_recv();
        }
    }

    pub(super) fn close(&mut self) {
        self.receive.close();
        self.discard();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_proto::MoveMode;

    #[test]
    fn lim_012_a_flood_cannot_fill_another_session_queue() {
        let clock = Arc::new(TickClock::default());
        let (flood, mut flooded) = MoveReports::channel(2, clock.clone());
        let (peer, mut independent) = MoveReports::channel(2, clock.clone());
        let report = |seq| MoveInput {
            seq,
            tick: 0,
            position: [0.0; 3],
            heading: 0.0,
            mode: MoveMode::Stop,
            speed: None,
        };
        for seq in 0..1_000 {
            flood.send(report(seq));
        }
        peer.send(report(42));

        assert_eq!(clock.input_overflow.load(Ordering::Relaxed), 996);
        assert_eq!(clock.dropped_inputs.load(Ordering::Relaxed), 0);
        assert_eq!(
            flooded
                .batch(2, &clock)
                .iter()
                .map(|input| input.seq)
                .collect::<Vec<_>>(),
            [0, 1]
        );
        assert_eq!(
            independent
                .batch(2, &clock)
                .iter()
                .map(|input| input.seq)
                .collect::<Vec<_>>(),
            [42]
        );
        assert_eq!(clock.dropped_inputs.load(Ordering::Relaxed), 2);
        assert!(flooded.batch(2, &clock).is_empty());
    }

    /// ARCH-082, LIM-012: a tick applies at most the configured number of a player's inputs, in
    /// arrival order; the rest of what arrived before that tick is dropped and counted, and
    /// the next tick starts a new count.
    #[test]
    fn arch_082_lim_012_a_tick_applies_at_most_the_cap_and_counts_the_dropped_inputs() {
        let cap = cs_net::limits::LimitsConfig::default().max_inputs_per_tick as usize;
        assert_eq!(cap, 4);
        let clock = Arc::new(TickClock::default());
        let (reports, mut inbox) = MoveReports::channel(cap, clock.clone());
        let report = |seq| MoveInput {
            seq,
            tick: 0,
            position: [0.0; 3],
            heading: 0.0,
            mode: MoveMode::Walk,
            speed: None,
        };
        let seqs = |batch: Vec<MoveInput>| batch.iter().map(|input| input.seq).collect::<Vec<_>>();

        // Up to the cap, everything is applied at the tick boundary and nothing is counted.
        for seq in 0..4 {
            reports.send(report(seq));
        }
        assert_eq!(seqs(inbox.batch(cap, &clock)), [0, 1, 2, 3]);
        assert_eq!(clock.dropped_inputs.load(Ordering::Relaxed), 0);

        // Seven inputs before one tick: the first four apply, three are dropped and counted.
        for seq in 10..17 {
            reports.send(report(seq));
        }
        assert_eq!(seqs(inbox.batch(cap, &clock)), [10, 11, 12, 13]);
        assert_eq!(clock.dropped_inputs.load(Ordering::Relaxed), 3);
        assert_eq!(clock.input_overflow.load(Ordering::Relaxed), 0);

        // The dropped inputs are gone: the next tick sees only what arrived after.
        assert!(inbox.batch(cap, &clock).is_empty());
        reports.send(report(20));
        assert_eq!(seqs(inbox.batch(cap, &clock)), [20]);
        assert_eq!(clock.dropped_inputs.load(Ordering::Relaxed), 3);

        // A lower configured cap applies fewer.
        for seq in 30..33 {
            reports.send(report(seq));
        }
        assert_eq!(seqs(inbox.batch(1, &clock)), [30]);
        assert_eq!(clock.dropped_inputs.load(Ordering::Relaxed), 5);
    }
}
