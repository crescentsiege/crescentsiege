//! ISV-130: the GM item commands.

use cs_bot::proto::{GmResult, InventoryReason, LootAvailable};

use super::*;

const ITEMS: &str = "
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
";

async fn command(bot: &mut Bot, line: &str) -> GmResult {
    bot.gm_command(line).unwrap();
    message(bot, |message| match message {
        ServerMessage::GmResult(result) => Some(result),
        _ => None,
    })
    .await
}

/// A command that must succeed, and the message `pick` takes, sent before or after its reply.
async fn command_and<T>(bot: &mut Bot, line: &str, pick: impl Fn(ServerMessage) -> Option<T>) -> T {
    bot.gm_command(line).unwrap();
    let mut picked = None;
    let mut replied = false;
    message(bot, |message| {
        match message {
            ServerMessage::GmResult(result) => {
                assert!(result.ok, "{line}: {result:?}");
                replied = true;
            }
            other => {
                if picked.is_none() {
                    picked = pick(other);
                }
            }
        }
        (replied && picked.is_some()).then_some(())
    })
    .await;
    picked.unwrap()
}

/// ISV-130: `equip`, `give`, `take`, `money`, `durability`, `state`, `droptest` need the GM
/// level, `inventory` the helper level and `drop` the administrator level; below its level a
/// command is unknown. A target of a higher level is answered as an absent player. The
/// commands act through the server's item code: a grant has reason `gm` and obeys weight and
/// the money limit, `equip` checks requirements unless the caller is an administrator,
/// `durability` 0 breaks an item with `break_at_zero`, `droptest` rolls a table without
/// making anything and `drop` makes a bundle without a corpse that the caller owns.
///
/// The `itemlog` command reads the item log from the database file, which the harness does
/// not have; the socket test `t_isv_14` covers it.
#[tokio::test]
async fn isv_130_gm_item_commands_obey_levels_and_act_through_the_item_rules() {
    let _timed = Timed::start("gm_commands");
    let manifest = manifest(&["looks", "items"]);
    let world = World::start(&[
        ("profile/profile.toml", &manifest),
        (
            "profile/items.toml",
            "durability_look_bands = [50]\n[inventory]\ncapacity = 1\nmoney_max = 40\n",
        ),
        ("tables/items.toml", ITEMS),
        (
            "tables/item_states.toml",
            "[[row]]\nid = 7\nkey = 'bound'\nflags = ['no_drop']\n",
        ),
        ("tables/drop_tables.toml", "[[row]]\nid = 11\n[[row]]\nid = 12\n"),
        (
            "tables/drop_entries.toml",
            "[[row]]\ntable = 11\nindex = 0\nkind = 'item'\nvalue = 1001\nchance = 1000000\n\
             [[row]]\ntable = 12\nindex = 0\nkind = 'produce'\nvalue = 21\nchance = 1000000\n",
        ),
        (
            "tables/production.toml",
            "[[row]]\ncode = 21\nindex = 0\nitem = 1002\nweight = 1\nlevel_min = 1\nnation = 1\n",
        ),
    ])
    .await;
    let mut ids = Vec::new();
    for (name, level) in [
        ("Ordinary", GmLevel::Player),
        ("Guide", GmLevel::Helper),
        ("Operator", GmLevel::GameMaster),
        ("Director", GmLevel::Administrator),
    ] {
        ids.push(world.player(Seed::new(name, Vec::new()).gm(level)).await);
    }
    let (mut ordinary, _, _) = world.join("Ordinary", ids[0]).await;
    let (mut guide, _, _) = world.join("Guide", ids[1]).await;
    let (mut operator, _, _) = world.join("Operator", ids[2]).await;
    let (mut director, _, _) = world.join("Director", ids[3]).await;

    // Below its level a command is unknown.
    let unknown = GmResult {
        ok: false,
        text: "unknown command".into(),
    };
    assert_eq!(command(&mut ordinary, "inventory").await, unknown);
    for line in [
        "equip 0 1001",
        "give 1001",
        "take 1001",
        "money 25",
        "durability 0 50",
        "state 1 0 bound",
        "droptest 11",
    ] {
        assert_eq!(command(&mut guide, line).await, unknown, "{line}");
    }
    assert_eq!(command(&mut operator, "drop 11").await, unknown);
    // A target above the caller is answered exactly as a player that does not exist.
    for (higher, absent) in [
        ("equip 0 1001 Director", "equip 0 1001 Missing"),
        ("give 1001 Director", "give 1001 Missing"),
        ("take 1001 Director", "take 1001 Missing"),
        ("money 4 Director", "money 4 Missing"),
        ("inventory Director", "inventory Missing"),
        ("durability 0 50 Director", "durability 0 50 Missing"),
        ("state 1 0 bound Director", "state 1 0 bound Missing"),
    ] {
        let hidden = command(&mut operator, higher).await;
        assert!(!hidden.ok, "{higher}: {hidden:?}");
        assert_eq!(hidden, command(&mut operator, absent).await, "{higher}");
    }
    assert!(gm(&mut guide, "inventory").await.contains("Guide inventory"));
    assert!(
        gm(&mut guide, "inventory Ordinary")
            .await
            .contains("Ordinary inventory")
    );

    // give, state, equip and durability change the instance through the item code.
    let granted = command_and(&mut operator, "give 1001", inventory_update).await;
    let serial = granted.changes[0].inst.as_ref().unwrap().serial;
    assert_eq!(granted.reason, InventoryReason::Gm);
    let changed = command_and(&mut operator, "state 1 0 bound", inventory_update).await;
    assert_eq!(changed.changes[0].inst.as_ref().unwrap().state, 7);
    let equipped = command_and(&mut operator, "equip 0 1001", inventory_update).await;
    let worn = equipped
        .changes
        .iter()
        .find(|change| change.pos.area == 0)
        .unwrap()
        .inst
        .as_ref()
        .unwrap();
    assert_eq!((worn.serial, worn.state), (serial, 7));
    let wear = command_and(&mut operator, "durability 0 40", inventory_update).await;
    assert_eq!(wear.reason, InventoryReason::Wear);
    assert_eq!(wear.changes[0].inst.as_ref().unwrap().durability, 40);

    gm(&mut operator, "give 1001").await;
    gm(&mut operator, "take 1001").await;
    let inventory = gm(&mut operator, "inventory").await;
    assert!(
        inventory.contains(&format!("0:0 item 1001 x1 serial {serial}")),
        "{inventory}"
    );
    assert!(!inventory.contains("1:0 item"), "{inventory}");
    let broken = command_and(&mut operator, "durability 0 0", inventory_update).await;
    assert_eq!(broken.reason, InventoryReason::Wear);
    assert!(broken.changes[0].inst.is_none());
    assert_eq!(broken.notice.unwrap().text, "items.broken");

    // money sets or adjusts within 0..=money_max; the item checks refuse by name.
    for line in ["money 25", "money +10", "money -5"] {
        gm(&mut operator, line).await;
    }
    for (line, error) in [
        ("give 1003", "TooHeavy"),
        ("money +11", "MoneyLimit"),
        ("money -31", "NotEnoughMoney"),
        ("take 1001", "Unavailable"),
        ("equip 0 1004", "Requirements"),
    ] {
        let result = command(&mut operator, line).await;
        assert!(!result.ok && result.text.contains(error), "{line}: {result:?}");
    }
    assert!(gm(&mut operator, "inventory").await.contains("money 30"));
    // An administrator's grant and equip skip the weight and requirement checks.
    gm(&mut director, "give 1003").await;
    gm(&mut director, "equip 0 1004").await;

    // droptest rolls and reports; nothing is made.
    let preview = gm(&mut operator, "droptest 11 3").await;
    assert!(preview.contains("item 1001 x3"), "{preview}");
    let preview = gm(&mut operator, "droptest 12").await;
    assert!(preview.contains("item 1002 x1"), "{preview}");
    session_barrier(&mut operator, |message| {
        matches!(message, ServerMessage::LootAvailable(_))
    })
    .await;
    // A table the drop data does not hold is refused before any roll.
    let missing = command(&mut director, "drop 99").await;
    assert!(
        !missing.ok && missing.text.contains("unknown drop table"),
        "{missing:?}"
    );
    // drop makes a real bundle, owned by the caller and tied to no corpse.
    let loot: LootAvailable = command_and(&mut director, "drop 11", |message| match message {
        ServerMessage::LootAvailable(available) => Some(available),
        _ => None,
    })
    .await;
    assert!(loot.corpse.is_none());
    operator.take_loot(1, loot.bundle, Some(0)).unwrap();
    let refused = message(&mut operator, |message| match message {
        ServerMessage::ItemResult(result) => Some(result.code),
        _ => None,
    })
    .await;
    assert_eq!(refused, ItemCode::NotAllowed);
    world.end().await;
}
