use super::*;
use cs_formats::zone::{Area, AreaAction, AreaShape};
use cs_storage::{InventorySlot, ItemInstance, ItemPlace};

const NPC: &str = "format=1
start={position=[4,0,4],heading=0}
[[spawn]]
template=7
position=[4,0,5]
";

fn arena_release(seconds: u32, stands: bool, rooms: u8) -> BuiltRelease {
    let places = if stands { "stands=[9]\nhostility=7" } else { "" };
    let profile = format!(
        "[arena]
rooms={rooms}
group_size=2
stadiums=1
stadium_zones=[2]
{places}
rules=2
rule_kinds=['chief','survival']
stake_max=5
stake_step=5
[clan_battle]
max_seconds={seconds}"
    );
    let mut zone = Zone::from_slice(&minimal_valid_zone_bytes()).unwrap();
    zone.header.sub_cell_size = 32.0;
    zone.areas = [(0, [4.0, 4.0]), (1, [5.0, 4.0]), (9, [6.0, 4.0])]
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
    build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("war", &profile)),
        replace_assets: BTreeMap::from([("zones/synthetic.cszone", zone.to_bytes().unwrap())]),
        extra_files: BTreeMap::from([
            ("zones/synthetic.cszsrv", NPC),
            ("tables/hostility.toml", "[[row]]\nid=7\nplayers='not_team'"),
            (
                "profile/profile.toml",
                "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks','war','items']",
            ),
            ("profile/items.toml", "[inventory]\nmoney_max=10"),
            ("tables/npc_templates.toml", "[[row]]\nid=7\nkind='npc'\n"),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid=7\nhp_max=20\nfeature='arenas'",
            ),
            (
                "tables/inventory_areas.toml",
                "[[row]]\nid=0\nkey='worn'\nkind='worn'\n[[row]]\nid=1\nkey='bag'\nkind='bag'\nsize=1",
            ),
            (
                "tables/items.toml",
                "[[row]]\nid=2001\nname='items.ration'\nstack_max=8\n[[row]]\nid=2002\nname='items.other'\nstack_max=8",
            ),
            (
                "profile/rules/arena.luau",
                r#"return {
                hit_chance = function() return "normal" end,
                damage = function() return {hp = 100, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
            }"#,
            ),
        ]),
        ..Default::default()
    })
}

fn give_item(db: &SqliteStorage, who: CharId, item: u32) -> u64 {
    let serial = db.reserve_item_serials(WORLD).unwrap().start;
    let mut state = db.load_character(who).unwrap().unwrap().state;
    state.inventory = vec![InventorySlot {
        place: ItemPlace { area: 1, index: 0 },
        item: ItemInstance {
            serial,
            item,
            count: 3,
            durability: 0,
            state: 0,
            expires: None,
            props: vec![],
        },
    }]
    .into();
    db.save_character_state(who, &state).unwrap();
    serial
}

async fn arena_bot(server: &Server, tls: BotTls, name: &str, id: CharId) -> (Bot, p::EntityId, p::EntityId) {
    let mut bot = world(server, tls, name).await;
    let entry = bot.select_character(id.0).await.unwrap();
    let zone = bot.zone_ready(entry.zone).await.unwrap();
    let npc = zone.npcs().find(|npc| npc.template == 7).unwrap().id;
    (bot, entry.entity, npc)
}

async fn open_arena(bot: &mut Bot, npc: p::EntityId) -> p::ArenaList {
    bot.interact(npc).unwrap();
    let S::ArenaList(rooms) = next(bot, |m| matches!(m, S::ArenaList(_))).await else {
        unreachable!()
    };
    rooms
}

async fn arena_reply(bot: &mut Bot, op: p::ArenaOp, code: p::WkcCode) {
    let S::ArenaResult(result) = next(
        bot,
        |msg| matches!(msg, S::ArenaResult(result) if result.op == op),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(result.code, code);
}

async fn create_arena(bot: &mut Bot, npc: p::EntityId, code: p::WkcCode) -> Option<u16> {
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
    let S::Lobby(lobby) = next(bot, |msg| matches!(msg, S::Lobby(_))).await else {
        unreachable!()
    };
    assert!(lobby.manager_is_you);
    Some(lobby.room)
}

fn request_join(bot: &Bot, npc: p::EntityId, room: u16, spectate: bool, password: &str) {
    bot.send(C::ArenaJoin(p::ArenaJoin {
        npc,
        room,
        spectate,
        password: Some(password.into()),
    }))
    .unwrap();
}

async fn joined(bot: &mut Bot, npc: p::EntityId, room: u16) {
    request_join(bot, npc, room, false, "key");
    arena_reply(bot, p::ArenaOp::Join, p::WkcCode::Ok).await;
}

async fn lobby_reply(bot: &mut Bot, action: p::LobbyActionKind, code: p::WkcCode) {
    let S::LobbyResult(reply) = next(bot, |msg| matches!(msg, S::LobbyResult(r) if r.action == action)).await
    else {
        unreachable!()
    };
    assert_eq!(reply.code, code, "{action:?}");
}

async fn lobby(bot: &mut Bot, action: p::LobbyActionKind, code: p::WkcCode) {
    bot.send(C::LobbyAction(p::LobbyAction { action })).unwrap();
    lobby_reply(bot, action, code).await;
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

#[cfg(feature = "test-hooks")]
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

async fn enter_team(bot: &mut Bot, id: p::EntityId, flags: u8, hostility: Option<u8>) {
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

async fn move_on_result(
    bot: &mut Bot,
    zone: u16,
    send: impl FnOnce(&Bot),
    is_reply: impl Fn(&S) -> bool,
    delay: Option<&cs_storage::WriteDelayHandle>,
) -> p::ZoneChange {
    let relevant = |message: &S| matches!(message, S::ZoneChange(_)) || is_reply(message);
    let first = async {
        send(bot);
        next(bot, relevant).await
    };
    // The write must precede both the request reply and the transfer notification.
    let mut message = match delay {
        Some(delay) => slowed_war_write(delay, first).await,
        None => first.await,
    };
    let mut change = None;
    let mut replied = false;
    loop {
        if let S::ZoneChange(movement) = message {
            assert_eq!(movement.zone, zone);
            change = Some(movement);
        } else {
            replied = true;
        }
        if replied && let Some(change) = change {
            return change;
        }
        message = next(bot, relevant).await;
    }
}

async fn start_match(a: &mut Bot, delay: Option<&cs_storage::WriteDelayHandle>) -> p::ZoneChange {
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
        delay,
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

async fn saved_state(server: &Server, id: CharId) -> cs_storage::CharacterState {
    server
        .storage()
        .load_character(id)
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .state
}

#[tokio::test]
async fn q1030_interact_honors_talk_on_feature_npcs() {
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "zones/synthetic.cszsrv",
                "format=1\nstart={position=[4,0,4],heading=0}\n[[spawn]]\ntemplate=7\nposition=[4,0,5]\n[[spawn]]\ntemplate=8\nposition=[5,0,4]",
            ),
            ("tables/npc_templates.csv", "id,kind\n7,npc\n8,npc\n"),
            (
                "tables/npc_combat.csv",
                "id,feature,menu,talk\n7,arenas,1,none\n8,arenas,,action\n",
            ),
            (
                "tables/npc_menus.toml",
                "[[row]]\nid=1\nchoices=[{control='arenas',action='arenas'}]",
            ),
        ]),
        ..Default::default()
    });
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Alice"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let alice = setup(&db, "Alice", "Fighter", 1, [4.0, 0.0, 4.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let mut bot = world(&server, tls, "Alice").await;
    let entry = bot.select_character(alice.0).await.unwrap();
    let zone = bot.zone_ready(entry.zone).await.unwrap();
    let npc = |template| zone.npcs().find(|npc| npc.template == template).unwrap().id;

    let silent = npc(7);
    bot.interact(silent).unwrap();
    crate::network_support::zone_barrier(&mut bot, silent, |msg| {
        matches!(msg, S::NpcMenu(_) | S::ArenaList(_) | S::EntityAction(_))
    })
    .await;

    let action = npc(8);
    bot.interact(action).unwrap();
    let reply = next(&mut bot, |msg| {
        matches!(msg, S::ArenaList(_) | S::EntityAction(_))
    })
    .await;
    assert!(matches!(reply, S::EntityAction(reply) if reply.id == action));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_war_10_arena_chief_positions_stakes_bets_and_team_flags() {
    use p::{ArenaOp, LobbyActionKind::*, WkcCode::*};
    let release = arena_release(30, true, 5);
    let (_directory, _, mut config, tls) = fixture(&release);
    config.limits.rate_war_burst = 100;
    seed(&config, &["Alice", "Bobby", "Cecil", "Doris", "Ghost"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let [a, b, c, d, ghost] =
        ["Alice", "Bobby", "Cecil", "Doris", "Ghost"].map(|name| prepare_fighter(&db, name, 1, 1, 10));
    let serial = give_item(&db, b, 2001);
    give_item(&db, a, 2002);
    for id in [b, ghost] {
        let mut state = db.load_character(id).unwrap().unwrap().state;
        state.hp = if id == b { 1 } else { 0 };
        db.save_character_state(id, &state).unwrap();
    }
    drop(db);
    #[cfg(feature = "test-hooks")]
    let delay = cs_storage::WriteDelayHandle::new(Duration::ZERO);
    #[cfg(feature = "test-hooks")]
    let server = Server::start_with_write_delay(config, delay.clone())
        .await
        .unwrap();
    #[cfg(not(feature = "test-hooks"))]
    let server = Server::start(config).await.unwrap();
    let (mut a_bot, a_entity, npc) = arena_bot(&server, tls.clone(), "Alice", a).await;
    let (mut b_bot, b_entity, _) = arena_bot(&server, tls.clone(), "Bobby", b).await;
    let (mut c_bot, c_entity, _) = arena_bot(&server, tls.clone(), "Cecil", c).await;
    let (mut viewer, viewer_entity, _) = arena_bot(&server, tls.clone(), "Doris", d).await;
    let (mut ghost, _, _) = arena_bot(&server, tls.clone(), "Ghost", ghost).await;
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
    let reply = bet(&mut b_bot, 2, serial, Ok);
    #[cfg(feature = "test-hooks")]
    slowed_war_write(&delay, reply).await;
    #[cfg(not(feature = "test-hooks"))]
    reply.await;

    #[cfg(feature = "test-hooks")]
    let movement_delay = Some(&delay);
    #[cfg(not(feature = "test-hooks"))]
    let movement_delay = None;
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
        movement_delay,
    )
    .await;
    assert_eq!(movement.position, [6.0, 0.0, 4.0]);
    enter_team(&mut viewer, viewer_entity, 0, Some(7)).await;
    let movement = start_match(&mut a_bot, movement_delay).await;
    assert_eq!(movement.position, [4.0, 0.0, 4.0]);
    assert_eq!(arena_move(&mut b_bot, 2).await.position, [5.0, 0.0, 4.0]);
    assert_eq!(arena_move(&mut c_bot, 2).await.position, [4.0, 0.0, 4.0]);
    tokio::join!(
        enter_team(&mut a_bot, a_entity, 2, Some(7)),
        enter_team(&mut b_bot, b_entity, 6, Some(7)),
        enter_team(&mut c_bot, c_entity, 2, Some(7))
    );
    assert_eq!(saved_state(&server, a).await.money, 7);
    assert_eq!(saved_state(&server, b).await.money, 5);
    assert_eq!(saved_state(&server, c).await.money, 8);
    assert!(saved_state(&server, b).await.inventory.is_empty());

    viewer.attack_start(b_entity).unwrap();
    assert!(
        timeout(Duration::from_millis(400), async {
            loop {
                if matches!(b_bot.recv().await.unwrap(), S::Death(_)) {
                    break;
                }
            }
        })
        .await
        .is_err()
    );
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
        None,
    )
    .await;
    assert_eq!(movement.position, [4.0, 0.0, 4.0]);
    viewer.zone_ready(1).await.unwrap();

    drop(c_bot);
    next(
        &mut a_bot,
        |m| matches!(m, S::EntityDespawn(d) if d.id == c_entity),
    )
    .await;
    a_bot.attack_start(b_entity).unwrap();
    next(
        &mut b_bot,
        |m| matches!(m, S::Death(death) if death.id == b_entity),
    )
    .await;
    for (bot, id) in [(&mut a_bot, a_entity), (&mut b_bot, b_entity)] {
        arena_reply(bot, ArenaOp::Leave, Ok).await;
        next(
            bot,
            |m| matches!(m, S::EntityStanding(s) if s.id == id && s.standing.flags & 6 == 0),
        )
        .await;
        arena_move(bot, 1).await;
        bot.zone_ready(1).await.unwrap();
    }
    let winner = saved_state(&server, a).await;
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
    assert_eq!(saved_state(&server, b).await.money, 5);

    let (mut c_bot, entry) = enter(&server, tls, "Cecil", c).await;
    assert_eq!(entry.zone, 1);
    assert_eq!(saved_state(&server, c).await.money, 10);
    let offline_overflow = arena_mail(&mut c_bot).await;
    assert_eq!(offline_overflow.letters.len(), 1);
    assert_eq!(offline_overflow.letters[0].money, 3);
    server.shutdown().await.unwrap();
}

async fn setup_two_member_match(a: &mut Bot, b: &mut Bot, npc: p::EntityId, serial: u64) {
    use p::{LobbyActionKind::*, WkcCode::*};
    open_arena(a, npc).await;
    let room = create_arena(a, npc, Ok).await.unwrap();
    open_arena(b, npc).await;
    joined(b, npc, room).await;
    ready(a, b).await;
    lobby(a, RuleUp, Ok).await;
    ready(a, b).await;
    lobby(a, StakeUp, Ok).await;
    ready(a, b).await;
    bet(b, 2, serial, Ok).await;
}

#[tokio::test]
async fn t_war_10_arena_survival_draw_refunds_stakes_and_bet() {
    use p::{ArenaOp, WkcCode::*};
    let release = arena_release(2, false, 5);
    let (_directory, _, mut config, tls) = fixture(&release);
    config.limits.rate_war_burst = 100;
    seed(&config, &["Alice", "Bobby"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let a = prepare_fighter(&db, "Alice", 1, 1, 10);
    let b = prepare_fighter(&db, "Bobby", 1, 1, 10);
    let serial = give_item(&db, b, 2001);
    drop(db);
    let path = config.storage.path.clone();
    let server = Server::start(config).await.unwrap();
    let (mut a_bot, a_entity, npc) = arena_bot(&server, tls.clone(), "Alice", a).await;
    let (mut b_bot, b_entity, _) = arena_bot(&server, tls, "Bobby", b).await;
    setup_two_member_match(&mut a_bot, &mut b_bot, npc, serial).await;
    assert_eq!(start_match(&mut a_bot, None).await.position, [16.0, 0.0, 16.0]);
    assert_eq!(arena_move(&mut b_bot, 2).await.position, [16.0, 0.0, 16.0]);
    tokio::join!(
        enter_team(&mut a_bot, a_entity, 2, None),
        enter_team(&mut b_bot, b_entity, 6, None)
    );
    assert_eq!(
        (
            saved_state(&server, a).await.money,
            saved_state(&server, b).await.money
        ),
        (5, 5)
    );
    assert!(saved_state(&server, b).await.inventory.is_empty());
    tokio::join!(
        arena_reply(&mut a_bot, ArenaOp::Leave, Ok),
        arena_reply(&mut b_bot, ArenaOp::Leave, Ok)
    );
    let b_state = saved_state(&server, b).await;
    assert_eq!((saved_state(&server, a).await.money, b_state.money), (10, 10));
    assert_eq!(b_state.inventory[0].item.serial, serial);
    server.shutdown().await.unwrap();

    // ISV-110: each stake and the bet leave once as `war`, and each comes back once as `war`.
    let sql = rusqlite::Connection::open(&path).unwrap();
    type Row = (Option<i64>, Option<i64>, i64, Option<i64>);
    let mut rows: Vec<Row> = sql
        .prepare("SELECT from_character, to_character, money, serial FROM item_log WHERE kind = 'war'")
        .unwrap()
        .query_map([], |row| {
            std::result::Result::Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    rows.sort();
    let (a, b, serial) = (
        Some(i64::try_from(a.0).unwrap()),
        Some(i64::try_from(b.0).unwrap()),
        Some(i64::try_from(serial).unwrap()),
    );
    let mut expected = vec![
        (a, None, 5, None),
        (b, None, 5, None),
        (b, None, 0, serial),
        (None, a, 5, None),
        (None, b, 5, None),
        (None, b, 0, serial),
    ];
    expected.sort();
    assert_eq!(rows, expected);
}

#[tokio::test]
async fn t_war_10_arena_restart_refunds_escrow_by_mail_once() {
    let release = arena_release(30, false, 5);
    let (_directory, _, mut config, tls) = fixture(&release);
    config.limits.rate_war_burst = 100;
    seed(&config, &["Alice", "Bobby"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let a = prepare_fighter(&db, "Alice", 1, 1, 10);
    let b = prepare_fighter(&db, "Bobby", 1, 1, 10);
    let serial = give_item(&db, b, 2001);
    drop(db);
    let server = Server::start(config.clone()).await.unwrap();
    let (mut a_bot, a_entity, npc) = arena_bot(&server, tls.clone(), "Alice", a).await;
    let (mut b_bot, b_entity, _) = arena_bot(&server, tls.clone(), "Bobby", b).await;
    setup_two_member_match(&mut a_bot, &mut b_bot, npc, serial).await;
    start_match(&mut a_bot, None).await;
    arena_move(&mut b_bot, 2).await;
    tokio::join!(
        enter_team(&mut a_bot, a_entity, 2, None),
        enter_team(&mut b_bot, b_entity, 6, None)
    );
    assert_eq!(saved_state(&server, b).await.money, 5);
    assert!(saved_state(&server, b).await.inventory.is_empty());
    server.shutdown().await.unwrap();
    drop((a_bot, b_bot));

    for _ in 0..2 {
        let server = Server::start(config.clone()).await.unwrap();
        for (name, id, count) in [("Alice", a, 1), ("Bobby", b, 2)] {
            let (mut bot, entry) = enter(&server, tls.clone(), name, id).await;
            assert_eq!(entry.zone, 1);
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
        server.shutdown().await.unwrap();
    }
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_war_10_arena_clan_refusals_and_empty_room_timeout() {
    use super::super::clans::seed_clan;
    use p::{ArenaOp, LobbyActionKind::*, WkcCode::*};
    let release = arena_release(30, false, 1);
    let (_directory, _, mut config, tls) = fixture(&release);
    config.limits.rate_war_burst = 100;
    let clock = config.war.set_clock_for_test(10_000);
    seed(&config, &["Alice", "Bobby", "Cecil", "Doris"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let [a, b, c, d] = ["Alice", "Bobby", "Cecil", "Doris"]
        .map(|name| prepare_fighter(&db, name, 1, 1, if name == "Bobby" { 1 } else { 10 }));
    seed_clan(&db, &[a], "Amber");
    seed_clan(&db, &[b], "Azure");
    seed_clan(&db, &[c], "Ivory");
    let serial = give_item(&db, b, 2001);
    drop(db);
    let delay = cs_storage::WriteDelayHandle::new(Duration::ZERO);
    let server = Server::start_with_write_delay(config, delay.clone())
        .await
        .unwrap();
    let (mut a_bot, _, npc) = arena_bot(&server, tls.clone(), "Alice", a).await;
    let (mut b_bot, _, _) = arena_bot(&server, tls.clone(), "Bobby", b).await;
    let (mut c_bot, _, _) = arena_bot(&server, tls.clone(), "Cecil", c).await;
    let (mut d_bot, _, _) = arena_bot(&server, tls, "Doris", d).await;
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
    slowed_war_write(&delay, remove_bet(&mut b_bot, 2, Ok)).await;
    assert_eq!(saved_state(&server, b).await.inventory[0].item.serial, serial);
    bet(&mut b_bot, 2, serial, Ok).await;
    lobby(&mut a_bot, Start, NotEnoughMoney).await;
    assert_eq!(saved_state(&server, a).await.money, 10);
    assert_eq!(saved_state(&server, b).await.money, 1);
    assert!(saved_state(&server, b).await.inventory.is_empty());
    slowed_war_write(&delay, lobby(&mut a_bot, Leave, Ok)).await;
    arena_reply(&mut b_bot, ArenaOp::Leave, Cancelled).await;
    assert_eq!(saved_state(&server, b).await.inventory[0].item.serial, serial);

    clock.set(10_059);
    assert!(create_arena(&mut d_bot, npc, Full).await.is_none());
    clock.set(10_060);
    timeout(WAIT, async {
        loop {
            // The room disappears when the world actor next advances the clock.
            d_bot
                .send(C::ArenaCreate(p::ArenaCreate {
                    npc,
                    kind: p::ArenaKind::Single,
                    name: "Fresh room".into(),
                    password: None,
                }))
                .unwrap();
            let S::ArenaResult(result) = next(
                &mut d_bot,
                |m| matches!(m, S::ArenaResult(r) if r.op == ArenaOp::Create),
            )
            .await
            else {
                unreachable!()
            };
            if result.code == Ok {
                break;
            }
            assert_eq!(result.code, Full);
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .unwrap();
    server.shutdown().await.unwrap();
}
