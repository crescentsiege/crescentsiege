//! Duels on the running server (specs/4A WAR-081, CSS-101): ports of the duel tests of
//! `tests/zone/war_wave_b.rs`. Storage is seeded through the storage's own writers; zone ticks,
//! the war tick and the clocks move only when a test steps them, so the answer and fight time
//! limits run out on the test's clock.

use cs_bot::proto::{self as p, ClientMessage as C, ServerMessage as S};
use p::{DuelPhase as Phase, DuelResult, WkcCode as Code};

use super::clans::{Social, block, seed_state};
use super::war_arenas::ticking;
use super::*;

/// Duels from zone 1 in arena zone 2 (hostility row 7, everyone against everyone) at two areas,
/// a 2 s answer time and a 4 s fight; every hit does 100 damage.
fn content() -> Content {
    Content::new()
        .part("quests_party", "")
        .part(
            "war",
            "[duel]\nzones = [1]\narenas = [2]\nsame_zone = true\nareas = [[4,4,4,4],[5,4,5,4]]\n\
             answer_time = 2\nmax_seconds = 4\n",
        )
        .file(
            "tables/hostility.toml",
            "[[row]]\nid=7\nplayers='all'\nnpcs='never'",
        )
        .rules(
            r#"return {
                hit_chance = function() return "normal" end,
                damage = function() return {hp = 100, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
                death_penalty = function() return 3 end,
                kill_points = function(c) return {{player = c.killer.character_id, amount = 25}} end,
                party_level_ok = function() return true end,
            }"#,
        )
}

fn challenge(bot: &Bot, target: &str) {
    bot.send(C::DuelChallenge(p::DuelChallenge {
        target: target.into(),
    }))
    .unwrap();
}

fn answer(bot: &Bot, accept: bool) {
    bot.send(C::DuelAnswer(p::DuelAnswer { accept })).unwrap();
}

/// The next `DuelState` `bot` is sent is `(phase, code, result)`.
#[track_caller]
fn duel_reply<'a>(
    world: &'a World,
    bot: &'a mut Bot,
    phase: Phase,
    code: Code,
    result: Option<DuelResult>,
) -> impl std::future::Future<Output = ()> + 'a {
    let caller = std::panic::Location::caller();
    async move {
        let S::DuelState(reply) = ticking(world, bot, |m| matches!(m, S::DuelState(_))).await else {
            unreachable!()
        };
        assert_eq!(
            (reply.state, reply.code, reply.result),
            (phase, code, result),
            "at {caller}"
        );
    }
}

/// The fight starts for `bot`: `Fighting`, and the move to arena zone 2 with its hostility row.
async fn duel_load(world: &World, bot: &mut Bot) {
    let (mut fighting, mut changed) = (false, false);
    while !(fighting && changed) {
        match ticking(world, bot, |m| matches!(m, S::DuelState(_) | S::ZoneChange(_))).await {
            S::DuelState(reply) => {
                assert_eq!((reply.state, reply.code), (Phase::Fighting, Code::Ok));
                fighting = true;
            }
            S::ZoneChange(change) => {
                assert_eq!(change.zone, 2);
                changed = true;
            }
            _ => unreachable!(),
        }
    }
    let entered = bot.zone_ready(2).await.unwrap();
    assert_eq!(entered.rules.and_then(|rules| rules.hostility), Some(7));
}

async fn back_home(world: &World, bot: &mut Bot) {
    ticking(
        world,
        bot,
        |m| matches!(m, S::ZoneChange(change) if change.zone == 1),
    )
    .await;
    bot.zone_ready(1).await.unwrap();
}

/// A challenge from `from` to `to` that `to` sees.
async fn challenged(world: &World, from: &mut Bot, to: &mut Bot, name: &str) {
    challenge(from, name);
    duel_reply(world, from, Phase::Waiting, Code::Ok, None).await;
    duel_reply(world, to, Phase::Challenged, Code::Ok, None).await;
}

/// WAR-081: a dead challenger or target is refused `dead`, a missing one `not_found`, an answer
/// with nothing to answer `nothing`, a party member `in_party`, a target already challenged
/// `busy`. A refusal reaches both sides as `declined` and `cancelled`, and an unanswered
/// challenge is cancelled after the answer time. An accepted duel moves both to the arena,
/// where a challenge is `wrong_zone` and the fighters are `busy` to others. A death decides it
/// without the death penalty or any kill points, and both go back; the fight time running out is a
/// draw; a fighter who disconnects loses and comes back in the duel zone healed.
#[tokio::test]
async fn war_081_duel_refusals_fight_draw_and_disconnect() {
    let _timed = Timed::start("war_081_duel");
    let f = Social::launch(
        content(),
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Cecil", 1, 1),
            ("Doris", 1, 1),
            ("Ghost", 1, 1),
        ],
        |db, ids| {
            for (&id, hp) in ids.iter().zip([100, 1, 100, 100, 0]) {
                seed_state(db, id, |state| {
                    state.hp = hp;
                    state.experience = 3;
                    state.standing.points = 4;
                });
            }
        },
    )
    .await;
    let (mut alice, _) = f.enter(0).await;
    let (mut bobby, target) = f.enter(1).await;
    let (mut cecil, _) = f.enter(2).await;
    let (mut doris, _) = f.enter(3).await;
    let (mut ghost, _) = f.enter(4).await;

    challenge(&ghost, "Alice");
    duel_reply(&f, &mut ghost, Phase::None, Code::Dead, None).await;
    answer(&ghost, true);
    duel_reply(&f, &mut ghost, Phase::None, Code::Dead, None).await;
    challenge(&alice, "Ghost");
    duel_reply(&f, &mut alice, Phase::None, Code::Dead, None).await;
    challenge(&alice, "Missing");
    duel_reply(&f, &mut alice, Phase::None, Code::NotFound, None).await;
    answer(&alice, true);
    duel_reply(&f, &mut alice, Phase::None, Code::Nothing, None).await;

    alice
        .party_invite(p::PartyInvite { name: "Cecil".into() })
        .unwrap();
    let S::PartyInvited(invitation) = ticking(&f, &mut cecil, |m| matches!(m, S::PartyInvited(_))).await
    else {
        unreachable!()
    };
    cecil
        .party_answer(p::PartyAnswer {
            from: invitation.from,
            accept: true,
            blocked: false,
        })
        .unwrap();
    ticking(
        &f,
        &mut alice,
        |m| matches!(m, S::PartyMember(member) if member.member.name == "Cecil"),
    )
    .await;
    challenge(&alice, "Bobby");
    duel_reply(&f, &mut alice, Phase::None, Code::InParty, None).await;
    cecil.party_leave().unwrap();
    ticking(&f, &mut alice, |m| matches!(m, S::PartyDisbanded(_))).await;

    challenged(&f, &mut alice, &mut bobby, "Bobby").await;
    challenge(&cecil, "Bobby");
    duel_reply(&f, &mut cecil, Phase::None, Code::Busy, None).await;
    answer(&bobby, false);
    duel_reply(&f, &mut alice, Phase::None, Code::Declined, None).await;
    duel_reply(&f, &mut bobby, Phase::None, Code::Cancelled, None).await;
    // Unanswered: cancelled for both once the answer time has passed.
    challenged(&f, &mut alice, &mut bobby, "Bobby").await;
    duel_reply(&f, &mut alice, Phase::None, Code::Cancelled, None).await;
    duel_reply(&f, &mut bobby, Phase::None, Code::Cancelled, None).await;

    challenged(&f, &mut alice, &mut bobby, "Bobby").await;
    answer(&bobby, true);
    duel_load(&f, &mut alice).await;
    duel_load(&f, &mut bobby).await;
    challenge(&cecil, "Bobby");
    duel_reply(&f, &mut cecil, Phase::None, Code::WrongZone, None).await;
    challenged(&f, &mut cecil, &mut doris, "Doris").await;
    answer(&doris, true);
    duel_reply(&f, &mut cecil, Phase::None, Code::Busy, None).await;
    duel_reply(&f, &mut doris, Phase::None, Code::Busy, None).await;

    alice.attack_start(target.entity).unwrap();
    ticking(
        &f,
        &mut bobby,
        |m| matches!(m, S::Death(death) if death.id == target.entity),
    )
    .await;
    duel_reply(&f, &mut alice, Phase::None, Code::Ok, Some(DuelResult::Won)).await;
    duel_reply(&f, &mut bobby, Phase::None, Code::Ok, Some(DuelResult::Lost)).await;
    back_home(&f, &mut alice).await;
    back_home(&f, &mut bobby).await;
    let stored = |index: usize| {
        let storage = f.harness.storage();
        let id = f.ids[index];
        async move { storage.load_character(id).unwrap().await.unwrap().unwrap().state }
    };
    let bobby_state = stored(1).await;
    assert_eq!((bobby_state.experience, bobby_state.standing.points), (3, 4));
    assert!(bobby_state.hp > 1);
    assert_eq!(stored(0).await.standing.points, 4);

    // The fight time runs out: a draw.
    challenged(&f, &mut alice, &mut bobby, "Bobby").await;
    answer(&bobby, true);
    duel_load(&f, &mut alice).await;
    duel_load(&f, &mut bobby).await;
    duel_reply(&f, &mut alice, Phase::None, Code::Ok, Some(DuelResult::Draw)).await;
    duel_reply(&f, &mut bobby, Phase::None, Code::Ok, Some(DuelResult::Draw)).await;
    back_home(&f, &mut alice).await;
    back_home(&f, &mut bobby).await;

    // A fighter who disconnects loses, and enters again in the duel zone, healed.
    challenged(&f, &mut alice, &mut bobby, "Bobby").await;
    answer(&bobby, true);
    duel_load(&f, &mut alice).await;
    duel_load(&f, &mut bobby).await;
    drop(bobby);
    duel_reply(&f, &mut alice, Phase::None, Code::Ok, Some(DuelResult::Won)).await;
    back_home(&f, &mut alice).await;
    let (_bobby, entered) = f.enter(1).await;
    assert_eq!(entered.zone, 1);
    assert_eq!(entered.self_state.hp, entered.self_state.hp_max);
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-101 (Q-1241): a duel challenge to a character who blocks the challenger is declined at
/// once without asking; the blocker's next duel message is another player's ordinary challenge.
#[tokio::test]
async fn css_101_a_blocked_duel_challenge_is_declined_without_asking() {
    let _timed = Timed::start("css_101_duel_block");
    let f = Social::launch(
        content(),
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Cecil", 1, 1)],
        |db, ids| block(db, ids[1], ids[0]),
    )
    .await;
    let (mut alice, _) = f.enter(0).await;
    let (mut bobby, _) = f.enter(1).await;
    let (mut cecil, _) = f.enter(2).await;
    challenge(&alice, "Bobby");
    duel_reply(&f, &mut alice, Phase::None, Code::Declined, None).await;
    challenge(&cecil, "Bobby");
    duel_reply(&f, &mut cecil, Phase::Waiting, Code::Ok, None).await;
    let S::DuelState(asked) = ticking(&f, &mut bobby, |m| matches!(m, S::DuelState(_))).await else {
        unreachable!()
    };
    assert_eq!(
        (asked.state, asked.other.as_deref()),
        (Phase::Challenged, Some("Cecil"))
    );
    f.world.harness.shutdown().await.unwrap();
}

/// WAR-081, ARCH-091: a fighter who disconnects during the fight is stored where it fought; when
/// it is next selected it comes back to the duel zone, healed, and that state is saved before
/// `EnterWorld` answers the selection.
#[tokio::test]
async fn war_081_a_fighter_who_disconnected_is_saved_back_and_healed_at_selection() {
    let _timed = Timed::start("war_081_duel_return_save");
    let f = Social::launch(content(), &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids| {
        seed_state(db, ids[1], |state| state.hp = 40);
    })
    .await;
    let (mut alice, _) = f.enter(0).await;
    let (mut bobby, _) = f.enter(1).await;
    challenged(&f, &mut alice, &mut bobby, "Bobby").await;
    answer(&bobby, true);
    duel_load(&f, &mut alice).await;
    duel_load(&f, &mut bobby).await;
    drop(bobby);
    duel_reply(&f, &mut alice, Phase::None, Code::Ok, Some(DuelResult::Won)).await;
    let bobby = f.ids[1];
    let mut bobby_bot = f.relogged("Bobby").await;
    // Its last save was in the arena.
    assert_eq!(f.saved(bobby).await.zone, 2);
    let entered = bobby_bot.select_character(bobby.0).await.unwrap();
    assert_eq!(entered.zone, 1);
    let saved = f.saved(bobby).await;
    assert_eq!(saved.zone, 1);
    assert_eq!(saved.hp, entered.self_state.hp_max);
    assert!(saved.hp > 40);
    f.world.harness.shutdown().await.unwrap();
}

/// The duel rules of [`content`], for the castle content of `war_siege` (arena zone 2, the keep,
/// with that content's hostility row 3).
const KEEP_DUEL: &str = "[duel]\nzones = [1]\narenas = [2]\nsame_zone = true\nhostility = 3\n\
                         areas = [[24,24,24,24],[25,24,25,24]]\nanswer_time = 2\nmax_seconds = 4\n";

/// The `(hp, mp)` of the character `entity` in zone `zone`.
async fn vitals(f: &Social, zone: u16, entity: EntityId) -> (u32, u32) {
    let reply = timeout(
        WATCHDOG,
        f.server()
            .test_combat(WORLD, zone, CombatTestCommand::PlayerVitals(entity)),
    )
    .await
    .expect("the zone did not answer")
    .expect("no such player in the zone");
    match reply {
        CombatTestReply::PlayerVitals { hp, mp, .. } => (hp, mp),
        other => panic!("{other:?}"),
    }
}

/// WAR-081 with WAR-103 (Q-2410): a returning duelist's hp and mp are refilled only once the
/// return's checks have passed. Bobby (40 hp, 5 mp, no regeneration) fights Alice in the keep and
/// summons its familiar there; the fight time runs out with the familiar's record failing, so
/// Bobby's return is refused (`FamiliarSave`): Alice goes back, Bobby stays in the arena with its
/// 40 hp and 5 mp. With the record writable the next try takes Bobby back, refilled.
#[tokio::test]
async fn war_081_q2410_a_refused_duel_return_keeps_hp_and_mp_and_a_return_refills() {
    use super::war_siege::{
        ALLOW_HARE, REFUSE_HARE, duel_keeper_content, execute, keeper_state, summon_hare,
    };

    let _timed = Timed::start("war_081_q2410_return_refill");
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("cs.db");
    let f = Social::launch_on_file(
        duel_keeper_content(KEEP_DUEL),
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |db, ids| {
            keeper_state(db, ids[1], 100);
            seed_state(db, ids[1], |state| {
                state.hp = 40;
                state.mp = 5;
            });
        },
        |config| config.limits.rate_war_burst = 64,
        &db,
    )
    .await;
    let (mut alice, _) = f.enter(0).await;
    let (mut bobby, entered) = f.enter(1).await;
    challenged(&f, &mut alice, &mut bobby, "Bobby").await;
    answer(&bobby, true);
    for bot in [&mut alice, &mut bobby] {
        ticking(
            &f,
            bot,
            |m| matches!(m, S::ZoneChange(change) if change.zone == 2),
        )
        .await;
        bot.zone_ready(2).await.unwrap();
    }
    summon_hare(&mut bobby).await;
    assert_eq!(vitals(&f, 2, entered.entity).await, (40, 5));
    execute(&db, REFUSE_HARE);
    duel_reply(&f, &mut alice, Phase::None, Code::Ok, Some(DuelResult::Draw)).await;
    duel_reply(&f, &mut bobby, Phase::None, Code::Ok, Some(DuelResult::Draw)).await;
    back_home(&f, &mut alice).await;
    // Alice's return has been made; Bobby's, tried at the same war tick, was refused.
    f.world.war_tick().await.unwrap();
    assert_eq!(vitals(&f, 2, entered.entity).await, (40, 5));
    execute(&db, ALLOW_HARE);
    back_home(&f, &mut bobby).await;
    let (hp, mp) = vitals(&f, 1, entered.entity).await;
    assert!(hp > 40 && mp > 5, "{hp} {mp}");
    f.world.harness.shutdown().await.unwrap();
}

/// The war clock's start in the tests of duels that only move.
const MOVE_START: i64 = 1_000_000;

/// Duels that only move (Q-2490) from zones 1 and 2 to arena zone 2. The arena's middle (area 11, a
/// circle of 3 m about (16, 16)) is a safe area: its row lets nobody strike anyone. Its ring (area
/// 12, 2 m about (24, 16)) lets everyone strike everyone. The two duel areas are points in the
/// middle, 1 m apart. Trades need no wait between asks; every hit does 100 damage.
fn moving_content() -> Content {
    let areas = [(11, [16.0, 16.0], 3.0), (12, [24.0, 16.0], 2.0)]
        .map(|(code, center, radius)| cs_formats::zone::Area {
            code,
            shape: cs_formats::zone::AreaShape::Circle { center, radius },
            action: cs_formats::zone::AreaAction::None,
            colour: 0,
            timing: [0.0; 3],
            keep_effect: false,
            text: String::new(),
        })
        .into();
    Content::new()
        .part("quests_party", "")
        .part(
            "war",
            "[duel]\nmode = 'move'\nzones = [1, 2]\narenas = [2]\nsame_zone = true\n\
             areas = [[15.5,16,15.5,16],[16.5,16,16.5,16]]\nanswer_time = 2\n",
        )
        .part("items", "[trade]\nask_interval = 0.0\nanswer_timeout = 30.0\n")
        .file(
            "tables/hostility_areas.toml",
            "[[row]]\ncode=11\nplayers='never'\nnpcs='never'\n[[row]]\ncode=12\nplayers='all'\nnpcs='never'",
        )
        .rules(
            r#"return {
                hit_chance = function() return "normal" end,
                damage = function() return {hp = 100, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
                party_level_ok = function() return true end,
                regen = function() return {hp = 0, mp = 0} end,
            }"#,
        )
        .areas(areas)
}

/// `bot` gets `DuelState { none, ok }` without a result and is moved to arena zone 2 at `[x, z]`,
/// in either order; it finishes loading the zone.
async fn moved_by_duel(world: &World, bot: &mut Bot, [x, z]: [f32; 2]) {
    let (mut told, mut changed) = (false, false);
    while !(told && changed) {
        match ticking(world, bot, |m| matches!(m, S::DuelState(_) | S::ZoneChange(_))).await {
            S::DuelState(reply) => {
                assert_eq!(
                    (reply.state, reply.code, reply.result),
                    (Phase::None, Code::Ok, None)
                );
                told = true;
            }
            S::ZoneChange(change) => {
                assert_eq!(change.zone, 2);
                assert_eq!([change.position[0], change.position[2]], [x, z]);
                changed = true;
            }
            _ => unreachable!(),
        }
    }
    bot.zone_ready(2).await.unwrap();
}

/// `gm` places `name`'s character (whose bot is `bot`) where `gm` stands in the ring, (24, 16).
async fn summoned_to_ring(world: &World, gm: &mut Bot, bot: &mut Bot, name: &str) {
    gm.gm_command(&format!("summon {name}")).unwrap();
    let arrived = ticking(world, bot, |m| matches!(m, S::Teleport(_) | S::ZoneChange(_))).await;
    match arrived {
        S::Teleport(point) => assert_eq!([point.position[0], point.position[2]], [24.0, 16.0]),
        other => panic!("{name} was not placed in the ring: {other:?}"),
    }
}

/// WAR-081 (Q-2490, T-WAR-10): with `duel.mode = move`, two pairs accept at once and all four arrive
/// at their `duel.areas` points with `DuelState { none, ok }`; nothing else of the duels is kept.
/// One of them, already in the arena zone, is `busy` to a new challenge, as is a trader. A strike in
/// the safe middle is refused, as the zone's area row says, and one in the ring lands and kills, a
/// death like any other: no duel result, nobody is moved back, refilled or told anything when 300 s
/// have passed.
#[tokio::test]
async fn war_081_q_2490_duels_that_only_move_fight_by_the_zones_own_areas() {
    let _timed = Timed::start("war_081_q_2490_move");
    let mut clock = None;
    let f = Social::launch_with(
        moving_content(),
        &[
            ("Admin", 1, 1),
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Cecil", 1, 1),
            ("Doris", 1, 1),
            ("Ethan", 1, 1),
            ("Fiona", 1, 1),
        ],
        |db, ids| {
            super::clans::seed_gm(db, "Admin", GmLevel::Administrator);
            for &id in ids {
                seed_state(db, id, |state| state.hp = 100);
            }
        },
        |config| clock = Some(config.war.set_clock_for_test(MOVE_START)),
    )
    .await;
    let clock = clock.unwrap();
    let (mut gm, _) = f.enter(0).await;
    let (mut alice, _) = f.enter(1).await;
    let (mut bobby, target) = f.enter(2).await;
    let (mut cecil, _) = f.enter(3).await;
    let (mut doris, _) = f.enter(4).await;
    let (mut ethan, _) = f.enter(5).await;
    let (mut fiona, fiona_entered) = f.enter(6).await;

    // Two pairs open their challenges and accept at once: never `busy` for the place.
    challenged(&f, &mut alice, &mut bobby, "Bobby").await;
    challenged(&f, &mut cecil, &mut doris, "Doris").await;
    answer(&bobby, true);
    answer(&doris, true);
    for (bot, point) in [
        (&mut alice, [15.5, 16.0]),
        (&mut bobby, [16.5, 16.0]),
        (&mut cecil, [15.5, 16.0]),
        (&mut doris, [16.5, 16.0]),
    ] {
        moved_by_duel(&f, bot, point).await;
    }
    // Nothing is kept: the challenges are over, and an answer has nothing to answer.
    answer(&bobby, true);
    duel_reply(&f, &mut bobby, Phase::None, Code::Nothing, None).await;
    // In a zone of `duel.arenas`: busy, either way.
    challenge(&alice, "Cecil");
    duel_reply(&f, &mut alice, Phase::None, Code::Busy, None).await;
    // A trader is busy, as challenger or as target.
    ethan.ask_trade(fiona_entered.entity).unwrap();
    ticking(&f, &mut fiona, |m| matches!(m, S::TradeAsked(_))).await;
    fiona.answer_trade(true).unwrap();
    ticking(
        &f,
        &mut ethan,
        |m| matches!(m, S::TradeState(state) if state.state == p::TradePhase::Open),
    )
    .await;
    challenge(&ethan, "Admin");
    duel_reply(&f, &mut ethan, Phase::None, Code::Busy, None).await;
    challenge(&gm, "Fiona");
    duel_reply(&f, &mut gm, Phase::None, Code::Busy, None).await;

    // The middle is safe: Alice's strikes at Bobby are refused there.
    let before = vitals(&f, 2, target.entity).await;
    alice.attack_start(target.entity).unwrap();
    f.tick_zone(WORLD, 2, 20).await.unwrap();
    assert_eq!(
        vitals(&f, 2, target.entity).await,
        before,
        "a strike landed in the safe middle"
    );
    alice.attack_stop().unwrap();

    // In the ring the zone's area lets them strike each other: Bobby dies there.
    gm.gm_command("goto 2 24 16").unwrap();
    ticking(
        &f,
        &mut gm,
        |m| matches!(m, S::ZoneChange(change) if change.zone == 2),
    )
    .await;
    gm.zone_ready(2).await.unwrap();
    summoned_to_ring(&f, &mut gm, &mut alice, "Alice").await;
    summoned_to_ring(&f, &mut gm, &mut bobby, "Bobby").await;
    alice.attack_start(target.entity).unwrap();
    ticking(
        &f,
        &mut bobby,
        |m| matches!(m, S::Death(death) if death.id == target.entity),
    )
    .await;

    // A death like any other: no result, and nothing when the old 300 s have passed.
    clock.set(MOVE_START + 301);
    f.war_tick().await.unwrap();
    f.tick_zone(WORLD, 2, 10).await.unwrap();
    for bot in [&mut alice, &mut bobby] {
        let seen = session_barrier(bot).await;
        assert!(
            !seen
                .iter()
                .any(|m| matches!(m, S::DuelState(_) | S::ZoneChange(_) | S::Respawn(_))),
            "{seen:?}"
        );
    }
    assert_eq!(
        vitals(&f, 2, target.entity).await.0,
        0,
        "the dead duelist was refilled"
    );
    f.world.harness.shutdown().await.unwrap();
}
