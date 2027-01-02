//! NQS-025, NQS-140, CSS-150, WAR-120 and BLS-045 signatures.

use super::{
    RuleDefault as D, RuleField, RuleSignature, RuleType as T, field, integer,
    world::{
        self, character, character_id, computed, entity, list, name, names, optional, record, rule,
        unsigned_exact, view,
    },
};

const ZERO: D = D::Integer { value: 0 };
const FALSE: D = D::Bool { value: false };
const TRUE: D = D::Bool { value: true };
const SOCIAL_CODES: &[&str] = &[
    "ok",
    "not_found",
    "offline",
    "dead",
    "other_nation",
    "already_in_clan",
    "already_allied",
    "not_in_clan",
    "not_member",
    "no_permission",
    "clan_full",
    "self",
    "declined",
    "wrong_zone",
    "wrong_place",
    "level_too_low",
    "not_enough_money",
    "money_limit",
    "name_taken",
    "name_invalid",
    "too_long",
    "name_too_long",
    "too_soon",
    "limit",
    "duplicate",
    "too_far",
    "busy",
    "not_allowed",
    "tier_too_low",
    "points_too_low",
    "amount_too_high",
    "amount_too_low",
    "no_target",
    "in_progress",
    "not_in_progress",
    "password",
    "full",
    "mailbox_full",
    "item_not_allowed",
    "no_space",
    "too_heavy",
    "stale",
    "price_changed",
    "expired",
    "unavailable",
    "other",
];
/// NQS-060's largest party (`party.max_size` 64) less the subject.
const PARTY_OTHERS_MAX: usize = 63;
/// A `stats` table key (CHA-010).
const STAT_KEY_MAX: usize = 32;
const VICTORY: &[&str] = &[
    "keepers",
    "captures",
    "hold",
    "fewer_dead",
    "more_kills",
    "score",
    "cleared",
    "fewer_lost",
    "not_last_winner",
    "gm",
];

fn u8_type() -> T {
    integer(0, u8::MAX)
}
fn u16_type() -> T {
    integer(0, u16::MAX)
}
fn u32_type() -> T {
    integer(0, u32::MAX)
}
fn signed_exact() -> T {
    T::WideInteger {
        min: -((1_i64 << 53) - 1),
        max: (1_i64 << 53) - 1,
    }
}
fn i32_type() -> T {
    T::WideInteger {
        min: i64::from(i32::MIN),
        max: i64::from(i32::MAX),
    }
}
fn short_text(max_len: usize) -> T {
    T::String { max_len }
}

fn shared(mut signature: RuleSignature) -> RuleSignature {
    signature.client_side = true;
    signature
}

fn input(input: &str) -> D {
    D::Argument { input: input.into() }
}

fn clan(label: &str) -> RuleField {
    field(
        label,
        record([
            field("id", u32_type()),
            field("nation", u8_type()),
            field("name", short_text(48)),
            field("chief", optional(character_id())),
            field("grade", integer(1, 32_u8)),
            field("tier", integer(1, 254_u8)),
            field("ranking", u16_type()),
            field("points", unsigned_exact()),
            field("members", u16_type()),
            field("member_max", u16_type()),
            field("created", unsigned_exact()),
            field("wins", u32_type()),
            field("losses", u32_type()),
            field("alliance", u32_type()),
        ]),
    )
}

pub(super) fn war_view() -> T {
    world::open_view(
        vec![
            field("id", integer(1, u16::MAX)),
            field("state", names(&["closed", "open", "closing"])),
            field("seconds_open", u32_type()),
            field("winner", optional(u8_type())),
        ],
        &["kind", "zones", "nations", "last_winner"],
    )
}

fn tally() -> T {
    record([
        field("kills", u32_type()),
        field("deaths", u32_type()),
        field("points", unsigned_exact()),
        field("seconds", u32_type()),
    ])
}

fn kill_context() -> RuleField {
    field(
        "context",
        record([
            view("killer"),
            view("victim"),
            field("zone", u16_type()),
            field("war", optional(war_view())),
            field("in_enemy_home", T::Bool),
            field("party", optional(world::party_view(false))),
            field("killer_tally", optional(tally())),
            field("victim_tally", optional(tally())),
            field(
                "pair",
                optional(record([
                    field("killer_to_victim", optional(u32_type())),
                    field("victim_to_killer", optional(u32_type())),
                ])),
            ),
        ]),
    )
}

fn awards(amount: T, max_items: usize) -> T {
    list(
        record([field("player", character_id()), field("amount", amount)]),
        max_items,
    )
}

pub(super) fn signatures() -> Vec<RuleSignature> {
    let dual = || vec![view("inviter"), view("invitee")];
    let clan_and_amount = |argument| vec![character(), clan("clan"), field(argument, unsigned_exact())];
    let war = || field("war", war_view());
    let mut rules = vec![
        shared(rule(
            "party_level_band",
            vec![field("level", integer(1, u16::MAX))],
            [
                ("low", integer(1, u16::MAX), D::Integer { value: 1 }),
                (
                    "high",
                    integer(1, u16::MAX),
                    computed(D::Integer {
                        value: u32::from(u16::MAX),
                    }),
                ),
            ],
        )),
        shared(rule(
            "party_level_ok",
            vec![
                view("inviter"),
                view("invitee"),
                field("side", optional(names(&["client", "server"]))),
            ],
            [("allowed", T::Bool, computed(TRUE))],
        )),
        rule("party_form_clan_only", dual(), [("clan_only", T::Bool, FALSE)]),
        rule(
            "party_allowed",
            vec![view("inviter"), view("invitee"), field("clan_only", T::Bool)],
            [(
                "code",
                names(&[
                    "ok",
                    "declined",
                    "blocked",
                    "timeout",
                    "self",
                    "not_found",
                    "busy",
                    "pending",
                    "full",
                    "level",
                    "nation",
                    "zone",
                    "region",
                    "not_leader",
                    "not_member",
                    "not_allowed",
                    "other",
                    "clan",
                    "clan_zone",
                ]),
                name("ok"),
            )],
        ),
        shared(rule(
            "quest_reward_amount",
            vec![
                character(),
                field(
                    "kind",
                    names(&[
                        "item",
                        "money",
                        "experience",
                        "stat_points",
                        "skill_points",
                        "national_points",
                    ]),
                ),
                field(
                    "code",
                    T::WideInteger {
                        min: -((1_i64 << 53) - 1),
                        max: -1,
                    },
                ),
            ],
            [("amount", unsigned_exact(), ZERO)],
        )),
        rule(
            "stat_reset_price",
            vec![character()],
            [("price", unsigned_exact(), ZERO)],
        ),
        rule(
            "stat_reset_check",
            vec![character()],
            [(
                "code",
                names(&[
                    "ok",
                    "not_enough_money",
                    "nothing_to_reset",
                    "equipped",
                    "level",
                    "class",
                    "price_changed",
                    "too_far",
                    "other",
                ]),
                name("ok"),
            )],
        ),
        rule(
            "stat_reset",
            vec![character()],
            [
                (
                    "base_stats",
                    T::Map {
                        value: Box::new(signed_exact()),
                        max_items: Some(16),
                    },
                    computed(D::Map {
                        values: Default::default(),
                    }),
                ),
                ("free_points", u32_type(), computed(ZERO)),
            ],
        ),
        rule(
            "party_level_award",
            // NQS-071 (Q-1667): the member who gained a level and the other online members of its
            // party; the distance is horizontal, in the subject's zone only.
            vec![
                field(
                    "subject",
                    record([
                        field("level", integer(1, u16::MAX)),
                        field("awards_stat_points", T::Bool),
                        field("state_bits", u32_type()),
                    ]),
                ),
                field(
                    "members",
                    list(
                        record([
                            field("id", character_id()),
                            field("alive", T::Bool),
                            field("level", integer(1, u16::MAX)),
                            field("state_bits", u32_type()),
                            field("distance", optional(world::number(0.0, f64::MAX))),
                        ]),
                        PARTY_OTHERS_MAX,
                    ),
                ),
            ],
            [(
                "awards",
                list(
                    record([
                        field("member", character_id()),
                        field("stat", short_text(STAT_KEY_MAX)),
                        field("amount", u32_type()),
                        field("message", T::StringId),
                    ]),
                    8,
                ),
                D::EmptyList,
            )],
        ),
        rule(
            "clan_create_allowed",
            vec![character()],
            [("code", names(SOCIAL_CODES), name("ok"))],
        ),
        rule(
            "clan_grade",
            vec![clan("clan")],
            [("grade", integer(1, 32_u8), computed(D::Integer { value: 5 }))],
        ),
        rule(
            "clan_tier",
            vec![clan("clan")],
            [(
                "tier",
                integer(1, 254_u8),
                D::InputField {
                    input: "clan".into(),
                    field: "tier".into(),
                },
            )],
        ),
        rule(
            "clan_donation",
            clan_and_amount("amount"),
            [
                ("take", unsigned_exact(), input("amount")),
                ("add", unsigned_exact(), input("amount")),
            ],
        ),
        rule(
            "clan_leave_refund",
            clan_and_amount("donated"),
            [("refund", unsigned_exact(), ZERO)],
        ),
        rule(
            "clan_auto_share",
            clan_and_amount("gain"),
            [("share", unsigned_exact(), ZERO)],
        ),
        rule(
            "clan_war_result",
            vec![
                field("kind", names(&["war", "battle"])),
                clan("a"),
                clan("b"),
                field("kills_by_clan", world::keyed_map(u32_type(), u32_type(), Some(2))),
                field(
                    "scores",
                    T::Map {
                        value: Box::new(signed_exact()),
                        max_items: None,
                    },
                ),
            ],
            [("outcome", names(&["win_a", "win_b", "draw"]), name("draw"))],
        ),
        rule(
            "mail_capacity",
            vec![character()],
            [(
                "capacity",
                integer(1, 200_u16),
                computed(D::Integer { value: 20 }),
            )],
        ),
        shared(rule(
            "mail_postage",
            vec![
                character(),
                field("money", unsigned_exact()),
                field("has_item", T::Bool),
            ],
            [("postage", unsigned_exact(), computed(ZERO))],
        )),
        rule(
            "mail_allowed",
            vec![view("sender"), view("receiver")],
            [("code", names(SOCIAL_CODES), name("ok"))],
        ),
        rule(
            "strike_allowed",
            // WAR-120, Q-1604: `skill` is true for a harmful skill, false for a basic strike.
            vec![view("attacker"), view("target"), field("skill", T::Bool)],
            [("allowed", T::Bool, computed(FALSE))],
        ),
        rule(
            "kill_points",
            vec![kill_context()],
            [("awards", awards(i32_type(), 64), D::EmptyList)],
        ),
        rule(
            "kill_money",
            vec![kill_context()],
            [("awards", awards(signed_exact(), 64), D::EmptyList)],
        ),
        rule(
            "keeper_reward",
            vec![
                war(),
                field(
                    "objective",
                    world::open_view(vec![field("id", u32_type()), field("index", u8_type())], &[]),
                ),
                field("top_damager", optional(entity())),
                field("party", optional(world::party_view(false))),
            ],
            [(
                "awards",
                list(
                    record([
                        field("player", character_id()),
                        field("coins", unsigned_exact()),
                        field("points", integer(0, i32::MAX as u32)),
                    ]),
                    64,
                ),
                D::EmptyList,
            )],
        ),
        rule(
            "npc_points",
            std::iter::once(view("victim"))
                .chain(world::death_snapshot())
                .collect(),
            [("awards", awards(i32_type(), 64 * 64), D::EmptyList)],
        ),
        rule(
            "war_score",
            vec![war(), field("nation", u8_type())],
            [("score", i32_type(), ZERO)],
        ),
        rule(
            "war_reward",
            vec![
                war(),
                world::reward_character(),
                field("outcome", names(&["won", "lost", "draw", "cleared"])),
                field("decided_by", optional(names(VICTORY))),
                field("tally", tally()),
            ],
            [
                ("points", i32_type(), ZERO),
                ("money", signed_exact(), ZERO),
                (
                    "items",
                    list(
                        record([
                            field("item", u32_type()),
                            field("count", integer(1, u32::MAX)),
                            field("unless_held", T::Bool),
                        ]),
                        8,
                    ),
                    D::EmptyList,
                ),
            ],
        ),
        rule(
            "open_war",
            vec![
                war(),
                field(
                    "realm_time",
                    record([
                        field("year", u16_type()),
                        field("month", u8_type()),
                        field("day", u8_type()),
                        field("hour", integer(0, 23_u8)),
                        field("minute", integer(0, 59_u8)),
                    ]),
                ),
            ],
            [("open", T::Bool, FALSE)],
        ),
        // ROM-011: evaluated once a minute for each event without an open sign-up.
        rule(
            "open_room_event",
            vec![
                field("event", record([field("id", u16_type())])),
                field(
                    "realm_time",
                    record([
                        field("year", u16_type()),
                        field("month", u8_type()),
                        field("day", u8_type()),
                        field("hour", integer(0, 23_u8)),
                        field("minute", integer(0, 59_u8)),
                    ]),
                ),
            ],
            [("open", T::Bool, FALSE)],
        ),
        // ROM-031: asked at an event room's result, once per player still in the room.
        rule(
            "room_event_reward",
            vec![
                field("event", record([field("id", u16_type())])),
                world::reward_character(),
                field("outcome", names(&["won", "lost", "draw"])),
                field("bracket", integer(0, 7_u8)),
                field(
                    "tally",
                    record([
                        field("kills", u32_type()),
                        field("deaths", u32_type()),
                        field("score", u32_type()),
                        field("seconds", u32_type()),
                    ]),
                ),
            ],
            [
                ("points", i32_type(), ZERO),
                ("money", signed_exact(), ZERO),
                (
                    "items",
                    list(
                        record([
                            field("item", u32_type()),
                            field("count", integer(1, u32::MAX)),
                            field("unless_held", T::Bool),
                        ]),
                        8,
                    ),
                    D::EmptyList,
                ),
                ("experience", unsigned_exact(), ZERO),
                ("experience_percent", integer(0, 100_u8), ZERO),
                ("plain", T::Bool, FALSE),
            ],
        ),
        rule(
            "zone_flags",
            vec![character(), field("zone", u16_type())],
            [("flags", u16_type(), ZERO)],
        ),
        rule(
            "event_marks",
            vec![war()],
            [
                ("npcs", list(u32_type(), 4), D::EmptyList),
                ("player", optional(u32_type()), D::Absent),
            ],
        ),
        rule(
            "senator",
            vec![character()],
            [("allowed", T::Bool, computed(FALSE))],
        ),
        rule(
            "map_voter",
            vec![character(), field("place", optional(integer(1, u16::MAX)))],
            [("allowed", T::Bool, computed(FALSE))],
        ),
        rule(
            "ruler_command_cost",
            vec![
                field(
                    "command",
                    names(&["coin_event", "exp_event", "prize", "weather", "royal_order"]),
                ),
                field("rate", optional(u8_type())),
                field("amount", optional(unsigned_exact())),
            ],
            [("cost", unsigned_exact(), ZERO)],
        ),
        rule(
            "report_authority",
            vec![view("character")],
            [("allowed", T::Bool, computed(FALSE))],
        ),
        rule(
            "siege_assault",
            vec![
                field(
                    "castle",
                    world::open_view(vec![field("id", u8_type()), field("war", u16_type())], &[]),
                ),
                clan("clan"),
            ],
            [("allowed", T::Bool, FALSE)],
        ),
        rule(
            "sale_board_allowed",
            vec![
                character(),
                field("request", names(&["query", "register", "remove", "trade"])),
            ],
            [("allowed", T::Bool, TRUE)],
        ),
    ];

    let mut character = character();
    character.ty = world::open_view(
        match character.ty {
            T::Record { fields } => fields,
            _ => unreachable!(),
        },
        &["quest_events", "quests", "vars"],
    );
    let args = vec![
        character,
        field("npc", optional(entity())),
        field("args", list(signed_exact(), 8)),
        field("answer", short_text(64)),
        field("rng", T::Rng),
    ];
    rules.push(rule("condition", args.clone(), [("matches", T::Bool, FALSE)]));
    rules.push(rule(
        "actions",
        args,
        [(
            "actions",
            list(
                world::open_view(
                    vec![field(
                        "op",
                        names(&[
                            "say",
                            "menu",
                            "prompt",
                            "run",
                            "give_item",
                            "take_item",
                            "national_points",
                            "clan_tier",
                            "give_money",
                            "take_money",
                            "give_experience",
                            "give_points",
                            "quest_start",
                            "quest_set",
                            "quest_counter",
                            "quest_complete",
                            "quest_abandon",
                            "set_var",
                            "set_world_var",
                            "teleport",
                            "open",
                            "notice",
                            "effect",
                            "showcase",
                            "story_scene",
                            "action",
                            "bind",
                            "room_event_join",
                            "class_change",
                            "log",
                            "stop",
                        ]),
                    )],
                    &[],
                ),
                64,
            ),
            D::EmptyList,
        )],
    ));
    rules
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c6_signatures_are_unique_and_registered_with_typed_defaults() {
        let mut names = std::collections::BTreeSet::new();
        for signature in signatures() {
            assert!(names.insert(signature.name.clone()));
            assert_eq!(crate::rules::engine_rule(&signature.name), Some(&signature));
            assert_eq!(signature.outputs.len(), signature.default.len());
        }
        assert_eq!(names.len(), 39);
        assert!(
            crate::rules::engine_rule("quest_reward_amount")
                .unwrap()
                .client_side
        );
        assert!(crate::rules::engine_rule("party_level_ok").unwrap().client_side);
        assert!(!crate::rules::engine_rule("war_reward").unwrap().client_side);
        // ROM-031: the room reward is the server's, with ROM-031's outputs and their defaults.
        let room = crate::rules::engine_rule("room_event_reward").unwrap();
        assert!(!room.client_side);
        assert_eq!(room.default.get("experience_percent"), Some(&ZERO));
        assert_eq!(room.default.get("plain"), Some(&FALSE));
        let award = crate::rules::engine_rule("party_level_award").unwrap();
        assert!(!award.client_side);
        assert_eq!(award.default.get("awards"), Some(&D::EmptyList));
        assert!(matches!(
            &award.outputs.first().unwrap().ty,
            T::List { max_items: 8, .. }
        ));
    }
}
