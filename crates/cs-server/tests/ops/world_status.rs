//! SRV-031, SES-001, SES-006 (Q-1695): `cs-server world status` on the real binary, through the
//! status socket, with players behind the forwarder. Kept apart from the other drills; it uses
//! their realm, players and helpers.

use std::os::unix::fs::MetadataExt as _;

use cs_bot::proto::{WorldStatus, WorldTicket};
use cs_storage::GmLevel;

use super::*;

/// The operator's `cs-server <args> --config <file>`, as [`Realm::cli`] runs it, with the
/// command's process ID, which its audit line names.
fn operator(realm: &Realm, args: &[&str]) -> (Output, u32) {
    let child = cmd_with_clean_env()
        .current_dir(&realm.state)
        .args(args)
        .arg("--config")
        .arg(&realm.config)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id();
    (child.wait_with_output().unwrap(), pid)
}

/// The server log's line that holds `needle`, once the log writer has written it; the line
/// without its time stamp.
async fn logged(server: &ServerProcess, needle: &str) -> String {
    let deadline = Instant::now() + WAIT;
    loop {
        let log = server.log_text();
        if let Some(line) = log.lines().find(|line| line.contains(needle)) {
            let (_, rest) = line.split_once(' ').unwrap();
            return rest.to_owned();
        }
        assert!(Instant::now() < deadline, "no {needle:?} in the log:\n{log}");
        sleep(Duration::from_millis(25)).await;
    }
}

/// One login through the forwarder, then `SelectServer` for world 1: its answer.
async fn select(realm: &Realm, player: &Player) -> Result<WorldTicket, BotError> {
    let (mut bot, answer) = login(
        realm.forwarder.public,
        &realm.tls,
        player.source,
        player.account,
        PASSWORD,
    )
    .await;
    answer.unwrap();
    timeout(WAIT, bot.select_server(1)).await.unwrap()
}

/// The status world 1 is listed with after a login through the forwarder.
async fn listed(realm: &Realm, player: &Player) -> WorldStatus {
    let (mut bot, answer) = login(
        realm.forwarder.public,
        &realm.tls,
        player.source,
        player.account,
        PASSWORD,
    )
    .await;
    answer.unwrap();
    timeout(WAIT, bot.server_list()).await.unwrap().unwrap().worlds[0].status
}

/// SRV-031, SES-001, SES-006 (Q-1695): `cs-server world status 1 maintenance` while a player is
/// in the world: the player stays and is still served, a new player is refused at selection with
/// `Disconnect { maintenance }`, a GM enters through its ticket, and the audit line is exactly
/// the caller, the command, the world and both statuses. `world status 1 open` lets the new
/// player in. An unknown world and an unknown status are refused, and a change the server is
/// still holding is gone after a restart, which reads the configured `open` again; with no
/// server the command fails cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn srv_031_ses_001_world_status_maintenance_live_then_open_and_a_restart_reads_the_config() {
    let built = drill_release();
    let release = Release::of(&built);
    let mut realm = Realm::new(&release, "", "").await;
    let players = realm.seed(&[
        Seat {
            account: "Settler",
            hero: "Hearthkeep",
            zone: 1,
            position: [6.0, 0.0, 6.0],
        },
        Seat {
            account: "Newcomer",
            hero: "Waystray",
            zone: 1,
            position: [7.0, 0.0, 6.0],
        },
        Seat {
            account: "Steward",
            hero: "Lanternward",
            zone: 1,
            position: [8.0, 0.0, 6.0],
        },
        Seat {
            account: "Onlooker",
            hero: "Farglance",
            zone: 1,
            position: [9.0, 0.0, 6.0],
        },
    ]);
    let [settler, newcomer, steward, onlooker] = [&players[0], &players[1], &players[2], &players[3]];
    {
        let db = SqliteStorage::open_default(&realm.db).unwrap();
        let account = db.get_account_by_name(steward.account).unwrap().unwrap();
        db.set_gm_level(account.id, GmLevel::GameMaster).unwrap();
    }
    let uid = fs::metadata(&realm.state).unwrap().uid();
    let socket = default_status_socket(&realm.db);

    let mut server = realm.start(&[]).await;
    let mut resident = realm.enter(settler).await;

    // The operator closes the world.
    let (output, pid) = operator(&realm, &["world", "status", "1", "maintenance"]);
    assert_eq!(succeeded(&output), "world 1 status maintenance (was open)\n");
    assert_eq!(
        logged(&server, "command=world status 1 maintenance").await,
        format!(
            "INFO cs_server::ops::serve status socket command event=\"ops_command\" uid={uid} \
             pid=Some({pid}) command=world status 1 maintenance ok=true world=1 \
             old_status=\"open\" new_status=\"maintenance\""
        )
    );

    // A new player is refused at selection; the list shows why.
    assert_eq!(listed(&realm, onlooker).await, WorldStatus::Maintenance);
    assert!(matches!(
        select(&realm, newcomer).await,
        Err(BotError::Disconnected(DisconnectReason::Maintenance))
    ));

    // A GM enters, and the player already inside stays: it sees the GM arrive and is answered.
    let steward_in = realm.enter(steward).await;
    receive(&mut resident.bot, "the GM's arrival", |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.id == steward_in.me() => Some(()),
        _ => None,
    })
    .await;
    resident.read_by_server(steward_in.me()).await;

    // Open again: the new player enters.
    let (output, pid) = operator(&realm, &["world", "status", "1", "open"]);
    assert_eq!(succeeded(&output), "world 1 status open (was maintenance)\n");
    assert_eq!(
        logged(&server, "command=world status 1 open").await,
        format!(
            "INFO cs_server::ops::serve status socket command event=\"ops_command\" uid={uid} \
             pid=Some({pid}) command=world status 1 open ok=true world=1 \
             old_status=\"maintenance\" new_status=\"open\""
        )
    );
    let newcomer_in = realm.enter(newcomer).await;
    resident.read_by_server(newcomer_in.me()).await;

    // A world the server does not host, and a status that does not exist.
    let output = realm.cli(&["world", "status", "7", "locked"]);
    assert_eq!(
        (output.status.code(), failed(&output).as_str()),
        (Some(1), "cs-server: unknown world 7; this server hosts world 1\n")
    );
    let output = realm.cli(&["world", "status", "1", "closed"]);
    let stderr = failed(&output);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("invalid value 'closed'")
            && stderr.contains("[possible values: open, locked, maintenance]"),
        "{stderr}"
    );
    assert!(
        server
            .log_text()
            .contains("command=world status 7 locked ok=false world=7"),
        "{}",
        server.log_text()
    );

    // Locked when the server stops: the restart reads the configured `open` again.
    succeeded(&realm.cli(&["world", "status", "1", "locked"]));
    assert_eq!(listed(&realm, onlooker).await, WorldStatus::Locked);
    drop((resident, steward_in, newcomer_in));
    server.terminate();
    server.exits_cleanly().await;

    // Live only: with no server it fails cleanly.
    refused_without_a_server(&realm.cli(&["world", "status", "1", "open"]), &socket);

    let mut server = realm.start(&[]).await;
    assert_eq!(listed(&realm, onlooker).await, WorldStatus::Open);
    let newcomer_in = realm.enter(newcomer).await;
    drop(newcomer_in);
    server.terminate();
    server.exits_cleanly().await;
    drop(built);
}
