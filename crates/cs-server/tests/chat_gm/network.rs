use std::collections::BTreeMap;
use std::time::Duration;

use cs_bot::{
    Bot, BotTls, ZoneEntry,
    proto::{
        ChatChannel, ChatFailReason, ChatReceive, ChatSend, DisconnectReason, EntityDespawnReason, EntityId,
        GmResult, Hello, Role, ServerMessage, TimeOfDay,
    },
};
use cs_formats::zone::{Face, GridLists, Zone};
use cs_server::{config::ServerConfig, server::Server};
use cs_storage::{CharId, CharacterState, GmLevel, NewCharacter, SqliteStorage, Storage};
use tokio::time::{Instant, sleep, timeout};
use tracing::instrument::WithSubscriber as _;

use super::login_network::{PASSWORD, begin, connect, fixture_with_toml, hello, seed};
use super::network_support::{Audit, BARRIER_COMMAND, session_barrier, zone_barrier};
use super::{
    BuiltRelease, NO_REGEN, QUIET, ReleaseOverrides, WAIT, build_synthetic_release, minimal_valid_zone_bytes,
};

const ACCOUNT_LIMITS: &str = "max_connections_per_ip = 30\nnew_connections_per_ip_per_minute = 40\n";
const DERIVE: &str = r#"
return { derive_stats = function(c)
    return { hp_max = 100, mp_max = 51, attack_interval = 1.5, attack_reach = 2,
             values = { move_speed = 40 } }
end }
"#;
const STATS: &str = "[[row]]\nid = 19\nkey = 'move_speed'\n";
const WEATHER_MANIFEST: &str = "name = 'test-synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'time', 'weather']\n";

struct Player<'a> {
    name: &'a str,
    level: GmLevel,
    zone: u16,
    position: [f32; 3],
    nation: u8,
}

impl<'a> Player<'a> {
    fn new(name: &'a str, level: GmLevel) -> Self {
        Self {
            name,
            level,
            zone: 1,
            position: [4.0, 0.0, 4.0],
            nation: 1,
        }
    }
}

fn setup(config: &ServerConfig, players: &[Player<'_>]) -> Vec<CharId> {
    seed(
        config,
        &players.iter().map(|player| player.name).collect::<Vec<_>>(),
    );
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    players
        .iter()
        .map(|player| {
            let account = db.get_account_by_name(player.name).unwrap().unwrap();
            db.set_gm_level(account.id, player.level).unwrap();
            db.create_character(&NewCharacter {
                account_id: account.id,
                world: 1,
                slot: 0,
                name: player.name.to_owned(),
                nation: player.nation,
                race: 1,
                class: 1,
                appearance: vec![],
                state: CharacterState {
                    zone: player.zone,
                    position: player.position,
                    heading: 0.75,
                    hp: 100,
                    mp: 51,
                    ..CharacterState::default()
                },
            })
            .unwrap()
            .id
        })
        .collect()
}

fn release(profile: Option<(&'static str, &'static str)>) -> BuiltRelease {
    build_synthetic_release(ReleaseOverrides {
        profile_values: profile,
        extra_files: BTreeMap::from([
            ("profile/rules/derive_stats.luau", DERIVE),
            ("tables/stats.toml", STATS),
            ("profile/rules/regen.luau", NO_REGEN),
        ]),
        ..Default::default()
    })
}

fn gm_release() -> BuiltRelease {
    gm_release_with(None)
}

/// `gm_release`, with `profile/hud.toml` set to `hud` when given.
fn gm_release_with(hud: Option<&str>) -> BuiltRelease {
    let mut zone = Zone::from_slice(&minimal_valid_zone_bytes()).unwrap();
    zone.header.sub_cell_size = 32.0;
    zone.faces.push(Face {
        vertices: [[15.0, 0.25, 15.0], [15.0, 0.25, 22.0], [22.0, 0.25, 15.0]],
        wall: false,
        arrival: false,
    });
    zone.grid.lists = GridLists::from_lists(&zone.grid.cell_types, 1, [vec![0]]).unwrap();
    let rules = DERIVE
        .replace(
            "hp_max = 100, mp_max = 51",
            "hp_max = 90 + 10*c.level, mp_max = 46 + 5*c.level",
        )
        .replace(
            "end }",
            r#"end,
    level_rewards = function() return {stat_points = 11, skill_points = 12} end,
    death_penalty = function(victim, killer, cause)
        if victim.name == "Guide" and killer.name == "Auditor" and cause == "other" then
            return 3
        end
        return 0
    end,
}"#,
        );
    let stats = format!(
        "{STATS}[[row]]\nid = 30\nkey = 'free_stat_points'\n[[row]]\nid = 31\nkey = 'free_skill_points'\n"
    );
    let parts = if hud.is_some() { ", 'hud'" } else { "" };
    let manifest = format!(
        "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'npc'{parts}]"
    );
    let mut files = BTreeMap::from([
        ("profile/profile.toml", manifest.as_str()),
        ("profile/npc.toml", "corpse_time = 60.0"),
        ("profile/rules/regen.luau", NO_REGEN),
        ("profile/rules/derive_stats.luau", rules.as_str()),
        ("tables/stats.toml", stats.as_str()),
        ("tables/levels.toml", "[[row]]\nlevel = 1\nexperience = 100\n"),
        (
            "tables/npc_templates.toml",
            "[[row]]\nid = 7\nkind = 'monster'\nnation = 2\n",
        ),
        ("tables/npc_combat.toml", "[[row]]\nid = 7\nexperience = 500\n"),
    ]);
    if let Some(hud) = hud {
        files.insert("profile/hud.toml", hud);
    }
    build_synthetic_release(ReleaseOverrides {
        replace_assets: BTreeMap::from([("zones/synthetic.cszone", zone.to_bytes().unwrap())]),
        extra_files: files,
        ..Default::default()
    })
}

async fn enter(server: &Server, tls: &BotTls, name: &str, id: CharId) -> (Bot, ZoneEntry, EntityId) {
    timeout(WAIT, async {
        let mut login = begin(server.login_addr().unwrap(), tls.clone()).await;
        login.login(name, PASSWORD).await.unwrap().unwrap();
        let ticket = login.select_server(1).await.unwrap();
        let mut world = connect(server.world_addr(1).unwrap(), tls.clone()).await;
        world
            .hello(Hello {
                role: Role::World,
                ..hello()
            })
            .await
            .unwrap()
            .unwrap();
        world.ticket(&ticket.ticket).await.unwrap();
        let enter = world.select_character(id.0).await.unwrap();
        let zone = world.zone_ready(enter.zone).await.unwrap();
        (world, zone, enter.entity)
    })
    .await
    .unwrap()
}

async fn receive<T>(bot: &mut Bot, find: impl Fn(ServerMessage) -> Option<T>) -> T {
    timeout(WAIT, async {
        loop {
            if let Some(value) = find(bot.recv().await.unwrap()) {
                return value;
            }
        }
    })
    .await
    .unwrap()
}

async fn no_matching(bot: &mut Bot, predicate: impl Fn(ServerMessage) -> bool) {
    session_barrier(bot, |message| predicate(message.clone())).await;
}

fn chat(bot: &Bot, channel: ChatChannel, to: Option<&str>, text: &str) {
    bot.send_chat(ChatSend {
        channel,
        to: to.map(str::to_owned),
        text: text.to_owned(),
    })
    .unwrap();
}

async fn chat_received(bot: &mut Bot) -> ChatReceive {
    receive(bot, |message| match message {
        ServerMessage::ChatReceive(line) => Some(Ok(line)),
        ServerMessage::ChatFail(fail) => Some(Err(fail.reason)),
        _ => None,
    })
    .await
    .unwrap()
}

async fn chat_failed(bot: &mut Bot, expected: ChatFailReason) {
    let reason = receive(bot, |message| match message {
        ServerMessage::ChatFail(fail) => Some(Ok(fail.reason)),
        ServerMessage::ChatReceive(line) => Some(Err(line)),
        _ => None,
    })
    .await
    .unwrap();
    assert_eq!(reason, expected);
}

fn chat_message(message: ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::ChatReceive(_) | ServerMessage::ChatFail(_)
    )
}

async fn audience(bots: &mut [Bot], expected: &[usize], channel: ChatChannel, text: &str) {
    for (index, bot) in bots.iter_mut().enumerate() {
        if expected.contains(&index) {
            let line = chat_received(bot).await;
            assert_eq!((line.channel, line.text.as_str()), (channel, text));
            assert_eq!(line.from, "Speaker");
            let sender = line.sender.unwrap();
            assert_eq!((sender.nation, sender.gm), (1, true));
        }
        no_matching(bot, chat_message).await;
    }
}

const CHAT_ZONE: &str = "say_range = 0.0\nshout_scope = 'zone'\nshout_mp_percent = 67\nmax_bytes = 20\n";
const CHAT_INTEREST: &str =
    "say_range = 32.0\nshout_scope = 'interest'\nshout_mp_percent = 67\nmax_bytes = 20\n";

#[tokio::test]
async fn t_wld_05_chat_routes_and_cleans_in_both_profiles() {
    use ChatChannel::*;
    use GmLevel::{GameMaster, Player as Regular};

    for (values, say, shout) in [
        (CHAT_ZONE, &[0, 1, 2][..], &[0, 1, 2, 3][..]),
        (CHAT_INTEREST, &[0, 1][..], &[0, 1, 2][..]),
    ] {
        let release = release(Some(("chat", values)));
        let (_work, _, config, tls) = fixture_with_toml(
            &release,
            &format!(
                "[limits]\n{ACCOUNT_LIMITS}chat_burst = 32\nchat_rate = 32\nrate_gm_burst = 32\n[script]\ntime_limit_ms = 100\n"
            ),
        );
        let players = [
            Player::new("Speaker", GameMaster),
            Player {
                position: [18.0, 0.0, 4.0],
                ..Player::new("Nearby", Regular)
            },
            Player {
                position: [10.0, 40.0, 4.0],
                nation: 2,
                ..Player::new("Border", Regular)
            },
            Player {
                position: [92.0, 0.0, 112.0],
                ..Player::new("Faraway", Regular)
            },
            Player {
                zone: 2,
                ..Player::new("Elsewhere", Regular)
            },
        ];
        let ids = setup(&config, &players);
        let server = Server::start(config).await.unwrap();
        let mut bots = Vec::new();
        for (player, id) in players.iter().zip(ids) {
            bots.push(enter(&server, &tls, player.name, id).await.0);
        }
        chat(&bots[0], Say, None, "Cafe\u{301}\r\n\u{7}");
        audience(&mut bots, say, Say, "Café").await;
        chat(&bots[0], Shout, None, "first shout");
        let stats = receive(&mut bots[0], |message| match message {
            ServerMessage::SelfStats(stats) => Some(stats),
            _ => None,
        })
        .await;
        assert_eq!((stats.mp, stats.mp_max), (17, 51));
        audience(&mut bots, shout, Shout, "first shout").await;
        chat(&bots[0], Shout, None, "unpaid shout");
        audience(&mut bots, &[], Shout, "unpaid shout").await;

        chat(&bots[0], Nation, None, "nation");
        audience(&mut bots, &[0, 1, 3, 4], Nation, "nation").await;
        chat(&bots[0], Gm, None, "GM");
        audience(&mut bots, &[0, 1, 2, 3, 4], Gm, "GM").await;
        chat(&bots[1], Gm, None, "unprivileged");
        chat_failed(&mut bots[1], ChatFailReason::NoChannel).await;

        chat(&bots[0], Whisper, Some("eLSEwHERE"), "whisper");
        let echo = chat_received(&mut bots[0]).await;
        let delivery = chat_received(&mut bots[4]).await;
        assert_eq!(echo.to.as_deref(), Some("Elsewhere"));
        assert_eq!(delivery.to, None);
        assert_eq!(delivery.text, echo.text);
        assert_eq!(delivery.sender, echo.sender);
        audience(&mut bots, &[], Whisper, "whisper").await;
        chat(&bots[0], Whisper, Some("Offline"), "offline");
        chat_failed(&mut bots[0], ChatFailReason::NoSuchPlayer).await;

        bots[4].whisper_block(true).unwrap();
        chat(&bots[4], Whisper, Some("Offline"), "barrier");
        chat_failed(&mut bots[4], ChatFailReason::NoSuchPlayer).await;
        chat(&bots[1], Whisper, Some("Elsewhere"), "blocked");
        chat_failed(&mut bots[1], ChatFailReason::Blocked).await;
        chat(&bots[0], Whisper, Some("Elsewhere"), "GM bypass");
        assert_eq!(chat_received(&mut bots[4]).await.text, "GM bypass");
        assert_eq!(chat_received(&mut bots[0]).await.text, "GM bypass");

        for channel in [Party, Clan, Alliance, Command] {
            chat(&bots[0], channel, None, "unavailable");
            chat_failed(&mut bots[0], ChatFailReason::NoChannel).await;
        }
        chat(&bots[0], Stall, None, "unavailable");
        audience(&mut bots, &[], Stall, "unavailable").await;
        chat(&bots[0], Say, None, &"é".repeat(11));
        chat_failed(&mut bots[0], ChatFailReason::TooLong).await;
        chat(&bots[0], Say, None, "\n\u{1}");
        audience(&mut bots, &[], Say, "").await;
        server.shutdown().await.unwrap();
    }
}

async fn gm(bot: &mut Bot, line: &str) -> GmResult {
    bot.gm_command(line).unwrap();
    receive(bot, |message| match message {
        ServerMessage::GmResult(result) => Some(result),
        _ => None,
    })
    .await
}

fn ok(result: GmResult) -> String {
    assert!(result.ok, "{result:?}");
    result.text
}

#[tokio::test]
async fn t_lim_02_chat_duplicate_bucket_and_mute() {
    use ChatChannel::Say;
    use GmLevel::{GameMaster, Player as Regular};

    let release = release(None);
    let (_work, _, config, tls) = fixture_with_toml(&release, &format!("[limits]\n{ACCOUNT_LIMITS}"));
    let ids = setup(
        &config,
        &[
            Player::new("Speaker", Regular),
            Player::new("Moderator", GameMaster),
        ],
    );
    let server = Server::start(config).await.unwrap();
    let (mut player, _, _) = enter(&server, &tls, "Speaker", ids[0]).await;
    let (mut moderator, _, _) = enter(&server, &tls, "Moderator", ids[1]).await;

    chat(&player, Say, None, "original");
    assert_eq!(chat_received(&mut player).await.text, "original");
    for text in ["another", "original"] {
        chat(&player, Say, None, text);
    }
    assert_eq!(chat_received(&mut player).await.text, "another");
    chat_failed(&mut player, ChatFailReason::RateLimited).await;

    for _ in 0..8 {
        chat(&player, Say, None, "original");
    }
    no_matching(&mut player, chat_message).await;
    // LIM-013 permits another rate-limit reply one second after the previous one.
    sleep(Duration::from_secs(1)).await;

    // WhisperBlock consumes the same bucket and never produces a chat reply.
    for _ in 0..8 {
        player.whisper_block(false).unwrap();
    }
    no_matching(&mut player, chat_message).await;
    for _ in 0..7 {
        chat(&player, Say, None, "different text dropped by bucket");
    }
    chat_failed(&mut player, ChatFailReason::RateLimited).await;
    no_matching(&mut player, chat_message).await;

    // The duplicate and bucket-refill windows are part of the behavior under test.
    sleep(Duration::from_secs(3)).await;
    chat(&player, Say, None, "original");
    assert_eq!(chat_received(&mut player).await.text, "original");

    ok(gm(&mut moderator, "mute Speaker 2").await);
    chat(&player, Say, None, "muted");
    chat_failed(&mut player, ChatFailReason::Muted).await;
    let account = server
        .storage()
        .get_account_by_name("Speaker")
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let old_session = server.sessions().unwrap().claim(account.id).await.unwrap_err();
    ok(gm(&mut moderator, "kick Speaker").await);
    terminated(&mut player, DisconnectReason::Kicked).await;
    timeout(WAIT, old_session.wait_finished()).await.unwrap();
    let (mut player, _, _) = enter(&server, &tls, "Speaker", ids[0]).await;
    chat(&player, Say, None, "still muted");
    chat_failed(&mut player, ChatFailReason::Muted).await;
    ok(gm(&mut moderator, "mute Speaker 0").await);
    chat(&player, Say, None, "unmuted");
    assert_eq!(chat_received(&mut player).await.text, "unmuted");
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn lim_011_lim_013_q_1402_chat_keys_set_the_limits_and_zero_turns_them_off() {
    use ChatChannel::Say;
    use GmLevel::Player as Regular;

    let release = release(None);
    // Both limits configured to non-default values: the bucket and the duplicate window follow them,
    // and a refused line is answered.
    let (_work, _, config, tls) = fixture_with_toml(
        &release,
        &format!("[limits]\n{ACCOUNT_LIMITS}chat_rate = 1\nchat_burst = 2\nchat_duplicate_window = \"1s\"\n"),
    );
    assert!(config.chat_bucket);
    assert_eq!(
        (config.limits.rate_chat_per_sec, config.limits.rate_chat_burst),
        (1, 2)
    );
    let ids = setup(&config, &[Player::new("Speaker", Regular)]);
    let server = Server::start(config).await.unwrap();
    let (mut player, _, _) = enter(&server, &tls, "Speaker", ids[0]).await;
    for text in ["first", "second", "third"] {
        chat(&player, Say, None, text);
    }
    // A bucket drop is answered as soon as the connection sees it, possibly before earlier lines.
    assert_eq!(
        chat_outcomes(&mut player, 3).await,
        [
            Ok("first".into()),
            Ok("second".into()),
            Err(ChatFailReason::RateLimited)
        ]
    );
    // The bucket refills (1 per second) and the one-reply-per-second window passes.
    sleep(Duration::from_millis(2_100)).await;
    for _ in 0..2 {
        chat(&player, Say, None, "fourth");
    }
    assert_eq!(chat_received(&mut player).await.text, "fourth");
    chat_failed(&mut player, ChatFailReason::RateLimited).await;
    // A 1 s window, not the 3 s default, ends the duplicate check.
    sleep(Duration::from_millis(1_100)).await;
    chat(&player, Say, None, "fourth");
    assert_eq!(chat_received(&mut player).await.text, "fourth");
    server.shutdown().await.unwrap();

    // Zero turns both off: twelve identical lines at once all go through, unanswered by ChatFail.
    let (_work, _, config, tls) = fixture_with_toml(
        &release,
        &format!("[limits]\n{ACCOUNT_LIMITS}chat_rate = 0\nchat_burst = 1\nchat_duplicate_window = \"0s\"\n"),
    );
    assert!(!config.chat_bucket);
    let ids = setup(&config, &[Player::new("Speaker", Regular)]);
    let server = Server::start(config).await.unwrap();
    let (mut player, _, _) = enter(&server, &tls, "Speaker", ids[0]).await;
    for _ in 0..12 {
        chat(&player, Say, None, "again");
    }
    for _ in 0..12 {
        assert_eq!(chat_received(&mut player).await.text, "again");
    }
    no_matching(&mut player, chat_message).await;
    server.shutdown().await.unwrap();
}

/// The next `count` chat replies, accepted lines first in their order, then the refusals.
async fn chat_outcomes(bot: &mut Bot, count: usize) -> Vec<Result<String, ChatFailReason>> {
    let mut outcomes = Vec::new();
    for _ in 0..count {
        outcomes.push(
            receive(bot, |message| match message {
                ServerMessage::ChatReceive(line) => Some(Ok(line.text)),
                ServerMessage::ChatFail(fail) => Some(Err(fail.reason)),
                _ => None,
            })
            .await,
        );
    }
    outcomes.sort_by_key(Result::is_err);
    outcomes
}

async fn terminated(bot: &mut Bot, reason: DisconnectReason) {
    let error = timeout(WAIT, async {
        loop {
            if let Err(error) = bot.recv().await {
                return error;
            }
        }
    })
    .await
    .unwrap();
    assert!(
        matches!(error, cs_bot::BotError::Disconnected(actual) if actual == reason),
        "{error:?}"
    );
}

async fn gm_and_update<T>(
    bot: &mut Bot,
    line: &str,
    identify: impl Fn(ServerMessage) -> Option<T>,
) -> (GmResult, T) {
    bot.gm_command(line).unwrap();
    timeout(WAIT, async {
        let mut result = None;
        let mut update = None;
        loop {
            match bot.recv().await.unwrap() {
                ServerMessage::GmResult(reply) => {
                    assert!(reply.ok, "{reply:?}");
                    result = Some(reply);
                }
                message => {
                    if let Some(value) = identify(message) {
                        update = Some(value);
                    }
                }
            }
            match (result, update) {
                (Some(reply), Some(value)) => return (reply, value),
                waiting => (result, update) = waiting,
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn t_gm_01_and_t_ses_04_command_levels_effects_and_audit() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_gm_01_and_t_ses_04_command_levels_effects_and_audit"
    )) {
        return;
    }
    let audit = Audit::default();
    let commands = async {
        use GmLevel::{Administrator, GameMaster, Helper, Player as Regular};
        let names = ["Ordinary", "Guide", "Auditor", "Director"];
        let release = gm_release();
        let (_work, _, config, tls) = fixture_with_toml(&release, &format!(
            "[limits]\n{ACCOUNT_LIMITS}rate_gm_burst = 128\nrate_gm_per_sec = 32\n[script]\ntime_limit_ms = 100\n"));
        let ids = setup(&config, &[
            Player::new(names[0], Regular),
            Player::new(names[1], Helper),
            Player::new(names[2], GameMaster),
            Player::new(names[3], Administrator),
            Player::new("Visitor", Regular),
        ]);
        let db = SqliteStorage::open_default(&config.storage.path).unwrap();
        for &id in &ids[..3] {
            let mut state = db.load_character(id).unwrap().unwrap().state;
            state.hp = 10;
            state.mp = 5;
            state.experience = 17;
            db.save_character_state(id, &state).unwrap();
        }
        drop(db);
        let server = Server::start(config).with_subscriber(audit.subscriber("cs_server::gm")).await.unwrap();
        let (mut ordinary, _, _) = enter(&server, &tls, names[0], ids[0]).await;
        let (mut guide, _, _) = enter(&server, &tls, names[1], ids[1]).await;
        let (mut operator, initial, _) = enter(&server, &tls, names[2], ids[2]).await;
        let entity = receive(&mut ordinary, |message| match message {
            ServerMessage::EntitySpawn(spawn) if spawn.name == "Auditor" => Some(spawn.id),
            _ => None,
        }).await;
        let (mut director, _, _) = enter(&server, &tls, names[3], ids[3]).await;
        let higher = receive(&mut operator, |message| match message {
            ServerMessage::EntitySpawn(spawn) if spawn.name == "Director" => Some(spawn.id),
            _ => None,
        }).await;

        let mut expected = Vec::new();
        for (player, bot, lines) in [
            ("Ordinary", &mut ordinary, &["help", "where", "spawn 7", "kill", "heal", "level 2", "stalls"][..]),
            ("Guide", &mut guide, &[
                "goto Auditor", "summon Auditor", "zone 2", "speed 2", "time 12",
                "weather 2", "notice word", "kick Auditor", "mute Auditor 1", "invisible on",
                "spawn 7", "kill", "heal", "level 2", "stall close Auditor",
            ][..]),
            ("Auditor", &mut operator, &["shutdown 0"][..]),
            ("Director", &mut director, &["clockwise"][..]),
        ] {
            for &line in lines {
                let result = gm(bot, line).await;
                assert_eq!(result, GmResult { ok: false, text: "unknown command".into() });
                expected.push((player, line, false));
            }
        }

        for line in ["where Director", "goto Director", "summon Director", "kick Director", "mute Director 1",
            "kill Director", "heal Director", "level 2 Director"] {
            assert_no_player(gm(&mut operator, line).await);
            expected.push(("Auditor", line, false));
        }
        operator.target(Some(higher)).unwrap();
        assert_no_player(gm(&mut operator, "kill").await);
        expected.push(("Auditor", "kill", false));

        assert_eq!(ok(gm(&mut guide, "/help").await), "help, where, mallpoints, inventory, familiar, room, stalls, quests, party, clan info, ranking show");
        assert!(ok(gm(&mut guide, "where").await).contains("Guide: zone 1 at (4.000, 0.000, 4.000)"));
        assert_no_player(gm(&mut guide, "where aUdItOr").await);
        assert!(ok(gm(&mut guide, "where oRdInArY").await).contains("Ordinary: zone 1"));
        expected.extend([("Guide", "/help", true), ("Guide", "where", true), ("Guide", "where aUdItOr", false), ("Guide", "where oRdInArY", true)]);

        let list = ok(gm(&mut director, "help").await);
        assert_eq!(list, "help, where, goto, summon, zone, spawn, kill, heal, hold, unhold, immortal, weaken, level, exp, skillpoints, statpoints, skillreset, statreset, status, unstatus, cooldowns, cast, class, speed, equip, give, take, money, mallpoints, mallgive, inventory, durability, state, droptest, drop, itemlog, familiar, familiarlevel, familiarfeed, familiarmake, castle, room, companiondismiss, showcase, fortune, sealed, stalls, stall, time, clock, bind, schedule, var, worldvar, event, release, quests, quest, questcount, party, partykick, partydisband, weather, notice, kick, mute, ban, unban, invisible, shutdown, clan info, clan rename, clan chief, clan duty, clan add, clan remove, clan tier, clan points, clan notice, clan symbol, clan disband, clan restore, alliance dissolve, clanwar end, ranking compute, ranking show, rename, mail send, mail list, room close, namehistory, mutes, detained, reports, report close");
        expected.push(("Director", "help", true));

        let (_, teleport) = gm_and_update(&mut operator, "goto 1 17 19", |message| match message {
            ServerMessage::Teleport(value) => Some(value), _ => None
        }).await;
        assert_eq!(teleport.position, [17.0, 0.25, 19.0]);
        assert_eq!(teleport.heading, 0.75);
        for (line, reason) in [
            ("goto 50 10 10", "not hosted"), ("goto 1 999 10", "outside the terrain"),
            ("goto 1 NaN 10", "invalid position"), ("where Missing", "no such player"),
            ("summon Missing", "no such player"), ("speed 11", "0.1–10"),
            ("time 24", "[0, 24)"), ("weather 2 101", "0–100"),
            ("weather 99", "unknown weather preset"), ("mute Guide -1", "invalid mute duration"),
            ("invisible perhaps", "invalid command arguments"), ("", "unknown command")
        ] {
            let result = gm(&mut operator, line).await;
            assert!(!result.ok && result.text.contains(reason), "{line:?}: {result:?}");
            expected.push(("Auditor", line, false));
        }
        expected.push(("Auditor", "goto 1 17 19", true));

        assert_eq!(initial.stats.unwrap().stats.iter().find(|stat| stat.id == 19).unwrap().value, 40);
        for (line, speed) in [("speed 2.5", 100), ("speed 1", 40)] {
            let (_, stats) = gm_and_update(&mut operator, line, |message| match message {
                ServerMessage::SelfStats(value) => Some(value), _ => None
            }).await;
            assert_eq!(stats.stats.iter().find(|stat| stat.id == 19).unwrap().value, speed);
            expected.push(("Auditor", line, true));
        }

        ok(gm(&mut operator, "invisible on").await);
        let despawn = receive(&mut ordinary, |message| match message {
            ServerMessage::EntityDespawn(value) if value.id == entity => Some(value), _ => None
        }).await;
        assert_eq!(despawn.reason, EntityDespawnReason::Left);
        no_matching(&mut guide, |message| matches!(message, ServerMessage::EntityDespawn(value) if value.id == entity)).await;
        let (mut visitor, entry, _) = enter(&server, &tls, "Visitor", ids[4]).await;
        assert!(!entry.entities.iter().any(|spawn| spawn.id == entity));
        ok(gm(&mut operator, "invisible off").await);
        receive(&mut ordinary, |message| match message {
            ServerMessage::EntitySpawn(value) if value.id == entity => Some(value), _ => None
        }).await;
        expected.extend([("Auditor", "invisible on", true), ("Auditor", "invisible off", true)]);

        for (line, reason) in [
            ("spawn 7 0", "spawn count must be in 1–100"),
            ("spawn 7 101", "spawn count must be in 1–100"),
            ("spawn 42", "unknown NPC template"),
            ("level 0", "level must be in 1–2"),
            ("level 3", "level must be in 1–2"),
        ] {
            assert_eq!(gm(&mut operator, line).await, GmResult { ok: false, text: reason.into() });
            expected.push(("Auditor", line, false));
        }
        let self_stats = |message| match message {
            ServerMessage::SelfStats(stats) => Some(stats),
            _ => None,
        };
        let (_, healed) = gm_and_update(&mut operator, "heal", self_stats).await;
        assert_eq!((healed.hp, healed.mp, healed.experience), (100, 51, 17));
        let (_, leveled) = gm_and_update(&mut operator, "level 2", self_stats).await;
        assert_eq!((leveled.hp, leveled.hp_max, leveled.mp, leveled.mp_max, leveled.experience),
            (110, 110, 56, 56, 0));
        // Raising from 1 to 2 applies `level_rewards` once (Q-1578): 11 stat and 12 skill points.
        let pool = |id| leveled.stats.iter().find(|stat| stat.id == id).map(|stat| stat.value);
        assert_eq!((pool(30), pool(31)), (Some(11), Some(12)));
        expected.extend([("Auditor", "heal", true), ("Auditor", "level 2", true)]);

        let gm_spawn = |message| match message {
            ServerMessage::EntitySpawn(spawn) if spawn.template == 7 => Some(spawn),
            _ => None,
        };
        ok(gm(&mut operator, "spawn 7 2").await);
        let a = receive(&mut guide, gm_spawn).await;
        let b = receive(&mut guide, gm_spawn).await;
        assert_eq!(a.position, b.position);
        assert_ne!(a.heading, b.heading);
        operator.target(Some(a.id)).unwrap();
        let (_, death) = gm_and_update(&mut operator, "kill", |message| match message {
            ServerMessage::Death(death) if death.id == a.id => Some(death),
            _ => None,
        }).await;
        assert_eq!(death.killer, Some(entity));
        operator.target_hp(a.id).unwrap();
        assert_eq!(timeout(WAIT, operator.target_hp_reply()).await.unwrap().unwrap().hp, 0);
        no_matching(&mut operator, |message| matches!(message, ServerMessage::AttackResult(_)
            | ServerMessage::ExperienceBonus(_) | ServerMessage::SelfStats(_))).await;
        expected.extend([("Auditor", "spawn 7 2", true), ("Auditor", "kill", true)]);

        let (_, time) = gm_and_update(&mut operator, "time 7.5", time_message).await;
        assert_eq!(time.time, 27_000);
        let (_, weather) = gm_and_update(&mut operator, "weather 3", time_message).await;
        assert_eq!((weather.weather, weather.intensity), (3, 100));
        expected.extend([("Auditor", "time 7.5", true), ("Auditor", "weather 3", true)]);

        let notice = |message| match message {
            ServerMessage::Notice(value) => Some(value), _ => None,
        };
        let (_, own_notice) = gm_and_update(&mut operator, "notice watch the gates", notice).await;
        assert_eq!(own_notice.kind, "gm");
        assert_eq!(own_notice.literal.as_deref(), Some("watch the gates"));
        for observer in [&mut ordinary, &mut guide, &mut director, &mut visitor] {
            assert_eq!(receive(observer, notice).await, own_notice);
        }
        expected.push(("Auditor", "notice watch the gates", true));

        ok(gm(&mut operator, "zone 2").await);
        let change = zone_change(&mut operator).await;
        assert_eq!(change.zone, 2);
        // No arrival row: the zone's start, on the ground beneath it as WLD-097 places it (Q-2335).
        assert_eq!(change.position, [16.0, 0.25, 16.0]);
        operator.zone_ready(2).await.unwrap();
        ok(gm(&mut operator, "goto Guide").await);
        assert_eq!(zone_change(&mut operator).await.zone, 1);
        operator.zone_ready(1).await.unwrap();
        ok(gm(&mut operator, "goto 2 22 23").await);
        assert_eq!(zone_change(&mut operator).await.zone, 2);
        operator.zone_ready(2).await.unwrap();
        ok(gm(&mut operator, "summon Guide").await);
        assert_eq!(zone_change(&mut guide).await.zone, 2);
        guide.zone_ready(2).await.unwrap();
        expected.extend([("Auditor", "zone 2", true), ("Auditor", "goto Guide", true),
            ("Auditor", "goto 2 22 23", true), ("Auditor", "summon Guide", true)]);

        assert_no_player(gm(&mut operator, "kill Ordinary").await);
        ok(gm(&mut operator, "heal Ordinary").await);
        let healed = receive(&mut ordinary, |message| self_stats(message).filter(|stats| stats.hp == stats.hp_max)).await;
        assert_eq!((healed.hp, healed.mp), (100, 51));
        expected.extend([("Auditor", "kill Ordinary", false), ("Auditor", "heal Ordinary", true)]);

        ok(gm(&mut operator, "mute Guide 2").await);
        chat(&guide, ChatChannel::Say, None, "muted");
        chat_failed(&mut guide, ChatFailReason::Muted).await;
        ok(gm(&mut operator, "kill Guide").await);
        let stats = receive(&mut guide, |message| self_stats(message).filter(|stats| stats.hp == 0)).await;
        assert_eq!((stats.hp_source, stats.experience), (Some(entity), 14));
        expected.push(("Auditor", "kill Guide", true));
        ok(gm(&mut operator, "kick Guide").await);
        terminated(&mut guide, DisconnectReason::Kicked).await;
        expected.extend([("Auditor", "mute Guide 2", true), ("Auditor", "kick Guide", true)]);
        let running = tokio::spawn(server.run_until(std::future::pending()));
        let (_, warning) = gm_and_update(&mut director, "/shutdown 1", |message| match message {
            ServerMessage::Notice(notice) if notice.kind == "system" => Some(notice),
            _ => None,
        }).await;
        assert_eq!(warning.text.as_deref(), Some("server.shutdown_countdown"));
        assert_eq!(warning.args, ["1"]);
        terminated(&mut director, DisconnectReason::Shutdown).await;
        timeout(WAIT, running).await.unwrap().unwrap().unwrap();
        expected.push(("Director", "/shutdown 1", true));
        expected
    }.await;

    let guard = audit.0.lock().unwrap();
    let text = std::str::from_utf8(&guard).unwrap();
    let lines: Vec<_> = text
        .lines()
        .filter(|line| {
            line.contains("GM command")
                && !line.contains(BARRIER_COMMAND)
                && ["Ordinary", "Guide", "Auditor", "Director"]
                    .iter()
                    .any(|caller| line.contains(&format!("character={caller} ")))
        })
        .collect();
    assert!(
        lines.iter().any(|line| line.contains("command=\"kick Director\"")
            && line.contains("target GM level 3 exceeds caller GM level 2")),
        "{text}"
    );
    assert_eq!(lines.len(), commands.len(), "{text}");
    for (caller, command, passed) in commands {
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

async fn zone_change(bot: &mut Bot) -> cs_bot::proto::ZoneChange {
    receive(bot, |message| match message {
        ServerMessage::ZoneChange(value) => Some(value),
        _ => None,
    })
    .await
}

fn time_message(message: ServerMessage) -> Option<TimeOfDay> {
    match message {
        ServerMessage::TimeOfDay(value) => Some(value),
        _ => None,
    }
}

const ZONE_WEATHER: &str = r#"
format = 1
start = { position = [4.0, 0.0, 4.0], heading = 0.0 }

[weather]
presets = [{ id = 3, weight = 1, intensity = [37, 37] }]
interval = [4.0, 4.0]
"#;

#[tokio::test]
async fn wld_041_zone_weather_clock_messages_and_restart() {
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("time", "scale = 30.0\n")),
        extra_files: BTreeMap::from([("zones/synthetic.cszsrv", ZONE_WEATHER)]),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture_with_toml(&release, &format!("[limits]\n{ACCOUNT_LIMITS}"));
    let id = setup(&config, &[Player::new("Operator", GmLevel::GameMaster)])[0];
    let starting = Instant::now();
    let server = Server::start(config.clone()).await.unwrap();
    let (mut bot, entry, _) = enter(&server, &tls, "Operator", id).await;
    let start = entry.time.unwrap();
    assert_eq!(
        (start.year, start.month, start.day, start.weather, start.intensity),
        (1, 1, 1, 3, 37)
    );
    assert!(f64::from(start.time) <= 30.0 * starting.elapsed().as_secs_f64());
    assert!(timeout(QUIET, receive(&mut bot, time_message)).await.is_err());

    let (_, override_weather) = gm_and_update(&mut bot, "weather 2 55", time_message).await;
    assert_eq!((override_weather.weather, override_weather.intensity), (2, 55));
    let rolled = receive(&mut bot, time_message).await;
    assert_eq!((rolled.weather, rolled.intensity), (3, 37));
    assert!(rolled.time > start.time);

    let changing = Instant::now();
    let check_set_time = |time: TimeOfDay| {
        assert!(
            time.time >= 45_000 && f64::from(time.time) <= 45_000.0 + 30.0 * changing.elapsed().as_secs_f64()
        );
    };
    let (_, set) = gm_and_update(&mut bot, "time 12.5", time_message).await;
    check_set_time(set);
    ok(gm(&mut bot, "zone 2").await);
    assert_eq!(zone_change(&mut bot).await.zone, 2);
    let before = bot.zone_ready(2).await.unwrap().time.unwrap();
    assert_eq!((before.weather, before.intensity), (1, 0));
    check_set_time(before);
    server.shutdown().await.unwrap();

    use cs_storage::world::{WorldRequest, WorldResponse};
    let WorldResponse::State(Some(saved)) = SqliteStorage::open_default(&config.storage.path)
        .unwrap()
        .world_request(&WorldRequest::ReadState("world.1.clock".into()))
        .unwrap()
    else {
        panic!("missing clock checkpoint");
    };
    let saved: serde_json::Value = serde_json::from_str(&saved).unwrap();
    let saved_time = saved["time"].as_f64().unwrap();
    sleep(Duration::from_millis(400)).await;
    let starting = Instant::now();
    let server = Server::start(config).await.unwrap();
    let (_, entry, _) = enter(&server, &tls, "Operator", id).await;
    let restored = entry.time.unwrap();
    let maximum = saved_time + 30.0 * starting.elapsed().as_secs_f64() + 1.0;
    assert_eq!(
        (restored.year, restored.month, restored.day, restored.weather),
        (1, 1, 1, 1)
    );
    assert!(restored.time >= saved_time.floor() as u32 && f64::from(restored.time) <= maximum);
    server.shutdown().await.unwrap();
}

const WORLD_WEATHER: &str = r#"
format = 1
[weather]
presets = [
    { id = 1, weight = 0, intensity = [99, 99] },
    { id = 3, weight = 2, intensity = [25, 25] },
    { id = 3, weight = 7, intensity = [85, 85] },
]
interval = [300, 300]
"#;

const THIRD_ZONE: &str = r#"
[[row]]
id = 3
name = "zone.synthetic_third.name"
label = "zone.synthetic_third.label"
zone = "zones/synthetic.cszone"
environment = "environment/synthetic.csenv"
server = "zones/synthetic-second.cszsrv"
"#;

#[tokio::test]
async fn wld_041_world_weather_game_hour_lock_and_checkpoint() {
    let zones = include_str!("../../../cs-testdata/fixtures/world/zones.toml");
    let release = build_synthetic_release(ReleaseOverrides {
        zone_rows: Some(format!("{zones}\nweather_lock = 2\n{THIRD_ZONE}")),
        extra_files: BTreeMap::from([
            ("profile/profile.toml", WEATHER_MANIFEST),
            ("profile/time.toml", "scale = 1.0\n"),
            ("profile/weather.toml", "scope = 'world'\ntiming = 'game_hour'\n"),
            ("profile/world/weather.toml", WORLD_WEATHER),
        ]),
        ..Default::default()
    });
    let (_work, _, mut config, tls) = fixture_with_toml(&release, &format!("[limits]\n{ACCOUNT_LIMITS}"));
    config.worlds[0].simulation_seed = Some(14);
    let ids = setup(
        &config,
        &[
            Player::new("Operator", GmLevel::GameMaster),
            Player {
                zone: 2,
                ..Player::new("Locked", GmLevel::Player)
            },
            Player {
                zone: 3,
                ..Player::new("Outside", GmLevel::Player)
            },
        ],
    );
    let server = Server::start(config.clone()).await.unwrap();
    let (mut bot, entry, _) = enter(&server, &tls, "Operator", ids[0]).await;
    let (mut locked, locked_entry, locked_id) = enter(&server, &tls, "Locked", ids[1]).await;
    let (mut outside, outside_entry, _) = enter(&server, &tls, "Outside", ids[2]).await;
    let initial = entry.time.unwrap();
    let outside_initial = outside_entry.time.unwrap();
    assert_eq!(initial.weather, 3);
    assert!([25, 85].contains(&initial.intensity));
    assert_eq!(
        (outside_initial.weather, outside_initial.intensity),
        (3, initial.intensity)
    );
    assert_eq!(locked_entry.time.unwrap().weather, 2);

    let (_, weather) = gm_and_update(&mut bot, "weather 1 75", time_message).await;
    assert_eq!((weather.weather, weather.intensity), (1, 75));
    let other = receive(&mut outside, time_message).await;
    assert_eq!((other.weather, other.intensity), (1, 75));
    let is_time = |message: &ServerMessage| matches!(message, ServerMessage::TimeOfDay(_));
    zone_barrier(&mut locked, locked_id, is_time).await;

    // The manual-tick hook freezes the world clock. Approach the boundary with GM time
    // and let the running clock cross it while the clients wait for the roll.
    ok(gm(&mut bot, "time 0.998").await);
    let clock_set = receive(&mut locked, time_message).await;
    assert_eq!(clock_set.weather, 2);
    let rolled = receive(&mut bot, |message| {
        time_message(message).filter(|time| time.time >= 3600)
    })
    .await;
    assert_eq!(rolled.weather, 3);
    assert!([25, 85].contains(&rolled.intensity));
    let other = receive(&mut outside, |message| {
        time_message(message).filter(|time| time.time >= 3600)
    })
    .await;
    assert_eq!((other.weather, other.intensity), (3, rolled.intensity));
    zone_barrier(&mut locked, locked_id, is_time).await;

    // A GM time set also checkpoints, so require the rolled state in storage during play.
    clock_checkpoint(&server, |saved| {
        saved["time"].as_f64().unwrap() >= 3600.0 && saved["world"]["preset"] == 3
    })
    .await;
    let _ = gm_and_update(&mut bot, "time 12", time_message).await;
    let (_, override_weather) = gm_and_update(&mut bot, "weather 1 84", time_message).await;
    assert_eq!(override_weather.intensity, 84);
    server.shutdown().await.unwrap();
    #[cfg(feature = "test-hooks")]
    let config = cs_server::config::ServerConfig {
        manual_zone_ticks_for_test: true,
        ..config
    };
    let server = Server::start(config).await.unwrap();
    let (_, entry, _) = enter(&server, &tls, "Operator", ids[0]).await;
    let restored = entry.time.unwrap();
    assert_eq!((restored.weather, restored.intensity), (1, 84));
    server.shutdown().await.unwrap();
}

/// `WORLD_WEATHER` without its `interval` line (NQS-112, Q-1530).
fn world_weather_without_interval() -> String {
    let weather = WORLD_WEATHER.replace("interval = [300, 300]\n", "");
    assert_ne!(weather, WORLD_WEATHER);
    weather
}

fn world_weather_release(timing: &str, weather: &str) -> BuiltRelease {
    let profile_weather = format!("scope = 'world'\ntiming = '{timing}'\n");
    build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            ("profile/profile.toml", WEATHER_MANIFEST),
            ("profile/time.toml", "scale = 1.0\n"),
            ("profile/weather.toml", profile_weather.as_str()),
            ("profile/world/weather.toml", weather),
        ]),
        ..Default::default()
    })
}

#[tokio::test]
async fn nqs_112_game_hour_world_weather_without_interval_rolls_on_the_hour() {
    let release = world_weather_release("game_hour", &world_weather_without_interval());
    let (_work, _, mut config, tls) = fixture_with_toml(&release, &format!("[limits]\n{ACCOUNT_LIMITS}"));
    config.worlds[0].simulation_seed = Some(14);
    let id = setup(&config, &[Player::new("Operator", GmLevel::GameMaster)])[0];
    let server = Server::start(config).await.unwrap();
    let (mut bot, entry, _) = enter(&server, &tls, "Operator", id).await;
    let initial = entry.time.unwrap();
    assert_eq!(initial.weather, 3);
    assert!([25, 85].contains(&initial.intensity));

    // Preset 1 has weight 0, so only the game-hour roll can move the weather off the GM's preset.
    let (_, weather) = gm_and_update(&mut bot, "weather 1 75", time_message).await;
    assert_eq!((weather.weather, weather.intensity), (1, 75));
    ok(gm(&mut bot, "time 0.998").await);
    let rolled = receive(&mut bot, |message| {
        time_message(message).filter(|time| time.time >= 3600)
    })
    .await;
    assert_eq!(rolled.weather, 3);
    assert!([25, 85].contains(&rolled.intensity));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn nqs_112_interval_timing_refuses_world_weather_without_interval() {
    let release = world_weather_release("interval", &world_weather_without_interval());
    let (_work, _, config, _) = fixture_with_toml(&release, &format!("[limits]\n{ACCOUNT_LIMITS}"));
    let error = Server::start(config).await.unwrap_err().to_string();
    assert!(
        error.contains(
            "profile/world/weather.toml: weather.interval is required when weather.timing = interval"
        ),
        "{error}"
    );
}

async fn clock_checkpoint(server: &Server, ready: impl Fn(&serde_json::Value) -> bool) -> serde_json::Value {
    timeout(WAIT, async {
        loop {
            use cs_storage::world::{WorldRequest, WorldResponse};
            if let WorldResponse::State(Some(value)) = server
                .storage()
                .world_request(WorldRequest::ReadState("world.1.clock".into()))
                .unwrap()
                .await
                .unwrap()
            {
                let saved = serde_json::from_str(&value).unwrap();
                if ready(&saved) {
                    return saved;
                }
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("world clock checkpoint was not stored during play")
}

fn assert_no_player(result: GmResult) {
    assert_eq!(
        result,
        GmResult {
            ok: false,
            text: "no such player".into()
        }
    );
}

#[tokio::test]
async fn wld_040_gm_002_invisible_chat_and_lookup_respect_visibility() {
    use ChatChannel::*;
    let release = release(None);
    let (_work, _, config, tls) = fixture_with_toml(
        &release,
        &format!("[limits]\n{ACCOUNT_LIMITS}chat_burst = 32\nrate_gm_burst = 32\n"),
    );
    let ids = setup(
        &config,
        &[
            Player::new("Hidden", GmLevel::Administrator),
            Player::new("Search", GmLevel::GameMaster),
            Player::new("Watcher", GmLevel::Player),
            Player::new("Helper", GmLevel::Helper),
        ],
    );
    let server = Server::start(config).await.unwrap();
    let (mut watcher, _, _) = enter(&server, &tls, "Watcher", ids[2]).await;
    let (mut hidden, _, _) = enter(&server, &tls, "Hidden", ids[0]).await;
    let (mut search, _, _) = enter(&server, &tls, "Search", ids[1]).await;
    let (mut helper, _, _) = enter(&server, &tls, "Helper", ids[3]).await;
    let entity = receive(&mut watcher, |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.name == "Hidden" => Some(spawn.id),
        _ => None,
    })
    .await;
    ok(gm(&mut hidden, "invisible on").await);
    receive(&mut watcher, |message| match message {
        ServerMessage::EntityDespawn(value) if value.id == entity => Some(value),
        _ => None,
    })
    .await;
    assert_eq!(server.status().unwrap().worlds[0].characters, 4);

    for channel in [Say, Shout, Nation, Gm] {
        chat(&hidden, channel, None, "anonymous entity");
        assert_eq!(chat_received(&mut watcher).await.from_id, None);
        assert_eq!(chat_received(&mut search).await.from_id, Some(entity));
        assert_eq!(chat_received(&mut helper).await.from_id, Some(entity));
        assert_eq!(chat_received(&mut hidden).await.from_id, Some(entity));
    }

    chat(&hidden, Whisper, Some("Watcher"), "outbound whisper");
    assert_eq!(chat_received(&mut watcher).await.from_id, None);
    assert_eq!(chat_received(&mut hidden).await.to.as_deref(), Some("Watcher"));
    chat(&search, Whisper, Some("Hidden"), "incoming staff whisper");
    assert_eq!(chat_received(&mut search).await.to.as_deref(), Some("Hidden"));
    assert_eq!(chat_received(&mut hidden).await.from, "Search");
    chat(&watcher, Whisper, Some("Hidden"), "incoming player whisper");
    chat_failed(&mut watcher, ChatFailReason::NoSuchPlayer).await;
    no_matching(&mut hidden, chat_message).await;
    assert_no_player(gm(&mut search, "where Hidden").await);
    assert_no_player(gm(&mut search, "goto Hidden").await);

    chat(&helper, Say, None, "helper message");
    assert!(!chat_received(&mut watcher).await.sender.unwrap().gm);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn wld_040_gm_002_ses_021_loading_character_can_be_targeted() {
    use ChatChannel::*;
    let release = release(None);
    let (_work, _, config, tls) = fixture_with_toml(
        &release,
        &format!("[limits]\n{ACCOUNT_LIMITS}chat_burst = 32\nrate_gm_burst = 32\n"),
    );
    let ids = setup(
        &config,
        &[
            Player::new("Wayfarer", GmLevel::GameMaster),
            Player::new("Caller", GmLevel::Administrator),
        ],
    );
    let server = Server::start(config).await.unwrap();
    let (mut traveller, _, _) = enter(&server, &tls, "Wayfarer", ids[0]).await;
    let (mut caller, _, _) = enter(&server, &tls, "Caller", ids[1]).await;

    ok(gm(&mut traveller, "zone 2").await);
    let destination = zone_change(&mut traveller).await;
    assert_eq!(destination.zone, 2);
    assert!(ok(gm(&mut caller, "where Wayfarer").await).contains("zone 2"));
    ok(gm(&mut caller, "goto Wayfarer").await);
    let following = zone_change(&mut caller).await;
    assert_eq!((following.zone, following.position), (2, destination.position));
    caller.zone_ready(2).await.unwrap();
    ok(gm(&mut caller, "zone 1").await);
    assert_eq!(zone_change(&mut caller).await.zone, 1);
    caller.zone_ready(1).await.unwrap();

    chat(&caller, Whisper, Some("Wayfarer"), "queued whisper");
    assert_eq!(chat_received(&mut caller).await.to.as_deref(), Some("Wayfarer"));
    for channel in [Nation, Gm] {
        chat(&caller, channel, None, "broadcast during load");
        assert_eq!(chat_received(&mut caller).await.channel, channel);
    }
    ok(gm(&mut caller, "notice broadcast during load").await);
    ok(gm(&mut caller, "mute Wayfarer 1").await);
    assert!(ok(gm(&mut caller, "summon Wayfarer").await).contains("queued"));
    // In-world requests are discarded during transfer, so there is no session reply to use here.
    assert!(
        timeout(QUIET, async {
            loop {
                let message = traveller.recv().await.unwrap();
                assert!(
                    !chat_message(message.clone()) && !matches!(message, ServerMessage::Notice(_)),
                    "{message:?}"
                );
            }
        })
        .await
        .is_err()
    );

    traveller.zone_ready(2).await.unwrap();
    let line = chat_received(&mut traveller).await;
    assert_eq!(line.text, "queued whisper");
    assert_eq!(line.from_id, None);
    assert_eq!(zone_change(&mut traveller).await.zone, 1);
    traveller.zone_ready(1).await.unwrap();
    no_matching(&mut traveller, |message| {
        chat_message(message.clone()) || matches!(message, ServerMessage::Notice(_))
    })
    .await;
    chat(&traveller, Say, None, "still muted");
    chat_failed(&mut traveller, ChatFailReason::Muted).await;

    ok(gm(&mut traveller, "zone 2").await);
    assert_eq!(zone_change(&mut traveller).await.zone, 2);
    ok(gm(&mut caller, "kick Wayfarer").await);
    terminated(&mut traveller, DisconnectReason::Kicked).await;
    server.shutdown().await.unwrap();
}

#[cfg(unix)]
pub(super) async fn set_live_gm(server: &Server, name: &str, level: GmLevel) {
    use cs_server::ops::{client, protocol::Request};
    let socket = server.config().server.status_socket.clone().unwrap();
    let request = Request::AccountSetGm {
        name: name.into(),
        level: level.as_u8(),
    };
    let response = tokio::task::spawn_blocking(move || client::send(&socket, &request, WAIT, WAIT))
        .await
        .unwrap()
        .unwrap();
    assert!(response.ok, "{response:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn gm_002_acc_007_demotion_clears_overrides_before_and_during_transfer() {
    use ChatChannel::Shout;
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("chat", "shout_mp_percent = 50\n")),
        extra_files: BTreeMap::from([
            ("profile/rules/derive_stats.luau", DERIVE),
            // Keep the shout's MP cost observable across transfers, even when a regen tick runs.
            ("profile/rules/regen.luau", NO_REGEN),
            ("tables/stats.toml", STATS),
        ]),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture_with_toml(
        &release,
        &format!("[limits]\n{ACCOUNT_LIMITS}rate_gm_burst = 32\n[script]\ntime_limit_ms = 100\n"),
    );
    #[cfg(feature = "test-hooks")]
    let (config, regen_ticks) = {
        let mut config = config;
        config.manual_zone_ticks_for_test = true;
        // Three seconds of simulation reach the default regeneration cadence.
        let regen_ticks = 3 * u64::from(config.worlds[0].tick_rate_hz);
        (config, regen_ticks)
    };
    let ids = setup(
        &config,
        &[
            Player::new("Demoted", GmLevel::GameMaster),
            Player::new("Viewer", GmLevel::Player),
            Player {
                zone: 2,
                ..Player::new("Arrival", GmLevel::Player)
            },
        ],
    );
    let server = Server::start(config).await.unwrap();
    let (mut viewer, _, _) = enter(&server, &tls, "Viewer", ids[1]).await;
    let (mut arrival, _, _) = enter(&server, &tls, "Arrival", ids[2]).await;
    let (mut demoted, _, _) = enter(&server, &tls, "Demoted", ids[0]).await;
    let entity = receive(&mut viewer, |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.name == "Demoted" => Some(spawn.id),
        _ => None,
    })
    .await;
    let stats = |message| match message {
        ServerMessage::SelfStats(stats) => Some(stats),
        _ => None,
    };
    let assert_stats = |step, stats: &cs_bot::proto::SelfStats, speed| {
        let actual_speed = stats
            .stats
            .iter()
            .find(|stat| stat.id == 19)
            .map(|stat| stat.value);
        assert_eq!(
            (actual_speed, stats.mp),
            (Some(speed), 26),
            "{step} (speed stat 19, MP)"
        );
    };
    chat(&demoted, Shout, None, "MP spend");
    let paid = receive(&mut demoted, stats).await;
    assert_eq!(paid.mp, 26);
    assert_eq!(chat_received(&mut demoted).await.text, "MP spend");
    let (_, boosted) = gm_and_update(&mut demoted, "speed 3", stats).await;
    assert_stats("first speed override in zone 1", &boosted, 120);
    ok(gm(&mut demoted, "invisible on").await);
    receive(&mut viewer, |message| match message {
        ServerMessage::EntityDespawn(value) if value.id == entity => Some(value),
        _ => None,
    })
    .await;

    set_live_gm(&server, "Demoted", GmLevel::Helper).await;
    let normal = receive(&mut demoted, stats).await;
    assert_stats("after resident demotion in zone 1", &normal, 40);
    receive(&mut viewer, |message| match message {
        ServerMessage::EntitySpawn(value) if value.id == entity => Some(value),
        _ => None,
    })
    .await;
    assert_eq!(gm(&mut demoted, "speed 3").await.text, "unknown command");

    set_live_gm(&server, "Demoted", GmLevel::GameMaster).await;
    let (_, boosted) = gm_and_update(&mut demoted, "speed 3", stats).await;
    assert_stats("reapplied speed override before transfer", &boosted, 120);
    ok(gm(&mut demoted, "invisible on").await);
    receive(&mut viewer, |message| match message {
        ServerMessage::EntityDespawn(value) if value.id == entity => Some(value),
        _ => None,
    })
    .await;
    #[cfg(feature = "test-hooks")]
    {
        use cs_server::server::{CombatTestCommand, CombatTestReply};

        // Exercise a regeneration tick between spending MP and capturing the transfer.
        assert!(matches!(
            server
                .test_combat(1, 1, CombatTestCommand::AdvanceTicks(regen_ticks))
                .await,
            Some(CombatTestReply::TickTimes { .. })
        ));
    }

    ok(gm(&mut demoted, "zone 2").await);
    // ZoneChange confirms the source has detached the resident and captured the transfer.
    assert_eq!(zone_change(&mut demoted).await.zone, 2);
    set_live_gm(&server, "Demoted", GmLevel::Helper).await;
    // A promotion while still loading cannot resurrect the discarded overrides.
    set_live_gm(&server, "Demoted", GmLevel::GameMaster).await;
    let entry = demoted.zone_ready(2).await.unwrap();
    assert_eq!(entry.entered.zone, 2);
    let stats = entry.stats.expect("after ZoneReady(2): missing SelfStats");
    assert_stats("zone 2 entry after loading demotion and promotion", &stats, 40);
    receive(&mut arrival, |message| match message {
        ServerMessage::EntitySpawn(value) if value.id == entity => Some(value),
        _ => None,
    })
    .await;
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn nqs_110_clock_checkpoint_retries_after_busy_storage() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::nqs_110_clock_checkpoint_retries_after_busy_storage"
    )) {
        return;
    }
    let release = release(None);
    let (_work, _, mut config, tls) = fixture_with_toml(&release, "");
    config.storage.busy_timeout = Duration::from_millis(25);
    config.storage.task.max_write_retries = 0;
    let id = setup(&config, &[Player::new("Clockkeeper", GmLevel::GameMaster)])[0];
    let audit = Audit::default();
    let server = Server::start(config.clone())
        .with_subscriber(audit.subscriber("cs_server::clock"))
        .await
        .unwrap();
    let (mut keeper, _, _) = enter(&server, &tls, "Clockkeeper", id).await;
    let lock = rusqlite::Connection::open(&config.storage.path).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = Instant::now();
    let (_, time) = gm_and_update(&mut keeper, "time 8", time_message).await;
    assert_eq!(time.time, 28_800);
    audit.wait_for("world clock checkpoint failed").await;
    assert!(
        server
            .storage()
            .kv_get("world.1.clock")
            .unwrap()
            .await
            .unwrap()
            .is_none()
    );
    lock.execute_batch("ROLLBACK").unwrap();
    let saved = clock_checkpoint(&server, |_| true).await;
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert!(saved["time"].as_f64().unwrap() >= 28_800.0);
    server.shutdown().await.unwrap();
}

#[path = "items.rs"]
mod items;

#[path = "world_services.rs"]
mod world_services;

#[tokio::test]
async fn t_css_18_social_gm_levels_effects_and_audit() {
    use GmLevel::{Administrator, GameMaster, Helper, Player as Regular};
    use cs_bot::proto::{
        AllianceAnswer, AllianceInvite, ClanCreate, ClanWarKind, RoomCreate, SocialAction, SocialCode,
        SymbolUpload,
    };
    use cs_server::clans::api::ClanRelation;

    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_css_18_social_gm_levels_effects_and_audit"
    )) {
        return;
    }
    let audit = Audit::default();
    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("social", "[clans.symbol]\nsize=[8,8]")),
        extra_files: BTreeMap::from([(
            "tables/rankings.toml",
            "[[row]]\nid=1\nsubject='clan'\nscore='points'\npartition='nation'\nevery=0",
        )]),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture_with_toml(
        &release,
        &format!(
            "[limits]\n{ACCOUNT_LIMITS}rate_gm_burst = 128\nrate_gm_per_sec = 32\nrate_social_burst = 32\n"
        ),
    );
    let names = ["Founder", "Member", "Guide", "Operator", "Director", "Rival"];
    let ids = setup(
        &config,
        &[
            Player::new(names[0], Regular),
            Player::new(names[1], Regular),
            Player::new(names[2], Helper),
            Player::new(names[3], GameMaster),
            Player::new(names[4], Administrator),
            Player::new(names[5], Regular),
        ],
    );
    let db_path = config.storage.path.clone();
    let server = Server::start(config)
        .with_subscriber(audit.subscriber("cs_server::gm"))
        .await
        .unwrap();
    let (mut founder, _, _) = enter(&server, &tls, names[0], ids[0]).await;
    let (mut member, _, _) = enter(&server, &tls, names[1], ids[1]).await;
    let (mut guide, _, _) = enter(&server, &tls, names[2], ids[2]).await;
    let (mut operator, _, _) = enter(&server, &tls, names[3], ids[3]).await;
    let (mut director, _, _) = enter(&server, &tls, names[4], ids[4]).await;
    let (mut rival, _, rival_entity) = enter(&server, &tls, names[5], ids[5]).await;
    let clans = server.clans(1).unwrap();
    let result = |code| match code {
        ServerMessage::SocialResult(reply) => Some(reply),
        _ => None,
    };

    founder.clan_create(ClanCreate { name: "Blue".into() }).unwrap();
    let created = receive(&mut founder, |message| match message {
        ServerMessage::SocialResult(reply) if reply.action == SocialAction::ClanCreate => Some(reply.code),
        _ => None,
    })
    .await;
    assert_eq!(created, SocialCode::Ok);
    rival.clan_create(ClanCreate { name: "Gold".into() }).unwrap();
    assert_eq!(receive(&mut rival, result).await.code, SocialCode::Ok);
    let azure = clans.membership(ids[0]).unwrap().clan;
    let gold = clans.membership(ids[5]).unwrap().clan;

    founder
        .alliance_invite(AllianceInvite { target: rival_entity })
        .unwrap();
    let invite = receive(&mut rival, |message| match message {
        ServerMessage::AllianceInvited(invitation) => Some(invitation.invite),
        _ => None,
    })
    .await;
    rival
        .alliance_answer(AllianceAnswer { invite, accept: true })
        .unwrap();
    assert_eq!(
        receive(&mut rival, result).await.action,
        SocialAction::AllianceJoin
    );
    assert_eq!(receive(&mut founder, result).await.code, SocialCode::Ok);
    assert_eq!(clans.relation(azure, gold), ClanRelation::Allied);

    founder
        .symbol_upload(SymbolUpload {
            width: 8,
            height: 8,
            pixels: [10, 20, 30, 255].repeat(64),
        })
        .unwrap();
    let uploaded = receive(&mut founder, result).await;
    assert_eq!(
        (uploaded.action, uploaded.code),
        (SocialAction::SymbolUpload, SocialCode::Ok)
    );

    member
        .room_create(RoomCreate {
            name: "Meeting".into(),
            password: String::new(),
            limit: 4,
        })
        .unwrap();
    let room = receive(&mut member, |message| match message {
        ServerMessage::SocialResult(reply) if reply.action == SocialAction::RoomCreate => Some(reply.code),
        _ => None,
    })
    .await;
    assert_eq!(room, SocialCode::Ok);

    let cases = [
        (1, "clan info Founder", true),
        (2, "clan rename Blue Azure", true),
        (3, "clan add Azure Member", true),
        (2, "clan duty Member 2", true),
        (2, "clan chief Azure Member", true),
        (2, "clan tier Azure 1", true),
        (2, "clan notice Azure clear", true),
        (2, "clan points Azure +5", true),
        (2, "clan points Azure -2", true),
        (2, "clan points Azure 17", true),
        (2, "clan symbol Azure clear", true),
        (2, "alliance dissolve Azure", true),
        (2, "clanwar end Azure win", true),
        (2, "clanwar end Azure lose", true),
        (2, "clanwar end Azure draw", true),
        (2, "ranking compute 1", true),
        (1, "ranking show 1", true),
        (1, "ranking show 1 1", true),
        (2, "rename Member Nova", true),
        (2, "namehistory character Nova", true),
        (2, "namehistory clan Azure 1", true),
        (3, r#"mail send Nova "Welcome member" 7"#, true),
        (2, "mail list Nova", true),
        (2, "room close Nova", true),
        (2, "clan remove Founder", true),
        (3, "clan disband Azure", true),
        (3, "clan restore Azure", true),
    ];
    let mut expected = Vec::new();
    let sql = rusqlite::Connection::open(db_path).unwrap();
    for (minimum, line, success) in cases {
        if line.starts_with("clanwar end") {
            let kind = if line.ends_with("draw") {
                ClanWarKind::Battle
            } else {
                ClanWarKind::War
            };
            // Azure is the second side in storage. The GM result is relative to Azure.
            clans.start_conflict(kind, gold, azure).await.unwrap();
        }
        let below = match minimum {
            1 => &mut founder,
            2 => &mut guide,
            _ => &mut operator,
        };
        assert_eq!(
            gm(below, line).await,
            GmResult {
                ok: false,
                text: "unknown command".into()
            }
        );
        expected.push((
            match minimum {
                1 => "Founder",
                2 => "Guide",
                _ => "Operator",
            },
            line,
            false,
        ));

        let at = match minimum {
            1 => &mut guide,
            2 => &mut operator,
            _ => &mut director,
        };
        let reply = gm(at, line).await;
        assert_eq!(reply.ok, success, "{line}: {reply:?}");
        expected.push((
            match minimum {
                1 => "Guide",
                2 => "Operator",
                _ => "Director",
            },
            line,
            success,
        ));
        match line {
            "mail list Nova" => {
                assert!(reply.text.contains("Welcome member") && reply.text.contains("money 7"))
            }
            "namehistory character Nova" => assert!(
                reply.text.contains("Member → Nova") && reply.text.contains(&format!("gm #{}", ids[3]))
            ),
            "namehistory clan Azure 1" => assert!(
                reply.text.contains("Blue → Azure") && reply.text.contains(&format!("gm #{}", ids[3]))
            ),
            "ranking show 1" | "ranking show 1 1" => assert!(reply.text.contains("Azure 17"), "{reply:?}"),
            "clan symbol Azure clear" => {
                let symbol: (u16, i64) = sql
                    .query_row(
                        "SELECT symbol_version, symbol_setter FROM clans WHERE id=?",
                        [azure],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .unwrap();
                assert_eq!(symbol, (0, ids[3].0 as i64));
            }
            "alliance dissolve Azure" => assert_eq!(clans.relation(azure, gold), ClanRelation::None),
            "clanwar end Azure win" | "clanwar end Azure lose" | "clanwar end Azure draw" => {
                assert_eq!(clans.relation(azure, gold), ClanRelation::None);
                let score: (u32, u32) = sql
                    .query_row("SELECT wins, losses FROM clans WHERE id=?", [azure], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })
                    .unwrap();
                assert_eq!(score, if line.ends_with("win") { (1, 0) } else { (1, 1) });
            }
            _ => {}
        }
    }
    for line in [
        "rename Director Hidden",
        "mail list Director",
        "clan duty Director 2",
        "room close Director",
        "namehistory character Director",
    ] {
        assert_no_player(gm(&mut operator, line).await);
        expected.push(("Operator", line, false));
    }
    assert_no_player(gm(&mut guide, "clan info Director").await);
    expected.push(("Guide", "clan info Director", false));

    let clan = server.clans(1).unwrap();
    let restored = clan.membership(ids[1]).unwrap();
    assert_eq!(restored.duty, 1);
    assert!(clan.membership(ids[0]).is_none());
    server.shutdown().await.unwrap();
    let log = audit.0.lock().unwrap();
    let log = std::str::from_utf8(&log).unwrap();
    for (caller, command, ok) in expected {
        assert!(
            log.lines().any(|line| line.contains("GM command")
                && line.contains(&format!("character={caller} "))
                && line.contains(&format!("command={command:?} "))
                && line.contains(&format!("ok={ok} "))),
            "{caller} {command:?} {ok}: {log}"
        );
    }
}

/// GM-002 (Q-1350): `where` reports z multiplied by `hud.coords.z_sign` and `goto <zone> <x> <z>` multiplies the
/// typed z by it, so both read as the HUD shows positions (specs/29 HUD-013).
#[tokio::test]
async fn gm_002_q_1350_where_and_goto_use_the_displayed_z() {
    for (hud, sign) in [
        (None, 1.0_f32),
        (Some("[coords]\nz_sign = 1\n"), 1.0),
        (Some("[coords]\nz_sign = -1\n"), -1.0),
    ] {
        let release = gm_release_with(hud);
        let (_work, _, config, tls) = fixture_with_toml(&release, &format!("[limits]\n{ACCOUNT_LIMITS}"));
        let ids = setup(&config, &[Player::new("Mapper", GmLevel::GameMaster)]);
        let server = Server::start(config).await.unwrap();
        let (mut bot, _, _) = enter(&server, &tls, "Mapper", ids[0]).await;
        let shown = |z: f32| format!("{:.3}", z * sign + 0.0);
        let at = ok(gm(&mut bot, "where").await);
        assert!(
            at.contains(&format!("Mapper: zone 1 at (4.000, 0.000, {})", shown(4.0))),
            "{hud:?}: {at}"
        );
        let typed = 19.0 * sign;
        let (_, teleport) = gm_and_update(&mut bot, &format!("goto 1 17 {typed}"), |message| match message {
            ServerMessage::Teleport(value) => Some(value),
            _ => None,
        })
        .await;
        assert_eq!(teleport.position, [17.0, 0.25, 19.0], "{hud:?}");
        let at = ok(gm(&mut bot, "where").await);
        assert!(
            at.contains(&format!("(17.000, 0.250, {})", shown(19.0))),
            "{hud:?}: {at}"
        );
        // The typed z names the displayed point: its mirror lies outside the terrain.
        let refused = gm(&mut bot, &format!("goto 1 17 {}", -typed)).await;
        assert!(
            !refused.ok && refused.text.contains("outside the terrain"),
            "{hud:?}: {refused:?}"
        );
        server.shutdown().await.unwrap();
    }
}

/// One row of the T-GM-01 table: the minimum level, a line that does not parse, and a
/// well-formed line naming a character (`{}`).
struct GmRow {
    level: u8,
    malformed: &'static str,
    named: Option<&'static str>,
}

const fn row(level: u8, malformed: &'static str, named: Option<&'static str>) -> GmRow {
    GmRow {
        level,
        malformed,
        named,
    }
}

/// Every GM-002 command (with the families of specs/44's later tables), by minimum level.
const GM_TABLE: &[GmRow] = &[
    row(1, "help extra", None),
    row(1, "where a b c d e", Some("where {}")),
    row(1, "inventory a b c d e", Some("inventory {}")),
    row(1, "mallpoints a b c d e", Some("mallpoints {}")),
    row(1, "familiar a b c d e", Some("familiar {}")),
    row(1, "stalls extra", None),
    row(1, "quests a b c d e", Some("quests {}")),
    row(1, "party a b c d e", Some("party {}")),
    row(1, "clan info", Some("clan info {}")),
    row(1, "ranking show x", None),
    row(1, "war list extra", None),
    row(2, "goto 1 x", Some("goto {}")),
    row(2, "summon", Some("summon {}")),
    row(2, "zone x", None),
    row(2, "spawn x", None),
    row(2, "kill a b", Some("kill {}")),
    row(2, "heal a b", Some("heal {}")),
    row(2, "level x", Some("level 1 {}")),
    row(2, "exp x", Some("exp 1 {}")),
    row(2, "skillpoints x", Some("skillpoints 1 {}")),
    row(2, "statpoints x", Some("statpoints 1 {}")),
    row(2, "skillreset a b", Some("skillreset {}")),
    row(2, "statreset a b", Some("statreset {}")),
    row(2, "status", Some("status anything 5 {}")),
    row(2, "unstatus a b c", Some("unstatus * {}")),
    row(2, "cooldowns a b", Some("cooldowns {}")),
    row(2, "speed x", None),
    row(2, "equip", Some("equip 0 0 {}")),
    row(2, "give x", Some("give 1 1 {}")),
    row(2, "take x", Some("take 1 1 {}")),
    row(2, "money x", Some("money +1 {}")),
    row(2, "durability", Some("durability 0 1 {}")),
    row(2, "state", Some("state 1 0 normal {}")),
    row(2, "droptest x", None),
    row(2, "itemlog", Some("itemlog {}")),
    row(2, "time x", None),
    row(2, "weather x", None),
    row(2, "notice", None),
    row(2, "kick", Some("kick {}")),
    row(2, "mute", Some("mute {} 1")),
    row(2, "invisible perhaps", None),
    row(2, "clock 1", None),
    row(2, "bind x y z", Some("bind {}")),
    row(2, "var", Some("var flag 1 {}")),
    row(2, "worldvar", None),
    row(2, "event", Some("event 1 {}")),
    row(2, "event marks", None),
    row(2, "release", Some("release {}")),
    row(2, "quest", Some("quest 1 done 1 {}")),
    row(2, "questcount", Some("questcount 1 0 1 {}")),
    row(2, "partykick", Some("partykick {}")),
    row(2, "partydisband", Some("partydisband {}")),
    row(2, "familiarlevel x", Some("familiarlevel 1 {}")),
    row(2, "familiarfeed x", Some("familiarfeed 50 {}")),
    row(2, "companiondismiss a b", Some("companiondismiss {}")),
    row(2, "stall open", Some("stall close {}")),
    row(2, "showcase x", Some("showcase 1 {}")),
    row(2, "fortune draw", Some("fortune reset {}")),
    row(2, "sealed show", None),
    row(2, "clan rename", None),
    row(2, "clan chief", None),
    row(2, "clan duty", Some("clan duty {} 2")),
    row(2, "clan remove", Some("clan remove {}")),
    row(2, "clan tier", None),
    row(2, "clan points", None),
    row(2, "clan notice", None),
    row(2, "clan symbol", None),
    row(2, "alliance dissolve", None),
    row(2, "clanwar end", None),
    row(2, "ranking compute x", None),
    row(2, "rename", Some("rename {} Hidden")),
    row(2, "mail list", Some("mail list {}")),
    row(2, "room close", Some("room close {}")),
    row(2, "namehistory", Some("namehistory character {}")),
    row(2, "mutes extra", None),
    row(2, "detained extra", None),
    row(2, "reports x", None),
    row(2, "report close x", None),
    row(2, "war waves x", None),
    row(2, "war counts x", None),
    row(3, "cast x", Some("cast 1 {}")),
    row(3, "class x", Some("class 1 {}")),
    row(3, "drop x", None),
    row(3, "shutdown x", None),
    row(3, "schedule x", None),
    row(3, "familiarmake", Some("familiarmake kind Pet {}")),
    row(3, "mallpoints +x +y", Some("mallpoints +1 {}")),
    row(3, "mallgive x", Some("mallgive 1 {}")),
    row(3, "sealed restore x", None),
    row(3, "castle owner x", None),
    row(3, "clan add", Some("clan add Blue {}")),
    row(3, "clan disband", None),
    row(3, "clan restore", None),
    row(3, "mail send", Some("mail send {} Subject")),
    row(3, "war open x", None),
    row(3, "war close x", None),
    row(3, "war end x", None),
    row(3, "war winner x", None),
    row(3, "war commanders x", None),
    row(3, "war objective x", None),
    row(3, "points", Some("points {} 1")),
    row(3, "title", Some("title {} 1")),
    row(3, "ruler set x", Some("ruler set 1 {}")),
    row(3, "ruler clear x", None),
    row(3, "election start x", None),
    row(3, "election end x", None),
];

/// T-GM-01 (GM-001 to GM-003): every command is unknown below its level, malformed or
/// well-formed; at its level a line that does not parse answers `ok = false` with a reason,
/// never a protocol error; a command naming an online character of a higher GM level answers
/// exactly as for a character of that level that is not online; and every use is logged.
#[tokio::test]
async fn t_gm_01_every_command_level_parse_failure_and_higher_target() {
    use GmLevel::{Administrator, GameMaster, Helper, Player as Regular};
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_gm_01_every_command_level_parse_failure_and_higher_target"
    )) {
        return;
    }
    const UNKNOWN: &str = "unknown command";
    let audit = Audit::default();
    let expected = async {
        let release = gm_release();
        let (_work, _, config, tls) = fixture_with_toml(
            &release,
            &format!("[limits]\n{ACCOUNT_LIMITS}rate_gm_burst = 10000\nrate_gm_per_sec = 10000\n"),
        );
        let names = ["Ordinary", "Guide", "Auditor", "Director"];
        let ids = setup(
            &config,
            &[
                Player::new(names[0], Regular),
                Player::new(names[1], Helper),
                Player::new(names[2], GameMaster),
                Player::new(names[3], Administrator),
                Player::new("Mentor", GameMaster),
                Player::new("Overseer", Administrator),
            ],
        );
        let server = Server::start(config)
            .with_subscriber(audit.subscriber("cs_server::gm"))
            .await
            .unwrap();
        let mut bots = Vec::new();
        for (name, id) in names.iter().zip(&ids[..4]) {
            bots.push(enter(&server, &tls, name, *id).await.0);
        }

        let mut expected = Vec::new();
        for row in GM_TABLE {
            let absent = row.named.map(|line| line.replace("{}", "Nobody"));
            for level in 0..4_u8 {
                let caller = names[usize::from(level)];
                let bot = &mut bots[usize::from(level)];
                if level < row.level {
                    // Below the level: unknown, whatever the arguments (GM-001). The level-3
                    // `mallpoints <change>` shares its word with the level-1 `mallpoints [name]`,
                    // whose own parse failure a malformed line is.
                    let lower_form = level >= 1 && row.malformed.starts_with("mallpoints ");
                    let malformed = (!lower_form).then(|| row.malformed.to_owned());
                    for line in malformed.into_iter().chain(absent.clone()) {
                        let result = gm(bot, &line).await;
                        assert_eq!(
                            result,
                            GmResult {
                                ok: false,
                                text: UNKNOWN.into()
                            },
                            "{caller} {line:?}"
                        );
                        expected.push((caller, line, false));
                    }
                    continue;
                }
                // At or above the level: a parse failure has its own reason.
                let result = gm(bot, row.malformed).await;
                assert!(
                    !result.ok && result.text != UNKNOWN && !result.text.is_empty(),
                    "{caller} {:?}: {result:?}",
                    row.malformed
                );
                expected.push((caller, row.malformed.to_owned(), false));
                if level != row.level {
                    continue;
                }
                let (Some(line), Some(absent)) = (row.named, absent.as_ref()) else {
                    continue;
                };
                let missing = gm(bot, absent).await;
                assert!(
                    !missing.ok && missing.text != UNKNOWN,
                    "{caller} {absent:?}: {missing:?}"
                );
                expected.push((caller, absent.clone(), false));
                if level < 3 {
                    // The next level up is online, and is answered as a character of that
                    // level who is not online is.
                    let (online, absent_peer) =
                        [("Auditor", "Mentor"), ("Director", "Overseer")][usize::from(level) - 1];
                    let offline = line.replace("{}", absent_peer);
                    let resting = gm(bot, &offline).await;
                    expected.push((caller, offline, resting.ok));
                    let higher = line.replace("{}", online);
                    let masked = gm(bot, &higher).await;
                    assert_eq!(
                        masked.text.replace(online, absent_peer),
                        resting.text,
                        "{caller} {higher:?} revealed a higher GM"
                    );
                    assert_eq!(masked.ok, resting.ok, "{caller} {higher:?}");
                    expected.push((caller, higher, masked.ok));
                }
            }
        }
        server.shutdown().await.unwrap();
        expected
    }
    .await;

    // GM-003: every use is logged with the caller, the line and the result.
    let guard = audit.0.lock().unwrap();
    let log = std::str::from_utf8(&guard).unwrap();
    for (caller, command, ok) in expected {
        assert!(
            log.lines().any(|line| line.contains("GM command")
                && line.contains(&format!("character={caller} "))
                && line.contains(&format!("command={command:?} "))
                && line.contains(&format!("ok={ok} "))
                && line.contains("result=")),
            "{caller} {command:?} {ok}: {log}"
        );
    }
}
