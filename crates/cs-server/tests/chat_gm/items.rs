use super::*;
use crate::network_support::item_storage_barrier;
use cs_bot::proto::{
    ClientMessage, EntityKind, Interact, InventoryReason, InventoryUpdate, ItemCode, ItemMove, NpcWindow,
    NpcWindowClose, Pos, ShopBuy, ShopSell, TradeOffer, TradePhase, TradeReason, TradeSide,
};
use cs_pack_core::Role as AssetRole;

fn item_release(empty: bool) -> BuiltRelease {
    let manifest = "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\n";
    let without_items = format!("{manifest}values = ['looks']\n");
    let with_items = format!("{manifest}values = ['looks', 'items']\n");
    let mut files = BTreeMap::from([
        (
            "profile/profile.toml",
            if empty {
                without_items.as_str()
            } else {
                with_items.as_str()
            },
        ),
        (
            "tables/items.toml",
            r#"
[[row]]
id = 1001
name = 'items.blade'
category = 'weapon'
slots = [0]
durability_max = 100
flags = ['break_at_zero']
[[row]]
id = 1002
name = 'items.rations'
price = 12
weight = 1
stack_max = 8
[[row]]
id = 1003
name = 'items.heavy'
weight = 2
[[row]]
id = 1004
name = 'items.limited'
slots = [0]
level_min = 50
"#,
        ),
        ("tables/drop_tables.toml", "[[row]]\nid = 11\n"),
        (
            "tables/drop_entries.toml",
            "[[row]]\ntable = 11\nindex = 0\nkind = 'item'\nvalue = 1001\nchance = 1000000\n",
        ),
        (
            "tables/npc_templates.toml",
            "[[row]]\nid = 7\nkind = 'monster'\nnation = 2\n",
        ),
        (
            "tables/npc_combat.toml",
            "[[row]]\nid = 7\naggression = 'peaceful'\nhp_max = 1\ndrop_table = 11\n",
        ),
        (
            "zones/synthetic.cszsrv",
            "format = 1\nstart = { position = [4.0, 0.0, 4.0], heading = 0.0 }\n[[spawn]]\ntemplate = 7\nposition = [4.0, 0.0, 5.0]\nheading = 0.0\nrespawn_mode = 'never'\n",
        ),
    ]);
    if empty {
        files.insert("tables/shops.toml", "[[row]]\nid = 1\n");
        files.insert(
            "tables/shop_items.toml",
            "[[row]]\nshop = 1\nitem = 1002\npage = 0\nplace = 0\n",
        );
        files.insert(
            "tables/npc_templates.toml",
            "[[row]]\nid = 7\nkind = 'monster'\nnation = 2\n[[row]]\nid = 8\n",
        );
        files.insert(
            "tables/npc_combat.toml",
            "[[row]]\nid = 7\naggression = 'peaceful'\nhp_max = 1\ndrop_table = 11\nmoney_min = 30\nmoney_max = 30\n[[row]]\nid = 8\naggression = 'peaceful'\nshop = 1\n",
        );
        files.insert(
            "zones/synthetic.cszsrv",
            "format = 1\nstart = { position = [4.0, 0.0, 4.0], heading = 0.0 }\n[[spawn]]\ntemplate = 7\nposition = [4.0, 0.0, 5.0]\nheading = 0.0\nrespawn_mode = 'never'\n[[spawn]]\ntemplate = 8\nposition = [5.0, 0.0, 4.0]\nheading = 0.0\n",
        );
    } else {
        files.insert(
            "profile/items.toml",
            "durability_look_bands = [50]\n[inventory]\ncapacity = 1\nmoney_max = 40\n",
        );
        files.insert(
            "tables/item_states.toml",
            "[[row]]\nid = 7\nkey = 'bound'\nflags = ['no_drop']\n",
        );
        files.insert("tables/drop_tables.toml", "[[row]]\nid = 11\n[[row]]\nid = 12\n");
        files.insert(
            "tables/drop_entries.toml",
            "[[row]]\ntable = 11\nindex = 0\nkind = 'item'\nvalue = 1001\nchance = 1000000\n[[row]]\ntable = 12\nindex = 0\nkind = 'produce'\nvalue = 21\nchance = 1000000\n",
        );
        files.insert(
            "tables/production.toml",
            "[[row]]\ncode = 21\nindex = 0\nitem = 1002\nweight = 1\nlevel_min = 1\nnation = 1\n",
        );
    }
    build_synthetic_release(ReleaseOverrides {
        extra_files: files,
        omit_assets: vec!["tables/equipment_slots.cstbl"],
        asset_roles: BTreeMap::from([
            ("tables/drop_tables.cstbl", AssetRole::Server),
            ("tables/drop_entries.cstbl", AssetRole::Server),
            ("tables/production.cstbl", AssetRole::Server),
            ("tables/shops.cstbl", AssetRole::Server),
            ("tables/shop_items.cstbl", AssetRole::Server),
        ]),
        ..Default::default()
    })
}

fn inventory_update(message: ServerMessage) -> Option<InventoryUpdate> {
    match message {
        ServerMessage::InventoryUpdate(update) => Some(update),
        _ => None,
    }
}

#[tokio::test]
async fn t_isv_14_item_commands_levels_effects_and_audit() {
    use GmLevel::{Administrator, GameMaster, Helper, Player as Regular};
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_isv_14_item_commands_levels_effects_and_audit"
    )) {
        return;
    }

    let audit = Audit::default();
    let release = item_release(false);
    let (_work, _, config, tls) = fixture_with_toml(
        &release,
        &format!("[limits]\n{ACCOUNT_LIMITS}rate_gm_burst = 128\nrate_gm_per_sec = 32\n"),
    );
    let ids = setup(
        &config,
        &[
            Player::new("Ordinary", Regular),
            Player::new("Guide", Helper),
            Player::new("Operator", GameMaster),
            Player::new("Director", Administrator),
        ],
    );
    let server = Server::start(config)
        .with_subscriber(audit.subscriber("cs_server::gm"))
        .await
        .unwrap();
    let (mut ordinary, _, _) = enter(&server, &tls, "Ordinary", ids[0]).await;
    let (mut guide, _, _) = enter(&server, &tls, "Guide", ids[1]).await;
    let (mut operator, _, _) = enter(&server, &tls, "Operator", ids[2]).await;
    let (mut director, _, _) = enter(&server, &tls, "Director", ids[3]).await;

    let refusals = [
        ("Ordinary", &mut ordinary, &["inventory"][..]),
        (
            "Guide",
            &mut guide,
            &[
                "equip 0 1001",
                "give 1001",
                "take 1001",
                "money 25",
                "durability 0 50",
                "state 1 0 bound",
                "droptest 11",
                "itemlog Guide",
            ][..],
        ),
        ("Operator", &mut operator, &["drop 11"][..]),
    ];
    let mut expected = Vec::new();
    for (caller, bot, lines) in refusals {
        for &line in lines {
            assert_eq!(
                gm(bot, line).await,
                GmResult {
                    ok: false,
                    text: "unknown command".into()
                }
            );
            expected.push((caller, line, false));
        }
    }
    for (higher, absent) in [
        ("equip 0 1001 Director", "equip 0 1001 Missing"),
        ("give 1001 Director", "give 1001 Missing"),
        ("take 1001 Director", "take 1001 Missing"),
        ("money 4 Director", "money 4 Missing"),
        ("inventory Director", "inventory Missing"),
        ("durability 0 50 Director", "durability 0 50 Missing"),
        ("state 1 0 bound Director", "state 1 0 bound Missing"),
        ("itemlog Director", "itemlog Missing"),
    ] {
        let hidden = gm(&mut operator, higher).await;
        assert_eq!(hidden, gm(&mut operator, absent).await);
        assert_no_player(hidden);
        expected.extend([("Operator", higher, false), ("Operator", absent, false)]);
    }
    assert!(ok(gm(&mut guide, "inventory").await).contains("Guide inventory"));
    expected.push(("Guide", "inventory", true));

    let (_, granted) = gm_and_update(&mut operator, "give 1001", inventory_update).await;
    let serial = granted.changes[0].inst.as_ref().unwrap().serial;
    assert_eq!(granted.reason, InventoryReason::Gm);
    let (_, changed) = gm_and_update(&mut operator, "state 1 0 bound", inventory_update).await;
    assert_eq!(changed.changes[0].inst.as_ref().unwrap().state, 7);
    assert!(ok(gm(&mut guide, "inventory Ordinary").await).contains("Ordinary inventory"));
    let (_, equipped) = gm_and_update(&mut operator, "equip right_hand 1001", inventory_update).await;
    let worn = equipped
        .changes
        .iter()
        .find(|change| change.pos.area == 0)
        .unwrap()
        .inst
        .as_ref()
        .unwrap();
    assert_eq!((worn.serial, worn.state), (serial, 7));
    let (_, wear) = gm_and_update(&mut operator, "durability 0 40", inventory_update).await;
    assert_eq!(wear.reason, InventoryReason::Wear);
    assert_eq!(wear.changes[0].inst.as_ref().unwrap().durability, 40);

    ok(gm(&mut operator, "give 1001").await);
    ok(gm(&mut operator, "take 1001").await);
    let inventory = ok(gm(&mut operator, "inventory").await);
    assert!(inventory.contains(&format!("0:0 item 1001 x1 serial {serial}")));
    assert!(!inventory.contains("1:0 item"));
    let (_, broken) = gm_and_update(&mut operator, "durability right_hand 0", inventory_update).await;
    assert_eq!(broken.reason, InventoryReason::Wear);
    assert!(broken.changes[0].inst.is_none());
    assert_eq!(broken.notice.unwrap().text, "items.broken");

    for line in ["money 25", "money +10", "money -5"] {
        ok(gm(&mut operator, line).await);
    }
    for (line, error) in [
        ("give 1003", "TooHeavy"),
        ("money +11", "MoneyLimit"),
        ("money -31", "NotEnoughMoney"),
        ("take 1001", "Unavailable"),
        ("equip 0 1004", "Requirements"),
    ] {
        let result = gm(&mut operator, line).await;
        assert!(!result.ok && result.text.contains(error), "{result:?}");
        expected.push(("Operator", line, false));
    }
    assert!(ok(gm(&mut operator, "inventory").await).contains("money 30"));
    ok(gm(&mut director, "give 1003").await);
    ok(gm(&mut director, "equip 0 1004").await);

    let preview = ok(gm(&mut operator, "droptest 11 3").await);
    assert!(preview.contains("item 1001 x3"), "{preview}");
    let preview = ok(gm(&mut operator, "droptest 12").await);
    assert!(preview.contains("item 1002 x1"), "{preview}");
    session_barrier(&mut operator, |message| {
        matches!(message, ServerMessage::LootAvailable(_))
    })
    .await;
    let (_, loot) = gm_and_update(&mut director, "drop 11", |message| match message {
        ServerMessage::LootAvailable(available) => Some(available),
        _ => None,
    })
    .await;
    assert!(loot.corpse.is_none());
    operator.take_loot(1, loot.bundle, Some(0)).unwrap();
    assert_eq!(
        receive(&mut operator, |msg| match msg {
            ServerMessage::ItemResult(result) => Some(result.code),
            _ => None,
        })
        .await,
        ItemCode::NotAllowed
    );

    let history = ok(gm(&mut operator, "itemlog oPeRaToR 2").await);
    assert_eq!(history.lines().count(), 3);
    assert!(
        history.contains("money 5") && history.contains("money 10"),
        "{history}"
    );
    let history = ok(gm(&mut operator, &format!("itemlog {serial}")).await);
    assert!(
        history.contains("wear_break") && history.contains("gm"),
        "{history}"
    );
    use cs_storage::{ItemLogEntry, ItemLogKind, ItemParty};
    // `itemlog` lists the newest rows by time (ISV-110), so the batch is dated after the GM
    // commands above, which were logged at the current time.
    let batch_time = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
        + 3_600;
    let batch = (1..=201)
        .map(|amount| ItemLogEntry {
            time: batch_time,
            kind: ItemLogKind::Script,
            item: None,
            related_serial: None,
            from: None,
            to: Some(ItemParty::Character {
                id: ids[2],
                name: "Operator".into(),
            }),
            zone: 1,
            money: amount,
        })
        .collect();
    server.storage().append_item_log(batch).unwrap().await.unwrap();
    let first = ok(gm(&mut operator, "itemlog Operator 200").await);
    let pages: usize = first
        .lines()
        .next()
        .unwrap()
        .strip_prefix("[1/")
        .unwrap()
        .strip_suffix(']')
        .unwrap()
        .parse()
        .unwrap();
    let mut output = first.lines().skip(2).map(str::to_owned).collect::<Vec<_>>();
    for page in 2..=pages {
        let reply = receive(&mut operator, |message| match message {
            ServerMessage::GmResult(reply) => Some(reply),
            _ => None,
        })
        .await;
        let text = ok(reply);
        assert!(text.starts_with(&format!("[{page}/{pages}]\n")));
        output.extend(text.lines().skip(1).map(str::to_owned));
    }
    assert_eq!(output.len(), 200);
    for (row, amount) in output.into_iter().zip((2..=201).rev()) {
        assert!(row.ends_with(&format!("money {amount}")), "{row}");
    }
    expected.extend([
        ("Operator", "state 1 0 bound", true),
        ("Guide", "inventory Ordinary", true),
        ("Operator", "equip right_hand 1001", true),
        ("Operator", "durability 0 40", true),
        ("Operator", "take 1001", true),
        ("Operator", "durability right_hand 0", true),
        ("Operator", "money 25", true),
        ("Operator", "money +10", true),
        ("Operator", "money -5", true),
        ("Director", "give 1003", true),
        ("Director", "equip 0 1004", true),
        ("Operator", "droptest 11 3", true),
        ("Operator", "droptest 12", true),
        ("Director", "drop 11", true),
        ("Operator", "itemlog oPeRaToR 2", true),
        ("Operator", "itemlog Operator 200", true),
    ]);

    server.shutdown().await.unwrap();
    let logs = audit.0.lock().unwrap();
    let logs = std::str::from_utf8(&logs).unwrap();
    for (caller, command, ok) in expected {
        assert_eq!(
            logs.lines()
                .filter(|line| line.contains(&format!("character={caller} command={command:?} ok={ok}")))
                .count(),
            1,
            "{caller} {command}: {logs}"
        );
    }
    for (command, repeats) in [
        ("give 1001".into(), 2),
        ("inventory".into(), 2),
        (format!("itemlog {serial}"), 1),
    ] {
        assert_eq!(
            logs.lines()
                .filter(|line| line.contains(&format!("character=Operator command={command:?} ok=true")))
                .count(),
            repeats,
            "{logs}"
        );
    }
}

async fn item_ok(bot: &mut Bot, seq: u16) {
    let result = receive(bot, |message| match message {
        ServerMessage::ItemResult(result) if result.seq == seq => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(result.code, ItemCode::Ok, "{result:?}");
}

#[tokio::test]
async fn t_isv_15_empty_profile_pick_up_move_equip_buy_sell_and_trade() {
    let release = item_release(true);
    let (_work, _, config, tls) = fixture_with_toml(&release, "");
    let ids = setup(
        &config,
        &[
            Player::new("Ordinary", GmLevel::Player),
            Player::new("Receiver", GmLevel::Player),
        ],
    );
    let server = Server::start(config).await.unwrap();
    let (mut bot, entry, sender) = enter(&server, &tls, "Ordinary", ids[0]).await;
    zone_barrier(&mut bot, sender, |_| false).await;
    item_storage_barrier(&server).await;
    let inventory = entry.inventory.unwrap();
    assert!(inventory.slots.is_empty());
    assert_eq!(inventory.money, 0);
    assert!(
        inventory
            .areas
            .iter()
            .any(|area| area.area == 1 && area.size == 32)
    );
    let npc = entry
        .entities
        .iter()
        .find(|spawn| spawn.kind == EntityKind::Monster)
        .unwrap();
    bot.attack_start(npc.id).unwrap();
    let loot = receive(&mut bot, |message| match message {
        ServerMessage::LootAvailable(loot) if loot.corpse == Some(npc.id) => Some(loot),
        _ => None,
    })
    .await;
    bot.open_loot(loot.bundle).unwrap();
    let index = receive(&mut bot, |message| match message {
        ServerMessage::LootContents(contents) => {
            assert_eq!(contents.entries[0].item, 1001);
            Some(contents.entries[0].index)
        }
        _ => None,
    })
    .await;
    bot.take_loot(1, loot.bundle, Some(index)).unwrap();
    let grant = receive(&mut bot, inventory_update).await;
    assert_eq!(grant.reason, InventoryReason::PickUp);
    let picked = &grant.changes[0];
    let blade = picked.inst.as_ref().unwrap();
    assert_eq!((blade.item, blade.count, blade.durability), (1001, 1, 100));
    item_ok(&mut bot, 1).await;
    bot.take_loot(2, loot.bundle, None).unwrap();
    let coins = receive(&mut bot, inventory_update).await;
    assert_eq!(coins.money, Some(30));
    item_ok(&mut bot, 2).await;

    let mut from = picked.pos.clone();
    for (seq, to) in [
        (3, Pos { area: 1, index: 1 }),
        (4, Pos { area: 0, index: 0 }),
        (5, Pos { area: 1, index: 1 }),
    ] {
        bot.move_item(ItemMove {
            seq,
            from,
            to: to.clone(),
            serial: blade.serial,
            count: 0,
        })
        .unwrap();
        let moved = receive(&mut bot, inventory_update).await;
        assert_eq!(moved.reason, InventoryReason::Move);
        assert!(
            moved
                .changes
                .iter()
                .any(|change| change.pos == to && change.inst.as_ref() == Some(blade))
        );
        item_ok(&mut bot, seq).await;
        from = to;
    }

    let merchant = entry
        .entities
        .iter()
        .find(|spawn| spawn.template == 8)
        .unwrap()
        .id;
    bot.send(ClientMessage::Interact(Interact { target: merchant }))
        .unwrap();
    let shop = receive(&mut bot, |message| match message {
        ServerMessage::ShopOpen(shop) if shop.npc == merchant => Some(shop),
        _ => None,
    })
    .await;
    assert_eq!((shop.currency, shop.tax_percent), (0, 0));
    let quote = shop.entries.iter().find(|entry| entry.item == 1002).unwrap();
    assert_eq!(quote.price, 12);
    bot.send(ClientMessage::ShopBuy(ShopBuy {
        seq: 6,
        npc: shop.npc,
        shop: shop.shop,
        item: quote.item,
        count: 2,
        to: None,
        price: quote.price,
        page: quote.page,
        place: quote.place,
    }))
    .unwrap();
    let purchase = receive(&mut bot, inventory_update).await;
    assert_eq!((purchase.reason, purchase.money), (InventoryReason::Buy, Some(6)));
    let place = &purchase.changes[0];
    assert_eq!(place.pos, Pos { area: 1, index: 0 });
    let rations = place.inst.as_ref().unwrap();
    assert_eq!((rations.item, rations.count, rations.state), (1002, 2, 0));
    item_ok(&mut bot, 6).await;

    bot.send(ClientMessage::ShopSell(ShopSell {
        seq: 7,
        npc: shop.npc,
        at: place.pos.clone(),
        serial: rations.serial,
        count: rations.count,
        price: 3,
    }))
    .unwrap();
    let sale = receive(&mut bot, inventory_update).await;
    assert_eq!((sale.reason, sale.money), (InventoryReason::Sell, Some(12)));
    assert_eq!(sale.changes[0].pos, place.pos);
    assert!(sale.changes[0].inst.is_none());
    item_ok(&mut bot, 7).await;
    bot.send(ClientMessage::NpcWindowClose(NpcWindowClose {
        npc: shop.npc,
        window: NpcWindow::Shop,
        code: None,
        detail: None,
    }))
    .unwrap();

    let (mut partner, _, receiver) = enter(&server, &tls, "Receiver", ids[1]).await;
    bot.ask_trade(receiver).unwrap();
    receive(&mut partner, |message| match message {
        ServerMessage::TradeAsked(ask) if ask.from == sender => Some(()),
        _ => None,
    })
    .await;
    partner.answer_trade(true).unwrap();
    for peer in [&mut bot, &mut partner] {
        receive(peer, |message| match message {
            ServerMessage::TradeState(state) if state.state == TradePhase::Open => Some(()),
            _ => None,
        })
        .await;
    }
    bot.offer_trade(TradeOffer {
        seq: 8,
        at: from.clone(),
        serial: blade.serial,
        count: blade.count,
    })
    .unwrap();
    let offer = receive(&mut partner, |message| match message {
        ServerMessage::TradeOffers(offer) if offer.side == TradeSide::Partner => Some(offer),
        _ => None,
    })
    .await;
    assert_eq!(&offer.items[0].inst, blade);
    bot.decide_trade().unwrap();
    partner.decide_trade().unwrap();
    let inventory_after_trade =
        |message| inventory_update(message).filter(|update| update.reason == InventoryReason::Trade);
    let lost = receive(&mut bot, inventory_after_trade).await;
    assert!(
        lost.changes
            .iter()
            .any(|change| change.pos == from && change.inst.is_none())
    );
    let gained = receive(&mut partner, inventory_after_trade).await;
    assert!(
        gained
            .changes
            .iter()
            .any(|change| change.inst.as_ref() == Some(blade))
    );
    for peer in [&mut bot, &mut partner] {
        receive(peer, |message| match message {
            ServerMessage::TradeState(state) if state.state == TradePhase::None => {
                assert_eq!(state.reason, Some(TradeReason::Done));
                Some(())
            }
            _ => None,
        })
        .await;
    }
    let saved = server
        .storage()
        .load_character(ids[1])
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.state.inventory[0].item.serial, blade.serial);
    server.shutdown().await.unwrap();
}
