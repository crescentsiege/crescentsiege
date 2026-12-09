//! Runs a test that reads captured log lines in a process of its own.
//!
//! `tracing` caches, per call site, whether any subscriber wants its events, the first time a thread reaches it.
//! While one scoped subscriber is the only one registered, that answer comes from the reaching thread's own
//! subscriber: a test thread without one caches the call site as unwanted, and the test whose scoped subscriber
//! reads that call site's lines then loses them for the rest of the process. A test whose assertions read lines from
//! call sites other tests also reach runs alone, in a child process of the test binary.

/// Names the test the child process runs.
const CHILD: &str = "CS_ENGINE_TEST_PROCESS";

/// True in the child process that runs `test`, given as `concat!(module_path!(), "::<test name>")`. In any other
/// process it runs that test alone in a child process, asserts that it ran and passed, and returns false, so the
/// caller returns at once.
pub(crate) fn alone(test: &str) -> bool {
    let name = test.split_once("::").map_or(test, |(_, path)| path);
    if std::env::var(CHILD).is_ok_and(|child| child == name) {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env(CHILD, name)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("test result: ok. 1 passed"),
        "{name} in its own process: {output:?}"
    );
    false
}
