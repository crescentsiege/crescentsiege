//! Stall signs and the order of stall replies (specs/32 MSG-085, MSG-086) on the running server.

use cs_bot::proto::{
    ClientMessage, InventoryReason, MoveInput, MoveMode, Pos, StallAdd, StallBrowse, StallBuy, StallOpen,
    StallStart, ZoneReady,
};

use super::*;

const RULES: &str = r#"
return {
    stall_allowed = function(c) return {code = 'ok'} end,
    stall_item_allowed = function(c, item, inst) return 'ok' end,
    stall_style = function(c) return 7 end,
    stall_board = function(c, places)
        local entry = places[1]
        if entry then return {entry.inst.item, entry.count} end
        return {0, 0}
    end,
    stall_buy_allowed = function(buyer, owner) return true end,
    stall_fee = function(owner, item, unit_price, count) return 0 end,
    regen = function() return {hp = 0, mp = 0} end,
}
"#;

fn stall_content() -> Content {
    Content::new()
        .file(
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n\
             [parts]\nvalues = ['looks', 'items', 'interest', 'stalls', 'stalls_world']\n",
        )
        .file(
            "profile/items.toml",
            "[inventory]\nmoney_max = 1000\ncapacity = 8\n",
        )
        .file("profile/interest.toml", "region_size = 8.0\nradius = 1\n")
        .file(
            "profile/stalls.toml",
            "[stall]\nplaces = 4\ntitle_max = 8\nprice_max = 100\nrange = 8.0\n",
        )
        .file(
            "profile/world/stalls.toml",
            "[stall]\nstyles = [{style = 0, board = 3}, {style = 7, board = 2}]\n",
        )
        .rules(RULES)
        .file(
            "tables/inventory_areas.toml",
            "[[row]]\nid = 0\nkey = 'worn'\nkind = 'worn'\n\
             [[row]]\nid = 1\nkey = 'bag'\nkind = 'bag'\nsize = 8\n",
        )
        .file(
            "tables/items.toml",
            "[[row]]\nid = 2001\nname = 'items.ration'\nstack_max = 8\n",
        )
}

/// The messages up to and including the `ItemResult` of `seq`.
async fn through_result(bot: &mut Bot, seq: u16) -> Vec<ServerMessage> {
    until(
        bot,
        |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == seq),
    )
    .await
}

/// The kinds of the stall messages in `seen`, in order, with the result's code.
fn stall_kinds(seen: &[ServerMessage]) -> Vec<String> {
    seen.iter()
        .filter_map(|message| match message {
            ServerMessage::StallPlaces(places) => {
                Some(format!("places {:?} {}", places.state, places.places.len()))
            }
            ServerMessage::StallSign(sign) => Some(format!("sign {} {:?}", sign.open, sign.board)),
            ServerMessage::StallContents(contents) => Some(format!("contents {}", contents.open)),
            ServerMessage::StallSold(sold) => Some(format!("sold {} {}", sold.item, sold.count)),
            ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Stall => {
                Some("inventory stall".to_owned())
            }
            ServerMessage::ItemResult(result) => Some(format!("result {} {:?}", result.seq, result.code)),
            _ => None,
        })
        .collect()
}

/// MSG-086: `StallOpen`, `StallAdd`, `StallStart` send `StallPlaces` to the owner, then (start)
/// `StallSign`, then `ItemResult`; `StallBrowse` sends `StallContents { open }` then the
/// result, a refused one only the result; `StallBuy` sends the buyer `InventoryUpdate { stall }`
/// and its result, the owner `InventoryUpdate { stall }`, `StallPlaces` and `StallSold`, then
/// `StallContents` to the browser and `StallSign` for the changed board.
/// MSG-085: `StallSign` goes to every player whose interest area holds the owner, the owner
/// included, when the stall opens, changes its board or closes; a player who sees the owner
/// spawn gets the sign after the spawn; a despawned owner's stall gets no closing sign; the
/// board has as many numbers as the style shows and a closed sign has an empty title.
#[tokio::test]
async fn msg_085_086_stall_signs_reach_the_interest_area_and_stall_replies_keep_their_order() {
    let _timed = Timed::start("msg_085_086");
    let world = World::start(stall_content()).await;
    let seller = world
        .player(
            Seed::new("Seller")
                .at(6.0, 4.0)
                .items(vec![instance(1, 0, 101, 2001, 5)]),
        )
        .await;
    let buyer = world.player(Seed::new("Buyer").at(6.5, 4.0).money(100)).await;
    let entrant = world
        .player(Seed::new("Entrant").at(6.5, 5.0).gm(GmLevel::Administrator))
        .await;
    let (mut owner, owner_entity, _) = world.join("Seller", seller).await;
    let (mut shopper, shopper_entity, _) = world.join("Buyer", buyer).await;

    // Setting up: places, then the result.
    owner.stall_open(StallOpen { seq: 1 }).unwrap();
    assert_eq!(
        stall_kinds(&through_result(&mut owner, 1).await),
        ["places SettingUp 0", "result 1 Ok"]
    );
    owner
        .stall_add(StallAdd {
            seq: 2,
            place: 0,
            at: Pos { area: 1, index: 0 },
            serial: 101,
            count: 3,
            price: 10,
        })
        .unwrap();
    assert_eq!(
        stall_kinds(&through_result(&mut owner, 2).await),
        ["places SettingUp 1", "result 2 Ok"]
    );
    // No sign while the stall is being set up.
    let seen = zone_barrier(&mut shopper, shopper_entity).await;
    assert!(stall_kinds(&seen).is_empty(), "{seen:?}");
    // Opening: places, the sign (style 7 shows two numbers), the result; the buyer near by
    // gets the sign too.
    owner
        .stall_start(StallStart {
            seq: 3,
            title: "Signs".to_owned(),
        })
        .unwrap();
    assert_eq!(
        stall_kinds(&through_result(&mut owner, 3).await),
        ["places Open 1", "sign true [2001, 3]", "result 3 Ok"]
    );
    let sign = message(&mut shopper, |message| match message {
        ServerMessage::StallSign(sign) if sign.owner == owner_entity => Some(sign),
        _ => None,
    })
    .await;
    assert_eq!((sign.open, sign.style, sign.title.as_str()), (true, 7, "Signs"));

    // A player entering the zone near the owner: the owner's spawn, then its sign.
    let (mut entering, _) = world.world_session("Entrant").await;
    let entered = entering.select_character(entrant.0).await.unwrap();
    let entering_entity = entered.entity;
    entering
        .send(ClientMessage::ZoneReady(ZoneReady { zone: entered.zone }))
        .unwrap();
    let loading = until(&mut entering, |message| {
        matches!(message, ServerMessage::ZoneEntered(_))
    })
    .await;
    let spawn_at = loading
        .iter()
        .position(|message| matches!(message, ServerMessage::EntitySpawn(spawn) if spawn.id == owner_entity));
    let sign_at = loading.iter().position(
        |message| matches!(message, ServerMessage::StallSign(sign) if sign.owner == owner_entity && sign.open),
    );
    assert!(
        matches!((spawn_at, sign_at), (Some(spawn), Some(sign)) if spawn < sign),
        "{loading:#?}"
    );

    // Browsing: the contents, then the result; a refused browse only the result.
    shopper
        .stall_browse(StallBrowse {
            seq: 1,
            owner: entering_entity,
        })
        .unwrap();
    let refused = stall_kinds(&through_result(&mut shopper, 1).await);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_ne!(refused[0], "result 1 Ok");
    shopper
        .stall_browse(StallBrowse {
            seq: 2,
            owner: owner_entity,
        })
        .unwrap();
    assert_eq!(
        stall_kinds(&through_result(&mut shopper, 2).await),
        ["contents true", "result 2 Ok"]
    );

    // Buying one of three: the buyer's update and result, the contents, the changed sign;
    // the owner's update, places and sale, then the sign; the entrant only the sign.
    shopper
        .stall_buy(StallBuy {
            seq: 3,
            owner: owner_entity,
            place: 0,
            serial: 101,
            count: 1,
            price: 10,
            to: None,
        })
        .unwrap();
    let changed = |message: &ServerMessage| matches!(message, ServerMessage::StallSign(sign) if sign.owner == owner_entity && sign.board == [2001, 2]);
    assert_eq!(
        stall_kinds(&until(&mut shopper, changed).await),
        [
            "inventory stall",
            "result 3 Ok",
            "contents true",
            "sign true [2001, 2]"
        ]
    );
    assert_eq!(
        stall_kinds(&until(&mut owner, changed).await),
        [
            "inventory stall",
            "places Open 1",
            "sold 2001 1",
            "sign true [2001, 2]"
        ]
    );
    assert_eq!(
        stall_kinds(&until(&mut entering, changed).await),
        ["sign true [2001, 2]"]
    );

    // The entrant walks out of range: the owner despawns and no closing sign follows.
    entering.gm_command("goto 1 60 60").unwrap();
    let mut seen = until(&mut entering, |message| {
        matches!(message, ServerMessage::GmResult(_))
    })
    .await;
    seen.extend(zone_barrier(&mut entering, entering_entity).await);
    assert!(
        seen.iter().any(
            |message| matches!(message, ServerMessage::EntityDespawn(despawn) if despawn.id == owner_entity)
        ),
        "{seen:#?}"
    );
    assert!(stall_kinds(&seen).is_empty(), "{seen:?}");
    // Closing: a sign with an empty title and an empty board to the owner and the buyer;
    // nothing to the entrant, which no longer sees the owner.
    owner.stall_close().unwrap();
    for bot in [&mut owner, &mut shopper] {
        let sign = message(bot, |message| match message {
            ServerMessage::StallSign(sign) if sign.owner == owner_entity => Some(sign),
            _ => None,
        })
        .await;
        assert_eq!(
            (sign.open, sign.title.as_str(), sign.board.as_slice()),
            (false, "", &[0, 0][..])
        );
    }
    let seen = settle(&world, &mut entering, entering_entity).await;
    assert!(stall_kinds(&seen).is_empty(), "{seen:?}");
    drop((owner, shopper, entering));
    world.end().await;
}

/// The messages sent up to a zone round trip after one more zone tick.
async fn settle(world: &World, bot: &mut Bot, entity: EntityId) -> Vec<ServerMessage> {
    let mut seen = zone_barrier(bot, entity).await;
    world.tick_zone(WORLD, 1, 1).await.unwrap();
    seen.extend(zone_barrier(bot, entity).await);
    seen
}

/// The kind of every message in `seen`, in order: a stall sign or the owner's spawn and
/// despawn with what tells them apart, anything else by its name.
fn sign_kinds(seen: &[ServerMessage], owner: EntityId) -> Vec<String> {
    seen.iter()
        .filter_map(|message| match message {
            ServerMessage::StallSign(sign) if sign.owner == owner => {
                Some(format!("sign {} {:?} {:?}", sign.open, sign.title, sign.board))
            }
            ServerMessage::EntitySpawn(spawn) if spawn.id == owner => Some("spawn".to_owned()),
            ServerMessage::EntityDespawn(despawn) if despawn.id == owner => Some("despawn".to_owned()),
            ServerMessage::MoveCorrection(_) => Some("correction".to_owned()),
            _ => None,
        })
        .collect()
}

/// Walk `bot` along `steps`, each step applied by the zone's next ticks; every message it was
/// sent on the way and after the last step's zone round trip.
async fn walk(
    world: &World,
    bot: &mut Bot,
    entity: EntityId,
    first_seq: u16,
    steps: &[f32],
) -> Vec<ServerMessage> {
    let mut seen = Vec::new();
    for (seq, &x) in (first_seq..).zip(steps) {
        world.tick_zone(WORLD, 1, 3).await.unwrap();
        bot.move_input(MoveInput {
            seq,
            tick: u32::MAX,
            position: [x, 0.0, 4.0],
            heading: 0.0,
            mode: MoveMode::Walk,
            speed: None,
        })
        .unwrap();
        world.tick_zone(WORLD, 1, 1).await.unwrap();
        seen.extend(zone_barrier(bot, entity).await);
    }
    seen.extend(settle(world, bot, entity).await);
    seen
}

/// T-MSG-71 (MSG-085): a player who walks into range of an open stall gets the owner's
/// `EntitySpawn` then its `StallSign`; one who walks out gets `EntityDespawn` and no `StallSign`;
/// the open, a board change and the close reach every interested player exactly once, the owner
/// included, and nobody out of range.
#[tokio::test]
async fn t_msg_71_stall_signs_follow_range_entry_and_reach_each_interested_player_once() {
    let _timed = Timed::start("t_msg_71");
    let world = World::start(stall_content()).await;
    let seller = world
        .player(
            Seed::new("Seller")
                .at(6.0, 4.0)
                .items(vec![instance(1, 0, 101, 2001, 5)]),
        )
        .await;
    let buyer = world.player(Seed::new("Buyer").at(6.5, 4.0).money(100)).await;
    // Interest regions are 8 m with a radius of one: x 16.4 is two regions from the owner.
    let walker = world.player(Seed::new("Walker").at(16.4, 4.0)).await;
    let (mut owner, owner_entity, _) = world.join("Seller", seller).await;
    let (mut shopper, shopper_entity, _) = world.join("Buyer", buyer).await;
    let (mut walking, walker_entity, entry) = world.join("Walker", walker).await;
    assert!(!entry.entities.iter().any(|spawn| spawn.id == owner_entity));
    let open_sign = r#"sign true "Signs" [2001, 3]"#;
    let sold_sign = r#"sign true "Signs" [2001, 2]"#;
    let closed_sign = r#"sign false "" [0, 0]"#;
    // Each interested player's signs for one change: up to the expected one, then a settled zone
    // round trip, so a second copy would show.
    let once = async |world: &World, bot: &mut Bot, entity: EntityId, expected: &str| {
        let mut seen = until(bot, |message| {
            sign_kinds(std::slice::from_ref(message), owner_entity)
                .first()
                .map(String::as_str)
                == Some(expected)
        })
        .await;
        seen.extend(settle(world, bot, entity).await);
        let signs: Vec<_> = sign_kinds(&seen, owner_entity)
            .into_iter()
            .filter(|kind| kind.starts_with("sign"))
            .collect();
        assert_eq!(signs, [expected], "{seen:#?}");
    };
    let none = async |world: &World, bot: &mut Bot, entity: EntityId| {
        let seen = settle(world, bot, entity).await;
        assert!(sign_kinds(&seen, owner_entity).is_empty(), "{seen:#?}");
    };

    // Open: the owner and the buyer near by, once each; the distant walker nothing.
    owner.stall_open(StallOpen { seq: 1 }).unwrap();
    through_result(&mut owner, 1).await;
    owner
        .stall_add(StallAdd {
            seq: 2,
            place: 0,
            at: Pos { area: 1, index: 0 },
            serial: 101,
            count: 3,
            price: 10,
        })
        .unwrap();
    through_result(&mut owner, 2).await;
    owner
        .stall_start(StallStart {
            seq: 3,
            title: "Signs".to_owned(),
        })
        .unwrap();
    once(&world, &mut owner, owner_entity, open_sign).await;
    once(&world, &mut shopper, shopper_entity, open_sign).await;
    none(&world, &mut walking, walker_entity).await;

    // Walking into range: the owner's spawn, then its open sign, once.
    let seen = walk(&world, &mut walking, walker_entity, 1, &[16.0, 15.6]).await;
    assert_eq!(sign_kinds(&seen, owner_entity), ["spawn", open_sign], "{seen:#?}");

    // A board change reaches all three once.
    shopper
        .stall_browse(StallBrowse {
            seq: 1,
            owner: owner_entity,
        })
        .unwrap();
    through_result(&mut shopper, 1).await;
    shopper
        .stall_buy(StallBuy {
            seq: 2,
            owner: owner_entity,
            place: 0,
            serial: 101,
            count: 1,
            price: 10,
            to: None,
        })
        .unwrap();
    once(&world, &mut owner, owner_entity, sold_sign).await;
    once(&world, &mut shopper, shopper_entity, sold_sign).await;
    once(&world, &mut walking, walker_entity, sold_sign).await;

    // Walking out of range: the owner's despawn and no sign.
    let seen = walk(&world, &mut walking, walker_entity, 3, &[16.0, 16.4]).await;
    assert_eq!(sign_kinds(&seen, owner_entity), ["despawn"], "{seen:#?}");

    // The close reaches the owner and the buyer once; the walker, out of range, nothing.
    owner.stall_close().unwrap();
    once(&world, &mut owner, owner_entity, closed_sign).await;
    once(&world, &mut shopper, shopper_entity, closed_sign).await;
    none(&world, &mut walking, walker_entity).await;
    drop((owner, shopper, walking));
    world.end().await;
}

/// ISV-074: a character with a stall (here still being set up) is busy for trade, so an ask to it
/// or from it answers `busy`, while the same asker's ask to a character without one invites.
#[tokio::test]
async fn isv_074_a_character_with_a_stall_is_busy_for_trade() {
    use cs_bot::proto::{TradePhase, TradeReason};

    let _timed = Timed::start("isv_074_stall");
    let world = World::start(stall_content()).await;
    let seller = world.player(Seed::new("Seller").at(6.0, 4.0)).await;
    let buyer = world.player(Seed::new("Buyer").at(6.5, 4.0)).await;
    let other = world.player(Seed::new("Other").at(6.0, 4.5)).await;
    let (mut owner, owner_entity, _) = world.join("Seller", seller).await;
    let (mut asker, asker_entity, _) = world.join("Buyer", buyer).await;
    let (_bystander, other_entity, _) = world.join("Other", other).await;
    let trade_state = |message: ServerMessage| match message {
        ServerMessage::TradeState(state) => Some((state.state, state.reason)),
        _ => None,
    };
    owner.stall_open(StallOpen { seq: 1 }).unwrap();
    through_result(&mut owner, 1).await;
    asker.ask_trade(owner_entity).unwrap();
    assert_eq!(
        message(&mut asker, trade_state).await,
        (TradePhase::None, Some(TradeReason::Busy))
    );
    owner.ask_trade(asker_entity).unwrap();
    assert_eq!(
        message(&mut owner, trade_state).await,
        (TradePhase::None, Some(TradeReason::Busy))
    );
    asker.ask_trade(other_entity).unwrap();
    assert_eq!(
        message(&mut asker, trade_state).await,
        (TradePhase::Waiting, None)
    );
    world.end().await;
}
