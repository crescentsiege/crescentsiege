//! GM-010, GM-011, GM-012 (Q-1700): stored mutes, the GM's moderation lists, report notices and
//! closes, and the operator's moderation commands, live through the status socket's handler
//! (`Harness::admin_for_test`) and offline on the stopped realm's database.

use cs_bot::proto::{
    ChatChannel, ChatFailReason, ChatSend, ClientMessage, Report, ReportListRequest, WkcCode,
};
use cs_server::admin::moderation::{self, Request as Moderation};
use cs_server::admin::{AdminCommand, AdminContext};
use cs_server::config::ServerConfig;
use cs_server::ops::protocol::Request;
use cs_storage::moderation as m;
use cs_storage::world::WorldRequest;

use super::*;

/// The line `cs-server` sends to the status socket for `request`.
fn line(request: Request) -> String {
    let line = request.encode().unwrap();
    std::str::from_utf8(&line).unwrap().trim_end().to_owned()
}

/// An operator's moderation command against the running server.
async fn live(world: &World, request: Moderation) -> Result<String, String> {
    world
        .server()
        .admin_for_test(&line(Request::Moderation(request)))
        .await
}

/// A line said aloud: its echo, or why it was refused.
async fn says(bot: &mut Bot, text: &str) -> Result<(), ChatFailReason> {
    bot.send_chat(ChatSend {
        channel: ChatChannel::Say,
        to: None,
        text: text.to_owned(),
    })
    .unwrap();
    message(bot, |message| match message {
        ServerMessage::ChatFail(fail) => Some(Err(fail.reason)),
        ServerMessage::ChatReceive(line) if line.text == text => Some(Ok(())),
        _ => None,
    })
    .await
}

/// GM-010, GM-012: a mute is stored. It may target an offline character, is listed by `mutes`
/// with its end and author, holds across a restart (for the character who was online and the
/// one who was not), and an operator's `character mute <name> 0` on the running server ends it
/// at once. `detained` lists who detained a character and when; `moderation list --history`
/// lists the running mutes, detentions and bans, and every ban and unban with its author.
#[tokio::test]
async fn gm_010_gm_012_a_stored_mute_holds_across_a_restart_and_for_an_offline_character() {
    let _timed = Timed::start("gm_010_mutes");
    let world = World::start_restartable(Content::new(), |config| config.limits.rate_chat_burst = 64).await;
    let keeper = world
        .player(Seed::new("Keeper").at(5.0, 4.0).gm(GmLevel::GameMaster))
        .await;
    let talker = world.player(Seed::new("Talker").at(6.0, 4.0)).await;
    let absent = world.player(Seed::new("Absent").at(7.0, 4.0)).await;
    let jailed = world.player(Seed::new("Jailed").at(8.0, 4.0)).await;
    let (mut gm_bot, _, _) = world.join("Keeper", keeper).await;
    let (mut talker_bot, _, _) = world.join("Talker", talker).await;

    assert_eq!(gm(&mut gm_bot, "mutes").await, "no active mutes");
    assert_eq!(
        gm(&mut gm_bot, "mute Absent 30").await,
        "muted Absent for 30 minutes"
    );
    assert_eq!(
        gm(&mut gm_bot, "mute Talker 30").await,
        "muted Talker for 30 minutes"
    );
    assert_eq!(says(&mut talker_bot, "hello").await, Err(ChatFailReason::Muted));
    let mutes = gm(&mut gm_bot, "mutes").await;
    let mut rows = mutes.lines();
    assert_eq!(rows.next(), Some("active mutes (2)"), "{mutes}");
    let mut names: Vec<&str> = rows
        .map(|row| {
            assert!(row.contains(" until ") && row.ends_with(" by Keeper"), "{mutes}");
            row.split(' ').next().unwrap()
        })
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["Absent", "Talker"]);
    // A GM's detention, stored with its author and time, as WAR-087's `question detain` does.
    world
        .storage()
        .world_request(WorldRequest::Moderation(m::Request {
            world: WORLD,
            action: m::Action::Detain(
                m::Detention {
                    character: jailed,
                    zone: 1,
                    position: [8.0, 0.0, 4.0],
                    heading: 0.0,
                },
                m::Stamp {
                    since: 1_800_000_000,
                    author: "Keeper".into(),
                },
            ),
        }))
        .unwrap()
        .await
        .unwrap();
    assert_eq!(
        gm(&mut gm_bot, "detained").await,
        "detained characters (1)\nJailed since 2027-01-15T08:00:00Z by Keeper"
    );
    drop((gm_bot, talker_bot));

    // After a restart both mutes hold: for the one online before and the one who was not.
    let world = world.restart().await;
    let (mut talker_bot, _, _) = world.join("Talker", talker).await;
    let (mut absent_bot, _, _) = world.join("Absent", absent).await;
    assert_eq!(says(&mut talker_bot, "still?").await, Err(ChatFailReason::Muted));
    assert_eq!(says(&mut absent_bot, "me too?").await, Err(ChatFailReason::Muted));

    // The operator ends one on the running server, and it ends at once.
    let unmuted = live(
        &world,
        Moderation::CharacterMute {
            character: "Talker".into(),
            minutes: 0,
            reason: None,
            world: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(unmuted, "unmuted Talker\n");
    assert_eq!(says(&mut talker_bot, "free").await, Ok(()));
    assert_eq!(says(&mut absent_bot, "and me?").await, Err(ChatFailReason::Muted));
    // An operator's mute, with its reason, reaches a running session as a GM's does.
    let muted = live(
        &world,
        Moderation::CharacterMute {
            character: "Talker".into(),
            minutes: 5,
            reason: Some("flooding".into()),
            world: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(muted, "muted Talker for 5 minutes\n");
    assert_eq!(says(&mut talker_bot, "again").await, Err(ChatFailReason::Muted));
    // An unknown name is refused, and so is a release of someone not detained.
    let nobody = Moderation::CharacterMute {
        character: "Nobody".into(),
        minutes: 5,
        reason: None,
        world: None,
    };
    assert!(
        live(&world, nobody)
            .await
            .unwrap_err()
            .contains("no character named \"Nobody\"")
    );
    let release = |name: &str| Moderation::CharacterRelease {
        character: name.into(),
        world: None,
    };
    assert!(
        live(&world, release("Talker"))
            .await
            .unwrap_err()
            .contains("Talker is not detained")
    );

    // Bans and unbans, live, are kept in the history with the operator as their author.
    let ban = Request::AccountBan {
        name: "Absent".into(),
        until: None,
        reason: Some("spam".into()),
    };
    world.server().admin_for_test(&line(ban)).await.unwrap();
    let unban = Request::AccountUnban {
        name: "Absent".into(),
    };
    world.server().admin_for_test(&line(unban)).await.unwrap();
    let listed = live(
        &world,
        Moderation::ModerationList {
            history: true,
            world: None,
        },
    )
    .await
    .unwrap();
    let mut lines = listed.lines();
    assert_eq!(lines.next(), Some("mutes in world 1 (2)"), "{listed}");
    let mutes: Vec<&str> = lines.by_ref().take(2).collect();
    assert!(
        mutes
            .iter()
            .any(|row| row.starts_with("  Talker until ") && row.ends_with(" by operator: flooding")),
        "{listed}"
    );
    assert!(
        mutes
            .iter()
            .any(|row| row.starts_with("  Absent until ") && row.ends_with(" by Keeper")),
        "{listed}"
    );
    let rest: Vec<&str> = lines.collect();
    assert_eq!(rest[0], "detentions in world 1 (1)", "{listed}");
    assert_eq!(
        rest[1], "  Jailed since 2027-01-15T08:00:00Z by Keeper",
        "{listed}"
    );
    assert_eq!(rest[2], "bans (0)", "{listed}");
    assert_eq!(rest[3], "ban history (2), newest first", "{listed}");
    assert!(rest[4].ends_with(" unban Absent by operator"), "{listed}");
    assert!(
        rest[5].ends_with(" ban Absent until permanent by operator: spam"),
        "{listed}"
    );
    // The release ends the detention in storage and in the running world.
    assert_eq!(
        live(&world, release("Jailed")).await.unwrap(),
        "released Jailed\n"
    );
    assert_eq!(
        gm_list(&world, "Keeper", keeper, "detained").await,
        "no detained characters"
    );
    drop((talker_bot, absent_bot));
    world.end().await;
}

/// A GM command of `account`'s character `id`, in a session of its own.
async fn gm_list(world: &World, account: &str, id: CharId, line: &str) -> String {
    let (mut bot, _, _) = world.join(account, id).await;
    gm(&mut bot, line).await
}

/// The report notice of GM-011, its text and arguments, the next one `bot` is sent.
async fn report_notice(bot: &mut Bot) -> (String, Vec<String>) {
    message(bot, |message| match message {
        ServerMessage::Notice(notice) if notice.text.as_deref() == Some("report.new") => {
            Some((notice.kind, notice.args))
        }
        _ => None,
    })
    .await
}

async fn file(bot: &mut Bot, name: &str, charge: &str) {
    bot.send(ClientMessage::Report(Report {
        name: name.into(),
        charge: charge.into(),
    }))
    .unwrap();
    let code = message(bot, |message| match message {
        ServerMessage::ReportResult(result) => Some(result.code),
        _ => None,
    })
    .await;
    assert_eq!(code, WkcCode::Ok, "{name} {charge}");
}

/// GM-011, GM-010, GM-012: a filed report reaches each online authority as `Notice { kind: "gm",
/// text: "report.new", args: [name, reporter] }` (Q-1721: in that declared order) and no one
/// else; a GM lists the open reports (`reports`) and closes one with a reason (`report close`); an
/// operator lists them and closes another through the status socket. A closed report leaves
/// every list, WAR-086's too, and cannot be closed again.
#[tokio::test]
async fn gm_011_a_report_reaches_the_online_gms_and_a_gm_or_an_operator_closes_it() {
    let _timed = Timed::start("gm_011_reports");
    let world = World::start(Content::new()).await;
    let keeper = world
        .player(Seed::new("Keeper").at(5.0, 4.0).gm(GmLevel::GameMaster))
        .await;
    let plaintiff = world.player(Seed::new("Plaintiff").at(6.0, 4.0)).await;
    let talker = world.player(Seed::new("Talker").at(7.0, 4.0)).await;
    let (mut gm_bot, _, _) = world.join("Keeper", keeper).await;
    let (mut plaintiff_bot, _, _) = world.join("Plaintiff", plaintiff).await;
    let (mut talker_bot, _, _) = world.join("Talker", talker).await;

    file(&mut plaintiff_bot, "Talker", "spams the market").await;
    // Q-1721: `Args` in the order `report.new` declares (OPS-030A), whoever is named first.
    let (kind, args) = report_notice(&mut gm_bot).await;
    assert_eq!(
        (kind.as_str(), args),
        (
            "gm",
            declared_args::args(
                declared_args::REPORT_NEW,
                &[("reporter", "Plaintiff"), ("name", "Talker")]
            )
        )
    );
    file(&mut talker_bot, "Plaintiff", "rude in chat").await;
    let (_, args) = report_notice(&mut gm_bot).await;
    assert_eq!(
        args,
        declared_args::args(
            declared_args::REPORT_NEW,
            &[("reporter", "Talker"), ("name", "Plaintiff")]
        )
    );
    // Players are not authorities: no notice reached them.
    for bot in [&mut plaintiff_bot, &mut talker_bot] {
        let seen = session_barrier(bot).await;
        assert!(
            !seen
                .iter()
                .any(|message| matches!(message, ServerMessage::Notice(notice)
                if notice.text.as_deref() == Some("report.new"))),
            "{seen:?}"
        );
    }

    // Newest first, for the GM and the operator alike.
    let reports = gm(&mut gm_bot, "reports").await;
    let rows: Vec<&str> = reports.lines().collect();
    assert_eq!(rows.len(), 3, "{reports}");
    assert_eq!(rows[0], "open reports, page 1 of 1");
    assert!(
        rows[1].contains(" Plaintiff by Talker at ")
            && rows[1].ends_with(": rude in chat (consents 0, objections 0)"),
        "{reports}"
    );
    assert!(
        rows[2].contains(" Talker by Plaintiff at ")
            && rows[2].ends_with(": spams the market (consents 0, objections 0)"),
        "{reports}"
    );
    let id = |row: &str| -> u32 { row[1..].split(' ').next().unwrap().parse().unwrap() };
    let (newer, older) = (id(rows[1]), id(rows[2]));
    let listed = live(&world, Moderation::ReportList { world: None })
        .await
        .unwrap();
    assert_eq!(
        listed,
        format!(
            "open reports in world 1 (2), newest first\n{}\n{}\n",
            rows[1], rows[2]
        )
    );

    // The GM closes one with a reason; the operator the other.
    assert_eq!(
        gm(&mut gm_bot, &format!("report close {older} warned in game")).await,
        format!("closed report #{older} against Talker")
    );
    let again = gm_reply(&mut gm_bot, &format!("report close {older}")).await;
    assert_eq!((again.ok, again.text.as_str()), (false, "no such open report"));
    let close = |id: u32| Moderation::ReportClose {
        id,
        reason: Some("spoken to".into()),
        world: None,
    };
    assert_eq!(
        live(&world, close(newer)).await.unwrap(),
        format!("closed report #{newer} against Plaintiff\n")
    );
    assert!(
        live(&world, close(newer))
            .await
            .unwrap_err()
            .contains(&format!("no open report #{newer}"))
    );
    assert_eq!(gm(&mut gm_bot, "reports").await, "no open reports on page 1 of 1");
    assert_eq!(
        live(&world, Moderation::ReportList { world: None })
            .await
            .unwrap(),
        "no open reports in world 1\n"
    );
    gm_bot
        .send(ClientMessage::ReportListRequest(ReportListRequest { page: 1 }))
        .unwrap();
    let list = message(&mut gm_bot, |message| match message {
        ServerMessage::ReportList(list) => Some(list),
        _ => None,
    })
    .await;
    assert_eq!((list.code, list.rows.len()), (WkcCode::Ok, 0));
    // Below level 2 the commands are unknown.
    let unknown = gm_reply(&mut plaintiff_bot, "reports").await;
    assert_eq!((unknown.ok, unknown.text.as_str()), (false, "unknown command"));
    drop((gm_bot, plaintiff_bot, talker_bot));
    world.end().await;
}

/// The operator's configuration as the admin commands read it.
fn operator_config() -> ServerConfig {
    ServerConfig::load_with_env(None, &Default::default(), &[]).unwrap()
}

/// The one JSON object of a `character history --json` answer.
fn json(output: &str) -> serde_json::Value {
    serde_json::from_str(output.trim()).unwrap_or_else(|error| panic!("{error}: {output}"))
}

/// GM-012, ISV-110, GM-010: `cs-server character history <name> [--since] [--until] [--kind]
/// [--json]` prints the character's item and money rows, oldest first, through the status
/// socket while the server runs and on the database once it has stopped; the GM's `itemlog`
/// finds an offline character and takes `--since`.
#[tokio::test]
async fn gm_012_character_history_reads_the_item_log_live_and_offline_as_json() {
    let _timed = Timed::start("gm_012_history");
    let work = tempfile::tempdir().unwrap();
    let db = work.path().join("realm.sqlite");
    let world = World::start_on_file(Content::new(), |_| (), &db).await;
    let keeper = world
        .player(Seed::new("Keeper").at(5.0, 4.0).gm(GmLevel::GameMaster))
        .await;
    let target = world.player(Seed::new("Target").at(6.0, 4.0)).await;
    let (mut gm_bot, _, _) = world.join("Keeper", keeper).await;
    let (target_bot, _, _) = world.join("Target", target).await;
    assert!(gm(&mut gm_bot, "money +250 Target").await.contains("Target"));
    assert!(gm(&mut gm_bot, "money +40 Target").await.contains("Target"));

    let history = |kinds: Vec<String>, since: Option<String>, until: Option<String>, json: bool| {
        Moderation::CharacterHistory {
            character: "Target".into(),
            since,
            until,
            kinds,
            json,
            world: None,
        }
    };
    // The rows are written behind the commands' answers: wait until both are in.
    let deadline = Instant::now() + WATCHDOG;
    let live_rows = loop {
        let document = json(&live(&world, history(Vec::new(), None, None, true)).await.unwrap());
        if document["rows"].as_array().unwrap().len() >= 2 {
            break document;
        }
        assert!(
            Instant::now() < deadline,
            "the item log rows never arrived: {document}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    assert_eq!(live_rows["character"]["name"], "Target");
    assert_eq!(live_rows["character"]["id"], target.0);
    assert_eq!(live_rows["character"]["world"], WORLD);
    assert_eq!(live_rows["more"], false);
    let rows = live_rows["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{live_rows}");
    for (row, money) in rows.iter().zip([250, 40]) {
        assert_eq!(row["kind"], "gm", "{row}");
        assert_eq!(row["money"], money, "{row}");
        assert!(row["item"].is_null() && row["serial"].is_null(), "{row}");
        assert_eq!(row["to"]["character"], target.0, "{row}");
        assert_eq!(row["to"]["name"], "Target", "{row}");
    }
    let time = rows[0]["time"].as_i64().unwrap();
    // A range before the rows, and a kind they are not, find nothing; bad input is refused.
    let none = json(
        &live(
            &world,
            history(Vec::new(), None, Some((time - 1).to_string()), true),
        )
        .await
        .unwrap(),
    );
    assert_eq!(none["rows"].as_array().unwrap().len(), 0);
    let none = json(
        &live(&world, history(vec!["trade_in".into()], None, None, true))
            .await
            .unwrap(),
    );
    assert_eq!(none["rows"].as_array().unwrap().len(), 0);
    let refused = live(&world, history(vec!["DROP TABLE".into()], None, None, true)).await;
    assert!(refused.unwrap_err().contains("invalid kind"));
    let refused = live(&world, history(Vec::new(), Some("yesterday".into()), None, true)).await;
    assert!(refused.unwrap_err().contains("invalid time \"yesterday\""));

    // GM-010: `itemlog` from a time, and for an offline character.
    let since = gm(&mut gm_bot, &format!("itemlog Target 10 --since {}", time + 1)).await;
    assert_eq!(since, "item log for Target\nno log rows");
    drop(target_bot);
    let deadline = Instant::now() + WATCHDOG;
    while gm_reply(&mut gm_bot, "where Target").await.ok {
        assert!(Instant::now() < deadline, "Target never left");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let offline = gm(&mut gm_bot, "itemlog Target").await;
    let lines: Vec<&str> = offline.lines().collect();
    assert_eq!(lines[0], "item log for Target", "{offline}");
    assert!(lines[1].ends_with(" gm - -> Target zone 1 money 40"), "{offline}");
    assert!(
        lines[2].ends_with(" gm - -> Target zone 1 money 250"),
        "{offline}"
    );
    drop(gm_bot);
    world.end().await;

    // Offline, on the stopped realm's database: the same rows, as JSON and as text.
    let config = operator_config();
    let ctx = crate::unlocked(|| AdminContext::open(&db, Some(&config), AdminCommand::AccountWrite)).unwrap();
    let mut out = Vec::new();
    moderation::run(&ctx, &db, &history(Vec::new(), None, None, true), None, &mut out).unwrap();
    let offline_rows = json(&String::from_utf8(out).unwrap());
    assert_eq!(offline_rows, live_rows);
    let mut out = Vec::new();
    let range = history(
        vec!["gm".into()],
        Some(time.to_string()),
        Some(time.to_string()),
        false,
    );
    moderation::run(&ctx, &db, &range, None, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines[0],
        format!(
            "item log of Target (#{}) in world 1: {} rows, oldest first",
            target.0,
            lines.len() - 1
        )
    );
    assert!(
        lines[1].ends_with(&format!(" gm - -> Target#{} zone 1 money 250", target.0)),
        "{text}"
    );
}

/// GM-002, GM-010: `mute` reaches an online character of the caller's own GM level, and answers
/// one of a higher level exactly as a name nobody has ("no such player").
#[tokio::test]
async fn gm_002_gm_010_mute_reaches_an_online_peer_of_the_same_level_but_not_a_higher_one() {
    let _timed = Timed::start("gm_010_levels");
    let world = World::start(Content::new()).await;
    let keeper = world
        .player(Seed::new("Keeper").at(5.0, 4.0).gm(GmLevel::GameMaster))
        .await;
    let peer = world
        .player(Seed::new("Peer").at(6.0, 4.0).gm(GmLevel::GameMaster))
        .await;
    let director = world
        .player(Seed::new("Director").at(7.0, 4.0).gm(GmLevel::Administrator))
        .await;
    let (mut gm_bot, _, _) = world.join("Keeper", keeper).await;
    let (_peer_bot, _, _) = world.join("Peer", peer).await;
    let (_director_bot, _, _) = world.join("Director", director).await;
    assert_eq!(gm(&mut gm_bot, "mute Peer 5").await, "muted Peer for 5 minutes");
    let higher = gm_reply(&mut gm_bot, "mute Director 5").await;
    let nobody = gm_reply(&mut gm_bot, "mute Nobody 5").await;
    assert_eq!((higher.ok, higher.text.as_str()), (false, "no such player"));
    assert_eq!(higher, nobody);
    let mutes = gm(&mut gm_bot, "mutes").await;
    assert!(mutes.starts_with("active mutes (1)\nPeer until "), "{mutes}");
    drop(gm_bot);
    world.end().await;
}

/// GM-012, WAR-087: an operator's `character release` on the running server ends the running
/// detention at once. Both characters were detained in zone 2 while stored in zone 1; after a
/// restart the one still detained enters in zone 2, and the released one where it was stored.
#[tokio::test]
async fn gm_012_war_087_a_live_release_ends_the_running_detention_at_once() {
    let _timed = Timed::start("gm_012_live_release");
    let world = World::start_restartable(Content::new(), |_| ()).await;
    let held = world.player(Seed::new("Held").at(6.0, 4.0)).await;
    let freed = world.player(Seed::new("Freed").at(7.0, 4.0)).await;
    for character in [held, freed] {
        world
            .storage()
            .world_request(WorldRequest::Moderation(m::Request {
                world: WORLD,
                action: m::Action::Detain(
                    m::Detention {
                        character,
                        zone: 2,
                        position: [8.0, 0.0, 4.0],
                        heading: 0.0,
                    },
                    m::Stamp {
                        since: 1_800_000_000,
                        author: "Keeper".into(),
                    },
                ),
            }))
            .unwrap()
            .await
            .unwrap();
    }
    let world = world.restart().await;
    let released = live(
        &world,
        Moderation::CharacterRelease {
            character: "Freed".into(),
            world: None,
        },
    )
    .await;
    assert!(released.is_ok(), "{released:?}");

    let (mut held_bot, _) = world.world_session("Held").await;
    assert_eq!(held_bot.select_character(held.0).await.unwrap().zone, 2);
    let (mut freed_bot, _) = world.world_session("Freed").await;
    let entered = freed_bot.select_character(freed.0).await.unwrap();
    assert_eq!((entered.zone, entered.position[0]), (1, 7.0));
    drop((held_bot, freed_bot));
    world.end().await;
}

/// GM-012, SRV-031: `moderation list` on the running server lists a running ban, from the
/// realm's accounts, with its end and reason; an account never banned is not listed.
#[tokio::test]
async fn gm_012_srv_031_a_live_moderation_list_shows_a_running_ban() {
    let _timed = Timed::start("gm_012_live_bans");
    let world = World::start(Content::new()).await;
    world.player(Seed::new("Spammer")).await;
    world.player(Seed::new("Bystander")).await;
    let ban = Request::AccountBan {
        name: "Spammer".into(),
        until: None,
        reason: Some("spam".into()),
    };
    world.server().admin_for_test(&line(ban)).await.unwrap();
    let listed = live(
        &world,
        Moderation::ModerationList {
            history: false,
            world: None,
        },
    )
    .await
    .unwrap();
    let rows: Vec<&str> = listed
        .lines()
        .skip_while(|row| !row.starts_with("bans ("))
        .collect();
    assert_eq!(rows, ["bans (1)", "  Spammer until permanent: spam"], "{listed}");
    world.end().await;
}
