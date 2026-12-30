//! Registry and binding portions of T-WLD-16 (ARCH-051, ARCH-054, ARCH-055, WLD-111, FXR-086).

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use common::manifest;
use cs_profile::engine::{engine_tables, profile_schema};
use cs_profile::rules::{RuleDefault, RuleSignature, RuleType, engine_rule, engine_rules};
use cs_profile::{MANIFEST_ID, MemorySource, Profile};

const FILE: &str = "profile/rules/combat/overrides.luau";
const CHUNK: &str = r#"
    return {
        derive_stats = function(character)
            return { hp_max = 100, mp_max = 50, attack_interval = 1.5, attack_reach = 2, values = {} }
        end,
        weapon_visuals = function(item) return { trail_colour = item.trail_colour } end,
    }
"#;

#[test]
fn t_wld_16_registry_contains_typed_signatures_and_defaults() {
    let names: std::collections::BTreeSet<_> = engine_rules().iter().map(|rule| &rule.name).collect();
    assert_eq!(names.len(), engine_rules().len());
    assert!(M6_RULES.iter().all(|name| engine_rule(name).is_some()));
    assert!(engine_rule("tooltip_extra").unwrap().client_side);
    let auto_slot = engine_rule("auto_equip_slot").unwrap();
    assert!(auto_slot.client_side);
    assert_eq!(auto_slot.inputs.first().unwrap().name, "player");
    assert!(matches!(
        auto_slot.outputs.first().unwrap().ty,
        RuleType::Optional { .. }
    ));
    let stats = engine_rule("derive_stats").unwrap();
    let visuals = engine_rule("weapon_visuals").unwrap();
    assert!(engine_rule("unregistered").is_none());
    assert!(!stats.client_side);
    assert!(visuals.client_side);
    assert_eq!(stats.inputs.len(), 1);
    assert_eq!(stats.inputs.first().unwrap().name, "character");
    let RuleType::Record { fields } = &stats.inputs.first().unwrap().ty else {
        unreachable!("the character argument is a record");
    };
    let names =
        |fields: &[cs_profile::rules::RuleField]| fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
    assert_eq!(
        names(fields),
        [
            "race",
            "class",
            "level",
            "stats",
            "equipment",
            "zone",
            "hp",
            "statuses",
            "name",
            "money",
            "character_id",
            "bag_free",
            "base_stats",
            "skill_pages",
            "quest_events",
            "form",
            "states",
            "in_party",
            "party_leader",
            "points",
            "points_month",
            "title",
            "commander",
            "is_ruler",
            "in_enemy_home",
            "in_own_home",
            "war",
            "wars",
            "nation_events",
        ]
    );
    assert_eq!(
        names(&stats.outputs),
        [
            "hp_max",
            "mp_max",
            "attack_interval",
            "attack_reach",
            "attack_centre_limit",
            "values"
        ]
    );
    assert_eq!(
        stats.outputs.first().unwrap().ty,
        RuleType::Integer {
            min: 1,
            max: u32::MAX
        }
    );
    assert!(matches!(
        stats.outputs.last().unwrap().ty,
        RuleType::Map {
            max_items: Some(64),
            ..
        }
    ));
    assert_eq!(
        stats.default.get("hp_max"),
        Some(&RuleDefault::ScaledInteger {
            input: "character".into(),
            field: "level".into(),
            base: 100,
            factor: 10,
            origin: 1
        })
    );
    assert_eq!(
        stats.default.get("attack_interval"),
        Some(&RuleDefault::Number { value: 1.5 })
    );
    assert_eq!(names(&visuals.inputs), ["item"]);
    assert_eq!(visuals.inputs.first().unwrap().ty, RuleType::ItemView);
    assert_eq!(
        names(&visuals.outputs),
        ["glow_effect", "trail_colour", "hit_effect"]
    );
    for output in &visuals.outputs {
        assert_eq!(
            visuals.default.get(&output.name),
            Some(&RuleDefault::InputField {
                input: "item".into(),
                field: output.name.clone(),
            })
        );
    }
    for signature in engine_rules() {
        let encoded = toml::to_string(signature).unwrap();
        assert_eq!(toml::from_str::<RuleSignature>(&encoded).unwrap(), *signature);
    }
}

#[test]
fn t_wld_16_profile_loads_exported_rules_by_name() {
    let source = MemorySource::new()
        .with(MANIFEST_ID, manifest("3.0", &[], &[]))
        .with(FILE, CHUNK);
    let mut calls = 0;
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let profile = Profile::load_with_rule_exports(&source, &schema, &tables, |profile, id, bytes| {
        assert_eq!(profile.bool("characters.delete"), Some(true));
        assert_eq!(id, FILE);
        assert_eq!(bytes, CHUNK.as_bytes());
        calls += 1;
        // Stub the ARCH-055 sandbox evaluation. A chunk may export several names.
        Ok(vec!["derive_stats".into(), "weapon_visuals".into()])
    })
    .unwrap();
    assert_eq!(calls, 1);
    assert_eq!(profile.rule_bindings().len(), 2);
    assert_eq!(
        profile.rule_bindings().get("derive_stats").map(String::as_str),
        Some(FILE)
    );
    assert_eq!(
        profile.rule_bindings().get("weapon_visuals").map(String::as_str),
        Some(FILE)
    );
    let error = Profile::load(&source, &schema, &tables).unwrap_err().to_string();
    assert!(
        error.contains(FILE) && error.contains("requires a Luau sandbox"),
        "{error}"
    );
}

#[test]
fn t_wld_16_unknown_duplicate_and_invalid_rule_exports_fail_profile_load() {
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let source = MemorySource::new()
        .with(MANIFEST_ID, manifest("3.0", &[], &[]))
        .with(FILE, "return { unregistered = function() end }");
    let error = Profile::load_with_rule_exports(&source, &schema, &tables, |_, _, _| {
        Ok(vec!["unregistered".into()])
    })
    .unwrap_err()
    .to_string();
    assert!(
        error.contains(FILE) && error.contains("key `unregistered`"),
        "{error}"
    );

    let other = "profile/rules/z.luau";
    let source = source.with(FILE, CHUNK).with(other, CHUNK);
    let error = Profile::load_with_rule_exports(&source, &schema, &tables, |_, _, _| {
        Ok(vec!["derive_stats".into()])
    })
    .unwrap_err()
    .to_string();
    assert!(
        error.contains(FILE) && error.contains(other) && error.contains("already exported"),
        "{error}"
    );

    let error = Profile::load_with_rule_exports(&source, &schema, &tables, |_, _, _| {
        Err("rule chunk must return a table of functions".into())
    })
    .unwrap_err()
    .to_string();
    assert!(
        error.contains(FILE) && error.contains("table of functions"),
        "{error}"
    );
}

#[test]
fn t_wld_16_unbound_rules_use_registry_defaults() {
    let source = MemorySource::new().with(
        MANIFEST_ID,
        format!(
            "{}rules = ['derive_stats', 'weapon_visuals']\n",
            manifest("3.0", &[], &[]),
        ),
    );
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let profile = Profile::load(&source, &schema, &tables).unwrap();
    assert!(profile.rule_bindings().is_empty());
    let source = source.with(
        MANIFEST_ID,
        format!("{}rules = ['unregistered']\n", manifest("3.0", &[], &[]),),
    );
    let error = Profile::load(&source, &schema, &tables).unwrap_err().to_string();
    assert!(
        error.contains(MANIFEST_ID) && error.contains("parts.rules") && error.contains("unregistered"),
        "{error}"
    );
}

const M6_RULES: [&str; 14] = [
    "npc_strike_allowed",
    "hit_chance",
    "damage",
    "regen",
    "experience",
    "experience_gain",
    "level_rewards",
    "death_penalty",
    "respawn_vitals",
    "respawn_redirect",
    "retarget",
    "npc_action",
    "npc_heal",
    "warp_allowed",
];

#[test]
fn t_wld_16_loads_each_m6_export() {
    let mut source = MemorySource::new().with(MANIFEST_ID, manifest("3.0", &[], &[]));
    for name in M6_RULES {
        source = source.with(
            format!("profile/rules/{name}.luau"),
            format!("return {{ {name} = function() end }}"),
        );
        assert!(!engine_rule(name).unwrap().client_side);
    }
    let schema = profile_schema().unwrap();
    let tables = engine_tables().unwrap();
    let profile = Profile::load_with_rule_exports(&source, &schema, &tables, |_, file, bytes| {
        let name = file
            .strip_prefix("profile/rules/")
            .unwrap()
            .strip_suffix(".luau")
            .unwrap();
        assert_eq!(bytes, format!("return {{ {name} = function() end }}").as_bytes());
        Ok(vec![name.into()])
    })
    .unwrap();
    assert_eq!(profile.rule_bindings().len(), M6_RULES.len());
    for name in M6_RULES {
        assert_eq!(
            profile.rule_bindings()[name],
            format!("profile/rules/{name}.luau")
        );
    }
    assert!(engine_rule("town_allowed").is_none());
}

#[test]
fn tagged_outputs_require_fields_for_their_kind() {
    use cs_profile::rules::{check_npc_action_shape, check_warp_allowed_shape};

    assert!(check_npc_action_shape("strike", []));
    assert!(!check_npc_action_shape("strike", ["area"]));
    assert!(check_npc_action_shape(
        "special",
        ["area", "action", "extra_delay"]
    ));
    assert!(!check_npc_action_shape("special", ["action", "extra_delay"]));
    assert!(!check_npc_action_shape("special", ["action", "area", "area"]));
    assert!(check_npc_action_shape("skill", ["skill", "area", "extra_delay"]));
    assert!(!check_npc_action_shape(
        "skill",
        ["action", "area", "extra_delay"]
    ));
    assert!(!check_npc_action_shape("unknown", []));

    let one = [String::from("2")];
    let two = [String::from("2"), String::from("4")];
    assert!(check_warp_allowed_shape("ok", None));
    assert!(!check_warp_allowed_shape("ok", Some(&[])));
    assert!(check_warp_allowed_shape("level", Some(&one)));
    assert!(!check_warp_allowed_shape("level", None));
    assert!(check_warp_allowed_shape("level_range", Some(&two)));
    assert!(!check_warp_allowed_shape("level_range", Some(&one)));
    for kind in ["war", "siege"] {
        assert!(check_warp_allowed_shape(kind, Some(&[String::from("closed")])));
        assert!(!check_warp_allowed_shape(kind, Some(&[])));
    }
    assert!(check_warp_allowed_shape("money", None));
    assert!(!check_warp_allowed_shape("unknown", None));
}

#[test]
fn q_800_hit_chance_and_damage_take_action_kind_skill() {
    for name in ["hit_chance", "damage"] {
        let rule = engine_rule(name).unwrap();
        let action = rule.inputs.iter().find(|input| input.name == "action").unwrap();
        let RuleType::Record { fields } = &action.ty else {
            panic!("{name}: action is {:?}", action.ty);
        };
        let kind = fields.iter().find(|field| field.name == "kind").unwrap();
        assert_eq!(
            kind.ty,
            RuleType::Enum {
                values: ["strike", "ranged", "special", "skill"]
                    .map(String::from)
                    .to_vec()
            },
            "{name}"
        );
        // WLD-111: the action number; for `skill` it is the skill ID, a u32 (SKS-001, SKS-052; issue #16).
        let number = fields.iter().find(|field| field.name == "action").unwrap();
        assert_eq!(
            number.ty,
            RuleType::Integer {
                min: 0,
                max: u32::MAX
            },
            "{name}"
        );
    }
}

fn fields(ty: &RuleType) -> &[cs_profile::rules::RuleField] {
    match ty {
        RuleType::Record { fields } | RuleType::OpenView { fields, .. } => fields,
        _ => panic!("expected record or view, got {ty:?}"),
    }
}

fn ty<'a>(fields: &'a [cs_profile::rules::RuleField], name: &str) -> &'a RuleType {
    &fields.iter().find(|field| field.name == name).unwrap().ty
}

fn inner(ty: &RuleType) -> &RuleType {
    let RuleType::Optional { value } = ty else {
        panic!("expected optional, got {ty:?}");
    };
    value
}

fn list_item(ty: &RuleType, limit: usize) -> &RuleType {
    let RuleType::List { item, max_items } = ty else {
        panic!("expected list, got {ty:?}");
    };
    assert_eq!(*max_items, limit);
    item
}

fn uint(max: u32) -> RuleType {
    RuleType::Integer { min: 0, max }
}

#[test]
fn wld_110_character_and_realm_views() {
    let derive = engine_rule("derive_stats").unwrap();
    let rewards = engine_rule("level_rewards").unwrap();
    let character = ty(&derive.inputs, "character");
    assert_eq!(character, ty(&rewards.inputs, "character"));
    let attacker = ty(&engine_rule("damage").unwrap().inputs, "attacker");
    for view in [character, attacker] {
        let view = fields(view);
        assert_eq!(inner(ty(view, "hp")), &uint(u32::MAX));
        let status = fields(list_item(inner(ty(view, "statuses")), 64));
        assert_eq!(ty(status, "status"), &RuleType::String { max_len: 32 });
        assert_eq!(ty(status, "beneficial"), &RuleType::Bool);
        assert_eq!(
            inner(ty(status, "remaining")),
            &RuleType::Number {
                min: 0.0,
                max: 604_800.0,
            }
        );
        list_item(ty(status, "mods"), 16);
        let RuleType::NamedMap {
            fields: base,
            value,
            max_items,
        } = inner(ty(view, "base_stats"))
        else {
            panic!("expected named stat map");
        };
        assert_eq!(
            **value,
            RuleType::WideInteger {
                min: i64::from(i32::MIN),
                max: i64::from(i32::MAX)
            }
        );
        assert_eq!(*max_items, 258);
        for pool in ["free_stat_points", "free_skill_points"] {
            assert_eq!(ty(base, pool), &uint(u32::from(u16::MAX)));
        }
        for (name, min, max, count) in [
            ("skill_pages", "1", "15", 15),
            ("quest_events", "1", "4294967295", 16_384),
        ] {
            let RuleType::KeyedMap {
                key,
                value,
                max_items,
            } = inner(ty(view, name))
            else {
                panic!("expected keyed map");
            };
            assert_eq!(
                **key,
                RuleType::DecimalId {
                    min: min.into(),
                    max: max.into()
                }
            );
            assert_eq!(*max_items, Some(count));
            if name == "skill_pages" {
                assert_eq!(**value, uint(u32::from(u16::MAX)));
            } else {
                assert_eq!(
                    **value,
                    RuleType::Enum {
                        values: ["available", "active", "done", "ready"].map(str::to_owned).into()
                    }
                );
            }
        }
        assert_eq!(
            inner(ty(view, "form")),
            &RuleType::Integer {
                min: 1,
                max: u32::MAX
            }
        );
        assert!(
            matches!(inner(ty(view, "states")), RuleType::Flags { values } if values.len() == 10 && values.iter().any(|v| v == "disarmed"))
        );
        for flag in [
            "in_party",
            "party_leader",
            "commander",
            "is_ruler",
            "in_enemy_home",
            "in_own_home",
        ] {
            assert_eq!(inner(ty(view, flag)), &RuleType::Bool);
        }
        assert_eq!(inner(ty(view, "wars")), &cs_profile::rules::wars_view().ty);
        // WLD-110: the server's carried balance and the persistent CharId, both optional.
        assert!(matches!(ty(view, "money"), RuleType::Optional { .. }));
        assert!(matches!(
            inner(ty(view, "money")),
            RuleType::WideInteger { min: 0, .. }
        ));
        assert!(matches!(
            inner(ty(view, "character_id")),
            RuleType::DecimalId { .. }
        ));
    }
    for name in ["stat_points", "skill_points"] {
        assert_eq!(
            rewards.default.get(name),
            Some(&RuleDefault::Integer { value: 0 })
        );
    }
    let wars = cs_profile::rules::wars_view();
    assert_eq!(wars.name, "wars");
    let RuleType::KeyedMap {
        key,
        value,
        max_items,
    } = wars.ty
    else {
        panic!("expected numeric war IDs");
    };
    assert_eq!(*key, RuleType::Integer { min: 1, max: 65_535 });
    assert_eq!(max_items, Some(32));
    assert_eq!(
        ty(fields(&value), "state"),
        &RuleType::Enum {
            values: ["closed", "open", "closing"].map(str::to_owned).into()
        }
    );
    assert_eq!(
        inner(ty(fields(&value), "last_winner")),
        &RuleType::Integer { min: 1, max: 255 }
    );
    for name in ["warp_allowed", "regen", "skill_reset_price"] {
        assert!(
            engine_rule(name)
                .unwrap()
                .inputs
                .iter()
                .all(|input| input.name != wars.name)
        );
    }
    assert!(engine_rule("skill_reset_price").unwrap().client_side);
    assert_eq!(
        engine_rule("skill_reset_price").unwrap().default.get("price"),
        Some(&RuleDefault::Integer { value: 0 })
    );
}

#[test]
fn wld_111_attacker_hp_loss_is_optional_for_both_damage_rules() {
    for name in ["damage", "skill_damage"] {
        let rule = engine_rule(name).unwrap();
        assert_eq!(inner(ty(&rule.outputs, "attacker_hp_loss")), &uint(1_000_000_000));
        assert_eq!(
            rule.default.get("attacker_hp_loss"),
            Some(&RuleDefault::Integer { value: 0 })
        );
    }
}

#[test]
fn isv_140_move_checks_and_shop_currency() {
    let can_move = engine_rule("can_move").unwrap();
    assert!(can_move.client_side);
    for endpoint in ["from", "to"] {
        let pos = fields(ty(&can_move.inputs, endpoint));
        assert_eq!(ty(pos, "area"), &uint(15));
        assert_eq!(ty(pos, "index"), &uint(1_023));
    }
    assert_eq!(
        can_move.default.get("code"),
        Some(&RuleDefault::Name { value: "ok".into() })
    );
    let check = engine_rule("item_check_values").unwrap();
    assert!(check.client_side);
    assert_eq!(ty(&check.inputs, "item"), &RuleType::ItemView);
    assert!(
        matches!(ty(&check.outputs, "values"), RuleType::Map { value, max_items: Some(32) } if matches!(**value, RuleType::Number { .. }))
    );
    assert_eq!(
        check.default.get("values"),
        Some(&RuleDefault::Map {
            values: Default::default()
        })
    );
    let equip = engine_rule("can_equip").unwrap();
    // Q-1580: shared, so the client's local equip checks evaluate it (ITM-040, IWN-012).
    assert!(equip.client_side);
    assert_eq!(ty(&equip.inputs, "slot"), &uint(31));
    assert_eq!(
        equip.default.get("allowed"),
        Some(&RuleDefault::EngineComputed {
            fallback: Box::new(RuleDefault::Bool { value: true })
        })
    );
    let buy = engine_rule("buy_price").unwrap();
    assert!(buy.client_side);
    assert_eq!(ty(fields(ty(&buy.inputs, "entry")), "currency"), &uint(255));
    assert_eq!(
        ty(&buy.inputs, "tax_percent"),
        &RuleType::WideInteger { min: -100, max: 1000 }
    );
}

#[test]
fn isv_140_experience_and_loot_share_the_ordered_death_view() {
    let loot = engine_rule("loot_owner").unwrap();
    let experience = engine_rule("experience").unwrap();
    let snapshot = loot.inputs.get(1..).unwrap();
    assert_eq!(Some(snapshot), experience.inputs.get(1..));
    assert_eq!(
        ty(snapshot, "total_damage"),
        &RuleType::WideInteger {
            min: 0,
            max: (1 << 53) - 1
        }
    );
    let full_id = RuleType::DecimalId {
        min: "0".into(),
        max: u64::MAX.to_string(),
    };
    let damage = fields(list_item(ty(snapshot, "damage_list"), 64));
    assert_eq!(ty(damage, "id"), &full_id);
    assert!(matches!(inner(ty(damage, "player")), RuleType::OpenView { .. }));
    assert!(matches!(
        inner(ty(damage, "distance")),
        RuleType::Number { min: 0.0, .. }
    ));
    assert_eq!(inner(ty(damage, "party")), &uint(u32::MAX));
    let party = fields(list_item(ty(snapshot, "parties"), 64));
    assert_eq!(ty(party, "leader"), &full_id);
    let member = fields(list_item(ty(party, "members"), 64));
    assert_eq!(ty(member, "id"), &full_id);
    for rule in ["party_loot_receiver", "party_money_share"] {
        let rule = engine_rule(rule).unwrap();
        let pickup = fields(ty(&rule.inputs, "party"));
        assert!(matches!(ty(pickup, "loot_mode"), RuleType::Enum { values } if values.len() == 3));
        let pickup_member = fields(list_item(ty(pickup, "members"), 64));
        assert_eq!(pickup_member.get(..member.len()), Some(member));
        assert_eq!(ty(pickup_member, "eligible"), &RuleType::Bool);
        assert_eq!(
            ty(fields(ty(&rule.inputs, "taker")), "hp"),
            ty(fields(ty(&experience.inputs, "victim")), "hp")
        );
    }
    let receiver = engine_rule("party_loot_receiver").unwrap();
    assert_eq!(inner(ty(&receiver.outputs, "character")), &full_id);
    let shares = engine_rule("party_money_share").unwrap();
    assert_eq!(
        ty(fields(list_item(ty(&shares.outputs, "shares"), 64)), "character"),
        &full_id
    );
    let RuleType::OneOf { variants } = inner(ty(&loot.outputs, "result")) else {
        panic!("expected tagged owner");
    };
    assert_eq!(variants.len(), 2);
    let character = fields(variants.first().unwrap());
    let party = fields(variants.last().unwrap());
    assert_eq!(character.len(), 2);
    assert_eq!(ty(character, "id"), &full_id);
    assert_eq!(ty(party, "id"), &uint(u32::MAX));
    assert_eq!(ty(party, "representative"), &full_id);
    assert_eq!(
        loot.default.get("result"),
        Some(&RuleDefault::EngineComputed {
            fallback: Box::new(RuleDefault::Absent)
        })
    );
    for name in ["drop_money", "drop_rate", "produce_item"] {
        let rule = engine_rule(name).unwrap();
        let RuleType::OneOf { variants } = ty(&rule.inputs, "owner") else {
            panic!("expected tagged roll owner");
        };
        for variant in variants {
            let roll = fields(variant);
            assert_eq!(ty(roll, "representative"), &full_id);
            assert_eq!(ty(roll, "nation"), &uint(255));
        }
    }
}

/// ISV-140, IWN-057 (Q-2025): the shared `repair_price` returns a signed exact integer, negative when the durability
/// exceeds the maximum, and the tooltip context carries the price signed.
#[test]
fn isv_140_q2025_repair_price_is_a_signed_exact_integer() {
    let signed = RuleType::WideInteger {
        min: -((1 << 53) - 1),
        max: (1 << 53) - 1,
    };
    let repair = engine_rule("repair_price").unwrap();
    assert!(repair.client_side);
    assert_eq!(ty(&repair.outputs, "price"), &signed);
    let sell = engine_rule("sell_price").unwrap();
    assert!(matches!(
        ty(&sell.outputs, "price"),
        RuleType::WideInteger { min: 0, .. }
    ));
    let tooltip = engine_rule("tooltip_extra").unwrap();
    let ctx = fields(ty(&tooltip.inputs, "ctx"));
    assert_eq!(inner(ty(ctx, "repair_price")), &signed);
}

#[test]
fn iwn_051_and_skc_016_tooltip_shapes() {
    let item = engine_rule("tooltip_extra").unwrap();
    let skill = engine_rule("skill_tooltip").unwrap();
    assert!(item.client_side && skill.client_side);
    let ctx = fields(ty(&item.inputs, "ctx"));
    assert!(matches!(ty(ctx, "kind"), RuleType::Enum { values } if values.len() == 13));
    assert_eq!(ty(ctx, "worn"), &RuleType::Bool);
    // IWN-051 (Q-1038): the calling row's `part`.
    assert_eq!(ty(&item.inputs, "part"), &RuleType::String { max_len: 32 });
    assert_eq!(ty(fields(inner(ty(ctx, "pos"))), "area"), &uint(15));
    assert!(matches!(
        ty(fields(ty(ctx, "player")), "name"),
        RuleType::String { .. }
    ));
    assert_eq!(inner(ty(ctx, "currency")), &uint(255));
    for name in ["sell_price", "buy_price", "stall_price", "mall_price"] {
        assert!(matches!(
            inner(ty(ctx, name)),
            RuleType::WideInteger { min: 0, .. }
        ));
    }
    assert_eq!(item.default.get("lines"), Some(&RuleDefault::EmptyList));
    assert_eq!(
        skill.default.get("lines"),
        Some(&RuleDefault::EngineComputed {
            fallback: Box::new(RuleDefault::EmptyList)
        })
    );
    let item_line = fields(list_item(ty(&item.outputs, "lines"), 256));
    let skill_line = fields(list_item(ty(&skill.outputs, "lines"), 8));
    assert_eq!(ty(item_line, "text"), &RuleType::StringId);
    assert_eq!(ty(item_line, "colour"), &uint(u32::MAX));
    assert_eq!(ty(skill_line, "string"), &RuleType::StringId);
    let RuleType::Map { value, .. } = inner(ty(item_line, "args")) else {
        panic!("expected named arguments")
    };
    assert!(matches!(value.as_ref(), RuleType::NumberOrString { .. }));
    let RuleType::Map { value, .. } = ty(skill_line, "args") else {
        panic!("expected named arguments")
    };
    let RuleType::OneOf { variants } = value.as_ref() else {
        panic!("expected argument alternatives")
    };
    assert!(
        matches!(variants.as_slice(), [RuleType::NumberOrString { .. }, localized]
        if ty(fields(localized), "string") == &RuleType::StringId)
    );
}

// IWN-058 (Q-2596): a `tooltip_extra` line may align `right`, as every tooltip line may.
#[test]
fn iwn_058_q2596_tooltip_extra_lines_align_left_centre_or_right() {
    let item = engine_rule("tooltip_extra").unwrap();
    let line = fields(list_item(ty(&item.outputs, "lines"), 256));
    assert_eq!(
        ty(line, "align"),
        &RuleType::Enum {
            values: vec!["left".into(), "centre".into(), "right".into()]
        }
    );
}

#[test]
fn sks_110_effect_and_client_inputs() {
    let overtime = engine_rule("skill_over_time").unwrap();
    assert_eq!(ty(&overtime.inputs, "rng"), &RuleType::Rng);
    assert_eq!(
        ty(&overtime.outputs, "ticks"),
        &RuleType::Integer { min: 1, max: 10_000 }
    );
    assert_eq!(
        overtime.default.get("interval"),
        Some(&RuleDefault::InputField {
            input: "effect".into(),
            field: "interval".into()
        })
    );
    let repeat = engine_rule("status_repeat").unwrap();
    let held = fields(list_item(ty(&repeat.inputs, "held"), 64));
    let incoming = fields(ty(&repeat.inputs, "new"));
    for instance in [held, incoming] {
        assert_eq!(ty(instance, "slot"), &uint(65_535));
        assert_eq!(ty(instance, "beneficial"), &RuleType::Bool);
    }
    assert!(held.iter().all(|field| field.name != "relation"));
    assert_eq!(
        ty(incoming, "relation"),
        &RuleType::Enum {
            values: ["self", "friend", "enemy"].map(str::to_owned).into()
        }
    );
    assert_eq!(
        repeat.default.get("policy"),
        Some(&RuleDefault::EngineComputed {
            fallback: Box::new(RuleDefault::Name {
                value: "replace".into()
            })
        })
    );
    let vitals = engine_rule("resurrect_vitals").unwrap();
    let experience = engine_rule("resurrect_experience").unwrap();
    let death = ty(fields(ty(&vitals.inputs, "target")), "last_death");
    assert_eq!(death, ty(fields(ty(&experience.inputs, "target")), "last_death"));
    let death = fields(inner(death));
    assert_eq!(
        ty(death, "experience_loss"),
        &RuleType::WideInteger {
            min: 0,
            max: (1 << 53) - 1
        }
    );
    assert!(matches!(inner(ty(death, "source_kind")), RuleType::Enum { values } if values.len() == 3));
    assert_eq!(
        experience.default.get("allowed"),
        Some(&RuleDefault::Bool { value: true })
    );
    let warp = engine_rule("warp_home").unwrap();
    assert_eq!(ty(&warp.inputs, "rng"), &RuleType::Rng);
    let home = fields(ty(fields(ty(&warp.inputs, "character")), "home"));
    let centre = ty(home, "start");
    assert_eq!(inner(ty(home, "bind")), centre);
    assert_eq!(
        ty(fields(centre), "zone"),
        &RuleType::Integer { min: 1, max: 65_535 }
    );
    assert_eq!(fields(centre).len(), 3);
    for (name, argument) in [
        ("skill_check", "caster"),
        ("skill_client_check", "character"),
        ("skill_tooltip", "character"),
    ] {
        let rule = engine_rule(name).unwrap();
        let character = fields(ty(&rule.inputs, argument));
        assert!(
            matches!(inner(ty(character, "carried_counts")), RuleType::KeyedMap { key, value, max_items: Some(15_392) }
                if **key == RuleType::Integer { min: 1, max: u32::MAX }
                    && **value == RuleType::WideInteger { min: 1, max: 15_392 * i64::from(i32::MAX) })
        );
        assert!(matches!(
            inner(ty(character, "equipment")),
            RuleType::Map {
                max_items: Some(32),
                ..
            }
        ));
        assert_eq!(
            inner(ty(character, "form")),
            &RuleType::Integer {
                min: 1,
                max: u32::MAX
            }
        );
        if rule.client_side {
            assert_eq!(inner(ty(character, "selected_buddy")), &uint(u32::MAX));
        }
    }
    let check = engine_rule("skill_client_check").unwrap();
    assert!(matches!(ty(&check.inputs, "stage"), RuleType::String { .. }));
    assert_eq!(
        check.default.get("result"),
        Some(&RuleDefault::Kind { value: "ok".into() })
    );
}

#[test]
fn isv_053_q_1440_pickup_party_members_carry_busy_but_the_death_view_does_not() {
    for rule in ["party_loot_receiver", "party_money_share"] {
        let rule = engine_rule(rule).unwrap();
        let pickup = fields(ty(&rule.inputs, "party"));
        let member = fields(list_item(ty(pickup, "members"), 64));
        assert_eq!(ty(member, "busy"), &RuleType::Bool);
    }
    let loot = engine_rule("loot_owner").unwrap();
    let party = fields(list_item(ty(&loot.inputs, "parties"), 64));
    let member = fields(list_item(ty(party, "members"), 64));
    assert!(member.iter().all(|field| field.name != "busy"));
}
