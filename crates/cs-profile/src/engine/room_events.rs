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
            // Q-2672: sets the `open` bit of the room's living NPCs whose row's `marks.stage` is this value.
            ("opens", ValueType::int(i64::from(i32::MIN), i64::from(i32::MAX))),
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

/// One event row's fields, as the checks below read them.
fn events(profile: &crate::Profile) -> Vec<&std::collections::BTreeMap<String, ProfileValue>> {
    profile
        .list(EVENTS)
        .unwrap_or_default()
        .iter()
        .filter_map(|event| match event {
            ProfileValue::Record(fields) => Some(fields),
            _ => None,
        })
        .collect()
}

fn int(value: Option<&ProfileValue>) -> Option<i64> {
    match value {
        Some(ProfileValue::Int(value)) => Some(*value),
        _ => None,
    }
}

fn ints(value: Option<&ProfileValue>) -> Vec<i64> {
    match value {
        Some(ProfileValue::List(values)) => values.iter().filter_map(|value| int(Some(value))).collect(),
        _ => Vec::new(),
    }
}

/// ROM-042, ROM-004: what `cs-pack build` refuses in `[[room_event]]` beyond its schema (the schema already refuses an
/// announcement `notices` does not know): brackets that overlap (or run backwards), `teams` without exactly two
/// nations, `team_min` above `team_max`, `boss` in `decide` with an empty `boss` list, and an event's zone that a
/// `[[war]]` names.
pub(crate) fn validate(profile: &crate::Profile, problems: &mut Vec<crate::Problem>) {
    use super::front::Check;
    let Some(crate::Origin::File(file)) = profile.origin(EVENTS) else {
        return;
    };
    let war_zones: std::collections::BTreeMap<i64, i64> = profile
        .list("war.definitions")
        .unwrap_or_default()
        .iter()
        .filter_map(|war| match war {
            ProfileValue::Record(fields) => Some(fields),
            _ => None,
        })
        .flat_map(|war| {
            let id = int(war.get("id")).unwrap_or_default();
            ints(war.get("zones")).into_iter().map(move |zone| (zone, id))
        })
        .collect();
    for (i, event) in events(profile).into_iter().enumerate() {
        let at = Check::root(file).at("room_event").at(i);
        let brackets: Vec<(i64, i64)> = match event.get("brackets") {
            Some(ProfileValue::List(rows)) => rows
                .iter()
                .filter_map(|row| match ints(Some(row)).as_slice() {
                    [low, high] => Some((*low, *high)),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        for (j, &(low, high)) in brackets.iter().enumerate() {
            if low > high {
                problems.push(
                    *at.at("brackets")
                        .at(j)
                        .error("the minimum level is above the maximum"),
                );
            } else if brackets
                .iter()
                .take(j)
                .any(|&(other_low, other_high)| low <= other_high && other_low <= high)
            {
                problems.push(*at.at("brackets").at(j).error("brackets overlap"));
            }
        }
        let teams = matches!(event.get("style"), Some(ProfileValue::Str(style)) if style == "teams");
        if teams && ints(event.get("nations")).len() != 2 {
            problems.push(
                *at.at("nations")
                    .error("a `teams` event needs exactly two nations"),
            );
        }
        let (team_min, team_max) = (
            int(event.get("team_min")).unwrap_or(1),
            int(event.get("team_max")).unwrap_or(8),
        );
        if team_min > team_max {
            problems.push(
                *at.at("team_min")
                    .error(format!("team_min {team_min} is above team_max {team_max}")),
            );
        }
        let decides_boss = matches!(event.get("decide"), Some(ProfileValue::List(kinds))
            if kinds.iter().any(|kind| matches!(kind, ProfileValue::Str(kind) if kind == "boss")));
        if decides_boss && ints(event.get("boss")).is_empty() {
            problems.push(
                *at.at("boss")
                    .error("`boss` in `decide` needs at least one boss template"),
            );
        }
        if let Some(zone) = int(event.get("zone"))
            && let Some(war) = war_zones.get(&zone)
        {
            problems.push(*at.at("zone").error(format!("zone {zone} is named by war {war}")));
        }
        // ROM-024, Q-2696: a stage needs one of `after`, `cleared` and `team_kills`.
        if let Some(ProfileValue::List(stages)) = event.get("stages") {
            for (j, stage) in stages.iter().enumerate() {
                if let ProfileValue::Record(stage) = stage
                    && !["after", "cleared", "team_kills"]
                        .iter()
                        .any(|trigger| stage.contains_key(*trigger))
                {
                    problems.push(
                        *at.at("stages")
                            .at(j)
                            .error("a stage needs one of `after`, `cleared` and `team_kills`"),
                    );
                }
            }
        }
    }
}

/// ROM-042: the zones and NPC templates `[[room_event]]` names exist, as `zone` and `template` answer for the tables
/// the caller can see (a package built on a dependency answers true for a table it can't): the event's `zone`, its
/// `boss` and `npc_score` templates, and the templates of its stages' `cleared`. Nothing to check when the events are
/// not the package's own.
///
/// # Errors
/// Returns the first unknown reference, as `room_event.<i>.<field>: ...` under the events' file.
pub fn validate_references(
    profile: &crate::Profile,
    mut zone: impl FnMut(u32) -> bool,
    mut template: impl FnMut(u32) -> bool,
) -> Result<(), String> {
    let Some(crate::Origin::File(file)) = profile.origin(EVENTS) else {
        return Ok(());
    };
    let exists = |id: i64, known: &mut dyn FnMut(u32) -> bool| u32::try_from(id).is_ok_and(known);
    for (i, event) in events(profile).into_iter().enumerate() {
        let at = format!("{file}: room_event.{i}");
        if let Some(id) = int(event.get("zone"))
            && !exists(id, &mut zone)
        {
            return Err(format!("{at}.zone: unknown zone {id}"));
        }
        let mut named: Vec<(String, i64)> = ints(event.get("boss"))
            .into_iter()
            .enumerate()
            .map(|(j, id)| (format!("boss.{j}"), id))
            .collect();
        if let Some(ProfileValue::List(rows)) = event.get("npc_score") {
            for (j, row) in rows.iter().enumerate() {
                if let ProfileValue::Record(row) = row
                    && let Some(id) = int(row.get("template"))
                {
                    named.push((format!("npc_score.{j}.template"), id));
                }
            }
        }
        if let Some(ProfileValue::List(stages)) = event.get("stages") {
            for (j, stage) in stages.iter().enumerate() {
                if let ProfileValue::Record(stage) = stage {
                    for (k, id) in ints(stage.get("cleared")).into_iter().enumerate() {
                        named.push((format!("stages.{j}.cleared.{k}"), id));
                    }
                }
            }
        }
        if let Some((field, id)) = named.into_iter().find(|(_, id)| !exists(*id, &mut template)) {
            return Err(format!("{at}.{field}: unknown NPC template {id}"));
        }
    }
    Ok(())
}

/// ROM-042 (Q-2696): every template of a stage's `cleared` has a spawn row in the event's zone, as `spawns` answers for
/// a zone whose server file the caller can see (`None`: not visible here, left to the release).
///
/// # Errors
/// Returns the first `cleared` template no spawn row of the event's zone has.
pub fn validate_cleared_spawns(
    profile: &crate::Profile,
    mut spawns: impl FnMut(u32) -> Option<std::collections::BTreeSet<u32>>,
) -> Result<(), String> {
    let Some(crate::Origin::File(file)) = profile.origin(EVENTS) else {
        return Ok(());
    };
    for (i, event) in events(profile).into_iter().enumerate() {
        let Some(zone) = int(event.get("zone")).and_then(|zone| u32::try_from(zone).ok()) else {
            continue;
        };
        let Some(ProfileValue::List(stages)) = event.get("stages") else {
            continue;
        };
        let mut templates = None;
        for (j, stage) in stages.iter().enumerate() {
            let ProfileValue::Record(stage) = stage else {
                continue;
            };
            for (k, template) in ints(stage.get("cleared")).into_iter().enumerate() {
                let known = templates.get_or_insert_with(|| spawns(zone));
                if known
                    .as_ref()
                    .is_some_and(|known| !u32::try_from(template).is_ok_and(|id| known.contains(&id)))
                {
                    return Err(format!(
                        "{file}: room_event.{i}.stages.{j}.cleared.{k}: no spawn row of zone {zone} has NPC template {template}"
                    ));
                }
            }
        }
    }
    Ok(())
}
