use super::*;
use crate::network_support::recv_without_server_clock;
use cs_bot::proto::{self, ClientMessage, InventoryReason, ObjectCode, StatResetCode, WarpCode};
use cs_storage::world::{WorldRequest, WorldResponse};

const OBJECTS: &str = "
format=1
start={position=[4.0,0.0,4.0],heading=0.0}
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

const QUESTS_PROFILE: &str = "name = 'synthetic'
version = '1.0.0'
profile_api = '1.9'
[parts]
values = ['looks', 'quests_party']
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

fn world_release(values: &str, rules: &str) -> BuiltRelease {
    build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            ("profile/profile.toml", QUESTS_PROFILE),
            ("profile/world/quests_party.toml", values),
            ("profile/rules/world_services.luau", rules),
            ("profile/rules/regen.luau", NO_REGEN),
            ("profile/rules/derive_stats.luau", DERIVE),
            ("zones/synthetic.cszsrv", OBJECTS),
            ("tables/npc_templates.toml", "[[row]]
id=1
kind='npc'
[[row]]
id=2
kind='npc'
[[row]]
id=3
kind='npc'
"),
            ("tables/npc_combat.toml", "[[row]]
id=1
talk='none'
[[row]]
id=2
menu=1
[[row]]
id=3
talk='class_change'"),
            ("tables/npc_menus.toml", "[[row]]
id=1
choices=[{control='stat',action='stat_reset'},{control='skill',action='skill_reset'},{control='class',action='class_change'}]"),
            ("tables/stats.toml", "[[row]]
id=30
key='free_stat_points'"),
            ("tables/schedules.toml", SCHEDULES),
            ("tables/quests.toml", "[[row]]\nid=7\ntitle='quests.npc_default'"),
            (
                "tables/quest_steps.toml",
                "[[row]]\nquest=7\nstep=1\nvariant=0\n[[row]]\nquest=7\nstep=2\nvariant=0\nkills=[{templates=[1],count=10}]",
            ),
            ("tables/levels.toml", "[[row]]\nlevel=1\nexperience=100"),
        ]),
        extra_assets: BTreeMap::from([(
            cs_formats::events::GLOBAL_ID,
            (cs_pack_core::AssetKind::Events, cs_pack_core::Role::Server, EVENTS.as_bytes().to_vec()),
        )]),
        ..Default::default()
    })
}

async fn stat_result(bot: &mut Bot) -> proto::StatResetResult {
    receive(bot, |message| match message {
        ServerMessage::StatResetResult(result) => Some(result),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn t_nqs_12_stat_reset_quote_refusals_and_skill_dispatch() {
    let release = world_release("", STAT_RULES);
    let (_work, _, config, tls) = fixture_with_toml(
        &release,
        &format!("[limits]\n{ACCOUNT_LIMITS}rate_gm_burst=64\n[script]\ntime_limit_ms=100"),
    );
    let id = setup(&config, &[Player::new("Operator", GmLevel::GameMaster)])[0];
    let server = Server::start(config).await.unwrap();
    let (mut bot, entry, _) = enter(&server, &tls, "Operator", id).await;
    let menu = entry.npcs().find(|spawn| spawn.position[2] == 5.0).unwrap().id;
    let class = entry.npcs().find(|spawn| spawn.position[2] == 6.0).unwrap().id;
    let interact = |bot: &Bot, target| {
        bot.send(ClientMessage::Interact(proto::Interact { target }))
            .unwrap()
    };
    let quote = |bot: &Bot| {
        bot.stat_reset(proto::StatReset {
            npc: menu,
            query: true,
            price: 0,
        })
        .unwrap()
    };
    quote(&bot);
    assert_eq!(stat_result(&mut bot).await.code, StatResetCode::TooFar);
    interact(&bot, class);
    assert!(matches!(
        receive(&mut bot, |message| match message {
            ServerMessage::ClassChangeOffer(value) => Some(value),
            _ => None,
        })
        .await
        .code,
        proto::ClassChangeOfferCode::None
    ));
    interact(&bot, menu);
    receive(&mut bot, |message| {
        matches!(message, ServerMessage::NpcMenu(_)).then_some(())
    })
    .await;
    bot.class_change_query(menu).unwrap();
    receive(&mut bot, |message| {
        matches!(message, ServerMessage::ClassChangeOffer(_)).then_some(())
    })
    .await;
    bot.query_skill_reset(menu).unwrap();
    receive(&mut bot, |message| {
        matches!(message, ServerMessage::SkillResetResult(_)).then_some(())
    })
    .await;
    quote(&bot);
    let quote_result = stat_result(&mut bot).await;
    assert_eq!(quote_result.price, 10, "{quote_result:?}");
    for (money, code) in [
        (1, StatResetCode::Equipped),
        (2, StatResetCode::NothingToReset),
        (3, StatResetCode::Level),
        (4, StatResetCode::Class),
        (5, StatResetCode::Other),
    ] {
        ok(gm(&mut bot, &format!("money {money}")).await);
        quote(&bot);
        let result = stat_result(&mut bot).await;
        assert_eq!((result.price, result.code), (10 + money, code));
    }
    bot.stat_reset(proto::StatReset {
        npc: menu,
        query: false,
        price: 10,
    })
    .unwrap();
    assert_eq!(stat_result(&mut bot).await.code, StatResetCode::PriceChanged);
    bot.stat_reset(proto::StatReset {
        npc: menu,
        query: false,
        price: 15,
    })
    .unwrap();
    assert_eq!(stat_result(&mut bot).await.code, StatResetCode::Other);
    ok(gm(&mut bot, "money 6").await);
    bot.stat_reset(proto::StatReset {
        npc: menu,
        query: false,
        price: 16,
    })
    .unwrap();
    assert_eq!(stat_result(&mut bot).await.code, StatResetCode::NotEnoughMoney);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_nqs_12_paid_reset_publishes_fee_stats_and_result_after_storage() {
    let release = world_release("", STAT_SUCCESS);
    let (_work, _, config, tls) = fixture_with_toml(
        &release,
        &format!("[limits]\n{ACCOUNT_LIMITS}rate_gm_burst=64\n[script]\ntime_limit_ms=100"),
    );
    let id = setup(&config, &[Player::new("Operator", GmLevel::GameMaster)])[0];
    let server = Server::start(config).await.unwrap();
    let (mut bot, entry, _) = enter(&server, &tls, "Operator", id).await;
    let menu = entry.npcs().find(|spawn| spawn.position[2] == 5.0).unwrap().id;
    ok(gm(&mut bot, "money 20").await);
    bot.send(ClientMessage::Interact(proto::Interact { target: menu }))
        .unwrap();
    receive(&mut bot, |message| {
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
        matches!(timeout(WAIT, recv_without_server_clock(&mut bot)).await.unwrap().unwrap(),
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Fee && update.money == Some(8))
    );
    assert!(matches!(
        timeout(WAIT, recv_without_server_clock(&mut bot))
            .await
            .unwrap()
            .unwrap(),
        ServerMessage::SelfStats(_)
    ));
    let result = stat_result(&mut bot).await;
    assert_eq!((result.code, result.free_points), (StatResetCode::Ok, 42));
    let state = server
        .storage()
        .load_character(id)
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .state;
    assert_eq!(state.money, 8);
    assert!(state.stats.iter().any(|stat| stat.id == 30 && stat.value == 42));
    server.shutdown().await.unwrap();
}

async fn object(bot: &mut Bot, event_id: u32) -> proto::ObjectResult {
    bot.object_use(proto::ObjectUse { event_id }).unwrap();
    receive(bot, |message| match message {
        ServerMessage::ObjectResult(result) => Some(result),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn t_nqs_13_lever_bind_and_saved_respawn() {
    let release = world_release("", STAT_SUCCESS);
    let (_work, _, mut config, tls) = fixture_with_toml(
        &release,
        &format!("[limits]\n{ACCOUNT_LIMITS}rate_gm_burst=64\n[script]\ntime_limit_ms=100"),
    );
    config.worlds[0].simulation_seed = Some(13);
    let ids = setup(
        &config,
        &[
            Player::new("Operator", GmLevel::GameMaster),
            Player {
                nation: 2,
                ..Player::new("Visitor", GmLevel::Player)
            },
        ],
    );
    let server = Server::start(config.clone()).await.unwrap();
    let (mut bot, _, _) = enter(&server, &tls, "Operator", ids[0]).await;
    let (mut visitor, _, _) = enter(&server, &tls, "Visitor", ids[1]).await;
    assert_eq!(object(&mut visitor, 1).await.code, ObjectCode::Nation);
    assert_eq!(object(&mut bot, 2).await.code, ObjectCode::TooFar);
    assert_eq!(object(&mut bot, 1).await.code, ObjectCode::Ok);
    assert_eq!(object(&mut bot, 999).await.code, ObjectCode::Failed);
    assert_eq!(object(&mut bot, 7).await.code, ObjectCode::Ok);
    assert_eq!(ok(gm(&mut bot, "var ran").await), "ran = 1");
    bot.object_use(proto::ObjectUse { event_id: 4 }).unwrap();
    for _ in 0..2 {
        let state = receive(&mut bot, |message| match message {
            ServerMessage::EntityState(state) => Some(state),
            _ => None,
        })
        .await;
        assert_ne!(state.state & proto::entity_state_bits::OPEN, 0);
    }
    bot.object_use(proto::ObjectUse { event_id: 6 }).unwrap();
    assert!(timeout(QUIET, recv_without_server_clock(&mut bot)).await.is_err());
    server.shutdown().await.unwrap();
    let server = Server::start(config).await.unwrap();
    let (mut bot, entry, _) = enter(&server, &tls, "Operator", ids[0]).await;
    assert!(
        entry
            .npcs()
            .all(|npc| npc.state & proto::entity_state_bits::OPEN == 0)
    );
    ok(gm(&mut bot, "kill Operator").await);
    assert_eq!(object(&mut bot, 1).await.code, ObjectCode::Failed);
    bot.respawn_request().unwrap();
    let respawn = receive(&mut bot, |message| match message {
        ServerMessage::Respawn(value) => Some(value),
        _ => None,
    })
    .await;
    assert_eq!(respawn.position, [7.0, 0.0, 7.0]);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_nqs_13_warp_modes_stale_choices_and_reply_order() {
    for (mode, list, money, code) in [
        ("shown", false, 0, WarpCode::Ok),
        ("required", true, 9, WarpCode::Money),
        ("required", true, 10, WarpCode::Ok),
        ("charged", true, 10, WarpCode::Ok),
    ] {
        let values = format!("[warp]\nprice_mode='{mode}'\nalways_list={list}");
        let release = world_release(&values, STAT_SUCCESS);
        let (_work, _, mut config, tls) = fixture_with_toml(
            &release,
            &format!("[limits]\n{ACCOUNT_LIMITS}rate_gm_burst=64\n[script]\ntime_limit_ms=100"),
        );
        config.worlds[0].simulation_seed = Some(13);
        let id = setup(&config, &[Player::new("Operator", GmLevel::GameMaster)])[0];
        let server = Server::start(config).await.unwrap();
        let (mut bot, _, _) = enter(&server, &tls, "Operator", id).await;
        ok(gm(&mut bot, &format!("money {money}")).await);
        bot.object_use(proto::ObjectUse { event_id: 3 }).unwrap();
        if list {
            let offer = receive(&mut bot, |message| match message {
                ServerMessage::WarpList(offer) => Some(offer),
                _ => None,
            })
            .await;
            assert_eq!(
                offer.entries.iter().map(|entry| entry.id).collect::<Vec<_>>(),
                [40]
            );
            bot.warp_choose(proto::WarpChoose {
                token: offer.token,
                id: 41,
            })
            .unwrap();
            bot.warp_choose(proto::WarpChoose {
                token: offer.token + 1,
                id: 40,
            })
            .unwrap();
            bot.warp_choose(proto::WarpChoose {
                token: offer.token,
                id: 40,
            })
            .unwrap();
            bot.warp_choose(proto::WarpChoose {
                token: offer.token,
                id: 40,
            })
            .unwrap();
        }
        if mode == "charged" {
            assert!(
                matches!(timeout(WAIT, recv_without_server_clock(&mut bot)).await.unwrap().unwrap(),
                ServerMessage::InventoryUpdate(update) if update.money == Some(0) && update.reason == InventoryReason::Fee)
            );
        }
        if code == WarpCode::Ok {
            assert!(matches!(
                timeout(WAIT, recv_without_server_clock(&mut bot))
                    .await
                    .unwrap()
                    .unwrap(),
                ServerMessage::Teleport(_)
            ));
        }
        assert!(
            matches!(timeout(WAIT, recv_without_server_clock(&mut bot)).await.unwrap().unwrap(),
            ServerMessage::WarpResult(result) if result.code == code && result.name.as_deref() == Some("warp.test"))
        );
        assert!(timeout(QUIET, recv_without_server_clock(&mut bot)).await.is_err());
        bot.request_inventory().unwrap();
        let current = bot.inventory().await.unwrap();
        assert_eq!(current.money, if mode == "charged" { 0 } else { money });
        server.shutdown().await.unwrap();
    }
}

/// CSS-134 (T-CSS-15 "warp refusals while seated"): a warp a chat-room member asks for is refused with the warp
/// spec's `busy` and moves nothing; after `RoomLeave` the same warp fires.
#[tokio::test]
async fn css_134_room_member_warp_is_refused_busy() {
    let release = world_release("[warp]\nprice_mode='shown'\nalways_list=false", STAT_SUCCESS);
    let (_work, _, mut config, tls) = fixture_with_toml(
        &release,
        &format!("[limits]\n{ACCOUNT_LIMITS}rate_gm_burst=64\n[script]\ntime_limit_ms=100"),
    );
    config.worlds[0].simulation_seed = Some(13);
    let id = setup(&config, &[Player::new("Operator", GmLevel::GameMaster)])[0];
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = enter(&server, &tls, "Operator", id).await;
    async fn social(bot: &mut Bot, action: proto::SocialAction) -> proto::SocialCode {
        receive(bot, |message| match message {
            ServerMessage::SocialResult(reply) if reply.action == action => Some(reply.code),
            _ => None,
        })
        .await
    }
    async fn warp(bot: &mut Bot) -> proto::WarpResult {
        bot.object_use(proto::ObjectUse { event_id: 3 }).unwrap();
        receive(bot, |message| match message {
            ServerMessage::Teleport(_) => panic!("a refused warp moved the member"),
            ServerMessage::WarpResult(result) => Some(result),
            _ => None,
        })
        .await
    }
    bot.room_create(proto::RoomCreate {
        name: "Den".into(),
        limit: 2,
        password: String::new(),
    })
    .unwrap();
    assert_eq!(
        social(&mut bot, proto::SocialAction::RoomCreate).await,
        proto::SocialCode::Ok
    );
    assert_eq!(warp(&mut bot).await.code, WarpCode::Busy);

    bot.room_leave().unwrap();
    assert_eq!(
        social(&mut bot, proto::SocialAction::RoomLeave).await,
        proto::SocialCode::Ok
    );
    bot.object_use(proto::ObjectUse { event_id: 3 }).unwrap();
    receive(&mut bot, |message| match message {
        ServerMessage::Teleport(teleport) => Some(teleport),
        _ => None,
    })
    .await;
    let fired = receive(&mut bot, |message| match message {
        ServerMessage::WarpResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(fired.code, WarpCode::Ok);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_nqs_16_world_commands_at_their_minimum_levels() {
    let release = world_release("", STAT_SUCCESS);
    let (_work, _, config, tls) = fixture_with_toml(
        &release,
        &format!("[limits]\n{ACCOUNT_LIMITS}rate_gm_burst=64\n[script]\ntime_limit_ms=100"),
    );
    let ids = setup(
        &config,
        &[
            Player::new("Regular", GmLevel::Player),
            Player::new("Assistant", GmLevel::Helper),
            Player::new("Operator", GmLevel::GameMaster),
            Player::new("Director", GmLevel::Administrator),
        ],
    );
    let server = Server::start(config.clone()).await.unwrap();
    let (mut helper, _, _) = enter(&server, &tls, "Assistant", ids[1]).await;
    let (mut gm_bot, _, _) = enter(&server, &tls, "Operator", ids[2]).await;
    let (mut admin, _, _) = enter(&server, &tls, "Director", ids[3]).await;
    let (mut regular, _, _) = enter(&server, &tls, "Regular", ids[0]).await;
    for command in ["quests", "party"] {
        ok(gm(&mut helper, command).await);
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
        assert_eq!(gm(&mut helper, command).await.text, "unknown command");
        let result = gm(&mut gm_bot, command).await;
        if !matches!(command, "partykick Regular" | "partydisband Regular") {
            ok(result);
        } else {
            assert_ne!(result.text, "unknown command");
        }
    }
    helper
        .party_invite(proto::PartyInvite {
            name: "Regular".into(),
        })
        .unwrap();
    let invite = receive(&mut regular, |message| match message {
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
    receive(&mut helper, |message| {
        matches!(message, ServerMessage::PartyInfo(_)).then_some(())
    })
    .await;
    assert!(ok(gm(&mut helper, "party").await).contains("Regular"));
    ok(gm(&mut gm_bot, "partydisband Regular").await);
    let reason = receive(&mut regular, |message| match message {
        ServerMessage::PartyDisbanded(result) => Some(result.reason),
        _ => None,
    })
    .await;
    assert_eq!(reason, proto::PartyDisbandedReason::Gm);
    assert_eq!(gm(&mut gm_bot, "schedule 1").await.text, "unknown command");
    ok(gm(&mut admin, "schedule 1").await);
    let notice = receive(&mut regular, |message| match message {
        ServerMessage::Notice(notice) if notice.text.as_deref() == Some("notice.scheduled") => Some(notice),
        _ => None,
    })
    .await;
    assert_eq!(notice.args, ["value", "@test.label", "@@literal"]);
    ok(gm(&mut admin, "schedule 2").await);
    assert_eq!(ok(gm(&mut gm_bot, "worldvar trace").await), "trace = 85");
    assert_eq!(
        ok(gm(&mut gm_bot, "worldvar schedule.ran").await),
        "schedule.ran = 1"
    );
    assert_eq!(ok(gm(&mut gm_bot, "var ran").await), "ran = 1");
    server.shutdown().await.unwrap();
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let state = db.load_character(ids[2]).unwrap().unwrap().state;
    assert_eq!(state.events.bind, Some((1, 1)));
    assert!(matches!(db.world_request(&WorldRequest::Quests(ids[2])).unwrap(),
        WorldResponse::Quests(records) if records[0].counters[0] == 8 && records[0].step == 2));
}

#[tokio::test]
async fn t_nqs_13_list_all_checks_warp_level_at_choice() {
    let release = world_release("[warp]\nlist_all=true", STAT_SUCCESS);
    let (_work, _, config, tls) = fixture_with_toml(
        &release,
        &format!("[limits]\n{ACCOUNT_LIMITS}rate_gm_burst=64\n[script]\ntime_limit_ms=100"),
    );
    let id = setup(&config, &[Player::new("Operator", GmLevel::GameMaster)])[0];
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = enter(&server, &tls, "Operator", id).await;
    bot.object_use(proto::ObjectUse { event_id: 3 }).unwrap();
    let offer = receive(&mut bot, |message| match message {
        ServerMessage::WarpList(offer) => Some(offer),
        _ => None,
    })
    .await;
    assert_eq!(
        offer.entries.iter().map(|entry| entry.id).collect::<Vec<_>>(),
        [40, 41]
    );
    bot.warp_choose(proto::WarpChoose {
        token: offer.token,
        id: 41,
    })
    .unwrap();
    assert!(
        matches!(timeout(WAIT, recv_without_server_clock(&mut bot)).await.unwrap().unwrap(),
        ServerMessage::WarpResult(result) if result.code == WarpCode::Level && result.args == ["2"])
    );
    ok(gm(&mut bot, "level 2").await);
    bot.object_use(proto::ObjectUse { event_id: 3 }).unwrap();
    let named = receive(&mut bot, |message| match message {
        ServerMessage::WarpList(offer) => Some(offer),
        _ => None,
    })
    .await;
    assert_ne!(named.token, offer.token);
    bot.warp_choose(proto::WarpChoose {
        token: named.token,
        id: 41,
    })
    .unwrap();
    assert_eq!(zone_change(&mut bot).await.zone, 2);
    assert!(
        matches!(timeout(WAIT, recv_without_server_clock(&mut bot)).await.unwrap().unwrap(),
        ServerMessage::WarpResult(result) if result.code == WarpCode::Ok && result.name.as_deref() == Some("warp.restricted"))
    );
    assert_eq!(bot.zone_ready(2).await.unwrap().entered.zone, 2);
    server.shutdown().await.unwrap();
}
