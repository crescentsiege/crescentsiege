//! Clan battles on the running server (specs/4A WAR-082, Q-1010): ports of the battle tests of
//! `tests/zone/war_a3.rs`. Storage is seeded through the storage's own writers; zone ticks, the
//! war tick and the clocks move only when a test steps them.

use cs_bot::proto::{self as p, ServerMessage as S};
use cs_formats::zone::{Area, AreaAction, AreaShape};

use super::clans::{Social, seed_clan, seed_gm};
use super::war_arenas::ticking;
use super::*;

/// Battles in zone 2. With `places`, the two sides gather at areas 7 and 8 and the stands are
/// area 9; without, both sides arrive at the zone's start point (Q-1010).
fn content(places: bool) -> Content {
    if !places {
        return Content::new().part("war", "[clan_battle]\nzones=[2]\nmax_seconds=60");
    }
    let areas = [(7, [6.0, 4.0]), (8, [8.0, 4.0]), (9, [10.0, 4.0])]
        .map(|(code, center)| Area {
            code,
            shape: AreaShape::Circle { center, radius: 0.5 },
            action: AreaAction::None,
            colour: 0,
            timing: [0.0; 3],
            keep_effect: false,
            text: String::new(),
        })
        .into();
    Content::new()
        .part(
            "war",
            "[clan_battle]\nzones=[2]\nareas=[7,8]\nstands=9\nmax_seconds=60",
        )
        .areas(areas)
}

/// `from`'s clan challenges the clan of `name` to a battle; the challenge `to` is shown.
async fn challenge(world: &World, from: &Bot, to: &mut Bot, name: &str) -> u32 {
    from.clan_war_declare(p::ClanWarDeclare {
        target: None,
        name: Some(name.into()),
        kind: p::ClanWarKind::Battle,
    })
    .unwrap();
    let S::ClanWarChallenged(view) = ticking(world, to, |m| matches!(m, S::ClanWarChallenged(_))).await
    else {
        unreachable!()
    };
    view.challenge
}

fn accept(bot: &Bot, challenge: u32) {
    bot.clan_war_answer(p::ClanWarAnswer {
        challenge,
        accept: true,
    })
    .unwrap();
}

/// `bot` is moved to `zone` and finishes loading it; where it was placed.
async fn moved(world: &World, bot: &mut Bot, zone: u16) -> [f32; 3] {
    let S::ZoneChange(change) =
        ticking(world, bot, |m| matches!(m, S::ZoneChange(c) if c.zone == zone)).await
    else {
        unreachable!()
    };
    bot.zone_ready(zone).await.unwrap();
    change.position
}

async fn gm_kill(world: &World, gm: &mut Bot, name: &str) {
    gm.gm_command(&format!("kill {name}")).unwrap();
    let S::GmResult(result) = ticking(world, gm, |m| matches!(m, S::GmResult(_))).await else {
        unreachable!()
    };
    assert!(result.ok, "kill {name}: {}", result.text);
}

/// WAR-082 (Q-1010): an accepted battle takes the one arena zone, so a second accepted battle
/// finds it `unavailable`. The members in the challenger's zone gather at their side's area;
/// one who dies goes to the stands and is not respawned there; when one side has nobody left
/// standing the other wins, everyone goes back to the zone they came from, and the arena takes a
/// new battle.
#[tokio::test]
async fn war_082_battle_rechecks_the_arena_and_sends_the_dead_to_the_stands() {
    let _timed = Timed::start("war_082_battle");
    let f = Social::launch(
        content(true),
        &[
            ("Admin", 1, 2),
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carol", 1, 1),
            ("Darryl", 1, 1),
            ("Reserve", 1, 1),
        ],
        |db, ids| {
            seed_gm(db, "Admin", GmLevel::Administrator);
            seed_clan(db, &[ids[1]], "Amber");
            seed_clan(db, &[ids[2], ids[5]], "Birch");
            seed_clan(db, &[ids[3]], "Cedar");
            seed_clan(db, &[ids[4]], "Dogwood");
        },
    )
    .await;
    let (mut gm, _) = f.enter(0).await;
    let (mut a, _) = f.enter(1).await;
    let (mut b, b_entered) = f.enter(2).await;
    let (c, _) = f.enter(3).await;
    let (mut d, _) = f.enter(4).await;
    let (mut reserve, _) = f.enter(5).await;
    let ab = challenge(&f, &a, &mut b, "Bobby").await;
    let cd = challenge(&f, &c, &mut d, "Darryl").await;
    accept(&b, ab);
    ticking(
        &f,
        &mut a,
        |m| matches!(m, S::ClanWarState(state) if state.state == p::ClanWarPhase::Begun),
    )
    .await;
    accept(&d, cd);
    ticking(&f, &mut d, |m| {
        matches!(m, S::SocialResult(result)
            if result.action == p::SocialAction::ClanBattle && result.code == p::SocialCode::Unavailable)
    })
    .await;
    let [x, _, z] = moved(&f, &mut a, 2).await;
    assert_eq!([x, z], [6.0, 4.0]);
    for bot in [&mut b, &mut reserve] {
        let [x, _, z] = moved(&f, bot, 2).await;
        assert_eq!([x, z], [8.0, 4.0]);
    }

    gm_kill(&f, &mut gm, "Bobby").await;
    ticking(
        &f,
        &mut b,
        |m| matches!(m, S::Death(death) if death.id == b_entered.entity),
    )
    .await;
    ticking(
        &f,
        &mut b,
        |m| matches!(m, S::Teleport(point) if point.position[0] == 10.0),
    )
    .await;
    b.respawn_request().unwrap();

    gm_kill(&f, &mut gm, "Reserve").await;
    ticking(&f, &mut a, |m| {
        matches!(m, S::ClanWarState(state)
            if state.state == p::ClanWarPhase::Ended && state.result == Some(p::ClanWarResult::Won))
    })
    .await;
    // The respawn asked for in the stands is never granted before the battle sends Bobby back.
    let back = ticking(&f, &mut b, |m| matches!(m, S::Respawn(_) | S::ZoneChange(_))).await;
    let S::ZoneChange(change) = back else {
        panic!("respawned in the stands: {back:?}")
    };
    assert_eq!(change.zone, 1);
    b.zone_ready(1).await.unwrap();
    for bot in [&mut a, &mut reserve] {
        moved(&f, bot, 1).await;
    }
    assert_ne!(challenge(&f, &c, &mut d, "Darryl").await, cd);
    f.world.harness.shutdown().await.unwrap();
}

/// WAR-082 and Q-1010: without areas and stands a battle still starts, and both clans arrive at
/// the arena zone's start point.
#[tokio::test]
async fn war_082_a_zone_without_areas_gathers_both_clans_at_its_start_point() {
    let _timed = Timed::start("war_082_start_points");
    let f = Social::launch(content(false), &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids| {
        seed_clan(db, &[ids[0]], "Amber");
        seed_clan(db, &[ids[1]], "Birch");
    })
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    let ab = challenge(&f, &a, &mut b, "Bobby").await;
    accept(&b, ab);
    ticking(
        &f,
        &mut a,
        |m| matches!(m, S::ClanWarState(state) if state.state == p::ClanWarPhase::Begun),
    )
    .await;
    let start = moved(&f, &mut a, 2).await;
    assert_eq!(moved(&f, &mut b, 2).await, start);
    f.world.harness.shutdown().await.unwrap();
}
