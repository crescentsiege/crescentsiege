//! SET-040 profile settings overrides and window bindings.

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::layout::registry::WindowRegistry;
use toml::{Table, Value};

use crate::settings_schema::{Applies, Integer, Schema, Scope, Setting, SettingType, number};
use crate::{LoadError, Profile};

use super::controls::{self, Chord};
use super::front::{Check, Checked, parse_document, word};

pub use crate::settings_schema::register_profile;

pub const FILE: &str = "profile/ui/settings.toml";

#[derive(Debug, Clone, PartialEq)]
pub struct SettingsProfile {
    /// Effective setting definitions, after profile defaults, ranges and scope overrides.
    pub schema: Schema,
    /// Locked values take precedence over stored values and flags.
    pub locked: BTreeMap<String, Value>,
    /// Validated settings-window and other profile data. An absent file gives an empty document.
    pub document: Table,
}

pub fn parse(
    bytes: &[u8],
    profile: &Profile,
    windows: &WindowRegistry,
) -> Result<SettingsProfile, LoadError> {
    parse_document(FILE, bytes)
        .and_then(|doc| from_document(doc, profile, windows, profile.front_data().bindings.as_deref()))
        .map_err(|problem| LoadError {
            problems: vec![*problem],
        })
}

pub(crate) fn from_document(
    document: Table,
    profile: &Profile,
    windows: &WindowRegistry,
    bindings: Option<&[controls::Binding]>,
) -> Checked<SettingsProfile> {
    let root = Check::root(FILE);
    root.fields(
        &document,
        &[
            "defaults",
            "ranges",
            "locked",
            "session",
            "custom",
            "resolution_filter",
            "display_confirm_time",
            "reserved_chords",
            "binding_columns",
            "exit_menu_options",
            "messages",
            "window",
        ],
    )?;
    let mut schema = crate::settings_schema::schema_with_bindings(profile, bindings);
    if let Some(custom) = document.get("custom") {
        let at = root.at("custom");
        for (index, value) in at.array(custom, 0, 64)?.iter().enumerate() {
            let at = at.at(index);
            let row = custom_setting(&at, value)?;
            at.at("key")
                .require(!schema.contains_key(&row.key), "duplicate custom setting")?;
            schema.insert(row.key.clone(), row);
        }
    }

    let defaults = setting_map(&root, &document, "defaults", &schema)?;
    for (key, value) in &defaults {
        let at = root.at("defaults").at(key);
        let row = schema.get_mut(key).ok_or_else(|| at.error("unknown setting"))?;
        check_value(&at, row, value, windows)?;
        row.default = Some((*value).clone());
    }
    for (key, value) in setting_map(&root, &document, "ranges", &schema)? {
        let at = root.at("ranges").at(&key);
        let row = schema.get_mut(&key).ok_or_else(|| at.error("unknown setting"))?;
        row.ty = narrowed(&at, &row.ty, value)?;
        at.require(
            row.default
                .as_ref()
                .is_some_and(|default| row.ty.accepts(default)),
            "range excludes the setting default",
        )?;
    }
    let mut locked = BTreeMap::new();
    for (key, value) in setting_map(&root, &document, "locked", &schema)? {
        let at = root.at("locked").at(&key);
        let row = setting(&at, &schema, &key)?;
        check_value(&at, row, value, windows)?;
        if let Some(default) = defaults.get(&key) {
            at.require(
                values_equal(default, value),
                "lock contradicts the profile default",
            )?;
        }
        locked.insert(key, value.clone());
    }
    if let Some(session) = document.get("session") {
        let at = root.at("session");
        let mut seen = BTreeSet::new();
        for (i, value) in at.array(session, 0, 128)?.iter().enumerate() {
            let at = at.at(i);
            let key = at.string(value)?;
            setting(&at, &schema, key)?;
            at.require(seen.insert(key), "duplicate session key")?;
            if let Some(row) = schema.get_mut(key) {
                row.scope = Scope::Session;
            }
        }
    }

    validate_ui(&root, &document, &schema, windows)?;
    Ok(SettingsProfile {
        schema,
        locked,
        document,
    })
}

fn values_equal(a: &Value, b: &Value) -> bool {
    a == b || number(a).zip(number(b)).is_some_and(|(a, b)| a == b)
}

fn setting<'s>(at: &Check<'_>, schema: &'s Schema, key: &str) -> Checked<&'s Setting> {
    let row = schema
        .get(key)
        .ok_or_else(|| at.error(format!("unknown setting {key:?}")))?;
    at.require(
        !row.remembered,
        "remembered state cannot appear in the settings profile",
    )?;
    Ok(row)
}

fn setting_map<'a>(
    root: &Check<'_>,
    doc: &'a Table,
    name: &str,
    schema: &Schema,
) -> Checked<BTreeMap<String, &'a Value>> {
    fn walk<'a>(
        at: &Check<'_>,
        prefix: &str,
        doc: &'a Table,
        schema: &Schema,
        out: &mut BTreeMap<String, &'a Value>,
    ) -> Checked<()> {
        for (key, value) in doc {
            let name = format!("{prefix}{key}");
            if schema.contains_key(&name) {
                setting(&at.at(&name), schema, &name)?;
                at.at(&name)
                    .require(out.insert(name.clone(), value).is_none(), "duplicate setting key")?;
            } else if schema
                .keys()
                .any(|key| key.strip_prefix(&name).is_some_and(|rest| rest.starts_with('.')))
            {
                walk(at, &format!("{name}."), at.at(&name).table(value)?, schema, out)?;
            } else {
                return Err(at.at(&name).error("unknown setting"));
            }
        }
        Ok(())
    }
    let at = root.at(name);
    let mut out = BTreeMap::new();
    if let Some(value) = doc.get(name) {
        walk(&at, "", at.table(value)?, schema, &mut out)?;
    }
    Ok(out)
}

fn narrowed(at: &Check<'_>, ty: &SettingType, value: &Value) -> Checked<SettingType> {
    match ty {
        SettingType::Int {
            repr,
            min,
            max,
            or_zero,
        } => {
            let [a, b] = at.array(value, 2, 2)? else {
                return Err(at.error("expected a pair"));
            };
            let (a, b) = (
                at.at(0).int(a, if *or_zero { 0 } else { *min }, *max)?,
                at.at(1).int(b, if *or_zero { 0 } else { *min }, *max)?,
            );
            at.require(
                a <= b && (a >= *min || a == 0) && (b >= *min || b == 0),
                "range is not a subset of the setting range",
            )?;
            if b == 0 && *or_zero {
                return Ok(SettingType::Int {
                    repr: *repr,
                    min: 0,
                    max: 0,
                    or_zero: false,
                });
            }
            Ok(SettingType::Int {
                repr: *repr,
                min: a.max(*min),
                max: b,
                or_zero: *or_zero && a == 0,
            })
        }
        SettingType::Float { min, max, step, auto } => {
            let [a, b] = at.array(value, 2, 2)? else {
                return Err(at.error("expected a pair"));
            };
            let (a, b) = (at.at(0).number(a, *min, *max)?, at.at(1).number(b, *min, *max)?);
            at.require(
                a <= b && ty.accepts(&Value::Float(a)) && ty.accepts(&Value::Float(b)),
                "narrowed endpoints must be ordered values on the setting step",
            )?;
            Ok(SettingType::Float {
                min: a,
                max: b,
                step: *step,
                auto: *auto,
            })
        }
        SettingType::Enum(values) => {
            let mut names = Vec::new();
            for (i, value) in at.array(value, 1, values.len())?.iter().enumerate() {
                let name = at.at(i).string(value)?;
                at.at(i).require(
                    values.iter().any(|v| v == name) && !names.iter().any(|v| v == name),
                    "unknown or duplicate enum value",
                )?;
                names.push(name.to_owned());
            }
            Ok(SettingType::Enum(names))
        }
        _ => Err(at.error("only numeric ranges and enum choices can be narrowed")),
    }
}

fn custom_setting(at: &Check<'_>, value: &Value) -> Checked<Setting> {
    let row = at.table(value)?;
    let key = at.named(row, "key")?;
    at.at("key").require(
        key.strip_prefix("custom.")
            .is_some_and(|name| name.len() <= 48 && word(name)),
        "expected custom.<name> with at most 48 lowercase letters, digits or underscores in the name",
    )?;
    let kind = at.named(row, "type")?;
    let mut fields = vec!["key", "type", "default", "scope"];
    let range = || at.at("range").array(at.get(row, "range")?, 2, 2);
    let ty = match kind {
        "bool" => SettingType::Bool,
        "int" => {
            fields.push("range");
            let key = at.at("range");
            let [min, max] = range()? else {
                return Err(key.error("expected a pair"));
            };
            let bounds = |value, index| key.at(index).int(value, i64::from(i32::MIN), i64::from(i32::MAX));
            let (min, max) = (bounds(min, 0)?, bounds(max, 1)?);
            key.require(min <= max, "minimum is greater than maximum")?;
            SettingType::Int {
                repr: Integer::I32,
                min,
                max,
                or_zero: false,
            }
        }
        "f32" => {
            fields.extend(["range", "step"]);
            let limit = f64::from(f32::MAX);
            let [min, max] = range()? else {
                return Err(at.at("range").error("expected a pair"));
            };
            let min = at.at("range").at(0).number(min, -limit, limit)?;
            let max = at.at("range").at(1).number(max, -limit, limit)?;
            let step = at
                .at("step")
                .number(at.get(row, "step")?, f64::from(f32::from_bits(1)), limit)?;
            at.at("range")
                .require(min <= max, "minimum is greater than maximum")?;
            SettingType::Float {
                min,
                max,
                step,
                auto: false,
            }
        }
        "enum" => {
            fields.push("values");
            let key = at.at("values");
            let mut names = Vec::new();
            for (i, item) in key.array(at.get(row, "values")?, 1, 16)?.iter().enumerate() {
                let name = key.at(i).string(item)?;
                key.at(i).require(
                    name.len() <= 32 && word(name) && !names.iter().any(|v| v == name),
                    "invalid or duplicate enum name",
                )?;
                names.push(name.to_owned());
            }
            SettingType::Enum(names)
        }
        _ => return Err(at.at("type").error("expected bool, int, f32 or enum")),
    };
    at.fields(row, &fields)?;
    let scope = Scope::parse(at.named(row, "scope")?).ok_or_else(|| at.at("scope").error("invalid scope"))?;
    let default = at.get(row, "default")?;
    at.at("default").require(
        ty.accepts(default),
        "default does not fit the custom setting type, range or step",
    )?;
    Ok(Setting::new(
        key,
        ty,
        Some(default.clone()),
        scope,
        Applies::Frame,
    ))
}

fn check_value(at: &Check<'_>, setting: &Setting, value: &Value, windows: &WindowRegistry) -> Checked<()> {
    at.require(
        setting.ty.accepts(value),
        &format!("invalid value for {}", setting.key),
    )?;
    if setting.ty == SettingType::Bindings
        && let Some(bindings) = value.as_table()
    {
        for action in bindings.keys() {
            check_action(&at.at(action), action, windows)?;
        }
    }
    Ok(())
}

fn check_action(at: &Check<'_>, action: &str, windows: &WindowRegistry) -> Checked<()> {
    at.require(controls::action(action).is_some(), "unknown action")?;
    if let Some(window) = controls::action_window(action) {
        at.require(windows.contains_key(window), "unknown window in action")?;
    }
    Ok(())
}

/// One SET-064 message role, named without its `settings.` prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageRole {
    pub name: &'static str,
    /// An optional line prints nothing when its string is undefined (HUD-003).
    pub optional: bool,
}

const fn role(name: &'static str, optional: bool) -> MessageRole {
    MessageRole { name, optional }
}

/// SET-064's message roles.
pub const MESSAGE_ROLES: &[MessageRole] = &[
    role("display_confirm", false),
    role("display_failed", false),
    role("display_recovered", false),
    role("restart_needed", false),
    role("unsaved", false),
    role("binding_conflict", false),
    role("binding_reserved", false),
    role("file_reset", false),
    role("crash_found", false),
    role("save_failed", true),
    role("screenshot_saved", true),
    role("screenshot_failed", true),
];

/// SET-040: the string ID a settings message role shows. `messages` may name the role with or without its
/// `settings.` prefix; an unmapped role uses `settings.<role>`.
pub fn message_id(profile: &Profile, role: &str) -> String {
    let full = format!("settings.{}", role.strip_prefix("settings.").unwrap_or(role));
    profile
        .settings()
        .and_then(|settings| settings.document.get("messages"))
        .and_then(Value::as_table)
        .and_then(|messages| {
            messages
                .get(&full)
                .or_else(|| messages.get(&full["settings.".len()..]))
        })
        .and_then(Value::as_str)
        .map_or(full, str::to_owned)
}

fn validate_ui(root: &Check<'_>, doc: &Table, schema: &Schema, windows: &WindowRegistry) -> Checked<()> {
    if let Some(value) = doc.get("resolution_filter") {
        let at = root.at("resolution_filter");
        let filter = at.table(value)?;
        at.fields(filter, &["width", "height", "aspect"])?;
        for (key, value) in filter {
            let at = at.at(key);
            if key == "aspect" {
                let [min, max] = at.vector::<2>(value, f64::MIN_POSITIVE, f64::from(f32::MAX))?;
                at.require(min <= max, "minimum is greater than maximum")?;
            } else {
                let [min, max] = at.array(value, 2, 2)? else {
                    return Err(at.error("expected a pair"));
                };
                at.require(
                    at.at(0).int(min, 640, 16384)? <= at.at(1).int(max, 640, 16384)?,
                    "minimum is greater than maximum",
                )?;
            }
        }
    }
    if let Some(value) = doc.get("display_confirm_time") {
        root.at("display_confirm_time").number(value, 0.0, 60.0)?;
    }
    if let Some(value) = doc.get("binding_columns") {
        root.at("binding_columns").int(value, 1, 4)?;
    }
    if let Some(value) = doc.get("exit_menu_options") {
        root.at("exit_menu_options").path(value)?;
    }
    if let Some(value) = doc.get("reserved_chords") {
        let at = root.at("reserved_chords");
        let mut seen = BTreeSet::new();
        for (i, value) in at.array(value, 0, 32)?.iter().enumerate() {
            let at = at.at(i);
            let chord = Chord::parse(at.string(value)?).map_err(|error| at.error(error))?;
            at.require(seen.insert(chord), "duplicate reserved chord")?;
        }
    }
    if let Some(value) = doc.get("messages") {
        let at = root.at("messages");
        let mut seen = BTreeSet::new();
        for (role, value) in at.table(value)? {
            let key = role.strip_prefix("settings.").unwrap_or(role);
            at.at(role).require(
                MESSAGE_ROLES.iter().any(|known| known.name == key) && seen.insert(key),
                "unknown or repeated settings message role",
            )?;
            at.at(role).text(value)?;
        }
    }
    if let Some(value) = doc.get("window") {
        let at = root.at("window");
        let mut openings = BTreeSet::new();
        for (i, value) in at.array(value, 0, 4)?.iter().enumerate() {
            validate_window(&at.at(i), value, schema, windows, &mut openings)?;
        }
    }
    Ok(())
}

fn validate_window<'a>(
    at: &Check<'_>,
    value: &'a Value,
    schema: &Schema,
    windows: &WindowRegistry,
    openings: &mut BTreeSet<&'a str>,
) -> Checked<()> {
    let row = at.table(value)?;
    at.fields(
        row,
        &[
            "name",
            "root",
            "tab",
            "hide",
            "open_on",
            "pages",
            "controls",
            "commands",
            "on_close",
            "on_close_by",
            "on_page_change",
            "reopen",
            "stats_line",
        ],
    )?;
    at.at("name").window(at.get(row, "name")?, windows)?;
    for key in ["root", "tab"] {
        if let Some(value) = row.get(key) {
            at.at(key).path(value)?;
        }
    }
    if let Some(value) = row.get("hide") {
        let at = at.at("hide");
        for (index, value) in at
            .array(value, 0, crate::MAX_LIST_ITEMS as usize)?
            .iter()
            .enumerate()
        {
            at.at(index).path(value)?;
        }
    }
    if let Some(value) = row.get("open_on") {
        let at = at.at("open_on");
        for (index, value) in at.array(value, 0, 2)?.iter().enumerate() {
            let at = at.at(index);
            at.one_of(value, &["options", "exit_menu"])?;
            at.require(
                openings.insert(at.string(value)?),
                "two entries claim the same opening",
            )?;
        }
    }
    let close = &["apply", "discard", "ask"];
    if let Some(value) = row.get("on_close") {
        at.at("on_close").one_of(value, close)?;
    }
    if let Some(value) = row.get("on_close_by") {
        let at = at.at("on_close_by");
        let rules = at.table(value)?;
        at.fields(rules, &["toggle"])?;
        if let Some(value) = rules.get("toggle") {
            at.at("toggle").one_of(value, close)?;
        }
    }
    if let Some(value) = row.get("on_page_change") {
        at.at("on_page_change").one_of(value, &["keep", "apply"])?;
    }
    if let Some(value) = row.get("reopen") {
        at.at("reopen").one_of(value, &["first", "last"])?;
    }
    if let Some(value) = row.get("stats_line") {
        let at = at.at("stats_line");
        let stats = at.table(value)?;
        at.fields(stats, &["control", "text", "interval"])?;
        at.at("control").path(at.get(stats, "control")?)?;
        at.at("text").text(at.get(stats, "text")?)?;
        if let Some(interval) = stats.get("interval") {
            at.at("interval").number(interval, 0.1, 10.0)?;
        }
    }

    let mut pages = BTreeSet::new();
    let mut tree_entries = BTreeSet::new();
    let mut page_template = None;
    if let Some(value) = row.get("pages") {
        let at = at.at("pages");
        for (index, page) in at.array(value, 0, 16)?.iter().enumerate() {
            let at = at.at(index);
            let id = validate_page(&at, page, schema, &mut tree_entries, &mut page_template)?;
            at.at("id").require(pages.insert(id), "duplicate page ID")?;
        }
    }
    if let Some(value) = row.get("controls") {
        let at = at.at("controls");
        for (index, control) in at.array(value, 0, 256)?.iter().enumerate() {
            validate_control(&at.at(index), control, schema, windows)?;
        }
    }
    if let Some(value) = row.get("commands") {
        let at = at.at("commands");
        for (index, command) in at
            .array(value, 0, crate::MAX_LIST_ITEMS as usize)?
            .iter()
            .enumerate()
        {
            let at = at.at(index);
            let row = at.table(command)?;
            at.fields(row, &["control", "command"])?;
            at.at("control").path(at.get(row, "control")?)?;
            let command = at.named(row, "command")?;
            at.at("command").require(
                [
                    "apply",
                    "ok",
                    "cancel",
                    "close",
                    "defaults_page",
                    "defaults_all",
                    "reset_bindings",
                    "open_logs",
                    "open_screenshots",
                    "write_diagnostics",
                    "clear_glyphs",
                ]
                .contains(&command)
                    || command.strip_prefix("page:").is_some_and(|id| pages.contains(id)),
                "unknown command or page",
            )?;
        }
    }
    Ok(())
}

fn validate_page<'a>(
    at: &Check<'_>,
    page: &'a Value,
    schema: &Schema,
    tree_entries: &mut BTreeSet<(&'a str, i64)>,
    page_template: &mut Option<String>,
) -> Checked<&'a str> {
    let row = at.table(page)?;
    at.fields(row, &["id", "group", "selector", "title", "generate"])?;
    let id = at.named(row, "id")?;
    at.at("id").require(word(id), "invalid page ID")?;
    at.at("group").path(at.get(row, "group")?)?;
    if let Some(title) = row.get("title") {
        at.at("title").text(title)?;
    }
    if let Some(value) = row.get("selector") {
        let selector = at.at("selector");
        let spec = selector.table(value)?;
        if let Some(button) = spec.get("button") {
            selector.fields(spec, &["button"])?;
            selector.at("button").path(button)?;
        } else if let Some(template) = spec.get("template") {
            selector.fields(spec, &["template", "origin", "step", "entry", "mark"])?;
            let field = selector.at("template");
            field.path(template)?;
            let path = field.string(template)?.to_lowercase();
            field.require(!path.is_empty(), "expected a template button path")?;
            let shared = page_template.get_or_insert_with(|| path.clone());
            field.require(*shared == path, "template selectors must share one template")?;
            for key in ["origin", "step"] {
                let at = selector.at(key);
                for (index, n) in at.array(selector.get(spec, key)?, 2, 2)?.iter().enumerate() {
                    at.at(index).int(n, i64::from(i32::MIN), i64::from(i32::MAX))?;
                }
            }
            selector.at("entry").int(selector.get(spec, "entry")?, 0, 15)?;
            if let Some(mark) = spec.get("mark") {
                selector.at("mark").one_of(mark, &["current", "chosen"])?;
            }
            at.at("title").text(at.get(row, "title")?)?;
        } else {
            selector.fields(spec, &["tree", "entry"])?;
            let tree = selector.named(spec, "tree")?;
            selector.at("tree").path(selector.get(spec, "tree")?)?;
            let entry = selector.at("entry").int(selector.get(spec, "entry")?, 0, 15)?;
            selector
                .at("entry")
                .require(tree_entries.insert((tree, entry)), "duplicate tree entry")?;
            at.at("title").text(at.get(row, "title")?)?;
        }
    }
    if let Some(value) = row.get("generate") {
        let at = at.at("generate");
        let generated = at.table(value)?;
        at.fields(generated, &["rows", "template", "area", "scroll", "row_height"])?;
        for path in ["template", "area", "scroll"] {
            at.at(path).path(at.get(generated, path)?)?;
        }
        at.at("row_height")
            .int(at.get(generated, "row_height")?, 8, 256)?;
        let rows = at.at("rows");
        for (index, value) in rows.array(at.get(generated, "rows")?, 0, 256)?.iter().enumerate() {
            let at = rows.at(index);
            if let Some(key) = value.as_str() {
                if key != "bindings" {
                    setting(&at, schema, key)?;
                }
            } else {
                let header = at.table(value)?;
                at.fields(header, &["header"])?;
                at.at("header").text(at.get(header, "header")?)?;
            }
        }
    }
    Ok(id)
}

fn validate_control(at: &Check<'_>, value: &Value, schema: &Schema, windows: &WindowRegistry) -> Checked<()> {
    let row = at.table(value)?;
    let def = setting(&at.at("setting"), schema, at.named(row, "setting")?)?;
    let kind = at.named(row, "kind")?;
    let mut fields = vec!["kind", "setting", "immediate", "enable_if", "click_sets"];
    if kind != "stepper" {
        fields.push("control");
        at.at("control").path(at.get(row, "control")?)?;
    }
    let integer = matches!(def.ty, SettingType::Int { .. });
    let numeric = integer || matches!(def.ty, SettingType::Float { .. });
    let enumerated = matches!(def.ty, SettingType::Enum(_));
    let fits = |key: &str| -> Checked<()> { check_value(&at.at(key), def, at.get(row, key)?, windows) };
    match kind {
        "toggle" => {
            fields.extend(["on", "off"]);
            at.at("kind").require(
                def.ty == SettingType::Bool || enumerated,
                "toggle requires a bool or enum",
            )?;
            for key in ["on", "off"] {
                if enumerated || row.contains_key(key) {
                    fits(key)?;
                }
            }
        }
        "radio" => {
            fields.push("value");
            fits("value")?;
        }
        "slider" => {
            fields.extend(["positions", "offset", "scale", "max_none"]);
            at.at("kind")
                .require(numeric || enumerated, "slider requires a number or enum")?;
            optional_bool(at, row, "max_none")?;
            // Q-2459: the last position stands for 0, so only a setting whose 0 means none (an integer range that
            // also takes 0) may have it.
            if row.get("max_none").and_then(Value::as_bool) == Some(true) {
                at.at("max_none").require(
                    matches!(def.ty, SettingType::Int { or_zero: true, .. }),
                    "max_none requires a setting whose 0 means none",
                )?;
            }
            if let Some(value) = row.get("positions") {
                let [min, max] =
                    at.at("positions")
                        .vector::<2>(value, f64::from(i32::MIN), f64::from(i32::MAX))?;
                at.at("positions")
                    .require(min <= max, "minimum is greater than maximum")?;
            }
            for key in ["offset", "scale"] {
                if let Some(value) = row.get(key) {
                    let n = at
                        .at(key)
                        .number(value, -f64::from(f32::MAX), f64::from(f32::MAX))?;
                    at.at(key)
                        .require(key != "scale" || n != 0.0, "slider scale cannot be zero")?;
                }
            }
        }
        "stepper" | "list" => {
            fields.extend(["values", "format"]);
            at.at("kind").require(
                numeric
                    || enumerated
                    || matches!(
                        def.key.as_str(),
                        "video.resolution" | "video.monitor" | "interface.language"
                    ),
                "setting has no list of offered values",
            )?;
            if kind == "stepper" {
                fields.extend(["prev", "next", "label", "wrap"]);
                for key in ["prev", "next"] {
                    at.at(key).path(at.get(row, key)?)?;
                }
                if let Some(value) = row.get("label") {
                    at.at("label").path(value)?;
                }
                optional_bool(at, row, "wrap")?;
            }
            if let Some(value) = row.get("values") {
                let at = at.at("values");
                for (i, value) in at
                    .array(value, 1, crate::MAX_LIST_ITEMS as usize)?
                    .iter()
                    .enumerate()
                {
                    check_value(&at.at(i), def, value, windows)?;
                }
            }
            optional_text(at, row, "format")?;
        }
        "number" => {
            fields.push("commit");
            at.at("kind")
                .require(integer, "number requires an integer setting")?;
            if let Some(value) = row.get("commit") {
                at.at("commit").path(value)?;
            }
        }
        "value" => {
            fields.push("format");
            optional_text(at, row, "format")?;
        }
        "binding" => {
            fields.extend(["action", "slot"]);
            at.at("kind")
                .require(def.ty == SettingType::Bindings, "binding requires input.bindings")?;
            let action = at.named(row, "action")?;
            check_action(&at.at("action"), action, windows)?;
            at.at("action")
                .require(action != "escape", "escape cannot be rebound")?;
            at.at("slot").int(at.get(row, "slot")?, 0, 3)?;
        }
        _ => return Err(at.at("kind").error("unknown settings control kind")),
    }
    at.fields(row, &fields)?;
    optional_bool(at, row, "immediate")?;
    if let Some(value) = row.get("enable_if") {
        setting_value_pair(&at.at("enable_if"), value, "equals", schema, windows)?;
    }
    if let Some(value) = row.get("click_sets") {
        let at = at.at("click_sets");
        for (i, value) in at
            .array(value, 0, crate::MAX_LIST_ITEMS as usize)?
            .iter()
            .enumerate()
        {
            setting_value_pair(&at.at(i), value, "value", schema, windows)?;
        }
    }
    Ok(())
}

fn optional_bool(at: &Check<'_>, row: &Table, key: &str) -> Checked<()> {
    at.at(key)
        .require(row.get(key).is_none_or(Value::is_bool), "expected a bool")
}

fn optional_text(at: &Check<'_>, row: &Table, key: &str) -> Checked<()> {
    if let Some(value) = row.get(key) {
        at.at(key).text(value)?;
    }
    Ok(())
}

fn setting_value_pair(
    at: &Check<'_>,
    value: &Value,
    key: &str,
    schema: &Schema,
    windows: &WindowRegistry,
) -> Checked<()> {
    let row = at.table(value)?;
    at.fields(row, &["setting", key])?;
    let def = setting(&at.at("setting"), schema, at.named(row, "setting")?)?;
    check_value(&at.at(key), def, at.get(row, key)?, windows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MANIFEST_ID, MemorySource, engine};

    fn load(doc: &str) -> Result<Profile, LoadError> {
        let source = MemorySource::new()
            .with(MANIFEST_ID, "name='test'\nversion='1.0.0'\nprofile_api='3.0'")
            .with("profile/ui/windows.toml", "[demo]")
            .with(FILE, doc);
        Profile::load(
            &source,
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
    }

    #[test]
    fn t_set_05_valid_overrides_and_unresolved_control_paths() {
        let profile = load(
            r#"
session = ["interface.names", "custom.autoplay"]
reserved_chords = ["Ctrl+Shift+KeyK"]
resolution_filter = { width = [1024, 16384], aspect = [1.0, 3.0] }
[[custom]]
key = "custom.autoplay"
type = "bool"
default = true
scope = "account"
[defaults]
"effects.primitive_limit" = 2000
[ranges]
effects.primitive_limit = [1000, 2000]
[locked]
interface.damage_numbers = false
[[window]]
name = "demo"
root = "missing/root"
open_on = ["exit_menu"]
pages = [{ id = "general", group = "missing/general", selector = { button = "missing/tab" } }]
controls = [{ kind = "toggle", setting = "custom.autoplay", control = "missing/toggle" }]
commands = [{ command = "page:general", control = "missing/button" }]
"#,
        )
        .unwrap();
        let settings = profile.settings().unwrap();
        let custom = &settings.schema["custom.autoplay"];
        assert_eq!(custom.default, Some(Value::Boolean(true)));
        assert_eq!(custom.scope, Scope::Session);
        assert_eq!(settings.schema["interface.names"].scope, Scope::Session);
        assert_eq!(
            settings.locked.get("interface.damage_numbers"),
            Some(&Value::Boolean(false))
        );
        let limit = &settings.schema["effects.primitive_limit"];
        assert_eq!(limit.default, Some(Value::Integer(2000)));
        assert!(!limit.ty.accepts(&Value::Integer(999)));
        assert!(limit.ty.accepts(&Value::Integer(1000)));
    }

    // SET-053 (Q-2459): `max_none` is an optional bool on a `slider`, for a setting whose 0 means none.
    #[test]
    fn set_053_slider_max_none_is_an_optional_bool() {
        for binding in [
            "{ control = 'x', kind = 'slider', setting = 'video.frame_cap', positions = [30, 120], max_none = true }",
            "{ control = 'x', kind = 'slider', setting = 'video.frame_cap', positions = [30, 120], max_none = false }",
            "{ control = 'x', kind = 'slider', setting = 'video.frame_cap', positions = [30, 120] }",
            "{ control = 'x', kind = 'slider', setting = 'ui.scale', max_none = false }",
        ] {
            let doc = format!("[[window]]\nname = 'demo'\ncontrols = [{binding}]");
            load(&doc).map_err(|error| format!("{binding}: {error}")).unwrap();
        }
    }

    #[test]
    fn t_set_05_refusals_name_file_and_key() {
        for (doc, key) in [
            ("[defaults]\nvideo.bogus = 1", "defaults.video.bogus"),
            ("[defaults]\nvideo.brightness = 1.01", "defaults.video.brightness"),
            (
                "[ranges]\nvideo.brightness = [1.5,2.0]",
                "ranges.video.brightness",
            ),
            (
                "[defaults]\nvideo.vsync = true\n[locked]\nvideo.vsync = false",
                "locked.video.vsync",
            ),
            ("session = ['state.camera_view']", "session.0"),
            ("[[window]]\nname='missing'", "window.0.name"),
            (
                "[[window]]\nname='demo'\ncommands=[{control='x',command='page:nope'}]",
                "window.0.commands.0.command",
            ),
            (
                "[[window]]\nname='demo'\ncontrols=[{control='x',kind='toggle',setting='video.frame_cap'}]",
                "window.0.controls.0.kind",
            ),
            (
                "[[window]]\nname='demo'\npages=[{id='sample',group='x',selector={tree='t',entry=16}}]",
                "window.0.pages.0.selector.entry",
            ),
            (
                "[[custom]]\nkey='custom.bad-name'\ntype='bool'\ndefault=true\nscope='realm'",
                "custom.0.key",
            ),
            (
                "[[custom]]\nkey='custom.width'\ntype='f32'\nrange=[1,3]\nstep=0\ndefault=2\nscope='realm'",
                "custom.0.step",
            ),
            ("reserved_chords=['CapsLock+KeyC']", "reserved_chords.0"),
            (
                "[[window]]\nname='demo'\ncontrols=[{control='x',kind='slider',setting='video.frame_cap',max_none=1}]",
                "window.0.controls.0.max_none",
            ),
            (
                "[[window]]\nname='demo'\ncontrols=[{control='x',kind='slider',setting='ui.scale',max_none=true}]",
                "window.0.controls.0.max_none",
            ),
            (
                "[[window]]\nname='demo'\ncontrols=[{control='x',kind='slider',setting='interface.buffs_per_row',max_none=true}]",
                "window.0.controls.0.max_none",
            ),
            (
                "[[window]]\nname='demo'\ncontrols=[{control='x',kind='toggle',setting='video.vsync',max_none=true}]",
                "window.0.controls.0.max_none",
            ),
        ] {
            let error = load(doc).unwrap_err();
            assert_eq!(error.problems[0].file, FILE);
            assert_eq!(error.problems[0].key.as_deref(), Some(key), "{error}");
        }
    }
}
