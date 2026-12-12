use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply};
use cs_storage::{NewCharacter, SqliteStorage, Storage};
use rusqlite::Connection;

use super::*;

const LIMITS: &str = "[limits]\nrate_items_burst=80\nrate_combat_burst=80\nrate_gm_burst=50";

pub(super) async fn while_blocked(bot: &mut Bot, forbidden: impl Fn(&ServerMessage) -> bool) {
    let silent = tokio::time::timeout(Duration::from_millis(120), async {
        loop {
            let message = bot.recv().await.unwrap();
            assert!(!forbidden(&message), "reply before durable write: {message:?}");
        }
    })
    .await;
    assert!(silent.is_err());
}

async fn record_before(bot: &mut Bot, serial: u64, shows_item: impl Fn(&ServerMessage) -> bool) {
    let mut record_seen = false;
    receive(bot, |message| {
        if let ServerMessage::FamiliarRecords(records) = &message
            && records.records.iter().any(|record| record.serial == serial)
        {
            record_seen = true;
        }
        if let ServerMessage::ItemResult(result) = &message {
            assert_eq!(
                result.code,
                ItemCode::Ok,
                "refused while waiting for item {serial}: {result:?}"
            );
        }
        if let ServerMessage::LootClosed(closed) = &message {
            assert_eq!(
                closed.reason,
                LootCloseReason::Empty,
                "closed while waiting for item {serial}: {closed:?}"
            );
        }
        if shows_item(&message) {
            assert!(
                record_seen,
                "item {serial} arrived before its familiar record: {message:?}"
            );
            Some(())
        } else {
            None
        }
    })
    .await;
}

fn inventory_shows(message: &ServerMessage, serial: u64, reason: InventoryReason) -> bool {
    matches!(message, ServerMessage::InventoryUpdate(update) if update.reason == reason
        && update.changes.iter().any(|change| change.inst.as_ref().is_some_and(|item| item.serial == serial)))
}

#[tokio::test]
async fn fms_011_ground_preserves_record_during_autosave_and_rehomes_it_before_pickup_reply() {
    let release = release_with(
        BTreeMap::from([
            (
                "profile/profile.toml",
                "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks', 'companions', 'items']",
            ),
            (
                "profile/items.toml",
                "[ground]\nplayer_drop=true\ndrop_owner_time=0",
            ),
        ]),
        None,
    );
    let (_dir, _, config, tls) = fixture_with_toml(&release, LIMITS);
    let path = config.storage.path.clone();
    seed(&config, &["Keeper", "Peer"]);
    let keeper = seed_player(&config, "Keeper", GmLevel::Administrator, Default::default());
    let peer = seed_player(&config, "Peer", GmLevel::Player, Default::default());
    let server = Server::start(config).await.unwrap();
    let (mut owner, _, _) = login(&server, &tls, "Keeper", keeper).await;
    let (mut recipient, _, _) = login(&server, &tls, "Peer", peer).await;
    gm(&mut owner, "familiarmake hare Courier", true).await;
    let item = find_item(&mut owner, 600).await;
    let serial = item.inst.serial;

    let db = SqliteStorage::open_default(&path).unwrap();
    let lock = Connection::open(&path).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    owner
        .drop_item(ItemDrop {
            seq: 1,
            at: item.pos,
            serial,
            count: 0,
        })
        .unwrap();
    while_blocked(&mut owner, |message| {
        matches!(message, ServerMessage::ItemResult(result) if result.seq == 1)
            || matches!(message, ServerMessage::LootAvailable(_))
    })
    .await;
    lock.execute_batch("COMMIT").unwrap();
    assert_eq!(item_result(&mut owner, 1).await.code, ItemCode::Ok);
    let bundle = receive(&mut recipient, |message| match message {
        ServerMessage::LootAvailable(bundle) => Some(bundle.bundle),
        _ => None,
    })
    .await;

    let saved = db.load_character(keeper).unwrap().unwrap().state;
    assert!(saved.inventory.iter().all(|slot| slot.item.serial != serial));
    db.save_character_state(keeper, &saved).unwrap();
    let records = db.load_familiar_serials(&[serial]).unwrap();
    assert_eq!((records[0].name.as_str(), records[0].holder), ("Courier", None));

    recipient.open_loot(bundle).unwrap();
    record_before(
        &mut recipient,
        serial,
        |message| matches!(message, ServerMessage::LootContents(contents) if contents.bundle == bundle),
    )
    .await;
    recipient.take_loot(2, bundle, Some(0)).unwrap();
    record_before(&mut recipient, serial, |message| {
        inventory_shows(message, serial, InventoryReason::PickUp)
    })
    .await;
    assert_eq!(item_result(&mut recipient, 2).await.code, ItemCode::Ok);
    assert_eq!(db.load_familiars(peer).unwrap()[0].serial, serial);
    server.shutdown().await.unwrap();
}

async fn open_storage(bot: &mut Bot, npc: EntityId) {
    bot.interact(npc).unwrap();
    let menu = receive(bot, |message| match message {
        ServerMessage::NpcMenu(menu) => Some(menu.menu),
        _ => None,
    })
    .await;
    bot.send(ClientMessage::NpcMenuChoice(NpcMenuChoice {
        npc,
        menu,
        choice: 0,
    }))
    .unwrap();
}

async fn logout(bot: &mut Bot) {
    bot.send(ClientMessage::Logout(Logout {})).unwrap();
    tokio::time::timeout(super::super::WAIT, async { while bot.recv().await.is_ok() {} })
        .await
        .unwrap();
}

#[tokio::test]
async fn fms_012_shared_storage_stall_contents_and_purchase_send_record_first() {
    let areas = format!("{AREAS}\n[[row]]\nid=2\nkey='vault'\nkind='storage'\nsize=8");
    let release = release_with(
        BTreeMap::from([
            (
                "profile/profile.toml",
                "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks', 'companions', 'items', 'stalls']",
            ),
            ("profile/items.toml", "[storage]\nscope='account'"),
            ("profile/stalls.toml", "[stall]\nenabled=true\nrange=8"),
            ("tables/inventory_areas.toml", areas.as_str()),
            ("tables/npc_combat.toml", "[[row]]\nid=1\nhp_max=100\nmenu=1"),
            (
                "tables/npc_menus.toml",
                "[[row]]\nid=1\nchoices=[{control='store',action='storage'}]",
            ),
        ]),
        None,
    );
    let (_dir, _, config, tls) = fixture_with_toml(&release, LIMITS);
    seed(&config, &["Keeper", "Buyer"]);
    let keeper = seed_player(&config, "Keeper", GmLevel::Administrator, Default::default());
    let buyer = seed_player(
        &config,
        "Buyer",
        GmLevel::Player,
        CharacterState {
            money: 100,
            ..Default::default()
        },
    );
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let alternate = db
        .create_character(&NewCharacter {
            account_id: db.get_account_by_name("Keeper").unwrap().unwrap().id,
            world: 1,
            slot: 1,
            name: "Alternate".into(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: Vec::new(),
            state: CharacterState {
                zone: 1,
                position: [4.0, 0.0, 4.0],
                level: 3,
                hp: 100,
                ..Default::default()
            },
        })
        .unwrap()
        .id;
    let lock = Connection::open(&config.storage.path).unwrap();
    let server = Server::start(config).await.unwrap();
    let (mut a, _, entry) = login(&server, &tls, "Keeper", keeper).await;
    gm(&mut a, "familiarmake hare Courier", true).await;
    let item = find_item(&mut a, 600).await;
    let serial = item.inst.serial;
    let npc = entry.npcs().next().unwrap().id;
    open_storage(&mut a, npc).await;
    receive(&mut a, |message| {
        matches!(message, ServerMessage::StorageOpen(_)).then_some(())
    })
    .await;
    let stored = Pos { area: 2, index: 0 };
    a.move_item(ItemMove {
        seq: 1,
        from: item.pos,
        to: stored.clone(),
        serial,
        count: 0,
    })
    .unwrap();
    assert_eq!(item_result(&mut a, 1).await.code, ItemCode::Ok);
    logout(&mut a).await;
    // The server closes the connection before it drops the account (SES-003).
    crate::login_network::released(&server, "Keeper").await;

    let (mut alt, seller, entry) = login(&server, &tls, "Keeper", alternate).await;
    assert!(db.load_familiars(alternate).unwrap().is_empty());
    assert!(entry.companion_state.iter().all(|message| !matches!(message,
        ServerMessage::FamiliarRecords(records) if records.records.iter().any(|record| record.serial == serial))));
    let listed = |message: &ServerMessage| {
        matches!(message, ServerMessage::StorageOpen(open)
        if open.slots.iter().any(|slot| slot.inst.serial == serial))
    };
    open_storage(&mut alt, npc).await;
    record_before(&mut alt, serial, listed).await;
    alt.request_inventory().unwrap();
    record_before(&mut alt, serial, listed).await;

    let bag = Pos { area: 1, index: 0 };
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    alt.move_item(ItemMove {
        seq: 2,
        from: stored,
        to: bag.clone(),
        serial,
        count: 0,
    })
    .unwrap();
    while_blocked(&mut alt, |message| {
        inventory_shows(message, serial, InventoryReason::Storage)
            || matches!(message, ServerMessage::ItemResult(result) if result.seq == 2)
    })
    .await;
    lock.execute_batch("COMMIT").unwrap();
    record_before(&mut alt, serial, |message| {
        inventory_shows(message, serial, InventoryReason::Storage)
    })
    .await;
    assert_eq!(item_result(&mut alt, 2).await.code, ItemCode::Ok);
    alt.send(ClientMessage::NpcWindowClose(NpcWindowClose {
        npc,
        window: NpcWindow::Storage,
        code: None,
        detail: None,
    }))
    .unwrap();
    alt.stall_open(StallOpen { seq: 3 }).unwrap();
    assert_eq!(item_result(&mut alt, 3).await.code, ItemCode::Ok);
    alt.stall_add(StallAdd {
        seq: 4,
        place: 0,
        at: bag,
        serial,
        count: 1,
        price: 10,
    })
    .unwrap();
    assert_eq!(item_result(&mut alt, 4).await.code, ItemCode::Ok);
    alt.stall_start(StallStart {
        seq: 5,
        title: "Familiars".into(),
    })
    .unwrap();
    assert_eq!(item_result(&mut alt, 5).await.code, ItemCode::Ok);

    let (mut b, _, _) = login(&server, &tls, "Buyer", buyer).await;
    b.stall_browse(StallBrowse {
        seq: 6,
        owner: seller.entity,
    })
    .unwrap();
    record_before(&mut b, serial, |message| {
        matches!(message, ServerMessage::StallContents(contents)
        if contents.places.iter().any(|place| place.inst.serial == serial))
    })
    .await;
    assert_eq!(item_result(&mut b, 6).await.code, ItemCode::Ok);
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    b.stall_buy(StallBuy {
        seq: 7,
        owner: seller.entity,
        place: 0,
        serial,
        count: 1,
        price: 10,
        to: None,
    })
    .unwrap();
    while_blocked(&mut b, |message| {
        inventory_shows(message, serial, InventoryReason::Stall)
            || matches!(message, ServerMessage::ItemResult(result) if result.seq == 7)
    })
    .await;
    lock.execute_batch("COMMIT").unwrap();
    record_before(&mut b, serial, |message| {
        inventory_shows(message, serial, InventoryReason::Stall)
    })
    .await;
    assert_eq!(item_result(&mut b, 7).await.code, ItemCode::Ok);
    assert_eq!(db.load_familiars(buyer).unwrap()[0].serial, serial);
    server.shutdown().await.unwrap();
}

async fn gone(bot: &mut Bot, reason: CompanionGoneReason) {
    receive(bot, |message| match message {
        ServerMessage::CompanionGone(gone) => {
            assert_eq!(gone.reason, reason);
            Some(())
        }
        _ => None,
    })
    .await;
}

fn dismissal_message(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::CompanionGone(_)
            | ServerMessage::Teleport(_)
            | ServerMessage::ZoneChange(_)
            | ServerMessage::GmResult(_)
            | ServerMessage::CompanionCommandResult(_)
            | ServerMessage::Disconnect(_)
    )
}

#[tokio::test]
async fn fms_013_dismissal_replies_wait_for_durable_record_on_every_departure_path() {
    let release = release_with(
        BTreeMap::from([(
            "profile/world/companions.toml",
            "[companions]\nleash=5\n[familiars]\nsummon_at_login=true",
        )]),
        None,
    );
    let (_dir, _, mut config, tls) = fixture_with_toml(&release, LIMITS);
    config.manual_zone_ticks_for_test = true;
    let path = config.storage.path.clone();
    seed(&config, &["Keeper"]);
    let keeper = seed_player(&config, "Keeper", GmLevel::Administrator, Default::default());
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = login(&server, &tls, "Keeper", keeper).await;
    gm(&mut bot, "familiarmake hare Courier", true).await;
    let serial = equip(&mut bot, 1, 600).await;
    let db = SqliteStorage::open_default(&path).unwrap();
    let lock = Connection::open(&path).unwrap();

    for (seq, how) in [(2, "command"), (3, "effect"), (4, "gm")] {
        let pet = summon(&mut bot, seq, 1).await;
        lock.execute_batch("BEGIN IMMEDIATE").unwrap();
        match how {
            "command" => bot
                .companion_command(CompanionCommand {
                    seq,
                    companion: pet.id,
                    command: CompanionCommandKind::Dismiss,
                    stance: None,
                    target: None,
                    status: None,
                })
                .unwrap(),
            "effect" => bot.skill_cast(skill(seq, 2)).unwrap(),
            "gm" => bot.gm_command("companiondismiss").unwrap(),
            _ => unreachable!(),
        }
        while_blocked(&mut bot, |message| {
            dismissal_message(message)
                || matches!(message, ServerMessage::SkillEffect(effect) if effect.skill == 2)
        })
        .await;
        lock.execute_batch("COMMIT").unwrap();
        gone(
            &mut bot,
            if how == "gm" {
                CompanionGoneReason::Gm
            } else {
                CompanionGoneReason::Dismissed
            },
        )
        .await;
        assert_eq!(db.load_familiars(keeper).unwrap()[0].serial, serial);
        if how == "command" {
            let reply = receive(&mut bot, |message| match message {
                ServerMessage::CompanionCommandResult(result) if result.seq == seq => Some(result),
                _ => None,
            })
            .await;
            assert_eq!(reply.code, CompanionCode::Ok);
        } else if how == "gm" {
            let result = receive(&mut bot, |message| match message {
                ServerMessage::GmResult(result) => Some(result),
                _ => None,
            })
            .await;
            assert!(result.ok);
        }
    }

    summon(&mut bot, 5, 1).await;
    for (zone, position) in [(1, [12.0, 0.0, 12.0]), (2, [4.0, 0.0, 4.0])] {
        lock.execute_batch("BEGIN IMMEDIATE").unwrap();
        let move_player = server.place_character_for_test(keeper, zone, position, 0.0);
        tokio::pin!(move_player);
        tokio::select! {
            result = &mut move_player => panic!("placement replied during familiar save: {result:?}"),
            () = while_blocked(&mut bot, dismissal_message) => {}
        }
        lock.execute_batch("COMMIT").unwrap();
        move_player.await.unwrap();
        gone(&mut bot, CompanionGoneReason::Zone).await;
        if zone == 2 {
            let change = receive(&mut bot, |message| match message {
                ServerMessage::ZoneChange(change) => Some(change),
                _ => None,
            })
            .await;
            assert_eq!(change.zone, 2);
            bot.zone_ready(2).await.unwrap();
        }
        let current = receive(&mut bot, |message| match message {
            ServerMessage::CompanionInfo(info) => Some(info),
            _ => None,
        })
        .await;
        assert_eq!(current.serial, Some(serial));
    }
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    bot.send(ClientMessage::Logout(Logout {})).unwrap();
    while_blocked(&mut bot, dismissal_message).await;
    assert!(!db.load_familiars(keeper).unwrap()[0].summon_at_login);
    lock.execute_batch("COMMIT").unwrap();
    gone(&mut bot, CompanionGoneReason::Logout).await;
    assert!(db.load_familiars(keeper).unwrap()[0].summon_at_login);
    server.shutdown().await.unwrap();
}

fn seed_record(db: &SqliteStorage, holder: cs_storage::CharId, serial: u64, kind: u16, name: &str) {
    db.write_familiar(&cs_storage::FamiliarWrite {
        record: cs_storage::FamiliarRecord {
            serial,
            kind,
            name: name.into(),
            name_key: cs_storage::fold_name(name),
            level: 1,
            experience: 0,
            satiety: 10_000,
            hp: 100,
            mp: 20,
            stance: None,
            holder: Some(holder),
            created_at: 1,
            died_at: None,
            summon_at_login: false,
            has_contents: false,
        },
        unique_name: true,
        places: None,
    })
    .unwrap();
}

async fn move_item(bot: &mut Bot, seq: u16, from: Pos, to: Pos, serial: u64) {
    bot.move_item(ItemMove {
        seq,
        from,
        to,
        serial,
        count: 0,
    })
    .unwrap();
    assert_eq!(item_result(bot, seq).await.code, ItemCode::Ok);
}

#[tokio::test]
async fn fms_011_and_091_wear_and_expiry_commit_familiar_places_before_inventory_updates() {
    let items = ITEMS.replace(
        "category='accessory'",
        "category='armour'\ndurability_max=10\nwear='defence'",
    );
    let skills = SKILLS.replace("required=10", "required=1");
    let effects = format!("{EFFECTS}\n[[row]]\nskill=4\norder=0\nkind='spell'\namount=1");
    let release = release_with(
        BTreeMap::from([
            ("tables/items.toml", items.as_str()),
            ("tables/skills.toml", skills.as_str()),
            ("tables/skill_effects.toml", effects.as_str()),
            ("profile/world/companions.toml", "[familiars]\nflush=600"),
            (
                "tables/npc_templates.toml",
                "[[row]]\nid=1\nkind='npc'\nnation=1\n[[row]]\nid=2\nkind='monster'\nnation=2",
            ),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid=1\nhp_max=100\nservice=1\n[[row]]\nid=2\nhp_max=100\naggression='peaceful'",
            ),
            (
                "profile/rules/familiar_wear_test.luau",
                "return {hit_chance=function() return 'normal' end, damage=function() return {hp=1,mp=0,attacker_hp=0,attacker_mp=0,stun=0} end, wear_amount=function() return 3 end}",
            ),
        ]),
        None,
    );
    let (_dir, _, mut config, tls) = fixture_with_toml(&release, LIMITS);
    config.manual_zone_ticks_for_test = true;
    let hz = u64::from(config.worlds[0].tick_rate_hz);
    // The timed items must still exist when they're moved below; under load, login and setup can take several
    // seconds. The test sleeps until `due` before checking expiry, so the margin only costs time on a fast run.
    let due = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() + 20;
    let mut supply = bag_slot(7, 811, 604, 2);
    supply.item.expires = Some(due);
    let mut charm = bag_slot(8, 812, 605, 1);
    charm.item.durability = 10;
    let mut expired_familiar = bag_slot(9, 813, 601, 1);
    expired_familiar.item.expires = Some(due);
    seed(&config, &["Keeper"]);
    let keeper = seed_player(
        &config,
        "Keeper",
        GmLevel::Administrator,
        CharacterState {
            inventory: vec![bag_slot(0, 810, 600, 1), supply, charm, expired_familiar].into(),
            ..Default::default()
        },
    );
    let path = config.storage.path.clone();
    let db = SqliteStorage::open_default(&path).unwrap();
    seed_record(&db, keeper, 810, 1, "Courier");
    seed_record(&db, keeper, 813, 2, "Timed");
    let lock = Connection::open(&path).unwrap();
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = login(&server, &tls, "Keeper", keeper).await;
    move_item(
        &mut bot,
        1,
        Pos { area: 1, index: 0 },
        Pos { area: 0, index: 1 },
        810,
    )
    .await;
    let pet = summon(&mut bot, 2, 1).await;
    move_item(
        &mut bot,
        3,
        Pos { area: 1, index: 7 },
        Pos { area: 5, index: 0 },
        811,
    )
    .await;
    move_item(
        &mut bot,
        4,
        Pos { area: 1, index: 8 },
        Pos { area: 5, index: 1 },
        812,
    )
    .await;
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    bot.familiar_cast(skill(5, 4)).unwrap();
    while_blocked(&mut bot, |message| {
        inventory_shows(message, 811, InventoryReason::Use)
            || matches!(message, ServerMessage::SkillEffect(effect) if effect.skill == 4)
    })
    .await;
    lock.execute_batch("COMMIT").unwrap();
    receive(&mut bot, |message| match message {
        ServerMessage::SkillEffect(effect) if effect.skill == 4 => Some(()),
        ServerMessage::SkillFailed(failure) => panic!("familiar reagent cast was refused: {failure:?}"),
        _ => None,
    })
    .await;
    assert_eq!(db.load_familiar_places(810, 5).unwrap()[0].item.count, 1);
    assert_eq!(db.load_familiar_places(810, 5).unwrap().len(), 2);
    let Some(Reply::Spawned(enemy)) = server
        .test_combat(
            1,
            1,
            Command::SpawnCopy {
                template: 2,
                at: [5.0, 0.0, 4.0],
            },
        )
        .await
    else {
        panic!("failed to spawn the attacker");
    };
    let strike = || Command::NpcStrike {
        attacker: enemy,
        target: pet.id,
        skill: None,
    };

    lock.execute_batch("CREATE TRIGGER refuse_familiar_wear BEFORE DELETE ON familiar_items WHEN OLD.item_serial=812 BEGIN SELECT RAISE(ABORT, 'test write failure'); END;").unwrap();
    server.test_combat(1, 1, strike()).await.unwrap();
    while_blocked(&mut bot, |message| {
        matches!(message, ServerMessage::InventoryUpdate(update)
        if update.reason == InventoryReason::Wear)
    })
    .await;
    assert_eq!(db.load_familiar_places(810, 5).unwrap()[1].item.durability, 10);
    lock.execute_batch("DROP TRIGGER refuse_familiar_wear; BEGIN IMMEDIATE")
        .unwrap();
    {
        let second = server.test_combat(1, 1, strike());
        tokio::pin!(second);
        tokio::select! {
            result = &mut second => panic!("strike returned while its wear write was blocked: {result:?}"),
            () = while_blocked(&mut bot, |message| matches!(message, ServerMessage::InventoryUpdate(update)
                if update.reason == InventoryReason::Wear)) => {}
        }
        lock.execute_batch("COMMIT").unwrap();
        second.await.unwrap();
    }
    receive(&mut bot, |message| {
        inventory_shows(&message, 812, InventoryReason::Wear).then_some(())
    })
    .await;
    assert_eq!(db.load_familiar_places(810, 5).unwrap()[1].item.durability, 7);

    let remaining = due.saturating_sub(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs());
    tokio::time::sleep(Duration::from_secs(remaining)).await;
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    {
        let expiry = server.test_combat(1, 1, Command::AdvanceTicks(hz * 61));
        tokio::pin!(expiry);
        tokio::select! {
            result = &mut expiry => panic!("tick returned while its expiry write was blocked: {result:?}"),
            () = while_blocked(&mut bot, |message| matches!(message, ServerMessage::InventoryUpdate(update)
                if update.reason == InventoryReason::Expire)) => {}
        }
        assert_eq!(db.load_familiar_places(810, 5).unwrap().len(), 2);
        assert!(!db.load_familiar_serials(&[813]).unwrap().is_empty());
        lock.execute_batch("COMMIT").unwrap();
        expiry.await.unwrap();
    }
    receive(&mut bot, |message| {
        matches!(message, ServerMessage::InventoryUpdate(update)
        if update.reason == InventoryReason::Expire && update.changes.iter().any(|change|
            change.pos == Pos { area: 5, index: 0 } && change.inst.is_none()))
        .then_some(())
    })
    .await;
    assert_eq!(
        db.load_familiar_places(810, 5)
            .unwrap()
            .iter()
            .map(|slot| slot.item.serial)
            .collect::<Vec<_>>(),
        [812]
    );
    assert!(db.load_familiar_serials(&[813]).unwrap().is_empty());
    server.shutdown().await.unwrap();
}
