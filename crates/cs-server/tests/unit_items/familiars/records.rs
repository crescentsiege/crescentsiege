//! specs/4C §1, §2, §11 and §14: item columns, records following their items, sending records,
//! hatching, renaming, transformation and the GM commands. Ports of the socket tests in
//! `tests/zone/familiars.rs` and `tests/zone/familiars/lifecycle.rs`; the server restarts those
//! make are replaced by reads of the stored records and a second login.

use cs_bot::Bot;
use cs_bot::proto::*;
use cs_storage::{CharId, CharacterState, GmLevel};
use tokio::time::timeout;

use super::super::{PASSWORD, Timed, WATCHDOG, WORLD, World, hello, instance, manifest, message};
use super::kit::*;

async fn menu_choice(bot: &mut Bot, npc: EntityId, choice: u8) {
    bot.interact(npc).unwrap();
    let menu = message(bot, |message| match message {
        ServerMessage::NpcMenu(menu) => Some(menu),
        _ => None,
    })
    .await;
    bot.send(ClientMessage::NpcMenuChoice(NpcMenuChoice {
        npc,
        menu: menu.menu,
        choice,
    }))
    .unwrap();
}

async fn open_service(bot: &mut Bot, npc: EntityId) {
    bot.interact(npc).unwrap();
    message(bot, |message| match message {
        ServerMessage::ServiceOpen(service) => Some(service),
        _ => None,
    })
    .await;
}

async fn service_result(bot: &mut Bot, seq: u16) -> ServiceResult {
    message(bot, |message| match message {
        ServerMessage::ServiceResult(result) if result.seq == seq => Some(result),
        _ => None,
    })
    .await
}

async fn denied_service(bot: &mut Bot, seq: u16, code: ItemCode, detail: &str) {
    let result = service_result(bot, seq).await;
    assert_eq!(
        (
            result.code,
            result.detail.as_ref().map(|detail| detail.text.as_str())
        ),
        (code, Some(detail))
    );
}

/// The partial record of a successful service request `seq`, which must precede its result, and
/// the result's item.
async fn changed_record(bot: &mut Bot, seq: u16) -> (FamiliarRecord, ItemSlot) {
    let records = message(bot, |message| match message {
        ServerMessage::FamiliarRecords(records) if !records.full => Some(records),
        ServerMessage::ServiceResult(result) if result.seq == seq => {
            panic!("missing changed record: {result:?}")
        }
        _ => None,
    })
    .await;
    let reply = service_result(bot, seq).await;
    assert_eq!(reply.code, ItemCode::Ok, "{reply:?}");
    let result = reply.result.unwrap();
    (
        records.records.into_iter().next().unwrap(),
        ItemSlot {
            pos: result.pos.unwrap(),
            inst: result.inst,
        },
    )
}

fn shows(message: &ServerMessage, serial: u64) -> Option<Pos> {
    match message {
        ServerMessage::InventoryUpdate(update) => update.changes.iter().find_map(|change| {
            change
                .inst
                .as_ref()
                .is_some_and(|item| item.serial == serial)
                .then(|| change.pos.clone())
        }),
        _ => None,
    }
}

/// Where the next `InventoryUpdate` showing `serial` puts it; its record must come first
/// (FMS-012).
async fn shown_after_record(bot: &mut Bot, serial: u64) -> Pos {
    let mut record_seen = false;
    message(bot, |message| {
        if let ServerMessage::FamiliarRecords(records) = &message
            && records.records.iter().any(|record| record.serial == serial)
        {
            record_seen = true;
        }
        let at = shows(&message, serial)?;
        assert!(
            record_seen,
            "item {serial} arrived before its record: {message:?}"
        );
        Some(at)
    })
    .await
}

/// The serial and place of the first item `number` an `InventoryUpdate` shows.
async fn made(bot: &mut Bot, number: u32) -> (u64, Pos) {
    message(bot, |message| match message {
        ServerMessage::InventoryUpdate(update) => update.changes.into_iter().find_map(|change| {
            let item = change.inst?;
            (item.item == number).then_some((item.serial, change.pos))
        }),
        _ => None,
    })
    .await
}

async fn trade_state(bot: &mut Bot, phase: TradePhase, reason: Option<TradeReason>) {
    message(bot, |message| match message {
        ServerMessage::TradeState(state) if state.state == phase => {
            assert_eq!(state.reason, reason);
            Some(())
        }
        _ => None,
    })
    .await;
}

async fn start_trade(a: &mut Bot, b: &mut Bot, partner: EntityId) {
    a.ask_trade(partner).unwrap();
    message(b, |message| match message {
        ServerMessage::TradeAsked(ask) => Some(ask),
        _ => None,
    })
    .await;
    b.answer_trade(true).unwrap();
    trade_state(a, TradePhase::Open, None).await;
    trade_state(b, TradePhase::Open, None).await;
}

async fn social_result(bot: &mut Bot, action: SocialAction) -> SocialResult {
    message(bot, |message| match message {
        ServerMessage::SocialResult(reply) if reply.action == action => Some(reply),
        _ => None,
    })
    .await
}

async fn send_letter(bot: &mut Bot, to: &str, pos: Pos) -> SocialResult {
    bot.mail_send(MailSend {
        to: to.into(),
        subject: "Companion".into(),
        text: "Courier".into(),
        money: 0,
        item: Some(MailAttachment { pos, count: 1 }),
        postage: 0,
    })
    .unwrap();
    social_result(bot, SocialAction::MailSend).await
}

async fn not_empty(bot: &mut Bot, seq: u16) {
    let result = item_result(bot, seq).await;
    assert_eq!(
        (
            result.code,
            result.detail.as_ref().map(|detail| detail.text.as_str())
        ),
        (ItemCode::NotAllowed, Some("familiars.not_empty"))
    );
}

async fn logout(bot: &mut Bot) {
    bot.send(ClientMessage::Logout(Logout {})).unwrap();
    timeout(WATCHDOG, async { while bot.recv().await.is_ok() {} })
        .await
        .unwrap();
}

/// FMS-002: the familiar item columns load and `familiar_kind` must name a kind; a familiar kind
/// without `item` and a guard stance on a familiar kind are refused with their row.
#[test]
fn fms_002_companion_rows_validate_roles_items_and_kind_references() {
    use cs_formats::table::{NoResolver, SourceOptions, Table, compile_with_schema};
    use cs_profile::Profile;
    use cs_profile::engine::{
        companion_tables::{COMPANION_KINDS, validate_kind_references},
        engine_tables,
        items::ITEMS as ITEMS_TABLE,
        npcs::NPC_TEMPLATES,
        profile_schema,
    };

    let tables = engine_tables().unwrap();
    let profile = Profile::defaults(&profile_schema().unwrap(), &tables);
    let open = |name: &str, rows: &str| -> Result<Table, String> {
        let source = compile_with_schema(
            tables.get(name).unwrap(),
            &format!("tables/{name}.toml"),
            rows.as_bytes(),
            &NoResolver,
            &SourceOptions::default(),
        )
        .unwrap();
        profile
            .tables()
            .open(name, &source.bytes)
            .map_err(|error| error.to_string())
    };
    let kinds = open(COMPANION_KINDS, KINDS).unwrap();
    let items = open(ITEMS_TABLE, ITEMS).unwrap();
    let templates = open(NPC_TEMPLATES, "[[row]]\nid=1\nkind='npc'").unwrap();
    assert_eq!(kinds.len(), 3);
    for (name, table) in [(COMPANION_KINDS, &kinds), (ITEMS_TABLE, &items)] {
        validate_kind_references(name, name, table, |target, id| {
            Some(match target {
                COMPANION_KINDS => kinds.get(id),
                ITEMS_TABLE => items.get(id),
                NPC_TEMPLATES => templates.get(id),
                _ => None,
            })
        })
        .unwrap();
    }
    for (rows, column) in [
        (KINDS.replace("item=600\n", ""), "item"),
        (
            KINDS.replace("item=600\n", "item=600\nstances=['hold']\n"),
            "stances",
        ),
    ] {
        let error = open(COMPANION_KINDS, &rows).unwrap_err();
        assert!(error.contains(column) && error.contains("row"), "{error}");
    }
    let invalid = open(ITEMS_TABLE, &ITEMS.replace("familiar_kind=2", "familiar_kind=99")).unwrap();
    let error = validate_kind_references(ITEMS_TABLE, ITEMS_TABLE, &invalid, |target, id| {
        (target == COMPANION_KINDS).then(|| kinds.get(id))
    })
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("601") && error.contains("familiar_kind"),
        "{error}"
    );
}

/// ISV-019, CSS-110: a letter refused `item_not_allowed` names `familiars.not_empty` only when its
/// own attached place holds a familiar item with contents. A refused feed at (1, 1), beside a
/// filled familiar worn at index 1 and another in the bag, is refused without the detail; the bag
/// familiar itself is refused with it. CSS-111: a sent letter's write keeps the rest of the bag.
#[tokio::test]
async fn isv_019_css_110_a_refused_letter_names_the_familiar_only_for_its_own_place() {
    let _timed = Timed::start("isv_019_mail_detail");
    let profile = manifest(&["looks", "companions", "companions_world", "items", "social"]);
    let world = start(&[
        ("profile/profile.toml", &profile),
        ("profile/items.toml", ""),
        (
            "profile/social.toml",
            "[mail]\ninterval=0\nrefuse_items='number = 603'",
        ),
    ])
    .await;
    let items = vec![
        worn(700, 600),
        instance(1, 0, 701, 600, 1),
        instance(1, 1, 702, 603, 1),
        instance(1, 2, 703, 604, 2),
    ];
    let keeper = owner(&world, "Keeper", GmLevel::Player, holding(items)).await;
    owner(&world, "Trader", GmLevel::Player, CharacterState::default()).await;
    for (serial, supply, name) in [(700, 710, "Worn"), (701, 711, "Packed")] {
        let places = vec![instance(5, 0, supply, 604, 1)];
        record_with_places(&world, keeper, serial, 1, name, Some(places), |record| {
            record.has_contents = true;
        })
        .await;
    }
    let (mut a, _, _) = world.join("Keeper", keeper).await;
    let refusal = send_letter(&mut a, "Trader", Pos { area: 1, index: 1 }).await;
    assert_eq!((refusal.code, refusal.detail), (SocialCode::ItemNotAllowed, None));
    let refusal = send_letter(&mut a, "Trader", Pos { area: 1, index: 0 }).await;
    assert_eq!(
        (refusal.code, refusal.detail.map(|detail| detail.text)),
        (SocialCode::ItemNotAllowed, Some("familiars.not_empty".to_owned()))
    );
    // CSS-111: a sent letter's write keeps the rest of the bag (one supply of two stays).
    let sent = send_letter(&mut a, "Trader", Pos { area: 1, index: 2 }).await;
    assert_eq!(sent.code, SocialCode::Ok);
    let mut kept: Vec<_> = world
        .saved(keeper)
        .await
        .inventory
        .iter()
        .map(|slot| (slot.place.area, slot.place.index, slot.item.item, slot.item.count))
        .collect();
    kept.sort_unstable();
    assert_eq!(
        kept,
        [(0, 1, 600, 1), (1, 0, 600, 1), (1, 1, 603, 1), (1, 2, 604, 1)]
    );
    drop(a);
    world.end().await;
}

/// FMS-011: a hatched familiar's record follows its serial through a trade (holder changes),
/// storage and mail; while its places hold a supply it refuses drop, destruction, sale, storage,
/// mail and trade with `familiars.not_empty`; destroying the item deletes its record and its
/// places' items. FMS-012: a familiar item another character is shown gets its record first.
/// FMS-010 and FMS-100: hatching writes the record with level 1, experience 0, full satiety and
/// full vitals, no stance and the hatcher as holder.
#[tokio::test]
async fn fms_010_011_012_record_follows_trade_storage_mail_and_refuses_while_filled() {
    let _timed = Timed::start("fms_010_011_012");
    let areas = format!("{AREAS}\n[[row]]\nid=2\nkey='storage'\nkind='storage'\nsize=8\n");
    let profile = manifest(&["looks", "companions", "companions_world", "items", "social"]);
    let world = start(&[
        ("profile/profile.toml", &profile),
        ("profile/items.toml", "[ground]\nplayer_drop=true\n[trade]\nask_interval=0"),
        ("profile/social.toml", "[mail]\ninterval=0"),
        ("tables/inventory_areas.toml", &areas),
        (
            "tables/npc_combat.toml",
            "[[row]]\nid=1\nhp_max=100\nmenu=1\nshop=1\nservice=1",
        ),
        (
            "tables/npc_menus.toml",
            "[[row]]\nid=1\nchoices=[{control='shop', action='shop'}, {control='store',action='storage'}, {control='care',action='service'}]",
        ),
        ("tables/shops.toml", "[[row]]\nid=1"),
        ("tables/shop_items.toml", "[[row]]\nshop=1\nitem=603\npage=0\nplace=0"),
    ])
    .await;
    let keeper = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        CharacterState {
            money: 1000,
            ..holding(vec![instance(1, 7, 90, 602, 1), instance(1, 9, 91, 604, 1)])
        },
    )
    .await;
    let trader = owner(
        &world,
        "Trader",
        GmLevel::Player,
        CharacterState {
            money: 1000,
            ..CharacterState::default()
        },
    )
    .await;
    let (mut a, _, entry) = world.join("Keeper", keeper).await;
    let (mut b, partner, _) = world.join("Trader", trader).await;
    let npc = entry.npcs().next().unwrap().id;
    menu_choice(&mut a, npc, 2).await;
    message(&mut a, |message| match message {
        ServerMessage::ServiceOpen(service) => Some(service),
        _ => None,
    })
    .await;
    a.send(ClientMessage::ServiceRequest(ServiceRequest {
        seq: 1,
        npc,
        service: 1,
        action: ServiceAction::Perform,
        inputs: vec![ServiceInput {
            role: 0,
            pos: Pos { area: 1, index: 7 },
            serial: 90,
            count: 1,
        }],
        text: Some("Courier".into()),
    }))
    .unwrap();
    let (created, item) = changed_record(&mut a, 1).await;
    let serial = created.serial;
    assert_eq!(item.inst.serial, serial);
    let saved = stored(&world, keeper).await;
    assert_eq!(saved.len(), 1);
    assert_eq!(
        (
            saved[0].serial,
            saved[0].kind,
            saved[0].name.as_str(),
            saved[0].level,
            saved[0].experience,
            saved[0].satiety,
            (saved[0].hp, saved[0].mp),
            saved[0].stance.as_deref(),
            saved[0].holder
        ),
        (serial, 1, "Courier", 1, 0, 10_000, (100, 20), None, Some(keeper))
    );

    let index = item.pos.index;
    equip(&mut a, 2, (1, index), serial).await;
    summon(&mut a, 3, 1).await;
    move_between(&mut a, 4, (1, 9), (5, 0), 91, ItemCode::Ok).await;
    a.skill_cast(skill(5, 2)).unwrap();
    wait_gone(&mut a, CompanionGoneReason::Dismissed).await;
    move_between(&mut a, 6, (0, 1), (1, index), serial, ItemCode::Ok).await;
    let at = Pos { area: 1, index };

    a.drop_item(ItemDrop {
        seq: 7,
        at: at.clone(),
        serial,
        count: 0,
    })
    .unwrap();
    not_empty(&mut a, 7).await;
    a.destroy_item(ItemDestroy {
        seq: 8,
        at: at.clone(),
        serial,
        count: 0,
    })
    .unwrap();
    not_empty(&mut a, 8).await;
    menu_choice(&mut a, npc, 0).await;
    message(&mut a, |message| match message {
        ServerMessage::ShopOpen(open) => Some(open),
        _ => None,
    })
    .await;
    a.send(ClientMessage::ShopSell(ShopSell {
        seq: 9,
        npc,
        at: at.clone(),
        serial,
        count: 1,
        price: 0,
    }))
    .unwrap();
    not_empty(&mut a, 9).await;
    menu_choice(&mut a, npc, 1).await;
    let storage = message(&mut a, |message| match message {
        ServerMessage::StorageOpen(open) => Some(open),
        _ => None,
    })
    .await;
    assert_eq!(storage.area, 2);
    move_between(&mut a, 10, (1, index), (2, 0), serial, ItemCode::NotAllowed).await;
    a.send(ClientMessage::NpcWindowClose(NpcWindowClose {
        npc,
        window: NpcWindow::Storage,
        code: None,
        detail: None,
    }))
    .unwrap();
    let refusal = send_letter(&mut a, "Trader", at.clone()).await;
    assert_eq!(
        (refusal.code, refusal.detail.unwrap().text.as_str()),
        (SocialCode::ItemNotAllowed, "familiars.not_empty")
    );
    // ISV-075: without an open trade the offer is `wrong_state` before any item check.
    a.offer_trade(TradeOffer {
        seq: 40,
        at: at.clone(),
        serial,
        count: 1,
    })
    .unwrap();
    assert_eq!(item_result(&mut a, 40).await.code, ItemCode::WrongState);
    // The contents check is the offered place's own: another item of the bag offers.
    a.gm_command("give 603").unwrap();
    let (feed, feed_at) = made(&mut a, 603).await;
    start_trade(&mut a, &mut b, partner).await;
    a.offer_trade(TradeOffer {
        seq: 41,
        at: feed_at,
        serial: feed,
        count: 1,
    })
    .unwrap();
    assert_eq!(item_result(&mut a, 41).await.code, ItemCode::Ok);
    // ISV-075: an offer naming the filled familiar's place with a serial that is not there is
    // `stale`; the contents check applies only to the instance the offer names.
    a.offer_trade(TradeOffer {
        seq: 42,
        at: at.clone(),
        serial: u64::MAX,
        count: 1,
    })
    .unwrap();
    assert_eq!(item_result(&mut a, 42).await.code, ItemCode::Stale);
    a.offer_trade(TradeOffer {
        seq: 11,
        at: at.clone(),
        serial,
        count: 1,
    })
    .unwrap();
    not_empty(&mut a, 11).await;
    a.cancel_trade().unwrap();
    trade_state(&mut a, TradePhase::None, Some(TradeReason::Cancelled)).await;
    trade_state(&mut b, TradePhase::None, Some(TradeReason::Cancelled)).await;

    // Emptied, it trades, stores and mails, and its record goes with it.
    equip(&mut a, 12, (1, index), serial).await;
    summon(&mut a, 13, 1).await;
    move_between(&mut a, 14, (5, 0), (1, 9), 91, ItemCode::Ok).await;
    a.skill_cast(skill(15, 2)).unwrap();
    wait_gone(&mut a, CompanionGoneReason::Dismissed).await;
    move_between(&mut a, 16, (0, 1), (1, index), serial, ItemCode::Ok).await;
    start_trade(&mut a, &mut b, partner).await;
    a.offer_trade(TradeOffer {
        seq: 17,
        at,
        serial,
        count: 1,
    })
    .unwrap();
    assert_eq!(item_result(&mut a, 17).await.code, ItemCode::Ok);
    a.decide_trade().unwrap();
    b.decide_trade().unwrap();
    trade_state(&mut a, TradePhase::None, Some(TradeReason::Done)).await;
    let received = shown_after_record(&mut b, serial).await;
    assert!(stored(&world, keeper).await.is_empty());
    let moved = stored(&world, trader).await;
    assert_eq!((moved[0].serial, moved[0].name.as_str()), (serial, "Courier"));

    menu_choice(&mut b, npc, 1).await;
    message(&mut b, |message| match message {
        ServerMessage::StorageOpen(open) => Some(open),
        _ => None,
    })
    .await;
    move_between(&mut b, 18, (1, received.index), (2, 0), serial, ItemCode::Ok).await;
    assert_eq!(stored(&world, trader).await[0].serial, serial);
    move_between(&mut b, 19, (2, 0), (1, received.index), serial, ItemCode::Ok).await;
    assert_eq!(send_letter(&mut b, "Keeper", received).await.code, SocialCode::Ok);
    a.mail_list_request().unwrap();
    let mail = message(&mut a, |message| match message {
        ServerMessage::MailList(mail) => Some(mail),
        _ => None,
    })
    .await;
    a.mail_take(MailTake {
        id: mail.letters[0].id,
    })
    .unwrap();
    // The item (after its record) and the take's result, in either order.
    let mut record_seen = false;
    let (mut back, mut taken) = (None, None);
    message(&mut a, |message| {
        match &message {
            ServerMessage::FamiliarRecords(records)
                if records.records.iter().any(|record| record.serial == serial) =>
            {
                record_seen = true;
            }
            ServerMessage::SocialResult(reply) if reply.action == SocialAction::MailTake => {
                taken = Some(reply.code);
            }
            other => {
                if let Some(at) = shows(other, serial) {
                    assert!(record_seen, "the mailed item arrived before its record");
                    back = Some(at);
                }
            }
        }
        (back.is_some() && taken.is_some()).then_some(())
    })
    .await;
    let back = back.unwrap();
    assert_eq!(taken, Some(SocialCode::Ok));
    assert_eq!(stored(&world, keeper).await[0].serial, serial);

    a.destroy_item(ItemDestroy {
        seq: 20,
        at: back,
        serial,
        count: 0,
    })
    .unwrap();
    assert_eq!(item_result(&mut a, 20).await.code, ItemCode::Ok);
    assert!(stored(&world, keeper).await.is_empty());
    assert!(places(&world, serial).await.is_empty());
    world.end().await;
}

/// FMS-100 and FMS-101: hatching one of a stack of eggs refuses an empty name
/// (`items.service.text_missing`) and an invalid one (`familiars.name_invalid`), then answers a
/// valid one with the new record before `ServiceResult` and a new serial, uses one egg, and
/// refuses the same name in another case (`familiars.name_taken`). FMS-070: a new record starts
/// at `familiars.satiety_start`.
#[tokio::test]
async fn fms_070_100_101_hatch_stacked_egg_replies_with_record_first_and_refuses_bad_names() {
    let _timed = Timed::start("fms_100_101");
    let world = start(&[]).await;
    let id = owner(
        &world,
        "Breeder",
        GmLevel::Player,
        holding(vec![instance(1, 7, 91, 602, 2)]),
    )
    .await;
    let (mut bot, _, entry) = world.join("Breeder", id).await;
    let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
    open_service(&mut bot, npc).await;
    let request = |seq, name: &str| {
        ClientMessage::ServiceRequest(ServiceRequest {
            seq,
            npc,
            service: 1,
            action: ServiceAction::Perform,
            inputs: vec![ServiceInput {
                role: 0,
                pos: Pos { area: 1, index: 7 },
                serial: 91,
                count: 1,
            }],
            text: Some(name.to_owned()),
        })
    };
    for (seq, name, detail) in [
        (1, "", "items.service.text_missing"),
        (2, "bad name", "familiars.name_invalid"),
    ] {
        bot.send(request(seq, name)).unwrap();
        denied_service(&mut bot, seq, ItemCode::Requirements, detail).await;
    }
    bot.send(request(3, "Fleet")).unwrap();
    let (record, item) = changed_record(&mut bot, 3).await;
    assert_ne!(record.serial, 91);
    assert_eq!(
        (
            record.name.as_str(),
            record.level,
            record.satiety,
            item.inst.serial,
            item.inst.item
        ),
        ("Fleet", 1, 10_000, record.serial, 600)
    );
    bot.send(request(4, "fleet")).unwrap();
    denied_service(&mut bot, 4, ItemCode::Requirements, "familiars.name_taken").await;
    let egg = world
        .saved(id)
        .await
        .inventory
        .iter()
        .find(|slot| slot.item.serial == 91)
        .map(|slot| slot.item.count);
    assert_eq!(egg, Some(1));
    world.end().await;
}

/// FMS-100: an egg whose kind has no `item` cannot hatch (`familiars.cannot_hatch`); a hatch at
/// `familiars.max_per_character` is refused (`familiars.limit`); renaming with a certificate
/// changes only the name; a transformation keeps the serial, name, level and satiety and takes the
/// new item's kind. FMS-102: a recipe condition on `familiar.level`, `familiar.kind` and
/// `familiar.satiety` refuses a level-10 familiar and accepts it at level 20.
#[tokio::test]
async fn fms_100_102_hatch_limit_untyped_egg_rename_transform_and_record_condition() {
    let _timed = Timed::start("fms_100_102");
    let items = format!(
        "{ITEMS}\n[[row]]\nid=606\nname='item.certificate'\n[[row]]\nid=607\nname='item.unknown_egg'\nfamiliar='egg'\n"
    );
    let services = SERVICE.replace(
        "accept='number = 602'}]",
        "accept='number in [600, 601, 602, 607]'}, {role=1, key='certificate', slots=1, required=0, accept='number = 606'}]",
    );
    let recipes = format!(
        "{}
[[row]]
service=1
id=2
text='required'
match=[{{role=0, condition='number = 600'}}]
materials=[{{item=606, count=1}}]
cost=0
chance=1000000
success={{outcome=1, target='keep', consume=[1], familiar='rename'}}
failure={{outcome=2, target='keep', consume=[]}}
[[row]]
service=1
id=3
match=[{{role=0, condition='number = 600'}}]
materials=[]
cost=0
chance=1000000
success={{outcome=1, target='change', change_to=601, consume=[], familiar='transform'}}
failure={{outcome=2, target='keep', consume=[]}}
[[row]]
service=1
id=4
match=[{{role=0, condition='number = 601 & familiar.level >= 20 & familiar.kind = 2 & familiar.satiety = 7300'}}]
materials=[]
cost=0
chance=1000000
success={{outcome=1, target='keep', consume=[]}}
failure={{outcome=2, target='keep', consume=[]}}",
        RECIPES.replace("number = 602", "number in [602, 607]")
    );
    let world = start(&[
        ("tables/items.toml", &items),
        ("tables/item_services.toml", &services),
        ("tables/service_recipes.toml", &recipes),
        (
            "profile/world/companions.toml",
            "[familiars]\nmax_per_character=1",
        ),
    ])
    .await;
    let character = owner(
        &world,
        "Breeder",
        GmLevel::Administrator,
        holding(vec![
            instance(1, 7, 91, 602, 2),
            instance(1, 8, 92, 607, 1),
            instance(1, 9, 93, 606, 1),
        ]),
    )
    .await;
    let (mut bot, _, entry) = world.join("Breeder", character).await;
    let npc = entry.npcs().next().unwrap().id;
    open_service(&mut bot, npc).await;
    let request = |seq, index, serial, text: Option<&str>| {
        let mut inputs = vec![ServiceInput {
            role: 0,
            pos: Pos { area: 1, index },
            serial,
            count: 1,
        }];
        if seq == 4 {
            inputs.push(ServiceInput {
                role: 1,
                pos: Pos { area: 1, index: 9 },
                serial: 93,
                count: 1,
            });
        }
        ClientMessage::ServiceRequest(ServiceRequest {
            seq,
            npc,
            service: 1,
            action: ServiceAction::Perform,
            inputs,
            text: text.map(str::to_owned),
        })
    };
    bot.send(request(1, 8, 92, Some("Unknown"))).unwrap();
    denied_service(&mut bot, 1, ItemCode::Unavailable, "familiars.cannot_hatch").await;
    bot.send(request(2, 7, 91, Some("Fleet"))).unwrap();
    let (created, created_item) = changed_record(&mut bot, 2).await;
    bot.send(request(3, 7, 91, Some("second"))).unwrap();
    denied_service(&mut bot, 3, ItemCode::NotAllowed, "familiars.limit").await;
    bot.send(request(4, created_item.pos.index, created.serial, Some("Swift")))
        .unwrap();
    let (renamed, _) = changed_record(&mut bot, 4).await;
    assert_eq!(
        (renamed.serial, renamed.name.as_str(), renamed.level),
        (created.serial, "Swift", 1)
    );
    let serial = created.serial;
    let bag = created_item.pos.index;
    equip(&mut bot, 5, (1, bag), serial).await;
    gm_as(&mut bot, "familiarlevel 10", true).await;
    gm_as(&mut bot, "familiarfeed 73", true).await;
    move_between(&mut bot, 6, (0, 1), (1, bag), serial, ItemCode::Ok).await;
    open_service(&mut bot, npc).await;
    bot.send(request(7, bag, serial, None)).unwrap();
    let (changed, transformed) = changed_record(&mut bot, 7).await;
    assert_eq!(
        (
            changed.serial,
            changed.kind,
            changed.name.as_str(),
            changed.level,
            changed.satiety
        ),
        (serial, 2, "Swift", 10, 7300)
    );
    assert_eq!((transformed.inst.serial, transformed.inst.item), (serial, 601));
    bot.send(request(8, transformed.pos.index, serial, None)).unwrap();
    assert_eq!(service_result(&mut bot, 8).await.code, ItemCode::Requirements);
    equip(&mut bot, 9, (1, transformed.pos.index), serial).await;
    gm_as(&mut bot, "familiarlevel 20", true).await;
    move_between(
        &mut bot,
        10,
        (0, 1),
        (1, transformed.pos.index),
        serial,
        ItemCode::Ok,
    )
    .await;
    open_service(&mut bot, npc).await;
    bot.send(request(11, transformed.pos.index, serial, None))
        .unwrap();
    assert_eq!(service_result(&mut bot, 11).await.code, ItemCode::Ok);
    let saved = world.saved(character).await;
    assert!(
        !saved.inventory.iter().any(|slot| slot.item.serial == 93),
        "the rename used its certificate"
    );
    world.end().await;
}

/// Enter the world and return every message from `EnterWorld` to `ZoneEntered`, in wire order.
async fn enter_in_order(world: &World, name: &str, id: CharId) -> (Bot, Vec<ServerMessage>) {
    let mut login = world.connect().unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    login.login(name, PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(WORLD).await.unwrap();
    let mut bot = world.connect_world(WORLD).unwrap();
    bot.hello(hello(Role::World)).await.unwrap().unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    let entered = bot.select_character(id.0).await.unwrap();
    bot.send(ClientMessage::ZoneReady(ZoneReady { zone: entered.zone }))
        .unwrap();
    let mut messages = Vec::new();
    timeout(WATCHDOG, async {
        loop {
            let message = bot.recv().await.unwrap();
            if matches!(message, ServerMessage::ServerClock(_)) {
                continue;
            }
            let done = matches!(message, ServerMessage::ZoneEntered(_));
            messages.push(message);
            if done {
                break;
            }
        }
    })
    .await
    .expect("the player did not enter the zone");
    (bot, messages)
}

/// Read until `last` matches, keeping every message in wire order.
async fn until(bot: &mut Bot, last: impl Fn(&ServerMessage) -> bool) -> Vec<ServerMessage> {
    let mut messages = Vec::new();
    message(bot, |message| {
        let done = last(&message);
        messages.push(message);
        done.then_some(())
    })
    .await;
    messages
}

fn position(messages: &[ServerMessage], what: &str, found: impl Fn(&ServerMessage) -> bool) -> usize {
    messages
        .iter()
        .position(found)
        .unwrap_or_else(|| panic!("no {what} in {messages:?}"))
}

/// The record chunks before `index`, as (full, serials).
fn records_before(messages: &[ServerMessage], index: usize) -> Vec<(bool, Vec<u64>)> {
    messages[..index]
        .iter()
        .filter_map(|message| match message {
            ServerMessage::FamiliarRecords(chunk) => Some((
                chunk.full,
                chunk.records.iter().map(|record| record.serial).collect(),
            )),
            _ => None,
        })
        .collect()
}

/// FMS-012 (MSG-095): one full record list before the first `Inventory` of a login (empty, then
/// three), a partial record before the `InventoryUpdate` that first shows a new familiar, and a
/// stored familiar's record before the `StorageOpen` that shows it.
#[tokio::test]
async fn fms_012_records_precede_inventory_at_login_new_items_and_storage_open() {
    let _timed = Timed::start("fms_012");
    let areas = format!("{AREAS}\n[[row]]\nid=2\nkey='storage'\nkind='storage'\nsize=8\n");
    let world = start(&[
        ("tables/inventory_areas.toml", &areas),
        ("tables/npc_combat.toml", "[[row]]\nid=1\nhp_max=100\nmenu=1"),
        (
            "tables/npc_menus.toml",
            "[[row]]\nid=1\nchoices=[{control='store',action='storage'}]",
        ),
    ])
    .await;
    let keeper = owner(
        &world,
        "Keeper",
        GmLevel::Administrator,
        CharacterState::default(),
    )
    .await;
    let (mut bot, entry) = enter_in_order(&world, "Keeper", keeper).await;
    let inventory = position(&entry, "Inventory", |m| matches!(m, ServerMessage::Inventory(_)));
    assert_eq!(records_before(&entry, inventory), [(true, vec![])]);
    assert_eq!(records_before(&entry, entry.len()).len(), 1, "{entry:?}");
    let npc = entry
        .iter()
        .find_map(|message| match message {
            ServerMessage::EntitySpawn(spawn) if spawn.kind == EntityKind::Npc => Some(spawn.id),
            _ => None,
        })
        .unwrap();

    let mut made_items = Vec::new();
    for (kind, name) in [
        ("hare", "Ash"),
        ("hound", "Birch"),
        ("hare", "Cedar"),
        ("hound", "Doe"),
    ] {
        bot.gm_command(&format!("familiarmake {kind} {name}")).unwrap();
        let messages = until(&mut bot, |m| matches!(m, ServerMessage::GmResult(_))).await;
        let shown = position(
            &messages,
            "InventoryUpdate",
            |m| matches!(m, ServerMessage::InventoryUpdate(update) if update.changes.iter().any(|change| change.inst.as_ref().is_some_and(|inst| inst.item == 600 || inst.item == 601))),
        );
        let ServerMessage::InventoryUpdate(update) = &messages[shown] else {
            unreachable!()
        };
        let change = update
            .changes
            .iter()
            .find(|change| change.inst.is_some())
            .unwrap();
        let serial = change.inst.as_ref().unwrap().serial;
        assert_eq!(
            records_before(&messages, shown),
            [(false, vec![serial])],
            "{name}"
        );
        made_items.push((serial, change.pos.clone()));
    }

    // Store the fourth; log out and in again.
    let (stored_serial, at) = made_items.pop().unwrap();
    menu_choice(&mut bot, npc, 0).await;
    message(&mut bot, |message| match message {
        ServerMessage::StorageOpen(open) => Some(open),
        _ => None,
    })
    .await;
    move_between(&mut bot, 1, (1, at.index), (2, 0), stored_serial, ItemCode::Ok).await;
    logout(&mut bot).await;
    // The server closes the connection before it drops the account (SES-003).
    world.released("Keeper").await;
    let (mut bot, entry) = enter_in_order(&world, "Keeper", keeper).await;
    let inventory = position(&entry, "Inventory", |m| matches!(m, ServerMessage::Inventory(_)));
    let ServerMessage::Inventory(snapshot) = &entry[inventory] else {
        unreachable!()
    };
    let mut carried: Vec<u64> = made_items.iter().map(|(serial, _)| *serial).collect();
    carried.sort_unstable();
    let mut held: Vec<u64> = snapshot.slots.iter().map(|slot| slot.inst.serial).collect();
    held.sort_unstable();
    assert_eq!(held, carried);
    let lists = records_before(&entry, inventory);
    assert!(
        matches!(lists.as_slice(), [(true, serials)] if carried.iter().all(|serial| serials.contains(serial))),
        "{lists:?}"
    );
    assert_eq!(records_before(&entry, entry.len()).len(), 1, "{entry:?}");

    menu_choice(&mut bot, npc, 0).await;
    let messages = until(&mut bot, |m| matches!(m, ServerMessage::StorageOpen(_))).await;
    let ServerMessage::StorageOpen(open) = messages.last().unwrap() else {
        unreachable!()
    };
    assert!(open.slots.iter().any(|slot| slot.inst.serial == stored_serial));
    let lists = records_before(&messages, messages.len() - 1);
    assert!(
        lists
            .iter()
            .any(|(full, serials)| !full && serials.contains(&stored_serial)),
        "{lists:?}"
    );
    world.end().await;
}

/// FMS-130: `familiar` (level 1), `familiarlevel`, `familiarfeed` and `companiondismiss` (2) and
/// `familiarmake` (3) work from their level and are refused below it; `familiarmake` gives the
/// named character the kind's item with a new record.
#[tokio::test]
async fn fms_130_gm_command_levels() {
    let _timed = Timed::start("fms_130");
    let world = start(&[]).await;
    let names = ["Player", "Helper", "Master", "Admin"];
    let mut ids = Vec::new();
    for (level, name) in [
        GmLevel::Player,
        GmLevel::Helper,
        GmLevel::GameMaster,
        GmLevel::Administrator,
    ]
    .into_iter()
    .zip(names)
    {
        ids.push(owner(&world, name, level, CharacterState::default()).await);
    }
    let mut bots = Vec::new();
    for (name, id) in names.into_iter().zip(&ids) {
        bots.push(world.join(name, *id).await.0);
    }
    for (index, (name, pet)) in names
        .into_iter()
        .zip(["Falcon", "Sparrow", "Raven", "Lark"])
        .enumerate()
    {
        let line = format!("familiarmake hare {pet} {name}");
        let (serial, at) = if index == 3 {
            // The maker's own item arrives before its reply.
            bots[3].gm_command(&line).unwrap();
            let messages = until(&mut bots[3], |m| matches!(m, ServerMessage::GmResult(_))).await;
            assert!(matches!(messages.last(), Some(ServerMessage::GmResult(result)) if result.ok));
            messages
                .into_iter()
                .find_map(|message| match message {
                    ServerMessage::InventoryUpdate(update) => update.changes.into_iter().find_map(|change| {
                        let item = change.inst?;
                        (item.item == 600).then_some((item.serial, change.pos))
                    }),
                    _ => None,
                })
                .unwrap()
        } else {
            gm_as(&mut bots[3], &line, true).await;
            made(&mut bots[index], 600).await
        };
        let records = stored(&world, ids[index]).await;
        assert_eq!((records[0].serial, records[0].name.as_str()), (serial, pet));
        equip(&mut bots[index], 1, (at.area, at.index), serial).await;
    }
    for (level, bot) in bots.iter_mut().enumerate() {
        summon(bot, 2, 1).await;
        for (minimum, command) in [
            (1, "familiar"),
            (2, "familiarlevel 11"),
            (2, "familiarfeed 45"),
            (2, "companiondismiss"),
            (3, "familiarmake hound Heron"),
        ] {
            // A vitals change inside MSG-097's window holds the reply until ticks end it.
            bot.gm_command(command).unwrap();
            ticks(&world, 10).await;
            let reply = message(bot, |message| match message {
                ServerMessage::GmResult(reply) => Some(reply),
                _ => None,
            })
            .await;
            assert_eq!(reply.ok, level >= minimum, "{command}: {reply:?}");
        }
    }
    assert_eq!(stored(&world, ids[3]).await.len(), 2);
    let master = stored(&world, ids[2]).await;
    assert_eq!((master[0].level, master[0].satiety), (11, 4_500));
    world.end().await;
}
