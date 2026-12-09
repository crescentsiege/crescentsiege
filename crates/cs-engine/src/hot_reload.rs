//! Hot reload of folder packages in developer mode (ENG-085, ENG-086).
//!
//! The `cs-watch` thread ([`spawn_watch`]) takes the raw file events of a recursive watch on every folder package and
//! debounces them **per file** ([`Debouncer`]): a file is reported once no event for it has come for
//! `dev.reload_debounce_ms`, so an editor's burst of writes to one file gives one report, while writes to two files
//! give two. The frame thread takes the reports from a channel without waiting, has each changed file read and
//! validated by a `high` task, and applies the valid ones at F3; what a change of each kind does is
//! [`takes_effect`]'s table (ENG-086).
//!
//! Time comes in as [`Instant`]s, so the debouncer is driven by a fake clock in tests; the thread reads the real one.

use std::{
    collections::BTreeMap,
    io,
    path::PathBuf,
    sync::mpsc::{Receiver, RecvTimeoutError, Sender},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use cs_pack_core::AssetKind;

/// The name of the watching thread (ENG-040).
pub const THREAD_NAME: &str = "cs-watch";

/// `dev.reload_debounce_ms`'s default (ENG-085).
pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(250);

/// A raw event of the recursive watch, as the watching backend reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    /// Something happened to this file: written, created, removed or renamed.
    Path(PathBuf),
    /// The backend lost events and cannot say which files changed.
    Rescan,
}

/// A debounced report: a file whose events have settled, or a settled rescan.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Settled {
    File(PathBuf),
    Rescan,
}

/// Debounces events per file (ENG-085): each file has its own deadline, `delay` after its last event, and is reported
/// once that deadline passes. A rescan has a deadline of its own.
#[derive(Debug)]
pub struct Debouncer {
    delay: Duration,
    files: BTreeMap<PathBuf, Instant>,
    rescan: Option<Instant>,
}

impl Debouncer {
    pub fn new(delay: Duration) -> Self {
        Self {
            delay,
            files: BTreeMap::new(),
            rescan: None,
        }
    }

    /// Notes `event` at `now`: its file's deadline moves to `now` + the delay.
    pub fn note(&mut self, event: WatchEvent, now: Instant) {
        let deadline = now + self.delay;
        match event {
            WatchEvent::Path(path) => {
                self.files.insert(path, deadline);
            }
            WatchEvent::Rescan => self.rescan = Some(deadline),
        }
    }

    /// Takes the files whose deadline has passed at `now`, in path order, then a due rescan.
    pub fn due(&mut self, now: Instant) -> Vec<Settled> {
        let due: Vec<PathBuf> = self
            .files
            .iter()
            .filter(|(_, deadline)| **deadline <= now)
            .map(|(path, _)| path.clone())
            .collect();
        let mut settled: Vec<Settled> = due
            .into_iter()
            .inspect(|path| {
                self.files.remove(path);
            })
            .map(Settled::File)
            .collect();
        if self.rescan.is_some_and(|deadline| deadline <= now) {
            self.rescan = None;
            settled.push(Settled::Rescan);
        }
        settled
    }

    /// The earliest deadline still waiting, if any.
    pub fn next_due(&self) -> Option<Instant> {
        self.files.values().copied().chain(self.rescan).min()
    }

    /// Whether nothing is waiting.
    pub fn is_idle(&self) -> bool {
        self.files.is_empty() && self.rescan.is_none()
    }
}

/// Starts the `cs-watch` thread (ENG-040, ENG-085): it debounces `events` per file by `delay` and sends each settled
/// report to `settled`. It ends when `events` is closed (the watch was dropped) and nothing waits, or when `settled`
/// is closed (the frame thread has gone).
pub fn spawn_watch(
    events: Receiver<WatchEvent>,
    delay: Duration,
    settled: Sender<Settled>,
) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name(THREAD_NAME.into())
        .spawn(move || run_watch(&events, Debouncer::new(delay), &settled))
}

fn run_watch(events: &Receiver<WatchEvent>, mut debouncer: Debouncer, settled: &Sender<Settled>) {
    let mut open = true;
    while open || !debouncer.is_idle() {
        let event = match debouncer.next_due() {
            None => events.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                if open {
                    events.recv_timeout(wait)
                } else {
                    thread::sleep(wait);
                    Err(RecvTimeoutError::Timeout)
                }
            }
        };
        match event {
            Ok(event) => debouncer.note(event, Instant::now()),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => open = false,
        }
        for report in debouncer.due(Instant::now()) {
            if settled.send(report).is_err() {
                return;
            }
        }
    }
}

/// When a valid change of a kind takes effect (ENG-086).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakesEffect {
    /// The next frame: `texture` (and sequences) and `mesh`.
    NextFrame,
    /// The next play: `sound` and `music`.
    NextPlay,
    /// The next draw, glyph caches cleared: `strings` and `font`.
    NextDraw,
    /// The next load of that zone: `zone` and `terrain`.
    NextZoneLoad,
    /// The next start, with a log line saying a restart is needed: `profile`, `table` and `script`.
    NextStart,
    /// Characters and their pieces (`part`, `plug`, `skeleton`, `animation`, `character`): the next frame, the
    /// characters using a changed asset dressed again by ENT-091.
    Redress,
    /// `effect`: new instances use the new data, live ones finish with the old.
    NewInstances,
    /// `layout`: open windows using it are rebuilt at their current positions.
    RebuildWindows,
    /// `environment`: re-applied by ENV-004 at the current game time, the weather kept.
    Reapply,
    /// A kind the client does not reload (`events`, `raw`).
    Never,
}

/// ENG-086's table: when a valid change of `kind` takes effect.
pub fn takes_effect(kind: AssetKind) -> TakesEffect {
    use AssetKind::*;

    match kind {
        Texture | Mesh => TakesEffect::NextFrame,
        Sound | Music => TakesEffect::NextPlay,
        Strings | Font => TakesEffect::NextDraw,
        Zone | Terrain => TakesEffect::NextZoneLoad,
        Profile | Table | Script => TakesEffect::NextStart,
        Part | Plug | Skeleton | Animation | Character => TakesEffect::Redress,
        Effect => TakesEffect::NewInstances,
        Layout => TakesEffect::RebuildWindows,
        Environment => TakesEffect::Reapply,
        Events | Raw => TakesEffect::Never,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn ms(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    fn file(name: &str) -> PathBuf {
        PathBuf::from(name)
    }

    /// ENG-085: two writes to one file within the debounce time give one report, `delay` after the second; writes to
    /// two files give two reports, each on its own deadline.
    #[test]
    fn eng_085_events_are_debounced_per_file() {
        let start = Instant::now();
        let mut debouncer = Debouncer::new(ms(250));
        debouncer.note(WatchEvent::Path(file("textures/a.ktx2")), start);
        debouncer.note(WatchEvent::Path(file("textures/a.ktx2")), start + ms(200));
        // The first write's deadline has passed, but the second moved it.
        assert!(debouncer.due(start + ms(300)).is_empty());
        assert_eq!(debouncer.next_due(), Some(start + ms(450)));
        assert_eq!(
            debouncer.due(start + ms(450)),
            [Settled::File(file("textures/a.ktx2"))]
        );
        assert!(
            debouncer.due(start + ms(10_000)).is_empty(),
            "one report for two quick writes"
        );
        assert!(debouncer.is_idle());

        // Two files: each has its own deadline, and neither delays the other.
        debouncer.note(WatchEvent::Path(file("textures/a.ktx2")), start + ms(1_000));
        debouncer.note(WatchEvent::Path(file("strings/en/ui.toml")), start + ms(1_100));
        assert_eq!(
            debouncer.due(start + ms(1_250)),
            [Settled::File(file("textures/a.ktx2"))]
        );
        assert_eq!(
            debouncer.due(start + ms(1_350)),
            [Settled::File(file("strings/en/ui.toml"))]
        );
        assert!(debouncer.is_idle());

        // A rescan settles on its own deadline.
        debouncer.note(WatchEvent::Rescan, start + ms(2_000));
        assert!(debouncer.due(start + ms(2_249)).is_empty());
        assert_eq!(debouncer.due(start + ms(2_250)), [Settled::Rescan]);
    }

    /// ENG-040, ENG-085: the `cs-watch` thread reports each file once per burst and ends when its events close.
    #[test]
    fn eng_085_the_watch_thread_reports_one_change_per_file_burst() {
        const PATIENCE: Duration = Duration::from_secs(30);
        let (events, receiver) = mpsc::channel();
        let (sender, settled) = mpsc::channel();
        let thread = spawn_watch(receiver, ms(50), sender).unwrap();
        assert_eq!(thread.thread().name(), Some(THREAD_NAME));
        for _ in 0..3 {
            events.send(WatchEvent::Path(file("a"))).unwrap();
        }
        events.send(WatchEvent::Path(file("b"))).unwrap();
        let mut reports = vec![
            settled.recv_timeout(PATIENCE).unwrap(),
            settled.recv_timeout(PATIENCE).unwrap(),
        ];
        reports.sort();
        assert_eq!(reports, [Settled::File(file("a")), Settled::File(file("b"))]);
        drop(events);
        thread.join().unwrap();
        assert!(
            settled.try_recv().is_err(),
            "no further report: {:?}",
            settled.try_recv()
        );
    }

    /// ENG-086: each kind's row of the table.
    #[test]
    fn eng_086_each_kind_takes_effect_as_its_row_says() {
        use AssetKind::*;

        let rows = [
            (Texture, TakesEffect::NextFrame),
            (Mesh, TakesEffect::NextFrame),
            (Sound, TakesEffect::NextPlay),
            (Music, TakesEffect::NextPlay),
            (Strings, TakesEffect::NextDraw),
            (Font, TakesEffect::NextDraw),
            (Zone, TakesEffect::NextZoneLoad),
            (Terrain, TakesEffect::NextZoneLoad),
            (Profile, TakesEffect::NextStart),
            (Table, TakesEffect::NextStart),
            (Script, TakesEffect::NextStart),
            (Part, TakesEffect::Redress),
            (Plug, TakesEffect::Redress),
            (Skeleton, TakesEffect::Redress),
            (Animation, TakesEffect::Redress),
            (Character, TakesEffect::Redress),
            (Effect, TakesEffect::NewInstances),
            (Layout, TakesEffect::RebuildWindows),
            (Environment, TakesEffect::Reapply),
        ];
        for (kind, effect) in rows {
            assert_eq!(takes_effect(kind), effect, "{kind}");
        }
    }
}
