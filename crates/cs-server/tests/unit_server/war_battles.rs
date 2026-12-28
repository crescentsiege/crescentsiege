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

/// WAR-082: with `clan_battle.gather` at its default (`challenger_zone`) only the members in the
/// challengers' zone gather at their side's area; a member of the challenged clan who is already
/// in another zone (here the arena zone itself) is not moved.
#[tokio::test]
async fn war_082_by_default_only_members_in_the_challengers_zone_gather() {
    let _timed = Timed::start("war_082_gather_default");
    let f = Social::launch(
        content(true),
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Bert", 1, 2)],
        |db, ids| {
            seed_clan(db, &[ids[0]], "Amber");
            seed_clan(db, &[ids[1], ids[2]], "Birch");
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    let (mut bert, _) = f.enter(2).await;
    let ab = challenge(&f, &a, &mut b, "Bobby").await;
    accept(&b, ab);
    ticking(
        &f,
        &mut a,
        |m| matches!(m, S::ClanWarState(state) if state.state == p::ClanWarPhase::Begun),
    )
    .await;
    let [x, _, z] = moved(&f, &mut a, 2).await;
    assert_eq!([x, z], [6.0, 4.0]);
    let [x, _, z] = moved(&f, &mut b, 2).await;
    assert_eq!([x, z], [8.0, 4.0]);
    stayed(&mut bert).await;
    f.world.harness.shutdown().await.unwrap();
}

/// Clan battles that only move (Q-2490, Q-2508) in zone 2, which has no `[[area]]`. With `places`, the
/// challenging member goes to the point (6, 4), the accepting one to (8, 4) and the other idle members
/// to (10, 4), each a `clan_battle.places` or `.members_place` rectangle of size 0; without, the two go
/// to the zone's start points and nobody else moves. Parties and trades are on.
fn moving_content(places: bool) -> Content {
    let places = if places {
        "places=[[6,4,6,4],[8,4,8,4]]\nmembers_place=[10,4,10,4]\n"
    } else {
        ""
    };
    Content::new()
        .part("quests_party", "")
        .part(
            "war",
            &format!("[clan_battle]\nmode = 'move'\nzones=[2]\nmax_seconds=60\n{places}"),
        )
        .part("items", "[trade]\nask_interval = 0.0\nanswer_timeout = 30.0\n")
        .rules("return { party_level_ok = function() return true end }")
}

/// Nothing `bot` was sent up to a session round trip moved it.
async fn stayed(bot: &mut Bot) {
    let seen = session_barrier(bot).await;
    assert!(
        !seen
            .iter()
            .any(|m| matches!(m, S::ZoneChange(_) | S::Teleport(_))),
        "{seen:?}"
    );
}

/// WAR-082 (Q-2490, Q-2508, T-WAR-10): with `clan_battle.mode = move`, two clan challenges accepted at
/// once both start (never `unavailable` for the place). Each challenging member goes to the first of
/// `clan_battle.places`, each accepting one to the second, both get `ClanWarState { begun }` and nobody
/// else does; the idle members of both clans in the challenger's zone go to `clan_battle.members_place`,
/// and one in a party, one trading and one in another zone stay where they are. No area names any of
/// the three points. Nothing is recorded: the same clans can challenge each other again at once.
#[tokio::test]
async fn war_082_q_2490_clan_battles_that_only_move_bring_the_idle_members() {
    let _timed = Timed::start("war_082_q_2490_move");
    let f = Social::launch(
        moving_content(true),
        &[
            ("Alice", 1, 1),
            ("Abel", 1, 1),
            ("Anna", 1, 1),
            ("Bobby", 1, 1),
            ("Bella", 1, 1),
            ("Boris", 1, 1),
            ("Bert", 1, 2),
            ("Carol", 1, 1),
            ("Darryl", 1, 1),
            ("Ollie", 1, 1),
            ("Tess", 1, 1),
        ],
        |db, ids| {
            seed_clan(db, &[ids[0], ids[1], ids[2]], "Amber");
            seed_clan(db, &[ids[3], ids[4], ids[5], ids[6]], "Birch");
            seed_clan(db, &[ids[7]], "Cedar");
            seed_clan(db, &[ids[8]], "Dogwood");
        },
    )
    .await;
    let mut bots = Vec::new();
    for index in 0..11 {
        bots.push(f.enter(index).await);
    }
    let [
        (mut alice, _),
        (mut abel, _),
        (mut anna, _),
        (mut bobby, _),
        (mut bella, _),
        (mut boris, _),
        (mut bert, _),
        (mut carol, _),
        (mut darryl, _),
        (mut ollie, _),
        (mut tess, tess_entered),
    ]: [(Bot, _); 11] = bots.try_into().unwrap_or_else(|_| unreachable!());

    // Anna is in a party, Boris trades.
    anna.party_invite(p::PartyInvite { name: "Ollie".into() })
        .unwrap();
    let S::PartyInvited(invitation) = ticking(&f, &mut ollie, |m| matches!(m, S::PartyInvited(_))).await
    else {
        unreachable!()
    };
    ollie
        .party_answer(p::PartyAnswer {
            from: invitation.from,
            accept: true,
            blocked: false,
        })
        .unwrap();
    ticking(
        &f,
        &mut anna,
        |m| matches!(m, S::PartyMember(member) if member.member.name == "Ollie"),
    )
    .await;
    boris.ask_trade(tess_entered.entity).unwrap();
    ticking(&f, &mut tess, |m| matches!(m, S::TradeAsked(_))).await;
    tess.answer_trade(true).unwrap();
    ticking(
        &f,
        &mut boris,
        |m| matches!(m, S::TradeState(state) if state.state == p::TradePhase::Open),
    )
    .await;

    let ab = challenge(&f, &alice, &mut bobby, "Bobby").await;
    let cd = challenge(&f, &carol, &mut darryl, "Darryl").await;
    accept(&bobby, ab);
    accept(&darryl, cd);
    for bot in [&mut alice, &mut bobby, &mut carol, &mut darryl] {
        ticking(
            &f,
            bot,
            |m| matches!(m, S::ClanWarState(state) if state.state == p::ClanWarPhase::Begun),
        )
        .await;
    }
    for (bot, point) in [
        (&mut alice, [6.0, 4.0]),
        (&mut bobby, [8.0, 4.0]),
        (&mut carol, [6.0, 4.0]),
        (&mut darryl, [8.0, 4.0]),
        (&mut abel, [10.0, 4.0]),
        (&mut bella, [10.0, 4.0]),
    ] {
        let [x, _, z] = moved(&f, bot, 2).await;
        assert_eq!([x, z], point);
    }
    for bot in [&mut anna, &mut boris, &mut bert] {
        stayed(bot).await;
    }
    // Only the two were told; no member is in a battle.
    for bot in [&mut abel, &mut bella, &mut anna, &mut bert] {
        let seen = session_barrier(bot).await;
        assert!(!seen.iter().any(|m| matches!(m, S::ClanWarState(_))), "{seen:?}");
    }
    // No record, no relation: the same clans may challenge each other again.
    assert_ne!(challenge(&f, &alice, &mut bobby, "Bobby").await, ab);
    f.world.harness.shutdown().await.unwrap();
}

/// WAR-082 (Q-2508): a clan battle that only moves without `clan_battle.places` brings the two to the
/// zone's start points, as `fight` does, and without `clan_battle.members_place` no other member moves.
#[tokio::test]
async fn war_082_q_2508_without_places_the_two_arrive_at_the_start_points_and_nobody_else_moves() {
    let _timed = Timed::start("war_082_q_2508_start_points");
    let f = Social::launch(
        moving_content(false),
        &[("Alice", 1, 1), ("Abel", 1, 1), ("Bobby", 1, 1), ("Bella", 1, 1)],
        |db, ids| {
            seed_clan(db, &[ids[0], ids[1]], "Amber");
            seed_clan(db, &[ids[2], ids[3]], "Birch");
        },
    )
    .await;
    let (mut alice, _) = f.enter(0).await;
    let (mut abel, _) = f.enter(1).await;
    let (mut bobby, _) = f.enter(2).await;
    let (mut bella, _) = f.enter(3).await;
    let ab = challenge(&f, &alice, &mut bobby, "Bobby").await;
    accept(&bobby, ab);
    for bot in [&mut alice, &mut bobby] {
        ticking(
            &f,
            bot,
            |m| matches!(m, S::ClanWarState(state) if state.state == p::ClanWarPhase::Begun),
        )
        .await;
    }
    let start = moved(&f, &mut alice, 2).await;
    assert_eq!(moved(&f, &mut bobby, 2).await, start);
    for bot in [&mut abel, &mut bella] {
        stayed(bot).await;
    }
    f.world.harness.shutdown().await.unwrap();
}

/// WAR-082 (Q-2490, Q-2508): of the other members in the challenger's zone, one who is dead and one
/// with an open duel challenge stay where they are; an idle one still goes to
/// `clan_battle.members_place`.
#[tokio::test]
async fn war_082_q_2490_a_dead_member_and_one_with_an_open_duel_challenge_stay() {
    let _timed = Timed::start("war_082_q_2490_dead_and_challenging");
    let f = Social::launch(
        moving_content(true),
        &[
            ("Admin", 1, 1),
            ("Alice", 1, 1),
            ("Abel", 1, 1),
            ("Bobby", 1, 1),
            ("Bella", 1, 1),
            ("Bert", 1, 1),
            ("Carol", 1, 1),
        ],
        |db, ids| {
            seed_gm(db, "Admin", GmLevel::Administrator);
            seed_clan(db, &[ids[1], ids[2]], "Amber");
            seed_clan(db, &[ids[3], ids[4], ids[5]], "Birch");
        },
    )
    .await;
    let (mut gm, _) = f.enter(0).await;
    let (mut alice, _) = f.enter(1).await;
    let (mut abel, _) = f.enter(2).await;
    let (mut bobby, _) = f.enter(3).await;
    let (mut bella, _) = f.enter(4).await;
    let (mut bert, _) = f.enter(5).await;
    let (mut carol, _) = f.enter(6).await;
    gm_kill(&f, &mut gm, "Abel").await;
    bella
        .send(p::ClientMessage::DuelChallenge(p::DuelChallenge {
            target: "Carol".into(),
        }))
        .unwrap();
    ticking(
        &f,
        &mut carol,
        |m| matches!(m, S::DuelState(state) if state.state == p::DuelPhase::Challenged),
    )
    .await;
    let ab = challenge(&f, &alice, &mut bobby, "Bobby").await;
    accept(&bobby, ab);
    for (bot, point) in [
        (&mut alice, [6.0, 4.0]),
        (&mut bobby, [8.0, 4.0]),
        (&mut bert, [10.0, 4.0]),
    ] {
        let [x, _, z] = moved(&f, bot, 2).await;
        assert_eq!([x, z], point);
    }
    for bot in [&mut abel, &mut bella] {
        stayed(bot).await;
    }
    f.world.harness.shutdown().await.unwrap();
}
