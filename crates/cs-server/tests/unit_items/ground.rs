//! ISV-035, ISV-050, ISV-051, ISV-052 and ISV-101: dropping, bundles, who sees them, opening
//! them, and NPC drops.

use cs_bot::proto::{
    EntityDespawnReason, EntityKind, EntitySpawn, InventoryReason, ItemDrop, ItemResult, LootAvailable,
    LootCloseReason, LootContents, LootEntry, PartyAnswer, PartyInvite, WearEntry,
};

use super::*;

// Rule-answer checks of this fixture, in their own file.
#[path = "ground/owner_checks.rs"]
mod owner_checks;

const ITEMS: &str = "
[[row]]
id = 1001
name = 'item.synthetic_blade'
category = 'weapon'
model = 1
slots = [0]
stack_max = 3
weight = 3500
durability_max = 100

[[row]]
id = 2001
name = 'item.simple_cloak'
category = 'armour'
model = 2
weight = 1200

[[row]]
id = 2002
name = 'item.cloth_mantle'
category = 'armour'
model = 3
weight = 1500
flags = ['no_trade']
";

const AREAS: &str = "
[[row]]
id = 0
key = 'worn'
kind = 'worn'

[[row]]
id = 1
key = 'bag'
kind = 'bag'
size = 2
";

const DROP_TABLES: &str = "
[[row]]
id = 1
[[row]]
id = 2
mode = 'one_of'
[[row]]
id = 3
";

/// Table 1 at rate 2 passes every entry: the nested table 2 (one item), item 2001, a production
/// that yields 2002 for this NPC's level and the owner's nation, and two productions of a
/// number that is not in `items`. Table 3 is rolled at the default rate.
const DROP_ENTRIES: &str = "
[[row]]
table = 1
index = 7
kind = 'produce'
value = 21
chance = 500000

[[row]]
table = 1
index = 2
kind = 'table'
value = 2
chance = 500000

[[row]]
table = 1
index = 4
kind = 'item'
value = 2001
chance = 500000

[[row]]
table = 1
index = 5
kind = 'produce'
value = 22
chance = 500000

[[row]]
table = 1
index = 6
kind = 'produce'
value = 22
chance = 500000

[[row]]
table = 2
index = 0
kind = 'item'
value = 1001
chance = 2

[[row]]
table = 3
index = 0
kind = 'item'
value = 2001
chance = 1000000

[[row]]
table = 3
index = 1
kind = 'item'
value = 2002
chance = 1000000

[[row]]
table = 3
index = 2
kind = 'item'
value = 1001
chance = 0
";

const RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    carry_capacity = function(player)
        if player.name == "Finder" then return 10000 end
        if player.name == "Carrier" then return 1 end
        return 3000
    end,
    loot_owner = function(npc, total_damage, damage_list, parties)
        assert(npc.state == "dead" and total_damage == 1)
        assert(#damage_list == 1 and damage_list[1].damage == 1)
        assert(damage_list[1].party == nil and #parties == 0)
        return {kind = "character", id = damage_list[1].id}
    end,
    drop_rate = function(npc, owner)
        if npc.level == 11 and owner.kind == "character"
            and owner.id == owner.representative and owner.nation == 1 then
            return 2
        end
        return 0
    end,
}
"#;

const DEFAULT_RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    carry_capacity = function() return 100000 end,
}
"#;

const NPC_COMBAT: &str =
    "[[row]]\nid = 1\naggression = 'peaceful'\nhp_max = 1\ndrop_table = 1\nmoney_min = 7\nmoney_max = 7\n";
const ONE_NPC: &str = "format = 1\nstart = { position = [6.0, 0.0, 4.0], heading = 0.0 }\n[[spawn]]\ntemplate = 1\nposition = [6.0, 0.0, 5.0]\nheading = 0.0\nrespawn_mode = 'never'\n";

struct Ground<'a> {
    items: &'a str,
    npc: &'a str,
    rules: &'a str,
    combat: &'a str,
    spawns: &'a str,
    templates: &'a str,
}

impl<'a> Ground<'a> {
    fn new(items: &'a str) -> Self {
        Self {
            items,
            npc: "corpse_time = 5.0\n",
            rules: RULES,
            combat: NPC_COMBAT,
            spawns: ONE_NPC,
            templates: "[[row]]\nid = 1\nnation = 2\nlevel = 11\n",
        }
    }

    async fn start(self) -> World {
        let manifest = manifest(&["looks", "items", "npc", "interest"]);
        World::start_with(
            &[
                ("profile/profile.toml", &manifest),
                ("profile/interest.toml", "region_size = 8.0\nradius = 1\n"),
                ("profile/items.toml", self.items),
                ("profile/npc.toml", self.npc),
                ("profile/rules/ground.luau", self.rules),
                ("tables/items.toml", ITEMS),
                ("tables/inventory_areas.toml", AREAS),
                (
                    "tables/item_states.toml",
                    "[[row]]\nid = 7\nkey = 'bound'\nflags = ['no_drop']\n",
                ),
                ("tables/npc_templates.toml", self.templates),
                ("tables/npc_combat.toml", self.combat),
                ("tables/drop_tables.toml", DROP_TABLES),
                ("tables/drop_entries.toml", DROP_ENTRIES),
                (
                    "tables/production.toml",
                    "[[row]]\ncode = 21\nindex = 0\nitem = 2002\nweight = 1\nlevel_min = 11\nlevel_max = 11\nnation = 1\n\
                     [[row]]\ncode = 22\nindex = 0\nitem = 20202\nweight = 1\n",
                ),
                ("zones/synthetic.cszsrv", self.spawns),
            ],
            |config| config.worlds[0].tick_rate_hz = 20,
        )
        .await
    }
}

fn slot(index: u16, item: u32, count: u32, durability: u32, state: u8) -> InventorySlot {
    let serial = (1 << 48) | (8000 + 2 * u64::from(item) + u64::from(index));
    with_state(
        with_durability(instance(1, index, serial, item, count), durability),
        state,
    )
}

fn seed<'a>(name: &'a str, items: &[InventorySlot], money: u64) -> Seed<'a> {
    Seed {
        position: [6.0, 0.1875, 4.0],
        ..Seed::new(name, items.to_vec())
            .money(money)
            .gm(GmLevel::GameMaster)
    }
}

/// The messages before the `ItemResult` of `seq`, which must carry `code` and no detail.
async fn results(bot: &mut Bot, seq: u16, code: ItemCode) -> Vec<ServerMessage> {
    let mut messages = Vec::new();
    let result = message(bot, |message| {
        if let ServerMessage::ItemResult(result) = message {
            Some(result)
        } else {
            if !matches!(
                message,
                ServerMessage::BlockList(_) | ServerMessage::MailNotify(_) | ServerMessage::FriendStatus(_)
            ) {
                messages.push(message);
            }
            None
        }
    })
    .await;
    assert_eq!(
        result,
        ItemResult {
            seq,
            code,
            detail: None
        }
    );
    messages
}

fn is_loot(message: &ServerMessage) -> bool {
    matches!(
        message,
        ServerMessage::LootAvailable(_)
            | ServerMessage::EntitySpawn(EntitySpawn {
                kind: EntityKind::Item,
                ..
            })
    )
}

fn assert_unchanged(messages: &[ServerMessage]) {
    assert!(
        !messages.iter().any(|message| {
            is_loot(message)
                || matches!(
                    message,
                    ServerMessage::InventoryUpdate(_)
                        | ServerMessage::LootContents(_)
                        | ServerMessage::LootClosed(_)
                )
        }),
        "{messages:?}"
    );
}

async fn contents(bot: &mut Bot, bundle: EntityId) -> LootContents {
    message(bot, |message| match message {
        ServerMessage::LootContents(value) if value.bundle == bundle => Some(value),
        _ => None,
    })
    .await
}

async fn closed(bot: &mut Bot) -> LootCloseReason {
    message(bot, |message| match message {
        ServerMessage::LootClosed(closed) => Some(closed.reason),
        _ => None,
    })
    .await
}

/// The bundle's `EntitySpawn` (kind `item`) and its `LootAvailable`.
async fn bundle_spawn(bot: &mut Bot, corpse: Option<EntityId>) -> EntitySpawn {
    let spawn = message(bot, |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.kind == EntityKind::Item => Some(spawn),
        _ => None,
    })
    .await;
    let available = message(bot, |message| match message {
        ServerMessage::LootAvailable(value) if value.bundle == spawn.id => Some(value),
        _ => None,
    })
    .await;
    assert_eq!(
        available,
        LootAvailable {
            bundle: spawn.id,
            corpse
        },
    );
    assert!(spawn.name.is_empty() && spawn.equipment.is_empty());
    spawn
}

/// Kill `npc` (1 hp) with one basic attack of `hunter`, which falls while the `AttackStart` is
/// handled (WLD-080, Q-2553), and run two ticks after it.
async fn kill(world: &World, hunter: &mut Bot, npc: EntityId) {
    hunter.attack_start(npc).unwrap();
    message(hunter, |message| match message {
        ServerMessage::Death(death) if death.id == npc => Some(()),
        _ => None,
    })
    .await;
    world.tick_zone(WORLD, 1, 2).await.unwrap();
}

fn drop_request(seq: u16, slot: &InventorySlot, count: u32) -> ItemDrop {
    ItemDrop {
        seq,
        at: pos((slot.place.area, slot.place.index)),
        serial: slot.item.serial,
        count,
    }
}

const CORPSE_GROUND: &str = "
[ground]
look = 77
lifetime = 10
with_corpse = true
owner_time = 2
open_range = 2.0
[inventory]
capacity = 3000
money_max = 10
";

/// ISV-101, ISV-050, ISV-051 and ISV-052. An NPC's death rolls `drop_money`, then its drop
/// table at the `drop_rate` rule's rate for the `loot_owner` rule's owner, discards numbers
/// that are not items, and makes one bundle on the corpse at the death position, with look
/// `ground.look`. Entries keep zero-based indices in roll order, and a taken entry leaves a
/// hole. Only the owner sees and opens the bundle until `ground.owner_time` ends, when it is
/// spawned to the others; opening needs `ground.open_range` (`too_far`), and moving out of
/// range closes an open bundle. A refused take leaves the entry in the bundle; a taken index
/// or spent money answers `stale`. With `ground.with_corpse` the bundle goes when its corpse
/// does, closing open windows with `gone`.
#[tokio::test]
async fn isv_050_051_052_101_npc_death_makes_an_owned_bundle_that_opens_empties_and_expires() {
    let _timed = Timed::start("corpse_bundle");
    let world = Ground::new(CORPSE_GROUND).start().await;
    let occupied = [slot(0, 2001, 1, 0, 0), slot(1, 2002, 1, 0, 0)];
    let hunter_id = world.player(seed("Hunter", &[], 8)).await;
    let watcher_id = world.player(seed("Watcher", &occupied, 0)).await;
    let late_id = world.player(seed("Latecomer", &[], 0)).await;
    let (mut hunter, _, entry) = world.join("Hunter", hunter_id).await;
    let npc = entry.npcs().next().unwrap().clone();
    let (mut watcher, watcher_entity, _) = world.join("Watcher", watcher_id).await;
    kill(&world, &mut hunter, npc.id).await;
    let bundle = bundle_spawn(&mut hunter, Some(npc.id)).await;
    assert_eq!(bundle.position, npc.position);
    assert_eq!(bundle.template, 77);
    // The owner's claim: the watcher was not shown the bundle and may neither open nor take.
    zone_barrier(&mut watcher, watcher_entity, is_loot).await;
    watcher.open_loot(bundle.id).unwrap();
    assert_eq!(closed(&mut watcher).await, LootCloseReason::NotAllowed);
    watcher.take_loot(1, bundle.id, Some(1)).unwrap();
    let denied = results(&mut watcher, 1, ItemCode::NotAllowed).await;
    assert!(
        matches!(denied.last(), Some(ServerMessage::LootClosed(closed)) if closed.reason == LootCloseReason::NotAllowed)
    );

    hunter.open_loot(bundle.id).unwrap();
    let original = contents(&mut hunter, bundle.id).await;
    assert_eq!(original.money, 7);
    assert_eq!(
        original.entries,
        [
            LootEntry {
                index: 0,
                item: 1001,
                count: 1
            },
            LootEntry {
                index: 1,
                item: 2001,
                count: 1
            },
            LootEntry {
                index: 2,
                item: 2002,
                count: 1
            },
        ],
        "roll order by entry index, the nested table first, unknown numbers discarded"
    );
    // The blade weighs more than the hunter may carry: the entry stays.
    hunter.take_loot(2, bundle.id, Some(0)).unwrap();
    assert_unchanged(&results(&mut hunter, 2, ItemCode::TooHeavy).await);

    // `ground.owner_time` (2 s) ends: the bundle is spawned to the rest of its interest area.
    world.tick_zone(WORLD, 1, 41).await.unwrap();
    assert_eq!(bundle_spawn(&mut watcher, Some(npc.id)).await.id, bundle.id);
    let (_late, _, entry) = world.join("Latecomer", late_id).await;
    assert!(entry.entities.contains(&bundle));
    assert!(entry.loot.contains(&LootAvailable {
        bundle: bundle.id,
        corpse: Some(npc.id)
    }));

    gm(&mut watcher, "goto 1 12 4").await;
    watcher.open_loot(bundle.id).unwrap();
    assert_eq!(closed(&mut watcher).await, LootCloseReason::TooFar);
    gm(&mut watcher, "goto 1 6 4").await;
    watcher.open_loot(bundle.id).unwrap();
    assert_eq!(contents(&mut watcher, bundle.id).await, original);
    // The watcher's bag is full: the entry stays.
    watcher.take_loot(3, bundle.id, Some(1)).unwrap();
    assert_unchanged(&results(&mut watcher, 3, ItemCode::NoSpace).await);
    hunter.take_loot(4, bundle.id, Some(1)).unwrap();
    let pickup = results(&mut hunter, 4, ItemCode::Ok).await;
    assert!(pickup.iter().any(|message| matches!(message,
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::PickUp
            && update.changes.iter().any(|change| change.inst.as_ref().is_some_and(|item| item.item == 2001 && item.serial != 0))
    )));
    // Open viewers get the new contents: the hole is omitted and the other indices stay.
    let sparse = contents(&mut watcher, bundle.id).await;
    assert_eq!(
        sparse.entries.iter().map(|item| item.index).collect::<Vec<_>>(),
        [0, 2]
    );
    watcher.take_loot(5, bundle.id, Some(1)).unwrap();
    assert_unchanged(&results(&mut watcher, 5, ItemCode::Stale).await);

    hunter.take_loot(6, bundle.id, None).unwrap();
    let money = results(&mut hunter, 6, ItemCode::Ok).await;
    assert!(money.iter().any(|message| matches!(message,
        ServerMessage::InventoryUpdate(update) if update.money == Some(10)
    )));
    assert_eq!(contents(&mut watcher, bundle.id).await.money, 0);
    hunter.take_loot(7, bundle.id, None).unwrap();
    assert_unchanged(&results(&mut hunter, 7, ItemCode::Stale).await);
    // Moving out of range closes the watcher's open bundle.
    watcher.gm_command("goto 1 12 4").unwrap();
    assert_eq!(closed(&mut watcher).await, LootCloseReason::TooFar);

    // The corpse goes after `npc.corpse_time` (5 s), and the bundle with it.
    world.tick_zone(WORLD, 1, 105).await.unwrap();
    assert_eq!(closed(&mut hunter).await, LootCloseReason::Gone);
    let removed = message(&mut hunter, |message| match message {
        ServerMessage::EntityDespawn(value) if value.id == bundle.id => Some(value),
        _ => None,
    })
    .await;
    assert_eq!(removed.reason, EntityDespawnReason::Left);
    hunter.take_loot(8, bundle.id, Some(2)).unwrap();
    let gone = results(&mut hunter, 8, ItemCode::Stale).await;
    assert!(
        matches!(gone.last(), Some(ServerMessage::LootClosed(closed)) if closed.reason == LootCloseReason::Gone)
    );
    world.end().await;
}

/// ISV-101 and ISV-051 with the default rules: the owner is the character that dealt the
/// most damage, the money is `rng.rand(money_min, money_max)`, the table is rolled at rate 1
/// (an entry with chance 0 never passes), and the result is cut to `ground.bundle_max`
/// entries in roll order. An NPC whose death drops nothing makes no bundle. An emptied bundle
/// is removed at once, with `LootClosed { empty }` to its viewers.
#[tokio::test]
async fn isv_101_051_default_drop_rules_truncate_to_bundle_max_and_nothing_makes_no_bundle() {
    let _timed = Timed::start("default_drops");
    let world = Ground {
        rules: DEFAULT_RULES,
        templates: "[[row]]\nid = 1\nnation = 2\nlevel = 11\n[[row]]\nid = 2\nnation = 2\nlevel = 11\n",
        combat: "[[row]]\nid = 1\naggression = 'peaceful'\nhp_max = 1\ndrop_table = 3\n\
                 [[row]]\nid = 2\naggression = 'peaceful'\nhp_max = 1\nmoney_min = 4\nmoney_max = 4\n",
        spawns: "format = 1\nstart = { position = [6.0, 0.0, 4.0], heading = 0.0 }\n\
                 [[spawn]]\ntemplate = 1\nposition = [6.0, 0.0, 5.0]\nheading = 0.0\nrespawn_mode = 'never'\n\
                 [[spawn]]\ntemplate = 2\nposition = [7.0, 0.0, 4.0]\nheading = 0.0\nrespawn_mode = 'never'\n\
                 [[spawn]]\ntemplate = 2\nposition = [5.0, 0.0, 4.0]\nheading = 0.0\nrespawn_mode = 'never'\n",
        ..Ground::new("[ground]\nbundle_max = 1\nowner_time = 30\nopen_range = 3.0\n")
    }
    .start()
    .await;
    let hunter_id = world.player(seed("Hunter", &[], 0)).await;
    let watcher_id = world.player(seed("Watcher", &[], 0)).await;
    let (mut hunter, _, entry) = world.join("Hunter", hunter_id).await;
    let (mut watcher, _, _) = world.join("Watcher", watcher_id).await;
    let dropper = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
    let payers: Vec<_> = entry
        .npcs()
        .filter(|npc| npc.template == 2)
        .map(|npc| npc.id)
        .collect();

    kill(&world, &mut hunter, dropper).await;
    let bundle = bundle_spawn(&mut hunter, Some(dropper)).await;
    hunter.open_loot(bundle.id).unwrap();
    let opened = contents(&mut hunter, bundle.id).await;
    assert_eq!(opened.money, 0);
    assert_eq!(
        opened.entries,
        [LootEntry {
            index: 0,
            item: 2001,
            count: 1
        }],
        "two entries passed; bundle_max keeps the first in roll order"
    );
    // The default owner is the killer alone.
    watcher.take_loot(1, bundle.id, Some(0)).unwrap();
    results(&mut watcher, 1, ItemCode::NotAllowed).await;
    hunter.take_loot(1, bundle.id, Some(0)).unwrap();
    let taken = results(&mut hunter, 1, ItemCode::Ok).await;
    assert!(
        taken
            .iter()
            .any(|message| matches!(message, ServerMessage::LootClosed(closed) if closed.reason == LootCloseReason::Empty)),
        "{taken:?}"
    );
    if !taken
        .iter()
        .any(|message| matches!(message, ServerMessage::EntityDespawn(gone) if gone.id == bundle.id))
    {
        world.tick_zone(WORLD, 1, 1).await.unwrap();
        message(&mut hunter, |message| match message {
            ServerMessage::EntityDespawn(gone) if gone.id == bundle.id => Some(()),
            _ => None,
        })
        .await;
    }

    // Money alone makes a bundle of exactly rand(4, 4). The basic attack's interval passes first.
    world.tick_zone(WORLD, 1, 60).await.unwrap();
    kill(&world, &mut hunter, payers[0]).await;
    let purse = bundle_spawn(&mut hunter, Some(payers[0])).await;
    hunter.open_loot(purse.id).unwrap();
    let opened = contents(&mut hunter, purse.id).await;
    assert_eq!((opened.money, opened.entries.len()), (4, 0));
    world.end().await;

    // No table and no money: no bundle.
    let world = Ground {
        rules: DEFAULT_RULES,
        combat: "[[row]]\nid = 1\naggression = 'peaceful'\nhp_max = 1\n",
        ..Ground::new("")
    }
    .start()
    .await;
    let hunter_id = world.player(seed("Hunter", &[], 0)).await;
    let (mut hunter, hunter_entity, entry) = world.join("Hunter", hunter_id).await;
    let npc = entry.npcs().next().unwrap().id;
    kill(&world, &mut hunter, npc).await;
    world.tick_zone(WORLD, 1, 2).await.unwrap();
    zone_barrier(&mut hunter, hunter_entity, is_loot).await;
    world.end().await;
}

/// ISV-051 (Q-969): with `npc.corpse_time` 0 the server keeps no corpse, so
/// `ground.with_corpse` does not shorten the bundle: it lasts `ground.lifetime` s and then
/// expires with `gone`.
#[tokio::test]
async fn isv_051_without_a_corpse_the_bundle_lasts_its_lifetime() {
    let _timed = Timed::start("no_corpse");
    let world = Ground {
        npc: "corpse_time = 0.0\n",
        ..Ground::new(CORPSE_GROUND)
    }
    .start()
    .await;
    let hunter_id = world.player(seed("Hunter", &[], 8)).await;
    let (mut hunter, hunter_entity, entry) = world.join("Hunter", hunter_id).await;
    let npc = entry.npcs().next().unwrap().clone();
    kill(&world, &mut hunter, npc.id).await;
    let bundle = message(&mut hunter, |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.kind == EntityKind::Item => Some(spawn),
        _ => None,
    })
    .await;
    hunter.open_loot(bundle.id).unwrap();
    assert_eq!(contents(&mut hunter, bundle.id).await.money, 7);
    // Half the lifetime later it is still there.
    world.tick_zone(WORLD, 1, 100).await.unwrap();
    zone_barrier(&mut hunter, hunter_entity, |message| {
        matches!(message, ServerMessage::LootClosed(_))
    })
    .await;
    world.tick_zone(WORLD, 1, 101).await.unwrap();
    assert_eq!(closed(&mut hunter).await, LootCloseReason::Gone);
    world.end().await;
}

async fn player_drop(enabled: bool) {
    let config = format!(
        "durability_look_bands = [50]\n[ground]\nplayer_drop = {enabled}\ndrop_owner_time = 0\nlifetime = 10\n[inventory]\ncapacity = 1\n"
    );
    let world = Ground::new(&config).start().await;
    let items = [slot(0, 1001, 2, 43, 0), slot(1, 1001, 1, 88, 7)];
    let forbidden = [slot(0, 2002, 1, 0, 0)];
    let carrier = world.player(seed("Carrier", &items, 0)).await;
    let finder_id = world.player(seed("Finder", &forbidden, 0)).await;
    let (mut bot, _, entry) = world.join("Carrier", carrier).await;
    let _ = entry;
    let position = [6.0, 0.1875, 4.0];
    world.storage_barrier().await;
    // A count above the place's is `stale`; the state flag `no_drop` forbids (ISV-016).
    bot.drop_item(drop_request(1, &items[0], 3)).unwrap();
    assert!(results(&mut bot, 1, ItemCode::Stale).await.is_empty());
    bot.drop_item(drop_request(2, &items[1], 0)).unwrap();
    assert!(results(&mut bot, 2, ItemCode::NotAllowed).await.is_empty());
    bot.drop_item(drop_request(3, &items[0], 1)).unwrap();
    if !enabled {
        let messages = results(&mut bot, 3, ItemCode::NotAllowed).await;
        assert!(messages.is_empty(), "{messages:?}");
        world.end().await;
        return;
    }
    let messages = results(&mut bot, 3, ItemCode::Ok).await;
    let [
        ServerMessage::InventoryUpdate(update),
        ServerMessage::EntitySpawn(spawn),
        ServerMessage::LootAvailable(available),
    ] = messages.as_slice()
    else {
        panic!("expected the drop's update, spawn and availability, got {messages:?}");
    };
    assert_eq!(update.reason, InventoryReason::Drop);
    let remainder = update.changes[0].inst.as_ref().unwrap();
    assert_eq!(
        (remainder.count, remainder.durability, remainder.serial),
        (1, 43, items[0].item.serial)
    );
    assert_eq!(
        (spawn.id, spawn.kind, available.corpse),
        (available.bundle, EntityKind::Item, None)
    );
    assert_eq!(spawn.position, position, "the bundle lies at the character");
    bot.open_loot(spawn.id).unwrap();
    assert_eq!(
        contents(&mut bot, spawn.id).await.entries,
        [LootEntry {
            index: 0,
            item: 1001,
            count: 1
        }]
    );
    // With `drop_owner_time` 0 anyone may take it; the taker gets the durability, a new serial.
    let (mut finder, _, entry) = world.join("Finder", finder_id).await;
    assert!(entry.loot.contains(available));
    // An item with `no_trade` may not be dropped either.
    finder.drop_item(drop_request(1, &forbidden[0], 0)).unwrap();
    assert!(results(&mut finder, 1, ItemCode::NotAllowed).await.is_empty());
    finder.take_loot(2, spawn.id, Some(0)).unwrap();
    let picked = results(&mut finder, 2, ItemCode::Ok).await;
    assert!(picked.iter().any(|msg| matches!(msg,
        ServerMessage::InventoryUpdate(update) if update.changes.iter().any(|change| {
            change.inst.as_ref().is_some_and(|item| item.item == 1001 && item.durability == 43
                && item.count == 1 && item.serial != items[0].item.serial)
        })
    )));
    assert_eq!(closed(&mut bot).await, LootCloseReason::Empty);

    // A worn item dropped with the zero sentinel leaves the equipment (ISV-031 step 7).
    let mut drop = drop_request(6, &items[0], 0);
    bot.move_item(ItemMove {
        seq: 5,
        from: drop.at.clone(),
        to: pos((0, 0)),
        serial: drop.serial,
        count: 0,
    })
    .unwrap();
    let equipped = results(&mut bot, 5, ItemCode::Ok).await;
    assert!(equipped.iter().any(|message| matches!(message,
        ServerMessage::EntityLooks(looks) if looks.wear.as_deref() == Some(&[WearEntry { slot: 0, percent: 43 }])
    )));
    drop.at = pos((0, 0));
    bot.drop_item(drop).unwrap();
    let messages = results(&mut bot, 6, ItemCode::Ok).await;
    let looks: Vec<_> = messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::EntityLooks(looks) => Some(looks),
            _ => None,
        })
        .collect();
    assert_eq!(looks.len(), 1);
    assert!(looks[0].equipment.is_empty() && looks[0].wear.is_none());
    let next = messages
        .iter()
        .find_map(|message| match message {
            ServerMessage::LootAvailable(value) => Some(value.bundle),
            _ => None,
        })
        .unwrap();
    bot.open_loot(next).unwrap();
    assert_eq!(contents(&mut bot, next).await.entries.len(), 1);
    // `ground.lifetime` (10 s) after creation the bundle expires.
    world.tick_zone(WORLD, 1, 201).await.unwrap();
    assert_eq!(closed(&mut bot).await, LootCloseReason::Gone);
    world.end().await;
}

/// ISV-035, ISV-050 and ISV-016: with `ground.player_drop` a drop removes the count from the
/// place and makes a bundle at the character holding it with its durability; items and states
/// with `no_drop` or `no_trade` cannot be dropped.
#[tokio::test]
async fn isv_035_050_player_drop_makes_a_bundle_and_obeys_no_drop_and_no_trade() {
    let _timed = Timed::start("player_drop");
    player_drop(true).await;
}

/// ISV-035: with `ground.player_drop` false every drop is `not_allowed` and nothing changes.
#[tokio::test]
async fn isv_035_player_drop_switched_off_refuses_every_drop() {
    let _timed = Timed::start("player_drop_off");
    player_drop(false).await;
}

/// The bundle of a successful drop: its `LootAvailable` among the messages before the result.
fn dropped_bundle(messages: &[ServerMessage]) -> EntityId {
    messages
        .iter()
        .find_map(|message| match message {
            ServerMessage::LootAvailable(value) => Some(value.bundle),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the drop made no bundle: {messages:?}"))
}

/// The ground item-log rows of `zone` since the last take.
async fn ground_log(world: &World, zone: u16) -> Vec<cs_storage::ItemLogEntry> {
    let reply = timeout(
        WATCHDOG,
        world
            .server()
            .test_combat(WORLD, zone, CombatTestCommand::TakeGroundLog),
    )
    .await
    .expect("the zone did not process the test command")
    .expect("the zone refused the test command");
    let CombatTestReply::ItemLog(rows) = reply else {
        panic!("expected the ground log, got {reply:?}");
    };
    rows
}

fn expired(rows: &[cs_storage::ItemLogEntry]) -> Vec<&cs_storage::ItemLogEntry> {
    rows.iter()
        .filter(|row| row.kind == cs_storage::ItemLogKind::Expire)
        .collect()
}

/// ISV-051 (Q-1694): a zone holds at most `ground.max_bundles` bundles. With the cap at 3, a
/// fourth drop first expires the zone's oldest bundle as if its lifetime had ended: the player
/// who had it open gets `LootClosed { gone }` before the new bundle appears, a nearby player sees
/// it despawn, and the item log gets its `expire` row. Splits and whole drops count alike. The
/// cap is per zone: a drop in another zone expires nothing in either.
#[tokio::test]
async fn isv_051_q1694_a_drop_beyond_max_bundles_expires_the_zones_oldest_bundle() {
    let _timed = Timed::start("max_bundles");
    let world =
        Ground::new("[ground]\nplayer_drop = true\ndrop_owner_time = 0\nlifetime = 600\nmax_bundles = 3\n")
            .start()
            .await;
    let items = [slot(0, 1001, 3, 43, 0), slot(1, 2001, 1, 0, 0)];
    let away_items = [slot(0, 2001, 1, 0, 0)];
    let dropper_id = world.player(seed("Dropper", &items, 0)).await;
    let watcher_id = world.player(seed("Watcher", &[], 0)).await;
    let away_id = world.player(seed("Faraway", &away_items, 0)).await;

    // Faraway goes to zone 2 before anything is dropped.
    let (mut away, _, _) = world.join("Faraway", away_id).await;
    away.gm_command("goto 2 6 4").unwrap();
    let (mut moved, mut answered) = (None, false);
    while moved.is_none() || !answered {
        match message(&mut away, Some).await {
            ServerMessage::ZoneChange(change) => moved = Some(change.zone),
            ServerMessage::GmResult(result) => {
                assert!(result.ok, "{result:?}");
                answered = true;
            }
            _ => {}
        }
    }
    assert_eq!(moved, Some(2));
    away.zone_ready(2).await.unwrap();

    let (mut dropper, _, _) = world.join("Dropper", dropper_id).await;
    let (mut watcher, watcher_entity, _) = world.join("Watcher", watcher_id).await;
    world.storage_barrier().await;

    // Three bundles in zone 1: two splits and the rest of the stack.
    let mut bundles = Vec::new();
    for (seq, count) in [(1, 1), (2, 1), (3, 0)] {
        dropper.drop_item(drop_request(seq, &items[0], count)).unwrap();
        bundles.push(dropped_bundle(&results(&mut dropper, seq, ItemCode::Ok).await));
    }
    assert!(bundles.is_sorted(), "{bundles:?}");
    let oldest = bundles[0];
    watcher.open_loot(oldest).unwrap();
    assert_eq!(
        contents(&mut watcher, oldest).await.entries,
        [LootEntry {
            index: 0,
            item: 1001,
            count: 1
        }]
    );
    assert!(expired(&ground_log(&world, 1).await).is_empty());

    // Zone 1 is full, zone 2 is not: a drop there expires nothing anywhere.
    away.drop_item(drop_request(1, &away_items[0], 0)).unwrap();
    let elsewhere = dropped_bundle(&results(&mut away, 1, ItemCode::Ok).await);
    assert!(!bundles.contains(&elsewhere));
    assert!(expired(&ground_log(&world, 2).await).is_empty());
    assert!(expired(&ground_log(&world, 1).await).is_empty());
    zone_barrier(&mut watcher, watcher_entity, |message| {
        matches!(
            message,
            ServerMessage::LootClosed(_) | ServerMessage::EntityDespawn(_)
        )
    })
    .await;

    // A fourth bundle in zone 1: the oldest expires first.
    dropper.drop_item(drop_request(4, &items[1], 0)).unwrap();
    let seen = results(&mut dropper, 4, ItemCode::Ok).await;
    let newest = dropped_bundle(&seen);
    let despawned = |message: &ServerMessage| {
        matches!(message, ServerMessage::EntityDespawn(gone)
            if gone.id == oldest && gone.reason == EntityDespawnReason::Left)
    };
    if !seen.iter().any(despawned) {
        // A despawn the interest update defers arrives with the next tick.
        world.tick_zone(WORLD, 1, 1).await.unwrap();
        message(&mut dropper, |message| despawned(&message).then_some(())).await;
    }
    let mut closed_first = None;
    message(&mut watcher, |message| match message {
        ServerMessage::LootClosed(closed) => {
            assert_eq!((closed.bundle, closed.reason), (oldest, LootCloseReason::Gone));
            closed_first.get_or_insert(true);
            None
        }
        ServerMessage::LootAvailable(value) if value.bundle == newest => {
            closed_first.get_or_insert(false);
            Some(())
        }
        _ => None,
    })
    .await;
    assert_eq!(
        closed_first,
        Some(true),
        "the oldest closes before the new bundle appears"
    );
    let rows = ground_log(&world, 1).await;
    let rows = expired(&rows);
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = rows[0];
    assert_eq!(
        (row.from.clone(), row.to.clone(), row.zone, row.money),
        (
            Some(cs_storage::ItemParty::Bundle(oldest)),
            Some(cs_storage::ItemParty::Discarded),
            1,
            0
        )
    );
    let item = row.item.as_ref().unwrap();
    assert_eq!((item.item, item.count, item.durability), (1001, 1, 43));
    assert_ne!(item.serial, items[0].item.serial, "a split gets a new serial");
    assert!(expired(&ground_log(&world, 2).await).is_empty());

    // The expired bundle is gone; the other two and the new one stay.
    dropper.take_loot(5, oldest, Some(0)).unwrap();
    results(&mut dropper, 5, ItemCode::Stale).await;
    for (seq, bundle) in [(6, bundles[1]), (7, bundles[2]), (8, newest)] {
        dropper.open_loot(bundle).unwrap();
        assert_eq!(contents(&mut dropper, bundle).await.entries.len(), 1, "{seq}");
    }
    world.end().await;
}

async fn party_sees(enabled: bool) {
    let world = Ground::new(&format!(
        "[ground]\nplayer_drop = true\nparty_sees = {enabled}\ndrop_owner_time = 10\n"
    ))
    .start()
    .await;
    let item = slot(0, 2001, 1, 0, 0);
    let finder = world.player(seed("Finder", std::slice::from_ref(&item), 0)).await;
    let peer_id = world.player(seed("Peer", &[], 0)).await;
    let (mut owner, _, _) = world.join("Finder", finder).await;
    let (mut peer, _, _) = world.join("Peer", peer_id).await;
    owner.drop_item(drop_request(1, &item, 0)).unwrap();
    let id = results(&mut owner, 1, ItemCode::Ok)
        .await
        .iter()
        .find_map(|msg| match msg {
            ServerMessage::LootAvailable(loot) => Some(loot.bundle),
            _ => None,
        })
        .unwrap();
    // Not an owner: the peer may not open it.
    peer.open_loot(id).unwrap();
    assert_eq!(closed(&mut peer).await, LootCloseReason::NotAllowed);

    owner.party_invite(PartyInvite { name: "Peer".into() }).unwrap();
    let invite = message(&mut peer, |msg| match msg {
        ServerMessage::PartyInvited(invite) => Some(invite),
        _ => None,
    })
    .await;
    peer.party_answer(PartyAnswer {
        from: invite.from,
        accept: true,
        blocked: false,
    })
    .unwrap();
    message(&mut peer, |msg| {
        matches!(msg, ServerMessage::PartyInfo(_)).then_some(())
    })
    .await;
    world.tick_zone(WORLD, 1, 1).await.unwrap();

    if enabled {
        let available = message(&mut peer, |msg| match msg {
            ServerMessage::LootAvailable(loot) => Some(loot.bundle),
            _ => None,
        })
        .await;
        assert_eq!(available, id);
        peer.open_loot(id).unwrap();
        assert_eq!(contents(&mut peer, id).await.entries[0].item, 2001);
        // Leaving the party ends seeing it: the open bundle closes and it despawns.
        peer.party_leave().unwrap();
        message(&mut peer, |msg| {
            matches!(msg, ServerMessage::PartyRemoved(_)).then_some(())
        })
        .await;
        world.tick_zone(WORLD, 1, 1).await.unwrap();
        assert_eq!(closed(&mut peer).await, LootCloseReason::NotAllowed);
        let despawn = message(&mut peer, |msg| match msg {
            ServerMessage::EntityDespawn(despawn) if despawn.id == id => Some(despawn),
            _ => None,
        })
        .await;
        assert_eq!(despawn.reason, EntityDespawnReason::OutOfRange);
    } else {
        peer.open_loot(id).unwrap();
        let reason = message(&mut peer, |msg| match msg {
            ServerMessage::LootAvailable(loot) if loot.bundle == id => {
                panic!("a solo claim was shown to the party")
            }
            ServerMessage::LootClosed(closed) => Some(closed.reason),
            _ => None,
        })
        .await;
        assert_eq!(reason, LootCloseReason::NotAllowed);
    }
    world.end().await;
}

/// ISV-051: with `ground.party_sees` a member of an owner's party sees the bundle while the
/// claim lasts, and stops seeing it on leaving the party.
#[tokio::test]
async fn isv_051_party_of_an_owner_sees_the_bundle_when_party_sees_is_on() {
    let _timed = Timed::start("party_sees");
    party_sees(true).await;
}

/// ISV-051: without `ground.party_sees` the owner's party does not see a claimed bundle.
#[tokio::test]
async fn isv_051_party_of_an_owner_does_not_see_the_bundle_when_party_sees_is_off() {
    let _timed = Timed::start("party_sees_off");
    party_sees(false).await;
}

/// Kill the NPC as Hunter (money 11), with Watcher in view, take its 7 money under `money_rule`
/// (a `money_bonus` entry, or none for the default rule), and check the credit and the bonus.
async fn money_bonus_case(money_rule: &str, credit: u64, times: Option<u16>) {
    use cs_bot::proto::MoneyBonus;

    let rules = RULES.replacen("return {", &format!("return {{{money_rule}"), 1);
    let world = Ground {
        rules: &rules,
        ..Ground::new("")
    }
    .start()
    .await;
    let hunter_id = world.player(seed("Hunter", &[], 11)).await;
    let watcher_id = world.player(seed("Watcher", &[], 0)).await;
    let (mut hunter, hunter_entity, entry) = world.join("Hunter", hunter_id).await;
    let (mut watcher, watcher_entity, _) = world.join("Watcher", watcher_id).await;
    let npc = entry.npcs().next().unwrap().id;
    kill(&world, &mut hunter, npc).await;
    let bundle = bundle_spawn(&mut hunter, Some(npc)).await;
    hunter.take_loot(1, bundle.id, None).unwrap();
    let messages = results(&mut hunter, 1, ItemCode::Ok).await;
    // The credit is the rule's amount: the `InventoryUpdate` reports 11 + credit.
    let credit_at = messages
        .iter()
        .position(
            |m| matches!(m, ServerMessage::InventoryUpdate(update) if update.money == Some(11 + credit)),
        )
        .unwrap();
    let bonuses: Vec<_> = messages
        .iter()
        .enumerate()
        .filter_map(|(index, message)| match message {
            ServerMessage::MoneyBonus(bonus) => Some((index, bonus.clone())),
            _ => None,
        })
        .collect();
    if let Some(times) = times {
        let expected = MoneyBonus {
            id: hunter_entity,
            times,
        };
        assert!(
            matches!(bonuses.as_slice(), [(index, bonus)] if *index < credit_at && *bonus == expected),
            "{messages:?}"
        );
        let observed = message(&mut watcher, |message| match message {
            ServerMessage::MoneyBonus(bonus) => Some(bonus),
            ServerMessage::InventoryUpdate(update) => panic!("a viewer was credited: {update:?}"),
            _ => None,
        })
        .await;
        assert_eq!(observed, expected);
    } else {
        assert!(bonuses.is_empty(), "{messages:?}");
    }
    session_barrier(&mut hunter, |message| {
        matches!(message, ServerMessage::MoneyBonus(_))
    })
    .await;
    zone_barrier(&mut watcher, watcher_entity, |message| {
        matches!(message, ServerMessage::MoneyBonus(_))
    })
    .await;
    world.end().await;
}

const BONUS_RULE: &str = r#"
    money_bonus = function(player, amount)
        assert(player.kind == "player" and player.name == "Hunter" and player.money == 11)
        assert(amount == 7)
        return { amount = amount * 5, bonus = 5 }
    end,"#;

/// HLS-020: money credited as `loot_money` goes through `money_bonus(player, amount)`: the player
/// gets the returned amount, and a bonus of 2 or more sends `MoneyBonus { id, times }` to the
/// player and its viewers before the `InventoryUpdate` with the money. HLS-030: the rule sees the
/// player and the amount.
#[tokio::test]
async fn hls_020_money_bonus_precedes_the_credit_for_the_receiver_and_its_viewers() {
    let _timed = Timed::start("money_bonus");
    money_bonus_case(BONUS_RULE, 35, Some(5)).await;
}

/// HLS-021: the default rule, and a result out of range (bonus 10,001), credit the amount
/// unchanged and send no `MoneyBonus`.
#[tokio::test]
async fn hls_021_default_and_invalid_money_bonus_credit_the_amount_without_a_bonus() {
    let _timed = Timed::start("money_bonus_default");
    money_bonus_case("", 7, None).await;
    money_bonus_case(
        "\n    money_bonus = function() return { amount = 99, bonus = 10001 } end,",
        7,
        None,
    )
    .await;
}

/// T-MSG-63 (`MoneyBonus`, the note "4B, money bonus"): with a test `money_bonus` rule, the
/// receiver gets `MoneyBonus` before the `InventoryUpdate { reason: pick_up }` that reports the
/// money, and a viewer gets the same `MoneyBonus` and no `InventoryUpdate`. The credited amount
/// arrives only in the update (the receiver's balance is not raised by `MoneyBonus` itself).
#[tokio::test]
async fn t_msg_63_money_bonus_precedes_the_receivers_update_and_reaches_a_viewer() {
    use cs_bot::proto::MoneyBonus;

    let _timed = Timed::start("t_msg_63");
    let rules = RULES.replacen("return {", &format!("return {{{BONUS_RULE}"), 1);
    let world = Ground {
        rules: &rules,
        ..Ground::new("")
    }
    .start()
    .await;
    let hunter_id = world.player(seed("Hunter", &[], 11)).await;
    let watcher_id = world.player(seed("Watcher", &[], 0)).await;
    let (mut hunter, hunter_entity, entry) = world.join("Hunter", hunter_id).await;
    let (mut watcher, watcher_entity, _) = world.join("Watcher", watcher_id).await;
    let npc = entry.npcs().next().unwrap().id;
    kill(&world, &mut hunter, npc).await;
    let bundle = bundle_spawn(&mut hunter, Some(npc)).await;
    // Whatever the viewer was sent for the kill and the bundle comes before the take.
    zone_barrier(&mut watcher, watcher_entity, |message| {
        matches!(message, ServerMessage::MoneyBonus(_))
    })
    .await;
    hunter.take_loot(1, bundle.id, None).unwrap();
    let bonus = MoneyBonus {
        id: hunter_entity,
        times: 5,
    };
    let money = |messages: &[ServerMessage]| -> Vec<ServerMessage> {
        messages
            .iter()
            .filter(|message| {
                matches!(
                    message,
                    ServerMessage::MoneyBonus(_) | ServerMessage::InventoryUpdate(_)
                )
            })
            .cloned()
            .collect()
    };
    let received = money(&results(&mut hunter, 1, ItemCode::Ok).await);
    assert!(
        matches!(received.as_slice(), [ServerMessage::MoneyBonus(first), ServerMessage::InventoryUpdate(update)]
            if *first == bonus && update.reason == InventoryReason::PickUp && update.money == Some(11 + 35)),
        "{received:?}"
    );
    let mut observed = Vec::new();
    watcher.target_hp(watcher_entity).unwrap();
    message(&mut watcher, |message| match message {
        ServerMessage::TargetHp(reply) if reply.id == watcher_entity => Some(()),
        other => {
            observed.push(other);
            None
        }
    })
    .await;
    assert_eq!(money(&observed), [ServerMessage::MoneyBonus(bonus)]);
    drop((hunter, watcher));
    world.end().await;
}
