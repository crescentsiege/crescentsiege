use std::{
    fmt,
    io::{self, IsTerminal, Write},
    sync::{Mutex, MutexGuard, mpsc},
    thread,
    time::{Duration, Instant},
};

use crate::files::Result;

const REFRESH_INTERVAL: Duration = Duration::from_millis(200);
const LOG_INTERVAL: Duration = Duration::from_secs(3);
const CLEAR_LINE: &str = "\r\x1b[2K";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Reading,
    Meshes,
    Textures,
    Tables,
    Writing,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Self::Reading => "reading",
            Self::Meshes => "meshes",
            Self::Textures => "textures",
            Self::Tables => "tables",
            Self::Writing => "writing",
        }
    }
}

#[derive(Default)]
pub(crate) struct Progress(Option<Mutex<Display>>);

struct Display {
    terminal: bool,
    started: Instant,
    last_log: Option<(Phase, Instant)>,
    phase: Phase,
    done: usize,
    total: Option<usize>,
}

impl Progress {
    pub(crate) fn run<T>(quiet: bool, work: impl FnOnce(&Self) -> Result<T>) -> Result<T> {
        if quiet {
            return work(&Self::default());
        }
        let progress = Self(Some(Mutex::new(Display {
            terminal: io::stderr().is_terminal(),
            started: Instant::now(),
            last_log: None,
            phase: Phase::Reading,
            done: 0,
            total: None,
        })));
        progress.refresh();
        let result = thread::scope(|scope| {
            let (stop, stopped) = mpsc::channel::<()>();
            let display = &progress;
            let _ = thread::Builder::new().spawn_scoped(scope, move || {
                while stopped.recv_timeout(REFRESH_INTERVAL) == Err(mpsc::RecvTimeoutError::Timeout) {
                    display.refresh();
                }
            });
            let result = work(&progress);
            drop(stop);
            result
        });
        if let Some(mut display) = progress.display() {
            let mut stderr = io::stderr().lock();
            if display.terminal && result.is_err() {
                let _ = write!(stderr, "{CLEAR_LINE}");
            } else {
                display.draw(&mut stderr, Instant::now());
                if display.terminal {
                    let _ = writeln!(stderr);
                }
            }
            let _ = stderr.flush();
        }
        result
    }

    pub(crate) fn phase(&self, phase: Phase) {
        if let Some(mut display) = self.display() {
            display.phase = phase;
        }
    }

    pub(crate) fn total(&self, total: usize) {
        if let Some(mut display) = self.display() {
            display.total = Some(total);
        }
    }

    pub(crate) fn advance(&self, count: usize) {
        if let Some(mut display) = self.display() {
            display.done += count;
        }
    }

    pub(crate) fn diagnostic(&self, message: fmt::Arguments<'_>) {
        let mut display = self.display();
        let mut stderr = io::stderr().lock();
        if let Some(display) = display.as_mut().filter(|display| display.terminal) {
            let _ = writeln!(stderr, "{CLEAR_LINE}{message}");
            display.draw(&mut stderr, Instant::now());
            let _ = stderr.flush();
        } else {
            let _ = writeln!(stderr, "{message}");
        }
    }

    fn refresh(&self) {
        if let Some(mut display) = self.display() {
            let mut stderr = io::stderr().lock();
            display.draw(&mut stderr, Instant::now());
            let _ = stderr.flush();
        }
    }

    fn display(&self) -> Option<MutexGuard<'_, Display>> {
        self.0.as_ref().and_then(|display| display.lock().ok())
    }
}

impl Display {
    fn draw(&mut self, out: &mut impl Write, now: Instant) {
        if !self.terminal
            && self
                .last_log
                .is_some_and(|(phase, at)| phase == self.phase || now.duration_since(at) < LOG_INTERVAL)
        {
            return;
        }

        let total = self
            .total
            .map_or_else(|| "?".to_owned(), |total| total.to_string());
        let phase = self.phase.name();
        let done = self.done;
        let elapsed = now.duration_since(self.started).as_secs_f64();
        if self.terminal {
            let _ = write!(
                out,
                "{CLEAR_LINE}cs-pack: {phase}, assets {done}/{total} ({elapsed:.1}s)"
            );
        } else {
            let _ = writeln!(out, "cs-pack: {phase}, assets {done}/{total} ({elapsed:.1}s)");
            self.last_log = Some((self.phase, now));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Engine #43 playtest acceptance, PKG-090.
    #[test]
    fn redirected_progress_logs_phase_changes_at_most_once_per_interval() {
        let started = Instant::now();
        let mut display = Display {
            terminal: false,
            started,
            last_log: None,
            phase: Phase::Reading,
            done: 0,
            total: None,
        };
        let mut out = Vec::new();
        display.draw(&mut out, started);
        display.phase = Phase::Meshes;
        display.total = Some(10);
        display.done = 2;
        display.draw(&mut out, started + REFRESH_INTERVAL);
        display.phase = Phase::Textures;
        display.done = 5;
        display.draw(&mut out, started + LOG_INTERVAL);
        display.draw(&mut out, started + LOG_INTERVAL * 2);
        display.phase = Phase::Writing;
        display.done = 10;
        display.draw(&mut out, started + LOG_INTERVAL * 2);
        assert_eq!(
            out,
            b"cs-pack: reading, assets 0/? (0.0s)\n\
              cs-pack: textures, assets 5/10 (3.0s)\n\
              cs-pack: writing, assets 10/10 (6.0s)\n"
        );
    }
}
