//! The character seal (specs/4E-item-extras-server.md §5, IXS-041 to IXS-049, with the seal
//! rules of IXS-070 and the commands of IXS-060) on the running server: the ports of
//! `tests/zone/item_extras.rs`'s seal tests. The item log rows those tests read from the database
//! file stay with them; here the storage task and the clan view stand in for the file.

use cs_bot::proto::{
    ItemMove, SealCharacter, SealInfoRequest, SealList, SealMode, StallAdd, StallBrowse, StallOpen,
    StallStart, TradeOffer, TradePhase, UnsealCharacter,
};
use cs_storage::rulers;
use cs_storage::world::WorldRequest;

use super::*;

/// The seal and release rules of `tests/zone/item_extras.rs` (IXS-070).
const SEAL_RULES: &str = "
return {
    seal_allowed=function(character,target)
        if character.money == 7 then
            return {code='requirements',detail={text='test.seal',args={target.name,tostring(target.level)}}}
        end
        return {code='ok'}
    end,
    seal_code_check=function(character,code)
        return code == 'open-sesame'
    end,
    seal_cost=function(character,target)
        return target.level * 10
    end,
    seal_info_allowed=function(character,sealed)
        return character.money ~= 13
    end,
    unseal_allowed=function(character,sealed)
        if character.money == 14 then
            return {code='not_allowed',detail={text='test.unseal',args={tostring(sealed.id),tostring(sealed.count)}}}
        end
        return {code='ok'}
    end,
}
";

/// Lists the seal candidates for Kestrel's scroll, refuses a stale name, Kestrel itself and too
/// little money, then seals Finch (slot 1) for `char_seal.cost` 9: the sealed item comes in its
/// own place with count 1 by `InventoryUpdate { seal }`, then `SealRecords` with Finch's record,
/// then `ok`.
pub(super) async fn make_seal(f: &mut Fixture) -> (Pos, u64) {
    let (at, serial) = scroll();
    f.a.seal_list(SealList {
        seq: 10,
        mode: SealMode::Seal,
        at: at.clone(),
        serial,
    })
    .unwrap();
    let ServerMessage::SealCandidates(candidates) = receive(&mut f.a, |message| {
        matches!(message, ServerMessage::SealCandidates(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        candidates
            .slots
            .iter()
            .map(|slot| slot.selectable)
            .collect::<Vec<_>>(),
        [false, true, false]
    );
    item_result(&mut f.a, 10, ItemCode::Ok).await;

    gm_ok(&mut f.a, "money 8").await;
    for (seq, character, name, result) in [
        (11, f.target, "Stale", ItemCode::Stale),
        (12, f.first, "Kestrel", ItemCode::NotAllowed),
        (23, f.target, "Finch", ItemCode::NotEnoughMoney),
        (13, f.target, "Finch", ItemCode::Ok),
    ] {
        if result == ItemCode::Ok {
            gm_ok(&mut f.a, "money 100").await;
        }
        f.a.seal_character(SealCharacter {
            seq,
            at: at.clone(),
            serial,
            character: character.0,
            name: name.into(),
            code: "secret123".into(),
        })
        .unwrap();
        if result != ItemCode::Ok {
            item_result(&mut f.a, seq, result).await;
        }
    }
    let ServerMessage::InventoryUpdate(update) = receive(&mut f.a, |message| {
        matches!(message, ServerMessage::InventoryUpdate(change) if change.reason == InventoryReason::Seal)
    })
    .await
    else {
        unreachable!()
    };
    let sealed = update
        .changes
        .iter()
        .find(|change| change.inst.as_ref().is_some_and(|item| item.item == SEALED))
        .unwrap();
    let instance = sealed.inst.as_ref().unwrap();
    assert_eq!(update.money, Some(91));
    assert_ne!(sealed.pos, at);
    assert_eq!(instance.count, 1);
    let ServerMessage::SealRecords(records) = receive(&mut f.a, |message| {
        matches!(message, ServerMessage::SealRecords(records)
            if records.records.iter().any(|row| row.serial == instance.serial))
    })
    .await
    else {
        unreachable!()
    };
    let record = &records.records[0];
    let finch = f
        .world
        .storage()
        .load_character(f.target)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (record.name.as_str(), record.nation, record.level),
        ("Finch", finch.nation, 3)
    );
    // IXS-045: the sealed character leaves its account and slot.
    assert_eq!((finch.account_id, finch.slot), (None, None));
    item_result(&mut f.a, 13, ItemCode::Ok).await;
    (sealed.pos.clone(), instance.serial)
}

fn close_storage(bot: &Bot, npc: EntityId) {
    bot.send(ClientMessage::NpcWindowClose(cs_bot::proto::NpcWindowClose {
        npc,
        window: NpcWindow::Storage,
        code: None,
        detail: None,
    }))
    .unwrap();
}

async fn storage_open(bot: &mut Bot) -> u8 {
    let ServerMessage::StorageOpen(storage) =
        receive(bot, |message| matches!(message, ServerMessage::StorageOpen(_))).await
    else {
        unreachable!()
    };
    storage.area
}

async fn character_list(bot: &mut Bot) -> cs_bot::proto::CharacterList {
    bot.send(ClientMessage::ReturnToCharacterSelect(
        cs_bot::proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
    let ServerMessage::CharacterList(list) =
        receive(bot, |message| matches!(message, ServerMessage::CharacterList(_))).await
    else {
        unreachable!()
    };
    list
}

/// IXS-041 to IXS-043, IXS-045 to IXS-048: the seal (candidates, refusals in order, the sealed
/// item and its record); its information while carried, stored in open storage and offered in a
/// trade, and `stale` once storage closes, for a client it was not sent to, and after it was
/// traded away; the record sent before the offer; the sealing account's list without Finch and
/// Finch unable to enter; the release candidates (empty slots), a taken slot `stale`, the
/// release into slot 2 (`InventoryUpdate { seal }`, `SealRecords { removed }`, `ok`), Finch
/// stored on the releasing account with its money, items and skill points, listed and entering.
#[tokio::test]
async fn ixs_041_to_048_seal_trade_information_and_release() {
    let _timed = Timed::start("ixs_041_048");
    let mut f = Fixture::new(true, true, false).await;
    let (at, serial) = make_seal(&mut f).await;
    f.a.seal_info_request(SealInfoRequest { seq: 14, serial })
        .unwrap();
    let ServerMessage::SealInfo(info) =
        receive(&mut f.a, |message| matches!(message, ServerMessage::SealInfo(_))).await
    else {
        unreachable!()
    };
    assert_eq!(
        (info.money, info.character.name.as_str(), info.places[0].count),
        (151, "Finch", 3)
    );
    item_result(&mut f.a, 14, ItemCode::Ok).await;
    let npc = f.npcs[&MENU];
    assert!(f.world.server().open_storage_for_test(1, 1, f.first, npc));
    let stored = Pos {
        area: storage_open(&mut f.a).await,
        index: 0,
    };
    f.a.move_item(ItemMove {
        seq: 30,
        from: at.clone(),
        to: stored.clone(),
        serial,
        count: 1,
    })
    .unwrap();
    item_result(&mut f.a, 30, ItemCode::Ok).await;
    f.a.seal_info_request(SealInfoRequest { seq: 31, serial })
        .unwrap();
    receive(
        &mut f.a,
        |message| matches!(message, ServerMessage::SealInfo(info) if info.serial == serial),
    )
    .await;
    item_result(&mut f.a, 31, ItemCode::Ok).await;
    close_storage(&f.a, npc);
    f.a.seal_info_request(SealInfoRequest { seq: 32, serial })
        .unwrap();
    item_result(&mut f.a, 32, ItemCode::Stale).await;

    assert!(f.world.server().open_storage_for_test(1, 1, f.first, npc));
    storage_open(&mut f.a).await;
    f.a.move_item(ItemMove {
        seq: 33,
        from: stored,
        to: at.clone(),
        serial,
        count: 1,
    })
    .unwrap();
    item_result(&mut f.a, 33, ItemCode::Ok).await;
    close_storage(&f.a, npc);
    f.b.seal_info_request(SealInfoRequest { seq: 15, serial })
        .unwrap();
    item_result(&mut f.b, 15, ItemCode::Stale).await;
    f.a.ask_trade(f.observer).unwrap();
    receive(&mut f.b, |message| {
        matches!(message, ServerMessage::TradeAsked(_))
    })
    .await;
    f.b.answer_trade(true).unwrap();
    for bot in [&mut f.a, &mut f.b] {
        receive(
            bot,
            |message| matches!(message, ServerMessage::TradeState(state) if state.state == TradePhase::Open),
        )
        .await;
    }
    f.a.offer_trade(TradeOffer {
        seq: 16,
        at,
        serial,
        count: 1,
    })
    .unwrap();
    receive(&mut f.b, |message| {
        assert!(
            !matches!(message, ServerMessage::TradeOffers(offer) if offer.items.iter().any(|entry| entry.inst.serial == serial)),
            "the offer came before its seal record"
        );
        matches!(message, ServerMessage::SealRecords(records) if records.records.iter().any(|row| row.serial == serial))
    })
    .await;
    receive(&mut f.b, |message| {
        matches!(message, ServerMessage::TradeOffers(offer) if offer.items.iter().any(|entry| entry.inst.serial == serial))
    })
    .await;
    f.b.seal_info_request(SealInfoRequest { seq: 17, serial })
        .unwrap();
    receive(
        &mut f.b,
        |message| matches!(message, ServerMessage::SealInfo(info) if info.serial == serial),
    )
    .await;
    item_result(&mut f.b, 17, ItemCode::Ok).await;
    f.a.decide_trade().unwrap();
    f.b.decide_trade().unwrap();

    let ServerMessage::InventoryUpdate(received) = receive(&mut f.b, |message| {
        matches!(message, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Trade)
    })
    .await
    else {
        unreachable!()
    };
    let at = received
        .changes
        .iter()
        .find(|change| change.inst.as_ref().is_some_and(|item| item.serial == serial))
        .unwrap()
        .pos
        .clone();
    f.a.seal_info_request(SealInfoRequest { seq: 21, serial })
        .unwrap();
    item_result(&mut f.a, 21, ItemCode::Stale).await;
    let list = character_list(&mut f.a).await;
    assert!(list.slots[1].is_none());
    f.a.send(ClientMessage::SelectCharacter(cs_bot::proto::SelectCharacter {
        id: f.target.0,
    }))
    .unwrap();
    let rejected = timeout(WATCHDOG, async {
        loop {
            match f.a.recv().await {
                Result::Ok(ServerMessage::EnterWorld(_)) => panic!("sealed character entered the world"),
                Result::Ok(_) => continue,
                Err(error) => break error,
            }
        }
    })
    .await
    .unwrap();
    assert!(
        matches!(
            rejected,
            cs_bot::BotError::Disconnected(cs_bot::proto::DisconnectReason::Other)
        ),
        "{rejected:?}"
    );
    f.b.seal_list(SealList {
        seq: 18,
        mode: SealMode::Unseal,
        at: at.clone(),
        serial,
    })
    .unwrap();
    let ServerMessage::SealCandidates(candidates) = receive(&mut f.b, |message| {
        matches!(message, ServerMessage::SealCandidates(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        candidates
            .slots
            .iter()
            .map(|slot| slot.selectable)
            .collect::<Vec<_>>(),
        [false, true, true]
    );
    item_result(&mut f.b, 18, ItemCode::Ok).await;
    f.b.unseal_character(UnsealCharacter {
        seq: 19,
        at: at.clone(),
        serial,
        slot: 0,
    })
    .unwrap();
    item_result(&mut f.b, 19, ItemCode::Stale).await;
    f.b.unseal_character(UnsealCharacter {
        seq: 20,
        at,
        serial,
        slot: 2,
    })
    .unwrap();
    receive(&mut f.b, |message| {
        matches!(message, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Seal)
    })
    .await;
    receive(
        &mut f.b,
        |message| matches!(message, ServerMessage::SealRecords(records) if records.removed.contains(&serial)),
    )
    .await;
    item_result(&mut f.b, 20, ItemCode::Ok).await;
    let load = |id| f.world.storage().load_character(id).unwrap();
    let restored = load(f.target).await.unwrap().unwrap();
    let other = load(f.other).await.unwrap().unwrap();
    assert_eq!((restored.account_id, restored.slot), (other.account_id, Some(2)));
    assert_eq!(restored.state.money, 151);
    assert_eq!(restored.state.inventory[0].item.count, 3);
    assert_eq!(restored.state.skill_points, BTreeMap::from([(1, 5)]));
    let list = character_list(&mut f.b).await;
    assert_eq!(list.slots[2].as_ref().unwrap().id, f.target.0);
    let released = f.b.select_character(f.target.0).await.unwrap();
    let arrived = f.b.zone_ready(released.zone).await.unwrap();
    assert_eq!(arrived.inventory.unwrap().money, 151);
    f.end().await;
}

/// IXS-047: a sealed item shown in a browsed stall answers `SealInfo` and `ok`, its record sent
/// before the contents; before the browse, after the browser leaves and after the owner closes
/// the stall it is `stale`.
#[tokio::test]
async fn ixs_047_seal_info_from_a_browsed_stall_and_stale_once_it_is_left() {
    let _timed = Timed::start("ixs_047");
    let mut f = Fixture::new(true, true, false).await;
    let (at, serial) = make_seal(&mut f).await;
    let owner = f.actor;
    f.a.stall_open(StallOpen { seq: 40 }).unwrap();
    item_result(&mut f.a, 40, ItemCode::Ok).await;
    f.a.stall_add(StallAdd {
        seq: 41,
        place: 0,
        at,
        serial,
        count: 1,
        price: 10,
    })
    .unwrap();
    item_result(&mut f.a, 41, ItemCode::Ok).await;
    f.a.stall_start(StallStart {
        seq: 42,
        title: "Seals".into(),
    })
    .unwrap();
    item_result(&mut f.a, 42, ItemCode::Ok).await;

    f.b.seal_info_request(SealInfoRequest { seq: 50, serial })
        .unwrap();
    item_result(&mut f.b, 50, ItemCode::Stale).await;
    f.b.stall_browse(StallBrowse { seq: 51, owner }).unwrap();
    let shown = |message: &ServerMessage| {
        matches!(message, ServerMessage::StallContents(contents)
            if contents.open && contents.places.iter().any(|place| place.inst.serial == serial))
    };
    receive(&mut f.b, |message| {
        assert!(!shown(message), "the contents came before the seal record");
        matches!(message, ServerMessage::SealRecords(records) if records.records.iter().any(|row| row.serial == serial))
    })
    .await;
    receive(&mut f.b, shown).await;
    item_result(&mut f.b, 51, ItemCode::Ok).await;
    f.b.seal_info_request(SealInfoRequest { seq: 52, serial })
        .unwrap();
    let ServerMessage::SealInfo(info) = receive(
        &mut f.b,
        |message| matches!(message, ServerMessage::SealInfo(info) if info.serial == serial),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!((info.money, info.character.name.as_str()), (151, "Finch"));
    item_result(&mut f.b, 52, ItemCode::Ok).await;

    f.b.stall_leave().unwrap();
    f.b.seal_info_request(SealInfoRequest { seq: 53, serial })
        .unwrap();
    item_result(&mut f.b, 53, ItemCode::Stale).await;

    f.b.stall_browse(StallBrowse { seq: 54, owner }).unwrap();
    item_result(&mut f.b, 54, ItemCode::Ok).await;
    f.b.seal_info_request(SealInfoRequest { seq: 55, serial })
        .unwrap();
    item_result(&mut f.b, 55, ItemCode::Ok).await;
    f.a.stall_close().unwrap();
    receive(
        &mut f.b,
        |message| matches!(message, ServerMessage::StallContents(contents) if !contents.open),
    )
    .await;
    f.b.seal_info_request(SealInfoRequest { seq: 56, serial })
        .unwrap();
    item_result(&mut f.b, 56, ItemCode::Stale).await;
    f.end().await;
}

/// IXS-046 and IXS-060: `sealed list` says where the sealed item is now, as the zone holds it:
/// in the holder's bag, then in the bag slot it was moved to.
#[tokio::test]
async fn ixs_046_060_sealed_list_follows_the_item_where_it_is_moved() {
    let _timed = Timed::start("ixs_046_060_moved");
    let mut f = Fixture::new(true, true, false).await;
    let (at, serial) = make_seal(&mut f).await;
    let listed = gm_ok(&mut f.a, "sealed list").await.text;
    let held = format!("serial {serial} inventory:{}/{}/{}", f.first.0, at.area, at.index);
    assert!(listed.contains(&held), "{listed}");
    let to = Pos {
        area: at.area,
        index: 9,
    };
    f.a.move_item(ItemMove {
        seq: 30,
        from: at,
        to: to.clone(),
        serial,
        count: 1,
    })
    .unwrap();
    item_result(&mut f.a, 30, ItemCode::Ok).await;
    let listed = gm_ok(&mut f.a, "sealed list").await.text;
    let moved = format!("serial {serial} inventory:{}/{}/9", f.first.0, to.area);
    assert!(listed.contains(&moved), "{listed}");
    f.end().await;
}

/// IXS-043: with one nation per account, releasing Finch (nation 2) to Kestrel's account
/// (nation 1) is `{ not_allowed, items.seal.nation }`; IXS-046 and IXS-060: `sealed list`
/// names the serial; once a GM takes the sealed item Finch stays sealed (not listed), `sealed
/// list` says `missing`, and `sealed restore` releases it into an empty slot of another account.
#[tokio::test]
async fn ixs_043_046_060_nation_check_and_gm_restore_a_missing_item() {
    let _timed = Timed::start("ixs_043_046");
    let mut f = Fixture::new(true, true, true).await;
    let (at, serial) = make_seal(&mut f).await;
    f.a.unseal_character(UnsealCharacter {
        seq: 22,
        at,
        serial,
        slot: 1,
    })
    .unwrap();
    let refusal = item_result(&mut f.a, 22, ItemCode::NotAllowed).await;
    assert_eq!(refusal.detail.unwrap().text, "items.seal.nation");
    assert!(
        gm_ok(&mut f.a, "sealed list")
            .await
            .text
            .contains(&serial.to_string())
    );
    gm_ok(&mut f.a, "take 503 1").await;
    let list = character_list(&mut f.a).await;
    assert!(list.slots[1].is_none());
    let entered = f.a.select_character(f.first.0).await.unwrap();
    f.a.zone_ready(entered.zone).await.unwrap();
    assert!(gm_ok(&mut f.a, "sealed list").await.text.contains("missing"));
    gm_ok(&mut f.a, &format!("sealed restore {} ExtrasRecovery 2", f.target)).await;
    let restored = f
        .world
        .storage()
        .load_character(f.target)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let account = f
        .world
        .storage()
        .get_account_by_name("ExtrasRecovery")
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!((restored.account_id, restored.slot), (Some(account.id), Some(2)));
    f.end().await;
}

/// IXS-070: every seal rule overrides its default. `seal_allowed` sees the stored target's view
/// (the offline Finch, level 3) and its refusal and detail reach the client; `seal_code_check`
/// replaces the code service; `seal_cost` sets the price; `seal_info_allowed` false refuses the
/// information; `unseal_allowed` sees the sealed item's view and can refuse a release.
#[tokio::test]
async fn ixs_070_seal_rules_override_with_target_and_sealed_views() {
    let _timed = Timed::start("ixs_070");
    let mut f = Fixture::build(Options::new(true, true, false).rules(SEAL_RULES), |_, _| {}).await;
    let (at, serial) = scroll();
    let seal = |seq, code: &str| SealCharacter {
        seq,
        at: at.clone(),
        serial,
        character: f.target.0,
        name: "Finch".into(),
        code: code.into(),
    };
    let (refused, wrong, sealed) = (
        seal(50, "open-sesame"),
        seal(51, "secret123"),
        seal(52, "open-sesame"),
    );

    gm_ok(&mut f.a, "money 7").await;
    f.a.seal_character(refused).unwrap();
    let detail = item_result(&mut f.a, 50, ItemCode::Requirements)
        .await
        .detail
        .unwrap();
    assert_eq!(
        (detail.text.as_str(), detail.args.as_slice()),
        ("test.seal", &["Finch".to_owned(), "3".to_owned()][..])
    );

    gm_ok(&mut f.a, "money 100").await;
    f.a.seal_character(wrong).unwrap();
    let detail = item_result(&mut f.a, 51, ItemCode::Requirements)
        .await
        .detail
        .unwrap();
    assert_eq!(detail.text, "items.service.secret_wrong");
    f.a.seal_character(sealed).unwrap();
    let ServerMessage::InventoryUpdate(update) = receive(&mut f.a, |message| {
        matches!(message, ServerMessage::InventoryUpdate(change) if change.reason == InventoryReason::Seal)
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(update.money, Some(70), "seal_cost: the target's level 3 x 10");
    let made = update
        .changes
        .iter()
        .find(|change| change.inst.as_ref().is_some_and(|item| item.item == SEALED))
        .unwrap();
    let (made_at, made) = (made.pos.clone(), made.inst.as_ref().unwrap().serial);
    item_result(&mut f.a, 52, ItemCode::Ok).await;

    gm_ok(&mut f.a, "money 13").await;
    f.a.seal_info_request(SealInfoRequest {
        seq: 53,
        serial: made,
    })
    .unwrap();
    item_result(&mut f.a, 53, ItemCode::NotAllowed).await;
    gm_ok(&mut f.a, "money 12").await;
    f.a.seal_info_request(SealInfoRequest {
        seq: 54,
        serial: made,
    })
    .unwrap();
    receive(
        &mut f.a,
        |message| matches!(message, ServerMessage::SealInfo(info) if info.serial == made),
    )
    .await;
    item_result(&mut f.a, 54, ItemCode::Ok).await;

    gm_ok(&mut f.a, "money 14").await;
    let release = |seq| UnsealCharacter {
        seq,
        at: made_at.clone(),
        serial: made,
        slot: 1,
    };
    f.a.unseal_character(release(55)).unwrap();
    let detail = item_result(&mut f.a, 55, ItemCode::NotAllowed)
        .await
        .detail
        .unwrap();
    assert_eq!(
        (detail.text.as_str(), detail.args.as_slice()),
        ("test.unseal", &[SEALED.to_string(), "1".to_owned()][..])
    );
    gm_ok(&mut f.a, "money 15").await;
    f.a.unseal_character(release(56)).unwrap();
    item_result(&mut f.a, 56, ItemCode::Ok).await;
    f.end().await;
}

/// IXS-081: a sealed character's information carries at most 128 items, and while a release's
/// storage write is pending (its reply held back by the zone's test hook) the actor's places
/// stay locked: another GM's gift is refused until the write completes.
#[tokio::test]
async fn ixs_081_seal_information_cap_and_places_locked_while_pending() {
    const AREAS: &str = "
[[row]]
id=0
key='equipment'
kind='worn'
[[row]]
id=1
key='bag'
kind='bag'
size=200
";
    let _timed = Timed::start("ixs_081");
    let mut f = Fixture::build(Options::new(true, true, false).areas(AREAS), |_, _| {}).await;
    let (made_at, made) = make_seal(&mut f).await;

    // The offline, sealed Finch now carries 130 items.
    let mut finch = f
        .world
        .storage()
        .load_character(f.target)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    finch.state.inventory = (0..130)
        .map(|index| InventorySlot {
            place: ItemPlace { area: 1, index },
            ..slot(501, (1 << 48) + 7000 + u64::from(index), 1)
        })
        .collect::<Vec<_>>()
        .into();
    f.world
        .storage()
        .save_character_state(f.target, finch.state)
        .unwrap()
        .await
        .unwrap();
    f.a.seal_info_request(SealInfoRequest {
        seq: 60,
        serial: made,
    })
    .unwrap();
    let ServerMessage::SealInfo(info) =
        receive(&mut f.a, |message| matches!(message, ServerMessage::SealInfo(_))).await
    else {
        unreachable!()
    };
    assert_eq!(info.places.len(), 128);
    item_result(&mut f.a, 60, ItemCode::Ok).await;

    // A release whose storage reply the zone holds back stays pending and keeps the places locked.
    let (scroll_at, scroll_serial) = scroll();
    let server = f.world.server();
    assert_eq!(
        server.test_item_transfers(WORLD, 1, f.first, Some(true)).await,
        Some((false, false))
    );
    f.a.unseal_character(UnsealCharacter {
        seq: 61,
        at: made_at,
        serial: made,
        slot: 1,
    })
    .unwrap();
    timeout(WATCHDOG, async {
        while server.test_item_transfers(WORLD, 1, f.first, None).await != Some((true, false)) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the release did not become pending");
    assert!(
        server
            .set_character_gm_level_for_test(WORLD, 1, f.other, GmLevel::Administrator)
            .await
    );
    let refused = gm_reply(&mut f.b, "give 501 1 Kestrel").await;
    assert!(!refused.ok, "{refused:?}");
    assert_eq!(
        server.test_item_transfers(WORLD, 1, f.first, Some(false)).await,
        Some((true, false))
    );
    item_result(&mut f.a, 61, ItemCode::Ok).await;
    gm_ok(&mut f.b, "give 501 1 Kestrel").await;
    f.a.move_item(ItemMove {
        seq: 62,
        from: scroll_at,
        to: Pos { area: 1, index: 150 },
        serial: scroll_serial,
        count: 0,
    })
    .unwrap();
    item_result(&mut f.a, 62, ItemCode::Ok).await;
    f.end().await;
}

/// Seeds another character on Kestrel's account, of its nation.
fn sibling(db: &SqliteStorage, first: CharId, slot: u8, name: &str, level: u16) -> CharId {
    let actor = db.load_character(first).unwrap().unwrap();
    db.create_character(&NewCharacter {
        account_id: actor.account_id.unwrap(),
        name: name.into(),
        world: WORLD,
        slot,
        nation: actor.nation,
        race: actor.race,
        class: actor.class,
        appearance: actor.appearance,
        state: CharacterState {
            level,
            inventory: Default::default(),
            ..actor.state
        },
    })
    .unwrap()
    .id
}

fn seal_request(bot: &Bot, seq: u16, character: CharId, name: &str) {
    let (at, serial) = scroll();
    bot.seal_character(SealCharacter {
        seq,
        at,
        serial,
        character: character.0,
        name: name.into(),
        code: "secret123".into(),
    })
    .unwrap();
}

/// IXS-044's default `seal_allowed`, each refusal in turn: a clan leader and a war office (an
/// `external` duty) or the nation's ruler are `not_allowed`, a level below `char_seal.min_level`
/// is `requirements`, and none of them is offered in the list. An ordinary member is then
/// sealed and leaves its clan as a member leaving (IXS-045): `Left` is published before the
/// seal's result, and the clan keeps its chief and its other members.
#[tokio::test]
async fn ixs_044_045_default_rule_refuses_leader_office_and_level() {
    let _timed = Timed::start("ixs_044_045");
    let seeded = Arc::new(StdMutex::new([CharId(0); 4]));
    let out = seeded.clone();
    let mut f = Fixture::build(
        Options::new(true, true, false).slots(6).social(""),
        move |db, [first, _, finch]| {
            let wren = sibling(db, first, 2, "Wren", 3);
            let robin = sibling(db, first, 3, "Robin", 1);
            let heron = sibling(db, first, 4, "Heron", 3);
            let plover = sibling(db, first, 5, "Plover", 3);
            super::super::clans::seed_clan_with(db, &[finch, first, heron, plover], "Wings", |_, members| {
                for member in members.iter_mut() {
                    if member.character == heron {
                        member.duty = 3;
                    }
                }
            });
            db.world_request(&WorldRequest::Rulers(rulers::Request::Commit(
                WORLD,
                Box::new(rulers::Change {
                    nation: Some((
                        1,
                        rulers::NationRows {
                            nation: rulers::Nation {
                                ruler: Some(wren),
                                ..Default::default()
                            },
                            ..Default::default()
                        },
                    )),
                    ..Default::default()
                }),
            )))
            .unwrap();
            *out.lock().unwrap() = [wren, robin, heron, plover];
        },
    )
    .await;
    let [wren, robin, heron, plover] = *seeded.lock().unwrap();
    for (seq, id, name, code, detail) in [
        (40, f.target, "Finch", ItemCode::NotAllowed, "items.seal.leader"),
        (41, wren, "Wren", ItemCode::NotAllowed, "items.seal.office"),
        (42, heron, "Heron", ItemCode::NotAllowed, "items.seal.office"),
        (43, robin, "Robin", ItemCode::Requirements, "items.seal.level"),
    ] {
        seal_request(&f.a, seq, id, name);
        let refusal = item_result(&mut f.a, seq, code).await;
        assert_eq!(refusal.detail.unwrap().text, detail, "{name}");
    }
    let (at, serial) = scroll();
    f.a.seal_list(SealList {
        seq: 44,
        mode: SealMode::Seal,
        at,
        serial,
    })
    .unwrap();
    let ServerMessage::SealCandidates(candidates) = receive(&mut f.a, |message| {
        matches!(message, ServerMessage::SealCandidates(_))
    })
    .await
    else {
        unreachable!()
    };
    let selectable: Vec<_> = candidates.slots.iter().map(|slot| slot.selectable).collect();
    assert_eq!(selectable, [false, false, false, false, false, true]);
    item_result(&mut f.a, 44, ItemCode::Ok).await;

    seal_request(&f.a, 45, plover, "Plover");
    let mut left = None;
    let mut updated = false;
    timeout(WATCHDOG, async {
        loop {
            match f.a.recv().await.unwrap() {
                ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Seal => {
                    updated = true;
                }
                ServerMessage::ClanEvent(event) if event.kind == cs_bot::proto::ClanEventKind::Left => {
                    left = event.name;
                }
                ServerMessage::ItemResult(result) if result.seq == 45 => {
                    assert!(updated, "seal result before the sealed item");
                    assert_eq!(result.code, ItemCode::Ok, "{result:?}");
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(left.as_deref(), Some("Plover"));
    let clans = f.world.server().clans(WORLD).unwrap();
    assert!(clans.membership(plover).is_none());
    assert_eq!(clans.membership(f.target).map(|member| member.duty), Some(1));
    for member in [f.first, heron] {
        assert!(clans.membership(member).is_some());
    }
    f.end().await;
}

/// IXS-045, NQS-064: a character sealed while its party holds it offline in the disconnect grace
/// leaves the party at the seal: Falcon hears `PartyRemoved { left }` for it at once, not an
/// `offline` removal when the grace ends.
#[tokio::test]
async fn ixs_045_a_sealed_character_leaves_its_party_at_the_seal() {
    let _timed = Timed::start("ixs_045_party");
    let mut f = Fixture::new(true, false, false).await;
    let finch = f.target;
    // Finch, on Kestrel's account, joins Falcon's party, then goes back to character selection.
    f.a.send(ClientMessage::ReturnToCharacterSelect(
        cs_bot::proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
    receive(&mut f.a, |m| matches!(m, ServerMessage::CharacterList(_))).await;
    let entered = f.a.select_character(finch.0).await.unwrap();
    f.a.zone_ready(entered.zone).await.unwrap();
    f.b.party_invite(cs_bot::proto::PartyInvite { name: "Finch".into() })
        .unwrap();
    receive(
        &mut f.a,
        |m| matches!(m, ServerMessage::PartyInvited(invite) if invite.from == f.other.0),
    )
    .await;
    f.a.party_answer(cs_bot::proto::PartyAnswer {
        from: f.other.0,
        accept: true,
        blocked: false,
    })
    .unwrap();
    receive(
        &mut f.b,
        |m| matches!(m, ServerMessage::PartyMember(member) if member.member.id == finch.0),
    )
    .await;
    f.a.send(ClientMessage::ReturnToCharacterSelect(
        cs_bot::proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
    receive(&mut f.a, |m| matches!(m, ServerMessage::CharacterList(_))).await;
    receive(
        &mut f.b,
        |m| matches!(m, ServerMessage::PartyMemberInfo(info) if info.member == finch.0 && !info.online),
    )
    .await;
    // Kestrel seals Finch.
    let entered = f.a.select_character(f.first.0).await.unwrap();
    f.a.zone_ready(entered.zone).await.unwrap();
    f.actor = entered.entity;
    zone_barrier(&mut f.a, f.actor).await;
    make_seal(&mut f).await;
    let left = receive(&mut f.b, |m| {
        matches!(
            m,
            ServerMessage::PartyDisbanded(_) | ServerMessage::PartyRemoved(_)
        )
    })
    .await;
    assert!(
        matches!(&left, ServerMessage::PartyRemoved(removed)
            if removed.member == finch.0 && removed.reason == cs_bot::proto::PartyRemovedReason::Left),
        "{left:?}"
    );
    f.end().await;
}

/// T-MSG-73 (MSG-150, MSG-153), the server's half (the wire half is
/// `cs-proto/tests/m13_messages.rs::t_msg_73_…`): each client message of the item extras range
/// sent at character selection closes the connection; each listed protocol error sent in the
/// world (a pick above 31, a slot above 15, an unknown enum value, a client close with a reason
/// other than `closed`) closes it; a pick at the session's `cards`, a slot at
/// `characters.slots`, a stale token and an unknown serial do not, and are answered by code.
#[tokio::test]
async fn t_msg_73_item_extras_requests_close_in_a_wrong_state_or_malformed_and_contextual_values_are_answered_by_code()
 {
    use crate::wire::{each_closes, each_closes_before_the_world, patched};
    let _timed = Timed::start("t_msg_73");
    let mut f = Fixture::new(true, false, false).await;
    let at = Pos { area: 1, index: 0 };
    let requests = || {
        vec![
            ClientMessage::FormChoose(FormChoose {
                seq: 1,
                token: 1,
                row: 1,
            }),
            ClientMessage::FormChoiceClose(FormChoiceClose {
                token: 1,
                reason: FormChoiceCloseReason::Closed,
            }),
            ClientMessage::FortuneDraw(FortuneDraw {
                seq: 1,
                token: 1,
                pick: 31,
            }),
            ClientMessage::FortuneAccept(FortuneAccept { seq: 1, token: 1 }),
            ClientMessage::FortuneClose(FortuneClose {
                token: 1,
                reason: FortuneCloseReason::Closed,
            }),
            ClientMessage::SealList(SealList {
                seq: 1,
                mode: SealMode::Seal,
                at: at.clone(),
                serial: 1,
            }),
            ClientMessage::SealCharacter(SealCharacter {
                seq: 1,
                at: at.clone(),
                serial: 1,
                character: 1,
                name: "Finch".into(),
                code: String::new(),
            }),
            ClientMessage::UnsealCharacter(UnsealCharacter {
                seq: 1,
                at: at.clone(),
                serial: 1,
                slot: 15,
            }),
            ClientMessage::SealInfoRequest(SealInfoRequest { seq: 1, serial: 1 }),
        ]
    };
    each_closes_before_the_world(&f.world, "Early", requests()).await;

    let [_, close_choice, draw, _, close_fortune, list, _, unseal, _] = requests().try_into().unwrap();
    each_closes(
        &f.world,
        "Broken",
        &[
            patched(&draw, 6, 32),
            patched(&unseal, 13, 16),
            patched(&list, 2, 2),
            // `dead` and `too_far`: reasons only the server sends.
            patched(&close_choice, 4, 1),
            patched(&close_choice, 4, 4),
            patched(&close_fortune, 4, 1),
            patched(&close_fortune, 4, 5),
        ],
    )
    .await;

    // In bounds but not valid now: answered by code, the connection stays open.
    let (sealed_at, sealed) = make_seal(&mut f).await;
    f.a.unseal_character(UnsealCharacter {
        seq: 20,
        at: sealed_at,
        serial: sealed,
        // The fixture's `characters.slots`.
        slot: 3,
    })
    .unwrap();
    item_result(&mut f.a, 20, ItemCode::Stale).await;
    f.menu(0).await;
    let open = f.fortune_open().await;
    assert_eq!(open.cards, 4);
    for request in [
        ClientMessage::FortuneDraw(FortuneDraw {
            seq: 21,
            token: open.token,
            pick: open.cards,
        }),
        ClientMessage::FormChoose(FormChoose {
            seq: 22,
            token: open.token.wrapping_add(1000),
            row: 1,
        }),
        ClientMessage::FortuneAccept(FortuneAccept {
            seq: 23,
            token: open.token.wrapping_add(1000),
        }),
        ClientMessage::SealInfoRequest(SealInfoRequest { seq: 24, serial: 99 }),
        ClientMessage::SealList(SealList {
            seq: 25,
            mode: SealMode::Unseal,
            at: at.clone(),
            serial: 99,
        }),
    ] {
        f.a.send(request).unwrap();
    }
    let mut seen = until(
        &mut f.a,
        |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == 25),
    )
    .await;
    seen.extend(session_barrier(&mut f.a).await);
    let results: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::ItemResult(result) => Some((result.seq, result.code)),
            _ => None,
        })
        .collect();
    assert_eq!(
        results,
        [
            (21, ItemCode::NotAllowed),
            (22, ItemCode::Stale),
            (23, ItemCode::Stale),
            (24, ItemCode::Stale),
            (25, ItemCode::Stale),
        ]
    );
    zone_barrier(&mut f.a, f.actor).await;
    f.end().await;
}
