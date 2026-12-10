//! The storage handle's operations through the real storage task on an in-memory database
//! (ARCH-081, ARCH-090, ARCH-091, TST-007): each one reaches the database, answers its result, and
//! refuses an oversized input before it is queued.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use super::*;
use crate::world::{WorldRequest, WorldResponse};
use crate::{
    BattleReturn, ItemHoldings, ItemLogEntry, ItemLogKind, ManualClock, PasswordHashConfig, SqliteStorage,
    StorageConfig, StorageOwner, WarCommit, WarInstance, WarPhase, password,
};

const NOW: i64 = 1_700_000_000;

fn handle() -> (StorageHandle, StorageWorker) {
    let sqlite =
        SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(ManualClock::new(NOW))).unwrap();
    spawn_storage_task(sqlite, StorageTaskConfig::default()).unwrap()
}

fn hash(secret: &str) -> EncodedPasswordHash {
    password::hash(
        secret,
        &PasswordHashConfig {
            memory_kib: 64,
            iterations: 1,
            ..PasswordHashConfig::default()
        },
    )
    .unwrap()
}

fn new_character(account_id: AccountId, slot: u8, name: &str) -> NewCharacter {
    NewCharacter {
        account_id,
        world: 1,
        slot,
        name: name.to_owned(),
        nation: 1,
        race: 1,
        class: 2,
        appearance: Vec::new(),
        state: CharacterState {
            zone: 1,
            hp: 10,
            level: 5,
            money: 70,
            ..CharacterState::default()
        },
    }
}

/// ACC-002, ACC-006, ACC-007, ACC-008 through the queue (ARCH-081): an account is created, found
/// by name (with its hash) and id, its hash replaced and compared-and-set once, banned and
/// unbanned, given a GM level, listed, and its login recorded.
#[test]
fn arch_081_account_operations_answer_through_the_storage_task() {
    let (handle, worker) = handle();
    let first = hash("first secret");
    let account = handle
        .create_account("Queued", first.clone())
        .unwrap()
        .recv_blocking()
        .unwrap();
    let id = account.id;
    let by_name = handle
        .get_account_by_name("queued")
        .unwrap()
        .recv_blocking()
        .unwrap();
    assert_eq!(by_name.map(|account| account.id), Some(id));
    let with_hash = handle
        .get_account_with_hash_by_name("Queued")
        .unwrap()
        .recv_blocking()
        .unwrap()
        .unwrap();
    assert_eq!(with_hash.password_hash, first);
    assert_eq!(
        handle
            .get_account_by_id(id)
            .unwrap()
            .recv_blocking()
            .unwrap()
            .unwrap()
            .name,
        "Queued"
    );
    let second = hash("second secret");
    handle
        .set_password_hash(id, second.clone())
        .unwrap()
        .recv_blocking()
        .unwrap();
    assert_eq!(
        handle
            .get_account_password_hash(id)
            .unwrap()
            .recv_blocking()
            .unwrap(),
        Some(second.clone())
    );
    let third = hash("third secret");
    assert!(
        handle
            .compare_and_set_password_hash(id, second.clone(), third.clone())
            .unwrap()
            .recv_blocking()
            .unwrap()
    );
    assert!(
        !handle
            .compare_and_set_password_hash(id, second, first)
            .unwrap()
            .recv_blocking()
            .unwrap()
    );
    handle
        .ban_account(id, Some(NOW + 60), Some("cheating".into()))
        .unwrap()
        .recv_blocking()
        .unwrap();
    let banned = handle
        .get_account_by_id(id)
        .unwrap()
        .recv_blocking()
        .unwrap()
        .unwrap();
    assert!(banned.ban.is_some());
    handle.unban_account(id).unwrap().recv_blocking().unwrap();
    handle
        .set_gm_level(id, GmLevel::GameMaster)
        .unwrap()
        .recv_blocking()
        .unwrap();
    let listed = handle.list_accounts().unwrap().recv_blocking().unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].ban.is_none());
    assert_eq!(listed[0].gm_level, GmLevel::GameMaster);
    let ip: std::net::IpAddr = "192.0.2.7".parse().unwrap();
    assert_eq!(
        handle.record_last_login(id, ip).unwrap().recv_blocking().unwrap(),
        NOW
    );
    assert_eq!(
        handle
            .get_account_by_id(id)
            .unwrap()
            .recv_blocking()
            .unwrap()
            .unwrap()
            .last_login_ip,
        Some(ip)
    );
    // A missing account answers as the database does.
    assert!(
        handle
            .get_account_by_id(AccountId(999))
            .unwrap()
            .recv_blocking()
            .unwrap()
            .is_none()
    );

    // Oversized inputs are refused before they are queued.
    let long = "n".repeat(handle.limits().max_name_bytes + 1);
    assert!(matches!(
        handle.get_account_by_name(long.clone()),
        Err(EnqueueError::InputTooLarge { field: "name", .. })
    ));
    assert!(matches!(
        handle.get_account_with_hash_by_name(long),
        Err(EnqueueError::InputTooLarge { field: "name", .. })
    ));
    let reason = "r".repeat(handle.limits().max_ban_reason_bytes + 1);
    assert!(matches!(
        handle.ban_account(id, None, Some(reason)),
        Err(EnqueueError::InputTooLarge {
            field: "ban_reason",
            ..
        })
    ));
    drop(handle);
    worker.join().unwrap();
}

/// CHA-003 to CHA-008, SRV-002 through the queue: a character is created, listed, loaded, found by
/// name, renamed (its old name held), moved, saved, deleted, restored and purged; character names
/// over the limit are refused before they are queued.
#[test]
fn arch_081_character_operations_answer_through_the_storage_task() {
    let (handle, worker) = handle();
    let account = handle
        .create_account("Players", hash("secret"))
        .unwrap()
        .recv_blocking()
        .unwrap()
        .id;
    let id = handle
        .create_character(new_character(account, 0, "Walker"))
        .unwrap()
        .recv_blocking()
        .unwrap()
        .id;
    handle
        .create_character(new_character(account, 1, "Runner"))
        .unwrap()
        .recv_blocking()
        .unwrap();
    let listed = handle
        .list_characters(account, 1)
        .unwrap()
        .recv_blocking()
        .unwrap();
    assert_eq!(
        listed.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["Walker", "Runner"]
    );
    let all = handle
        .list_all_characters(Some(1), false, Some(id), 10)
        .unwrap()
        .recv_blocking()
        .unwrap();
    assert_eq!(
        all.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["Runner"]
    );
    assert_eq!(
        handle
            .get_character_by_name(1, "walker")
            .unwrap()
            .recv_blocking()
            .unwrap()
            .map(|c| c.id),
        Some(id)
    );
    assert!(
        !handle
            .name_available(1, "WALKER", NOW)
            .unwrap()
            .recv_blocking()
            .unwrap()
    );
    let renamed = handle
        .rename_character(id, "Strider")
        .unwrap()
        .recv_blocking()
        .unwrap();
    assert_eq!(renamed.name, "Strider");
    assert!(
        !handle
            .name_available(1, "Walker", NOW)
            .unwrap()
            .recv_blocking()
            .unwrap()
    );
    handle
        .move_character(id, 4, [1.0, 2.0, 3.0], 0.25)
        .unwrap()
        .recv_blocking()
        .unwrap();
    let mut state = handle
        .load_character(id)
        .unwrap()
        .recv_blocking()
        .unwrap()
        .unwrap()
        .state;
    assert_eq!((state.zone, state.position), (4, [1.0, 2.0, 3.0]));
    state.level = 9;
    state.experience = 1234;
    handle
        .save_character_state(id, state)
        .unwrap()
        .recv_blocking()
        .unwrap();
    let saved = handle
        .load_character(id)
        .unwrap()
        .recv_blocking()
        .unwrap()
        .unwrap()
        .state;
    assert_eq!((saved.level, saved.experience), (9, 1234));

    handle.delete_character(id).unwrap().recv_blocking().unwrap();
    assert!(
        handle
            .get_character_by_name(1, "Strider")
            .unwrap()
            .recv_blocking()
            .unwrap()
            .is_none()
    );
    let restored = handle
        .restore_character(id, None)
        .unwrap()
        .recv_blocking()
        .unwrap();
    assert_eq!(restored.slot, Some(0));
    let report = handle.purge_expired(100).unwrap().recv_blocking().unwrap();
    assert_eq!(report.purged_characters, 0);
    // A restore of a live character is the database's refusal.
    assert!(matches!(
        handle.restore_character(id, None).unwrap().recv_blocking(),
        Err(ReplyError::Storage(_))
    ));

    let long = "n".repeat(handle.limits().max_name_bytes + 1);
    assert!(handle.create_character(new_character(account, 2, &long)).is_err());
    assert!(handle.get_character_by_name(1, long.clone()).is_err());
    assert!(handle.name_available(1, long.clone(), NOW).is_err());
    assert!(handle.rename_character(id, long).is_err());
    drop(handle);
    worker.join().unwrap();
}

/// ISV-013, ISV-110, WAR-016, WAR-082, WAR-130 and the key-value table through the queue: item
/// serials, storage, transfers and the item log; wars, castles, battle returns and the monthly
/// reset; world requests and world variables; key-value reads and writes, with oversized keys and
/// values refused before they are queued.
#[test]
fn arch_081_item_war_world_and_key_value_operations_answer_through_the_storage_task() {
    let (handle, worker) = handle();
    let account = handle
        .create_account("Traders", hash("secret"))
        .unwrap()
        .recv_blocking()
        .unwrap()
        .id;
    let id = handle
        .create_character(new_character(account, 0, "Trader"))
        .unwrap()
        .recv_blocking()
        .unwrap()
        .id;
    let block = handle.reserve_item_serials(1).unwrap().recv_blocking().unwrap();
    assert_eq!(block.end - block.start, crate::ITEM_SERIAL_BLOCK);
    let owner = StorageOwner::Character(id);
    let opened = handle
        .open_item_storage(owner, 3, 1)
        .unwrap()
        .recv_blocking()
        .unwrap();
    let loaded = handle
        .load_item_storage(owner, 3)
        .unwrap()
        .recv_blocking()
        .unwrap();
    assert_eq!(format!("{opened:?}"), format!("{loaded:?}"));
    handle
        .commit_character_items(
            id,
            ItemHoldings {
                slots: Vec::new(),
                money: 20,
                revision: 0,
            },
            Vec::new(),
            None,
        )
        .unwrap()
        .recv_blocking()
        .unwrap();
    assert_eq!(
        handle
            .load_character(id)
            .unwrap()
            .recv_blocking()
            .unwrap()
            .unwrap()
            .state
            .money,
        20
    );
    assert!(
        handle
            .load_familiars(id)
            .unwrap()
            .recv_blocking()
            .unwrap()
            .is_empty()
    );
    assert!(
        handle
            .load_familiar_serials(vec![5])
            .unwrap()
            .recv_blocking()
            .unwrap()
            .is_empty()
    );
    assert!(!handle.war_item_held(1, id, 77).unwrap().recv_blocking().unwrap());

    let entry = ItemLogEntry {
        time: NOW - 1_000,
        kind: ItemLogKind::Gm,
        item: None,
        related_serial: None,
        from: None,
        to: None,
        zone: 1,
        money: 5,
    };
    handle
        .append_item_log(vec![entry.clone(), entry])
        .unwrap()
        .recv_blocking()
        .unwrap();
    assert_eq!(handle.prune_item_log(NOW, 1).unwrap().recv_blocking().unwrap(), 1);
    assert_eq!(
        handle.prune_item_log(NOW, 10).unwrap().recv_blocking().unwrap(),
        1
    );
    assert_eq!(
        handle
            .prune_social_pending(NOW, 10)
            .unwrap()
            .recv_blocking()
            .unwrap(),
        0
    );

    let instance = WarInstance {
        war: 3,
        state: WarPhase::Open,
        opened: NOW,
        scheduled_end: None,
        closing_started: None,
        next_step: 0,
        winner: None,
        counts: Default::default(),
        owners: Default::default(),
        captures: Default::default(),
        tallies: Default::default(),
        progress: Default::default(),
    };
    handle
        .commit_war(WarCommit {
            world: 1,
            instance: instance.clone(),
            result: None,
            payout: None,
            results_kept: 5,
        })
        .unwrap()
        .recv_blocking()
        .unwrap();
    assert_eq!(
        handle.stored_wars(1).unwrap().recv_blocking().unwrap().instances,
        [instance]
    );
    assert!(!handle.reset_war_month(1, 4).unwrap().recv_blocking().unwrap());
    let castle = crate::castles::Castle {
        id: 1,
        rates: vec![3],
        ..crate::castles::Castle::default()
    };
    handle
        .commit_castle(crate::castles::CastleCommit {
            world: 1,
            castles: vec![castle.clone()],
            ..crate::castles::CastleCommit::default()
        })
        .unwrap()
        .recv_blocking()
        .unwrap();
    assert_eq!(handle.castles(1).unwrap().recv_blocking().unwrap(), [castle]);
    let back = BattleReturn {
        character: id,
        conflict: 8,
        arena_zone: 9,
        origin_zone: 1,
        position: [4.0, 0.0, 4.0],
        heading: 1.0,
    };
    handle
        .store_battle_returns(1, vec![back])
        .unwrap()
        .recv_blocking()
        .unwrap();
    assert_eq!(
        handle.load_battle_returns(1).unwrap().recv_blocking().unwrap(),
        [back]
    );
    handle
        .remove_battle_return(1, id, 8)
        .unwrap()
        .recv_blocking()
        .unwrap();
    assert!(
        handle
            .load_battle_returns(1)
            .unwrap()
            .recv_blocking()
            .unwrap()
            .is_empty()
    );

    let world = |request| handle.world_request(request).unwrap().recv_blocking().unwrap();
    assert!(matches!(
        world(WorldRequest::WriteState("gate".into(), "open".into())),
        WorldResponse::Done
    ));
    assert!(matches!(
        world(WorldRequest::ReadState("gate".into())),
        WorldResponse::State(Some(value)) if value == "open"
    ));
    let mut changes = crate::world::VariableChanges::new();
    changes.insert("round".into(), (None, 2));
    world(WorldRequest::CommitVariables(1, changes));
    assert_eq!(
        handle
            .world_variables(1)
            .unwrap()
            .recv_blocking()
            .unwrap()
            .get("round"),
        Some(&2)
    );
    assert!(matches!(
        handle.world_request(WorldRequest::ReadState(
            "k".repeat(handle.limits().max_kv_key_bytes + 1)
        )),
        Err(EnqueueError::InputTooLarge { .. })
    ));
    assert!(matches!(
        handle.world_request(WorldRequest::Variable(
            crate::world::VariableScope::World(1),
            "v".repeat(33),
            None
        )),
        Err(EnqueueError::InputTooLarge {
            field: "variable",
            ..
        })
    ));

    handle.kv_set("motd", "welcome").unwrap().recv_blocking().unwrap();
    assert_eq!(
        handle.kv_get("motd").unwrap().recv_blocking().unwrap().as_deref(),
        Some("welcome")
    );
    assert!(handle.kv_delete("motd").unwrap().recv_blocking().unwrap());
    assert!(!handle.kv_delete("motd").unwrap().recv_blocking().unwrap());
    let long_key = "k".repeat(handle.limits().max_kv_key_bytes + 1);
    assert!(handle.kv_get(long_key.clone()).is_err());
    assert!(handle.kv_delete(long_key.clone()).is_err());
    assert!(handle.kv_set(long_key, "v").is_err());
    assert!(
        handle
            .kv_set("k", "v".repeat(handle.limits().max_kv_value_bytes + 1))
            .is_err()
    );
    drop(handle);
    worker.join().unwrap();
}

/// ARCH-081 for the world requests (CSS-156, WAR-130): social, clan, moderation, arena, ruler,
/// name-history, bind, fortune and quest requests go through the queue, each ordered by the
/// character it acts for, and answer what the database answers.
#[test]
fn arch_081_world_requests_answer_through_the_storage_task() {
    use crate::{clans, moderation, rulers, social, world};

    let (handle, worker) = handle();
    let account = handle
        .create_account("Citizens", hash("secret"))
        .unwrap()
        .recv_blocking()
        .unwrap()
        .id;
    let id = handle
        .create_character(new_character(account, 0, "Citizen"))
        .unwrap()
        .recv_blocking()
        .unwrap()
        .id;
    handle
        .create_character(new_character(account, 1, "Neighbour"))
        .unwrap()
        .recv_blocking()
        .unwrap();
    let ask = |request| handle.world_request(request).unwrap().recv_blocking().unwrap();

    let changed = ask(WorldRequest::Social(Box::new(social::Request::ContactChange(
        social::ContactChange {
            owner: id,
            world: 1,
            list: social::ContactList::Friends,
            name: "neighbour".into(),
            add: true,
            max: 10,
            cross_nation: true,
            now: NOW,
        },
    ))));
    assert!(matches!(
        changed,
        WorldResponse::Social(social::Response::ContactChanged(contact, _)) if contact.name == "Neighbour"
    ));
    assert!(matches!(
        ask(WorldRequest::Social(Box::new(social::Request::MailboxCount(id)))),
        WorldResponse::Social(social::Response::MailboxCount(status)) if status.letters == 0
    ));
    assert!(matches!(
        ask(WorldRequest::Social(Box::new(social::Request::Expiring(1, NOW)))),
        WorldResponse::Social(social::Response::Mailbox(letters)) if letters.is_empty()
    ));
    assert!(matches!(
        ask(WorldRequest::Clan(Box::new(clans::Request::Pending(id)))),
        WorldResponse::Clan(clans::Response::Pending(entries)) if entries.is_empty()
    ));
    assert!(matches!(
        ask(WorldRequest::Clan(Box::new(clans::Request::LastOnline(id, NOW)))),
        WorldResponse::Clan(clans::Response::Done)
    ));
    assert!(matches!(
        ask(WorldRequest::Clan(Box::new(clans::Request::Load(1)))),
        WorldResponse::Clan(clans::Response::Snapshot { clans, .. }) if clans.is_empty()
    ));
    assert!(matches!(
        ask(WorldRequest::Moderation(moderation::Request {
            world: 1,
            action: moderation::Action::Mutes { now: NOW },
        })),
        WorldResponse::Moderation(moderation::Response::Mutes(rows)) if rows.is_empty()
    ));
    assert!(matches!(
        ask(WorldRequest::Arena(Box::new(crate::arena::Request {
            world: 1,
            action: crate::arena::Action::Recover {
                now: NOW,
                expires: NOW + 60
            },
        }))),
        WorldResponse::Done
    ));
    assert!(matches!(
        ask(WorldRequest::Rulers(rulers::Request::Load(1))),
        WorldResponse::Rulers(snapshot) if snapshot.nations.is_empty()
    ));
    assert!(matches!(
        ask(WorldRequest::NameHistory(1, world::NameSubject::Character(id), 10)),
        WorldResponse::NameHistory(changes) if changes.is_empty()
    ));
    assert!(matches!(
        ask(WorldRequest::SaveBind(id, world::SavedBind { zone: 2, id: 3 })),
        WorldResponse::Done
    ));
    assert!(matches!(
        ask(WorldRequest::RecordFortune {
            character: id,
            time: NOW,
            fortune: 4,
            limit: 1,
        }),
        WorldResponse::FortuneCount(1)
    ));
    assert!(matches!(
        ask(WorldRequest::RecordFortune {
            character: id,
            time: NOW,
            fortune: 5,
            limit: 1,
        }),
        WorldResponse::FortuneLimit
    ));
    assert!(matches!(
        ask(WorldRequest::FortuneCount(
            id,
            NOW.div_euclid(crate::SECS_PER_DAY)
        )),
        WorldResponse::FortuneCount(1)
    ));
    assert!(matches!(ask(WorldRequest::Quests(id)), WorldResponse::Quests(quests) if quests.is_empty()));
    assert!(matches!(
        ask(WorldRequest::Variable(
            world::VariableScope::Character(id),
            "step".into(),
            Some(3)
        )),
        WorldResponse::Variable(_)
    ));
    assert!(matches!(
        ask(WorldRequest::Variable(
            world::VariableScope::Character(id),
            "step".into(),
            None
        )),
        WorldResponse::Variable(Some(3))
    ));
    assert!(
        handle
            .load_familiar_places(9, 1)
            .unwrap()
            .recv_blocking()
            .unwrap()
            .is_empty()
    );
    assert!(
        handle
            .load_service_secret(account, "otp".into())
            .unwrap()
            .recv_blocking()
            .unwrap()
            .is_none()
    );
    drop(handle);
    worker.join().unwrap();
}
