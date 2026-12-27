//! FMS-012, ISV-073: a storage window shown again after a move shows each stored familiar item
//! after its record.

use super::*;

/// FMS-012, ISV-073: a familiar item moved into storage is shown in the storage window that the
/// move sends again, and its record comes first.
#[tokio::test]
async fn fms_012_isv_073_a_familiar_item_moved_into_storage_is_shown_after_its_record() {
    let _timed = Timed::start("familiar_storage_records");
    let world = familiar_shop_world().await;
    const PET: u64 = 921;
    let account = world.account("Keeper", GmLevel::Player).await;
    let id = world
        .character(account, Seed::new("Keeper", vec![instance(1, 0, PET, 600, 1)]))
        .await;
    world
        .storage()
        .write_familiar(FamiliarWrite {
            record: record(PET, "Pet", id, false),
            unique_name: true,
            places: Some(Vec::new()),
        })
        .unwrap()
        .await
        .unwrap();
    let (mut bot, entity, _) = world.join("Keeper", id).await;
    world.storage_barrier().await;
    let owner = StorageOwner::Account(WORLD, account);
    assert_eq!(
        world
            .server()
            .install_storage_for_test(WORLD, 1, id, entity, owner, 2)
            .await,
        ItemCode::Ok
    );
    let opened = message(&mut bot, |message| match message {
        ServerMessage::StorageOpen(open) => Some(open),
        _ => None,
    })
    .await;
    assert!(opened.slots.is_empty());

    move_item(&bot, 1, PET, (1, 0), (2, 0), 0);
    let mut record_seen = false;
    let shown = message(&mut bot, |message| match message {
        ServerMessage::FamiliarRecords(records)
            if records.records.iter().any(|record| record.serial == PET) =>
        {
            record_seen = true;
            None
        }
        ServerMessage::StorageOpen(open) => Some(open),
        _ => None,
    })
    .await;
    assert!(record_seen, "the stored item {PET} was shown before its record");
    assert_eq!(
        shown
            .slots
            .iter()
            .map(|slot| (slot.pos.area, slot.pos.index, slot.inst.serial))
            .collect::<Vec<_>>(),
        [(2, 0, PET)]
    );
    result(&mut bot, 1, ItemCode::Ok).await;
    world.end().await;
}
