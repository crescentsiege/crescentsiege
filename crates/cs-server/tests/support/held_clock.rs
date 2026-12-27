//! Tokio's paused clock, held still while work runs off the runtime (TST-007).
//!
//! A paused clock jumps to the next timer whenever the runtime has nothing to run. A test that
//! awaits a reply whose work runs off the runtime (the storage thread, the password hash pool)
//! leaves the runtime idle meanwhile, so under load the clock can jump past every timer up to the
//! test's own `timeout` and fail it at once, or past the server's timers, which then fire early.
//! A running `spawn_blocking` task keeps a paused clock from advancing by itself, so while one is
//! held only `tokio::time::advance` moves the clock. The same task is the wait's watchdog, in
//! real time: a held clock never ends a `timeout` on its own.
//!
//! What a held clock does not do: fire any timer the test does not advance to. A test that waits
//! for a server timer (a sweep, a transport timeout, the zone's 20 ms poll of its storage-backed
//! work) advances to it, or runs that part unheld.

use std::future::Future;
use std::pin::Pin;
use std::sync::mpsc;
use std::time::Duration;

/// Pauses Tokio's clock, runs `test` with the clock held ([`held`]), and resumes the clock.
///
/// `test` goes on the heap at once: a whole test's future is large, and carried by value
/// through these layers it overflows a debug build's test thread stack.
pub(crate) fn paused<T>(watchdog: Duration, test: impl Future<Output = T>) -> impl Future<Output = T> {
    let test = held(watchdog, test);
    async move {
        tokio::time::pause();
        let value = test.await;
        tokio::time::resume();
        value
    }
}

/// Runs `work` on the paused clock with the clock's auto-advance held off, so only
/// `tokio::time::advance` moves it. Panics once `watchdog` of real time has passed first.
pub(crate) fn held<T>(watchdog: Duration, work: impl Future<Output = T>) -> impl Future<Output = T> {
    hold(watchdog, Box::pin(work))
}

async fn hold<F: Future>(watchdog: Duration, work: Pin<Box<F>>) -> F::Output {
    let (done, wait_for_done) = mpsc::channel::<()>();
    let mut expired = tokio::task::spawn_blocking(move || wait_for_done.recv_timeout(watchdog));
    let value = tokio::select! {
        biased;
        value = work => value,
        result = &mut expired => panic!("the held clock's watchdog expired after {watchdog:?}: {result:?}"),
    };
    let _ = done.send(());
    let waited = expired.await.unwrap();
    assert!(
        waited.is_ok(),
        "the held clock's watchdog expired after {watchdog:?}"
    );
    value
}
