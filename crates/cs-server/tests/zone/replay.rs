use cs_bot::proto::{
    AttackKind, AttackOutcome, AttackResult, Death, EntityAction, EntityId, EntityMove, EntitySpawn,
    ItemCode, LevelChange, Notice, NpcWindow, QuestCounter, SelfStats, Teleport, ZoneChange,
    entity_state_bits,
};
use cs_formats::strings;
use cs_pack_core::{AssetKind, Role as AssetRole};
use cs_server::server::{CombatTestCommand, CombatTestReply, ReplayHookError, ReplayHookErrorKind};
use cs_storage::{QuestRecord, QuestStatus};

use super::*;
use crate::network_support::receive_matching;

const TEMPLATE: u32 = 1;
/// The template of the synthetic zone's own spawn, which only `Replay::with_zone_spawn` places.
const ZONE_TEMPLATE: u32 = 2;
const ZONE_SPAWN: &str =
    "[[spawn]]\ntemplate = 2\nposition = [5.0, 0.0, 5.0]\nheading = 0.5\nrespawn = 0.25\n";
/// A monster worth `KILL_EXPERIENCE` that the kill quest `KILL_QUEST` counts.
const QUARRY: u32 = 3;
const KILL_EXPERIENCE: u64 = 20;
const KILL_QUEST: u32 = 41;
/// A talking NPC of type `TEMPLATE_TYPE` whose menu `menu_allowed` refuses to `REFUSED_TYPE`.
const MENU_NPC: u32 = 4;
const TEMPLATE_TYPE: u8 = 7;
/// The type of template 5, which opens menu 1 too; `menu_allowed` refuses it.
const REFUSED_TYPE: u8 = 9;
/// The type of templates 6 and 7: the lower id, 6, routes it, to `ROUTED_MENU` (Q-1749).
const ROUTED_TYPE: u8 = 11;
const ROUTED_MENU: u16 = 2;
/// The synthetic zone's own spawn of `MENU_NPC`, for the typed adoption.
const MENU_SPAWN: &str =
    "[[spawn]]\ntemplate = 4\nposition = [5.0, 0.0, 5.0]\nheading = 0.5\nrespawn = 0.25\n";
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
    menu_allowed = function(character, npc, menu, choice)
        if npc.template.type == 9 then
            return { code = "not_allowed" }
        end
        return { code = "ok" }
    end,
}
"#;
const TEMPLATES: &str = "[[row]]\nid = 1\nnation = 2\n[[row]]\nid = 2\nnation = 2\n[[row]]\nid = 3\nnation = 2\n\
    [[row]]\nid = 4\nkind = 'npc'\ntype = 7\nnation = 2\n[[row]]\nid = 5\nkind = 'npc'\ntype = 9\nnation = 2\n\
    [[row]]\nid = 6\nkind = 'npc'\ntype = 11\nnation = 2\n[[row]]\nid = 7\nkind = 'npc'\ntype = 11\nnation = 2\n";
const COMBAT: &str = "[[row]]\nid = 1\nhp_max = 15\nsearch_range = 12.0\nchase_range = 12.0\nattack_range = 4.0\naggression = 'aggressive'\n\
    [[row]]\nid = 2\nhp_max = 15\nsearch_range = 12.0\nchase_range = 12.0\nattack_range = 4.0\naggression = 'aggressive'\n\
    [[row]]\nid = 3\nhp_max = 15\nexperience = 20\naggression = 'peaceful'\n\
    [[row]]\nid = 4\naggression = 'peaceful'\nmenu = 1\n[[row]]\nid = 5\naggression = 'peaceful'\nmenu = 1\n\
    [[row]]\nid = 6\naggression = 'peaceful'\nmenu = 2\n[[row]]\nid = 7\naggression = 'peaceful'\nmenu = 3\n";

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
        Self::start_with("").await
    }

    async fn with_zone_spawn() -> Self {
        Self::start_with(ZONE_SPAWN).await
    }

    async fn start_with(spawns: &str) -> Self {
        let zone = format!("format = 1\nstart = {{ position = [4.0, 0.0, 4.0], heading = 0.0 }}\n{spawns}");
        let release = build_synthetic_release(ReleaseOverrides {
            extra_files: BTreeMap::from([
                (
                    "profile/profile.toml",
                    "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'level', 'npc', 'regen']\n",
                ),
                (
                    "profile/level.toml",
                    "experience_mode = 'per_level'\ncan_lose = true\n",
                ),
                ("profile/npc.toml", "corpse_time = 0.25\n"),
                ("profile/regen.toml", "interval = 600.0\n"),
                ("zones/synthetic.cszsrv", zone.as_str()),
                ("tables/npc_templates.toml", TEMPLATES),
                ("tables/npc_combat.toml", COMBAT),
                (
                    "tables/npc_menus.toml",
                    "[[row]]\nid = 1\nchoices = [{ control = 'first', action = 'close' }]\n\
                     [[row]]\nid = 2\nchoices = [{ control = 'first', action = 'close' }]\n\
                     [[row]]\nid = 3\nchoices = [{ control = 'first', action = 'close' }]\n",
                ),
                ("tables/quests.toml", "[[row]]\nid = 41\ntitle = 'test.quest'\n"),
                (
                    "tables/quest_steps.toml",
                    "[[row]]\nquest = 41\nstep = 1\nvariant = 0\nkills = [{ templates = [3], count = 2 }]\n",
                ),
                (
                    "tables/levels.toml",
                    "[[row]]\nlevel = 1\nexperience = 50\n[[row]]\nlevel = 2\nexperience = 60\n[[row]]\nlevel = 3\nexperience = 70\n",
                ),
                ("profile/rules/replay.luau", RULES),
            ]),
            extra_assets: BTreeMap::from([(
                "strings/en/test.csstr",
                (
                    AssetKind::Strings,
                    AssetRole::Client,
                    strings::write(&strings::parse_source("en", "test", b"test.quest='quest'").unwrap())
                        .unwrap(),
                ),
            )]),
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
            // Both are on the kill quest's step, so only the killer's credit moves its counter.
            stored.state.events.quests = BTreeMap::from([(
                KILL_QUEST,
                QuestRecord {
                    status: QuestStatus::Active,
                    step: 1,
                    variant: 0,
                    counters: [0; 4],
                    completions: 0,
                    started_at: None,
                    completed_at: None,
                },
            )]);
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

/// The kind of a replay hook's failure (REF-020A).
fn failure<T: std::fmt::Debug>(result: Result<T, ReplayHookError>) -> ReplayHookErrorKind {
    result.unwrap_err().kind()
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
    assert_eq!(
        failure(
            replay
                .server
                .spawn_npc_for_test(WORLD, 1, u32::MAX, position, NPC_HEADING, true)
                .await
        ),
        ReplayHookErrorKind::Refused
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
    assert_eq!(
        failure(replay.server.release_npc_for_test(WORLD, 1, npc).await),
        ReplayHookErrorKind::NoEntity
    );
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
    // Another zone has no such entity; an unknown zone is unavailable.
    assert_eq!(
        failure(replay.server.release_npc_for_test(WORLD, 2, npc).await),
        ReplayHookErrorKind::NoEntity
    );
    assert_eq!(
        failure(replay.server.release_npc_for_test(WORLD, 99, npc).await),
        ReplayHookErrorKind::ZoneUnavailable
    );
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
    assert_eq!(
        failure(
            replay
                .server
                .kill_character_for_test(*character, Some(u32::MAX))
                .await
        ),
        ReplayHookErrorKind::NoEntity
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
    assert_eq!(
        failure(replay.server.kill_character_for_test(*character, None).await),
        ReplayHookErrorKind::NoEntity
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
    assert_eq!(
        failure(replay.server.add_experience_for_test(replay.offline, 1).await),
        ReplayHookErrorKind::NoEntity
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
    // An unknown destination is a refused placement, not an unavailable zone.
    assert_eq!(
        failure(
            replay
                .server
                .place_character_for_test(*character, 99, position, heading)
                .await
        ),
        ReplayHookErrorKind::Refused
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
    assert_eq!(
        failure(
            replay
                .server
                .npc_move_for_test(WORLD, 1, npc, to, Some(f32::NAN))
                .await
        ),
        ReplayHookErrorKind::Refused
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

/// Q-2645 (REF-020A `walk`): a walk step moves a held replay NPC as its own steps are sent, with
/// the step's speed and mode, facing from where it stood toward the step's end; a stop step too.
/// A dead NPC's step is refused with `NoEntity`, so its walk ends.
#[tokio::test]
async fn npc_step_for_test() {
    let mut replay = Replay::start().await;
    let npc = replay.spawn().await;
    let server = &replay.server;
    let to = [8.0, 3.5, NPC_POSITION[2]];
    assert_eq!(
        failure(
            server
                .npc_step_for_test(WORLD, 1, npc, to, 101.0, MoveMode::Walk)
                .await
        ),
        ReplayHookErrorKind::Refused
    );
    server
        .npc_step_for_test(WORLD, 1, npc, to, 1.5, MoveMode::Walk)
        .await
        .unwrap();
    advance_ticks(server, 4).await;
    let seen = movement_seen(&mut replay.watcher.bot, npc).await;
    assert_eq!(
        (seen.position, seen.heading, seen.mode, seen.speed),
        (to, std::f32::consts::FRAC_PI_2, MoveMode::Walk, Some(1.5))
    );
    let on = [8.0, 3.5, NPC_POSITION[2] + 1.0];
    server
        .npc_step_for_test(WORLD, 1, npc, on, 0.5, MoveMode::Stop)
        .await
        .unwrap();
    advance_ticks(server, 4).await;
    let seen = movement_seen(&mut replay.watcher.bot, npc).await;
    assert_eq!(
        (seen.position, seen.heading, seen.mode, seen.speed),
        (on, 0.0, MoveMode::Stop, Some(0.5))
    );
    server.kill_npc_for_test(WORLD, 1, npc, None).await.unwrap();
    assert_eq!(
        failure(
            server
                .npc_step_for_test(WORLD, 1, npc, to, 1.5, MoveMode::Walk)
                .await
        ),
        ReplayHookErrorKind::NoEntity
    );
    replay.server.shutdown().await.unwrap();
}

/// Q-2645 (REF-020A `clear_spawns`): clearing a spawn row removes its NPC as one that left, with
/// no death, and nothing respawns from it; clearing it again removes nothing, and an unknown zone
/// is unavailable.
#[tokio::test]
async fn clear_zone_spawns_for_test() {
    let mut replay = Replay::with_zone_spawn().await;
    let server = &replay.server;
    let (npc, _) = spawned_npc(server, ZONE_TEMPLATE).await.unwrap();
    assert_eq!(
        failure(server.clear_zone_spawns_for_test(WORLD, 99, vec![0]).await),
        ReplayHookErrorKind::ZoneUnavailable
    );
    assert!(
        !server
            .clear_zone_spawns_for_test(WORLD, 1, vec![1])
            .await
            .unwrap()
    );
    assert!(spawned_npc(server, ZONE_TEMPLATE).await.is_some());
    assert!(
        server
            .clear_zone_spawns_for_test(WORLD, 1, vec![0])
            .await
            .unwrap()
    );
    receive_matching(&mut replay.watcher.bot, "EntityDespawn", |msg| {
        matches!(msg, ServerMessage::EntityDespawn(despawn) if despawn.id == npc && despawn.reason == EntityDespawnReason::Left)
    })
    .await;
    // Longer than the row's respawn time: nothing comes back.
    advance_ticks(server, 40).await;
    assert!(spawned_npc(server, ZONE_TEMPLATE).await.is_none());
    assert!(
        !server
            .clear_zone_spawns_for_test(WORLD, 1, vec![0])
            .await
            .unwrap()
    );
    replay.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn npc_turn_for_test() {
    let mut replay = Replay::start().await;
    let npc = replay.spawn().await;
    assert_eq!(
        failure(
            replay
                .server
                .npc_turn_for_test(WORLD, 1, replay.player.entity, 2.0)
                .await
        ),
        ReplayHookErrorKind::NoEntity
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
    assert_eq!(
        failure(replay.server.npc_action_for_test(WORLD, 2, npc, 45).await),
        ReplayHookErrorKind::NoEntity
    );
    assert_eq!(
        failure(replay.server.npc_action_for_test(WORLD + 1, 1, npc, 45).await),
        ReplayHookErrorKind::ZoneUnavailable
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
    assert_eq!(
        failure(replay.server.npc_attack_for_test(WORLD, 1, npc, u32::MAX).await),
        ReplayHookErrorKind::NoEntity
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

/// Q-2352 (REF-020A `remote_attack` of a monster at the character): `npc_blow_for_test` strikes once as the NPC's
/// own basic strike that always lands, taking exactly the given HP whatever the combat rules give (12 here, as
/// `npc_attack_for_test` shows), from a held NPC and with no wait for its strike interval. An unknown target and the
/// NPC itself are refused.
#[tokio::test]
async fn npc_blow_for_test() {
    let mut replay = Replay::start().await;
    let npc = replay.spawn().await;
    let target = replay.player.entity;
    for (zone, attacker, at, kind) in [
        (1, npc, u32::MAX, ReplayHookErrorKind::NoEntity),
        (1, npc, npc, ReplayHookErrorKind::NoEntity),
        (1, u32::MAX, target, ReplayHookErrorKind::NoEntity),
        (99, npc, target, ReplayHookErrorKind::ZoneUnavailable),
    ] {
        assert_eq!(
            failure(
                replay
                    .server
                    .npc_blow_for_test(WORLD, zone, attacker, at, 5)
                    .await
            ),
            kind
        );
    }
    for hp in [95, 90] {
        replay
            .server
            .npc_blow_for_test(WORLD, 1, npc, target, 5)
            .await
            .unwrap();
        let seen = strike_seen(&mut replay.watcher.bot, npc).await;
        assert_eq!(
            (seen.target, seen.kind, seen.result, seen.damage),
            (target, Some(AttackKind::Strike), AttackOutcome::Hit, 5)
        );
        let stats = stats_seen(&mut replay.player.bot).await;
        assert_eq!((stats.hp, stats.hp_source), (hp, Some(npc)));
    }
    replay.server.shutdown().await.unwrap();
}

/// The live zone spawn `SpawnedNpc` reports for `template`, with its position.
async fn spawned_npc(server: &Server, template: u32) -> Option<(EntityId, [f32; 3])> {
    match server
        .test_combat(WORLD, 1, CombatTestCommand::SpawnedNpc(template))
        .await
    {
        Some(CombatTestReply::NpcSpawn { id, position, .. }) => Some((id, position)),
        _ => None,
    }
}

fn refused_for_no_live_entity(result: Result<(EntityId, [f32; 3], f32), ReplayHookError>) {
    let error = result.unwrap_err();
    assert_eq!(
        error.to_string(),
        "no live entity for this replay command in the zone"
    );
    assert_eq!(error.kind(), ReplayHookErrorKind::NoEntity);
}

#[tokio::test]
async fn adopt_zone_npc_for_test() {
    let mut replay = Replay::with_zone_spawn().await;
    let server = &replay.server;
    // A template with no zone spawn, an unknown template and another zone have no live
    // spawn; an unknown zone is unavailable.
    refused_for_no_live_entity(server.adopt_zone_npc_for_test(WORLD, 1, TEMPLATE).await);
    refused_for_no_live_entity(server.adopt_zone_npc_for_test(WORLD, 1, u32::MAX).await);
    refused_for_no_live_entity(server.adopt_zone_npc_for_test(WORLD, 2, ZONE_TEMPLATE).await);
    assert_eq!(
        failure(server.adopt_zone_npc_for_test(WORLD, 99, ZONE_TEMPLATE).await),
        ReplayHookErrorKind::ZoneUnavailable
    );

    let (spawned, position) = spawned_npc(server, ZONE_TEMPLATE).await.unwrap();
    let (npc, at, heading) = server
        .adopt_zone_npc_for_test(WORLD, 1, ZONE_TEMPLATE)
        .await
        .unwrap();
    assert_eq!((npc, at, heading), (spawned, position, 0.5));
    assert_eq!((at[0], at[2]), (5.0, 5.0));
    // Adopting again gives the same NPC.
    assert_eq!(
        server
            .adopt_zone_npc_for_test(WORLD, 1, ZONE_TEMPLATE)
            .await
            .unwrap(),
        (npc, at, heading)
    );

    // Held: the aggressive NPC neither moves nor strikes the players beside it.
    advance_ticks(server, 40).await;
    zone_barrier(&mut replay.watcher.bot, npc, |msg| npc_activity(msg, npc)).await;

    let to = [8.0, at[1], 5.0];
    server
        .npc_move_for_test(WORLD, 1, npc, to, Some(3.5))
        .await
        .unwrap();
    advance_ticks(server, 4).await;
    let seen = movement_seen(&mut replay.watcher.bot, npc).await;
    assert_eq!(
        (seen.position, seen.heading, seen.mode, seen.speed),
        (to, std::f32::consts::FRAC_PI_2, MoveMode::Run, Some(3.5))
    );
    assert_eq!(
        server
            .adopt_zone_npc_for_test(WORLD, 1, ZONE_TEMPLATE)
            .await
            .unwrap(),
        (npc, to, std::f32::consts::FRAC_PI_2)
    );
    advance_ticks(server, 40).await;
    zone_barrier(&mut replay.watcher.bot, npc, |msg| npc_activity(msg, npc)).await;

    // Released, it is autonomous again and attacks.
    server.release_npc_for_test(WORLD, 1, npc).await.unwrap();
    advance_ticks(server, 60).await;
    assert_eq!(strike_seen(&mut replay.watcher.bot, npc).await.damage, 12);
    replay.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn adopted_zone_npc_respawns_as_the_zone_own() {
    let mut replay = Replay::with_zone_spawn().await;
    let server = &replay.server;
    let (npc, ..) = server
        .adopt_zone_npc_for_test(WORLD, 1, ZONE_TEMPLATE)
        .await
        .unwrap();
    server.test_combat(WORLD, 1, CombatTestCommand::Kill(npc)).await;
    death_seen(&mut replay.watcher.bot, npc, None).await;
    // Dead, it is refused like a dead replay spawn, and cannot be adopted.
    assert_eq!(
        failure(
            server
                .npc_move_for_test(WORLD, 1, npc, [6.0, 0.0, 5.0], None)
                .await
        ),
        ReplayHookErrorKind::NoEntity
    );
    refused_for_no_live_entity(server.adopt_zone_npc_for_test(WORLD, 1, ZONE_TEMPLATE).await);

    // The zone's normal respawn brings it back as its own NPC: not held, and the remotes
    // refuse it until it is adopted again.
    advance_ticks(server, 20).await;
    spawn_seen(&mut replay.watcher.bot, npc).await;
    assert_eq!(
        failure(server.release_npc_for_test(WORLD, 1, npc).await),
        ReplayHookErrorKind::NoEntity
    );
    advance_ticks(server, 60).await;
    strike_seen(&mut replay.watcher.bot, npc).await;
    let (again, ..) = server
        .adopt_zone_npc_for_test(WORLD, 1, ZONE_TEMPLATE)
        .await
        .unwrap();
    assert_eq!(again, npc);
    replay.server.shutdown().await.unwrap();
}

/// Q-2343 (REF-020A `despawn`): `despawn_npc_for_test` takes a live replay spawn out of the world
/// with no death: viewers see it leave, and later hooks no longer find it. An adopted zone spawn
/// is refused.
#[tokio::test]
async fn despawn_npc_for_test() {
    let mut replay = Replay::with_zone_spawn().await;
    let server = &replay.server;
    let quarry = server
        .spawn_npc_for_test(WORLD, 1, QUARRY, NPC_POSITION, NPC_HEADING, true)
        .await
        .unwrap();
    let (adopted, _, _) = server
        .adopt_zone_npc_for_test(WORLD, 1, ZONE_TEMPLATE)
        .await
        .unwrap();
    for (zone, npc, kind) in [
        (1, u32::MAX, ReplayHookErrorKind::NoEntity),
        (1, replay.player.entity, ReplayHookErrorKind::NoEntity),
        (1, adopted, ReplayHookErrorKind::NoEntity),
        (2, quarry, ReplayHookErrorKind::NoEntity),
        (99, quarry, ReplayHookErrorKind::ZoneUnavailable),
    ] {
        assert_eq!(failure(server.despawn_npc_for_test(WORLD, zone, npc).await), kind);
    }
    server.despawn_npc_for_test(WORLD, 1, quarry).await.unwrap();
    let seen = receive_matching(&mut replay.watcher.bot, "the quarry leaving", |msg| {
        matches!(msg, ServerMessage::EntityDespawn(despawn) if despawn.id == quarry)
            || matches!(msg, ServerMessage::Death(death) if death.id == quarry)
    })
    .await;
    assert!(
        matches!(&seen, ServerMessage::EntityDespawn(despawn) if despawn.reason == EntityDespawnReason::Left),
        "{seen:?}"
    );
    assert_eq!(
        failure(server.despawn_npc_for_test(WORLD, 1, quarry).await),
        ReplayHookErrorKind::NoEntity
    );
    assert_eq!(
        failure(server.kill_npc_for_test(WORLD, 1, quarry, None).await),
        ReplayHookErrorKind::NoEntity
    );
    replay.server.shutdown().await.unwrap();
}

/// REF-020A: `kill_npc_for_test` kills through the zone's death path. Viewers see the death with
/// its killer, and the killer, as if it had dealt the last hit, gets the kill's experience and
/// its quest credit. Without a killer nobody is credited.
#[tokio::test]
async fn kill_npc_for_test() {
    let mut replay = Replay::start().await;
    let server = &replay.server;
    let quarry = server
        .spawn_npc_for_test(WORLD, 1, QUARRY, NPC_POSITION, NPC_HEADING, true)
        .await
        .unwrap();
    // An unknown entity, a player, an absent killer or another zone has no such NPC; an unknown
    // zone is unavailable.
    for (zone, npc, killer, kind) in [
        (1, u32::MAX, None, ReplayHookErrorKind::NoEntity),
        (1, replay.player.entity, None, ReplayHookErrorKind::NoEntity),
        (1, quarry, Some(replay.offline), ReplayHookErrorKind::NoEntity),
        (2, quarry, None, ReplayHookErrorKind::NoEntity),
        (99, quarry, None, ReplayHookErrorKind::ZoneUnavailable),
    ] {
        assert_eq!(
            failure(server.kill_npc_for_test(WORLD, zone, npc, killer).await),
            kind
        );
    }

    server
        .kill_npc_for_test(WORLD, 1, quarry, Some(replay.player.character))
        .await
        .unwrap();
    death_seen(&mut replay.watcher.bot, quarry, Some(replay.player.entity)).await;
    advance_ticks(server, 1).await;
    let bot = &mut replay.player.bot;
    receive_matching(
        bot,
        "kill experience",
        |msg| matches!(msg, ServerMessage::SelfStats(stats) if stats.experience == 10 + KILL_EXPERIENCE),
    )
    .await;
    assert_eq!(
        receive_matching(bot, "kill quest counter", |msg| matches!(
            msg,
            ServerMessage::QuestCounter(_)
        ))
        .await,
        ServerMessage::QuestCounter(QuestCounter {
            quest: KILL_QUEST,
            index: 0,
            value: 1
        }),
    );
    // A dead NPC refuses a second kill.
    assert_eq!(
        failure(server.kill_npc_for_test(WORLD, 1, quarry, None).await),
        ReplayHookErrorKind::NoEntity
    );

    // Without a killer the death is seen, and nobody gains experience or quest credit.
    let unclaimed = server
        .spawn_npc_for_test(WORLD, 1, QUARRY, [5.0, 0.0, 5.0], NPC_HEADING, false)
        .await
        .unwrap();
    server.kill_npc_for_test(WORLD, 1, unclaimed, None).await.unwrap();
    death_seen(&mut replay.watcher.bot, unclaimed, None).await;
    advance_ticks(server, 1).await;
    let credit = |msg: &ServerMessage| {
        matches!(msg, ServerMessage::QuestCounter(_))
            || matches!(msg, ServerMessage::SelfStats(stats) if stats.experience != 10 && stats.experience != 10 + KILL_EXPERIENCE)
    };
    zone_barrier(&mut replay.player.bot, replay.player.entity, credit).await;
    zone_barrier(&mut replay.watcher.bot, replay.player.entity, |msg| {
        credit(msg) || matches!(msg, ServerMessage::SelfStats(stats) if stats.experience != 10)
    })
    .await;

    // A dead killer is refused.
    let survivor = server
        .spawn_npc_for_test(WORLD, 1, QUARRY, NPC_POSITION, NPC_HEADING, true)
        .await
        .unwrap();
    server
        .kill_character_for_test(replay.watcher.character, None)
        .await
        .unwrap();
    assert_eq!(
        failure(
            server
                .kill_npc_for_test(WORLD, 1, survivor, Some(replay.watcher.character))
                .await
        ),
        ReplayHookErrorKind::NoEntity
    );
    replay.server.shutdown().await.unwrap();
}

/// REF-020A: a held NPC that `kill_npc_for_test` kills keeps its corpse past the profile's
/// corpse time, and an adopted zone spawn does not respawn, until each is released; release then
/// lets the overdue corpse go and the spawn come back.
#[tokio::test]
async fn kill_npc_for_test_keeps_a_held_corpse_until_release() {
    let mut replay = Replay::with_zone_spawn().await;
    let server = &replay.server;
    let corpse = server
        .spawn_npc_for_test(WORLD, 1, QUARRY, NPC_POSITION, NPC_HEADING, true)
        .await
        .unwrap();
    let (adopted, ..) = server
        .adopt_zone_npc_for_test(WORLD, 1, ZONE_TEMPLATE)
        .await
        .unwrap();
    for npc in [corpse, adopted] {
        server.kill_npc_for_test(WORLD, 1, npc, None).await.unwrap();
        death_seen(&mut replay.watcher.bot, npc, None).await;
    }
    // The corpse time and the spawn's respawn (0.25 s each) pass many times over while held.
    advance_ticks(server, 100).await;
    zone_barrier(&mut replay.watcher.bot, replay.player.entity, |msg| {
        matches!(msg, ServerMessage::EntityDespawn(despawn) if despawn.id == corpse || despawn.id == adopted)
            || matches!(msg, ServerMessage::EntitySpawn(spawn) if spawn.id == adopted)
    })
    .await;
    // The other remotes still refuse the corpse.
    assert_eq!(
        failure(server.npc_turn_for_test(WORLD, 1, corpse, 1.0).await),
        ReplayHookErrorKind::NoEntity
    );

    server.release_npc_for_test(WORLD, 1, corpse).await.unwrap();
    advance_ticks(server, 1).await;
    receive_matching(&mut replay.watcher.bot, "released corpse despawn", |msg| {
        matches!(msg, ServerMessage::EntityDespawn(despawn) if despawn.id == corpse && despawn.reason == EntityDespawnReason::Died)
    })
    .await;
    assert_eq!(
        failure(server.release_npc_for_test(WORLD, 1, corpse).await),
        ReplayHookErrorKind::NoEntity
    );

    server.release_npc_for_test(WORLD, 1, adopted).await.unwrap();
    advance_ticks(server, 1).await;
    spawn_seen(&mut replay.watcher.bot, adopted).await;
    replay.server.shutdown().await.unwrap();
}

/// The next menu `bot` gets for `npc`, after interacting with it.
async fn menu_opened(bot: &mut Bot, npc: EntityId) -> u16 {
    bot.interact(npc).unwrap();
    let ServerMessage::NpcMenu(menu) = receive_matching(
        bot,
        "menu",
        |msg| matches!(msg, ServerMessage::NpcMenu(menu) if menu.npc == npc),
    )
    .await
    else {
        unreachable!()
    };
    menu.menu
}

/// REF-020A, Q-1749: a typed spawn's NPC type is the one the zone's rules see and the one its
/// talk routes by, and the watcher's `EntitySpawn` carries it only when it differs from the
/// template's type. The template's own type opens the template's menu; a type the rules refuse
/// opens that type's menu and is refused; another type opens the menu of the lowest-id
/// template of that type. A type no template has (Q-1751) is sent, and keeps the template's
/// own menu.
#[tokio::test]
async fn spawn_npc_typed_for_test() {
    let mut replay = Replay::start().await;
    let server = &replay.server;
    let unknown = server
        .spawn_npc_typed_for_test(WORLD, 1, MENU_NPC, [6.0, 0.0, 5.0], NPC_HEADING, true, 200)
        .await
        .unwrap();
    let own = server
        .spawn_npc_typed_for_test(WORLD, 1, MENU_NPC, NPC_POSITION, NPC_HEADING, true, TEMPLATE_TYPE)
        .await
        .unwrap();
    let typed = server
        .spawn_npc_typed_for_test(
            WORLD,
            1,
            MENU_NPC,
            [5.0, 0.0, 5.0],
            NPC_HEADING,
            true,
            REFUSED_TYPE,
        )
        .await
        .unwrap();
    let routed = server
        .spawn_npc_typed_for_test(
            WORLD,
            1,
            MENU_NPC,
            [4.0, 0.0, 5.0],
            NPC_HEADING,
            true,
            ROUTED_TYPE,
        )
        .await
        .unwrap();
    for (npc, npc_type) in [
        (unknown, Some(200)),
        (own, None),
        (typed, Some(REFUSED_TYPE)),
        (routed, Some(ROUTED_TYPE)),
    ] {
        let seen = spawn_seen(&mut replay.watcher.bot, npc).await;
        assert_eq!((seen.template, seen.npc_type), (MENU_NPC, npc_type));
    }
    let bot = &mut replay.player.bot;
    assert_eq!(spawn_seen(bot, typed).await.template, MENU_NPC);

    // The template's own type opens the menu; the override type is refused by `menu_allowed`.
    assert_eq!(menu_opened(bot, own).await, 1);
    bot.interact(typed).unwrap();
    let ServerMessage::NpcWindowClose(close) = receive_matching(
        bot,
        "refused menu",
        |msg| matches!(msg, ServerMessage::NpcWindowClose(close) if close.npc == typed),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        (close.window, close.code),
        (NpcWindow::Menu, Some(ItemCode::NotAllowed))
    );
    // Q-1749: the routed type opens template 6's menu, not its own template's.
    assert_eq!(menu_opened(bot, routed).await, ROUTED_MENU);
    // Q-1751: no template has type 200, so the template's own menu stays.
    assert_eq!(menu_opened(bot, unknown).await, 1);
    replay.server.shutdown().await.unwrap();
}

/// Q-1749, REF-020A: `adopt_zone_npc_typed_for_test` gives the zone's own spawn a type. The
/// watcher gets its `EntitySpawn` again with `npc_type`, the NPC's talk routes by that type, and
/// adopting it again with the same type sends nothing; back to the template's type, the spawn
/// comes again without `npc_type`. The respawn brings the spawn's own type back.
#[tokio::test]
async fn adopt_zone_npc_typed_for_test() {
    let mut replay = Replay::start_with(MENU_SPAWN).await;
    let server = &replay.server;
    let (npc, _) = spawned_npc(server, MENU_NPC).await.unwrap();
    // The spawn the watcher got on entering is behind it.
    zone_barrier(&mut replay.watcher.bot, npc, |_| false).await;
    assert_eq!(menu_opened(&mut replay.player.bot, npc).await, 1);
    refused_for_no_live_entity(
        server
            .adopt_zone_npc_typed_for_test(WORLD, 1, TEMPLATE, ROUTED_TYPE)
            .await,
    );
    let (adopted, at, heading) = server
        .adopt_zone_npc_typed_for_test(WORLD, 1, MENU_NPC, ROUTED_TYPE)
        .await
        .unwrap();
    assert_eq!((adopted, at[0], at[2], heading), (npc, 5.0, 5.0, 0.5));
    let seen = spawn_seen(&mut replay.watcher.bot, npc).await;
    assert_eq!(
        (seen.template, seen.npc_type, seen.position),
        (MENU_NPC, Some(ROUTED_TYPE), at)
    );
    assert_eq!(menu_opened(&mut replay.player.bot, npc).await, ROUTED_MENU);

    // The same type again, or a plain adoption, changes nothing and sends nothing.
    server
        .adopt_zone_npc_typed_for_test(WORLD, 1, MENU_NPC, ROUTED_TYPE)
        .await
        .unwrap();
    server.adopt_zone_npc_for_test(WORLD, 1, MENU_NPC).await.unwrap();
    zone_barrier(
        &mut replay.watcher.bot,
        npc,
        |msg| matches!(msg, ServerMessage::EntitySpawn(spawn) if spawn.id == npc),
    )
    .await;
    assert_eq!(menu_opened(&mut replay.player.bot, npc).await, ROUTED_MENU);

    // The template's own type: the spawn comes again without `npc_type`.
    server
        .adopt_zone_npc_typed_for_test(WORLD, 1, MENU_NPC, TEMPLATE_TYPE)
        .await
        .unwrap();
    assert_eq!(spawn_seen(&mut replay.watcher.bot, npc).await.npc_type, None);
    assert_eq!(menu_opened(&mut replay.player.bot, npc).await, 1);

    // Typed again, the respawn brings the spawn's own type back.
    server
        .adopt_zone_npc_typed_for_test(WORLD, 1, MENU_NPC, ROUTED_TYPE)
        .await
        .unwrap();
    assert_eq!(
        spawn_seen(&mut replay.watcher.bot, npc).await.npc_type,
        Some(ROUTED_TYPE)
    );
    server.release_npc_for_test(WORLD, 1, npc).await.unwrap();
    server.test_combat(WORLD, 1, CombatTestCommand::Kill(npc)).await;
    death_seen(&mut replay.watcher.bot, npc, None).await;
    advance_ticks(server, 40).await;
    let respawned = receive_matching(&mut replay.watcher.bot, "respawn", |msg| {
        matches!(msg, ServerMessage::EntitySpawn(spawn) if spawn.id == npc && spawn.state & entity_state_bits::DEAD == 0)
    })
    .await;
    assert!(matches!(respawned, ServerMessage::EntitySpawn(spawn) if spawn.npc_type.is_none()));
    assert_eq!(menu_opened(&mut replay.player.bot, npc).await, 1);
    replay.server.shutdown().await.unwrap();
}
