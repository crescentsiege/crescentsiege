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

#[derive(Default)]
struct InFlight {
    total: usize,
    by_ip: HashMap<IpAddr, usize>,
}

struct Capacity {
    total: usize,
    per_ip: usize,
    in_flight: Mutex<InFlight>,
}

impl Capacity {
    fn reserve(self: &Arc<Self>, ip: IpAddr) -> Result<Slot, HashError> {
        let mut jobs = self.in_flight.lock().unwrap_or_else(PoisonError::into_inner);
        if jobs.total == self.total {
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

/// A bounded queue feeding dedicated blocking threads. No storage wait occupies a hash slot.
pub(super) struct HashPool {
    jobs: std::sync::mpsc::SyncSender<Job>,
    capacity: Arc<Capacity>,
}

impl HashPool {
    pub(super) fn new(threads: usize, queue_capacity: usize, per_ip: usize) -> io::Result<Self> {
        let slots = threads
            .checked_add(queue_capacity)
            .filter(|_| threads > 0 && queue_capacity > 0 && per_ip > 0)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "invalid password hashing pool size")
            })?;
        let (jobs, receiver) = sync_channel::<Job>(slots);
        let receiver = Arc::new(Mutex::new(receiver));
        for index in 0..threads {
            let receiver = Arc::clone(&receiver);
            thread::Builder::new()
                .name(format!("cs-password-{index}"))
                .spawn(move || {
                    while let Ok(job) = receive(&receiver) {
                        job();
                    }
                })?;
        }
        Ok(Self {
            jobs,
            capacity: Arc::new(Capacity {
                total: slots,
                per_ip,
                in_flight: Mutex::default(),
            }),
        })
    }

    /// Reserve capacity synchronously so registration can charge the quota only for admitted work.
    pub(super) fn submit<T: Send + 'static>(
        &self,
        ip: IpAddr,
        work: impl FnOnce() -> Result<T, PasswordHashError> + Send + 'static,
    ) -> Result<impl Future<Output = Result<T, HashError>>, HashError> {
        let slot = self.capacity.reserve(ip)?;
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

    #[tokio::test]
    async fn refuses_work_after_the_worker_and_queue_are_full() {
        let pool = HashPool::new(1, 1, 2).unwrap();
        let (release, wait) = std::sync::mpsc::channel();
        let first = pool
            .submit(IP, move || {
                wait.recv().unwrap();
                Ok(1)
            })
            .unwrap();
        let queued = pool.submit(IP, || Ok(2)).unwrap();
        assert!(matches!(pool.submit(OTHER_IP, || Ok(3)), Err(HashError::Busy)));

        release.send(()).unwrap();
        assert_eq!(first.await.unwrap(), 1);
        assert_eq!(queued.await.unwrap(), 2);
    }

    #[tokio::test]
    async fn one_ip_cannot_occupy_another_ips_hash_slots() {
        let pool = HashPool::new(2, 10, 2).unwrap();
        let (started, pending) = oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let running = pool
            .submit(IP, move || {
                started.send(()).unwrap();
                wait.recv().unwrap();
                Ok(())
            })
            .unwrap();
        pending.await.unwrap();
        let (finish, wait) = std::sync::mpsc::channel();
        let second = pool
            .submit(IP, move || {
                wait.recv().unwrap();
                Ok(())
            })
            .unwrap();
        drop(running);
        assert!(matches!(pool.submit(IP, || Ok(())), Err(HashError::Busy)));
        let other = pool.submit(OTHER_IP, || Ok(17)).unwrap();

        release.send(()).unwrap();
        assert_eq!(other.await.unwrap(), 17);
        finish.send(()).unwrap();
        second.await.unwrap();
        assert!(pool.submit(IP, || Ok(())).unwrap().await.is_ok());
    }

    #[tokio::test]
    async fn panicking_job_returns_an_error_and_the_same_worker_survives() {
        let pool = HashPool::new(1, 1, 1).unwrap();
        let job = pool
            .submit(IP, || -> Result<(), PasswordHashError> {
                panic!("synthetic password job failure");
            })
            .unwrap();
        assert!(matches!(job.await, Err(HashError::Panicked)));
        assert_eq!(pool.submit(IP, || Ok(7)).unwrap().await.unwrap(), 7);
    }

    /// ENG-049, ARCH-121: a panicking hashing job is handled on the pool thread that runs it (a
    /// `PanicsHandled` scope, so a process with the crash hook goes on): the job fails with
    /// `Panicked` and the worker takes the next job.
    #[tokio::test]
    async fn eng_049_a_panicking_hash_job_is_handled_on_the_pool_thread() {
        const MARKER: &str = "eng-049 cs-server hash pool probe";
        let probe = crate::panics::probe::Probe::install(MARKER);
        let pool = HashPool::new(1, 1, 1).unwrap();
        let job = pool
            .submit(IP, || -> Result<(), PasswordHashError> {
                std::panic::panic_any(MARKER)
            })
            .unwrap();
        assert!(matches!(job.await, Err(HashError::Panicked)));
        assert_eq!(pool.submit(IP, || Ok(7)).unwrap().await.unwrap(), 7);
        assert_eq!(probe.seen(), [true]);
    }
}
