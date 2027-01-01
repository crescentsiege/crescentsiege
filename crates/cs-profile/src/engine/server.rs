//! Character, session and world declarations used by the server (SES, CHA and WLD).

use std::collections::BTreeSet;

use cs_formats::table::{ColumnDef, IntType, ScalarType, Table, Value, ids};

use crate::{
    DeclareError, EngineTables, Entry, Origin, Problem, Profile, ProfileSchema, ProfileValue, RecordField,
    RegisterError, ValueType,
};

use super::front::{Check, Checked, declare};

pub const STATS: &str = "stats";
pub const CREATION_STAT_LIMITS: &str = "creation_stat_limits";
pub const MAX_STATS_ROWS: usize = 256;
pub const COMBAT_APPROACH_MARGIN: &str = "combat.approach_margin";
pub const COMBAT_PLAYER_RADIUS: &str = "combat.player_radius";
pub const COMBAT_RADIUS_SHARE: &str = "combat.radius_share";
pub const COMBAT_REACH_SLACK: &str = "combat.reach_slack";
/// INP-063 (Q-1753): auto-attack intervals without an own `AttackResult` after which the client resends `AttackStart`.
pub const COMBAT_STALL_INTERVALS: &str = "combat.stall_intervals";
const START: &str = "characters.start";
/// CHA-002 (Q-1334): money a new character carries, 0 – `inventory.money_max`.
pub const START_MONEY: &str = "characters.start_money";
/// CHA-002 (Q-2084): national points a new character starts with, a u32.
pub const START_POINTS: &str = "characters.start_points";
/// TST-041: highest monster level at which a damageability failure is an error.
pub const DAMAGE_LEVEL_MAX: &str = "check.damage_level_max";
/// TST-041 (Q-2652): zones whose monsters the damageability check leaves out (places made for groups).
pub const DAMAGE_SKIP_ZONES: &str = "check.damage_skip_zones";
/// TST-041: at most this many `check.damage_skip_zones`.
pub const MAX_DAMAGE_SKIP_ZONES: u32 = 32;
/// ROM-003: event rooms open at once in a hosted world, over all events.
pub const ROOM_EVENTS_MAX: &str = "room_events.max";
/// ROM-003: seconds an event room may stay empty during play before it closes.
pub const ROOM_EVENTS_EMPTY_SECONDS: &str = "room_events.empty_seconds";
/// ROM-003 (ARCH-081): event rooms started per second at most.
pub const ROOM_EVENTS_OPEN_PER_SECOND: &str = "room_events.open_per_second";
/// NQS-110: the world clock's first date and hour.
pub const TIME_START: &str = "time.start";
/// SES-011 (Q-2066): the realm's last war winner, a nation ID or 0 for none, while the world has no finished war.
pub const WAR_START_LAST_WINNER: &str = "war.start_last_winner";
/// NQS-070 (Q-1667, Q-1669): `[{ bit, quest, status }]`, a player's entity state bit held while the player's
/// record of `quest` has `status`, a quest status name as `quests.offer_requires.status` takes it (`available`,
/// `active`, `ready`, `done`).
pub const QUEST_STATE_BITS: &str = "entities.quest_state_bits";
/// NQS-070: at most this many `entities.quest_state_bits` rows.
pub const MAX_QUEST_STATE_BITS: u32 = 16;
/// MSG-010: the entity state bits free for profiles.
pub const PROFILE_STATE_BITS: std::ops::RangeInclusive<i64> = 16..=31;

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let u16_range = || ValueType::int(0, i64::from(u16::MAX));
    let start = ValueType::Record(vec![
        RecordField {
            name: "nation".into(),
            ty: ValueType::int(1, i64::from(u8::MAX)),
            optional: false,
        },
        RecordField {
            name: "zone".into(),
            ty: ValueType::int(1, i64::from(u16::MAX)),
            optional: false,
        },
        RecordField {
            name: "position".into(),
            ty: ValueType::list(ValueType::float(-f64::from(f32::MAX), f64::from(f32::MAX)), 2, 2),
            optional: true,
        },
    ]);
    let quest_state_bit = ValueType::Record(vec![
        RecordField {
            name: "bit".into(),
            ty: ValueType::int(*PROFILE_STATE_BITS.start(), *PROFILE_STATE_BITS.end()),
            optional: false,
        },
        RecordField {
            name: "quest".into(),
            ty: ValueType::int(0, i64::from(u32::MAX)),
            optional: false,
        },
        RecordField {
            name: "status".into(),
            ty: super::c6::profile::quest_status(),
            optional: false,
        },
    ]);
    for entry in [
        Entry::binding(
            QUEST_STATE_BITS,
            ValueType::list(quest_state_bit, 0, MAX_QUEST_STATE_BITS),
            Vec::<ProfileValue>::new(),
            "Entity state bits (16 to 31) a player holds while a quest record has a status.",
        ),
        Entry::constant(
            DAMAGE_LEVEL_MAX,
            ValueType::int(1, 1_000),
            10,
            "Highest monster level for damageability errors in check-content.",
        ),
        Entry::binding(
            DAMAGE_SKIP_ZONES,
            ValueType::list(u16_range(), 0, MAX_DAMAGE_SKIP_ZONES),
            Vec::<ProfileValue>::new(),
            "Zones whose monsters check-content's damageability check leaves out.",
        ),
        Entry::constant(
            ROOM_EVENTS_MAX,
            ValueType::int(1, 250),
            60,
            "Event rooms open at once in a hosted world.",
        ),
        Entry::constant(
            ROOM_EVENTS_EMPTY_SECONDS,
            ValueType::int(1, 3_600),
            60,
            "Seconds an event room may stay empty during play before it closes.",
        ),
        Entry::constant(
            ROOM_EVENTS_OPEN_PER_SECOND,
            ValueType::int(1, 60),
            4,
            "Event rooms started per second at most.",
        ),
        Entry::switch(
            "characters.delete",
            ValueType::Bool,
            true,
            "Allow players to delete characters.",
        ),
        Entry::constant(
            "characters.delete_max_level",
            u16_range(),
            0,
            "Highest deletable character level; zero means unlimited.",
        ),
        Entry::constant(
            "characters.name_hold_days",
            u16_range(),
            7,
            "Days to hold a deleted character's name.",
        ),
        Entry::constant(
            "characters.purge_days",
            u16_range(),
            30,
            "Days to keep deleted characters for administrative recovery.",
        ),
        Entry::constant(
            START,
            ValueType::list(start, 0, 8),
            Vec::<ProfileValue>::new(),
            "Starting zone and optional x/z position per nation.",
        ),
        Entry::constant(
            START_MONEY,
            ValueType::int(0, super::item_server::EXACT_INTEGER_MAX),
            0,
            "Money a new character carries, at most inventory.money_max.",
        ),
        Entry::constant(
            START_POINTS,
            ValueType::int(0, i64::from(u32::MAX)),
            0,
            "National points a new character starts with.",
        ),
        Entry::switch(
            "characters.start_equipment",
            ValueType::enumeration(&["creation", "none"]),
            "creation",
            "Whether new characters receive the equipment from their creation row.",
        ),
        Entry::constant(
            "logout.combat_delay",
            u16_range(),
            0,
            "Seconds to wait before leaving the world during combat.",
        ),
        Entry::constant(
            "move.tolerance",
            ValueType::float(1.0, 2.0),
            1.2,
            "Multiplier on the distance allowed for one move.",
        ),
        Entry::constant(
            "move.slack",
            ValueType::float(0.0, 10.0),
            0.5,
            "Extra horizontal distance allowed, in metres.",
        ),
        Entry::constant(
            "move.height_tolerance",
            ValueType::float(0.0, 10.0),
            2.0,
            "Allowed height difference from a walkable surface, in metres.",
        ),
        Entry::constant(
            "move.fall_time",
            ValueType::float(0.0, 30.0),
            3.0,
            "Seconds a descending report can remain above the walkable surface.",
        ),
        Entry::constant(
            "move.window",
            ValueType::float(0.0, 30.0),
            3.0,
            "Sustained movement window in seconds; zero disables its bound.",
        ),
        Entry::constant(
            "move.window_tolerance",
            ValueType::float(1.0, 2.0),
            1.1,
            "Multiplier on the allowed ground over the sustained movement window.",
        ),
        Entry::constant(
            "move.window_jitter",
            ValueType::float(0.0, 2.0),
            0.25,
            "Seconds of network jitter allowed in the sustained movement window.",
        ),
        Entry::constant(
            "move.speed_grace",
            ValueType::float(0.0, 10.0),
            1.0,
            "Seconds of movement speed history to consider after a speed change.",
        ),
        Entry::constant(
            "move.stall_allowance",
            ValueType::float(0.0, 10.0),
            2.0,
            "Seconds of server time a stalled tick may count toward one move; zero counts ticks only.",
        ),
        Entry::constant(
            "move.broadcast_rate",
            ValueType::int(1, 120),
            10,
            "Maximum movement broadcasts per entity per second.",
        ),
        Entry::constant(
            "move.suspect_count",
            ValueType::int(1, i64::from(u16::MAX)),
            5,
            "Correction count that flags a character for suspected speed hacking.",
        ),
        Entry::constant(
            "move.suspect_window",
            ValueType::float(0.001, 60.0),
            10.0,
            "Seconds over which movement corrections are counted.",
        ),
        Entry::constant(
            "move.suspect_grace",
            ValueType::float(0.0, 10.0),
            1.0,
            "Seconds after a correction or placement in which corrections do not count.",
        ),
        Entry::switch(
            "move.suspect_kick",
            ValueType::Bool,
            false,
            "Disconnect characters flagged for suspected speed hacking.",
        ),
        Entry::constant(
            "interest.region_size",
            ValueType::float(8.0, 512.0),
            48.0,
            "Side length of one interest region, in metres.",
        ),
        Entry::constant(
            "interest.radius",
            ValueType::int(1, 4),
            1,
            "Radius of a player's interest area, in regions.",
        ),
        Entry::constant(
            "chat.say_range",
            ValueType::float(0.0, 1000.0),
            0.0,
            "Say range in metres; zero uses the whole interest area.",
        ),
        Entry::switch(
            "chat.shout_scope",
            ValueType::enumeration(&["zone", "interest"]),
            "zone",
            "Audience for shout messages.",
        ),
        Entry::constant(
            "chat.shout_mp_percent",
            ValueType::int(0, 100),
            0,
            "Percent of maximum MP spent on a shout.",
        ),
        Entry::constant(
            "chat.max_bytes",
            ValueType::int(1, 512),
            512,
            "Maximum chat message length in UTF-8 bytes.",
        ),
    ] {
        schema.register(entry)?;
    }
    register_world_profile(schema)
}

// WLD-033, WLD-050–099 and WLD-120. Shared NPC action IDs are registered by entities.
fn register_world_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let quadrant_sign = ValueType::OneOf(vec![ValueType::int(-1, -1), ValueType::int(1, 1)]);
    for entry in [
        Entry::constant(
            COMBAT_APPROACH_MARGIN,
            ValueType::float(0.0, 5.0),
            0.25,
            "Metres inside server strike reach at which the client stops approaching.",
        ),
        Entry::switch(
            "combat.gm_immune",
            ValueType::Bool,
            true,
            "Make game masters immune to damage.",
        ),
        Entry::constant(
            COMBAT_PLAYER_RADIUS,
            ValueType::float(0.0, 100.0),
            0.5,
            "Player body radius in metres for combat reach.",
        ),
        Entry::switch(
            "combat.protect_own_nation",
            ValueType::Bool,
            true,
            "Prevent players from striking NPCs of their own nation.",
        ),
        Entry::switch(
            "combat.stand_on_miss",
            ValueType::Bool,
            true,
            "Stand a sitting player up on every resolved strike, a miss included (WLD-081 step 6, Q-1609).",
        ),
        Entry::constant(
            COMBAT_STALL_INTERVALS,
            ValueType::int(0, 10),
            2,
            "Attack intervals without an own strike result before the client resends AttackStart and steps in; zero turns this off (INP-063, Q-1753).",
        ),
        Entry::constant(
            COMBAT_RADIUS_SHARE,
            ValueType::float(0.0, 1.0),
            0.5,
            "Fraction of the combined body radii subtracted from strike distance.",
        ),
        Entry::constant(
            COMBAT_REACH_SLACK,
            ValueType::float(0.0, 10.0),
            0.0,
            "Extra player strike reach in metres.",
        ),
        Entry::switch(
            "combat.target_hp_push",
            ValueType::Bool,
            false,
            "Send the player caster or striker the target's HP changes.",
        ),
        Entry::switch(
            "combat.target_hp_reply_change",
            ValueType::enumeration(&["since_last", "zero"]),
            "since_last",
            "How TargetHp replies compute their signed change.",
        ),
        Entry::switch(
            "gm.start_invisible",
            ValueType::Bool,
            false,
            "Start a game master's session invisible, as GM-002 `invisible on` (Q-1585).",
        ),
        Entry::constant(
            "leash.react_extra",
            ValueType::float(0.0, 1000.0),
            10.0,
            "Metres added to the leash when an idle NPC reacts to a strike.",
        ),
        Entry::constant(
            "leash.react_max",
            ValueType::float(0.0, 1000.0),
            100.0,
            "Distance in metres at or beyond which an idle NPC does not react.",
        ),
        Entry::constant(
            "leash.search_extra",
            ValueType::float(0.0, 1000.0),
            2.0,
            "Metres added to the leash for a searched target.",
        ),
        Entry::switch(
            "level.can_lose",
            ValueType::Bool,
            false,
            "Allow a death penalty to lower the character's level.",
        ),
        Entry::switch(
            "level.cap_at_row",
            ValueType::Bool,
            false,
            "Cap experience at the maximum level row value.",
        ),
        Entry::switch(
            "level.experience_mode",
            ValueType::enumeration(&["cumulative", "per_level"]),
            "cumulative",
            "Interpret level thresholds as cumulative or per-level experience.",
        ),
        Entry::constant(
            "level.lose_min",
            ValueType::int(2, 1000),
            2,
            "Minimum level from which a death penalty can remove one level.",
        ),
        Entry::constant(
            "level.max",
            ValueType::int(0, 1000),
            0,
            "Maximum level, or zero to use one above the highest levels key.",
        ),
        Entry::switch(
            "level.refill",
            ValueType::Bool,
            true,
            "Refill HP and MP on level-up.",
        ),
        Entry::switch(
            "level.single_step",
            ValueType::Bool,
            false,
            "Evaluate one level threshold per experience change.",
        ),
        Entry::switch(
            "level.skip_pending_rewards",
            ValueType::Bool,
            false,
            "Suppress level-up refill and points while a positive death loss is pending.",
        ),
        Entry::constant(
            "npc.activity_refresh",
            ValueType::float(1.0, 60.0),
            10.0,
            "Seconds between activity region refreshes.",
        ),
        Entry::constant(
            "npc.activity_region",
            ValueType::OneOf(vec![ValueType::float(0.0, 0.0), ValueType::float(8.0, 1024.0)]),
            0.0,
            "Side of an activity region in metres, or zero to disable.",
        ),
        Entry::switch(
            "npc.assist_search_regions",
            ValueType::Bool,
            false,
            "Restrict calls for help to activity regions intersecting the caller's search square.",
        ),
        Entry::constant(
            "npc.chase_gap",
            ValueType::float(0.0, 20.0),
            2.0,
            "Gap from the target to a chase point, in metres.",
        ),
        Entry::constant(
            "npc.chase_slots",
            ValueType::int(1, 16),
            8,
            "Number of chase points around a target.",
        ),
        Entry::switch(
            "npc.move_on_failed_chase",
            ValueType::Bool,
            false,
            "Try ordinary walking movement after an initial chase route fails.",
        ),
        Entry::switch(
            "npc.reserve_chase_slots",
            ValueType::Bool,
            false,
            "Let flagged NPCs reserve chase slots on player targets.",
        ),
        Entry::constant(
            "npc.corpse_time",
            ValueType::float(0.0, 600.0),
            5.0,
            "Seconds to retain an NPC corpse before despawning.",
        ),
        Entry::switch(
            "npc.count_npc_overkill",
            ValueType::Bool,
            false,
            "Credit NPC strikers with their full post-immunity HP damage in the target NPC's damage total.",
        ),
        Entry::constant(
            "npc.damage_list_size",
            ValueType::int(1, 64),
            5,
            "Maximum players tracked in an NPC damage list.",
        ),
        Entry::constant(
            "npc.day_end",
            ValueType::float(0.0, 24.0),
            18.0,
            "Last hour when sleeping NPCs can wake.",
        ),
        Entry::constant(
            "npc.day_start",
            ValueType::float(0.0, 24.0),
            6.0,
            "Hour when sleeping NPCs can start waking.",
        ),
        Entry::switch(
            "npc.distance",
            ValueType::enumeration(&["3d", "horizontal"]),
            "3d",
            "How NPC behaviour measures distances not called horizontal: in 3D or on the ground plane (WLD-060, Q-1455).",
        ),
        Entry::switch(
            "npc.forget_on_empty_search",
            ValueType::Bool,
            false,
            "Clear damage and targeting history after an empty search.",
        ),
        Entry::switch(
            "npc.give_up",
            ValueType::enumeration(&["return", "stand"]),
            "return",
            "Movement after an NPC gives up a target.",
        ),
        Entry::switch(
            "npc.guard_players_first",
            ValueType::Bool,
            false,
            "Search for player targets before considering NPC targets as a guard.",
        ),
        Entry::constant(
            "npc.heal_threshold",
            ValueType::float(0.0, 1.0),
            0.9,
            "Highest fraction of maximum HP eligible for NPC healing.",
        ),
        Entry::switch(
            "npc.ignore_gm",
            ValueType::Bool,
            true,
            "Exclude game masters from NPC searches and reactions.",
        ),
        Entry::switch(
            "npc.ignore_protected",
            ValueType::Bool,
            true,
            "Exclude protected players from NPC searches.",
        ),
        Entry::switch(
            "npc.leash_from",
            ValueType::enumeration(&["home", "target", "chase_point"]),
            "home",
            "Reference for the NPC leash: home, the target, or walk-grid cells and the chase point (WLD-061, Q-1456).",
        ),
        Entry::constant(
            "npc.melee_reach",
            ValueType::float(0.0, 20.0),
            3.0,
            "Melee reach in metres before adding NPC body radius.",
        ),
        Entry::constant(
            "npc.ranged_reach",
            ValueType::float(0.0, 200.0),
            0.0,
            "Ranged reach in metres, or zero to use attack range.",
        ),
        Entry::switch(
            "npc.ranged_vs_npc",
            ValueType::Bool,
            true,
            "Allow NPC ranged attacks against other NPCs.",
        ),
        Entry::switch(
            "npc.reach_less_radius",
            ValueType::Bool,
            false,
            "Subtract NPC body radius from reach-test distance.",
        ),
        Entry::switch(
            "npc.reach_truncate",
            ValueType::Bool,
            false,
            "Round NPC reach-test distance down to whole metres.",
        ),
        Entry::constant(
            "npc.react_fight_factor",
            ValueType::float(0.0, 10.0),
            2.0,
            "Attack range multiplier for fighting immediately on reaction.",
        ),
        Entry::switch(
            "npc.return_heal",
            ValueType::Bool,
            true,
            "Restore NPC vitals on returning home.",
        ),
        Entry::constant(
            "npc.route_max_cells",
            ValueType::int(64, 65536),
            4096,
            "Maximum cells expanded in one route search.",
        ),
        Entry::switch(
            "npc.search_filter_late",
            ValueType::Bool,
            false,
            "Compare distance before applying the aggression filter.",
        ),
        Entry::switch(
            "npc.search_pick",
            ValueType::enumeration(&["nearest", "farthest"]),
            "nearest",
            "Distance preference in an NPC's target search.",
        ),
        Entry::switch(
            "npc.search_scope",
            ValueType::enumeration(&["range", "region_block"]),
            "range",
            "Area considered by an NPC's target search.",
        ),
        Entry::constant(
            "npc.step_time",
            ValueType::float(0.1, 5.0),
            1.5,
            "Seconds covered by an NPC movement step.",
        ),
        Entry::constant(
            "npc.think_interval",
            ValueType::float(0.05, 1.0),
            0.1,
            "Seconds between NPC thinks.",
        ),
        Entry::constant(
            "regen.alive_interval",
            ValueType::float(1.0, 60.0),
            10.0,
            "With regen.check = client, seconds between the modelled client messages counted from entering the game.",
        ),
        Entry::switch(
            "regen.check",
            ValueType::enumeration(&["timer", "client"]),
            "timer",
            "When a player's regeneration tick comes: every regen.interval (timer), or on a client message more than regen.interval after the previous tick (client).",
        ),
        Entry::constant(
            "regen.combat_window",
            ValueType::float(0.0, 60.0),
            5.0,
            "Seconds after a strike during which regeneration considers the player in combat.",
        ),
        Entry::constant(
            "regen.interval",
            ValueType::float(0.05, 600.0),
            3.0,
            "Seconds between player regeneration ticks.",
        ),
        Entry::constant(
            "regen.npc_interval",
            ValueType::float(0.0, 600.0),
            0.0,
            "Seconds between NPC regeneration ticks, or zero to use regen.interval.",
        ),
        Entry::switch(
            "regen.pause_protected",
            ValueType::Bool,
            true,
            "Pause player regeneration during respawn protection.",
        ),
        Entry::constant(
            "respawn.protect_on",
            ValueType::list(ValueType::enumeration(&["respawn", "enter", "zone_change"]), 0, 3),
            vec!["respawn"],
            "Arrivals that protect a player: respawn, entering the world, arriving in another zone (WLD-097, Q-1468).",
        ),
        Entry::constant(
            "respawn.protect_time",
            ValueType::float(0.0, 60.0),
            0.0,
            "Seconds of protection after player respawn.",
        ),
        Entry::constant(
            "respawn.sources",
            ValueType::list(
                ValueType::enumeration(&["table", "saved_bind", "bind", "start", "invaded_home"]),
                1,
                5,
            ),
            vec!["bind", "start"],
            "Ordered sources to try for a respawn point.",
        ),
        Entry::constant(
            "spawn.min_span",
            ValueType::float(0.0, 1000.0),
            0.0,
            "Use the first bound of a placement axis shorter than this span in metres.",
        ),
        Entry::constant(
            "spawn.placement_tries",
            ValueType::int(1, 10000),
            16,
            "Maximum placement attempts per NPC spawn.",
        ),
        Entry::constant(
            "spawn.respawn_min",
            ValueType::float(0.0, 86400.0),
            0.0,
            "Respawn delays below this many seconds use the substitute.",
        ),
        Entry::constant(
            "spawn.respawn_substitute",
            ValueType::float(0.0, 86400.0),
            0.0,
            "Replacement respawn delay in seconds.",
        ),
        Entry::switch(
            "spawn.whole_metres",
            ValueType::Bool,
            false,
            "Draw random rectangular placements in whole metres.",
        ),
        Entry::constant(
            "stats.hp_floor",
            ValueType::int(1, i64::from(u32::MAX)),
            1,
            "HP floor for stat recalculation, limited to the previous HP.",
        ),
        Entry::constant(
            TIME_START,
            ValueType::Record(
                [
                    ("year", ValueType::int(0, i64::from(u32::MAX))),
                    // ENV-002 wraps a month and a day to 0; their maxima are `time.month_max` and `time.day_max`.
                    ("month", ValueType::int(0, i64::from(u16::MAX))),
                    ("day", ValueType::int(0, i64::from(u16::MAX))),
                    ("hour", ValueType::int(0, 23)),
                ]
                .into_iter()
                .map(|(name, ty)| RecordField {
                    name: name.into(),
                    ty,
                    optional: false,
                })
                .collect(),
            ),
            ProfileValue::Record(
                [("year", 1), ("month", 1), ("day", 1), ("hour", 0)]
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), ProfileValue::Int(value)))
                    .collect(),
            ),
            "World clock date and hour when no stored clock exists (NQS-110, WLD-041).",
        ),
        Entry::constant(
            "wander.cut_to",
            ValueType::float(0.0, 1000.0),
            40.0,
            "Distance in metres for a shortened wander goal, from home or the current position according to wander.origin.",
        ),
        Entry::switch(
            "wander.direction",
            ValueType::enumeration(&["random", "quadrant"]),
            "random",
            "Method for choosing a wander offset direction.",
        ),
        Entry::constant(
            "wander.max_from_home",
            ValueType::float(0.0, 1000.0),
            50.0,
            "Distance from home in metres beyond which a wander goal is shortened.",
        ),
        Entry::constant(
            "wander.max_goal",
            ValueType::float(0.0, 1000.0),
            100.0,
            "Farthest acceptable wander goal from the NPC, in metres.",
        ),
        Entry::switch(
            "wander.needs_search_range",
            ValueType::Bool,
            false,
            "Require a positive search range to start wandering or walking a path.",
        ),
        Entry::constant(
            "wander.offset_max",
            ValueType::float(0.0, 1000.0),
            7.0,
            "Maximum wander offset in metres.",
        ),
        Entry::constant(
            "wander.offset_min",
            ValueType::float(0.0, 1000.0),
            3.0,
            "Minimum wander offset in metres.",
        ),
        Entry::switch(
            "wander.origin",
            ValueType::enumeration(&["home", "cycle"]),
            "home",
            "Return to spawn home or the truncated position at the start of the wander cycle.",
        ),
        Entry::constant(
            "wander.player_radius",
            ValueType::float(0.0, 1000.0),
            100.0,
            "Required live-player proximity in metres, or zero to skip the check.",
        ),
        Entry::constant(
            "wander.quadrant",
            ValueType::list(quadrant_sign, 2, 2),
            vec![1, 1],
            "Wander direction signs for the x and z axes.",
        ),
        Entry::switch(
            "wander.route",
            ValueType::enumeration(&["always", "outside_area"]),
            "always",
            "Which wanders test walkability and follow a route: all, or only uncut ones starting outside the NPC's area (WLD-054, Q-1458).",
        ),
        Entry::constant(
            "wander.return_every",
            ValueType::int(0, 100),
            3,
            "Return to the wander origin every N wanders, or zero to disable periodic returns.",
        ),
        Entry::constant(
            WAR_START_LAST_WINNER,
            ValueType::int(0, i64::from(u8::MAX)),
            0,
            "Last war winner (nation ID, 0 = none) when no war has finished in the world (SES-011, Q-2066).",
        ),
    ] {
        schema.register(entry)?;
    }
    super::skill_server::register_profile(schema)
}

pub(crate) fn validate_world_values(profile: &Profile, problems: &mut Vec<Problem>) {
    // CHA-002 (Q-1334): a new character's money fits the carried limit (ISV-022).
    if let (Some(money), Some(max), Some(Origin::File(file))) = (
        profile.int(START_MONEY),
        profile.int("inventory.money_max"),
        profile.origin(START_MONEY),
    ) && money > max
    {
        problems.push(
            *Check::root(file)
                .at(if file == "profile/characters.toml" {
                    "start_money"
                } else {
                    START_MONEY
                })
                .error("characters.start_money must be at most inventory.money_max"),
        );
    }
    // WLD-120 (Q-374): `respawn.sources` names are distinct; a repeated source could never succeed where it just failed.
    if let (Some(sources), Some(Origin::File(file))) =
        (profile.list("respawn.sources"), profile.origin("respawn.sources"))
    {
        let mut seen = BTreeSet::new();
        for (index, source) in sources.iter().enumerate() {
            if let ProfileValue::Str(name) = source
                && !seen.insert(name.as_str())
            {
                problems.push(
                    *Check::root(file)
                        .at("sources")
                        .at(index)
                        .error(format!("respawn.sources repeats \"{name}\"")),
                );
            }
        }
    }
    // NQS-110 with ENV-002: the starting month and day lie within `time.month_max` and `time.day_max`.
    if let (Some(ProfileValue::Record(start)), Some(Origin::File(file))) =
        (profile.get(TIME_START), profile.origin(TIME_START))
    {
        for (field, max_key) in [
            ("month", super::environment::MONTH_MAX),
            ("day", super::environment::DAY_MAX),
        ] {
            if let (Some(ProfileValue::Int(value)), Some(max)) = (start.get(field), profile.int(max_key))
                && *value > max
            {
                problems.push(
                    *Check::root(file)
                        .at("start")
                        .at(field)
                        .error(format!("time.start.{field} must be at most {max_key}")),
                );
            }
        }
    }
    if profile.str("npc.search_scope") == Some("region_block")
        && profile.float("npc.activity_region") == Some(0.0)
        && let Some(Origin::File(file)) = profile.origin("npc.search_scope")
    {
        problems.push(
            *Check::root(file)
                .at("search_scope")
                .error("region_block requires a positive npc.activity_region"),
        );
    }
    if profile.bool("npc.assist_search_regions") == Some(true)
        && profile.float("npc.activity_region") == Some(0.0)
        && let Some(Origin::File(file)) = profile.origin("npc.assist_search_regions")
    {
        problems.push(
            *Check::root(file)
                .at("assist_search_regions")
                .error("assist_search_regions requires a positive npc.activity_region"),
        );
    }
    if let (Some(min), Some(max)) = (
        profile.float("wander.offset_min"),
        profile.float("wander.offset_max"),
    ) && min > max
        && let Some(Origin::File(file)) = profile
            .origin("wander.offset_max")
            .filter(|origin| matches!(origin, Origin::File(_)))
            .or_else(|| profile.origin("wander.offset_min"))
    {
        problems.push(
            *Check::root(file)
                .at("offset_max")
                .error("wander.offset_max must be at least wander.offset_min"),
        );
    }
}

/// NQS-070 (Q-1667): the build check refuses a state bit that two `entities.quest_state_bits` rows use.
pub(crate) fn validate_quest_state_bits(profile: &Profile, problems: &mut Vec<Problem>) {
    let (Some(Origin::File(file)), Some(rows)) =
        (profile.origin(QUEST_STATE_BITS), profile.list(QUEST_STATE_BITS))
    else {
        return;
    };
    let check = Check::root(file).at("quest_state_bits");
    let mut seen = BTreeSet::new();
    for (index, row) in rows.iter().enumerate() {
        if let ProfileValue::Record(fields) = row
            && let Some(ProfileValue::Int(bit)) = fields.get("bit")
            && !seen.insert(*bit)
        {
            problems.push(
                *check
                    .at(index)
                    .at("bit")
                    .error(format!("entities.quest_state_bits uses bit {bit} twice")),
            );
        }
    }
}

pub(crate) fn validate_starts(profile: &Profile, problems: &mut Vec<Problem>) {
    let (Some(Origin::File(file)), Some(rows)) = (profile.origin(START), profile.list(START)) else {
        return;
    };
    let check = Check::root(file).at(if file == "profile/characters.toml" {
        "start"
    } else {
        START
    });
    let mut seen = BTreeSet::new();
    for (index, row) in rows.iter().enumerate() {
        if let ProfileValue::Record(fields) = row
            && let Some(ProfileValue::Int(nation)) = fields.get("nation")
            && !seen.insert(*nation)
        {
            problems.push(*check.at(index).at("nation").error("duplicate starting nation"));
        }
    }
}

pub fn register_tables(tables: &mut EngineTables) -> Result<(), DeclareError> {
    // TBL-004 stores u16 IDs in u32 keys with bounds.
    let stat_id = || ScalarType::Int {
        ty: IntType::U32,
        min: Some(1),
        max: Some(i128::from(u16::MAX)),
    };
    let u16_column = |name| ColumnDef::scalar(name, ScalarType::int(IntType::U16));
    declare(
        tables,
        STATS,
        vec![
            ColumnDef::scalar("id", stat_id()).key(),
            ColumnDef::scalar("key", ScalarType::String { max_len: 32 }),
            u16_column("bonus").nullable(),
        ],
    )?;
    declare(
        tables,
        CREATION_STAT_LIMITS,
        vec![
            ColumnDef::scalar("id", stat_id()).key(),
            u16_column("min_points").with_default(0u16),
            u16_column("max_points").with_default(u16::MAX),
        ],
    )?;
    super::skill_server::register_tables(tables)
}

pub(crate) fn validate_table(name: &str, table: &Table) -> Checked {
    super::skill_server::validate_table(name, table)?;
    super::c6::validate_table(name, table)?;
    let file = crate::compiled_table_id(name);
    let check = Check::root(&file);
    match name {
        STATS => {
            check
                .at("rows")
                .require(table.len() <= MAX_STATS_ROWS, "expected at most 256 rows")?;
            let mut keys = BTreeSet::new();
            for row in table.rows() {
                let at = check.at(row.key());
                at.at("key").require(
                    matches!(row.get("key"), Some(Value::Str(key)) if key.len() <= 32 && ids::is_valid_symbol(key) && keys.insert(key)),
                    "expected a unique stat name of 1 to 32 bytes using [a-z0-9_]",
                )?;
                if let Some(Value::UInt(bonus)) = row.get("bonus") {
                    at.at("bonus").require(
                        u32::try_from(bonus).is_ok_and(|id| table.get(id).is_some()),
                        "bonus must name a stat row in the same table",
                    )?;
                }
            }
        }
        CREATION_STAT_LIMITS => {
            check
                .at("rows")
                .require(table.len() <= 8, "expected at most 8 rows")?;
            for row in table.rows() {
                check.at(row.key()).at("max_points").require(
                    matches!((row.get("min_points"), row.get("max_points")), (Some(Value::UInt(min)), Some(Value::UInt(max))) if min <= max),
                    "max_points must be at least min_points",
                )?;
            }
        }
        _ => {}
    }
    Ok(())
}
