//! Fights in a war on the running server (specs/4A §5 to §7): kills and their rules, objectives,
//! gates and switches, rewards, national points, standing and the month reset. Zone ticks and the
//! war tick run only when a test steps them.

use std::collections::BTreeMap;

use cs_bot::proto::{self as p, ServerMessage as S};
use cs_storage::{WarCommit, WarInstance, WarPhase, WarTally};

use super::war_life::{gm_seen, is_notice, next, stored};
use super::*;

/// The profile stats that carry national points (WAR-042's defaults).
const STANDING_STATS: &str =
    "[[row]]\nid = 80\nkey = \"national_points\"\n[[row]]\nid = 81\nkey = \"national_points_month\"\n";

fn zone_rows(extra: &str) -> String {
    String::from_utf8(
        cs_testdata::build_files()
            .unwrap()
            .remove("tables/zones.toml")
            .unwrap(),
    )
    .unwrap()
    .replace("id = 1\n", &format!("id = 1\n{extra}"))
    .replace("id = 2\n", &format!("id = 2\n{extra}"))
}

/// A character of `nation` at (4, 4) of `zone` at level 1, with 4 national points and 1 monthly
/// point (nation 1) or 3 and 3 (other nations).
async fn fighter(world: &World, name: &str, nation: u8, zone: u16, money: u64, gm: GmLevel) -> CharId {
    let id = world
        .player(Seed {
            nation,
            zone,
            money,
            gm,
            ..Seed::new(name).at(4.0, 4.0)
        })
        .await;
    let mut state = world.saved(id).await;
    state.level = 1;
    state.standing.points = if nation == 1 { 4 } else { 3 };
    state.standing.points_month = if nation == 1 { 1 } else { 3 };
    world
        .storage()
        .save_character_state(id, state)
        .unwrap()
        .await
        .unwrap();
    id
}

/// Run zone ticks one at a time, then a war tick, until `bot` has been sent a message that
/// `found` accepts; every message it was sent on the way, in order. Only the watchdog ends a
/// wait that finds nothing, not a number of ticks.
async fn tick_until(world: &World, bot: &mut Bot, entity: EntityId, found: impl Fn(&S) -> bool) -> Vec<S> {
    stepped(
        async || {
            world.tick(1).await.unwrap();
            world.war_tick().await.unwrap();
            zone_barrier(bot, entity).await
        },
        |seen| seen.iter().any(&found),
    )
    .await
}

fn points(stats: &p::SelfStats) -> (Option<u64>, Option<u64>) {
    let value = |id| {
        stats
            .stats
            .iter()
            .find(|stat| stat.id == id)
            .map(|stat| stat.value as u64)
    };
    (value(80), value(81))
}

const KILL_WAR: &str = r#"
[points]
min = 0
max = 12

[[war]]
id = 7
name = "war.example"
zones = [1]
nations = [1, 2]
victory = ["fewer_dead", "more_kills"]
notices = { won = "war.test.won", lost = "war.test.lost" }
closing = [{ at = 0, action = "decide" }, { at = 0, action = "announce_result" }, { at = 0, action = "end" }]
"#;

const KILL_RULES: &str = r#"
return {
    regen = function() return { hp = 0, mp = 0 } end,
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 100, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    kill_points = function(context)
        if context.war then
            assert(context.party and #context.party.members == 2)
            assert(context.party.members[2].entity.name == "Peer")
            assert(context.killer_tally.kills == 1 and context.victim_tally.deaths == 1)
        else
            assert(context.party == nil and context.killer_tally == nil)
        end
        return {{player = context.killer.character_id, amount = 15},
                {player = context.victim.character_id, amount = -8}, {player = "99999", amount = 50}}
    end,
    kill_money = function(context)
        return {{player = context.killer.character_id, amount = 20},
                {player = context.victim.character_id, amount = -50}}
    end,
}
"#;

/// Whether `seen` holds the national points and the money update a kill sends one of its sides.
fn kill_updates(seen: &[S], expected_points: u64, expected_money: u64) -> bool {
    seen.iter().any(|m| {
        matches!(m, S::SelfStats(view)
        if points(view) == (Some(expected_points), Some(expected_points)))
    }) && seen.iter().any(|m| {
        matches!(m, S::InventoryUpdate(update)
            if update.reason == p::InventoryReason::War && update.money == Some(expected_money))
    })
}

/// WAR-040, WAR-042, WAR-043: a player killed by a party member in an open war's zone adds once
/// to its nation's dead and the killer's nation's kills and to both tallies (not the party
/// peer's); `kill_points` sees the party and the tallies, and its list changes national and
/// monthly points by each delta, clamped to `points.min` … `points.max`, with `SelfStats` to the
/// online characters and the change stored (an unknown character's entry is dropped);
/// `kill_money` changes money within 0 … `inventory.money_max` with `InventoryUpdate { war }`.
/// A kill outside the war's zones applies both rules (without war context) and counts nothing.
#[tokio::test]
async fn war_040_042_043_kills_count_once_and_apply_clamped_points_and_money() {
    let _timed = Timed::start("war_040_042_043");
    let content = Content::new()
        .part("war", KILL_WAR)
        .part("items", "[inventory]\nmoney_max = 100\n")
        .rules(KILL_RULES)
        .file("tables/zones.toml", &zone_rows("hostility = 2\n"))
        .file(
            "tables/hostility.toml",
            "[[row]]\nid = 2\nplayers = 'other_nation'\n",
        )
        .file("tables/stats.toml", STANDING_STATS);
    let world = World::start(content).await;
    let admin = fighter(&world, "Admin", 1, 2, 0, GmLevel::Administrator).await;
    let killer = fighter(&world, "Killer", 1, 1, 95, GmLevel::Player).await;
    let victim = fighter(&world, "Victim", 2, 1, 10, GmLevel::Player).await;
    let peer = fighter(&world, "Peer", 1, 1, 0, GmLevel::Player).await;
    let exterior = fighter(&world, "Exterior", 1, 2, 95, GmLevel::Player).await;
    let outside = fighter(&world, "Outside", 2, 2, 10, GmLevel::Player).await;

    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (mut a, a_entity, _) = world.join("Killer", killer).await;
    let (mut b, b_entity, _) = world.join("Victim", victim).await;
    let (mut member, _, _) = world.join("Peer", peer).await;
    a.party_invite(p::PartyInvite { name: "Peer".into() }).unwrap();
    next(&mut member, |m| matches!(m, S::PartyInvited(_))).await;
    member
        .party_answer(p::PartyAnswer {
            from: killer.0,
            accept: true,
            blocked: false,
        })
        .unwrap();
    next(&mut a, |m| matches!(m, S::PartyInfo(_))).await;

    a.attack_start(b_entity).unwrap();
    let mut seen = tick_until(
        &world,
        &mut a,
        a_entity,
        |m| matches!(m, S::Death(death) if death.id == b_entity),
    )
    .await;
    world.war_tick().await.unwrap();
    seen.extend(zone_barrier(&mut a, a_entity).await);
    // 4 + 15 clamped to 12, 1 + 15 likewise; 95 + 20 cut at 100. 3 − 8 and 10 − 50 stop at 0.
    assert!(kill_updates(&seen, 12, 100), "{seen:?}");
    // The dead victim gets no `TargetHp` reply: read until both updates have come.
    let mut seen = Vec::new();
    message(&mut b, |m| {
        seen.push(m);
        kill_updates(&seen, 0, 0).then_some(())
    })
    .await;

    // Outside the war's zones the rules still apply; nothing is counted.
    let (mut c, c_entity, _) = world.join("Exterior", exterior).await;
    let (_outside_bot, outside_entity, _) = world.join("Outside", outside).await;
    c.attack_start(outside_entity).unwrap();
    tick_until(
        &world,
        &mut c,
        c_entity,
        |m| matches!(m, S::InventoryUpdate(update) if update.reason == p::InventoryReason::War),
    )
    .await;

    let row = stored(&world, 7).await;
    assert_eq!((row.counts[&1].kills, row.counts[&2].dead), (1, 1));
    assert_eq!(row.counts.get(&1).map_or(0, |count| count.dead), 0);
    assert_eq!(
        (
            row.tallies[&killer].kills,
            row.tallies[&victim].deaths,
            row.tallies[&killer].points
        ),
        (1, 1, 15)
    );
    assert_eq!(row.tallies.get(&peer).map_or(0, |tally| tally.kills), 0);
    assert!(!row.tallies.contains_key(&exterior));
    let saved = world.saved(killer).await;
    assert_eq!(
        (saved.standing.points, saved.standing.points_month, saved.money),
        (12, 12, 100)
    );
    let saved = world.saved(victim).await;
    assert_eq!(
        (saved.standing.points, saved.standing.points_month, saved.money),
        (0, 0, 0)
    );
    let saved = world.saved(exterior).await;
    assert_eq!((saved.standing.points, saved.money), (12, 100));
    let saved = world.saved(outside).await;
    assert_eq!((saved.standing.points, saved.money), (0, 0));

    // The deaths decide the war at `decide`: nation 1 lost no one.
    let (closed, _) = gm_seen(&mut gm, gm_entity, "war close 7").await;
    assert!(closed.ok);
    world.war_tick().await.unwrap();
    next(&mut a, |m| is_notice(m, "war.test.won")).await;
    next(&mut b, |m| is_notice(m, "war.test.lost")).await;
    drop((gm, a, b, member, c));
    world.end().await;
}

/// WAR-045: a profile limits the skills allowed and waives the death penalty inside an open war
/// through the `war` field of the `skill_check` caster and the `death_penalty` victim views.
#[tokio::test]
async fn war_045_rules_see_the_war_in_skill_checks_and_death_penalties() {
    let _timed = Timed::start("war_045");
    let wars = "[[war]]\nid = 7\nname = \"war.example\"\nzones = [2]\nnations = [1]\n";
    let rules = r#"
return {
    skill_check = function(caster, skill)
        if caster.war and caster.war.id == 7 and caster.war.state == "open" and skill.id ~= 2 then
            return {kind = "not_allowed"}
        end
        return {kind = "ok"}
    end,
    death_penalty = function(victim, killer, cause)
        if victim.war and victim.war.id == 7 then return 0 end
        return 5
    end,
}
"#;
    let content = Content::new()
        .part("war", wars)
        .rules(rules)
        .file(
            "tables/skills.toml",
            "[[row]]\nid = 1\nname = 'skill.first'\naim = 'self'\naffects = 'self'\ncast_time = 2\n\
             [[row]]\nid = 2\nname = 'skill.second'\naim = 'self'\naffects = 'self'\ncast_time = 2\n",
        )
        .file(
            "tables/levels.toml",
            "[[row]]\nlevel = 1\nexperience = 100\n[[row]]\nlevel = 2\nexperience = 200\n",
        );
    let world = World::start_restartable(content, |_| ()).await;
    let home_gm = fighter(&world, "HomeGm", 1, 1, 0, GmLevel::Administrator).await;
    let field_gm = fighter(&world, "FieldGm", 1, 2, 0, GmLevel::Administrator).await;
    let mut ids = Vec::new();
    for (name, zone) in [("Outsider", 1), ("Soldier", 2)] {
        let id = fighter(&world, name, 1, zone, 0, GmLevel::Player).await;
        let mut state = world.saved(id).await;
        state.experience = 50;
        world
            .storage()
            .save_character_state(id, state)
            .unwrap()
            .await
            .unwrap();
        ids.push(id);
    }
    let (mut home, home_entity, _) = world.join("HomeGm", home_gm).await;
    let (opened, _) = gm_seen(&mut home, home_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (mut field, _, _) = world.join("FieldGm", field_gm).await;
    let (mut outsider, outsider_entity, _) = world.join("Outsider", ids[0]).await;
    let (mut soldier, soldier_entity, entry) = world.join("Soldier", ids[1]).await;
    assert_eq!(entry.entered.zone, 2);

    let cast = |bot: &Bot, seq: u16, skill: u32| {
        bot.skill_cast(p::SkillCast {
            seq,
            skill,
            target: None,
            point: None,
            power: None,
            status: None,
            familiar: None,
        })
        .unwrap();
    };
    let started_or_failed = |seq: u16| {
        move |message: &S| match message {
            S::SkillCastStart(start) => start.seq == Some(seq),
            S::SkillFailed(failure) => failure.seq == Some(seq),
            _ => false,
        }
    };
    // Outside the war every skill passes the check; inside it only skill 2.
    cast(&outsider, 1, 1);
    let outside_cast = next(&mut outsider, started_or_failed(1)).await;
    assert!(
        matches!(&outside_cast, S::SkillCastStart(start) if start.skill == 1),
        "{outside_cast:?}"
    );
    cast(&soldier, 1, 1);
    let refused = next(&mut soldier, started_or_failed(1)).await;
    assert!(
        matches!(&refused, S::SkillFailed(failure) if (failure.skill, failure.code) == (1, p::SkillCode::NotAllowed)),
        "{refused:?}"
    );
    cast(&soldier, 2, 2);
    let allowed = next(&mut soldier, started_or_failed(2)).await;
    assert!(
        matches!(&allowed, S::SkillCastStart(start) if start.skill == 2),
        "{allowed:?}"
    );

    // A death inside the war costs no experience; outside it costs 5.
    assert!(gm_reply(&mut field, "kill Soldier").await.ok);
    next(
        &mut soldier,
        |m| matches!(m, S::Death(death) if death.id == soldier_entity),
    )
    .await;
    assert!(gm_reply(&mut home, "kill Outsider").await.ok);
    next(
        &mut outsider,
        |m| matches!(m, S::Death(death) if death.id == outsider_entity),
    )
    .await;
    drop((home, field, outsider, soldier));
    // A restart saves every session: the experience each death took.
    let world = world.restart().await;
    let lost: Vec<_> = {
        let mut lost = Vec::new();
        for id in &ids {
            let state = world.saved(*id).await;
            lost.push((state.experience, state.last_death_loss));
        }
        lost
    };
    assert_eq!(lost, [(45, 5), (50, 0)]);
    world.end().await;
}

const OBJECTIVE_WAR: &str = r#"
[[war]]
id = 7
name = "war.example"
zones = [1]
nations = [1, 2]
captures_needed = 1
victory = ["keepers", "captures"]
notices = { victory = "war.test.victory", capture = "war.test.capture" }
closing = [{ at = 10, action = "end" }]
"#;

const OBJECTIVE_ZONE: &str = r#"
[[spawn]]
template = 1
position = [5.0, 0.0, 4.0]
objective = 100
war = 7
respawn_mode = "never"
[[spawn]]
template = 2
position = [5.0, 0.0, 4.0]
objective = 200
war = 7
respawn = 0.5
[[spawn]]
template = 3
position = [4.0, 0.0, 4.0]
zone_object = 300
[[spawn]]
template = 4
position = [4.0, 0.0, 4.0]
zone_object = 400
[[spawn]]
template = 5
position = [4.0, 0.0, 4.0]
zone_object = 500
[[spawn]]
template = 6
position = [4.0, 0.0, 4.0]
zone_object = 600
[[switch]]
object = 300
gate = 400
kind = "lever"
nation = 1
block = [4.25, 3.0, 5.0, 5.0]
[[switch]]
object = 500
gate = 600
kind = "flag"
nation = 0
"#;

const OBJECTIVE_RULES: &str = r#"
return {
    regen = function() return { hp = 0, mp = 0 } end,
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 100, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    war_score = function(war, nation) return if war.id == 7 and nation == 1 then 12 else 0 end,
    npc_points = function(victim, total, damage, parties)
        assert(victim.war.id == 7 and total == 100 and #parties == 0)
        return {{player = damage[1].id, amount = 2}}
    end,
    keeper_reward = function(war, objective, player, party)
        assert(war.id == 7 and objective.id == 1 and objective.link == 100 and party == nil)
        return {{player = player.character_id, coins = 25, points = 3}}
    end,
}
"#;

fn objective_content() -> Content {
    let templates = "[[row]]\nid = 1\nnation = 2\n[[row]]\nid = 2\nnation = 2\n\
                     [[row]]\nid = 3\nattackable = false\n[[row]]\nid = 4\nattackable = false\n\
                     [[row]]\nid = 5\nattackable = false\n[[row]]\nid = 6\nattackable = false\n";
    let combat = "[[row]]\nid = 1\naggression = 'peaceful'\n[[row]]\nid = 2\naggression = 'peaceful'\n\
                  [[row]]\nid = 3\n[[row]]\nid = 4\n[[row]]\nid = 5\n[[row]]\nid = 6\n";
    Content::new()
        .part("war", OBJECTIVE_WAR)
        .part("npc", "corpse_time = 0.0\n")
        .rules(OBJECTIVE_RULES)
        .templates(templates)
        .combat(combat)
        .zone(OBJECTIVE_ZONE)
        .file("tables/stats.toml", STANDING_STATS)
        .file(
            "tables/war_objectives.csv",
            "id,war,index,kind,zone,link,nation,points,name,on_destroy,notice\n\
             1,7,1,keeper,1,100,2,0,war.keeper,count,war.test.keeper\n\
             2,7,2,monument,1,200,2,4,war.monument,none,war.test.monument\n\
             3,7,3,flag,1,500,2,2,war.flag,none,\n\
             4,7,4,keeper,1,999,2,0,war.reserve,count,\n",
        )
}

fn switch_refused(event_id: u32) -> impl Fn(&S) -> bool {
    move |m| {
        matches!(m, S::ObjectResult(result) if *result == p::ObjectResult {
            event_id,
            service: p::ObjectService::Switch,
            code: p::ObjectCode::NotAllowed,
        })
    }
}

/// WAR-044, WAR-050 to WAR-052, WAR-054, WAR-055: a closed gate's `block` corrects a move across
/// it; an enemy lever answers `ObjectResult { switch, not_allowed }` and changes nothing until it is
/// open, the own nation's lever opens the gate (`EntityState` with the open bit) and then anyone
/// may close it; a keeper killed in the open war is destroyed (owner 0, its notice with the top
/// damager, the keeper count and the loss) and pays `keeper_reward`; every NPC kill pays
/// `npc_points`; a monument is captured by the killer's nation (`WarObjectiveChange`, a respawn
/// with that nation, its notice and the score including `war_score`); a flag switch captures its
/// objective once, counts the capture and decides `captures`, and a second use is refused.
#[tokio::test]
async fn war_044_050_to_055_keepers_monuments_switches_gates_and_score() {
    let _timed = Timed::start("war_044_050_to_055");
    let world = World::start(objective_content()).await;
    let admin = fighter(&world, "Admin", 1, 2, 0, GmLevel::Administrator).await;
    let hunter = fighter(&world, "Hunter", 1, 1, 0, GmLevel::Player).await;
    let enemy = fighter(&world, "Enemy", 2, 1, 0, GmLevel::Player).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (mut player, player_entity, entry) = world.join("Hunter", hunter).await;
    let npcs: BTreeMap<u32, EntityId> = entry
        .entities
        .iter()
        .filter(|spawn| spawn.kind != p::EntityKind::Player)
        .map(|spawn| (spawn.template, spawn.id))
        .collect();
    assert_eq!(npcs.len(), 6, "{npcs:?}");
    let (mut foe, foe_entity, _) = world.join("Enemy", enemy).await;

    // WAR-054: the closed gate's rectangle refuses a move across its boundary.
    player
        .move_input(p::MoveInput {
            seq: 1,
            tick: u32::MAX,
            position: [4.5, 0.0, 4.0],
            heading: 0.0,
            mode: p::MoveMode::Walk,
            speed: None,
        })
        .unwrap();
    tick_until(
        &world,
        &mut player,
        player_entity,
        |m| matches!(m, S::MoveCorrection(correction) if correction.seq == 1),
    )
    .await;

    // WAR-052: levers and their gate.
    let open_gate = |open: bool| {
        let gate = npcs[&4];
        move |m: &S| {
            matches!(m, S::EntityState(state) if state.id == gate
                && (state.state & p::entity_state_bits::OPEN != 0) == open)
        }
    };
    foe.interact(npcs[&3]).unwrap();
    next(&mut foe, switch_refused(300)).await;
    foe.object_use(p::ObjectUse { event_id: 300 }).unwrap();
    next(&mut foe, switch_refused(300)).await;
    player.interact(npcs[&4]).unwrap();
    next(&mut player, switch_refused(300)).await;
    player.interact(npcs[&3]).unwrap();
    next(&mut player, open_gate(true)).await;
    foe.interact(npcs[&3]).unwrap();
    next(&mut player, open_gate(false)).await;

    // WAR-050, WAR-044: the keeper.
    player.attack_start(npcs[&1]).unwrap();
    let keeper = npcs[&1];
    tick_until(
        &world,
        &mut player,
        player_entity,
        |m| matches!(m, S::Death(death) if death.id == keeper),
    )
    .await;
    world.war_tick().await.unwrap();
    let notice = next(&mut gm, |m| is_notice(m, "war.test.keeper")).await;
    let S::Notice(notice) = notice else { unreachable!() };
    assert_eq!(notice.args, ["@war.example", "", "Hunter", "1", "@war.keeper"]);
    let row = stored(&world, 7).await;
    assert_eq!(row.owners.get(&1), Some(&0));
    assert_eq!((row.progress.keepers[&1], row.progress.losses[&2]), (1, 1));
    assert_eq!(row.winner, None, "the reserve keeper still stands");

    // WAR-051, WAR-055: the monument.
    let monument = npcs[&2];
    player.attack_start(monument).unwrap();
    stepped(
        async || {
            world.tick(1).await.unwrap();
            world.war_tick().await.unwrap();
            zone_barrier(&mut player, player_entity).await
        },
        |seen| {
            seen.iter()
                .any(|m| matches!(m, S::WarObjectiveChange(change) if change.index == 2 && change.owner == 1))
                && seen
                    .iter()
                    .any(|m| matches!(m, S::EntitySpawn(npc) if npc.id == monument && npc.nation == 1))
        },
    )
    .await;
    let notice = next(&mut gm, |m| is_notice(m, "war.test.monument")).await;
    let S::Notice(notice) = notice else { unreachable!() };
    assert_eq!(notice.args, ["@war.example", "", "Hunter", "1", "@war.monument"]);
    // 4 for the monument and 12 from `war_score`; the flag still counts for nation 2.
    let seen = zone_barrier(&mut foe, foe_entity).await;
    assert!(
        seen.iter().any(|m| matches!(m, S::WarScore(score)
            if score.scores.iter().any(|entry| entry.nation == 1 && entry.score == 16))),
        "{seen:?}"
    );

    // WAR-052: the flag.
    player.interact(npcs[&5]).unwrap();
    zone_barrier(&mut foe, foe_entity).await;
    world.war_tick().await.unwrap();
    next(
        &mut player,
        |m| matches!(m, S::WarObjectiveChange(change) if change.index == 3 && change.owner == 1),
    )
    .await;
    player.interact(npcs[&5]).unwrap();
    next(&mut player, switch_refused(500)).await;
    let row = stored(&world, 7).await;
    assert_eq!(
        (
            row.state,
            row.captures[&1],
            row.winner,
            row.progress.decided_by.as_deref()
        ),
        (WarPhase::Closing, 1, Some(1), Some("captures"))
    );
    // 4 + 3 (keeper reward) + 2 + 2 (two NPC kills); monthly 7 (the seeded point belongs to no
    // month, so entry starts the month from 0); the reward's coins.
    let saved = world.saved(hunter).await;
    assert_eq!(
        (saved.standing.points, saved.standing.points_month, saved.money),
        (11, 7, 25)
    );
    drop((gm, player, foe));
    world.end().await;
}

fn tallied(state: WarPhase, opened: i64, tallies: &[(CharId, u32, u32, u32)]) -> WarInstance {
    WarInstance {
        war: 7,
        state,
        opened,
        scheduled_end: None,
        closing_started: (state == WarPhase::Closing).then_some(opened),
        next_step: 0,
        winner: None,
        counts: BTreeMap::new(),
        owners: BTreeMap::new(),
        captures: BTreeMap::new(),
        tallies: tallies
            .iter()
            .map(|&(id, seconds, kills, points)| {
                (
                    id,
                    WarTally {
                        nation: 1,
                        seconds,
                        kills,
                        points: points.into(),
                        ..WarTally::default()
                    },
                )
            })
            .collect(),
        progress: Default::default(),
    }
}

async fn commit(world: &World, commit: WarCommit) {
    world.storage().commit_war(commit).unwrap().await.unwrap();
}

fn commit_of(instance: WarInstance) -> WarCommit {
    WarCommit {
        world: WORLD,
        instance,
        result: None,
        results_kept: 100,
        payout: None,
    }
}

/// WAR-062: at the `rewards` step each character with a tally of at least `reward_min_seconds`
/// (the exact minimum included, online or not) gets what `war_reward` returns for its outcome,
/// how the war was decided and its tally: the points through WAR-042 and the money through
/// WAR-043, an offline character's through storage; a tally under the minimum gets nothing.
#[tokio::test]
async fn war_062_rewards_reach_tallies_at_the_minimum_online_and_offline() {
    let _timed = Timed::start("war_062");
    let wars = r#"
[[war]]
id = 7
name = "war.example"
zones = [1]
nations = [1, 2]
reward_min_seconds = 3
closing = [{ at = 0, action = "rewards" }, { at = 0, action = "end" }]
"#;
    let rules = r#"
return {
    war_reward = function(war, character, outcome, decided_by, tally)
        assert(war.id == 7 and war.state == "closing" and outcome == "won" and decided_by == "gm")
        assert(tally.seconds >= 3)
        return {points = 6, money = if character.online then 1000 else 500, items = {}}
    end,
}
"#;
    let content = Content::new()
        .part("war", wars)
        .rules(rules)
        .file("tables/stats.toml", STANDING_STATS);
    let world = World::start_restartable(content, |_| ()).await;
    let admin = fighter(&world, "Admin", 1, 2, 0, GmLevel::Administrator).await;
    let present = fighter(&world, "Present", 1, 1, 0, GmLevel::Player).await;
    let absent = fighter(&world, "Absent", 1, 1, 0, GmLevel::Player).await;
    let short = fighter(&world, "Short", 1, 1, 0, GmLevel::Player).await;
    let instance = tallied(
        WarPhase::Open,
        world.storage_now() - 10,
        &[(present, 3, 0, 0), (absent, 3, 0, 0), (short, 2, 0, 0)],
    );
    commit(&world, commit_of(instance)).await;
    let world = world.restart().await;

    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (mut bot, _, _) = world.join("Present", present).await;
    let (won, _) = gm_seen(&mut gm, gm_entity, "war winner 7 1").await;
    assert!(won.ok, "{won:?}");
    world.war_tick().await.unwrap();
    next(&mut bot, |m| {
        matches!(m, S::InventoryUpdate(update) if update.reason == p::InventoryReason::War && update.money == Some(1000))
    })
    .await;
    let closed = stored(&world, 7).await;
    assert_eq!(
        (closed.state, closed.progress.reward_cursor),
        (WarPhase::Closed, 2)
    );
    for (id, points, money) in [(present, 10, 1000), (absent, 10, 500), (short, 4, 0)] {
        let saved = world.saved(id).await;
        assert_eq!((saved.standing.points, saved.money), (points, money));
    }
    drop((gm, bot));
    world.end().await;
}

/// WAR-070, WAR-071, WAR-073: national and monthly points reach the owner as stats in `CharState`
/// and `SelfStats`; the title and flags reach the owner as `EntityStanding` for its own entity
/// before `ZoneEntered` and observers in `EntitySpawn`; the GM `title` command changes the title,
/// stores it and sends `EntityStanding` to the owner and its observers; the start of a realm month
/// zeroes every monthly point, online characters get `SelfStats`, and the lasting points stay.
#[tokio::test]
async fn war_070_071_073_points_standing_titles_and_the_month_reset() {
    let _timed = Timed::start("war_070_071_073");
    // 2027-01-01 00:00:00 UTC, the start of a realm month at offset 0.
    const MONTH: i64 = 1_798_761_600;
    let content = Content::new()
        .part("war", "[[war]]\nid = 7\nname = \"war.example\"\nzones = [2]\n")
        .file("tables/stats.toml", STANDING_STATS);
    let mut war_clock = None;
    let world = World::start_restartable(content, |config| {
        war_clock = Some(config.war.set_clock_for_test(MONTH - 3_600));
    })
    .await;
    let war_clock = war_clock.unwrap();
    let admin = fighter(&world, "Admin", 1, 1, 0, GmLevel::Administrator).await;
    let citizen = fighter(&world, "Citizen", 1, 1, 0, GmLevel::Player).await;
    let mut state = world.saved(citizen).await;
    state.standing.title = 2;
    state.standing.standing_flags = 1;
    world
        .storage()
        .save_character_state(citizen, state)
        .unwrap()
        .await
        .unwrap();
    let world = world.restart().await;

    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (mut bot, _) = world.world_session("Citizen").await;
    let entered = bot.select_character(citizen.0).await.unwrap();
    let stat = |id| {
        entered
            .self_state
            .stats
            .iter()
            .find(|stat| stat.id == id)
            .map(|stat| stat.value)
    };
    // The start-up's month check already zeroed the monthly point of a month before.
    assert_eq!((stat(80), stat(81)), (Some(4), Some(0)));
    let entry = bot.zone_ready(entered.zone).await.unwrap();
    assert!(
        entry
            .war_events
            .iter()
            .any(|m| matches!(m, S::EntityStanding(view)
            if view.id == entered.entity && view.standing == p::Standing { title: 2, flags: 1 })),
        "{:?}",
        entry.war_events
    );
    let seen = zone_barrier(&mut gm, gm_entity).await;
    assert!(
        seen.iter().any(|m| matches!(m, S::EntitySpawn(spawn)
            if spawn.id == entered.entity && spawn.standing == Some(p::Standing { title: 2, flags: 1 }))),
        "{seen:?}"
    );

    // WAR-073: a GM title.
    let (titled, gm_saw) = gm_seen(&mut gm, gm_entity, "title Citizen 5").await;
    assert!(titled.ok, "{titled:?}");
    assert!(
        gm_saw.iter().any(|m| matches!(m, S::EntityStanding(view)
            if view.id == entered.entity && view.standing == p::Standing { title: 5, flags: 1 })),
        "{gm_saw:?}"
    );
    next(
        &mut bot,
        |m| matches!(m, S::EntityStanding(view) if view.id == entered.entity && view.standing.title == 5),
    )
    .await;
    assert_eq!(world.saved(citizen).await.standing.title, 5);

    // WAR-042 through the GM: both point stats move, and `SelfStats` follows.
    assert!(gm_reply(&mut gm, "points Citizen 6").await.ok);
    let raised = next(
        &mut bot,
        |m| matches!(m, S::SelfStats(view) if points(view).0 == Some(10)),
    )
    .await;
    let S::SelfStats(raised) = raised else {
        unreachable!()
    };
    assert_eq!(points(&raised), (Some(10), Some(6)));

    // WAR-071: one second before the month nothing changes; at its start the monthly points go.
    war_clock.set(MONTH - 1);
    world.war_tick().await.unwrap();
    assert_eq!(world.saved(citizen).await.standing.points_month, 6);
    war_clock.set(MONTH);
    world.war_tick().await.unwrap();
    let reset = next(
        &mut bot,
        |m| matches!(m, S::SelfStats(view) if points(view).1 == Some(0)),
    )
    .await;
    let S::SelfStats(reset) = reset else {
        unreachable!()
    };
    assert_eq!(points(&reset), (Some(10), Some(0)));
    let saved = world.saved(citizen).await;
    assert_eq!((saved.standing.points, saved.standing.points_month), (10, 0));
    let saved = world.saved(admin).await;
    assert_eq!((saved.standing.points, saved.standing.points_month), (4, 0));
    drop((gm, bot));
    world.end().await;
}

const RANKINGS: &str = r#"
[[row]]
id = 1
subject = "character"
score = "war.7.kills"
partition = "nation"
every = 0
[[row]]
id = 2
subject = "character"
score = "stat.national_points_month"
partition = "nation"
every = 0
"#;

/// WAR-072, WAR-075: the score keys `war.<war>.kills` and `stat.<points.month_stat>` rank
/// characters by the last finished instance's tallies and the monthly points; the NPC action
/// `board` (by a template's `feature` or a menu) sends `Board` with sections from a ranking and
/// from the last finished instances (`war_heroes` by points gained, `war_kills` by kills), and
/// a war's end refreshes it.
#[tokio::test]
async fn war_072_075_war_scores_rank_and_the_board_fills_and_refreshes() {
    let _timed = Timed::start("war_072_075");
    let wars = r#"
[board]
sections = [
    {section = 1, source = "ranking:1", rows = 2},
    {section = 2, source = "war_heroes:7", rows = 9},
    {section = 3, source = "war_kills:7", rows = 9},
]
[[war]]
id = 7
name = "war.example"
zones = [2]
nations = [1]
closing = [{at = 0, action = "end"}]
"#;
    let content = Content::new()
        .part("war", wars)
        .part("social", "[rankings]\nrequest_interval = 0\n")
        .file("tables/stats.toml", STANDING_STATS)
        .file("tables/rankings.toml", RANKINGS)
        .templates("[[row]]\nid = 7\nkind = 'npc'\n[[row]]\nid = 8\nkind = 'npc'\n")
        .file(
            "tables/npc_combat.csv",
            "id,hp_max,feature,menu\n7,20,board,\n8,20,,1\n",
        )
        .file(
            "tables/npc_menus.toml",
            "[[row]]\nid = 1\nchoices = [{control = 'board', action = 'board'}]\n",
        )
        .zone(
            "[[spawn]]\ntemplate = 7\nposition = [4.0, 0.0, 5.0]\n\
             [[spawn]]\ntemplate = 8\nposition = [4.0, 0.0, 6.0]\n",
        );
    let world = World::start_restartable(content, |_| ()).await;
    let admin = fighter(&world, "Admin", 1, 1, 0, GmLevel::Administrator).await;
    let alice = fighter(&world, "Alice", 1, 1, 0, GmLevel::Player).await;
    let bobby = fighter(&world, "Bobby", 1, 1, 0, GmLevel::Player).await;
    let now = world.storage_now();
    for opened in [now - 400, now - 200] {
        let mut finished = commit_of(tallied(
            WarPhase::Open,
            opened,
            &[(alice, 0, 4, 1), (bobby, 0, 1, 10)],
        ));
        commit(&world, finished.clone()).await;
        finished.instance.state = WarPhase::Closed;
        finished.result = Some(cs_storage::WarResult {
            closed: opened + 1,
            cleared: false,
            scores: Default::default(),
            top_three: Default::default(),
        });
        commit(&world, finished).await;
    }
    let world = world.restart().await;

    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (mut player, _, entry) = world.join("Alice", alice).await;
    let npc = |template| {
        entry
            .entities
            .iter()
            .find(|spawn| spawn.template == template)
            .unwrap()
            .id
    };
    let (feature, menu) = (npc(7), npc(8));
    player.interact(feature).unwrap();
    let S::Board(initial) = next(
        &mut player,
        |m| matches!(m, S::Board(board) if board.npc == feature),
    )
    .await
    else {
        unreachable!()
    };
    player.interact(menu).unwrap();
    next(&mut player, |m| matches!(m, S::NpcMenu(open) if open.npc == menu)).await;
    player.npc_menu_choice(menu, 1, 0).unwrap();
    let S::Board(from_menu) = next(&mut player, |m| matches!(m, S::Board(board) if board.npc == menu)).await
    else {
        unreachable!()
    };
    assert_eq!(from_menu.sections, initial.sections);
    assert_eq!(initial.sections.len(), 3);
    assert!(initial.sections[0].rows.is_empty(), "no ranking computed yet");
    // The newest instance first: its heroes by points (Bobby 10), its fighters by kills (Alice 4).
    let first = |section: usize| {
        let row = &initial.sections[section].rows[0];
        (row.name.clone(), row.value)
    };
    assert_eq!(first(1), ("Bobby".to_owned(), Some(10)));
    assert_eq!(first(2), ("Alice".to_owned(), Some(4)));
    assert_eq!(
        initial.sections[1].rows.len(),
        4,
        "two instances of two heroes each"
    );

    // WAR-072: the ranking by the last instance's kills.
    let (computed, _) = gm_seen(&mut gm, gm_entity, "ranking compute 1").await;
    assert!(computed.ok, "{computed:?}");
    player
        .ranking_request(p::RankingRequest {
            ranking: 1,
            nation: 1,
            page: 0,
        })
        .unwrap();
    let S::RankingPage(page) = next(
        &mut player,
        |m| matches!(m, S::RankingPage(page) if page.ranking == 1),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(page.entries[0].name, "Alice");
    // The monthly points: Bobby after a GM grant.
    assert!(gm_reply(&mut gm, "points Bobby 20").await.ok);
    let (computed, _) = gm_seen(&mut gm, gm_entity, "ranking compute 2").await;
    assert!(computed.ok, "{computed:?}");
    player
        .ranking_request(p::RankingRequest {
            ranking: 2,
            nation: 1,
            page: 0,
        })
        .unwrap();
    let S::RankingPage(page) = next(
        &mut player,
        |m| matches!(m, S::RankingPage(page) if page.ranking == 2),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(page.entries[0].name, "Bobby");

    // A war's end rebuilds the board: the new instance (no tallies) leads the history.
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (ended, _) = gm_seen(&mut gm, gm_entity, "war close 7").await;
    assert!(ended.ok, "{ended:?}");
    world.war_tick().await.unwrap();
    assert_eq!(stored(&world, 7).await.state, WarPhase::Closed);
    world.advance(Duration::from_secs(2)).await.unwrap();
    world.tick(40).await.unwrap();
    player.interact(feature).unwrap();
    let S::Board(refreshed) = next(
        &mut player,
        |m| matches!(m, S::Board(board) if board.npc == feature),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        refreshed.sections[0].rows[0].name, "Alice",
        "the computed ranking"
    );
    assert_eq!(
        refreshed.sections[1].rows.len(),
        4,
        "the empty newest instance adds no heroes"
    );
    drop((gm, player));
    world.end().await;
}
