//! The binding between the profile's rule registry and the host (ARCH-051 to ARCH-055, WLD-111, TBL-040).
//!
//! `cs_profile::rules` lists the rules the engine understands: each rule's inputs in call order, its typed
//! outputs with their ranges, its client-side flag (ARCH-054) and its default, all as data. This module:
//!
//! - maps a registry signature to the host's [`RuleSignature`] ([`signature`], [`engine_signatures`]), its
//!   types to [`ValueType`]s ([`value_type`]) with their ranges, so that a script result out of range fails
//!   the call and falls back (ARCH-052, WLD-111);
//! - implements every registry default generically from its data ([`default_rule`]), so `derive_stats`'s
//!   default is WLD-111's exactly as the registry states it;
//! - loads a release's `profile/rules/**.luau` chunks against a loaded [`Profile`] for a [`Side`]
//!   ([`RuleLoader`]), reporting each chunk's exported names in the form
//!   [`Profile::load_with_rule_exports`] expects, and wiring `tables.<name>` to the profile's effective tables
//!   through [`CompiledTables`].
//!
//! # Types
//!
//! | Registry type | Host type | Luau value |
//! |---|---|---|
//! | `Integer { min, max }` | [`ValueType::Int`] `min..=max` | number |
//! | `Number { min, max }` | [`ValueType::Real`] `min..=max` | number |
//! | `DecimalId { min, max }` | [`ValueType::DecimalId`] | canonical unsigned decimal string |
//! | `Map { value, max_items }` | [`ValueType::Map`] (no `max_items`: unbounded but for the result size) | table of string → value |
//! | `KeyedMap { key, value, max_items }` | [`ValueType::KeyedMap`] | table with checked string keys |
//! | `NamedMap { fields, value, max_items }` | [`ValueType::NamedMap`] | read-only view |
//! | `OneOf { variants }` | [`ValueType::OneOf`] | first matching alternative |
//! | `Record { fields }` | [`ValueType::Record`] | frozen table |
//! | `ItemView` | [`item_view`]: an [`ValueType::OpenView`] | read-only view |
//! | `EffectId { .. }` | [`effect_id`]: an integer `0..=u32::MAX`, 0 = none | number |
//! | `Rgba8` | [`rgba8`]: exactly 4 integers `0..=255`, red first | array |
//! | `Optional { value }` | [`ValueType::Optional`] | value or `nil` |
//!
//! # Defaults
//!
//! Each output's [`RuleDefault`] is evaluated on the call's inputs: `Integer` and `Number` are constants,
//! `ScaledInteger` is `base + factor × (input.field − origin)`, `Map` evaluates each entry, and
//! `InputField` returns the input's field verbatim (`nil` when absent). A constant out of its output's range
//! is a malformed registry entry ([`signature`] refuses it). A computed value is fitted to the output's type:
//! an integer for a real output becomes a real, a number outside the range is clamped to it.
//! A value that still does not fit (an input field of the wrong type, say) is logged and replaced by the
//! type's neutral value (`nil` for an optional, 0 clamped into the range for a number), so a default never
//! returns an invalid result.
//!
//! # Loading
//!
//! ```
//! use cs_profile::{EngineTables, MemorySource, Profile, ProfileSchema};
//! use cs_script::profile::RuleLoader;
//! use cs_script::{Side, Value};
//!
//! let source = MemorySource::new()
//!     .with("profile/profile.toml", "name = \"demo\"\nversion = \"1.0.0\"\nprofile_api = \"1.1\"\n")
//!     .with(
//!         "profile/rules/stats.luau",
//!         "return { derive_stats = function(c) return { hp_max = 7 * c.level, mp_max = 0, \
//!          attack_interval = 2, attack_reach = 1, values = {} } end }",
//!     );
//! let mut loader = RuleLoader::new(Side::Server).with_table_source(&source);
//! let profile = Profile::load_with_rule_exports(&source, &ProfileSchema::new(), &EngineTables::new(), |p, f, b| {
//!     loader.exports(p, f, b)
//! })
//! .unwrap();
//! let chunks = loader.take_chunks();
//! let mut host = loader.load(&profile, &chunks).unwrap();
//! let character = Value::record([
//!     ("race", Value::Int(1)),
//!     ("class", Value::Int(1)),
//!     ("level", Value::Int(3)),
//!     ("stats", Value::map::<&str>([])),
//!     ("equipment", Value::map::<&str>([])),
//!     ("zone", Value::Int(1)),
//! ]);
//! let stats = host.call("derive_stats", &[character]).unwrap();
//! assert_eq!(stats.field("hp_max"), Some(Value::Int(21)));
//! ```

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, LazyLock};

use cs_formats::table::SchemaHash;
use cs_profile::rules::{self as registry, RuleDefault, RuleField, RuleType};
use cs_profile::{
    EngineTables, Profile, ProfileSchema, ProfileSource, RULES_PREFIX, SourceError, TableOpenError,
};

use crate::config::ScriptConfig;
use crate::error::{LoadError, LoadProblem};
use crate::host::{HostOptions, ScriptHost};
use crate::signature::{DefaultRule, RuleSignature, Side};
use crate::tables::{CompiledTables, NoTables, TableSource};
use crate::value::{
    Field, MAX_SAFE_INTEGER, Value, ValueType, View, check, check_entry_count, check_map_key, first_variant,
    named_entry_type,
};

/// The file suffix of rule chunks: `profile/rules/**.luau` (ARCH-055).
pub const RULE_SUFFIX: &str = ".luau";

/// Whether an asset ID names a rule chunk: under [`RULES_PREFIX`] and ending in [`RULE_SUFFIX`].
#[must_use]
pub fn is_rule_asset(id: &str) -> bool {
    id.starts_with(RULES_PREFIX) && id.ends_with(RULE_SUFFIX)
}

/// An effects-table ID (FXR-086): an integer `0..=u32::MAX`; 0 means none. Whether a glow ID names a
/// `.csglow` is not part of the type: it needs the effects table, and the client checks it where the glow
/// attaches (FXR-085).
#[must_use]
pub fn effect_id() -> ValueType {
    ValueType::int_range(0, u32::MAX.into())
}

/// An RGBA8 colour: exactly four integers `0..=255`, red first, as a table `array` column of four `u8`
/// stores it (the items tables' `trail_colour`).
#[must_use]
pub fn rgba8() -> ValueType {
    ValueType::array(ValueType::int_range(0, 255), 4)
}

/// The combined item view (ITM-027, ITM-082): `id` and the engine-defined visual columns `glow_effect`,
/// `trail_colour` and `hit_effect` (FXR-086; absent when null) are checked; every other field (the other
/// columns of both item tables, profile columns included) passes unchecked.
#[must_use]
pub fn item_view() -> ValueType {
    ValueType::OpenView(vec![
        ("id".to_owned(), ValueType::int_range(0, u32::MAX.into())),
        ("glow_effect".to_owned(), ValueType::optional(effect_id())),
        ("trail_colour".to_owned(), ValueType::optional(rgba8())),
        ("hit_effect".to_owned(), ValueType::optional(effect_id())),
    ])
}

/// The host type of a registry type, ranges included (see the module's table).
#[must_use]
pub fn value_type(ty: &RuleType) -> ValueType {
    match ty {
        RuleType::Integer { min, max } => ValueType::int_range(i64::from(*min), i64::from(*max)),
        RuleType::WideInteger { min, max } => ValueType::int_range(*min, *max),
        RuleType::Bool => ValueType::Bool,
        RuleType::String { max_len } => ValueType::String { max_len: *max_len },
        RuleType::StringId => ValueType::StringId,
        RuleType::DecimalId { min, max } => ValueType::DecimalId {
            min: min.clone(),
            max: max.clone(),
        },
        RuleType::Flags { values } => ValueType::Flags(values.clone()),
        RuleType::NumberOrString { max_len } => ValueType::NumberOrString { max_len: *max_len },
        RuleType::Enum { values } => ValueType::Enum(values.clone()),
        RuleType::List { item, max_items } => ValueType::list_max(value_type(item), *max_items),
        RuleType::Rng => ValueType::Rng,
        RuleType::OpenView { fields, .. } => ValueType::OpenView(fields.iter().map(field).collect()),
        RuleType::NamedMap {
            fields,
            value,
            max_items,
        } => ValueType::NamedMap {
            fields: fields.iter().map(field).collect(),
            value: Box::new(value_type(value)),
            max_items: map_limit(Some(*max_items)),
        },
        RuleType::Number { min, max } => ValueType::real_range(*min, *max),
        RuleType::Map { value, max_items } => ValueType::map(value_type(value), map_limit(*max_items)),
        RuleType::KeyedMap {
            key,
            value,
            max_items,
        } => ValueType::KeyedMap {
            key: Box::new(value_type(key)),
            value: Box::new(value_type(value)),
            max_items: map_limit(*max_items),
        },
        RuleType::Record { fields } => ValueType::Record(fields.iter().map(field).collect()),
        RuleType::OneOf { variants } => ValueType::OneOf(variants.iter().map(value_type).collect()),
        RuleType::ItemView => item_view(),
        RuleType::EffectId { .. } => effect_id(),
        RuleType::Rgba8 => rgba8(),
        RuleType::Optional { value } => ValueType::optional(value_type(value)),
    }
}

fn map_limit(max_items: Option<u32>) -> usize {
    max_items
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(usize::MAX)
}

fn field(f: &RuleField) -> Field {
    (f.name.clone(), value_type(&f.ty))
}

/// The host signature of a registry rule: its inputs in call order, its outputs with their ranges, its
/// client-side flag and its default (ARCH-051, ARCH-054).
///
/// # Errors
/// A malformed registry entry: an invalid type, a default missing for an output or given for an unknown
/// one, a default that names an unknown input or field, or a constant out of its output's range.
pub fn signature(rule: &registry::RuleSignature) -> Result<RuleSignature, String> {
    let inputs: Vec<Field> = rule.inputs.iter().map(field).collect();
    let outputs: Vec<Field> = rule.outputs.iter().map(field).collect();
    let default = compile_default(&rule.name, &inputs, &outputs, &rule.default)?;
    let sig = RuleSignature {
        name: rule.name.clone(),
        inputs,
        outputs,
        client_side: rule.client_side,
        default,
    };
    sig.validate()?;
    Ok(sig)
}

/// A registry rule's default as a [`DefaultRule`] (see the module's "Defaults").
///
/// # Errors
/// As [`signature`].
pub fn default_rule(rule: &registry::RuleSignature) -> Result<DefaultRule, String> {
    signature(rule).map(|s| s.default)
}

static ENGINE_SIGNATURES: LazyLock<Result<Vec<RuleSignature>, LoadError>> = LazyLock::new(|| {
    let mut signatures = Vec::new();
    let mut problems = Vec::new();
    for rule in registry::engine_rules() {
        match signature(rule) {
            Ok(s) => signatures.push(s),
            Err(message) => problems.push(LoadProblem::Signature {
                rule: rule.name.clone(),
                message,
            }),
        }
    }
    if problems.is_empty() {
        Ok(signatures)
    } else {
        Err(LoadError { problems })
    }
});

/// The host signatures of every rule the engine understands (`cs_profile::rules::engine_rules`), in
/// registry order.
///
/// # Errors
/// Each malformed registry entry, as a [`LoadProblem::Signature`].
pub fn engine_signatures() -> Result<Vec<RuleSignature>, LoadError> {
    ENGINE_SIGNATURES.clone()
}

/// Opens every effective table of the profile (TBL-010 to TBL-012) whose compiled asset
/// `tables/<name>.cstbl` the source holds, for `tables.<name>` (TBL-040). A table whose asset is absent (one
/// this side of the release does not ship) is skipped: rules do not see it.
///
/// # Errors
/// A compiled table that cannot be read, is invalid, or was built against another schema (TBL-012).
pub fn open_tables(profile: &Profile, source: &dyn ProfileSource) -> Result<CompiledTables, TableOpenError> {
    let mut out = CompiledTables::new();
    for (name, _) in profile.tables().iter() {
        match profile.tables().open_from(source, name) {
            Ok(table) => out.insert(name, table),
            Err(TableOpenError::Source {
                error: SourceError::NotFound(_),
                ..
            }) => tracing::debug!(table = name, "no compiled table; rules do not see it"),
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

/// The effective tables' names and schema hashes, which identify the tables a profile opens.
type TablesKey = Vec<(String, SchemaHash)>;

/// Where a loader's tables come from.
enum Tables<'a> {
    /// Given by the caller.
    Fixed(Arc<dyn TableSource>),
    /// Opened from a source against the profile's effective schemas, on first use; kept while the
    /// profile's tables and schema hashes stay the same.
    Source {
        source: &'a dyn ProfileSource,
        opened: Option<(TablesKey, Arc<dyn TableSource>)>,
    },
}

/// Loads a release's rule chunks against a loaded profile, for one side (ARCH-054, ARCH-055).
///
/// Use [`exports`](Self::exports) as the callback of [`Profile::load_with_rule_exports`]: it runs each chunk
/// once in a sandbox set up like the real one and returns its exported names, so the profile loader fails
/// unknown and duplicate names naming the file and the rule, and it keeps the chunk. Then
/// [`load`](Self::load) loads the chunks into a [`ScriptHost`] with the engine's signatures. The server loads
/// every rule; the client only client-side ones, ignoring the others' exports (calling one is an error).
pub struct RuleLoader<'a> {
    side: Side,
    config: ScriptConfig,
    tables: Tables<'a>,
    chunks: Vec<(String, String)>,
}

impl fmt::Debug for RuleLoader<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuleLoader")
            .field("side", &self.side)
            .field("config", &self.config)
            .field("chunks", &self.chunks.len())
            .finish_non_exhaustive()
    }
}

impl RuleLoader<'static> {
    /// A loader for `side` with the default `[script]` limits and no tables.
    #[must_use]
    pub fn new(side: Side) -> Self {
        RuleLoader {
            side,
            config: ScriptConfig::default(),
            tables: Tables::Fixed(Arc::new(NoTables)),
            chunks: Vec::new(),
        }
    }
}

impl<'a> RuleLoader<'a> {
    /// Sets the `[script]` limits.
    #[must_use]
    pub fn with_config(mut self, config: ScriptConfig) -> Self {
        self.config = config;
        self
    }

    /// Rules read these tables.
    #[must_use]
    pub fn with_tables(self, tables: Arc<dyn TableSource>) -> Self {
        RuleLoader {
            tables: Tables::Fixed(tables),
            ..self
        }
    }

    /// Rules read the profile's effective tables, opened from `source` ([`open_tables`]) when first needed.
    #[must_use]
    pub fn with_table_source<'b>(self, source: &'b dyn ProfileSource) -> RuleLoader<'b> {
        RuleLoader {
            side: self.side,
            config: self.config,
            tables: Tables::Source { source, opened: None },
            chunks: self.chunks,
        }
    }

    /// The side the loader loads for.
    #[must_use]
    pub fn side(&self) -> Side {
        self.side
    }

    /// The chunks [`exports`](Self::exports) kept, in the order the profile loader read them.
    #[must_use]
    pub fn chunks(&self) -> &[(String, String)] {
        &self.chunks
    }

    /// Takes the chunks [`exports`](Self::exports) kept.
    pub fn take_chunks(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.chunks)
    }

    /// The callback of [`Profile::load_with_rule_exports`]: runs the chunk `file` once in a sandbox with this
    /// loader's side, limits and tables and returns the rule names it exports, sorted. Names are not checked
    /// against the registry here; the profile loader does that, naming the file and the rule (ARCH-055). On
    /// success the chunk is kept for [`load`](Self::load) ([`chunks`](Self::chunks)).
    ///
    /// # Errors
    /// The chunk is not UTF-8, fails to compile or run, returns no table, or exports a non-string name or a
    /// non-function value; or the tables cannot be opened. The message does not repeat the file, which the
    /// profile loader adds.
    pub fn exports(&mut self, profile: &Profile, file: &str, bytes: &[u8]) -> Result<Vec<String>, String> {
        let source =
            std::str::from_utf8(bytes).map_err(|e| format!("a rule chunk must be UTF-8 text: {e}"))?;
        let options = self.options(profile).map_err(|p| p.to_string())?;
        let signatures = engine_signatures().map_err(|e| e.to_string())?;
        let names =
            ScriptHost::chunk_exports(file, source, signatures, options).map_err(|e| without_file(&e))?;
        self.chunks.retain(|(f, _)| f != file);
        self.chunks.push((file.to_owned(), source.to_owned()));
        Ok(names)
    }

    /// Loads `chunks` (asset ID, source) for this loader's side with the engine's signatures, the `[script]`
    /// limits and the tables (ARCH-055). Rules no chunk exports use their defaults.
    ///
    /// # Errors
    /// Every problem: a chunk whose ID is not `profile/rules/**.luau`; a chunk the profile bound a rule to
    /// at load ([`Profile::rule_bindings`]) that is missing; tables that cannot be opened; and everything
    /// [`ScriptHost::load`] refuses, including unknown and duplicate exports naming the file and the rule.
    pub fn load<P: AsRef<str>, S: AsRef<str>>(
        &mut self,
        profile: &Profile,
        chunks: &[(P, S)],
    ) -> Result<ScriptHost, LoadError> {
        let mut problems = Vec::new();
        for (path, _) in chunks {
            let file = path.as_ref();
            if !is_rule_asset(file) {
                problems.push(LoadProblem::Chunk {
                    file: file.to_owned(),
                    message: format!("not a rule chunk `{RULES_PREFIX}**{RULE_SUFFIX}`"),
                });
            }
        }
        for (rule, file) in profile.rule_bindings() {
            if !chunks.iter().any(|(path, _)| path.as_ref() == file) {
                problems.push(LoadProblem::Chunk {
                    file: file.clone(),
                    message: format!("exported rule `{rule}` at profile load but is not among the chunks"),
                });
            }
        }
        if !problems.is_empty() {
            return Err(LoadError { problems });
        }
        let signatures = engine_signatures()?;
        let options = self
            .options(profile)
            .map_err(|p| LoadError { problems: vec![p] })?;
        ScriptHost::load(chunks, signatures, options)
    }

    fn options(&mut self, profile: &Profile) -> Result<HostOptions, LoadProblem> {
        let tables = match &mut self.tables {
            Tables::Fixed(t) => Arc::clone(t),
            Tables::Source { source, opened } => {
                let key: TablesKey = profile
                    .tables()
                    .iter()
                    .map(|(name, t)| (name.to_owned(), t.schema.hash()))
                    .collect();
                match opened {
                    Some((k, t)) if *k == key => Arc::clone(t),
                    _ => {
                        let t: Arc<dyn TableSource> = Arc::new(
                            open_tables(profile, *source).map_err(|e| LoadProblem::Table(e.to_string()))?,
                        );
                        *opened = Some((key, Arc::clone(&t)));
                        t
                    }
                }
            }
        };
        Ok(HostOptions::default()
            .with_side(self.side)
            .with_config(self.config)
            .with_tables(tables))
    }
}

/// Why [`load_profile`] failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ProfileRulesError {
    /// The profile failed to load, including its rule exports (unknown or duplicate names, chunks that fail).
    #[error("{0}")]
    Profile(#[from] cs_profile::LoadError),
    /// The rules failed to load into the host.
    #[error("{0}")]
    Rules(#[from] LoadError),
}

/// Loads a profile and its rules in one step: [`Profile::load_with_rule_exports`] with
/// [`RuleLoader::exports`], then [`RuleLoader::load`] with the chunks it kept. Tables are opened from
/// `source`.
///
/// # Errors
/// The profile's problems, or the rules'.
pub fn load_profile(
    source: &dyn ProfileSource,
    schema: &ProfileSchema,
    engine_tables: &EngineTables,
    side: Side,
    config: ScriptConfig,
) -> Result<(Profile, ScriptHost), ProfileRulesError> {
    let mut loader = RuleLoader::new(side)
        .with_config(config)
        .with_table_source(source);
    let profile =
        Profile::load_with_rule_exports(source, schema, engine_tables, |p, f, b| loader.exports(p, f, b))?;
    let chunks = loader.take_chunks();
    let host = loader.load(&profile, &chunks)?;
    Ok((profile, host))
}

/// The problems of a one-chunk load, without the file the profile loader adds itself.
fn without_file(e: &LoadError) -> String {
    e.problems
        .iter()
        .map(|p| match p {
            LoadProblem::Chunk { message, .. } => message.clone(),
            LoadProblem::NotATable { found, .. } => {
                format!("the chunk returned {found}; expected a table of rule functions")
            }
            LoadProblem::NotAFunction { rule, found, .. } => {
                format!("rule `{rule}` is {found}, not a function")
            }
            other => other.to_string(),
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// How a default computes one value.
#[derive(Debug)]
enum Plan {
    Const(Value),
    /// `base + factor × (inputs[input].field − origin)`.
    Scaled {
        input: usize,
        field: String,
        base: i64,
        factor: i64,
        origin: i64,
    },
    /// `inputs[input].field`, or `nil`.
    Field {
        input: usize,
        field: String,
    },
    Map(Vec<(String, Plan)>),
    NamedMap(Vec<(String, Plan)>),
    Record(Vec<(String, Plan)>),
    Argument(usize),
}

/// One output of a default rule.
#[derive(Debug)]
struct OutputPlan {
    name: String,
    ty: ValueType,
    plan: Plan,
}

fn compile_default(
    rule: &str,
    inputs: &[Field],
    outputs: &[Field],
    defaults: &BTreeMap<String, RuleDefault>,
) -> Result<DefaultRule, String> {
    if let Some(name) = defaults.keys().find(|k| !outputs.iter().any(|(n, _)| n == *k)) {
        return Err(format!("a default for unknown output `{name}`"));
    }
    let mut plans = Vec::with_capacity(outputs.len());
    for (name, ty) in outputs {
        let default = defaults
            .get(name)
            .ok_or_else(|| format!("output `{name}` has no default"))?;
        let plan = compile(default, ty, inputs).map_err(|e| format!("default of `{name}`: {e}"))?;
        plans.push(OutputPlan {
            name: name.clone(),
            ty: ty.clone(),
            plan,
        });
    }
    let rule = rule.to_owned();
    Ok(DefaultRule::new(move |values| evaluate(&rule, &plans, values)))
}

fn strip_optional(ty: &ValueType) -> &ValueType {
    match ty {
        ValueType::Optional(inner) => inner,
        other => other,
    }
}

fn compile(default: &RuleDefault, ty: &ValueType, inputs: &[Field]) -> Result<Plan, String> {
    let inner = strip_optional(ty);
    if let ValueType::OneOf(variants) = inner
        && !matches!(default, RuleDefault::Absent | RuleDefault::EngineComputed { .. })
    {
        return first_variant(variants, |variant| compile(default, variant, inputs));
    }
    match default {
        RuleDefault::Bool { value } => constant(Value::Bool(*value), ty),
        RuleDefault::Integer { value } => constant(Value::Int(i64::from(*value)), ty),
        RuleDefault::Name { value } => match inner {
            ValueType::DecimalId { .. } => constant(Value::Str(value.clone()), ty),
            _ => constant(Value::Enum(value.clone()), ty),
        },
        RuleDefault::Kind { value } => constant(
            Value::Record([("kind".into(), Value::Enum(value.clone()))].into()),
            ty,
        ),
        RuleDefault::Absent => constant(Value::Nil, ty),
        RuleDefault::Argument { input } => input_index(inputs, input).map(Plan::Argument),
        RuleDefault::Record { fields } => {
            let ValueType::Record(types) = inner else {
                return Err(format!(
                    "a record default cannot give a value of type {}",
                    ty.describe()
                ));
            };
            check_default_fields(types, fields)?;
            let entries = fields
                .iter()
                .map(|(name, default)| {
                    let (_, ty) = types
                        .iter()
                        .find(|(key, _)| key == name)
                        .ok_or_else(|| format!("unknown record field `{name}`"))?;
                    Ok((name.clone(), compile(default, ty, inputs)?))
                })
                .collect::<Result<_, String>>()?;
            Ok(Plan::Record(entries))
        }
        RuleDefault::EmptyList => constant(Value::List(Vec::new()), ty),
        RuleDefault::EngineComputed { fallback } => compile(fallback, ty, inputs),
        RuleDefault::Number { value } => constant(Value::Real(*value), ty),
        RuleDefault::ScaledInteger {
            input,
            field,
            base,
            factor,
            origin,
        } => {
            if !matches!(inner, ValueType::Int { .. } | ValueType::Real { .. }) {
                return Err(format!(
                    "a scaled integer cannot give a value of type {}",
                    ty.describe()
                ));
            }
            let index = input_index(inputs, input)?;
            if let Some(t) = input_field(inputs, index, field)?
                && !matches!(strip_optional(t), ValueType::Int { .. })
            {
                return Err(format!(
                    "input `{input}.{field}` is of type {}, not an integer",
                    t.describe()
                ));
            }
            Ok(Plan::Scaled {
                input: index,
                field: field.clone(),
                base: (*base).into(),
                factor: (*factor).into(),
                origin: (*origin).into(),
            })
        }
        RuleDefault::Map { values } => {
            let (value, max_items) = match inner {
                ValueType::Map { value, max_items }
                | ValueType::KeyedMap { value, max_items, .. }
                | ValueType::NamedMap { value, max_items, .. } => (value, max_items),
                _ => {
                    return Err(format!(
                        "a map default cannot give a value of type {}",
                        ty.describe()
                    ));
                }
            };
            check_entry_count(values.len(), *max_items)?;
            if let ValueType::NamedMap { fields, .. } = inner {
                check_default_fields(fields, values)?;
            }
            let mut entries = Vec::with_capacity(values.len());
            for (key, d) in values {
                let value = match inner {
                    ValueType::KeyedMap { key: key_type, .. } => {
                        check_map_key(key_type, key).map_err(|e| format!("map key `{key}`: {e}"))?;
                        value
                    }
                    ValueType::NamedMap { fields, .. } => named_entry_type(fields, value, key),
                    _ => value,
                };
                entries.push((
                    key.clone(),
                    compile(d, value, inputs).map_err(|e| format!("`{key}`: {e}"))?,
                ));
            }
            if matches!(inner, ValueType::NamedMap { .. }) {
                Ok(Plan::NamedMap(entries))
            } else {
                Ok(Plan::Map(entries))
            }
        }
        RuleDefault::InputField { input, field } => {
            let index = input_index(inputs, input)?;
            input_field(inputs, index, field)?;
            Ok(Plan::Field {
                input: index,
                field: field.clone(),
            })
        }
    }
}

fn check_default_fields(fields: &[Field], defaults: &BTreeMap<String, RuleDefault>) -> Result<(), String> {
    for (name, ty) in fields {
        if !ty.accepts_nil() && !defaults.contains_key(name) {
            return Err(format!("missing field `{name}`"));
        }
    }
    Ok(())
}

/// A constant must lie in its output's range as the registry states it: it is converted, never clamped.
fn constant(v: Value, ty: &ValueType) -> Result<Plan, String> {
    Ok(Plan::Const(fit(ty, v, false)?))
}

fn input_index(inputs: &[Field], input: &str) -> Result<usize, String> {
    inputs
        .iter()
        .position(|(n, _)| n == input)
        .ok_or_else(|| format!("no input `{input}`"))
}

/// The declared type of `inputs[index].field`: `None` when the input admits fields it does not declare (an
/// open view or a row).
fn input_field<'t>(inputs: &'t [Field], index: usize, field: &str) -> Result<Option<&'t ValueType>, String> {
    let (name, ty) = inputs.get(index).ok_or_else(|| "no such input".to_owned())?;
    match strip_optional(ty) {
        ValueType::Record(fields) | ValueType::View(fields) => fields
            .iter()
            .find(|(n, _)| n == field)
            .map(|(_, t)| Some(t))
            .ok_or_else(|| format!("input `{name}` has no field `{field}`")),
        ValueType::OpenView(fields) => Ok(fields.iter().find(|(n, _)| n == field).map(|(_, t)| t)),
        ValueType::NamedMap { fields, value, .. } => Ok(Some(named_entry_type(fields, value, field))),
        ValueType::Map { value, .. } => Ok(Some(value)),
        ValueType::KeyedMap { key, value, .. } => {
            check_map_key(key, field).map_err(|e| format!("input `{name}.{field}`: {e}"))?;
            Ok(Some(value))
        }
        ValueType::Row { .. } => Ok(None),
        other => Err(format!(
            "input `{name}` is of type {}, which has no fields",
            other.describe()
        )),
    }
}

fn evaluate(rule: &str, outputs: &[OutputPlan], inputs: &[Value]) -> Value {
    let mut values = outputs.iter().map(|o| {
        let v = match fit(&o.ty, eval(&o.plan, inputs), true) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(
                    rule,
                    output = o.name.as_str(),
                    "the default rule's value is invalid ({e}); using the type's neutral value"
                );
                neutral(&o.ty)
            }
        };
        (o.name.clone(), v)
    });
    if outputs.len() == 1 {
        return values.next().map_or(Value::Nil, |(_, v)| v);
    }
    Value::Record(values.filter(|(_, v)| !matches!(v, Value::Nil)).collect())
}

fn eval(plan: &Plan, inputs: &[Value]) -> Value {
    match plan {
        Plan::Const(v) => v.clone(),
        Plan::Scaled {
            input,
            field,
            base,
            factor,
            origin,
        } => {
            // An input missing the field (not possible for a checked input) gives the base.
            let x = inputs
                .get(*input)
                .and_then(|v| v.field(field))
                .and_then(|v| v.as_int())
                .unwrap_or(*origin);
            // |factor| < 2^33 and |x − origin| < 2^64: no overflow in i128.
            let r = i128::from(*base) + i128::from(*factor) * (i128::from(x) - i128::from(*origin));
            let safe = i128::from(MAX_SAFE_INTEGER);
            Value::Int(i64::try_from(clamp_i128(r, -safe, safe)).unwrap_or(0))
        }
        Plan::Field { input, field } => inputs
            .get(*input)
            .and_then(|v| v.field(field))
            .unwrap_or(Value::Nil),
        Plan::Argument(index) => inputs.get(*index).cloned().unwrap_or(Value::Nil),
        Plan::Record(entries) => Value::Record(
            entries
                .iter()
                .map(|(key, plan)| (key.clone(), eval(plan, inputs)))
                .collect(),
        ),
        Plan::Map(entries) | Plan::NamedMap(entries) => {
            let entries = entries.iter().map(|(k, p)| (k.clone(), eval(p, inputs)));
            if matches!(plan, Plan::NamedMap(_)) {
                Value::View(View::new(entries))
            } else {
                Value::Map(entries.collect())
            }
        }
    }
}

fn clamp_i128(v: i128, min: i128, max: i128) -> i128 {
    if v < min {
        min
    } else if v > max {
        max
    } else {
        v
    }
}

fn clamp_i64(v: i64, min: i64, max: i64) -> i64 {
    if v < min {
        min
    } else if v > max {
        max
    } else {
        v
    }
}

fn clamp_f64(v: f64, min: f64, max: f64) -> f64 {
    if v < min {
        min
    } else if v > max {
        max
    } else {
        v
    }
}

/// Fits a default's value to its output type: integers become reals where the type is real, numbers are
/// clamped into range when `clamp` is set, map entries are fitted one by one. Fails when the result still
/// does not check.
fn fit(ty: &ValueType, v: Value, clamp: bool) -> Result<Value, String> {
    let v = match (ty, v) {
        // A union accepts the original value before any range adjustment.
        (ValueType::OneOf(variants), v) => {
            return first_variant(variants, |ty| {
                check(ty, &v)?;
                fit(ty, v.clone(), clamp)
            });
        }
        (ValueType::Optional(_), Value::Nil) => return Ok(Value::Nil),
        (ValueType::Optional(inner), v) => return fit(inner, v, clamp),
        (ValueType::Int { min, max }, Value::Int(i)) if clamp => Value::Int(clamp_i64(i, *min, *max)),
        (ValueType::Real { min, max }, v @ (Value::Int(_) | Value::Real(_))) => match v.as_real() {
            Some(f) if f.is_finite() && clamp => Value::Real(clamp_f64(f, *min, *max)),
            Some(f) => Value::Real(f),
            None => v,
        },
        (ValueType::Map { value, .. } | ValueType::KeyedMap { value, .. }, Value::Map(m)) => Value::Map(
            m.into_iter()
                .map(|(k, x)| fit(value, x, clamp).map(|x| (k, x)))
                .collect::<Result<_, _>>()?,
        ),
        (ValueType::NamedMap { fields, value, .. }, Value::View(view)) => Value::View(View(Arc::new(
            view.fields()
                .map(|(k, x)| {
                    fit(named_entry_type(fields, value, k), x.clone(), clamp).map(|x| (k.to_owned(), x))
                })
                .collect::<Result<_, _>>()?,
        ))),
        (_, v) => v,
    };
    check(ty, &v)?;
    Ok(v)
}

/// A valid value of the type carrying no information: `nil`, zero clamped into range, empty, false.
fn neutral(ty: &ValueType) -> Value {
    match ty {
        ValueType::Int { min, max } => Value::Int(clamp_i64(0, *min, *max)),
        ValueType::Real { min, max } => Value::Real(clamp_f64(0.0, *min, *max)),
        ValueType::Bool => Value::Bool(false),
        ValueType::DecimalId { min, .. } => Value::Str(min.clone()),
        ValueType::Enum(names) => names.first().map_or(Value::Nil, |n| Value::Enum(n.clone())),
        ValueType::OneOf(variants) => variants
            .iter()
            .find_map(|ty| {
                let v = neutral(ty);
                check(ty, &v).ok().map(|()| v)
            })
            .unwrap_or(Value::Nil),
        ValueType::Map { .. } | ValueType::KeyedMap { .. } => Value::Map(BTreeMap::new()),
        ValueType::NamedMap { fields, .. } => Value::View(View::new(neutral_fields(fields))),
        ValueType::List { .. } => Value::List(Vec::new()),
        ValueType::Array { item, len } => Value::List((0..*len).map(|_| neutral(item)).collect()),
        ValueType::Record(fields) => Value::Record(neutral_fields(fields).collect()),
        _ => Value::Nil,
    }
}

fn neutral_fields(fields: &[Field]) -> impl Iterator<Item = (String, Value)> + '_ {
    fields
        .iter()
        .filter(|(_, t)| !t.accepts_nil())
        .map(|(n, t)| (n.clone(), neutral(t)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use cs_profile::{EngineTables, MemorySource, ProfileSchema};

    use super::*;

    const MANIFEST: &str =
        "name = \"test-profile\"\nversion = \"0.1.0\"\nprofile_api = \"1.1\"\n\n[parts]\nvalues = []\n";
    /// A rule that reports what it was given, so the test sees what the script saw.
    const ECHO: &str = "return { weapon_visuals = function(item)
        return { glow_effect = item.glow_effect, trail_colour = item.trail_colour }
    end }";

    fn host(script: Option<&str>, side: Side) -> ScriptHost {
        let mut source = MemorySource::new().with("profile/profile.toml", MANIFEST);
        if let Some(script) = script {
            source = source.with("profile/rules/glow.luau", script);
        }
        let config = ScriptConfig {
            time_limit_ms: 10_000,
            ..ScriptConfig::default()
        };
        match load_profile(&source, &ProfileSchema::new(), &EngineTables::new(), side, config) {
            Ok((_, host)) => host,
            Err(error) => panic!("load failed:\n{error}"),
        }
    }

    fn weapon(extra: &[(&str, Value)]) -> Value {
        let mut fields = vec![
            ("id".to_owned(), Value::Int(4_001_007)),
            ("upgrade".to_owned(), Value::Int(7)),
        ];
        fields.extend(
            extra
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone())),
        );
        Value::View(View::new(fields))
    }

    fn colour(parts: [i64; 4]) -> Value {
        Value::List(parts.iter().map(|&part| Value::Int(part)).collect())
    }

    /// ITM-082: the upgrade glow is part of the item view, so a rule on either side is given
    /// the glow effect and trail colour the view resolved, as checked fields of its `item`.
    #[test]
    fn itm_082_rules_on_both_sides_see_the_item_views_upgrade_glow_and_trail_colour() {
        // Every engine rule that takes an item takes the combined view.
        let with_item: Vec<_> = engine_signatures()
            .unwrap()
            .into_iter()
            .filter(|signature| signature.inputs.contains(&("item".to_owned(), item_view())))
            .collect();
        assert!(with_item.iter().any(|signature| signature.client_side));
        assert!(with_item.iter().any(|signature| !signature.client_side));

        let glowing = weapon(&[
            ("glow_effect", Value::Int(31)),
            ("trail_colour", colour([200, 40, 10, 255])),
        ]);
        let seen = Value::record([
            ("glow_effect", Value::Int(31)),
            ("trail_colour", colour([200, 40, 10, 255])),
        ]);
        for side in [Side::Server, Side::Client] {
            // A script reads the two fields from the view it is handed.
            let mut scripted = host(Some(ECHO), side);
            assert!(scripted.is_scripted("weapon_visuals"));
            assert_eq!(
                scripted
                    .call("weapon_visuals", std::slice::from_ref(&glowing))
                    .unwrap(),
                seen
            );
            // The default rule returns them too.
            let mut default = host(None, side);
            assert_eq!(
                default
                    .call("weapon_visuals", std::slice::from_ref(&glowing))
                    .unwrap(),
                seen
            );
            // A weapon below the first `min_upgrade` has neither: the fields are absent.
            let plain = weapon(&[]);
            assert_eq!(
                scripted
                    .call("weapon_visuals", std::slice::from_ref(&plain))
                    .unwrap(),
                Value::record::<&str>([])
            );
            assert_eq!(
                default.call("weapon_visuals", &[plain]).unwrap(),
                Value::record::<&str>([])
            );
            // An entry without a trail colour gives the glow alone.
            let glow_only = weapon(&[("glow_effect", Value::Int(31))]);
            assert_eq!(
                scripted.call("weapon_visuals", &[glow_only]).unwrap(),
                Value::record([("glow_effect", Value::Int(31))])
            );
        }

        // The view's glow fields are typed: an effect ID and four colour parts of 0 to 255.
        let view = item_view();
        check(&view, &glowing).unwrap();
        for bad in [
            weapon(&[("glow_effect", Value::Int(-1))]),
            weapon(&[("glow_effect", Value::str("bright"))]),
            weapon(&[("trail_colour", colour([1, 2, 3, 256]))]),
            weapon(&[("trail_colour", Value::List(vec![Value::Int(1); 3]))]),
        ] {
            assert!(check(&view, &bad).is_err(), "{bad:?}");
        }
    }
}
