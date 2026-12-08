//! Profile settings for the client-facing C6 specs.

use crate::{Entry, ProfileSchema, ProfileValue, RegisterError, ValueType};

use crate::engine::profile_fields::{array, map, numeric_key, optional, record, symbol};

mod boards;
mod check;

pub(crate) use check::validate;
mod helper;
mod quests_party;
mod social;
mod war;

pub(super) fn register(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    quests_party::register(schema)?;
    helper::register(schema)?;
    boards::register(schema)?;
    social::register(schema)?;
    war::register(schema)
}

fn uint(max: i64) -> ValueType {
    ValueType::int(0, max)
}

fn seconds(min: f64) -> ValueType {
    ValueType::float(min, f64::from(f32::MAX))
}

fn names(values: &[&str]) -> ValueType {
    ValueType::enumeration(values)
}

pub(crate) fn group(key: &str) -> Option<&'static str> {
    match key {
        "hud.cmd.categories" | "hud.notice.line_gap" => Some("helper_ui"),
        _ => match key.split('.').next()? {
            "nqp" => Some("quests_party_ui"),
            "hlp" => Some("helper_ui"),
            "blc" => Some("boards_ui"),
            "wkc" => Some("wkc"),
            "social" | "menu" => Some("social"),
            _ => None,
        },
    }
}

pub(crate) const FILES: &[(&str, &str)] = &[
    ("quests_party_ui", "profile/ui/quests_party.toml"),
    ("helper_ui", "profile/ui/helper.toml"),
    ("boards_ui", "profile/ui/boards.toml"),
];

fn binding(name: &str, ty: ValueType, default: ProfileValue, description: &str) -> Entry {
    Entry::binding(name, ty, default, description)
}

pub(crate) fn record_defaults(key: &str, value: &mut ProfileValue) {
    use ProfileValue as V;

    let defaults: &[(&str, i64)] = match key {
        "nqp.tracker.colours" => &[
            ("title", 0xffffffff),
            ("title_ready", 0xffffffff),
            ("line", 0xffffffff),
            ("line_ready", 0xffffffff),
        ],
        "hlp.world_map.find_colours" => &[
            ("npc", 0xffffffff),
            ("monster", 0xffffffff),
            ("chosen", 0xffffff00),
        ],
        "clans.member_colours" => &[("online", 0xff00ff00), ("offline", 0xff808080)],
        "friends.colours" => &[
            ("party", 0xffff0000),
            ("online", 0xff00ff00),
            ("offline", 0xff808080),
        ],
        "wkc.arena.state_colour" => &[("waiting", 0xffffffff), ("playing", 0xffffffff)],
        _ => &[],
    };
    if let V::Record(fields) = value {
        for &(name, colour) in defaults {
            fields.entry(name.into()).or_insert(V::Int(colour));
        }
    }

    if let V::List(rows) = value
        && let Some((field, default)) = match key {
            "nqp.object.texts" => Some(("colour", V::Int(0xffffffff))),
            "wkc.war_map" => Some(("start_shown", V::Bool(true))),
            _ => None,
        }
    {
        for row in rows {
            if let V::Record(fields) = row {
                fields.entry(field.into()).or_insert_with(|| default.clone());
            }
        }
    }
}
