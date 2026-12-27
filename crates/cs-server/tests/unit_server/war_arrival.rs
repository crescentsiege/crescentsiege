//! Arrivals in a war zone from another zone without a given point, during an open war (WLD-097,
//! REF-030, GM-002): a redirected respawn and the capture replay's arrival land where the zone's
//! own arrival rule puts the character's nation (its `respawn_points` row, else the nation-0
//! row, else the zone's start), while the GM `zone` command lands at the zone's `start` as
//! GM-002 and ZON-101 say. Zone 2 is the war zone; every character starts in zone 1.

use cs_bot::proto::ServerMessage as S;

use super::war_life::{admin, gm_seen};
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

fn content() -> Content {
    let row = |id: u8, nation: u8, [x1, z1, x2, z2]: [f32; 4]| {
        format!("[[row]]\nid = {id}\nzone = 2\nnation = {nation}\narea = [{x1:?}, {z1:?}, {x2:?}, {z2:?}]\n")
    };
    let rows = [
        row(1, 0, ANY_NATION),
        row(2, 1, NATION_ONE),
        row(3, 2, NATION_TWO),
    ]
    .concat();
    Content::new()
        .part("war", WAR)
        .rules(RULES)
        .file("tables/respawn_points.toml", &rows)
}

/// The server on [`content`] with war 7 opened by an administrator.
async fn open_war() -> World {
    let world = World::start(content()).await;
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

/// GM-002 and ZON-101: `zone <zone>` moves the caller to the zone's `start`, so a GM of each
/// nation entering the open war zone with it lands at the start, not in its nation's arrival row
/// (Q-2110: the start serves only this command and the last fallback).
#[tokio::test]
async fn gm_002_the_zone_command_into_an_open_war_zone_lands_at_its_start_for_each_nation() {
    let _timed = Timed::start("gm_002_war_arrival_zone_command");
    let world = open_war().await;
    for (nation, name) in [(1, "GuideOne"), (2, "GuideTwo")] {
        let (mut bot, _, _) = traveller(&world, name, nation, GmLevel::GameMaster).await;
        bot.gm_command("zone 2").unwrap();
        let change = zone_change(&mut bot).await;
        let [x, _, z] = change.position;
        assert_eq!((change.zone, [x, z]), (2, ZONE_TWO_START), "nation {nation}");
        assert!(!inside(change.position, area(nation)));
    }
    world.end().await;
}
