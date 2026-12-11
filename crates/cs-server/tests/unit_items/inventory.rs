//! ISV-013, ISV-016, ISV-018, ISV-030 to ISV-036, ISV-040, ISV-041: duplicate serials, item
//! states, expiry, the item requests of one character, script grants and takes, and wear.

use cs_bot::LeaveAnswer;
use cs_bot::proto::{InventoryReason, ItemDestroy, ItemDrop, ItemUse, SlotChange, TradeOffer, TradePhase};
use cs_storage::{ItemHoldings, ItemTransfer, StorageOwner};

use super::*;

const PROFILE: &str = "[inventory]\ncapacity = 1\n";

pub(super) const AREAS: &str = r#"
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

pub(super) const SLOTS: &str = r#"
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

pub(super) const ITEMS: &str = r#"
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
}
"#;

/// The item tables of this module with `values` as `profile/items.toml` and, when given, `rules`.
fn files<'a>(values: &'a str, rules: Option<&'a str>, manifest: &'a str) -> Vec<(&'a str, &'a str)> {
    let mut files = vec![
        ("profile/profile.toml", manifest),
        ("profile/items.toml", values),
        ("tables/inventory_areas.toml", AREAS),
        ("tables/equipment_slots.toml", SLOTS),
        ("tables/items.toml", ITEMS),
        ("profile/rules/regen.luau", NO_REGEN),
    ];
    if let Some(rules) = rules {
        files.push(("profile/rules/requests.luau", rules));
    }
    files
}

fn serial_at(changes: &[SlotChange], at: (u8, u16)) -> u64 {
    changes
        .iter()
        .find(|change| change.pos == pos(at))
        .unwrap()
        .inst
        .as_ref()
        .unwrap()
        .serial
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

fn destroy(bot: &Bot, seq: u16, at: (u8, u16), serial: u64, count: u32) {
    bot.destroy_item(ItemDestroy {
        seq,
        at: pos(at),
        serial,
        count,
    })
    .unwrap();
}

/// ISV-013: a character whose item carries a serial already loaded in the world (here by its
/// account's storage; the database's unique serial index keeps two characters' places apart)
/// still enters with it, and with `inventory.duplicate_state` that later copy gets that state;
/// the stored copy and the character's other items keep theirs. Without the key (0) the later
/// copy keeps its state too.
#[tokio::test]
async fn isv_013_duplicate_serial_at_entry_gets_the_duplicate_state() {
    let _timed = Timed::start("duplicate_serial");
    let manifest = manifest(&["looks", "items"]);
    for (values, marked) in [("[inventory]\nduplicate_state = 7\n", 7), ("", 3)] {
        let world = World::start(&files(values, None, &manifest)).await;
        let account = world.account("Later", GmLevel::Player).await;
        let owner = StorageOwner::Account(WORLD, account);
        let later = world
            .character(
                account,
                Seed::new(
                    "Later",
                    vec![
                        with_state(instance(1, 0, 77, 2001, 1), 3),
                        instance(1, 1, 78, 2001, 2),
                    ],
                ),
            )
            .await;
        // The storage's own transfer writer puts a copy of serial 77 in the account's storage.
        let saved = world.saved(later).await;
        world
            .storage()
            .commit_item_transfer(ItemTransfer {
                characters: vec![(
                    later,
                    ItemHoldings {
                        slots: saved.inventory.to_vec(),
                        money: saved.money,
                        revision: saved.item_revision,
                    },
                )],
                storage: Some((
                    owner,
                    ItemHoldings {
                        slots: vec![with_state(instance(2, 0, 77, 2001, 1), 3)],
                        money: 0,
                        revision: 0,
                    },
                )),
                log: vec![],
                quests: Default::default(),
            })
            .unwrap()
            .await
            .unwrap();
        let (_bot, _, entry) = world.join("Later", later).await;
        let states: Vec<(u64, u8)> = entry
            .inventory
            .as_ref()
            .unwrap()
            .slots
            .iter()
            .map(|slot| (slot.inst.serial, slot.inst.state))
            .collect();
        assert_eq!(states, [(77, marked), (78, 0)], "{values}");
        let stored = world
            .storage()
            .load_item_storage(owner, 2)
            .unwrap()
            .await
            .unwrap();
        let stored: Vec<(u64, u8)> = stored
            .slots
            .iter()
            .map(|slot| (slot.item.serial, slot.item.state))
            .collect();
        assert_eq!(stored, [(77, 3)], "{values}");
        world.end().await;
    }
}

/// ISV-031 steps 1 to 5 and 7, ISV-090: equipping displaces the blocked and blocking items by
/// the free-place rule, unequip and worn-to-worn moves check `can_equip`, a split gets a new
/// serial, a merge keeps the target's, and each refusal answers its code and changes nothing.
#[tokio::test]
async fn isv_031_moves_equip_displace_split_merge_and_refuse_by_code() {
    let _timed = Timed::start("moves");
    let manifest = manifest(&["looks", "items"]);
    let world = World::start(&files(PROFILE, Some(RULES), &manifest)).await;
    let mover = world
        .player(Seed::new(
            "Mover",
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
        ))
        .await;
    let watcher = world.player(Seed::new("Watcher", vec![])).await;
    let (mut bot, id, _) = world.join("Mover", mover).await;
    let (mut observer, _, _) = world.join("Watcher", watcher).await;

    // Step 2: the two-handed item displaces the item in its slot and both items it blocks.
    move_item(&bot, 1, 34, (1, 0), (0, 0), 0);
    let changes = result(&mut bot, 1, ItemCode::Ok).await;
    assert!(changes.stats.is_some(), "step 7 sends SelfStats");
    assert_eq!(changes.looks.unwrap().equipment[0].item, 1002);
    let slots = &changes.inventory[0].changes;
    assert_eq!(slots.len(), 6);
    assert_eq!(serial_at(slots, (1, 0)), 31, "B goes to the emptied source");
    assert_eq!(
        serial_at(slots, (1, 6)),
        32,
        "then ascending slots by the free-place rule"
    );
    assert_eq!(serial_at(slots, (1, 7)), 33);
    let looks = message(&mut observer, |message| match message {
        ServerMessage::EntityLooks(looks) => Some(looks),
        _ => None,
    })
    .await;
    assert_eq!((looks.id, looks.equipment.len()), (id, 1));

    // Step 7: a slot that is not shown changes stats but sends no EntityLooks.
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
    // An item whose `blocks` holds an occupied slot displaces that slot's item.
    move_item(&bot, 3, 38, (1, 4), (0, 9), 0);
    let looks = result(&mut bot, 3, ItemCode::Ok).await.looks.unwrap();
    assert_eq!(
        looks.equipment.iter().map(|e| e.slot).collect::<Vec<_>>(),
        vec![8, 9]
    );

    // Step 3: unequip onto an occupied place swaps only when the other item may be worn there.
    move_item(&bot, 4, 38, (0, 9), (1, 0), 0);
    result(&mut bot, 4, ItemCode::NoSpace).await;
    move_item(&bot, 5, 38, (0, 9), (3, 0), 0);
    result(&mut bot, 5, ItemCode::Ok).await;
    // Step 4: between two worn places.
    move_item(&bot, 6, 32, (1, 6), (0, 0), 0);
    result(&mut bot, 6, ItemCode::Ok).await;
    move_item(&bot, 7, 32, (0, 0), (0, 1), 0);
    result(&mut bot, 7, ItemCode::Ok).await;
    move_item(&bot, 8, 31, (1, 0), (0, 0), 0);
    result(&mut bot, 8, ItemCode::Ok).await;
    move_item(&bot, 9, 31, (0, 0), (0, 1), 0);
    let exchanged = result(&mut bot, 9, ItemCode::Ok).await;
    assert_eq!(serial_at(&exchanged.inventory[0].changes, (0, 1)), 31);
    assert_eq!(serial_at(&exchanged.inventory[0].changes, (0, 0)), 32);

    // Step 5: a split gets a new serial of this world; a merge keeps the target's serial and
    // leaves the remainder at the source.
    world.storage_barrier().await;
    move_item(&bot, 10, 36, (1, 2), (1, 1), 2);
    let split = result(&mut bot, 10, ItemCode::Ok).await;
    let new_serial = serial_at(&split.inventory[0].changes, (1, 1));
    assert_ne!(new_serial, 36);
    assert_eq!(new_serial >> 48, u64::from(WORLD));
    move_item(&bot, 11, 37, (1, 3), (1, 2), 0);
    let merged = result(&mut bot, 11, ItemCode::Ok).await;
    let target = merged.inventory[0].changes[0].inst.as_ref().unwrap();
    let rest = merged.inventory[0].changes[1].inst.as_ref().unwrap();
    assert_eq!(
        (target.serial, target.count, rest.serial, rest.count),
        (36, 8, 37, 1)
    );

    for (seq, serial, from, to, count, code) in [
        // ISV-030: a count above the source's.
        (12, 37, (1, 3), (1, 3), 2, ItemCode::Stale),
        // Step 1: an area with `locked_out`.
        (13, 40, (4, 0), (1, 0), 0, ItemCode::NotAllowed),
        // Step 6: storage without a session.
        (14, 37, (1, 3), (2, 0), 0, ItemCode::WrongState),
        // The shared `can_move` rule's refusal ends the request.
        (15, 39, (1, 5), (3, 2), 0, ItemCode::Requirements),
        // ISV-030: a worn index is an equipment slot id, and slot 2 does not exist.
        (16, 32, (0, 0), (0, 2), 0, ItemCode::Stale),
    ] {
        move_item(&bot, seq, serial, from, to, count);
        result(&mut bot, seq, code).await;
    }
    // Step 1: the same place is `ok` and changes nothing.
    move_item(&bot, 17, 37, (1, 3), (1, 3), 0);
    assert!(result(&mut bot, 17, ItemCode::Ok).await.inventory.is_empty());

    // Step 7: the equipment is saved with the character.
    assert!(matches!(
        bot.logout().await.unwrap(),
        LeaveAnswer::Disconnected(_)
    ));
    let saved = world.saved(mover).await;
    let worn: Vec<_> = saved
        .inventory
        .iter()
        .filter(|slot| slot.place.area == 0)
        .map(|slot| (slot.place.index, slot.item.serial))
        .collect();
    assert_eq!(worn, [(0, 32), (1, 31), (8, 35)]);
    world.end().await;
}

/// ISV-031 step 5 with `inventory.merge_on_move` false: same items in one area swap as whole
/// places, a partial count is refused, and places in different areas still merge. Step 2: when
/// the displaced items do not fit, nothing moves.
#[tokio::test]
async fn isv_031_merge_switch_off_swaps_whole_places_and_displacement_is_atomic() {
    let _timed = Timed::start("merge_switch");
    let manifest = manifest(&["looks", "items"]);
    let world = World::start(&files("[inventory]\nmerge_on_move=false", None, &manifest)).await;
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
    let id = world.player(Seed::new("Packer", items)).await;
    let (mut bot, _, _) = world.join("Packer", id).await;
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
    world.end().await;
}

/// ISV-030 checks 1 and 2 and its count rule, ISV-032: a wrong serial is `stale` before the
/// death check, a dead character's requests are answered `dead` except a move between bag
/// areas and a `use_dead` item; destroy obeys the area's `destroy` and `no_destroy`, removes
/// the count asked (0 = all), and a destroyed worn item updates stats and looks.
#[tokio::test]
async fn isv_030_032_common_checks_destroy_and_requests_of_the_dead() {
    let _timed = Timed::start("destroy_and_dead");
    let manifest = manifest(&["looks", "items"]);
    let world = World::start(&files(PROFILE, Some(RULES), &manifest)).await;
    let setup = |offset: u64| {
        vec![
            instance(1, 0, offset + 61, 2001, 2),
            instance(1, 1, offset + 62, 2002, 2),
            instance(1, 2, offset + 63, 2003, 1),
            instance(1, 3, offset + 64, 1001, 1),
            instance(1, 4, offset + 65, 2004, 3),
            instance(4, 0, offset + 67, 2001, 2),
        ]
    };
    let living = world.player(Seed::new("Living", setup(0))).await;
    let dead = world
        .player(Seed {
            hp: 0,
            ..Seed::new("Fallen", setup(100))
        })
        .await;
    let (mut alive, _, _) = world.join("Living", living).await;
    let (mut fallen, _, _) = world.join("Fallen", dead).await;

    // Count above the place's count: `stale`. A partial destroy leaves the rest in place.
    destroy(&alive, 1, (1, 4), 65, 4);
    result(&mut alive, 1, ItemCode::Stale).await;
    destroy(&alive, 2, (1, 4), 65, 2);
    let partial = result(&mut alive, 2, ItemCode::Ok).await;
    assert_eq!(partial.inventory[0].reason, InventoryReason::Destroy);
    let rest = partial.inventory[0].changes[0].inst.as_ref().unwrap();
    assert_eq!((rest.serial, rest.count), (65, 1));
    // `no_destroy` on the item, and an area whose `destroy` is false.
    destroy(&alive, 3, (1, 2), 63, 0);
    result(&mut alive, 3, ItemCode::NotAllowed).await;
    destroy(&alive, 4, (4, 0), 67, 0);
    result(&mut alive, 4, ItemCode::NotAllowed).await;
    // A place that does not exist, and an empty one.
    destroy(&alive, 5, (1, 8), 65, 0);
    result(&mut alive, 5, ItemCode::Stale).await;
    destroy(&alive, 6, (1, 7), 65, 0);
    result(&mut alive, 6, ItemCode::Stale).await;
    // A worn item's removal runs ISV-031 step 7.
    move_item(&alive, 7, 64, (1, 3), (0, 0), 0);
    result(&mut alive, 7, ItemCode::Ok).await;
    destroy(&alive, 8, (0, 0), 64, 0);
    let destroyed = result(&mut alive, 8, ItemCode::Ok).await;
    assert!(destroyed.inventory[0].changes[0].inst.is_none());
    assert!(destroyed.stats.is_some());
    assert!(destroyed.looks.unwrap().equipment.is_empty());

    use_item(&fallen, 12, 161, (1, 0));
    result(&mut fallen, 12, ItemCode::Dead).await;
    use_item(&fallen, 13, 162, (1, 1));
    result(&mut fallen, 13, ItemCode::Ok).await;
    move_item(&fallen, 15, 164, (1, 3), (0, 0), 0);
    result(&mut fallen, 15, ItemCode::Dead).await;
    move_item(&fallen, 16, 164, (1, 3), (3, 0), 0);
    result(&mut fallen, 16, ItemCode::Ok).await;
    destroy(&fallen, 17, (3, 0), 164, 99);
    result(&mut fallen, 17, ItemCode::Dead).await;
    // Check 1 comes before check 2: a wrong serial is `stale` even for the dead.
    destroy(&fallen, 18, (3, 0), 999, 0);
    result(&mut fallen, 18, ItemCode::Stale).await;
    fallen.request_inventory().unwrap();
    let snapshot = message(&mut fallen, |message| match message {
        ServerMessage::Inventory(inventory) => Some(inventory),
        ServerMessage::ItemResult(reply) => panic!("a second reply to one request: {reply:?}"),
        _ => None,
    })
    .await;
    assert_eq!(snapshot.slots.len(), 6, "no refused request changed a place");
    world.end().await;
}

/// ISV-034 and ISV-036: taking by item number walks the carried non-worn places in bag-area
/// order and then the worn places, takes nothing when fewer are held, and `give` uses the
/// free-place rule without a weight check (with one for the event action), failing `no_space`
/// when it does not fit. Both send `InventoryUpdate { reason: script }`; `has` counts carried
/// places.
#[tokio::test]
async fn isv_034_036_script_grants_takes_and_consumption_by_item_number() {
    let _timed = Timed::start("grants_and_takes");
    let manifest = manifest(&["looks", "items"]);
    let world = World::start(&files(PROFILE, None, &manifest)).await;
    let id = world
        .player(Seed::new(
            "Holder",
            vec![
                instance(0, 0, 301, 1001, 1),
                instance(1, 0, 302, 1001, 1),
                instance(3, 0, 303, 1001, 1),
            ],
        ))
        .await;
    let (mut bot, _, _) = world.join("Holder", id).await;
    let server = world.server();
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
    let update = message(&mut bot, inventory_update).await;
    assert_eq!(update.reason, InventoryReason::Skill);
    assert_eq!(
        update
            .changes
            .iter()
            .map(|change| (change.pos.clone(), change.inst.is_none()))
            .collect::<Vec<_>>(),
        vec![(pos((1, 0)), true), (pos((3, 0)), true)],
        "the bag, then the extra area, before the worn place"
    );
    assert_eq!(
        server.consume_items_for_test(WORLD, 1, id, 1001, 1, false).await,
        ItemCode::Ok
    );
    let update = message(&mut bot, inventory_update).await;
    assert_eq!(update.reason, InventoryReason::Script);
    assert_eq!(update.changes[0].pos, pos((0, 0)));

    world.storage_barrier().await;
    let give = |count, checked| server.put_items_for_test(WORLD, 1, id, 2001, count, checked);
    assert_eq!(give(2, true).await, ItemCode::TooHeavy);
    assert_eq!(give(10, false).await, ItemCode::Ok);
    let update = message(&mut bot, inventory_update).await;
    assert_eq!(update.reason, InventoryReason::Script);
    assert_eq!(update.weight.unwrap().weight, 10);
    let counts: Vec<_> = update
        .changes
        .iter()
        .map(|change| (change.pos.clone(), change.inst.as_ref().unwrap().count))
        .collect();
    assert_eq!(
        counts,
        [(pos((1, 0)), 8), (pos((1, 1)), 2)],
        "at most stack_max per place"
    );
    assert_eq!(give(1000, false).await, ItemCode::NoSpace);
    assert!(server.has_items_for_test(WORLD, 1, id, 2001, 10).await);
    assert!(!server.has_items_for_test(WORLD, 1, id, 2001, 11).await);
    world.end().await;
}

const WEAR_ITEMS: &str = r#"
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
[[row]]
id=1003
name='items.no_durability'
category='armour'
slots=[8]
[[row]]
id=1004
name='items.unworn_kind'
category='armour'
slots=[9]
durability_max=100
wear='none'
"#;

const WEAR_RULES: &str = r#"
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
"#;

/// ISV-040 and ISV-041: a landed basic attack wears each worn `attack` item by the rule's
/// loss with the damage dealt as amount, a damaging strike wears each worn `defence` item with
/// `defence_wear_amount`; items without durability or whose `wear` is `none` are never passed
/// to the rule (it asserts the item). After a loss the owner is told when the notify step
/// changed, observers when a look band was crossed; at 0 a `break_at_zero` item is removed with
/// `items.broken`, another stays with `items.worn_out` and `derive_stats` runs. Durability is
/// saved with the character.
#[tokio::test]
async fn isv_040_041_strikes_wear_items_by_rule_with_thresholds_break_and_stats() {
    let _timed = Timed::start("wear");
    let manifest = manifest(&["looks", "items"]);
    let world = World::start(&[
        ("profile/profile.toml", &manifest),
        (
            "profile/items.toml",
            "durability_notify_step=20\ndurability_look_bands=[47]",
        ),
        ("tables/equipment_slots.toml", SLOTS),
        ("tables/items.toml", WEAR_ITEMS),
        (
            "tables/npc_templates.toml",
            include_str!("../zone/combat_npcs.toml"),
        ),
        ("tables/npc_combat.toml", include_str!("../zone/combat_rows.toml")),
        (
            "zones/synthetic.cszsrv",
            include_str!("../zone/combat_spawns.toml"),
        ),
        ("profile/rules/wear.luau", WEAR_RULES),
    ])
    .await;
    let wearer = world
        .player(Seed::new(
            "Wearer",
            vec![
                with_durability(instance(0, 0, 51, 1001, 1), 63),
                with_durability(instance(0, 1, 52, 1002, 1), 54),
                instance(0, 8, 53, 1003, 1),
                with_durability(instance(0, 9, 54, 1004, 1), 70),
            ],
        ))
        .await;
    let observer = world.player(Seed::new("Observer", vec![])).await;
    let (mut bot, player, _) = world.join("Wearer", wearer).await;
    let (mut spectator, _, entry) = world.join("Observer", observer).await;
    let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
    let initial = entry.entities.iter().find(|entity| entity.id == player).unwrap();
    assert_eq!(initial.wear.as_ref().unwrap()[0].percent, 63);

    let strike = async |attacker, target| {
        world
            .applied(CombatTestCommand::Strike { attacker, target })
            .await;
    };
    let wear = |update: InventoryUpdate, place, durability| {
        assert_eq!(update.reason, InventoryReason::Wear);
        assert_eq!(update.changes.len(), 1);
        assert_eq!(update.changes[0].pos, pos(place));
        assert_eq!(
            update.changes[0].inst.as_ref().map(|item| item.durability),
            durability
        );
        update.notice
    };
    // 63 -> 55: the 20-percent step changed (3 -> 2).
    strike(player, npc).await;
    let update = message(&mut bot, inventory_update).await;
    assert!(wear(update, (0, 0), Some(55)).is_none());
    // 55 -> 47 reaches a look band but stays in the same notify step.
    strike(player, npc).await;
    let looks = message(&mut spectator, |message| match message {
        ServerMessage::EntityLooks(looks) => Some(looks),
        _ => None,
    })
    .await;
    assert_eq!(looks.id, player);
    assert_eq!(looks.wear.unwrap()[0].percent, 47);
    let looks = message(&mut bot, |message| match message {
        ServerMessage::EntityLooks(looks) => Some(looks),
        ServerMessage::InventoryUpdate(update) => panic!("an update below the notify step: {update:?}"),
        _ => None,
    })
    .await;
    assert_eq!(looks.wear.unwrap()[0].percent, 47);

    // Defence: 54 -> 24, then below 0 is 0 and `break_at_zero` removes the item.
    strike(npc, player).await;
    let update = message(&mut bot, inventory_update).await;
    assert!(wear(update, (0, 1), Some(24)).is_none());
    strike(npc, player).await;
    let update = message(&mut bot, inventory_update).await;
    let notice = wear(update, (0, 1), None).unwrap();
    assert_eq!(
        (notice.text.as_str(), notice.args),
        ("items.broken", vec!["items.wear_shield".to_owned()])
    );

    // 47 -> 0 in six more strikes; the item stays worn at 0 and the stats are derived again.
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
    // An item already at 0 is skipped: one more strike sends no wear update.
    strike(player, npc).await;
    zone_barrier(&mut bot, player, |message| {
        matches!(message, ServerMessage::InventoryUpdate(_))
    })
    .await;

    assert!(matches!(
        bot.logout().await.unwrap(),
        LeaveAnswer::Disconnected(_)
    ));
    let saved = world.saved(wearer).await;
    let durabilities: Vec<_> = saved
        .inventory
        .iter()
        .map(|slot| (slot.item.serial, slot.item.durability))
        .collect();
    assert_eq!(durabilities, [(51, 0), (53, 0), (54, 70)]);
    world.end().await;
}

/// ISV-040: with no `wear_amount` rule the default returns 0, so strikes wear nothing.
#[tokio::test]
async fn isv_040_default_wear_rule_wears_nothing() {
    let _timed = Timed::start("wear_default");
    let manifest = manifest(&["looks"]);
    let world = World::start(&[
        ("profile/profile.toml", &manifest),
        ("tables/equipment_slots.toml", SLOTS),
        ("tables/items.toml", WEAR_ITEMS),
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
            "return { hit_chance = function() return 'normal' end,
                damage = function() return {hp=5, mp=0, attacker_hp=0, attacker_mp=0, stun=0} end }",
        ),
    ])
    .await;
    let wearer = world
        .player(Seed::new(
            "Wearer",
            vec![
                with_durability(instance(0, 0, 51, 1001, 1), 63),
                with_durability(instance(0, 1, 52, 1002, 1), 54),
            ],
        ))
        .await;
    let (mut bot, player, entry) = world.join("Wearer", wearer).await;
    let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
    for (attacker, target) in [(player, npc), (npc, player)] {
        world
            .applied(CombatTestCommand::Strike { attacker, target })
            .await;
    }
    zone_barrier(&mut bot, player, |message| {
        matches!(message, ServerMessage::InventoryUpdate(_))
    })
    .await;
    bot.request_inventory().unwrap();
    let snapshot = message(&mut bot, |message| match message {
        ServerMessage::Inventory(snapshot) => Some(snapshot),
        _ => None,
    })
    .await;
    let durabilities: Vec<_> = snapshot.slots.iter().map(|slot| slot.inst.durability).collect();
    assert_eq!(durabilities, [63, 54]);
    world.end().await;
}

/// ISV-040, ISV-041: only a landed strike wears the attacker's `attack` items and only a strike
/// that takes hp wears the target's `defence` items; a strike graded `miss` for 0 hp wears
/// nothing either way although the rule would wear 8 per call.
#[tokio::test]
async fn isv_040_a_missed_strike_wears_nothing() {
    let _timed = Timed::start("wear_miss");
    let manifest = manifest(&["looks"]);
    let world = World::start(&[
        ("profile/profile.toml", &manifest),
        ("tables/equipment_slots.toml", SLOTS),
        ("tables/items.toml", WEAR_ITEMS),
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
            "return { hit_chance = function() return 'miss' end,
                damage = function() return {hp=0, mp=0, attacker_hp=0, attacker_mp=0, stun=0} end,
                wear_amount = function() return 8 end }",
        ),
    ])
    .await;
    let wearer = world
        .player(Seed::new(
            "Wearer",
            vec![
                with_durability(instance(0, 0, 51, 1001, 1), 63),
                with_durability(instance(0, 1, 52, 1002, 1), 54),
            ],
        ))
        .await;
    let (mut bot, player, entry) = world.join("Wearer", wearer).await;
    let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
    for (attacker, target) in [(player, npc), (npc, player)] {
        world
            .applied(CombatTestCommand::Strike { attacker, target })
            .await;
    }
    zone_barrier(&mut bot, player, |message| {
        matches!(message, ServerMessage::InventoryUpdate(_))
    })
    .await;
    bot.request_inventory().unwrap();
    let snapshot = message(&mut bot, |message| match message {
        ServerMessage::Inventory(snapshot) => Some(snapshot),
        _ => None,
    })
    .await;
    let durabilities: Vec<_> = snapshot.slots.iter().map(|slot| slot.inst.durability).collect();
    assert_eq!(durabilities, [63, 54]);
    world.end().await;
}

/// ISV-018: an instance whose expiry has passed is removed when the character enters the
/// world, by the check that runs every 60 s while online, and from storage when storage is
/// opened; each carried removal sends `InventoryUpdate { reason: expire }` with the notice
/// `items.expired` naming the item. An instance not yet expired stays.
#[tokio::test]
async fn isv_018_expired_instances_leave_at_entry_on_the_sweep_and_at_storage_open() {
    let _timed = Timed::start("expiry");
    let manifest = manifest(&["looks", "items"]);
    let world = World::start(&files(PROFILE, None, &manifest)).await;
    let hz = u64::from(world.server().config().worlds[0].tick_rate_hz);
    let now = world.storage_now();
    let expiring = |slot: InventorySlot, at: i64| {
        let mut slot = slot;
        slot.item.expires = Some(u64::try_from(at).unwrap());
        slot
    };
    let account = world.account("Keeper", GmLevel::Player).await;
    let carried = vec![
        expiring(instance(1, 0, 70, 2002, 1), now - 10),
        expiring(instance(1, 1, 71, 2001, 3), now + 3_600),
        instance(1, 2, 72, 2001, 2),
    ];
    let id = world
        .character(account, Seed::new("Keeper", carried.clone()))
        .await;
    let owner = StorageOwner::Account(WORLD, account);
    world
        .storage()
        .commit_item_transfer(cs_storage::ItemTransfer {
            quests: Default::default(),
            characters: vec![(
                id,
                cs_storage::ItemHoldings {
                    slots: carried,
                    money: 0,
                    revision: 0,
                },
            )],
            storage: Some((
                owner,
                cs_storage::ItemHoldings {
                    slots: vec![
                        expiring(instance(2, 0, 80, 2004, 1), now + 100),
                        expiring(instance(2, 1, 81, 2004, 1), now + 7_200),
                    ],
                    money: 0,
                    revision: 0,
                },
            )),
            log: vec![],
        })
        .unwrap()
        .await
        .unwrap();
    world.server().set_item_expiry_time_for_test(now);

    // Entry: the expired instance is gone from the snapshot and announced.
    let (mut bot, entity, entry) = world.join("Keeper", id).await;
    let serials = |inventory: &cs_bot::proto::Inventory| -> Vec<u64> {
        inventory.slots.iter().map(|slot| slot.inst.serial).collect()
    };
    assert_eq!(serials(entry.inventory.as_ref().unwrap()), [71, 72]);
    let [at_entry] = entry.inventory_updates.as_slice() else {
        panic!("expected one expiry update, got {:?}", entry.inventory_updates);
    };
    assert_eq!(at_entry.reason, InventoryReason::Expire);
    assert_eq!(at_entry.changes[0].pos, pos((1, 0)));
    assert!(at_entry.changes[0].inst.is_none());
    let notice = at_entry.notice.as_ref().unwrap();
    assert_eq!(
        (notice.text.as_str(), notice.args.as_slice()),
        ("items.expired", ["items.other".to_owned()].as_slice())
    );
    assert!(
        world
            .saved(id)
            .await
            .inventory
            .iter()
            .all(|slot| slot.item.serial != 70),
        "the entry removal is saved"
    );

    // The check runs 60 s of ticks after entry; before the expiry it removes nothing.
    world.tick_zone(WORLD, 1, hz * 61).await.unwrap();
    zone_barrier(&mut bot, entity, |message| {
        matches!(message, ServerMessage::InventoryUpdate(_))
    })
    .await;
    world.server().set_item_expiry_time_for_test(now + 3_601);
    // Less than 60 s later nothing is checked.
    world.tick_zone(WORLD, 1, hz * 30).await.unwrap();
    zone_barrier(&mut bot, entity, |message| {
        matches!(message, ServerMessage::InventoryUpdate(_))
    })
    .await;
    world.tick_zone(WORLD, 1, hz * 31).await.unwrap();
    let update = message(&mut bot, inventory_update).await;
    assert_eq!(update.reason, InventoryReason::Expire);
    assert_eq!(update.changes.len(), 1);
    assert_eq!(update.changes[0].pos, pos((1, 1)));
    assert!(update.changes[0].inst.is_none());
    let notice = update.notice.unwrap();
    assert_eq!(
        (notice.text.as_str(), notice.args),
        ("items.expired", vec!["items.ration".to_owned()])
    );
    bot.request_inventory().unwrap();
    let snapshot = message(&mut bot, |message| match message {
        ServerMessage::Inventory(snapshot) => Some(snapshot),
        _ => None,
    })
    .await;
    assert_eq!(serials(&snapshot), [72]);

    // Storage: opened after the first stored instance expired (the storage clock is stepped).
    world.advance(Duration::from_secs(200)).await.unwrap();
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
    let stored: Vec<_> = opened.slots.iter().map(|slot| slot.inst.serial).collect();
    assert_eq!(stored, [81]);
    let kept = world
        .storage()
        .load_item_storage(owner, 2)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(kept.slots.len(), 1, "the removal is written");
    world.end().await;
}

const STATES: &str = r#"
[[row]]
id = 1
key = 'no_trade'
flags = ['no_trade']
[[row]]
id = 2
key = 'no_store'
flags = ['no_store']
[[row]]
id = 3
key = 'no_destroy'
flags = ['no_destroy']
[[row]]
id = 4
key = 'no_drop'
flags = ['no_drop']
[[row]]
id = 5
key = 'no_equip'
flags = ['no_equip']
[[row]]
id = 6
key = 'no_use'
flags = ['no_use']
"#;

/// ISV-016: a state's flags are added to the item's. The same item (no flags of its own) in
/// each state is refused the one operation its state forbids and allowed the others; state 0
/// allows all of them. (`no_sell` and `no_service` are checked with their sessions in
/// `isv_063_064_…` and `isv_082_083_084_086_…`.)
#[tokio::test]
async fn isv_016_state_flags_are_added_to_the_items_flags() {
    let _timed = Timed::start("states");
    let manifest = manifest(&["looks", "items"]);
    let mut files = files(
        "[inventory]\ncapacity = 100\n[ground]\nplayer_drop = true\n",
        Some(RULES),
        &manifest,
    );
    files.push(("tables/item_states.toml", STATES));
    let world = World::start(&files).await;
    // 1001 is wearable, 2004 is usable by the rule; neither has flags.
    let mut items: Vec<_> = (0..=6)
        .map(|state| {
            with_state(
                instance(1, u16::from(state), 500 + u64::from(state), 1001, 1),
                state,
            )
        })
        .collect();
    items.push(with_state(instance(3, 0, 510, 2004, 2), 6));
    items.push(instance(3, 1, 511, 2004, 2));
    let account = world.account("Holder", GmLevel::Player).await;
    let id = world.character(account, Seed::new("Holder", items)).await;
    let partner = world.player(Seed::new("Partner", vec![])).await;
    let (mut bot, entity, _) = world.join("Holder", id).await;
    let (other, _, _) = world.join("Partner", partner).await;
    world.storage_barrier().await;

    // no_use (6) and no state.
    use_item(&bot, 1, 510, (3, 0));
    result(&mut bot, 1, ItemCode::NotAllowed).await;
    use_item(&bot, 2, 511, (3, 1));
    result(&mut bot, 2, ItemCode::Ok).await;
    // no_equip (5) answers `requirements`; another state equips.
    move_item(&bot, 3, 505, (1, 5), (0, 0), 0);
    result(&mut bot, 3, ItemCode::Requirements).await;
    move_item(&bot, 4, 503, (1, 3), (0, 0), 0);
    result(&mut bot, 4, ItemCode::Ok).await;
    move_item(&bot, 5, 503, (0, 0), (1, 3), 0);
    result(&mut bot, 5, ItemCode::Ok).await;
    // no_destroy (3).
    destroy(&bot, 6, (1, 3), 503, 0);
    result(&mut bot, 6, ItemCode::NotAllowed).await;
    // no_drop (4) and no_trade (1) both forbid dropping (ISV-035).
    let drop = |bot: &Bot, seq, index: u16, serial| {
        bot.drop_item(ItemDrop {
            seq,
            at: pos((1, index)),
            serial,
            count: 0,
        })
        .unwrap();
    };
    drop(&bot, 7, 4, 504);
    result(&mut bot, 7, ItemCode::NotAllowed).await;
    drop(&bot, 8, 1, 501);
    result(&mut bot, 8, ItemCode::NotAllowed).await;
    // no_store (2), with storage open; the no_drop item stores.
    let owner = StorageOwner::Account(WORLD, account);
    assert_eq!(
        world
            .server()
            .install_storage_for_test(WORLD, 1, id, entity, owner, 2)
            .await,
        ItemCode::Ok
    );
    move_item(&bot, 9, 502, (1, 2), (2, 0), 0);
    result(&mut bot, 9, ItemCode::NotAllowed).await;
    move_item(&bot, 10, 504, (1, 4), (2, 0), 0);
    let stored = result(&mut bot, 10, ItemCode::Ok).await;
    assert_eq!(
        stored.storage.unwrap().slots[0].inst.state,
        4,
        "the state is kept"
    );
    bot.send(cs_bot::proto::ClientMessage::NpcWindowClose(
        cs_bot::proto::NpcWindowClose {
            npc: entity,
            window: cs_bot::proto::NpcWindow::Storage,
            code: None,
            detail: None,
        },
    ))
    .unwrap();

    // no_trade (1), in an open trade; the no_destroy item may be offered.
    other.ask_trade(entity).unwrap();
    message(&mut bot, |message| {
        matches!(message, ServerMessage::TradeAsked(_)).then_some(())
    })
    .await;
    bot.answer_trade(true).unwrap();
    message(&mut bot, |message| match message {
        ServerMessage::TradeState(state) if state.state == TradePhase::Open => Some(()),
        _ => None,
    })
    .await;
    let offer = |bot: &Bot, seq, index: u16, serial| {
        bot.offer_trade(TradeOffer {
            seq,
            at: pos((1, index)),
            serial,
            count: 0,
        })
        .unwrap();
    };
    offer(&bot, 11, 1, 501);
    result(&mut bot, 11, ItemCode::NotAllowed).await;
    offer(&bot, 12, 3, 503);
    result(&mut bot, 12, ItemCode::Ok).await;
    bot.cancel_trade().unwrap();
    message(&mut bot, |message| match message {
        ServerMessage::TradeState(state) if state.state == TradePhase::None => Some(()),
        _ => None,
    })
    .await;

    // State 0 has no row and forbids nothing: destroy and drop succeed.
    drop(&bot, 13, 0, 500);
    result(&mut bot, 13, ItemCode::Ok).await;
    destroy(&bot, 14, (1, 6), 506, 0);
    result(&mut bot, 14, ItemCode::Ok).await;
    world.end().await;
}
