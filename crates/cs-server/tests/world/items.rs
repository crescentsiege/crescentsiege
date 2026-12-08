use super::*;
use crate::network_support::{item_storage_barrier, zone_barrier};
use cs_bot::proto::{
    EntityId, EntityLooks, InventoryReason, InventoryUpdate, ItemCode, ItemDestroy, ItemMove, ItemUse, Pos,
    SpendStatPoint,
};
use cs_storage::{InventorySlot, ItemInstance, ItemPlace, SqliteStorage, Storage};

const PROFILE: &str = r#"
[inventory]
capacity = 1
[stats]
raisable = ['might']
points_stat = 'free_stat_points'
"#;

const AREAS: &str = r#"
[[row]]
id = 0
key = 'worn'
kind = 'worn'
[[row]]
id = 1
key = 'bag'
kind = 'bag'
size = 8
[[row]]
id = 2
key = 'storage'
kind = 'storage'
size = 4
[[row]]
id = 3
key = 'extra'
kind = 'extra'
size = 3
[[row]]
id = 4
key = 'locked'
kind = 'extra'
size = 1
locked_out = true
use = false
destroy = false
"#;

const SLOTS: &str = r#"
[[row]]
id = 0
key = 'right_hand'
role = 'right_hand'
[[row]]
id = 1
key = 'left_hand'
role = 'left_hand'
[[row]]
id = 8
key = 'hidden'
shown = false
[[row]]
id = 9
key = 'back'
role = 'back'
"#;

const ITEMS: &str = r#"
[[row]]
id = 1001
name = 'items.one_hand'
category = 'weapon'
slots = [0, 1]
weight = 3
attack = 7
[[row]]
id = 1002
name = 'items.two_hand'
category = 'weapon'
slots = [0]
blocks = [1, 9]
attack = 10
[[row]]
id = 1003
name = 'items.hidden'
slots = [8]
[[row]]
id = 1004
name = 'items.blocker'
slots = [9]
blocks = [0]
[[row]]
id = 1005
name = 'items.back'
slots = [9]
[[row]]
id = 2001
name = 'items.ration'
stack_max = 8
use_cooldown = 60
cooldown_group = 3
weight = 1
[[row]]
id = 2002
name = 'items.other'
stack_max = 8
use_cooldown = 60
cooldown_group = 3
use_dead = true
[[row]]
id = 2003
name = 'items.sealed'
flags = ['no_destroy']
[[row]]
id = 2004
name = 'items.dead_use'
use_dead = true
stack_max = 8
[[row]]
id = 2005
name = 'items.restricted'
races = [2]
[[row]]
id = 2006
name = 'items.bound'
flags = ['no_store']
[[row]]
id = 2007
name = 'items.separate'
stack_max = 8
flags = ['no_store_merge', 'no_trade']
"#;

const RULES: &str = r#"
return {
    can_move = function(c, item, from, to)
        if item.id == 2003 and to.area == 3 then return 'requirements' end
        return 'ok'
    end,
    can_equip = function(c, item, slot)
        local key = ({ [0]='right_hand', [1]='left_hand', [8]='hidden', [9]='back' })[slot]
        assert(c.equipment[key].id == item.id)
        if item.id == 1002 then
            assert(c.equipment.left_hand == nil and c.equipment.back == nil)
            return slot == 0
        end
        if item.id == 1003 then return slot == 8 end
        if item.id == 1001 then return slot == 0 or slot == 1 end
        if item.id == 1004 or item.id == 1005 then return slot == 9 end
        return false
    end,
    use_item = function(c, item, target)
        if item.id == 2001 or item.id == 2002 or item.id == 2004 then
            return {code='ok', consume=1}
        end
        return {code='unavailable', consume=0}
    end,
    stat_point_cost = function(c, stat, points)
        assert(stat == 'might')
        return points * 2
    end,
}
"#;

#[cfg(feature = "test-hooks")]
#[path = "transfers.rs"]
mod transfers;

#[cfg(feature = "test-hooks")]
#[path = "stalls.rs"]
mod stalls;

#[path = "sale_board.rs"]
mod sale_board;

fn release(values: &'static str, rules: Option<&'static str>) -> super::super::BuiltRelease {
    let mut files = BTreeMap::from([
        ("tables/inventory_areas.toml", AREAS),
        ("tables/equipment_slots.toml", SLOTS),
        ("tables/items.toml", ITEMS),
        (
            "tables/stats.toml",
            "[[row]]\nid=40\nkey='might'\n[[row]]\nid=41\nkey='free_stat_points'",
        ),
        ("profile/rules/regen.luau", super::super::NO_REGEN),
    ]);
    if let Some(rules) = rules {
        files.insert("profile/rules/requests.luau", rules);
    }
    build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("items", values)),
        extra_files: files,
        ..Default::default()
    })
}

fn instance(area: u8, index: u16, serial: u64, item: u32, count: u32) -> InventorySlot {
    InventorySlot {
        place: ItemPlace { area, index },
        item: ItemInstance {
            serial,
            item,
            count,
            durability: 0,
            state: 0,
            expires: None,
            props: Vec::new(),
        },
    }
}

fn seed_items(
    storage: &SqliteStorage,
    account: &str,
    name: &str,
    hp: u32,
    items: Vec<InventorySlot>,
) -> CharId {
    storage
        .create_character(&NewCharacter {
            account_id: storage.get_account_by_name(account).unwrap().unwrap().id,
            world: WORLD,
            slot: 0,
            name: name.to_owned(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: vec![],
            state: CharacterState {
                zone: 1,
                hp,
                position: [6.0, 0.0, 4.0],
                stats: vec![StatValue { id: 40, value: 5 }, StatValue { id: 41, value: 4 }],
                inventory: items.into(),
                ..Default::default()
            },
        })
        .unwrap()
        .id
}

async fn join(server: &Server, tls: BotTls, account: &str, id: CharId) -> (Bot, EntityId) {
    timeout(WAIT, async {
        let mut bot = world_session(server, tls, account).await;
        let start = bot.select_character(id.0).await.unwrap();
        bot.zone_ready(start.zone).await.unwrap();
        (bot, start.entity)
    })
    .await
    .expect("player did not enter the item test zone")
}

fn pos((area, index): (u8, u16)) -> Pos {
    Pos { area, index }
}

#[derive(Default)]
struct Changes {
    inventory: Vec<InventoryUpdate>,
    looks: Option<EntityLooks>,
    stats: Option<cs_bot::proto::SelfStats>,
    storage: Option<cs_bot::proto::StorageOpen>,
}

async fn result(bot: &mut Bot, seq: u16, code: ItemCode) -> Changes {
    timeout(WAIT, async {
        let mut changes = Changes::default();
        loop {
            match bot.recv().await.unwrap() {
                ServerMessage::InventoryUpdate(update) => changes.inventory.push(update),
                ServerMessage::EntityLooks(looks) => changes.looks = Some(looks),
                ServerMessage::SelfStats(stats) => changes.stats = Some(stats),
                ServerMessage::StorageOpen(storage) => changes.storage = Some(storage),
                ServerMessage::ItemResult(result) => {
                    assert_eq!((result.seq, result.code), (seq, code));
                    if code != ItemCode::Ok {
                        assert!(changes.inventory.is_empty());
                    }
                    return changes;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap()
}

fn move_item(bot: &Bot, seq: u16, serial: u64, from: (u8, u16), to: (u8, u16), count: u32) {
    bot.move_item(ItemMove {
        seq,
        from: pos(from),
        to: pos(to),
        serial,
        count,
    })
    .unwrap();
}

fn use_item(bot: &Bot, seq: u16, serial: u64, at: (u8, u16)) {
    bot.use_item(ItemUse {
        seq,
        serial,
        at: pos(at),
        target: None,
        point: None,
        status: None,
    })
    .unwrap();
}

async fn message<T>(bot: &mut Bot, mut pick: impl FnMut(ServerMessage) -> Option<T>) -> T {
    timeout(WAIT, async {
        loop {
            if let Some(value) = pick(bot.recv().await.unwrap()) {
                return value;
            }
        }
    })
    .await
    .unwrap()
}

/// (serial, item, count, from_character, to_character) of one `item_log` row.
type AuditRow = (Option<i64>, Option<i64>, Option<i64>, Option<i64>, Option<i64>);

/// ISV-110: the `item_log` rows of one kind, sorted.
fn audit_rows(path: &std::path::Path, kind: &str) -> Vec<AuditRow> {
    let sql = rusqlite::Connection::open(path).unwrap();
    let mut rows: Vec<_> = sql
        .prepare("SELECT serial, item, count, from_character, to_character FROM item_log WHERE kind = ?1")
        .unwrap()
        .query_map([kind], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    rows.sort();
    rows
}

#[tokio::test]
async fn t_isv_03_move_displacement_splits_merges_and_appearance() {
    let release = release(PROFILE, Some(RULES));
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["mover", "watcher", "newcomer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let mover = seed_items(
        &db,
        "mover",
        "Mover",
        100,
        vec![
            instance(0, 0, 31, 1001, 1),
            instance(0, 1, 32, 1001, 1),
            instance(0, 9, 33, 1005, 1),
            instance(1, 0, 34, 1002, 1),
            instance(1, 1, 35, 1003, 1),
            instance(1, 2, 36, 2001, 8),
            instance(1, 3, 37, 2001, 3),
            instance(1, 4, 38, 1004, 1),
            instance(1, 5, 39, 2003, 1),
            instance(4, 0, 40, 1001, 1),
        ],
    );
    let watcher = seed_items(&db, "watcher", "Watcher", 100, vec![]);
    let newcomer = seed_items(&db, "newcomer", "Newcomer", 100, vec![]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, id) = join(&server, tls.clone(), "mover", mover).await;
    let (mut observer, _) = join(&server, tls.clone(), "watcher", watcher).await;
    move_item(&bot, 1, 34, (1, 0), (0, 0), 0);
    let changes = result(&mut bot, 1, ItemCode::Ok).await;
    assert!(changes.stats.is_some());
    assert_eq!(changes.looks.unwrap().equipment[0].item, 1002);
    let slots = &changes.inventory[0].changes;
    assert_eq!(slots.len(), 6);
    let serial_at = |changes: &[cs_bot::proto::SlotChange], at| {
        changes
            .iter()
            .find(|change| change.pos == pos(at))
            .unwrap()
            .inst
            .as_ref()
            .unwrap()
            .serial
    };
    assert_eq!(serial_at(slots, (1, 0)), 31);
    assert_eq!(serial_at(slots, (1, 6)), 32);
    assert_eq!(serial_at(slots, (1, 7)), 33);
    let looks = message(&mut observer, |message| match message {
        ServerMessage::EntityLooks(looks) => Some(looks),
        _ => None,
    })
    .await;
    assert_eq!((looks.id, looks.equipment.len()), (id, 1));

    move_item(&bot, 2, 35, (1, 1), (0, 8), 0);
    let changes = result(&mut bot, 2, ItemCode::Ok).await;
    assert!(changes.looks.is_none());
    assert!(changes.stats.is_some());
    zone_barrier(
        &mut observer,
        id,
        |message| matches!(message, ServerMessage::EntityLooks(looks) if looks.id == id),
    )
    .await;
    move_item(&bot, 3, 38, (1, 4), (0, 9), 0);
    let changes = result(&mut bot, 3, ItemCode::Ok).await;
    let looks = changes.looks.unwrap();
    assert_eq!(
        looks.equipment.iter().map(|e| e.slot).collect::<Vec<_>>(),
        vec![8, 9]
    );
    let remote = message(&mut observer, |message| match message {
        ServerMessage::EntityLooks(looks) => Some(looks),
        _ => None,
    })
    .await;
    assert_eq!(
        remote
            .equipment
            .iter()
            .map(|entry| entry.slot)
            .collect::<Vec<_>>(),
        vec![9]
    );

    let entry = timeout(WAIT, async {
        let mut arrived = world_session(&server, tls, "newcomer").await;
        let start = arrived.select_character(newcomer.0).await.unwrap();
        arrived.zone_ready(start.zone).await.unwrap()
    })
    .await
    .expect("newcomer did not enter the item test zone");
    assert_eq!(
        entry.entities.iter().find(|e| e.id == id).unwrap().equipment,
        remote.equipment
    );

    move_item(&bot, 4, 38, (0, 9), (1, 0), 0);
    result(&mut bot, 4, ItemCode::NoSpace).await;
    move_item(&bot, 5, 38, (0, 9), (3, 0), 0);
    result(&mut bot, 5, ItemCode::Ok).await;
    move_item(&bot, 6, 32, (1, 6), (0, 0), 0);
    result(&mut bot, 6, ItemCode::Ok).await;
    move_item(&bot, 7, 32, (0, 0), (0, 1), 0);
    result(&mut bot, 7, ItemCode::Ok).await;
    move_item(&bot, 8, 31, (1, 0), (0, 0), 0);
    result(&mut bot, 8, ItemCode::Ok).await;
    move_item(&bot, 9, 31, (0, 0), (0, 1), 0);
    result(&mut bot, 9, ItemCode::Ok).await;

    item_storage_barrier(&server).await;
    move_item(&bot, 10, 36, (1, 2), (1, 1), 2);
    let split = result(&mut bot, 10, ItemCode::Ok).await;
    let new_serial = serial_at(&split.inventory[0].changes, (1, 1));
    assert_ne!(new_serial, 36);
    assert_eq!(new_serial >> 48, u64::from(WORLD));
    move_item(&bot, 11, 37, (1, 3), (1, 2), 0);
    let merged = result(&mut bot, 11, ItemCode::Ok).await;
    let target = &merged.inventory[0].changes[0].inst.as_ref().unwrap();
    let rest = &merged.inventory[0].changes[1].inst.as_ref().unwrap();
    assert_eq!(
        (target.serial, target.count, rest.serial, rest.count),
        (36, 8, 37, 1)
    );

    for (seq, serial, from, to, count, code) in [
        (12, 37, (1, 3), (1, 3), 2, ItemCode::Stale),
        (13, 40, (4, 0), (1, 0), 0, ItemCode::NotAllowed),
        (14, 37, (1, 3), (2, 0), 0, ItemCode::WrongState),
        (15, 39, (1, 5), (3, 2), 0, ItemCode::Requirements),
        (16, 32, (0, 0), (0, 2), 0, ItemCode::Stale),
    ] {
        move_item(&bot, seq, serial, from, to, count);
        result(&mut bot, seq, code).await;
    }
    move_item(&bot, 17, 37, (1, 3), (1, 3), 0);
    assert!(result(&mut bot, 17, ItemCode::Ok).await.inventory.is_empty());

    move_item(&bot, 18, 32, (0, 0), (1, 0), 0);
    result(&mut bot, 18, ItemCode::Ok).await;
    move_item(&bot, 19, 31, (0, 1), (1, 0), 0);
    let swap = result(&mut bot, 19, ItemCode::Ok).await;
    assert_eq!(serial_at(&swap.inventory[0].changes, (1, 0)), 31);
    assert_eq!(serial_at(&swap.inventory[0].changes, (0, 1)), 32);

    // A later response is an ordering barrier for any duplicate sequenced replies.
    bot.request_inventory().unwrap();
    let snapshot = message(&mut bot, |message| match message {
        ServerMessage::Inventory(snapshot) => Some(snapshot),
        ServerMessage::ItemResult(reply) => panic!("unexpected second reply {reply:?}"),
        _ => None,
    })
    .await;
    assert_eq!(snapshot.capacity, 1);
    assert!(snapshot.weight > snapshot.capacity);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_isv_03_merge_switch_and_atomic_multi_displacement() {
    let release = release("[inventory]\nmerge_on_move=false", None);
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["packer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let mut items = vec![
        instance(0, 1, 30, 1001, 1),
        instance(0, 9, 31, 1005, 1),
        instance(1, 0, 32, 1002, 1),
        instance(1, 1, 33, 2001, 3),
        instance(1, 2, 34, 2001, 2),
        instance(3, 0, 35, 2001, 3),
    ];
    items.extend((3..8).map(|index| instance(1, index, 100 + u64::from(index), 2003, 1)));
    items.push(instance(4, 0, 250, 2003, 1));
    items.extend((1..3).map(|index| instance(3, index, 200 + u64::from(index), 2003, 1)));
    let id = seed_items(&db, "packer", "Packer", 100, items);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, _) = join(&server, tls, "packer", id).await;
    move_item(&bot, 1, 32, (1, 0), (0, 0), 0);
    result(&mut bot, 1, ItemCode::NoSpace).await;
    move_item(&bot, 2, 33, (1, 1), (1, 2), 1);
    result(&mut bot, 2, ItemCode::NotAllowed).await;
    move_item(&bot, 3, 33, (1, 1), (1, 2), 0);
    let changes = result(&mut bot, 3, ItemCode::Ok).await;
    assert_eq!(changes.inventory[0].changes[1].inst.as_ref().unwrap().serial, 33);
    move_item(&bot, 4, 33, (1, 2), (3, 0), 2);
    let changes = result(&mut bot, 4, ItemCode::Ok).await;
    let merged = changes.inventory[0].changes[1].inst.as_ref().unwrap();
    assert_eq!((merged.serial, merged.count), (35, 5));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_isv_05_and_msg_004_destroy_use_cooldown_and_dead_requests() {
    let release = release(PROFILE, Some(RULES));
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["alive", "dead"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let setup = || {
        vec![
            instance(1, 0, 61, 2001, 2),
            instance(1, 1, 62, 2002, 2),
            instance(1, 2, 63, 2003, 1),
            instance(1, 3, 64, 1001, 1),
            instance(1, 4, 65, 2004, 1),
            instance(1, 5, 66, 2005, 1),
            instance(4, 0, 67, 2001, 2),
        ]
    };
    let living = seed_items(&db, "alive", "Living", 100, setup());
    let account = db.get_account_by_name("alive").unwrap().unwrap();
    db.set_gm_level(account.id, cs_storage::GmLevel::GameMaster)
        .unwrap();
    let dead = seed_items(
        &db,
        "dead",
        "Fallen",
        0,
        setup()
            .into_iter()
            .map(|mut slot| {
                slot.item.serial += 100;
                slot
            })
            .collect(),
    );
    drop(db);
    let path = config.storage.path.clone();
    let server = Server::start(config).await.unwrap();
    let (mut alive, _) = join(&server, tls.clone(), "alive", living).await;
    let (mut fallen, _) = join(&server, tls, "dead", dead).await;
    let destroy = |bot: &Bot, seq, at, serial, count| {
        bot.destroy_item(ItemDestroy {
            seq,
            at: pos(at),
            serial,
            count,
        })
        .unwrap()
    };

    use_item(&alive, 1, 61, (1, 0));
    let used = result(&mut alive, 1, ItemCode::Ok).await;
    assert_eq!(used.inventory[0].reason, InventoryReason::Use);
    assert_eq!(used.inventory[0].changes[0].inst.as_ref().unwrap().count, 1);
    use_item(&alive, 2, 62, (1, 1));
    result(&mut alive, 2, ItemCode::Cooldown).await;
    use_item(&alive, 3, 65, (1, 4));
    assert!(
        result(&mut alive, 3, ItemCode::Ok).await.inventory[0].changes[0]
            .inst
            .is_none()
    );
    use_item(&alive, 4, 67, (4, 0));
    result(&mut alive, 4, ItemCode::NotAllowed).await;
    use_item(&alive, 5, 64, (1, 3));
    result(&mut alive, 5, ItemCode::Unavailable).await;
    use_item(&alive, 6, 66, (1, 5));
    result(&mut alive, 6, ItemCode::Requirements).await;
    destroy(&alive, 7, (1, 2), 63, 2);
    result(&mut alive, 7, ItemCode::Stale).await;
    destroy(&alive, 8, (1, 2), 63, 0);
    result(&mut alive, 8, ItemCode::NotAllowed).await;
    destroy(&alive, 9, (4, 0), 67, 0);
    result(&mut alive, 9, ItemCode::NotAllowed).await;
    move_item(&alive, 10, 64, (1, 3), (0, 0), 0);
    result(&mut alive, 10, ItemCode::Ok).await;
    destroy(&alive, 11, (0, 0), 64, 0);
    let destroyed = result(&mut alive, 11, ItemCode::Ok).await;
    assert_eq!(destroyed.inventory[0].reason, InventoryReason::Destroy);
    assert!(destroyed.stats.is_some());
    assert!(destroyed.looks.unwrap().equipment.is_empty());

    use_item(&fallen, 12, 161, (1, 0));
    result(&mut fallen, 12, ItemCode::Dead).await;
    use_item(&fallen, 13, 162, (1, 1));
    result(&mut fallen, 13, ItemCode::Ok).await;
    use_item(&fallen, 14, 162, (1, 1));
    result(&mut fallen, 14, ItemCode::Cooldown).await;
    move_item(&fallen, 15, 164, (1, 3), (0, 0), 0);
    result(&mut fallen, 15, ItemCode::Dead).await;
    move_item(&fallen, 16, 164, (1, 3), (3, 0), 0);
    result(&mut fallen, 16, ItemCode::Ok).await;
    destroy(&fallen, 17, (3, 0), 164, 99);
    result(&mut fallen, 17, ItemCode::Dead).await;
    destroy(&fallen, 18, (3, 0), 999, 0);
    result(&mut fallen, 18, ItemCode::Stale).await;
    fallen
        .spend_stat_point(SpendStatPoint {
            seq: 19,
            stat: 40,
            points: 1,
        })
        .unwrap();
    result(&mut fallen, 19, ItemCode::Dead).await;
    fallen.request_inventory().unwrap();
    message(&mut fallen, |message| match message {
        ServerMessage::Inventory(inventory) => Some(inventory),
        _ => None,
    })
    .await;
    alive.gm_command("zone 2").unwrap();
    let zone = message(&mut alive, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change.zone),
        _ => None,
    })
    .await;
    assert_eq!(zone, 2);
    timeout(WAIT, alive.zone_ready(zone)).await.unwrap().unwrap();
    use_item(&alive, 20, 62, (1, 1));
    result(&mut alive, 20, ItemCode::Cooldown).await;
    server.shutdown().await.unwrap();

    // ISV-110: each accepted use and destroy is logged once; refusals log nothing.
    let (alive, fallen) = (
        Some(i64::try_from(living.0).unwrap()),
        Some(i64::try_from(dead.0).unwrap()),
    );
    assert_eq!(
        audit_rows(&path, "use"),
        [
            (Some(61), Some(2001), Some(1), alive, None),
            (Some(65), Some(2004), Some(1), alive, None),
            (Some(162), Some(2002), Some(1), fallen, None),
        ]
    );
    assert_eq!(
        audit_rows(&path, "destroy"),
        [(Some(64), Some(1001), Some(1), alive, None)]
    );
}

#[tokio::test]
async fn t_isv_15_stat_point_cost_and_neutral_empty_defaults() {
    let release = release(PROFILE, Some(RULES));
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["spender"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = seed_items(&db, "spender", "Spender", 100, Vec::new());
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, _) = join(&server, tls, "spender", id).await;
    for (seq, stat, points, code) in [
        (1, 41, 1, ItemCode::NotAllowed),
        (2, 40, 3, ItemCode::NotAllowed),
        (3, 40, 2, ItemCode::Ok),
        (4, 40, 1, ItemCode::NotAllowed),
    ] {
        bot.spend_stat_point(SpendStatPoint { seq, stat, points })
            .unwrap();
        let changes = result(&mut bot, seq, code).await;
        if code == ItemCode::Ok {
            let stats = changes.stats.unwrap().stats;
            assert_eq!(stats.iter().find(|s| s.id == 40).unwrap().value, 7);
            assert_eq!(stats.iter().find(|s| s.id == 41).unwrap().value, 0);
        }
    }
    server.shutdown().await.unwrap();

    let release = build_synthetic_release(ReleaseOverrides::default());
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["empty"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = seed_items(&db, "empty", "Empty", 100, Vec::new());
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, _) = join(&server, tls, "empty", id).await;
    bot.spend_stat_point(SpendStatPoint {
        seq: 1,
        stat: 40,
        points: 1,
    })
    .unwrap();
    result(&mut bot, 1, ItemCode::NotAllowed).await;
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_isv_04_and_05_event_grants_and_atomic_consumption() {
    let release = release(PROFILE, None);
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["holder"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = seed_items(
        &db,
        "holder",
        "Holder",
        100,
        vec![
            instance(0, 0, 301, 1001, 1),
            instance(1, 0, 302, 1001, 1),
            instance(3, 0, 303, 1001, 1),
        ],
    );
    drop(db);
    let path = config.storage.path.clone();
    let server = Server::start(config).await.unwrap();
    let (mut bot, _) = join(&server, tls, "holder", id).await;
    assert!(server.has_items_for_test(WORLD, 1, id, 1001, 3).await);
    assert!(!server.has_items_for_test(WORLD, 1, id, 1001, 4).await);
    assert_eq!(
        server.consume_items_for_test(WORLD, 1, id, 1001, 4, true).await,
        ItemCode::Unavailable
    );
    assert!(server.has_items_for_test(WORLD, 1, id, 1001, 3).await);
    assert_eq!(
        server.consume_items_for_test(WORLD, 1, id, 1001, 2, true).await,
        ItemCode::Ok
    );
    let update = timeout(WAIT, bot.inventory_update()).await.unwrap().unwrap();
    assert_eq!(update.reason, InventoryReason::Skill);
    assert_eq!(
        update
            .changes
            .iter()
            .map(|change| change.pos.clone())
            .collect::<Vec<_>>(),
        vec![pos((1, 0)), pos((3, 0))]
    );
    assert_eq!(
        server.consume_items_for_test(WORLD, 1, id, 1001, 1, false).await,
        ItemCode::Ok
    );
    let update = message(&mut bot, |message| match message {
        ServerMessage::InventoryUpdate(update) => Some(update),
        _ => None,
    })
    .await;
    assert_eq!(update.reason, InventoryReason::Script);
    assert_eq!(update.changes[0].pos, pos((0, 0)));
    item_storage_barrier(&server).await;
    let give = |count, checked| server.put_items_for_test(WORLD, 1, id, 2001, count, checked);
    assert_eq!(give(2, true).await, ItemCode::TooHeavy);
    assert_eq!(give(2, false).await, ItemCode::Ok);
    let update = message(&mut bot, |message| match message {
        ServerMessage::InventoryUpdate(update) => Some(update),
        _ => None,
    })
    .await;
    assert_eq!(update.weight.unwrap().weight, 2);
    assert_eq!(give(1000, false).await, ItemCode::NoSpace);
    assert!(!server.has_items_for_test(WORLD, 1, id, 2001, 3).await);
    server.shutdown().await.unwrap();

    // ISV-110: the checked consumption logs `skill`, the unchecked one and the grant log `script`, each
    // once; the refused consumption and the refused grants log nothing. Character creation logs its
    // starting items as `script` too.
    let holder = Some(i64::try_from(id.0).unwrap());
    assert_eq!(
        audit_rows(&path, "skill"),
        [
            (Some(302), Some(1001), Some(1), holder, None),
            (Some(303), Some(1001), Some(1), holder, None),
        ]
    );
    let script = audit_rows(&path, "script");
    let granted = script
        .iter()
        .find(|row| row.1 == Some(2001))
        .and_then(|row| row.0)
        .unwrap();
    assert_eq!(u64::try_from(granted).unwrap() >> 48, u64::from(WORLD));
    let mut expected = vec![
        (Some(301), Some(1001), Some(1), None, holder),
        (Some(301), Some(1001), Some(1), holder, None),
        (Some(302), Some(1001), Some(1), None, holder),
        (Some(303), Some(1001), Some(1), None, holder),
        (Some(granted), Some(2001), Some(2), None, holder),
    ];
    expected.sort();
    assert_eq!(script, expected);
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_isv_06_scripted_strike_wear_thresholds_break_and_stats() {
    use cs_server::server::{CombatTestCommand, CombatTestReply};

    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("items", "durability_notify_step=20\ndurability_look_bands=[47]")),
        extra_files: BTreeMap::from([
            ("tables/equipment_slots.toml", SLOTS),
            (
                "tables/items.toml",
                r#"
[[row]]
id=1001
name='items.wear_weapon'
category='weapon'
slots=[0]
durability_max=100
[[row]]
id=1002
name='items.wear_shield'
category='shield'
slots=[1]
durability_max=100
flags=['break_at_zero']
"#,
            ),
            (
                "tables/npc_templates.toml",
                include_str!("../zone/combat_npcs.toml"),
            ),
            ("tables/npc_combat.toml", include_str!("../zone/combat_rows.toml")),
            (
                "zones/synthetic.cszsrv",
                include_str!("../zone/combat_spawns.toml"),
            ),
            (
                "profile/rules/wear.luau",
                r#"
return {
    hit_chance = function() return 'normal' end,
    damage = function()
        return {hp=5, mp=0, attacker_hp=0, attacker_mp=0, stun=0, defence_wear_amount=15}
    end,
    wear_amount = function(event, c, item, amount)
        if event == 'attack' then
            assert(amount == 5 and item.id == 1001 and item.durability == c.equipment.right_hand.durability)
            return 8
        end
        assert(event == 'defence' and amount == 15 and item.id == 1002)
        return 30
    end,
    derive_stats = function(c)
        local weapon = c.equipment.right_hand
        return {hp_max = weapon and (100 + weapon.durability) or 100, mp_max=20,
            attack_interval=1, attack_reach=2, values={}}
    end,
}
"#,
            ),
        ]),
        ..Default::default()
    });
    let (_work, _, mut config, tls) = fixture(&release);
    let storage_path = config.storage.path.clone();
    config.manual_zone_ticks_for_test = true;
    seed(&config, &["wearer", "observer"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let mut weapon = instance(0, 0, 51, 1001, 1);
    weapon.item.durability = 63;
    let mut shield = instance(0, 1, 52, 1002, 1);
    shield.item.durability = 54;
    let wearer = seed_items(&db, "wearer", "Wearer", 100, vec![weapon, shield]);
    let observer = seed_items(&db, "observer", "Observer", 100, Vec::new());
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, player) = join(&server, tls.clone(), "wearer", wearer).await;
    let (mut spectator, entry) = timeout(WAIT, async {
        let mut spectator = world_session(&server, tls, "observer").await;
        let start = spectator.select_character(observer.0).await.unwrap();
        let entry = spectator.zone_ready(start.zone).await.unwrap();
        (spectator, entry)
    })
    .await
    .expect("spectator did not enter the wear test zone");
    let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
    let initial = entry.entities.iter().find(|entity| entity.id == player).unwrap();
    assert_eq!(initial.wear.as_ref().unwrap()[0].percent, 63);

    let strike = async |attacker, target| {
        assert!(matches!(
            timeout(
                WAIT,
                server.test_combat(WORLD, 1, CombatTestCommand::Strike { attacker, target })
            )
            .await
            .expect("zone did not process the strike"),
            Some(CombatTestReply::Applied)
        ));
    };
    let wear = |update: InventoryUpdate, place, durability| {
        assert_eq!(update.reason, InventoryReason::Wear);
        assert_eq!(update.changes[0].pos, pos(place));
        assert_eq!(
            update.changes[0].inst.as_ref().map(|item| item.durability),
            durability
        );
        update.notice
    };
    strike(player, npc).await;
    let update = message(&mut bot, |message| match message {
        ServerMessage::InventoryUpdate(update) => Some(update),
        _ => None,
    })
    .await;
    assert!(wear(update, (0, 0), Some(55)).is_none());
    strike(player, npc).await;
    // 55 -> 47 reaches a look band but stays in the same 20-percent notification step.
    let looks = message(&mut spectator, |message| match message {
        ServerMessage::EntityLooks(looks) => Some(looks),
        _ => None,
    })
    .await;
    assert_eq!(looks.id, player);
    assert_eq!(looks.wear.unwrap()[0].percent, 47);
    let looks = message(&mut bot, |message| match message {
        ServerMessage::EntityLooks(looks) => Some(looks),
        ServerMessage::InventoryUpdate(update) => {
            panic!("unexpected wear update below notify step {update:?}")
        }
        _ => None,
    })
    .await;
    assert_eq!(looks.wear.unwrap()[0].percent, 47);

    strike(npc, player).await;
    let update = message(&mut bot, |message| match message {
        ServerMessage::InventoryUpdate(update) => Some(update),
        _ => None,
    })
    .await;
    assert!(wear(update, (0, 1), Some(24)).is_none());
    strike(npc, player).await;
    let update = message(&mut bot, |message| match message {
        ServerMessage::InventoryUpdate(update) => Some(update),
        _ => None,
    })
    .await;
    assert_eq!(wear(update, (0, 1), None).unwrap().text, "items.broken");

    for _ in 0..6 {
        strike(player, npc).await;
    }
    let mut last_max = None;
    let notice = message(&mut bot, |message| match message {
        ServerMessage::SelfStats(stats) => {
            last_max = Some(stats.hp_max);
            None
        }
        ServerMessage::InventoryUpdate(update) if update.notice.is_some() => Some(update),
        _ => None,
    })
    .await;
    assert_eq!(wear(notice, (0, 0), Some(0)).unwrap().text, "items.worn_out");
    assert_eq!(last_max, Some(100));
    server.shutdown().await.unwrap();

    let saved = SqliteStorage::open_default(&storage_path)
        .unwrap()
        .load_character(wearer)
        .unwrap()
        .unwrap();
    assert_eq!(saved.state.inventory.len(), 1);
    assert_eq!(saved.state.inventory[0].item.durability, 0);
    let db = rusqlite::Connection::open(storage_path).unwrap();
    let breaks: i64 = db
        .query_row(
            "SELECT count(*) FROM item_log WHERE kind = 'wear_break'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(breaks, 1);
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_isv_04_open_storage_move_checks_weight_and_commits_before_reply() {
    let release = release(PROFILE, None);
    let (_work, _, mut config, tls) = fixture(&release);
    // This fixture installs storage directly with a stand-in NPC id.
    config.manual_zone_ticks_for_test = true;
    let storage_path = config.storage.path.clone();
    seed(&config, &["keeper"]);
    let db = SqliteStorage::open_default(&storage_path).unwrap();
    let owner =
        cs_storage::StorageOwner::Account(WORLD, db.get_account_by_name("keeper").unwrap().unwrap().id);
    let id = seed_items(
        &db,
        "keeper",
        "Keeper",
        100,
        vec![
            instance(1, 0, 601, 1001, 1),
            instance(1, 1, 602, 2001, 2),
            instance(1, 2, 603, 2006, 1),
        ],
    );
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, entity) = join(&server, tls, "keeper", id).await;
    assert_eq!(
        server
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
    move_item(&bot, 1, 603, (1, 2), (2, 0), 0);
    result(&mut bot, 1, ItemCode::NotAllowed).await;
    move_item(&bot, 2, 601, (1, 0), (2, 0), 0);
    let stored = result(&mut bot, 2, ItemCode::Ok).await;
    assert_eq!(stored.inventory[0].weight.as_ref().unwrap().weight, 2);
    assert_eq!(stored.storage.unwrap().slots[0].inst.serial, 601);
    let db = SqliteStorage::open_default(&storage_path).unwrap();
    assert_eq!(db.load_item_storage(owner, 2).unwrap().slots[0].item.serial, 601);
    drop(db);

    item_storage_barrier(&server).await;
    move_item(&bot, 3, 602, (1, 1), (2, 1), 1);
    let stored = result(&mut bot, 3, ItemCode::Ok).await;
    let split = stored.storage.unwrap().slots[1].inst.serial;
    assert_ne!(split, 602);
    move_item(&bot, 4, split, (2, 1), (1, 3), 0);
    result(&mut bot, 4, ItemCode::TooHeavy).await;
    bot.destroy_item(ItemDestroy {
        seq: 5,
        at: pos((1, 1)),
        serial: 602,
        count: 0,
    })
    .unwrap();
    result(&mut bot, 5, ItemCode::Ok).await;
    move_item(&bot, 6, split, (2, 1), (1, 3), 0);
    let withdrawn = result(&mut bot, 6, ItemCode::Ok).await;
    assert_eq!(withdrawn.inventory[0].weight.as_ref().unwrap().weight, 1);
    assert_eq!(
        withdrawn.inventory[0].changes[0].inst.as_ref().unwrap().serial,
        split
    );
    assert_eq!(withdrawn.storage.unwrap().slots.len(), 1);
    server.shutdown().await.unwrap();

    let db = rusqlite::Connection::open(storage_path).unwrap();
    for (kind, expected) in [("store", 2), ("withdraw", 1)] {
        let count: i64 = db
            .query_row("SELECT count(*) FROM item_log WHERE kind = ?1", [kind], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, expected, "{kind}");
    }
}

/// ISV-110: the server deletes `item_log` rows older than `items.log_days` at its first maintenance pass and
/// again each day, and keeps younger rows. Driven by Tokio's paused clock, never by waiting.
#[tokio::test]
async fn t_isv_110_item_log_rows_older_than_log_days_are_deleted_daily() {
    use cs_storage::{ItemLogEntry, ItemLogKind, ItemParty, SECS_PER_DAY};

    const RETENTION: &str = "log_days = 30\n[inventory]\ncapacity = 1\n";
    let release = release(RETENTION, None);
    let (_work, _, config, tls) = fixture(&release);
    let storage_path = config.storage.path.clone();
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap();
    let row = |age_days: i64, money: u64| ItemLogEntry {
        time: now - age_days * SECS_PER_DAY,
        kind: ItemLogKind::Gm,
        item: None,
        related_serial: None,
        from: None,
        to: Some(ItemParty::Npc(1)),
        zone: 1,
        money,
    };
    let db = SqliteStorage::open_default(&storage_path).unwrap();
    db.append_item_log(&[row(31, 1), row(29, 2), row(400, 3)])
        .unwrap();
    drop(db);
    let sql = rusqlite::Connection::open(&storage_path).unwrap();
    let kept = || -> Vec<i64> {
        sql.prepare("SELECT money FROM item_log ORDER BY money")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    // Each prune is a storage-queue write; poll the file without advancing the paused clock.
    let wait_for = async |expected: &[i64]| {
        let deadline = std::time::Instant::now() + WAIT;
        while kept() != expected {
            assert!(
                std::time::Instant::now() < deadline,
                "item log kept {:?}, expected {expected:?}",
                kept()
            );
            tokio::task::yield_now().await;
        }
    };
    let server = Server::start(config).await.unwrap();
    // A served Hello shows the maintenance loop has run, so its first pass is due 60 s from now.
    drop(begin(server.login_addr().unwrap(), tls).await);
    crate::network_support::with_paused_time(async {
        assert_eq!(kept(), [1, 2, 3]);
        tokio::time::advance(Duration::from_secs(61)).await;
        wait_for(&[2]).await;

        server
            .storage()
            .append_item_log(vec![row(45, 4)])
            .unwrap()
            .await
            .unwrap();
        // Later maintenance passes within the day leave it: the queue is ordered, so the barrier read
        // follows any prune those passes would have queued.
        tokio::time::advance(Duration::from_secs(120)).await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        item_storage_barrier(&server).await;
        assert_eq!(kept(), [2, 4]);
        tokio::time::advance(Duration::from_secs(SECS_PER_DAY.unsigned_abs())).await;
        wait_for(&[2]).await;
    })
    .await;
    server.shutdown().await.unwrap();
}

/// ISV-018: an ordinary carried stack that expires while online is removed by the 60 s sweep, with
/// `InventoryUpdate { reason: expire }`, the `items.expired` notice naming the item, and one `expire` row.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_isv_018_online_sweep_expires_a_carried_stack_with_notice_and_one_audit_row() {
    use cs_server::server::CombatTestCommand;

    let release = release(PROFILE, Some(RULES));
    let (_work, _, mut config, tls) = fixture(&release);
    config.manual_zone_ticks_for_test = true;
    let hz = u64::from(config.worlds[0].tick_rate_hz);
    let storage_path = config.storage.path.clone();
    seed(&config, &["keeper"]);
    let db = SqliteStorage::open_default(&storage_path).unwrap();
    // Far enough ahead that entry never removes it; the item expiry test clock carries it past.
    let expires = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3_600;
    let mut timed = instance(1, 0, 71, 2001, 3);
    timed.item.expires = Some(expires);
    let id = seed_items(
        &db,
        "keeper",
        "Keeper",
        100,
        vec![timed, instance(1, 1, 72, 2001, 2)],
    );
    drop(db);
    let server = Server::start(config).await.unwrap();
    let expires_at = i64::try_from(expires).unwrap();
    server.set_item_expiry_time_for_test(expires_at - 1);
    let (mut bot, entity) = join(&server, tls, "keeper", id).await;
    let test = async |command| {
        timeout(WAIT, server.test_combat(WORLD, 1, command))
            .await
            .expect("zone did not process the expiry test command")
            .unwrap()
    };

    // The first check is 60 s of zone ticks after entry; each step covers at least one check.
    let sweep = async || {
        for _ in 0..2 {
            test(CombatTestCommand::AdvanceTicks(hz * 65)).await;
        }
    };
    // A sweep before the expiry removes nothing.
    sweep().await;
    zone_barrier(&mut bot, entity, |message| {
        matches!(message, ServerMessage::InventoryUpdate(_))
    })
    .await;

    server.set_item_expiry_time_for_test(expires_at + 1);
    // Two more sweeps: the first removes the stack, the second finds nothing left to log.
    sweep().await;
    let update = message(&mut bot, |message| match message {
        ServerMessage::InventoryUpdate(update) => Some(update),
        _ => None,
    })
    .await;
    assert_eq!(update.reason, InventoryReason::Expire);
    assert_eq!(update.changes.len(), 1);
    assert_eq!(update.changes[0].pos, pos((1, 0)));
    assert!(update.changes[0].inst.is_none());
    let notice = update.notice.unwrap();
    assert_eq!(
        (notice.text.as_str(), notice.args),
        ("items.expired", vec!["items.ration".to_owned()])
    );
    sweep().await;
    zone_barrier(&mut bot, entity, |message| {
        matches!(message, ServerMessage::InventoryUpdate(_))
    })
    .await;
    bot.request_inventory().unwrap();
    let snapshot = message(&mut bot, |message| match message {
        ServerMessage::Inventory(snapshot) => Some(snapshot),
        _ => None,
    })
    .await;
    let serials: Vec<_> = snapshot.slots.iter().map(|slot| slot.inst.serial).collect();
    assert_eq!(serials, [72]);
    item_storage_barrier(&server).await;
    server.shutdown().await.unwrap();

    let sql = rusqlite::Connection::open(&storage_path).unwrap();
    let rows: Vec<(i64, i64, i64, i64)> = sql
        .prepare("SELECT serial, item, count, from_character FROM item_log WHERE kind = 'expire'")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows, [(71, 2001, 3, i64::try_from(id.0).unwrap())]);
    let saved = SqliteStorage::open_default(&storage_path)
        .unwrap()
        .load_character(id)
        .unwrap()
        .unwrap();
    assert!(saved.state.inventory.iter().all(|slot| slot.item.serial != 71));
}

#[path = "shops.rs"]
mod shops;
