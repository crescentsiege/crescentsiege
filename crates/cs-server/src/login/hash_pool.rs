use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::net::IpAddr;
use std::panic::AssertUnwindSafe;
use std::sync::mpsc::{TrySendError, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use cs_platform::crash::catch_panic;
use cs_storage::PasswordHashError;
use tokio::sync::oneshot;

type Job = Box<dyn FnOnce() + Send>;

#[derive(Debug, thiserror::Error)]
pub(super) enum HashError {
    #[error("the password hashing queue or IP group is at capacity")]
    Busy,
    #[error("the password hashing pool has stopped")]
    Closed,
    #[error("a password hashing job panicked")]
    Panicked,
    #[error(transparent)]
    Password(#[from] PasswordHashError),
}

/// Who asks for a hash slot (ACC-003, Q-1685): a source with a successful login in the last 24 h
/// may take the reserved slots; a new source may not, so a flood from new sources cannot lock
/// out returning players.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Source {
    Returning,
    New,
}

#[derive(Default)]
struct InFlight {
    total: usize,
    by_ip: HashMap<IpAddr, usize>,
}

struct Capacity {
    total: usize,
    /// Slots of `total` that only returning sources may take.
    reserved: usize,
    per_ip: usize,
    in_flight: Mutex<InFlight>,
}

impl Capacity {
    fn reserve(self: &Arc<Self>, ip: IpAddr, source: Source) -> Result<Slot, HashError> {
        let limit = match source {
            Source::Returning => self.total,
            Source::New => self.total - self.reserved,
        };
        let mut jobs = self.in_flight.lock().unwrap_or_else(PoisonError::into_inner);
        if jobs.total >= limit {
            return Err(HashError::Busy);
        }
        let count = jobs.by_ip.entry(ip).or_default();
        if *count == self.per_ip {
            return Err(HashError::Busy);
        }
        *count += 1;
        jobs.total += 1;
        Ok(Slot {
            capacity: self.clone(),
            ip,
        })
    }
}

struct Slot {
    capacity: Arc<Capacity>,
    ip: IpAddr,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut jobs = self
            .capacity
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        jobs.total -= 1;
        if let Some(count) = jobs.by_ip.get_mut(&self.ip) {
            *count -= 1;
            if *count == 0 {
                jobs.by_ip.remove(&self.ip);
            }
        }
    }
}

/// Slots taken by [`HashPool::fill_new_source_slots_for_test`], given back on drop.
#[cfg(feature = "test-hooks")]
pub(crate) struct FilledSlots {
    capacity: Arc<Capacity>,
    count: usize,
}

#[cfg(feature = "test-hooks")]
impl Drop for FilledSlots {
    fn drop(&mut self) {
        let mut jobs = self
            .capacity
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        jobs.total -= self.count;
    }
}

/// A bounded queue feeding dedicated blocking threads. No storage wait occupies a hash slot.
pub(super) struct HashPool {
    jobs: std::sync::mpsc::SyncSender<Job>,
    capacity: Arc<Capacity>,
    #[cfg(feature = "test-hooks")]
    hold: Arc<Hold>,
}

/// While held, the pool's threads start no job, so a test can fill the queue (ACC-003).
#[cfg(feature = "test-hooks")]
#[derive(Default)]
struct Hold {
    held: Mutex<bool>,
    released: std::sync::Condvar,
}

#[cfg(feature = "test-hooks")]
impl Hold {
    fn set(&self, held: bool) {
        *self.held.lock().unwrap_or_else(PoisonError::into_inner) = held;
        self.released.notify_all();
    }

    fn wait(&self) {
        let held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        drop(
            self.released
                .wait_while(held, |held| *held)
                .unwrap_or_else(PoisonError::into_inner),
        );
    }
}

impl HashPool {
    /// `reserved` of the `queue_capacity` queue slots are kept for returning sources.
    pub(super) fn new(
        threads: usize,
        queue_capacity: usize,
        reserved: usize,
        per_ip: usize,
    ) -> io::Result<Self> {
        let slots = threads
            .checked_add(queue_capacity)
            .filter(|_| threads > 0 && queue_capacity > 0 && per_ip > 0 && reserved <= queue_capacity)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "invalid password hashing pool size")
            })?;
        let (jobs, receiver) = sync_channel::<Job>(slots);
        let receiver = Arc::new(Mutex::new(receiver));
        #[cfg(feature = "test-hooks")]
        let hold = Arc::new(Hold::default());
        for index in 0..threads {
            let receiver = Arc::clone(&receiver);
            #[cfg(feature = "test-hooks")]
            let hold = Arc::clone(&hold);
            thread::Builder::new()
                .name(format!("cs-password-{index}"))
                .spawn(move || {
                    while let Ok(job) = receive(&receiver) {
                        #[cfg(feature = "test-hooks")]
                        hold.wait();
                        job();
                    }
                })?;
        }
        Ok(Self {
            jobs,
            capacity: Arc::new(Capacity {
                total: slots,
                reserved,
                per_ip,
                in_flight: Mutex::default(),
            }),
            #[cfg(feature = "test-hooks")]
            hold,
        })
    }

    /// Hold or release the pool's threads: while held, admitted jobs wait in their slots.
    #[cfg(feature = "test-hooks")]
    pub(super) fn hold_for_test(&self, held: bool) {
        self.hold.set(held);
    }

    /// Jobs admitted and not yet finished, running or queued.
    #[cfg(feature = "test-hooks")]
    pub(super) fn jobs_for_test(&self) -> usize {
        self.capacity
            .in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .total
    }

    /// Takes, without a job, the slots new sources may still take, as a flood from new sources
    /// would: until the guard drops, only returning sources are admitted, to the reserved slots
    /// (ACC-003, Q-1685).
    #[cfg(feature = "test-hooks")]
    pub(super) fn fill_new_source_slots_for_test(&self) -> FilledSlots {
        let capacity = &self.capacity;
        let mut jobs = capacity.in_flight.lock().unwrap_or_else(PoisonError::into_inner);
        let count = (capacity.total - capacity.reserved).saturating_sub(jobs.total);
        jobs.total += count;
        FilledSlots {
            capacity: Arc::clone(capacity),
            count,
        }
    }

    /// Reserve capacity synchronously so registration can charge the quota only for admitted work.
    pub(super) fn submit<T: Send + 'static>(
        &self,
        ip: IpAddr,
        source: Source,
        work: impl FnOnce() -> Result<T, PasswordHashError> + Send + 'static,
    ) -> Result<impl Future<Output = Result<T, HashError>>, HashError> {
        let slot = self.capacity.reserve(ip, source)?;
        let (reply, result) = oneshot::channel();
        self.jobs
            .try_send(Box::new(move || {
                if !reply.is_closed() {
                    let result = match catch_panic(AssertUnwindSafe(work)) {
                        Ok(result) => result.map_err(HashError::Password),
                        Err(_) => Err(HashError::Panicked),
                    };
                    drop(slot);
                    let _ = reply.send(result);
                }
            }))
            .map_err(|err| match err {
                TrySendError::Full(_) => HashError::Busy,
                TrySendError::Disconnected(_) => HashError::Closed,
            })?;
        Ok(async move { result.await.map_err(|_| HashError::Closed)? })
    }
}

fn receive(receiver: &Mutex<std::sync::mpsc::Receiver<Job>>) -> Result<Job, std::sync::mpsc::RecvError> {
    receiver.lock().unwrap_or_else(PoisonError::into_inner).recv()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::panic, clippy::unwrap_used)]

    use super::*;
    use std::net::Ipv4Addr;

    const IP: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
    const OTHER_IP: IpAddr = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));

    /// ACC-003 (Q-1685): new sources stop short of the reserved queue slots; a returning source
    /// still gets one, and may take the last of them. A reserve larger than the queue is refused.
    #[tokio::test]
    async fn acc_003_new_sources_cannot_take_the_slots_reserved_for_returning_sources() {
        // One thread and four queue slots, two of them reserved: new sources get three slots.
        let pool = HashPool::new(1, 4, 2, 1).unwrap();
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let wait = Arc::new(Mutex::new(wait));
        let new = |last: u8| IpAddr::V4(Ipv4Addr::new(198, 51, 100, last));
        let held = |wait: Arc<Mutex<std::sync::mpsc::Receiver<()>>>| {
            move || {
                wait.lock().unwrap().recv().unwrap();
                Ok(())
            }
        };
        let mut jobs = Vec::new();
        for last in 1..=3 {
            jobs.push(pool.submit(new(last), Source::New, held(wait.clone())).unwrap());
        }
        for last in 4..=9 {
            assert!(
                matches!(
                    pool.submit(new(last), Source::New, || Ok(())),
                    Err(HashError::Busy)
                ),
                "new source {last} took a reserved slot"
            );
        }
        let returning = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 1));
        jobs.push(
            pool.submit(returning, Source::Returning, held(wait.clone()))
                .unwrap(),
        );
        // A new source is still refused with one reserved slot left; a returning one takes it.
        assert!(matches!(
            pool.submit(new(10), Source::New, || Ok(())),
            Err(HashError::Busy)
        ));
        let other = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 2));
        jobs.push(pool.submit(other, Source::Returning, held(wait.clone())).unwrap());
        // The pool is full for everyone now.
        let third = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 3));
        assert!(matches!(
            pool.submit(third, Source::Returning, || Ok(())),
            Err(HashError::Busy)
        ));

        for _ in &jobs {
            release.send(()).unwrap();
        }
        for job in jobs {
            job.await.unwrap();
        }
        // Released slots are open to new sources again.
        pool.submit(new(11), Source::New, || Ok(()))
            .unwrap()
            .await
            .unwrap();

        assert!(HashPool::new(1, 4, 5, 1).is_err());
        assert!(HashPool::new(1, 4, 4, 1).is_ok());
    }

    #[tokio::test]
    async fn refuses_work_after_the_worker_and_queue_are_full() {
        let pool = HashPool::new(1, 1, 0, 2).unwrap();
        let (release, wait) = std::sync::mpsc::channel();
        let first = pool
            .submit(IP, Source::New, move || {
                wait.recv().unwrap();
                Ok(1)
            })
            .unwrap();
        let queued = pool.submit(IP, Source::New, || Ok(2)).unwrap();
        assert!(matches!(
            pool.submit(OTHER_IP, Source::New, || Ok(3)),
            Err(HashError::Busy)
        ));

        release.send(()).unwrap();
        assert_eq!(first.await.unwrap(), 1);
        assert_eq!(queued.await.unwrap(), 2);
    }

    #[tokio::test]
    async fn one_ip_cannot_occupy_another_ips_hash_slots() {
        let pool = HashPool::new(2, 10, 0, 2).unwrap();
        let (started, pending) = oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let running = pool
            .submit(IP, Source::New, move || {
                started.send(()).unwrap();
                wait.recv().unwrap();
                Ok(())
            })
            .unwrap();
        pending.await.unwrap();
        let (finish, wait) = std::sync::mpsc::channel();
        let second = pool
            .submit(IP, Source::New, move || {
                wait.recv().unwrap();
                Ok(())
            })
            .unwrap();
        drop(running);
        assert!(matches!(
            pool.submit(IP, Source::New, || Ok(())),
            Err(HashError::Busy)
        ));
        let other = pool.submit(OTHER_IP, Source::New, || Ok(17)).unwrap();

        release.send(()).unwrap();
        assert_eq!(other.await.unwrap(), 17);
        finish.send(()).unwrap();
        second.await.unwrap();
        assert!(pool.submit(IP, Source::New, || Ok(())).unwrap().await.is_ok());
    }

    #[tokio::test]
    async fn panicking_job_returns_an_error_and_the_same_worker_survives() {
        let pool = HashPool::new(1, 1, 0, 1).unwrap();
        let job = pool
            .submit(IP, Source::New, || -> Result<(), PasswordHashError> {
                panic!("synthetic password job failure");
            })
            .unwrap();
        assert!(matches!(job.await, Err(HashError::Panicked)));
        assert_eq!(pool.submit(IP, Source::New, || Ok(7)).unwrap().await.unwrap(), 7);
    }

    /// ENG-049, ARCH-121: a panicking hashing job is handled on the pool thread that runs it (a
    /// `PanicsHandled` scope, so a process with the crash hook goes on): the job fails with
    /// `Panicked` and the worker takes the next job.
    #[tokio::test]
    async fn eng_049_a_panicking_hash_job_is_handled_on_the_pool_thread() {
        const MARKER: &str = "eng-049 cs-server hash pool probe";
        let probe = crate::panics::probe::Probe::install(MARKER);
        let pool = HashPool::new(1, 1, 0, 1).unwrap();
        let job = pool
            .submit(IP, Source::New, || -> Result<(), PasswordHashError> {
                std::panic::panic_any(MARKER)
            })
            .unwrap();
        assert!(matches!(job.await, Err(HashError::Panicked)));
        assert_eq!(pool.submit(IP, Source::New, || Ok(7)).unwrap().await.unwrap(), 7);
        assert_eq!(probe.seen(), [true]);
    }
}
