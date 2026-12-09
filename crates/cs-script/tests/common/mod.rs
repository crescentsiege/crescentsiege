//! Shared helpers: log capture, and loading hosts from inline chunks.
#![allow(dead_code)]

use std::cell::RefCell;
use std::io;
use std::sync::OnceLock;

use cs_script::{HostOptions, LoadError, RuleSignature, ScriptConfig, ScriptHost};

thread_local! {
    static CAPTURED: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Writes log output into the current thread's buffer. Tests run on their own threads and the host logs on
/// the calling thread, so each test sees only its own lines.
struct ThreadWriter;

impl io::Write for ThreadWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        CAPTURED.with(|c| c.borrow_mut().extend_from_slice(buf));
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The current test thread's captured log.
pub struct Logs;

impl Logs {
    pub fn text(&self) -> String {
        CAPTURED.with(|c| String::from_utf8_lossy(&c.borrow()).into_owned())
    }

    /// Lines that contain every needle.
    pub fn lines_with(&self, needles: &[&str]) -> Vec<String> {
        self.text()
            .lines()
            .filter(|l| needles.iter().all(|n| l.contains(n)))
            .map(str::to_owned)
            .collect()
    }

    pub fn clear(&self) {
        CAPTURED.with(|c| c.borrow_mut().clear());
    }
}

/// Runs `f` with `tracing` output at debug level and above captured for this thread. One global
/// subscriber serves every test: scoped subscribers race on `tracing`'s callsite cache when tests run in
/// parallel.
pub fn with_logs<R>(f: impl FnOnce(&Logs) -> R) -> R {
    // An idle second dispatcher, registered first and kept, makes every call site's interest the union of all
    // registered subscribers', so a call site another thread reaches while the global default is being installed
    // is not cached as unwanted.
    static IDLE: OnceLock<tracing::Dispatch> = OnceLock::new();
    IDLE.get_or_init(|| {
        let idle = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new());
        let subscriber = tracing_subscriber::fmt()
            .with_writer(|| ThreadWriter)
            .with_ansi(false)
            .with_max_level(tracing::Level::DEBUG)
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
        idle
    });
    Logs.clear();
    f(&Logs)
}

/// The default limits, except a wall-clock limit long enough that a test's outcome never depends on how busy
/// the machine is (the time limit is the one host-dependent failure; its own tests set it explicitly).
pub fn config() -> ScriptConfig {
    ScriptConfig {
        time_limit_ms: 10_000,
        ..ScriptConfig::default()
    }
}

/// Default options with [`config`].
pub fn options() -> HostOptions {
    HostOptions::default().with_config(config())
}

/// Loads a host from `(path, source)` chunks with [`options`].
pub fn load(chunks: &[(&str, &str)], sigs: Vec<RuleSignature>) -> Result<ScriptHost, LoadError> {
    ScriptHost::load(chunks, sigs, options())
}

/// Loads a host, panicking with the load error.
pub fn host(chunks: &[(&str, &str)], sigs: Vec<RuleSignature>) -> ScriptHost {
    match load(chunks, sigs) {
        Ok(h) => h,
        Err(e) => panic!("load failed:\n{e}"),
    }
}

/// Loads a host with options, panicking with the load error.
pub fn host_with(chunks: &[(&str, &str)], sigs: Vec<RuleSignature>, options: HostOptions) -> ScriptHost {
    match ScriptHost::load(chunks, sigs, options) {
        Ok(h) => h,
        Err(e) => panic!("load failed:\n{e}"),
    }
}
