//! Return to town and recommendations (specs/4B §1, §2) on the running server: the ports of
//! `tests/zone/helper.rs`.

use std::io::{self, Write};
use std::sync::Arc;

use cs_bot::proto::{EntityKind, Recommend, TownCode, TownResult, TownReturn};
use cs_pack_core::{AssetKind, Role as AssetRole};

use super::*;

fn helper_content(profile: &str, rules: &str) -> Content {
    Content::new()
        .file(
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.20'\n[parts]\nvalues = ['looks', 'helper_world']\n",
        )
        .file(cs_profile::engine::helper_server::FILE, profile)
        .file("profile/rules/helper.luau", rules)
}

const NO_REGEN: &str = "return { regen = function() return {hp = 0, mp = 0} end }";

/// The players `(name, zone, hp)` at (6, 0, 4), heading 0.75.
async fn helper_players(world: &World, players: &[(&'static str, u16, u32)]) -> Vec<CharId> {
    let mut ids = Vec::new();
    for &(name, zone, hp) in players {
        let account = world.account(name, GmLevel::GameMaster).await;
        let id = world
            .storage()
            .create_character(NewCharacter {
                account_id: account,
                world: WORLD,
                slot: 0,
                name: name.to_owned(),
                nation: 1,
                race: 1,
                class: 1,
                appearance: vec![],
                state: CharacterState {
                    zone,
                    position: [6.0, 0.0, 4.0],
                    heading: 0.75,
                    hp,
                    mp: 50,
                    ..CharacterState::default()
                },
            })
            .unwrap()
            .await
            .unwrap()
            .id;
        ids.push(id);
    }
    ids
}

/// The moves before the `TownResult` of `seq`, which must carry `code`; a notice fails the test.
async fn town(bot: &mut Bot, seq: u16, code: TownCode) -> Vec<ServerMessage> {
    bot.town_return(TownReturn { seq }).unwrap();
    let mut moves = Vec::new();
    let result = message(bot, |message| match message {
        ServerMessage::TownResult(result) => Some(result),
        message @ (ServerMessage::Teleport(_) | ServerMessage::ZoneChange(_)) => {
            moves.push(message);
            None
        }
        ServerMessage::Notice(notice) => panic!("unexpected notice: {notice:?}"),
        _ => None,
    })
    .await;
    assert_eq!(result, TownResult { seq, code });
    moves
}

fn assert_teleport(moves: &[ServerMessage], [x, z]: [f32; 2], heading: f32) {
    assert!(
        matches!(moves, [ServerMessage::Teleport(tp)]
            if [tp.position[0], tp.position[2]] == [x, z] && tp.heading == heading),
        "{moves:?}"
    );
}

/// No further `TownResult`, `Teleport` or `ZoneChange` is queued for `bot`.
async fn quiet(bot: &mut Bot) {
    let seen = session_barrier(bot).await;
    assert!(
        !seen.iter().any(|message| matches!(
            message,
            ServerMessage::TownResult(_) | ServerMessage::Teleport(_) | ServerMessage::ZoneChange(_)
        )),
        "{seen:?}"
    );
}

/// HLS-001: the checks in order, each with its code (dead, `cooldown` after an accepted return,
/// `stunned`, the chat-free `not_allowed` of a lock, `zone` for `refuse_zones`, `hp` below
/// `min_hp_percent`, the `town_allowed` rule's code, `busy` while a transfer is pending), exactly
/// one `TownResult` per request carrying its `seq`; `town.enabled` false is `not_allowed` and
/// `server_checks` false skips the server checks. HLS-004: the refusals are counted by code and
/// zone. HLS-030: `town_allowed` sees the player.
#[tokio::test]
async fn hls_001_004_town_checks_in_order_with_one_result() {
    let _timed = Timed::start("hls_001");
    let profile = "[town]\ncooldown = 30\nrefuse_zones = [2]\nmin_hp_percent = 60\n";
    let rules = r#"return {
        regen = function() return { hp = 0, mp = 0 } end,
        town_allowed = function(player)
            assert(player.kind == "player" and player.character_id ~= nil)
            return if player.name == "RuleDenied" or player.hp < 60 then "other" else "ok"
        end,
    }"#;
    let world = World::start(helper_content(profile, rules)).await;
    let ids = helper_players(
        &world,
        &[
            ("Returning", 1, 60),
            ("Low", 1, 59),
            ("RuleDenied", 1, 60),
            ("Forbidden", 2, 1),
            ("Pending", 1, 100),
        ],
    )
    .await;
    let locks = |character, zone, flags| {
        world
            .server()
            .set_character_movement_locks_for_test(WORLD, zone, character, flags)
    };
    let (mut returning, first, _) = world.join("Returning", ids[0]).await;
    assert_teleport(&town(&mut returning, 1, TownCode::Ok).await, [7.0, 7.0], 0.0);
    assert!(locks(ids[0], 1, [true, false, true]).await);
    assert!(town(&mut returning, 2, TownCode::Cooldown).await.is_empty());
    world.zone(CombatTestCommand::Kill(first)).await;
    assert!(town(&mut returning, 3, TownCode::Dead).await.is_empty());
    quiet(&mut returning).await;

    let (mut forbidden, _, _) = world.join("Forbidden", ids[3]).await;
    assert!(locks(ids[3], 2, [true, false, true]).await);
    assert!(town(&mut forbidden, 4, TownCode::Stunned).await.is_empty());
    assert!(locks(ids[3], 2, [false, false, true]).await);
    assert!(town(&mut forbidden, 5, TownCode::NotAllowed).await.is_empty());
    assert!(locks(ids[3], 2, [false; 3]).await);
    assert!(town(&mut forbidden, 6, TownCode::Zone).await.is_empty());
    quiet(&mut forbidden).await;

    let (mut low, _, _) = world.join("Low", ids[1]).await;
    assert!(town(&mut low, 7, TownCode::Hp).await.is_empty());
    let (mut denied, _, _) = world.join("RuleDenied", ids[2]).await;
    assert!(town(&mut denied, 8, TownCode::Other).await.is_empty());
    quiet(&mut denied).await;

    let (mut pending, pending_entity, _) = world.join("Pending", ids[4]).await;
    assert_teleport(&town(&mut pending, 1, TownCode::Ok).await, [7.0, 7.0], 0.0);
    world
        .zone(CombatTestCommand::TownReturnDuringTransfer {
            player: pending_entity,
            to_zone: 2,
            seq: 2,
        })
        .await;
    let mut transferred = false;
    let busy = message(&mut pending, |message| match message {
        ServerMessage::ZoneChange(change) => {
            assert_eq!(change.zone, 2);
            transferred = true;
            None
        }
        ServerMessage::TownResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(
        busy,
        TownResult {
            seq: 2,
            code: TownCode::Busy
        }
    );
    if !transferred {
        message(&mut pending, |message| match message {
            ServerMessage::ZoneChange(change) => Some(change),
            ServerMessage::TownResult(result) => panic!("a second town result: {result:?}"),
            _ => None,
        })
        .await;
    }
    pending.zone_ready(2).await.unwrap();
    let stats = world.server().zone_tick_stats();
    let zone = |id| stats.iter().find(|stats| stats.zone == id).unwrap();
    for code in [
        TownCode::Dead,
        TownCode::Busy,
        TownCode::Cooldown,
        TownCode::Hp,
        TownCode::Other,
    ] {
        assert!(zone(1).town_refusals.contains(&(code, 1)), "{code:?}");
    }
    for code in [TownCode::Stunned, TownCode::NotAllowed, TownCode::Zone] {
        assert!(zone(2).town_refusals.contains(&(code, 1)), "{code:?}");
    }
    world.end().await;

    let world = World::start(helper_content(
        "[town]\nenabled = false\nrefuse_zones = [1]\n",
        "return {}",
    ))
    .await;
    let ids = helper_players(&world, &[("Alive", 1, 100), ("Dead", 1, 0)]).await;
    let (mut alive, _, _) = world.join("Alive", ids[0]).await;
    let (mut dead, _, _) = world.join("Dead", ids[1]).await;
    assert!(town(&mut alive, 9, TownCode::NotAllowed).await.is_empty());
    assert!(town(&mut dead, 10, TownCode::Dead).await.is_empty());
    world.end().await;

    let world = World::start(helper_content(
        "[town]\nserver_checks = false\nrefuse_zones = [1]\nmin_hp_percent = 100\n",
        "return {}",
    ))
    .await;
    let ids = helper_players(&world, &[("Exempt", 1, 1)]).await;
    let (mut bot, _, _) = world.join("Exempt", ids[0]).await;
    assert!(
        world
            .server()
            .set_character_movement_locks_for_test(WORLD, 1, ids[0], [true, false, true])
            .await
    );
    assert_teleport(&town(&mut bot, 11, TownCode::Ok).await, [7.0, 7.0], 0.0);
    quiet(&mut bot).await;
    world.end().await;
}

/// HLS-002: a `town.points` row for the zone and nation beats `town.sources`, which are tried in
/// order (`saved_bind` with none saved falls through to `table`); HLS-003: a point in another zone
/// answers `ZoneChange` then `TownResult { ok }`, one in the same zone `Teleport` then the result,
/// and with no point `no_point` moves nothing.
#[tokio::test]
async fn hls_002_003_town_point_precedence_fallback_and_move_order() {
    let _timed = Timed::start("hls_002");
    let profile = r#"
[town]
sources = ["saved_bind", "table", "start"]
[[town.points]]
zone = 1
nation = 0
area = [4, 4, 4, 4]
whole_metres = true
[[town.points]]
zone = 1
nation = 1
to_zone = 2
area = [12, 13, 12, 13]
heading = 0.5
whole_metres = true
"#;
    let points = r#"
[[row]]
id = 1
zone = 1
nation = 1
area = [8, 8, 8, 8]
whole_metres = true
[[row]]
id = 2
zone = 2
nation = 0
area = [14, 15, 14, 15]
whole_metres = true
"#;
    let world =
        World::start(helper_content(profile, NO_REGEN).file("tables/respawn_points.toml", points)).await;
    let ids = helper_players(&world, &[("Returning", 1, 100)]).await;
    let (mut bot, _, _) = world.join("Returning", ids[0]).await;
    let moves = town(&mut bot, 12, TownCode::Ok).await;
    assert!(
        matches!(moves.as_slice(), [ServerMessage::ZoneChange(change)]
            if change.zone == 2 && [change.position[0], change.position[2]] == [12.0, 13.0] && change.heading == 0.5),
        "{moves:?}"
    );
    // Dropped while the zone loads (MSG-003).
    bot.town_return(TownReturn { seq: 13 }).unwrap();
    bot.zone_ready(2).await.unwrap();
    assert_teleport(&town(&mut bot, 14, TownCode::Ok).await, [14.0, 15.0], 0.5);
    world.tick_zone(WORLD, 2, 1).await.unwrap();
    assert_teleport(&town(&mut bot, 15, TownCode::Ok).await, [14.0, 15.0], 0.5);
    quiet(&mut bot).await;
    world.end().await;

    let world = World::start(helper_content("[town]\nsources = []\n", NO_REGEN)).await;
    let ids = helper_players(&world, &[("NoPoint", 1, 100)]).await;
    let (mut bot, _, _) = world.join("NoPoint", ids[0]).await;
    assert!(town(&mut bot, 16, TownCode::NoPoint).await.is_empty());
    quiet(&mut bot).await;
    world.end().await;
}

#[derive(Clone, Default)]
struct Log(Arc<std::sync::Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// HLS-004: an accepted return writes one `debug` record with the zone, where the player stood and
/// where it went; a refused one writes none.
#[tokio::test]
async fn hls_004_accepted_town_return_is_logged_at_debug_with_zone_from_and_to() {
    use tracing::instrument::WithSubscriber as _;

    let _timed = Timed::start("hls_004");
    // A second, idle dispatcher keeps tracing from caching a callsite's interest from another
    // test's (absent) subscriber.
    static IDLE: std::sync::OnceLock<tracing::Dispatch> = std::sync::OnceLock::new();
    IDLE.get_or_init(|| tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new()));
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(move || writer.clone())
        .finish();
    let world = World::start(helper_content("[town]\ncooldown = 30\n", NO_REGEN))
        .with_subscriber(subscriber)
        .await;
    let ids = helper_players(&world, &[("Returning", 1, 100)]).await;
    let (mut bot, _, _) = world.join("Returning", ids[0]).await;
    assert_teleport(&town(&mut bot, 1, TownCode::Ok).await, [7.0, 7.0], 0.0);
    assert!(town(&mut bot, 2, TownCode::Cooldown).await.is_empty());
    quiet(&mut bot).await;
    world.end().await;

    let bytes = log.0.lock().unwrap();
    let text = String::from_utf8_lossy(&bytes);
    let records: Vec<_> = text
        .lines()
        .filter(|line| line.contains("returned to town"))
        .collect();
    assert_eq!(
        records.len(),
        1,
        "one record for the accepted return only:\n{text}"
    );
    for part in [
        "DEBUG",
        " zone=1 ",
        " to_zone=1 ",
        " from=[6.0, 0.0, 4.0] ",
        " to=[7.0, ",
    ] {
        assert!(records[0].contains(part), "{part:?} missing from {}", records[0]);
    }
}

/// HLS-010: a recommendation of a player in view runs `recommend(player, target)` once per
/// `recommend.cooldown` (the sender may be dead); of the sender itself, of an unseen player or of
/// an NPC nothing runs; no reply is ever sent; the rule's variables and notices take effect.
/// HLS-030: the rule sees the sender and the target.
#[tokio::test]
async fn hls_010_recommend_a_visible_player_once_per_cooldown_without_reply() {
    let _timed = Timed::start("hls_010");
    let strings = cs_formats::strings::parse_source(
        "en",
        "test",
        b"test.recommended='You were recommended'\ntest.recommend_sent='You recommended a player'",
    )
    .unwrap();
    let rules = r#"return {
        recommend = function(player, target)
            assert(player.name == "Sender" and target.name == "Visible")
            return {
                {op = "set_var", name = "recommendations", add = 1},
                {op = "set_world_var", name = "recommendations", add = 1},
                {op = "notice", to = "sender", kind = "system", text = "test.recommend_sent", args = {target.name}},
                {op = "notice", to = "target", kind = "system", text = "test.recommended", args = {player.name}},
            }
        end
    }"#;
    let content = helper_content("[recommend]\ncooldown = 2\n", rules)
        .zone("[[spawn]]\ntemplate = 1\nposition = [6.0, 0.0, 5.0]\nheading = 0.0\n")
        .templates("[[row]]\nid = 1\n")
        .combat("[[row]]\nid = 1\naggression = 'peaceful'\n")
        .asset(
            "strings/en/test.csstr",
            AssetKind::Strings,
            AssetRole::Client,
            cs_formats::strings::write(&strings).unwrap(),
        );
    let world = World::start_with(content, |config| config.worlds[0].tick_rate_hz = 20).await;
    let ids = helper_players(
        &world,
        &[("Visible", 1, 100), ("Sender", 1, 0), ("Unseen", 2, 100)],
    )
    .await;
    let (mut recipient, visible, _) = world.join("Visible", ids[0]).await;
    let (_unseen_bot, unseen, _) = world.join("Unseen", ids[2]).await;
    let (mut sender, own, entry) = world.join("Sender", ids[1]).await;
    let npc = entry
        .entities
        .iter()
        .find(|entity| matches!(entity.kind, EntityKind::Npc | EntityKind::Monster))
        .unwrap()
        .id;
    let counts = async |count| {
        assert_eq!(
            world.saved(ids[0]).await.events.vars.get("recommendations"),
            Some(&count)
        );
        assert!(
            !world
                .saved(ids[1])
                .await
                .events
                .vars
                .contains_key("recommendations")
        );
        let vars = world.storage().world_variables(WORLD).unwrap().await.unwrap();
        assert_eq!(vars.get("recommendations"), Some(&count));
    };
    let notice = async |bot: &mut Bot, text: &str, arg: &str| {
        let notice = message(bot, |message| match message {
            ServerMessage::Notice(notice) if notice.text.as_deref() == Some(text) => Some(notice),
            ServerMessage::TownResult(_) => panic!("a reply before the notice"),
            _ => None,
        })
        .await;
        assert_eq!(
            (notice.kind.as_str(), notice.args.as_slice()),
            ("system", [arg.to_owned()].as_slice())
        );
    };
    let no_notice = |seen: Vec<ServerMessage>| {
        assert!(
            !seen
                .iter()
                .any(|message| matches!(message, ServerMessage::Notice(_))),
            "{seen:?}"
        );
    };
    world
        .zone(CombatTestCommand::WatchRuleInputs(vec!["recommend".into()]))
        .await;
    for target in [own, unseen, npc, visible, visible] {
        sender.recommend(Recommend { target }).unwrap();
    }
    notice(&mut sender, "test.recommend_sent", "Visible").await;
    notice(&mut recipient, "test.recommended", "Sender").await;
    // The dead sender's `TownReturn` is an ordered acknowledgement: no other reply came.
    assert!(town(&mut sender, 1, TownCode::Dead).await.is_empty());
    no_notice(zone_barrier(&mut recipient, visible).await);
    counts(1).await;
    let CombatTestReply::RuleInputs(calls) = world.zone(CombatTestCommand::TakeRuleInputs).await else {
        unreachable!()
    };
    let calls = &calls["recommend"];
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0][0].field("id"), Some(cs_script::Value::Int(own.into())));
    assert_eq!(
        calls[0][1].field("id"),
        Some(cs_script::Value::Int(visible.into()))
    );

    // 39 ticks of 20 Hz are within the 2 s cooldown; the 40th is not.
    world.zone(CombatTestCommand::AdvanceTicks(39)).await;
    sender.recommend(Recommend { target: visible }).unwrap();
    assert!(town(&mut sender, 2, TownCode::Dead).await.is_empty());
    assert!(
        matches!(world.zone(CombatTestCommand::TakeRuleInputs).await, CombatTestReply::RuleInputs(calls) if calls.is_empty())
    );
    counts(1).await;
    world.zone(CombatTestCommand::AdvanceTicks(1)).await;
    sender.recommend(Recommend { target: visible }).unwrap();
    notice(&mut sender, "test.recommend_sent", "Visible").await;
    notice(&mut recipient, "test.recommended", "Sender").await;
    assert!(town(&mut sender, 3, TownCode::Dead).await.is_empty());
    assert!(
        matches!(world.zone(CombatTestCommand::TakeRuleInputs).await, CombatTestReply::RuleInputs(calls) if calls["recommend"].len() == 1)
    );
    counts(2).await;
    world.end().await;
}

/// A world on `profile` and `rules` with the "everything else" and `social` buckets of LIM-011
/// at their defaults (the harness raises them).
async fn bucket_world(profile: &str, rules: &str) -> World {
    World::start_with(helper_content(profile, rules), |config| {
        config.limits.rate_other_per_sec = 30;
        config.limits.rate_other_burst = 60;
        config.limits.rate_social_per_sec = 5;
        config.limits.rate_social_burst = 10;
    })
    .await
}

/// T-MSG-61 (MSG-141, LIM-011): 70 `TownReturn` in one second: the 60 of the "everything else"
/// bucket pass and each gets exactly one `TownResult` with its `seq`, `cooldown` after the first
/// accepted when `town.cooldown` > 0 and `ok` (with its move) for each when it is 0; the rest get
/// nothing. 12 `Recommend` in one second: 10 pass the shared `social` bucket (each runs the
/// `recommend` rule once with `recommend.cooldown` 0), the rest are dropped.
#[tokio::test]
async fn t_msg_61_town_returns_and_recommends_pass_their_buckets() {
    let _timed = Timed::start("t_msg_61");
    let rules = "return {\n\
        regen = function() return { hp = 0, mp = 0 } end,\n\
        recommend = function(player, target) return {} end,\n\
    }";
    for cooldown in [30, 0] {
        let profile = format!("[town]\ncooldown = {cooldown}\n[recommend]\ncooldown = 0\n");
        let world = bucket_world(&profile, rules).await;
        let ids = helper_players(&world, &[("Target", 1, 100), ("Sender", 1, 100)]).await;
        let (_target, target, _) = world.join("Target", ids[0]).await;
        let (mut sender, own, _) = world.join("Sender", ids[1]).await;
        // A full bucket of each class at the same instant of the limits clock.
        world.advance(Duration::from_secs(10)).await.unwrap();

        for seq in 1..=70 {
            sender.town_return(TownReturn { seq }).unwrap();
        }
        let mut results = Vec::new();
        let mut moves = 0;
        while results.len() < 60 {
            message(&mut sender, |message| match message {
                ServerMessage::TownResult(result) => {
                    results.push(result);
                    Some(())
                }
                ServerMessage::Teleport(_) => {
                    moves += 1;
                    None
                }
                ServerMessage::ZoneChange(change) => panic!("{change:?}"),
                _ => None,
            })
            .await;
        }
        let late = zone_barrier(&mut sender, own).await;
        assert!(
            !late
                .iter()
                .any(|message| matches!(message, ServerMessage::TownResult(_) | ServerMessage::Teleport(_))),
            "a dropped return was answered: {late:?}"
        );
        let expected: Vec<_> = (1..=60)
            .map(|seq| TownResult {
                seq,
                code: if seq == 1 || cooldown == 0 {
                    TownCode::Ok
                } else {
                    TownCode::Cooldown
                },
            })
            .collect();
        assert_eq!(results, expected, "cooldown {cooldown}");
        assert_eq!(moves, if cooldown == 0 { 60 } else { 1 });

        if cooldown == 0 {
            world.end().await;
            continue;
        }
        world
            .zone(CombatTestCommand::WatchRuleInputs(vec!["recommend".into()]))
            .await;
        for _ in 0..12 {
            sender.recommend(Recommend { target }).unwrap();
        }
        zone_barrier(&mut sender, own).await;
        let CombatTestReply::RuleInputs(calls) = world.zone(CombatTestCommand::TakeRuleInputs).await else {
            unreachable!()
        };
        assert_eq!(calls.get("recommend").map(Vec::len), Some(10));
        world.end().await;
    }
}

/// Every move and `TownResult` `bot` gets up to the `TownResult` of `seq`, in order.
async fn town_replies(bot: &mut Bot, seq: u16) -> Vec<ServerMessage> {
    bot.town_return(TownReturn { seq }).unwrap();
    until(
        bot,
        |message| matches!(message, ServerMessage::TownResult(result) if result.seq == seq),
    )
    .await
    .into_iter()
    .filter(|message| {
        matches!(
            message,
            ServerMessage::TownResult(_) | ServerMessage::Teleport(_) | ServerMessage::ZoneChange(_)
        )
    })
    .collect()
}

/// T-MSG-62 (MSG-142, the note "4B, order of replies"): an accepted return to a point in another
/// zone produces `ZoneChange` then `TownResult { ok }` with the request's `seq`, one in the same
/// zone `Teleport` then `TownResult { ok }`; a dead sender gets `TownResult { dead }` and no move.
#[tokio::test]
async fn t_msg_62_accepted_returns_move_then_answer_and_a_dead_sender_does_not_move() {
    let _timed = Timed::start("t_msg_62");
    let profile = r#"
[town]
sources = []
[[town.points]]
zone = 1
nation = 0
to_zone = 2
area = [12, 13, 12, 13]
whole_metres = true
[[town.points]]
zone = 2
nation = 0
area = [14, 15, 14, 15]
heading = 0.5
whole_metres = true
"#;
    let world = World::start(helper_content(profile, NO_REGEN)).await;
    let ids = helper_players(&world, &[("Returning", 1, 100), ("Dead", 1, 0)]).await;
    let (mut bot, _, _) = world.join("Returning", ids[0]).await;
    let ok = |seq| TownResult {
        seq,
        code: TownCode::Ok,
    };

    let across = town_replies(&mut bot, 41).await;
    assert!(
        matches!(across.as_slice(), [ServerMessage::ZoneChange(change), ServerMessage::TownResult(result)]
            if change.zone == 2 && [change.position[0], change.position[2]] == [12.0, 13.0] && *result == ok(41)),
        "{across:?}"
    );
    bot.zone_ready(2).await.unwrap();
    let within = town_replies(&mut bot, 42).await;
    assert!(
        matches!(within.as_slice(), [ServerMessage::Teleport(tp), ServerMessage::TownResult(result)]
            if [tp.position[0], tp.position[2]] == [14.0, 15.0] && tp.heading == 0.5 && *result == ok(42)),
        "{within:?}"
    );
    quiet(&mut bot).await;

    let (mut dead, _, _) = world.join("Dead", ids[1]).await;
    assert_eq!(
        town_replies(&mut dead, 43).await,
        [ServerMessage::TownResult(TownResult {
            seq: 43,
            code: TownCode::Dead
        })]
    );
    quiet(&mut dead).await;
    let saved = world.saved(ids[1]).await;
    assert_eq!((saved.zone, saved.position), (1, [6.0, 0.0, 4.0]));
    world.end().await;
}
