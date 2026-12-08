//! Ctrl-C in the tool's terminal, Ctrl-Break and closing the console window on Windows, SIGTERM and
//! SIGHUP on Unix, through tokio's signal support. Each signal arrives as one message; the handlers
//! are in place on return.

use std::sync::mpsc::{Receiver, channel};
use std::thread;

pub fn install() -> Receiver<()> {
    let (sender, receiver) = channel();
    let (installed, wait) = channel();
    let spawned = thread::Builder::new().name("signals".into()).spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
            let _ = installed.send(());
            return;
        };
        runtime.block_on(async move {
            #[cfg(unix)]
            let (mut first, mut second, mut third) = {
                use tokio::signal::unix::{SignalKind, signal};
                (
                    signal(SignalKind::interrupt()).ok(),
                    signal(SignalKind::terminate()).ok(),
                    signal(SignalKind::hangup()).ok(),
                )
            };
            #[cfg(windows)]
            // Windows ends the process about five seconds after a close; the stop request is
            // written at once and the server finishes on its own.
            let (mut first, mut second, mut third) = (
                tokio::signal::windows::ctrl_c().ok(),
                tokio::signal::windows::ctrl_break().ok(),
                tokio::signal::windows::ctrl_close().ok(),
            );
            let _ = installed.send(());
            loop {
                let first = async {
                    match &mut first {
                        Some(signal) => signal.recv().await,
                        None => std::future::pending().await,
                    }
                };
                let second = async {
                    match &mut second {
                        Some(signal) => signal.recv().await,
                        None => std::future::pending().await,
                    }
                };
                let third = async {
                    match &mut third {
                        Some(signal) => signal.recv().await,
                        None => std::future::pending().await,
                    }
                };
                let received = tokio::select! {
                    received = first => received,
                    received = second => received,
                    received = third => received,
                };
                if received.is_none() || sender.send(()).is_err() {
                    break;
                }
            }
        });
    });
    if spawned.is_ok() {
        let _ = wait.recv();
    }
    receiver
}
