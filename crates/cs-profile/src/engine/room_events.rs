//! Event room definitions and their schedule (specs/4H ROM-010, ROM-011, Q-2651, Q-2653), in
//! `profile/room_events.toml`: `[[room_event]]` and `schedule`. Optional fields carry no profile default; the server
//! applies ROM-010's defaults when it reads them.

use crate::{Entry, ProfileSchema, ProfileValue, RegisterError, ValueType};

use super::profile_fields::{array, optional, record};

/// ROM-010: `[[room_event]]`, at most [`MAX_EVENTS`].
pub const EVENTS: &str = "room_events.room_event";
/// ROM-011: `schedule = [{ event, weekdays, start, warn }]`, at most [`MAX_SCHEDULE`].
pub const SCHEDULE: &str = "room_events.schedule";
pub const MAX_EVENTS: u32 = 32;
pub const MAX_SCHEDULE: u32 = 128;
/// ROM-010: the announcements an event's `notices` may name (ROM-040).
pub const NOTICES: &[&str] = &["upcoming", "sign_up", "cancelled", "start", "won", "lost", "draw"];

fn uint(max: i64) -> ValueType {
    ValueType::int(0, max)
}

fn names(values: &[&str]) -> ValueType {
    ValueType::enumeration(values)
}

fn stage() -> ValueType {
    record(
        &[],
        &[
            ("after", uint(i64::from(u32::MAX))),
            ("cleared", array(uint(i64::from(u32::MAX)), 32)),
            (
                "team_kills",
                record(
                    &[("nation", uint(255)), ("count", uint(i64::from(u16::MAX)))],
                    &[],
                ),
            ),
            ("object", uint(i64::from(u32::MAX))),
            ("open", ValueType::Bool),
            ("spawn", ValueType::int(i64::from(i32::MIN), i64::from(i32::MAX))),
            (
                "respawn",
                record(
                    &[
                        ("nation", uint(255)),
                        (
                            "position",
                            ValueType::list(
                                ValueType::float(-f64::from(f32::MAX), f64::from(f32::MAX)),
                                3,
                                3,
                            ),
                        ),
                    ],
                    &[("spread", ValueType::float(0.0, 1_000.0))],
                ),
            ),
        ],
    )
}

fn room_event() -> ValueType {
    record(
        &[
            ("id", uint(i64::from(u16::MAX))),
            ("name", ValueType::StringId),
            ("zone", ValueType::int(1, i64::from(u16::MAX))),
            ("style", names(&["teams", "squad"])),
            ("nations", ValueType::list(ValueType::int(1, 255), 1, 2)),
            (
                "brackets",
                ValueType::list(ValueType::list(uint(i64::from(u16::MAX)), 2, 2), 1, 8),
            ),
            (
                "decide",
                ValueType::list(names(&["boss", "score", "more_kills", "cleared"]), 1, 4),
            ),
        ],
        &[
            ("team_min", ValueType::int(1, 64)),
            ("team_max", ValueType::int(1, 64)),
            ("rooms", ValueType::int(1, 250)),
            ("sign_up_seconds", ValueType::int(10, 3_600)),
            ("minutes", ValueType::int(1, 240)),
            ("result_seconds", uint(300)),
            ("party", ValueType::Bool),
            ("hostility", optional(uint(255))),
            ("respawn_seconds", uint(300)),
            ("rejoin", ValueType::Bool),
            ("only_rooms", ValueType::Bool),
            ("boss", array(uint(i64::from(u32::MAX)), 8)),
            ("kill_score", uint(i64::from(u16::MAX))),
            (
                "npc_score",
                array(
                    record(
                        &[
                            ("template", uint(i64::from(u32::MAX))),
                            ("score", uint(i64::from(u16::MAX))),
                        ],
                        &[],
                    ),
                    32,
                ),
            ),
            ("stages", array(stage(), 16)),
            (
                "cost_percent",
                record(&[], &[("won", uint(100)), ("lost", uint(100))]),
            ),
            (
                "notices",
                record(
                    &[],
                    &NOTICES
                        .iter()
                        .map(|name| (*name, ValueType::StringId))
                        .collect::<Vec<_>>(),
                ),
            ),
            // Q-2653.
            ("party_only", ValueType::Bool),
            ("min_points", ValueType::int(0, i64::MAX)),
            ("sign_up_ends_when_full", ValueType::Bool),
            ("always_open", ValueType::Bool),
        ],
    )
}

fn schedule_row() -> ValueType {
    record(
        &[
            ("event", uint(i64::from(u16::MAX))),
            ("weekdays", ValueType::list(uint(6), 1, 7)),
            ("start", ValueType::string(5)),
        ],
        &[("warn", array(uint(i64::from(u16::MAX)), 4))],
    )
}

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(Entry::binding(
        EVENTS,
        array(room_event(), MAX_EVENTS),
        ProfileValue::List(Vec::new()),
        "Event room events (ROM-010).",
    ))?;
    schema.register(Entry::binding(
        SCHEDULE,
        array(schedule_row(), MAX_SCHEDULE),
        ProfileValue::List(Vec::new()),
        "Event room sign-up schedule: event, weekdays (0 Sunday), start HH:MM, warn minutes (ROM-011).",
    ))?;
    Ok(())
}
