//! OPS-033 (Q-1698): audit lines also go to the `<file_prefix>-audit` files, from the server
//! and from an administrative command's own process alike. The log files are real; the server
//! runs in process and the administrative command is its library function under the log an
//! admin process builds (`cs-server account set-gm`).

use std::fs;
use std::path::Path;

use cs_server::admin::{self, AdminCommand, AdminContext};
use cs_server::server::Harness;
use cs_storage::{GmLevel, SqliteStorage, Storage, StorageConfig, SystemClock};
use tracing::instrument::WithSubscriber;

use super::{Content, REALM, Seed, Timed, World, gm};

/// The text of every `prefix` log file in `dir`.
fn log_text(dir: &Path, prefix: &str) -> String {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| cs_platform::log::parse_log_file_name(prefix, name).is_some())
        .collect();
    names.sort();
    names
        .iter()
        .map(|name| fs::read_to_string(dir.join(name)).unwrap())
        .collect()
}

/// OPS-033: a live GM command's audit line lands in the audit file as well as the server's
/// log, and so does the audit line of an administrative command run in its own process against
/// a stopped realm, which logs under `<file_prefix>-admin`. Ordinary lines stay out of it.
#[tokio::test]
async fn ops_033_gm_and_admin_command_audit_lines_land_in_the_audit_file() {
    let _timed = Timed::start("ops_033_audit_files");
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::ops_033_gm_and_admin_command_audit_lines_land_in_the_audit_file"
    )) {
        return;
    }
    let logs = tempfile::tempdir().unwrap();
    let release = Content::new().build();
    let mut config = Harness::config(&release.root, REALM).unwrap();
    config.log.dir = Some(logs.path().to_path_buf());
    config.log.console = false;
    let prefix = config.log.file_prefix.clone();
    let audit_prefix = format!("{prefix}-audit");
    let (subscriber, log) =
        cs_server::logging::build(&config.log.to_platform(), &config.log.audit()).unwrap();
    let log_config = config.log.clone();
    let harness = Harness::start(config).with_subscriber(subscriber).await.unwrap();
    let world = World {
        harness,
        _release: release,
    };

    let id = world
        .player(Seed::new("Warden").at(4.0, 4.0).gm(GmLevel::Helper))
        .await;
    let (_, (mut bot, _)) = world.world_session_as("Warden").await;
    let entered = bot.select_character(id.0).await.unwrap();
    bot.zone_ready(entered.zone).await.unwrap();
    assert!(gm(&mut bot, "where").await.contains("Warden"));
    // The reply follows the audit line's queueing; the flush writes what was queued.
    log.flush().unwrap();
    let audit = log_text(logs.path(), &audit_prefix);
    let line = audit
        .lines()
        .find(|line| line.contains("Warden") && line.contains("where"))
        .unwrap_or_else(|| panic!("no audit line for the GM command in:\n{audit}"));
    assert!(log_text(logs.path(), &prefix).contains(line), "{line}");
    drop(bot);
    drop(world);
    drop(log);

    // An administrative command's process, on a realm database of its own.
    let db = logs.path().join("realm.sqlite");
    {
        let storage =
            SqliteStorage::open(&db, StorageConfig::default(), std::sync::Arc::new(SystemClock)).unwrap();
        let hash = cs_storage::password::hash(
            "synthetic password",
            &cs_storage::PasswordHashConfig {
                memory_kib: 64,
                iterations: 1,
                ..cs_storage::PasswordHashConfig::default()
            },
        )
        .unwrap();
        storage.create_account("Ledger", &hash).unwrap();
    }
    let (subscriber, admin_log) =
        cs_server::logging::build(&log_config.to_platform_for_admin(), &log_config.audit()).unwrap();
    tracing::subscriber::with_default(subscriber, || {
        let ctx = crate::unlocked(|| AdminContext::open(&db, None, AdminCommand::AccountWrite)).unwrap();
        admin::account::set_gm(&ctx, "Ledger", 1, &mut Vec::new()).unwrap();
        tracing::info!("an ordinary line of the admin command");
    });
    drop(admin_log);
    let admin = log_text(logs.path(), &format!("{prefix}-admin"));
    let line = admin
        .lines()
        .find(|line| line.contains("Ledger"))
        .unwrap_or_else(|| panic!("no audit line in the admin log:\n{admin}"));
    let audit = log_text(logs.path(), &audit_prefix);
    assert!(
        audit.contains(line),
        "{line}\nis not in the audit files:\n{audit}"
    );
    assert!(!audit.contains("an ordinary line"), "{audit}");
}
