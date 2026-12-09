//! GM commands and their audit log (GM-001, GM-003, ACC-007) and the chat limits (LIM-013).

use std::io::{self, Write};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use cs_bot::proto::{
    ChatChannel, ChatFailReason, ChatSend, ClientMessage, EntityDespawnReason, EntityId, Logout,
    ServerMessage, SkillPointsReason, StatResetCode,
};
use cs_bot::{Bot, LeaveAnswer};
use cs_server::server::Harness;
use cs_storage::{GmLevel, StatValue as StoredStat};
use tracing::instrument::WithSubscriber;
use tracing_subscriber::{Layer, filter::filter_fn, layer::SubscriberExt};

use super::{
    Content, REALM, Seed, Timed, World, gm, gm_reply, message, session_barrier, until, zone_barrier,
};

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
        // With a single registered dispatch, another test can register a callsite under its
        // no-op thread default and cache "never"; a second dispatch keeps the per-call check.
        static NOOP: OnceLock<tracing::Dispatch> = OnceLock::new();
        NOOP.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new()));
        let writer = self.clone();
        tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .with_filter(filter_fn(move |metadata| metadata.target() == target)),
        )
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
        "help, where, mallpoints, inventory, familiar, stalls, quests, party, clan info, ranking show";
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
    // The duplicate window and the reply interval run on Tokio's clock.
    tokio::time::pause();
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

    // A muted character's line is answered `muted`; the mute ends when the GM lifts it.
    world.advance(Duration::from_secs(60)).await.unwrap();
    tokio::time::advance(Duration::from_secs(4)).await;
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
    tokio::time::resume();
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
