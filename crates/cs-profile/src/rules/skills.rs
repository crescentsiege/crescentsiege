//! SKS-110 rule signatures and neutral fallbacks for server-computed defaults.

use super::world::{keyed_map, open_view};
use super::{RuleDefault as D, RuleField, RuleSignature, RuleType as T, field, integer};

const REPEAT: &[&str] = &[
    "replace",
    "refuse",
    "refuse_same_kind",
    "separate",
    "keep_stronger",
];
const CHECK_CODES: &[&str] = &[
    "ok",
    "unknown",
    "not_known",
    "dead",
    "stunned",
    "silenced",
    "state",
    "busy",
    "cooldown",
    "zone",
    "form",
    "weapon",
    "no_mp",
    "no_hp",
    "no_item",
    "no_target",
    "bad_target",
    "too_far",
    "already",
    "not_allowed",
    "other",
];
const OFFER_CODES: &[&str] = &["offer", "too_low", "none", "not_allowed"];
// ISV-010 and ITM-030 allow 15 non-worn areas and at most 32 worn slots.
const CARRIED_PLACES_MAX: u32 = 15 * 1024 + 32;
// ITM-010 bounds the count in a single stack.
const CARRIED_COUNT_MAX: i64 = CARRIED_PLACES_MAX as i64 * i32::MAX as i64;

fn names(values: &[&str]) -> T {
    T::Enum {
        values: values.iter().map(|value| (*value).into()).collect(),
    }
}

fn number(min: f64, max: f64) -> T {
    T::Number { min, max }
}

fn list(item: T, max_items: usize) -> T {
    T::List {
        item: Box::new(item),
        max_items,
    }
}

fn optional(value: T) -> T {
    T::Optional {
        value: Box::new(value),
    }
}

fn record<const N: usize>(fields: [RuleField; N]) -> T {
    T::Record {
        fields: fields.into(),
    }
}

fn open<const N: usize>(fields: [RuleField; N]) -> T {
    T::OpenView {
        fields: fields.into(),
        untyped_fields: Vec::new(),
    }
}

fn point() -> T {
    let coordinate = || number(-1_000_000.0, 1_000_000.0);
    record([
        field("x", coordinate()),
        field("y", coordinate()),
        field("z", coordinate()),
    ])
}

fn int(value: u32) -> D {
    D::Integer { value }
}

fn name(value: &str) -> D {
    D::Name { value: value.into() }
}

fn computed(fallback: D) -> D {
    D::EngineComputed {
        fallback: Box::new(fallback),
    }
}

fn input(input: &str, column: &str) -> D {
    D::InputField {
        input: input.into(),
        field: column.into(),
    }
}

fn rule<const N: usize>(
    name: &str,
    client_side: bool,
    inputs: Vec<RuleField>,
    results: [(&str, T, D); N],
) -> RuleSignature {
    let (outputs, default) = results
        .into_iter()
        .map(|(key, ty, default)| (field(key, ty), (key.into(), default)))
        .unzip();
    RuleSignature {
        name: name.into(),
        inputs,
        outputs,
        client_side,
        default,
    }
}

pub(super) fn mods() -> T {
    list(
        record([
            field("value", T::String { max_len: 255 }),
            field(
                "add",
                T::WideInteger {
                    min: i64::from(i32::MIN),
                    max: i64::from(i32::MAX),
                },
            ),
            field("percent", integer(0, 10_000u16)),
            field("override", optional(T::Bool)),
        ]),
        16,
    )
}

#[allow(
    clippy::expect_used,
    reason = "the engine registry always contains the WLD-111 hit and damage signatures"
)]
pub(super) fn signatures(world: &[RuleSignature]) -> Vec<RuleSignature> {
    let hit = world
        .iter()
        .find(|rule| rule.name == "hit_chance")
        .expect("WLD-111 hit rule");
    let damage = world
        .iter()
        .find(|rule| rule.name == "damage")
        .expect("WLD-111 damage rule");
    let entity = &hit.inputs.first().expect("hit_chance attacker").ty;
    let grade = &hit.outputs.first().expect("hit_chance grade").ty;
    let view = |key| field(key, entity.clone());
    let u32_type = || integer(0, u32::MAX);
    let u16_type = || integer(0, u16::MAX);
    let u64_type = || T::WideInteger {
        min: 0,
        max: (1 << 53) - 1,
    };
    let signed = || T::WideInteger {
        min: i64::from(i32::MIN),
        max: i64::from(i32::MAX),
    };
    let cast_time = || number(0.0, 60.0);
    let cooldown = || number(0.0, 86_400.0);
    let flight_speed = || number(0.0, 1_000.0);
    let duration = || number(-1.0, 604_800.0);
    let interval = || number(0.05, 600.0);
    let skill = || {
        field(
            "skill",
            open([
                field("id", u32_type()),
                field("cast_time", cast_time()),
                field("cooldown", cooldown()),
                field("mp_cost", u32_type()),
                field("hp_cost", u32_type()),
                field("item", optional(u32_type())),
                field("item_count", integer(1, 1_000u16)),
                field("flight_speed", flight_speed()),
            ]),
        )
    };
    let effect = || {
        field(
            "effect",
            open([
                field("amount", signed()),
                field("duration", duration()),
                field("interval", interval()),
                field("mods", mods()),
            ]),
        )
    };
    let relation = || names(&["self", "friend", "enemy"]);
    let instance = |incoming| {
        let mut fields = vec![
            field("status", integer(1, 1_023u16)),
            field("slot", u16_type()),
            field("beneficial", T::Bool),
            field("duration", duration()),
            field("mods", mods()),
        ];
        if incoming {
            fields.push(field("relation", relation()));
        }
        open_view(fields, &[])
    };
    let local = |key, client| {
        let mut fields = vec![field(
            "carried_counts",
            optional(keyed_map(
                integer(1, u32::MAX),
                T::WideInteger {
                    min: 1,
                    max: CARRIED_COUNT_MAX,
                },
                Some(CARRIED_PLACES_MAX),
            )),
        )];
        if client {
            fields.push(field("selected_buddy", optional(u32_type())));
        }
        field(key, super::world::entity_with(fields))
    };
    let resurrect_target = || {
        field(
            "target",
            super::world::entity_with(vec![field(
                "last_death",
                optional(record([
                    field("experience_loss", u64_type()),
                    field("source_kind", optional(names(&["player", "npc", "monster"]))),
                ])),
            )]),
        )
    };
    let home_centre = || {
        let coordinate = || number(-1_000_000.0, 1_000_000.0);
        record([
            field("zone", integer(1, u16::MAX)),
            field("x", coordinate()),
            field("z", coordinate()),
        ])
    };
    let home_character = || {
        field(
            "character",
            super::world::entity_with(vec![field(
                "home",
                record([
                    field("start", home_centre()),
                    field("bind", optional(home_centre())),
                ]),
            )]),
        )
    };
    let cast = || vec![view("caster"), skill()];
    let apply = || vec![view("caster"), view("target"), skill(), effect()];
    let character = || vec![view("character")];
    let rng = || field("rng", T::Rng);
    let power = || field("power", optional(integer(0, 100u8)));
    let mut damage_inputs = apply();
    damage_inputs.extend([field("grade", grade.clone()), power(), rng()]);
    let mut skill_damage = damage.clone();
    skill_damage.name = "skill_damage".into();
    skill_damage.inputs = damage_inputs;
    vec![
        RuleSignature {
            name: "respawn_scroll".into(),
            inputs: vec![view("player"), skill()],
            outputs: vec![field("accepted", T::Bool)],
            client_side: true,
            default: [("accepted".into(), D::Bool { value: true })].into(),
        },
        rule(
            "skill_known",
            true,
            vec![view("character"), skill()],
            [("known", T::Bool, computed(D::Bool { value: false }))],
        ),
        rule(
            "quest_done",
            true,
            vec![view("character"), field("quest", u32_type())],
            [("done", T::Bool, computed(D::Bool { value: false }))],
        ),
        rule(
            "relation",
            true,
            vec![view("a"), view("b")],
            [("kind", relation(), computed(name("enemy")))],
        ),
        rule(
            "skill_check",
            false,
            vec![
                local("caster", false),
                skill(),
                field("target", optional(entity.clone())),
                field("point", optional(point())),
            ],
            [(
                "result",
                record([
                    field("kind", names(CHECK_CODES)),
                    field(
                        "detail",
                        optional(record([
                            field(
                                "text",
                                T::String {
                                    max_len: cs_formats::table::ids::MAX_STRING_ID_LEN,
                                },
                            ),
                            field("args", list(T::String { max_len: 64 }, 8)),
                        ])),
                    ),
                ]),
                D::Kind { value: "ok".into() },
            )],
        ),
        rule(
            "skill_client_check",
            true,
            vec![
                local("character", true),
                skill(),
                field("target", optional(entity.clone())),
                field("point", optional(point())),
                field(
                    "stage",
                    T::String {
                        max_len: cs_formats::table::ids::MAX_SYMBOL_LEN,
                    },
                ),
            ],
            [(
                "result",
                record([
                    field("kind", names(CHECK_CODES)),
                    field("text", optional(T::StringId)),
                    field("colour", optional(u32_type())),
                ]),
                D::Kind { value: "ok".into() },
            )],
        ),
        rule(
            "skill_tooltip",
            true,
            vec![local("character", true), skill()],
            [(
                "lines",
                list(
                    record([
                        field("control", T::String { max_len: 255 }),
                        field("string", T::StringId),
                        field("args", super::items::format_args()),
                    ]),
                    8,
                ),
                computed(D::EmptyList),
            )],
        ),
        rule(
            "skill_timing",
            true,
            cast(),
            [
                ("cast_time", cast_time(), computed(input("skill", "cast_time"))),
                ("cooldown", cooldown(), input("skill", "cooldown")),
                ("fire_at", optional(number(0.0, 1.0)), D::Number { value: 1.0 }),
                // Q-2390: the cast action's blend before its first frame moves.
                ("fire_delay", optional(number(0.0, 5.0)), D::Number { value: 0.0 }),
                (
                    "action_time",
                    optional(number(0.0, 60.0)),
                    D::Number { value: 0.0 },
                ),
            ],
        ),
        rule(
            "skill_cost",
            true,
            cast(),
            [
                ("mp", u32_type(), input("skill", "mp_cost")),
                ("hp", u32_type(), input("skill", "hp_cost")),
                ("item", optional(u32_type()), input("skill", "item")),
                ("item_count", u16_type(), input("skill", "item_count")),
                // Q-2375: `mp` taken only once an effect of the skill took hold on its target.
                ("on_effect", optional(T::Bool), D::Bool { value: false }),
                // Q-2465: a cast with a flight pays at its landing; `on_effect` goes before it.
                ("at_landing", optional(T::Bool), D::Bool { value: false }),
            ],
        ),
        rule(
            "skill_hit",
            false,
            [apply(), vec![rng()]].concat(),
            [("grade", grade.clone(), computed(name("normal")))],
        ),
        skill_damage,
        rule(
            "skill_flight_speed",
            false,
            [cast(), vec![power()]].concat(),
            [("speed", flight_speed(), input("skill", "flight_speed"))],
        ),
        rule(
            "skill_heal",
            false,
            apply(),
            [("hp", u32_type(), computed(int(0)))],
        ),
        rule(
            "skill_over_time",
            false,
            [apply(), vec![rng()]].concat(),
            [
                ("ticks", integer(1, 10_000u16), computed(int(1))),
                ("tick", signed(), computed(int(0))),
                ("interval", interval(), input("effect", "interval")),
            ],
        ),
        rule(
            "status_values",
            false,
            apply(),
            [
                ("duration", duration(), input("effect", "duration")),
                ("mods", mods(), input("effect", "mods")),
            ],
        ),
        rule(
            "status_repeat",
            false,
            vec![
                view("target"),
                field("held", list(instance(false), 64)),
                field("new", instance(true)),
                field("area", T::Bool),
            ],
            [("policy", names(REPEAT), computed(name("replace")))],
        ),
        rule(
            "resurrect_vitals",
            false,
            vec![resurrect_target(), view("caster"), skill(), effect()],
            [
                ("hp", u32_type(), computed(input("target", "hp_max"))),
                ("mp", u32_type(), computed(input("target", "mp_max"))),
                ("experience", u64_type(), computed(int(0))),
            ],
        ),
        rule(
            "resurrect_experience",
            false,
            vec![resurrect_target()],
            [("allowed", T::Bool, D::Bool { value: true })],
        ),
        rule(
            "warp_home",
            false,
            vec![home_character(), rng()],
            [
                ("zone", integer(1, u16::MAX), computed(input("character", "zone"))),
                (
                    "point",
                    record([
                        field("x", number(-1_000_000.0, 1_000_000.0)),
                        field("y", optional(number(-1_000_000.0, 1_000_000.0))),
                        field("z", number(-1_000_000.0, 1_000_000.0)),
                    ]),
                    computed(input("character", "position")),
                ),
            ],
        ),
        rule(
            "skill_point_spend",
            false,
            vec![
                view("character"),
                field("page", integer(1, 15u8)),
                field("n", integer(1, 100u8)),
            ],
            [("kind", names(&["ok", "refused"]), name("ok"))],
        ),
        rule(
            "skill_reset_price",
            true,
            character(),
            [("price", u64_type(), int(0))],
        ),
        rule(
            "skill_reset_allowed",
            false,
            character(),
            [("kind", names(&["ok", "not_allowed"]), name("ok"))],
        ),
        rule(
            "skill_points_total",
            false,
            character(),
            [("points", u16_type(), computed(int(0)))],
        ),
        rule(
            "class_change_offer",
            false,
            character(),
            [(
                "result",
                record([
                    field("kind", names(OFFER_CODES)),
                    field("classes", optional(list(u16_type(), 8))),
                ]),
                computed(D::Kind { value: "none".into() }),
            )],
        ),
        rule(
            "class_change_allowed",
            false,
            vec![view("character"), field("class", u16_type())],
            [(
                "kind",
                names(&["ok", "money", "too_low", "not_allowed", "refused"]),
                name("ok"),
            )],
        ),
    ]
}

/// Checks the class list of a typed SKS-024 result.
pub fn check_class_change_offer_shape(kind: &str, classes: Option<&[u16]>) -> bool {
    let classes = classes.unwrap_or_default();
    match kind {
        "offer" => (1..=8).contains(&classes.len()),
        _ => OFFER_CODES.contains(&kind) && classes.is_empty(),
    }
}

/// Checks a typed SKS-110 result's optional detail.
pub fn check_skill_check_shape(kind: &str, detail: Option<&str>) -> bool {
    CHECK_CODES.contains(&kind) && detail.is_none_or(cs_formats::table::ids::is_valid_string_id)
}

/// Checks the disjoint duration range on a typed `status_values` result.
pub fn check_status_values_duration(duration: f64) -> bool {
    crate::engine::skill_server::valid_duration(duration)
}
