//! Deliberately handled panics (ENG-049, ARCH-121).
//!
//! In a process that installs the crash hook (PLAT-061), a panic is a crash unless the panicking
//! thread holds a [`cs_platform::crash::PanicsHandled`] scope. A task whose panic the server
//! handles (a session or zone task ends alone, an operator command fails) can run on any runtime
//! thread, and on another after each wait, so [`handled`] opens the scope around every poll.

use std::future::Future;

use cs_platform::crash::PanicsHandled;

/// `future`, with its panics handled by whoever awaits or joins it: each poll runs inside a
/// [`PanicsHandled`] scope on the thread that polls.
pub(crate) fn handled<F: Future>(future: F) -> impl Future<Output = F::Output> {
    let mut future = Box::pin(future);
    std::future::poll_fn(move |context| {
        let _handled = PanicsHandled::enter();
        future.as_mut().poll(context)
    })
}

/// A panic hook for tests that records whether a deliberate panic was handled.
#[cfg(test)]
pub(crate) mod probe {
    use std::panic::{self, PanicHookInfo};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

    type Hook = Box<dyn Fn(&PanicHookInfo<'_>) + Send + Sync + 'static>;

    /// Panic hooks are process-wide, so probes take turns.
    static TURN: Mutex<()> = Mutex::new(());

    /// While it lives, each panic whose payload is the marker is recorded with whether the
    /// panicking thread had a `PanicsHandled` scope open; other panics go to the previous hook,
    /// which is put back when the probe is dropped.
    pub(crate) struct Probe {
        seen: Arc<Mutex<Vec<bool>>>,
        previous: Option<Arc<Hook>>,
        _turn: MutexGuard<'static, ()>,
    }

    impl Probe {
        pub(crate) fn install(marker: &'static str) -> Self {
            let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
            let previous = Arc::new(panic::take_hook());
            let seen = Arc::new(Mutex::new(Vec::new()));
            let (record, forward) = (seen.clone(), previous.clone());
            panic::set_hook(Box::new(move |info| {
                if info.payload().downcast_ref::<&str>() == Some(&marker) {
                    record
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(cs_platform::crash::panics_handled());
                } else {
                    forward(info);
                }
            }));
            Self {
                seen,
                previous: Some(previous),
                _turn: turn,
            }
        }

        /// For each marked panic so far, whether it was handled.
        pub(crate) fn seen(&self) -> Vec<bool> {
            self.seen.lock().unwrap_or_else(PoisonError::into_inner).clone()
        }
    }

    impl Drop for Probe {
        fn drop(&mut self) {
            // The hook cannot be changed while this thread panics (a failed assertion).
            if std::thread::panicking() {
                return;
            }
            drop(panic::take_hook());
            if let Some(previous) = self.previous.take() {
                match Arc::try_unwrap(previous) {
                    Ok(previous) => panic::set_hook(previous),
                    Err(shared) => panic::set_hook(Box::new(move |info| shared(info))),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// ENG-049, ARCH-121: a task run through [`handled`] (session and zone tasks, the ban task)
    /// panics inside a `PanicsHandled` scope on whichever runtime thread polls it, also after a
    /// wait, and its join reports the panic as before.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn eng_049_a_handled_task_panics_inside_the_scope_on_every_poll() {
        const MARKER: &str = "eng-049 cs-server task probe";
        let probe = probe::Probe::install(MARKER);
        let task = tokio::spawn(handled(async {
            tokio::task::yield_now().await;
            std::panic::panic_any(MARKER)
        }));
        assert!(task.await.unwrap_err().is_panic());
        assert_eq!(probe.seen(), [true]);
    }
}
