//! Experience and levels, NPC death, respawn and placement, player death, deriving stats again
//! and the package without the later specs' tables (specs/43 §4, §8, §13).

use std::collections::BTreeSet;

use cs_bot::LeaveAnswer;
use cs_bot::proto::{
    EntityDespawnReason, EntitySpawn, ExperienceBonus, LevelChange, LevelExperience, SelfStats,
    entity_state_bits::DEAD,
};
use cs_script::Value;

use super::*;

/// A rule script with the test's rules. Unless the test gives its own, every strike hits for
/// 200 hp and 200 mp and nothing regenerates.
fn rules(more: &str) -> String {
    let mut script = String::from("return {\n    hit_chance = function() return \"normal\" end,\n");
    if !more.contains("damage = ") {
        script.push_str(
            "    damage = function() return {hp = 200, mp = 200, attacker_hp = 0, attacker_mp = 0, stun = 0} end,\n",
        );
    }
    if !more.contains("regen = ") {
        script.push_str("    regen = function() return {hp = 0, mp = 0} end,\n");
    }
    script + more + "\n}\n"
}

const LEVELS: &str = "
[[row]]
level = 1
experience = 10
[[row]]
level = 2
experience = 20
[[row]]
level = 3
experience = 30
[[row]]
level = 4
experience = 50
";

/// Peaceful templates of nation 2, each with its other `npc_combat` fields.
fn peaceful(content: Content, templates: &[(u32, &str)]) -> Content {
    let ids: Vec<(u32, &str)> = templates.iter().map(|&(id, _)| (id, "nation = 2")).collect();
    let combat: Vec<(u32, String)> = templates
        .iter()
        .map(|&(id, fields)| (id, format!("aggression = 'peaceful'\n{fields}")))
        .collect();
    let combat: Vec<(u32, &str)> = combat.iter().map(|(id, fields)| (*id, fields.as_str())).collect();
    content.templates(&rows(&ids)).combat(&rows(&combat))
}

fn stats(messages: &[ServerMessage]) -> Vec<SelfStats> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::SelfStats(stats) => Some(stats.clone()),
            _ => None,
        })
        .collect()
}

fn levels(messages: &[ServerMessage]) -> Vec<LevelChange> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::LevelChange(change) => Some(change.clone()),
            _ => None,
        })
        .collect()
}

fn spawns_in(messages: &[ServerMessage]) -> Vec<EntitySpawn> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::EntitySpawn(spawn) => Some(spawn.clone()),
            _ => None,
        })
        .collect()
}

fn despawns(messages: &[ServerMessage]) -> Vec<(EntityId, EntityDespawnReason)> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::EntityDespawn(gone) => Some((gone.id, gone.reason)),
            _ => None,
        })
        .collect()
}

fn deaths(messages: &[ServerMessage]) -> Vec<(EntityId, Option<EntityId>)> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::Death(death) => Some((death.id, death.killer)),
            _ => None,
        })
        .collect()
}

fn position(messages: &[ServerMessage], pick: impl Fn(&ServerMessage) -> bool) -> Option<usize> {
    messages.iter().position(pick)
}

/// A player who comes into the world after the test began. Returns its index.
async fn latecomer(arena: &mut Arena, late: &Player<'_>) -> usize {
    let id = arena.seed(late).await;
    arena.chars.push(id);
    arena.enter(late.name, arena.chars.len() - 1).await
}

async fn saved(arena: &Arena, player: usize) -> CharacterState {
    let reply = arena
        .harness
        .storage()
        .load_character(arena.chars[player])
        .unwrap();
    reply.await.unwrap().unwrap().state
}

/// WLD-034: an NPC's death hands out experience; crossing a threshold of the level table raises
/// the level and recomputes the stats.
#[tokio::test]
async fn wld_034_npc_death_gives_experience_and_a_crossed_threshold_raises_level_and_stats() {
    let _timed = Timed::start("wld_034");
    let content = peaceful(
        Content::new()
            .part("regen", "interval = 600.0\n")
            .rules(&rules(""))
            .file(
                "tables/levels.toml",
                "[[row]]\nlevel = 1\nexperience = 10\n[[row]]\nlevel = 2\nexperience = 20\n[[row]]\nlevel = 3\nexperience = 100\n",
            )
            .zone(&spawns(&[(1, 7.0, 4.0), (2, 7.0, 5.0)])),
        &[(1, "experience = 5"), (2, "experience = 25")],
    );
    let mut arena = Arena::start(content, &[player("Climber", 6.0, 4.0)]).await;
    // 5 experience: below the first threshold of 10.
    arena.strike(0, 1).await;
    let first = arena.messages(0).await;
    assert_eq!(levels(&first), []);
    let own = stats(&first).pop().unwrap();
    assert_eq!((own.experience, own.hp_max, own.mp_max), (5, 100, 50));
    // 25 more: past the rows of levels 1 and 2, below that of level 3.
    arena.strike(0, 2).await;
    let second = arena.messages(0).await;
    let change = levels(&second).pop().unwrap();
    assert_eq!((change.id, change.level), (arena.ids[0], 3));
    assert_eq!(
        change.own,
        Some(LevelExperience {
            experience: 30,
            experience_next: 100
        })
    );
    // The stats of the new level, after the `LevelChange`.
    let raised = position(&second, |message| {
        matches!(message, ServerMessage::LevelChange(_))
    });
    let derived = position(
        &second,
        |message| matches!(message, ServerMessage::SelfStats(stats) if stats.hp_max == 120),
    );
    assert!(raised.is_some() && raised < derived, "{second:?}");
    let own = stats(&second).pop().unwrap();
    assert_eq!(
        (own.experience, own.hp, own.hp_max, own.mp, own.mp_max),
        (30, 120, 120, 60, 60)
    );
    arena.stop().await;
}

const CORPSES: &str = "
[[spawn]]
template = 1
position = [7.0, 0.0, 4.0]
respawn = 60.0
[[spawn]]
template = 2
position = [8.0, 0.0, 4.0]
respawn = 0.25
[[spawn]]
template = 3
position = [14.0, 0.0, 4.0]
respawn = 60.0
";

fn corpses(corpse_time: &str) -> Content {
    let content = Content::new()
        .part("interest", "region_size = 16.0\nradius = 1\n")
        .part("npc", &format!("corpse_time = {corpse_time}\n"))
        .part("regen", "interval = 600.0\n")
        .rules(&rules(""))
        .zone(CORPSES);
    let content = peaceful(content, &[(1, ""), (2, "")]);
    content
        .templates(&rows(&[(1, "nation = 2"), (2, "nation = 2"), (3, "nation = 1")]))
        .combat(&rows(&[
            (1, "aggression = 'peaceful'"),
            (2, "aggression = 'peaceful'"),
            (
                3,
                "aggression = 'aggressive'\nsearch_range = 0.5\nflags = ['guard', 'ignore_players']",
            ),
        ]))
}

/// WLD-090: at hp 0 an NPC sends `Death` naming the last striker, is `dead` and stops acting,
/// and every entity targeting it loses it; after `npc.corpse_time` it is despawned with reason
/// `died`; a copy that respawns earlier has its corpse removed first and its despawn timer
/// cancelled.
#[tokio::test]
async fn wld_090_dead_npc_sends_death_loses_its_targeters_and_despawns_after_the_corpse_time() {
    let _timed = Timed::start("wld_090");
    let mut arena = Arena::start(
        corpses("0.5"),
        &[player("Slayer", 6.0, 4.0), player("Watcher", 6.0, 4.5)],
    )
    .await;
    let (victim, quick, guard) = (arena.npcs[&1], arena.npcs[&2], arena.npcs[&3]);
    arena
        .apply(Command::OrderNpc {
            npc: guard,
            target: victim,
            leash: 50.0,
        })
        .await;
    assert_eq!(arena.brain_of(guard).await.target, Some(victim));
    // The first strike falls while the `AttackStart` is handled, and kills it (WLD-080, Q-2553).
    arena.bots[0].attack_start(victim).unwrap();
    let mut seen = [arena.messages(0).await, Vec::new()];
    arena.apply(Command::Kill(quick)).await;
    for (index, seen) in seen.iter_mut().enumerate() {
        seen.extend(arena.messages(index).await);
        assert_eq!(deaths(seen), [(victim, Some(arena.ids[0])), (quick, None)]);
    }
    let fallen = arena.brain_of(victim).await;
    assert_eq!(fallen.state, "dead");
    assert_eq!(arena.brain_of(guard).await.target, None);
    assert!(!arena.selection(0).await.1);
    // A player who comes into range during the corpse time is sent the dead NPC.
    let late = latecomer(&mut arena, &player("Latecomer", 6.0, 5.0)).await;
    let seen = arena.entries[late].npcs().find(|npc| npc.id == victim).unwrap();
    assert_eq!(seen.state & DEAD, DEAD);

    // The quick copy comes back after 0.25 s: its corpse leaves before the live copy is shown.
    arena.tick(4).await;
    assert_eq!(despawns(&arena.messages(1).await), []);
    arena.tick(1).await;
    let back = arena.messages(1).await;
    let gone = position(
        &back,
        |message| matches!(message, ServerMessage::EntityDespawn(gone) if gone.id == quick),
    );
    let alive = position(
        &back,
        |message| matches!(message, ServerMessage::EntitySpawn(spawn) if spawn.id == quick && spawn.state & DEAD == 0),
    );
    assert!(gone.is_some() && gone < alive, "{back:?}");
    arena.messages(late).await;

    // The corpse time of 0.5 s is ten ticks from the death.
    arena.tick(4).await;
    assert_eq!(despawns(&arena.messages(1).await), []);
    arena.tick(1).await;
    for index in [1, late] {
        // Only the victim: the quick copy's old despawn timer is cancelled.
        assert_eq!(
            despawns(&arena.messages(index).await),
            [(victim, EntityDespawnReason::Died)]
        );
    }
    arena.tick(10).await;
    assert_eq!(despawns(&arena.messages(1).await), []);
    let still = arena.brain_of(victim).await;
    assert_eq!((still.state, still.position), ("dead", fallen.position));
    arena.stop().await;
}

/// WLD-090: with `npc.corpse_time = 0` the server sends no despawn for a dead NPC, and players
/// who come into range later are not sent it.
#[tokio::test]
async fn wld_090_zero_corpse_time_sends_no_despawn_and_hides_the_corpse_from_latecomers() {
    let _timed = Timed::start("wld_090 zero");
    let mut arena = Arena::start(corpses("0.0"), &[player("Slayer", 6.0, 4.0)]).await;
    let victim = arena.npcs[&1];
    arena.strike(0, 1).await;
    assert_eq!(deaths(&arena.messages(0).await), [(victim, Some(arena.ids[0]))]);
    arena.tick(40).await;
    assert_eq!(despawns(&arena.messages(0).await), []);
    assert_eq!(arena.brain_of(victim).await.state, "dead");
    let late = latecomer(&mut arena, &player("Latecomer", 6.0, 5.0)).await;
    let seen: Vec<u32> = arena.entries[late].npcs().map(|npc| npc.template).collect();
    assert_eq!(seen, [2, 3]);
    arena.stop().await;
}

/// WLD-090, specs/32 `TargetHp`: during its corpse time a dead NPC is still in the interest area
/// of the players beside it, so a `TargetHpRequest` for it is answered, with hp 0. With
/// `npc.corpse_time = 0` there is no corpse to ask about: the request is ignored, and the reply
/// to the request after it, for a live NPC, comes first.
#[tokio::test]
async fn wld_090_a_corpse_answers_target_hp_requests_only_while_it_lies() {
    let _timed = Timed::start("wld_090 corpse target hp");
    for (corpse_time, answered) in [("0.5", true), ("0.0", false)] {
        let mut arena = Arena::start(corpses(corpse_time), &[player("Slayer", 6.0, 4.0)]).await;
        let (victim, other) = (arena.npcs[&1], arena.npcs[&2]);
        arena.strike(0, 1).await;
        assert_eq!(deaths(&arena.messages(0).await), [(victim, Some(arena.ids[0]))]);
        arena.bots[0].target_hp(victim).unwrap();
        arena.bots[0].target_hp(other).unwrap();
        let first = arena
            .wait(0, |message| match message {
                ServerMessage::TargetHp(reply) => Some(reply),
                _ => None,
            })
            .await;
        if answered {
            assert_eq!((first.id, first.hp), (victim, 0), "corpse time {corpse_time}");
        } else {
            assert_eq!(first.id, other, "corpse time {corpse_time}");
        }
        arena.stop().await;
    }
}

const RESPAWNS: &str = "
[[spawn]]
template = 1
position = [7.0, 0.0, 4.0]
respawn = 0.25
heading = 0.6
[[spawn]]
template = 2
position = [8.0, 0.0, 4.0]
respawn = 1.0
[[spawn]]
template = 3
position = [14.0, 0.0, 4.0]
respawn_mode = 'once'
respawn = 1.0
[[spawn]]
template = 4
position = [10.0, 0.0, 4.0]
respawn_mode = 'never'
respawn = 1.0
[[spawn]]
template = 5
area = { rect = [10.0, 6.0, 14.0, 8.0] }
placement = 'first'
respawn = 1.0
heading = 0.7
";

/// WLD-091: the delay is the spawn's `respawn`, or `spawn.respawn_substitute` when that is
/// below `spawn.respawn_min`; `always` comes back, `once` stays dead, `never` is removed; a
/// `first` copy comes back at its first point; the copy keeps its id and has its spawn's
/// heading, full hp and mp, an empty damage list, no target, and stands for `idle_time`.
#[tokio::test]
async fn wld_091_respawn_delay_modes_first_point_and_the_state_of_the_copy_that_comes_back() {
    let _timed = Timed::start("wld_091");
    let content = peaceful(
        Content::new()
            .part("interest", "region_size = 16.0\nradius = 1\n")
            .part("npc", "corpse_time = 0.1\n")
            .part("spawn", "respawn_min = 1.0\nrespawn_substitute = 0.5\n")
            .part("regen", "interval = 600.0\n")
            .rules(&rules(""))
            .zone(RESPAWNS),
        &[(1, "mp_max = 15"), (2, ""), (3, ""), (4, ""), (5, "")],
    );
    let mut arena = Arena::start(content, &[player("Slayer", 6.0, 4.0)]).await;
    let initial: BTreeMap<u32, EntitySpawn> = arena.entries[0]
        .npcs()
        .map(|npc| (npc.template, npc.clone()))
        .collect();
    let id = |template: u32| initial[&template].id;
    arena.apply(Command::MoveNpc(id(5), [5.5, 0.0, 7.5])).await;
    arena.strike(0, 1).await;
    assert_eq!(arena.vitals(1).await.list.len(), 1);
    for template in 2..=5 {
        arena.apply(Command::Kill(id(template))).await;
    }

    // Template 1's 0.25 s is below the minimum of 1 s: the substitute, 0.5 s, from its death.
    arena.tick(9).await;
    assert_eq!(spawns_in(&arena.messages(0).await), []);
    arena.tick(1).await;
    let back = spawns_in(&arena.messages(0).await);
    assert_eq!(back.len(), 1, "{back:?}");
    assert_eq!(
        (back[0].id, back[0].position, back[0].heading),
        (id(1), [7.0, 0.0, 4.0], 0.6)
    );
    assert_eq!((back[0].hp_pct, back[0].state), (100, 0));
    assert_eq!(
        arena.vitals(1).await,
        Vitals {
            hp: 100,
            mp: 15,
            total: 0,
            list: BTreeMap::new()
        }
    );
    let brain = arena.brain(1).await;
    // The default `idle_time` of 5 s.
    assert_eq!(
        (brain.state, brain.target, brain.delay),
        ("standing", None, 5 * HZ)
    );

    // The others' own delay of 1 s.
    arena.tick(9).await;
    assert_eq!(spawns_in(&arena.messages(0).await), []);
    arena.tick(1).await;
    let back = spawns_in(&arena.messages(0).await);
    let ids: BTreeSet<EntityId> = back.iter().map(|spawn| spawn.id).collect();
    assert_eq!(ids, BTreeSet::from([id(2), id(5)]));
    // The `first` copy is at its first point, not where it had gone.
    let first = back.iter().find(|spawn| spawn.id == id(5)).unwrap();
    assert_eq!((first.position, first.heading), (initial[&5].position, 0.7));
    // `once` stays dead through its later checks; `never` is gone.
    arena.tick(2 * HZ).await;
    assert_eq!(spawns_in(&arena.messages(0).await), []);
    assert_eq!(arena.brain_of(id(3)).await.state, "dead");
    assert!(arena.command(Command::Inspect(id(4))).await.is_none());
    arena.stop().await;
}

const PLACES: &str = "
[[spawn]]
template = 1
position = [7.0, 3.0, 5.0]
[[spawn]]
template = 2
area = { rect = [14.5, 12.75, 10.25, 10.25] }
count = 8
confine = [10, 10, 13.5, 13]
[[spawn]]
template = 3
area = { circle = [20, 10, 1.75] }
count = 8
[[spawn]]
template = 4
area = { rect = [40.5, 41.5, 44.0, 44.0] }
respawn = 0.25
[[spawn]]
template = 5
area = { rect = [26.25, 21.25, 26.75, 21.75] }
[[spawn]]
template = 6
area = { rect = [26.125, 21.75, 26.9375, 23.5] }
[[spawn]]
template = 7
area = { rect = [28.1, 28.1, 28.9, 28.9] }
count = 8
";

/// WLD-092: a `position` spawn uses the point with the ground's height; a `circle` draws in
/// the disc; a `rect` draws whole metres per axis (`spawn.whole_metres`), uniformly in the span
/// on an axis that holds no whole number (Q-1552), or the first corner's value when the span is
/// below `spawn.min_span`; a point must be walkable for NPCs and inside the `confine`; when
/// every draw fails the copy is at the area's first corner at its first placement and keeps
/// its previous position later.
#[tokio::test]
async fn wld_092_placement_draws_walkable_confined_points_and_falls_back_when_all_draws_fail() {
    let _timed = Timed::start("wld_092");
    // A 32 m walk grid whose cells of x 12 to 13 are blocked in the rect's rows.
    let grid = super::npc::grid(32, 32, &[(12, 11), (12, 12)]);
    let content = peaceful(
        Content::new()
            .part("interest", "region_size = 16.0\nradius = 1\n")
            .part("spawn", "whole_metres = true\nmin_span = 0.75\n")
            .grid(grid.clone())
            .zone(PLACES),
        &[(1, ""), (2, ""), (3, ""), (4, ""), (5, ""), (6, ""), (7, "")],
    );
    let arena = Arena::start(content, &[player("Surveyor", 12.0, 12.0)]).await;
    let placed = |template: u32| -> Vec<[f32; 3]> {
        arena.entries[0]
            .npcs()
            .filter(|npc| npc.template == template)
            .map(|npc| npc.position)
            .collect()
    };
    // The authored y is replaced by the ground's.
    assert_eq!(placed(1), [[7.0, 0.0, 5.0]]);
    let rect = placed(2);
    assert_eq!(rect.len(), 8);
    for [x, y, z] in &rect {
        // Whole metres of 11..=14 by 11..=12, less the confine's edge at 13.5 and the blocked cells.
        assert!([11.0, 13.0].contains(x) && [11.0, 12.0].contains(z), "{rect:?}");
        assert!(grid.is_walkable([*x, *z]));
        assert_eq!(*y, 0.0);
    }
    assert!(rect.iter().any(|point| *point != rect[0]), "{rect:?}");
    let disc = placed(3);
    assert_eq!(disc.len(), 8);
    for [x, _, z] in &disc {
        assert!((x - 20.0).hypot(z - 10.0) <= 1.75, "{disc:?}");
    }
    assert!(disc.iter().any(|point| *point != disc[0]), "{disc:?}");
    // Both spans are below `min_span`: the first corner's values.
    assert_eq!(placed(5), [[26.25, 0.0, 21.25]]);
    // No whole metre lies between 26.125 and 26.9375: x is drawn in the span as without
    // `whole_metres`, while z still draws whole metres (Q-1552).
    let [[x, _, z]] = placed(6)[..] else {
        panic!("{:?}", placed(6))
    };
    assert!((26.125..=26.9375).contains(&x) && x != 26.125, "{x}");
    assert!([22.0, 23.0].contains(&z), "{z}");
    // Neither axis of [28.1, 28.9] (above `min_span`) holds a whole metre: every copy is drawn inside it, the
    // draws spread, and none falls back to the first corner.
    let unit = placed(7);
    assert_eq!(unit.len(), 8);
    for [x, _, z] in &unit {
        assert!((28.1..=28.9).contains(x) && (28.1..=28.9).contains(z), "{unit:?}");
        assert_ne!([*x, *z], [28.1, 28.1], "{unit:?}");
    }
    assert!(unit.iter().any(|point| *point != unit[0]), "{unit:?}");
    // The whole area is outside the walk grid: the first corner again.
    let (outside, at) = arena.spawned(4).await;
    assert!(!grid.is_walkable([40.5, 41.5]));
    assert_eq!(at, [40.5, 0.0, 41.5]);
    // At its respawn every draw fails again: it keeps its previous position.
    arena.apply(Command::MoveNpc(outside, [41.0, 0.0, 42.0])).await;
    arena.apply(Command::Kill(outside)).await;
    arena.tick(5).await;
    assert_eq!(arena.spawned(4).await, (outside, [41.0, 0.0, 42.0]));
    assert_eq!(arena.brain_of(outside).await.state, "standing");
    arena.stop().await;
}

/// WLD-092 for an arrival area (WLD-097 `table`): with the row's `whole_metres` and no whole
/// metre in either axis of [10.2, 10.8], the point is drawn in the area as without it
/// (Q-1552) instead of failing and falling through to the zone's start.
#[tokio::test]
async fn wld_092_whole_metres_arrival_area_without_a_whole_number_draws_in_the_area() {
    let _timed = Timed::start("wld_092_arrival");
    let content = Content::new()
        .part("respawn", "sources = ['table', 'start']\n")
        .part("regen", "interval = 600.0\n")
        .rules(&rules(""))
        .file(
            "tables/respawn_points.toml",
            "[[row]]\nid = 1\nzone = 1\nnation = 0\narea = [10.2, 10.2, 10.8, 10.8]\nwhole_metres = true\n",
        );
    let mut arena = Arena::start(content, &[player("Arrival", 6.0, 4.0)]).await;
    let mut drawn = Vec::new();
    for _ in 0..4 {
        arena.apply(Command::Kill(arena.ids[0])).await;
        arena.bots[0].respawn_request().unwrap();
        let respawn = arena
            .wait(0, |message| match message {
                ServerMessage::Respawn(respawn) => Some(respawn),
                _ => None,
            })
            .await;
        let [x, _, z] = respawn.position;
        assert_eq!(respawn.zone, 1);
        assert!(
            (10.2..=10.8).contains(&x) && (10.2..=10.8).contains(&z),
            "{:?}",
            respawn.position
        );
        drawn.push([x, z]);
    }
    assert!(drawn.iter().any(|point| *point != drawn[0]), "{drawn:?}");
    arena.stop().await;
}

const AWARD: &str = r#"
    damage = function(attacker)
        local hp = if attacker.name == "First" then 20 elseif attacker.name == "Departed" then 10 else 50
        return {hp = hp, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    experience = function(victim, total, entries, parties)
        assert(victim.kind == "monster" and victim.template.id == 1 and victim.hp == 0)
        assert(total == 60 and #entries == 3 and #parties == 0)
        -- The departed character struck first.
        local departed, first, second = entries[1], entries[2], entries[3]
        assert(departed.player == nil and departed.distance == nil and departed.damage == 10)
        assert(first.player.name == "First" and first.player.kind == "player" and first.damage == 20)
        assert(math.abs(first.distance - 1) < 0.001)
        assert(second.player.name == "Second" and second.damage == 30)
        assert(first.party == nil and second.party == nil and departed.party == nil)
        return {
            {player = first.id, amount = 7, bonus = 10},
            {player = second.id, amount = 3, bonus = 1},
            {player = departed.id, amount = 999},
            {player = "4", amount = 999, bonus = 10},
        }
    end,
"#;

/// WLD-093: at an NPC's death the rule `experience` gets the victim, its total damage and the
/// damage list; each amount is added to its player if it is still in the zone; an amount for
/// a player outside the list is ignored; a bonus of 2 or more is announced with
/// `ExperienceBonus` to the players around before the `SelfStats`; with a total damage of 0
/// the rule is not called.
#[tokio::test]
async fn wld_093_experience_rule_gets_the_damage_list_and_awards_listed_players_in_the_zone() {
    let _timed = Timed::start("wld_093");
    let script = rules(AWARD);
    let content = peaceful(
        Content::new()
            .part("regen", "interval = 600.0\n")
            .rules(&script)
            .file("tables/levels.toml", "[[row]]\nlevel = 1\nexperience = 1000\n")
            .zone(&spawns(&[(1, 7.0, 4.0), (2, 7.0, 5.0)])),
        &[(1, "hp_max = 60"), (2, "")],
    );
    let mut arena = Arena::start(
        content,
        &[
            player("First", 6.0, 4.0),
            player("Second", 6.0, 4.0),
            player("Departed", 6.0, 4.0),
            player("Watcher", 6.0, 4.0),
        ],
    )
    .await;
    arena
        .apply(Command::WatchRuleInputs(vec!["experience".to_owned()]))
        .await;
    // A death by `kill`: total damage 0, the rule is not called and nobody gains.
    arena.apply(Command::Kill(arena.npcs[&2])).await;
    let Some(Reply::RuleInputs(calls)) = arena.command(Command::TakeRuleInputs).await else {
        panic!("no rule inputs")
    };
    assert!(calls.get("experience").is_none_or(Vec::is_empty), "{calls:?}");

    arena.strike(2, 1).await;
    arena.messages(2).await;
    assert!(matches!(
        arena.bots[2].logout().await.unwrap(),
        LeaveAnswer::Disconnected(_)
    ));
    for index in [0, 1, 3] {
        assert_eq!(stats(&arena.messages(index).await), []);
    }
    arena.strike(0, 1).await;
    arena.strike(1, 1).await;
    let Some(Reply::RuleInputs(calls)) = arena.command(Command::TakeRuleInputs).await else {
        panic!("no rule inputs")
    };
    let call = &calls["experience"];
    assert_eq!(call.len(), 1);
    assert!(matches!(&call[0][1], Value::Int(60)), "{:?}", call[0][1]);

    let bonus = ServerMessage::ExperienceBonus(ExperienceBonus {
        id: arena.ids[0],
        times: 10,
    });
    let first = arena.messages(0).await;
    let announced = position(&first, |message| *message == bonus);
    let reported = position(&first, |message| matches!(message, ServerMessage::SelfStats(_)));
    assert!(announced.is_some() && announced < reported, "{first:?}");
    assert_eq!(stats(&first).pop().unwrap().experience, 7);
    let second = arena.messages(1).await;
    assert_eq!(stats(&second).pop().unwrap().experience, 3);
    // The watcher is around the first player: it is told of the bonus and gains nothing.
    let watcher = arena.messages(3).await;
    assert_eq!(
        watcher
            .iter()
            .filter(|message| matches!(message, ServerMessage::ExperienceBonus(_)))
            .collect::<Vec<_>>(),
        [&bonus]
    );
    assert_eq!(stats(&watcher), []);
    // The departed player's amount went to nobody.
    assert_eq!(saved(&arena, 2).await.experience, 0);
    arena.stop().await;
}

/// WLD-095: experience lost is subtracted; below 0 with `level.can_lose` and a level of at
/// least `level.lose_min` the level drops by 1, the new level's row is added (per_level) and
/// the result is floored at 0; otherwise experience becomes 0.
#[tokio::test]
async fn wld_095_experience_loss_drops_one_level_from_lose_min_and_floors_at_zero() {
    let _timed = Timed::start("wld_095");
    let content = Content::new()
        .part(
            "level",
            "experience_mode = 'per_level'\ncan_lose = true\nlose_min = 3\n",
        )
        .part("regen", "interval = 600.0\n")
        .rules(&rules("death_penalty = function() return 37 end,"))
        .file("tables/levels.toml", LEVELS);
    let mut arena = Arena::start(
        content,
        &[
            player("Kept", 6.0, 4.0).level(4, 40),
            player("Dropped", 6.0, 4.0).level(4, 12),
            player("Floored", 6.0, 4.0).level(3, 2),
            player("Low", 6.0, 4.0).level(2, 12),
        ],
    )
    .await;
    // (level, experience) after losing 37; level 3's row is 30, level 2's 20.
    let expected = [(4, 3), (3, 5), (2, 0), (2, 0)];
    for (index, (level, experience)) in expected.into_iter().enumerate() {
        let before = saved(&arena, index).await.level;
        arena.apply(Command::Kill(arena.ids[index])).await;
        let messages = arena.session_messages(index).await;
        let changes: Vec<u16> = levels(&messages)
            .iter()
            .filter(|change| change.id == arena.ids[index])
            .map(|change| change.level)
            .collect();
        if level == before {
            assert!(changes.is_empty(), "player {index}: {changes:?}");
        } else {
            assert_eq!(changes, [level], "player {index}");
        }
        let own = stats(&messages).pop().unwrap();
        // Stats are derived again for the level: 90 + 10 a level by default.
        assert_eq!(
            (own.experience, own.hp, own.hp_max),
            (experience, 0, 90 + 10 * u32::from(level)),
            "player {index}"
        );
    }
    arena.stop().await;
}

/// A player's strike on an NPC takes nothing: a player's first strike falls while its
/// `AttackStart` is handled (WLD-080, Q-2553), and the NPC it attacks stays alive to strike back.
const DEATH: &str = r#"
    damage = function(attacker, target)
        local loss = if target.kind == "player" then 200 else 0
        return {hp = loss, mp = loss, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    regen = function(entity) return {hp = if entity.kind == "player" then 1 else 0, mp = 0} end,
    death_penalty = function(victim, killer, cause)
        assert(victim.kind == "player" and victim.hp == 0)
        if cause == "strike" then
            assert(killer.template.id == 1 and victim.name == "Victim")
            return 30
        end
        assert(cause == "other" and killer == nil)
        return 25
    end,
"#;

/// WLD-096: at hp 0 a player dies: `Death` is sent, NPCs targeting it lose it, auto-attack and
/// regeneration stop and experience loses `death_penalty(victim, killer, cause)`. A character
/// saved at hp 0 enters dead: `Death` (killer none) goes to it and those around it with no new
/// loss, and its saved pending loss stays.
#[tokio::test]
async fn wld_096_player_death_stops_fight_and_regen_takes_the_penalty_and_a_dead_one_enters_dead() {
    let _timed = Timed::start("wld_096");
    let script = rules(DEATH);
    let content = Content::new()
        .part("regen", "interval = 0.05\n")
        .rules(&script)
        .file("tables/levels.toml", "[[row]]\nlevel = 1\nexperience = 1000\n")
        .templates(&rows(&[(1, "nation = 2"), (2, "nation = 2")]))
        .combat(&rows(&[
            (1, "aggression = 'peaceful'"),
            (2, "aggression = 'peaceful'"),
        ]))
        .zone(&spawns(&[(1, 7.0, 4.0), (2, 7.0, 5.0)]));
    let mut fallen = player("Fallen", 6.0, 5.0).level(1, 50).dead();
    fallen.state.last_death_loss = 7;
    fallen.state.last_killer_player = true;
    let mut arena = Arena::start(
        content,
        &[
            player("Victim", 6.0, 4.0).level(1, 50),
            player("Watcher", 6.0, 4.5).level(1, 50),
            fallen,
        ],
    )
    .await;
    let (victim, striker, hunter) = (arena.ids[0], arena.npcs[&1], arena.npcs[&2]);

    // The character saved dead: the watcher saw it spawn dead, then both got its `Death`.
    let dead = arena.ids[2];
    let seen = arena.messages(1).await;
    let shown = position(
        &seen,
        |message| matches!(message, ServerMessage::EntitySpawn(spawn) if spawn.id == dead && spawn.state & DEAD != 0),
    );
    let died = position(
        &seen,
        |message| matches!(message, ServerMessage::Death(death) if death.id == dead && death.killer.is_none()),
    );
    assert!(shown.is_some() && shown < died, "{seen:?}");
    let own = arena.session_messages(2).await;
    assert_eq!(deaths(&own), [(dead, None)]);
    assert_eq!(stats(&own), []);
    arena.tick(2).await;
    assert_eq!(arena.player_vitals(2).await.0, 0);
    arena.session_messages(2).await;
    assert!(matches!(
        arena.bots[2].logout().await.unwrap(),
        LeaveAnswer::Disconnected(_)
    ));
    let kept = saved(&arena, 2).await;
    assert_eq!(
        (
            kept.hp,
            kept.experience,
            kept.last_death_loss,
            kept.last_killer_player
        ),
        (0, 50, 7, true)
    );

    // A living player is killed by an NPC's strike while it attacks and is hunted.
    arena
        .apply(Command::OrderNpc {
            npc: hunter,
            target: victim,
            leash: 50.0,
        })
        .await;
    assert_eq!(arena.brain_of(hunter).await.target, Some(victim));
    arena.bots[0].attack_start(striker).unwrap();
    arena.messages(0).await;
    assert!(arena.selection(0).await.1);
    arena.messages(1).await;
    arena.npc_strike(striker, victim).await;
    let own = arena.session_messages(0).await;
    assert_eq!(deaths(&own), [(victim, Some(striker))]);
    assert_eq!(stats(&own).pop().unwrap().experience, 20);
    assert_eq!(deaths(&arena.messages(1).await), [(victim, Some(striker))]);
    assert_eq!(arena.brain_of(hunter).await.target, None);
    assert!(!arena.selection(0).await.1);
    // Regeneration adds 1 hp a tick to the living only; the dead may not start an attack.
    arena.bots[0].attack_start(striker).unwrap();
    arena.session_messages(0).await;
    arena.tick(3).await;
    assert_eq!(arena.player_vitals(0).await.0, 0);
    assert!(!arena.selection(0).await.1);

    // A death by `kill` has no killer and the cause `other`.
    arena.apply(Command::Kill(arena.ids[1])).await;
    let own = arena.session_messages(1).await;
    assert_eq!(deaths(&own), [(arena.ids[1], None)]);
    assert_eq!(stats(&own).pop().unwrap().experience, 25);
    arena.stop().await;
}

/// WLD-096: a player who dies while it still has hp (a `kill`, not a strike that took its last
/// hp) is sent its own vitals at hp 0, even when the death costs no experience and leaves its
/// level and stats as they were.
#[tokio::test]
async fn wld_096_a_player_killed_with_hp_left_is_sent_its_hp_0() {
    let _timed = Timed::start("wld_096 kill vitals");
    let content = Content::new()
        .rules(&rules(""))
        .file("tables/levels.toml", "[[row]]\nlevel = 1\nexperience = 1000\n")
        .templates(&rows(&[(1, "nation = 2")]))
        .combat(&rows(&[(1, "aggression = 'peaceful'")]))
        .zone(&spawns(&[(1, 7.0, 4.0)]));
    let mut arena = Arena::start(content, &[player("Victim", 6.0, 4.0).level(1, 50)]).await;
    let victim = arena.ids[0];
    assert_ne!(arena.player_vitals(0).await.0, 0);
    arena.session_messages(0).await;
    arena.apply(Command::Kill(victim)).await;
    let own = arena.session_messages(0).await;
    assert_eq!(deaths(&own), [(victim, None)]);
    let sent = stats(&own);
    assert!(
        sent.last()
            .is_some_and(|stats| stats.hp == 0 && stats.experience == 50),
        "{sent:?}"
    );
    arena.stop().await;
}

/// WLD-096, MSG-010: a player who dies is shown `dead` and nothing else it did not hold: a
/// sitting player stands up dead, so those around it get its state with exactly the `dead` bit.
#[tokio::test]
async fn wld_096_a_sitting_player_who_dies_is_shown_dead_and_no_longer_sitting() {
    use cs_bot::proto::{ClientMessage, Posture, entity_state_bits::SITTING};
    let _timed = Timed::start("wld_096 dead state");
    let content = Content::new()
        .rules(&rules(""))
        .templates(&rows(&[(1, "nation = 2")]))
        .combat(&rows(&[(1, "aggression = 'peaceful'")]))
        .zone(&spawns(&[(1, 7.0, 4.0)]));
    let mut arena = Arena::start(
        content,
        &[player("Victim", 6.0, 4.0), player("Watcher", 6.0, 4.5)],
    )
    .await;
    let victim = arena.ids[0];
    let state_of = |messages: &[ServerMessage]| {
        messages.iter().rev().find_map(|message| match message {
            ServerMessage::EntityState(state) if state.id == victim => Some(state.state),
            _ => None,
        })
    };
    arena.messages(1).await;
    arena.bots[0]
        .send(ClientMessage::Posture(Posture { sitting: true }))
        .unwrap();
    arena.messages(0).await;
    assert_eq!(state_of(&arena.messages(1).await), Some(SITTING));

    arena.apply(Command::Kill(victim)).await;
    let seen = arena.messages(1).await;
    assert_eq!(deaths(&seen), [(victim, None)]);
    assert_eq!(state_of(&seen), Some(DEAD), "{seen:?}");
    arena.stop().await;
}

const DERIVE: &str = r#"
    derive_stats = function(c)
        local hp = if c.name == "Floor" and c.hp == 70 then 10 else 100 + c.level * 10 - (c.zone - 1) * 40
        return {hp_max = hp, mp_max = 45 - c.zone * 2, attack_interval = 1.5, attack_reach = 2, values = {}}
    end,
    damage = function() return {hp = 30, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
"#;

/// WLD-099: `derive_stats` runs again when the level or the zone changes and when a change of
/// current hp affects it; afterwards hp is min(hp, `hp_max`) but never less than
/// min(hp, `stats.hp_floor`), and mp is min(mp, `mp_max`).
#[tokio::test]
async fn wld_099_stats_are_derived_again_on_level_zone_and_hp_changes_with_the_hp_floor() {
    let _timed = Timed::start("wld_099");
    let script = rules(DERIVE);
    let content = peaceful(
        Content::new()
            .part("level", "refill = false\n")
            .part("stats", "hp_floor = 20\n")
            .part("regen", "interval = 600.0\n")
            .rules(&script)
            .file("tables/levels.toml", LEVELS)
            .zone(&spawns(&[(1, 7.0, 4.0)])),
        &[(1, "")],
    );
    let mut arena = Arena::start(content, &[player("Climber", 6.0, 4.0), player("Floor", 6.0, 4.5)]).await;
    // On entry in zone 1 at level 1: hp_max 110, mp_max 43, so the saved 50 mp become 43.
    assert_eq!(arena.player_vitals(0).await, (100, 43, 0));

    // A level: hp_max 120; without the refill hp and mp stay.
    let server = arena.harness.server();
    server.add_experience_for_test(arena.chars[0], 10).await.unwrap();
    let own = stats(&arena.messages(0).await).pop().unwrap();
    assert_eq!((own.hp, own.hp_max, own.mp, own.mp_max), (100, 120, 43, 43));

    // A change of hp that the rule reads: hp_max 10, and hp stops at the floor of 20.
    arena.npc_strike(arena.npcs[&1], arena.ids[1]).await;
    let own = stats(&arena.messages(1).await).pop().unwrap();
    assert_eq!((own.hp, own.hp_max), (20, 10));
    assert_eq!(arena.player_vitals(1).await.0, 20);

    // Zone 2 at level 2: hp_max 80 and mp_max 41 cut the 100 hp and 43 mp.
    arena
        .harness
        .server()
        .place_character_for_test(arena.chars[0], 2, [6.0, 0.0, 4.0], 0.0)
        .await
        .unwrap();
    let change = arena
        .wait(0, |message| match message {
            ServerMessage::ZoneChange(change) => Some(change),
            _ => None,
        })
        .await;
    arena.bots[0].zone_ready(change.zone).await.unwrap();
    let there = arena.command_in(2, Command::PlayerVitals(arena.ids[0])).await;
    assert!(
        matches!(there, Some(Reply::PlayerVitals { hp: 80, mp: 41, .. })),
        "{there:?}"
    );
    arena.stop().await;
}

/// WLD-140: a package without the later specs' tables behaves as if their data were empty: an
/// NPC's death makes no drop, players never strike players, `Interact` with an NPC is answered
/// with its talk action, the `experience` rule gets no parties and `saved_bind` gives no
/// respawn point.
#[tokio::test]
async fn wld_140_package_without_later_tables_has_no_drops_parties_binds_or_player_strikes() {
    let _timed = Timed::start("wld_140");
    let content = peaceful(
        Content::new()
            .part("npc", "talk_action = 31\n")
            .part("respawn", "sources = ['saved_bind', 'start']\n")
            .part("regen", "interval = 600.0\n")
            .rules(&rules(""))
            .zone(&spawns(&[(1, 7.0, 4.0), (2, 7.0, 5.0)])),
        &[(1, ""), (2, "")],
    );
    let mut arena = Arena::start(content, &[player("Striker", 6.0, 4.0), player("Peer", 6.0, 4.5)]).await;
    let (peer, talker) = (arena.ids[1], arena.npcs[&2]);
    // Hostile holds for no two players.
    arena.bots[0].attack_start(peer).unwrap();
    arena.messages(0).await;
    arena.tick(2).await;
    assert!(!arena.selection(0).await.1);
    assert_eq!(arena.player_vitals(1).await.0, 100);

    // No menu, shop, service or quest: the talk action.
    arena.bots[0].interact(talker).unwrap();
    let talk: Vec<_> = arena
        .messages(0)
        .await
        .into_iter()
        .filter_map(|message| match message {
            ServerMessage::EntityAction(action) => Some((action.id, action.action, action.target)),
            _ => None,
        })
        .collect();
    assert_eq!(talk, [(talker, 31, None)]);

    // The NPC's death: no parties for the rule, and no drop.
    arena
        .apply(Command::WatchRuleInputs(vec!["experience".to_owned()]))
        .await;
    arena.strike(0, 1).await;
    let Some(Reply::RuleInputs(calls)) = arena.command(Command::TakeRuleInputs).await else {
        panic!("no rule inputs")
    };
    let call = &calls["experience"];
    assert_eq!(call.len(), 1);
    assert!(
        matches!(&call[0][3], Value::List(parties) if parties.is_empty()),
        "{:?}",
        call[0][3]
    );
    arena.tick(2).await;
    let after = arena.messages(0).await;
    assert_eq!(deaths(&after), [(arena.npcs[&1], Some(arena.ids[0]))]);
    assert!(
        !after.iter().any(|message| matches!(
            message,
            ServerMessage::LootAvailable(_) | ServerMessage::LootContents(_) | ServerMessage::LootNotice(_)
        )),
        "{after:?}"
    );

    // `saved_bind` gives no point: the respawn falls through to the zone's start.
    arena.apply(Command::Kill(peer)).await;
    arena.bots[1].respawn_request().unwrap();
    let respawn = arena
        .wait(1, |message| match message {
            ServerMessage::Respawn(respawn) => Some(respawn),
            _ => None,
        })
        .await;
    assert_eq!((respawn.zone, respawn.position), (1, [4.0, 0.0, 4.0]));
    arena.stop().await;
}
