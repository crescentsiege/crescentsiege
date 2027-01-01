use toml::{Table, Value};

use crate::table::ids;

type Checked = Result<(), String>;

pub(super) fn check(table: &Table, action: bool, depth: usize) -> Checked {
    let op = table
        .get("op")
        .and_then(Value::as_str)
        .ok_or("missing operation name")?;
    let fields = if action {
        action_fields(op)
    } else {
        condition_fields(op)
    }
    .ok_or_else(|| format!("unknown operation `{op}`"))?;
    let common = if action {
        ("on_fail", "?failure")
    } else {
        ("not", "?bool")
    };
    check_fields(table, fields, Some(common), depth)?;
    if !action && op == "any" && depth >= 4 {
        return Err("any conditions nest at most four deep".into());
    }

    // `random`'s `from` and `to` are not a range to order: WLD-110's `rand` swaps reversed ends (Q-2075).
    for (low, high) in [
        ("min", "max"),
        ("free_min", "free_max"),
        ("step_min", "step_max"),
        ("size_min", "size_max"),
    ] {
        if let (Some(low), Some(high)) = (
            table.get(low).and_then(Value::as_integer),
            table.get(high).and_then(Value::as_integer),
        ) && low > high
        {
            return Err("range bounds are reversed".into());
        }
    }

    if let Some((first, second)) = match (action, op) {
        (false, "answer") => Some(("in", "not_in")),
        (true, "quest_counter") => Some(("add", "set")),
        (true, "set_var" | "set_world_var") => Some(("value", "add")),
        (true, "teleport") => Some(("warp", "position")),
        (false, "fits") => Some(("item", "items")),
        _ => None,
    } && table.contains_key(first) == table.contains_key(second)
    {
        return Err(format!("expected exactly one of {first} and {second}"));
    }
    if !action && op == "fits" {
        if table.contains_key("items") && table.contains_key("count") {
            return Err("count goes with item; each of items carries its own".into());
        }
        if table
            .get("items")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        {
            return Err("items lists at least one item".into());
        }
    }
    if action
        && op == "teleport"
        && table.contains_key("warp")
        && ["zone", "heading", "spread"]
            .iter()
            .any(|key| table.contains_key(*key))
    {
        return Err("warp cannot be combined with direct teleport parameters".into());
    }
    // Q-2193: `for_zones` filters a clan teleport's members by their zone; an empty list would
    // move nobody, so it is refused like any other list the action cannot use.
    if action
        && op == "teleport"
        && let Some(zones) = table.get("for_zones")
    {
        if table.get("for").and_then(Value::as_str) != Some("clan") {
            return Err("for_zones goes with for = clan".into());
        }
        if zones.as_array().is_some_and(Vec::is_empty) {
            return Err("for_zones lists at least one zone".into());
        }
    }
    if action && op == "prompt" {
        let number = table.get("kind").and_then(Value::as_str) == Some("number");
        if number != table.contains_key("min")
            || number != table.contains_key("max")
            || (number && table.contains_key("max_len"))
        {
            return Err("number prompts require min and max; text prompts accept max_len".into());
        }
    }
    Ok(())
}

fn check_fields(
    table: &Table,
    fields: &[(&str, &str)],
    common: Option<(&str, &str)>,
    depth: usize,
) -> Checked {
    for key in table.keys() {
        if common.is_some_and(|(name, _)| name == key || key == "op")
            || fields.iter().any(|(name, _)| name == key)
        {
            continue;
        }
        return Err(format!("unknown field `{key}`"));
    }
    for &(name, ty) in fields.iter().chain(common.iter()) {
        let optional = ty.strip_prefix('?');
        match table.get(name) {
            Some(value) => check_value(value, optional.unwrap_or(ty), depth)
                .map_err(|error| format!("{name}: {error}"))?,
            None if optional.is_none() => return Err(format!("missing field `{name}`")),
            None => {}
        }
    }
    Ok(())
}

fn check_value(value: &Value, ty: &str, depth: usize) -> Checked {
    if let Some((item, length)) = ty.split_once('/') {
        let list = value.as_array().ok_or("expected a list")?;
        let max: usize = length
            .trim_start_matches('=')
            .parse()
            .map_err(|_| "invalid operation list bound")?;
        if list.len() > max || (length.starts_with('=') && list.len() != max) {
            return Err(format!("invalid list length, expected {length}"));
        }
        for entry in list {
            check_value(entry, item, depth)?;
        }
        return Ok(());
    }
    let integer = |lo, hi| value.as_integer().is_some_and(|n| (lo..=hi).contains(&n));
    let string = |max| value.as_str().is_some_and(|s| s.len() <= max);
    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    let finite = |min| {
        let n = value.as_float().or_else(|| value.as_integer().map(|i| i as f64));
        n.is_some_and(|n| n >= min && (n as f32).is_finite())
    };
    let valid = match ty {
        "bool" => value.is_bool(),
        "u8" => integer(0, 255),
        "u16" => integer(0, 65_535),
        "u32" => integer(0, i64::from(u32::MAX)),
        "u64" => integer(0, i64::MAX),
        "i64" => value.is_integer(),
        "i32" => integer(i64::from(i32::MIN), i64::from(i32::MAX)),
        "count" => integer(1, i64::from(u32::MAX)),
        "index" => integer(0, 3),
        "hour" => integer(0, 23),
        "weekday" => integer(0, 6),
        "answer_len" => integer(1, 64),
        "f32" => finite(f64::NEG_INFINITY),
        "distance" => finite(0.0),
        "delay" => {
            finite(0.0)
                && value
                    .as_float()
                    .or_else(|| {
                        value
                            .as_integer()
                            .and_then(|i| i32::try_from(i).ok())
                            .map(f64::from)
                    })
                    .is_some_and(|n| n <= 60.0)
        }
        "rule" => value.as_str().is_some_and(ids::is_valid_column_name),
        "announcement" => {
            return check_fields(
                value.as_table().ok_or("expected an announcement table")?,
                &[
                    ("kind", "symbol"),
                    ("text", "text"),
                    ("to", ":self|zone|nation|party|world"),
                ],
                None,
                depth,
            );
        }
        "string32" => string(32),
        "string64" => string(64),
        "symbol" => value.as_str().is_some_and(ids::is_valid_symbol),
        "text" => value.as_str().is_some_and(ids::is_valid_string_id),
        "variable" => value.as_str().is_some_and(|s| {
            (1..=32).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.'))
        }),
        "failure" => integer(0, i64::from(u32::MAX)) || value.as_str() == Some("continue"),
        "condition" if depth <= 4 => {
            return check(
                value.as_table().ok_or("expected a condition table")?,
                false,
                depth + 1,
            );
        }
        "item_count" => {
            return check_fields(
                value.as_table().ok_or("expected an item table")?,
                &[("item", "u32"), ("count", "count")],
                None,
                depth,
            );
        }
        "choice" => {
            return check_fields(
                value.as_table().ok_or("expected a choice table")?,
                &[("label", "text"), ("event", "?u32"), ("when", "?condition/32")],
                None,
                depth,
            );
        }
        enum_type => enum_type.strip_prefix(':').is_some_and(|values| {
            value
                .as_str()
                .is_some_and(|s| values.split('|').any(|entry| entry == s))
        }),
    };
    if valid {
        Ok(())
    } else {
        Err(format!("invalid value for {ty}"))
    }
}

fn condition_fields(op: &str) -> Option<&'static [(&'static str, &'static str)]> {
    Some(match op {
        "any" => &[("any", "condition/32")],
        "level" => &[("min", "?u16"), ("max", "?u16")],
        "class" | "race" | "zone" => &[("in", "u16/64")],
        "nation" => &[("in", "u8/64")],
        "gm" => &[("min", "u8")],
        "item" => &[
            ("item", "u32"),
            ("min", "?u32"),
            ("max", "?u32"),
            ("areas", "?:carried|worn|bag"),
        ],
        "money" => &[("min", "?u64"), ("max", "?u64")],
        // specs/48 (Q-2079): one item with its count, or `items`, up to 8 `{ item, count }` taken together.
        "fits" => &[("item", "?u32"), ("count", "?count"), ("items", "?item_count/8")],
        "weight" => &[("free_min", "?u32"), ("free_max", "?u32")],
        // specs/48 (Q-2074): the empty places of the bag area.
        "free_places" => &[("min", "?u16"), ("max", "?u16")],
        "stat" => &[("stat", "symbol"), ("min", "?i64"), ("max", "?i64")],
        "skill_points" => &[("page", "u8"), ("min", "?u16"), ("max", "?u16")],
        "quest" => &[
            ("quest", "u32"),
            ("status", ":none|available|active|ready|done/5"),
            ("step_min", "?u8"),
            ("step_max", "?u8"),
        ],
        "completions" => &[("quest", "u32"), ("min", "?u32"), ("max", "?u32")],
        "var" | "world_var" => &[("name", "variable"), ("min", "?i64"), ("max", "?i64")],
        "random" => &[("from", "i64"), ("to", "i64"), ("lt", "i64")],
        "area" => &[("code", "u16")],
        "time" => &[
            ("hours", "?hour/=2"),
            ("weekdays", "?weekday/7"),
            ("dates", "?i64/=2"),
        ],
        "party" => &[
            ("member", "?bool"),
            ("leader", "?bool"),
            ("size_min", "?u8"),
            ("size_max", "?u8"),
        ],
        "npc" => &[("in", "u32/64")],
        "answer" => &[
            ("in", "?string64/64"),
            ("not_in", "?string64/64"),
            ("case", "?:exact|ignore"),
        ],
        "number" => &[("min", "?i64"), ("max", "?i64")],
        "rule" => &[("name", "rule"), ("args", "i64/8")],
        "never" | "always" => &[],
        _ => return None,
    })
}

fn action_fields(op: &str) -> Option<&'static [(&'static str, &'static str)]> {
    Some(match op {
        "say" => &[
            ("text", "text"),
            ("args", "?string64/8"),
            ("portrait", "?u32"),
            ("style", "?:talk|menu|popup|viewer|viewer_pick|story"),
            ("window", "?string32"),
            ("title", "?text"),
            ("close_after", "?u16"),
            ("sound", "?u32"),
            ("pages", "?text/7"),
        ],
        "menu" => &[
            ("text", "text"),
            ("args", "?string64/8"),
            ("portrait", "?u32"),
            ("style", "?:talk|menu|popup|viewer|viewer_pick|story"),
            ("window", "?string32"),
            ("title", "?text"),
            ("close_after", "?u16"),
            ("sound", "?u32"),
            ("pages", "?text/7"),
            ("choices", "choice/12"),
            ("quest", "?u32"),
            ("step", "?u8"),
        ],
        "prompt" => &[
            ("kind", ":number|text"),
            ("text", "text"),
            ("args", "?string64/8"),
            ("min", "?i64"),
            ("max", "?i64"),
            ("max_len", "?answer_len"),
            ("event", "u32"),
        ],
        "run" => &[("event", "u32")],
        "give_item" => &[
            ("item", "u32"),
            ("count", "?count"),
            ("state", "?u8"),
            ("showcase", "?bool"),
            ("announce", "?announcement"),
        ],
        // specs/48 (Q-2193): `whole_place` empties the first place holding the item; `for` takes
        // from the runner's party too.
        "take_item" => &[
            ("item", "u32"),
            ("count", "?count"),
            ("areas", "?:carried|worn|bag"),
            ("whole_place", "?bool"),
            ("for", "?:self|party|party_all"),
        ],
        // specs/48 (Q-2193): adds to the character's national points, floored at 0.
        "national_points" => &[("amount", "i32")],
        // specs/48 (Q-2213): sets the character's clan's tier (a `clan_tiers` id), optionally
        // leaving its alliance and clearing its cloak.
        "clan_tier" => &[
            ("tier", "u8"),
            ("leave_alliance", "?bool"),
            ("clear_cloak", "?bool"),
        ],
        "give_money" | "take_money" | "give_experience" => &[("amount", "u64")],
        "give_points" => &[("stat_points", "u16"), ("skill_points", "u16")],
        "quest_start" => &[("quest", "u32"), ("force", "?bool")],
        "quest_set" => &[
            ("quest", "u32"),
            ("status", ":none|available|active|ready|done"),
            ("step", "u8"),
        ],
        "quest_counter" => &[
            ("quest", "u32"),
            ("index", "index"),
            ("add", "?u32"),
            ("set", "?u32"),
        ],
        "quest_complete" => &[("quest", "u32"), ("pick", "?u8")],
        "quest_abandon" => &[("quest", "u32")],
        // specs/48 (Q-1933): starts the character's name-change ticket, with a held source item when given.
        "name_change" => &[("kind", ":character|clan"), ("item", "?u32")],
        // specs/48 (Q-2074): the skill or stat reset at price 0, without an NPC.
        "reset" => &[("kind", ":skills|stats")],
        "set_var" | "set_world_var" => &[("name", "variable"), ("value", "?i64"), ("add", "?i64")],
        "teleport" => &[
            ("zone", "?u16"),
            ("position", "?f32/=3"),
            ("heading", "?f32"),
            ("spread", "?distance"),
            ("warp", "?u32"),
            ("for", "?:self|party|clan"),
            ("for_zones", "?u16/64"),
        ],
        "open" => &[
            (
                "window",
                ":shop|repair|storage|service|menu|class_change|warp_list|quests|quest_map|fortune|preview|char_seal",
            ),
            ("arg", "u32"),
        ],
        "notice" => &[
            ("kind", "symbol"),
            ("text", "text"),
            ("args", "?string64/8"),
            ("to", "?:self|zone|nation|party|world"),
        ],
        "effect" => &[("event", "variable"), ("on", "?:self|npc")],
        "showcase" => &[
            ("item", "u32"),
            ("durability", "?u32"),
            ("text", "?text"),
            ("args", "?string64/8"),
            ("delay", "?delay"),
            ("announce", "?announcement"),
        ],
        "story_scene" => &[("scene", "u32"), ("to", "?:self|party|zone")],
        "action" => &[("action", "u16"), ("on", "?:self|npc")],
        "bind" => &[("bind", "u32")],
        // specs/4H ROM-012: sign up for an event room event, as `RoomEventJoin { event, join: true }`. The field is
        // `room_event`: an `event` field names a script event.
        "room_event_join" => &[("room_event", "u16")],
        "class_change" => &[("to", "u16")],
        "log" => &[("tag", "string32"), ("values", "i64/8")],
        "rule" => &[("name", "rule"), ("args", "?i64/8")],
        "stop" => &[],
        _ => return None,
    })
}
