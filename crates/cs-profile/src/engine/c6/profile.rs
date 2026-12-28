//! NQS-150, CSS-170, WAR-001 and BLS-050 profile entries.

use crate::{Entry, ProfileSchema, ProfileValue, RegisterError, ValueType};

use super::super::profile_fields::{array, map, optional, record, symbol};

const U8: i64 = u8::MAX as i64;
const U16: i64 = u16::MAX as i64;
const U32: i64 = u32::MAX as i64;

/// NQS-051 and NQS-070 (Q-1669): the quest record status names that `quests.offer_requires.status` and
/// `entities.quest_state_bits.status` take.
pub(crate) const QUEST_STATUS_NAMES: &[&str] = &["available", "active", "ready", "done"];

/// The value type of a quest record status name ([`QUEST_STATUS_NAMES`]).
pub(crate) fn quest_status() -> ValueType {
    names(QUEST_STATUS_NAMES)
}

pub(crate) const QUESTS_PARTY_GROUP: &str = "quests_party";
pub(crate) const QUESTS_PARTY_SHARED_FILE: &str = "profile/quests_party.toml";
pub(crate) const QUESTS_PARTY_WORLD_FILE: &str = "profile/world/quests_party.toml";

/// The keys marked `both` in NQS-150 use the shared file within the `quests_party` group (Q-981).
pub(crate) fn quests_party_shared_key(name: &str) -> bool {
    matches!(
        name,
        "quests.reset_hour"
            | "quests.reset_weekday"
            | "quests.label_accept"
            | "quests.label_complete"
            | "quests.label_decline"
            | "quests.label_npc_accept"
            | "quests.label_npc_decline"
            | "party.max_size"
            | "party.members_invite"
            | "board.scope"
            | "board.message_max"
            | "board.class_lines"
            | "board.level_bands"
            | "board.page_size"
    )
}

/// The folder of server-role profile files (PKG-034).
pub(crate) const WORLD_PREFIX: &str = "profile/world/";

/// A value group whose server-marked keys live in the same path under `profile/world/` (PKG-034).
pub(crate) struct SplitGroup {
    pub(crate) group: &'static str,
    pub(crate) shared: &'static str,
    pub(crate) world: &'static str,
}

pub(crate) const SPLIT_GROUPS: [SplitGroup; 3] = [
    SplitGroup {
        group: QUESTS_PARTY_GROUP,
        shared: QUESTS_PARTY_SHARED_FILE,
        world: QUESTS_PARTY_WORLD_FILE,
    },
    // BLS-050 (Q-1532).
    SplitGroup {
        group: "boards",
        shared: "profile/boards.toml",
        world: "profile/world/boards.toml",
    },
    SplitGroup {
        group: "war",
        shared: "profile/war.toml",
        world: "profile/world/war.toml",
    },
];

pub(crate) fn split_group(group: &str) -> Option<&'static SplitGroup> {
    SPLIT_GROUPS.iter().find(|split| split.group == group)
}

/// The file of a key of a split group: its `profile/world/` file when the key is server-marked.
pub(crate) fn split_file(name: &str) -> Option<&'static str> {
    let split = split_group(group(name)?)?;
    let world = match split.group {
        QUESTS_PARTY_GROUP => !quests_party_shared_key(name),
        "boards" => matches!(
            name,
            "sale_board.anywhere"
                | "sale_board.posts"
                | "sale_board.per_character"
                | "sale_board.lifetime"
                | "sale_board.sweep"
        ),
        _ => matches!(name, "war.waves_alive_max" | "war.waves_per_tick"),
    };
    Some(if world { split.world } else { split.shared })
}

pub(crate) fn group(name: &str) -> Option<&'static str> {
    if name == "board.sections" {
        return Some("war");
    }
    let prefix = name.split('.').next()?;
    Some(match prefix {
        "quests" | "dialogue" | "events" | "party" | "board" | "object" | "warp" => QUESTS_PARTY_GROUP,
        "clans" | "alliances" | "friends" | "blocks" | "whisper" | "mail" | "rooms" | "names" => "social",
        "war" | "points" | "ruler" | "castle" | "duel" | "arena" | "report" | "question" | "cloaks"
        | "clan_battle" => "war",
        "rankings" => "social",
        "sale_board" => "boards",
        _ => return None,
    })
}

pub(crate) fn root_key(group: &str, key: &str, value: &toml::Value) -> Option<String> {
    if group == "war" && key == "board" {
        return Some(key.to_owned());
    }
    if group == "war" && matches!(key, "war" | "castle") && value.is_array() {
        return Some(format!("{key}.definitions"));
    }
    if matches!(group, QUESTS_PARTY_GROUP | "social" | "war" | "boards") && self::group(key) == Some(group) {
        return Some(key.to_owned());
    }
    None
}

fn uint(max: i64) -> ValueType {
    ValueType::int(0, max)
}

fn names(values: &[&str]) -> ValueType {
    ValueType::enumeration(values)
}

fn empty() -> ProfileValue {
    ProfileValue::List(Vec::new())
}

/// Registers the quest, social, war and sale board profile entries.
pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let mut entries = Vec::new();
    for &(name, min, max, default, description) in INTEGERS {
        entries.push(Entry::constant(
            name,
            ValueType::int(min, max),
            default,
            description,
        ));
    }
    for &(name, min, max, default, description) in FLOATS {
        entries.push(Entry::constant(
            name,
            ValueType::float(min, max),
            default,
            description,
        ));
    }
    for &(name, default, description) in SWITCHES {
        entries.push(Entry::switch(name, ValueType::Bool, default, description));
    }
    for &(name, choices, default, description) in ENUMS {
        entries.push(Entry::switch(name, names(choices), default, description));
    }
    for (name, default) in [
        ("quests.npc_text", "quests.npc_default"),
        ("quests.label_accept", "quests.accept"),
        ("quests.label_complete", "quests.complete"),
        ("quests.label_decline", "quests.decline"),
    ] {
        entries.push(Entry::binding(
            name,
            ValueType::StringId,
            default,
            "Default quest dialogue text.",
        ));
    }

    entries.push(Entry::binding(
        "rankings.marks",
        array(
            record(
                &[
                    ("ranking", uint(U8)),
                    ("nation", uint(U8)),
                    ("from", ValueType::int(1, 1_000)),
                    ("to", ValueType::int(1, 1_000)),
                    ("mark", uint(U16)),
                ],
                &[],
            ),
            64,
        ),
        empty(),
        "Ranking placement marks.",
    ));
    entries.push(Entry::switch(
        "rankings.mark_choice",
        names(&["first", "best_place"]),
        "first",
        "Selects the first matching rank mark or the one with the best place (CSS-095).",
    ));

    let mut bind =
        |name, ty, default, description| entries.push(Entry::binding(name, ty, default, description));
    bind(
        "quests.offer_requires",
        optional(record(
            &[("quest", ValueType::int(1, U32)), ("status", quest_status())],
            &[],
        )),
        ProfileValue::Unset,
        "Quest record required before offering other automatic quests (NQS-051).",
    );
    // NQS-048 (Q-1946): an offer at an NPC labels its start choice with the first and adds a closing decline
    // choice with the second; unset, the offer has one choice labelled `quests.label_accept`.
    bind(
        "quests.label_npc_accept",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Start choice label of a quest offer at an NPC.",
    );
    bind(
        "quests.label_npc_decline",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Decline choice label of a quest offer at an NPC.",
    );
    bind(
        "board.sections",
        array(
            record(
                &[
                    ("section", uint(U8)),
                    ("source", ValueType::string(32)),
                    ("rows", ValueType::int(1, 16)),
                ],
                &[],
            ),
            8,
        ),
        empty(),
        "War board sources and row limits.",
    );
    let zones = || array(uint(U16), 64);
    for name in [
        "clans.create_zones",
        "clans.action_zones",
        "clans.war.zones",
        "rooms.forbidden_zones",
        "duel.zones",
        "clan_battle.zones",
        "duel.arenas",
        "arena.stadium_zones",
    ] {
        bind(name, zones(), empty(), "Zone IDs.");
    }
    bind(
        "arena.hostility",
        optional(uint(U8)),
        ProfileValue::Unset,
        "Hostility row ID for arena stadium zones. Unset uses the built-in arena team policy.",
    );
    // WAR-084 (Q-1013): one area code per stadium, entry s - 1 an area of `arena.stadium_zones[s]`.
    bind(
        "arena.stands",
        zones(),
        empty(),
        "Area codes, one per stadium: entry s - 1 is the stands area of stadium s.",
    );
    for name in ["clans.transfer_to", "names.clan_duties"] {
        bind(
            name,
            array(ValueType::int(1, 254), 32),
            empty(),
            "Eligible duty IDs.",
        );
    }
    // CSS-072A (Q-2447): the duties whose members `AllianceList` lists as their clan's officers.
    bind(
        "alliances.officer_duties",
        array(ValueType::int(1, 254), 8),
        empty(),
        "Officer duty IDs.",
    );
    bind(
        "clans.cloak_hidden_zones",
        array(uint(U16), 32),
        empty(),
        "Zones hiding opposing clans' cloaks.",
    );
    bind(
        "clans.cloak_palette",
        array(uint(0x00ff_ffff), 256),
        empty(),
        "Available RGB cloak tints.",
    );
    bind(
        "clans.grade_pictures",
        array(ValueType::AssetId, 32),
        empty(),
        "Grade artwork.",
    );
    bind(
        "clans.grades",
        array(
            record(
                &[("points", uint(i64::MAX)), ("grade", ValueType::int(1, 32))],
                &[],
            ),
            32,
        ),
        empty(),
        "Grade thresholds in descending point order.",
    );
    bind(
        "clans.title_cloak",
        optional(record(&[("title", uint(U16)), ("cloak", uint(U16))], &[])),
        ProfileValue::Unset,
        "Cloak assigned to a standing title.",
    );
    bind(
        "clans.symbol.size",
        ValueType::list(ValueType::int(8, 64), 2, 2),
        ProfileValue::List(vec![32.into(), 32.into()]),
        "Width and height of clan symbols.",
    );
    bind(
        "board.class_lines",
        array(array(uint(U16), 8), 32),
        empty(),
        "Class groups on the party board.",
    );
    bind(
        "board.level_bands",
        array(ValueType::list(uint(U16), 2, 2), 16),
        empty(),
        "Party board level ranges.",
    );
    bind(
        "party.loot_modes",
        array(names(&["taker", "round_robin", "random"]), 3),
        empty(),
        "Selectable party loot modes.",
    );
    bind(
        "board.advert_notice",
        symbol(32),
        "party_advert".into(),
        "Notice kind for party adverts.",
    );
    bind(
        "clans.points_counter",
        optional(symbol(32)),
        ProfileValue::Unset,
        "Counter used for clan donations.",
    );
    bind(
        "clans.transfer_old_duty",
        optional(ValueType::int(1, 254)),
        ProfileValue::Unset,
        "Former chief duty, falling back to the join duty.",
    );
    bind(
        "mail.refuse_items",
        ValueType::OneOf(vec![ValueType::Bool, ValueType::string(1024)]),
        false.into(),
        "Condition for refusing mailed items.",
    );
    for name in [
        "ruler.senator_ranking",
        "ruler.map_vote_ranking",
        "duel.hostility",
        "war.commander_duty",
    ] {
        bind(
            name,
            optional(uint(U8)),
            ProfileValue::Unset,
            "Optional table row ID.",
        );
    }
    for (name, default) in [
        ("war.notice_kind", "war"),
        ("war.objective_kind", "war_chat"),
        ("points.stat", "national_points"),
        ("points.month_stat", "national_points_month"),
    ] {
        bind(name, symbol(32), default.into(), "Profile symbol.");
    }
    for (name, description) in [
        ("war.notices_file", "Path to the entry notice lines."),
        ("war.strip_file", "Path to the entry notice strip items."),
    ] {
        bind(
            name,
            optional(ValueType::string(4096)),
            ProfileValue::Unset,
            description,
        );
    }
    bind(
        "clan_battle.areas",
        array(uint(U16), 2),
        empty(),
        "The two clan battle area codes.",
    );
    bind(
        "clan_battle.stands",
        optional(uint(U16)),
        ProfileValue::Unset,
        "Clan battle spectator area code.",
    );
    // WAR-082 (Q-2508): with `clan_battle.mode = move`, where the two go and where the other idle members
    // of both clans go, rectangles in metres as `duel.areas` are.
    let rectangle = || ValueType::list(ValueType::float(f64::from(f32::MIN), f64::from(f32::MAX)), 4, 4);
    bind(
        "clan_battle.places",
        array(rectangle(), 2),
        empty(),
        "Placement rectangles for the two members of a clan battle that only moves.",
    );
    bind(
        "clan_battle.members_place",
        optional(rectangle()),
        ProfileValue::Unset,
        "Placement rectangle for the other members of a clan battle that only moves.",
    );
    bind(
        "war.commander_entry",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Commander entry text.",
    );
    bind(
        "war.switch_refused",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Switch refusal text.",
    );
    bind(
        "war.list_separator",
        ValueType::string(64),
        ", ".into(),
        "Separator between commander entries.",
    );
    bind(
        "war.objective_notice_kinds",
        array(symbol(32), 2),
        vec!["war"].into(),
        "Notice kinds for objective updates.",
    );
    bind(
        "ruler.coin_rates",
        array(uint(U8), 32),
        ProfileValue::List(vec![1.into(), 2.into(), 3.into()]),
        "Available coin event rates.",
    );
    bind(
        "ruler.exp_rates",
        array(uint(U8), 32),
        ProfileValue::List(vec![10.into(), 30.into(), 50.into()]),
        "Available experience event rates.",
    );
    bind(
        "ruler.weathers",
        array(uint(U16), 64),
        empty(),
        "Available weather presets.",
    );
    bind(
        "arena.rule_kinds",
        array(names(&["chief", "survival"]), U8 as u32),
        empty(),
        "Match rules by index.",
    );
    bind(
        "duel.areas",
        array(
            ValueType::list(ValueType::float(f64::from(f32::MIN), f64::from(f32::MAX)), 4, 4),
            2,
        ),
        empty(),
        "Placement rectangles for duel participants.",
    );
    let coordinate = || ValueType::float(f64::from(f32::MIN), f64::from(f32::MAX));
    bind(
        "question.detain",
        optional(record(
            &[
                ("zone", ValueType::int(1, U16)),
                ("area", ValueType::list(coordinate(), 4, 4)),
            ],
            &[("heading", coordinate())],
        )),
        ProfileValue::Unset,
        "Optional placement rectangle for detained characters.",
    );
    bind(
        "ruler.map_vote",
        optional(record(
            &[
                ("war", ValueType::int(1, U16)),
                ("zones", zones()),
                ("opens", uint(i64::MAX)),
                ("closes", uint(i64::MAX)),
            ],
            &[],
        )),
        ProfileValue::Unset,
        "Optional war-zone vote.",
    );
    bind(
        "war.definitions",
        array(war(), 32),
        empty(),
        "War definitions from the war array of tables.",
    );
    bind(
        "castle.definitions",
        array(castle(), 8),
        empty(),
        "Castle definitions from the castle array of tables.",
    );

    for entry in entries {
        schema.register(entry)?;
    }
    Ok(())
}

fn war() -> ValueType {
    let zones = || array(uint(U16), 16);
    let actions = [
        "decide",
        "announce",
        "announce_zone",
        "announce_result",
        "rewards",
        "demote",
        "banish",
        "despawn",
        "end",
    ];
    let mut opening_actions = actions.to_vec();
    opening_actions.extend(["waves", "gather"]);
    let steps = |actions: &[&str]| {
        array(
            record(
                &[("at", uint(3600)), ("action", names(actions))],
                &[("text", ValueType::StringId)],
            ),
            32,
        )
    };
    record(
        &[
            ("id", ValueType::int(1, U16)),
            ("name", ValueType::StringId),
            ("zones", ValueType::list(uint(U16), 1, 16)),
        ],
        &[
            ("kind", names(&["nation", "event", "siege"])),
            ("nations", array(uint(U8), 8)),
            ("min_level", uint(U16)),
            ("max_level", uint(U16)),
            ("cap", uint(U16)),
            ("max_minutes", uint(U32)),
            ("hostility", uint(U8)),
            (
                "victory",
                array(
                    names(&[
                        "keepers",
                        "captures",
                        "hold",
                        "fewer_dead",
                        "more_kills",
                        "score",
                        "cleared",
                        "fewer_lost",
                        "not_last_winner",
                    ]),
                    9,
                ),
            ),
            ("captures_needed", uint(U16)),
            ("hold_points", uint(U32)),
            ("close_on_victory", ValueType::Bool),
            ("closing", steps(&actions)),
            ("steps", steps(&opening_actions)),
            ("clear_on_open", zones()),
            (
                "crossings",
                array(
                    record(
                        &[("home", uint(U8)), ("opens_on", ValueType::string(13))],
                        &[("from", zones())],
                    ),
                    8,
                ),
            ),
            ("commanders", uint(16)),
            ("commanders_after", uint(U32)),
            ("count_interval", ValueType::float(1.0, 600.0)),
            ("show_counts", ValueType::Bool),
            (
                "timer",
                record(&[("kind", uint(U16))], &[("slot", uint(7)), ("zones", zones())]),
            ),
            (
                "notices",
                map(
                    symbol(32),
                    ValueType::OneOf(vec![
                        ValueType::StringId,
                        record(&[("text", ValueType::StringId), ("kind", symbol(32))], &[]),
                    ]),
                    32,
                ),
            ),
            ("joinable", ValueType::Bool),
            ("reward_min_seconds", uint(U32)),
            ("reward_online", ValueType::Bool),
            ("arrival_protect", uint(60)),
            ("waves_after", uint(U32)),
        ],
    )
}

fn castle() -> ValueType {
    record(
        &[
            ("id", uint(U8)),
            ("name", ValueType::StringId),
            ("war", ValueType::int(1, U16)),
            ("challengers", ValueType::int(1, 10)),
        ],
        &[
            ("objective", uint(U8)),
            ("towns", array(array(uint(U16), 16), 8)),
            ("fee", uint(i64::MAX)),
            ("rate_max", uint(100)),
            ("tax_max", uint(i64::MAX)),
            ("fee_step", uint(i64::MAX)),
            ("rate_default", uint(100)),
            ("fee_zones", array(uint(U16), 64)),
        ],
    )
}

const INTEGERS: &[(&str, i64, i64, i64, &str)] = &[
    (
        "quests.max_active",
        1,
        1000,
        50,
        "Maximum active or ready quests per character.",
    ),
    ("quests.max_records", 64, 16384, 4096, "Max records."),
    ("quests.offer_below", 0, U16, 0, "Offer below."),
    ("quests.reset_hour", 0, 23, 0, "Reset hour."),
    ("quests.reset_weekday", 0, 6, 1, "Reset weekday."),
    ("dialogue.max_popups", 1, 16, 8, "Max popups."),
    ("dialogue.max_runs", 1, 100, 10, "Max runs."),
    ("events.max_depth", 1, 64, 16, "Max depth."),
    ("events.max_steps", 16, 10000, 1024, "Max steps."),
    ("events.on_login", 0, U32, 0, "On login."),
    ("events.on_level", 0, U32, 0, "On level."),
    ("events.log_days", 1, 3650, 90, "Log days."),
    ("party.max_size", 2, 64, 8, "Max size."),
    ("board.message_max", 1, 64, 64, "Message max."),
    ("board.max_entries", 16, U16, 4096, "Max entries."),
    ("board.entry_lifetime", 0, U32, 3600, "Entry lifetime."),
    ("board.page_size", 1, 32, 12, "Page size."),
    ("board.advert_interval", 0, U32, 0, "Advert interval."),
    ("clans.chief_duty", 1, 254, 1, "Chief duty."),
    ("clans.join_duty", 1, 254, 2, "Join duty."),
    ("clans.create_tier", 1, 254, 1, "Create tier."),
    ("clans.member_max", 1, 250, 50, "Member max."),
    ("clans.notice_max", 1, 1024, 256, "Notice max."),
    // CSS-050A (Q-2425): graphemes of a member's own note; 0 turns notes off.
    ("clans.note_max", 0, 32, 0, "Note max."),
    ("clans.grade_max", 1, 32, 5, "Grade max."),
    ("clans.name.min_bytes", 1, 48, 2, "Min bytes."),
    ("clans.name.max_bytes", 1, 48, 24, "Max bytes."),
    ("clans.name.min_graphemes", 1, 48, 2, "Min graphemes."),
    ("clans.name.max_graphemes", 1, 48, 16, "Max graphemes."),
    ("clans.name_hold_days", 0, U16, 7, "Name hold days."),
    ("clans.create_level", 0, U16, 1, "Create level."),
    ("clans.create_cost", 0, i64::MAX, 0, "Create cost."),
    ("clans.transfer_rows", 1, 8, 3, "Transfer rows."),
    ("clans.purge_days", 0, U16, 30, "Purge days."),
    // CSS-170 (server; Q-1698, Q-1702): `pending_days` under `[social]` in profile/social.toml.
    (
        "social.pending_days",
        0,
        U16,
        30,
        "Days a pending clan entry waits for its offline character before daily maintenance drops it; 0 keeps it forever (OPS-033).",
    ),
    ("clans.donate_min_counter", 0, i64::MAX, 0, "Donate min counter."),
    ("clans.donate_max", 1, i64::MAX, 1000000000, "Donate max."),
    ("alliances.max_clans", 1, 16, 4, "Max clans."),
    // CSS-072A (Q-2447): officers listed per clan in `AllianceList`, and the bytes of the alliance's notice
    // (0 refuses notices).
    ("alliances.officers", 0, 8, 4, "Officers."),
    ("alliances.notice_max", 0, 1024, 0, "Notice max."),
    ("clans.war.record_days", 0, U16, 7, "Record days."),
    ("clans.symbol.cost", 0, i64::MAX, 0, "Cost."),
    ("clans.symbol.send_rate", 1, 200, 20, "Send rate."),
    ("rankings.page_size", 1, 100, 10, "Page size."),
    ("friends.max", 1, 200, 50, "Max."),
    ("blocks.max", 0, 200, 50, "Max."),
    ("mail.subject_max", 1, 96, 32, "Subject max."),
    ("mail.text_max", 0, 1024, 512, "Text max."),
    ("mail.money_max", 0, i64::MAX, 100000000, "Money max."),
    ("mail.capacity", 1, 200, 20, "Capacity."),
    ("mail.postage.letter", 0, i64::MAX, 0, "Letter."),
    ("mail.postage.money", 0, i64::MAX, 0, "Money."),
    ("mail.postage.item", 0, i64::MAX, 0, "Item."),
    ("mail.daily_max", 1, U16, 50, "Daily max."),
    ("mail.unread_days", 1, U16, 7, "Unread days."),
    ("mail.read_days", 1, U16, 7, "Read days."),
    ("mail.returned_days", 1, U16, 7, "Returned days."),
    ("mail.system_days", 1, U16, 30, "System days."),
    ("rooms.name_max", 1, 64, 20, "Name max."),
    ("rooms.max_members", 2, 32, 15, "Max members."),
    ("rooms.password_max", 0, 16, 4, "Password max."),
    ("rooms.max_per_zone", 1, U16, 200, "Max per zone."),
    ("rooms.text_max", 1, 256, 100, "Text max."),
    ("rooms.spam_lines", 1, U8, 3, "Spam lines."),
    ("cloaks.tint_min_tier", 0, U8, 0, "Tint min tier."),
    ("cloaks.tint_points", 0, i64::MAX, 0, "Tint points."),
    (
        "war.waves_alive_max",
        1,
        4096,
        1024,
        "Maximum live wave monsters per war instance.",
    ),
    (
        "war.waves_per_tick",
        1,
        255,
        64,
        "Maximum wave monsters spawned per tick.",
    ),
    ("war.results_kept", 1, U16, 100, "Results kept."),
    ("points.min", i64::MIN, i64::MAX, 0, "Min."),
    ("points.max", i64::MIN, i64::MAX, 2147483647, "Max."),
    ("duel.max_seconds", 1, U32, 300, "Max seconds."),
    ("arena.rooms", 1, U8, 16, "Rooms."),
    ("arena.group_size", 1, U8, 16, "Group size."),
    ("arena.stadiums", 0, U8, 0, "Stadiums."),
    ("arena.rules", 0, U8, 0, "Rules."),
    ("arena.stake_max", 0, i64::MAX, 0, "Stake max."),
    ("arena.stake_step", 1, i64::MAX, 1, "Stake step."),
    ("report.charge_max", 1, 64, 30, "Charge max."),
    ("report.repeat_hours", 0, U16, 24, "Repeat hours."),
    ("report.consents", 1, U16, 3, "Consents."),
    ("report.flag_days", 1, U16, 7, "Flag days."),
    ("report.keep_days", 1, U16, 30, "Keep days."),
    (
        "question.answer_seconds",
        1,
        U32,
        60,
        "Time allowed for a player to answer a GM question.",
    ),
    ("ruler.title", 0, U16, 1, "Title."),
    ("clan_battle.max_seconds", 1, U32, 1800, "Clan battle time limit."),
    ("ruler.nominate_hours", 1, U16, 23, "Nominate hours."),
    ("ruler.election_hours", 1, U16, 24, "Election hours."),
    ("ruler.senators", 1, U8, 10, "Senators."),
    ("ruler.nominees", 1, U8, 10, "Nominees."),
    ("ruler.plan_max", 1, 1024, 1024, "Plan max."),
    ("ruler.vote_min_level", 0, U16, 20, "Vote min level."),
    ("ruler.impeach_blackout_days", 0, U16, 5, "Impeach blackout days."),
    ("ruler.impeach_cost", 0, i64::MAX, 30000000, "Impeach cost."),
    ("ruler.senate_hours", 1, U16, 24, "Senate hours."),
    ("ruler.public_hours", 1, U16, 48, "Public hours."),
    ("ruler.reelect_after_hours", 1, U16, 24, "Reelect after hours."),
    ("ruler.event_minutes", 1, U16, 60, "Event minutes."),
    ("ruler.weather_minutes", 1, U16, 60, "Weather minutes."),
    ("ruler.prize_max", 0, i64::MAX, 100000000, "Prize max."),
    // Notice.literal is string<512>.
    ("ruler.order_max", 1, 512, 100, "Order max."),
    ("ruler.tax_max", 0, 100, 10, "Tax max."),
    ("ruler.tax_default", 0, 100, 0, "Tax default."),
    ("ruler.fund_share", 0, 100, 10, "Fund share."),
    ("ruler.treasury_max", 0, i64::MAX, i64::MAX, "Treasury max."),
    ("ruler.item", 0, U32, 0, "Item."),
    // specs/32: the introduction travels as string<256> (TreasuryRequest, TreasuryReply, ServerList).
    ("ruler.intro_max", 1, 256, 200, "Intro max."),
    ("sale_board.posts", 1, 4096, 500, "Posts."),
    ("sale_board.page_rows", 1, 32, 20, "Page rows."),
    ("sale_board.title_max", 1, 64, 20, "Title max."),
    ("sale_board.memo_max", 1, 128, 40, "Memo max."),
    ("sale_board.price_max", 0, i64::MAX, 99999999, "Price max."),
    ("sale_board.fees.buy", 0, i64::MAX, 0, "Buy."),
    ("sale_board.fees.sell", 0, i64::MAX, 0, "Sell."),
    ("sale_board.trade_fee", 0, i64::MAX, 0, "Trade fee."),
    ("sale_board.per_character", 0, U16, 0, "Per character."),
    ("sale_board.gm_level", 1, U8, 2, "Gm level."),
    ("sale_board.lifetime", 60, 604800, 36000, "Lifetime."),
    ("sale_board.sweep", 10, 3600, 300, "Sweep."),
];

const FLOATS: &[(&str, f64, f64, f64, &str)] = &[
    ("quests.counter_flush", 1.0, 60.0, 10.0, "Counter flush."),
    ("dialogue.timeout", 10.0, 3600.0, 600.0, "Timeout."),
    ("party.invite_timeout", 5.0, 600.0, 60.0, "Invite timeout."),
    ("party.invite_interval", 0.0, 10.0, 1.0, "Invite interval."),
    ("party.disconnect_grace", 0.0, 3600.0, 120.0, "Disconnect grace."),
    ("party.vitals_interval", 0.05, 5.0, 0.2, "Vitals interval."),
    ("party.positions_interval", 0.0, 60.0, 2.0, "Positions interval."),
    ("party.share_range", 0.0, 1000.0, 50.0, "Share range."),
    ("board.query_interval", 0.0, 10.0, 1.0, "Query interval."),
    ("board.join_timeout", 5.0, 600.0, 60.0, "Join timeout."),
    ("object.range", 0.5, 50.0, 5.0, "Range."),
    ("clans.invite_timeout", 5.0, 300.0, 30.0, "Invite timeout."),
    (
        "clans.transfer_interval",
        0.0,
        4294967295.0,
        3600.0,
        "Transfer interval.",
    ),
    ("clans.list_interval", 0.0, 4294967295.0, 2.0, "List interval."),
    (
        "clans.donate_interval",
        0.0,
        4294967295.0,
        5.0,
        "Donate interval.",
    ),
    (
        "clans.method_interval",
        0.0,
        4294967295.0,
        5.0,
        "Method interval.",
    ),
    (
        "clans.war.answer_timeout",
        0.0,
        4294967295.0,
        30.0,
        "Answer timeout.",
    ),
    ("clans.war.duration", 0.0, 4294967295.0, 3600.0, "Duration."),
    ("clans.symbol.cooldown", 0.0, 4294967295.0, 60.0, "Cooldown."),
    (
        "rankings.request_interval",
        0.0,
        4294967295.0,
        1.0,
        "Request interval.",
    ),
    ("friends.interval", 0.0, 4294967295.0, 1.0, "Interval."),
    ("friends.list_interval", 0.0, 4294967295.0, 3.0, "List interval."),
    ("mail.interval", 0.0, 4294967295.0, 5.0, "Interval."),
    ("rooms.enter_range", 1.0, 100.0, 5.0, "Enter range."),
    (
        "rooms.repeat_interval",
        0.0,
        4294967295.0,
        1.0,
        "Repeat interval.",
    ),
    ("rooms.spam_mute", 0.0, 4294967295.0, 10.0, "Spam mute."),
    ("rooms.spam_window", 0.0, 4294967295.0, 1.5, "Spam window."),
    (
        "names.ticket_timeout",
        0.0,
        4294967295.0,
        300.0,
        "Ticket timeout.",
    ),
    ("duel.answer_time", 0.0, 4294967295.0, 30.0, "Answer time."),
];

const SWITCHES: &[(&str, bool, &str)] = &[
    ("quests.npc_more", true, "Npc more."),
    (
        "quests.npc_list_done",
        true,
        "Include terminal quests in NPC quest lists (NQS-005).",
    ),
    ("quests.complete_needs_npc", true, "Complete needs npc."),
    ("quests.offer_on_experience", false, "Offer on experience."),
    ("party.members_invite", false, "Members invite."),
    ("party.anyone_disbands", false, "Anyone disbands."),
    ("party.cross_nation", true, "Cross nation."),
    ("party.same_zone", false, "Same zone."),
    (
        "party.reserve_invites",
        true,
        "Pending invitations reserve party places (NQS-061, NQS-062, Q-1441).",
    ),
    ("board.join_any_leader", false, "Join any leader."),
    ("warp.always_list", false, "Always list."),
    ("warp.list_all", false, "List all."),
    ("clans.create_npc", false, "Create npc."),
    ("clans.duty_offline", true, "Duty offline."),
    ("clans.transfer_online", true, "Transfer online."),
    ("clans.online_lines", true, "Online lines."),
    ("clans.refund_on_disband", false, "Refund on disband."),
    ("clans.donations_all", false, "Donations all."),
    ("alliances.share_cloak", true, "Share cloak."),
    ("clans.war.record_on_entry", false, "Record on entry."),
    ("friends.cross_nation", true, "Cross nation."),
    ("whisper.block_persist", false, "Block persist."),
    ("mail.cross_nation", true, "Cross nation."),
    ("mail.dead_can_send", false, "Dead can send."),
    ("mail.read_extends", false, "Read extends."),
    ("mail.system_over_capacity", true, "System over capacity."),
    ("mail.delete_when_empty", true, "Delete when empty."),
    ("mail.delete_with_contents", false, "Delete with contents."),
    ("rooms.sit", true, "Sit."),
    ("rooms.kick", true, "Kick."),
    ("names.character_in_clan", true, "Character in clan."),
    ("clans.cloak_replaces", true, "Cloak replaces."),
    ("war.homes_closed", false, "Homes closed."),
    ("points.month_reset", true, "Month reset."),
    ("duel.same_zone", false, "Same zone."),
    ("duel.no_party", true, "No party."),
    ("castle.assault", false, "Assault."),
    ("castle.strip_cloak", false, "Strip cloak."),
    ("sale_board.enabled", false, "Enabled."),
    ("sale_board.anywhere", false, "Anywhere."),
];

const ENUMS: &[(&str, &[&str], &str, &str)] = &[
    (
        "quests.npc_first",
        &["always", "pending", "never"],
        "always",
        "Npc first.",
    ),
    (
        "quests.kill_credit",
        &["party", "damagers"],
        "party",
        "Kill credit.",
    ),
    (
        "party.leader_leaves",
        &["promote", "disband"],
        "promote",
        "Leader leaves.",
    ),
    ("party.zone_change", &["keep", "leave"], "keep", "Zone change."),
    ("party.chat_scope", &["world", "zone"], "world", "Chat scope."),
    ("board.scope", &["nation", "world"], "nation", "Scope."),
    (
        "warp.price_mode",
        &["charged", "shown", "required"],
        "charged",
        "Price mode.",
    ),
    (
        "clans.name.chars",
        &["letters_digits", "ascii_alnum", "name_rule"],
        "letters_digits",
        "Chars.",
    ),
    (
        "clans.chief_leave",
        &["transfer", "disband", "refuse"],
        "transfer",
        "Chief leave.",
    ),
    ("clans.chat_scope", &["world", "zone"], "world", "Chat scope."),
    ("clans.war.nation", &["same", "any", "other"], "same", "Nation."),
    (
        "clans.symbol.pixel_format",
        &["rgba8", "a1r5g5b5"],
        "rgba8",
        "Pixel format.",
    ),
    (
        "war.command_audience",
        &["commanders", "nation_zone", "nation"],
        "commanders",
        "Command audience.",
    ),
    (
        "clan_battle.gather",
        &["challenger_zone", "any"],
        "challenger_zone",
        "Clan battle roster scope.",
    ),
    // WAR-081, WAR-082 (Q-2490): `move` only moves the pair (and, for a clan battle, the idle members).
    ("duel.mode", &["fight", "move"], "fight", "Duel mode."),
    (
        "clan_battle.mode",
        &["fight", "move"],
        "fight",
        "Clan battle mode.",
    ),
    ("ruler.item_limit", &["term", "bag"], "term", "Item limit."),
];

/// Resolves the field defaults of the fixed war and castle records after schema validation.
pub(crate) fn record_defaults(key: &str, value: &mut ProfileValue) {
    use ProfileValue as V;

    let V::List(entries) = value else { return };
    let fields: &[(&str, i64)] = match key {
        "war.definitions" => &[
            ("min_level", 0),
            ("max_level", 0),
            ("cap", 0),
            ("max_minutes", 0),
            ("captures_needed", 4),
            ("hold_points", 0),
            ("commanders", 0),
            ("reward_min_seconds", 0),
            ("arrival_protect", 0),
        ],
        "castle.definitions" => &[
            ("rate_max", 20),
            ("tax_max", 2_100_000_000),
            ("fee_step", 10_000),
            ("rate_default", 0),
        ],
        _ => return,
    };
    for entry in entries {
        let V::Record(record) = entry else { continue };
        for &(name, value) in fields {
            record.entry(name.into()).or_insert(V::Int(value));
        }
        if key == "castle.definitions" {
            record.entry("fee_zones".into()).or_insert_with(empty);
            continue;
        }
        record.entry("kind".into()).or_insert_with(|| "nation".into());
        record.entry("count_interval".into()).or_insert(V::Float(6.0));
        for (name, default) in [
            ("close_on_victory", true),
            ("show_counts", false),
            ("joinable", false),
            ("reward_online", false),
        ] {
            record.entry(name.into()).or_insert(V::Bool(default));
        }
        for name in ["nations", "victory", "clear_on_open", "crossings"] {
            record.entry(name.into()).or_insert_with(empty);
        }
        record
            .entry("notices".into())
            .or_insert_with(|| V::Record(Default::default()));
        let closing = record.entry("closing".into()).or_insert_with(empty);
        if matches!(closing, V::List(steps) if steps.is_empty()) {
            *closing = default_closing();
        }
        if let Some(V::Record(timer)) = record.get_mut("timer") {
            timer.entry("slot".into()).or_insert(V::Int(0));
            timer.entry("zones".into()).or_insert_with(empty);
        }
    }
}

fn default_closing() -> ProfileValue {
    ProfileValue::List(
        [
            (0, "decide"),
            (18, "announce_result"),
            (48, "announce"),
            (60, "demote"),
            (60, "banish"),
            (60, "rewards"),
            (60, "despawn"),
            (120, "end"),
        ]
        .into_iter()
        .map(|(at, action)| {
            let mut step = std::collections::BTreeMap::from([
                ("at".into(), ProfileValue::Int(at)),
                ("action".into(), action.into()),
            ]);
            if action == "announce" {
                step.insert("text".into(), "banish".into());
            }
            ProfileValue::Record(step)
        })
        .collect(),
    )
}

pub(crate) fn validate(profile: &crate::Profile, problems: &mut Vec<crate::Problem>) {
    use crate::{Origin, ProfileValue as V};
    use std::collections::BTreeSet;

    let (Some(wars), Some(Origin::File(file))) =
        (profile.list("war.definitions"), profile.origin("war.definitions"))
    else {
        return;
    };
    let mut ids = BTreeSet::new();
    for (i, war) in wars.iter().enumerate() {
        let V::Record(war) = war else { continue };
        let at = super::Check::root(file).at("war").at(i);
        let valid_id = match war.get("id") {
            Some(V::Int(id)) => ids.insert(*id),
            _ => false,
        };
        for result in [
            at.at("id").require(valid_id, "duplicate war ID"),
            at.at("steps").require(
                !war.contains_key("steps") || war.get("kind") == Some(&V::Str("event".into())),
                "opening steps require an event war",
            ),
            at.at("max_level").require(
                !matches!((war.get("min_level"), war.get("max_level")),
                    (Some(V::Int(low)), Some(V::Int(high))) if *high != 0 && low > high),
                "maximum level must be zero or at least the minimum",
            ),
            at.at("max_minutes").require(
                war.get("kind") != Some(&V::Str("siege".into()))
                    || matches!(war.get("max_minutes"), Some(V::Int(minutes)) if *minutes != 0),
                "a siege must set its maximum duration",
            ),
        ] {
            if let Err(problem) = result {
                problems.push(*problem);
            }
        }
        for key in ["closing", "steps"] {
            if let Some(V::List(steps)) = war.get(key) {
                let times = steps.iter().filter_map(|step| {
                    let V::Record(step) = step else { return None };
                    step.get("at")
                });
                if !times
                    .filter_map(|value| match value {
                        V::Int(at) => Some(at),
                        _ => None,
                    })
                    .is_sorted()
                {
                    problems.push(*at.at(key).error("steps must be in time order"));
                }
            }
        }
        if let Some(V::List(crossings)) = war.get("crossings") {
            for (index, crossing) in crossings.iter().enumerate() {
                if let V::Record(crossing) = crossing
                    && let Some(V::Str(opens)) = crossing.get("opens_on")
                    && !matches!(opens.as_str(), "open" | "victory")
                    && !opens
                        .strip_prefix("objective:")
                        .is_some_and(|index| index.parse::<u8>().is_ok())
                {
                    problems.push(
                        *at.at("crossings")
                            .at(index)
                            .at("opens_on")
                            .error("expected open, victory or objective:<index>"),
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{MANIFEST_ID, MemorySource, Profile, engine};

    use super::{QUESTS_PARTY_SHARED_FILE, QUESTS_PARTY_WORLD_FILE};

    fn load(war: &str) -> Result<Profile, crate::LoadError> {
        load_with(war, MemorySource::new())
    }

    fn load_with(war: &str, source: MemorySource) -> Result<Profile, crate::LoadError> {
        let source = source
            .with(MANIFEST_ID, "name='test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['quests_party','social','war','boards']")
            .with(QUESTS_PARTY_WORLD_FILE, "[quests]\nmax_active=25")
            .with(QUESTS_PARTY_SHARED_FILE, "[party]\nmax_size=5")
            .with("profile/social.toml", "[clans]\nmember_max=100\n[rankings]\npage_size=20")
            .with("profile/war.toml", war)
            .with("profile/world/war.toml", "waves_per_tick=12")
            .with("profile/boards.toml", "[sale_board]\npage_rows=9")
            .with("profile/world/boards.toml", "[sale_board]\nposts=12");
        Profile::load(
            &source,
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
    }

    #[test]
    fn c6_value_files_load_with_canonical_keys() {
        let profile = load(
            "[[war]]\nid=1\nname='war.example'\nzones=[10]\nkind='event'\nsteps=[{at=3,action='waves'}]",
        )
        .unwrap();
        for (key, expected) in [
            ("quests.max_active", 25),
            ("party.max_size", 5),
            ("clans.member_max", 100),
            ("rankings.page_size", 20),
            ("war.waves_per_tick", 12),
            ("sale_board.posts", 12),
            ("sale_board.page_rows", 9),
        ] {
            assert_eq!(profile.int(key), Some(expected), "{key}");
        }
        assert_eq!(profile.list("war.definitions").unwrap().len(), 1);
    }

    /// The four split files with one of them replaced.
    fn load_split(file: &str, text: &str) -> Result<Profile, crate::LoadError> {
        let mut files = [
            ("profile/boards.toml", "[sale_board]\npage_rows=9"),
            ("profile/world/boards.toml", "[sale_board]\nposts=12"),
            ("profile/war.toml", "[war]\nresults_kept=5"),
            ("profile/world/war.toml", "[war]\nwaves_per_tick=12"),
        ];
        for entry in &mut files {
            if entry.0 == file {
                entry.1 = text;
            }
        }
        let source = files.into_iter().fold(
            MemorySource::new().with(
                MANIFEST_ID,
                "name='test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['war','boards']",
            ),
            |source, (file, text)| source.with(file, text),
        );
        Profile::load(
            &source,
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
    }

    #[test]
    fn bls_050_server_keys_load_only_from_their_world_files() {
        for (file, text, key, expected) in [
            (
                "profile/boards.toml",
                "[sale_board]\nposts=12",
                "sale_board.posts",
                "profile/world/boards.toml",
            ),
            (
                "profile/boards.toml",
                "[sale_board]\nanywhere=true",
                "sale_board.anywhere",
                "profile/world/boards.toml",
            ),
            (
                "profile/boards.toml",
                "[sale_board]\nper_character=2",
                "sale_board.per_character",
                "profile/world/boards.toml",
            ),
            (
                "profile/boards.toml",
                "[sale_board]\nlifetime=600",
                "sale_board.lifetime",
                "profile/world/boards.toml",
            ),
            (
                "profile/boards.toml",
                "[sale_board]\nsweep=60",
                "sale_board.sweep",
                "profile/world/boards.toml",
            ),
            (
                "profile/war.toml",
                "waves_alive_max=9",
                "waves_alive_max",
                "profile/world/war.toml",
            ),
            (
                "profile/war.toml",
                "[war]\nwaves_per_tick=9",
                "war.waves_per_tick",
                "profile/world/war.toml",
            ),
            (
                "profile/world/boards.toml",
                "[sale_board]\npage_rows=9",
                "sale_board.page_rows",
                "profile/boards.toml",
            ),
            (
                "profile/world/war.toml",
                "[war]\nresults_kept=9",
                "war.results_kept",
                "profile/war.toml",
            ),
        ] {
            let error = load_split(file, text).unwrap_err().to_string();
            assert!(
                error.contains(&format!(
                    "{file}: key `{key}`: profile key belongs in `{expected}`"
                )),
                "{file} {key}: {error}"
            );
        }
        let profile = load_split("profile/world/war.toml", "[war]\nwaves_alive_max=9").unwrap();
        assert_eq!(profile.int("war.waves_alive_max"), Some(9));
        assert_eq!(
            profile.origin("war.waves_alive_max"),
            Some(&crate::Origin::File("profile/world/war.toml".into()))
        );
    }

    #[test]
    fn invalid_war_definitions_are_rejected() {
        let prefix = "[[war]]\nid=1\nname='war.example'\n";
        for rest in [
            "zones=[]",
            "zones=[1]\nunexpected=1",
            "zones=[1]\nkind='siege'",
            "zones=[1]\nsteps=[{at=3,action='waves'}]",
            "zones=[1]\n[[war]]\nid=1\nname='war.duplicate'\nzones=[2]",
        ] {
            assert!(load(&format!("{prefix}{rest}")).is_err(), "{rest}");
        }
    }

    #[test]
    fn wave_references_must_resolve_in_the_selected_war() {
        use cs_formats::table::{KeyRef, Lookup, source};

        let tables = engine::engine_tables().unwrap();
        let schema = tables.get("war_waves").unwrap();
        let compiled = source::compile_with_schema(
            schema,
            "tables/war_waves.toml",
            b"[[row]]\nid=1\nwar=1\nat=0\ntemplate=1\nzone=10\nx=0\nz=0",
            &|_: &str, _: KeyRef<'_>| Lookup::Found,
            &Default::default(),
        )
        .unwrap();
        let templates = source::compile_with_schema(
            tables.get("npc_templates").unwrap(),
            "tables/npc_templates.toml",
            b"[[row]]\nid=1",
            &|_: &str, _: KeyRef<'_>| Lookup::Found,
            &Default::default(),
        )
        .unwrap();
        let waves_only = || MemorySource::new().with("tables/war_waves.cstbl", compiled.bytes.clone());
        let source = || waves_only().with("tables/npc_templates.cstbl", templates.bytes.clone());
        let prefix = "[[war]]\nid=1\nname='war.example'\n";
        assert!(load_with(&format!("{prefix}zones=[10]"), source()).is_ok());
        let error = load_with(&format!("{prefix}zones=[11]"), source()).unwrap_err();
        assert!(error.to_string().contains("does not belong to war 1"), "{error}");
        let error = load_with(&format!("{prefix}zones=[10]"), waves_only()).unwrap_err();
        assert!(error.to_string().contains("unknown NPC template 1"), "{error}");
        let error = load_with(&format!("{prefix}zones=[10]").replace("id=1", "id=2"), source()).unwrap_err();
        assert!(error.to_string().contains("unknown war 1"), "{error}");
    }
}
