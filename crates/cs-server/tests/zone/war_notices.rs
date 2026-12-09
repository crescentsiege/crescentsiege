//! WAR-111, WAR-112, WAR-115 and SRV-031 through the real status socket and world transport.

use std::fs;
use std::path::Path;
use std::process::Output;

use tracing::instrument::WithSubscriber as _;

use super::*;
use crate::network_support::Audit;
use crate::{AssetKind, Role, cmd_with_clean_env};

const STRIP: &str = "operator/strip.toml";
const LINES: &str = "operator/entry.txt";

fn notices_release() -> BuiltRelease {
    let manifest = cs_testdata::build_files()
        .unwrap()
        .remove("profile/profile.toml")
        .unwrap();
    build_synthetic_release(ReleaseOverrides {
        profile_values: Some((
            "war",
            "notices_file = 'operator/entry.txt'\nstrip_file = 'operator/strip.toml'",
        )),
        profile_manifest: Some(
            String::from_utf8(manifest)
                .unwrap()
                .replace("values = [\"looks\"]", "values = [\"looks\", \"war\", \"wkc\"]"),
        ),
        extra_assets: BTreeMap::from([(
            "profile/wkc.toml",
            (
                AssetKind::Profile,
                Role::Client,
                b"strip = { styles = ['quest', 'notice'] }".to_vec(),
            ),
        )]),
        ..Default::default()
    })
}

async fn cli(config: &Path, args: &[&str]) -> Output {
    let mut command = cmd_with_clean_env();
    command.args(args).arg("--config").arg(config);
    tokio::task::spawn_blocking(move || command.output().unwrap())
        .await
        .unwrap()
}

fn succeeded(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

async fn entry_messages(bot: &mut Bot, character: CharId, lines: &[&str], pairs: &[(&str, &str)]) {
    let entry = timeout(WAIT, bot.select_character(character.0))
        .await
        .unwrap()
        .unwrap();
    if !lines.is_empty() {
        assert_eq!(
            timeout(WAIT, bot.recv()).await.unwrap().unwrap(),
            S::NoticeLines(p::NoticeLines {
                lines: lines.iter().map(ToString::to_string).collect()
            }),
        );
    }
    if !pairs.is_empty() {
        let items = pairs
            .iter()
            .enumerate()
            .map(|(index, (title, text))| p::StripItem {
                key: format!("notice.{}", index + 1),
                style: 1,
                order: index as u8,
                label: p::Text::Literal((*title).into()),
                text: p::Text::Literal((*text).into()),
                minutes: None,
            })
            .collect();
        assert_eq!(
            timeout(WAIT, bot.recv()).await.unwrap().unwrap(),
            S::StripItems(p::StripItems {
                op: p::StripOp::Set,
                items,
                keys: Vec::new()
            }),
        );
    }
    let ready = timeout(WAIT, bot.zone_ready(entry.zone)).await.unwrap().unwrap();
    assert!(matches!(ready.war_events.first(), Some(S::ServerClock(_))));
    assert!(
        !ready
            .war_events
            .iter()
            .any(|message| matches!(message, S::NoticeLines(_) | S::StripItems(_)))
    );
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn server_clock_broadcasts_once_per_wall_clock_hour() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, mut config, tls) = fixture(&release);
    let clock = config.war.set_clock_for_test(3_599);
    config.war.utc_offset_minutes = 330;
    seed(&config, &["North", "South"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let north = setup(&db, "North", "North", 1, [5.0, 0.0, 5.0]);
    let south = setup(&db, "South", "South", 2, [5.0, 0.0, 5.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let mut first = world(&server, tls.clone(), "North").await;
    let mut second = world(&server, tls, "South").await;
    let is_clock = |message: &S| matches!(message, S::ServerClock(_));
    let packet = |utc| {
        S::ServerClock(p::ServerClock {
            utc,
            offset_minutes: 330,
        })
    };
    for (bot, character) in [(&mut first, north), (&mut second, south)] {
        let entry = timeout(WAIT, bot.select_character(character.0))
            .await
            .unwrap()
            .unwrap();
        let ready = timeout(WAIT, bot.zone_ready(entry.zone)).await.unwrap().unwrap();
        let mut clocks = ready.war_events.into_iter().filter(is_clock);
        assert_eq!(clocks.next(), Some(packet(3_599)));
        assert_eq!(clocks.next(), None);
    }

    for (utc, new_hour) in [(3_600, true), (3_660, false), (7_201, true)] {
        clock.set(utc);
        if new_hour {
            for bot in [&mut first, &mut second] {
                assert_eq!(next(bot, is_clock).await, packet(utc.try_into().unwrap()));
            }
        }
        // Keep wall time fixed across further war ticks to detect duplicate broadcasts.
        sleep(Duration::from_millis(750)).await;
        for bot in [&mut first, &mut second] {
            session_barrier(bot, is_clock).await;
        }
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn entry_notices_reload_as_a_pair_and_bad_reload_keeps_both() {
    let release = notices_release();
    let (_work, config_file, mut config, tls) = fixture(&release);
    let accounts = ["First", "Second", "Third", "Fourth"];
    seed(&config, &accounts);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let characters = accounts.map(|account| setup(&db, account, account, 1, [5.0, 0.0, 5.0]));
    drop(db);

    // When content.path names a manifest inside channels/, paths still use the store root.
    config.content.path = release.root.join("channels/live.release");
    fs::create_dir(release.root.join("operator")).unwrap();
    let lines_path = release.root.join(LINES);
    let strip_path = release.root.join(STRIP);
    fs::write(&lines_path, "Market hours\r\n\r\n#\nMeet at the fountain\n").unwrap();
    fs::write(&strip_path, "[[item]]\ntitle = 'Festival'\ntext = 'Bring a lantern'\n[[item]]\ntitle = 'Help'\ntext = 'Ask at the gate'\n").unwrap();
    let server = Server::start(config).await.unwrap();

    let mut first = world(&server, tls.clone(), accounts[0]).await;
    entry_messages(
        &mut first,
        characters[0],
        &["Market hours", "", "#", "Meet at the fountain"],
        &[("Festival", "Bring a lantern"), ("Help", "Ask at the gate")],
    )
    .await;

    fs::write(&lines_path, "New hours\n").unwrap();
    fs::write(
        &strip_path,
        "[[item]]\ntitle = 'Repairs'\ntext = 'Use the side gate'\n",
    )
    .unwrap();
    assert_eq!(
        succeeded(cli(&config_file, &["reload-notices"]).await),
        "entry notices reloaded\n"
    );
    session_barrier(&mut first, |message| {
        matches!(message, S::NoticeLines(_) | S::StripItems(_))
    })
    .await;
    let mut second = world(&server, tls.clone(), accounts[1]).await;
    entry_messages(
        &mut second,
        characters[1],
        &["New hours"],
        &[("Repairs", "Use the side gate")],
    )
    .await;

    fs::write(&lines_path, "This must never appear\n").unwrap();
    fs::write(&strip_path, "[[item]]\ntitle = 'Incomplete'\n").unwrap();
    let failed = cli(&config_file, &["reload-notices"]).await;
    assert!(!failed.status.success());
    let error = String::from_utf8_lossy(&failed.stderr);
    assert!(
        error.contains(strip_path.to_str().unwrap()) && error.contains("missing field"),
        "{error}"
    );
    let mut third = world(&server, tls.clone(), accounts[2]).await;
    entry_messages(
        &mut third,
        characters[2],
        &["New hours"],
        &[("Repairs", "Use the side gate")],
    )
    .await;

    fs::write(&lines_path, "").unwrap();
    fs::write(&strip_path, "# no notices\n").unwrap();
    succeeded(cli(&config_file, &["reload-notices"]).await);
    let mut fourth = world(&server, tls, accounts[3]).await;
    entry_messages(&mut fourth, characters[3], &[], &[]).await;
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn invalid_entry_notices_prevent_startup_with_path_and_reason() {
    let release = notices_release();
    let (_work, _, config, _) = fixture(&release);
    fs::create_dir(release.root.join("operator")).unwrap();
    let lines_path = release.root.join(LINES);
    let strip_path = release.root.join(STRIP);
    for (path, contents, reason) in [
        (&lines_path, None, "could not read"),
        (&lines_path, Some(&[0xff][..]), "UTF-8"),
        (&strip_path, Some(b"unknown = 1".as_slice()), "unknown field"),
    ] {
        if let Some(contents) = contents {
            fs::write(path, contents).unwrap();
        }
        let Err(error) = Server::start(config.clone()).await else {
            panic!("started with {path:?}")
        };
        let error = error.to_string();
        assert!(
            error.contains(path.to_str().unwrap()) && error.contains(reason),
            "{error}"
        );
        fs::write(&lines_path, "").unwrap();
    }
    fs::write(&strip_path, "").unwrap();
    fs::write(&lines_path, "x".repeat(257)).unwrap();
    let Err(error) = Server::start(config).await else {
        panic!("started with an oversized line")
    };
    let error = error.to_string();
    assert!(
        error.contains(lines_path.to_str().unwrap()) && error.contains("256 UTF-8 bytes"),
        "{error}"
    );
}

#[tokio::test]
async fn operator_notice_reaches_two_residents() {
    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, config_file, config, tls) = fixture(&release);
    seed(&config, &["North", "South"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let north = setup(&db, "North", "North", 1, [5.0, 0.0, 5.0]);
    let south = setup(&db, "South", "South", 2, [5.0, 0.0, 5.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let mut first = world(&server, tls.clone(), "North").await;
    let mut second = world(&server, tls, "South").await;
    entry_messages(&mut first, north, &[], &[]).await;
    entry_messages(&mut second, south, &[], &[]).await;
    session_barrier(&mut first, |_| false).await;
    session_barrier(&mut second, |_| false).await;

    assert_eq!(
        succeeded(cli(&config_file, &["notice", "The bridge is open."]).await),
        "notice sent\n"
    );
    for bot in [&mut first, &mut second] {
        assert_eq!(
            next(bot, |message| matches!(message, S::Notice(_))).await,
            S::Notice(p::Notice {
                kind: "gm".into(),
                literal: Some("The bridge is open.".into()),
                from: None,
                args: Vec::new(),
                text: None,
            }),
        );
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn operator_war_commands_share_state_and_gm_list() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::operator_war_commands_share_state_and_gm_list"
    )) {
        return;
    }
    let release = war_release();
    let (_work, config_file, config, tls) = fixture(&release);
    seed(&config, &["Guide", "Visitor", "Scout"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let account = db.get_account_by_name("Guide").unwrap().unwrap();
    db.set_gm_level(account.id, GmLevel::Helper).unwrap();
    let guide = setup(&db, "Guide", "Guide", 1, [5.0, 0.0, 5.0]);
    let visitor = setup(&db, "Visitor", "Visitor", 1, [5.0, 0.0, 5.0]);
    let scout = setup(&db, "Scout", "Scout", 2, [5.0, 0.0, 5.0]);
    drop(db);
    let audit = Audit::default();
    let server = Server::start(config)
        .with_subscriber(audit.subscriber("cs_server::ops::serve"))
        .await
        .unwrap();
    let (mut gm, _) = enter(&server, tls.clone(), "Guide", guide).await;
    let (mut player, _) = enter(&server, tls.clone(), "Visitor", visitor).await;
    assert_eq!(
        command(&mut player, "war list").await,
        (false, "unknown command".into())
    );

    let list = || cli(&config_file, &["war", "list", "--world", "1"]);
    let closed = succeeded(list().await);
    assert!(closed.contains("7 war.example Event Closed"), "{closed}");
    assert!(closed.contains("8 war.overlap"), "{closed}");
    assert_eq!(
        succeeded(cli(&config_file, &["war", "open", "7", "2"]).await),
        "war 7 open\n"
    );
    assert!(matches!(next(&mut gm, |m| matches!(m, S::WarState(_))).await,
        S::WarState(state) if state.war == 7 && state.state == p::WarPhase::Open && state.seconds == Some(120)));
    let mut scout = enter_with_open_war(&server, tls, "Scout", scout).await;
    session_barrier(&mut scout, |_| false).await;
    let open = succeeded(list().await);
    assert!(
        open.contains("7 war.example Event Open") && open.contains("counts={1: 1} winner=None"),
        "{open}"
    );
    assert_eq!(
        command(&mut gm, "/WAR LIST").await,
        (true, open.trim_end().into())
    );
    assert_eq!(
        succeeded(cli(&config_file, &["war", "close", "7"]).await),
        "war 7 close\n"
    );
    assert!(matches!(next(&mut gm, |m| matches!(m, S::WarState(_))).await,
        S::WarState(state) if state.war == 7 && state.state == p::WarPhase::Closing));
    let closing = succeeded(list().await);
    assert!(closing.contains("7 war.example Event Closing"), "{closing}");
    for result in ["war 7 open", "Wars in world 1 (2 rows)", "war 7 close"] {
        assert!(audit.contains(&format!("result=\"{result}\"")));
    }
    server.shutdown().await.unwrap();
}
