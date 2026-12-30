//! IWN-051 client-side tooltip extension.

use super::{RuleDefault, RuleSignature, RuleType, field, integer};

const KINDS: &[&str] = &[
    "inventory",
    "shop_buy",
    "shop_sell",
    "storage",
    "trade",
    "loot",
    "service",
    "hotkey",
    "view",
    "stall",
    "stall_board",
    "mall",
    "showcase",
];

fn names(values: &[&str]) -> RuleType {
    RuleType::Enum {
        values: values.iter().map(|&value| value.into()).collect(),
    }
}

fn optional(value: RuleType) -> RuleType {
    RuleType::Optional {
        value: Box::new(value),
    }
}

pub(super) fn signature() -> RuleSignature {
    let amount = RuleType::WideInteger {
        min: 0,
        max: (1 << 53) - 1,
    };
    let player = RuleType::OpenView {
        fields: vec![
            field("name", RuleType::String { max_len: 64 }),
            field(
                "equipment",
                RuleType::Map {
                    value: Box::new(RuleType::ItemView),
                    max_items: Some(32),
                },
            ),
        ],
        untyped_fields: [
            "id",
            "kind",
            "level",
            "nation",
            "race",
            "class",
            "hp",
            "hp_max",
            "mp",
            "mp_max",
            "position",
            "zone",
            "gm",
            "protected",
            "posture",
            "stats",
            "statuses",
            "base_values",
            "clan",
            "rank_mark",
            "counters",
            "points",
            "points_month",
            "title",
            "commander",
            "in_enemy_home",
            "in_own_home",
            "war",
            "base_stats",
            "skill_pages",
            "quest_events",
            "form",
            "states",
            "in_party",
            "party_leader",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
    };
    let mut context = vec![
        field("kind", names(KINDS)),
        field("worn", RuleType::Bool),
        field("player", player),
        field(
            "pos",
            optional(RuleType::OpenView {
                fields: vec![
                    field("area", integer(0, 15u8)),
                    field("index", integer(0, u16::MAX)),
                ],
                untyped_fields: vec![],
            }),
        ),
        field("shop", optional(integer(0, u32::MAX))),
        field("currency", optional(integer(0, u8::MAX))),
        field(
            "tax_percent",
            optional(RuleType::WideInteger { min: -100, max: 1000 }),
        ),
        field("price_percent", optional(integer(0, u16::MAX))),
        field("sealed_name", optional(RuleType::String { max_len: 64 })),
    ];
    context.extend(
        [
            "buy_price",
            "sell_price",
            "repair_price",
            "stall_price",
            "mall_price",
            "mall_count",
            "mall_left",
            "sealed_level",
            "sealed_progress",
            "sealed_race",
            "sealed_class",
        ]
        .into_iter()
        .map(|name| {
            // ISV-140 (Q-2025): the repair price is signed, negative above the maximum (IWN-057).
            let ty = if name == "repair_price" {
                RuleType::WideInteger {
                    min: -((1 << 53) - 1),
                    max: (1 << 53) - 1,
                }
            } else {
                amount.clone()
            };
            field(name, optional(ty))
        }),
    );
    let line = RuleType::Record {
        fields: vec![
            field("text", RuleType::StringId),
            field(
                "args",
                optional(RuleType::Map {
                    value: Box::new(RuleType::NumberOrString { max_len: 4096 }),
                    max_items: None,
                }),
            ),
            field("colour", integer(0, u32::MAX)),
            field("style", RuleType::String { max_len: 64 }),
            // IWN-058 (Q-2596): `right` is new, for every tooltip.
            field("align", names(&["left", "centre", "right"])),
        ],
    };
    RuleSignature {
        name: "tooltip_extra".into(),
        client_side: true,
        inputs: vec![
            field("item", RuleType::ItemView),
            field(
                "ctx",
                RuleType::OpenView {
                    fields: context,
                    untyped_fields: vec![],
                },
            ),
            // IWN-051 (Q-1038): the row's `part`, empty when it names none.
            field("part", RuleType::String { max_len: 32 }),
        ],
        outputs: vec![field(
            "lines",
            RuleType::List {
                item: Box::new(line),
                max_items: 256,
            },
        )],
        default: [("lines".into(), RuleDefault::EmptyList)].into(),
    }
}
