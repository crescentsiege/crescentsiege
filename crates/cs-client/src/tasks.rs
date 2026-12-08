//! The client's worker pool (ENG-040, ENG-042): started with the other threads at start-up (ENG-130) and stopped at
//! quit (ENG-131). Settings I/O, screenshots and the display recovery marker run on it as serial jobs, so the client
//! starts no threads of its own for them. The asset manager's loads run on it too (ENG-050, ENG-052).

use std::{io, time::Instant};

use cs_engine::{
    assets::manager::{AssetConfig, AssetManager},
    tasks::{CompletionSource, PoolConfig, TaskPool, TaskSender},
};

/// The running pool and the asset manager whose loads it runs. Dropping it quits it as [`Self::quit`] does.
#[derive(Debug)]
pub struct ClientTasks {
    pool: TaskPool,
    assets: AssetManager,
}

impl ClientTasks {
    /// Starts `engine.workers` threads named `cs-worker-<n>` (ENG-042), and the asset manager with `assets`' keep
    /// time, entry limit and budgets (ENG-061 to ENG-065). A thread that cannot start is a start-up error that names
    /// the key.
    pub fn start(config: &PoolConfig, assets: AssetConfig) -> io::Result<Self> {
        let logical = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
        let workers = config.worker_threads(logical);
        let pool = TaskPool::start(config).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "could not start the task pool's {workers} worker threads (engine.workers = {}): {error}",
                    config.workers()
                ),
            )
        })?;
        tracing::info!(workers = pool.workers(), "task pool started");
        let assets = AssetManager::with_config(pool.sender(), assets);
        Ok(Self { pool, assets })
    }

    /// The client's asset manager (ENG-050), whose finished loads [`Self::drain`] hands to it for the next F3.
    pub fn assets(&self) -> AssetManager {
        self.assets.clone()
    }

    /// What owners keep to submit tasks from any thread.
    pub fn sender(&self) -> TaskSender {
        self.pool.sender()
    }

    pub fn workers(&self) -> usize {
        self.pool.workers()
    }

    /// Takes finished tasks off the completion queue so that it never fills (ENG-047). The asset manager's loads go
    /// to it, to be applied at the next F3 (ENG-048, ENG-051). The other tasks are serial jobs whose owners report
    /// through their own queues, so their completions carry nothing but a failure, which is logged.
    pub fn drain(&self) {
        while let Some(completion) = self.pool.try_next() {
            let Some(completion) = self.assets.accept(completion) else {
                continue;
            };
            if let Some(failure) = completion.failure() {
                tracing::warn!(
                    owner = completion.owner().0,
                    task = completion.description(),
                    %failure,
                    "task failed"
                );
            }
        }
    }

    /// Quit (ENG-131): queued tasks are cancelled, running ones get at most two seconds, then the workers are
    /// joined; a worker still busy after that is left behind and logged.
    pub fn quit(self) {
        let start = Instant::now();
        drop(self.pool);
        tracing::debug!(elapsed_ms = start.elapsed().as_millis(), "task pool stopped");
    }
}

/// The names of this process's threads, for tests that no ad-hoc thread starts (ENG-040).
#[cfg(test)]
pub(crate) fn thread_names() -> Vec<String> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_dir("/proc/self/task")
            .map(|tasks| {
                tasks
                    .filter_map(|task| std::fs::read_to_string(task.ok()?.path().join("comm")).ok())
                    .map(|name| name.trim_end().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        thread,
        time::Duration,
    };

    use cs_engine::tasks::{Next, Owner, Stage, Task, TaskClass};

    use super::*;

    const OWNER: Owner = Owner("client-tasks-test");
    const PATIENCE: Duration = Duration::from_secs(30);

    /// ENG-040, ENG-042, ENG-130: the client's pool has `engine.workers` threads, named `cs-worker-<n>`, and
    /// tasks submitted through its sender run on them.
    #[test]
    fn eng_042_the_client_pool_starts_engine_workers_threads_named_cs_worker_n() {
        let tasks =
            ClientTasks::start(&PoolConfig::new(3, 65_536, 512).unwrap(), AssetConfig::default()).unwrap();
        assert_eq!(tasks.workers(), 3);
        let sender = tasks.sender();
        let (names, seen) = mpsc::channel();
        let (hold, release) = mpsc::channel::<()>();
        let release = Arc::new(std::sync::Mutex::new(release));
        // Three tasks that hold their workers until all three have started.
        for index in 0..3_u64 {
            let names = names.clone();
            let release = Arc::clone(&release);
            let stage = Stage::new(move || {
                let _ = names.send(thread::current().name().map(str::to_owned));
                let _ = release.lock().unwrap().recv_timeout(PATIENCE);
                Next::done(())
            });
            sender
                .submit(Task::new(OWNER, TaskClass::Blocking, "name", stage).key(index))
                .unwrap();
        }
        let mut found: Vec<String> = (0..3)
            .map(|_| seen.recv_timeout(PATIENCE).unwrap().unwrap_or_default())
            .collect();
        drop(hold);
        found.sort();
        assert_eq!(found, ["cs-worker-0", "cs-worker-1", "cs-worker-2"]);
        tasks.quit();
    }

    /// ENG-131: quit cancels queued tasks and gives running ones at most two seconds.
    #[test]
    fn eng_131_quit_cancels_queued_tasks_and_returns_within_the_limit() {
        let tasks =
            ClientTasks::start(&PoolConfig::new(2, 65_536, 512).unwrap(), AssetConfig::default()).unwrap();
        let sender = tasks.sender();
        let (started, running) = mpsc::channel();
        for _ in 0..2 {
            let started = started.clone();
            let stage = Stage::new(move || {
                let _ = started.send(());
                // Longer than the quit allows; the worker is left behind.
                thread::sleep(Duration::from_secs(5));
                Next::done(())
            });
            sender
                .submit(Task::new(OWNER, TaskClass::Blocking, "busy", stage))
                .unwrap();
        }
        for _ in 0..2 {
            running.recv_timeout(PATIENCE).unwrap();
        }
        let ran = Arc::new(AtomicUsize::new(0));
        for _ in 0..16 {
            let ran = Arc::clone(&ran);
            let stage = Stage::new(move || {
                ran.fetch_add(1, Ordering::SeqCst);
                Next::done(())
            });
            sender
                .submit(Task::new(OWNER, TaskClass::Normal, "queued", stage))
                .unwrap();
        }
        let start = Instant::now();
        tasks.quit();
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_millis(2_500), "{elapsed:?}");
        thread::sleep(Duration::from_secs(4));
        assert_eq!(ran.load(Ordering::SeqCst), 0);
        // A quit pool takes no new work.
        let stage = Stage::new(|| Next::done(()));
        assert!(
            sender
                .submit(Task::new(OWNER, TaskClass::Normal, "late", stage))
                .is_err()
        );
    }

    /// ENG-047: the drain empties the completion queue.
    #[test]
    fn eng_047_drain_takes_every_completion() {
        let tasks =
            ClientTasks::start(&PoolConfig::new(2, 65_536, 512).unwrap(), AssetConfig::default()).unwrap();
        let (done, finished) = mpsc::channel();
        for _ in 0..8 {
            let done = done.clone();
            let stage = Stage::new(move || {
                let _ = done.send(());
                Next::done(())
            });
            tasks
                .sender()
                .submit(Task::new(OWNER, TaskClass::Normal, "drained", stage))
                .unwrap();
        }
        for _ in 0..8 {
            finished.recv_timeout(PATIENCE).unwrap();
        }
        // The last result may still be on its way into the queue.
        let deadline = Instant::now() + PATIENCE;
        while tasks.pool.stats().busy > 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        tasks.drain();
        assert_eq!(tasks.pool.stats().results, 0);
    }
}
