//! An owner's one-shot jobs that must run one at a time and in order, as pool tasks (ENG-040, ENG-042).
//!
//! Settings saves, screenshots and the display recovery marker are short jobs on the owner's own data: each must see
//! the result of the one before (the latest settings save wins, files keep their order), but none needs a thread of
//! its own. A [`Serial`] queues them; while any wait, one task on the shared pool runs them in turn. Jobs queued
//! before the pool starts (ENG-130) wait until [`Serial::attach`].

use std::{
    collections::VecDeque,
    fmt,
    panic::AssertUnwindSafe,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use super::{Next, Owner, Stage, Task, TaskClass, TaskSender};

type Job<S> = Box<dyn FnOnce(&mut S) + Send>;

/// A queue of jobs on `S` that run in order, one at a time, on the shared pool's workers.
pub struct Serial<S> {
    inner: Arc<Inner<S>>,
}

impl<S> Clone for Serial<S> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<S> fmt::Debug for Serial<S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let queue = lock(&self.inner.queue);
        f.debug_struct("Serial")
            .field("owner", &self.inner.owner)
            .field("description", &self.inner.description)
            .field("waiting", &queue.jobs.len())
            .field("running", &queue.running)
            .field("attached", &queue.sender.is_some())
            .finish()
    }
}

struct Inner<S> {
    owner: Owner,
    class: TaskClass,
    description: Arc<str>,
    queue: Mutex<Queue<S>>,
    /// Only the running job holds this; the threads that queue jobs never wait for it.
    state: Mutex<S>,
}

struct Queue<S> {
    jobs: VecDeque<Job<S>>,
    sender: Option<TaskSender>,
    /// A task that runs the queue is queued or running.
    running: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<S: Send + 'static> Serial<S> {
    /// A queue whose jobs wait until [`Self::attach`] names the pool.
    pub fn new(owner: Owner, class: TaskClass, description: impl Into<Arc<str>>, state: S) -> Self {
        Self {
            inner: Arc::new(Inner {
                owner,
                class,
                description: description.into(),
                queue: Mutex::new(Queue {
                    jobs: VecDeque::new(),
                    sender: None,
                    running: false,
                }),
                state: Mutex::new(state),
            }),
        }
    }

    /// Runs this queue's jobs on `sender`'s pool from now on, starting with any that wait.
    pub fn attach(&self, sender: TaskSender) {
        let runner = {
            let mut queue = lock(&self.inner.queue);
            queue.sender = Some(sender);
            self.runner(&mut queue)
        };
        self.submit(runner);
    }

    /// The pool this queue runs on, once attached.
    pub fn sender(&self) -> Option<TaskSender> {
        lock(&self.inner.queue).sender.clone()
    }

    /// Queues a job after every job queued before it. It never waits for a running job.
    pub fn push(&self, job: impl FnOnce(&mut S) + Send + 'static) {
        let runner = {
            let mut queue = lock(&self.inner.queue);
            queue.jobs.push_back(Box::new(job));
            self.runner(&mut queue)
        };
        self.submit(runner);
    }

    /// For an owner whose pool never started: runs the waiting jobs on the calling thread and returns true. An
    /// attached queue is left to its pool, and this returns false.
    pub fn run_unattached(&self) -> bool {
        if lock(&self.inner.queue).sender.is_some() {
            return false;
        }
        run(&self.inner);
        true
    }

    /// The task that runs the queue, unless one is already queued or running, or there is no pool yet.
    fn runner(&self, queue: &mut Queue<S>) -> Option<(TaskSender, Task)> {
        if queue.running || queue.jobs.is_empty() {
            return None;
        }
        let sender = queue.sender.clone()?;
        queue.running = true;
        let mut runner = Runner {
            inner: Arc::clone(&self.inner),
            armed: true,
        };
        let stage = Stage::new(move || {
            run(&runner.inner);
            runner.disarm();
            Next::done(())
        });
        let task = Task::new(
            self.inner.owner,
            self.inner.class,
            Arc::clone(&self.inner.description),
            stage,
        );
        Some((sender, task))
    }

    /// Submits the runner, outside the queue's lock: a refused runner is dropped, which leaves the jobs waiting
    /// for the next [`Self::push`].
    fn submit(&self, runner: Option<(TaskSender, Task)>) {
        let Some((sender, task)) = runner else {
            return;
        };
        if let Err(error) = sender.submit(task) {
            tracing::warn!(
                owner = self.inner.owner.0,
                task = %self.inner.description,
                %error,
                "jobs could not be queued on the task pool; they wait for the next one"
            );
        }
    }
}

/// Runs jobs until the queue is empty, which ends the running task.
fn run<S>(inner: &Inner<S>) {
    let mut state = lock(&inner.state);
    loop {
        let job = {
            let mut queue = lock(&inner.queue);
            let Some(job) = queue.jobs.pop_front() else {
                queue.running = false;
                return;
            };
            job
        };
        // ENG-049, PLAT-061: caught here, also when run unattached on the calling thread, so not a crash.
        if cs_platform::crash::catch_panic(AssertUnwindSafe(|| job(&mut state))).is_err() {
            tracing::error!(
                owner = inner.owner.0,
                task = %inner.description,
                "a queued job panicked; the next one runs"
            );
        }
    }
}

/// The task that runs a queue. Dropped without running (the pool quit, or refused it), it lets the next
/// [`Serial::push`] submit another.
struct Runner<S> {
    inner: Arc<Inner<S>>,
    armed: bool,
}

impl<S> Runner<S> {
    /// The queue ran empty, which already let the next push submit a runner.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl<S> Drop for Runner<S> {
    fn drop(&mut self) {
        if self.armed {
            lock(&self.inner.queue).running = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    use super::*;
    use crate::tasks::{PoolConfig, TaskPool};

    const OWNER: Owner = Owner("serial-test");
    const PATIENCE: Duration = Duration::from_secs(30);

    fn serial() -> Serial<Vec<u32>> {
        Serial::new(OWNER, TaskClass::Normal, "serial test", Vec::new())
    }

    /// ENG-040, ENG-042: queued jobs run on the pool's `cs-worker-<n>` threads, in order and one at a time, even
    /// with several workers free.
    #[test]
    fn eng_042_serial_jobs_run_in_order_on_cs_worker_threads() {
        let pool = TaskPool::start(&PoolConfig::new(4, 65_536, 512).unwrap()).unwrap();
        let jobs = serial();
        jobs.attach(pool.sender());
        let (names, seen) = mpsc::channel();
        for index in 0..64 {
            let names = names.clone();
            jobs.push(move |state: &mut Vec<u32>| {
                state.push(index);
                let _ = names.send(thread::current().name().map(str::to_owned));
            });
        }
        let (done, finished) = mpsc::channel();
        jobs.push(move |state| {
            let _ = done.send(state.clone());
        });
        assert_eq!(
            finished.recv_timeout(PATIENCE).unwrap(),
            (0..64).collect::<Vec<_>>()
        );
        for name in seen.try_iter() {
            let name = name.unwrap_or_default();
            assert!(name.starts_with("cs-worker-"), "{name}");
        }
    }

    /// ENG-130: jobs queued before the pool starts wait for it, then run in order.
    #[test]
    fn eng_130_jobs_wait_until_the_pool_is_attached() {
        let jobs = serial();
        let (done, finished) = mpsc::channel();
        jobs.push(|state| state.push(1));
        jobs.push(move |state| {
            state.push(2);
            let _ = done.send(state.clone());
        });
        assert!(finished.recv_timeout(Duration::from_millis(100)).is_err());
        let pool = TaskPool::start(&PoolConfig::new(2, 65_536, 512).unwrap()).unwrap();
        jobs.attach(pool.sender());
        assert_eq!(finished.recv_timeout(PATIENCE).unwrap(), vec![1, 2]);
    }

    /// ENG-131: a queue whose runner the quitting pool dropped submits again once attached to another pool.
    #[test]
    fn eng_131_jobs_queued_behind_a_quit_pool_run_on_the_next() {
        let jobs = serial();
        let pool = TaskPool::start(&PoolConfig::new(1, 65_536, 512).unwrap()).unwrap();
        let (hold, release) = mpsc::channel::<()>();
        let (started, running) = mpsc::channel();
        let blocker = Stage::new(move || {
            let _ = started.send(());
            let _ = release.recv_timeout(PATIENCE);
            Next::done(())
        });
        pool.submit(Task::new(OWNER, TaskClass::Normal, "blocker", blocker))
            .unwrap();
        running.recv_timeout(PATIENCE).unwrap();
        jobs.attach(pool.sender());
        jobs.push(|state| state.push(1));
        let quit = thread::spawn(move || drop(pool));
        thread::sleep(Duration::from_millis(50));
        drop(hold);
        quit.join().unwrap();

        let next = TaskPool::start(&PoolConfig::new(1, 65_536, 512).unwrap()).unwrap();
        jobs.attach(next.sender());
        let (done, finished) = mpsc::channel();
        jobs.push(move |state| {
            let _ = done.send(state.clone());
        });
        let start = Instant::now();
        assert_eq!(finished.recv_timeout(PATIENCE).unwrap(), vec![1]);
        assert!(start.elapsed() < PATIENCE);
    }

    /// A panicking job is logged and the next one still runs.
    #[test]
    fn eng_049_a_panicking_job_does_not_stop_the_queue() {
        let pool = TaskPool::start(&PoolConfig::new(1, 65_536, 512).unwrap()).unwrap();
        let jobs = serial();
        jobs.attach(pool.sender());
        jobs.push(|_| panic!("synthetic job failure"));
        let (done, finished) = mpsc::channel();
        jobs.push(move |state| {
            state.push(7);
            let _ = done.send(state.clone());
        });
        assert_eq!(finished.recv_timeout(PATIENCE).unwrap(), vec![7]);
    }

    /// With no pool, the owner runs the waiting jobs itself.
    #[test]
    fn an_unattached_queue_runs_on_the_caller() {
        let jobs = serial();
        jobs.push(|state| state.push(3));
        assert!(jobs.run_unattached());
        let (done, finished) = mpsc::channel();
        jobs.push(move |state| {
            let _ = done.send(state.clone());
        });
        assert!(jobs.run_unattached());
        assert_eq!(finished.try_recv().unwrap(), vec![3]);
    }
}
