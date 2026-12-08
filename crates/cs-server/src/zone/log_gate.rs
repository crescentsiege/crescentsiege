//! A per-character rate limit for diagnostic lines logged at `info` (Q-1560): a long chase or a
//! run of corrections writes at most one line a second for each character, and the next line
//! says how many were left out.

/// When a character's next evidence line may be written.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct LogGate {
    last: Option<u64>,
    suppressed: u32,
}

impl LogGate {
    /// `Some(lines left out since the last one)` when a line may be written at `tick`: the first
    /// time, then once at least a second (`hz` ticks) has passed. Otherwise counts one more left
    /// out and answers `None`.
    pub(super) fn admit(&mut self, tick: u64, hz: u16) -> Option<u32> {
        if self
            .last
            .is_some_and(|last| tick.saturating_sub(last) < u64::from(hz.max(1)))
        {
            self.suppressed = self.suppressed.saturating_add(1);
            return None;
        }
        self.last = Some(tick);
        Some(std::mem::take(&mut self.suppressed))
    }
}

#[cfg(test)]
mod tests {
    use super::LogGate;

    #[test]
    fn q_1560_evidence_logs_once_a_second_per_character_with_the_suppressed_count() {
        let mut gate = LogGate::default();
        assert_eq!(gate.admit(100, 20), Some(0));
        // Every tick of the next second is left out and counted.
        for tick in 101..120 {
            assert_eq!(gate.admit(tick, 20), None, "{tick}");
        }
        assert_eq!(gate.admit(120, 20), Some(19));
        // A quiet spell writes the next line at once, with nothing left out.
        assert_eq!(gate.admit(500, 20), Some(0));
        assert_eq!(gate.admit(501, 20), None);
        // Another character's gate is its own.
        assert_eq!(LogGate::default().admit(501, 20), Some(0));
    }
}
