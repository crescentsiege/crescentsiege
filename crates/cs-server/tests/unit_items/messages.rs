//! Scenario tests of specs/32 for the item side of the world messages: which worn slots each
//! receiver is sent (T-MSG-10) and the `wear` field of `EntityLooks` and `EntitySpawn` (T-MSG-14).

use cs_bot::proto::{EquipmentEntry, InventoryReason, WearEntry};

use super::inventory::{AREAS, SLOTS};
use super::*;

/// Worn slots: a shown head slot and a ring slot nobody else sees (`shown = false`).
const LOOK_SLOTS: &str = r#"
[[row]]
id = 3
key = 'head'
[[row]]
id = 7
key = 'ring'
shown = false
"#;

/// Two helmets for the head slot and a ring.
const LOOK_ITEMS: &str = r#"
[[row]]
id = 3001
name = 'items.helmet'
category = 'armour'
slots = [3]
[[row]]
id = 3002
name = 'items.ring'
category = 'armour'
slots = [7]
[[row]]
id = 3003
name = 'items.other_helmet'
category = 'armour'
slots = [3]
"#;

/// Every message queued for `bot` before a zone round trip.
async fn collect(bot: &mut Bot, entity: EntityId) -> Vec<ServerMessage> {
    bot.target_hp(entity).unwrap();
    let mut seen = Vec::new();
    message(bot, |message| match message {
        ServerMessage::TargetHp(reply) if reply.id == entity => Some(()),
        other => {
            seen.push(other);
            None
        }
    })
    .await;
    seen
}

/// Equipment entries as (slot, item), ordered by slot.
fn worn(entries: &[EquipmentEntry]) -> Vec<(u8, u32)> {
    let mut worn: Vec<_> = entries.iter().map(|entry| (entry.slot, entry.item)).collect();
    worn.sort_unstable();
    worn
}

/// T-MSG-10 (ITM-032, the note "Which slots are sent"): with a ring and a helmet worn, the
/// owner's `CharState` (in `EnterWorld`) and its `EntityLooks` carry both; a second client's
/// `EntitySpawn` and `EntityLooks` of that player carry only the helmet.
#[tokio::test]
async fn t_msg_10_owner_gets_every_worn_slot_and_others_only_the_shown_ones() {
    let _timed = Timed::start("t_msg_10");
    let manifest = manifest(&["looks"]);
    let world = World::start(&[
        ("profile/profile.toml", &manifest),
        ("tables/inventory_areas.toml", AREAS),
        ("tables/equipment_slots.toml", LOOK_SLOTS),
        ("tables/items.toml", LOOK_ITEMS),
        ("profile/rules/regen.luau", NO_REGEN),
    ])
    .await;
    let wearer = world
        .player(Seed::new(
            "Wearer",
            vec![
                instance(0, 3, 61, 3001, 1),
                instance(0, 7, 62, 3002, 1),
                instance(1, 0, 63, 3003, 1),
            ],
        ))
        .await;
    let viewer = world.player(Seed::new("Viewer", vec![])).await;

    // The owner's `CharState` carries every worn slot.
    let mut login = world.connect().unwrap();
    login.hello(hello(Role::Login)).await.unwrap().unwrap();
    login.login("Wearer", PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(WORLD).await.unwrap();
    let mut owner = world.connect_world(WORLD).unwrap();
    owner.hello(hello(Role::World)).await.unwrap().unwrap();
    owner.ticket(&ticket.ticket).await.unwrap();
    let entered = owner.select_character(wearer.0).await.unwrap();
    assert_eq!(worn(&entered.self_state.equipment), [(3, 3001), (7, 3002)]);
    owner.zone_ready(entered.zone).await.unwrap();
    let id = entered.entity;

    // The second client's `EntitySpawn` of the wearer carries the helmet only.
    let (mut other, other_id, entry) = world.join("Viewer", viewer).await;
    let spawn = entry.entities.iter().find(|spawn| spawn.id == id).unwrap();
    assert_eq!(worn(&spawn.equipment), [(3, 3001)]);

    // A helmet change: the owner's `EntityLooks` carries both slots, the viewer's the helmet.
    move_item(&owner, 1, 63, (1, 0), (0, 3), 0);
    let looks = result(&mut owner, 1, ItemCode::Ok).await.looks.unwrap();
    assert_eq!(looks.id, id);
    assert_eq!(worn(&looks.equipment), [(3, 3003), (7, 3002)]);
    let seen = message(&mut other, |message| match message {
        ServerMessage::EntityLooks(looks) => Some(looks),
        _ => None,
    })
    .await;
    assert_eq!(seen.id, id);
    assert_eq!(worn(&seen.equipment), [(3, 3003)]);
    zone_barrier(&mut other, other_id, |message| {
        matches!(message, ServerMessage::EntityLooks(_))
    })
    .await;
    drop((owner, other));
    world.end().await;
}

const BAND_ITEMS: &str = r#"
[[row]]
id = 1001
name = 'items.wear_weapon'
category = 'weapon'
slots = [0]
durability_max = 100
[[row]]
id = 1005
name = 'items.back'
slots = [9]
"#;

/// Every landed strike wears the weapon by 10.
const BAND_RULES: &str = r#"
return {
    hit_chance = function() return 'normal' end,
    damage = function() return {hp=5, mp=0, attacker_hp=0, attacker_mp=0, stun=0} end,
    wear_amount = function(event, c, item, amount)
        if event == 'attack' then return 10 end
        return 0
    end,
}
"#;

/// T-MSG-14 (`EntityLooks.wear`, ISV-041): a worn item whose durability crosses a value of
/// `items.durability_look_bands` sends `EntityLooks` with `wear` to the owner and to a viewer;
/// with no bands configured `wear` is absent from `EntitySpawn` and `EntityLooks`, and the same
/// loss sends no `EntityLooks`.
#[tokio::test]
async fn t_msg_14_look_bands_send_wear_and_no_bands_leave_it_absent() {
    let _timed = Timed::start("t_msg_14");
    for banded in [true, false] {
        let manifest = manifest(&["looks", "items"]);
        let values = if banded {
            "durability_look_bands = [50]\n"
        } else {
            "durability_notify_step = 1\n"
        };
        let world = World::start(&[
            ("profile/profile.toml", &manifest),
            ("profile/items.toml", values),
            ("tables/inventory_areas.toml", AREAS),
            ("tables/equipment_slots.toml", SLOTS),
            ("tables/items.toml", BAND_ITEMS),
            (
                "tables/npc_templates.toml",
                include_str!("../zone/combat_npcs.toml"),
            ),
            ("tables/npc_combat.toml", include_str!("../zone/combat_rows.toml")),
            (
                "zones/synthetic.cszsrv",
                include_str!("../zone/combat_spawns.toml"),
            ),
            ("profile/rules/wear.luau", BAND_RULES),
            ("profile/rules/regen.luau", NO_REGEN),
        ])
        .await;
        let wearer = world
            .player(Seed::new(
                "Wearer",
                vec![
                    with_durability(instance(0, 0, 71, 1001, 1), 55),
                    instance(1, 0, 72, 1005, 1),
                ],
            ))
            .await;
        let viewer = world.player(Seed::new("Viewer", vec![])).await;
        let (mut bot, player, _) = world.join("Wearer", wearer).await;
        let (mut other, other_id, entry) = world.join("Viewer", viewer).await;
        let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
        let wear = |percent| banded.then(|| vec![WearEntry { slot: 0, percent }]);
        let spawn = entry.entities.iter().find(|spawn| spawn.id == player).unwrap();
        assert_eq!(spawn.wear, wear(55), "banded {banded}");

        // 55 -> 45 crosses the band at 50.
        world
            .applied(CombatTestCommand::Strike {
                attacker: player,
                target: npc,
            })
            .await;
        for (receiver, entity, owner) in [(&mut bot, player, true), (&mut other, other_id, false)] {
            let seen = collect(receiver, entity).await;
            let updates: Vec<_> = seen
                .iter()
                .filter_map(|message| match message {
                    ServerMessage::InventoryUpdate(update) => Some(update),
                    _ => None,
                })
                .collect();
            if owner {
                assert!(
                    matches!(updates.as_slice(), [update] if update.reason == InventoryReason::Wear
                        && update.changes[0].inst.as_ref().unwrap().durability == 45),
                    "{seen:?}"
                );
            } else {
                assert!(updates.is_empty(), "{seen:?}");
            }
            let looks: Vec<_> = seen
                .iter()
                .filter_map(|message| match message {
                    ServerMessage::EntityLooks(looks) => Some((looks.id, looks.wear.clone())),
                    _ => None,
                })
                .collect();
            if banded {
                assert_eq!(looks, [(player, wear(45))], "owner {owner}");
            } else {
                assert!(looks.is_empty(), "owner {owner}: {seen:?}");
            }
        }

        // An equipment change carries the current wear, or none without bands.
        move_item(&bot, 1, 72, (1, 0), (0, 9), 0);
        let looks = result(&mut bot, 1, ItemCode::Ok).await.looks.unwrap();
        assert_eq!(looks.wear, wear(45), "banded {banded}");
        let seen = message(&mut other, |message| match message {
            ServerMessage::EntityLooks(looks) => Some(looks),
            _ => None,
        })
        .await;
        assert_eq!((seen.id, seen.wear), (player, wear(45)));
        drop((bot, other));
        world.end().await;
    }
}
