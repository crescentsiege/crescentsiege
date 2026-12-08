use super::*;

const DROPS: &str = "
[[row]]
table=1
index=0
kind='item'
value=608
chance=1000000
[[row]]
table=1
index=1
kind='item'
value=609
chance=1000000
[[row]]
table=1
index=2
kind='item'
value=610
chance=1000000
[[row]]
table=1
index=3
kind='item'
value=611
chance=1000000
";

fn loot_release(bag_size: u16) -> BuiltRelease {
    let items = format!(
        "{ITEMS}
[[row]]
id=608
name='loot.stackable'
stack_max=10
price=10
[[row]]
id=609
name='loot.valuable'
price=1000
[[row]]
id=610
name='loot.cheap'
price=5
[[row]]
id=611
name='loot.heavy'
price=1000
weight=10000
"
    );
    let combat = COMBAT.replace(
        "id=2\nhp_max=100",
        "id=2\nhp_max=100\ndrop_table=1\nmoney_min=7\nmoney_max=7",
    );
    let areas = AREAS.replace("size=16", &format!("size={bag_size}"));
    release_with(
        BTreeMap::from([
            (
                "profile/profile.toml",
                "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks', 'companions', 'companions_world', 'items', 'quests_party']",
            ),
            (
                "profile/items.toml",
                "[inventory]\ncapacity=10\n[ground]\nopen_range=100",
            ),
            (
                "profile/world/companions.toml",
                "[familiars]\nloot_range=7\nowner_range=8\nloot_consumes=1\nloot_interval=10",
            ),
            (
                "profile/world/quests_party.toml",
                "[party]\nloot_modes=['round_robin']",
            ),
            (
                "profile/rules/loot_test.luau",
                "return { hit_chance=function() return 'normal' end, damage=function() return {hp=10,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end, party_level_ok=function() return true end }",
            ),
            ("tables/items.toml", items.as_str()),
            ("tables/inventory_areas.toml", areas.as_str()),
            ("tables/npc_templates.toml", NPCS),
            ("tables/npc_combat.toml", combat.as_str()),
            ("tables/drop_tables.toml", "[[row]]\nid=1"),
            ("tables/drop_entries.toml", DROPS),
        ]),
        None,
    )
}

#[tokio::test]
async fn t_fms_08_walk_tie_break_strict_range_money_filter_weight_and_owner_notice() {
    let release = loot_release(16);
    let (_dir, _, mut config, tls) = fixture_with_toml(&release, LIMITS);
    config.manual_zone_ticks_for_test = true;
    let lock = rusqlite::Connection::open(&config.storage.path).unwrap();
    let hz = u64::from(config.worlds[0].tick_rate_hz);
    seed(&config, &["Keeper"]);
    let owner = seed_player(
        &config,
        "Keeper",
        GmLevel::Administrator,
        CharacterState {
            inventory: vec![bag_slot(7, 850, 604, 4)].into(),
            ..Default::default()
        },
    );
    let server = Server::start(config).await.unwrap();
    let (mut bot, entered, _) = login(&server, &tls, "Keeper", owner).await;
    gm(&mut bot, "familiarmake hare Finder", true).await;
    let serial = equip(&mut bot, 1, 600).await;
    server
        .place_character_for_test(owner, 1, [12.0, 0.0, 12.0], 0.0)
        .await
        .unwrap();
    let pet = summon(&mut bot, 2, 1).await;
    let start = position(&server, pet.id).await;
    bot.move_item(ItemMove {
        seq: 3,
        from: Pos { area: 1, index: 7 },
        to: Pos { area: 5, index: 0 },
        serial: 850,
        count: 0,
    })
    .unwrap();
    assert_eq!(item_result(&mut bot, 3).await.code, ItemCode::Ok);
    bot.familiar_loot_filter(FamiliarLootFilter {
        enabled: true,
        stackable: true,
        min_value: 100,
    })
    .unwrap();
    let exact = leave_drop(
        &server,
        &mut bot,
        entered.entity,
        [start[0] + 7.0, start[1], start[2]],
    )
    .await;
    set_stance(&mut bot, 4, pet.id, Stance::Loot, CompanionCode::Ok).await;
    run(&server, Command::AdvanceTicks(hz)).await;
    assert_eq!(position(&server, pet.id).await, start);
    assert_eq!(contents(&mut bot, exact).await.money, 7);

    let first = leave_drop(
        &server,
        &mut bot,
        entered.entity,
        [start[0] + 3.0, start[1], start[2]],
    )
    .await;
    let second = leave_drop(
        &server,
        &mut bot,
        entered.entity,
        [start[0] - 3.0, start[1], start[2]],
    )
    .await;
    assert!(first < second);
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    {
        let loot_tick = run(&server, Command::AdvanceTicks(hz * 10));
        tokio::pin!(loot_tick);
        tokio::select! {
            reply = &mut loot_tick => panic!("loot tick finished before its supply write: {reply:?}"),
            () = super::super::durability::while_blocked(&mut bot, |message| {
                matches!(message, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::PickUp)
            }) => {}
        }
        lock.execute_batch("COMMIT").unwrap();
        loot_tick.await;
    }
    let arrived = position(&server, pet.id).await;
    assert!(
        arrived[0] > start[0] + 1.0 && arrived[0] <= start[0] + 3.0,
        "{arrived:?}"
    );
    let left = contents(&mut bot, first).await;
    assert_eq!(left.money, 0);
    assert_eq!(
        left.entries.iter().map(|entry| entry.item).collect::<Vec<_>>(),
        [610, 611]
    );
    let untouched = contents(&mut bot, second).await;
    assert_eq!((untouched.money, untouched.entries.len()), (7, 4));
    let inventory = inventory_snapshot(&mut bot).await;
    assert_eq!(inventory.money, 7);
    for wanted in [608, 609] {
        assert!(inventory.slots.iter().any(|slot| slot.inst.item == wanted));
    }
    for skipped in [610, 611] {
        assert!(!inventory.slots.iter().any(|slot| slot.inst.item == skipped));
    }
    let supplies = server
        .storage()
        .load_familiar_places(serial, 5)
        .unwrap()
        .await
        .unwrap();
    assert_eq!((supplies[0].item.serial, supplies[0].item.count), (850, 3));

    run(&server, Command::AdvanceTicks(hz * 9 + 1)).await;
    // An active trip is kept while a nearby teleport moves its owner outside the owner radius.
    server
        .place_character_for_test(owner, 1, [26.0, 0.0, 12.0], 0.0)
        .await
        .unwrap();
    run(&server, Command::AdvanceTicks(hz * 10)).await;
    let notice = receive(&mut bot, |message| match message {
        ServerMessage::Notice(notice) if notice.kind == "familiar" => Some(notice),
        _ => None,
    })
    .await;
    assert_eq!(notice.text.as_deref(), Some("familiars.loot_too_far"));
    assert_eq!(contents(&mut bot, exact).await.money, 7);
    server.shutdown().await.unwrap();
}

async fn position(server: &Server, id: EntityId) -> [f32; 3] {
    match run(server, Command::InspectBrain(id)).await {
        Reply::Brain { position, .. } => position,
        reply => panic!("expected NPC position, got {reply:?}"),
    }
}

async fn leave_drop(server: &Server, bot: &mut Bot, owner: EntityId, at: [f32; 3]) -> EntityId {
    let enemy = spawn(server, 2, at).await;
    run(
        server,
        Command::RecordNpcDamage {
            npc: enemy,
            striker: owner,
        },
    )
    .await;
    run(server, Command::Kill(enemy)).await;
    receive(bot, |message| match message {
        ServerMessage::LootAvailable(bundle) if bundle.corpse == Some(enemy) => Some(bundle.bundle),
        _ => None,
    })
    .await
}

async fn contents(bot: &mut Bot, bundle: EntityId) -> LootContents {
    bot.send(ClientMessage::LootOpen(LootOpen { bundle })).unwrap();
    receive(bot, |message| match message {
        ServerMessage::LootContents(contents) if contents.bundle == bundle => Some(contents),
        ServerMessage::LootClosed(closed) if closed.bundle == bundle => {
            panic!("bundle inaccessible: {closed:?}")
        }
        _ => None,
    })
    .await
}

#[tokio::test]
async fn t_fms_08_loot_respects_private_claim_full_bag_and_party_distribution() {
    let release = loot_release(4);
    let (_dir, _, mut config, tls) = fixture_with_toml(&release, LIMITS);
    config.manual_zone_ticks_for_test = true;
    let hz = u64::from(config.worlds[0].tick_rate_hz);
    seed(&config, &["Keeper", "Peer"]);
    let owner = seed_player(
        &config,
        "Keeper",
        GmLevel::Administrator,
        CharacterState {
            inventory: vec![
                bag_slot(0, 851, 604, 4),
                bag_slot(1, 852, 610, 1),
                bag_slot(2, 853, 610, 1),
            ]
            .into(),
            ..Default::default()
        },
    );
    let peer = seed_player(&config, "Peer", GmLevel::Player, Default::default());
    let server = Server::start(config).await.unwrap();
    let (mut bot, entered, _) = login(&server, &tls, "Keeper", owner).await;
    let (mut peer_bot, peer_entity, _) = login(&server, &tls, "Peer", peer).await;
    gm(&mut bot, "familiarmake hare Finder", true).await;
    equip(&mut bot, 1, 600).await;
    let pet = summon(&mut bot, 2, 1).await;
    bot.move_item(ItemMove {
        seq: 3,
        from: Pos { area: 1, index: 0 },
        to: Pos { area: 5, index: 0 },
        serial: 851,
        count: 0,
    })
    .unwrap();
    assert_eq!(item_result(&mut bot, 3).await.code, ItemCode::Ok);
    gm(&mut bot, "give 610 2", true).await;
    bot.familiar_loot_filter(FamiliarLootFilter {
        enabled: true,
        stackable: true,
        min_value: 100,
    })
    .unwrap();
    let denied = leave_drop(&server, &mut peer_bot, peer_entity.entity, [9.0, 0.0, 4.0]).await;
    let full = leave_drop(&server, &mut bot, entered.entity, [5.0, 0.0, 4.0]).await;
    set_stance(&mut bot, 4, pet.id, Stance::Loot, CompanionCode::Ok).await;
    run(&server, Command::AdvanceTicks(hz * 2)).await;
    assert_eq!(contents(&mut peer_bot, denied).await.money, 7);
    let remainder = contents(&mut bot, full).await;
    assert_eq!((remainder.money, remainder.entries.len()), (0, 4));

    bot.party_invite(PartyInvite { name: "Peer".into() }).unwrap();
    let invite = receive(&mut peer_bot, |message| match message {
        ServerMessage::PartyInvited(invite) => Some(invite),
        _ => None,
    })
    .await;
    peer_bot
        .party_answer(PartyAnswer {
            from: invite.from,
            accept: true,
            blocked: false,
        })
        .unwrap();
    receive(&mut bot, |message| match message {
        ServerMessage::PartyInfo(info) => Some(info),
        _ => None,
    })
    .await;
    bot.party_loot(PartyLoot {
        mode: PartyLootMode::RoundRobin,
    })
    .unwrap();
    receive(&mut bot, |message| match message {
        ServerMessage::PartyInfo(info) if info.loot == PartyLootMode::RoundRobin => Some(info),
        ServerMessage::PartyResult(result) if result.code != PartyCode::Ok => {
            panic!("could not set party loot mode: {result:?}")
        }
        _ => None,
    })
    .await;
    let shared = leave_drop(&server, &mut bot, entered.entity, [6.0, 0.0, 4.0]).await;
    run(&server, Command::AdvanceTicks(hz * 10)).await;
    let notice = receive(&mut peer_bot, |message| match message {
        ServerMessage::LootNotice(notice) if notice.item == 608 || notice.item == 609 => Some(notice),
        _ => None,
    })
    .await;
    assert_eq!(
        (notice.taker.as_str(), notice.receiver.as_str()),
        ("Keeper", "Peer")
    );
    let _ = find_item(&mut peer_bot, 608).await;
    let _ = find_item(&mut peer_bot, 609).await;
    let remainder = contents(&mut bot, shared).await;
    assert_eq!((remainder.money, remainder.entries.len()), (0, 2));
    server.shutdown().await.unwrap();
}
