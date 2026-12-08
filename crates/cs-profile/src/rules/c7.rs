//! FMS-140, MCS-100 and IXS-070 declarations.

use super::{
    RuleDefault as D, RuleField, RuleSignature, RuleType as T, field, integer,
    items::{instance, instance_view, item_code, shared},
    world::{computed, list, name, names, number, open_view, optional, record, rule, unsigned_exact, view},
};

const ABSENT: D = D::Absent;
const ZERO: D = D::Integer { value: 0 };
const TRUE: D = D::Bool { value: true };

fn u8_type() -> T {
    integer(0, u8::MAX)
}

fn u16_type() -> T {
    integer(0, u16::MAX)
}

fn u32_type() -> T {
    integer(0, u32::MAX)
}

fn allowed(name_: &str, inputs: Vec<RuleField>, computed_code: bool) -> RuleSignature {
    let ok = name("ok");
    rule(
        name_,
        inputs,
        [
            ("code", item_code(), if computed_code { computed(ok) } else { ok }),
            (
                "detail",
                optional(record([
                    field("text", T::StringId),
                    field("args", list(T::String { max_len: 64 }, 8)),
                ])),
                ABSENT,
            ),
        ],
    )
}

pub(super) fn signatures() -> [RuleSignature; 26] {
    let character = || view("character");
    let item = || field("item", T::ItemView);
    let count = || field("count", integer(1, u32::MAX));
    let table_row = |arg, fields| field(arg, open_view(fields, &[]));
    let announce = || {
        record([
            field(
                "kind",
                T::String {
                    max_len: cs_formats::table::ids::MAX_SYMBOL_LEN,
                },
            ),
            field("text", T::StringId),
            field("to", names(&["self", "zone", "nation", "party", "world"])),
        ])
    };
    let kind = || table_row("kind", vec![field("id", integer(1, u16::MAX))]);
    let level = || field("level", integer(1, 1000u16));
    let familiar_record = || {
        table_row(
            "record",
            vec![
                field("serial", unsigned_exact()),
                field("kind", u16_type()),
                field("name", T::String { max_len: 32 }),
                level(),
                field("experience", unsigned_exact()),
                field("satiety", integer(0, 10_000u16)),
                field("hp", u32_type()),
                field("mp", u32_type()),
            ],
        )
    };
    [
        // FMS-140
        rule(
            "companion_stats",
            vec![kind(), level(), field("places", list(T::ItemView, 1024))],
            [
                ("hp_max", u32_type(), computed(ZERO)),
                ("mp_max", u32_type(), computed(ZERO)),
                ("attack", u32_type(), computed(ZERO)),
                ("defence", u32_type(), computed(ZERO)),
                ("resists", list(u16_type(), 8), computed(D::EmptyList)),
                ("attack_range", number(0.0, f32::MAX.into()), computed(ZERO)),
                ("attack_interval", number(0.0, f32::MAX.into()), computed(ZERO)),
                ("search_range", number(0.0, f32::MAX.into()), computed(ZERO)),
                ("speed", number(0.0, 50.0), computed(ZERO)),
            ],
        ),
        rule(
            "familiar_experience",
            vec![familiar_record(), field("gain", unsigned_exact())],
            [("experience", unsigned_exact(), computed(ZERO))],
        ),
        rule(
            "familiar_death_loss",
            vec![familiar_record()],
            [("experience", unsigned_exact(), computed(ZERO))],
        ),
        rule(
            "familiar_food_ok",
            vec![familiar_record(), item()],
            [("allowed", T::Bool, TRUE)],
        ),
        allowed(
            "familiar_name_ok",
            vec![character(), field("name", T::String { max_len: 32 })],
            false,
        ),
        allowed(
            "companion_command_allowed",
            vec![
                view("owner"),
                view("companion"),
                field(
                    "command",
                    names(&["stance", "attack", "stop", "dismiss", "cancel_status"]),
                ),
            ],
            false,
        ),
        shared(rule(
            "familiar_experience_next",
            vec![
                table_row("kind", vec![field("id", integer(1, u16::MAX))]),
                field("level", integer(1, 1000u16)),
            ],
            [(
                "experience",
                unsigned_exact(),
                computed(D::Integer { value: 100 }),
            )],
        )),
        rule(
            "familiar_loot_wanted",
            vec![
                view("owner"),
                item(),
                count(),
                field(
                    "filter",
                    record([
                        field("stackable", T::Bool),
                        field("min_value", unsigned_exact()),
                        field("enabled", T::Bool),
                    ]),
                ),
            ],
            [("wanted", T::Bool, computed(D::Bool { value: false }))],
        ),
        // MCS-100
        allowed("stall_allowed", vec![character()], false),
        rule(
            "stall_item_allowed",
            vec![character(), item(), instance()],
            [("code", item_code(), name("ok"))],
        ),
        rule("stall_style", vec![character()], [("style", u8_type(), ZERO)]),
        rule(
            "stall_board",
            vec![
                character(),
                field(
                    "places",
                    list(
                        optional(record([
                            field("inst", instance_view([])),
                            field("count", u32_type()),
                            field("price", unsigned_exact()),
                        ])),
                        32,
                    ),
                ),
            ],
            [("items", list(u32_type(), 16), computed(D::EmptyList))],
        ),
        rule(
            "stall_buy_allowed",
            vec![view("buyer"), view("owner")],
            [("allowed", T::Bool, computed(D::Bool { value: false }))],
        ),
        rule(
            "stall_fee",
            vec![
                view("owner"),
                item(),
                field("unit_price", unsigned_exact()),
                count(),
            ],
            [("fee", unsigned_exact(), ZERO)],
        ),
        allowed(
            "menu_allowed",
            vec![
                character(),
                view("npc"),
                table_row(
                    "menu",
                    vec![
                        field("id", u16_type()),
                        field(
                            "choices",
                            list(
                                open_view(
                                    vec![field("control", T::String { max_len: 32 })],
                                    &["label", "label_control", "action", "arg", "shown", "enabled"],
                                ),
                                8,
                            ),
                        ),
                    ],
                ),
                field("choice", optional(u8_type())),
            ],
            false,
        ),
        allowed("mall_open_allowed", vec![character()], false),
        rule(
            "mall_offers",
            vec![character()],
            [(
                "offers",
                list(
                    record([
                        field("id", u32_type()),
                        field("item", u32_type()),
                        field("count", integer(1, u32::MAX)),
                        field("price", unsigned_exact()),
                        field("page", integer(0, 31u8)),
                        field("place", u8_type()),
                        field("state", u8_type()),
                        field("lifetime", u32_type()),
                        field("limit", u32_type()),
                        field("from", optional(unsigned_exact())),
                        field("until", optional(unsigned_exact())),
                        field("shown", T::Bool),
                    ]),
                    1024,
                ),
                computed(D::EmptyList),
            )],
        ),
        // IXS-070
        rule(
            "form_choice_allowed",
            vec![
                character(),
                table_row(
                    "row",
                    vec![
                        field("id", u32_type()),
                        field("list", u16_type()),
                        field("group", u16_type()),
                        field("skill", u32_type()),
                        field("name", T::StringId),
                        field("note", optional(T::StringId)),
                        field("tag", u8_type()),
                        field("cast_item", optional(u32_type())),
                    ],
                ),
            ],
            [("allowed", T::Bool, TRUE)],
        ),
        rule(
            "item_gained",
            vec![
                character(),
                field("instance", instance_view([field("id", u32_type())])),
                field(
                    "source",
                    names(&[
                        "pick_up", "buy", "trade", "mail", "quest", "script", "service", "gm", "mall",
                        "stall", "war", "seal",
                    ]),
                ),
            ],
            [(
                "result",
                optional(record([
                    field("showcase", T::Bool),
                    field("announce", optional(announce())),
                ])),
                ABSENT,
            )],
        ),
        rule(
            "seal_code_check",
            vec![character(), field("code", T::String { max_len: 32 })],
            [("allowed", T::Bool, computed(D::Bool { value: false }))],
        ),
        allowed("seal_allowed", vec![character(), view("target")], true),
        allowed("fortune_allowed", vec![character()], true),
        rule(
            "seal_cost",
            vec![character(), view("target")],
            [("cost", unsigned_exact(), computed(ZERO))],
        ),
        allowed(
            "unseal_allowed",
            vec![
                character(),
                field("sealed", instance_view([field("id", u32_type())])),
            ],
            false,
        ),
        rule(
            "seal_info_allowed",
            vec![
                character(),
                field("sealed", instance_view([field("id", u32_type())])),
            ],
            [("allowed", T::Bool, TRUE)],
        ),
        rule(
            "fortune_draw",
            vec![character(), field("pick", u8_type()), field("rng", T::Rng)],
            [("fortune", optional(u16_type()), computed(ABSENT))],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stall_board_places_are_indexed_optional_item_records() {
        let places = crate::rules::engine_rule("stall_board").and_then(|signature| signature.inputs.get(1));
        assert_eq!(
            places,
            Some(&field(
                "places",
                list(
                    optional(record([
                        field("inst", instance().ty),
                        field("count", integer(0, u32::MAX)),
                        field("price", unsigned_exact()),
                    ])),
                    32,
                ),
            )),
        );
    }

    #[test]
    fn merchant_rules_declare_menu_controls_and_optional_bag_space() {
        let menu = crate::rules::engine_rule("menu_allowed").unwrap();
        assert_eq!(
            menu.inputs[2],
            field(
                "menu",
                open_view(
                    vec![
                        field("id", u16_type()),
                        field(
                            "choices",
                            list(
                                open_view(
                                    vec![field("control", T::String { max_len: 32 })],
                                    &["label", "label_control", "action", "arg", "shown", "enabled",]
                                ),
                                8
                            )
                        ),
                    ],
                    &[]
                )
            ),
        );
        let mall = crate::rules::engine_rule("mall_open_allowed").unwrap();
        for input in [
            &menu.inputs[0],
            &mall.inputs[0],
            &super::super::world::character(),
        ] {
            let (T::Record { fields } | T::OpenView { fields, .. }) = &input.ty else {
                panic!("expected a character view");
            };
            assert!(fields.contains(&field("bag_free", optional(u16_type()))));
        }
    }

    #[test]
    fn c7_rules_are_registered_with_the_spec_argument_order() {
        let expected: &[(&str, &[&str])] = &[
            ("companion_stats", &["kind", "level", "places"]),
            ("familiar_experience", &["record", "gain"]),
            ("familiar_death_loss", &["record"]),
            ("familiar_food_ok", &["record", "item"]),
            ("familiar_name_ok", &["character", "name"]),
            ("companion_command_allowed", &["owner", "companion", "command"]),
            ("familiar_experience_next", &["kind", "level"]),
            ("familiar_loot_wanted", &["owner", "item", "count", "filter"]),
            ("stall_allowed", &["character"]),
            ("stall_item_allowed", &["character", "item", "instance"]),
            ("stall_style", &["character"]),
            ("stall_board", &["character", "places"]),
            ("stall_buy_allowed", &["buyer", "owner"]),
            ("stall_fee", &["owner", "item", "unit_price", "count"]),
            ("menu_allowed", &["character", "npc", "menu", "choice"]),
            ("mall_open_allowed", &["character"]),
            ("mall_offers", &["character"]),
            ("form_choice_allowed", &["character", "row"]),
            ("item_gained", &["character", "instance", "source"]),
            ("seal_code_check", &["character", "code"]),
            ("seal_allowed", &["character", "target"]),
            ("fortune_allowed", &["character"]),
            ("seal_cost", &["character", "target"]),
            ("unseal_allowed", &["character", "sealed"]),
            ("seal_info_allowed", &["character", "sealed"]),
            ("fortune_draw", &["character", "pick", "rng"]),
        ];
        assert_eq!(signatures().len(), expected.len());
        for &(name, args) in expected {
            let found = crate::rules::engine_rule(name);
            assert!(found.is_some(), "missing {name}");
            if let Some(signature) = found {
                assert!(
                    signature
                        .inputs
                        .iter()
                        .map(|field| field.name.as_str())
                        .eq(args.iter().copied())
                );
                assert_eq!(signature.client_side, name == "familiar_experience_next");
            }
        }
    }
}
