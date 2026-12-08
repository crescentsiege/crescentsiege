use cs_bot::proto::{
    AttackKind, AttackResult, Death, EntityAction, EntityId, EntityMove, EntitySpawn, LevelChange, Notice,
    SelfStats, Teleport, ZoneChange, entity_state_bits,
};

use super::*;
use crate::network_support::receive_matching;

const TEMPLATE: u32 = 1;
const NPC_POSITION: [f32; 3] = [5.0, 0.0, 4.0];
const NPC_HEADING: f32 = 1.25;
const RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function(attacker)
        return {hp = if attacker.kind == "player" then 10 else 12, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    death_penalty = function(victim, killer, cause)
        assert(victim.hp == 0 and cause == "other")
        if killer then
            assert(killer.template.id == 1)
            return 7
        end
        return 4
    end,
}
"#;

struct Player {
    bot: Bot,
    character: CharId,
    entity: EntityId,
}

struct Replay {
    server: Server,
    _work: TempDir,
    player: Player,
    watcher: Player,
    offline: CharId,
}

impl Replay {
    async fn start() -> Self {
        let release = build_synthetic_release(ReleaseOverrides {
            extra_files: BTreeMap::from([
                (
                    "profile/profile.toml",
                    "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['looks', 'level', 'npc', 'regen']\n",
                ),
                (
                    "profile/level.toml",
                    "experience_mode = 'per_level'\ncan_lose = true\n",
                ),
                ("profile/npc.toml", "corpse_time = 0.25\n"),
                ("profile/regen.toml", "interval = 600.0\n"),
                (
                    "zones/synthetic.cszsrv",
                    "format = 1\nstart = { position = [4.0, 0.0, 4.0], heading = 0.0 }\n",
                ),
                ("tables/npc_templates.toml", "[[row]]\nid = 1\nnation = 2\n"),
                (
                    "tables/npc_combat.toml",
                    "[[row]]\nid = 1\nhp_max = 15\nsearch_range = 12.0\nchase_range = 12.0\nattack_range = 4.0\naggression = 'aggressive'\n",
                ),
                (
                    "tables/levels.toml",
                    "[[row]]\nlevel = 1\nexperience = 50\n[[row]]\nlevel = 2\nexperience = 60\n[[row]]\nlevel = 3\nexperience = 70\n",
                ),
                ("profile/rules/replay.luau", RULES),
            ]),
            ..Default::default()
        });
        let (work, _, mut config, tls) = fixture(&release);
        config.manual_zone_ticks_for_test = true;
        seed(&config, &["Replayer", "Watcher", "Offline"]);
        let db = SqliteStorage::open_default(&config.storage.path).unwrap();
        let player = setup(&db, "Replayer", "Replayer", 1, [4.0, 0.0, 4.0]);
        let watcher = setup(&db, "Watcher", "Watcher", 1, [6.0, 0.0, 4.0]);
        let offline = setup(&db, "Offline", "Offline", 1, [7.0, 0.0, 4.0]);
        for id in [player, watcher] {
            let mut stored = db.load_character(id).unwrap().unwrap();
            stored.state.experience = 10;
            db.save_character_state(id, &stored.state).unwrap();
        }
        drop(db);
        let server = Server::start(config).await.unwrap();
        let (bot, entry) = enter(&server, tls.clone(), "Replayer", player).await;
        let player = Player {
            bot,
            character: player,
            entity: entry.entity,
        };
        let (bot, entry) = enter(&server, tls, "Watcher", watcher).await;
        let watcher = Player {
            bot,
            character: watcher,
            entity: entry.entity,
        };
        Self {
            server,
            _work: work,
            player,
            watcher,
            offline,
        }
    }

    async fn spawn(&self) -> EntityId {
        self.server
            .spawn_npc_for_test(WORLD, 1, TEMPLATE, NPC_POSITION, NPC_HEADING, true)
            .await
            .unwrap()
    }
}

async fn spawn_seen(bot: &mut Bot, id: EntityId) -> EntitySpawn {
    let ServerMessage::EntitySpawn(spawn) = receive_matching(
        bot,
        "EntitySpawn",
        |msg| matches!(msg, ServerMessage::EntitySpawn(spawn) if spawn.id == id),
    )
    .await
    else {
        unreachable!()
    };
    spawn
}

async fn movement_seen(bot: &mut Bot, id: EntityId) -> EntityMove {
    let ServerMessage::EntityMove(movement) = receive_matching(
        bot,
        "EntityMove",
        |msg| matches!(msg, ServerMessage::EntityMove(movement) if movement.id == id),
    )
    .await
    else {
        unreachable!()
    };
    movement
}

async fn death_seen(bot: &mut Bot, id: EntityId, killer: Option<EntityId>) {
    assert_eq!(
        receive_matching(
            bot,
            "Death",
            |msg| matches!(msg, ServerMessage::Death(death) if death.id == id)
        )
        .await,
        ServerMessage::Death(Death { id, killer }),
    );
}

async fn stats_seen(bot: &mut Bot) -> SelfStats {
    let ServerMessage::SelfStats(stats) =
        receive_matching(bot, "SelfStats", |msg| matches!(msg, ServerMessage::SelfStats(_))).await
    else {
        unreachable!()
    };
    stats
}

async fn level_seen(bot: &mut Bot, id: EntityId, level: u16) -> LevelChange {
    let ServerMessage::LevelChange(change) = receive_matching(
        bot,
        "LevelChange",
        |msg| matches!(msg, ServerMessage::LevelChange(change) if change.id == id),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(change.level, level);
    change
}

async fn strike_seen(bot: &mut Bot, attacker: EntityId) -> AttackResult {
    let ServerMessage::AttackResult(hit) = receive_matching(
        bot,
        "strike",
        |msg| matches!(msg, ServerMessage::AttackResult(hit) if hit.attacker == attacker),
    )
    .await
    else {
        unreachable!()
    };
    hit
}

fn npc_activity(message: &ServerMessage, npc: EntityId) -> bool {
    matches!(message, ServerMessage::AttackResult(attack) if attack.attacker == npc)
        || matches!(message, ServerMessage::EntityMove(movement) if movement.id == npc)
}

#[tokio::test]
async fn spawn_npc_for_test() {
    let mut replay = Replay::start().await;
    let position = [5.0, 9.5, 4.0];
    let npc = replay
        .server
        .spawn_npc_for_test(WORLD, 1, TEMPLATE, position, NPC_HEADING, true)
        .await
        .unwrap();
    let seen = spawn_seen(&mut replay.watcher.bot, npc).await;
    assert_eq!(
        (seen.template, seen.position, seen.heading),
        (TEMPLATE, position, NPC_HEADING)
    );
    assert!(seen.name.is_empty());
    assert!(
        replay
            .server
            .spawn_npc_for_test(WORLD, 1, u32::MAX, position, NPC_HEADING, true)
            .await
            .is_err()
    );

    advance_ticks(&replay.server, 40).await;
    zone_barrier(&mut replay.watcher.bot, npc, |msg| npc_activity(msg, npc)).await;

    // A real player swing damages the held NPC, and it cannot retaliate.
    let player = &mut replay.player;
    player.bot.attack_start(npc).unwrap();
    zone_barrier(&mut player.bot, npc, |_| false).await;
    advance_ticks(&replay.server, 1).await;
    let hit = strike_seen(&mut replay.watcher.bot, player.entity).await;
    assert_eq!((hit.target, hit.damage), (npc, 10));
    advance_ticks(&replay.server, 80).await;
    death_seen(&mut replay.watcher.bot, npc, Some(player.entity)).await;
    receive_matching(&mut replay.watcher.bot, "NPC corpse despawn", |msg| {
        matches!(msg, ServerMessage::EntityDespawn(despawn) if despawn.id == npc && despawn.reason == EntityDespawnReason::Died)
    }).await;
    assert!(replay.server.release_npc_for_test(WORLD, 1, npc).await.is_err());
    advance_ticks(&replay.server, 120).await;
    zone_barrier(&mut replay.watcher.bot, player.entity, |msg| {
        npc_activity(msg, npc)
            || matches!(msg, ServerMessage::EntitySpawn(spawn) if spawn.template == TEMPLATE)
    })
    .await;
    replay.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn release_npc_for_test() {
    let mut replay = Replay::start().await;
    let npc = replay.spawn().await;
    advance_ticks(&replay.server, 40).await;
    zone_barrier(&mut replay.watcher.bot, npc, |msg| npc_activity(msg, npc)).await;
    replay.server.release_npc_for_test(WORLD, 1, npc).await.unwrap();
    advance_ticks(&replay.server, 60).await;
    assert_eq!(strike_seen(&mut replay.watcher.bot, npc).await.damage, 12);
    assert!(replay.server.release_npc_for_test(WORLD, 2, npc).await.is_err());
    replay.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn kill_character_for_test() {
    let mut replay = Replay::start().await;
    let npc = replay.spawn().await;
    let Player {
        bot,
        entity,
        character,
    } = &mut replay.player;
    assert!(
        replay
            .server
            .kill_character_for_test(*character, Some(u32::MAX))
            .await
            .is_err()
    );
    replay
        .server
        .kill_character_for_test(*character, Some(npc))
        .await
        .unwrap();
    death_seen(bot, *entity, Some(npc)).await;
    let stats = stats_seen(bot).await;
    assert_eq!((stats.hp, stats.experience, stats.hp_source), (0, 3, Some(npc)));
    death_seen(&mut replay.watcher.bot, *entity, Some(npc)).await;
    receive_matching(&mut replay.watcher.bot, "dead entity state", |msg| {
        matches!(msg, ServerMessage::EntityState(state) if state.id == *entity && state.state & entity_state_bits::DEAD != 0)
    }).await;
    assert!(
        replay
            .server
            .kill_character_for_test(*character, None)
            .await
            .is_err()
    );
    let Player {
        bot,
        entity,
        character,
    } = &mut replay.watcher;
    replay
        .server
        .kill_character_for_test(*character, None)
        .await
        .unwrap();
    death_seen(bot, *entity, None).await;
    let stats = stats_seen(bot).await;
    assert_eq!((stats.hp, stats.experience, stats.hp_source), (0, 6, None));
    replay.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn add_experience_for_test() {
    let mut replay = Replay::start().await;
    assert!(
        replay
            .server
            .add_experience_for_test(replay.offline, 1)
            .await
            .is_err()
    );
    let Player {
        bot,
        entity,
        character,
    } = &mut replay.player;
    for (delta, level, experience) in [(110, 3, 10), (-17, 2, 53), (i64::MIN, 1, 0)] {
        replay
            .server
            .add_experience_for_test(*character, delta)
            .await
            .unwrap();
        assert_eq!(
            level_seen(bot, *entity, level).await.own.unwrap().experience,
            experience
        );
        assert_eq!(stats_seen(bot).await.experience, experience);
        assert!(
            level_seen(&mut replay.watcher.bot, *entity, level)
                .await
                .own
                .is_none()
        );
    }
    replay.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn place_character_for_test() {
    let mut replay = Replay::start().await;
    let Player {
        bot,
        entity,
        character,
    } = &mut replay.player;
    let viewer = &mut replay.watcher;
    let (position, heading) = ([7.0, 15.25, 5.0], 2.5);
    assert!(
        replay
            .server
            .place_character_for_test(*character, 99, position, heading)
            .await
            .is_err()
    );
    replay
        .server
        .place_character_for_test(*character, 1, position, heading)
        .await
        .unwrap();
    assert_eq!(
        receive_matching(bot, "Teleport", |msg| matches!(msg, ServerMessage::Teleport(_))).await,
        ServerMessage::Teleport(Teleport { position, heading }),
    );
    advance_ticks(&replay.server, 4).await;
    let movement = movement_seen(&mut viewer.bot, *entity).await;
    assert_eq!(
        (movement.position, movement.heading, movement.mode),
        (position, heading, MoveMode::Stop)
    );

    let (position, heading) = ([8.0, 17.5, 8.0], 3.0);
    replay
        .server
        .place_character_for_test(*character, 2, position, heading)
        .await
        .unwrap();
    assert_eq!(
        receive_matching(bot, "ZoneChange", |msg| matches!(
            msg,
            ServerMessage::ZoneChange(_)
        ))
        .await,
        ServerMessage::ZoneChange(ZoneChange {
            zone: 2,
            position,
            heading
        }),
    );
    receive_matching(&mut viewer.bot, "old-zone despawn", |msg| {
        matches!(msg, ServerMessage::EntityDespawn(despawn) if despawn.id == *entity && despawn.reason == EntityDespawnReason::Zone)
    }).await;
    assert!(
        replay
            .server
            .place_character_for_test(*character, 1, position, heading)
            .await
            .is_err()
    );
    timeout(WAIT, bot.zone_ready(2)).await.unwrap().unwrap();
    replay
        .server
        .place_character_for_test(viewer.character, 2, [9.0, 0.0, 8.0], 0.0)
        .await
        .unwrap();
    receive_matching(&mut viewer.bot, "ZoneChange", |msg| {
        matches!(msg, ServerMessage::ZoneChange(_))
    })
    .await;
    let entry = timeout(WAIT, viewer.bot.zone_ready(2)).await.unwrap().unwrap();
    let seen = entry.entities.iter().find(|seen| seen.id == *entity).unwrap();
    assert_eq!((seen.position, seen.heading), (position, heading));
    replay.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn send_to_character_for_test() {
    let mut replay = Replay::start().await;
    let notice = ServerMessage::Notice(Notice {
        kind: "notice_top".into(),
        text: None,
        args: Vec::new(),
        literal: Some("The harbor is open.".into()),
        from: Some("Harbormaster".into()),
    });
    assert!(
        !replay
            .server
            .send_to_character_for_test(replay.offline, notice.clone())
            .await
    );
    assert!(
        replay
            .server
            .send_to_character_for_test(replay.player.character, notice.clone())
            .await
    );
    assert_eq!(
        receive_matching(&mut replay.player.bot, "top notice", |msg| matches!(
            msg,
            ServerMessage::Notice(_)
        ))
        .await,
        notice,
    );
    zone_barrier(&mut replay.watcher.bot, replay.player.entity, |msg| {
        msg == &notice
    })
    .await;
    replay.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn npc_move_for_test() {
    let mut replay = Replay::start().await;
    let npc = replay.spawn().await;
    let to = [8.0, 3.5, NPC_POSITION[2]];
    assert!(
        replay
            .server
            .npc_move_for_test(WORLD, 1, npc, to, Some(f32::NAN))
            .await
            .is_err()
    );
    replay
        .server
        .npc_move_for_test(WORLD, 1, npc, to, Some(3.5))
        .await
        .unwrap();
    advance_ticks(&replay.server, 4).await;
    let seen = movement_seen(&mut replay.watcher.bot, npc).await;
    assert_eq!(
        (seen.position, seen.heading, seen.mode, seen.speed),
        (to, std::f32::consts::FRAC_PI_2, MoveMode::Run, Some(3.5))
    );
    replay.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn npc_turn_for_test() {
    let mut replay = Replay::start().await;
    let npc = replay.spawn().await;
    assert!(
        replay
            .server
            .npc_turn_for_test(WORLD, 1, replay.player.entity, 2.0)
            .await
            .is_err()
    );
    replay.server.npc_turn_for_test(WORLD, 1, npc, 2.0).await.unwrap();
    advance_ticks(&replay.server, 4).await;
    let seen = movement_seen(&mut replay.watcher.bot, npc).await;
    assert_eq!(
        (seen.position, seen.heading, seen.mode, seen.speed),
        (NPC_POSITION, 2.0, MoveMode::Stop, None)
    );
    replay.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn npc_action_for_test() {
    let mut replay = Replay::start().await;
    let npc = replay.spawn().await;
    assert!(
        replay
            .server
            .npc_action_for_test(WORLD, 2, npc, 45)
            .await
            .is_err()
    );
    replay
        .server
        .npc_action_for_test(WORLD, 1, npc, 45)
        .await
        .unwrap();
    assert_eq!(
        receive_matching(&mut replay.watcher.bot, "NPC action", |msg| {
            matches!(msg, ServerMessage::EntityAction(action) if action.id == npc)
        })
        .await,
        ServerMessage::EntityAction(EntityAction {
            id: npc,
            action: 45,
            target: None
        }),
    );
    replay.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn npc_attack_for_test() {
    let mut replay = Replay::start().await;
    let npc = replay.spawn().await;
    let target = replay.player.entity;
    assert!(
        replay
            .server
            .npc_attack_for_test(WORLD, 1, npc, u32::MAX)
            .await
            .is_err()
    );
    replay
        .server
        .npc_attack_for_test(WORLD, 1, npc, target)
        .await
        .unwrap();
    let seen = strike_seen(&mut replay.watcher.bot, npc).await;
    assert_eq!(
        (seen.target, seen.kind, seen.damage),
        (target, Some(AttackKind::Strike), 12)
    );
    let stats = stats_seen(&mut replay.player.bot).await;
    assert_eq!((stats.hp, stats.hp_source), (88, Some(npc)));
    advance_ticks(&replay.server, 40).await;
    zone_barrier(&mut replay.watcher.bot, npc, |msg| npc_activity(msg, npc)).await;
    replay.server.shutdown().await.unwrap();
}
