//! Moderation drills against the real `cs-server` binary, behind the PROXY v2 forwarder of the
//! operator drills, with players over TLS on loopback: what a game master does in game, what an
//! operator does with `cs-server` against a running or a stopped realm, and the audit trail both
//! leave in the log files an operator reads afterwards (`[log] dir`).
//!
//! - WAR-086, GM-011: a player reports another; the online GMs get `Notice { "report.new" }`, a
//!   GM lists the report as the spec gives it, an operator lists it through the status socket,
//!   and a GM closes it (`report close`), audited.
//! - GM-002, GM-010, LIM-013: `mute` refuses the player's chat (`ChatFail { muted }`) across a
//!   kick and a new session, and ends at its time. A mute is stored: it outlives a restart, may
//!   target an offline character, and is listed by `mutes` and `cs-server moderation list`;
//!   `cs-server character mute <name> 0` ends one on the running server.
//! - WAR-087: a GM asks, the player answers, the GM detains: the player is moved to
//!   `question.detain` and held there (a warp out is refused) until `release`; a detention outlives
//!   a restart and an operator's move, and applies at the next login.
//! - GM-002, SES-010: `kick` disconnects with `kicked`, and the player logs back in.
//! - ACC-006, SRV-002, SRV-031: `cs-server account ban` / `unban` live through the status socket
//!   (the player is disconnected with `banned`, its trade ends `left` with nothing moved and it
//!   leaves its party at once, `PartyRemoved { offline }` with no disconnect grace; its login gets
//!   `LoginFail { banned }` with the ban's end) and on a stopped realm (applied at the next start).
//! - GM-010 (Q-1700): an administrator's in-game `ban <name> 2h <reason>` mid-trade and
//!   mid-party does the same, and `unban` lifts it.
//! - GM-002: a helper's level has none of these commands, and a GM's command naming a character
//!   of a higher level, or one that is offline, answers as for a name nobody has.
//! - GM-003, ACC-008, SRV-010, ARCH-123, OPS-033: every action leaves its audit line (who, whom,
//!   what, why where there is one, when) in the audit files, `cs-server-audit-<time>.log`, which
//!   the server and the admin commands share and no ordinary rotation deletes, the offline ones
//!   naming the OS user (uid and name, Q-1700); and with both log queues at their smallest none
//!   is dropped.
//! - GM-013 (Q-1700): a burst of GM commands over the rate limit is answered `rate limited` and
//!   audited, never dropped silently.
//! - ISV-110, GM-002, GM-010, GM-012 `itemlog` and `cs-server character history`: an item's
//!   journey (loot, trade, destruction) and a character's item and money rows, online or
//!   offline, as a GM or an operator answers "my item vanished".
//!
//! Waits are on conditions; the only timed waits are the mute's own minute.

use cs_bot::proto::{
    ChatChannel, ChatFailReason, ChatSend, GmResult, LoginFail, PartyAnswer, PartyInvite, PartyRemovedReason,
    Question, QuestionOp, Report, ReportListRequest, WkcCode,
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

/// A realm whose server and admin commands write log files under `<state>/logs`, with the
/// default bounds: each admin command starts a new `cs-server-admin` file and the sixth deletes
/// the first, but their audit lines stay in the audit files (OPS-033). `extra` adds `[log]` keys
/// and later sections.
async fn logged_realm(release: &Release, server: &str, extra: &str) -> Realm {
    let mut realm = Realm::new(release, "", server).await;
    realm.log = format!("dir = \"{}\"\n{extra}", realm.state.join("logs").display());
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
    receive(
        &mut player.bot,
        &format!("the question message {op:?}"),
        |message| match message {
            ServerMessage::Question(question) if question.op == op => Some(question),
            _ => None,
        },
    )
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

/// `plaintiff` invites `rowdy` to a party, opens a trade with it and offers its rations.
async fn party_and_trade(plaintiff: &mut InWorld, rowdy: &mut InWorld) {
    // NQS-061: an inviter asks the same name at most once per `party.invite_interval` (1 s by
    // default) and is otherwise ignored, so the invitation is repeated until it arrives.
    let deadline = Instant::now() + WAIT;
    let invited = loop {
        plaintiff
            .bot
            .party_invite(PartyInvite {
                name: "Brawler".into(),
            })
            .unwrap();
        let invitation = receive(&mut rowdy.bot, "the party invitation", |message| match message {
            ServerMessage::PartyInvited(invited) => Some(invited),
            _ => None,
        });
        match timeout(Duration::from_secs(2), invitation).await {
            Ok(invited) => break invited,
            Err(_) => assert!(Instant::now() < deadline, "no party invitation reached Brawler"),
        }
    };
    rowdy
        .bot
        .party_answer(PartyAnswer {
            from: invited.from,
            accept: true,
            blocked: false,
        })
        .unwrap();
    for player in [&mut *plaintiff, &mut *rowdy] {
        receive(&mut player.bot, "the party", |message| match message {
            ServerMessage::PartyInfo(_) => Some(()),
            _ => None,
        })
        .await;
    }
    open_trade(plaintiff, rowdy).await;
    let rations = plaintiff
        .inventory
        .slots
        .iter()
        .find(|slot| slot.inst.item == RATIONS)
        .unwrap()
        .clone();
    offer(plaintiff, rowdy, rations.pos.clone(), &rations.inst).await;
}

/// ISV-077, NQS-064, GM-010 (Q-1700): once `rowdy_id` is banned, its partner's trade ends `left`
/// and its party removes it at once, `PartyRemoved { offline }`, never showing it offline in a
/// disconnect grace first.
async fn removed_at_once(plaintiff: &mut InWorld, rowdy_id: u64) {
    let (mut trade_ended, mut removed) = (None, None);
    receive(
        &mut plaintiff.bot,
        "the trade's end and the party's removal",
        |message| {
            match message {
                ServerMessage::TradeState(state) if state.state == TradePhase::None => {
                    trade_ended = Some(state.reason);
                }
                ServerMessage::PartyRemoved(removal) if removal.member == rowdy_id => {
                    removed = Some(removal.reason);
                }
                ServerMessage::PartyMemberInfo(info) if info.member == rowdy_id && !info.online => {
                    panic!("the banned member was kept in the party's grace: {info:?}");
                }
                _ => {}
            }
            (trade_ended.is_some() && removed.is_some()).then_some(())
        },
    )
    .await;
    assert_eq!(trade_ended, Some(Some(TradeReason::Left)));
    assert_eq!(removed, Some(PartyRemovedReason::Offline));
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

/// The server's own log files: `cs-server-<time>.log`.
const SERVER_LOG: &str = "cs-server";
/// The audit files of the server and the admin commands (OPS-033): `cs-server-audit-<time>.log`.
const AUDIT_LOG: &str = "cs-server-audit";

/// The lines of the log files in `dir` named `<prefix>-<time>.log` (and their parts), in the
/// order of their stamps (each process writes its own file, and a file's name does not order
/// processes started in the same second).
fn log_lines(dir: &Path, prefix: &str) -> Vec<String> {
    let files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_str().unwrap();
            cs_platform::log::parse_log_file_name(prefix, name).is_some()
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
    // A GM types faster than the default 5 commands a second here. A GM's question requests
    // count as class gm too (MSG-031, Q-1705), so they share this raised GM bucket and the
    // players' default chat bucket stays as it is.
    // LIM-001 counts new connections per player address, and the reported player keeps one
    // address throughout (the audit lines name it). Within the first minute it opens ten: a
    // login and a world connection on entry and after the kick and each unban, and a login for
    // each ban's refusal. That is exactly the default `new_connections_per_ip_per_minute`, and
    // each login tried again because the last session is still online (SES-003, slower under
    // load) adds one, which the server refuses before TLS. This drill is not about LIM-001.
    let mut realm = logged_realm(
        &release,
        "shutdown_countdown = \"0s\"",
        "\n[limits]\nrate_gm_burst = 100\nmax_connections_per_ip = 100\n\
         new_connections_per_ip_per_minute = 1000\n",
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
    let mut overseer = realm.enter(&players[OVERSEER]).await;
    let mut aide = realm.enter(&players[AIDE]).await;

    // WAR-086: the report, the reported player's notice, the GMs' notice (GM-011), and the GM's
    // list.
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
    // GM-011: each online GM is told of the new report, with whom it names and who filed it.
    let told = receive(
        &mut warden.bot,
        "the GM's report notice",
        |message| match message {
            ServerMessage::Notice(notice) if notice.text.as_deref() == Some("report.new") => Some(notice),
            _ => None,
        },
    )
    .await;
    // Q-1721: the arguments in `report.new`'s declared order.
    assert_eq!(
        (told.kind.as_str(), told.args),
        (
            "gm",
            crate::declared_args::args(
                crate::declared_args::REPORT_NEW,
                &[("reporter", "Petitioner"), ("name", "Brawler")]
            )
        )
    );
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
    // GM-010, GM-012: the GM's `reports` and the operator's `report list` through the status
    // socket name it; the GM closes it with a reason, and neither lists it any more.
    let reports = done(&mut warden, "reports").await;
    assert!(reports.starts_with("open reports, page 1 of 1\n#"), "{reports}");
    assert!(
        reports.contains(" Brawler by Petitioner at ")
            && reports.ends_with(": spams the market (consents 0, objections 0)"),
        "{reports}"
    );
    let report_id: u32 = reports.lines().nth(1).unwrap()[1..]
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let listed = succeeded(&realm.cli(&["report", "list"]));
    assert!(
        listed.contains(&format!("#{report_id} Brawler by Petitioner at ")),
        "{listed}"
    );
    let close = format!("report close {report_id} warned in game");
    assert_eq!(
        done(&mut warden, &close).await,
        format!("closed report #{report_id} against Brawler")
    );
    assert_eq!(
        done(&mut warden, "reports").await,
        "no open reports on page 1 of 1"
    );
    let listed = succeeded(&realm.cli(&["report", "list"]));
    assert!(listed.contains("no open reports in world 1"), "{listed}");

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
        // GM-010: a mute is stored, so an offline character may be muted (below).
        let names: &[&str] = if verb.starts_with("mute") {
            &["Steward"]
        } else {
            &["Steward", "Wanderer"]
        };
        for name in names {
            assert_eq!(
                gm(&mut warden, &verb.replace("{}", name)).await,
                nobody,
                "{verb} {name}"
            );
        }
    }
    assert_eq!(
        done(&mut warden, "mute Wanderer 30").await,
        "muted Wanderer for 30 minutes"
    );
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
    // GM-010 `mutes`: both running mutes, with their ends and their author.
    let mutes = done(&mut warden, "mutes").await;
    let mut listed = mutes.lines();
    assert_eq!(listed.next(), Some("active mutes (2)"), "{mutes}");
    let mut names: Vec<_> = listed
        .map(|line| {
            assert!(line.ends_with(" by Marshal"), "{mutes}");
            line.split(' ').next().unwrap()
        })
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["Brawler", "Wanderer"], "{mutes}");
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
    party_and_trade(&mut plaintiff, &mut rowdy).await;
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
    // ISV-077, NQS-064, GM-010: the trade ends `left` with nothing moved; the party removes the
    // banned member at once, with no disconnect grace.
    let rowdy_id = players[ROWDY].id.as_u64();
    removed_at_once(&mut plaintiff, rowdy_id).await;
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

    // GM-010 (Q-1700): the administrator's in-game ban, mid-party and mid-trade, does the same;
    // a GM of level 2 has neither `ban` nor `unban`.
    for line in ["ban Brawler 2h", "unban Brawler"] {
        assert_eq!(
            gm(&mut warden, line).await,
            GmResult {
                ok: false,
                text: "unknown command".into()
            },
            "{line}"
        );
    }
    party_and_trade(&mut plaintiff, &mut rowdy).await;
    let gm_banned = done(&mut overseer, "ban Brawler 2h market spam again").await;
    let ban_ends = unix_now() + 7_200;
    assert_eq!(disconnected(rowdy).await, DisconnectReason::Banned);
    removed_at_once(&mut plaintiff, rowdy_id).await;
    let fail = refused(&realm, &players[ROWDY]).await;
    assert_eq!(fail.reason, LoginFailReason::Banned);
    let until = fail.until.unwrap();
    assert!(
        until.abs_diff(ban_ends) <= 60,
        "the ban ends at {until}, not {ban_ends}"
    );
    assert_eq!(
        gm_banned,
        format!("banned Brawler until {}", format_unix_utc(until.cast_signed()))
    );
    assert_eq!(done(&mut overseer, "unban Brawler").await, "unbanned Brawler");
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

    // GM-010: a mute is stored, as is WAR-087's detention.
    assert_eq!(
        done(&mut warden, "mute Brawler 10").await,
        "muted Brawler for 10 minutes"
    );
    assert_eq!(says(&mut rowdy, "again?").await, Err(ChatFailReason::Muted));
    ask_and_detain(&mut warden, &mut rowdy, "Brawler", "and now?").await;
    drop((plaintiff, rowdy, warden, aide, overseer));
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
    // GM-012 on the stopped realm: the running mutes and the detention with their authors, and
    // with --history the stored ban with its time, author and reason.
    let moderation = succeeded(&realm.cli(&["moderation", "list", "--history"]));
    for wanted in [
        "mutes in world 1 (2)\n",
        "\n  Brawler until ",
        "\n  Wanderer until ",
        "detentions in world 1 (1)\n  Brawler since ",
        "bans (1)\n  Rowdy until permanent: repeat offence\n",
        " ban Rowdy until permanent by operator: repeat offence\n",
    ] {
        assert!(moderation.contains(wanted), "{wanted:?} in\n{moderation}");
    }
    assert!(moderation.contains(" by Marshal\nbans"), "{moderation}");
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

    // The next start: the detention and the mute outlived the restarts and the operator's move,
    // and apply at the login; an operator ends the mute on the running server (GM-012).
    let mut server = realm.start(&[]).await;
    let mut rowdy = realm.enter(&players[ROWDY]).await;
    assert_eq!(rowdy.enter.zone, 2, "the detention applies at the next login");
    assert_eq!(
        says(&mut rowdy, "after the restart").await,
        Err(ChatFailReason::Muted)
    );
    let unmuted = succeeded(&realm.cli(&["character", "mute", "Brawler", "0"]));
    assert!(unmuted.contains("unmuted Brawler"), "{unmuted}");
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

    // The audit trail, in the audit files the server and the admin commands share (OPS-033).
    // From the server: every GM command and question with its caller, its line and its result,
    // and the live ban and unban with the operator's user (`ops_command`) and the account,
    // address, end and reason (`account_ban`).
    let audit = log_lines(&logs, AUDIT_LOG);
    let (warden_p, aide_p, overseer_p) = (&players[WARDEN], &players[AIDE], &players[OVERSEER]);
    let unknown = |line: &str| gm_line(aide_p, "Helper", line, false, "unknown command");
    let command = |line: &str, ok: bool, result: &str| gm_line(warden_p, "Marshal", line, ok, result);
    let asked = |line: &str, ok: bool, result: &str| question_line(warden_p, "Marshal", line, ok, result);
    let expected = vec![
        command("reports", true, "open reports, page 1 of 1 (1 rows, 1 pages)"),
        command(
            &close,
            true,
            &format!("closed report #{report_id} against Brawler"),
        ),
        unknown("mute Brawler 1"),
        unknown("kick Brawler"),
        unknown("release Brawler"),
        command("kick Steward", false, &format!("no such player {ABOVE}")),
        command("kick Wanderer", false, "no such player"),
        command("mute Steward 1", false, &format!("no such player {ABOVE}")),
        command("mute Wanderer 30", true, "muted Wanderer for 30 minutes"),
        asked("question ask Nobody where are you?", false, "not_found"),
        asked("question ask Wanderer where are you?", false, "offline"),
        command("mute Brawler 1", true, "muted Brawler for 1 minutes"),
        command("kick Brawler", true, "kicked Brawler"),
        command("ban Brawler 2h", false, "unknown command"),
        command("unban Brawler", false, "unknown command"),
        format!(
            "{} reason=\"market spam again\"",
            gm_line(
                overseer_p,
                "Steward",
                "ban Brawler 2h market spam again",
                true,
                &gm_banned
            )
        ),
        gm_line(overseer_p, "Steward", "unban Brawler", true, "unbanned Brawler"),
        asked("question ask Brawler why the market spam?", true, "ok"),
        asked("question detain Brawler", true, "ok"),
        asked("question status", true, "ok"),
        command("release Brawler", true, "released Brawler"),
        command("mute Brawler 10", true, "muted Brawler for 10 minutes"),
        asked("question ask Brawler and now?", true, "ok"),
        asked("question detain Brawler", true, "ok"),
        command("release Brawler", true, "released Brawler"),
    ];
    audited(&events(&audit, "gm_command"), &expected, &from, &to);
    // The live ban and unban, run by the server for the status socket: the operator's user and
    // process (`ops_command`), and the account, its last address, the end, the reason, the time
    // and the way the command came, with the same user and process (`account_ban`, ACC-008,
    // SRV-031).
    let ip = players[ROWDY].source;
    let account = account_id(&realm.db, "Rowdy");
    let uid = String::from_utf8(Command::new("id").arg("-u").output().unwrap().stdout).unwrap();
    let uid = uid.trim();
    // The operator's process differs each time; it is the last field of a live account line.
    let any_pid = |fields: &str| {
        let (head, pid) = fields.rsplit_once(" pid=").unwrap();
        assert!(pid.parse::<i32>().is_ok(), "{fields}");
        format!("{head} pid=_")
    };
    // The live ban comes first, then the GM's in-game one, the offline one (below) last.
    let [ban, gm_ban, offline_ban]: [Logged; 3] = events(&audit, "account_ban")
        .try_into()
        .unwrap_or_else(|logged| panic!("three bans expected: {logged:#?}"));
    let banned_at = logged_time(&ban.fields, &from, &to);
    assert_eq!(
        any_pid(&ban.fields),
        format!(
            "banned account via status socket event=\"account_ban\" account_id={account} account=Rowdy ip={ip} until={} reason=\"market spam\" time={} uid={uid} pid=_",
            format_unix_utc(banned_at + 7_200),
            format_unix_utc(banned_at)
        )
    );
    let [unban, gm_unban, offline_unban]: [Logged; 3] = events(&audit, "account_unban")
        .try_into()
        .unwrap_or_else(|logged| panic!("three unbans expected: {logged:#?}"));
    let unbanned_at = logged_time(&unban.fields, &from, &to);
    assert_eq!(
        any_pid(&unban.fields),
        format!(
            "unbanned account via status socket event=\"account_unban\" account_id={account} account=Rowdy ip={ip} time={} uid={uid} pid=_",
            format_unix_utc(unbanned_at)
        )
    );
    // GM-010, ACC-008: the in-game ban and unban, with the account, address, end, reason and
    // time, and the GM who gave them.
    let at = logged_time(&gm_ban.fields, &from, &to);
    let overseer_id = overseer_p.id;
    assert_eq!(
        gm_ban.fields,
        format!(
            "banned account by GM command event=\"account_ban\" account_id={account} account=Rowdy ip={ip} until={} reason=\"market spam again\" time={} by_character_id={overseer_id} by_character=Steward",
            gm_banned.strip_prefix("banned Brawler until ").unwrap(),
            format_unix_utc(at)
        )
    );
    let at = logged_time(&gm_unban.fields, &from, &to);
    assert_eq!(
        gm_unban.fields,
        format!(
            "unbanned account by GM command event=\"account_unban\" account_id={account} account=Rowdy ip={ip} time={} by_character_id={overseer_id} by_character=Steward",
            format_unix_utc(at)
        )
    );
    let ops: Vec<String> = events(&audit, "ops_command")
        .into_iter()
        .map(|logged| {
            // The operator's process differs each time; the user is the one running the drill.
            let (head, rest) = logged.fields.split_once(" pid=Some(").unwrap();
            let (_, tail) = rest.split_once(')').unwrap();
            format!("{head} pid=_{tail}")
        })
        .collect();
    let socket = |command: &str| {
        format!("status socket command event=\"ops_command\" uid={uid} pid=_ command={command} ok=true")
    };
    assert_eq!(
        ops,
        [
            socket("report list world=None"),
            socket("report list world=None"),
            socket("account ban \"Rowdy\" until=Some(\"2h\") reason=Some(\"market spam\")"),
            socket("account unban \"Rowdy\""),
            socket("character mute \"Brawler\" 0 reason=None world=None"),
        ]
    );
    // GM-011: the report's filing and close; GM-012: the operator's unmute.
    let [filing] = only(events(&audit, "report_file"));
    assert!(
        [
            format!(" report={report_id} "),
            " reporter=Petitioner ".into(),
            " target=Brawler ".into(),
            " ok=true ".into()
        ]
        .iter()
        .all(|field| filing.fields.contains(field.as_str())),
        "{}",
        filing.fields
    );
    let [closing] = only(events(&audit, "report_close"));
    assert!(
        closing.fields.contains(&format!(
            " report={report_id} by=Marshal target=\"Brawler\" reporter=\"Petitioner\" audit_reason=\"warned in game\" ok=true"
        )),
        "{}",
        closing.fields
    );
    let [unmuted] = only(events(&audit, "character_mute"));
    assert!(
        unmuted.fields.contains(" name=Brawler minutes=0 until=none ")
            && unmuted.fields.contains(" by=\"operator\" "),
        "{}",
        unmuted.fields
    );

    // From the admin commands (a process each, whose own log files rotate out at the default
    // `max_files`): the GM levels, and on the stopped realm the operator's move, the ban with its
    // reason and the unban, each an offline admin command naming the OS user who ran it, its uid
    // and name (GM-003, Q-1700).
    let user = String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout).unwrap();
    let operator = format!(" uid={} user={:?}", uid.trim(), user.trim());
    let set_gm = events(&audit, "account_set_gm");
    for ((name, old, new), logged) in [("Warden", 0, 2), ("Overseer", 0, 3), ("Aide", 0, 1)]
        .into_iter()
        .zip(&set_gm)
    {
        let at = logged_time(&logged.fields, &from, &to);
        assert_eq!(
            logged.fields,
            format!(
                "changed account GM level via offline admin command event=\"account_set_gm\" account_id={} account={name} ip=none old_level={old} new_level={new} time={}{operator}",
                account_id(&realm.db, name),
                format_unix_utc(at)
            )
        );
    }
    assert_eq!(set_gm.len(), 3);
    let [moved] = only(events(&audit, "character_move"));
    let at = logged_time(&moved.fields, &from, &to);
    assert_eq!(
        moved.fields,
        format!(
            "moved character via offline admin command event=\"character_move\" char_id={} world=1 name=Brawler zone=1 x=7.0 y=0.0 z=6.0 heading=0.0 time={}{operator}",
            players[ROWDY].id,
            format_unix_utc(at)
        )
    );
    let ban = offline_ban;
    let at = logged_time(&ban.fields, &from, &to);
    assert_eq!(
        ban.fields,
        format!(
            "banned account via offline admin command event=\"account_ban\" account_id={account} account=Rowdy ip={ip} until=permanent reason=\"repeat offence\" time={}{operator}",
            format_unix_utc(at)
        )
    );
    let unban = offline_unban;
    let at = logged_time(&unban.fields, &from, &to);
    assert_eq!(
        unban.fields,
        format!(
            "unbanned account via offline admin command event=\"account_unban\" account_id={account} account=Rowdy ip={ip} time={}{operator}",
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
    /// Waits for the ready line. A parallel test can take the free port first; as in
    /// `ServerProcess::start`, only that case is tried again, on another port.
    async fn start(realm: &Realm, logs: &Path) -> Self {
        for attempt in 1.. {
            let port = free_port();
            realm.write_config(port);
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
            loop {
                if log_lines(logs, SERVER_LOG)
                    .iter()
                    .any(|line| line.contains("cs-server ready"))
                {
                    realm.forwarder.point_at(port);
                    return server;
                }
                if let Some(status) = server.child.try_wait().unwrap() {
                    // The process has exited, so its standard error has ended.
                    let mut text = String::new();
                    if let Some(mut stderr) = server.stderr.take() {
                        std::io::Read::read_to_string(&mut stderr, &mut text).unwrap();
                    }
                    if attempt < 5 && text.to_ascii_lowercase().contains("address already in use") {
                        break;
                    }
                    panic!("cs-server exited early with {status}:\n{text}");
                }
                assert!(Instant::now() < deadline, "server not ready");
                sleep(Duration::from_millis(25)).await;
            }
        }
        unreachable!()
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
    // Half the connection's inbound queue (`ConnectionConfig::inbound_capacity`, 128): the
    // commands the server holds while it waits on its log never fill that queue, so its reader
    // never waits on the session and the stall lasts as long as the drain needs, past
    // `application_stall_timeout` (30 s) under load too.
    const IN_FLIGHT: usize = 64;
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
    // Commands go out as fast as the bot's queue takes them, at most IN_FLIGHT unanswered; once
    // the answers stop for a quiet period the server is waiting on its log.
    let (mut sent, mut answered) = (0, 0);
    let mut send = |bot: &Bot, answered: usize| {
        while sent < COMMANDS && sent - answered < IN_FLIGHT {
            match bot.gm_command(&format!("mute Brawler {}", sent % 2)) {
                Ok(()) => sent += 1,
                Err(BotError::QueueFull) => break,
                Err(error) => panic!("{error}"),
            }
        }
    };
    loop {
        send(&warden.bot, answered);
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
        send(&warden.bot, answered);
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

    // Every audit line is in the audit files (OPS-033); the drops are counted in the server's log.
    let lines = log_lines(&logs, SERVER_LOG);
    let audit = log_lines(&logs, AUDIT_LOG);
    let warden_id = players[WARDEN].id;
    let mutes: Vec<Logged> = events(&audit, "gm_command")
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

/// The one JSON object of a `character history --json` answer.
#[track_caller]
fn history_json(output: &str) -> serde_json::Value {
    let line = output
        .lines()
        .find(|line| line.starts_with('{'))
        .unwrap_or_else(|| panic!("no JSON in {output}"));
    serde_json::from_str(line).unwrap()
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

/// ISV-110, GM-002, GM-010, GM-012 `itemlog` and `cs-server character history`: "my item
/// vanished". A blade is looted, traded and destroyed, and a GM grants money; `itemlog <serial>`
/// gives the blade's journey across owners, newest first, and `itemlog <name> [--since]` the
/// character's item and money rows, for an offline character too. An operator's
/// `character history --json` gives the same rows, oldest first, through the status socket while
/// the realm runs and on its database once it has stopped.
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

    // The blade's journey, newest first: destroyed by the partner, received by it and given by
    // the plaintiff in the trade (ISV-110, Q-1700: `trade_in` for the receiver, `trade_out` for
    // the giver), looted.
    let serial = blade.serial;
    let blade_row = |kind: &str, from: &str, to: &str| {
        format!("{kind} item {BLADE} x1 serial {serial} durability 100 state 0 {from} -> {to} zone 1 money 0")
    };
    let journey = done(&mut warden, &format!("itemlog {serial}")).await;
    let rows = item_log(&journey, &format!("item log for serial {serial}"), from, to);
    let [destroyed, received, traded, looted] = rows.as_slice() else {
        panic!("four rows expected:\n{journey}")
    };
    assert_eq!(*destroyed, blade_row("destroy", "Brawler", "-"));
    assert_eq!(*received, blade_row("trade_in", "Petitioner", "Brawler"));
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
    assert_eq!(rows[1], *received, "{history}");
    assert_eq!(rows[2], *traded, "{history}");
    assert_eq!(rows[3], *looted, "{history}");
    // GM-010 `--since`: nothing after the drill's last action.
    assert_eq!(
        done(&mut warden, &format!("itemlog Petitioner 10 --since {}", to + 1)).await,
        "item log for Petitioner\nno log rows"
    );
    assert_eq!(
        done(&mut warden, &format!("itemlog Petitioner 10 --since {from}")).await,
        history
    );

    // GM-012 live: the operator's history, oldest first, as JSON.
    let live = history_json(&succeeded(&realm.cli(&[
        "character",
        "history",
        "Petitioner",
        "--json",
    ])));
    assert_eq!(live["character"]["name"], "Petitioner");
    assert_eq!(live["character"]["id"], players[0].id.0);
    assert_eq!(live["more"], false);
    let kinds = |document: &serde_json::Value| -> Vec<String> {
        document["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                let time = row["time"].as_u64().unwrap();
                assert!((from..=to).contains(&time), "{row}");
                row["kind"].as_str().unwrap().to_owned()
            })
            .collect()
    };
    // The seeded starting item, the loot, the trade (given and received, ISV-110), the GM's
    // grant.
    assert_eq!(
        kinds(&live),
        ["script", "pick_up", "trade_out", "trade_in", "gm"],
        "{live}"
    );
    let rows = live["rows"].as_array().unwrap();
    assert_eq!(rows[1]["serial"], serial);
    for row in &rows[2..4] {
        assert_eq!(row["serial"], serial);
        assert_eq!(row["item"], BLADE);
        assert_eq!(row["from"]["name"], "Petitioner");
        assert_eq!(row["to"]["name"], "Brawler");
    }
    assert_eq!(
        (rows[4]["money"].as_i64(), rows[4]["item"].is_null()),
        (Some(250), true)
    );

    // Once the partner is offline, its name still finds its rows (GM-010), as does the serial.
    drop(rowdy);
    let deadline = Instant::now() + WAIT;
    while gm(&mut warden, "where Brawler").await.ok {
        assert!(Instant::now() < deadline, "the partner never left");
        // Within the default 5 GM commands a second.
        sleep(Duration::from_millis(250)).await;
    }
    // Newest first: the destruction, the trade (received, given), then its own seeded starting
    // item.
    let partner = done(&mut warden, "itemlog Brawler").await;
    let partner_rows = item_log(&partner, "item log for Brawler", from, to);
    assert_eq!(partner_rows.len(), 4, "{partner}");
    assert_eq!(
        partner_rows[..3],
        [destroyed.clone(), received.clone(), traded.clone()],
        "{partner}"
    );
    assert!(partner_rows[3].starts_with("script "), "{partner}");
    assert_eq!(done(&mut warden, &format!("itemlog {serial}")).await, journey);
    drop((plaintiff, warden));
    server.terminate();
    server.exits_cleanly().await;

    // GM-012 offline: the partner's rows of one kind on the stopped realm's database, and the
    // text form of the plaintiff's within a time range.
    let stopped = history_json(&succeeded(&realm.cli(&[
        "character",
        "history",
        "Brawler",
        "--kind",
        "destroy",
        "--json",
    ])));
    assert_eq!(kinds(&stopped), ["destroy"], "{stopped}");
    assert_eq!(stopped["rows"][0]["serial"], serial);
    let text = succeeded(&realm.cli(&[
        "character",
        "history",
        "Petitioner",
        "--since",
        &from.to_string(),
        "--until",
        &to.to_string(),
    ]));
    let mut lines = text.lines().skip_while(|line| !line.starts_with("item log of "));
    assert_eq!(
        lines.next(),
        Some(
            format!(
                "item log of Petitioner (#{}) in world 1: 5 rows, oldest first",
                players[0].id
            )
            .as_str()
        ),
        "{text}"
    );
    let printed: Vec<&str> = lines.collect();
    assert_eq!(printed.len(), 5, "{text}");
    assert!(
        printed[4].ends_with(&format!(" gm - -> Petitioner#{} zone 1 money 250", players[0].id)),
        "{text}"
    );
    drop(built);
}

/// GM-013 (Q-1700): a GM types a burst of commands over GM-002's rate limit (the default GM
/// bucket, 5 a second with a burst of 5). None is dropped silently: each over the limit is
/// answered `rate limited` (at most once a second) and audited, and those within it run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moderation_a_gm_command_burst_over_the_rate_limit_is_answered_and_audited() {
    const BURST: usize = 40;
    let built = drill_release();
    let release = Release::of(&built);
    let mut realm = logged_realm(&release, "shutdown_countdown = \"0s\"", "").await;
    let players = realm.seed(&dispute_seats());
    let logs = realm.state.join("logs");
    succeeded(&realm.cli(&["account", "set-gm", "Warden", "2"]));
    let from = stamp();
    let mut server = realm.start(&[]).await;
    let mut warden = realm.enter(&players[2]).await;

    // The burst, then a request of another class: its answer comes after every GM answer.
    let started = Instant::now();
    for index in 0..BURST {
        warden.bot.gm_command(&format!("burst {index}")).unwrap();
    }
    warden.bot.request_inventory().unwrap();
    let mut answers = Vec::new();
    receive(&mut warden.bot, "the burst's answers", |message| match message {
        ServerMessage::GmResult(result) => {
            answers.push(result);
            None
        }
        ServerMessage::Inventory(_) => Some(()),
        _ => None,
    })
    .await;
    let elapsed = started.elapsed();
    let ran = answers
        .iter()
        .filter(|answer| answer.text == "unknown command")
        .count();
    let limited = answers
        .iter()
        .filter(|answer| answer.text == "rate limited")
        .count();
    assert_eq!(ran + limited, answers.len(), "{answers:?}");
    assert!(answers.iter().all(|answer| !answer.ok), "{answers:?}");
    // The bucket's burst runs; the rest is over the limit, answered once per second at most.
    assert!((5..BURST).contains(&ran), "{ran} of {BURST} ran");
    assert!(
        limited >= 1 && limited as u64 <= 1 + elapsed.as_secs(),
        "{limited} `rate limited` answers in {elapsed:?}"
    );
    drop(warden);
    server.terminate();
    server.exits_cleanly().await;
    let to = stamp();

    // Every command of the burst has its audit line, in order: the ones that ran with their
    // result, the others `rate limited`.
    let audit = log_lines(&logs, AUDIT_LOG);
    let warden_p = &players[2];
    let lines: Vec<Logged> = events(&audit, "gm_command")
        .into_iter()
        .filter(|logged| logged.fields.contains(" command=\"burst "))
        .collect();
    assert_eq!(lines.len(), BURST, "{lines:#?}");
    let mut over = 0;
    for (index, logged) in lines.iter().enumerate() {
        let command = format!("burst {index}");
        let result = if logged.fields.ends_with("result=rate limited") {
            over += 1;
            "rate limited"
        } else {
            "unknown command"
        };
        audited(
            std::slice::from_ref(logged),
            &[gm_line(warden_p, "Marshal", &command, false, result)],
            &from,
            &to,
        );
    }
    assert_eq!(over, BURST - ran);
    drop(built);
}
