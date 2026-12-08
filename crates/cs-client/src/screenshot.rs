//! The bounded player screenshot queue (SET-078, INP-140, INP-150). Encoding and writing run as jobs on the shared
//! worker pool, one at a time and in the order taken (ENG-041, ENG-042).

use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use cs_engine::tasks::{Owner, Serial, TaskClass, TaskSender};
use cs_platform::screenshot::{self, SubmittedScreenshot};
use cs_render::FrameScreenshot;
use time::OffsetDateTime;

const LIMIT: usize = 2;
const DROP_LOG_INTERVAL: Duration = Duration::from_secs(10);
const SOFTWARE: &str = concat!("cs-client ", env!("CARGO_PKG_VERSION"));
/// The owner of screenshot tasks (ENG-043); screenshots are `normal` work (ENG-044).
const OWNER: Owner = Owner("screenshots");

struct Job {
    captured: OffsetDateTime,
    readback: io::Result<SubmittedScreenshot>,
}

/// What the screenshot jobs share: where shots go, and the queue their results return through.
#[derive(Debug)]
struct Writer {
    folder: PathBuf,
    realm: String,
    output: mpsc::Sender<io::Result<String>>,
}

impl Writer {
    fn write(&mut self, job: Job) {
        let result = job
            .readback
            .and_then(SubmittedScreenshot::read)
            .and_then(|image| screenshot::save(&self.folder, &self.realm, SOFTWARE, job.captured, image));
        if let Err(error) = &result {
            tracing::warn!(%error, "screenshot failed");
        }
        let _ = self.output.send(result);
    }
}

/// The client thread tracks capacity and render retries. Pool jobs own mapping and file I/O.
#[derive(Debug)]
pub struct Screenshots {
    waiting: VecDeque<bool>,
    pending: usize,
    last_drop_log: Option<Duration>,
    jobs: Serial<Writer>,
    completed: mpsc::Receiver<io::Result<String>>,
}

impl Screenshots {
    pub fn new(folder: PathBuf, realm: String, tasks: &TaskSender) -> Self {
        let (output, completed) = mpsc::channel();
        let jobs = Serial::new(
            OWNER,
            TaskClass::Normal,
            "screenshot",
            Writer {
                folder,
                realm,
                output,
            },
        );
        jobs.attach(tasks.clone());
        Self {
            waiting: VecDeque::with_capacity(LIMIT),
            pending: 0,
            last_drop_log: None,
            jobs,
            completed,
        }
    }

    pub fn request(&mut self, hide_ui: bool, now: Duration) -> bool {
        if self.pending == LIMIT {
            if self
                .last_drop_log
                .is_none_or(|last| now.saturating_sub(last) >= DROP_LOG_INTERVAL)
            {
                self.last_drop_log = Some(now);
                tracing::warn!("screenshot queue full; press dropped");
            }
            return false;
        }
        self.pending += 1;
        self.waiting.push_back(hide_ui);
        true
    }

    /// Attaches a shot to a request. A skipped frame leaves it queued for the next presentation.
    pub fn next_frame(&self) -> Option<FrameScreenshot> {
        let hide_ui = *self.waiting.front()?;
        let jobs = self.jobs.clone();
        Some(FrameScreenshot {
            hide_ui,
            submit: Box::new(move |readback| {
                let job = Job {
                    captured: OffsetDateTime::now_utc(),
                    readback,
                };
                jobs.push(move |writer: &mut Writer| writer.write(job));
            }),
        })
    }

    pub fn presented(&mut self) {
        self.waiting.pop_front();
    }

    pub fn take_result(&mut self) -> Option<io::Result<String>> {
        let completion = self.completed.try_recv().ok()?;
        Some(self.finish(completion))
    }

    fn finish(&mut self, completion: io::Result<String>) -> io::Result<String> {
        self.pending -= 1;
        completion
    }
}

#[cfg(test)]
mod tests {
    use cs_engine::tasks::{PoolConfig, TaskPool};

    use super::*;

    fn pool() -> TaskPool {
        TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap()
    }

    #[test]
    fn t_set_14_two_pending_include_readback_and_skips_retry() {
        let folder = tempfile::tempdir().unwrap();
        let pool = pool();
        let mut shots = Screenshots::new(folder.path().into(), "fixture".into(), &pool.sender());
        assert!(shots.request(false, Duration::ZERO));
        assert!(!shots.next_frame().unwrap().hide_ui);
        assert!(!shots.next_frame().unwrap().hide_ui); // The prior frame was skipped.
        assert!(shots.request(true, Duration::ZERO));
        assert!(!shots.request(false, Duration::ZERO));
        assert_eq!(shots.last_drop_log, Some(Duration::ZERO));
        assert!(!shots.request(false, Duration::from_secs(9)));
        assert_eq!(shots.last_drop_log, Some(Duration::ZERO));
        assert!(!shots.request(false, Duration::from_secs(10)));
        assert_eq!(shots.last_drop_log, Some(Duration::from_secs(10)));

        (shots.next_frame().unwrap().submit)(Err(io::Error::other("synthetic readback failure")));
        shots.presented();
        assert!(!shots.request(false, Duration::from_secs(10))); // Worker still owns the slot.
        assert!(shots.next_frame().unwrap().hide_ui);
        let completion = shots.completed.recv().unwrap();
        assert!(shots.finish(completion).is_err());
        assert!(shots.request(false, Duration::from_secs(10)));
    }

    /// ENG-040, ENG-042: a screenshot is encoded and written by a job on the shared pool's `cs-worker-<n>` threads;
    /// the client starts no `screenshots` thread.
    #[test]
    fn eng_040_screenshots_run_on_the_pool_without_a_thread_of_their_own() {
        let folder = tempfile::tempdir().unwrap();
        let pool = pool();
        let mut shots = Screenshots::new(folder.path().into(), "fixture".into(), &pool.sender());
        assert!(shots.request(false, Duration::ZERO));
        let (ran_on, thread) = mpsc::channel();
        shots.jobs.push(move |_: &mut Writer| {
            let _ = ran_on.send(std::thread::current().name().map(str::to_owned));
        });
        (shots.next_frame().unwrap().submit)(Err(io::Error::other("synthetic readback failure")));
        shots.presented();
        let name = thread
            .recv_timeout(Duration::from_secs(30))
            .unwrap()
            .unwrap_or_default();
        assert!(name.starts_with("cs-worker-"), "{name}");
        let completion = shots.completed.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(shots.finish(completion).is_err());
        assert!(!crate::tasks::thread_names().contains(&"screenshots".to_owned()));
    }
}
