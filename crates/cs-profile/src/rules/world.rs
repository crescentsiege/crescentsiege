//! WLD-110 entity views and WLD-111 server rules through warp_allowed.

use super::{RuleDefault, RuleField, RuleSignature, RuleType, field, integer, number_map};

const EXACT_INTEGER_MAX: i64 = (1 << 53) - 1;
const DAMAGE_LIST_MAX: usize = 64; // WLD-084
const PARTY_SIZE_MAX: usize = 64; // NQS-060

// Q-800: `skill` carries the skill ID as the action number (SKS-052). A script that does not distinguish a kind
// treats it as `strike`.
const ACTION_KINDS: &[&str] = &["strike", "ranged", "special", "skill"];
const HIT_GRADES: &[&str] = &["miss", "normal", "success", "critical"];
const POSTURES: &[&str] = &["standing", "moving", "sitting"];
const NPC_ACTIONS: &[&str] = &["strike", "special", "skill"];
// MSG 0x0A1A
const WARP_CODES: &[&str] = &[
    "ok",
    "level",
    "level_range",
    "money",
    "nation",
    "war",
    "siege",
    "points",
    "not_allowed",
    "closed",
    "busy",
    "cooldown",
    "too_far",
    "full",
    "other",
];

pub(super) fn names(values: &[&str]) -> RuleType {
    RuleType::Enum {
        values: values.iter().map(|&value| value.into()).collect(),
    }
}

pub(super) fn unsigned_exact() -> RuleType {
    RuleType::WideInteger {
        min: 0,
        max: EXACT_INTEGER_MAX,
    }
}

pub(super) fn number(min: f64, max: f64) -> RuleType {
    RuleType::Number { min, max }
}

pub(super) fn optional(value: RuleType) -> RuleType {
    RuleType::Optional {
        value: Box::new(value),
    }
}

pub(super) fn list(item: RuleType, max_items: usize) -> RuleType {
    RuleType::List {
        item: Box::new(item),
        max_items,
    }
}

pub(super) fn record(fields: impl Into<Vec<RuleField>>) -> RuleType {
    RuleType::Record {
        fields: fields.into(),
    }
}

pub(super) fn open_view(fields: Vec<RuleField>, untyped_fields: &[&str]) -> RuleType {
    RuleType::OpenView {
        fields,
        untyped_fields: untyped_fields.iter().map(|&name| name.into()).collect(),
    }
}

pub(super) fn keyed_map(key: RuleType, value: RuleType, max_items: Option<u32>) -> RuleType {
    RuleType::KeyedMap {
        key: Box::new(key),
        value: Box::new(value),
        max_items,
    }
}

fn decimal_id(min: u64, max: u64) -> RuleType {
    RuleType::DecimalId {
        min: min.to_string(),
        max: max.to_string(),
    }
}

pub(super) fn character_id() -> RuleType {
    decimal_id(0, u64::MAX)
}

pub(super) fn equipment() -> RuleType {
    RuleType::Map {
        value: Box::new(RuleType::ItemView),
        max_items: Some(32),
    }
}

fn player_fields() -> Vec<RuleField> {
    vec![
        field("name", optional(RuleType::String { max_len: 32 })),
        // WLD-110: on the server, the ISV-022 carried balance and the persistent CharId (ISV-140 decimal form).
        field("money", optional(unsigned_exact())),
        field("character_id", optional(character_id())),
        field("bag_free", optional(integer(0, u16::MAX))),
        field(
            "base_stats",
            optional(RuleType::NamedMap {
                fields: vec![
                    field("free_stat_points", integer(0, u16::MAX)),
                    field("free_skill_points", integer(0, u16::MAX)),
                ],
                value: Box::new(RuleType::WideInteger {
                    min: i64::from(i32::MIN),
                    max: i64::from(i32::MAX),
                }),
                // CHA-010 names up to 256 stats, including the pools when registered.
                max_items: 258,
            }),
        ),
        field(
            "skill_pages",
            optional(keyed_map(decimal_id(1, 15), integer(0, u16::MAX), Some(15))),
        ),
        field(
            "quest_events",
            optional(keyed_map(
                decimal_id(1, u64::from(u32::MAX)),
                names(&["available", "active", "done", "ready"]),
                Some(16_384),
            )),
        ),
        field("form", optional(integer(1, u32::MAX))),
        field(
            "states",
            optional(RuleType::Flags {
                values: [
                    "stunned",
                    "rooted",
                    "silenced",
                    "disarmed",
                    "stealth",
                    "detect",
                    "no_cooldown",
                    "invulnerable",
                    "blind",
                    "blocks_stealth",
                ]
                .map(str::to_owned)
                .into(),
            }),
        ),
        field("in_party", optional(RuleType::Bool)),
        field("party_leader", optional(RuleType::Bool)),
    ]
}

fn statuses() -> RuleType {
    optional(list(
        record([
            field("status", RuleType::String { max_len: 32 }),
            field("skill", optional(integer(1, u32::MAX))),
            field("mods", super::skills::mods()),
            field("beneficial", RuleType::Bool),
            field("remaining", optional(number(0.0, 604_800.0))),
        ]),
        64,
    ))
}

pub(super) fn character() -> RuleField {
    let mut fields = vec![
        field("race", integer(0, u16::MAX)),
        field("class", integer(0, u16::MAX)),
        field("level", integer(1, u16::MAX)),
        field("stats", number_map(None)),
        field("equipment", equipment()),
        field("zone", integer(1, u16::MAX)),
        field("hp", optional(integer(0, u32::MAX))),
        field("statuses", statuses()),
    ];
    fields.extend(player_fields());
    fields.extend(war_fields());
    field("character", record(fields))
}

pub(super) fn reward_character() -> RuleField {
    field("character", entity_with(vec![field("online", RuleType::Bool)]))
}

fn war_fields() -> Vec<RuleField> {
    let points = || RuleType::WideInteger {
        min: -((1_i64 << 53) - 1),
        max: (1_i64 << 53) - 1,
    };
    let mut wars = wars_view();
    wars.ty = optional(wars.ty);
    vec![
        field("points", optional(points())),
        field("points_month", optional(points())),
        field("title", optional(integer(0, u16::MAX))),
        field("commander", optional(RuleType::Bool)),
        field("is_ruler", optional(RuleType::Bool)),
        field("in_enemy_home", optional(RuleType::Bool)),
        field("in_own_home", optional(RuleType::Bool)),
        field("war", optional(super::c6::war_view())),
        wars,
        field(
            "nation_events",
            optional(record([
                field("coin", optional(integer(0, u8::MAX))),
                field("experience", optional(integer(0, u8::MAX))),
            ])),
        ),
    ]
}

pub(super) fn wars_view() -> RuleField {
    field(
        "wars",
        keyed_map(
            integer(1, u16::MAX),
            record([
                field("state", names(&["closed", "open", "closing"])),
                field("last_winner", optional(integer(1, u8::MAX))),
            ]),
            Some(32),
        ),
    )
}

pub(super) fn entity() -> RuleType {
    entity_with(Vec::new())
}

pub(super) fn entity_with(extra: Vec<RuleField>) -> RuleType {
    let mut fields = vec![
        field("id", integer(0, u32::MAX)),
        field("kind", names(&["player", "npc", "monster"])),
        field("level", integer(0, u16::MAX)),
        field("nation", integer(0, u8::MAX)),
        field("race", optional(integer(0, u16::MAX))),
        field("class", optional(integer(0, u16::MAX))),
        field("hp", optional(integer(0, u32::MAX))),
        field("hp_max", integer(1, u32::MAX)),
        field("mp", integer(0, u32::MAX)),
        field("mp_max", integer(0, u32::MAX)),
        field("zone", integer(1, u16::MAX)),
        field("gm", integer(0, u8::MAX)),
        field("protected", RuleType::Bool),
        field("posture", names(POSTURES)),
        field("stats", number_map(None)),
        field("equipment", optional(equipment())),
        field("statuses", statuses()),
        field(
            "state",
            optional(names(&[
                "standing",
                "moving",
                "attacking",
                "tracing",
                "fighting",
                "healing",
                "fainting",
                "sleeping",
                "dead",
            ])),
        ),
        field("base_values", number_map(Some(64))),
        // WLD-110, ZON-062 (Q-1604): the area codes at the entity's horizontal position. Optional so views built
        // before a producer fills it stay valid; a rule reads nil as "no areas".
        field("areas", optional(list(integer(0, u16::MAX), 64))),
    ];
    fields.extend(player_fields());
    fields.extend(war_fields());
    fields.extend(extra);
    open_view(fields, &["template", "position", "clan", "rank_mark", "counters"])
}

pub(super) fn view(name: &str) -> RuleField {
    field(name, entity())
}

pub(super) fn name(value: &str) -> RuleDefault {
    RuleDefault::Name { value: value.into() }
}

pub(super) fn computed(fallback: RuleDefault) -> RuleDefault {
    RuleDefault::EngineComputed {
        fallback: Box::new(fallback),
    }
}

pub(super) fn rule<const N: usize>(
    name: &str,
    inputs: Vec<RuleField>,
    results: [(&str, RuleType, RuleDefault); N],
) -> RuleSignature {
    let (outputs, default) = results
        .into_iter()
        .map(|(key, ty, default)| (field(key, ty), (key.to_owned(), default)))
        .unzip();
    RuleSignature {
        name: name.into(),
        inputs,
        outputs,
        client_side: false,
        default,
    }
}

pub(super) fn signatures() -> [RuleSignature; 15] {
    let rng = || field("rng", RuleType::Rng);
    let u16_type = || integer(0, u16::MAX);
    let u32_type = || integer(0, u32::MAX);
    let int = |value| RuleDefault::Integer { value };
    let maximum = |vital: &str| RuleDefault::InputField {
        input: "character".into(),
        field: format!("{vital}_max"),
    };
    let damage_vital = || integer(0, 1_000_000_000u32);
    [
        rule(
            "npc_strike_allowed",
            vec![view("player"), view("npc")],
            [("allowed", RuleType::Bool, RuleDefault::Bool { value: true })],
        ),
        rule(
            "hit_chance",
            vec![
                view("attacker"),
                view("target"),
                // WLD-111, Q-800: the action number; for kind `skill` it is the skill ID (u32, SKS-001, SKS-052).
                field(
                    "action",
                    record([field("kind", names(ACTION_KINDS)), field("action", u32_type())]),
                ),
                rng(),
            ],
            [("grade", names(HIT_GRADES), computed(name("normal")))],
        ),
        rule(
            "attack_result",
            vec![
                view("attacker"),
                view("target"),
                field(
                    "action",
                    record([field("kind", names(ACTION_KINDS)), field("action", u32_type())]),
                ),
                field("grade", names(HIT_GRADES)),
                field("hp_lost", u32_type()),
            ],
            [(
                "result",
                names(&["miss", "hit", "critical", "block"]),
                computed(name("hit")),
            )],
        ),
        rule(
            "damage",
            vec![
                view("attacker"),
                view("target"),
                field(
                    "action",
                    record([
                        field("kind", names(ACTION_KINDS)),
                        field("grade", names(HIT_GRADES)),
                        field("action", u32_type()),
                    ]),
                ),
                rng(),
            ],
            [
                ("hp", damage_vital(), computed(int(0))),
                ("mp", damage_vital(), int(0)),
                ("attacker_hp", damage_vital(), int(0)),
                ("attacker_mp", damage_vital(), int(0)),
                ("attacker_hp_loss", optional(damage_vital()), int(0)),
                // ISV-040: wear applied to the target's defence items.
                (
                    "defence_wear_amount",
                    optional(damage_vital()),
                    RuleDefault::Absent,
                ),
                ("stun", number(0.0, 60.0), RuleDefault::Number { value: 0.0 }),
            ],
        ),
        rule(
            "regen",
            vec![
                view("entity"),
                field(
                    "context",
                    record([
                        field("posture", names(POSTURES)),
                        field("in_combat", RuleType::Bool),
                    ]),
                ),
            ],
            [
                ("hp", u32_type(), computed(int(1))),
                ("mp", u32_type(), computed(int(1))),
            ],
        ),
        experience(),
        rule(
            "experience_gain",
            vec![
                character(),
                field(
                    "amount",
                    RuleType::WideInteger {
                        min: 1,
                        max: EXACT_INTEGER_MAX,
                    },
                ),
            ],
            [(
                "amount",
                unsigned_exact(),
                RuleDefault::Argument {
                    input: "amount".into(),
                },
            )],
        ),
        rule(
            "level_rewards",
            vec![character(), field("new_level", integer(1, u16::MAX))],
            [
                ("stat_points", u16_type(), int(0)),
                ("skill_points", u16_type(), int(0)),
            ],
        ),
        rule(
            "death_penalty",
            vec![
                view("victim"),
                field("killer", optional(entity())),
                field("cause", names(&["strike", "skill", "other"])),
            ],
            [("amount", unsigned_exact(), int(0))],
        ),
        rule(
            "respawn_vitals",
            vec![view("character")],
            [
                ("hp", u32_type(), maximum("hp")),
                ("mp", u32_type(), maximum("mp")),
                // Absent: `respawn.protect_time`.
                (
                    "protect_seconds",
                    optional(number(0.0, 60.0)),
                    RuleDefault::Absent,
                ),
            ],
        ),
        rule(
            "respawn_redirect",
            vec![view("character")],
            [("zone", optional(integer(1, u16::MAX)), RuleDefault::Absent)],
        ),
        rule(
            "retarget",
            vec![view("npc"), view("current_target"), view("attacker"), rng()],
            [("kind", names(&["keep", "switch"]), name("keep"))],
        ),
        rule(
            "npc_action",
            vec![view("npc"), view("target"), rng()],
            [(
                "result",
                record([
                    field("kind", names(NPC_ACTIONS)),
                    field("action", optional(u16_type())),
                    field("skill", optional(u32_type())),
                    field("area", optional(RuleType::Bool)),
                    field("extra_delay", optional(number(0.0, 10.0))),
                ]),
                computed(RuleDefault::Kind {
                    value: "strike".into(),
                }),
            )],
        ),
        rule(
            "npc_heal",
            vec![view("healer"), view("target")],
            [("hp", u32_type(), computed(int(0)))],
        ),
        rule(
            "warp_allowed",
            vec![
                view("character"),
                field(
                    "warp",
                    open_view(
                        vec![
                            field("id", u32_type()),
                            field("group", u32_type()),
                            field("price", u32_type()),
                            field("to_zone", integer(1, u16::MAX)),
                            field("spread", number(0.0, f64::from(f32::MAX))),
                            field("min_level", u16_type()),
                        ],
                        &[
                            "trigger",
                            "name",
                            "notice",
                            "to_position",
                            "to_heading",
                            "nations",
                        ],
                    ),
                ),
            ],
            [(
                "result",
                record([
                    field("kind", names(WARP_CODES)),
                    field("args", optional(list(RuleType::String { max_len: 64 }, 8))),
                ]),
                RuleDefault::Kind { value: "ok".into() },
            )],
        ),
    ]
}

fn distance() -> RuleType {
    optional(number(0.0, f64::MAX))
}

pub(super) fn party_view(pickup: bool) -> RuleType {
    let mut member = vec![
        field("id", character_id()),
        field("level", integer(1, u16::MAX)),
        field("online", RuleType::Bool),
        field("alive", RuleType::Bool),
        field("same_zone", RuleType::Bool),
        field("distance", distance()),
        field("entity", optional(entity())),
    ];
    let mut party = vec![field("id", integer(0, u32::MAX)), field("leader", character_id())];
    if pickup {
        member.push(field("eligible", RuleType::Bool));
        // ISV-053 §14 (Q-1440): a trade open, a stall that is not none or a browse session.
        member.push(field("busy", RuleType::Bool));
        party.push(field("loot_mode", names(&["taker", "round_robin", "random"])));
    }
    party.push(field("members", list(record(member), PARTY_SIZE_MAX)));
    record(party)
}

pub(super) fn death_snapshot() -> [RuleField; 3] {
    let damage_entry = record([
        field("id", character_id()),
        field("player", optional(entity())),
        field("damage", unsigned_exact()),
        field("distance", distance()),
        field("party", optional(integer(0, u32::MAX))),
    ]);
    [
        field("total_damage", unsigned_exact()),
        field("damage_list", list(damage_entry, DAMAGE_LIST_MAX)),
        field("parties", list(party_view(false), DAMAGE_LIST_MAX)),
    ]
}

fn experience() -> RuleSignature {
    let award = record([
        field("player", character_id()),
        field("amount", unsigned_exact()),
        field("bonus", optional(integer(0, 10_000u16))),
    ]);
    rule(
        "experience",
        std::iter::once(view("victim")).chain(death_snapshot()).collect(),
        [(
            "awards",
            list(award, DAMAGE_LIST_MAX * PARTY_SIZE_MAX),
            computed(RuleDefault::EmptyList),
        )],
    )
}

/// Checks the fields present in a typed `npc_action` result (excluding `kind` and absent values).
/// Call this after checking the result against the signature.
pub fn check_npc_action_shape<'a>(kind: &str, fields: impl IntoIterator<Item = &'a str>) -> bool {
    let expected: &[&str] = match kind {
        "strike" => &[],
        "special" => &["action", "area", "extra_delay"],
        "skill" => &["skill", "area", "extra_delay"],
        _ => return false,
    };
    let mut count = 0;
    let mut seen = [false; 3];
    for field in fields {
        let Some(index) = expected.iter().position(|&name| name == field) else {
            return false;
        };
        let Some(present) = seen.get_mut(index) else {
            return false;
        };
        if *present {
            return false;
        }
        *present = true;
        count += 1;
    }
    count == expected.len()
}

/// Checks the argument shape of a typed `warp_allowed` result. The protocol specifies
/// argument counts for `level`, `level_range`, `war` and `siege`. Other refusal
/// codes can carry message placeholders. Call this after checking the signature.
pub fn check_warp_allowed_shape(kind: &str, args: Option<&[String]>) -> bool {
    match kind {
        "ok" => args.is_none(),
        "level" | "war" | "siege" => args.is_some_and(|args| args.len() == 1),
        "level_range" => args.is_some_and(|args| args.len() == 2),
        _ => WARP_CODES.contains(&kind),
    }
}
