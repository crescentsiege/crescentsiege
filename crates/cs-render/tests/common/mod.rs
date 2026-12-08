//! Shared support for the GPU integration tests.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::panic::resume_unwind;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

/// Upper bound for one GPU test, generous enough for debug builds on a loaded machine.
pub const GPU_TEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Runs a GPU test body on its own thread and fails the test with a message if it has not
/// finished within [`GPU_TEST_TIMEOUT`], instead of letting the test binary hang. A panic in
/// the body is re-raised unchanged.
pub fn gpu_test(name: &str, body: impl FnOnce() + Send + 'static) {
    let (done, finished) = mpsc::channel();
    let runner = thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            body();
            let _ = done.send(());
        })
        .unwrap();
    match finished.recv_timeout(GPU_TEST_TIMEOUT) {
        Ok(()) | Err(RecvTimeoutError::Disconnected) => {
            if let Err(panic) = runner.join() {
                resume_unwind(panic);
            }
        }
        // The stuck thread is left behind; the process exits when the harness finishes.
        Err(RecvTimeoutError::Timeout) => {
            panic!("GPU test `{name}` did not finish within {GPU_TEST_TIMEOUT:?}; see docs/render/waiting.md")
        }
    }
}
