//! REF-033 (Q-1746): the replay's clock across `arrive` steps.
//!
//! Before any `arrive` step the replay plays a recorded time T at T. At an `arrive` step it waits, at most
//! [`ARRIVE_WAIT`], for its own first world or zone frame; from then on every later step, timed server event and
//! weather change at T plays at the run's arrival + (T − the step's `t`), as REF-014's `[align]` does.

use std::time::Duration;

use super::model::{self, Action, ArrivalKind, Step};

/// REF-033: the longest the replay waits at an `arrive` step for its own first world or zone frame.
pub(super) const ARRIVE_WAIT: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Arrive {
    /// The step's index in `steps.toml`.
    pub step: usize,
    pub what: ArrivalKind,
    /// The recording's time of the arrival.
    pub t: f64,
}

/// Where a recorded time falls on the replay's clock.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    /// Before an arrival the run has already made: due at once.
    Passed,
    /// After an arrival the run has not made yet.
    Waiting,
    /// At this run time, in seconds.
    At(f64),
}

pub(super) struct Clock {
    rate: f64,
    wait: Duration,
    arrives: Vec<Arrive>,
    /// The run's arrival tick for each settled `arrive` step, in order.
    arrived: Vec<u64>,
}

impl Clock {
    pub fn new(steps: &[Step], rate: f64, wait: Duration) -> Self {
        let arrives = steps
            .iter()
            .enumerate()
            .filter_map(|(step, entry)| match entry.action {
                Action::Arrive { what } => Some(Arrive {
                    step,
                    what,
                    t: entry.t,
                }),
                _ => None,
            })
            .collect();
        Self {
            rate,
            wait,
            arrives,
            arrived: Vec::new(),
        }
    }

    /// The `arrive` step the replay awaits next.
    pub fn pending(&self) -> Option<Arrive> {
        self.arrives.get(self.arrived.len()).copied()
    }

    /// Whether the `arrive` step `step` has its run arrival.
    pub fn settled(&self, step: usize) -> bool {
        self.settled_arrives().any(|(arrive, _)| arrive.step == step)
    }

    /// The run drew its own first world or zone frame at `tick`. Settles the awaited `arrive` step when it is of that
    /// kind, and returns it.
    pub fn arrive(&mut self, what: ArrivalKind, tick: u64) -> Option<Arrive> {
        let arrive = self.pending().filter(|arrive| arrive.what == what)?;
        self.arrived.push(tick);
        Some(arrive)
    }

    fn settled_arrives(&self) -> impl Iterator<Item = (&Arrive, u64)> {
        self.arrives.iter().zip(self.arrived.iter().copied())
    }

    /// Places recorded time `t`, of the step `step` when it is one: a step goes by its order in the script, a timed
    /// event by its time.
    fn place(&self, step: Option<usize>, t: f64) -> Place {
        let before = |arrive: &Arrive| step.map_or(t < arrive.t, |step| step < arrive.step);
        if self.settled_arrives().any(|(arrive, _)| before(arrive)) {
            return Place::Passed;
        }
        if self.pending().is_some_and(|arrive| !before(&arrive)) {
            return Place::Waiting;
        }
        match self.settled_arrives().last() {
            Some((arrive, tick)) => Place::At(tick as f64 / self.rate + (t - arrive.t)),
            None => Place::At(t),
        }
    }

    /// The run time, in seconds, of recorded time `t`: `None` while it waits for an arrival, and negative infinity
    /// for a time before an arrival the run has already made.
    pub fn run_time(&self, t: f64) -> Option<f64> {
        match self.place(None, t) {
            Place::Passed => Some(f64::NEG_INFINITY),
            Place::Waiting => None,
            Place::At(time) => Some(time),
        }
    }

    /// The tick of a timed event (a server event or weather change) at recorded time `t`, as [`model::tick`].
    pub fn tick(&self, t: f64) -> Option<u64> {
        self.ticks(None, t, model::tick)
    }

    /// The tick from which step `step` at recorded time `t` takes effect, as [`model::input_tick`].
    pub fn input_tick(&self, step: usize, t: f64) -> Option<u64> {
        self.ticks(Some(step), t, model::input_tick)
    }

    fn ticks(&self, step: Option<usize>, t: f64, ticks: fn(f64, f64) -> Option<u64>) -> Option<u64> {
        match self.place(step, t) {
            Place::Passed => Some(0),
            Place::Waiting => None,
            Place::At(time) => match self.settled_arrives().last() {
                // Count from the arrival's own tick, so a time at the arrival's `t` falls on the arrival frame.
                Some((arrive, tick)) => Some(tick + ticks(t - arrive.t, self.rate)?),
                None => ticks(time, self.rate),
            },
        }
    }

    /// Whether the awaited `arrive` step has waited longer than REF-033's bound at `tick`, counted from the step's
    /// own time on the replay's clock.
    pub fn overdue(&self, tick: u64) -> bool {
        let Some(arrive) = self.pending() else {
            return false;
        };
        let wait = (self.wait.as_secs_f64() * self.rate).ceil() as u64;
        let due = match self.settled_arrives().last() {
            Some((previous, arrived)) => {
                model::input_tick(arrive.t - previous.t, self.rate).map(|due| arrived + due)
            }
            None => model::input_tick(arrive.t, self.rate),
        };
        due.is_some_and(|due| tick > due.saturating_add(wait))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(script: &str) -> Vec<Step> {
        #[derive(serde::Deserialize)]
        struct Script {
            step: Vec<Step>,
        }
        toml::from_str::<Script>(script).unwrap().step
    }

    const SCRIPT: &str = "[[step]]\nt = 0.1\naction = 'key'\nname = 'Return'\n\
        [[step]]\nt = 4.0\naction = 'mark'\nname = 'loading'\n\
        [[step]]\nt = 5.0\naction = 'arrive'\nwhat = 'world'\n\
        [[step]]\nt = 6.0\naction = 'mark'\nname = 'after'\n\
        [[step]]\nt = 8.0\naction = 'arrive'\nwhat = 'zone'\n\
        [[step]]\nt = 9.5\naction = 'key'\nname = 'W'\n";

    /// REF-033 (Q-1746): after an `arrive` step, steps and timed events at T play at the run's arrival + (T − t).
    #[test]
    fn q1746_later_steps_and_events_follow_the_runs_own_arrival() {
        let steps = steps(SCRIPT);
        let mut clock = Clock::new(&steps, 20.0, ARRIVE_WAIT);
        // Before any arrival, recorded time is the replay's time.
        assert_eq!(clock.input_tick(0, 0.1), model::input_tick(0.1, 20.0));
        assert_eq!(clock.tick(3.0), Some(60));
        assert_eq!(clock.run_time(3.0), Some(3.0));
        // What follows the awaited arrival waits for it.
        assert_eq!(clock.input_tick(3, 6.0), None);
        assert_eq!(clock.tick(5.0), None);
        assert_eq!(clock.run_time(7.0), None);
        // A zone arrival does not settle an awaited world arrival.
        assert_eq!(clock.arrive(ArrivalKind::Zone, 10), None);
        assert!(!clock.settled(2));

        // The run draws its first world frame at tick 12 (0.6 s), long before the recording's 5 s.
        let arrive = clock.arrive(ArrivalKind::World, 12).unwrap();
        assert_eq!((arrive.step, arrive.t), (2, 5.0));
        assert!(clock.settled(2));
        // A later step at 6 s takes effect from the frame after 0.6 + 1 s; a timed event at 6 s falls on it.
        assert_eq!(clock.input_tick(3, 6.0), Some(12 + 21));
        assert_eq!(clock.tick(6.0), Some(32));
        assert_eq!(clock.tick(5.0), Some(12));
        assert!((clock.run_time(6.0).unwrap() - 1.6).abs() < 1e-9);
        // What came before the recorded arrival and has not played yet is due at once.
        assert_eq!(clock.input_tick(1, 4.0), Some(0));
        assert_eq!(clock.tick(4.9), Some(0));
        assert_eq!(clock.run_time(4.9), Some(f64::NEG_INFINITY));
        // The next arrival (a zone, at 8 s) holds what follows it.
        assert_eq!(clock.pending().map(|arrive| arrive.step), Some(4));
        assert_eq!(clock.input_tick(5, 9.5), None);
        assert_eq!(clock.tick(8.0), None);
        // The run reaches the new zone late, at tick 200 (10 s): the key at 9.5 s plays 1.5 s after it.
        assert_eq!(
            clock.arrive(ArrivalKind::Zone, 200).map(|arrive| arrive.step),
            Some(4)
        );
        assert_eq!(clock.input_tick(5, 9.5), Some(200 + 31));
        assert_eq!(clock.pending(), None);
        assert_eq!(clock.arrive(ArrivalKind::Zone, 300), None);
    }

    /// Without `arrive` steps the clock is the recording's.
    #[test]
    fn q1746_a_session_without_arrive_steps_keeps_its_times() {
        let steps = steps(
            "[[step]]\nt = 0.25\naction = 'key'\nname = 'W'\n[[step]]\nt = 1.0\naction = 'mark'\nname = 'm'\n",
        );
        let clock = Clock::new(&steps, 30.0, ARRIVE_WAIT);
        for t in [0.0, 0.25, 0.5, 1.0, 7.3] {
            assert_eq!(clock.tick(t), model::tick(t, 30.0));
            assert_eq!(clock.input_tick(0, t), model::input_tick(t, 30.0));
            assert_eq!(clock.run_time(t), Some(t));
        }
        assert!(!clock.overdue(u64::MAX));
    }

    /// REF-033: the replay waits at most the bound for its own arrival, counted from the step's time.
    #[test]
    fn q1746_an_arrival_past_the_wait_bound_is_overdue() {
        let steps = steps(SCRIPT);
        // A 2 s bound at 20 frames per second: the world `arrive` at 5 s takes effect from tick 101.
        let mut clock = Clock::new(&steps, 20.0, Duration::from_secs(2));
        assert!(!clock.overdue(0));
        assert!(!clock.overdue(141));
        assert!(clock.overdue(142));
        // The zone `arrive` at 8 s, after a world arrival at tick 12, is due at tick 12 + 61.
        clock.arrive(ArrivalKind::World, 12);
        assert!(!clock.overdue(100));
        assert!(!clock.overdue(73 + 40));
        assert!(clock.overdue(73 + 41));
        clock.arrive(ArrivalKind::Zone, 100);
        assert!(!clock.overdue(u64::MAX));
        // The spec's bound is 120 s.
        assert_eq!(ARRIVE_WAIT, Duration::from_secs(120));
    }
}
