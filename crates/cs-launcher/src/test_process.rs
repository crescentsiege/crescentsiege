//! Runs a test that reads captured log lines in a process of its own.
//!
//! `tracing` caches, per call site, whether any subscriber wants its events, the first time a thread reaches it.
//! While one scoped subscriber is the only dispatcher registered, that answer comes from the reaching thread's own
//! default: a test thread without a subscriber caches the call site as unwanted, and a test whose scoped subscriber
//! reads that call site's lines then loses them for the rest of the process. A test that reads captured lines runs
//! alone, in a child process of its test binary, where no other test reaches its call sites. The child also keeps
//! an idle second dispatcher registered, so a call site's interest is the union of every live subscriber's,
//! whichever of the test's own threads reaches it first.

use std::sync::OnceLock;

/// Names the test the child process runs.
const CHILD: &str = "CS_TEST_PROCESS";

/// True in the child process that runs `test`, given as `concat!(module_path!(), "::<test name>")`. In any other
/// process it runs that test alone in a child process, asserts that it ran and passed, and returns false, so the
/// caller returns at once.
pub(crate) fn alone(test: &str) -> bool {
    let name = test.split_once("::").map_or(test, |(_, path)| path);
    if std::env::var(CHILD).is_ok_and(|child| child == name) {
        static IDLE: OnceLock<tracing::Dispatch> = OnceLock::new();
        IDLE.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new()));
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().expect("the test binary's path"))
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env(CHILD, name)
        .output()
        .expect("the test binary runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("test result: ok. 1 passed"),
        "{name} in its own process ({}):\n{stdout}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    false
}
