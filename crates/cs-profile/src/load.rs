//! The profile loader (ARCH-040, ARCH-041, ARCH-043, TBL-010 to TBL-012) and the loaded [`Profile`].

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use cs_formats::table::{Schema, ids};

use crate::engine::c6::profile as c6;
use crate::engine::{controls, entities, environment, front, hud, items_ui, server, settings, skills_ui};
use crate::error::{LoadError, Problem, ProblemKind};
use crate::manifest::{MANIFEST_ID, Manifest};
use crate::rules::{self, ReadRuleExports};
use crate::schema::{ProfileSchema, is_valid_segment};
use crate::source::{ProfileSource, SourceError};
use crate::tables::{
    EffectiveTables, EngineTables, TABLE_SCHEMA_PREFIX, TABLE_SCHEMA_SUFFIX, TableSchemaError, schema_file_id,
};
use crate::value::{ProfileValue, toml_kind};
use crate::warnings::LoadWarning;

/// Largest manifest, value file, table schema file or rule chunk, in bytes.
pub const MAX_FILE_BYTES: usize = 1024 * 1024;
/// Asset-ID prefix of everything in a profile (PKG-033).
pub const PROFILE_PREFIX: &str = "profile/";
/// Asset-ID prefix of the rule-script folder (ARCH-050 to ARCH-055).
pub const RULES_PREFIX: &str = "profile/rules/";

/// Where a resolved value comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// The schema's neutral default.
    Default,
    /// A profile value file, by asset ID.
    File(String),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Resolved {
    value: ProfileValue,
    origin: Origin,
}

/// A loaded profile: every schema entry resolved to the profile's value or the default, and the effective
/// table schemas.
#[derive(Debug, Clone)]
pub struct Profile {
    manifest: Option<Manifest>,
    values: BTreeMap<String, Resolved>,
    tables: EffectiveTables,
    documents: BTreeMap<String, toml::Table>,
    front_data: front::LoadedData,
    item_conditions: items_ui::Conditions,
    animation_bindings: Vec<entities::AnimationBinding>,
    rule_bindings: BTreeMap<String, String>,
    world_weather: Option<cs_formats::zone_server::Weather>,
    warnings: Vec<LoadWarning>,
}

impl Profile {
    /// A profile with every entry at its neutral default and the engine tables unchanged: what the engine
    /// runs with when no package carries a profile (ARCH-041).
    #[must_use]
    pub fn defaults(schema: &ProfileSchema, tables: &EngineTables) -> Profile {
        let mut profile = Profile {
            manifest: None,
            values: defaults(schema),
            tables: EffectiveTables::engine_only(tables),
            documents: BTreeMap::new(),
            front_data: front::LoadedData::default(),
            item_conditions: items_ui::Conditions::default(),
            animation_bindings: Vec::new(),
            rule_bindings: BTreeMap::new(),
            world_weather: None,
            warnings: Vec::new(),
        };
        if profile.get("iwn.icon_uv").is_some() {
            profile.item_conditions = items_ui::defaults(&profile);
        }
        profile
    }

    /// The optional server-wide ZON-101 weather configuration (NQS-112).
    #[must_use]
    pub fn world_weather(&self) -> Option<&cs_formats::zone_server::Weather> {
        self.world_weather.as_ref()
    }

    /// Loads and checks a profile without a rule sandbox. Rule assets in API 1.1 require
    /// [`Self::load_with_rule_exports`]. API 1.0 reserved the rule directory.
    ///
    /// The manifest is read first; a missing or invalid manifest, or one targeting a profile API this engine
    /// does not load (ARCH-043), stops loading. Otherwise every problem in every file is collected. Entries
    /// the profile does not set get their defaults (ARCH-041).
    ///
    /// # Errors
    /// Every problem found, each naming the file and, where there is one, the key (ARCH-040).
    pub fn load(
        source: &dyn ProfileSource,
        schema: &ProfileSchema,
        tables: &EngineTables,
    ) -> Result<Profile, LoadError> {
        Self::load_inner(source, schema, tables, None)
    }

    /// Loads a profile and validates the rule exports produced by its sandbox (ARCH-055).
    ///
    /// The callback runs each Luau chunk once, checks that its result is a table of functions and
    /// returns their names. It receives the resolved profile, asset ID and source bytes. Keep any
    /// functions retained by the callback only if the whole load succeeds.
    ///
    /// # Errors
    /// As in [`Self::load`], plus chunk, unknown rule and duplicate binding errors.
    pub fn load_with_rule_exports(
        source: &dyn ProfileSource,
        schema: &ProfileSchema,
        tables: &EngineTables,
        mut read: impl FnMut(&Profile, &str, &[u8]) -> Result<Vec<String>, String>,
    ) -> Result<Profile, LoadError> {
        Self::load_inner(source, schema, tables, Some(&mut read))
    }

    fn load_inner(
        source: &dyn ProfileSource,
        schema: &ProfileSchema,
        tables: &EngineTables,
        read_rule_exports: Option<&mut ReadRuleExports<'_>>,
    ) -> Result<Profile, LoadError> {
        let fail = |problems: Vec<Problem>| LoadError { problems };
        let manifest_bytes = source.read(MANIFEST_ID, MAX_FILE_BYTES).map_err(|e| {
            let kind = match e {
                SourceError::NotFound(_) => ProblemKind::MissingFile(
                    "a profile must have a manifest `profile/profile.toml`".to_owned(),
                ),
                other => ProblemKind::Source(other),
            };
            fail(vec![Problem::file(MANIFEST_ID, kind)])
        })?;
        let manifest = Manifest::parse(&manifest_bytes).map_err(fail)?;

        let mut problems = Vec::new();
        let files = match source.list(PROFILE_PREFIX) {
            Ok(f) => f,
            Err(e) => {
                return Err(fail(vec![Problem::file(PROFILE_PREFIX, ProblemKind::Source(e))]));
            }
        };
        let layout = classify(&files, &mut problems);
        let world_weather = environment::load_world_weather(source, &files, &mut problems);
        let has_file = |file: &str| files.iter().any(|id| id == file);
        let scalar_file = |group: &str| {
            let primary = crate::schema::value_file(group);
            match c6::split_group(group) {
                Some(split) if !has_file(&primary) => [split.shared, split.world]
                    .into_iter()
                    .find(|file| has_file(file))
                    .map_or(primary, str::to_owned),
                _ => primary,
            }
        };
        let animation_bindings = if files.iter().any(|id| id == entities::BINDINGS_FILE) {
            entities::read_bindings(source, &mut problems)
        } else {
            Vec::new()
        };
        crate::engine::ui::validate_registry_file(source, &files, &mut problems);
        crate::engine::fonts::validate_role_file(source, &files, &mut problems);
        check_declared(
            &manifest.parts.values,
            &front::present_scalar_groups(&layout.values, &files, &manifest.parts.values),
            "parts.values",
            scalar_file,
            |group, file| {
                source.is_excluded(file)
                    || match group {
                        c6::QUESTS_PARTY_GROUP => true,
                        "front" => source.is_excluded(front::FRONT_FILE),
                        "controls" => source.is_excluded(controls::CONTROLS_FILE),
                        _ => false,
                    }
            },
            &mut problems,
        );
        check_declared(
            &manifest.parts.tables,
            &layout.tables,
            "parts.tables",
            schema_file_id,
            |_, file| source.is_excluded(file),
            &mut problems,
        );

        let mut values = BTreeMap::new();
        let mut documents = front::read_documents(source, &files, &mut problems);
        if let Some(doc) = documents.get(front::FRONT_FILE) {
            front::load_values(schema, front::FRONT_FILE, doc, &mut values, &mut problems);
        }
        if let Some(doc) = documents.get(controls::CONTROLS_FILE) {
            controls::load_values(schema, doc, &mut values, &mut problems);
        }
        for group in layout.values.intersection(&set(&manifest.parts.values)) {
            let file = scalar_file(group);
            if !schema.is_group(group) {
                problems.push(Problem::file(
                    &file,
                    ProblemKind::UnexpectedFile(format!(
                        "the engine defines no profile entries in group `{group}`"
                    )),
                ));
                continue;
            }
            if let Some(split) = c6::split_group(group) {
                for file in [split.shared, split.world] {
                    if has_file(file)
                        && let Some(doc) = read_toml(source, file, &mut problems)
                    {
                        walk(schema, file, group, None, &doc, &mut values, &mut problems);
                    }
                }
                continue;
            }
            let Some(doc) = read_toml(source, &file, &mut problems) else {
                continue;
            };
            if group == "front" {
                if documents.contains_key(front::FRONT_FILE) {
                    problems.push(front::key_error(
                        &file,
                        "front",
                        "front constants already supplied by profile/front/front.toml",
                    ));
                    continue;
                }
                front::load_values(schema, &file, &doc, &mut values, &mut problems);
                documents.insert(file, doc);
                continue;
            }
            if file == skills_ui::FILE {
                let mut skills = doc.clone();
                for extra in ["hotkeys", "aim"] {
                    if let Some(value) = skills.remove(extra) {
                        if let Some(table) = value.as_table() {
                            walk(
                                schema,
                                &file,
                                extra,
                                Some(extra),
                                table,
                                &mut values,
                                &mut problems,
                            );
                        } else {
                            problems.push(Problem::key(
                                &file,
                                extra,
                                ProblemKind::ExpectedTable(toml_kind(&value)),
                            ));
                        }
                    }
                }
                walk(schema, &file, group, None, &skills, &mut values, &mut problems);
                documents.insert(file, doc);
                continue;
            }
            walk(schema, &file, group, None, &doc, &mut values, &mut problems);
        }

        if files.iter().any(|id| id == items_ui::FILE)
            && let Some(doc) = read_toml(source, items_ui::FILE, &mut problems)
        {
            for (group, value) in &doc {
                let kind = if items_ui::GROUPS.contains(&group.as_str()) && schema.is_group(group) {
                    if let Some(table) = value.as_table() {
                        walk(
                            schema,
                            items_ui::FILE,
                            group,
                            Some(group),
                            table,
                            &mut values,
                            &mut problems,
                        );
                        continue;
                    }
                    ProblemKind::ExpectedTable(toml_kind(value))
                } else {
                    ProblemKind::UnknownKey(format!("the engine defines no item UI group {group:?}"))
                };
                problems.push(Problem::key(items_ui::FILE, group, kind));
            }
            documents.insert(items_ui::FILE.into(), doc);
        }

        let mut table_schemas = BTreeMap::new();
        for table in layout.tables.intersection(&set(&manifest.parts.tables)) {
            let file = schema_file_id(table);
            let Some(text) = read_text(source, &file, &mut problems) else {
                continue;
            };
            match Schema::from_toml(&text) {
                Ok(s) => {
                    table_schemas.insert(table.clone(), s);
                }
                Err(e) => problems.push(Problem::file(
                    &file,
                    ProblemKind::TableSchema(TableSchemaError::Schema(e)),
                )),
            }
        }
        let effective =
            match EffectiveTables::build(tables, table_schemas) {
                Ok(t) => Some(t),
                Err(errors) => {
                    problems.extend(errors.into_iter().map(|(table, e)| {
                        Problem::file(&schema_file_id(&table), ProblemKind::TableSchema(e))
                    }));
                    None
                }
            };

        match effective {
            Some(tables) if problems.is_empty() => {
                let mut resolved = defaults(schema);
                resolved.extend(values);
                let mut profile = Profile {
                    manifest: Some(manifest),
                    values: resolved,
                    tables,
                    documents,
                    front_data: front::LoadedData::default(),
                    item_conditions: items_ui::Conditions::default(),
                    animation_bindings,
                    rule_bindings: BTreeMap::new(),
                    world_weather,
                    warnings: Vec::new(),
                };
                crate::engine::effects::validate_motion(&profile, &mut problems);
                entities::validate_values(&profile, &mut problems);
                entities::validate_bindings(&profile, source, &mut problems);
                if profile.get("iwn.icon_uv").is_some() {
                    profile.item_conditions = items_ui::validate(&profile, source, &mut problems);
                }
                crate::engine::fonts::validate_values(&profile, &mut problems);
                skills_ui::validate(&profile, source, &mut problems);
                profile.front_data = front::validate_files(&profile, source, &mut problems);
                hud::validate(&profile, source, &mut problems);
                server::validate_world_values(&profile, &mut problems);
                crate::engine::companion_profile::validate(&profile, &mut problems);
                crate::engine::familiar_profile::validate(&profile, source, &mut problems);
                crate::engine::c6::profile::validate(&profile, &mut problems);
                crate::engine::room_events::validate(&profile, &mut problems);
                crate::engine::c6_client::profile::validate(&profile, source.is_complete(), &mut problems);
                crate::engine::merchant_profile::validate(&profile, source, &mut problems);
                server::validate_starts(&profile, &mut problems);
                server::validate_quest_state_bits(&profile, &mut problems);
                crate::engine::item_server::validate_values(&profile, source, &mut problems);
                crate::engine::item_server::validate_compiled_shop_entries(&profile, source, &mut problems);
                crate::engine::companion_tables::validate_compiled(&profile, source, &mut problems);
                crate::engine::npcs::validate_compiled_references(&profile, source, &mut problems);
                let mut warnings = std::mem::take(&mut profile.front_data.warnings);
                crate::engine::c6::validate_compiled_references(
                    &profile,
                    source,
                    &mut problems,
                    &mut warnings,
                );
                // Reported here, where the check used to print them, so a failing load still shows them.
                crate::warnings::report(&warnings);
                profile.warnings = warnings;
                if let Some(nation) = profile.front_data.creation.default_nation(&profile)
                    && let Some(entry) = profile.values.get_mut("front.default_nation")
                    && entry.origin == Origin::Default
                {
                    entry.value = nation.into();
                }
                if problems.is_empty() {
                    profile.rule_bindings =
                        rules::bind(&profile, source, &files, read_rule_exports, &mut problems);
                }
                if problems.is_empty() {
                    Ok(profile)
                } else {
                    Err(fail(problems))
                }
            }
            _ => Err(fail(problems)),
        }
    }

    /// Compiled conditions used by the item-window profile.
    pub fn item_conditions(&self) -> &items_ui::Conditions {
        &self.item_conditions
    }

    /// The warnings the load found that did not stop it (a quest without a step 1, for one), in the order found.
    /// [`Self::load`] and [`Self::load_with_rule_exports`] also print them to standard error, one line each, unless
    /// run inside [`crate::collect_warnings`]. Empty for [`Profile::defaults`].
    #[must_use]
    pub fn warnings(&self) -> &[LoadWarning] {
        &self.warnings
    }

    /// The manifest, or `None` for [`Profile::defaults`].
    #[must_use]
    pub fn manifest(&self) -> Option<&Manifest> {
        self.manifest.as_ref()
    }

    /// Validated rule names mapped to the asset IDs of the chunks that export them.
    #[must_use]
    pub fn rule_bindings(&self) -> &BTreeMap<String, String> {
        &self.rule_bindings
    }

    /// The value of an entry.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&ProfileValue> {
        self.values
            .get(crate::engine::item_server::canonical_key(name))
            .map(|r| &r.value)
    }

    /// Where an entry's value comes from.
    #[must_use]
    pub fn origin(&self, name: &str) -> Option<&Origin> {
        self.values
            .get(crate::engine::item_server::canonical_key(name))
            .map(|r| &r.origin)
    }

    /// Every entry and its value, sorted by name.
    pub fn values(&self) -> impl Iterator<Item = (&str, &ProfileValue)> + '_ {
        self.values.iter().map(|(k, r)| (k.as_str(), &r.value))
    }

    /// A `bool` entry.
    #[must_use]
    pub fn bool(&self, name: &str) -> Option<bool> {
        match self.get(name)? {
            ProfileValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// An `int` entry.
    #[must_use]
    pub fn int(&self, name: &str) -> Option<i64> {
        match self.get(name)? {
            ProfileValue::Int(i) => Some(*i),
            _ => None,
        }
    }

    /// A `float` entry.
    #[must_use]
    pub fn float(&self, name: &str) -> Option<f64> {
        match self.get(name)? {
            ProfileValue::Float(f) => Some(*f),
            _ => None,
        }
    }

    /// A `string`, `enum` or asset-ID entry.
    #[must_use]
    pub fn str(&self, name: &str) -> Option<&str> {
        match self.get(name)? {
            ProfileValue::Str(s) => Some(s),
            _ => None,
        }
    }

    /// A `duration` entry.
    #[must_use]
    pub fn duration(&self, name: &str) -> Option<Duration> {
        match self.get(name)? {
            ProfileValue::Duration(d) => Some(*d),
            _ => None,
        }
    }

    /// A `list` entry's items.
    #[must_use]
    pub fn list(&self, name: &str) -> Option<&[ProfileValue]> {
        match self.get(name)? {
            ProfileValue::List(items) => Some(items),
            _ => None,
        }
    }

    /// A validated structured profile file, accessed by asset ID.
    pub fn structured_file(&self, file: &str) -> Option<&toml::Table> {
        self.documents.get(file)
    }

    pub(crate) fn structured_files(&self) -> impl Iterator<Item = (&str, &toml::Table)> {
        self.documents.iter().map(|(file, doc)| (file.as_str(), doc))
    }

    /// Validated animation binding rows in file order (ENT-056).
    pub fn animation_bindings(&self) -> &[entities::AnimationBinding] {
        &self.animation_bindings
    }

    /// The validated front-end camera, input and settings data.
    pub fn front_data(&self) -> &front::LoadedData {
        &self.front_data
    }

    /// The settings override document and effective schema, when a settings file is present.
    pub fn settings(&self) -> Option<&settings::SettingsProfile> {
        self.front_data.settings.as_ref()
    }

    /// The effective table schemas (TBL-010 to TBL-012).
    #[must_use]
    pub fn tables(&self) -> &EffectiveTables {
        &self.tables
    }
}

fn defaults(schema: &ProfileSchema) -> BTreeMap<String, Resolved> {
    schema
        .entries()
        .map(|e| {
            (
                e.name.clone(),
                Resolved {
                    value: e.default.clone(),
                    origin: Origin::Default,
                },
            )
        })
        .collect()
}

fn set(items: &[String]) -> BTreeSet<String> {
    items.iter().cloned().collect()
}

#[derive(Default)]
struct Layout {
    /// Groups of `profile/<group>.toml` files.
    values: BTreeSet<String>,
    /// Table names of `profile/tables/<name>.schema.toml` files.
    tables: BTreeSet<String>,
}

fn classify(files: &[String], problems: &mut Vec<Problem>) -> Layout {
    let mut layout = Layout::default();
    for id in files {
        if !ids::is_valid_asset_id(id) || !id.starts_with(PROFILE_PREFIX) {
            problems.push(Problem::file(
                id,
                ProblemKind::UnexpectedFile("not a valid profile asset ID".to_owned()),
            ));
            continue;
        }
        if id == MANIFEST_ID
            || id == environment::WORLD_WEATHER_FILE
            || id == entities::BINDINGS_FILE
            || id == items_ui::FILE
            || id == cs_formats::layout::registry::ASSET_ID
            || id == cs_formats::font::roles::ASSET_ID
            || front::is_document(id)
            || id.starts_with(RULES_PREFIX)
        {
            continue;
        }
        if let Some((group, _)) = crate::engine::c6_client::profile::FILES
            .iter()
            .chain(crate::engine::merchant_profile::FILES)
            .chain(crate::engine::familiar_profile::FILES)
            .chain(crate::engine::helper_server::FILES)
            .find(|(_, file)| *file == id)
        {
            layout.values.insert((*group).to_owned());
            continue;
        }
        if id == crate::engine::companion_profile::WORLD_FILE {
            layout
                .values
                .insert(crate::engine::companion_profile::WORLD_GROUP.to_owned());
            continue;
        }
        if let Some(split) = c6::SPLIT_GROUPS
            .iter()
            .find(|split| id == split.shared || id == split.world)
        {
            layout.values.insert(split.group.to_owned());
            continue;
        }
        if id == crate::engine::entities::FILE {
            layout.values.insert("entities".to_owned());
            continue;
        }
        if let Some(rest) = id.strip_prefix(TABLE_SCHEMA_PREFIX) {
            match rest.strip_suffix(TABLE_SCHEMA_SUFFIX) {
                Some(table) if ids::is_valid_table_name(table) => {
                    layout.tables.insert(table.to_owned());
                }
                _ => problems.push(Problem::file(
                    id,
                    ProblemKind::UnexpectedFile(
                        "`profile/tables/` holds only table schema files `<name>.schema.toml`".to_owned(),
                    ),
                )),
            }
            continue;
        }
        let rest = id.strip_prefix(PROFILE_PREFIX).unwrap_or(id);
        match rest.strip_suffix(".toml") {
            Some(crate::engine::helper_server::GROUP) => problems.push(Problem::file(
                id,
                ProblemKind::UnexpectedFile(format!(
                    "server helper values belong in `{}`",
                    crate::engine::helper_server::FILE
                )),
            )),
            Some(group) if is_valid_segment(group) && group != "entities" => {
                layout.values.insert(group.to_owned());
            }
            _ => problems.push(Problem::file(
                id,
                ProblemKind::UnexpectedFile(
                    "a profile holds `profile.toml`, value files `<group>.toml` (group `[a-z][a-z0-9_]*`), \
                     `tables/<name>.schema.toml` and `rules/`"
                        .to_owned(),
                ),
            )),
        }
    }
    layout
}

fn check_declared(
    declared: &[String],
    present: &BTreeSet<String>,
    key: &str,
    file_of: impl Fn(&str) -> String,
    allow_missing: impl Fn(&str, &str) -> bool,
    problems: &mut Vec<Problem>,
) {
    for name in declared {
        let file = file_of(name);
        if !present.contains(name) && !allow_missing(name, &file) {
            problems.push(Problem::key(MANIFEST_ID, key, ProblemKind::MissingFile(file)));
        }
    }
    for name in present {
        if !declared.contains(name) {
            problems.push(Problem::file(
                &file_of(name),
                ProblemKind::UnexpectedFile(format!("not listed in `{key}` of {MANIFEST_ID}")),
            ));
        }
    }
}

fn read_text(source: &dyn ProfileSource, file: &str, problems: &mut Vec<Problem>) -> Option<String> {
    let bytes = source
        .read(file, MAX_FILE_BYTES)
        .map_err(|e| problems.push(Problem::file(file, ProblemKind::Source(e))))
        .ok()?;
    String::from_utf8(bytes)
        .map_err(|e| {
            problems.push(Problem::file(
                file,
                ProblemKind::Syntax(format!("not UTF-8: {}", e.utf8_error())),
            ));
        })
        .ok()
}

pub(crate) fn read_toml(
    source: &dyn ProfileSource,
    file: &str,
    problems: &mut Vec<Problem>,
) -> Option<toml::Table> {
    let text = read_text(source, file, problems)?;
    toml::from_str(&text)
        .map_err(|e| problems.push(Problem::file(file, ProblemKind::Syntax(e.to_string()))))
        .ok()
}

/// Checks one TOML table of a value file against the schema. `group` is the entry-name prefix the table
/// stands for; `file_key` is the same position as written in the file (`None` at the top level).
pub(crate) fn walk(
    schema: &ProfileSchema,
    file: &str,
    group: &str,
    file_key: Option<&str>,
    table: &toml::Table,
    values: &mut BTreeMap<String, Resolved>,
    problems: &mut Vec<Problem>,
) {
    for (k, v) in table {
        let key = match file_key {
            Some(p) => format!("{p}.{k}"),
            None => k.clone(),
        };
        if !is_valid_segment(k) {
            problems.push(Problem::key(
                file,
                &key,
                ProblemKind::UnknownKey(format!(
                    "`{k}` is not a profile entry name segment `[a-z][a-z0-9_]*`"
                )),
            ));
            continue;
        }
        let name = if file_key.is_none()
            && matches!(
                (group, k.as_str()),
                ("quests_party_ui", "nqp")
                    | ("boards_ui", "blc")
                    | ("helper_ui", "hlp" | "hud")
                    | ("wkc", "wkc")
                    | ("social", "social" | "menu")
                    | ("companions", "familiars")
                    | (crate::engine::familiar_profile::GROUP, "fam")
                    | (crate::engine::helper_server::GROUP, "town" | "recommend")
                    | (
                        crate::engine::companion_profile::WORLD_GROUP,
                        "companions" | "familiars" | "guards"
                    )
                    | ("stalls" | "stalls_world", "stall" | "mall")
                    | (
                        "item_extras" | "item_extras_world",
                        "form_choice" | "showcase" | "char_seal" | "fortune" | "preview"
                    )
                    | ("stalls_ui", "mch")
                    | ("item_extras_ui", "ixc")
            ) {
            k.clone()
        } else if file_key.is_none()
            && let Some(name) = c6::root_key(group, k, v)
        {
            name
        } else if file == crate::engine::items::ITEMS_PROFILE
            && (schema.entry(&key).is_some_and(|entry| entry.group() == "items")
                || matches!(
                    key.as_str(),
                    "inventory" | "ground" | "npc" | "shop" | "repair" | "storage" | "trade" | "stats"
                ))
        {
            key.clone()
        } else if group == "audio" {
            crate::engine::audio::legacy_player_default(k)
                .map_or_else(|| format!("{group}.{k}"), str::to_owned)
        } else if group == "skills.npc"
            && schema.entry("npc.skill_mp").is_some()
            && matches!(
                k.as_str(),
                "skill_mp" | "cast_min" | "cast_interruptible" | "heal_notice_range"
            )
        {
            format!("npc.{k}")
        } else {
            format!("{group}.{k}")
        };
        let entry = schema.entry(&name);
        // PKG-034 (Q-1532): a server-marked key is read only from its `profile/world/` file.
        if let Some(entry) = entry
            && (c6::split_group(entry.group()).is_some()
                || entry.group() == crate::engine::helper_server::GROUP
                || entry.file().starts_with(c6::WORLD_PREFIX))
            && file != entry.file()
        {
            problems.push(front::key_error(
                file,
                &key,
                format!("profile key belongs in `{}`", entry.file()),
            ));
            continue;
        }
        if let Some(entry) = entry.filter(|entry| {
            if file == crate::engine::items::ITEMS_PROFILE {
                entry.group() == "items"
            } else if crate::engine::merchant_profile::group(&entry.name).is_some()
                || matches!(
                    entry.group(),
                    "companions"
                        | crate::engine::companion_profile::WORLD_GROUP
                        | crate::engine::familiar_profile::GROUP
                )
            {
                file == entry.file()
            } else {
                !crate::engine::item_server::value_in_items_file(&entry.name)
                    && crate::engine::c6_client::profile::group(&entry.name).is_none_or(|_| {
                        file == entry.file()
                            || (file == hud::FILE
                                && matches!(
                                    entry.name.as_str(),
                                    "hud.cmd.categories" | "hud.notice.line_gap"
                                ))
                    })
            }
        }) {
            match entry.ty.from_toml(v) {
                Ok(mut value) => {
                    if name == crate::engine::ui::HIDE_ALL_RESTORE {
                        crate::engine::ui::validate_restore(file, &key, &value, problems);
                    }
                    c6::record_defaults(&name, &mut value);
                    crate::engine::c6_client::profile::record_defaults(&name, &mut value);
                    let previous = values.insert(
                        name,
                        Resolved {
                            value,
                            origin: Origin::File(file.to_owned()),
                        },
                    );
                    if previous.is_some() {
                        problems.push(front::key_error(
                            file,
                            &key,
                            "profile key supplied more than once",
                        ));
                    }
                }
                Err(p) => problems.push(Problem::key(file, &key, ProblemKind::Value(p))),
            }
        } else if schema.is_group(&name) || (name == "skills.npc" && schema.entry("npc.skill_mp").is_some()) {
            match v {
                toml::Value::Table(t) => walk(schema, file, &name, Some(&key), t, values, problems),
                other => problems.push(Problem::key(
                    file,
                    &key,
                    ProblemKind::ExpectedTable(toml_kind(other)),
                )),
            }
        } else if group == crate::engine::effects::EVENTS_GROUP
            && crate::engine::effects::is_profile_event_name(k)
        {
            profile_event(file, &key, &name, v, values, problems);
        } else {
            problems.push(Problem::key(
                file,
                &key,
                ProblemKind::UnknownKey(format!("the engine defines no profile entry `{name}`")),
            ));
        }
    }
}

/// Reads an event the profile binds of its own, `effects.events.<name>` (FXR-098, Q-1714): the engine events'
/// fields and value rules, each field the profile omits at its neutral default.
fn profile_event(
    file: &str,
    key: &str,
    name: &str,
    value: &toml::Value,
    values: &mut BTreeMap<String, Resolved>,
    problems: &mut Vec<Problem>,
) {
    use crate::engine::effects::{EVENT_FIELDS, event_field};
    let Some(table) = value.as_table() else {
        problems.push(Problem::key(
            file,
            key,
            ProblemKind::ExpectedTable(toml_kind(value)),
        ));
        return;
    };
    for field in table
        .keys()
        .filter(|field| !EVENT_FIELDS.contains(&field.as_str()))
    {
        problems.push(Problem::key(
            file,
            &format!("{key}.{field}"),
            ProblemKind::UnknownKey(format!("the engine defines no profile entry `{name}.{field}`")),
        ));
    }
    for field in EVENT_FIELDS {
        let Some((ty, default)) = event_field(field) else {
            continue;
        };
        let resolved = match table.get(field).map(|value| ty.from_toml(value)) {
            None => Resolved {
                value: default,
                origin: Origin::Default,
            },
            Some(Ok(value)) => Resolved {
                value,
                origin: Origin::File(file.to_owned()),
            },
            Some(Err(problem)) => {
                problems.push(Problem::key(
                    file,
                    &format!("{key}.{field}"),
                    ProblemKind::Value(problem),
                ));
                continue;
            }
        };
        values.insert(format!("{name}.{field}"), resolved);
    }
}
