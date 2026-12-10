//! Moderation drills against the real `cs-server` binary, behind the PROXY v2 forwarder of the
//! operator drills, with players over TLS on loopback: what a game master does in game, what an
//! operator does with `cs-server` against a running or a stopped realm, and the audit trail both
//! leave in the log files an operator reads afterwards (`[log] dir`).
//!
//! - WAR-086: a player reports another; a GM lists the report as the spec gives it.
//! - GM-002, LIM-013: `mute` refuses the player's chat (`ChatFail { muted }`) across a kick and a
//!   new session, and ends at its time; a restart ends it too.
//! - WAR-087: a GM asks, the player answers, the GM detains: the player is moved to
//!   `question.detain` and held there (a warp out is refused) until `release`; a detention outlives
//!   a restart and an operator's move, and applies at the next login.
//! - GM-002, SES-010: `kick` disconnects with `kicked`, and the player logs back in.
//! - ACC-006, SRV-002, SRV-031: `cs-server account ban` / `unban` live through the status socket
//!   (the player is disconnected with `banned`, its trade ends `left` with nothing moved and its
//!   party shows it offline; its login gets `LoginFail { banned }` with the ban's end) and on a
//!   stopped realm (applied at the next start).
//! - GM-002: a helper's level has none of these commands, and a GM's command naming a character
//!   of a higher level, or one that is offline, answers as for a name nobody has.
//! - GM-003, ACC-008, SRV-010, ARCH-123: every action leaves its audit line (who, whom, what,
//!   why where there is one, when) in the server's or the admin commands' log file, and with both
//!   log queues at their smallest none is dropped.
//! - ISV-110, GM-002 `itemlog`: an item's journey (loot, trade, destruction) and a character's
//!   item and money rows, as a GM answers "my item vanished".
//!
//! Waits are on conditions; the only timed waits are the mute's own minute.

use cs_bot::proto::{
    ChatChannel, ChatFailReason, ChatSend, GmResult, LoginFail, PartyAnswer, PartyInvite, Question,
    QuestionOp, Report, ReportListRequest, WkcCode,
};
use cs_server::admin::format_unix_utc;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use time::macros::format_description;

use super::*;
use crate::QUIET;

/// The detention area of the moderation release: zone 2, the point next to its warp back.
const DETAIN: &str = "[question]\ndetain = { zone = 2, area = [24.0, 24.0, 24.0, 24.0] }\n";
/// Where a walk into zone 2's warp ends, and the point beside it.
const INTO_WARP: [f32; 3] = [24.4, 0.0, 24.0];
const BESIDE_WARP: [f32; 3] = [24.0, 0.0, 24.0];

const PLAINTIFF: usize = 0;
const ROWDY: usize = 1;
const WARDEN: usize = 2;
const OVERSEER: usize = 3;
const AIDE: usize = 4;

/// A player who reports, the reported player, a GM (level 2), an administrator (3), a helper (1)
/// and a player who stays offline.
fn moderation_seats() -> [Seat; 6] {
    let seat = |account, hero, x| Seat {
        account,
        hero,
        zone: 1,
        position: [x, 0.0, 6.0],
    };
    [
        seat("Plaintiff", "Petitioner", 6.0),
        seat("Rowdy", "Brawler", 7.0),
        seat("Warden", "Marshal", 8.0),
        seat("Overseer", "Steward", 9.0),
        seat("Aide", "Helper", 10.0),
        seat("Absent", "Wanderer", 11.0),
    ]
}

/// A realm whose server and admin commands write log files under `<state>/logs`, keeping every
/// file of the drill (`max_files` 100: with the default 5, each admin command starts a new
/// file and the sixth deletes the first). `extra` adds `[log]` keys and later sections.
async fn logged_realm(release: &Release, server: &str, extra: &str) -> Realm {
    let mut realm = Realm::new(release, "", server).await;
    realm.log = format!(
        "dir = \"{}\"\nmax_files = 100\n{extra}",
        realm.state.join("logs").display()
    );
    realm.write_config(0);
    realm
}

// ---------------------------------------------------------------------------------------------
// Players and game masters
// ---------------------------------------------------------------------------------------------

/// The answer to a GM command line.
async fn gm(player: &mut InWorld, line: &str) -> GmResult {
    player.bot.gm_command(line).unwrap();
    receive(
        &mut player.bot,
        &format!("the answer to {line:?}"),
        |message| match message {
            ServerMessage::GmResult(result) => Some(result),
            _ => None,
        },
    )
    .await
}

/// The text of a GM command line that succeeded.
async fn done(player: &mut InWorld, line: &str) -> String {
    let result = gm(player, line).await;
    assert!(result.ok, "{line:?}: {result:?}");
    result.text
}

/// A line said aloud: its echo, or why it was refused.
async fn says(player: &mut InWorld, text: &str) -> Result<(), ChatFailReason> {
    player
        .bot
        .send_chat(ChatSend {
            channel: ChatChannel::Say,
            to: None,
            text: text.to_owned(),
        })
        .unwrap();
    receive(&mut player.bot, "the chat answer", |message| match message {
        ServerMessage::ChatFail(fail) => Some(Err(fail.reason)),
        ServerMessage::ChatReceive(line) if line.text == text => Some(Ok(())),
        _ => None,
    })
    .await
}

fn question(player: &InWorld, op: QuestionOp, name: Option<&str>, text: Option<&str>) {
    player
        .bot
        .send(ClientMessage::Question(Question {
            op,
            name: name.map(str::to_owned),
            text: text.map(str::to_owned),
            count: None,
            code: None,
        }))
        .unwrap();
}

/// The next `Question` with `op`.
async fn questioned(player: &mut InWorld, op: QuestionOp) -> Question {
    receive(&mut player.bot, "the question message", |message| match message {
        ServerMessage::Question(question) if question.op == op => Some(question),
        _ => None,
    })
    .await
}

/// The GM's `status` request: the number of detained players.
async fn detained_count(warden: &mut InWorld) -> u16 {
    question(warden, QuestionOp::Status, None, None);
    let status = questioned(warden, QuestionOp::Status).await;
    assert_eq!(status.code, Some(WkcCode::Ok));
    status.count.unwrap()
}

/// WAR-087 end to end: the GM asks, the player answers, the GM detains, and the player is moved
/// into the detention area and loads it.
async fn ask_and_detain(warden: &mut InWorld, rowdy: &mut InWorld, name: &str, ask: &str) {
    question(warden, QuestionOp::Ask, Some(name), Some(ask));
    assert_eq!(
        questioned(warden, QuestionOp::Status).await.code,
        Some(WkcCode::Ok)
    );
    let asked = questioned(rowdy, QuestionOp::Asked).await;
    assert_eq!(
        (asked.name.as_deref(), asked.text.as_deref()),
        (Some("Marshal"), Some(ask))
    );
    question(rowdy, QuestionOp::Answer, None, Some("it was not me"));
    let answered = questioned(warden, QuestionOp::Answered).await;
    assert_eq!(
        (answered.name.as_deref(), answered.text.as_deref()),
        (Some(name), Some("it was not me"))
    );
    question(warden, QuestionOp::Detain, Some(name), None);
    let detained = questioned(warden, QuestionOp::Status).await;
    assert_eq!(
        (detained.code, detained.name.as_deref()),
        (Some(WkcCode::Ok), Some(name))
    );
    let change = receive(
        &mut rowdy.bot,
        "the move into detention",
        |message| match message {
            ServerMessage::ZoneChange(change) => Some(change),
            _ => None,
        },
    )
    .await;
    assert_eq!(
        (change.zone, change.position[0], change.position[2]),
        (2, 24.0, 24.0)
    );
    arrive(&mut rowdy.bot, 2).await;
}

/// The reason the server disconnected `player`.
async fn disconnected(player: InWorld) -> DisconnectReason {
    let mut bot = player.bot;
    until(&mut bot, &mut Vec::new(), "the disconnect", |_| None::<()>)
        .await
        .unwrap_err()
}

/// The player enters again once the server has let its last session go: a login right after a
/// disconnect may still find it online (SES-003), and is tried again.
async fn reenter(realm: &Realm, player: &Player) -> InWorld {
    let deadline = Instant::now() + WAIT;
    loop {
        let (bot, answer) = login(
            realm.forwarder.public,
            &realm.tls,
            player.source,
            player.account,
            PASSWORD,
        )
        .await;
        match answer {
            Ok(_) => return enter_after_login(bot, realm.forwarder.public, &realm.tls, player).await,
            Err(fail) if fail.reason == LoginFailReason::AlreadyOnline && Instant::now() < deadline => {
                drop(bot);
                sleep(Duration::from_millis(50)).await;
            }
            Err(fail) => panic!("{} could not log in again: {fail:?}", player.account),
        }
    }
}

/// The login's refusal, once the server has let the player's last session go.
async fn refused(realm: &Realm, player: &Player) -> LoginFail {
    let deadline = Instant::now() + WAIT;
    loop {
        let (_, answer) = login(
            realm.forwarder.public,
            &realm.tls,
            player.source,
            player.account,
            PASSWORD,
        )
        .await;
        let fail = answer.expect_err("the login was let in");
        if fail.reason != LoginFailReason::AlreadyOnline || Instant::now() >= deadline {
            return fail;
        }
        sleep(Duration::from_millis(50)).await;
    }
}

fn unix_now() -> u64 {
    OffsetDateTime::now_utc().unix_timestamp().cast_unsigned()
}

// ---------------------------------------------------------------------------------------------
// The audit trail
// ---------------------------------------------------------------------------------------------

/// Now, as the log stamps it (`[log]`'s SET-073 line format); stamps compare as text.
fn stamp() -> String {
    OffsetDateTime::now_utc()
        .format(format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
        ))
        .unwrap()
}

/// The lines of the log files in `dir` of the server (`cs-server-<time>.log`) or of the admin
/// commands (`cs-server-admin-<time>.log`), in the order of their stamps (each process writes
/// its own file, and a file's name does not order processes started in the same second).
fn log_lines(dir: &Path, admin: bool) -> Vec<String> {
    let files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            let is_admin = name.starts_with("cs-server-admin-");
            name.starts_with("cs-server-") && name.ends_with(".log") && is_admin == admin
        })
        .collect();
    let mut lines: Vec<String> = files
        .iter()
        .flat_map(|file| {
            fs::read_to_string(file)
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect();
    lines.sort_by(|a, b| a.get(..24).cmp(&b.get(..24)));
    lines
}

/// The one line of `logged`.
fn only(logged: Vec<Logged>) -> [Logged; 1] {
    logged
        .try_into()
        .unwrap_or_else(|logged| panic!("one line expected: {logged:#?}"))
}

fn unix(text: &str) -> i64 {
    OffsetDateTime::parse(text, &Rfc3339).unwrap().unix_timestamp()
}

/// The `time` field of an account or character change (ACC-008), within the drill's run.
#[track_caller]
fn logged_time(fields: &str, from: &str, to: &str) -> i64 {
    let at = fields
        .split(' ')
        .find_map(|field| field.strip_prefix("time="))
        .map(unix)
        .unwrap_or_else(|| panic!("no time in {fields}"));
    assert!(
        unix(from) <= at && at <= unix(to),
        "{fields} outside {from}..={to}"
    );
    at
}

fn account_id(db: &Path, name: &str) -> i64 {
    rusqlite::Connection::open(db)
        .unwrap()
        .query_row("SELECT id FROM accounts WHERE name = ?1", [name], |row| {
            row.get(0)
        })
        .unwrap()
}

/// One logged event: when, and the message with its fields as the line gives them.
#[derive(Debug)]
struct Logged {
    at: String,
    fields: String,
}

/// The lines of `lines` whose `event` field is `event`.
fn events(lines: &[String], event: &str) -> Vec<Logged> {
    let marker = format!("event=\"{event}\"");
    lines
        .iter()
        .filter(|line| line.contains(&marker))
        .map(|line| {
            let mut parts = line.splitn(4, ' ');
            let at = parts.next().unwrap().to_owned();
            assert!(matches!(parts.next(), Some("INFO" | "WARN")), "{line}");
            parts.next().unwrap();
            Logged {
                at,
                fields: parts.next().unwrap().to_owned(),
            }
        })
        .collect()
}

/// `logged` holds each of `expected`, in that order (other lines may come between), each
/// stamped within `from..=to`.
#[track_caller]
fn audited(logged: &[Logged], expected: &[String], from: &str, to: &str) {
    let mut rest = logged.iter();
    for line in expected {
        let found = rest
            .by_ref()
            .find(|logged| logged.fields == *line)
            .unwrap_or_else(|| panic!("no audit line {line}\nafter the earlier ones in:\n{logged:#?}"));
        assert!(
            from <= found.at.as_str() && found.at.as_str() <= to,
            "{line} stamped {} outside {from}..={to}",
            found.at
        );
    }
}

/// The GM-003 line of a command `line` by `caller` that answered `result`.
fn gm_line(caller: &Player, name: &str, line: &str, ok: bool, result: &str) -> String {
    format!(
        "GM command event=\"gm_command\" character_id={} character={name} command={line:?} ok={ok} result={result}",
        caller.id
    )
}

/// The reason the audit line gives a GM for a target of a higher level.
const ABOVE: &str = "audit_reason=\"target GM level 3 exceeds caller GM level 2\"";

/// The audit line of a GM's question request (GM-003, WAR-087).
fn question_line(caller: &Player, name: &str, line: &str, ok: bool, result: &str) -> String {
    gm_line(caller, name, line, ok, result).replacen("GM command", "GM question", 1)
}

// ---------------------------------------------------------------------------------------------
// The drill
// ---------------------------------------------------------------------------------------------

/// WAR-086, WAR-087, GM-002, GM-003, ACC-006, ACC-008, SRV-002, SRV-031: a report reaches the
/// GM's list; mute, kick, detain and release in game, ban and unban through the status socket
/// during a trade and a party, then ban and unban on the stopped realm; level and offline
/// refusals; a restart ends the mute and keeps the detention; and the audit line of each action
/// in the files an operator reads.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moderation_drill_report_mute_kick_detain_ban_live_and_offline_leave_their_audit_trail() {
    let built = drill_release_with(Some(("war", DETAIN)));
    let release = Release::of(&built);
    // A GM types faster than the default 5 commands a second here.
    let mut realm = logged_realm(
        &release,
        "shutdown_countdown = \"0s\"",
        "\n[limits]\nrate_gm_burst = 100\n",
    )
    .await;
    let players = realm.seed(&moderation_seats());
    let logs = realm.state.join("logs");
    let from = stamp();

    // ACC-007: GM levels come from the command line only, here on the stopped realm.
    for (account, level) in [("Warden", "2"), ("Overseer", "3"), ("Aide", "1")] {
        succeeded(&realm.cli(&["account", "set-gm", account, level]));
    }
    let mut server = realm.start(&[]).await;
    let mut plaintiff = realm.enter(&players[PLAINTIFF]).await;
    let mut rowdy = realm.enter(&players[ROWDY]).await;
    let mut warden = realm.enter(&players[WARDEN]).await;
    let _overseer = realm.enter(&players[OVERSEER]).await;
    let mut aide = realm.enter(&players[AIDE]).await;

    // WAR-086: the report, the reported player's notice, and the GM's list (the only place a
    // GM sees reports: no notice reaches GMs, and no operator command lists them).
    let filed = unix_now();
    plaintiff
        .bot
        .send(ClientMessage::Report(Report {
            name: "Brawler".into(),
            charge: "spams the market".into(),
        }))
        .unwrap();
    let code = receive(&mut plaintiff.bot, "the report result", |message| match message {
        ServerMessage::ReportResult(result) => Some(result.code),
        _ => None,
    })
    .await;
    assert_eq!(code, WkcCode::Ok);
    let notice = receive(&mut rowdy.bot, "the report notice", |message| match message {
        ServerMessage::Reported(reported) => Some(reported.charge),
        _ => None,
    })
    .await;
    assert_eq!(notice, "spams the market");
    let list = |player: &mut InWorld| {
        player
            .bot
            .send(ClientMessage::ReportListRequest(ReportListRequest { page: 1 }))
            .unwrap();
    };
    list(&mut plaintiff);
    let refused_list = receive(&mut plaintiff.bot, "the report list", |message| match message {
        ServerMessage::ReportList(list) => Some(list),
        _ => None,
    })
    .await;
    assert_eq!(
        (refused_list.code, refused_list.rows.len()),
        (WkcCode::NotAllowed, 0)
    );
    list(&mut warden);
    let reports = receive(&mut warden.bot, "the report list", |message| match message {
        ServerMessage::ReportList(list) => Some(list),
        _ => None,
    })
    .await;
    assert_eq!((reports.code, reports.page, reports.pages), (WkcCode::Ok, 1, 1));
    let [row] = reports.rows.as_slice() else {
        panic!("one report expected: {reports:?}")
    };
    assert_eq!(
        (
            row.name.as_str(),
            row.reporter.as_str(),
            row.charge.as_str(),
            row.consents,
            row.objections,
            row.mine
        ),
        ("Brawler", "Petitioner", "spams the market", 0, 0, false)
    );
    assert!((filed..=unix_now()).contains(&row.date), "{row:?}");

    // GM-002: a helper has none of the moderation commands; a GM's command naming a higher level
    // or an offline character answers exactly as one naming nobody.
    for line in ["mute Brawler 1", "kick Brawler", "release Brawler"] {
        assert_eq!(
            gm(&mut aide, line).await,
            GmResult {
                ok: false,
                text: "unknown command".into()
            },
            "{line}"
        );
    }
    for verb in ["kick {}", "mute {} 1", "where {}"] {
        let nobody = gm(&mut warden, &verb.replace("{}", "Nobody")).await;
        assert!(!nobody.ok, "{nobody:?}");
        for name in ["Steward", "Wanderer"] {
            assert_eq!(
                gm(&mut warden, &verb.replace("{}", name)).await,
                nobody,
                "{verb} {name}"
            );
        }
    }
    // WAR-087: a question needs an online player; an offline one is told apart from nobody.
    for (name, code) in [("Nobody", WkcCode::NotFound), ("Wanderer", WkcCode::Offline)] {
        question(&warden, QuestionOp::Ask, Some(name), Some("where are you?"));
        assert_eq!(questioned(&mut warden, QuestionOp::Status).await.code, Some(code));
    }

    // GM-002 mute: chat refused at once, and across a kick and a new session.
    let muted_from = Instant::now();
    assert_eq!(
        done(&mut warden, "mute Brawler 1").await,
        "muted Brawler for 1 minutes"
    );
    let muted_at = Instant::now();
    assert_eq!(says(&mut rowdy, "buy my wares").await, Err(ChatFailReason::Muted));
    assert_eq!(done(&mut warden, "kick Brawler").await, "kicked Brawler");
    assert_eq!(disconnected(rowdy).await, DisconnectReason::Kicked);
    let mut rowdy = reenter(&realm, &players[ROWDY]).await;
    // The mute began after `muted_from`; a line well inside its minute is still refused.
    if Instant::now() < muted_from + Duration::from_secs(40) {
        assert_eq!(says(&mut rowdy, "I am back").await, Err(ChatFailReason::Muted));
    } else {
        eprintln!("the kick and the new login took past 40 s of the mute: its hold was not checked");
    }

    // ACC-006 live, through the status socket, during a party and a trade.
    plaintiff
        .bot
        .party_invite(PartyInvite {
            name: "Brawler".into(),
        })
        .unwrap();
    let invited = receive(&mut rowdy.bot, "the party invitation", |message| match message {
        ServerMessage::PartyInvited(invited) => Some(invited),
        _ => None,
    })
    .await;
    rowdy
        .bot
        .party_answer(PartyAnswer {
            from: invited.from,
            accept: true,
            blocked: false,
        })
        .unwrap();
    for player in [&mut plaintiff, &mut rowdy] {
        receive(&mut player.bot, "the party", |message| match message {
            ServerMessage::PartyInfo(_) => Some(()),
            _ => None,
        })
        .await;
    }
    open_trade(&mut plaintiff, &mut rowdy).await;
    let rations = plaintiff
        .inventory
        .slots
        .iter()
        .find(|slot| slot.inst.item == RATIONS)
        .unwrap()
        .clone();
    offer(&mut plaintiff, &mut rowdy, rations.pos.clone(), &rations.inst).await;
    let banned = succeeded(&realm.cli(&[
        "account",
        "ban",
        "Rowdy",
        "--until",
        "2h",
        "--reason",
        "market spam",
    ]));
    let ban_ends = unix_now() + 7_200;
    assert!(
        banned.starts_with("banned account id=") && banned.contains(" name=Rowdy until="),
        "{banned}"
    );
    assert_eq!(disconnected(rowdy).await, DisconnectReason::Banned);
    // ISV-077, NQS-064: the trade ends `left` with nothing moved; the party shows the banned
    // member offline for `party.disconnect_grace`.
    let rowdy_id = players[ROWDY].id.as_u64();
    let (mut trade_ended, mut shown_offline) = (None, false);
    receive(
        &mut plaintiff.bot,
        "the trade's end and the party's update",
        |message| {
            match message {
                ServerMessage::TradeState(state) if state.state == TradePhase::None => {
                    trade_ended = Some(state.reason);
                }
                ServerMessage::PartyMemberInfo(info) if info.member == rowdy_id && !info.online => {
                    shown_offline = true;
                }
                _ => {}
            }
            (trade_ended.is_some() && shown_offline).then_some(())
        },
    )
    .await;
    assert_eq!(trade_ended, Some(Some(TradeReason::Left)));
    let fail = refused(&realm, &players[ROWDY]).await;
    assert_eq!(fail.reason, LoginFailReason::Banned);
    let until = fail.until.unwrap();
    assert!(
        until.abs_diff(ban_ends) <= 60,
        "the ban ends at {until}, not {ban_ends}"
    );
    let unbanned = succeeded(&realm.cli(&["account", "unban", "Rowdy"]));
    assert!(unbanned.starts_with("unbanned account id="), "{unbanned}");
    let mut rowdy = reenter(&realm, &players[ROWDY]).await;

    // WAR-087: the detention moves the player and holds it until `release`.
    ask_and_detain(&mut warden, &mut rowdy, "Brawler", "why the market spam?").await;
    rowdy.seq = rowdy.seq.wrapping_add(1);
    rowdy.bot.move_input(walk(INTO_WARP, rowdy.seq)).unwrap();
    let held = receive(&mut rowdy.bot, "the warp's refusal", |message| match message {
        ServerMessage::SystemMessage(message) if message.text.starts_with("war.entry.") => Some(message.text),
        ServerMessage::ZoneChange(change) => panic!("the detained player left: {change:?}"),
        _ => None,
    })
    .await;
    assert_eq!(held, "war.entry.not_allowed");
    assert_eq!(detained_count(&mut warden).await, 1);
    assert_eq!(done(&mut warden, "release Brawler").await, "released Brawler");
    assert_eq!(detained_count(&mut warden).await, 0);
    // Out of the warp's area, and (once the mute's minute has passed, which also keeps the two
    // walks apart for WLD-010's speed check) back into it: the released player warps out.
    rowdy.step(BESIDE_WARP);

    // The mute ends at its time: a minute after it began, the player speaks again.
    tokio::time::sleep_until((muted_at + Duration::from_secs(62)).into()).await;
    assert_eq!(says(&mut rowdy, "free to speak").await, Ok(()));
    let (zone, _) = rowdy.hop(2).await;
    assert_eq!(zone, 1, "the released player warps out");

    // GM-002: a mute is kept "across sessions but not a restart"; WAR-087's detention is stored.
    assert_eq!(
        done(&mut warden, "mute Brawler 10").await,
        "muted Brawler for 10 minutes"
    );
    assert_eq!(says(&mut rowdy, "again?").await, Err(ChatFailReason::Muted));
    ask_and_detain(&mut warden, &mut rowdy, "Brawler", "and now?").await;
    drop((plaintiff, rowdy, warden, aide, _overseer));
    server.terminate();
    server.exits_cleanly().await;

    // SRV-002 on the stopped realm: an operator moves the detained character out, and bans it.
    succeeded(&realm.cli(&[
        "character",
        "move",
        "Brawler",
        "--zone",
        "1",
        "--x",
        "7",
        "--y",
        "0",
        "--z",
        "6",
    ]));
    let banned = succeeded(&realm.cli(&["account", "ban", "Rowdy", "--reason", "repeat offence"]));
    assert!(banned.contains(" name=Rowdy until=permanent"), "{banned}");
    let accounts = succeeded(&realm.cli(&["account", "list"]));
    let listed = accounts
        .lines()
        .find(|line| line.split('\t').nth(1) == Some("Rowdy"))
        .unwrap_or_else(|| panic!("{accounts}"));
    assert_eq!(listed.split('\t').nth(3), Some("yes (permanent: repeat offence)"));
    let mut server = realm.start(&[]).await;
    let fail = refused(&realm, &players[ROWDY]).await;
    assert_eq!((fail.reason, fail.until), (LoginFailReason::Banned, None));
    server.terminate();
    server.exits_cleanly().await;
    succeeded(&realm.cli(&["account", "unban", "Rowdy"]));

    // The next start: the detention outlived the restart and the operator's move, and applies
    // at the login; the restart ended the mute.
    let mut server = realm.start(&[]).await;
    let mut rowdy = realm.enter(&players[ROWDY]).await;
    assert_eq!(rowdy.enter.zone, 2, "the detention applies at the next login");
    assert_eq!(says(&mut rowdy, "after the restart").await, Ok(()));
    let mut warden = realm.enter(&players[WARDEN]).await;
    assert_eq!(detained_count(&mut warden).await, 1);
    assert_eq!(done(&mut warden, "release Brawler").await, "released Brawler");
    assert_eq!(detained_count(&mut warden).await, 0);
    drop((rowdy, warden));
    server.terminate();
    server.exits_cleanly().await;
    let to = stamp();

    // The trade moved nothing: each keeps its rations.
    let after = saved(&realm.db, &players[..2]);
    for save in &after {
        assert!(
            save.rows.iter().any(|row| row.3 == RATIONS && row.4 == 3),
            "{save:?}"
        );
    }

    // The audit trail. The server's log: every GM command and question with its caller, its
    // line and its result, and the live ban and unban with the operator's user (`ops_command`)
    // and the account, address, end and reason (`account_ban`).
    let server_lines = log_lines(&logs, false);
    let (warden_p, aide_p) = (&players[WARDEN], &players[AIDE]);
    let unknown = |line: &str| gm_line(aide_p, "Helper", line, false, "unknown command");
    let command = |line: &str, ok: bool, result: &str| gm_line(warden_p, "Marshal", line, ok, result);
    let asked = |line: &str, ok: bool, result: &str| question_line(warden_p, "Marshal", line, ok, result);
    let expected = vec![
        unknown("mute Brawler 1"),
        unknown("kick Brawler"),
        unknown("release Brawler"),
        command("kick Steward", false, &format!("no such player {ABOVE}")),
        command("kick Wanderer", false, "no such player"),
        command("mute Steward 1", false, &format!("no such player {ABOVE}")),
        command("mute Wanderer 1", false, "no such player"),
        asked("question ask Nobody where are you?", false, "not_found"),
        asked("question ask Wanderer where are you?", false, "offline"),
        command("mute Brawler 1", true, "muted Brawler for 1 minutes"),
        command("kick Brawler", true, "kicked Brawler"),
        asked("question ask Brawler why the market spam?", true, "ok"),
        asked("question detain Brawler", true, "ok"),
        asked("question status", true, "ok"),
        command("release Brawler", true, "released Brawler"),
        command("mute Brawler 10", true, "muted Brawler for 10 minutes"),
        asked("question ask Brawler and now?", true, "ok"),
        asked("question detain Brawler", true, "ok"),
        command("release Brawler", true, "released Brawler"),
    ];
    audited(&events(&server_lines, "gm_command"), &expected, &from, &to);
    // The live ban and unban, run by the server for the status socket: the operator's user and
    // process (`ops_command`), and the account, its last address, the end, the reason and the
    // time (`account_ban`, ACC-008).
    let ip = players[ROWDY].source;
    let account = account_id(&realm.db, "Rowdy");
    let [ban] = only(events(&server_lines, "account_ban"));
    let banned_at = logged_time(&ban.fields, &from, &to);
    assert_eq!(
        ban.fields,
        format!(
            "banned account via admin CLI event=\"account_ban\" account_id={account} account=Rowdy ip={ip} until={} reason=\"market spam\" time={}",
            format_unix_utc(banned_at + 7_200),
            format_unix_utc(banned_at)
        )
    );
    let [unban] = only(events(&server_lines, "account_unban"));
    let unbanned_at = logged_time(&unban.fields, &from, &to);
    assert_eq!(
        unban.fields,
        format!(
            "unbanned account via admin CLI event=\"account_unban\" account_id={account} account=Rowdy ip={ip} time={}",
            format_unix_utc(unbanned_at)
        )
    );
    let uid = String::from_utf8(Command::new("id").arg("-u").output().unwrap().stdout).unwrap();
    let ops: Vec<String> = events(&server_lines, "ops_command")
        .into_iter()
        .map(|logged| {
            // The operator's process differs each time; the user is the one running the drill.
            let (head, rest) = logged.fields.split_once(" pid=Some(").unwrap();
            let (_, tail) = rest.split_once(')').unwrap();
            format!("{head} pid=_{tail}")
        })
        .collect();
    let socket = |command: &str| {
        format!(
            "status socket command event=\"ops_command\" uid={} pid=_ command={command} ok=true",
            uid.trim()
        )
    };
    assert_eq!(
        ops,
        [
            socket("account ban \"Rowdy\" until=Some(\"2h\") reason=Some(\"market spam\")"),
            socket("account unban \"Rowdy\""),
        ]
    );

    // The admin commands' log (a file per command): the GM levels, and on the stopped realm the
    // operator's move, the ban with its reason and the unban. No line names who ran them.
    let admin_lines = log_lines(&logs, true);
    let set_gm = events(&admin_lines, "account_set_gm");
    for ((name, old, new), logged) in [("Warden", 0, 2), ("Overseer", 0, 3), ("Aide", 0, 1)]
        .into_iter()
        .zip(&set_gm)
    {
        let at = logged_time(&logged.fields, &from, &to);
        assert_eq!(
            logged.fields,
            format!(
                "changed account GM level via admin CLI event=\"account_set_gm\" account_id={} account={name} ip=none old_level={old} new_level={new} time={}",
                account_id(&realm.db, name),
                format_unix_utc(at)
            )
        );
    }
    assert_eq!(set_gm.len(), 3);
    let [moved] = only(events(&admin_lines, "character_move"));
    let at = logged_time(&moved.fields, &from, &to);
    assert_eq!(
        moved.fields,
        format!(
            "moved character via admin CLI event=\"character_move\" char_id={} world=1 name=Brawler zone=1 x=7.0 y=0.0 z=6.0 heading=0.0 time={}",
            players[ROWDY].id,
            format_unix_utc(at)
        )
    );
    let [ban] = only(events(&admin_lines, "account_ban"));
    let at = logged_time(&ban.fields, &from, &to);
    assert_eq!(
        ban.fields,
        format!(
            "banned account via admin CLI event=\"account_ban\" account_id={account} account=Rowdy ip={ip} until=permanent reason=\"repeat offence\" time={}",
            format_unix_utc(at)
        )
    );
    let [unban] = only(events(&admin_lines, "account_unban"));
    let at = logged_time(&unban.fields, &from, &to);
    assert_eq!(
        unban.fields,
        format!(
            "unbanned account via admin CLI event=\"account_unban\" account_id={account} account=Rowdy ip={ip} time={}",
            format_unix_utc(at)
        )
    );
    drop(built);
}

/// A `cs-server run` whose standard error is a pipe nobody reads until [`Self::drain`]: a log
/// output that stalls. The log file under `[log] dir` shows when it is ready.
struct StalledServer {
    child: Child,
    stderr: Option<std::process::ChildStderr>,
}

impl Drop for StalledServer {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl StalledServer {
    async fn start(realm: &Realm, logs: &Path) -> Self {
        realm.write_config(free_port());
        let child = cmd_with_clean_env()
            .current_dir(&realm.state)
            .arg("run")
            .arg("--config")
            .arg(&realm.config)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut server = Self { stderr: None, child };
        server.stderr = server.child.stderr.take();
        let deadline = Instant::now() + WAIT;
        while !log_lines(logs, false)
            .iter()
            .any(|line| line.contains("cs-server ready"))
        {
            assert!(
                server.child.try_wait().unwrap().is_none(),
                "cs-server exited early"
            );
            assert!(Instant::now() < deadline, "server not ready");
            sleep(Duration::from_millis(25)).await;
        }
        let port = ServerConfig::load(Some(&realm.config), &[]).unwrap().login.port;
        realm.forwarder.point_at(port);
        server
    }

    /// Reads standard error from now on, so the log writer goes on.
    fn drain(&mut self) {
        let mut stderr = self.stderr.take().unwrap();
        std::thread::spawn(move || std::io::copy(&mut stderr, &mut std::io::sink()));
    }
}

/// SRV-010, ARCH-123, Q-1682: the log writer stalls on its output (standard error, a pipe
/// nobody reads) with both log queues at their smallest (256 lines). A burst of 1,000 GM mutes
/// and unmutes outgrows the pipe and the audit queue together, so the server holds the commands
/// whose audit line has no place instead of dropping it; once the output moves again every
/// command is answered and every audit line is in the log file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moderation_audit_lines_are_never_dropped_from_full_log_queues() {
    const COMMANDS: usize = 1_000;
    let built = drill_release();
    let release = Release::of(&built);
    let realm = logged_realm(
        &release,
        "shutdown_countdown = \"0s\"",
        "filter = \"cs_server=trace,cs_net=trace\"\nqueue_lines = 256\naudit_queue_lines = 256\n\n\
         [limits]\nrate_gm_per_sec = 10000\nrate_gm_burst = 10000\n",
    )
    .await;
    let players = realm.seed(&moderation_seats());
    let logs = realm.state.join("logs");
    succeeded(&realm.cli(&["account", "set-gm", "Warden", "2"]));
    let mut server = StalledServer::start(&realm, &logs).await;
    let rowdy = realm.enter(&players[ROWDY]).await;
    let mut warden = realm.enter(&players[WARDEN]).await;

    // About 150 bytes of audit line a command: 150 kB, past a 64 KiB pipe and 256 queued lines.
    // Commands go out as fast as the bot's queue takes them; once the answers stop for a quiet
    // period the server is waiting on its log.
    let (mut sent, mut answered) = (0, 0);
    let mut send = |bot: &Bot| {
        while sent < COMMANDS {
            match bot.gm_command(&format!("mute Brawler {}", sent % 2)) {
                Ok(()) => sent += 1,
                Err(BotError::QueueFull) => break,
                Err(error) => panic!("{error}"),
            }
        }
    };
    loop {
        send(&warden.bot);
        match timeout(QUIET, warden.bot.recv()).await {
            Ok(Ok(ServerMessage::GmResult(result))) => {
                assert!(result.ok, "{result:?}");
                answered += 1;
                assert!(answered < COMMANDS, "the server never waited on its audit queue");
            }
            Ok(Ok(_)) => {}
            Ok(Err(error)) => panic!("{error}"),
            Err(_) => break,
        }
    }
    let stalled_at = answered;
    server.drain();
    while answered < COMMANDS {
        send(&warden.bot);
        let result = receive(&mut warden.bot, "a mute's answer", |message| match message {
            ServerMessage::GmResult(result) => Some(result),
            _ => None,
        })
        .await;
        assert!(result.ok, "{result:?}");
        answered += 1;
    }
    let answered = stalled_at;
    eprintln!("{answered} of {COMMANDS} commands answered before the log output moved again");
    drop((rowdy, warden));
    Command::new("kill")
        .args(["-TERM", &server.child.id().to_string()])
        .status()
        .unwrap();
    let deadline = Instant::now() + WAIT;
    let status = loop {
        if let Some(status) = server.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "the server did not stop");
        sleep(Duration::from_millis(25)).await;
    };
    assert!(status.success(), "{status:?}");

    let lines = log_lines(&logs, false);
    let warden_id = players[WARDEN].id;
    let mutes: Vec<Logged> = events(&lines, "gm_command")
        .into_iter()
        .filter(|logged| logged.fields.contains(&format!("character_id={warden_id} ")))
        .collect();
    assert_eq!(mutes.len(), COMMANDS, "every GM command has its audit line");
    for (index, logged) in mutes.iter().enumerate() {
        let minutes = index % 2;
        let result = if minutes == 0 {
            "unmuted Brawler".to_owned()
        } else {
            "muted Brawler for 1 minutes".to_owned()
        };
        assert_eq!(
            logged.fields,
            gm_line(
                &players[WARDEN],
                "Marshal",
                &format!("mute Brawler {minutes}"),
                true,
                &result
            )
        );
    }
    let dropped: u64 = lines
        .iter()
        .filter_map(|line| line.split("the log queue was full: ").nth(1))
        .filter_map(|rest| rest.split(' ').next()?.parse::<u64>().ok())
        .sum();
    eprintln!("ordinary lines dropped while the output stalled: {dropped}");
    drop(built);
}

/// The rows of an `itemlog` answer under `heading`, each without its time, which lies within
/// `from..=to` (Unix seconds).
#[track_caller]
fn item_log(answer: &str, heading: &str, from: u64, to: u64) -> Vec<String> {
    let mut lines = answer.lines();
    assert_eq!(lines.next(), Some(heading), "{answer}");
    lines
        .map(|line| {
            let (time, row) = line.split_once(' ').unwrap();
            let time: u64 = time.parse().unwrap();
            assert!((from..=to).contains(&time), "{line} outside {from}..={to}");
            row.to_owned()
        })
        .collect()
}

/// Where the dispute drill's players stand: by the monsters, the partner beside, the GM near.
fn dispute_seats() -> [Seat; 3] {
    [
        Seat {
            account: "Plaintiff",
            hero: "Petitioner",
            zone: 1,
            position: [4.0, 0.0, 4.0],
        },
        Seat {
            account: "Rowdy",
            hero: "Brawler",
            zone: 1,
            position: [5.0, 0.0, 5.0],
        },
        Seat {
            account: "Warden",
            hero: "Marshal",
            zone: 1,
            position: [6.0, 0.0, 6.0],
        },
    ]
}

/// ISV-110, GM-002 `itemlog`: "my item vanished". A blade is looted, traded and destroyed, and
/// a GM grants money; `itemlog <serial>` gives the blade's journey across owners, newest first,
/// and `itemlog <name>` the character's item and money rows. A character offline is found by
/// serial only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moderation_item_dispute_the_item_log_traces_an_item_across_owners() {
    let built = drill_release();
    let release = Release::of(&built);
    let mut realm = Realm::new(&release, "", "shutdown_countdown = \"0s\"").await;
    realm.log = "\n[limits]\nrate_gm_burst = 100\n".into();
    realm.write_config(0);
    let from = unix_now();
    let players = realm.seed(&dispute_seats());
    succeeded(&realm.cli(&["account", "set-gm", "Warden", "2"]));
    let mut server = realm.start(&[]).await;
    let mut plaintiff = realm.enter(&players[0]).await;
    let mut rowdy = realm.enter(&players[1]).await;
    let mut warden = realm.enter(&players[2]).await;

    let monster = plaintiff.monsters()[0];
    let (at, blade) = plaintiff.kill_and_loot(monster).await;
    trade(&mut plaintiff, &mut rowdy, at, &blade).await;
    rowdy.bot.request_inventory().unwrap();
    let held = receive(&mut rowdy.bot, "the inventory", |message| match message {
        ServerMessage::Inventory(inventory) => inventory
            .slots
            .into_iter()
            .find(|slot| slot.inst.serial == blade.serial),
        _ => None,
    })
    .await;
    let seq = rowdy.next_item_seq();
    rowdy
        .bot
        .destroy_item(cs_bot::proto::ItemDestroy {
            seq,
            at: held.pos,
            serial: blade.serial,
            count: 0,
        })
        .unwrap();
    rowdy.item_ok(seq).await;
    assert!(
        done(&mut warden, "money +250 Petitioner")
            .await
            .contains("Petitioner")
    );

    let to = unix_now();

    // The blade's journey, newest first: destroyed by the partner, traded to it, looted.
    let serial = blade.serial;
    let blade_row = |kind: &str, from: &str, to: &str| {
        format!("{kind} item {BLADE} x1 serial {serial} durability 100 state 0 {from} -> {to} zone 1 money 0")
    };
    let journey = done(&mut warden, &format!("itemlog {serial}")).await;
    let rows = item_log(&journey, &format!("item log for serial {serial}"), from, to);
    let [destroyed, traded, looted] = rows.as_slice() else {
        panic!("three rows expected:\n{journey}")
    };
    assert_eq!(*destroyed, blade_row("destroy", "Brawler", "-"));
    assert_eq!(*traded, blade_row("trade_out", "Petitioner", "Brawler"));
    let (looted_from, rest) = looted.split_once(" -> ").unwrap();
    assert!(
        looted_from.starts_with(&blade_row("pick_up", "bundle:", "").replace(" ->  zone 1 money 0", ""))
            && rest == "Petitioner zone 1 money 0",
        "{looted}"
    );

    // The plaintiff's rows, items and money: the GM's grant, the trade, the loot.
    let history = done(&mut warden, "itemlog Petitioner").await;
    let rows = item_log(&history, "item log for Petitioner", from, to);
    assert_eq!(rows[0], "gm - -> Petitioner zone 1 money 250", "{history}");
    assert_eq!(rows[1], *traded, "{history}");
    assert_eq!(rows[2], *looted, "{history}");

    // Once the partner is offline, its name finds nothing; the serial still does.
    drop(rowdy);
    let deadline = Instant::now() + WAIT;
    while gm(&mut warden, "where Brawler").await.ok {
        assert!(Instant::now() < deadline, "the partner never left");
        // Within the default 5 GM commands a second.
        sleep(Duration::from_millis(250)).await;
    }
    assert_eq!(
        gm(&mut warden, "itemlog Brawler").await,
        GmResult {
            ok: false,
            text: "no such player".into()
        }
    );
    assert_eq!(done(&mut warden, &format!("itemlog {serial}")).await, journey);
    drop((plaintiff, warden));
    server.terminate();
    server.exits_cleanly().await;
    drop(built);
}
