//! T-IWN-04 (IWN-012, MAP-406 shape, Q-1579, Q-1580): profile equip refusal rows that read ISV-140's shared
//! `item_check_values` (`check.*`), the player's base stats and the shared `can_equip` (`requirement_failed`)
//! print their own texts on every equip path, and send nothing; a slot outside the item's `slots` refuses
//! silently. A synthetic profile, items and rules only.

use super::*;
use cs_client::session::messages::StatValue;

const ARMOUR: u32 = 501;
const WEAPON: u32 = 502;
const LOCKED: u32 = 503;
const CLASSED: u32 = 504;
const PLAIN: u32 = 505;
const BARRED: u32 = 506;
/// The synthetic item kind the scripted `can_equip` refuses.
const BARRED_KIND: u16 = 9;
/// The synthetic item kind the rule keeps from class 1.
const CLASSED_KIND: u16 = 7;
/// A light weapon above the character's level that needs dexterity, not level (Q-1580).
const DAGGER: u32 = 507;
/// Head pieces within and beyond the character's strength.
const HELM: u32 = 508;
const HEAVY_HELM: u32 = 509;
const STR: u16 = 1;
const INT: u16 = 2;
const DEX: u16 = 3;
/// Worn slots: the right hand and the ring have cells in the fixture layout; the head has none.
const RIGHT_HAND: u32 = 0;
const HEAD: u32 = 2;
/// The synthetic consumable kind, the only one the scripted rule tests the level of.
const CONSUMABLE_KIND: u16 = 5;

/// The engine's `items` columns, restated, plus two requirement columns of the synthetic profile.
const ITEMS_SCHEMA: &str = r#"
column = [
    { name = "id", type = "u32", key = true, min = 1 },
    { name = "name", type = "text" },
    { name = "description", type = "text", nullable = true },
    { name = "icon", type = "asset", kinds = ["texture"], nullable = true },
    { name = "category", type = "enum", values = ["other", "weapon", "shield", "armour", "accessory", "consumable", "ammunition", "currency"], default = "other" },
    { name = "kind", type = "u16", default = 0 },
    { name = "variant_set", type = "u16", nullable = true },
    { name = "model", type = "u32", nullable = true },
    { name = "slots", type = "list<u8>", max_items = 8, default = [] },
    { name = "blocks", type = "list<u8>", max_items = 8, default = [] },
    { name = "grade", type = "u8", default = 0 },
    { name = "stack_max", type = "u32", min = 1, max = 2147483647, default = 1 },
    { name = "weight", type = "u32", default = 0 },
    { name = "price", type = "u64", default = 0 },
    { name = "durability_max", type = "u32", default = 0 },
    { name = "races", type = "list<u16>", max_items = 32, default = [] },
    { name = "classes", type = "list<u16>", max_items = 64, default = [] },
    { name = "level_min", type = "u16", default = 0 },
    { name = "level_max", type = "u16", default = 0 },
    { name = "attack", type = "i32", default = 0 },
    { name = "defence", type = "i32", default = 0 },
    { name = "attack_interval", type = "f32", min = 0, max = 60, default = 0 },
    { name = "reach", type = "f32", min = 0, max = 100, default = 0 },
    { name = "glow_effect", type = "ref", table = "effects", nullable = true },
    { name = "trail_colour", type = "array<u8, 4>", nullable = true },
    { name = "hit_effect", type = "ref", table = "effects", nullable = true },
    { name = "effect_plug", type = "asset", kinds = ["effect"], nullable = true },
    { name = "effect_plug_gated", type = "bool", default = false },
    { name = "swing_sound", type = "ref", table = "sound", nullable = true },
    { name = "struck_sound", type = "ref", table = "sound", nullable = true },
    { name = "use_skill", type = "u32", nullable = true },
    { name = "flags", type = "flags", values = ["no_trade", "no_sell", "no_store", "no_mail", "no_repair", "break_at_zero", "no_destroy", "no_drop", "no_store_merge"], default = [] },
    { name = "capacity", type = "u16", min = 0, max = 1024, default = 0 },
    { name = "use_consume", type = "u32", default = 0 },
    { name = "use_cooldown", type = "f32", min = 0, max = 86400, default = 0 },
    { name = "cooldown_group", type = "u16", default = 0 },
    { name = "use_dead", type = "bool", default = false },
    { name = "wear", type = "enum", values = ["auto", "none", "attack", "defence"], default = "auto" },
    { name = "lifetime", type = "u32", default = 0 },
    { name = "sell_mode", type = "u8", default = 0 },
    { name = "familiar", type = "enum", values = ["none", "egg", "familiar"], default = "none" },
    { name = "familiar_kind", type = "u16", nullable = true },
    { name = "familiar_food", type = "u16", min = 0, max = 10000, default = 0 },
    { name = "fixture_str", type = "u16", default = 0 },
    { name = "fixture_int", type = "u16", default = 0 },
    { name = "fixture_dex", type = "u16", default = 0 },
]
"#;

/// The shared rule: the intelligence need comes from the item, the class verdict from the character and the
/// item's kind.
const RULE: &str = r#"
return { item_check_values = function(character, item)
    return {
        int_need = item.fixture_int,
        class_ok = if item.kind == 7 and character.class ~= 2 then 0 else 1,
        bow_only = 0,
    }
end }
"#;

/// A scripted `can_equip` (ITM-040, Q-1580): it tests the level of consumables only, refuses one kind, and reads
/// the candidate equipment and the base stats the server passes.
const CAN_EQUIP: &str = r#"
local keys = { [0] = "right_hand", [1] = "ring", [2] = "head" }
return { can_equip = function(character, item, slot)
    local worn = character.equipment[keys[slot]]
    local base = character.base_stats
    local level_ok = item.kind ~= 5 or character.level >= item.level_min
    return item.kind ~= 9 and worn ~= nil and worn.id == item.id and level_ok
        and (base.str or 0) >= item.fixture_str and (base.dex or 0) >= item.fixture_dex
end }
"#;

const ITEM_SETTINGS: &str = r#"
[iwn]
area_kinds = [
    {kind='items_bag',role='inv',area='bag',count_offset=20},
    {kind='items_worn',role='inv',area='worn'}
]
equip_checks = [
    {fail_when='check.bow_only = 1 & slot = 1',text='items.fixture.bow'},
    {fail_when='check.class_ok = 0',text='items.fixture.class'},
    {fail_when='player.str < fixture_str',text='items.fixture.strength'},
    {fail_when='player.int < check.int_need',text='items.fixture.intelligence',colour=0xff102030},
    {fail_when='requirement_failed',text='items.fixture.requirements'}
]
"#;

fn source(scripted_equip: bool) -> cs_profile::MemorySource {
    use cs_profile::ProfileSource;

    let mut source = fixture::source(false, false).unwrap();
    let rules = if scripted_equip {
        source.insert("profile/rules/equip.luau", CAN_EQUIP);
        "'item_check_values','can_equip'"
    } else {
        "'item_check_values'"
    };
    source.insert(
        cs_profile::MANIFEST_ID,
        format!(
            "name='equip-check-tests'\nversion='1.0.0'\nprofile_api='1.7'\n[parts]\nvalues=['items']\ntables=['items']\nrules=[{rules}]"
        ),
    );
    source.insert(NO_ICON, Vec::new());
    source.insert(
        cs_profile::engine::controls::BINDINGS_FILE,
        "[[bind]]\naction='window:inventory'\nkeys=['KeyI']",
    );
    let mut registry = String::from_utf8(source.read(layout::registry::ASSET_ID, 32768).unwrap()).unwrap();
    registry += "[inventory]\nlayout='ui/item-test.cslayout'\nplace='centre'\n";
    source.insert(layout::registry::ASSET_ID, registry);
    source.insert(
        "ui/item-test.cslayout",
        layout::write(&layout_source("[0,0,175,140]", "")).unwrap(),
    );
    companion_table(
        &mut source,
        "inventory_areas",
        "[[row]]\nid = 0\nkey = 'worn'\nkind = 'worn'\n\n[[row]]\nid = 1\nkey = 'bag'\nkind = 'bag'\nsize = 4\n",
    );
    companion_table(
        &mut source,
        "equipment_slots",
        "[[row]]\nid = 0\nkey = 'right_hand'\n\n[[row]]\nid = 1\nkey = 'ring'\n\n[[row]]\nid = 2\nkey = 'head'\n",
    );
    companion_table(
        &mut source,
        "stats",
        &format!(
            "[[row]]\nid = {STR}\nkey = 'str'\n\n[[row]]\nid = {INT}\nkey = 'int'\n\n[[row]]\nid = {DEX}\nkey = 'dex'\n"
        ),
    );
    source.insert("profile/tables/items.schema.toml", ITEMS_SCHEMA);
    // ITM-040's default checks name the strength column, so `requirement_failed` also holds for the weapon.
    source.insert("profile/items.toml", "requirements = { str = 'fixture_str' }");
    source.insert("profile/rules/checks.luau", RULE);
    source.insert(cs_profile::engine::items_ui::FILE, ITEM_SETTINGS);
    source.insert(
        "strings/en/items.toml",
        r#"
"items.cannot_equip" = "Cannot equip"
"items.destroy_confirm" = "Destroy this item?"
"items.count.quantity" = "Quantity"
"items.fixture" = "Fixture item"
"items.fixture.bow" = "Bow only"
"items.fixture.class" = "Wrong class"
"items.fixture.strength" = "Not strong enough"
"items.fixture.intelligence" = "Not clever enough"
"items.fixture.requirements" = "Requirements not met"
"items.code.requirements" = "Refused by the server"
"#,
    );
    source
}

fn items(content: &mut FrontContent) {
    let schema = content.profile.tables().schema("items").unwrap().clone();
    let mut builder = cs_formats::table::TableBuilder::new(&schema);
    // (id, category, kind, slot, [str, int, dex], level_min)
    for (id, category, kind, slot, [strength, intelligence, dexterity], level_min) in [
        (ARMOUR, "armour", 0_u16, RIGHT_HAND, [0_u16, 50, 0], 0_u16),
        (WEAPON, "weapon", 0, RIGHT_HAND, [60, 0, 0], 0),
        (LOCKED, "armour", 0, RIGHT_HAND, [0, 0, 0], 99),
        (CLASSED, "armour", CLASSED_KIND, RIGHT_HAND, [0, 0, 0], 0),
        (PLAIN, "armour", 0, RIGHT_HAND, [0, 0, 0], 0),
        (BARRED, "armour", BARRED_KIND, RIGHT_HAND, [0, 0, 0], 0),
        (DAGGER, "weapon", 0, RIGHT_HAND, [0, 0, 45], 15),
        (HELM, "armour", 0, HEAD, [30, 0, 0], 0),
        (HEAVY_HELM, "armour", 0, HEAD, [60, 0, 0], 0),
    ] {
        assert_ne!(kind, CONSUMABLE_KIND);
        assert!(
            builder.push_row(
                RowInput::new(())
                    .with("id", id)
                    .with("name", "items.fixture")
                    .with("category", category)
                    .with("kind", kind)
                    .with("icon", ICON)
                    .with("slots", vec![slot])
                    .with("fixture_str", strength)
                    .with("fixture_int", intelligence)
                    .with("fixture_dex", dexterity)
                    .with("level_min", level_min)
            )
        );
    }
    content.tables.insert(
        "items".into(),
        cs_formats::table::Table::from_bytes(builder.finish(&cs_formats::table::NoResolver).unwrap().bytes())
            .unwrap(),
    );
    fixture_layouts(content);
}

fn session_with(
    item: u32,
    scripted_equip: bool,
    script: impl FnOnce(WorldScript) -> WorldScript,
) -> (FrontRuntime, FrameLoop, Recording) {
    let stats = ServerMessage::SelfStats {
        hp: 50,
        hp_max: 50,
        mp: 10,
        mp_max: 10,
        stats: vec![
            StatValue { id: STR, value: 40 },
            StatValue { id: INT, value: 30 },
            StatValue { id: DEX, value: 50 },
        ],
        experience: 0,
        hp_source: None,
        attack_interval: None,
    };
    let script = script(
        WorldScript::new(OWN)
            .at(0, stats)
            .at(0, snapshot(0, 0, 100, vec![(at(BAG, 0), stack(item, 1))])),
    );
    let (mut front, mut clock, recording) =
        movement_session_at_step(script, &source(scripted_equip), "0.05", items);
    key(&mut front, KeyCode::KeyI, true);
    clock.run(&mut front);
    key(&mut front, KeyCode::KeyI, false);
    clock.run(&mut front);
    for _ in 0..5 {
        clock.run(&mut front);
    }
    assert!(item_core(&front).item(Source::Place((BAG, 0))).is_some());
    (front, clock, recording)
}

fn printed(front: &FrontRuntime, text: &str) -> Option<u32> {
    front
        .hud()
        .unwrap()
        .lines()
        .iter()
        .find(|line| line.text == text)
        .map(|line| line.colour)
}

fn moved(recording: &Recording) -> bool {
    recording
        .messages()
        .iter()
        .any(|sent| matches!(sent.message, ClientMessage::ItemMove { .. }))
}

/// The three equip paths of IWN-012: right-click, drag onto a worn cell, drop on the model.
fn each_path(item: u32, check: impl Fn(&FrontRuntime, &Recording)) {
    each_path_with(item, false, check);
}

fn each_path_with(item: u32, scripted_equip: bool, check: impl Fn(&FrontRuntime, &Recording)) {
    for path in ["right", "worn0", "area_char"] {
        let (mut front, mut clock, recording) = session_with(item, scripted_equip, |script| script);
        if path == "right" {
            right(&mut front, &mut clock, "bag0");
        } else {
            press(&mut front, &mut clock, "bag0");
            release(&mut front, &mut clock, path);
        }
        check(&front, &recording);
        assert!(!moved(&recording), "{path}: a refused equip sends no ItemMove");
    }
}

#[test]
fn t_iwn_04_q1579_intelligence_row_reads_the_shared_check_value() {
    // The int need exists only as `check.int_need`: without the rule's values the row never matches, the
    // default checks pass and the move went to the server, which refused it with no text.
    each_path(ARMOUR, |front, _| {
        assert_eq!(printed(front, "Not clever enough"), Some(0xff102030));
        assert_eq!(printed(front, "Requirements not met"), None);
    });
}

#[test]
fn t_iwn_04_q1579_class_row_reads_the_shared_check_value() {
    // ITM-040's default checks pass (no `classes` list); only the rule's `class_ok` refuses.
    each_path(CLASSED, |front, _| {
        assert_eq!(printed(front, "Wrong class"), Some(0xffff3b3b));
        assert_eq!(printed(front, "Requirements not met"), None);
    });
}

#[test]
fn t_iwn_04_q1579_strength_row_prints_before_the_catch_all() {
    each_path(WEAPON, |front, _| {
        assert_eq!(printed(front, "Not strong enough"), Some(0xffff3b3b));
        assert_eq!(printed(front, "Requirements not met"), None);
        // The class row reads `check.class_ok`; the rule says class 1 may wear it.
        assert_eq!(printed(front, "Wrong class"), None);
    });
}

#[test]
fn t_iwn_04_q1579_catch_all_prints_when_no_other_row_explains() {
    each_path(LOCKED, |front, _| {
        assert_eq!(printed(front, "Requirements not met"), Some(0xffff3b3b));
        for text in [
            "Not strong enough",
            "Not clever enough",
            "Wrong class",
            "Bow only",
        ] {
            assert_eq!(printed(front, text), None, "{text}");
        }
    });
}

#[test]
fn t_iwn_04_q1579_a_server_requirements_refusal_prints_its_code_text() {
    // IWN-014 with MAP-406's `items.code.requirements`: an equip the local rows allow, refused by the server.
    let equip = ClientMessage::ItemMove {
        seq: 0,
        from: at(BAG, 0),
        to: at(WORN, 0),
        serial: u64::from(PLAIN),
        count: 0,
    };
    let refusal = ServerMessage::ItemResult {
        seq: 0,
        code: ItemCode::Requirements,
        detail: None,
    };
    let (mut front, mut clock, recording) = session_with(PLAIN, false, |script| {
        script.on_send(equip.clone(), [(0, refusal)])
    });
    right(&mut front, &mut clock, "bag0");
    for _ in 0..5 {
        clock.run(&mut front);
    }
    assert_eq!(logged(&recording, &equip), 1);
    assert_eq!(printed(&front, "Refused by the server"), Some(0xffff3b3b));
    assert_eq!(printed(&front, "Requirements not met"), None);
}

#[test]
fn t_iwn_04_q1580_a_scripted_can_equip_refusal_prints_the_catch_all() {
    // ITM-040's default checks allow the item; only the shared rule refuses, and no other row explains it.
    each_path_with(BARRED, true, |front, _| {
        assert_eq!(printed(front, "Requirements not met"), Some(0xffff3b3b));
        assert_eq!(printed(front, "Wrong class"), None);
    });
}

#[test]
fn t_iwn_04_q1580_a_scripted_can_equip_allowance_sends_the_move() {
    // The default checks would refuse the level; the shared rule decides, so nothing refuses locally.
    for path in ["right", "worn0", "area_char"] {
        let (mut front, mut clock, recording) = session_with(LOCKED, true, |script| script);
        if path == "right" {
            right(&mut front, &mut clock, "bag0");
        } else {
            press(&mut front, &mut clock, "bag0");
            release(&mut front, &mut clock, path);
        }
        assert_eq!(printed(&front, "Requirements not met"), None, "{path}");
        let equip = ClientMessage::ItemMove {
            seq: 0,
            from: at(BAG, 0),
            to: at(WORN, 0),
            serial: u64::from(LOCKED),
            count: 0,
        };
        assert_eq!(logged(&recording, &equip), 1, "{path}");
    }
}

#[test]
fn t_iwn_04_q1580_a_weapon_above_the_level_equips_when_the_shared_rule_allows() {
    // A level-10 character with enough dexterity; the built-in level test must not apply to equipment.
    let equip = ClientMessage::ItemMove {
        seq: 0,
        from: at(BAG, 0),
        to: at(WORN, 0),
        serial: u64::from(DAGGER),
        count: 0,
    };
    let worn = ServerMessage::InventoryUpdate {
        reason: InventoryReason::Move,
        changes: vec![
            SlotChange {
                pos: at(BAG, 0),
                inst: None,
            },
            SlotChange {
                pos: at(WORN, 0),
                inst: Some(stack(DAGGER, 1)),
            },
        ],
        money: None,
        weight: None,
        areas: None,
        notice: None,
    };
    let ok = ServerMessage::ItemResult {
        seq: 0,
        code: ItemCode::Ok,
        detail: None,
    };
    let (mut front, mut clock, recording) = session_with(DAGGER, true, |script| {
        script
            .at(
                0,
                ServerMessage::LevelChange {
                    id: OWN,
                    level: 10,
                    own: None,
                },
            )
            .on_send(equip.clone(), [(0, worn), (0, ok)])
    });
    let before = front.hud().unwrap().lines().len();
    press(&mut front, &mut clock, "bag0");
    release(&mut front, &mut clock, "worn0");
    for _ in 0..5 {
        clock.run(&mut front);
    }
    assert_eq!(front.hud().unwrap().lines().len(), before, "no message");
    assert_eq!(logged(&recording, &equip), 1);
    let core = item_core(&front);
    assert_eq!(
        core.item(Source::Place((WORN, 0))).map(|item| item.item),
        Some(DAGGER)
    );
    assert!(core.item(Source::Place((BAG, 0))).is_none());
}

#[test]
fn t_iwn_04_q1580_a_helmet_on_a_ring_cell_returns_silently_after_the_rows() {
    // Strong enough: no row matches and the ring is not one of its slots, so the icon returns with no message.
    let (mut front, mut clock, recording) = session_with(HELM, true, |script| script);
    let before = front.hud().unwrap().lines().len();
    press(&mut front, &mut clock, "bag0");
    release(&mut front, &mut clock, "worn1");
    assert_eq!(front.hud().unwrap().lines().len(), before, "no message");
    assert!(!moved(&recording));
    let core = item_core(&front);
    assert!(core.hand.is_none(), "the hand is empty");
    assert_eq!(
        core.item(Source::Place((BAG, 0))).map(|item| item.item),
        Some(HELM)
    );
    assert!(core.item(Source::Place((WORN, 1))).is_none());

    // Too weak: the strength row comes before the slot test and prints.
    let (mut front, mut clock, recording) = session_with(HEAVY_HELM, true, |script| script);
    press(&mut front, &mut clock, "bag0");
    release(&mut front, &mut clock, "worn1");
    assert_eq!(printed(&front, "Not strong enough"), Some(0xffff3b3b));
    assert_eq!(printed(&front, "Requirements not met"), None);
    assert!(!moved(&recording));
    assert_eq!(
        item_core(&front)
            .item(Source::Place((BAG, 0)))
            .map(|item| item.item),
        Some(HEAVY_HELM)
    );
}

// T-ITM-09 (ITM-102, ARCH-041): a session whose profile has no `equipment_slots`, `items` or `looks` table reaches
// the world with the two hand slots 0 and 1, no item rows, and no character model for the player to draw.
#[test]
fn t_itm_09_an_empty_profile_reaches_the_world_with_two_hands_no_items_and_nothing_drawn() {
    let (front, _, _) = movement_session(WorldScript::new(OWN));
    for table in ["equipment_slots", "items", "item_variants", "looks", "item_looks"] {
        assert!(!front.content.tables.contains_key(table), "{table}");
    }
    assert_eq!(front.screen(), Screen::World);
    assert_eq!(front.hand_slots(), [Some(0), Some(1)]);
    let own = front.world_entities().unwrap().own_entity().unwrap();
    assert!(own.outfit.equipment.is_empty());
    // The creation profile may still name a look, but with no `looks` row there is no character model to draw.
    assert_eq!(own.traits.model, None);
}
