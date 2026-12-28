use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use cs_proto::MoveInput;
use tokio::sync::mpsc;

use super::simulation::TickClock;

/// The sending half belongs to one world session and cannot fill other sessions' queues.
///
/// ARCH-082 (Q-2329): each report carries the number of the session's ordered requests sent
/// before it (its epoch). A request whose check or effect depends on position or movement is
/// followed by a fence (`fence`), which the zone handles after the request: until then a report
/// sent after the request waits, so neither the tick nor the request applies it early.
pub(crate) struct MoveReports {
    send: mpsc::Sender<(u64, MoveInput)>,
    clock: Arc<TickClock>,
    epoch: AtomicU64,
}

pub(super) struct MoveInbox {
    receive: mpsc::Receiver<(u64, MoveInput)>,
    /// A report taken from the channel that was sent after a request the zone has not handled.
    held: Option<(u64, MoveInput)>,
    /// The last fence handled: reports of this epoch or earlier were sent before every handled
    /// request.
    handled: u64,
    /// Reports applied before requests since the last tick: they count against the tick's cap.
    early: usize,
}

/// Which reports a batch takes, and against which cap (ARCH-082, Q-2329).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Batch {
    /// The tick boundary: the reports sent before every handled request, up to what is left of
    /// the cap; the next tick starts a new count.
    Tick,
    /// Before an ordered request: the reports sent before it, up to what is left of the cap.
    Request,
    /// Before the character leaves the zone: every waiting report, up to what is left of the cap.
    Leave,
}

impl MoveReports {
    pub(super) fn channel(cap: usize, clock: Arc<TickClock>) -> (Self, MoveInbox) {
        // Leave room for a burst to exceed the per-tick cap without sharing any capacity.
        let (send, receive) = mpsc::channel(cap.saturating_mul(2));
        (
            Self {
                send,
                clock,
                epoch: AtomicU64::new(0),
            },
            MoveInbox {
                receive,
                held: None,
                handled: 0,
                early: 0,
            },
        )
    }

    /// Passes a report on to the zone. SRV-010A: a full queue (the zone has fallen behind its
    /// ticks) is waited on, not dropped from, and counted once per report that waits; the
    /// session meanwhile takes no more of its client's frames, so the queue stays bounded. A
    /// report for a zone the character has left is discarded.
    pub(crate) async fn send(&self, input: MoveInput) {
        let epoch = self.epoch.load(Ordering::Relaxed);
        if let Err(mpsc::error::TrySendError::Full(report)) = self.send.try_send((epoch, input)) {
            self.clock.input_overflow.fetch_add(1, Ordering::Relaxed);
            let _ = self.send.send(report).await;
        }
    }

    /// Called after an ordered request was passed to the zone: the reports sent from now on
    /// follow it. Returns the fence to pass to the zone after the request.
    pub(crate) fn fence(&self) -> u64 {
        self.epoch.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
    }
}

impl MoveInbox {
    /// The tick's batch ([`Batch::Tick`]).
    pub(super) fn batch(&mut self, cap: usize, clock: &TickClock) -> Vec<MoveInput> {
        self.take(cap, clock, Batch::Tick)
    }

    pub(super) fn take(&mut self, cap: usize, clock: &TickClock, batch: Batch) -> Vec<MoveInput> {
        let budget = cap.saturating_sub(self.early);
        let pending = self.receive.len() + usize::from(self.held.is_some());
        let mut reports = Vec::with_capacity(pending.min(budget));
        for _ in 0..pending {
            let Some((epoch, report)) = self.held.take().or_else(|| self.receive.try_recv().ok()) else {
                break;
            };
            if batch != Batch::Leave && epoch > self.handled {
                self.held = Some((epoch, report));
                break;
            }
            if reports.len() < budget {
                reports.push(report);
            } else {
                clock.dropped_inputs.fetch_add(1, Ordering::Relaxed);
            }
        }
        match batch {
            Batch::Tick => self.early = 0,
            Batch::Request | Batch::Leave => self.early += reports.len(),
        }
        reports
    }

    /// The zone handled the request this fence follows.
    pub(super) fn fenced(&mut self, fence: u64) {
        self.handled = self.handled.max(fence);
    }

    pub(super) fn discard(&mut self) {
        self.held = None;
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

    /// LIM-012, SRV-010A: a flood fills only its own session's queue. Once that is full, the
    /// flooding session's next report waits for room (counted once) instead of being dropped,
    /// and another session's report still goes straight in.
    #[tokio::test]
    async fn lim_012_srv_010a_a_flood_waits_on_its_own_queue_and_never_fills_another() {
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
        for seq in 0..4 {
            flood.send(report(seq)).await;
        }
        assert_eq!(clock.input_overflow.load(Ordering::Relaxed), 0);
        let mut waiting = std::pin::pin!(flood.send(report(4)));
        let zero = std::time::Duration::ZERO;
        assert!(tokio::time::timeout(zero, waiting.as_mut()).await.is_err());
        assert_eq!(clock.input_overflow.load(Ordering::Relaxed), 1);
        peer.send(report(42)).await;
        assert_eq!(seqs(independent.batch(2, &clock)), [42]);

        // The tick takes the cap and drops the rest of what arrived before it (ARCH-082); the
        // waiting report then goes in, whole, for the next tick.
        assert_eq!(seqs(flooded.batch(2, &clock)), [0, 1]);
        assert_eq!(clock.dropped_inputs.load(Ordering::Relaxed), 2);
        waiting.await;
        assert_eq!(seqs(flooded.batch(2, &clock)), [4]);
        assert_eq!(clock.input_overflow.load(Ordering::Relaxed), 1);
    }

    /// ARCH-082, LIM-012: a tick applies at most the configured number of a player's inputs, in
    /// arrival order; the rest of what arrived before that tick is dropped and counted, and
    /// the next tick starts a new count.
    #[tokio::test]
    async fn arch_082_lim_012_a_tick_applies_at_most_the_cap_and_counts_the_dropped_inputs() {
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
            reports.send(report(seq)).await;
        }
        assert_eq!(seqs(inbox.batch(cap, &clock)), [0, 1, 2, 3]);
        assert_eq!(clock.dropped_inputs.load(Ordering::Relaxed), 0);

        // Seven inputs before one tick: the first four apply, three are dropped and counted.
        for seq in 10..17 {
            reports.send(report(seq)).await;
        }
        assert_eq!(seqs(inbox.batch(cap, &clock)), [10, 11, 12, 13]);
        assert_eq!(clock.dropped_inputs.load(Ordering::Relaxed), 3);
        assert_eq!(clock.input_overflow.load(Ordering::Relaxed), 0);

        // The dropped inputs are gone: the next tick sees only what arrived after.
        assert!(inbox.batch(cap, &clock).is_empty());
        reports.send(report(20)).await;
        assert_eq!(seqs(inbox.batch(cap, &clock)), [20]);
        assert_eq!(clock.dropped_inputs.load(Ordering::Relaxed), 3);

        // A lower configured cap applies fewer.
        for seq in 30..33 {
            reports.send(report(seq)).await;
        }
        assert_eq!(seqs(inbox.batch(1, &clock)), [30]);
        assert_eq!(clock.dropped_inputs.load(Ordering::Relaxed), 5);
    }

    fn walk(seq: u16) -> MoveInput {
        MoveInput {
            seq,
            tick: 0,
            position: [0.0; 3],
            heading: 0.0,
            mode: MoveMode::Walk,
            speed: None,
        }
    }

    fn seqs(batch: Vec<MoveInput>) -> Vec<u16> {
        batch.iter().map(|input| input.seq).collect()
    }

    /// ARCH-082 (Q-2329): an ordered request takes the reports sent before it and leaves the
    /// ones sent after; the tick, too, holds those back until the request's fence is handled.
    #[tokio::test]
    async fn arch_082_q_2329_a_request_applies_only_the_reports_sent_before_it() {
        let clock = Arc::new(TickClock::default());
        let (reports, mut inbox) = MoveReports::channel(4, clock.clone());
        reports.send(walk(1)).await;
        reports.send(walk(2)).await;
        // The session passes a request on, then its fence; a report follows before the zone
        // has handled either.
        let fence = reports.fence();
        reports.send(walk(3)).await;
        assert_eq!(seqs(inbox.take(4, &clock, Batch::Request)), [1, 2]);
        // A tick before the fence is handled leaves the later report waiting, not dropped.
        assert!(inbox.batch(4, &clock).is_empty());
        inbox.fenced(fence);
        assert_eq!(seqs(inbox.batch(4, &clock)), [3]);
        assert_eq!(clock.dropped_inputs.load(Ordering::Relaxed), 0);

        // A leave takes every waiting report, whatever request is still on its way.
        reports.send(walk(4)).await;
        reports.fence();
        reports.send(walk(5)).await;
        assert_eq!(seqs(inbox.take(4, &clock, Batch::Leave)), [4, 5]);
    }

    /// ARCH-082, LIM-012 (Q-2329): reports applied before requests count against the tick's
    /// cap, so requests cannot let more reports through in a tick than the tick would.
    #[tokio::test]
    async fn arch_082_q_2329_reports_applied_before_requests_share_the_tick_cap() {
        let clock = Arc::new(TickClock::default());
        let (reports, mut inbox) = MoveReports::channel(4, clock.clone());
        for seq in 0..3 {
            reports.send(walk(seq)).await;
        }
        inbox.fenced(reports.fence());
        assert_eq!(seqs(inbox.take(4, &clock, Batch::Request)), [0, 1, 2]);
        for seq in 10..13 {
            reports.send(walk(seq)).await;
        }
        inbox.fenced(reports.fence());
        // One left of the cap: the rest of what was sent before the request is dropped.
        assert_eq!(seqs(inbox.take(4, &clock, Batch::Request)), [10]);
        assert_eq!(clock.dropped_inputs.load(Ordering::Relaxed), 2);
        reports.send(walk(20)).await;
        assert!(inbox.batch(4, &clock).is_empty());
        assert_eq!(clock.dropped_inputs.load(Ordering::Relaxed), 3);
        // The next tick starts a new count.
        for seq in 30..34 {
            reports.send(walk(seq)).await;
        }
        assert_eq!(seqs(inbox.batch(4, &clock)), [30, 31, 32, 33]);
    }
}
