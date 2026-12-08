//! Stat reset, zone objects, binds, warps, world variables and the GM world commands (specs/48
//! §7, §8, §9, §11) on the running server: the ports of `tests/chat_gm/world_services.rs`.

use cs_bot::proto::{self, ClientMessage, InventoryReason, ObjectCode, StatResetCode, WarpCode};
use cs_storage::world::{WorldRequest, WorldResponse};

use super::*;

const OBJECTS: &str = "
[[bind]]
id=1
nation=0
position=[6.0,0.0,6.0]
heading=0.0
radius=0.0
[[bind]]
id=1
nation=1
position=[7.0,0.0,7.0]
heading=0.0
radius=0.0
[[object]]
event_id=1
position=[4.0,0.0,4.0]
service='bind'
nation=1
bind=1
[[object]]
event_id=2
position=[27.0,0.0,27.0]
service='bind'
nation=0
bind=1
[[object]]
event_id=3
position=[4.0,0.0,4.0]
service='warp'
nation=0
[[object]]
event_id=8
position=[4.0,0.0,4.0]
service='warp'
nation=1
[[object]]
event_id=6
position=[4.0,0.0,4.0]
service='none'
nation=0
[[object]]
event_id=7
position=[4.0,0.0,4.0]
service='event'
nation=0
event=1
[[warp]]
id=40
trigger={object=3}
name='warp.test'
to_zone=1
price=10
to_position=[6.0,0.0,4.0]
[[warp]]
id=42
trigger={object=8}
name='warp.gate'
to_zone=1
to_position=[6.0,0.0,4.0]
[[warp]]
id=41
trigger={object=3}
name='warp.restricted'
to_zone=2
min_level=2
to_position=[6.0,0.0,4.0]
[[switch]]
object=4
gate=5
kind='lever'
nation=1
block=[8.0,8.0,12.0,12.0]
[[spawn]]
template=1
position=[5.0,0.0,4.0]
heading=0.0
zone_object=4
[[spawn]]
template=1
position=[8.0,0.0,8.0]
heading=0.0
zone_object=5
[[spawn]]
template=2
position=[4.0,0.0,5.0]
heading=0.0
[[spawn]]
template=3
position=[4.0,0.0,6.0]
heading=0.0
";

const STAT_RULES: &str = "
return {
    stat_reset_price = function(c) return 10 + c.money end,
    stat_reset_check = function(c)
        if c.money == 1 then return 'equipped' end
        if c.money == 2 then return 'nothing_to_reset' end
        if c.money == 3 then return 'level' end
        if c.money == 4 then return 'class' end
        if c.money == 5 then return 'other' end
        return 'ok'
    end,
    stat_reset = function() return { base_stats = { free_stat_points = 0 }, free_points = 42 } end,
}
";
const STAT_SUCCESS: &str = "
return {
    stat_reset_price = function() return 12 end,
    stat_reset = function() return { base_stats = {}, free_points = 42 } end,
}
";
const DERIVE: &str = r#"
return { derive_stats = function(c)
    return { hp_max = 100, mp_max = 51, attack_interval = 1.5, attack_reach = 2,
             values = { move_speed = 40 } }
end }
"#;

const SCHEDULES: &str = "
[[row]]
id=1
when='every'
every=20
action='notice'
kind='test'
text='notice.scheduled'
args=['value', '@test.label', '@@literal']
to='world'
[[row]]
id=2
when='every'
every=3600
action='event'
event=2
";

const EVENTS: &str = "
format=1
[[event]]
id=1
do=[{op='set_var',name='ran',add=1}]
[[event]]
id=2
when=[{op='world_var',name='trace',min=81,max=81}]
do=[{op='run',event=3}]
[[event]]
id=3
do=[{op='set_world_var',name='trace',add=4},{op='set_world_var',name='schedule.ran',value=1}]
";

fn services_content(values: &str, rules: &str) -> Content {
    Content::new()
        .file(
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.9'\n[parts]\nvalues = ['looks', 'quests_party']\n",
        )
        .file("profile/world/quests_party.toml", values)
        .file("profile/rules/world_services.luau", rules)
        .file(
            "profile/rules/regen.luau",
            "return { regen = function() return {hp = 0, mp = 0} end }",
        )
        .file("profile/rules/derive_stats.luau", DERIVE)
        .zone(OBJECTS)
        .templates("[[row]]\nid=1\nkind='npc'\n[[row]]\nid=2\nkind='npc'\n[[row]]\nid=3\nkind='npc'\n")
        .combat("[[row]]\nid=1\ntalk='none'\n[[row]]\nid=2\nmenu=1\n[[row]]\nid=3\ntalk='class_change'")
        .file(
            "tables/npc_menus.toml",
            "[[row]]\nid=1\nchoices=[{control='stat',action='stat_reset'},{control='skill',action='skill_reset'},\
             {control='class',action='class_change'}]",
        )
        .file("tables/stats.toml", "[[row]]\nid=30\nkey='free_stat_points'")
        .file("tables/schedules.toml", SCHEDULES)
        .file("tables/quests.toml", "[[row]]\nid=7\ntitle='quests.npc_default'")
        .file(
            "tables/quest_steps.toml",
            "[[row]]\nquest=7\nstep=1\nvariant=0\n[[row]]\nquest=7\nstep=2\nvariant=0\nkills=[{templates=[1],count=10}]",
        )
        .file("tables/levels.toml", "[[row]]\nlevel=1\nexperience=100")
        .file("events/global.csevt", EVENTS)
}

async fn services_world(values: &str, rules: &str) -> World {
    World::start_with(services_content(values, rules), |config| {
        config.worlds[0].simulation_seed = Some(13);
    })
    .await
}

/// The operator at the objects (4, 0, 4).
async fn operator(world: &World, name: &str, gm: GmLevel) -> (Bot, EntityId, ZoneEntry) {
    let id = world.player(Seed::new(name).gm(gm).at(4.0, 4.0)).await;
    world.join(name, id).await
}

/// The next message that is not a `ServerClock` or a login's social list, for replies whose
/// order matters.
async fn next(bot: &mut Bot) -> ServerMessage {
    message(bot, |message| {
        (!matches!(
            message,
            ServerMessage::ServerClock(_)
                | ServerMessage::BlockList(_)
                | ServerMessage::MailNotify(_)
                | ServerMessage::FriendStatus(_)
        ))
        .then_some(message)
    })
    .await
}

async fn stat_result(bot: &mut Bot) -> proto::StatResetResult {
    message(bot, |message| match message {
        ServerMessage::StatResetResult(result) => Some(result),
        _ => None,
    })
    .await
}

fn interact(bot: &Bot, target: EntityId) {
    bot.send(ClientMessage::Interact(proto::Interact { target }))
        .unwrap();
}

/// NQS-091: outside a menu's session the reset is `too_far`; the quote carries
/// `stat_reset_price` and `stat_reset_check`'s code; a request at another price is
/// `price_changed`, then the check's code, then `not_enough_money`. NQS-090: `talk =
/// class_change` and the menu's class and skill choices route to specs/47's offers.
#[tokio::test]
async fn nqs_090_091_stat_reset_quote_refusals_and_dispatch() {
    let _timed = Timed::start("nqs_091");
    let world = services_world("", STAT_RULES).await;
    let (mut bot, _, entry) = operator(&world, "Operator", GmLevel::GameMaster).await;
    let menu = entry.npcs().find(|spawn| spawn.position[2] == 5.0).unwrap().id;
    let class = entry.npcs().find(|spawn| spawn.position[2] == 6.0).unwrap().id;
    let quote = |bot: &Bot| {
        bot.stat_reset(proto::StatReset {
            npc: menu,
            query: true,
            price: 0,
        })
        .unwrap();
    };
    quote(&bot);
    assert_eq!(stat_result(&mut bot).await.code, StatResetCode::TooFar);
    interact(&bot, class);
    let offer = message(&mut bot, |message| match message {
        ServerMessage::ClassChangeOffer(value) => Some(value),
        _ => None,
    })
    .await;
    assert!(matches!(offer.code, proto::ClassChangeOfferCode::None));
    interact(&bot, menu);
    message(&mut bot, |message| {
        matches!(message, ServerMessage::NpcMenu(_)).then_some(())
    })
    .await;
    bot.class_change_query(menu).unwrap();
    message(&mut bot, |message| {
        matches!(message, ServerMessage::ClassChangeOffer(_)).then_some(())
    })
    .await;
    bot.query_skill_reset(menu).unwrap();
    message(&mut bot, |message| {
        matches!(message, ServerMessage::SkillResetResult(_)).then_some(())
    })
    .await;
    quote(&bot);
    let quoted = stat_result(&mut bot).await;
    assert_eq!((quoted.price, quoted.code), (10, StatResetCode::Ok));
    for (money, code) in [
        (1, StatResetCode::Equipped),
        (2, StatResetCode::NothingToReset),
        (3, StatResetCode::Level),
        (4, StatResetCode::Class),
        (5, StatResetCode::Other),
    ] {
        gm(&mut bot, &format!("money {money}")).await;
        quote(&bot);
        let result = stat_result(&mut bot).await;
        assert_eq!((result.price, result.code), (10 + money, code));
    }
    for (price, code) in [(10, StatResetCode::PriceChanged), (15, StatResetCode::Other)] {
        bot.stat_reset(proto::StatReset {
            npc: menu,
            query: false,
            price,
        })
        .unwrap();
        assert_eq!(stat_result(&mut bot).await.code, code);
    }
    gm(&mut bot, "money 6").await;
    bot.stat_reset(proto::StatReset {
        npc: menu,
        query: false,
        price: 16,
    })
    .unwrap();
    assert_eq!(stat_result(&mut bot).await.code, StatResetCode::NotEnoughMoney);
    world.end().await;
}

/// NQS-091: a paid reset takes the price and sets the stats `stat_reset` returns in one
/// transaction; the replies are `InventoryUpdate { fee, money }`, `SelfStats`, then
/// `StatResetResult { ok, free_points }`, and storage holds the result.
#[tokio::test]
async fn nqs_091_paid_reset_fee_stats_and_result_after_storage() {
    let _timed = Timed::start("nqs_091_paid");
    let world = services_world("", STAT_SUCCESS).await;
    let id = world
        .player(
            Seed::new("Operator")
                .gm(GmLevel::GameMaster)
                .at(4.0, 4.0)
                .money(20),
        )
        .await;
    let (mut bot, _, entry) = world.join("Operator", id).await;
    let menu = entry.npcs().find(|spawn| spawn.position[2] == 5.0).unwrap().id;
    interact(&bot, menu);
    message(&mut bot, |message| {
        matches!(message, ServerMessage::NpcMenu(_)).then_some(())
    })
    .await;
    bot.stat_reset(proto::StatReset {
        npc: menu,
        query: false,
        price: 12,
    })
    .unwrap();
    assert!(
        matches!(next(&mut bot).await, ServerMessage::InventoryUpdate(update)
            if update.reason == InventoryReason::Fee && update.money == Some(8))
    );
    assert!(matches!(next(&mut bot).await, ServerMessage::SelfStats(_)));
    let result = stat_result(&mut bot).await;
    assert_eq!((result.code, result.free_points), (StatResetCode::Ok, 42));
    let state = world.saved(id).await;
    assert_eq!(state.money, 8);
    assert!(state.stats.iter().any(|stat| stat.id == 30 && stat.value == 42));
    world.end().await;
}

async fn object(bot: &mut Bot, event_id: u32) -> proto::ObjectResult {
    bot.object_use(proto::ObjectUse { event_id }).unwrap();
    message(bot, |message| match message {
        ServerMessage::ObjectResult(result) => Some(result),
        _ => None,
    })
    .await
}

/// NQS-101: using an object of another nation is `nation`, one out of range `too_far`, an
/// unknown one `failed`; a bind object sets the saved bind (`ok`); an event object runs its event;
/// a switch's `event_id` acts as the switch, and `none` sends nothing. NQS-103: the lever and its
/// gate show the `open` bit. NQS-102: the saved bind is durable and a death in its zone respawns
/// at the bind of the character's nation; a dead character may not use objects.
#[tokio::test]
async fn nqs_101_102_103_objects_bind_lever_and_saved_respawn() {
    let _timed = Timed::start("nqs_101");
    let world = services_world("", STAT_SUCCESS).await;
    let id = world
        .player(Seed::new("Operator").gm(GmLevel::GameMaster).at(4.0, 4.0))
        .await;
    let (mut bot, entity, _) = world.join("Operator", id).await;
    let visitor = world
        .player(Seed {
            nation: 2,
            ..Seed::new("Visitor").at(4.0, 4.0)
        })
        .await;
    let (mut visitor_bot, _, _) = world.join("Visitor", visitor).await;
    assert_eq!(object(&mut visitor_bot, 1).await.code, ObjectCode::Nation);
    assert_eq!(object(&mut bot, 2).await.code, ObjectCode::TooFar);
    let bound = object(&mut bot, 1).await;
    assert_eq!((bound.event_id, bound.code), (1, ObjectCode::Ok));
    assert_eq!(object(&mut bot, 999).await.code, ObjectCode::Failed);
    assert_eq!(object(&mut bot, 7).await.code, ObjectCode::Ok);
    assert_eq!(gm(&mut bot, "var ran").await, "ran = 1");
    bot.object_use(proto::ObjectUse { event_id: 4 }).unwrap();
    for _ in 0..2 {
        let state = message(&mut bot, |message| match message {
            ServerMessage::EntityState(state) => Some(state),
            _ => None,
        })
        .await;
        assert_ne!(state.state & proto::entity_state_bits::OPEN, 0);
    }
    bot.object_use(proto::ObjectUse { event_id: 6 }).unwrap();
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::ObjectResult(_))),
        "{seen:?}"
    );
    assert_eq!(world.saved(id).await.events.bind, Some((1, 1)));

    gm(&mut bot, "kill Operator").await;
    assert_eq!(object(&mut bot, 1).await.code, ObjectCode::Failed);
    bot.respawn_request().unwrap();
    let respawn = message(&mut bot, |message| match message {
        ServerMessage::Respawn(value) => Some(value),
        _ => None,
    })
    .await;
    assert_eq!(respawn.position, [7.0, 0.0, 7.0]);
    world.end().await;
}

/// MSG-060, NQS-007, NQS-101: death closes a live warp offer (`NpcWindowClose { warp, dead }`),
/// so a dead character's `WarpChoose` with that offer's token moves nothing and is not answered,
/// and the token is still dead after the respawn. A dead character's `ObjectUse` of a bind or a
/// warp object is answered `failed` (no bind saved, no `WarpList`); one of a switch or its gate
/// is answered as WAR-052 answers a dead player, `{ switch, not_allowed }` with the switch's
/// object (specs/32's note on specs/48's objects), and opens nothing.
#[tokio::test]
async fn msg_060_dead_warp_choice_and_object_use_are_refused_and_move_nothing() {
    let _timed = Timed::start("msg_060_dead_objects");
    let world = services_world("[warp]\nalways_list=true", STAT_SUCCESS).await;
    let id = world
        .player(
            Seed::new("Operator")
                .gm(GmLevel::GameMaster)
                .at(4.0, 4.0)
                .money(10),
        )
        .await;
    let (mut bot, entity, _) = world.join("Operator", id).await;
    let offer = warp_offer(&mut bot).await;
    bot.gm_command("kill Operator").unwrap();
    let (mut closed, mut killed) = (None, false);
    message(&mut bot, |message| {
        match message {
            ServerMessage::NpcWindowClose(close) => closed = Some(close),
            ServerMessage::GmResult(result) => killed = result.ok,
            _ => {}
        }
        (killed && closed.is_some()).then_some(())
    })
    .await;
    let closed = closed.unwrap();
    assert_eq!(
        (closed.window, closed.code),
        (proto::NpcWindow::Warp, Some(proto::ItemCode::Dead))
    );

    bot.warp_choose(proto::WarpChoose {
        token: offer.token,
        id: 40,
    })
    .unwrap();
    for event_id in [1, 3, 4, 5] {
        bot.object_use(proto::ObjectUse { event_id }).unwrap();
    }
    // The zone answers in arrival order, so the gate's refusal is the last reply.
    let mut seen = Vec::new();
    message(&mut bot, |message| {
        seen.push(message);
        let replies = seen
            .iter()
            .filter(|message| matches!(message, ServerMessage::ObjectResult(_)))
            .count();
        (replies == 4).then_some(())
    })
    .await;
    let results: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::ObjectResult(result) => Some((result.event_id, result.service, result.code)),
            _ => None,
        })
        .collect();
    let switch = (4, proto::ObjectService::Switch, ObjectCode::NotAllowed);
    assert_eq!(
        results,
        [
            (1, proto::ObjectService::Bind, ObjectCode::Failed),
            (3, proto::ObjectService::Warp, ObjectCode::Failed),
            switch,
            switch,
        ]
    );
    assert!(
        !seen.iter().any(|message| matches!(
            message,
            ServerMessage::WarpList(_) | ServerMessage::WarpResult(_) | ServerMessage::Teleport(_)
        ) || matches!(message, ServerMessage::EntityState(state)
            if state.state & proto::entity_state_bits::OPEN != 0)),
        "{seen:?}"
    );

    bot.respawn_request().unwrap();
    message(&mut bot, |message| {
        matches!(message, ServerMessage::Respawn(_)).then_some(())
    })
    .await;
    bot.warp_choose(proto::WarpChoose {
        token: offer.token,
        id: 40,
    })
    .unwrap();
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::WarpResult(_) | ServerMessage::Teleport(_))),
        "{seen:?}"
    );
    let saved = world.saved(id).await;
    assert_eq!((saved.money, saved.events.bind), (10, None));
    world.end().await;
}

/// NQS-002 case 1 (Q-1610): an NPC linked to a zone object that has no `[[object]]` or
/// `[[switch]]` row goes on to the later cases, so `Interact` within range answers its
/// template's menu (`NpcMenu`) and no `ObjectResult`. An NPC linked to a `[[switch]]` lever still
/// acts by WAR-052: the lever and its gate open.
#[tokio::test]
async fn nqs_002_linked_npc_without_an_object_row_answers_its_menu() {
    let _timed = Timed::start("nqs_002_object_fall_through");
    let zone =
        format!("{OBJECTS}[[spawn]]\ntemplate=2\nposition=[4.0,0.0,7.0]\nheading=0.0\nzone_object=77\n");
    let world = World::start_with(services_content("", STAT_SUCCESS).zone(&zone), |config| {
        config.worlds[0].simulation_seed = Some(13);
    })
    .await;
    let (mut bot, _, entry) = operator(&world, "Operator", GmLevel::Player).await;
    let linked = entry.npcs().find(|spawn| spawn.position[2] == 7.0).unwrap().id;
    let lever = entry
        .npcs()
        .find(|spawn| spawn.position[0] == 5.0 && spawn.position[2] == 4.0)
        .unwrap()
        .id;
    interact(&bot, linked);
    let menu = message(&mut bot, |message| match message {
        ServerMessage::NpcMenu(menu) => Some(menu),
        ServerMessage::ObjectResult(result) => panic!("dispatched as an object: {result:?}"),
        _ => None,
    })
    .await;
    assert_eq!((menu.npc, menu.menu), (linked, 1));

    interact(&bot, lever);
    for _ in 0..2 {
        let state = message(&mut bot, |message| match message {
            ServerMessage::EntityState(state) => Some(state),
            ServerMessage::NpcMenu(menu) => panic!("the lever answered a menu: {menu:?}"),
            _ => None,
        })
        .await;
        assert_ne!(state.state & proto::entity_state_bits::OPEN, 0);
    }
    world.end().await;
}

/// NQS-101 (Q-1574): a `warp` object checks `nation` as `bind` does: a character of another
/// nation gets `ObjectResult { nation }` and no list; the object's own nation gets its `WarpList`.
#[tokio::test]
async fn nqs_101_warp_object_refuses_another_nation() {
    let _timed = Timed::start("nqs_101_warp_nation");
    let world = services_world("[warp]\nalways_list=true", STAT_SUCCESS).await;
    let own = world.player(Seed::new("Karus").at(4.0, 4.0)).await;
    let (mut own_bot, _, _) = world.join("Karus", own).await;
    let foreign = world
        .player(Seed {
            nation: 2,
            ..Seed::new("Elmorad").at(4.0, 4.0)
        })
        .await;
    let (mut foreign_bot, foreign_entity, _) = world.join("Elmorad", foreign).await;
    let refused = object(&mut foreign_bot, 8).await;
    assert_eq!(
        (refused.event_id, refused.service, refused.code),
        (8, proto::ObjectService::Warp, ObjectCode::Nation)
    );
    let seen = zone_barrier(&mut foreign_bot, foreign_entity).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::WarpList(_))),
        "{seen:?}"
    );
    own_bot.object_use(proto::ObjectUse { event_id: 8 }).unwrap();
    let offer = message(&mut own_bot, |message| match message {
        ServerMessage::WarpList(offer) => Some(offer),
        _ => None,
    })
    .await;
    assert_eq!(
        offer.entries.iter().map(|entry| entry.id).collect::<Vec<_>>(),
        [42]
    );
    world.end().await;
}

/// NQS-104: the price modes (`shown` fires at once with nothing taken; `required` refuses `money`
/// below the price; `charged` takes it with `InventoryUpdate { fee }` first) and `always_list`'s
/// `WarpList` in id order of the warps the character meets; a choice of an id not offered or a
/// stale token is ignored and a token dies on use; the replies are the fee, `Teleport`, then
/// `WarpResult` carrying the warp's name.
#[tokio::test]
async fn nqs_104_warp_modes_stale_choices_and_reply_order() {
    let _timed = Timed::start("nqs_104");
    for (mode, list, money, code) in [
        ("shown", false, 0, WarpCode::Ok),
        ("required", true, 9, WarpCode::Money),
        ("required", true, 10, WarpCode::Ok),
        ("charged", true, 10, WarpCode::Ok),
    ] {
        let values = format!("[warp]\nprice_mode='{mode}'\nalways_list={list}");
        let world = services_world(&values, STAT_SUCCESS).await;
        let id = world
            .player(
                Seed::new("Operator")
                    .gm(GmLevel::GameMaster)
                    .at(4.0, 4.0)
                    .money(money),
            )
            .await;
        let (mut bot, entity, _) = world.join("Operator", id).await;
        bot.object_use(proto::ObjectUse { event_id: 3 }).unwrap();
        if list {
            let offer = message(&mut bot, |message| match message {
                ServerMessage::WarpList(offer) => Some(offer),
                _ => None,
            })
            .await;
            assert_eq!(
                offer.entries.iter().map(|entry| entry.id).collect::<Vec<_>>(),
                [40]
            );
            for (token, id) in [
                (offer.token, 41),
                (offer.token + 1, 40),
                (offer.token, 40),
                (offer.token, 40),
            ] {
                bot.warp_choose(proto::WarpChoose { token, id }).unwrap();
            }
        }
        if mode == "charged" {
            assert!(
                matches!(next(&mut bot).await, ServerMessage::InventoryUpdate(update)
                    if update.money == Some(0) && update.reason == InventoryReason::Fee)
            );
        }
        if code == WarpCode::Ok {
            let moved = next(&mut bot).await;
            assert!(matches!(moved, ServerMessage::Teleport(_)), "{moved:?}");
        }
        assert!(
            matches!(next(&mut bot).await, ServerMessage::WarpResult(result)
                if result.code == code && result.name.as_deref() == Some("warp.test")),
            "{mode} {money}"
        );
        let seen = zone_barrier(&mut bot, entity).await;
        assert!(
            !seen.iter().any(|message| matches!(
                message,
                ServerMessage::WarpResult(_) | ServerMessage::Teleport(_) | ServerMessage::InventoryUpdate(_)
            )),
            "{seen:?}"
        );
        let expected = if mode == "charged" { 0 } else { money };
        assert_eq!(world.saved(id).await.money, expected);
        world.end().await;
    }
}

async fn warp_offer(bot: &mut Bot) -> proto::WarpList {
    bot.object_use(proto::ObjectUse { event_id: 3 }).unwrap();
    message(bot, |message| match message {
        ServerMessage::WarpList(offer) => Some(offer),
        _ => None,
    })
    .await
}

/// NQS-104: with `warp.list_all` every warp is listed and the conditions are checked at the
/// choice (`level` with the level needed); a new offer has a new token; a warp to another zone
/// answers `ZoneChange`, then `WarpResult { ok }` with its name.
#[tokio::test]
async fn nqs_104_list_all_checks_warp_level_at_choice() {
    let _timed = Timed::start("nqs_104_all");
    let world = services_world("[warp]\nlist_all=true", STAT_SUCCESS).await;
    let (mut bot, _, _) = operator(&world, "Operator", GmLevel::GameMaster).await;
    let first = warp_offer(&mut bot).await;
    assert_eq!(
        first.entries.iter().map(|entry| entry.id).collect::<Vec<_>>(),
        [40, 41]
    );
    bot.warp_choose(proto::WarpChoose {
        token: first.token,
        id: 41,
    })
    .unwrap();
    assert!(matches!(next(&mut bot).await, ServerMessage::WarpResult(result)
            if result.code == WarpCode::Level && result.args == ["2"]));
    gm(&mut bot, "level 2").await;
    let named = warp_offer(&mut bot).await;
    assert_ne!(named.token, first.token);
    bot.warp_choose(proto::WarpChoose {
        token: named.token,
        id: 41,
    })
    .unwrap();
    let change = message(&mut bot, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    assert_eq!(change.zone, 2);
    assert!(matches!(next(&mut bot).await, ServerMessage::WarpResult(result)
            if result.code == WarpCode::Ok && result.name.as_deref() == Some("warp.restricted")));
    assert_eq!(bot.zone_ready(2).await.unwrap().entered.zone, 2);
    world.end().await;
}

/// NQS-130: the GM world commands at their minimum levels (`quests` and `party` at 1; `quest`,
/// `questcount`, `bind`, `var`, `worldvar`, `clock`, `partykick`, `partydisband` and `event` at
/// 2; `schedule` at 3), `partydisband` answering `PartyDisbanded { gm }` and a schedule's notice
/// and event. NQS-111: world variables are read and written by events and the GM; they, the
/// saved bind and the quest record reach storage.
#[tokio::test]
async fn nqs_111_130_world_commands_at_their_minimum_levels() {
    let _timed = Timed::start("nqs_130");
    let world = services_world("", STAT_SUCCESS).await;
    let ids = [
        ("Regular", GmLevel::Player),
        ("Assistant", GmLevel::Helper),
        ("Operator", GmLevel::GameMaster),
        ("Director", GmLevel::Administrator),
    ];
    let mut chars = Vec::new();
    for (name, level) in ids {
        chars.push(world.player(Seed::new(name).gm(level).at(4.0, 4.0)).await);
    }
    let (mut helper, _, _) = world.join("Assistant", chars[1]).await;
    let (mut operator, _, _) = world.join("Operator", chars[2]).await;
    let (mut admin, _, _) = world.join("Director", chars[3]).await;
    let (mut regular, _, _) = world.join("Regular", chars[0]).await;
    for command in ["quests", "party"] {
        gm(&mut helper, command).await;
    }
    for command in [
        "quest 7 active 2",
        "questcount 7 0 8",
        "bind 1",
        "bind",
        "var trace -18",
        "var trace",
        "worldvar trace 81",
        "worldvar trace",
        "clock 11 2 3 4 5",
        "clock",
        "partykick Regular",
        "partydisband Regular",
        "event 1",
    ] {
        assert_eq!(
            gm_reply(&mut helper, command).await.text,
            "unknown command",
            "{command}"
        );
        let result = gm_reply(&mut operator, command).await;
        if matches!(command, "partykick Regular" | "partydisband Regular") {
            assert_ne!(result.text, "unknown command");
        } else {
            assert!(result.ok, "{command}: {result:?}");
        }
    }
    assert_eq!(gm(&mut operator, "var trace").await, "trace = -18");
    helper
        .party_invite(proto::PartyInvite {
            name: "Regular".into(),
        })
        .unwrap();
    let invite = message(&mut regular, |message| match message {
        ServerMessage::PartyInvited(invite) => Some(invite),
        _ => None,
    })
    .await;
    regular
        .party_answer(proto::PartyAnswer {
            from: invite.from,
            accept: true,
            blocked: false,
        })
        .unwrap();
    message(&mut helper, |message| {
        matches!(message, ServerMessage::PartyInfo(_)).then_some(())
    })
    .await;
    assert!(gm(&mut helper, "party").await.contains("Regular"));
    gm(&mut operator, "partydisband Regular").await;
    let reason = message(&mut regular, |message| match message {
        ServerMessage::PartyDisbanded(result) => Some(result.reason),
        _ => None,
    })
    .await;
    assert_eq!(reason, proto::PartyDisbandedReason::Gm);
    assert_eq!(
        gm_reply(&mut operator, "schedule 1").await.text,
        "unknown command"
    );
    gm(&mut admin, "schedule 1").await;
    let notice = message(&mut regular, |message| match message {
        ServerMessage::Notice(notice) if notice.text.as_deref() == Some("notice.scheduled") => Some(notice),
        _ => None,
    })
    .await;
    assert_eq!(notice.args, ["value", "@test.label", "@@literal"]);
    gm(&mut admin, "schedule 2").await;
    assert_eq!(gm(&mut operator, "worldvar trace").await, "trace = 85");
    assert_eq!(
        gm(&mut operator, "worldvar schedule.ran").await,
        "schedule.ran = 1"
    );
    assert_eq!(gm(&mut operator, "var ran").await, "ran = 1");

    let state = world.saved(chars[2]).await;
    assert_eq!(state.events.bind, Some((1, 1)));
    assert_eq!(state.events.vars.get("trace"), Some(&-18));
    let vars = world.storage().world_variables(WORLD).unwrap().await.unwrap();
    assert_eq!(
        (vars.get("trace"), vars.get("schedule.ran")),
        (Some(&85), Some(&1))
    );
    let quests = world
        .storage()
        .world_request(WorldRequest::Quests(chars[2]))
        .unwrap()
        .await
        .unwrap();
    assert!(
        matches!(&quests, WorldResponse::Quests(records) if records[0].counters[0] == 8 && records[0].step == 2),
        "{quests:?}"
    );
    world.end().await;
}
