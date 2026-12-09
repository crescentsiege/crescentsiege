//! The server's log queues (SRV-010, ARCH-120, Q-1682): every thread hands its lines to a
//! bounded queue and one writer thread writes the file, so a log file that stalls never stalls a
//! zone. The stall is the real file's: the writer starts each new part under a file lock, and
//! the test holds that lock, as a disk that stops answering holds the writer.

use std::fs::{self, OpenOptions};
use std::path::Path;

use cs_server::config::ServerConfig;
use tokio::time::timeout;

use super::{Content, Seed, Timed, WATCHDOG, WORLD, World, test_process, zone_barrier};

/// The tick a character entering `zone` is told.
async fn entry_tick(world: &World, name: &str, zone: u16) -> u32 {
    let mut seed = Seed::new(name).at(12.0, 12.0);
    seed.zone = zone;
    let id = world.player(seed).await;
    let (mut session, _) = world.world_session(name).await;
    let entered = session.select_character(id.0).await.unwrap();
    assert_eq!(entered.zone, zone);
    entered.tick
}

/// The text of every `prefix` log file in `dir`, oldest part first.
fn log_text(dir: &Path, prefix: &str) -> String {
    let mut parts: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?;
            cs_platform::log::parse_log_file_name(prefix, name).map(|key| (key, path.clone()))
        })
        .collect();
    parts.sort();
    parts
        .into_iter()
        .map(|(_, path)| fs::read_to_string(path).unwrap())
        .collect()
}

/// SRV-010, ARCH-120, SRV-030: while the log file does not take a single line, zone 1 runs 100
/// ticks with its own refused-request lines and another task's lines logged on the same
/// runtime thread, and zone 2 ticks too. No log call waits: the lines past the queue are
/// dropped and counted, the status line carries the count, and once the file is back the log
/// says how many were dropped and takes new lines. (The test runs in a process of its own: it
/// installs the process's logger, as `cs-server run` does.)
#[tokio::test]
async fn ops_srv_010_a_stalled_log_file_never_stalls_a_zone_tick() {
    if !test_process::alone(concat!(
        module_path!(),
        "::ops_srv_010_a_stalled_log_file_never_stalls_a_zone_tick"
    )) {
        return;
    }
    let _timed = Timed::start("ops_srv_010_log");
    let logs = tempfile::tempdir().unwrap();
    let dir = logs.path().to_path_buf();
    // The `[log]` section the server runs with. Its logger starts first, as in `cs-server run`:
    // the server's tasks keep the logger that was current when they were spawned.
    let mut log_config = ServerConfig::load_with_env(None, &Default::default(), &[])
        .unwrap()
        .log;
    log_config.dir = Some(dir.clone());
    log_config.console = false;
    // The zone's refused target requests are `debug` lines.
    log_config.filter = Some("cs_server::zone::npc::combat=debug".to_owned());
    log_config.queue_lines = 256;
    log_config.max_files = 100;
    let mut settings = log_config.to_platform();
    assert_eq!(settings.queue_lines, 256);
    // Parts of 4,000 bytes: two of the test's 3.8 KB lines never fit in one.
    settings.max_file_bytes = 4_000;
    let prefix = settings.file_prefix.clone();
    let log = cs_server::logging::init(&settings, log_config.audit_queue_lines).unwrap();
    let world = World::start_with(Content::new(), |config| {
        config.log = log_config;
        config.limits.rate_combat_burst = 10_000;
    })
    .await;

    let first = entry_tick(&world, "First", 1).await;
    let other = entry_tick(&world, "Other", 2).await;
    let watcher = world.player(Seed::new("Watcher")).await;
    let (mut bot, entity, _) = world.join("Watcher", watcher).await;

    let long = "x".repeat(3_800);
    tracing::info!("a long line {long}");
    log.flush().unwrap();
    // The stall: a new part waits for the retention lock, held here until the file is back.
    let stall = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(format!(".{prefix}.log-retention.lock")))
        .unwrap();
    stall.lock().unwrap();
    // The writer starts a new part for the first of these lines that does not fit (the second
    // at the latest), and waits.
    for line in 1..=2 {
        tracing::info!(line, "the log file stalls here {long}");
    }

    // A log call that waited for the file would hold the test's runtime thread, which runs
    // every zone, session and task here, and the watchdog would fire.
    let mut sent = 0u64;
    timeout(WATCHDOG, async {
        for tick in 1..=100u32 {
            for target in 0..4 {
                // No such entity: zone 1 logs each refusal.
                bot.target_hp(60_000 + tick * 4 + target).unwrap();
            }
            zone_barrier(&mut bot, entity).await;
            tokio::spawn(async move {
                for line in 0..10 {
                    tracing::info!(tick, line, "another task logs");
                }
            })
            .await
            .unwrap();
            sent += 10;
            world.tick_zone(WORLD, 1, 1).await.unwrap();
        }
        world.tick_zone(WORLD, 2, 3).await.unwrap();
    })
    .await
    .expect("a log call waited for the stalled log file");

    // Every tick ran: each zone is at its own count.
    assert_eq!(entry_tick(&world, "Late", 1).await, first + 100);
    assert_eq!(entry_tick(&world, "Later", 2).await, other + 3);

    // The writer took at most two lines after the lock and the queue holds 256; the rest of
    // the test's own lines, and more, were dropped and counted.
    let dropped = log.dropped_lines();
    assert!(dropped >= sent - 258, "{dropped} dropped of {sent} sent");
    assert!(cs_server::logging::dropped_log_lines() >= dropped);
    let status = world.server().status().unwrap();
    assert!(status.log_dropped_lines >= dropped, "{status}");
    assert!(
        status
            .to_string()
            .contains(&format!("; log lines dropped {}", status.log_dropped_lines)),
        "{status}"
    );

    // Q-1682: an audit line logged while ordinary lines drop takes a place in its own queue.
    tracing::info!(
        event = "ops_command",
        command = "notice",
        ok = true,
        "an operator command during the stall"
    );

    // The file is back: the writer writes what the queue held, then how many were dropped.
    stall.unlock().unwrap();
    log.flush().unwrap();
    tracing::info!("the log file is back");
    log.flush().unwrap();
    world.end().await;
    log.flush().unwrap();
    let text = log_text(&dir, &prefix);
    let reported: u64 = text
        .lines()
        .filter_map(|line| line.split_once(" WARN cs_server::logging the log queue was full: "))
        .map(|(_, count)| {
            count
                .strip_suffix(" lines dropped")
                .unwrap()
                .parse::<u64>()
                .unwrap()
        })
        .sum();
    assert_eq!(reported, log.dropped_lines(), "every dropped line is reported");
    assert!(
        text.contains(" TargetHpRequest refused zone=1 "),
        "the zone's own lines are logged"
    );
    for line in 1..=2 {
        assert!(text.contains(&format!(" the log file stalls here {long} line={line}\n")));
    }
    assert!(text.contains(" the log file is back\n"));
    assert!(text.contains(" an operator command during the stall event=\"ops_command\" "));
}
