//! Reply rules of the in-world message ranges (specs/32): sequence numbers, tokens, who is sent
//! what and in which order, on the running server.

use cs_bot::proto::{NpcAnswer, QuestAction, QuestRequest, TownCode, TownResult, TownReturn};
use cs_formats::strings;
use cs_pack_core::{AssetKind, Role as AssetRole};

use super::*;

/// `content` with the strings table `strings/en/test.csstr` holding `test.<key>` for each key.
fn with_strings(content: Content, keys: &[&str]) -> Content {
    let source: String = keys.iter().map(|key| format!("test.{key} = '{key}'\n")).collect();
    let table = strings::parse_source("en", "test", source.as_bytes()).unwrap();
    content.asset(
        "strings/en/test.csstr",
        AssetKind::Strings,
        AssetRole::Client,
        strings::write(&table).unwrap(),
    )
}

/// The NPC templates, behaviour rows and spawn of a peaceful NPC (template 1) at (4, 0, 4) whose
/// talk runs event 1.
const TALKER_TEMPLATES: &str = "[[row]]\nid = 1\nkind = 'npc'\nnation = 2\nrun_speed = 0.0\n";
const TALKER_COMBAT: &str =
    "[[row]]\nid = 1\naggression = 'peaceful'\nsearch_range = 0.0\ntalk = 'event'\ntalk_arg = 1\n";
const TALKER_SPAWN: &str = "[[spawn]]\ntemplate = 1\nposition = [4.0, 0.0, 4.0]\nheading = 0.0\n";

/// The messages sent up to a zone round trip after one more zone tick.
async fn settle(world: &World, bot: &mut Bot, entity: EntityId) -> Vec<ServerMessage> {
    let mut seen = zone_barrier(bot, entity).await;
    world.tick_zone(WORLD, 1, 1).await.unwrap();
    seen.extend(zone_barrier(bot, entity).await);
    seen
}

/// MSG-142: each `TownReturn` gets exactly one `TownResult` carrying its `seq`, accepted or
/// refused (cooldown, dead), and nothing else carries it.
#[tokio::test]
async fn msg_142_each_town_return_gets_exactly_one_town_result_with_its_seq() {
    let _timed = Timed::start("msg_142");
    let world = World::start(
        Content::new()
            .file(
                "profile/profile.toml",
                "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['looks', 'helper_world']\n",
            )
            .file("profile/world/helper.toml", "[town]\ncooldown = 30\n"),
    )
    .await;
    let id = world.player(Seed::new("Returning")).await;
    let (mut bot, entity, _) = world.join("Returning", id).await;

    let results = |seen: Vec<ServerMessage>| -> Vec<TownResult> {
        seen.into_iter()
            .filter_map(|message| match message {
                ServerMessage::TownResult(result) => Some(result),
                _ => None,
            })
            .collect()
    };
    let result = |seq, code| TownResult { seq, code };
    for seq in [7, 8, 9] {
        bot.town_return(TownReturn { seq }).unwrap();
    }
    assert_eq!(
        results(settle(&world, &mut bot, entity).await),
        [
            result(7, TownCode::Ok),
            result(8, TownCode::Cooldown),
            result(9, TownCode::Cooldown),
        ]
    );
    // A dead character's return is refused, with its seq, once.
    world.zone(CombatTestCommand::Kill(entity)).await;
    bot.town_return(TownReturn { seq: 10 }).unwrap();
    let mut seen = session_barrier(&mut bot).await;
    world.tick_zone(WORLD, 1, 2).await.unwrap();
    seen.extend(session_barrier(&mut bot).await);
    assert_eq!(results(seen), [result(10, TownCode::Dead)]);
    drop(bot);
    world.end().await;
}

/// MSG-062: the server chooses dialogue tokens, a new one for each dialogue of the connection;
/// an answer naming a replaced or closed token is ignored, not a protocol error;
/// each `QuestRequest` gets exactly one `QuestResult` carrying its `seq`.
#[tokio::test]
async fn msg_062_dialogue_tokens_are_fresh_dead_answers_are_ignored_and_quest_requests_get_one_result() {
    let _timed = Timed::start("msg_062");
    let events = "format = 1
[[event]]
id = 1
do = [{op = 'menu', text = 'test.menu', choices = [{label = 'test.pick', event = 21}]}]
[[event]]
id = 21
do = [{op = 'say', text = 'test.answer'}]
";
    let world = World::start(with_strings(
        Content::new()
            .templates(TALKER_TEMPLATES)
            .combat(TALKER_COMBAT)
            .zone(TALKER_SPAWN)
            .file("events/global.csevt", events),
        &["menu", "pick", "answer"],
    ))
    .await;
    let id = world.player(Seed::new("Talker")).await;
    let (mut bot, entity, entry) = world.join("Talker", id).await;
    let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
    let dialog = async |bot: &mut Bot| {
        message(bot, |message| match message {
            ServerMessage::NpcDialog(dialog) => Some(dialog),
            _ => None,
        })
        .await
    };
    let answer = |bot: &Bot, token| {
        bot.npc_answer(NpcAnswer {
            token,
            choice: 0,
            pick: None,
        })
        .unwrap();
    };
    let dialogs = |seen: &[ServerMessage]| {
        seen.iter()
            .filter(|message| matches!(message, ServerMessage::NpcDialog(_)))
            .count()
    };

    // Talking twice replaces the first dialogue with a new token.
    bot.interact(npc).unwrap();
    let replaced = dialog(&mut bot).await.token;
    bot.interact(npc).unwrap();
    let active = dialog(&mut bot).await.token;
    assert_ne!(replaced, active);

    // The replaced token's answer is dropped (the session counts it in its own state, which
    // nothing outside the zone reads); the connection stays open.
    answer(&bot, replaced);
    assert_eq!(dialogs(&settle(&world, &mut bot, entity).await), 0);
    // The active token's answer runs the choice; the dialogue it opens has a token of its own.
    answer(&bot, active);
    let said = dialog(&mut bot).await;
    assert_eq!(said.text, "test.answer");
    assert!(![replaced, active].contains(&said.token));
    // The answered token is dead now.
    answer(&bot, active);
    assert_eq!(dialogs(&settle(&world, &mut bot, entity).await), 0);

    // Each quest request is answered once with its seq, even for a quest that does not exist.
    for seq in [31, 32] {
        bot.quest_request(QuestRequest {
            seq,
            action: QuestAction::Start,
            quest: 999,
            npc: None,
            pick: None,
        })
        .unwrap();
    }
    let results: Vec<Option<u16>> = settle(&world, &mut bot, entity)
        .await
        .into_iter()
        .filter_map(|message| match message {
            ServerMessage::QuestResult(result) => Some(result.seq),
            _ => None,
        })
        .collect();
    assert_eq!(results, [Some(31), Some(32)]);
    drop(bot);
    world.end().await;
}

/// A summonable familiar (kind 1, item 600 worn in slot 1) and the self-cast skills that summon
/// (skill 1) and dismiss (skill 2) it.
fn familiar_content() -> Content {
    Content::new()
        .part("companions", "[familiars]\nslot = 1\n")
        .file(
            "tables/companion_kinds.toml",
            "[[row]]\nid = 1\nkey = 'hare'\nrole = 'familiar'\ntemplate = 1\nitem = 600\nlevel_max = 40\nhp = 100\n",
        )
        .file(
            "tables/items.toml",
            "[[row]]\nid = 600\nname = 'item.hare'\nslots = [1]\nfamiliar = 'familiar'\nfamiliar_kind = 1\n",
        )
        .file(
            "tables/inventory_areas.toml",
            "[[row]]\nid = 0\nkey = 'equipment'\nkind = 'worn'\n\
             [[row]]\nid = 1\nkey = 'bag'\nkind = 'bag'\nsize = 16\n\
             [[row]]\nid = 5\nkey = 'places'\nkind = 'companion'\nsize = 3\n",
        )
        .file(
            "tables/skills.toml",
            "[[row]]\nid = 1\nname = 'skill.call'\naim = 'self'\naffects = 'self'\n\
             [[row]]\nid = 2\nname = 'skill.dismiss'\naim = 'self'\naffects = 'self'\n",
        )
        .file(
            "tables/skill_effects.toml",
            "[[row]]\nskill = 1\norder = 0\nkind = 'familiar'\nfamiliar_action = 'summon'\n\
             [[row]]\nskill = 2\norder = 0\nkind = 'familiar'\nfamiliar_action = 'dismiss'\n",
        )
        .templates("[[row]]\nid = 1\nkind = 'npc'\nname = 'npc.hare'\n")
        .combat("[[row]]\nid = 1\nhp_max = 100\naggression = 'peaceful'\n")
}

fn cast(bot: &Bot, seq: u16, skill: u32) {
    bot.skill_cast(cs_bot::proto::SkillCast {
        seq,
        skill,
        target: None,
        point: None,
        power: None,
        status: None,
        familiar: None,
    })
    .unwrap();
}

/// Whether a message is one MSG-094 sends to the companion's owner only.
fn owner_only(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::FamiliarRecords(_)
            | ServerMessage::CompanionInfo(_)
            | ServerMessage::CompanionGone(_)
            | ServerMessage::CompanionVitals(_)
            | ServerMessage::FamiliarProgress(_)
            | ServerMessage::CompanionStanceChanged(_)
            | ServerMessage::CompanionTarget(_)
    ) || matches!(message, ServerMessage::InventoryUpdate(update) if update.reason == cs_bot::proto::InventoryReason::Companion)
}

/// MSG-096: a summon sends the companion's `EntitySpawn`, then to the owner
/// `InventoryUpdate { companion }` with its places and `CompanionInfo`; a dismissal sends the
/// owner `CompanionGone`, `InventoryUpdate { companion }` closing the places, then
/// `EntityDespawn { left }`. MSG-094: a player near by sees the companion's spawn and despawn
/// and none of the owner's messages.
#[tokio::test]
async fn msg_094_096_summon_and_dismissal_order_and_only_the_owner_gets_companion_messages() {
    use cs_bot::proto::{EntityDespawnReason, InventoryReason, ItemMove, Pos};

    let _timed = Timed::start("msg_094_096");
    let world = World::start(familiar_content()).await;
    let keeper = world
        .player(Seed::new("Keeper").at(4.0, 4.0).gm(GmLevel::Administrator))
        .await;
    let viewer = world.player(Seed::new("Viewer").at(8.0, 4.0)).await;
    let (mut owner, owner_entity, _) = world.join("Keeper", keeper).await;
    let (mut watcher, watcher_entity, _) = world.join("Viewer", viewer).await;

    gm(&mut owner, "familiarmake hare Swift").await;
    owner.request_inventory().unwrap();
    let inventory = owner.inventory().await.unwrap();
    let item = inventory.slots.iter().find(|slot| slot.inst.item == 600).unwrap();
    owner
        .move_item(ItemMove {
            seq: 1,
            from: item.pos.clone(),
            to: Pos { area: 0, index: 1 },
            serial: item.inst.serial,
            count: 0,
        })
        .unwrap();
    let moved = message(&mut owner, |message| match message {
        ServerMessage::ItemResult(result) if result.seq == 1 => Some(result.code),
        _ => None,
    })
    .await;
    assert_eq!(moved, cs_bot::proto::ItemCode::Ok);
    // Whatever the viewer was sent so far is not about a companion.
    zone_barrier(&mut watcher, watcher_entity).await;

    // Summon.
    cast(&owner, 2, 1);
    let summon = until(&mut owner, |message| {
        matches!(message, ServerMessage::CompanionInfo(_))
    })
    .await;
    let position = |seen: &[ServerMessage], pick: &dyn Fn(&ServerMessage) -> bool| {
        seen.iter().position(pick).unwrap_or_else(|| panic!("{seen:#?}"))
    };
    let spawn_at = position(
        &summon,
        &|message| matches!(message, ServerMessage::EntitySpawn(spawn) if spawn.companion.as_ref().is_some_and(|companion| companion.owner == owner_entity)),
    );
    let ServerMessage::EntitySpawn(spawn) = &summon[spawn_at] else {
        unreachable!()
    };
    let companion = spawn.id;
    let places_at = position(&summon, &|message| {
        matches!(message, ServerMessage::InventoryUpdate(update)
            if update.reason == InventoryReason::Companion
                && update.areas.as_ref().is_some_and(|areas| areas.iter().any(|area| area.area == 5 && area.size == 3)))
    });
    assert!(
        spawn_at < places_at && places_at < summon.len() - 1,
        "{summon:#?}"
    );

    // Dismissal.
    cast(&owner, 3, 2);
    let dismissal = until(
        &mut owner,
        |message| matches!(message, ServerMessage::EntityDespawn(despawn) if despawn.id == companion),
    )
    .await;
    let gone_at = position(&dismissal, &|message| {
        matches!(message, ServerMessage::CompanionGone(_))
    });
    let closed_at = position(
        &dismissal,
        &|message| matches!(message, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Companion),
    );
    assert!(gone_at < closed_at, "{dismissal:#?}");
    let Some(ServerMessage::EntityDespawn(despawn)) = dismissal.last() else {
        unreachable!()
    };
    assert_eq!(despawn.reason, EntityDespawnReason::Left);

    // The viewer: the spawn and the despawn of the companion, nothing for its owner only.
    let seen = settle(&world, &mut watcher, watcher_entity).await;
    assert!(!seen.iter().any(owner_only), "{seen:#?}");
    let spawned = seen.iter().position(
        |message| matches!(message, ServerMessage::EntitySpawn(spawn) if spawn.id == companion && spawn.companion.is_some()),
    );
    let despawned = seen.iter().position(|message| {
        matches!(message, ServerMessage::EntityDespawn(despawn) if despawn.id == companion && despawn.reason == EntityDespawnReason::Left)
    });
    assert!(
        matches!((spawned, despawned), (Some(spawned), Some(despawned)) if spawned < despawned),
        "{seen:#?}"
    );
    drop((owner, watcher));
    world.end().await;
}

/// The messages MSG-096 orders for a summon or a dismissal, as short names for `companion`:
/// its spawn and despawn, and the owner's companion messages.
fn companion_steps(seen: &[ServerMessage], companion: Option<EntityId>) -> Vec<String> {
    use cs_bot::proto::InventoryReason;

    seen.iter()
        .filter_map(|message| match message {
            ServerMessage::EntitySpawn(spawn)
                if spawn.companion.is_some() && companion.is_none_or(|id| id == spawn.id) =>
            {
                Some("EntitySpawn".to_owned())
            }
            ServerMessage::EntityDespawn(despawn) if Some(despawn.id) == companion => {
                Some(format!("EntityDespawn {:?}", despawn.reason))
            }
            ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Companion => {
                Some("InventoryUpdate companion".to_owned())
            }
            ServerMessage::CompanionInfo(_) => Some("CompanionInfo".to_owned()),
            ServerMessage::CompanionGone(_) => Some("CompanionGone".to_owned()),
            _ => None,
        })
        .collect()
}

/// T-MSG-66 (MSG-094, MSG-096): a summon and a dismissal seen by the owner and by a second player
/// in view. The owner gets `EntitySpawn` (with `companion` naming it as owner), then
/// `InventoryUpdate { companion }` opening the familiar places, then `CompanionInfo`; and at the
/// dismissal `CompanionGone`, then `InventoryUpdate { companion }` closing the places, then
/// `EntityDespawn { left }`. The second player gets exactly the spawn and the despawn, and never an
/// owner-only message. (The wire half, the trailing `EntitySpawn.companion` and
/// `SkillCast.familiar`, is cs-proto's `m5_messages.rs` and `skill_messages.rs`.)
#[tokio::test]
async fn t_msg_66_summon_and_dismissal_messages_for_the_owner_and_a_viewer() {
    use cs_bot::proto::{EntityDespawnReason, InventoryReason, ItemMove, Pos};

    let _timed = Timed::start("t_msg_66");
    let world = World::start(familiar_content()).await;
    let keeper = world
        .player(Seed::new("Keeper").at(4.0, 4.0).gm(GmLevel::Administrator))
        .await;
    let viewer = world.player(Seed::new("Viewer").at(8.0, 4.0)).await;
    let (mut owner, owner_entity, _) = world.join("Keeper", keeper).await;
    let (mut watcher, watcher_entity, entry) = world.join("Viewer", viewer).await;
    assert!(entry.entities.iter().any(|spawn| spawn.id == owner_entity));

    gm(&mut owner, "familiarmake hare Swift").await;
    owner.request_inventory().unwrap();
    let inventory = owner.inventory().await.unwrap();
    let item = inventory.slots.iter().find(|slot| slot.inst.item == 600).unwrap();
    owner
        .move_item(ItemMove {
            seq: 1,
            from: item.pos.clone(),
            to: Pos { area: 0, index: 1 },
            serial: item.inst.serial,
            count: 0,
        })
        .unwrap();
    let moved = message(&mut owner, |message| match message {
        ServerMessage::ItemResult(result) if result.seq == 1 => Some(result.code),
        _ => None,
    })
    .await;
    assert_eq!(moved, cs_bot::proto::ItemCode::Ok);
    let before = settle(&world, &mut watcher, watcher_entity).await;
    assert!(companion_steps(&before, None).is_empty(), "{before:#?}");

    // Summon.
    cast(&owner, 2, 1);
    let mut summon = until(&mut owner, |message| {
        matches!(message, ServerMessage::CompanionInfo(_))
    })
    .await;
    summon.extend(settle(&world, &mut owner, owner_entity).await);
    let companion = summon
        .iter()
        .find_map(|message| match message {
            ServerMessage::EntitySpawn(spawn) if spawn.companion.is_some() => Some(spawn.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(companion.companion.as_ref().unwrap().owner, owner_entity);
    assert_eq!(
        companion_steps(&summon, Some(companion.id)),
        ["EntitySpawn", "InventoryUpdate companion", "CompanionInfo"],
        "{summon:#?}"
    );
    let opened = summon.iter().any(|message| {
        matches!(message, ServerMessage::InventoryUpdate(update)
            if update.reason == InventoryReason::Companion
                && update.areas.as_ref().is_some_and(|areas| areas.iter().any(|area| area.area == 5 && area.size == 3)))
    });
    assert!(opened, "{summon:#?}");
    let seen = settle(&world, &mut watcher, watcher_entity).await;
    assert!(!seen.iter().any(owner_only), "{seen:#?}");
    assert_eq!(companion_steps(&seen, Some(companion.id)), ["EntitySpawn"]);

    // Dismissal.
    cast(&owner, 3, 2);
    let mut dismissal = until(
        &mut owner,
        |message| matches!(message, ServerMessage::EntityDespawn(despawn) if despawn.id == companion.id),
    )
    .await;
    dismissal.extend(settle(&world, &mut owner, owner_entity).await);
    assert_eq!(
        companion_steps(&dismissal, Some(companion.id)),
        [
            "CompanionGone".to_owned(),
            "InventoryUpdate companion".to_owned(),
            format!("EntityDespawn {:?}", EntityDespawnReason::Left),
        ],
        "{dismissal:#?}"
    );
    let seen = settle(&world, &mut watcher, watcher_entity).await;
    assert!(!seen.iter().any(owner_only), "{seen:#?}");
    assert_eq!(
        companion_steps(&seen, Some(companion.id)),
        [format!("EntityDespawn {:?}", EntityDespawnReason::Left)]
    );
    drop((owner, watcher));
    world.end().await;
}

/// MSG-166: `StoryScene` comes only from the `story_scene` action, after the run has committed
/// (its money change is stored), in the run's message order, to the scene's audience (`zone`:
/// everyone in the zone; by default the character alone), and is not sent again when the
/// character leaves the world and enters it again.
#[tokio::test]
async fn msg_166_story_scenes_follow_the_commit_in_run_order_and_are_not_repeated() {
    let _timed = Timed::start("msg_166");
    let events = "format = 1
[[event]]
id = 1
do = [
  {op = 'give_money', amount = 19},
  {op = 'story_scene', scene = 7, to = 'zone'},
  {op = 'say', text = 'test.answer'},
  {op = 'story_scene', scene = 8},
]
";
    let world = World::start(with_strings(
        Content::new()
            .templates(TALKER_TEMPLATES)
            .combat(TALKER_COMBAT)
            .zone(TALKER_SPAWN)
            .file("events/global.csevt", events),
        &["answer"],
    ))
    .await;
    let caller = world.player(Seed::new("Caller")).await;
    let passerby = world.player(Seed::new("Passerby").at(70.0, 4.0)).await;
    let (mut bot, entity, entry) = world.join("Caller", caller).await;
    let (mut other, other_entity, _) = world.join("Passerby", passerby).await;
    let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
    let scenes = |seen: &[ServerMessage]| -> Vec<u32> {
        seen.iter()
            .filter_map(|message| match message {
                ServerMessage::StoryScene(scene) => Some(scene.scene),
                _ => None,
            })
            .collect()
    };

    bot.interact(npc).unwrap();
    let seen = until(
        &mut bot,
        |message| matches!(message, ServerMessage::StoryScene(scene) if scene.scene == 8),
    )
    .await;
    // The run committed before its scenes went out.
    assert_eq!(world.saved(caller).await.money, 19);
    let said = seen
        .iter()
        .position(
            |message| matches!(message, ServerMessage::NpcDialog(dialog) if dialog.text == "test.answer"),
        )
        .unwrap_or_else(|| panic!("{seen:#?}"));
    let first = seen
        .iter()
        .position(|message| matches!(message, ServerMessage::StoryScene(scene) if scene.scene == 7))
        .unwrap();
    assert!(first < said, "{seen:#?}");
    assert_eq!(scenes(&seen), [7, 8]);
    assert!(scenes(&settle(&world, &mut bot, entity).await).is_empty());
    // The zone's scene reaches the other player in the zone; the caller's own one does not.
    assert_eq!(scenes(&settle(&world, &mut other, other_entity).await), [7]);

    // Leaving the world and entering it again does not repeat a scene.
    let left = bot.return_to_character_select().await.unwrap();
    assert!(matches!(left, cs_bot::LeaveAnswer::CharacterList(_)), "{left:?}");
    let entered = bot.select_character(caller.0).await.unwrap();
    bot.send(cs_bot::proto::ClientMessage::ZoneReady(
        cs_bot::proto::ZoneReady { zone: entered.zone },
    ))
    .unwrap();
    let mut seen = until(&mut bot, |message| {
        matches!(message, ServerMessage::ZoneEntered(_))
    })
    .await;
    seen.extend(settle(&world, &mut bot, entered.entity).await);
    assert!(scenes(&seen).is_empty(), "{seen:#?}");
    drop((bot, other));
    world.end().await;
}

/// MSG-164: the `story_scene` action skips a dead character: a scene for the zone reaches the
/// living players in it, the caller included, and not a dead one.
#[tokio::test]
async fn msg_164_story_scenes_are_not_sent_to_a_dead_character() {
    let _timed = Timed::start("msg_164_scene");
    let events = "format = 1\n[[event]]\nid = 1\ndo = [{op = 'story_scene', scene = 7, to = 'zone'}]\n";
    let world = World::start(
        Content::new()
            .templates(TALKER_TEMPLATES)
            .combat(TALKER_COMBAT)
            .zone(TALKER_SPAWN)
            .file("events/global.csevt", events),
    )
    .await;
    let caller = world.player(Seed::new("Caller")).await;
    let living = world.player(Seed::new("Living").at(70.0, 4.0)).await;
    let fallen = world.player(Seed::new("Fallen").at(40.0, 4.0)).await;
    let (mut bot, _, entry) = world.join("Caller", caller).await;
    let (mut other, other_entity, _) = world.join("Living", living).await;
    let (mut dead, dead_entity, _) = world.join("Fallen", fallen).await;
    let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
    let scenes = |seen: &[ServerMessage]| -> Vec<u32> {
        seen.iter()
            .filter_map(|message| match message {
                ServerMessage::StoryScene(scene) => Some(scene.scene),
                _ => None,
            })
            .collect()
    };
    world.zone(CombatTestCommand::Kill(dead_entity)).await;

    bot.interact(npc).unwrap();
    until(
        &mut bot,
        |message| matches!(message, ServerMessage::StoryScene(scene) if scene.scene == 7),
    )
    .await;
    assert_eq!(scenes(&settle(&world, &mut other, other_entity).await), [7]);
    // A dead character's zone round trips are dropped (WLD-032); the session's is not.
    world.tick_zone(WORLD, 1, 1).await.unwrap();
    assert!(scenes(&session_barrier(&mut dead).await).is_empty());
    drop((bot, other, dead));
    world.end().await;
}
