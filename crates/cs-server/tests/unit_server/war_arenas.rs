//! Arenas on the running server (specs/4A WAR-084, WAR-085): ports of `tests/zone/war_arenas.rs`.
//! Storage is seeded through the storage's own writers; zone ticks, the war tick and the clocks
//! move only when a test steps them.

use cs_bot::proto::{self as p, ClientMessage as C, ServerMessage as S};
use cs_formats::zone::{Area, AreaAction, AreaShape};
use cs_storage::{SqliteStorage, Storage};

use super::clans::{Player, Social, seed_clan};
use super::war_life::next;
use super::*;

/// Arenas with `rooms` rooms, groups of two, one stadium in zone 2 (areas 0 and 1; with
/// `stands`, the stands at area 9 and the hostility row 7, `not_team`), rules `chief` and
/// `survival`, stakes up to 5 in steps of 5; a 10-money purse and a one-place bag. The arena NPC
/// (template 7) stands next to the start; every hit kills.
fn content(stands: bool, rooms: u8) -> Content {
    let places = if stands { "stands=[9]\nhostility=7" } else { "" };
    let profile = format!(
        "[arena]\nrooms={rooms}\ngroup_size=2\nstadiums=1\nstadium_zones=[2]\n{places}\nrules=2\n\
         rule_kinds=['chief','survival']\nstake_max=5\nstake_step=5\n[clan_battle]\nmax_seconds=30"
    );
    let areas: Vec<Area> = [(0, [4.0, 4.0]), (1, [5.0, 4.0]), (9, [6.0, 4.0])]
        .map(|(code, center)| Area {
            code,
            shape: AreaShape::Circle { center, radius: 0.25 },
            action: AreaAction::None,
            colour: 0,
            timing: [0.0; 3],
            keep_effect: false,
            text: String::new(),
        })
        .into();
    Content::new()
        .part("war", &profile)
        .part("items", "[inventory]\nmoney_max=10")
        .areas(areas)
        .zone("[[spawn]]\ntemplate=7\nposition=[4,0,5]\n")
        .file("tables/hostility.toml", "[[row]]\nid=7\nplayers='not_team'")
        .templates("[[row]]\nid=7\nkind='npc'\n")
        .combat("[[row]]\nid=7\nhp_max=20\nfeature='arenas'")
        .file(
            "tables/inventory_areas.toml",
            "[[row]]\nid=0\nkey='worn'\nkind='worn'\n[[row]]\nid=1\nkey='bag'\nkind='bag'\nsize=1",
        )
        .file(
            "tables/items.toml",
            "[[row]]\nid=2001\nname='items.ration'\nstack_max=8\n[[row]]\nid=2002\nname='items.other'\nstack_max=8",
        )
        .rules(
            r#"return {
                regen = function() return { hp = 0, mp = 0 } end,
                hit_chance = function() return "normal" end,
                damage = function() return {hp = 100, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
            }"#,
        )
}

/// Three of `item` in the bag's one place of `who`, with a fresh serial.
fn give_item(db: &SqliteStorage, who: CharId, item: u32) -> u64 {
    let serial = db.reserve_item_serials(WORLD).unwrap().start;
    let mut state = db.load_character(who).unwrap().unwrap().state;
    state.inventory = vec![instance(1, 0, serial, item, 3)].into();
    db.save_character_state(who, &state).unwrap();
    serial
}

/// Each player at (4, 0, 4) of zone 1 with 10 money; `prepare` writes more.
async fn launch(
    stands: bool,
    rooms: u8,
    players: &[Player],
    prepare: impl FnOnce(&SqliteStorage, &[CharId]) + Send + 'static,
) -> Social {
    Social::launch_with(
        content(stands, rooms),
        players,
        |db, ids| {
            for &id in ids {
                let mut state = db.load_character(id).unwrap().unwrap().state;
                state.money = 10;
                db.save_character_state(id, &state).unwrap();
            }
            prepare(db, ids);
        },
        |config| config.limits.rate_war_burst = 100,
    )
    .await
}

/// Enter as player `index`: the bot, its entity and the arena NPC.
async fn arena_bot(social: &Social, index: usize) -> (Bot, EntityId, EntityId) {
    let (bot, entered, entry) = social.enter_with_entry(index).await;
    let npc = entry.npcs().find(|npc| npc.template == 7).unwrap().id;
    (bot, entered.entity, npc)
}

async fn open_arena(bot: &mut Bot, npc: EntityId) -> p::ArenaList {
    bot.interact(npc).unwrap();
    let S::ArenaList(rooms) = next(bot, |m| matches!(m, S::ArenaList(_))).await else {
        unreachable!()
    };
    rooms
}

async fn arena_reply(bot: &mut Bot, op: p::ArenaOp, code: p::WkcCode) {
    let S::ArenaResult(result) = next(bot, |m| matches!(m, S::ArenaResult(result) if result.op == op)).await
    else {
        unreachable!()
    };
    assert_eq!(result.code, code, "{op:?}");
}

async fn create_arena(bot: &mut Bot, npc: EntityId, code: p::WkcCode) -> Option<u16> {
    bot.send(C::ArenaCreate(p::ArenaCreate {
        npc,
        kind: p::ArenaKind::Single,
        name: "Duel room".into(),
        password: Some("key".into()),
    }))
    .unwrap();
    arena_reply(bot, p::ArenaOp::Create, code).await;
    if code != p::WkcCode::Ok {
        return None;
    }
    let S::Lobby(lobby) = next(bot, |m| matches!(m, S::Lobby(_))).await else {
        unreachable!()
    };
    assert!(lobby.manager_is_you);
    Some(lobby.room)
}

fn request_join(bot: &Bot, npc: EntityId, room: u16, spectate: bool, password: &str) {
    bot.send(C::ArenaJoin(p::ArenaJoin {
        npc,
        room,
        spectate,
        password: Some(password.into()),
    }))
    .unwrap();
}

async fn joined(bot: &mut Bot, npc: EntityId, room: u16) {
    request_join(bot, npc, room, false, "key");
    arena_reply(bot, p::ArenaOp::Join, p::WkcCode::Ok).await;
}

async fn lobby(bot: &mut Bot, action: p::LobbyActionKind, code: p::WkcCode) {
    bot.send(C::LobbyAction(p::LobbyAction { action })).unwrap();
    let S::LobbyResult(reply) = next(bot, |m| matches!(m, S::LobbyResult(r) if r.action == action)).await
    else {
        unreachable!()
    };
    assert_eq!(reply.code, code, "{action:?}");
}

async fn ready(a: &mut Bot, b: &mut Bot) {
    use p::{LobbyActionKind::GroupReady, WkcCode::Ok};
    lobby(a, GroupReady, Ok).await;
    lobby(b, GroupReady, Ok).await;
}

async fn bet(bot: &mut Bot, slot: u8, serial: u64, code: p::WkcCode) {
    bot.send(C::LobbyBet(p::LobbyBet {
        slot,
        op: p::LobbyBetOp::Place,
        at: Some(p::Pos { area: 1, index: 0 }),
        serial: Some(serial),
        count: 3,
    }))
    .unwrap();
    let S::LobbyBets(result) = next(bot, |m| matches!(m, S::LobbyBets(_))).await else {
        unreachable!()
    };
    assert_eq!(result.code, code);
    if code == p::WkcCode::Ok {
        assert!(
            result
                .slots
                .iter()
                .any(|bet| (bet.slot, bet.item, bet.count) == (slot, 2001, 3))
        );
    }
}

async fn remove_bet(bot: &mut Bot, slot: u8, code: p::WkcCode) {
    bot.send(C::LobbyBet(p::LobbyBet {
        slot,
        op: p::LobbyBetOp::Remove,
        at: None,
        serial: None,
        count: 0,
    }))
    .unwrap();
    let S::LobbyBets(reply) = next(bot, |m| matches!(m, S::LobbyBets(_))).await else {
        unreachable!()
    };
    assert_eq!(reply.code, code);
    assert!(reply.slots.is_empty());
}

async fn arena_move(bot: &mut Bot, zone: u16) -> p::ZoneChange {
    let S::ZoneChange(movement) = next(bot, |m| matches!(m, S::ZoneChange(_))).await else {
        unreachable!()
    };
    assert_eq!(movement.zone, zone);
    movement
}

/// Finish loading zone 2: its `ZoneRules` hostility row, the player's `Standing` team flags
/// (bit 1 in a match, bit 2 the group) and `ZoneEntered`.
async fn enter_team(bot: &mut Bot, id: EntityId, flags: u8, hostility: Option<u8>) {
    bot.send(C::ZoneReady(p::ZoneReady { zone: 2 })).unwrap();
    let S::ZoneRules(rules) = next(bot, |m| matches!(m, S::ZoneRules(_))).await else {
        unreachable!()
    };
    assert_eq!(rules.hostility, hostility);
    let S::EntityStanding(standing) = next(bot, |m| matches!(m, S::EntityStanding(s) if s.id == id)).await
    else {
        unreachable!()
    };
    assert_eq!(standing.standing.flags & 6, flags);
    next(bot, |m| matches!(m, S::ZoneEntered(z) if z.zone == 2)).await;
}

/// Send a request whose reply `is_reply` accepts and that moves the player to `zone`: the
/// `ZoneChange`, in either order with the reply.
async fn move_on_result(
    bot: &mut Bot,
    zone: u16,
    send: impl FnOnce(&Bot),
    is_reply: impl Fn(&S) -> bool,
) -> p::ZoneChange {
    send(bot);
    let mut change = None;
    let mut replied = false;
    loop {
        let message = next(bot, |m| matches!(m, S::ZoneChange(_)) || is_reply(m)).await;
        if let S::ZoneChange(movement) = message {
            assert_eq!(movement.zone, zone);
            change = Some(movement);
        } else {
            replied = true;
        }
        if replied && let Some(change) = change {
            return change;
        }
    }
}

async fn start_match(a: &mut Bot) -> p::ZoneChange {
    use p::{LobbyActionKind::Start, WkcCode::Ok};
    move_on_result(
        a,
        2,
        |bot| {
            bot.send(C::LobbyAction(p::LobbyAction { action: Start }))
                .unwrap()
        },
        |m| match m {
            S::LobbyResult(reply) => {
                assert_eq!((reply.action, reply.code), (Start, Ok));
                true
            }
            _ => false,
        },
    )
    .await
}

async fn arena_mail(bot: &mut Bot) -> p::MailList {
    bot.mail_list_request().unwrap();
    let S::MailList(mail) = next(bot, |m| matches!(m, S::MailList(_))).await else {
        unreachable!()
    };
    assert!(
        mail.letters
            .iter()
            .all(|letter| letter.kind == p::LetterKind::System)
    );
    mail
}

/// Every message `bot` is sent while `ticks` rounds of 100 ms, a zone tick and a war tick run.
async fn ticks(world: &World, bot: &mut Bot, entity: EntityId, ticks: u32) -> Vec<S> {
    let mut seen = Vec::new();
    for _ in 0..ticks {
        world.advance(Duration::from_millis(100)).await.unwrap();
        world.tick(1).await.unwrap();
        world.war_tick().await.unwrap();
        seen.extend(zone_barrier(bot, entity).await);
    }
    seen
}

/// The next message `bot` is sent that `matches`; while none is waiting, the clocks move 100 ms
/// and a zone tick and a war tick run.
#[track_caller]
pub(super) fn ticking<'a>(
    world: &'a World,
    bot: &'a mut Bot,
    matches: impl Fn(&S) -> bool + 'a,
) -> impl std::future::Future<Output = S> + 'a {
    let caller = std::panic::Location::caller();
    async move {
        let mut seen = std::collections::VecDeque::new();
        let found = timeout(WATCHDOG, async {
            loop {
                // Take what has arrived; a step is never cut short, so the war tick cannot be
                // dropped halfway through a settlement.
                while let Ok(message) = timeout(Duration::from_millis(5), bot.recv()).await {
                    let message = message.unwrap();
                    if matches(&message) {
                        return message;
                    }
                    if seen.len() == 8 {
                        seen.pop_front();
                    }
                    seen.push_back(message);
                }
                world.advance(Duration::from_millis(100)).await.unwrap();
                world.tick(1).await.unwrap();
                world.war_tick().await.unwrap();
            }
        })
        .await;
        found.unwrap_or_else(|_| panic!("no matching message at {caller} after {seen:?}"))
    }
}

/// WAR-084, WAR-085: rooms through the NPC action (`not_allowed` without the window, `dead`, a
/// page out of range `invalid`); a password (`invalid` too long, `password` wrong); only the
/// manager starts (`not_leader`), with both groups ready (`not_ready`, which a stake change
/// clears; `limit` past `stake_max`); bets only from a group's first member in its own slots
/// (`invalid`, `not_leader`). A spectator goes to the stands, takes the zone's hostility row
/// and no team flags, and may not strike; `leave` takes it back. The start takes each member's
/// share of the stake (the first member pays the remainder) and places the groups at areas 0 and
/// 1, whose `Standing` carries bit 1 and the group in bit 2. Under `chief` a group loses when
/// its first member dies: the winners (one offline) share both groups' stakes, its first member
/// gets the bet, the flags clear and everyone goes back; money past the purse cap and an item
/// with no room arrive by system mail.
#[tokio::test]
async fn war_084_085_chief_match_stakes_bets_spectators_and_team_flags() {
    use p::{ArenaOp, LobbyActionKind::*, WkcCode::*};
    let _timed = Timed::start("war_084_chief");
    let players: [Player; 5] = [
        ("Alice", 1, 1),
        ("Bobby", 1, 1),
        ("Cecil", 1, 1),
        ("Doris", 1, 1),
        ("Ghost", 1, 1),
    ];
    let (serial_tx, serial_rx) = std::sync::mpsc::channel();
    let social = launch(true, 5, &players, move |db, ids| {
        serial_tx.send(give_item(db, ids[1], 2001)).unwrap();
        give_item(db, ids[0], 2002);
        for (id, hp) in [(ids[1], 1), (ids[4], 0)] {
            let mut state = db.load_character(id).unwrap().unwrap().state;
            state.hp = hp;
            db.save_character_state(id, &state).unwrap();
        }
    })
    .await;
    let serial = serial_rx.recv().unwrap();
    let [a, b, c, _, _] = [0, 1, 2, 3, 4].map(|index| social.ids[index]);
    let (mut a_bot, a_entity, npc) = arena_bot(&social, 0).await;
    let (mut b_bot, b_entity, _) = arena_bot(&social, 1).await;
    let (mut c_bot, c_entity, _) = arena_bot(&social, 2).await;
    let (mut viewer, viewer_entity, _) = arena_bot(&social, 3).await;
    let (mut ghost, _, _) = arena_bot(&social, 4).await;
    assert!(create_arena(&mut a_bot, npc, NotAllowed).await.is_none());
    assert!(create_arena(&mut ghost, npc, Dead).await.is_none());
    assert!(open_arena(&mut a_bot, npc).await.rooms.is_empty());
    a_bot
        .send(C::ArenaListRequest(p::ArenaListRequest { npc, page: 16 }))
        .unwrap();
    arena_reply(&mut a_bot, ArenaOp::List, Invalid).await;
    let room = create_arena(&mut a_bot, npc, Ok).await.unwrap();
    assert_eq!(open_arena(&mut viewer, npc).await.rooms[0].room, room);
    open_arena(&mut b_bot, npc).await;
    request_join(&b_bot, npc, room, false, &"\u{344}".repeat(5));
    arena_reply(&mut b_bot, ArenaOp::Join, Invalid).await;
    request_join(&b_bot, npc, room, false, "wrong");
    arena_reply(&mut b_bot, ArenaOp::Join, Password).await;
    joined(&mut b_bot, npc, room).await;
    open_arena(&mut c_bot, npc).await;
    joined(&mut c_bot, npc, room).await;
    lobby(&mut b_bot, Start, NotLeader).await;
    lobby(&mut a_bot, Start, p::WkcCode::NotReady).await;
    lobby(&mut c_bot, GroupReady, NotLeader).await;
    lobby(&mut a_bot, StakeUp, p::WkcCode::NotReady).await;
    ready(&mut a_bot, &mut b_bot).await;
    lobby(&mut a_bot, StakeUp, Ok).await;
    ready(&mut a_bot, &mut b_bot).await;
    lobby(&mut a_bot, StakeUp, Limit).await;
    bet(&mut b_bot, 4, serial, Invalid).await;
    bet(&mut b_bot, 0, serial, NotLeader).await;
    bet(&mut b_bot, 2, serial, Ok).await;

    let movement = move_on_result(
        &mut viewer,
        2,
        |bot| request_join(bot, npc, room, true, "key"),
        |m| match m {
            S::ArenaResult(reply) => {
                assert_eq!((reply.op, reply.code), (ArenaOp::Spectate, Ok));
                true
            }
            _ => false,
        },
    )
    .await;
    assert_eq!(movement.position, [6.0, 0.0, 4.0]);
    enter_team(&mut viewer, viewer_entity, 0, Some(7)).await;
    let movement = start_match(&mut a_bot).await;
    assert_eq!(movement.position, [4.0, 0.0, 4.0]);
    assert_eq!(arena_move(&mut b_bot, 2).await.position, [5.0, 0.0, 4.0]);
    assert_eq!(arena_move(&mut c_bot, 2).await.position, [4.0, 0.0, 4.0]);
    tokio::join!(
        enter_team(&mut a_bot, a_entity, 2, Some(7)),
        enter_team(&mut b_bot, b_entity, 6, Some(7)),
        enter_team(&mut c_bot, c_entity, 2, Some(7))
    );
    // Group 0 (Alice, Cecil) pays 5 as 3 + 2; group 1 (Bobby) pays 5; the bet is held.
    assert_eq!(social.saved(a).await.money, 7);
    assert_eq!(social.saved(b).await.money, 5);
    assert_eq!(social.saved(c).await.money, 8);
    assert!(social.saved(b).await.inventory.is_empty());

    // A spectator may not strike.
    viewer.attack_start(b_entity).unwrap();
    let seen = ticks(&social, &mut b_bot, b_entity, 10).await;
    assert!(!seen.iter().any(|m| matches!(m, S::Death(_))), "{seen:?}");
    let movement = move_on_result(
        &mut viewer,
        1,
        |bot| {
            bot.send(C::LobbyAction(p::LobbyAction { action: Leave }))
                .unwrap()
        },
        |m| match m {
            S::LobbyResult(reply) => {
                assert_eq!((reply.action, reply.code), (Leave, Ok));
                true
            }
            _ => false,
        },
    )
    .await;
    assert_eq!(movement.position, [4.0, 0.0, 4.0]);
    viewer.zone_ready(1).await.unwrap();

    drop(c_bot);
    ticking(
        &social,
        &mut a_bot,
        |m| matches!(m, S::EntityDespawn(d) if d.id == c_entity),
    )
    .await;
    a_bot.attack_start(b_entity).unwrap();
    ticking(
        &social,
        &mut b_bot,
        |m| matches!(m, S::Death(death) if death.id == b_entity),
    )
    .await;
    for (bot, id) in [(&mut a_bot, a_entity), (&mut b_bot, b_entity)] {
        let S::ArenaResult(result) = ticking(
            &social,
            bot,
            |m| matches!(m, S::ArenaResult(result) if result.op == ArenaOp::Leave),
        )
        .await
        else {
            unreachable!()
        };
        assert_eq!(result.code, Ok);
        next(
            bot,
            |m| matches!(m, S::EntityStanding(s) if s.id == id && s.standing.flags & 6 == 0),
        )
        .await;
        arena_move(bot, 1).await;
        bot.zone_ready(1).await.unwrap();
    }
    // The pot of 10 shared 5 and 5: Alice's 12 is capped at 10, the rest and the bet by mail.
    let winner = social.saved(a).await;
    assert_eq!((winner.money, winner.inventory[0].item.item), (10, 2002));
    let overflow = arena_mail(&mut a_bot).await;
    assert_eq!(overflow.letters.len(), 2);
    assert_eq!(overflow.letters.iter().map(|letter| letter.money).sum::<u64>(), 2);
    assert!(overflow.letters.iter().any(|letter| {
        letter
            .item
            .as_ref()
            .is_some_and(|item| (item.item, item.count) == (2001, 3))
    }));
    assert_eq!(social.saved(b).await.money, 5);

    // Cecil was offline: back home, 8 + 5 capped at 10, 3 by mail.
    let (mut c_bot, entered) = social.enter(2).await;
    assert_eq!(entered.zone, 1);
    assert_eq!(social.saved(c).await.money, 10);
    let offline_overflow = arena_mail(&mut c_bot).await;
    assert_eq!(
        offline_overflow
            .letters
            .iter()
            .map(|letter| letter.money)
            .collect::<Vec<_>>(),
        [3]
    );
    drop((a_bot, b_bot, c_bot, viewer, ghost));
    social.world.end().await;
}

/// WAR-084: stakes and bets taken at the start are escrow rows; a restart refunds the stakes and
/// returns the bet by system mail, once (a second restart sends nothing more), and the players
/// enter at home.
#[tokio::test]
async fn war_084_restart_refunds_escrow_by_mail_once() {
    use p::{LobbyActionKind::*, WkcCode::Ok};
    let _timed = Timed::start("war_084_restart");
    let mut world = World::start_restartable(content(false, 5), |config| {
        config.limits.rate_war_burst = 100;
    })
    .await;
    let a = world.player(Seed::new("Alice").at(4.0, 4.0).money(10)).await;
    let b = world
        .player(
            Seed::new("Bobby")
                .at(4.0, 4.0)
                .money(10)
                .items(vec![instance(1, 0, 9_001, 2001, 3)]),
        )
        .await;
    let (mut a_bot, a_entity, entry) = world.join("Alice", a).await;
    let (mut b_bot, b_entity, _) = world.join("Bobby", b).await;
    let npc = entry.npcs().find(|npc| npc.template == 7).unwrap().id;
    open_arena(&mut a_bot, npc).await;
    let room = create_arena(&mut a_bot, npc, Ok).await.unwrap();
    open_arena(&mut b_bot, npc).await;
    joined(&mut b_bot, npc, room).await;
    ready(&mut a_bot, &mut b_bot).await;
    lobby(&mut a_bot, RuleUp, Ok).await;
    ready(&mut a_bot, &mut b_bot).await;
    lobby(&mut a_bot, StakeUp, Ok).await;
    ready(&mut a_bot, &mut b_bot).await;
    bet(&mut b_bot, 2, 9_001, Ok).await;
    start_match(&mut a_bot).await;
    arena_move(&mut b_bot, 2).await;
    tokio::join!(
        enter_team(&mut a_bot, a_entity, 2, None),
        enter_team(&mut b_bot, b_entity, 6, None)
    );
    assert_eq!(world.saved(b).await.money, 5);
    assert!(world.saved(b).await.inventory.is_empty());
    drop((a_bot, b_bot));

    for _ in 0..2 {
        world = world.restart().await;
        for (name, id, count) in [("Alice", a, 1), ("Bobby", b, 2)] {
            let (mut bot, _, entry) = world.join(name, id).await;
            assert_eq!(entry.entered.zone, 1);
            let list = arena_mail(&mut bot).await;
            assert_eq!(list.letters.len(), count);
            assert_eq!(list.letters.iter().map(|letter| letter.money).sum::<u64>(), 5);
            let items: Vec<_> = list
                .letters
                .iter()
                .filter_map(|letter| letter.item.as_ref())
                .map(|item| (item.item, item.count))
                .collect();
            assert_eq!(items, if id == b { vec![(2001, 3)] } else { vec![] });
        }
    }
    world.end().await;
}

/// WAR-084: a `clan` room needs a clan (`not_member`) and a name (`invalid`); its groups are
/// clans (a third clan is `full`, a second join `busy`); an unknown room is `not_found`; bets
/// can be removed (`nothing` when none, `already` for a placed slot); a start a member cannot pay
/// is cancelled (`not_enough_money`) with nothing taken; the manager's leave ends the room for
/// the others (`cancelled`) and returns the bet. An empty room is removed 60 s after it emptied
/// (`full` until then with `rooms` 1).
#[tokio::test]
async fn war_084_clan_refusals_bets_cancel_and_empty_room_timeout() {
    use p::{ArenaOp, LobbyActionKind::*, WkcCode::*};
    let _timed = Timed::start("war_084_clan");
    let players: [Player; 4] = [("Alice", 1, 1), ("Bobby", 1, 1), ("Cecil", 1, 1), ("Doris", 1, 1)];
    let (serial_tx, serial_rx) = std::sync::mpsc::channel();
    let social = launch(false, 1, &players, move |db, ids| {
        let mut state = db.load_character(ids[1]).unwrap().unwrap().state;
        state.money = 1;
        db.save_character_state(ids[1], &state).unwrap();
        seed_clan(db, &[ids[0]], "Amber");
        seed_clan(db, &[ids[1]], "Azure");
        seed_clan(db, &[ids[2]], "Ivory");
        serial_tx.send(give_item(db, ids[1], 2001)).unwrap();
    })
    .await;
    let serial = serial_rx.recv().unwrap();
    let (a, b) = (social.ids[0], social.ids[1]);
    let (mut a_bot, _, npc) = arena_bot(&social, 0).await;
    let (mut b_bot, _, _) = arena_bot(&social, 1).await;
    let (mut c_bot, _, _) = arena_bot(&social, 2).await;
    let (mut d_bot, _, _) = arena_bot(&social, 3).await;
    let clan_room = |bot: &Bot, name: &str| {
        bot.send(C::ArenaCreate(p::ArenaCreate {
            npc,
            kind: p::ArenaKind::Clan,
            name: name.into(),
            password: Some("key".into()),
        }))
        .unwrap();
    };
    open_arena(&mut d_bot, npc).await;
    clan_room(&d_bot, "Clan room");
    arena_reply(&mut d_bot, ArenaOp::Create, NotMember).await;
    open_arena(&mut a_bot, npc).await;
    clan_room(&a_bot, "");
    arena_reply(&mut a_bot, ArenaOp::Create, Invalid).await;
    clan_room(&a_bot, "Clan room");
    arena_reply(&mut a_bot, ArenaOp::Create, Ok).await;
    let S::Lobby(lobby_view) = next(&mut a_bot, |m| matches!(m, S::Lobby(_))).await else {
        unreachable!()
    };
    let room = lobby_view.room;
    assert_eq!(lobby_view.kind, p::ArenaKind::Clan);

    request_join(&d_bot, npc, room + 1, false, "key");
    arena_reply(&mut d_bot, ArenaOp::Join, NotFound).await;
    request_join(&d_bot, npc, room, false, "key");
    arena_reply(&mut d_bot, ArenaOp::Join, NotMember).await;
    assert!(create_arena(&mut d_bot, npc, Full).await.is_none());
    open_arena(&mut b_bot, npc).await;
    joined(&mut b_bot, npc, room).await;
    open_arena(&mut c_bot, npc).await;
    request_join(&c_bot, npc, room, false, "key");
    arena_reply(&mut c_bot, ArenaOp::Join, Full).await;
    request_join(&b_bot, npc, room, false, "key");
    arena_reply(&mut b_bot, ArenaOp::Join, Busy).await;
    ready(&mut a_bot, &mut b_bot).await;
    lobby(&mut a_bot, StakeUp, Ok).await;
    ready(&mut a_bot, &mut b_bot).await;
    remove_bet(&mut b_bot, 2, Nothing).await;
    bet(&mut b_bot, 2, serial, Ok).await;
    bet(&mut b_bot, 2, serial, Already).await;
    remove_bet(&mut b_bot, 2, Ok).await;
    assert_eq!(social.saved(b).await.inventory[0].item.serial, serial);
    bet(&mut b_bot, 2, serial, Ok).await;
    lobby(&mut a_bot, Start, NotEnoughMoney).await;
    assert_eq!(social.saved(a).await.money, 10);
    assert_eq!(social.saved(b).await.money, 1);
    assert!(social.saved(b).await.inventory.is_empty());
    lobby(&mut a_bot, Leave, Ok).await;
    arena_reply(&mut b_bot, ArenaOp::Leave, Cancelled).await;
    assert_eq!(social.saved(b).await.inventory[0].item.serial, serial);

    // Empty from now: still there 59 s later, gone at 60 s.
    social.advance(Duration::from_secs(59)).await.unwrap();
    social.war_tick().await.unwrap();
    assert!(create_arena(&mut d_bot, npc, Full).await.is_none());
    social.advance(Duration::from_secs(1)).await.unwrap();
    social.war_tick().await.unwrap();
    d_bot
        .send(C::ArenaCreate(p::ArenaCreate {
            npc,
            kind: p::ArenaKind::Single,
            name: "Fresh room".into(),
            password: None,
        }))
        .unwrap();
    arena_reply(&mut d_bot, ArenaOp::Create, Ok).await;
    drop((a_bot, b_bot, c_bot, d_bot));
    social.world.end().await;
}

/// GM-002, MSG-031: a lobby line goes to every member of the sender's room, the sender
/// included; once a GM has muted the sender, its lines reach no one, while the other members'
/// lines still do.
#[tokio::test]
async fn gm_002_a_muted_members_lobby_chat_reaches_no_one() {
    let _timed = Timed::start("gm_002_lobby_mute");
    let players: [Player; 3] = [("Keeper", 1, 1), ("Chief", 1, 1), ("Guest", 1, 1)];
    let social = launch(false, 1, &players, |db, _| {
        super::clans::seed_gm(db, "Keeper", GmLevel::GameMaster);
    })
    .await;
    let (mut keeper, _, _) = arena_bot(&social, 0).await;
    let (mut chief, _, npc) = arena_bot(&social, 1).await;
    let (mut guest, _, _) = arena_bot(&social, 2).await;
    open_arena(&mut chief, npc).await;
    let room = create_arena(&mut chief, npc, p::WkcCode::Ok).await.unwrap();
    open_arena(&mut guest, npc).await;
    joined(&mut guest, npc, room).await;
    let say = |bot: &Bot, text: &str| {
        bot.send(C::LobbyChat(p::LobbyChat {
            from: None,
            text: text.into(),
        }))
        .unwrap();
    };
    let line = |message: S| match message {
        S::LobbyChat(line) => Some((line.from.unwrap_or_default(), line.text)),
        _ => None,
    };

    say(&chief, "before the mute");
    assert_eq!(
        message(&mut guest, line).await,
        ("Chief".to_owned(), "before the mute".to_owned())
    );
    assert_eq!(
        message(&mut chief, line).await,
        ("Chief".to_owned(), "before the mute".to_owned())
    );

    gm(&mut keeper, "mute Chief 5").await;
    say(&chief, "while muted");
    // The guest's own line follows the muted one through the same room: the first line either
    // member hears now is the guest's.
    say(&guest, "after the mute");
    for bot in [&mut guest, &mut chief] {
        assert_eq!(
            message(bot, line).await,
            ("Guest".to_owned(), "after the mute".to_owned())
        );
    }
    social.world.end().await;
}

/// WAR-084, WAR-085, SKS-032: in a stadium during a match, two players of the same nation in
/// opposite groups are enemies to skills: an `enemies` skill at the opponent fires and a
/// `friends` skill at it is `bad_target`, though by nation alone they would be friends. A
/// spectator may not harm: its `enemies` skill at an NPC of another nation is `bad_target`, while
/// a fighter's fires.
#[tokio::test]
async fn war_084_085_sks_032_match_opponents_are_skill_enemies_and_spectators_harm_nothing() {
    use p::{ArenaOp, WkcCode::Ok};
    let _timed = Timed::start("war_085_skills");
    let skills = "[[row]]\nid = 1\nname = 'skill.harm'\naim = 'target'\naffects = 'enemies'\nrange_mode = 'unlimited'\n\
                  [[row]]\nid = 2\nname = 'skill.help'\naim = 'target'\naffects = 'friends'\nrange_mode = 'unlimited'\n";
    // Template 8: a nation-2 NPC, which players of nation 1 may strike.
    let content = content(true, 1)
        .file("tables/skills.toml", skills)
        .templates("[[row]]\nid=7\nkind='npc'\n[[row]]\nid=8\nnation=2\n")
        .combat("[[row]]\nid=7\nhp_max=20\nfeature='arenas'\n[[row]]\nid=8\nhp_max=20\n");
    let world = World::start_restartable(content, |config| {
        config.limits.rate_war_burst = 100;
    })
    .await;
    let a = world.player(Seed::new("Alice").at(4.0, 4.0).money(10)).await;
    let b = world.player(Seed::new("Bobby").at(4.0, 4.0).money(10)).await;
    let c = world.player(Seed::new("Cecil").at(4.0, 4.0).money(10)).await;
    let (mut a_bot, a_entity, entry) = world.join("Alice", a).await;
    let (mut b_bot, b_entity, _) = world.join("Bobby", b).await;
    let (mut viewer, viewer_entity, _) = world.join("Cecil", c).await;
    let npc = entry.npcs().find(|npc| npc.template == 7).unwrap().id;
    let cast = async |bot: &mut Bot, seq: u16, skill: u32, target: EntityId| {
        bot.skill_cast(p::SkillCast {
            seq,
            skill,
            target: Some(target),
            point: None,
            power: None,
            status: None,
            familiar: None,
        })
        .unwrap();
        next(bot, |m| match m {
            S::SkillFire(fire) => fire.seq == Some(seq),
            S::SkillFailed(failure) => failure.seq == Some(seq),
            _ => false,
        })
        .await
    };
    let refused =
        |message: &S| matches!(message, S::SkillFailed(failure) if failure.code == p::SkillCode::BadTarget);
    // Outside a match the two are friends by nation.
    let outside = cast(&mut a_bot, 1, 1, b_entity).await;
    assert!(refused(&outside), "{outside:?}");
    open_arena(&mut a_bot, npc).await;
    let room = create_arena(&mut a_bot, npc, Ok).await.unwrap();
    open_arena(&mut b_bot, npc).await;
    joined(&mut b_bot, npc, room).await;
    ready(&mut a_bot, &mut b_bot).await;
    open_arena(&mut viewer, npc).await;
    move_on_result(
        &mut viewer,
        2,
        |bot| request_join(bot, npc, room, true, "key"),
        |m| match m {
            S::ArenaResult(reply) => {
                assert_eq!((reply.op, reply.code), (ArenaOp::Spectate, Ok));
                true
            }
            _ => false,
        },
    )
    .await;
    enter_team(&mut viewer, viewer_entity, 0, Some(7)).await;
    start_match(&mut a_bot).await;
    arena_move(&mut b_bot, 2).await;
    tokio::join!(
        enter_team(&mut a_bot, a_entity, 2, Some(7)),
        enter_team(&mut b_bot, b_entity, 6, Some(7))
    );
    let harm = cast(&mut a_bot, 2, 1, b_entity).await;
    assert!(
        matches!(&harm, S::SkillFire(fire) if fire.target == Some(b_entity)),
        "{harm:?}"
    );
    let help = cast(&mut a_bot, 3, 2, b_entity).await;
    assert!(refused(&help), "{help:?}");
    // The stadium zone has no spawns of its own: a copy of template 8 is placed there.
    let CombatTestReply::Spawned(enemy) = timeout(
        WATCHDOG,
        world.server().test_combat(
            WORLD,
            2,
            CombatTestCommand::SpawnCopy {
                template: 8,
                at: [7.0, 0.0, 5.0],
            },
        ),
    )
    .await
    .unwrap()
    .unwrap() else {
        unreachable!()
    };
    let fighter = cast(&mut a_bot, 4, 1, enemy).await;
    assert!(
        matches!(&fighter, S::SkillFire(fire) if fire.target == Some(enemy)),
        "{fighter:?}"
    );
    let spectator = cast(&mut viewer, 1, 1, enemy).await;
    assert!(refused(&spectator), "{spectator:?}");
    drop((a_bot, b_bot, viewer));
    world.end().await;
}

/// WAR-084: a spectator may not strike, an NPC included. Its auto-attack at an attackable NPC of
/// another nation, placed on the spectator's own spot in the stands, deals nothing, while a
/// fighter's auto-attack at the same NPC kills it.
#[tokio::test]
async fn war_084_a_spectators_auto_attack_at_an_npc_deals_nothing() {
    use p::{ArenaOp, WkcCode::Ok};
    let _timed = Timed::start("war_084_spectator_npc");
    // Template 8: a nation-2 NPC, which players of nation 1 may strike.
    let content = content(true, 1)
        .templates("[[row]]\nid=7\nkind='npc'\n[[row]]\nid=8\nnation=2\n")
        .combat("[[row]]\nid=7\nhp_max=20\nfeature='arenas'\n[[row]]\nid=8\nhp_max=20\n");
    let world = World::start_restartable(content, |config| {
        config.limits.rate_war_burst = 100;
    })
    .await;
    let a = world.player(Seed::new("Alice").at(4.0, 4.0).money(10)).await;
    let b = world.player(Seed::new("Bobby").at(4.0, 4.0).money(10)).await;
    let c = world.player(Seed::new("Cecil").at(4.0, 4.0).money(10)).await;
    let (mut a_bot, a_entity, entry) = world.join("Alice", a).await;
    let (mut b_bot, b_entity, _) = world.join("Bobby", b).await;
    let (mut viewer, viewer_entity, _) = world.join("Cecil", c).await;
    let npc = entry.npcs().find(|npc| npc.template == 7).unwrap().id;
    open_arena(&mut a_bot, npc).await;
    let room = create_arena(&mut a_bot, npc, Ok).await.unwrap();
    open_arena(&mut b_bot, npc).await;
    joined(&mut b_bot, npc, room).await;
    ready(&mut a_bot, &mut b_bot).await;
    open_arena(&mut viewer, npc).await;
    let stands = move_on_result(
        &mut viewer,
        2,
        |bot| request_join(bot, npc, room, true, "key"),
        |m| match m {
            S::ArenaResult(reply) => {
                assert_eq!((reply.op, reply.code), (ArenaOp::Spectate, Ok));
                true
            }
            _ => false,
        },
    )
    .await;
    enter_team(&mut viewer, viewer_entity, 0, Some(7)).await;
    let field = start_match(&mut a_bot).await;
    arena_move(&mut b_bot, 2).await;
    tokio::join!(
        enter_team(&mut a_bot, a_entity, 2, Some(7)),
        enter_team(&mut b_bot, b_entity, 6, Some(7))
    );
    let combat = async |command: CombatTestCommand| {
        timeout(WATCHDOG, world.server().test_combat(WORLD, 2, command))
            .await
            .unwrap()
            .unwrap()
    };
    // The stadium zone has no spawns of its own: a copy of template 8 on the spectator.
    let CombatTestReply::Spawned(enemy) = combat(CombatTestCommand::SpawnCopy {
        template: 8,
        at: stands.position,
    })
    .await
    else {
        unreachable!()
    };
    viewer.attack_start(enemy).unwrap();
    let seen = ticks(&world, &mut viewer, viewer_entity, 10).await;
    assert!(
        !seen.iter().any(|m| matches!(m, S::AttackResult(_) | S::Death(_))),
        "{seen:?}"
    );

    // The same NPC on the fighter's spot: its auto-attack kills it.
    combat(CombatTestCommand::MoveNpc(enemy, field.position)).await;
    a_bot.attack_start(enemy).unwrap();
    ticking(
        &world,
        &mut a_bot,
        |m| matches!(m, S::Death(death) if death.id == enemy),
    )
    .await;
    drop((a_bot, b_bot, viewer));
    world.end().await;
}
