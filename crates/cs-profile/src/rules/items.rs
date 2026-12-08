//! ISV-140 item rules and host defaults.

use super::world::{
    character_id, computed, death_snapshot, entity, list, name, names, number, open_view, optional,
    party_view, record, rule, unsigned_exact, view,
};
use super::{RuleDefault as D, RuleField, RuleSignature, RuleType as T, field, integer, number_map};

const ITEM_CODES: &[&str] = &[
    "ok",
    "stale",
    "busy",
    "not_allowed",
    "requirements",
    "too_heavy",
    "no_space",
    "stack_limit",
    "not_enough_money",
    "money_limit",
    "too_far",
    "dead",
    "trading",
    "cooldown",
    "wrong_state",
    "no_target",
    "price_changed",
    "declined",
    "failed",
    "unavailable",
    "other",
];

fn u32_type() -> T {
    integer(0, u32::MAX)
}

fn uint(value: u32) -> D {
    D::Integer { value }
}

pub(super) fn item_code() -> T {
    names(ITEM_CODES)
}

fn owner(for_roll: bool) -> T {
    let mut character = vec![field("kind", names(&["character"])), field("id", character_id())];
    let mut party = vec![
        field("kind", names(&["party"])),
        field("id", u32_type()),
        field("representative", character_id()),
    ];
    if for_roll {
        character.push(field("representative", character_id()));
        character.push(field("nation", integer(0, u8::MAX)));
        party.push(field("nation", integer(0, u8::MAX)));
    }
    T::OneOf {
        variants: vec![record(character), record(party)],
    }
}

/// Checks the tag and ID fields of a loot owner. The caller checks snapshot membership.
pub fn check_loot_owner_shape(
    kind: &str,
    character: Option<&str>,
    party: Option<u32>,
    representative: Option<&str>,
) -> bool {
    let valid_id = |id: &str| id.parse::<u64>().is_ok_and(|value| value.to_string() == id);
    match (kind, character, party, representative) {
        ("character", Some(id), None, None) => valid_id(id),
        ("party", None, Some(_), Some(id)) => valid_id(id),
        _ => false,
    }
}

fn pos() -> T {
    record([
        field("area", integer(0, 15u8)),
        field("index", integer(0, 1_023u16)),
    ])
}

/// IWN-051 / SKC-016 named format arguments: a number or string, or for skill lines also
/// `{ string = key }` (a localized name). The host matches the alternatives in declared order
/// (issue #15), so numbers and strings are tried before the localized-name record.
pub(super) fn format_args() -> T {
    T::Map {
        value: Box::new(T::OneOf {
            variants: vec![
                T::NumberOrString {
                    max_len: crate::MAX_FILE_BYTES,
                },
                record([field("string", T::StringId)]),
            ],
        }),
        max_items: None,
    }
}

fn shop(with_entries: bool) -> RuleField {
    let mut fields = vec![
        field("id", u32_type()),
        field("currency", integer(0, u8::MAX)),
        field("buys", T::Bool),
        field("pages", integer(1, 32u8)),
        field("page_size", integer(1, 64u8)),
        field("grant_state", integer(0, u8::MAX)),
        field("grant_lifetime", u32_type()),
    ];
    if with_entries {
        fields.push(field("entries", list(record(shop_entry_fields()), 1024)));
    }
    field("shop", open_view(fields, &[]))
}

fn shop_entry_fields() -> Vec<RuleField> {
    vec![
        field("shop", u32_type()),
        field("item", u32_type()),
        field("page", integer(0, u8::MAX)),
        field("place", integer(0, u8::MAX)),
        field("price", optional(unsigned_exact())),
        field("stock", optional(u32_type())),
        field("restock", u32_type()),
    ]
}

pub(super) fn instance_view(extra: impl IntoIterator<Item = RuleField>) -> T {
    let mut fields = vec![
        field("count", integer(1, u32::MAX)),
        field("durability", u32_type()),
        field("state", integer(0, u8::MAX)),
    ];
    fields.extend(extra);
    open_view(fields, &["serial", "item", "expiry", "props"])
}

pub(super) fn instance() -> RuleField {
    field("instance", instance_view([]))
}

fn service() -> RuleField {
    field(
        "service",
        open_view(
            vec![
                field("id", integer(0, u16::MAX)),
                field("unseal_state", optional(integer(1, u8::MAX))),
            ],
            &[
                "key", "window", "inputs", "preview", "text", "confirm", "currency", "outcomes", "help",
            ],
        ),
    )
}

fn tax() -> T {
    T::WideInteger { min: -100, max: 1000 }
}

pub(super) fn shared(mut signature: RuleSignature) -> RuleSignature {
    signature.client_side = true;
    signature
}

pub(super) fn signatures() -> [RuleSignature; 23] {
    let character = || view("character");
    let item = || field("item", T::ItemView);
    let target = || field("target", optional(entity()));
    let rng = || field("rng", T::Rng);
    let owner_arg = || field("owner", owner(true));
    let money_default = || computed(uint(0));
    [
        shared(rule(
            "item_check_values",
            vec![character(), item()],
            [(
                "values",
                number_map(Some(32)),
                D::Map {
                    values: Default::default(),
                },
            )],
        )),
        shared(rule(
            "can_move",
            vec![character(), item(), field("from", pos()), field("to", pos())],
            [("code", item_code(), name("ok"))],
        )),
        // ITM-040, Q-1580: the client evaluates it for its local equip checks (IWN-012).
        shared(rule(
            "can_equip",
            vec![character(), item(), field("slot", integer(0, 31u8))],
            [("allowed", T::Bool, computed(D::Bool { value: true }))],
        )),
        rule(
            "carry_capacity",
            vec![character()],
            [("capacity", u32_type(), computed(uint(u32::MAX)))],
        ),
        rule(
            "can_use",
            vec![character(), item(), target()],
            [("code", item_code(), computed(name("ok")))],
        ),
        rule(
            "use_item",
            vec![character(), item(), target()],
            [
                ("skill", optional(u32_type()), computed(D::Absent)),
                ("consume", u32_type(), computed(uint(0))),
                ("code", item_code(), computed(name("unavailable"))),
                (
                    "opens",
                    optional(names(&["name_change_character", "name_change_clan"])),
                    D::Absent,
                ),
            ],
        ),
        rule(
            "wear_amount",
            vec![
                field("event", names(&["attack", "defence", "skill"])),
                character(),
                item(),
                field("amount", u32_type()),
            ],
            [("amount", u32_type(), uint(0))],
        ),
        rule(
            "loot_owner",
            std::iter::once(view("npc")).chain(death_snapshot()).collect(),
            [("result", optional(owner(false)), computed(D::Absent))],
        ),
        rule(
            "drop_money",
            vec![view("npc"), owner_arg(), rng()],
            [("amount", unsigned_exact(), money_default())],
        ),
        rule(
            "drop_rate",
            vec![view("npc"), owner_arg()],
            [("rate", number(0.0, 100.0), D::Number { value: 1.0 })],
        ),
        rule(
            "produce_item",
            vec![
                field("code", integer(0, u16::MAX)),
                view("npc"),
                owner_arg(),
                rng(),
            ],
            [("item", optional(u32_type()), computed(D::Absent))],
        ),
        rule(
            "party_loot_receiver",
            vec![
                field("party", party_view(true)),
                view("taker"),
                field(
                    "entry",
                    record([field("item", u32_type()), field("count", integer(1, u32::MAX))]),
                ),
                rng(),
            ],
            [("character", optional(character_id()), computed(D::Absent))],
        ),
        rule(
            "party_money_share",
            vec![
                field("party", party_view(true)),
                view("taker"),
                field("amount", unsigned_exact()),
            ],
            [(
                "shares",
                list(
                    record([
                        field("character", character_id()),
                        field("amount", unsigned_exact()),
                    ]),
                    64,
                ),
                computed(D::EmptyList),
            )],
        ),
        rule(
            "shop_entries",
            vec![shop(true), character()],
            [(
                "entries",
                // A full grid can exceed the published entry limit before the host truncates it.
                list(record(shop_entry_fields()), 32 * 64),
                D::InputField {
                    input: "shop".into(),
                    field: "entries".into(),
                },
            )],
        ),
        shared(rule(
            "buy_price",
            vec![
                character(),
                item(),
                field(
                    "entry",
                    record(
                        shop_entry_fields()
                            .into_iter()
                            .chain([field("currency", integer(0, u8::MAX))])
                            .collect::<Vec<_>>(),
                    ),
                ),
                field("tax_percent", tax()),
            ],
            [("price", unsigned_exact(), money_default())],
        )),
        rule(
            "shop_tax",
            vec![
                character(),
                shop(false),
                field(
                    "tax",
                    record([
                        field("kind", names(&["nation", "castle", "none"])),
                        field("rate", integer(0, 100_u8)),
                    ]),
                ),
            ],
            [(
                "tax_percent",
                tax(),
                D::InputField {
                    input: "tax".into(),
                    field: "rate".into(),
                },
            )],
        ),
        shared(rule(
            "sell_price",
            vec![character(), item(), instance()],
            [("price", unsigned_exact(), money_default())],
        )),
        shared(rule(
            "repair_price",
            vec![
                character(),
                item(),
                instance(),
                field("price_percent", integer(0, u16::MAX)),
            ],
            [("price", unsigned_exact(), money_default())],
        )),
        rule(
            "storage_open",
            vec![character()],
            [
                ("code", item_code(), name("ok")),
                ("fee", unsigned_exact(), money_default()),
            ],
        ),
        rule(
            "trade_allowed",
            vec![view("a"), view("b")],
            [("allowed", T::Bool, computed(D::Bool { value: true }))],
        ),
        rule(
            "service_outcome",
            vec![
                service(),
                field(
                    "recipe",
                    open_view(
                        vec![
                            field("id", u32_type()),
                            field("chance", integer(0, 1_000_000u32)),
                            field("cost", unsigned_exact()),
                        ],
                        &["service", "text", "match", "materials", "success", "failure"],
                    ),
                ),
                field(
                    "inputs",
                    list(record([field("role", integer(0, 15u8)), item()]), 16),
                ),
                character(),
                rng(),
            ],
            [(
                "result",
                record([field("success", T::Bool)]),
                computed(D::Record {
                    fields: [("success".into(), D::Bool { value: false })].into(),
                }),
            )],
        ),
        rule(
            "service_text_check",
            vec![character(), service(), field("text", T::String { max_len: 64 })],
            [("allowed", T::Bool, computed(D::Bool { value: false }))],
        ),
        rule(
            "stat_point_cost",
            vec![
                character(),
                field("stat", T::String { max_len: 32 }),
                field("points", u32_type()),
            ],
            [(
                "cost",
                u32_type(),
                D::Argument {
                    input: "points".into(),
                },
            )],
        ),
    ]
}
