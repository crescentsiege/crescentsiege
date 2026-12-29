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
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'quests_party']\n",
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
        // Q-2197: the price query runs no check and no money test.
        quote(&bot);
        let result = stat_result(&mut bot).await;
        assert_eq!((result.price, result.code), (10 + money, StatResetCode::Ok));
        bot.stat_reset(proto::StatReset {
            npc: menu,
            query: false,
            price: 10 + money,
        })
        .unwrap();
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

/// NQS-091 (Q-2197): the price query runs no check and no money test, so a character too poor
/// for the price is answered `ok` with the price; the reset itself still refuses
/// `not_enough_money`.
#[tokio::test]
async fn nqs_091_q2197_query_answers_ok_and_the_price_to_a_poor_character() {
    let _timed = Timed::start("nqs_091_q2197");
    let world = services_world("", STAT_SUCCESS).await;
    let id = world
        .player(
            Seed::new("Operator")
                .gm(GmLevel::GameMaster)
                .at(4.0, 4.0)
                .money(5),
        )
        .await;
    let (mut bot, _, entry) = world.join("Operator", id).await;
    let menu = entry.npcs().find(|spawn| spawn.position[2] == 5.0).unwrap().id;
    interact(&bot, menu);
    message(&mut bot, |message| {
        matches!(message, ServerMessage::NpcMenu(_)).then_some(())
    })
    .await;
    for (query, code) in [(true, StatResetCode::Ok), (false, StatResetCode::NotEnoughMoney)] {
        bot.stat_reset(proto::StatReset {
            npc: menu,
            query,
            // 32-messages: the query carries price 0.
            price: if query { 0 } else { 12 },
        })
        .unwrap();
        let result = stat_result(&mut bot).await;
        assert_eq!((result.query, result.code, result.price), (query, code, 12));
    }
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

/// [`services_content`] with the gate warp (42, object 8, to this zone) given `lines` in place
/// of its `to_position` line, and the rule script `rules`.
fn gate_warp_content(lines: &str, rules: &str) -> Content {
    let zone = OBJECTS.replacen(
        "name='warp.gate'\nto_zone=1\nto_position=[6.0,0.0,4.0]\n",
        &format!("name='warp.gate'\nto_zone=1\n{lines}\n"),
        1,
    );
    services_content("", STAT_SUCCESS).zone(&zone).rules(rules)
}

/// Uses object 8 and returns the `Teleport` position (if any) and the `WarpResult` that ends
/// the warp.
async fn use_gate(bot: &mut Bot) -> (Option<[f32; 3]>, proto::WarpResult) {
    bot.object_use(proto::ObjectUse { event_id: 8 }).unwrap();
    let mut teleport = None;
    loop {
        match next(bot).await {
            ServerMessage::Teleport(moved) => teleport = Some(moved.position),
            ServerMessage::WarpResult(result) => return (teleport, result),
            _ => {}
        }
    }
}

/// ZON-103: a warp's arrival is `to_position` plus an offset drawn per axis in
/// [−`spread`, `spread`]: over sixteen uses of a gate with spread 1 every arrival is within
/// 1 m of (6, 6) on each axis, the arrivals are not all one point, and each axis has offsets
/// on both sides.
#[tokio::test]
async fn zon_103_a_warps_arrivals_spread_over_both_sides_of_each_axis_within_the_spread() {
    let _timed = Timed::start("zon_103_spread");
    let world = World::start_with(
        gate_warp_content("to_position=[6.0,0.0,6.0]\nspread=1.0", "return {}"),
        |config| config.worlds[0].simulation_seed = Some(13),
    )
    .await;
    let id = world.player(Seed::new("Karus").at(4.0, 4.0)).await;
    let (mut bot, _, _) = world.join("Karus", id).await;
    let mut offsets = Vec::new();
    for draw in 0..16 {
        let (teleport, result) = use_gate(&mut bot).await;
        assert_eq!(
            (result.id, result.code),
            (42, WarpCode::Ok),
            "draw {draw} after {offsets:?}: {result:?}"
        );
        let [x, _, z] = teleport.expect("a warp within the zone teleports");
        offsets.push([x - 6.0, z - 6.0]);
    }
    for axis in 0..2 {
        let drawn: Vec<f32> = offsets.iter().map(|offset| offset[axis]).collect();
        assert!(drawn.iter().all(|offset| offset.abs() <= 1.0 + 1e-4), "{drawn:?}");
        assert!(drawn.iter().any(|&offset| offset > 0.0), "{drawn:?}");
        assert!(drawn.iter().any(|&offset| offset < 0.0), "{drawn:?}");
    }
    assert!(offsets.iter().any(|offset| *offset != offsets[0]), "{offsets:?}");
    world.end().await;
}

/// WLD-102 with NQS-101/NQS-104: a warp fired from an object is refused by `warp_allowed` as a
/// moving one is: the gate's one warp, refused `closed`, answers `WarpResult { closed }` and
/// does not move the character.
#[tokio::test]
async fn wld_102_an_object_warp_refused_by_warp_allowed_answers_its_code_and_stays() {
    let _timed = Timed::start("wld_102_object");
    let rules = "return { warp_allowed = function(character, warp) \
                 if warp.id == 42 then return {kind = \"closed\"} end return {kind = \"ok\"} end }";
    let world = World::start_with(gate_warp_content("to_position=[6.0,0.0,4.0]", rules), |config| {
        config.worlds[0].simulation_seed = Some(13);
    })
    .await;
    let id = world.player(Seed::new("Karus").at(4.0, 4.0)).await;
    let (mut bot, entity, _) = world.join("Karus", id).await;
    let (teleport, result) = use_gate(&mut bot).await;
    assert_eq!(
        (teleport, result.id, result.code),
        (None, 42, WarpCode::Closed),
        "{result:?}"
    );
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::Teleport(_))),
        "{seen:?}"
    );
    world.end().await;
}

/// The `warp_allowed` kinds with their `WarpResult` codes and args, one per warp id from 50.
const RULE_CODES: [(&str, WarpCode, &[&str]); 13] = [
    ("level", WarpCode::Level, &["7"]),
    ("level_range", WarpCode::LevelRange, &["2", "9"]),
    ("money", WarpCode::Money, &[]),
    ("nation", WarpCode::Nation, &[]),
    ("war", WarpCode::War, &["not_open"]),
    ("siege", WarpCode::Siege, &["full"]),
    ("points", WarpCode::Points, &[]),
    ("not_allowed", WarpCode::NotAllowed, &[]),
    ("closed", WarpCode::Closed, &[]),
    ("busy", WarpCode::Busy, &[]),
    ("cooldown", WarpCode::Cooldown, &[]),
    ("too_far", WarpCode::TooFar, &[]),
    ("full", WarpCode::Full, &[]),
];

/// WLD-102 with NQS-104 and ZON-103: each code `warp_allowed` can return (with its args) is the
/// `WarpResult` code and args of the warp chosen from the gate's list; a warp whose `nations`
/// holds the character's nation is listed and fires.
#[tokio::test]
async fn wld_102_each_warp_allowed_code_is_the_chosen_warps_result_code() {
    use std::fmt::Write as _;
    let _timed = Timed::start("wld_102_codes");
    let mut warps = String::new();
    let mut kinds = String::new();
    for (index, (kind, _, args)) in RULE_CODES.iter().enumerate() {
        let id = 50 + index;
        writeln!(
            warps,
            "[[warp]]\nid={id}\ntrigger={{object=8}}\nto_zone=1\nto_position=[6.0,0.0,4.0]"
        )
        .unwrap();
        let args = args.iter().map(|arg| format!("\"{arg}\"")).collect::<Vec<_>>();
        let args = if args.is_empty() {
            String::new()
        } else {
            format!(", args = {{{}}}", args.join(", "))
        };
        writeln!(kinds, "    [{id}] = {{kind = \"{kind}\"{args}}},").unwrap();
    }
    warps
        .push_str("[[warp]]\nid=64\ntrigger={object=8}\nto_zone=1\nnations=[1]\nto_position=[6.0,0.0,4.0]\n");
    let rules = format!(
        "local refusals = {{\n{kinds}}}\nreturn {{ warp_allowed = function(character, warp) \
         return refusals[warp.id] or {{kind = \"ok\"}} end }}"
    );
    let zone = OBJECTS.replacen("[[warp]]\nid=41\n", &format!("{warps}[[warp]]\nid=41\n"), 1);
    let content = services_content("", STAT_SUCCESS).zone(&zone).rules(&rules);
    let world = World::start_with(content, |config| {
        config.worlds[0].simulation_seed = Some(13);
    })
    .await;
    let id = world.player(Seed::new("Karus").at(4.0, 4.0)).await;
    let (mut bot, _, _) = world.join("Karus", id).await;
    let offer_gate = |bot: &mut Bot| {
        bot.object_use(proto::ObjectUse { event_id: 8 }).unwrap();
    };
    for (index, (kind, code, args)) in RULE_CODES.iter().enumerate() {
        let warp = 50 + u32::try_from(index).unwrap();
        offer_gate(&mut bot);
        let offer = message(&mut bot, |message| match message {
            ServerMessage::WarpList(offer) => Some(offer),
            _ => None,
        })
        .await;
        let ids: Vec<u32> = offer.entries.iter().map(|entry| entry.id).collect();
        assert!(ids.contains(&warp) && ids.contains(&64), "{ids:?}");
        bot.warp_choose(proto::WarpChoose {
            token: offer.token,
            id: warp,
        })
        .unwrap();
        let result = message(&mut bot, |message| match message {
            ServerMessage::WarpResult(result) => Some(result),
            _ => None,
        })
        .await;
        assert_eq!(
            (result.id, result.code, result.args.clone()),
            (
                warp,
                *code,
                args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>()
            ),
            "{kind}"
        );
    }
    offer_gate(&mut bot);
    let offer = message(&mut bot, |message| match message {
        ServerMessage::WarpList(offer) => Some(offer),
        _ => None,
    })
    .await;
    bot.warp_choose(proto::WarpChoose {
        token: offer.token,
        id: 64,
    })
    .unwrap();
    let (mut teleported, mut result) = (false, None);
    while result.is_none() {
        match next(&mut bot).await {
            ServerMessage::Teleport(_) => teleported = true,
            ServerMessage::WarpResult(done) => result = Some(done),
            _ => {}
        }
    }
    let result = result.unwrap();
    assert_eq!(
        (teleported, result.id, result.code),
        (true, 64, WarpCode::Ok),
        "{result:?}"
    );
    world.end().await;
}

/// NQS-104 with ISV-110: a `charged` warp into another zone that is no castle's fee zone takes
/// its price once the zone change's checks have passed (Q-2410) and logs it as a `fee` row: the
/// gate, here to zone 2 at price 10, leaves 0 of 10 money and one `fee` row of 10.
#[tokio::test]
async fn nqs_104_a_charged_warp_to_another_zone_takes_and_logs_its_price() {
    let _timed = Timed::start("nqs_104_other_zone_price");
    let work = tempfile::tempdir().unwrap();
    let db = work.path().join("cs.db");
    let zone = OBJECTS.replacen(
        "name='warp.gate'\nto_zone=1\n",
        "name='warp.gate'\nto_zone=2\nprice=10\n",
        1,
    );
    let content = services_content("[warp]\nprice_mode='charged'", STAT_SUCCESS).zone(&zone);
    let world =
        World::start_on_file(content, |config| config.worlds[0].simulation_seed = Some(13), &db).await;
    let id = world.player(Seed::new("Karus").at(4.0, 4.0).money(10)).await;
    let (mut bot, _, _) = world.join("Karus", id).await;
    bot.object_use(proto::ObjectUse { event_id: 8 }).unwrap();
    let change = message(&mut bot, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        ServerMessage::WarpResult(result) => panic!("the warp was refused: {result:?}"),
        _ => None,
    })
    .await;
    assert_eq!(change.zone, 2);
    bot.zone_ready(2).await.unwrap();
    let saved = world.saved(id).await;
    assert_eq!((saved.money, saved.zone), (0, 2));
    let sql = rusqlite::Connection::open(&db).unwrap();
    let logged: Vec<i64> = sql
        .prepare("SELECT money FROM item_log WHERE kind = 'fee' ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(logged, [10]);
    world.end().await;
}

/// NQS-104 with ZON-103 (Q-2174): while a committed warp waits for its item write, another warp
/// is refused `busy` and moves nothing; the first then completes `ok`.
#[tokio::test]
async fn nqs_104_a_warp_while_a_warps_write_is_pending_is_answered_busy() {
    let _timed = Timed::start("nqs_104_pending_busy");
    let world = services_world("[warp]\nprice_mode='shown'", STAT_SUCCESS).await;
    let id = world.player(Seed::new("Warper").at(4.0, 4.0)).await;
    let (mut bot, _, _) = world.join("Warper", id).await;
    let server = world.server();
    assert_eq!(
        server.test_item_transfers(WORLD, 1, id, Some(true)).await,
        Some((false, false))
    );
    bot.object_use(proto::ObjectUse { event_id: 3 }).unwrap();
    timeout(WATCHDOG, async {
        while server.test_item_transfers(WORLD, 1, id, None).await != Some((true, false)) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the warp's write did not become pending");
    let (teleport, busy) = use_gate(&mut bot).await;
    assert_eq!(
        (teleport, busy.id, busy.code),
        (None, 42, WarpCode::Busy),
        "{busy:?}"
    );
    assert_eq!(
        server.test_item_transfers(WORLD, 1, id, Some(false)).await,
        Some((true, false))
    );
    let done = message(&mut bot, |message| match message {
        ServerMessage::WarpResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!((done.id, done.code), (40, WarpCode::Ok), "{done:?}");
    world.end().await;
}

/// NQS-011 with NQS-104: a `WarpList` token lives `dialogue.timeout` s and expires at its
/// deadline, including a choice on that tick: a choice one tick before the deadline fires, and
/// one made on the deadline tick of a new offer is ignored.
#[tokio::test]
async fn nqs_011_104_a_warp_choice_on_the_deadline_tick_is_ignored() {
    let _timed = Timed::start("nqs_011_warp_deadline");
    let world = services_world(
        "[warp]\nalways_list=true\nprice_mode='shown'\n[dialogue]\ntimeout=10.0",
        STAT_SUCCESS,
    )
    .await;
    let id = world
        .player(Seed::new("Operator").gm(GmLevel::GameMaster).at(4.0, 4.0))
        .await;
    let (mut bot, entity, _) = world.join("Operator", id).await;
    let hz = u64::from(world.server().config().worlds[0].tick_rate_hz);
    let server = world.server();
    let offer = warp_offer(&mut bot).await;
    world.tick_zone(WORLD, 1, 10 * hz - 1).await.unwrap();
    bot.warp_choose(proto::WarpChoose {
        token: offer.token,
        id: 40,
    })
    .unwrap();
    let fired = message(&mut bot, |message| match message {
        ServerMessage::WarpResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!((fired.id, fired.code), (40, WarpCode::Ok), "{fired:?}");
    let offer = warp_offer(&mut bot).await;
    world.tick_zone(WORLD, 1, 10 * hz).await.unwrap();
    // A fired warp's write would stay pending here, so its start shows before any reply.
    server.test_item_transfers(WORLD, 1, id, Some(true)).await;
    bot.warp_choose(proto::WarpChoose {
        token: offer.token,
        id: 40,
    })
    .unwrap();
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::WarpResult(_))),
        "{seen:?}"
    );
    assert_eq!(
        server.test_item_transfers(WORLD, 1, id, Some(false)).await,
        Some((false, false)),
        "the choice on the deadline tick started a warp"
    );
    world.end().await;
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

/// A walk of 0.4 m from the operator's place, then a jump far too fast for one report.
fn held_moves() -> [proto::MoveInput; 2] {
    [([4.4, 0.0, 4.0], 1), ([40.0, 0.0, 40.0], 2)].map(|(position, seq)| proto::MoveInput {
        seq,
        tick: u32::MAX,
        position,
        heading: 0.0,
        mode: proto::MoveMode::Walk,
        speed: None,
    })
}

fn corrections(seen: &[ServerMessage]) -> Vec<proto::MoveCorrection> {
    seen.iter()
        .filter_map(|message| match message {
            ServerMessage::MoveCorrection(correction) => Some(correction.clone()),
            _ => None,
        })
        .collect()
}

/// ZON-103 (Q-2174), WLD-011: while a committed warp waits for its item write, the player's
/// move reports are held: ticks apply none of them (here a walk, then a jump that a tick would
/// refuse with a `MoveCorrection`). When the write succeeds the warp's placement drops them, so
/// no later tick judges them; when it fails (the stored item revision moved on behind the zone)
/// the warp answers `other` and the next tick applies them: the walk is taken and the jump is
/// corrected back to it.
#[tokio::test]
async fn zon_103_q2174_moves_wait_while_a_warp_write_is_pending_and_a_failed_warp_applies_them() {
    let _timed = Timed::start("zon_103_q2174");
    for fails in [false, true] {
        let world = services_world("[warp]\nprice_mode='shown'", STAT_SUCCESS).await;
        let id = world.player(Seed::new("Warper").at(4.0, 4.0)).await;
        let (mut bot, entity, _) = world.join("Warper", id).await;
        // Run the zone's clock on so that the walk is within the speed limit.
        world.tick_zone(WORLD, 1, 20).await.unwrap();
        if fails {
            let saved = world.saved(id).await;
            // The stored item revision moves on behind the zone, so the warp's write is stale.
            let holdings = cs_storage::ItemHoldings {
                slots: saved.inventory.to_vec(),
                money: saved.money,
                revision: saved.item_revision,
            };
            world
                .storage()
                .commit_character_items(id, holdings, Vec::new(), None)
                .unwrap()
                .await
                .unwrap();
        }
        let server = world.server();
        assert_eq!(
            server.test_item_transfers(WORLD, 1, id, Some(true)).await,
            Some((false, false))
        );
        bot.object_use(proto::ObjectUse { event_id: 3 }).unwrap();
        timeout(WATCHDOG, async {
            while server.test_item_transfers(WORLD, 1, id, None).await != Some((true, false)) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the warp's write did not become pending");
        for input in held_moves() {
            bot.move_input(input).unwrap();
        }
        zone_barrier(&mut bot, entity).await;
        world.tick_zone(WORLD, 1, 3).await.unwrap();
        let held = zone_barrier(&mut bot, entity).await;
        assert!(corrections(&held).is_empty(), "fails={fails}: {held:?}");

        assert_eq!(
            server.test_item_transfers(WORLD, 1, id, Some(false)).await,
            Some((true, false))
        );
        let result = message(&mut bot, |message| match message {
            ServerMessage::WarpResult(result) => Some(result),
            _ => None,
        })
        .await;
        let code = if fails { WarpCode::Other } else { WarpCode::Ok };
        assert_eq!(result.code, code, "{result:?}");
        world.tick_zone(WORLD, 1, 3).await.unwrap();
        let seen = zone_barrier(&mut bot, entity).await;
        let corrected = corrections(&seen);
        if fails {
            assert!(
                matches!(corrected.as_slice(), [correction] if correction.seq == 2
                    && (correction.position[0] - 4.4).abs() < 0.01
                    && (correction.position[2] - 4.0).abs() < 0.01),
                "{seen:?}"
            );
        } else {
            assert!(corrected.is_empty(), "{seen:?}");
        }
        world.end().await;
    }
}

/// ZON-103 (Q-2174), ARCH-082 (Q-2329): a request that applies the waiting move reports first
/// applies none while a committed warp waits for its item write: after a walk and a jump that a
/// tick would refuse, a `Posture` judges neither (no `MoveCorrection`), as the ticks do not.
#[tokio::test]
async fn zon_103_q2329_a_request_applies_no_held_move_while_a_warp_write_is_pending() {
    let _timed = Timed::start("zon_103_q2329");
    let world = services_world("[warp]\nprice_mode='shown'", STAT_SUCCESS).await;
    let id = world.player(Seed::new("Sitter").at(4.0, 4.0)).await;
    let (mut bot, entity, _) = world.join("Sitter", id).await;
    world.tick_zone(WORLD, 1, 20).await.unwrap();
    let server = world.server();
    assert_eq!(
        server.test_item_transfers(WORLD, 1, id, Some(true)).await,
        Some((false, false))
    );
    bot.object_use(proto::ObjectUse { event_id: 3 }).unwrap();
    timeout(WATCHDOG, async {
        while server.test_item_transfers(WORLD, 1, id, None).await != Some((true, false)) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the warp's write did not become pending");
    for input in held_moves() {
        bot.move_input(input).unwrap();
    }
    bot.send(proto::ClientMessage::Posture(proto::Posture { sitting: true }))
        .unwrap();
    let held = zone_barrier(&mut bot, entity).await;
    assert!(corrections(&held).is_empty(), "{held:?}");
    assert_eq!(
        server.test_item_transfers(WORLD, 1, id, Some(false)).await,
        Some((true, false))
    );
    world.end().await;
}

/// CSS-110: a mail send from a sender whose committed warp waits for its item write (a warping
/// sender) is answered `busy` at once and sends nothing; after the warp it is checked as usual.
#[tokio::test]
async fn css_110_a_warping_sender_is_answered_busy() {
    let _timed = Timed::start("css_110_warping_busy");
    let world = services_world("[warp]\nprice_mode='shown'", STAT_SUCCESS).await;
    let id = world.player(Seed::new("Warper").at(4.0, 4.0)).await;
    let (mut bot, _, _) = world.join("Warper", id).await;
    let server = world.server();
    assert_eq!(
        server.test_item_transfers(WORLD, 1, id, Some(true)).await,
        Some((false, false))
    );
    bot.object_use(proto::ObjectUse { event_id: 3 }).unwrap();
    timeout(WATCHDOG, async {
        while server.test_item_transfers(WORLD, 1, id, None).await != Some((true, false)) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the warp's write did not become pending");
    let letter = proto::MailSend {
        to: "Nobody".to_owned(),
        subject: "Hello".to_owned(),
        text: String::new(),
        money: 0,
        item: None,
        postage: 0,
    };
    bot.mail_send(letter.clone()).unwrap();
    let busy = message(&mut bot, |message| match message {
        ServerMessage::SocialResult(result) if result.action == proto::SocialAction::MailSend => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(busy.code, proto::SocialCode::Busy, "{busy:?}");
    assert_eq!(
        server.test_item_transfers(WORLD, 1, id, Some(false)).await,
        Some((true, false))
    );
    let warped = message(&mut bot, |message| match message {
        ServerMessage::WarpResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(warped.code, WarpCode::Ok, "{warped:?}");
    world.end().await;
}

/// CSS-110, CSS-156: while a committed warp waits for its item write, a mail read, take or
/// delete is answered `busy` as a send is, each `SocialResult` naming its own request's action.
#[tokio::test]
async fn css_110_156_a_warping_characters_mail_requests_are_busy_under_their_own_action() {
    let _timed = Timed::start("css_156_warping_busy_actions");
    let world = services_world("[warp]\nprice_mode='shown'", STAT_SUCCESS).await;
    let id = world.player(Seed::new("Warper").at(4.0, 4.0)).await;
    let (mut bot, _, _) = world.join("Warper", id).await;
    let server = world.server();
    assert_eq!(
        server.test_item_transfers(WORLD, 1, id, Some(true)).await,
        Some((false, false))
    );
    bot.object_use(proto::ObjectUse { event_id: 3 }).unwrap();
    timeout(WATCHDOG, async {
        while server.test_item_transfers(WORLD, 1, id, None).await != Some((true, false)) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the warp's write did not become pending");
    for action in [
        proto::SocialAction::MailRead,
        proto::SocialAction::MailTake,
        proto::SocialAction::MailDelete,
    ] {
        match action {
            proto::SocialAction::MailRead => bot.mail_read(proto::MailRead { id: 1 }),
            proto::SocialAction::MailTake => bot.mail_take(proto::MailTake { id: 1 }),
            _ => bot.mail_delete(proto::MailDelete { ids: vec![1] }),
        }
        .unwrap();
        let busy = message(&mut bot, |message| match message {
            ServerMessage::SocialResult(result) => Some(result),
            _ => None,
        })
        .await;
        assert_eq!(
            (busy.action, busy.code),
            (action, proto::SocialCode::Busy),
            "{busy:?}"
        );
    }
    assert_eq!(
        server.test_item_transfers(WORLD, 1, id, Some(false)).await,
        Some((true, false))
    );
    let warped = message(&mut bot, |message| match message {
        ServerMessage::WarpResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(warped.code, WarpCode::Ok, "{warped:?}");
    world.end().await;
}

/// Whether `message` answers a clan creation.
fn clan_create_result(message: &ServerMessage) -> bool {
    matches!(message, ServerMessage::SocialResult(result) if result.action == proto::SocialAction::ClanCreate)
}

/// Asks to create the clan `Drift`.
fn create_drift(bot: &Bot) {
    bot.clan_create(proto::ClanCreate {
        name: "Drift".to_owned(),
    })
    .unwrap();
}

/// The messages queued for `bot` over `ticks` ticks, each followed by a round trip through the
/// session: long enough for a clan write the zone took up to finish and be answered.
async fn ticked(world: &World, bot: &mut Bot, ticks: u64) -> Vec<ServerMessage> {
    let mut seen = Vec::new();
    for _ in 0..ticks {
        world.tick(1).await.unwrap();
        seen.extend(session_barrier(bot).await);
    }
    seen
}

/// After a dropped `create_drift`, the same request is handled: answered `ok` (so the dropped one
/// made no clan, or this one would be `already_in_clan`), and nothing else answers a creation.
async fn drift_created(world: &World, bot: &mut Bot) {
    create_drift(bot);
    let mut seen = Vec::new();
    let created = message_ticked(world, bot, |message| match message {
        ServerMessage::SocialResult(result) if result.action == proto::SocialAction::ClanCreate => {
            Some(result)
        }
        other => {
            seen.push(other);
            None
        }
    })
    .await;
    assert_eq!(created.code, proto::SocialCode::Ok, "{created:?}");
    seen.extend(ticked(world, bot, 3).await);
    assert!(!seen.iter().any(clan_create_result), "{seen:?}");
}

/// CSS-140 (Q-2558): a clan request from a character whose committed warp waits for its item
/// write (a warping character) is dropped: no answer and no effect, where a mail request would be
/// `busy` (CSS-110). After the warp the same request is handled.
#[tokio::test]
async fn css_140_q2558_a_warping_characters_clan_request_is_dropped() {
    let _timed = Timed::start("css_140_q2558_warping");
    let world = services_world("[warp]\nprice_mode='shown'", STAT_SUCCESS).await;
    let id = world.player(Seed::new("Warper").at(4.0, 4.0)).await;
    let (mut bot, _, _) = world.join("Warper", id).await;
    let server = world.server();
    assert_eq!(
        server.test_item_transfers(WORLD, 1, id, Some(true)).await,
        Some((false, false))
    );
    bot.object_use(proto::ObjectUse { event_id: 3 }).unwrap();
    timeout(WATCHDOG, async {
        while server.test_item_transfers(WORLD, 1, id, None).await != Some((true, false)) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the warp's write did not become pending");
    create_drift(&bot);
    let mut seen = ticked(&world, &mut bot, 3).await;
    assert_eq!(
        server.test_item_transfers(WORLD, 1, id, Some(false)).await,
        Some((true, false))
    );
    let warped = message_ticked(&world, &mut bot, |message| match message {
        ServerMessage::WarpResult(result) => Some(result),
        other => {
            seen.push(other);
            None
        }
    })
    .await;
    assert_eq!(warped.code, WarpCode::Ok, "{warped:?}");
    seen.extend(ticked(&world, &mut bot, 3).await);
    assert!(!seen.iter().any(clan_create_result), "{seen:?}");
    drift_created(&world, &mut bot).await;
    world.end().await;
}

/// CSS-140 (Q-2558): a clan request from a character moving between zones (the old zone has
/// detached it and its `ZoneChange` is held back) is dropped: no answer and no effect. In the new
/// zone the same request is handled.
#[tokio::test]
async fn css_140_q2558_a_clan_request_between_zones_is_dropped() {
    let _timed = Timed::start("css_140_q2558_between_zones");
    let world = services_world("", STAT_SUCCESS).await;
    let (mut bot, entity, _) = operator(&world, "Mover", GmLevel::GameMaster).await;
    assert!(!world.server().test_hold_zone_changes(true));
    assert_eq!(gm(&mut bot, "zone 2").await, "entered zone 2");
    create_drift(&bot);
    let mut seen = ticked(&world, &mut bot, 3).await;
    assert!(world.server().test_hold_zone_changes(false));
    bot.target_hp(entity).unwrap();
    let change = message(&mut bot, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change),
        other => {
            seen.push(other);
            None
        }
    })
    .await;
    assert_eq!(change.zone, 2);
    assert!(!seen.iter().any(clan_create_result), "{seen:?}");
    bot.zone_ready(2).await.unwrap();
    drift_created(&world, &mut bot).await;
    world.end().await;
}

/// ZON-103 (Q-2393) with CSS-134 and NQS-104: a chat-room member's `WarpChoose` is answered
/// `WarpResult { busy }` and moves nothing; after `RoomLeave` the same choice from a new offer
/// teleports and answers `ok`.
#[tokio::test]
async fn zon_103_q2393_a_room_members_warp_choice_is_refused_busy() {
    let _timed = Timed::start("zon_103_q2393_room");
    let world = services_world("[warp]\nalways_list=true\nprice_mode='shown'", STAT_SUCCESS).await;
    let id = world.player(Seed::new("Member").at(4.0, 4.0)).await;
    let (mut bot, entity, _) = world.join("Member", id).await;
    let social = |action: proto::SocialAction| {
        move |message: ServerMessage| match message {
            ServerMessage::SocialResult(result) if result.action == action => Some(result.code),
            _ => None,
        }
    };
    bot.room_create(proto::RoomCreate {
        name: "Den".into(),
        limit: 2,
        password: String::new(),
    })
    .unwrap();
    assert_eq!(
        message_ticked(&world, &mut bot, social(proto::SocialAction::RoomCreate)).await,
        proto::SocialCode::Ok
    );
    let choose = |bot: &mut Bot, offer: &proto::WarpList| {
        assert_eq!(
            offer.entries.iter().map(|entry| entry.id).collect::<Vec<_>>(),
            [40]
        );
        bot.warp_choose(proto::WarpChoose {
            token: offer.token,
            id: 40,
        })
        .unwrap();
    };
    let offer = warp_offer(&mut bot).await;
    choose(&mut bot, &offer);
    let busy = message(&mut bot, |message| match message {
        ServerMessage::Teleport(_) => panic!("a refused warp moved the member"),
        ServerMessage::WarpResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!((busy.id, busy.code), (40, WarpCode::Busy), "{busy:?}");
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::Teleport(_) | ServerMessage::WarpResult(_))),
        "{seen:?}"
    );

    bot.room_leave().unwrap();
    assert_eq!(
        message_ticked(&world, &mut bot, social(proto::SocialAction::RoomLeave)).await,
        proto::SocialCode::Ok
    );
    let offer = warp_offer(&mut bot).await;
    choose(&mut bot, &offer);
    message(&mut bot, |message| match message {
        ServerMessage::Teleport(teleport) => Some(teleport),
        ServerMessage::WarpResult(result) => panic!("the warp did not move the member: {result:?}"),
        _ => None,
    })
    .await;
    let fired = message(&mut bot, |message| match message {
        ServerMessage::WarpResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!((fired.id, fired.code), (40, WarpCode::Ok), "{fired:?}");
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
