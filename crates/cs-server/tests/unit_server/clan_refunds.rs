//! specs/49 CSS-061 and CSS-042 refunds on the running server (TST-007, TST-040) for every counter
//! `clans.points_counter` can name: a stat registered in `tables/stats.toml` and the war spec's
//! national points (WAR-074). The clans are built through requests; the zones tick while a test
//! waits for a reply.

use cs_bot::proto::{
    ClanCreate, ClanDonate, ClanEventKind, ClanInvite, ClanInviteAnswer, ClanRemove, SelfStats, SocialAction,
    SocialCode, SocialResult,
};
use cs_storage::world::{WorldRequest, WorldResponse};
use cs_storage::{StatValue, WarStanding, clans as db_clans};

use super::*;

/// The stat `clans.points_counter` names in the stat-counter tests.
const CREDIT: u16 = 31;

const REFUND_ALL: &str =
    "return { clan_leave_refund = function(character, clan, donated) return donated end }";

/// Clan points on the stat `clan_credit`, every donation refunded, and `clans` extra keys.
fn credit_content(clans: &str) -> Content {
    Content::new()
        .part(
            "social",
            &format!(
                "[clans]\npoints_counter='clan_credit'\ndonate_interval=0\n{clans}\n\
                 [clans.name]\nchars='ascii_alnum'\n"
            ),
        )
        .file("tables/stats.toml", "[[row]]\nid=31\nkey='clan_credit'")
        .file("profile/rules/clan_points.luau", REFUND_ALL)
}

/// Clan points on the war spec's national points (WAR-042: 10 to 65), every donation refunded.
fn national_content() -> Content {
    Content::new()
        .part(
            "social",
            "[clans]\npoints_counter='war_credit'\ndonate_interval=0\n[clans.name]\nchars='ascii_alnum'\n",
        )
        .part(
            "war",
            "[points]\nstat = \"war_credit\"\nmin = 10\nmax = 65\nmonth_reset = false\n",
        )
        .file(
            "tables/stats.toml",
            "[[row]]\nid=31\nkey='war_credit'\n[[row]]\nid=32\nkey='national_points_month'",
        )
        .file("profile/rules/clan_points.luau", REFUND_ALL)
}

/// A player (an account named as its one character) at x, with `credit` on stat 31 and `national`
/// national points.
async fn member(world: &World, name: &str, x: f32, credit: i32, national: i64) -> CharId {
    let account = world.account(name, GmLevel::Player).await;
    let id = world
        .storage()
        .create_character(NewCharacter {
            account_id: account,
            world: WORLD,
            slot: 0,
            name: name.to_owned(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: vec![],
            state: CharacterState {
                zone: 1,
                position: [x, 0.0, 4.0],
                hp: 100,
                mp: 50,
                stats: vec![StatValue {
                    id: CREDIT,
                    value: credit,
                }],
                ..CharacterState::default()
            },
        })
        .unwrap()
        .await
        .unwrap()
        .id;
    // A new character starts without national points; they are saved with the state.
    let mut state = world.saved(id).await;
    state.standing = WarStanding {
        points: national,
        ..WarStanding::default()
    };
    world
        .storage()
        .save_character_state(id, state)
        .unwrap()
        .await
        .unwrap();
    id
}

/// The next message `pick` accepts, skipping the rest, with every message seen up to it; the
/// zones tick while it waits, each tick run to completion ([`message_ticked`]).
async fn receive<T>(
    world: &World,
    bot: &mut Bot,
    mut pick: impl FnMut(&ServerMessage) -> Option<T>,
) -> (T, Vec<ServerMessage>) {
    let mut seen = Vec::new();
    let value = message_ticked(world, bot, |message| {
        let value = pick(&message);
        seen.push(message);
        value
    })
    .await;
    (value, seen)
}

/// The `SocialResult` of `action`, with the messages before it.
async fn result(world: &World, bot: &mut Bot, action: SocialAction) -> (SocialResult, Vec<ServerMessage>) {
    receive(world, bot, |message| match message {
        ServerMessage::SocialResult(result) if result.action == action => Some(result.clone()),
        _ => None,
    })
    .await
}

/// The `SocialResult` of the request `send` makes, sent again after each `Busy` with a tick of
/// every zone in between (a departing session holds its character until its save is done); the
/// first other result, with the messages before it. Only the watchdog ends the retries.
///
/// Each retry spends a token of the social bucket, which the still limits clock never refills,
/// so a retry first waits for the storage thread to take up what is queued (the save among it):
/// the retries follow the save, not how soon the storage thread is scheduled ([`stepped`]).
async fn unless_busy(
    world: &World,
    bot: &mut Bot,
    action: SocialAction,
    send: impl Fn(&Bot),
) -> (SocialResult, Vec<ServerMessage>) {
    timeout(WATCHDOG, async {
        loop {
            send(bot);
            let (result, before) = result(world, bot, action).await;
            if result.code != SocialCode::Busy {
                return (result, before);
            }
            world.tick(1).await.unwrap();
            storage_barrier(world).await;
        }
    })
    .await
    .expect("the request stayed busy")
}

async fn ok(world: &World, bot: &mut Bot, action: SocialAction) -> Vec<ServerMessage> {
    let (result, seen) = result(world, bot, action).await;
    assert_eq!(result.code, SocialCode::Ok, "{result:?}");
    seen
}

/// `chief` founds "Blue" and each of `members` (bot and entity) joins it by invitation.
async fn found(world: &World, chief: &mut Bot, members: &mut [(&mut Bot, EntityId)]) {
    chief
        .clan_create(ClanCreate {
            name: "Blue".to_owned(),
        })
        .unwrap();
    ok(world, chief, SocialAction::ClanCreate).await;
    for (bot, entity) in members {
        chief.clan_invite(ClanInvite { target: *entity }).unwrap();
        let (invite, _) = receive(world, bot, |message| match message {
            ServerMessage::ClanInvited(invite) => Some(invite.invite),
            _ => None,
        })
        .await;
        bot.clan_invite_answer(ClanInviteAnswer { invite, accept: true })
            .unwrap();
        ok(world, bot, SocialAction::ClanJoin).await;
    }
}

async fn donate(world: &World, bot: &mut Bot, amount: u64) {
    bot.clan_donate(ClanDonate { amount }).unwrap();
    ok(world, bot, SocialAction::ClanDonate).await;
}

/// The saved `clan_credit` of a character.
async fn credit(world: &World, id: CharId) -> i32 {
    world
        .saved(id)
        .await
        .stats
        .iter()
        .find(|stat| stat.id == CREDIT)
        .map_or(0, |stat| stat.value)
}

/// The stat 31 a `SelfStats` carries.
fn stat(stats: &SelfStats) -> Option<i32> {
    stats
        .stats
        .iter()
        .find(|stat| stat.id == CREDIT)
        .map(|stat| stat.value)
}

/// The last stat 31 the own character was told of among `seen`.
fn told(seen: &[ServerMessage]) -> Option<i32> {
    seen.iter().rev().find_map(|message| match message {
        ServerMessage::SelfStats(stats) => stat(stats),
        _ => None,
    })
}

/// The stored active clan "Blue", read behind every queued write.
async fn blue(world: &World) -> Option<db_clans::Clan> {
    match world
        .storage()
        .world_request(WorldRequest::Clan(Box::new(db_clans::Request::Load(WORLD))))
        .unwrap()
        .await
        .unwrap()
    {
        WorldResponse::Clan(db_clans::Response::Snapshot { clans, .. }) => {
            clans.into_iter().find(|clan| clan.name == "Blue")
        }
        other => panic!("{other:?}"),
    }
}

/// Whether `id` has no stored membership.
async fn clanless(world: &World, id: CharId) -> bool {
    match world
        .storage()
        .world_request(WorldRequest::Clan(Box::new(db_clans::Request::Load(WORLD))))
        .unwrap()
        .await
        .unwrap()
    {
        WorldResponse::Clan(db_clans::Response::Snapshot { members, .. }) => {
            !members.iter().any(|member| member.character == id)
        }
        other => panic!("{other:?}"),
    }
}

/// CSS-061 with a stat as `clans.points_counter`: a member who leaves gets `clan_leave_refund`
/// back on the stat, saved and live (`SelfStats`), in the same write that takes it from the
/// clan's points; a later leave takes the clan's points to 0, not below.
#[tokio::test]
async fn css_061_stat_counter_refunds_on_leave() {
    let _timed = Timed::start("css_061_stat_leave");
    let world = World::start(credit_content("")).await;
    let alice = member(&world, "Alice", 6.0, 0, 0).await;
    let bobby = member(&world, "Bobby", 6.5, 60, 0).await;
    let carol = member(&world, "Carol", 7.0, 40, 0).await;
    let (mut a, _, _) = world.join("Alice", alice).await;
    let (mut b, b_entity, _) = world.join("Bobby", bobby).await;
    let (mut c, c_entity, _) = world.join("Carol", carol).await;
    found(&world, &mut a, &mut [(&mut b, b_entity), (&mut c, c_entity)]).await;
    donate(&world, &mut b, 26).await;
    donate(&world, &mut c, 10).await;
    assert_eq!(
        (credit(&world, bobby).await, credit(&world, carol).await),
        (34, 30)
    );
    assert_eq!(blue(&world).await.unwrap().points, 36);

    b.clan_leave().unwrap();
    let mut seen = ok(&world, &mut b, SocialAction::ClanLeave).await;
    seen.extend(zone_barrier(&mut b, b_entity).await);
    assert_eq!(told(&seen), Some(60), "Bobby's live counter");
    assert_eq!(credit(&world, bobby).await, 60);
    assert!(clanless(&world, bobby).await);
    assert_eq!(blue(&world).await.unwrap().points, 10);

    // The clan spends 5 of its 10 points; Carol's refund of 10 takes the rest and no more.
    let clan = world
        .server()
        .clans(WORLD)
        .unwrap()
        .membership(alice)
        .unwrap()
        .clan;
    world
        .server()
        .clans(WORLD)
        .unwrap()
        .spend_points(clan, 5, "unit")
        .await
        .unwrap();
    c.clan_leave().unwrap();
    let mut seen = ok(&world, &mut c, SocialAction::ClanLeave).await;
    seen.extend(zone_barrier(&mut c, c_entity).await);
    assert_eq!(told(&seen), Some(40), "Carol's live counter");
    assert_eq!(credit(&world, carol).await, 40);
    assert_eq!(blue(&world).await.unwrap().points, 0);
    drop((a, b, c));
    world.end().await;
}

/// CSS-061 and CSS-033 with a stat as `clans.points_counter`: an online member who is removed is
/// refunded at once; an offline one has the refund saved and enters with it (with its pending
/// removal); the clan's points fall by both refunds.
#[tokio::test]
async fn css_061_stat_counter_refunds_on_removal_online_and_offline() {
    let _timed = Timed::start("css_061_stat_removal");
    let world = World::start(credit_content("")).await;
    let alice = member(&world, "Alice", 6.0, 0, 0).await;
    let bobby = member(&world, "Bobby", 6.5, 60, 0).await;
    let carol = member(&world, "Carol", 7.0, 40, 0).await;
    let (mut a, _, _) = world.join("Alice", alice).await;
    let (mut b, b_entity, _) = world.join("Bobby", bobby).await;
    let (mut c, c_entity, _) = world.join("Carol", carol).await;
    found(&world, &mut a, &mut [(&mut b, b_entity), (&mut c, c_entity)]).await;
    donate(&world, &mut b, 20).await;
    donate(&world, &mut c, 15).await;
    assert_eq!(blue(&world).await.unwrap().points, 35);

    // Carol, online.
    a.clan_remove(ClanRemove {
        name: "Carol".to_owned(),
    })
    .unwrap();
    ok(&world, &mut a, SocialAction::ClanRemove).await;
    let (_, mut seen) = receive(&world, &mut c, |message| {
        matches!(message, ServerMessage::ClanEvent(event) if event.kind == ClanEventKind::Removed)
            .then_some(())
    })
    .await;
    seen.extend(zone_barrier(&mut c, c_entity).await);
    assert_eq!(told(&seen), Some(40), "Carol's live counter");
    assert_eq!(credit(&world, carol).await, 40);
    assert_eq!(blue(&world).await.unwrap().points, 20);

    // Bobby, offline: the others are told he left the world before he is removed.
    drop(b);
    receive(&world, &mut a, |message| {
        matches!(message, ServerMessage::ClanEvent(event)
            if event.kind == ClanEventKind::Offline && event.name.as_deref() == Some("Bobby"))
        .then_some(())
    })
    .await;
    // The departing session may still hold the character for a few ticks.
    let (result, _) = unless_busy(&world, &mut a, SocialAction::ClanRemove, |a| {
        a.clan_remove(ClanRemove {
            name: "Bobby".to_owned(),
        })
        .unwrap();
    })
    .await;
    assert_eq!(result.code, SocialCode::Ok, "{result:?}");
    assert_eq!(credit(&world, bobby).await, 60);
    assert!(clanless(&world, bobby).await);
    assert_eq!(blue(&world).await.unwrap().points, 0);
    let (mut b, _, entry) = world.join("Bobby", bobby).await;
    assert_eq!(
        entry.stats.as_ref().and_then(stat),
        Some(60),
        "Bobby's counter at entry"
    );
    receive(&world, &mut b, |message| {
        matches!(message, ServerMessage::ClanEvent(event) if event.kind == ClanEventKind::Removed)
            .then_some(())
    })
    .await;
    drop((a, b, c));
    world.end().await;
}

/// CSS-042 with a stat as `clans.points_counter` and `clans.refund_on_disband`: the disband
/// refunds every member that donated, the chief, an online member and an offline one.
#[tokio::test]
async fn css_042_stat_counter_disband_refunds_every_member() {
    let _timed = Timed::start("css_042_stat_disband");
    let world = World::start(credit_content("refund_on_disband=true")).await;
    let alice = member(&world, "Alice", 6.0, 30, 0).await;
    let bobby = member(&world, "Bobby", 6.5, 60, 0).await;
    let carol = member(&world, "Carol", 7.0, 40, 0).await;
    let (mut a, a_entity, _) = world.join("Alice", alice).await;
    let (mut b, b_entity, _) = world.join("Bobby", bobby).await;
    let (mut c, c_entity, _) = world.join("Carol", carol).await;
    found(&world, &mut a, &mut [(&mut b, b_entity), (&mut c, c_entity)]).await;
    donate(&world, &mut a, 10).await;
    donate(&world, &mut b, 26).await;
    donate(&world, &mut c, 15).await;
    assert_eq!(
        (
            credit(&world, alice).await,
            credit(&world, bobby).await,
            credit(&world, carol).await
        ),
        (20, 34, 25)
    );
    drop(c);
    receive(&world, &mut a, |message| {
        matches!(message, ServerMessage::ClanEvent(event)
            if event.kind == ClanEventKind::Offline && event.name.as_deref() == Some("Carol"))
        .then_some(())
    })
    .await;
    let (result, mut seen) = unless_busy(&world, &mut a, SocialAction::ClanDisband, |a| {
        a.clan_disband().unwrap();
    })
    .await;
    assert_eq!(result.code, SocialCode::Ok, "{result:?}");
    seen.extend(zone_barrier(&mut a, a_entity).await);
    assert_eq!(told(&seen), Some(30), "Alice's live counter");
    let (_, mut seen) = receive(&world, &mut b, |message| {
        matches!(message, ServerMessage::ClanEvent(event) if event.kind == ClanEventKind::Disbanded)
            .then_some(())
    })
    .await;
    seen.extend(zone_barrier(&mut b, b_entity).await);
    assert_eq!(told(&seen), Some(60), "Bobby's live counter");
    assert_eq!(
        (
            credit(&world, alice).await,
            credit(&world, bobby).await,
            credit(&world, carol).await
        ),
        (30, 60, 40)
    );
    assert!(blue(&world).await.is_none());
    let (c, _, entry) = world.join("Carol", carol).await;
    assert_eq!(
        entry.stats.as_ref().and_then(stat),
        Some(40),
        "Carol's counter at entry"
    );
    drop((a, b, c));
    world.end().await;
}

/// CSS-061 and WAR-074 with national points as `clans.points_counter` (a guard for the
/// generalisation): a leaving member's donation comes back as national points and leaves the
/// clan's points.
#[tokio::test]
async fn css_061_national_points_refund_on_leave() {
    let _timed = Timed::start("css_061_national_leave");
    let world = World::start(national_content()).await;
    let alice = member(&world, "Alice", 6.0, 0, 20).await;
    let bobby = member(&world, "Bobby", 6.5, 0, 60).await;
    let (mut a, _, _) = world.join("Alice", alice).await;
    let (mut b, b_entity, _) = world.join("Bobby", bobby).await;
    found(&world, &mut a, &mut [(&mut b, b_entity)]).await;
    donate(&world, &mut b, 26).await;
    assert_eq!(world.saved(bobby).await.standing.points, 34);
    assert_eq!(blue(&world).await.unwrap().points, 26);
    b.clan_leave().unwrap();
    ok(&world, &mut b, SocialAction::ClanLeave).await;
    assert_eq!(world.saved(bobby).await.standing.points, 60);
    assert!(clanless(&world, bobby).await);
    assert_eq!(blue(&world).await.unwrap().points, 0);
    drop((a, b));
    world.end().await;
}
