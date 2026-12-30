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
        world,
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
    // WAR-110, Q-1721: each nation's own view, in `won` and `lost`'s declared order.
    let S::Notice(won) = next(&mut a, |m| is_notice(m, "war.test.won")).await else {
        unreachable!()
    };
    assert_eq!(
        won.args,
        declared_args::args(
            declared_args::war("won"),
            &[
                ("lost", "0"),
                ("killed", "1"),
                ("other", "2"),
                ("nation", "1"),
                ("war", "@war.example")
            ]
        )
    );
    let S::Notice(lost) = next(&mut b, |m| is_notice(m, "war.test.lost")).await else {
        unreachable!()
    };
    assert_eq!(
        lost.args,
        declared_args::args(
            declared_args::war("lost"),
            &[
                ("lost", "1"),
                ("killed", "0"),
                ("other", "1"),
                ("nation", "2"),
                ("war", "@war.example")
            ]
        )
    );
    drop((gm, a, b, member, c));
    world.end().await;
}

const PARTY_AWARD_RULES: &str = r#"
return {
    regen = function() return { hp = 0, mp = 0 } end,
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 100, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    kill_points = function(context)
        local awards = {}
        for _, member in ipairs(context.party.members) do
            if not member.same_zone then
                table.insert(awards, {player = member.id, amount = 3})
            end
        end
        return awards
    end,
}
"#;

/// WAR-042: a kill award for a character that is changing zone (here the killer's party member,
/// out of the killer's zone) is held with its session and applied once when it arrives on its new
/// zone: national points raised, `SelfStats` after `ZoneEntered`, and stored.
#[tokio::test]
async fn war_042_kill_award_for_a_character_changing_zone_applies_on_arrival_once() {
    let _timed = Timed::start("war_042_arrival");
    let content = Content::new()
        .part("war", KILL_WAR)
        .rules(PARTY_AWARD_RULES)
        .file("tables/zones.toml", &zone_rows("hostility = 2\n"))
        .file(
            "tables/hostility.toml",
            "[[row]]\nid = 2\nplayers = 'other_nation'\n",
        )
        .file("tables/stats.toml", STANDING_STATS);
    let world = World::start(content).await;
    let killer = fighter(&world, "Killer", 1, 1, 0, GmLevel::Player).await;
    let victim = fighter(&world, "Victim", 2, 1, 0, GmLevel::Player).await;
    let mover = fighter(&world, "Mover", 1, 1, 0, GmLevel::GameMaster).await;
    let (mut a, a_entity, _) = world.join("Killer", killer).await;
    let (_b, b_entity, _) = world.join("Victim", victim).await;
    let (mut m, _, _) = world.join("Mover", mover).await;
    a.party_invite(p::PartyInvite { name: "Mover".into() }).unwrap();
    next(&mut m, |message| matches!(message, S::PartyInvited(_))).await;
    m.party_answer(p::PartyAnswer {
        from: killer.0,
        accept: true,
        blocked: false,
    })
    .unwrap();
    next(&mut a, |message| matches!(message, S::PartyInfo(_))).await;

    // Mover leaves zone 1 and does not load zone 2 yet.
    m.gm_command("zone 2").unwrap();
    next(
        &mut m,
        |message| matches!(message, S::ZoneChange(change) if change.zone == 2),
    )
    .await;
    a.attack_start(b_entity).unwrap();
    tick_until(
        &world,
        &mut a,
        a_entity,
        |message| matches!(message, S::Death(death) if death.id == b_entity),
    )
    .await;
    zone_barrier(&mut a, a_entity).await;

    m.send(p::ClientMessage::ZoneReady(p::ZoneReady { zone: 2 }))
        .unwrap();
    let seen = until(
        &mut m,
        |message| matches!(message, S::SelfStats(stats) if points(stats).0 == Some(7)),
    )
    .await;
    let entered = seen
        .iter()
        .position(|message| matches!(message, S::ZoneEntered(entered) if entered.zone == 2))
        .unwrap_or_else(|| panic!("no ZoneEntered before the award: {seen:?}"));
    // On arrival 4 national points, then 4 + 3.
    let arrival = seen[..entered].iter().rev().find_map(|message| match message {
        S::SelfStats(stats) => Some(points(stats)),
        _ => None,
    });
    let month = i64::try_from(arrival.and_then(|(_, month)| month).unwrap_or(0)).unwrap();
    assert_eq!(arrival.map(|(points, _)| points), Some(Some(4)), "{seen:?}");
    let seen = session_barrier(&mut m).await;
    assert!(
        !seen.iter().any(|message| matches!(message, S::SelfStats(_))),
        "{seen:?}"
    );
    assert!(matches!(
        m.logout().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_)
    ));
    let saved = world.saved(mover).await;
    assert_eq!(
        (saved.standing.points, saved.standing.points_month),
        (7, month + 3)
    );
    drop(a);
    world.end().await;
}

const BUSY_AWARD_RULES: &str = r#"
return {
    regen = function() return { hp = 0, mp = 0 } end,
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 100, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    kill_points = function(context)
        return {{player = context.killer.character_id, amount = 3}}
    end,
}
"#;

/// What [`kill_during_pending_write`] leaves running.
struct PendingKill {
    killer: (Bot, EntityId, CharId),
    /// Killer's monthly points on entry.
    month: u64,
    /// The bots of Victim and of the game master whose `event` command waits for the write.
    others: (Bot, Bot),
}

/// Killer (4 national points) and Victim on zone 1, joined, with an event write of Killer's
/// (event 74 gives it 5 money, run by a game master's `event 74 Killer`) held pending by the
/// zone's test hook; then Killer kills Victim and the zone has answered since.
async fn kill_during_pending_write(world: &World) -> PendingKill {
    let admin = fighter(world, "Admin", 1, 1, 0, GmLevel::Administrator).await;
    let killer = fighter(world, "Killer", 1, 1, 0, GmLevel::Player).await;
    let victim = fighter(world, "Victim", 2, 1, 0, GmLevel::Player).await;
    let (gm, _, _) = world.join("Admin", admin).await;
    let (mut a, a_entity, entry) = world.join("Killer", killer).await;
    let (b, b_entity, _) = world.join("Victim", victim).await;
    let (points_on_entry, month) = points(entry.stats.as_ref().expect("SelfStats on entry"));
    assert_eq!(points_on_entry, Some(4));

    world.zone(CombatTestCommand::HoldEventWrites(true)).await;
    gm.gm_command("event 74 Killer").unwrap();
    let server = world.server();
    timeout(WATCHDOG, async {
        while server.test_item_transfers(WORLD, 1, killer, None).await != Some((true, false)) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the event write did not become pending");

    a.attack_start(b_entity).unwrap();
    let mut seen = tick_until(
        world,
        &mut a,
        a_entity,
        |message| matches!(message, S::Death(death) if death.id == b_entity),
    )
    .await;
    world.tick(1).await.unwrap();
    seen.extend(zone_barrier(&mut a, a_entity).await);
    // The award waits for the write: nothing of it is applied or stored yet.
    assert!(
        !seen.iter().any(|message| matches!(message, S::SelfStats(_))),
        "{seen:?}"
    );
    assert_eq!(
        server.test_item_transfers(WORLD, 1, killer, None).await,
        Some((true, false))
    );
    assert_eq!(world.saved(killer).await.standing.points, 4);
    PendingKill {
        killer: (a, a_entity, killer),
        month: month.unwrap_or(0),
        others: (b, gm),
    }
}

/// The game master's `event` command answers once the event's write has finished.
async fn event_answered(gm: &mut Bot) {
    message(gm, |message| match message {
        S::GmResult(result) => {
            assert!(result.ok, "{result:?}");
            Some(())
        }
        _ => None,
    })
    .await;
}

fn event_files(content: Content) -> Content {
    content.file(
        "events/global.csevt",
        "format=1\n[[event]]\nid=74\ndo=[{op='give_money',amount=5}]\n",
    )
}

/// WAR-042: a kill award for a character whose event write is pending is not dropped (as
/// `InventoryBusy`) nor applied over the write: it waits with the character's world session and
/// is applied once after the write has finished, with `SelfStats` and stored together with the
/// event's money.
#[tokio::test]
async fn war_042_kill_award_during_a_pending_event_write_applies_once_after_it() {
    let _timed = Timed::start("war_042_pending_write");
    let content = event_files(
        Content::new()
            .part("war", KILL_WAR)
            .rules(BUSY_AWARD_RULES)
            .file("tables/zones.toml", &zone_rows("hostility = 2\n"))
            .file(
                "tables/hostility.toml",
                "[[row]]\nid = 2\nplayers = 'other_nation'\n",
            )
            .file("tables/stats.toml", STANDING_STATS),
    );
    let world = World::start(content).await;
    let PendingKill {
        killer: (mut a, a_entity, killer),
        month,
        others: (b, mut gm),
    } = kill_during_pending_write(&world).await;

    world.zone(CombatTestCommand::HoldEventWrites(false)).await;
    event_answered(&mut gm).await;
    let mut seen = until(
        &mut a,
        |message| matches!(message, S::SelfStats(stats) if points(stats).0 == Some(7)),
    )
    .await;
    // Applied once: nothing more follows, neither another `SelfStats` nor a second 3 points.
    world.tick(1).await.unwrap();
    seen.extend(zone_barrier(&mut a, a_entity).await);
    seen.extend(session_barrier(&mut a).await);
    let stats: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            S::SelfStats(stats) => Some(points(stats)),
            _ => None,
        })
        .collect();
    assert_eq!(stats, [(Some(7), Some(month + 3))], "{seen:?}");

    assert!(matches!(
        a.logout().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_)
    ));
    let saved = world.saved(killer).await;
    assert_eq!(
        (saved.standing.points, saved.standing.points_month, saved.money),
        (7, i64::try_from(month).unwrap() + 3, 5)
    );
    drop((b, gm));
    world.end().await;
}

/// WAR-042: a character that leaves the world while its kill award waits for its pending event
/// write gets the award through storage: once the write has finished and the character is gone
/// the stored character has the points (once), and they are there when it logs back in.
#[tokio::test]
async fn war_042_kill_award_waiting_on_a_write_reaches_a_character_that_left_through_storage() {
    let _timed = Timed::start("war_042_pending_write_left");
    let content = event_files(
        Content::new()
            .part("war", KILL_WAR)
            .rules(BUSY_AWARD_RULES)
            .file("tables/zones.toml", &zone_rows("hostility = 2\n"))
            .file(
                "tables/hostility.toml",
                "[[row]]\nid = 2\nplayers = 'other_nation'\n",
            )
            .file("tables/stats.toml", STANDING_STATS),
    );
    let world = World::start(content).await;
    let PendingKill {
        killer: (a, _, killer),
        month,
        others: (b, mut gm),
    } = kill_during_pending_write(&world).await;

    // The departure waits for the write; the award stays held through it.
    drop(a);
    let server = world.server();
    timeout(WATCHDOG, async {
        while server.test_item_transfers(WORLD, 1, killer, None).await != Some((true, true)) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the character did not start leaving");
    world.zone(CombatTestCommand::HoldEventWrites(false)).await;
    event_answered(&mut gm).await;
    let saved = timeout(WATCHDOG, async {
        loop {
            let saved = world.saved(killer).await;
            if saved.standing.points != 4 {
                return saved;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the award did not reach the stored character");
    assert_eq!(
        (saved.standing.points, saved.standing.points_month, saved.money),
        (7, i64::try_from(month).unwrap() + 3, 5)
    );

    let (mut a, _, entry) = world.rejoin("Killer", killer).await;
    assert_eq!(
        points(entry.stats.as_ref().expect("SelfStats on entry")),
        (Some(7), Some(month + 3))
    );
    let seen = session_barrier(&mut a).await;
    assert!(
        !seen.iter().any(|message| matches!(message, S::SelfStats(_))),
        "{seen:?}"
    );
    assert!(matches!(
        a.logout().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_)
    ));
    assert_eq!(world.saved(killer).await.standing.points, 7);
    drop((b, gm));
    world.end().await;
}

const OFFLINE_AWARD_RULES: &str = r#"
-- Absent is created right after Killer, so its id is Killer's plus one.
local function absent(context)
    return tostring(tonumber(context.killer.character_id) + 1)
end
return {
    regen = function() return { hp = 0, mp = 0 } end,
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 100, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    kill_points = function(context)
        return {{player = absent(context), amount = 5}, {player = context.killer.character_id, amount = 3}}
    end,
    kill_money = function(context)
        return {{player = absent(context), amount = 7}, {player = context.killer.character_id, amount = 2}}
    end,
}
"#;

/// WAR-042 (Q-1671): a kill award for a character that is offline when the award is made is
/// dropped and logged, its points and its money alike: nothing reaches the stored character, then
/// or at its next login. The other recipients of the same kill are applied.
#[tokio::test]
async fn war_042_kill_award_for_a_character_offline_when_made_is_dropped() {
    let _timed = Timed::start("war_042_offline_when_made");
    let content = Content::new()
        .part("war", KILL_WAR)
        .rules(OFFLINE_AWARD_RULES)
        .file("tables/zones.toml", &zone_rows("hostility = 2\n"))
        .file(
            "tables/hostility.toml",
            "[[row]]\nid = 2\nplayers = 'other_nation'\n",
        )
        .file("tables/stats.toml", STANDING_STATS);
    let world = World::start(content).await;
    let killer = fighter(&world, "Killer", 1, 1, 0, GmLevel::Player).await;
    let absent = fighter(&world, "Absent", 1, 1, 0, GmLevel::Player).await;
    assert_eq!(absent.0, killer.0 + 1, "the rules name Absent by Killer's id");
    let victim = fighter(&world, "Victim", 2, 1, 0, GmLevel::Player).await;
    let absent_before = world.saved(absent).await;
    let (mut a, a_entity, entry) = world.join("Killer", killer).await;
    let month = points(entry.stats.as_ref().expect("SelfStats on entry"))
        .1
        .unwrap_or(0);
    let (b, b_entity, _) = world.join("Victim", victim).await;

    a.attack_start(b_entity).unwrap();
    let mut seen = tick_until(
        &world,
        &mut a,
        a_entity,
        |message| matches!(message, S::SelfStats(stats) if points(stats).0 == Some(7)),
    )
    .await;
    world.tick(1).await.unwrap();
    seen.extend(zone_barrier(&mut a, a_entity).await);
    assert!(
        seen.iter()
            .any(|message| matches!(message, S::Death(death) if death.id == b_entity)),
        "{seen:?}"
    );
    assert!(matches!(
        a.logout().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_)
    ));
    let saved = world.saved(killer).await;
    assert_eq!(
        (saved.standing.points, saved.standing.points_month, saved.money),
        (7, i64::try_from(month).unwrap() + 3, 2)
    );

    let saved = world.saved(absent).await;
    assert_eq!(
        (saved.standing, saved.money),
        (absent_before.standing, absent_before.money)
    );
    let (mut c, _, entry) = world.join("Absent", absent).await;
    assert_eq!(
        points(entry.stats.as_ref().expect("SelfStats on entry")).0,
        Some(4)
    );
    assert!(matches!(
        c.logout().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_)
    ));
    let saved = world.saved(absent).await;
    assert_eq!((saved.standing.points, saved.money), (4, 0));
    drop(b);
    world.end().await;
}

/// Waits until `ready` accepts the race gates' state (offline writes waiting, offline writes
/// finished, selections waiting).
async fn award_race_until(world: &World, ready: impl Fn((usize, usize, usize)) -> bool) {
    let server = world.server();
    timeout(WATCHDOG, async {
        while !ready(server.test_award_race(None, None).expect("a simulation")) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the award race gates did not reach the state");
}

/// [`kill_during_pending_write`] with the offline-write gate closed, then Killer leaves the world
/// with the award held; once the write has finished, the award's offline write waits at the gate
/// and nothing of it is stored. Killer's id, its monthly points on entry, and Victim's and the
/// game master's bots.
async fn award_waiting_offline(world: &World) -> (CharId, u64, (Bot, Bot)) {
    let server = world.server();
    server.test_award_race(Some(true), None).expect("a simulation");
    let PendingKill {
        killer: (a, _, killer),
        month,
        others: (b, mut gm),
    } = kill_during_pending_write(world).await;
    drop(a);
    timeout(WATCHDOG, async {
        while server.test_item_transfers(WORLD, 1, killer, None).await != Some((true, true)) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the character did not start leaving");
    world.zone(CombatTestCommand::HoldEventWrites(false)).await;
    event_answered(&mut gm).await;
    award_race_until(world, |(waiting, _, _)| waiting == 1).await;
    let saved = world.saved(killer).await;
    assert_eq!((saved.standing.points, saved.money), (4, 5));
    (killer, month, (b, gm))
}

/// After a re-login raced a held award's offline write: `bot` gets the award's `SelfStats`
/// (7 national points, monthly points + 3) exactly once, and once it logs out the stored
/// character has the award once, beside the event's 5 money.
async fn award_applied_once(world: &World, killer: CharId, month: u64, (mut a, a_entity): (Bot, EntityId)) {
    let mut seen = until(
        &mut a,
        |message| matches!(message, S::SelfStats(stats) if points(stats).0 == Some(7)),
    )
    .await;
    award_race_until(world, |(_, finished, _)| finished == 1).await;
    world.tick(1).await.unwrap();
    seen.extend(zone_barrier(&mut a, a_entity).await);
    seen.extend(session_barrier(&mut a).await);
    let stats: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            S::SelfStats(stats) => Some(points(stats)),
            _ => None,
        })
        .collect();
    assert_eq!(stats, [(Some(7), Some(month + 3))], "{seen:?}");
    assert!(matches!(
        a.logout().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_)
    ));
    let saved = world.saved(killer).await;
    assert_eq!(
        (saved.standing.points, saved.standing.points_month, saved.money),
        (7, i64::try_from(month).unwrap() + 3, 5)
    );
}

/// WAR-042 (Q-1671): a held kill award whose character left the world, and is back in it before
/// the award's offline write runs, is not dropped as busy: it goes to the new world session, whose
/// zone applies it once, with `SelfStats` and stored.
#[tokio::test]
async fn war_042_held_award_for_a_character_back_in_the_world_applies_once() {
    let _timed = Timed::start("war_042_back_in_world");
    let content = event_files(
        Content::new()
            .part("war", KILL_WAR)
            .rules(BUSY_AWARD_RULES)
            .file("tables/zones.toml", &zone_rows("hostility = 2\n"))
            .file(
                "tables/hostility.toml",
                "[[row]]\nid = 2\nplayers = 'other_nation'\n",
            )
            .file("tables/stats.toml", STANDING_STATS),
    );
    let world = World::start(content).await;
    let (killer, month, others) = award_waiting_offline(&world).await;

    let (a, a_entity, entry) = world.rejoin("Killer", killer).await;
    assert_eq!(
        points(entry.stats.as_ref().expect("SelfStats on entry")),
        (Some(4), Some(month))
    );
    world.server().test_award_race(Some(false), None);
    award_applied_once(&world, killer, month, (a, a_entity)).await;
    drop(others);
    world.end().await;
}

/// WAR-042 (Q-1671): a held kill award whose character left the world, and is being selected
/// again when the award's offline write runs, is kept for the session that selection registers:
/// the zone it enters applies it once, with `SelfStats` and stored.
#[tokio::test]
async fn war_042_held_award_for_a_character_selected_again_applies_once() {
    let _timed = Timed::start("war_042_selected_again");
    let content = event_files(
        Content::new()
            .part("war", KILL_WAR)
            .rules(BUSY_AWARD_RULES)
            .file("tables/zones.toml", &zone_rows("hostility = 2\n"))
            .file(
                "tables/hostility.toml",
                "[[row]]\nid = 2\nplayers = 'other_nation'\n",
            )
            .file("tables/stats.toml", STANDING_STATS),
    );
    let world = World::start(content).await;
    let (killer, month, others) = award_waiting_offline(&world).await;

    let server = world.server();
    server.test_award_race(None, Some(true));
    let ((a, a_entity, entry), ()) = tokio::join!(world.rejoin("Killer", killer), async {
        award_race_until(&world, |(_, _, selecting)| selecting == 1).await;
        server.test_award_race(Some(false), None);
        award_race_until(&world, |(_, finished, _)| finished == 1).await;
        // Nothing was written while the character was being selected.
        assert_eq!(world.saved(killer).await.standing.points, 4);
        server.test_award_race(None, Some(false));
    });
    assert_eq!(
        points(entry.stats.as_ref().expect("SelfStats on entry")),
        (Some(4), Some(month))
    );
    award_applied_once(&world, killer, month, (a, a_entity)).await;
    drop(others);
    world.end().await;
}

/// The content of the held award tests: [`KILL_WAR`], [`BUSY_AWARD_RULES`] and event 74.
fn busy_award_content() -> Content {
    event_files(
        Content::new()
            .part("war", KILL_WAR)
            .rules(BUSY_AWARD_RULES)
            .file("tables/zones.toml", &zone_rows("hostility = 2\n"))
            .file(
                "tables/hostility.toml",
                "[[row]]\nid = 2\nplayers = 'other_nation'\n",
            )
            .file("tables/stats.toml", STANDING_STATS),
    )
}

/// Killer's own selection of `killer`, made to fail once it is listed as selecting and has
/// loaded the character, as a selection that fails before entering the world does: it ends
/// without registering a session, and the server closes the connection.
async fn failing_selection(world: &World, killer: CharId) -> Bot {
    assert!(world.server().test_fail_next_selection(killer));
    world.selecting("Killer", killer).await
}

/// Waits until `ready` accepts the round gate's state (offline writes waiting to hand awards
/// back, selections ended without registering).
async fn hand_back_until(world: &World, ready: impl Fn((usize, usize)) -> bool) {
    let server = world.server();
    timeout(WATCHDOG, async {
        while !ready(server.test_award_hand_back(None).expect("a simulation")) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the hand-back gate did not reach the state");
}

/// WAR-042 (Q-1671): a held kill award handed to a selection of its character that then fails
/// before entering the world (here, the owner's own selection, failed by the test hook after it
/// has loaded the character) goes back to an offline write, which stores it once; the next login
/// finds it stored and applies nothing more.
#[tokio::test]
async fn war_042_held_award_handed_to_an_abandoned_selection_is_stored_once() {
    let _timed = Timed::start("war_042_abandoned_selection");
    let world = World::start(busy_award_content()).await;
    let (killer, month, others) = award_waiting_offline(&world).await;

    let server = world.server();
    server.test_award_race(None, Some(true));
    let mut failing = failing_selection(&world, killer).await;
    award_race_until(&world, |(_, _, selecting)| selecting == 1).await;
    // The offline write finds the character selected and hands the award to the selection.
    server.test_award_race(Some(false), None);
    award_race_until(&world, |(_, finished, _)| finished == 1).await;
    server.test_award_race(Some(true), None);
    assert_eq!(world.saved(killer).await.standing.points, 4);

    // The selection fails: the award goes back to an offline write, which waits at the gate.
    server.test_award_race(None, Some(false));
    assert_eq!(closed(&mut failing).await, p::DisconnectReason::Other);
    hand_back_until(&world, |(_, abandoned)| abandoned == 1).await;
    award_race_until(&world, |(waiting, finished, _)| (waiting, finished) == (1, 1)).await;
    assert_eq!(world.saved(killer).await.standing.points, 4);
    server.test_award_race(Some(false), None);
    award_race_until(&world, |(_, finished, _)| finished == 2).await;
    let saved = world.saved(killer).await;
    assert_eq!(
        (saved.standing.points, saved.standing.points_month, saved.money),
        (7, i64::try_from(month).unwrap() + 3, 5)
    );

    let (mut a, a_entity, entry) = world.rejoin("Killer", killer).await;
    assert_eq!(
        points(entry.stats.as_ref().expect("SelfStats on entry")),
        (Some(7), Some(month + 3))
    );
    world.tick(1).await.unwrap();
    let mut seen = zone_barrier(&mut a, a_entity).await;
    seen.extend(session_barrier(&mut a).await);
    assert!(
        !seen.iter().any(|message| matches!(message, S::SelfStats(_))),
        "{seen:?}"
    );
    assert!(matches!(
        a.logout().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_)
    ));
    let saved = world.saved(killer).await;
    assert_eq!(
        (saved.standing.points, saved.standing.points_month, saved.money),
        (7, i64::try_from(month).unwrap() + 3, 5)
    );
    assert_eq!(server.test_award_race(None, None), Some((0, 2, 0)));
    drop(others);
    world.end().await;
}

/// The rounds an offline write writes again after the login it found had ended first (the
/// server's cap, which this test does not change).
const OFFLINE_AWARD_ROUNDS: usize = 16;

/// WAR-042 (Q-1671): an offline write that finds its character selected each time it tries,
/// and the selection ended each time before the award could be handed to it, writes again
/// [`OFFLINE_AWARD_ROUNDS`] times; then the award is dropped with a warning, not applied:
/// nothing is stored, then or at the next login.
#[tokio::test]
async fn war_042_held_award_dropped_after_the_offline_write_rounds_run_out() {
    let _timed = Timed::start("war_042_rounds_run_out");
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::war_042_held_award_dropped_after_the_offline_write_rounds_run_out"
    )) {
        return;
    }
    let audit = super::gm_commands::Audit::default();
    let _log = tracing::subscriber::set_default(audit.subscriber("cs_server::zone::war_hooks::kills"));
    let world = World::start(busy_award_content()).await;
    let (killer, month, others) = award_waiting_offline(&world).await;

    let server = world.server();
    server.test_award_hand_back(Some(true));
    server.test_award_race(None, Some(true));
    for round in 1..=OFFLINE_AWARD_ROUNDS + 1 {
        // The write finds the character being selected, and waits to hand the award back.
        let mut failing = failing_selection(&world, killer).await;
        award_race_until(&world, |(_, _, selecting)| selecting == 1).await;
        server.test_award_race(Some(false), None);
        hand_back_until(&world, |(waiting, _)| waiting == 1).await;
        server.test_award_race(Some(true), None);
        // The selection ends first: there is no login to hand the award to.
        server.test_award_race(None, Some(false));
        assert_eq!(closed(&mut failing).await, p::DisconnectReason::Other);
        hand_back_until(&world, |(_, abandoned)| abandoned == round).await;
        server.test_award_race(None, Some(true));
        server.test_award_hand_back(Some(false));
        if round <= OFFLINE_AWARD_ROUNDS {
            // It writes again: the next round waits at the offline gate.
            award_race_until(&world, |(waiting, finished, _)| (waiting, finished) == (1, 0)).await;
        } else {
            award_race_until(&world, |(_, finished, _)| finished == 1).await;
        }
        server.test_award_hand_back(Some(true));
        assert_eq!(world.saved(killer).await.standing.points, 4, "round {round}");
    }
    server.test_award_hand_back(Some(false));
    server.test_award_race(Some(false), Some(false));
    let log = audit.text();
    assert_eq!(
        log.matches("offline war kill award dropped: the character kept logging in and out")
            .count(),
        1,
        "{log}"
    );
    assert!(log.contains("WARN"), "{log}");
    assert!(log.contains(&format!("character={killer}")), "{log}");

    let saved = world.saved(killer).await;
    assert_eq!(
        (saved.standing.points, saved.standing.points_month, saved.money),
        (4, i64::try_from(month).unwrap(), 5)
    );
    let (mut a, a_entity, entry) = world.rejoin("Killer", killer).await;
    assert_eq!(
        points(entry.stats.as_ref().expect("SelfStats on entry")),
        (Some(4), Some(month))
    );
    world.tick(1).await.unwrap();
    zone_barrier(&mut a, a_entity).await;
    assert!(matches!(
        a.logout().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_)
    ));
    let saved = world.saved(killer).await;
    assert_eq!(
        (saved.standing.points, saved.standing.points_month, saved.money),
        (4, i64::try_from(month).unwrap(), 5)
    );
    assert_eq!(server.test_award_race(None, None), Some((0, 1, 0)));
    drop(others);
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
notices = { victory = "war.test.victory", capture = "war.test.capture", objective_own = "war.test.own", objective_other = "war.test.other" }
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

/// Q-1721: a `war_objectives.notice` of war 7 for `name` of nation 1 (no clan) and `objective`,
/// in WAR-050's declared order.
fn objective_notice(name: &str, objective: &str) -> Vec<String> {
    declared_args::args(
        declared_args::OBJECTIVE_NOTICE,
        &[
            ("objective", objective),
            ("nation", "1"),
            ("name", name),
            ("clan", ""),
            ("war", "@war.example"),
        ],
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

/// WAR-050: a keeper's notice names its top damager (WLD-084) even when that character left the
/// world before another player made the kill: the name is read from the stored character.
#[tokio::test]
async fn war_050_a_keeper_notice_names_a_top_damager_who_left() {
    let _timed = Timed::start("war_050_offline_top");
    let rules = OBJECTIVE_RULES.replace(
        "damage = function() return {hp = 100,",
        "damage = function(attacker) return {hp = if attacker.name == \"Heavy\" then 60 else 45,",
    );
    let world = World::start(objective_content().rules(&rules)).await;
    let admin = fighter(&world, "Admin", 1, 2, 0, GmLevel::Administrator).await;
    let heavy = fighter(&world, "Heavy", 1, 1, 0, GmLevel::Player).await;
    let light = fighter(&world, "Light", 1, 1, 0, GmLevel::Player).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (mut first, first_entity, entry) = world.join("Heavy", heavy).await;
    let keeper = entry
        .entities
        .iter()
        .find(|spawn| spawn.template == 1)
        .map(|spawn| spawn.id)
        .unwrap();
    // The first strike falls while the `AttackStart` is handled (WLD-080, Q-2553): it leaves
    // before any tick after it, as it did when that strike fell in a tick.
    first.attack_start(keeper).unwrap();
    let seen = zone_barrier(&mut first, first_entity).await;
    assert!(
        seen.iter().any(
            |m| matches!(m, S::AttackResult(hit) if hit.target == keeper && hit.damage == 60 && hit.target_hp_pct > 0)
        ),
        "{seen:?}"
    );
    first.attack_stop().unwrap();
    zone_barrier(&mut first, first_entity).await;
    assert!(matches!(
        first.logout().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_)
    ));
    let (mut second, second_entity, _) = world.join("Light", light).await;
    second.attack_start(keeper).unwrap();
    tick_until(
        &world,
        &mut second,
        second_entity,
        |m| matches!(m, S::Death(death) if death.id == keeper),
    )
    .await;
    world.war_tick().await.unwrap();
    let S::Notice(notice) = next(&mut gm, |m| is_notice(m, "war.test.keeper")).await else {
        unreachable!()
    };
    assert_eq!(notice.args, objective_notice("Heavy", "@war.keeper"));
    drop((gm, second));
    world.end().await;
}

/// WAR-051, WAR-110: `objective_own` goes to the owning nation's players in the war's zones only:
/// a player of that nation elsewhere hears the capture (sent to everyone) without it.
#[tokio::test]
async fn war_051_objective_own_reaches_only_the_war_zones() {
    let _timed = Timed::start("war_051_own");
    let world = World::start(objective_content()).await;
    let admin = fighter(&world, "Admin", 1, 2, 0, GmLevel::Administrator).await;
    let hunter = fighter(&world, "Hunter", 1, 1, 0, GmLevel::Player).await;
    let outsider = fighter(&world, "Outsider", 1, 2, 0, GmLevel::Player).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (mut player, player_entity, entry) = world.join("Hunter", hunter).await;
    let flag = entry
        .entities
        .iter()
        .find(|spawn| spawn.template == 5)
        .map(|spawn| spawn.id)
        .unwrap();
    let (mut away, away_entity, _) = world.join("Outsider", outsider).await;
    zone_barrier(&mut away, away_entity).await;
    player.interact(flag).unwrap();
    zone_barrier(&mut player, player_entity).await;
    world.war_tick().await.unwrap();
    next(&mut player, |m| is_notice(m, "war.test.own")).await;
    let heard = until(&mut away, |m| is_notice(m, "war.test.capture")).await;
    assert!(!heard.iter().any(|m| is_notice(m, "war.test.own")), "{heard:?}");
    drop((gm, player, away));
    world.end().await;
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
    // Q-1721: the objective notice's declared order; Hunter has no clan.
    assert_eq!(notice.args, objective_notice("Hunter", "@war.keeper"));
    let row = stored(&world, 7).await;
    assert_eq!(row.owners.get(&1), Some(&0));
    assert_eq!((row.progress.keepers[&1], row.progress.losses[&2]), (1, 1));
    assert_eq!(row.winner, None, "the reserve keeper still stands");

    // WAR-051, WAR-055: the monument.
    let monument = npcs[&2];
    player.attack_start(monument).unwrap();
    stepped(
        &world,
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
    assert_eq!(notice.args, objective_notice("Hunter", "@war.monument"));
    // 4 for the monument and 12 from `war_score`; the flag still counts for nation 2.
    let seen = zone_barrier(&mut foe, foe_entity).await;
    // WAR-110, Q-1721: the other nation in the zone hears `objective_other` in its declared order.
    let other = declared_args::args(
        declared_args::war("objective_other"),
        &[("objective", "@war.monument"), ("war", "@war.example")],
    );
    assert!(
        seen.iter().any(|m| matches!(m, S::Notice(notice)
            if notice.text.as_deref() == Some("war.test.other") && notice.args == other)),
        "{seen:?}"
    );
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
    let S::Notice(own) = next(&mut player, |m| is_notice(m, "war.test.own")).await else {
        unreachable!()
    };
    assert_eq!(
        own.args,
        declared_args::args(
            declared_args::war("objective_own"),
            &[("objective", "@war.flag"), ("war", "@war.example")]
        )
    );
    // WAR-110, Q-1721: the capture and the victory it decides, in their declared order.
    let S::Notice(capture) = next(&mut gm, |m| is_notice(m, "war.test.capture")).await else {
        unreachable!()
    };
    assert_eq!(
        capture.args,
        declared_args::args(
            declared_args::war("capture"),
            &[
                ("count", "1"),
                ("objective", "@war.flag"),
                ("nation", "1"),
                ("war", "@war.example")
            ]
        )
    );
    let S::Notice(victory) = next(&mut gm, |m| is_notice(m, "war.test.victory")).await else {
        unreachable!()
    };
    assert_eq!(
        victory.args,
        declared_args::args(
            declared_args::war("victory"),
            &[
                ("lost", "0"),
                ("killed", "0"),
                ("winner", "1"),
                ("war", "@war.example")
            ]
        )
    );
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

/// WAR-062, WAR-043: an offline character's reward items are stored with the rest of its
/// inventory, in a profile that has companion places: an item is given again though one is
/// held, unless the reward says `unless_held`.
#[tokio::test]
async fn war_062_an_offline_reward_item_is_stored_beside_companion_places() {
    let _timed = Timed::start("war_062_offline_item");
    let wars = r#"
[[war]]
id = 7
name = "war.example"
zones = [1]
nations = [1, 2]
closing = [{ at = 0, action = "rewards" }, { at = 0, action = "end" }]
"#;
    let content = Content::new()
        .part("war", wars)
        .file("tables/stats.toml", STANDING_STATS)
        .file(
            "tables/inventory_areas.toml",
            "[[row]]\nid = 0\nkey = 'equipment'\nkind = 'worn'\n\
             [[row]]\nid = 1\nkey = 'bag'\nkind = 'bag'\nsize = 16\n\
             [[row]]\nid = 5\nkey = 'places'\nkind = 'companion'\nsize = 3\n",
        )
        .file("tables/items.toml", "[[row]]\nid = 700\nname = 'item.token'\n");
    let world = World::start_restartable(content, |_| ()).await;
    let away = fighter(&world, "Away", 1, 1, 0, GmLevel::Player).await;
    let mut instance = tallied(WarPhase::Closing, world.storage_now() - 10, &[]);
    instance.winner = Some(1);
    instance.progress.decided_by = Some("gm".into());
    instance.progress.reward_snapshot = Some(vec![cs_storage::WarReward {
        character: away,
        nation: 1,
        points: 0,
        money: 0,
        items: [false, false, true]
            .into_iter()
            .map(|unless_held| cs_storage::WarRewardItem {
                item: 700,
                count: 1,
                unless_held,
            })
            .collect(),
    }]);
    commit(&world, commit_of(instance)).await;
    let world = world.restart().await;

    world.war_tick().await.unwrap();
    assert_eq!(stored(&world, 7).await.state, WarPhase::Closed);
    let held: Vec<_> = (world.saved(away).await.inventory.iter())
        .map(|slot| (slot.place.area, slot.item.item, slot.item.serial >> 48))
        .collect();
    // Each new serial carries the world in its top 16 bits.
    let world_bits = u64::from(WORLD);
    assert_eq!(held, [(1, 700, world_bits), (1, 700, world_bits)]);
    world.end().await;
}

/// WAR-062 `reward_online`: an online character of the war's nations without a tally is
/// rewarded with an empty tally, and one with a tally keeps it; a tallied character deleted
/// since gets no reward. An online character's view is its zone's live one (here its GM level),
/// and the outcome is `won` for the winner's nation, `lost` for the other; a reward of nothing
/// (here the losers') is left out of the snapshot.
#[tokio::test]
async fn war_062_reward_online_adds_the_untallied_and_keeps_tallies() {
    let _timed = Timed::start("war_062_online");
    let wars = r#"
[[war]]
id = 7
name = "war.example"
zones = [1]
nations = [1, 2]
reward_online = true
closing = [{ at = 0, action = "rewards" }, { at = 0, action = "end" }]
"#;
    let rules = r#"
return {
    war_reward = function(war, character, outcome, decided_by, tally)
        local gm = if character.gm > 0 then 100 else 0
        if outcome ~= "won" then
            return {points = 0, money = 0, items = {}}
        end
        return {points = 0, money = tally.seconds * 10 + 1 + gm, items = {}}
    end,
}
"#;
    let content = Content::new()
        .part("war", wars)
        .rules(rules)
        .file("tables/stats.toml", STANDING_STATS);
    let world = World::start_restartable(content, |_| ()).await;
    let admin = fighter(&world, "Admin", 1, 2, 0, GmLevel::Administrator).await;
    let tallied_one = fighter(&world, "Tallied", 1, 1, 0, GmLevel::Player).await;
    let fresh = fighter(&world, "Fresh", 2, 1, 0, GmLevel::Player).await;
    let gone = fighter(&world, "Gone", 1, 1, 0, GmLevel::Player).await;
    let instance = tallied(
        WarPhase::Open,
        world.storage_now() - 10,
        &[(tallied_one, 5, 0, 0), (gone, 5, 0, 0)],
    );
    commit(&world, commit_of(instance)).await;
    world.storage().delete_character(gone).unwrap().await.unwrap();
    let world = world.restart().await;

    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (bot, _, _) = world.join("Tallied", tallied_one).await;
    let (other, _, _) = world.join("Fresh", fresh).await;
    let (won, _) = gm_seen(&mut gm, gm_entity, "war winner 7 1").await;
    assert!(won.ok, "{won:?}");
    world.war_tick().await.unwrap();
    let closed = stored(&world, 7).await;
    assert_eq!(closed.state, WarPhase::Closed);
    let snapshot: Vec<_> = (closed.progress.reward_snapshot.iter().flatten())
        .map(|reward| (reward.character, reward.money))
        .collect();
    assert_eq!(snapshot, [(admin, 101), (tallied_one, 51)]);
    drop((gm, bot, other));
    world.end().await;
}

/// WAR-062, WAR-043: a reward in the snapshot for a character deleted since is not paid: the
/// cursor passes it, and the next character's reward is paid, its points added to its tally.
#[tokio::test]
async fn war_062_a_snapshot_reward_for_a_deleted_character_is_not_paid() {
    let _timed = Timed::start("war_062_deleted");
    let wars = r#"
[[war]]
id = 7
name = "war.example"
zones = [1]
nations = [1, 2]
closing = [{ at = 0, action = "rewards" }, { at = 0, action = "end" }]
"#;
    let content = Content::new()
        .part("war", wars)
        .file("tables/stats.toml", STANDING_STATS);
    let world = World::start_restartable(content, |_| ()).await;
    let gone = fighter(&world, "Gone", 1, 1, 0, GmLevel::Player).await;
    let kept = fighter(&world, "Kept", 1, 1, 0, GmLevel::Player).await;
    let mut instance = tallied(WarPhase::Closing, world.storage_now() - 10, &[]);
    instance.winner = Some(1);
    instance.progress.decided_by = Some("gm".into());
    instance.progress.reward_snapshot = Some(
        [(gone, 0, 50), (kept, 3, 25)]
            .into_iter()
            .map(|(character, points, money)| cs_storage::WarReward {
                character,
                nation: 1,
                points,
                money,
                items: Vec::new(),
            })
            .collect(),
    );
    commit(&world, commit_of(instance)).await;
    world.storage().delete_character(gone).unwrap().await.unwrap();
    let world = world.restart().await;

    world.war_tick().await.unwrap();
    let closed = stored(&world, 7).await;
    assert_eq!(
        (closed.state, closed.progress.reward_cursor),
        (WarPhase::Closed, 2)
    );
    // The paid reward's points start a tally of its nation; a reward of no points makes none.
    let tallies: Vec<_> = (closed.tallies.iter())
        .map(|(&id, tally)| (id, tally.nation, tally.points))
        .collect();
    assert_eq!(tallies, [(kept, 1, 3)]);
    assert_eq!(
        (world.saved(gone).await.money, world.saved(kept).await.money),
        (0, 25)
    );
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

/// A nation ladder like a package's board ranking: monthly points, then the total, under the
/// CSS-090 defaults (`min_score` 1, `exclude_gm` true).
const LADDER: &str = r#"
[[row]]
id = 2
subject = "character"
score = "stat.national_points_month"
tiebreak = "stat.national_points"
partition = "nation"
every = 0
"#;

/// A world whose board (template 7 at (4, 5) of zone 1) shows ranking 2's first ten rows of the
/// viewer's nation as section 2, with `social` as the social part.
fn ladder_content(social: &str) -> Content {
    Content::new()
        .part(
            "war",
            "[board]\nsections = [{section = 2, source = \"ranking:2\", rows = 10}]\n",
        )
        .part("social", social)
        .file("tables/stats.toml", STANDING_STATS)
        .file("tables/rankings.toml", LADDER)
        .templates("[[row]]\nid = 7\nkind = 'npc'\n")
        .file("tables/npc_combat.csv", "id,hp_max,feature,menu\n7,20,board,\n")
        .zone("[[spawn]]\ntemplate = 7\nposition = [4.0, 0.0, 5.0]\n")
}

/// Characters as `(name, GM level, monthly points, total points)`.
type Ladder = [(&'static str, GmLevel, i64, i64)];

/// Nation-1 characters at (4, 4) of `rows`, with their points outside the month stored;
/// [`grant_monthly`] adds the monthly ones.
async fn ladder_characters(world: &World, rows: &Ladder) -> BTreeMap<&'static str, CharId> {
    let mut ids = BTreeMap::new();
    for &(name, gm, month, total) in rows {
        let id = world.player(Seed::new(name).gm(gm).at(4.0, 4.0)).await;
        let mut state = world.saved(id).await;
        state.standing.points = total - month;
        state.standing.points_month = 0;
        world
            .storage()
            .save_character_state(id, state)
            .unwrap()
            .await
            .unwrap();
        ids.insert(name, id);
    }
    ids
}

/// The monthly points of `rows`, granted by `gm`'s `points` (WAR-042), which counts them in the
/// current month (WAR-071) and in the total.
async fn grant_monthly(gm: &mut Bot, rows: &Ladder) {
    for &(name, _, month, _) in rows.iter().filter(|row| row.2 > 0) {
        let granted = gm_reply(gm, &format!("points {name} {month}")).await;
        assert!(granted.ok, "{granted:?}");
    }
}

/// Ranking 2's page for nation 1 and the board's section, each as `(name, score)`, as `bot` sees them.
async fn ladder_seen(bot: &mut Bot, board: EntityId) -> (p::RankingPage, Vec<(String, Option<i64>)>) {
    bot.ranking_request(p::RankingRequest {
        ranking: 2,
        nation: 1,
        page: 0,
    })
    .unwrap();
    let S::RankingPage(page) = next(bot, |m| matches!(m, S::RankingPage(page) if page.ranking == 2)).await
    else {
        unreachable!()
    };
    bot.interact(board).unwrap();
    let S::Board(shown) = next(bot, |m| matches!(m, S::Board(shown) if shown.npc == board)).await else {
        unreachable!()
    };
    assert_eq!(shown.sections.len(), 1);
    let rows = shown.sections[0]
        .rows
        .iter()
        .map(|row| (row.name.clone(), row.value))
        .collect();
    (page, rows)
}

/// CSS-090, WAR-075: the board's `ranking:` section is the computed ranking's list, which leaves
/// out a GM (level 1) whatever its monthly points and tiebreak, and a character with no monthly
/// points whatever its total (below the default `min_score` 1), whether their values come from
/// storage or from the zone while they play; a character with the same monthly points as the GM,
/// and one with a single monthly point, are listed.
#[tokio::test]
async fn css_090_war_075_the_ladder_and_board_leave_out_gms_and_scores_below_min_score() {
    let _timed = Timed::start("css_090_war_075_ladder");
    let world = World::start(ladder_content("[rankings]\nrequest_interval = 0\n")).await;
    let ladder: &Ladder = &[
        ("Admin", GmLevel::Administrator, 0, 0),
        ("Helper", GmLevel::Helper, 5, 200),
        ("Peer", GmLevel::Player, 5, 100),
        ("Idle", GmLevel::Player, 0, 100),
        ("Fresh", GmLevel::Player, 1, 1),
    ];
    let ids = ladder_characters(&world, ladder).await;
    let (mut gm, gm_entity, entry) = world.join("Admin", ids["Admin"]).await;
    grant_monthly(&mut gm, ladder).await;
    let board = entry
        .entities
        .iter()
        .find(|spawn| spawn.template == 7)
        .unwrap()
        .id;
    let expected = vec![("Peer".to_owned(), Some(5)), ("Fresh".to_owned(), Some(1))];
    let mut playing = Vec::new();
    for online in [false, true] {
        if online {
            for name in ["Helper", "Idle"] {
                playing.push(world.join(name, ids[name]).await.0);
            }
        }
        let (computed, _) = gm_seen(&mut gm, gm_entity, "ranking compute 2").await;
        assert!(computed.ok, "{computed:?}");
        let (page, rows) = ladder_seen(&mut gm, board).await;
        let listed: Vec<_> = page
            .entries
            .iter()
            .map(|entry| (entry.name.clone(), Some(entry.score)))
            .collect();
        assert_eq!(listed, expected, "the ranking, online {online}");
        assert_eq!(rows, expected, "the board, online {online}");
    }
    drop((gm, playing));
    world.end().await;
}

/// REF-030 (Q-1035, Q-1987), CSS-090, CSS-095: a replay's seeded rank mark is the character's tag
/// mark from its entry without a place in the ranking's list, so a GM with no monthly points is
/// on neither the ranking's page nor the board; the ranking's next computation sets the marks by
/// place, ending the seeded one. An undefined ranking is refused.
#[tokio::test]
async fn ref_030_a_seeded_rank_mark_tags_without_a_place_until_its_ranking_computes() {
    let _timed = Timed::start("ref_030_seeded_rank_mark");
    let world = World::start(ladder_content(
        "[rankings]\nrequest_interval = 0\nmarks = [{ranking = 2, nation = 0, from = 1, to = 1, mark = 30}]\n",
    ))
    .await;
    let ladder: &Ladder = &[
        ("Admin", GmLevel::Administrator, 0, 0),
        ("Plate", GmLevel::Helper, 0, 100),
        ("Peer", GmLevel::Player, 5, 100),
    ];
    let ids = ladder_characters(&world, ladder).await;
    let clans = world.server().clans(WORLD).unwrap();
    assert!(clans.seed_rank_mark_for_test(ids["Plate"], 9, 30).is_err());
    clans.seed_rank_mark_for_test(ids["Plate"], 2, 30).unwrap();
    let (mut gm, gm_entity, _) = world.join("Admin", ids["Admin"]).await;
    grant_monthly(&mut gm, ladder).await;
    let (mut plate, _) = world.world_session("Plate").await;
    let entered = plate.select_character(ids["Plate"].0).await.unwrap();
    let entry = plate.zone_ready(entered.zone).await.unwrap();
    assert_eq!(entered.self_state.social.as_ref().map(|tag| tag.mark), Some(30));
    let board = entry
        .entities
        .iter()
        .find(|spawn| spawn.template == 7)
        .unwrap()
        .id;
    let (page, rows) = ladder_seen(&mut plate, board).await;
    assert!(page.entries.is_empty() && page.own.is_none(), "{page:?}");
    assert_eq!(page.computed, 0, "never computed");
    assert!(rows.is_empty(), "{rows:?}");

    let (computed, _) = gm_seen(&mut gm, gm_entity, "ranking compute 2").await;
    assert!(computed.ok, "{computed:?}");
    world.tick(1).await.unwrap();
    next(
        &mut plate,
        |m| matches!(m, S::EntitySocial(update) if update.id == entered.entity && update.social.mark == 0),
    )
    .await;
    let (page, rows) = ladder_seen(&mut plate, board).await;
    let listed: Vec<_> = page.entries.iter().map(|entry| entry.name.as_str()).collect();
    assert_eq!(listed, ["Peer"]);
    assert!(page.own.is_none(), "{page:?}");
    assert_eq!(rows, [("Peer".to_owned(), Some(5))]);
    drop((gm, plate));
    world.end().await;
}

/// WAR-054: only a closed gate's `block` refuses a move, and only a move across the block's
/// boundary. While gate 400 is closed a walk beside its block is accepted; once its own nation's
/// lever opens it, the walk across the block that the closed gate refuses is accepted.
#[tokio::test]
async fn war_054_only_a_closed_gates_block_refuses_and_only_a_move_across_it() {
    let _timed = Timed::start("war_054_open_gate");
    let world = World::start(objective_content()).await;
    let admin = fighter(&world, "Admin", 1, 2, 0, GmLevel::Administrator).await;
    let hunter = fighter(&world, "Hunter", 1, 1, 0, GmLevel::Player).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (mut player, player_entity, entry) = world.join("Hunter", hunter).await;
    let template = |template| {
        entry
            .entities
            .iter()
            .find(|spawn| spawn.kind != p::EntityKind::Player && spawn.template == template)
            .unwrap()
            .id
    };
    let (lever, gate) = (template(3), template(4));
    let walk = |seq, position| p::MoveInput {
        seq,
        tick: u32::MAX,
        position,
        heading: 0.0,
        mode: p::MoveMode::Walk,
        speed: None,
    };
    let corrected = |seen: &[S]| seen.iter().any(|m| matches!(m, S::MoveCorrection(_)));

    // Beside the closed gate's block (x from 4.25): accepted.
    player.move_input(walk(1, [4.0, 0.0, 4.2])).unwrap();
    zone_barrier(&mut player, player_entity).await;
    world.tick(1).await.unwrap();
    let seen = zone_barrier(&mut player, player_entity).await;
    assert!(!corrected(&seen), "{seen:?}");

    // The lever opens the gate; the walk across its block is accepted.
    player.interact(lever).unwrap();
    next(&mut player, move |m| {
        matches!(m, S::EntityState(state) if state.id == gate
            && state.state & p::entity_state_bits::OPEN != 0)
    })
    .await;
    player.move_input(walk(2, [4.5, 0.0, 4.2])).unwrap();
    zone_barrier(&mut player, player_entity).await;
    world.tick(1).await.unwrap();
    let seen = zone_barrier(&mut player, player_entity).await;
    assert!(!corrected(&seen), "{seen:?}");
    world.end().await;
}

/// WAR-021, WAR-050, WAR-051: a captured monument opens the `objective:<index>` crossings for
/// the capturing nation (the stored `crossings` names it), and its `on_destroy = count` counts no
/// keeper and no loss; a keeper with `on_destroy = count` counts the killer's keeper and the
/// owner's loss and opens no crossing.
#[tokio::test]
async fn war_021_050_051_a_monument_capture_opens_its_crossing_and_a_count_keeper_does_not() {
    let _timed = Timed::start("war_021_050_051_crossings");
    let content = objective_content().file(
        "tables/war_objectives.csv",
        "id,war,index,kind,zone,link,nation,points,name,on_destroy,notice\n\
         1,7,1,keeper,1,100,2,0,war.keeper,count,war.test.keeper\n\
         2,7,2,monument,1,200,2,4,war.monument,count,war.test.monument\n\
         3,7,3,flag,1,500,2,2,war.flag,none,\n\
         4,7,4,keeper,1,999,2,0,war.reserve,count,\n",
    );
    let world = World::start(content).await;
    let admin = fighter(&world, "Admin", 1, 2, 0, GmLevel::Administrator).await;
    let hunter = fighter(&world, "Hunter", 1, 1, 0, GmLevel::Player).await;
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

    let keeper = npcs[&1];
    player.attack_start(keeper).unwrap();
    tick_until(
        &world,
        &mut player,
        player_entity,
        |m| matches!(m, S::Death(death) if death.id == keeper),
    )
    .await;
    world.war_tick().await.unwrap();
    next(&mut gm, |m| is_notice(m, "war.test.keeper")).await;
    let row = stored(&world, 7).await;
    assert_eq!(row.owners.get(&1), Some(&0));
    assert_eq!((row.progress.keepers[&1], row.progress.losses[&2]), (1, 1));
    assert!(row.progress.crossings.is_empty(), "{:?}", row.progress.crossings);

    let monument = npcs[&2];
    player.attack_start(monument).unwrap();
    stepped(
        &world,
        async || {
            world.tick(1).await.unwrap();
            world.war_tick().await.unwrap();
            zone_barrier(&mut player, player_entity).await
        },
        |seen| {
            seen.iter()
                .any(|m| matches!(m, S::WarObjectiveChange(change) if change.index == 2 && change.owner == 1))
        },
    )
    .await;
    next(&mut gm, |m| is_notice(m, "war.test.monument")).await;
    let row = stored(&world, 7).await;
    assert_eq!(row.owners.get(&2), Some(&1));
    assert_eq!(
        row.progress.crossings.get(&2),
        Some(&1),
        "{:?}",
        row.progress.crossings
    );
    assert_eq!(row.progress.crossings.len(), 1, "{:?}", row.progress.crossings);
    assert_eq!(
        (row.progress.keepers.get(&1), row.progress.losses.get(&2)),
        (Some(&1), Some(&1))
    );
    world.end().await;
}

/// WAR-050, WAR-051: only a monument takes its objective owner's nation when it spawns; a keeper
/// keeps its template's nation (2 here) whatever nation its objective row names (1 here).
#[tokio::test]
async fn war_050_051_a_keeper_spawns_with_its_template_nation_not_its_objective_owner() {
    let _timed = Timed::start("war_050_051_keeper_nation");
    let content = objective_content().file(
        "tables/war_objectives.csv",
        "id,war,index,kind,zone,link,nation,points,name,on_destroy,notice\n\
         1,7,1,keeper,1,100,1,0,war.keeper,count,war.test.keeper\n\
         2,7,2,monument,1,200,1,4,war.monument,none,war.test.monument\n",
    );
    let world = World::start(content).await;
    let admin = fighter(&world, "Admin", 1, 2, 0, GmLevel::Administrator).await;
    let hunter = fighter(&world, "Hunter", 1, 1, 0, GmLevel::Player).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (_player, _, entry) = world.join("Hunter", hunter).await;
    let nations: BTreeMap<u32, u8> = entry
        .entities
        .iter()
        .filter(|spawn| spawn.kind != p::EntityKind::Player)
        .map(|spawn| (spawn.template, spawn.nation))
        .collect();
    assert_eq!(
        (nations.get(&1), nations.get(&2)),
        (Some(&2), Some(&1)),
        "{nations:?}"
    );
    world.end().await;
}

/// WAR-051 (WLD-084): a monument whose top damager left the world before another player made the
/// kill is still captured, for the top damager's stored nation, and its notice names that character.
#[tokio::test]
async fn war_051_a_monument_whose_top_damager_left_is_captured_for_its_stored_nation() {
    let _timed = Timed::start("war_051_offline_top");
    let rules = OBJECTIVE_RULES.replace(
        "damage = function() return {hp = 100,",
        "damage = function(attacker) return {hp = if attacker.name == \"Heavy\" then 60 else 45,",
    );
    let world = World::start(objective_content().rules(&rules)).await;
    let admin = fighter(&world, "Admin", 1, 2, 0, GmLevel::Administrator).await;
    let heavy = fighter(&world, "Heavy", 1, 1, 0, GmLevel::Player).await;
    let light = fighter(&world, "Light", 1, 1, 0, GmLevel::Player).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (mut first, first_entity, entry) = world.join("Heavy", heavy).await;
    let monument = entry
        .entities
        .iter()
        .find(|spawn| spawn.template == 2)
        .map(|spawn| spawn.id)
        .unwrap();
    // The first strike falls while the `AttackStart` is handled (WLD-080, Q-2553): it leaves
    // before any tick after it, as it did when that strike fell in a tick.
    first.attack_start(monument).unwrap();
    let seen = zone_barrier(&mut first, first_entity).await;
    assert!(
        seen.iter().any(
            |m| matches!(m, S::AttackResult(hit) if hit.target == monument && hit.damage == 60 && hit.target_hp_pct > 0)
        ),
        "{seen:?}"
    );
    first.attack_stop().unwrap();
    zone_barrier(&mut first, first_entity).await;
    assert!(matches!(
        first.logout().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_)
    ));
    let (mut second, second_entity, _) = world.join("Light", light).await;
    second.attack_start(monument).unwrap();
    stepped(
        &world,
        async || {
            world.tick(1).await.unwrap();
            world.war_tick().await.unwrap();
            zone_barrier(&mut second, second_entity).await
        },
        |seen| {
            seen.iter()
                .any(|m| matches!(m, S::Death(death) if death.id == monument))
        },
    )
    .await;
    world.war_tick().await.unwrap();
    let S::Notice(notice) = next(&mut gm, |m| is_notice(m, "war.test.monument")).await else {
        unreachable!()
    };
    assert_eq!(notice.args, objective_notice("Heavy", "@war.monument"));
    assert_eq!(stored(&world, 7).await.owners.get(&2), Some(&1));
    drop((gm, second));
    world.end().await;
}

/// WAR-052: a flag switch sets the owner of the `flag` objective row that links it (its zone and
/// link), not of another kind of row with the same link number; a player entering after the
/// capture sees the flag closed.
#[tokio::test]
async fn war_052_a_flag_capture_sets_its_own_flag_row_and_stays_closed() {
    let _timed = Timed::start("war_052_flag_row");
    let content = objective_content().file(
        "tables/war_objectives.csv",
        "id,war,index,kind,zone,link,nation,points,name,on_destroy,notice\n\
         1,7,1,keeper,1,100,2,0,war.keeper,count,war.test.keeper\n\
         2,7,2,monument,1,200,2,4,war.monument,none,war.test.monument\n\
         3,7,3,keeper,1,500,2,0,war.reserve,count,\n\
         4,7,4,flag,1,500,2,2,war.flag,none,\n",
    );
    let world = World::start(content).await;
    let admin = fighter(&world, "Admin", 1, 2, 0, GmLevel::Administrator).await;
    let hunter = fighter(&world, "Hunter", 1, 1, 0, GmLevel::Player).await;
    let later = fighter(&world, "Later", 1, 1, 0, GmLevel::Player).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (mut player, player_entity, entry) = world.join("Hunter", hunter).await;
    let flag = entry
        .entities
        .iter()
        .find(|spawn| spawn.template == 5)
        .map(|spawn| spawn.id)
        .unwrap();
    player.interact(flag).unwrap();
    zone_barrier(&mut player, player_entity).await;
    world.war_tick().await.unwrap();
    let S::WarObjectiveChange(change) = next(&mut player, |m| matches!(m, S::WarObjectiveChange(_))).await
    else {
        unreachable!()
    };
    assert_eq!((change.index, change.owner), (4, 1));
    world.tick(2).await.unwrap();
    let row = stored(&world, 7).await;
    assert_eq!((row.owners.get(&4), row.owners.get(&3)), (Some(&1), Some(&2)));
    let (_later, _, entry) = world.join("Later", later).await;
    let seen = entry
        .entities
        .iter()
        .find(|spawn| spawn.template == 5)
        .map(|spawn| spawn.state & p::entity_state_bits::OPEN != 0);
    assert_eq!(
        seen,
        Some(false),
        "the captured flag shows open to a later entrant"
    );
    drop((gm, player));
    world.end().await;
}

/// WAR-050 with `victory = keepers`: destroying the last standing enemy keeper (owned by the
/// other nation) wins the war for the killer's nation.
#[tokio::test]
async fn war_050_destroying_the_last_enemy_keeper_wins_by_keepers() {
    let _timed = Timed::start("war_050_keeper_victory");
    let content = objective_content().file(
        "tables/war_objectives.csv",
        "id,war,index,kind,zone,link,nation,points,name,on_destroy,notice\n\
         1,7,1,keeper,1,100,2,0,war.keeper,count,war.test.keeper\n\
         2,7,2,monument,1,200,2,4,war.monument,none,war.test.monument\n",
    );
    let world = World::start(content).await;
    let admin = fighter(&world, "Admin", 1, 2, 0, GmLevel::Administrator).await;
    let hunter = fighter(&world, "Hunter", 1, 1, 0, GmLevel::Player).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (mut player, player_entity, entry) = world.join("Hunter", hunter).await;
    let keeper = entry
        .entities
        .iter()
        .find(|spawn| spawn.template == 1)
        .map(|spawn| spawn.id)
        .unwrap();
    player.attack_start(keeper).unwrap();
    tick_until(
        &world,
        &mut player,
        player_entity,
        |m| matches!(m, S::Death(death) if death.id == keeper),
    )
    .await;
    world.war_tick().await.unwrap();
    next(&mut gm, |m| is_notice(m, "war.test.victory")).await;
    assert_eq!(stored(&world, 7).await.winner, Some(1));
    drop((gm, player));
    world.end().await;
}

/// WAR-051 with `victory = captures` (`captures_needed = 1`): capturing a monument whose
/// `on_destroy = capture` counts the capture for the killer's nation and wins the war at once,
/// while an enemy keeper still stands.
#[tokio::test]
async fn war_051_a_capture_monument_wins_by_captures_while_a_keeper_stands() {
    let _timed = Timed::start("war_051_capture_victory");
    let content = objective_content().file(
        "tables/war_objectives.csv",
        "id,war,index,kind,zone,link,nation,points,name,on_destroy,notice\n\
         1,7,1,keeper,1,100,2,0,war.keeper,count,war.test.keeper\n\
         2,7,2,monument,1,200,2,4,war.monument,capture,war.test.monument\n",
    );
    let world = World::start(content).await;
    let admin = fighter(&world, "Admin", 1, 2, 0, GmLevel::Administrator).await;
    let hunter = fighter(&world, "Hunter", 1, 1, 0, GmLevel::Player).await;
    let (mut gm, gm_entity, _) = world.join("Admin", admin).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 7").await;
    assert!(opened.ok, "{opened:?}");
    let (mut player, player_entity, entry) = world.join("Hunter", hunter).await;
    let monument = entry
        .entities
        .iter()
        .find(|spawn| spawn.template == 2)
        .map(|spawn| spawn.id)
        .unwrap();
    player.attack_start(monument).unwrap();
    stepped(
        &world,
        async || {
            world.tick(1).await.unwrap();
            world.war_tick().await.unwrap();
            zone_barrier(&mut player, player_entity).await
        },
        |seen| {
            seen.iter()
                .any(|m| matches!(m, S::Death(death) if death.id == monument))
        },
    )
    .await;
    world.war_tick().await.unwrap();
    next(&mut gm, |m| is_notice(m, "war.test.victory")).await;
    let row = stored(&world, 7).await;
    assert_eq!((row.winner, row.captures.get(&1)), (Some(1), Some(&1)));
    drop((gm, player));
    world.end().await;
}
