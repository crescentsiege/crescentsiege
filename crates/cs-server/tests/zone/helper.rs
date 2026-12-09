use cs_bot::proto::{TownCode, TownResult, TownReturn};
use cs_pack_core::Role as AssetRole;

use super::{ground::receive, *};

fn release<'a>(profile: &'a str, rules: &'a str, mut overrides: ReleaseOverrides<'a>) -> BuiltRelease {
    overrides.extra_files.insert(
        "profile/profile.toml",
        "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.20'\n[parts]\nvalues = ['looks', 'helper_world']\n",
    );
    overrides
        .extra_files
        .insert(cs_profile::engine::helper_server::FILE, profile);
    overrides
        .asset_roles
        .insert(cs_profile::engine::helper_server::FILE, AssetRole::Server);
    overrides.extra_files.insert("profile/rules/helper.luau", rules);
    build_synthetic_release(overrides)
}

struct HelperWorld {
    _work: TempDir,
    server: Server,
    tls: BotTls,
}

impl HelperWorld {
    async fn start(release: &BuiltRelease, players: &[(&str, u16, u32)]) -> (Self, Vec<CharId>) {
        let (work, _, mut config, tls) = fixture(release);
        config.login.password_hash.memory_kib = 1024;
        #[cfg(feature = "test-hooks")]
        {
            config.manual_zone_ticks_for_test = true;
        }
        seed(
            &config,
            &players.iter().map(|(name, _, _)| *name).collect::<Vec<_>>(),
        );
        let db = SqliteStorage::open_default(&config.storage.path).unwrap();
        let chars = players
            .iter()
            .map(|&(name, zone, hp)| {
                let id = setup(&db, name, name, zone, [6.0, 0.0, 4.0]);
                let mut character = db.load_character(id).unwrap().unwrap();
                character.state.hp = hp;
                character.state.heading = 0.75;
                db.save_character_state(id, &character.state).unwrap();
                id
            })
            .collect();
        drop(db);
        let server = Server::start(config).await.unwrap();
        (
            Self {
                _work: work,
                server,
                tls,
            },
            chars,
        )
    }

    async fn enter(&self, account: &str, id: CharId) -> (Bot, EnterWorld) {
        enter(&self.server, self.tls.clone(), account, id).await
    }
}

async fn town(bot: &mut Bot, seq: u16, code: TownCode) -> Vec<ServerMessage> {
    bot.town_return(TownReturn { seq }).unwrap();
    let mut moves = Vec::new();
    let result = receive(bot, |message| match message {
        ServerMessage::TownResult(result) => Some(result),
        message @ (ServerMessage::Teleport(_) | ServerMessage::ZoneChange(_)) => {
            moves.push(message);
            None
        }
        ServerMessage::Notice(notice) => unreachable!("unexpected notice: {notice:?}"),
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

fn helper_message(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::TownResult(_) | ServerMessage::Teleport(_) | ServerMessage::ZoneChange(_)
    )
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_hls_01_town_checks_order_and_reports_one_result() {
    let profile = "[town]\ncooldown = 30\nrefuse_zones = [2]\nmin_hp_percent = 60\n";
    let rules = r#"return {
        regen = function() return { hp = 0, mp = 0 } end,
        town_allowed = function(player)
            assert(player.kind == "player" and player.character_id ~= nil)
            return if player.name == "RuleDenied" or player.hp < 60 then "other" else "ok"
        end,
    }"#;
    let players = [
        ("Returning", 1, 60),
        ("Low", 1, 59),
        ("RuleDenied", 1, 60),
        ("Forbidden", 2, 1),
        ("Pending", 1, 100),
    ];
    let (world, ids) =
        HelperWorld::start(&release(profile, rules, ReleaseOverrides::default()), &players).await;
    let (mut returning, first) = world.enter("Returning", ids[0]).await;
    let locks = |character, zone, flags| {
        world
            .server
            .set_character_movement_locks_for_test(WORLD, zone, character, flags)
    };
    assert_teleport(&town(&mut returning, 1, TownCode::Ok).await, [7.0, 7.0], 0.0);
    assert!(locks(ids[0], 1, [true, false, true]).await);
    assert!(town(&mut returning, 2, TownCode::Cooldown).await.is_empty());
    assert!(matches!(
        world
            .server
            .test_combat(WORLD, 1, cs_server::server::CombatTestCommand::Kill(first.entity))
            .await,
        Some(cs_server::server::CombatTestReply::Applied)
    ));
    assert!(town(&mut returning, 3, TownCode::Dead).await.is_empty());
    session_barrier(&mut returning, helper_message).await;

    let (mut forbidden, _) = world.enter("Forbidden", ids[3]).await;
    assert!(locks(ids[3], 2, [true, false, true]).await);
    assert!(town(&mut forbidden, 4, TownCode::Stunned).await.is_empty());
    assert!(locks(ids[3], 2, [false, false, true]).await);
    assert!(town(&mut forbidden, 5, TownCode::NotAllowed).await.is_empty());
    assert!(locks(ids[3], 2, [false; 3]).await);
    assert!(town(&mut forbidden, 6, TownCode::Zone).await.is_empty());
    session_barrier(&mut forbidden, helper_message).await;

    let (mut low, _) = world.enter("Low", ids[1]).await;
    assert!(town(&mut low, 7, TownCode::Hp).await.is_empty());
    let (mut denied, _) = world.enter("RuleDenied", ids[2]).await;
    assert!(town(&mut denied, 8, TownCode::Other).await.is_empty());
    session_barrier(&mut denied, helper_message).await;

    let (mut pending, entry) = world.enter("Pending", ids[4]).await;
    assert_teleport(&town(&mut pending, 1, TownCode::Ok).await, [7.0, 7.0], 0.0);
    assert!(locks(ids[4], 1, [true, false, true]).await);
    assert!(matches!(
        world
            .server
            .test_combat(
                WORLD,
                1,
                cs_server::server::CombatTestCommand::TownReturnDuringTransfer {
                    player: entry.entity,
                    to_zone: 2,
                    seq: 2,
                }
            )
            .await,
        Some(cs_server::server::CombatTestReply::Applied)
    ));
    let mut transfer_seen = false;
    let busy = receive(&mut pending, |message| match message {
        ServerMessage::ZoneChange(change) => {
            assert_eq!(change.zone, 2);
            transfer_seen = true;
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
    if !transfer_seen {
        receive(&mut pending, |message| match message {
            ServerMessage::ZoneChange(change) => Some(change),
            ServerMessage::TownResult(result) => unreachable!("duplicate town result: {result:?}"),
            _ => None,
        })
        .await;
    }
    timeout(WAIT, pending.zone_ready(2)).await.unwrap().unwrap();
    let stats = world.server.zone_tick_stats();
    let zone = |id| stats.iter().find(|stats| stats.zone == id).unwrap();
    for code in [
        TownCode::Dead,
        TownCode::Busy,
        TownCode::Cooldown,
        TownCode::Hp,
        TownCode::Other,
    ] {
        assert!(zone(1).town_refusals.contains(&(code, 1)));
    }
    for code in [TownCode::Stunned, TownCode::NotAllowed, TownCode::Zone] {
        assert!(zone(2).town_refusals.contains(&(code, 1)));
    }
    world.server.shutdown().await.unwrap();

    let disabled = release(
        "[town]\nenabled = false\nrefuse_zones = [1]\n",
        "return {}",
        ReleaseOverrides::default(),
    );
    let (world, ids) = HelperWorld::start(&disabled, &[("Alive", 1, 100), ("Dead", 1, 0)]).await;
    let (mut alive, _) = world.enter("Alive", ids[0]).await;
    let (mut dead, _) = world.enter("Dead", ids[1]).await;
    assert!(town(&mut alive, 9, TownCode::NotAllowed).await.is_empty());
    assert!(town(&mut dead, 10, TownCode::Dead).await.is_empty());
    world.server.shutdown().await.unwrap();

    let unchecked = release(
        "[town]\nserver_checks = false\nrefuse_zones = [1]\nmin_hp_percent = 100\n",
        "return {}",
        ReleaseOverrides::default(),
    );
    let (world, ids) = HelperWorld::start(&unchecked, &[("Exempt", 1, 1)]).await;
    let (mut bot, _) = world.enter("Exempt", ids[0]).await;
    assert!(
        world
            .server
            .set_character_movement_locks_for_test(WORLD, 1, ids[0], [true, false, true])
            .await
    );
    assert_teleport(&town(&mut bot, 11, TownCode::Ok).await, [7.0, 7.0], 0.0);
    session_barrier(&mut bot, helper_message).await;
    world.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_hls_02_town_point_precedence_fallback_and_warp_order() {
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
    let release_with_points = release(
        profile,
        NO_REGEN,
        ReleaseOverrides {
            extra_files: BTreeMap::from([("tables/respawn_points.toml", points)]),
            ..Default::default()
        },
    );
    let (world, ids) = HelperWorld::start(&release_with_points, &[("Returning", 1, 100)]).await;
    let (mut bot, _) = world.enter("Returning", ids[0]).await;
    let moves = town(&mut bot, 12, TownCode::Ok).await;
    assert!(matches!(moves.as_slice(), [ServerMessage::ZoneChange(change)]
        if change.zone == 2 && [change.position[0], change.position[2]] == [12.0, 13.0] && change.heading == 0.5));
    bot.town_return(TownReturn { seq: 13 }).unwrap();
    timeout(WAIT, bot.zone_ready(2)).await.unwrap().unwrap();
    let now = town(&mut bot, 14, TownCode::Ok).await;
    assert_teleport(&now, [14.0, 15.0], 0.5);
    #[cfg(feature = "test-hooks")]
    assert!(matches!(
        world
            .server
            .test_combat(WORLD, 2, cs_server::server::CombatTestCommand::AdvanceTicks(1))
            .await,
        Some(cs_server::server::CombatTestReply::TickTimes { .. })
    ));
    #[cfg(not(feature = "test-hooks"))]
    wait_for_ticks(&world.server, 2, 1).await;
    assert_teleport(&town(&mut bot, 15, TownCode::Ok).await, [14.0, 15.0], 0.5);
    session_barrier(&mut bot, helper_message).await;
    world.server.shutdown().await.unwrap();

    let no_point = release("[town]\nsources = []\n", NO_REGEN, ReleaseOverrides::default());
    let (world, ids) = HelperWorld::start(&no_point, &[("NoPoint", 1, 100)]).await;
    let (mut bot, _) = world.enter("NoPoint", ids[0]).await;
    assert!(town(&mut bot, 16, TownCode::NoPoint).await.is_empty());
    session_barrier(&mut bot, helper_message).await;
    world.server.shutdown().await.unwrap();
}

/// HLS-004: an accepted town return writes one `debug` record with the zone, where the player
/// stood and where it went; a refused one writes none (it is counted, t_hls_01).
#[tokio::test]
async fn hls_004_accepted_town_return_is_logged_at_debug_with_zone_from_and_to() {
    use tracing::instrument::WithSubscriber as _;
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::hls_004_accepted_town_return_is_logged_at_debug_with_zone_from_and_to"
    )) {
        return;
    }

    let release = release("[town]\ncooldown = 30\n", NO_REGEN, ReleaseOverrides::default());
    let log = SeedLog::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(move || writer.clone())
        .finish();
    let (world, ids) = HelperWorld::start(&release, &[("Returning", 1, 100)])
        .with_subscriber(subscriber)
        .await;
    let (mut bot, _) = world.enter("Returning", ids[0]).await;
    assert_teleport(&town(&mut bot, 1, TownCode::Ok).await, [7.0, 7.0], 0.0);
    assert!(town(&mut bot, 2, TownCode::Cooldown).await.is_empty());
    session_barrier(&mut bot, helper_message).await;
    world.server.shutdown().await.unwrap();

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
    let record = records[0];
    for part in [
        "DEBUG",
        " zone=1 ",
        " to_zone=1 ",
        " from=[6.0, 0.0, 4.0] ",
        " to=[7.0, ",
    ] {
        assert!(record.contains(part), "{part:?} missing from {record}");
    }
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_hls_03_recommend_visible_player_once_per_cooldown_without_reply() {
    use cs_bot::proto::{EntityKind, Recommend};
    use cs_pack_core::AssetKind;
    use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply};
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_hls_03_recommend_visible_player_once_per_cooldown_without_reply"
    )) {
        return;
    }

    let audit = super::super::network_support::Audit::default();
    let _audit_guard = tracing::subscriber::set_default(audit.subscriber("cs_server::zone::events"));
    let npc = "\n[[spawn]]\ntemplate = 1\nposition = [6.0, 0.0, 5.0]\nheading = 0.0\n";
    let zone = format!("format = 1\nstart = {{ position = [7.0, 0.0, 7.0], heading = 0.0 }}\n{npc}");
    let strings = cs_formats::strings::parse_source(
        "en",
        "test",
        b"test.recommended='You were recommended'\ntest.recommend_sent='You recommended a player'",
    )
    .unwrap();
    let strings = cs_formats::strings::write(&strings).unwrap();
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
    let release = release(
        "[recommend]\ncooldown = 2\n",
        rules,
        ReleaseOverrides {
            extra_files: BTreeMap::from([
                ("zones/synthetic.cszsrv", zone.as_str()),
                ("tables/npc_templates.toml", "[[row]]\nid = 1\n"),
                (
                    "tables/npc_combat.toml",
                    "[[row]]\nid = 1\naggression = 'peaceful'\n",
                ),
            ]),
            extra_assets: BTreeMap::from([(
                "strings/en/test.csstr",
                (AssetKind::Strings, AssetRole::Client, strings),
            )]),
            ..Default::default()
        },
    );
    let players = [("Visible", 1, 100), ("Sender", 1, 0), ("Unseen", 2, 100)];
    let (world, ids) = HelperWorld::start(&release, &players).await;
    let (mut recipient, visible) = world.enter("Visible", ids[0]).await;
    let (_unseen, unseen) = world.enter("Unseen", ids[2]).await;
    let mut sender = super::world(&world.server, world.tls.clone(), "Sender").await;
    let entry = timeout(WAIT, sender.select_character(ids[1].0))
        .await
        .unwrap()
        .unwrap();
    let near = timeout(WAIT, sender.zone_ready(1)).await.unwrap().unwrap();
    let npc = near
        .entities
        .iter()
        .find(|e| matches!(e.kind, EntityKind::Npc | EntityKind::Monster))
        .unwrap()
        .id;

    let command = |command| world.server.test_combat(WORLD, 1, command);
    let assert_counts = async |count| {
        let storage = world.server.storage();
        let visible = storage.load_character(ids[0]).unwrap().await.unwrap().unwrap();
        assert_eq!(visible.state.events.vars.get("recommendations"), Some(&count));
        let sender = storage.load_character(ids[1]).unwrap().await.unwrap().unwrap();
        assert!(!sender.state.events.vars.contains_key("recommendations"));
        let vars = storage.world_variables(WORLD).unwrap().await.unwrap();
        assert_eq!(vars.get("recommendations"), Some(&count));
    };
    assert!(matches!(
        command(Command::WatchRuleInputs(vec!["recommend".into()])).await,
        Some(Reply::Applied)
    ));
    for target in [entry.entity, unseen.entity, npc, visible.entity, visible.entity] {
        sender.recommend(Recommend { target }).unwrap();
    }
    recommendation_notice(&mut sender, "test.recommend_sent", "Visible").await;
    recommendation_notice(&mut recipient, "test.recommended", "Sender").await;
    // The sender's TownReturn provides an ordered acknowledgement even while dead.
    assert!(town(&mut sender, 1, TownCode::Dead).await.is_empty());
    zone_barrier(&mut recipient, visible.entity, recommendation_message).await;
    assert_counts(1).await;
    let Some(Reply::RuleInputs(calls)) = command(Command::TakeRuleInputs).await else {
        unreachable!()
    };
    let calls = &calls["recommend"];
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0][0].field("id"),
        Some(cs_script::Value::Int(entry.entity.into()))
    );
    assert_eq!(
        calls[0][1].field("id"),
        Some(cs_script::Value::Int(visible.entity.into()))
    );

    assert!(matches!(
        command(Command::AdvanceTicks(39)).await,
        Some(Reply::TickTimes { .. })
    ));
    sender
        .recommend(Recommend {
            target: visible.entity,
        })
        .unwrap();
    assert!(town(&mut sender, 2, TownCode::Dead).await.is_empty());
    assert!(
        matches!(command(Command::TakeRuleInputs).await, Some(Reply::RuleInputs(calls)) if calls.is_empty())
    );
    assert_counts(1).await;
    assert!(matches!(
        command(Command::AdvanceTicks(1)).await,
        Some(Reply::TickTimes { .. })
    ));
    sender
        .recommend(Recommend {
            target: visible.entity,
        })
        .unwrap();
    recommendation_notice(&mut sender, "test.recommend_sent", "Visible").await;
    recommendation_notice(&mut recipient, "test.recommended", "Sender").await;
    assert!(town(&mut sender, 3, TownCode::Dead).await.is_empty());
    assert!(
        matches!(command(Command::TakeRuleInputs).await, Some(Reply::RuleInputs(calls)) if calls["recommend"].len() == 1)
    );
    assert_counts(2).await;

    let db = rusqlite::Connection::open(&world.server.config().storage.path).unwrap();
    db.execute_batch("CREATE TRIGGER reject_recommendation BEFORE UPDATE ON world_vars BEGIN SELECT RAISE(ABORT, 'test refusal'); END;")
        .unwrap();
    advance_ticks(&world.server, 40).await;
    sender
        .recommend(Recommend {
            target: visible.entity,
        })
        .unwrap();
    audit.wait_for("recommendation commit failed").await;
    assert_counts(2).await;
    session_barrier(&mut sender, recommendation_message).await;
    zone_barrier(&mut recipient, visible.entity, recommendation_message).await;
    world.server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
async fn recommendation_notice(bot: &mut Bot, text: &str, arg: &str) {
    use super::super::network_support::receive_matching;

    let ServerMessage::Notice(notice) = receive_matching(bot, text, |message| {
        assert!(
            !helper_message(message),
            "unexpected recommendation reply: {message:?}"
        );
        matches!(message, ServerMessage::Notice(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(notice.kind, "system");
    assert_eq!(notice.text.as_deref(), Some(text));
    assert_eq!(notice.args, [arg]);
}

#[cfg(feature = "test-hooks")]
fn recommendation_message(message: &ServerMessage) -> bool {
    helper_message(message) || matches!(message, ServerMessage::Notice(_))
}
