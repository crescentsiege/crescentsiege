//! Arrivals in a war zone from another zone without a given point, during an open war (WLD-097,
//! REF-030, GM-002, WAR-080): a redirected respawn, the capture replay's arrival, the GM `zone`
//! command and an event war's `gather` land where the zone's own arrival rule puts the
//! character's nation: its `respawn_points` row, else the nation-0 row, else the zone's start
//! (Q-2335). Zone 2 is the war zone; every character starts in zone 1.

use cs_bot::proto::{self as p, ClientMessage as C, ServerMessage as S};

use super::war_life::{admin, gm_seen, next, war_seconds};
use super::*;

/// War 7 on zone 2, for both nations.
const WAR: &str = r#"
[[war]]
id = 7
name = "war.example"
zones = [2]
nations = [1, 2]
"#;

/// A dead player in zone 1 respawns in zone 2.
const RULES: &str = r#"
return {
    respawn_redirect = function(character)
        if character.zone == 1 then return 2 end
        return character.zone
    end,
}
"#;

/// Zone 2's arrival areas: one for each nation and one for any other (nation 0).
const NATION_ONE: [f32; 4] = [40.0, 40.0, 42.0, 42.0];
const NATION_TWO: [f32; 4] = [60.0, 20.0, 62.0, 22.0];
const ANY_NATION: [f32; 4] = [90.0, 90.0, 92.0, 92.0];
/// Zone 2's `start` (x, z) in the synthetic package.
const ZONE_TWO_START: [f32; 2] = [16.0, 16.0];

fn area(nation: u8) -> [f32; 4] {
    if nation == 1 { NATION_ONE } else { NATION_TWO }
}

/// Every arrival row of zone 2: nation 0's, nation 1's and nation 2's.
const ALL_ROWS: &[(u8, [f32; 4])] = &[(0, ANY_NATION), (1, NATION_ONE), (2, NATION_TWO)];

/// Zone 2's `respawn_points` table with `rows` (nation, area).
fn rows_table(rows: &[(u8, [f32; 4])]) -> String {
    rows.iter()
        .enumerate()
        .map(|(index, &(nation, [x1, z1, x2, z2]))| {
            let id = index + 1;
            format!(
                "[[row]]\nid = {id}\nzone = 2\nnation = {nation}\narea = [{x1:?}, {z1:?}, {x2:?}, {z2:?}]\n"
            )
        })
        .collect()
}

/// The war, the rules and zone 2's arrival `rows`; no table without rows.
fn content(rows: &[(u8, [f32; 4])]) -> Content {
    let content = Content::new().part("war", WAR).rules(RULES);
    if rows.is_empty() {
        return content;
    }
    content.file("tables/respawn_points.toml", &rows_table(rows))
}

/// The server on [`content`] with every row and war 7 opened by an administrator.
async fn open_war() -> World {
    open_war_with(ALL_ROWS).await
}

/// The server on [`content`] with `rows` and war 7 opened by an administrator.
async fn open_war_with(rows: &[(u8, [f32; 4])]) -> World {
    let world = World::start(content(rows)).await;
    let opener = world.player(admin("Opener")).await;
    let (mut bot, entity, _) = world.join("Opener", opener).await;
    let (result, _) = gm_seen(&mut bot, entity, "war open 7").await;
    assert!(result.ok, "{result:?}");
    world
}

/// A character of `nation` in zone 1, in the world.
async fn traveller(world: &World, name: &str, nation: u8, gm: GmLevel) -> (Bot, EntityId, CharId) {
    let id = world
        .player(Seed {
            nation,
            gm,
            ..Seed::new(name).at(6.0, 4.0)
        })
        .await;
    let (bot, entity, _) = world.join(name, id).await;
    (bot, entity, id)
}

/// The `ZoneChange` `bot` is sent next, after the zone it names has been loaded.
async fn zone_change(bot: &mut Bot) -> cs_bot::proto::ZoneChange {
    let change = message(bot, |message| match message {
        S::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    bot.zone_ready(change.zone).await.unwrap();
    change
}

fn inside([x, _, z]: [f32; 3], [x1, z1, x2, z2]: [f32; 4]) -> bool {
    (x1..=x2).contains(&x) && (z1..=z2).contains(&z)
}

/// Lands in zone 2 inside its nation's own row, not in the other nation's or the nation-0 row (the
/// start lies outside all three).
#[track_caller]
fn in_own_row(change: &cs_bot::proto::ZoneChange, nation: u8) {
    assert_eq!(change.zone, 2);
    let other = area(3 - nation);
    assert!(
        inside(change.position, area(nation)),
        "nation {nation}: {change:?}"
    );
    assert!(!inside(change.position, other) && !inside(change.position, ANY_NATION));
}

/// WLD-097: a player of each nation who dies outside the war zone and whose `respawn_redirect`
/// names it respawns, through a zone change during the open war, inside its own nation's
/// `respawn_points` row of the war zone, not in the other nation's, the nation-0 row or the start.
#[tokio::test]
async fn wld_097_a_redirected_respawn_into_an_open_war_zone_lands_in_each_nations_own_row() {
    let _timed = Timed::start("wld_097_war_arrival_redirect");
    let world = open_war().await;
    for (nation, name) in [(1, "FallenOne"), (2, "FallenTwo")] {
        let (mut bot, entity, _) = traveller(&world, name, nation, GmLevel::Player).await;
        world.zone(CombatTestCommand::Kill(entity)).await;
        bot.respawn_request().unwrap();
        let change = zone_change(&mut bot).await;
        in_own_row(&change, nation);
    }
    world.end().await;
}

/// REF-030 (the capture replay's `zone_change` without a position): the server's arrival hook
/// moves a living character of each nation from zone 1 into the open war zone inside its own
/// nation's row, as a redirected respawn would place it (the same rule, WLD-097).
#[tokio::test]
async fn ref_030_a_replayed_arrival_in_an_open_war_zone_lands_in_each_nations_own_row() {
    let _timed = Timed::start("ref_030_war_arrival_replay");
    let world = open_war().await;
    for (nation, name) in [(1, "ReplayOne"), (2, "ReplayTwo")] {
        let (mut bot, _, id) = traveller(&world, name, nation, GmLevel::Player).await;
        world
            .server()
            .arrive_character_for_test(id, 2, None)
            .await
            .unwrap();
        let change = zone_change(&mut bot).await;
        in_own_row(&change, nation);
    }
    world.end().await;
}

/// GM-002 and ZON-101 (Q-2335): `zone <zone>` moves the caller to the zone's arrival point for
/// its nation, so a GM of each nation entering the open war zone with it lands inside its own
/// nation's row, not in the other nation's, the nation-0 row or the start.
#[tokio::test]
async fn gm_002_the_zone_command_into_an_open_war_zone_lands_in_each_nations_own_row() {
    let _timed = Timed::start("gm_002_war_arrival_zone_command");
    let world = open_war().await;
    for (nation, name) in [(1, "GuideOne"), (2, "GuideTwo")] {
        let (mut bot, _, _) = traveller(&world, name, nation, GmLevel::GameMaster).await;
        bot.gm_command("zone 2").unwrap();
        let change = zone_change(&mut bot).await;
        in_own_row(&change, nation);
    }
    world.end().await;
}

/// GM-002, ZON-101 (Q-2335): a zone with no row for the caller's nation places it in the nation-0
/// row: a nation-2 GM lands there, while a nation-1 GM still lands in its own row.
#[tokio::test]
async fn gm_002_the_zone_command_without_a_row_for_the_nation_lands_in_the_nation_0_row() {
    let _timed = Timed::start("gm_002_war_arrival_zone_nation_0");
    let world = open_war_with(&[(0, ANY_NATION), (1, NATION_ONE)]).await;
    let (mut bot, _, _) = traveller(&world, "GuideAny", 2, GmLevel::GameMaster).await;
    bot.gm_command("zone 2").unwrap();
    let change = zone_change(&mut bot).await;
    assert_eq!(change.zone, 2);
    assert!(inside(change.position, ANY_NATION), "{change:?}");
    let (mut bot, _, _) = traveller(&world, "GuideOwn", 1, GmLevel::GameMaster).await;
    bot.gm_command("zone 2").unwrap();
    let change = zone_change(&mut bot).await;
    assert_eq!(change.zone, 2);
    assert!(inside(change.position, NATION_ONE), "{change:?}");
    world.end().await;
}

/// GM-002, ZON-101 (Q-2335, Q-2110): a zone without any `respawn_points` row places a GM of each
/// nation at the zone's `start`, the last fallback.
#[tokio::test]
async fn gm_002_the_zone_command_into_a_zone_without_rows_lands_at_its_start() {
    let _timed = Timed::start("gm_002_war_arrival_zone_start");
    let world = open_war_with(&[]).await;
    for (nation, name) in [(1, "PlainOne"), (2, "PlainTwo")] {
        let (mut bot, _, _) = traveller(&world, name, nation, GmLevel::GameMaster).await;
        bot.gm_command("zone 2").unwrap();
        let change = zone_change(&mut bot).await;
        let [x, _, z] = change.position;
        assert_eq!((change.zone, [x, z]), (2, ZONE_TWO_START), "nation {nation}");
    }
    world.end().await;
}

/// Event war 9 on zone 2 for both nations, joinable, whose step at 1 s gathers.
const EVENT_WAR: &str = r#"
[[war]]
id = 9
name = "war.gather"
kind = "event"
zones = [2]
nations = [1, 2]
cap = 4
joinable = true
steps = [{at = 1, action = "gather"}]
"#;

/// WAR-080 (Q-2335): the `gather` step moves each joined player of each nation into the war's
/// first zone inside its own nation's `respawn_points` row, as the GM command `zone` places it,
/// not in the other nation's, the nation-0 row or the start.
#[tokio::test]
async fn war_080_gather_lands_each_nations_players_in_their_own_row() {
    let _timed = Timed::start("war_080_gather_arrival");
    let content = Content::new()
        .part("war", EVENT_WAR)
        .file("tables/respawn_points.toml", &rows_table(ALL_ROWS));
    let world = World::start(content).await;
    let opener = world.player(admin("Opener")).await;
    let (mut gm, gm_entity, _) = world.join("Opener", opener).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 9").await;
    assert!(opened.ok, "{opened:?}");
    let mut gathered = Vec::new();
    for (nation, name) in [(1, "GatherOne"), (2, "GatherTwo")] {
        let (mut bot, _, _) = traveller(&world, name, nation, GmLevel::Player).await;
        bot.send(C::EventJoin(p::EventJoin { war: 9, join: true }))
            .unwrap();
        let S::EventJoinResult(result) = next(&mut bot, |m| matches!(m, S::EventJoinResult(_))).await else {
            unreachable!()
        };
        assert_eq!((result.code, result.joined), (p::WkcCode::Ok, true), "{name}");
        gathered.push((nation, bot));
    }
    war_seconds(&world, 1).await;
    for (nation, bot) in &mut gathered {
        let change = zone_change(bot).await;
        in_own_row(&change, *nation);
    }
    world.end().await;
}

/// WAR-080 (Q-2335): a joined player still loading a zone when `gather` runs (its `ZoneChange`
/// sent, its `ZoneReady` not yet) keeps the arrival rule deferred: once its zone is ready it is
/// moved on into the war zone inside its own nation's row, not to the start. Each starts in the
/// war zone and is loading zone 1 (a GM's `zone 1`) when the step comes.
#[tokio::test]
async fn war_080_gather_of_a_loading_player_lands_it_in_its_own_row_once_its_zone_is_ready() {
    let _timed = Timed::start("war_080_gather_arrival_loading");
    let content = Content::new()
        .part("war", EVENT_WAR)
        .file("tables/respawn_points.toml", &rows_table(ALL_ROWS));
    let world = World::start(content).await;
    let opener = world.player(admin("Opener")).await;
    let (mut gm, gm_entity, _) = world.join("Opener", opener).await;
    let (opened, _) = gm_seen(&mut gm, gm_entity, "war open 9").await;
    assert!(opened.ok, "{opened:?}");
    let mut loading = Vec::new();
    for (nation, name) in [(1, "LoaderOne"), (2, "LoaderTwo")] {
        let id = world
            .player(Seed {
                nation,
                zone: 2,
                gm: GmLevel::GameMaster,
                ..Seed::new(name).at(6.0, 4.0)
            })
            .await;
        let (mut bot, _, _) = world.join(name, id).await;
        bot.send(C::EventJoin(p::EventJoin { war: 9, join: true }))
            .unwrap();
        let S::EventJoinResult(result) = next(&mut bot, |m| matches!(m, S::EventJoinResult(_))).await else {
            unreachable!()
        };
        assert_eq!((result.code, result.joined), (p::WkcCode::Ok, true), "{name}");
        bot.gm_command("zone 1").unwrap();
        let change = message(&mut bot, |message| match message {
            S::ZoneChange(change) => Some(change),
            _ => None,
        })
        .await;
        assert_eq!(change.zone, 1, "{name}");
        loading.push((nation, bot));
    }
    war_seconds(&world, 1).await;
    for (nation, bot) in &mut loading {
        bot.zone_ready(1).await.unwrap();
        let change = message_ticked(&world, bot, |message| match message {
            S::ZoneChange(change) => Some(change),
            _ => None,
        })
        .await;
        in_own_row(&change, *nation);
    }
    world.end().await;
}
