//! GM commands and their audit log (GM-001, GM-003, ACC-007) and the chat limits (LIM-013).

use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cs_bot::proto::{
    ChatChannel, ChatFailReason, ChatSend, ClientMessage, EntityDespawnReason, EntityId, Logout,
    ServerMessage, SkillPointsReason, StatResetCode,
};
use cs_bot::{Bot, LeaveAnswer};
use cs_server::server::Harness;
use cs_storage::moderation::{self, Action, Response};
use cs_storage::world::{WorldRequest, WorldResponse};
use cs_storage::{CharId, GmLevel, StatValue as StoredStat};
use tracing::instrument::WithSubscriber;
use tracing_subscriber::{Layer, filter::filter_fn, layer::SubscriberExt};

use super::{
    Content, REALM, Seed, Timed, WORLD, World, closed, gm, gm_reply, message, paused, session_barrier, until,
    zone_barrier,
};

// The default stat reset, in its own file.
#[path = "gm/reset_checks.rs"]
mod reset_checks;

/// The log lines of one tracing target, as the server's log file would hold them. The file is
/// the I/O this replaces; the formatter and the server's events are the real ones.
#[derive(Clone, Default)]
pub(super) struct Audit(Arc<Mutex<Vec<u8>>>);

impl Write for Audit {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Audit {
    pub(super) fn subscriber(&self, target: &'static str) -> impl tracing::Subscriber + use<> {
        let writer = self.clone();
        tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .with_filter(filter_fn(move |metadata| metadata.target() == target)),
        )
    }

    /// As [`Self::subscriber`], for `target` and every module below it.
    pub(super) fn subscriber_under(&self, target: &'static str) -> impl tracing::Subscriber + use<> {
        let writer = self.clone();
        tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .with_filter(filter_fn(move |metadata| {
                    metadata
                        .target()
                        .strip_prefix(target)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with("::"))
                })),
        )
    }

    /// The fields of the captured lines whose message is `message`, in order.
    pub(super) fn lines(&self, message: &str) -> Vec<String> {
        let marker = format!(": {message} ");
        self.text()
            .lines()
            .filter_map(|line| line.split_once(&marker).map(|(_, fields)| fields.to_owned()))
            .collect()
    }

    pub(super) fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

const UNKNOWN: &str = "unknown command";

/// GM-001, GM-003, ACC-007: a `GmCommand` line, with or without its leading `/`, is answered
/// by one `GmResult`. A command above the caller's level answers "unknown command", exactly as
/// a line that names no command does. Every line is logged with its caller, text and result.
#[tokio::test]
async fn gm_001_gm_003_acc_007_commands_need_their_level_answer_gm_result_and_are_logged() {
    let _timed = Timed::start("gm_001");
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::gm_001_gm_003_acc_007_commands_need_their_level_answer_gm_result_and_are_logged"
    )) {
        return;
    }
    let audit = Audit::default();
    let release = Content::new().build();
    let mut config = Harness::config(&release.root, REALM).unwrap();
    config.limits.rate_gm_burst = 400;
    config.limits.max_connections_per_ip = 64;
    config.limits.new_connections_per_ip_per_minute = 600;
    let harness = Harness::start(config)
        .with_subscriber(audit.subscriber("cs_server::gm"))
        .await
        .unwrap();
    let world = World {
        harness,
        _release: release,
    };

    let levels = [
        ("Ordinary", GmLevel::Player),
        ("Guide", GmLevel::Helper),
        ("Keeper", GmLevel::GameMaster),
        ("Director", GmLevel::Administrator),
    ];
    let mut bots: Vec<Bot> = Vec::new();
    for (index, (name, level)) in levels.into_iter().enumerate() {
        let id = world
            .player(Seed::new(name).at(4.0 + index as f32, 4.0).gm(level))
            .await;
        // The level is the account's, and the login answer reports it (0 to 3).
        let (logged, (mut bot, _)) = world.world_session_as(name).await;
        assert_eq!(logged.gm_level, index as u8);
        let entered = bot.select_character(id.0).await.unwrap();
        bot.zone_ready(entered.zone).await.unwrap();
        bots.push(bot);
    }
    let mut expected: Vec<(&str, &str, bool)> = Vec::new();

    // A player has no commands at all: even `help` is unknown to it.
    for line in [
        "help",
        "/help",
        "where",
        "heal",
        "level 2",
        "shutdown 0",
        "no-such-command",
    ] {
        let result = gm_reply(&mut bots[0], line).await;
        assert_eq!((result.ok, result.text.as_str()), (false, UNKNOWN), "{line}");
        expected.push(("Ordinary", line, false));
    }
    // A helper has its own commands, with or without the slash, and no higher one.
    let helper =
        "help, where, mallpoints, inventory, familiar, room, stalls, quests, party, clan info, ranking show";
    assert_eq!(gm(&mut bots[1], "help").await, helper);
    assert_eq!(gm(&mut bots[1], "/help").await, helper);
    assert!(gm(&mut bots[1], "where").await.contains("Guide: zone 1"));
    expected.extend([
        ("Guide", "help", true),
        ("Guide", "/help", true),
        ("Guide", "where", true),
    ]);
    for line in ["heal", "kick Ordinary", "level 2", "notice word", "shutdown 0"] {
        let result = gm_reply(&mut bots[1], line).await;
        assert_eq!((result.ok, result.text.as_str()), (false, UNKNOWN), "{line}");
        expected.push(("Guide", line, false));
    }
    // A game master heals; the administrator's commands are unknown to it.
    gm(&mut bots[2], "/heal").await;
    expected.push(("Keeper", "/heal", true));
    let result = gm_reply(&mut bots[2], "shutdown 0").await;
    assert_eq!((result.ok, result.text.as_str()), (false, UNKNOWN));
    expected.push(("Keeper", "shutdown 0", false));
    // Each higher level lists every command of the levels below it.
    let lists = [gm(&mut bots[2], "help").await, gm(&mut bots[3], "help").await];
    expected.extend([("Keeper", "help", true), ("Director", "help", true)]);
    assert!(
        lists[0].starts_with("help, where, ") && lists[0].contains("heal"),
        "{}",
        lists[0]
    );
    assert!(
        !lists[0].contains("shutdown") && lists[1].contains("shutdown"),
        "{lists:?}"
    );
    assert!(lists[1].len() > lists[0].len() && lists[0].len() > helper.len());
    // A known command that fails still answers one `GmResult`, not ok.
    let result = gm_reply(&mut bots[3], "where Nobody").await;
    assert!(!result.ok, "{result:?}");
    assert_ne!(result.text, UNKNOWN);
    expected.push(("Director", "where Nobody", false));
    // No protocol message changed anyone's level.
    for (name, level) in levels {
        let account = world
            .storage()
            .get_account_by_name(name)
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(account.gm_level, level, "{name}");
    }
    // One reply for each line: nothing more is queued behind the last one.
    for bot in &mut bots {
        let rest = session_barrier(bot).await;
        assert!(
            !rest
                .iter()
                .any(|message| matches!(message, ServerMessage::GmResult(_))),
            "{rest:?}"
        );
    }
    world.end().await;

    let text = audit.text();
    let lines: Vec<_> = text
        .lines()
        .filter(|line| line.contains("GM command") && !line.contains("unit-test-barrier"))
        .collect();
    assert_eq!(lines.len(), expected.len(), "{text}");
    for (caller, command, passed) in expected {
        assert!(
            lines
                .iter()
                .any(|line| line.contains(&format!("character={caller} "))
                    && line.contains(&format!("command={command:?} "))
                    && line.contains(&format!("ok={passed} "))
                    && line.contains("result=")),
            "missing audit record for {caller} {command:?}: {text}"
        );
    }
}

/// T-GM-01, GM-002, GM-003 (Q-1779): `hold`, `unhold` and `immortal` are level-2 commands: a
/// helper (level 1) is answered "unknown command" for each, as for a line naming nothing, and
/// a game master's every use is answered; `hold` and `unhold` with no NPC selected answer
/// `ok = false`. Every one of these lines is an audit line with its caller, line and result.
#[tokio::test]
async fn t_gm_01_hold_unhold_and_immortal_need_level_two_and_every_use_is_audited() {
    let _timed = Timed::start("t_gm_01_q_1779");
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_gm_01_hold_unhold_and_immortal_need_level_two_and_every_use_is_audited"
    )) {
        return;
    }
    let audit = Audit::default();
    let _log = tracing::subscriber::set_default(audit.subscriber("cs_server::gm"));
    let world = World::start(Content::new()).await;
    let helper = world
        .player(Seed::new("Aide").at(4.0, 4.0).gm(GmLevel::Helper))
        .await;
    let keeper = world
        .player(Seed::new("Warden").at(5.0, 4.0).gm(GmLevel::GameMaster))
        .await;
    let (mut aide, _, _) = world.join("Aide", helper).await;
    let (mut warden, _, _) = world.join("Warden", keeper).await;
    let mut expected: Vec<(&str, &str, bool, &str)> = Vec::new();

    for line in ["hold", "unhold", "immortal", "immortal on", "immortal off Warden"] {
        let result = gm_reply(&mut aide, line).await;
        assert_eq!((result.ok, result.text.as_str()), (false, UNKNOWN), "{line}");
        expected.push(("Aide", line, false, UNKNOWN));
    }
    assert!(!gm(&mut aide, "help").await.contains("hold"));
    expected.push(("Aide", "help", true, "help"));
    let listed = gm(&mut warden, "help").await;
    for command in ["hold", "unhold", "immortal"] {
        assert!(listed.split(", ").any(|name| name == command), "{listed}");
    }
    expected.push(("Warden", "help", true, "help"));

    // With nothing selected there is no NPC to hold or release.
    for line in ["hold", "/unhold"] {
        let result = gm_reply(&mut warden, line).await;
        assert_eq!(
            (result.ok, result.text.as_str()),
            (false, "no selected target"),
            "{line}"
        );
        expected.push(("Warden", line, false, "no selected target"));
    }
    for (line, answer) in [
        ("immortal", "Warden immortal off"),
        ("immortal on", "Warden immortal on"),
        ("immortal Aide", "Aide immortal off"),
        ("immortal on Aide", "Aide immortal on"),
        ("immortal", "Warden immortal on"),
        ("immortal off", "Warden immortal off"),
    ] {
        assert_eq!(gm(&mut warden, line).await, answer, "{line}");
        expected.push(("Warden", line, true, answer));
    }
    let result = gm_reply(&mut warden, "immortal on Nobody").await;
    assert_eq!((result.ok, result.text.as_str()), (false, "no such player"));
    expected.push(("Warden", "immortal on Nobody", false, "no such player"));
    world.end().await;

    let text = audit.text();
    let lines: Vec<_> = text
        .lines()
        .filter(|line| line.contains("GM command") && !line.contains("unit-test-barrier"))
        .collect();
    assert_eq!(lines.len(), expected.len(), "{text}");
    for (caller, command, passed, result) in expected {
        assert!(
            lines
                .iter()
                .any(|line| line.contains(&format!("character={caller} "))
                    && line.contains(&format!("command={command:?} "))
                    && line.contains(&format!("ok={passed} "))
                    && line.contains(&format!("result={result}"))),
            "missing audit record for {caller} {command:?}: {text}"
        );
    }
}

/// The field names of a formatted log line, in order (`name=value`; values here hold no `=`).
fn field_names(line: &str) -> Vec<&str> {
    line.split_whitespace()
        .filter_map(|token| token.split_once('=').map(|(name, _)| name))
        .filter(|name| !name.is_empty() && name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric()))
        .collect()
}

/// GM-003, Q-1682: a GM command that arrives while its caller is between zones (the old zone
/// has detached the character, and the session has not yet sent `ZoneChange`) is answered
/// "character is changing zones" and logged as every other GM command is: an audit line with
/// `event="gm_command"` and the same fields as the line of a command run in a zone.
#[tokio::test]
async fn gm_003_a_command_between_zones_is_logged_as_an_audit_line_with_the_same_fields() {
    let _timed = Timed::start("gm_003_between_zones");
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::gm_003_a_command_between_zones_is_logged_as_an_audit_line_with_the_same_fields"
    )) {
        return;
    }
    let audit = Audit::default();
    let _log = tracing::subscriber::set_default(audit.subscriber("cs_server::gm"));
    let world = World::start(Content::new()).await;
    let keeper = world
        .player(Seed::new("Keeper").at(4.0, 4.0).gm(GmLevel::GameMaster))
        .await;
    let (mut bot, entity, _) = world.join("Keeper", keeper).await;
    assert!(gm(&mut bot, "where").await.contains("Keeper: zone 1"));

    // The zone change is made, and its announcement held: the character is between zones.
    assert!(!world.server().test_hold_zone_changes(true));
    assert_eq!(gm(&mut bot, "zone 2").await, "entered zone 2");
    let result = gm_reply(&mut bot, "where").await;
    assert_eq!(
        (result.ok, result.text.as_str()),
        (false, "character is changing zones")
    );

    // Released, the next request announces the change, and the character enters zone 2.
    assert!(world.server().test_hold_zone_changes(false));
    bot.target_hp(entity).unwrap();
    let change = message(&mut bot, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    assert_eq!(change.zone, 2);
    bot.zone_ready(2).await.unwrap();
    assert!(gm(&mut bot, "where").await.contains("Keeper: zone 2"));
    world.end().await;

    let text = audit.text();
    let lines: Vec<_> = text
        .lines()
        .filter(|line| line.contains("GM command") && line.contains("command=\"where\""))
        .collect();
    assert_eq!(lines.len(), 3, "{text}");
    let between = lines[1];
    for field in [
        "event=\"gm_command\" ".to_owned(),
        format!("character_id={keeper} "),
        "character=Keeper ".to_owned(),
        "ok=false ".to_owned(),
        "result=character is changing zones".to_owned(),
    ] {
        assert!(between.contains(&field), "{field:?} missing: {between}");
    }
    // The same fields, in the same order, as the lines of the commands run in a zone.
    assert_eq!(field_names(between), field_names(lines[0]), "{text}");
    assert_eq!(field_names(between), field_names(lines[2]), "{text}");
}

fn say(bot: &Bot, text: &str) {
    bot.send_chat(ChatSend {
        channel: ChatChannel::Say,
        to: None,
        text: text.to_owned(),
    })
    .unwrap();
}

/// What a speaker's lines came to: the accepted texts and the refusals, in order.
fn chat(messages: &[ServerMessage]) -> Vec<Result<String, ChatFailReason>> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::ChatReceive(line) => Some(Ok(line.text.clone())),
            ServerMessage::ChatFail(fail) => Some(Err(fail.reason)),
            _ => None,
        })
        .collect()
}

/// LIM-011 (Q-1402): `chat_rate` 0 turns off the chat bucket only; the other classes keep
/// theirs. With the GM bucket at two commands, a third is over it and answered `rate limited`
/// (GM-013), while chat lines past any burst all go through.
#[tokio::test]
async fn lim_011_q_1402_with_the_chat_bucket_off_the_other_buckets_still_limit() {
    let _timed = Timed::start("lim_011 chat off");
    let world = World::start_with(Content::new(), |config| {
        config.chat_bucket = false;
        config.limits.rate_chat_per_sec = cs_net::limits::MAX_RATE;
        config.limits.rate_chat_burst = cs_net::limits::MAX_RATE;
        config.limits.chat_duplicate_window = Duration::ZERO;
        config.limits.rate_gm_per_sec = 1;
        config.limits.rate_gm_burst = 2;
    })
    .await;
    let keeper = world.player(Seed::new("Keeper").gm(GmLevel::GameMaster)).await;
    let (mut bot, entity, _) = world.join("Keeper", keeper).await;
    for _ in 0..3 {
        bot.gm_command("where").unwrap();
    }
    let answers: Vec<_> = zone_barrier(&mut bot, entity)
        .await
        .iter()
        .filter_map(|message| match message {
            ServerMessage::GmResult(result) => Some((result.ok, result.text.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(answers.len(), 3, "{answers:?}");
    assert!(answers[..2].iter().all(|(ok, _)| *ok), "{answers:?}");
    assert_eq!(answers[2], (false, "rate limited".to_owned()));

    for _ in 0..40 {
        say(&bot, "again");
    }
    // The GM bucket is empty now, so the barrier is the fortieth line itself.
    let received = std::cell::Cell::new(0);
    let seen = until(&mut bot, |message| {
        received.set(received.get() + usize::from(matches!(message, ServerMessage::ChatReceive(_))));
        received.get() == 40
    })
    .await;
    assert!(
        chat(&seen).iter().all(|line| *line == Ok("again".to_owned())),
        "{seen:?}"
    );
    world.end().await;
}

/// LIM-013: a line with the channel, recipient and text of one accepted in the last
/// `chat_duplicate_window` (3 s) is dropped and answered `rate_limited`, as is a line the chat
/// bucket drops, with at most one such reply per second; a muted character gets `muted`.
#[tokio::test]
async fn lim_013_duplicate_and_bucket_drops_answer_rate_limited_once_a_second_and_mutes_answer_muted() {
    let _timed = Timed::start("lim_013");
    let world = World::start(Content::new()).await;
    let limits = &world.server().config().limits;
    assert_eq!(limits.chat_duplicate_window, Duration::from_secs(3));
    let burst = limits.rate_chat_burst;
    let speaker = world.player(Seed::new("Speaker")).await;
    let moderator = world
        .player(Seed::new("Moderator").at(8.0, 4.0).gm(GmLevel::GameMaster))
        .await;
    let (mut bot, _, _) = world.join("Speaker", speaker).await;
    let (mut keeper, _, _) = world.join("Moderator", moderator).await;
    // The duplicate window and the reply interval run on Tokio's clock, held (TST-007).
    paused(async {
        let limited = || Err::<String, _>(ChatFailReason::RateLimited);

        say(&bot, "original");
        say(&bot, "another");
        say(&bot, "original");
        assert_eq!(
            chat(&session_barrier(&mut bot).await),
            [Ok("original".to_owned()), Ok("another".to_owned()), limited()]
        );
        // The chat bucket is on the limits clock: refilled between the steps, it drops nothing here.
        world.advance(Duration::from_secs(60)).await.unwrap();
        // Further duplicates within a second of that reply are dropped silently.
        say(&bot, "original");
        say(&bot, "another");
        assert_eq!(chat(&session_barrier(&mut bot).await), []);
        // A second later the drop is answered again; the first line is still inside its window.
        world.advance(Duration::from_secs(60)).await.unwrap();
        tokio::time::advance(Duration::from_secs(1)).await;
        say(&bot, "original");
        say(&bot, "original");
        assert_eq!(chat(&session_barrier(&mut bot).await), [limited()]);
        // Three seconds after it was accepted the same text is new again.
        world.advance(Duration::from_secs(60)).await.unwrap();
        tokio::time::advance(Duration::from_millis(2_001)).await;
        say(&bot, "original");
        assert_eq!(
            chat(&session_barrier(&mut bot).await),
            [Ok("original".to_owned())]
        );

        // The chat bucket: refill it, spend its whole burst on different lines, then one more.
        world.advance(Duration::from_secs(60)).await.unwrap();
        tokio::time::advance(Duration::from_secs(4)).await;
        for line in 0..burst + 2 {
            say(&bot, &format!("line {line}"));
        }
        let outcome = chat(&session_barrier(&mut bot).await);
        let accepted: Vec<_> = (0..burst).map(|line| Ok(format!("line {line}"))).collect();
        let sent: Vec<_> = outcome.iter().filter(|line| line.is_ok()).cloned().collect();
        assert_eq!(sent, accepted);
        // Two were dropped by the bucket; one reply covers both. (The session answers a drop at
        // once, so the reply may overtake lines still on their way through the zone.)
        assert_eq!(outcome.len(), accepted.len() + 1, "{outcome:?}");
        assert!(outcome.contains(&limited()), "{outcome:?}");
        // The bucket refilled and the reply interval passed for the mute's steps.
        world.advance(Duration::from_secs(60)).await.unwrap();
        tokio::time::advance(Duration::from_secs(4)).await;
    })
    .await;
    // A muted character's line is answered `muted`; the mute ends when the GM lifts it. Nothing
    // here depends on the paused clock, so it runs on the real one.
    gm(&mut keeper, "mute Speaker 2").await;
    say(&bot, "muted");
    assert_eq!(
        message(&mut bot, |message| match message {
            ServerMessage::ChatFail(fail) => Some(fail.reason),
            ServerMessage::ChatReceive(line) => panic!("a muted line was sent: {line:?}"),
            _ => None,
        })
        .await,
        ChatFailReason::Muted
    );
    gm(&mut keeper, "mute Speaker 0").await;
    say(&bot, "unmuted");
    assert_eq!(chat(&session_barrier(&mut bot).await), [Ok("unmuted".to_owned())]);
    world.end().await;
}

/// Synthetic levels 1–80 (cumulative: row L is the total at which L + 1 is reached; `level.max`
/// is then 81), the two point pools as stats 30 and 31, and a `level_rewards` that reads the
/// character view: its level must be the new one and each award depends on the pools so far.
fn levelling_content() -> Content {
    let levels: String = (1..=80)
        .map(|level| format!("[[row]]\nlevel = {level}\nexperience = {}\n", 100 * level))
        .collect();
    Content::new()
        .file("tables/levels.toml", &levels)
        .file(
            "tables/stats.toml",
            "[[row]]\nid = 30\nkey = 'free_stat_points'\n[[row]]\nid = 31\nkey = 'free_skill_points'\n",
        )
        .file(
            "profile/rules/levels.luau",
            "return { level_rewards = function(c, new_level)
                if c.level ~= new_level then return { stat_points = 0, skill_points = 0 } end
                local stat = c.base_stats.free_stat_points or 0
                local skill = c.base_stats.free_skill_points or 0
                return {
                    stat_points = if stat < 3 * new_level then 1 + new_level % 4 else 0,
                    skill_points = if new_level > 20 and skill < 2 * (new_level - 20) then 3 else 1,
                }
            end }",
        )
}

/// The same rule as [`levelling_content`]'s, applied once for each level from `from` + 1 to `to`.
fn expected_pools(from: u16, to: u16) -> (i32, i32) {
    let (mut stat, mut skill) = (0, 0);
    for level in i32::from(from) + 1..=i32::from(to) {
        stat += if stat < 3 * level { 1 + level % 4 } else { 0 };
        skill += if level > 20 && skill < 2 * (level - 20) {
            3
        } else {
            1
        };
    }
    (stat, skill)
}

/// The free pools in the last `SelfStats` of `messages`, and its level-up `SkillPoints`.
fn pools(messages: &[ServerMessage]) -> ((i32, i32), Option<u16>) {
    let stats = messages
        .iter()
        .rev()
        .find_map(|message| match message {
            ServerMessage::SelfStats(stats) => Some(stats),
            _ => None,
        })
        .expect("no SelfStats was sent");
    let pool = |id| {
        stats
            .stats
            .iter()
            .find(|stat| stat.id == id)
            .map_or(0, |stat| stat.value)
    };
    let skill_points = messages.iter().rev().find_map(|message| match message {
        ServerMessage::SkillPoints(points) if points.reason == SkillPointsReason::Level => Some(points.free),
        _ => None,
    });
    ((pool(30), pool(31)), skill_points)
}

/// A GM command that must succeed, and every message its caller got up to its reply and through
/// a zone round trip after it.
async fn gm_messages(bot: &mut Bot, entity: EntityId, line: &str) -> Vec<ServerMessage> {
    bot.gm_command(line).unwrap();
    let mut seen = until(bot, |message| matches!(message, ServerMessage::GmResult(_))).await;
    match seen.pop() {
        Some(ServerMessage::GmResult(result)) => assert!(result.ok, "{line}: {result:?}"),
        other => panic!("{other:?}"),
    }
    seen.extend(zone_barrier(bot, entity).await);
    seen
}

/// GM-002, WLD-094, Q-1578: GM `level` raising a character from 9 to 80 applies `level_rewards`
/// once for each level passed, through WLD-094's own award, so its free stat and skill pools (and
/// the `SelfStats` and `SkillPoints { level }` its client gets) match a character that levelled
/// from 9 to 80 by experience, and the rule's own numbers. Lowering the level grants nothing.
#[tokio::test]
async fn gm_002_wld_094_q_1578_level_raising_applies_level_rewards_as_levelling_does() {
    let _timed = Timed::start("gm_002_level");
    let world = World::start(levelling_content()).await;
    let keeper = world
        .player(Seed {
            level: 9,
            ..Seed::new("Keeper").gm(GmLevel::GameMaster)
        })
        .await;
    let climber = world
        .player(Seed {
            level: 9,
            ..Seed::new("Climber").at(8.0, 4.0)
        })
        .await;
    let (mut gm_bot, gm_entity, _) = world.join("Keeper", keeper).await;
    let (mut bot, entity, _) = world.join("Climber", climber).await;
    let expected = expected_pools(9, 80);
    assert!(expected.0 > 0 && expected.1 > 0, "{expected:?}");

    // Levelling by experience: 7,900 is row 79's total, so the change reaches level 80 exactly.
    world
        .server()
        .add_experience_for_test(climber, 7_900)
        .await
        .unwrap();
    let levelled = zone_barrier(&mut bot, entity).await;
    assert!(levelled.iter().any(|message| matches!(message,
        ServerMessage::LevelChange(change) if change.id == entity && change.level == 80)));
    let (by_experience, level_points) = pools(&levelled);
    assert_eq!(by_experience, expected);
    assert_eq!(level_points, Some(expected.1 as u16));

    // GM `level` from 9 to 80: the same pools and the same messages.
    let raised = gm_messages(&mut gm_bot, gm_entity, "level 80").await;
    assert!(raised.iter().any(|message| matches!(message,
        ServerMessage::LevelChange(change) if change.id == gm_entity && change.level == 80)));
    let (by_gm, gm_points) = pools(&raised);
    assert_eq!(by_gm, by_experience);
    assert_eq!(gm_points, level_points);

    // Lowering grants nothing: the pools stay and no level-up `SkillPoints` is sent.
    let lowered = gm_messages(&mut gm_bot, gm_entity, "level 30").await;
    assert!(lowered.iter().any(|message| matches!(message,
        ServerMessage::LevelChange(change) if change.id == gm_entity && change.level == 30)));
    assert_eq!(pools(&lowered), (expected, None));
    world.end().await;
}

/// GM-002, Q-1578: `statpoints <n> [name]` (GM level 2) sets the free stat-point pool
/// (`free_stat_points`, the stat WLD-094's `level_rewards` fills) of the caller or a named
/// character, whose client gets `SelfStats` with it, and the pool is saved with the character. It
/// is unknown below GM level 2, and a pool that is not 0–65,535 or a missing one is refused.
#[tokio::test]
async fn gm_002_q_1578_statpoints_sets_the_free_stat_point_pool_from_gm_level_two() {
    let _timed = Timed::start("gm_002_statpoints");
    let world = World::start(levelling_content()).await;
    let keeper = world.player(Seed::new("Keeper").gm(GmLevel::GameMaster)).await;
    let guide = world
        .player(Seed::new("Guide").at(5.0, 4.0).gm(GmLevel::Helper))
        .await;
    let ordinary = world.player(Seed::new("Ordinary").at(8.0, 4.0)).await;
    let (mut gm_bot, gm_entity, _) = world.join("Keeper", keeper).await;
    let (mut guide_bot, _, _) = world.join("Guide", guide).await;
    let (mut bot, entity, _) = world.join("Ordinary", ordinary).await;
    let pool = |messages: &[ServerMessage]| pools(messages).0.0;

    let own = gm_messages(&mut gm_bot, gm_entity, "statpoints 42").await;
    assert_eq!(pool(&own), 42);
    gm_bot.gm_command("statpoints 7 Ordinary").unwrap();
    let result = message(&mut gm_bot, |message| match message {
        ServerMessage::GmResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(
        (result.ok, result.text.as_str()),
        (true, "set Ordinary's free stat points to 7")
    );
    assert_eq!(pool(&zone_barrier(&mut bot, entity).await), 7);
    // Setting it again replaces the pool; 0 empties it.
    assert_eq!(
        pool(&gm_messages(&mut gm_bot, gm_entity, "statpoints 0").await),
        0
    );
    assert_eq!(
        pool(&gm_messages(&mut gm_bot, gm_entity, "/statpoints 65535 Keeper").await),
        65_535
    );

    for (line, text) in [
        ("statpoints", "invalid command arguments"),
        ("statpoints x", "invalid stat point pool"),
        ("statpoints -1", "invalid stat point pool"),
        ("statpoints 65536", "invalid stat point pool"),
        ("statpoints 1 Ordinary extra", "invalid command arguments"),
        ("statpoints 1 Nobody", "no such player"),
    ] {
        let result = gm_reply(&mut gm_bot, line).await;
        assert_eq!((result.ok, result.text.as_str()), (false, text), "{line}");
    }
    for bot in [&mut guide_bot, &mut bot] {
        let result = gm_reply(bot, "statpoints 5").await;
        assert_eq!((result.ok, result.text.as_str()), (false, UNKNOWN));
    }
    // None of the refusals touched the pool, and it is saved with the character.
    let after = zone_barrier(&mut bot, entity).await;
    assert!(
        !after
            .iter()
            .any(|message| matches!(message, ServerMessage::SelfStats(_))),
        "{after:?}"
    );
    bot.send(ClientMessage::Logout(Logout {})).unwrap();
    assert!(matches!(
        bot.leave_answer().await.unwrap(),
        LeaveAnswer::Disconnected(_)
    ));
    let saved = world.saved(ordinary).await;
    assert!(
        saved.stats.contains(&StoredStat { id: 30, value: 7 }),
        "{:?}",
        saved.stats
    );
    world.end().await;
}

/// Synthetic content for GM `exp` and `statreset` (Q-1603): cumulative levels 1–20 with row L at
/// 50 × L × (L + 1) / 2 (so row 1 = 50, row 2 = 150), `level.single_step` and `level.can_lose`,
/// both point pools and two base stats, maxima that grow with the level, an `experience_gain`
/// that doubles every change, 3 stat points and 1 skill point per level, and NQS-091 rules whose
/// price and money check a GM reset must ignore.
fn progress_content() -> Content {
    let levels: String = (1..=20)
        .map(|level| {
            format!(
                "[[row]]\nlevel = {level}\nexperience = {}\n",
                25 * level * (level + 1)
            )
        })
        .collect();
    Content::new()
        .file("tables/levels.toml", &levels)
        .file(
            "tables/stats.toml",
            "[[row]]\nid = 30\nkey = 'free_stat_points'\n[[row]]\nid = 31\nkey = 'free_skill_points'\n\
             [[row]]\nid = 40\nkey = 'power'\n[[row]]\nid = 41\nkey = 'grace'\n",
        )
        .part("level", "single_step = true\ncan_lose = true\n")
        .rules(
            "return {
                derive_stats = function(c)
                    return { hp_max = 100 + 10 * c.level, mp_max = 50 + 5 * c.level,
                             attack_interval = 1.5, attack_reach = 2, values = {} }
                end,
                experience_gain = function(_, amount) return 2 * amount end,
                level_rewards = function() return { stat_points = 3, skill_points = 1 } end,
                stat_reset_price = function() return 500 end,
                stat_reset_check = function(c)
                    if c.money == 7 then return 'class' end
                    if c.money < 500 then return 'not_enough_money' end
                    return 'ok'
                end,
                stat_reset = function(c)
                    return { base_stats = { power = 20 + c.level, grace = 15 },
                             free_points = 3 * c.level + 2 }
                end,
            }",
        )
}

/// The last `SelfStats` in `messages`.
fn last_stats(messages: &[ServerMessage]) -> &cs_bot::proto::SelfStats {
    messages
        .iter()
        .rev()
        .find_map(|message| match message {
            ServerMessage::SelfStats(stats) => Some(stats),
            _ => None,
        })
        .expect("no SelfStats was sent")
}

fn stat(stats: &cs_bot::proto::SelfStats, id: u16) -> Option<i32> {
    stats
        .stats
        .iter()
        .find(|stat| stat.id == id)
        .map(|stat| stat.value)
}

/// The levels `LevelChange` reported for `id` in `messages`.
fn level_changes(messages: &[ServerMessage], id: EntityId) -> Vec<u16> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::LevelChange(change) if change.id == id => Some(change.level),
            _ => None,
        })
        .collect()
}

/// GM-002, WLD-094, WLD-095, Q-1603: `exp <n> [name]` (GM level 2) adds n experience as a
/// positive change of WLD-094 that is not from a kill: `experience_gain` applies, a reached row
/// raises the level, `LevelChange` goes to the character and the players around it, hp and mp
/// are refilled, `level_rewards` adds its points and `SelfStats` reports it; with
/// `level.single_step` one change raises one level only. `exp -<n>` subtracts by WLD-095 without
/// a death: with `level.can_lose` an underflow drops one level, and no `Death` is sent.
#[tokio::test]
async fn gm_002_wld_094_wld_095_q_1603_exp_drives_the_level_up_path_as_a_kill_does() {
    let _timed = Timed::start("gm_002_exp");
    let world = World::start(progress_content()).await;
    let keeper = world.player(Seed::new("Keeper").gm(GmLevel::GameMaster)).await;
    let climber = world.player(Seed::new("Climber").at(8.0, 4.0)).await;
    let watcher = world.player(Seed::new("Watcher").at(10.0, 4.0)).await;
    let (mut gm_bot, gm_entity, _) = world.join("Keeper", keeper).await;
    let (mut bot, entity, _) = world.join("Climber", climber).await;
    let (mut watch_bot, watch_entity, _) = world.join("Watcher", watcher).await;
    zone_barrier(&mut watch_bot, watch_entity).await;

    // 24, doubled by `experience_gain`, is 48: one below row 1 (50); no level yet.
    assert_eq!(
        gm(&mut gm_bot, "exp 24 Climber").await,
        "added 24 experience to Climber"
    );
    let before = zone_barrier(&mut bot, entity).await;
    assert_eq!(level_changes(&before, entity), [] as [u16; 0]);
    let stats = last_stats(&before);
    assert_eq!((stats.experience, stats.hp, stats.hp_max), (48, 100, 110));

    // 1 more (2 after the rule) reaches row 1: level 2, refilled, +3 stat and +1 skill points.
    gm(&mut gm_bot, "exp 1 Climber").await;
    let levelled = zone_barrier(&mut bot, entity).await;
    assert_eq!(level_changes(&levelled, entity), [2]);
    let stats = last_stats(&levelled);
    assert_eq!(
        (stats.experience, stats.hp, stats.hp_max, stats.mp, stats.mp_max),
        (50, 120, 120, 60, 60)
    );
    assert_eq!((stat(stats, 30), stat(stats, 31)), (Some(3), Some(1)));
    assert!(
        levelled.iter().any(|message| matches!(message,
        ServerMessage::SkillPoints(points) if points.reason == SkillPointsReason::Level && points.free == 1))
    );
    // The bystander sees the level change, without the experience.
    let seen = zone_barrier(&mut watch_bot, watch_entity).await;
    assert!(seen.iter().any(|message| matches!(message,
        ServerMessage::LevelChange(change) if change.id == entity && change.level == 2 && change.own.is_none())));

    // 10,000 (20,000 after the rule) passes many rows, but `level.single_step` raises one level.
    gm(&mut gm_bot, "exp 10000 Climber").await;
    let stepped = zone_barrier(&mut bot, entity).await;
    assert_eq!(level_changes(&stepped, entity), [3]);
    let stats = last_stats(&stepped);
    assert_eq!(stats.experience, 20_050);
    assert_eq!((stat(stats, 30), stat(stats, 31)), (Some(6), Some(2)));

    // A loss subtracts without the rule; an underflow with `level.can_lose` drops one level.
    assert_eq!(
        gm(&mut gm_bot, "exp -50 Climber").await,
        "removed 50 experience from Climber"
    );
    assert_eq!(
        last_stats(&zone_barrier(&mut bot, entity).await).experience,
        20_000
    );
    gm(&mut gm_bot, "exp -2147483647 Climber").await;
    let lost = zone_barrier(&mut bot, entity).await;
    assert_eq!(level_changes(&lost, entity), [2]);
    let stats = last_stats(&lost);
    assert_eq!((stats.experience, stats.hp_max), (0, 120));
    // No death: no `Death`, the points stay, and no death loss is recorded.
    assert!(
        !lost
            .iter()
            .any(|message| matches!(message, ServerMessage::Death(_))),
        "{lost:?}"
    );
    assert_eq!(stat(stats, 30), Some(6));
    let seen = zone_barrier(&mut watch_bot, watch_entity).await;
    assert_eq!(level_changes(&seen, entity), [3, 2]);

    // The caller is the default target.
    let own = gm_messages(&mut gm_bot, gm_entity, "exp 25").await;
    assert_eq!(level_changes(&own, gm_entity), [2]);
    // Climber sees it too; nothing else is queued before the logout.
    let seen = zone_barrier(&mut bot, entity).await;
    assert_eq!(level_changes(&seen, gm_entity), [2]);

    bot.send(ClientMessage::Logout(Logout {})).unwrap();
    assert!(matches!(
        bot.leave_answer().await.unwrap(),
        LeaveAnswer::Disconnected(_)
    ));
    let saved = world.saved(climber).await;
    assert_eq!((saved.level, saved.experience, saved.last_death_loss), (2, 0, 0));
    world.end().await;
}

/// GM-002, NQS-091, Q-1603: `statreset [name]` (GM level 2) runs NQS-091's effect with price 0
/// and no NPC: the base stats and free points become `stat_reset(character)`'s, money is
/// untouched whatever `stat_reset_price` says, and the character gets `SelfStats` and
/// `StatResetResult { ok, price 0 }`; the result is saved. `stat_reset_check` still applies, except
/// `not_enough_money`.
#[tokio::test]
async fn gm_002_nqs_091_q_1603_statreset_resets_at_price_zero_with_no_npc() {
    let _timed = Timed::start("gm_002_statreset");
    let world = World::start(progress_content()).await;
    let keeper = world.player(Seed::new("Keeper").gm(GmLevel::GameMaster)).await;
    let ordinary = world
        .player(Seed {
            level: 6,
            ..Seed::new("Ordinary").at(8.0, 4.0)
        })
        .await;
    let refused = world.player(Seed::new("Refused").at(10.0, 4.0).money(7)).await;
    let (mut gm_bot, gm_entity, _) = world.join("Keeper", keeper).await;
    let (mut bot, entity, _) = world.join("Ordinary", ordinary).await;
    let (mut refused_bot, refused_entity, _) = world.join("Refused", refused).await;

    // The rule's check answers `not_enough_money` (money 0 < 500): a GM reset ignores it.
    assert_eq!(
        gm(&mut gm_bot, "statreset Ordinary").await,
        "reset Ordinary's stats (20 free points)"
    );
    let reset = zone_barrier(&mut bot, entity).await;
    let stats = last_stats(&reset);
    assert_eq!(
        (stat(stats, 40), stat(stats, 41), stat(stats, 30)),
        (Some(26), Some(15), Some(20))
    );
    let result = reset
        .iter()
        .find_map(|message| match message {
            ServerMessage::StatResetResult(result) => Some(result),
            _ => None,
        })
        .expect("no StatResetResult");
    assert_eq!(
        (result.query, result.code, result.price, result.free_points),
        (false, StatResetCode::Ok, 0, 20)
    );

    // Any other code of the check refuses, and nothing changes.
    let result = gm_reply(&mut gm_bot, "statreset Refused").await;
    assert_eq!(
        (result.ok, result.text.as_str()),
        (false, "stat reset refused (Class)")
    );
    let untouched = zone_barrier(&mut refused_bot, refused_entity).await;
    assert!(
        !untouched.iter().any(|message| matches!(
            message,
            ServerMessage::SelfStats(_) | ServerMessage::StatResetResult(_)
        )),
        "{untouched:?}"
    );
    // The caller is the default target (level 1: power 21, 5 free points).
    let own = gm_messages(&mut gm_bot, gm_entity, "statreset").await;
    let stats = last_stats(&own);
    assert_eq!((stat(stats, 40), stat(stats, 30)), (Some(21), Some(5)));

    bot.send(ClientMessage::Logout(Logout {})).unwrap();
    assert!(matches!(
        bot.leave_answer().await.unwrap(),
        LeaveAnswer::Disconnected(_)
    ));
    let saved = world.saved(ordinary).await;
    assert_eq!(saved.money, 0);
    for value in [
        StoredStat { id: 40, value: 26 },
        StoredStat { id: 41, value: 15 },
        StoredStat { id: 30, value: 20 },
    ] {
        assert!(saved.stats.contains(&value), "{:?}", saved.stats);
    }
    world.end().await;
}

/// NQS-022: `give_money`, `give_points` and `give_experience` as run by a game master's
/// `event <id> <name>`. ISV-110: money given is logged (`script`) only when the amount is not
/// zero. `stop` ends the run even with `on_fail = "continue"`. `give_points` adds to both free
/// pools. WLD-094: an event's experience raises the level
/// as any gain does, and with `level.refill = false` hp is not refilled on that level. A
/// `teleport` with `spread = 0` arrives at its `position` (ZON-101).
#[tokio::test]
async fn nqs_022_isv_110_wld_094_event_money_points_and_experience() {
    let _timed = Timed::start("nqs_022_event_actions");
    let work = tempfile::tempdir().unwrap();
    let db = work.path().join("cs.db");
    let content = Content::new()
        .file(
            "tables/levels.toml",
            "[[row]]\nlevel = 1\nexperience = 50\n[[row]]\nlevel = 2\nexperience = 150\n",
        )
        .file(
            "tables/stats.toml",
            "[[row]]\nid = 30\nkey = 'free_stat_points'\n[[row]]\nid = 31\nkey = 'free_skill_points'\n",
        )
        .part("level", "refill = false\n")
        .rules(
            "return {
                derive_stats = function(c)
                    return { hp_max = 100 + 10 * c.level, mp_max = 50 + 5 * c.level,
                             attack_interval = 1.5, attack_reach = 2, values = {} }
                end,
            }",
        )
        .file(
            "events/global.csevt",
            "format = 1
[[event]]
id = 10
do = [{op = 'give_money', amount = 0}]
[[event]]
id = 11
do = [{op = 'give_money', amount = 7}]
[[event]]
id = 12
do = [{op = 'give_points', stat_points = 2, skill_points = 3}]
[[event]]
id = 13
do = [{op = 'give_experience', amount = 60}]
[[event]]
id = 14
do = [{op = 'teleport', position = [6.0, 0.0, 7.0], spread = 0.0}]
[[event]]
id = 15
do = [{op = 'stop', on_fail = 'continue'}, {op = 'give_money', amount = 5}]
",
        );
    let world = World::start_on_file(content, |_| (), &db).await;
    let keeper = world
        .player(Seed {
            hp: 30,
            ..Seed::new("Keeper").gm(GmLevel::GameMaster)
        })
        .await;
    let (mut bot, entity, _) = world.join("Keeper", keeper).await;
    let logged = || -> Vec<i64> {
        let sql = rusqlite::Connection::open(&db).unwrap();
        sql.prepare("SELECT money FROM item_log WHERE kind = 'script' ORDER BY id")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };

    gm(&mut bot, "event 10 Keeper").await;
    assert_eq!(world.saved(keeper).await.money, 0);
    assert_eq!(logged(), [] as [i64; 0]);
    gm(&mut bot, "event 11 Keeper").await;
    assert_eq!(world.saved(keeper).await.money, 7);
    assert_eq!(logged(), [7]);
    // `stop` ends the run; it does not fail, so `on_fail` does not carry the run on.
    gm(&mut bot, "event 15 Keeper").await;
    assert_eq!(world.saved(keeper).await.money, 7);

    // Every message of the event, up to the command's answer and a round trip through the zone.
    let run = async |bot: &mut Bot, line: &str| {
        bot.gm_command(line).unwrap();
        let mut seen = until(bot, |message| matches!(message, ServerMessage::GmResult(_))).await;
        seen.extend(zone_barrier(bot, entity).await);
        seen
    };
    let pointed = run(&mut bot, "event 12 Keeper").await;
    let stats = last_stats(&pointed);
    assert_eq!((stat(stats, 30), stat(stats, 31)), (Some(2), Some(3)));

    let levelled = run(&mut bot, "event 13 Keeper").await;
    assert_eq!(level_changes(&levelled, entity), [2]);
    let stats = last_stats(&levelled);
    assert_eq!((stats.hp, stats.hp_max), (30, 120));

    // A teleport with no spread arrives at its position.
    let moved = run(&mut bot, "event 14 Keeper").await;
    let arrived = moved
        .iter()
        .find_map(|message| match message {
            ServerMessage::Teleport(teleport) => Some(teleport.position),
            _ => None,
        })
        .expect("no Teleport was sent");
    assert_eq!((arrived[0], arrived[2]), (6.0, 7.0));
    world.end().await;
}

/// Whether `messages` spawn the entity `id`.
fn spawned(messages: &[ServerMessage], id: EntityId) -> bool {
    messages
        .iter()
        .any(|message| matches!(message, ServerMessage::EntitySpawn(spawn) if spawn.id == id))
}

/// Whether `messages` despawn the entity `id` as `left`.
fn despawned_left(messages: &[ServerMessage], id: EntityId) -> bool {
    messages.iter().any(|message| {
        matches!(message, ServerMessage::EntityDespawn(despawn)
            if despawn.id == id && despawn.reason == EntityDespawnReason::Left)
    })
}

/// A level-0 player, a level-1 GM and a level-2 GM who enters last, all in view.
struct Entering {
    world: World,
    player: (Bot, EntityId),
    guide: (Bot, EntityId),
    gm: (Bot, EntityId),
}

/// [`Entering`] under a profile whose `gm.start_invisible` is `start_invisible`.
async fn entering_gm(start_invisible: bool) -> Entering {
    let content = Content::new().part("gm", &format!("start_invisible = {start_invisible}\n"));
    let world = World::start(content).await;
    let ordinary = world.player(Seed::new("Ordinary").at(8.0, 4.0)).await;
    let guide = world
        .player(Seed::new("Guide").at(10.0, 4.0).gm(GmLevel::Helper))
        .await;
    let keeper = world.player(Seed::new("Keeper").gm(GmLevel::GameMaster)).await;
    let (bot, entity, _) = world.join("Ordinary", ordinary).await;
    let (guide_bot, guide_entity, _) = world.join("Guide", guide).await;
    let (gm_bot, gm_entity, _) = world.join("Keeper", keeper).await;
    Entering {
        world,
        player: (bot, entity),
        guide: (guide_bot, guide_entity),
        gm: (gm_bot, gm_entity),
    }
}

/// GM-002 `invisible`, Q-1585: with the server profile's `gm.start_invisible` true, a GM enters
/// the world as after `invisible on`: a player of GM level 0 in view gets no `EntitySpawn` for it
/// while a GM of level 1 does. `invisible off` then spawns it for the player, and `invisible on`
/// sends that player `EntityDespawn { left }`.
#[tokio::test]
async fn gm_002_q_1585_start_invisible_hides_an_entering_gm_from_players_only() {
    let _timed = Timed::start("gm_002_start_invisible");
    let Entering {
        world,
        player: (mut bot, entity),
        guide: (mut guide_bot, guide_entity),
        gm: (mut gm_bot, gm_entity),
    } = entering_gm(true).await;
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(!spawned(&seen, gm_entity), "{seen:?}");
    let guide_seen = zone_barrier(&mut guide_bot, guide_entity).await;
    assert!(spawned(&guide_seen, gm_entity), "{guide_seen:?}");

    assert_eq!(gm(&mut gm_bot, "invisible off").await, "visible");
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(spawned(&seen, gm_entity), "{seen:?}");

    assert_eq!(gm(&mut gm_bot, "invisible on").await, "invisible");
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(despawned_left(&seen, gm_entity), "{seen:?}");
    // The level-1 GM keeps seeing it throughout.
    let guide_seen = zone_barrier(&mut guide_bot, guide_entity).await;
    assert!(!despawned_left(&guide_seen, gm_entity), "{guide_seen:?}");
    world.end().await;
}

/// GM-002, Q-1632: `gm.start_invisible` applies from GM level 2, `invisible`'s own level. A
/// level-1 GM entering under it starts visible (the level-0 player gets its `EntitySpawn`), so it
/// never starts hidden without the command to undo it, while the level-2 GM entering after it
/// starts hidden.
#[tokio::test]
async fn gm_002_q_1632_start_invisible_leaves_a_level_one_gm_visible() {
    let _timed = Timed::start("gm_002_start_invisible_level");
    let Entering {
        world,
        player: (mut bot, entity),
        guide: (_guide_bot, guide_entity),
        gm: (_gm_bot, gm_entity),
    } = entering_gm(true).await;
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(spawned(&seen, guide_entity), "{seen:?}");
    assert!(!spawned(&seen, gm_entity), "{seen:?}");
    world.end().await;
}

/// GM-002, Q-1585: with `gm.start_invisible` false (its default) a session starts visible: the
/// entering GM is spawned for the level-0 player and the level-1 GM alike.
#[tokio::test]
async fn gm_002_q_1585_without_start_invisible_an_entering_gm_is_visible() {
    let _timed = Timed::start("gm_002_start_visible");
    let Entering {
        world,
        player: (mut bot, entity),
        guide: (mut guide_bot, guide_entity),
        gm: (_gm_bot, gm_entity),
    } = entering_gm(false).await;
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(spawned(&seen, gm_entity), "{seen:?}");
    let guide_seen = zone_barrier(&mut guide_bot, guide_entity).await;
    assert!(spawned(&guide_seen, gm_entity), "{guide_seen:?}");
    world.end().await;
}

/// A world whose GM bucket (LIM-011) holds `burst` commands and refills one a second on the
/// limits clock, with `names` entering at their GM levels; its audit lines are captured.
async fn audited_world(
    audit: &Audit,
    burst: u32,
    names: &[(&str, GmLevel)],
) -> (World, Vec<(Bot, EntityId, CharId)>) {
    let release = Content::new().build();
    let mut config = Harness::config(&release.root, REALM).unwrap();
    config.limits.rate_gm_per_sec = 1;
    config.limits.rate_gm_burst = burst;
    config.limits.max_connections_per_ip = 64;
    config.limits.new_connections_per_ip_per_minute = 600;
    let harness = Harness::start(config)
        .with_subscriber(audit.subscriber_under("cs_server::gm"))
        .await
        .unwrap();
    let world = World {
        harness,
        _release: release,
    };
    let mut joined = Vec::new();
    for (index, &(name, level)) in names.iter().enumerate() {
        let id = world
            .player(Seed::new(name).at(4.0 + index as f32, 4.0).gm(level))
            .await;
        let (bot, entity, _) = world.join(name, id).await;
        joined.push((bot, entity, id));
    }
    (world, joined)
}

/// The GM results among `messages`, as (ok, text).
fn results(messages: &[ServerMessage]) -> Vec<(bool, String)> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::GmResult(result) => Some((result.ok, result.text.clone())),
            _ => None,
        })
        .collect()
}

/// GM-013 (Q-1700): a GM command over GM-002's rate limit (LIM-011's GM bucket) is not dropped
/// silently: it does not run, it gets its audit line, and the caller is answered `rate limited`
/// at most once a second. Within the bucket commands run as before.
#[tokio::test]
async fn gm_013_q_1700_commands_over_the_rate_limit_answer_rate_limited_once_a_second_and_are_audited() {
    let _timed = Timed::start("gm_013");
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::gm_013_q_1700_commands_over_the_rate_limit_answer_rate_limited_once_a_second_and_are_audited"
    )) {
        return;
    }
    let audit = Audit::default();
    let (world, mut joined) = audited_world(&audit, 2, &[("Keeper", GmLevel::GameMaster)]).await;
    let (mut bot, entity, id) = joined.pop().unwrap();
    let (bot, entity) = (&mut bot, &entity);
    // The reply interval runs on Tokio's clock, held (TST-007); the bucket on the limits clock,
    // which only `advance` moves.
    let burst = ["where", "/where", "help", "where Keeper", "/help"];
    paused(async {
        let limited = (false, "rate limited".to_owned());
        for line in burst {
            bot.gm_command(line).unwrap();
        }
        let answers = results(&zone_barrier(bot, *entity).await);
        assert_eq!(answers.len(), 3, "{answers:?}");
        assert!(
            answers[0].0 && answers[0].1.starts_with("Keeper: zone 1"),
            "{answers:?}"
        );
        assert!(
            answers[1].0 && answers[1].1.starts_with("Keeper: zone 1"),
            "{answers:?}"
        );
        assert_eq!(answers[2], limited);
        // Within the same second a further one is audited but not answered again.
        bot.gm_command("where").unwrap();
        assert_eq!(results(&zone_barrier(bot, *entity).await), []);
        // A second later the answer comes again; the bucket is still empty.
        tokio::time::advance(Duration::from_secs(1)).await;
        bot.gm_command("help").unwrap();
        assert_eq!(
            results(&zone_barrier(bot, *entity).await),
            std::slice::from_ref(&limited)
        );
        // Refilled by a second on the limits clock, the bucket lets one through.
        world.advance(Duration::from_secs(1)).await.unwrap();
        bot.gm_command("where").unwrap();
        let answers = results(&zone_barrier(bot, *entity).await);
        assert!(
            answers.len() == 1 && answers[0].0 && answers[0].1.starts_with("Keeper: zone 1"),
            "{answers:?}"
        );
    })
    .await;
    world.end().await;

    // Every command has its line, in order: the two within the bucket with their results, the
    // five over it `rate limited`, answered or not, and the one after the refill.
    let lines = audit.lines("GM command");
    let commands = burst.into_iter().chain(["where", "help", "where"]);
    assert_eq!(lines.len(), 8, "{lines:#?}");
    for (index, (command, fields)) in commands.zip(&lines).enumerate() {
        let head = format!("event=\"gm_command\" character_id={id} character=Keeper command={command:?} ");
        let tail = if (2..7).contains(&index) {
            "ok=false result=rate limited".to_owned()
        } else {
            "ok=true result=Keeper: zone 1 at ".to_owned()
        };
        assert!(
            fields.starts_with(&format!("{head}{tail}")),
            "line {index}: {fields}"
        );
    }
}

/// GM-010, GM-003 (Q-1700): at level 3, `ban <name> [duration] [reason]` bans the character's
/// account as the operator's ban does (stored with its end and reason; the online session is
/// disconnected `banned`; the next login is refused `banned`), also for a character that is
/// offline, and `unban` lifts it; below level 3 both are unknown. `kick` and `mute` take a
/// reason. Each command's audit line carries its reason, and a ban or unban also writes its
/// ACC-008 line (account, address, end, reason, time) naming the GM.
#[tokio::test]
async fn gm_010_gm_003_q_1700_ban_unban_and_reasons_are_audited() {
    let _timed = Timed::start("gm_010");
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::gm_010_gm_003_q_1700_ban_unban_and_reasons_are_audited"
    )) {
        return;
    }
    let audit = Audit::default();
    let (world, mut joined) = audited_world(
        &audit,
        100,
        &[
            ("Director", GmLevel::Administrator),
            ("Keeper", GmLevel::GameMaster),
            ("Rowdy", GmLevel::Player),
            ("Other", GmLevel::Player),
        ],
    )
    .await;
    let mut other = joined.pop().unwrap().0;
    let (mut rowdy, _, rowdy_id) = joined.pop().unwrap();
    let (mut keeper, _, keeper_id) = joined.pop().unwrap();
    let (mut director, _, director_id) = joined.pop().unwrap();
    let account = |name: &'static str| {
        let storage = world.storage();
        async move { storage.get_account_by_name(name).unwrap().await.unwrap().unwrap() }
    };

    for line in ["ban Rowdy", "unban Rowdy"] {
        let result = gm_reply(&mut keeper, line).await;
        assert_eq!((result.ok, result.text.as_str()), (false, UNKNOWN), "{line}");
    }
    for (line, error) in [
        ("ban Rowdy 2x spam", "invalid ban duration (use 30m, 12h or 7d)"),
        ("ban Rowdy 0d", "invalid ban duration (use 30m, 12h or 7d)"),
        ("ban Rowdy 2h \"spam", "unterminated quoted argument"),
        ("ban", "usage: ban <name> [duration] [reason]"),
        ("ban Nobody 1d", "no such character"),
    ] {
        let result = gm_reply(&mut director, line).await;
        assert_eq!((result.ok, result.text.as_str()), (false, error), "{line}");
    }
    assert!(account("Rowdy").await.ban.is_none());

    // A timed ban of an online character, with a quoted reason.
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let banned = gm(&mut director, "ban Rowdy 2h \"market spam\"").await;
    assert_eq!(closed(&mut rowdy).await, cs_bot::proto::DisconnectReason::Banned);
    let ban = account("Rowdy").await.ban.unwrap();
    let until = ban.until.unwrap();
    assert!((before + 7_200..=before + 7_260).contains(&until), "{until}");
    assert_eq!(ban.reason.as_deref(), Some("market spam"));
    assert_eq!(
        banned,
        format!("banned Rowdy until {}", cs_server::admin::format_unix_utc(until))
    );
    let mut login = world.connect().unwrap();
    login
        .hello(super::hello(cs_bot::proto::Role::Login))
        .await
        .unwrap()
        .unwrap();
    let refused = login.login("Rowdy", super::PASSWORD).await.unwrap().unwrap_err();
    assert_eq!(
        (refused.reason, refused.until),
        (cs_bot::proto::LoginFailReason::Banned, u64::try_from(until).ok())
    );
    drop(login);
    assert_eq!(gm(&mut director, "unban Rowdy").await, "unbanned Rowdy");
    assert!(account("Rowdy").await.ban.is_none());
    // The character is offline now: a ban without a duration, until unbanned.
    assert_eq!(
        gm(&mut director, "ban Rowdy repeat offence").await,
        "banned Rowdy until unbanned"
    );
    let ban = account("Rowdy").await.ban.unwrap();
    assert_eq!((ban.until, ban.reason.as_deref()), (None, Some("repeat offence")));
    assert_eq!(gm(&mut director, "unban Rowdy").await, "unbanned Rowdy");
    let (_rowdy, _, _) = world.rejoin("Rowdy", rowdy_id).await;

    // Reasons on mute and kick.
    assert_eq!(
        gm(&mut keeper, "mute Other 5 flooding the market").await,
        "muted Other for 5 minutes"
    );
    assert_eq!(gm(&mut keeper, "kick Other \"being rude\"").await, "kicked Other");
    assert_eq!(closed(&mut other).await, cs_bot::proto::DisconnectReason::Kicked);
    let rowdy_account = account("Rowdy").await;
    // GM-012 (Q-1700): the GM's bans and unbans share the operator's ban history, with the GM's
    // character name as author; newest first.
    let request = WorldRequest::Moderation(moderation::Request {
        world: WORLD,
        action: Action::BanHistory { limit: 10 },
    });
    let WorldResponse::Moderation(Response::BanHistory(history)) =
        world.storage().world_request(request).unwrap().await.unwrap()
    else {
        panic!("not a ban history")
    };
    let history: Vec<_> = history
        .into_iter()
        .map(|row| (row.name, row.banned, row.author, row.reason, row.until.is_some()))
        .collect();
    let director_ban = |reason: &str, timed: bool| {
        (
            "Rowdy".to_owned(),
            true,
            Some("Director".to_owned()),
            Some(reason.to_owned()),
            timed,
        )
    };
    let director_unban = (
        "Rowdy".to_owned(),
        false,
        Some("Director".to_owned()),
        None,
        false,
    );
    assert_eq!(
        history,
        [
            director_unban.clone(),
            director_ban("repeat offence", false),
            director_unban,
            director_ban("market spam", true),
        ]
    );
    // GM-010 (Q-1700): the mute is stored, by the GM, with its reason.
    let request = WorldRequest::Moderation(moderation::Request {
        world: WORLD,
        action: Action::Mutes { now: 0 },
    });
    let WorldResponse::Moderation(Response::Mutes(mutes)) =
        world.storage().world_request(request).unwrap().await.unwrap()
    else {
        panic!("not a mute list")
    };
    let mutes: Vec<_> = mutes
        .into_iter()
        .map(|row| (row.name, row.author, row.reason))
        .collect();
    assert_eq!(
        mutes,
        [(
            "Other".to_owned(),
            "Keeper".to_owned(),
            Some("flooding the market".to_owned())
        )]
    );
    drop((director, keeper, _rowdy));
    world.end().await;

    let command = |caller: &str, id: CharId, line: &str, ok: bool, result: &str, reason: Option<&str>| {
        let reason = reason.map_or_else(String::new, |reason| format!(" reason={reason:?}"));
        format!(
            "event=\"gm_command\" character_id={id} character={caller} command={line:?} ok={ok} result={result}{reason}"
        )
    };
    let lines: Vec<_> = audit
        .lines("GM command")
        .into_iter()
        .filter(|line| !line.contains("unit-test-barrier"))
        .collect();
    let expected = vec![
        command("Keeper", keeper_id, "ban Rowdy", false, UNKNOWN, None),
        command("Keeper", keeper_id, "unban Rowdy", false, UNKNOWN, None),
        command(
            "Director",
            director_id,
            "ban Rowdy 2x spam",
            false,
            "invalid ban duration (use 30m, 12h or 7d)",
            None,
        ),
        command(
            "Director",
            director_id,
            "ban Rowdy 0d",
            false,
            "invalid ban duration (use 30m, 12h or 7d)",
            None,
        ),
        command(
            "Director",
            director_id,
            "ban Rowdy 2h \"spam",
            false,
            "unterminated quoted argument",
            None,
        ),
        command(
            "Director",
            director_id,
            "ban",
            false,
            "usage: ban <name> [duration] [reason]",
            None,
        ),
        command(
            "Director",
            director_id,
            "ban Nobody 1d",
            false,
            "no such character",
            None,
        ),
        command(
            "Director",
            director_id,
            "ban Rowdy 2h \"market spam\"",
            true,
            &banned,
            Some("market spam"),
        ),
        command(
            "Director",
            director_id,
            "unban Rowdy",
            true,
            "unbanned Rowdy",
            None,
        ),
        command(
            "Director",
            director_id,
            "ban Rowdy repeat offence",
            true,
            "banned Rowdy until unbanned",
            Some("repeat offence"),
        ),
        command(
            "Director",
            director_id,
            "unban Rowdy",
            true,
            "unbanned Rowdy",
            None,
        ),
        command(
            "Keeper",
            keeper_id,
            "mute Other 5 flooding the market",
            true,
            "muted Other for 5 minutes",
            Some("flooding the market"),
        ),
        command(
            "Keeper",
            keeper_id,
            "kick Other \"being rude\"",
            true,
            "kicked Other",
            Some("being rude"),
        ),
    ];
    assert_eq!(lines, expected);
    // ACC-008: the account's ban and unban lines, naming the GM.
    let bans = audit.lines("banned account by GM command");
    let unbans = audit.lines("unbanned account by GM command");
    assert_eq!((bans.len(), unbans.len()), (2, 2), "{}", audit.text());
    let time = bans[0]
        .rsplit_once(" time=")
        .unwrap()
        .1
        .split(' ')
        .next()
        .unwrap()
        .to_owned();
    let ip = rowdy_account
        .last_login_ip
        .map_or_else(|| "none".to_owned(), |ip| ip.to_string());
    assert_eq!(
        bans[0],
        format!(
            "event=\"account_ban\" account_id={} account=Rowdy ip={ip} until={} reason=\"market spam\" time={time} by_character_id={director_id} by_character=Director",
            rowdy_account.id.as_u64(),
            cs_server::admin::format_unix_utc(until),
        )
    );
    assert!(
        bans[1].contains(" until=permanent reason=\"repeat offence\" ")
            && bans[1].ends_with(&format!(" by_character_id={director_id} by_character=Director")),
        "{}",
        bans[1]
    );
    assert!(
        unbans[0].starts_with(&format!(
            "event=\"account_unban\" account_id={} account=Rowdy ",
            rowdy_account.id.as_u64()
        )) && unbans[0].ends_with(&format!(" by_character_id={director_id} by_character=Director")),
        "{}",
        unbans[0]
    );
}

/// GM-002 `shutdown <seconds>` (SRV-003's graceful shutdown): the request answers once and keeps
/// the caller's session, which still runs commands while the countdown waits; a second request
/// answers that a shutdown is already in progress.
#[tokio::test]
async fn gm_002_a_shutdown_request_keeps_the_callers_session_and_a_second_one_is_in_progress() {
    let _timed = Timed::start("gm_002_shutdown_session");
    let world = World::start(Content::new()).await;
    let director = world
        .player(Seed::new("Director").gm(GmLevel::Administrator))
        .await;
    let (mut bot, _, _) = world.join("Director", director).await;

    assert_eq!(gm(&mut bot, "shutdown 600").await, "shutdown scheduled in 600s");
    assert!(gm(&mut bot, "where").await.starts_with("Director: zone "));
    let again = gm_reply(&mut bot, "shutdown 5").await;
    assert!(
        !again.ok && again.text.starts_with("shutdown already in progress ("),
        "{again:?}"
    );
}

/// GM-002 (Q-1350): with `hud.coords.z_sign = -1`, `where` shows z as the HUD does: a character
/// at z 4 reads `-4.000`.
#[tokio::test]
async fn gm_002_q_1350_where_shows_z_mirrored_by_the_hud_sign() {
    let _timed = Timed::start("gm_002_where_mirrored_z");
    let world = World::start(Content::new().part("hud", "[coords]\nz_sign = -1\n")).await;
    let keeper = world.player(Seed::new("Keeper").gm(GmLevel::GameMaster)).await;
    let mapper = world.player(Seed::new("Mapper").at(6.0, 4.0)).await;
    let (mut bot, _, _) = world.join("Keeper", keeper).await;
    let (_mapper_bot, _, _) = world.join("Mapper", mapper).await;
    let at = gm(&mut bot, "where Mapper").await;
    assert!(
        at.starts_with("Mapper: zone 1 at (6.000, ") && at.ends_with(", -4.000)"),
        "{at}"
    );
}

/// GM-002 / ISV-110 `itemlog <serial>`: a serial of this world (its id in the top 16 bits,
/// ISV-013) reads the log; serial 0 and a serial of another world name no item here and answer
/// `ok = false`.
#[tokio::test]
async fn gm_002_isv_110_itemlog_takes_only_a_serial_of_this_world() {
    let _timed = Timed::start("gm_002_itemlog_serial");
    // The item log is read from the realm's file database.
    let work = tempfile::tempdir().unwrap();
    let world = World::start_on_file(Content::new(), |_| (), &work.path().join("realm.sqlite")).await;
    let keeper = world.player(Seed::new("Keeper").gm(GmLevel::GameMaster)).await;
    let (mut bot, _, _) = world.join("Keeper", keeper).await;
    let ours = (u64::from(WORLD) << 48) | 5;
    let read = gm(&mut bot, &format!("itemlog {ours}")).await;
    assert_eq!(read, format!("item log for serial {ours}\nno log rows"));
    for serial in [0, (u64::from(WORLD + 1) << 48) | 5] {
        let refused = gm_reply(&mut bot, &format!("itemlog {serial}")).await;
        assert_eq!(
            (refused.ok, refused.text.as_str()),
            (false, "invalid item serial for this world"),
            "{serial}"
        );
    }
    world.end().await;
}

/// GM-002 `goto <name>`: the caller moves to the character's position and keeps its own heading,
/// not the character's.
#[tokio::test]
async fn gm_002_goto_a_character_keeps_the_callers_heading() {
    use cs_bot::proto::{MoveInput, MoveMode};
    let _timed = Timed::start("gm_002_goto_heading");
    let world = World::start(Content::new()).await;
    let keeper = world.player(Seed::new("Keeper").gm(GmLevel::GameMaster)).await;
    let turner = world.player(Seed::new("Turner").at(8.0, 4.0)).await;
    let enter = async |name: &str, id: CharId| {
        let (mut bot, _) = world.world_session(name).await;
        let entered = bot.select_character(id.0).await.unwrap();
        bot.zone_ready(entered.zone).await.unwrap();
        (bot, entered)
    };
    let (mut bot, keeper_entry) = enter("Keeper", keeper).await;
    let (mut turner_bot, turner_entry) = enter("Turner", turner).await;
    let (keeper_entity, turner_entity) = (keeper_entry.entity, turner_entry.entity);
    // The character turns where it stands.
    turner_bot
        .move_input(MoveInput {
            seq: 1,
            tick: u32::MAX,
            position: turner_entry.position,
            heading: 1.5,
            mode: MoveMode::Walk,
            speed: None,
        })
        .unwrap();
    zone_barrier(&mut turner_bot, turner_entity).await;
    world.tick_zone(WORLD, 1, 3).await.unwrap();
    zone_barrier(&mut turner_bot, turner_entity).await;
    zone_barrier(&mut bot, keeper_entity).await;
    bot.gm_command("goto Turner").unwrap();
    let teleport = message(&mut bot, |message| match message {
        ServerMessage::Teleport(teleport) => Some(teleport),
        _ => None,
    })
    .await;
    assert_eq!(teleport.position[0], 8.0);
    assert_eq!(teleport.heading, keeper_entry.heading);
    assert_ne!(teleport.heading, 1.5);
    world.end().await;
}

/// GM-002 / NQS-130 `quests <name>` of a character loading its next zone answers one `GmResult`
/// (the command never waits on a zone the character has not reached), and once the character
/// is in the zone the list names it.
#[tokio::test]
async fn nqs_130_quests_of_a_character_loading_a_zone_answers_once() {
    let _timed = Timed::start("nqs_130_quests_loading");
    let world = World::start(Content::new()).await;
    let keeper = world
        .player(Seed::new("Keeper").gm(GmLevel::GameMaster).at(8.0, 4.0))
        .await;
    let traveller = world.player(Seed::new("Traveller").gm(GmLevel::GameMaster)).await;
    let (mut keeper_bot, _, _) = world.join("Keeper", keeper).await;
    let (mut traveller_bot, _, _) = world.join("Traveller", traveller).await;

    traveller_bot.gm_command("zone 2").unwrap();
    let change = message(&mut traveller_bot, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    assert_eq!(change.zone, 2);
    // Whatever it says, it answers (a loading character's zone does not hold it yet).
    let loading = gm_reply(&mut keeper_bot, "quests Traveller").await;
    assert!(
        loading.ok == loading.text.starts_with("Traveller's quests"),
        "{loading:?}"
    );
    traveller_bot.zone_ready(2).await.unwrap();
    let listed = gm(&mut keeper_bot, "quests Traveller").await;
    assert!(listed.starts_with("Traveller's quests"), "{listed}");
    world.end().await;
}

/// GM-002 `kick <name>` naming the caller itself: the command still answers its `GmResult`
/// (GM-001), and then the caller is disconnected `kicked`.
#[tokio::test]
async fn gm_002_kicking_oneself_answers_then_disconnects_kicked() {
    let _timed = Timed::start("gm_002_kick_self");
    let world = World::start(Content::new()).await;
    let keeper = world.player(Seed::new("Keeper").gm(GmLevel::GameMaster)).await;
    let (mut bot, _, _) = world.join("Keeper", keeper).await;
    assert_eq!(gm(&mut bot, "kick Keeper").await, "kicked Keeper");
    assert_eq!(closed(&mut bot).await, cs_bot::proto::DisconnectReason::Kicked);
    world.end().await;
}
