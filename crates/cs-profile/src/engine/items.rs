//! Item tables, profile options and content validation (ITM-001 to ITM-102).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::str::FromStr;

use cs_formats::table::{
    ColumnDef, ColumnType, Elems, FloatType, IntType, KeyType, Nullable, RowRef, ScalarType, Schema, Str,
    Table, Value, ids,
};

use crate::{
    DeclareError, EffectiveTables, EngineTables, Entry, LoadError, MAX_FILE_BYTES, Problem, ProblemKind,
    Profile, ProfileSchema, ProfileSource, ProfileValue, RegisterError, SourceError, ValueType,
    compiled_table_id, items::condition::Condition,
};

use super::looks::{self, PART_SLOTS};

pub const ITEMS: &str = "items";
pub const ITEM_VARIANTS: &str = "item_variants";
pub const EQUIPMENT_SLOTS: &str = "equipment_slots";
pub const ITEM_LOOKS: &str = "item_looks";
pub const MAX_ITEM_ROWS: usize = 1_000_000;
pub const MAX_EQUIPMENT_SLOTS: usize = 32;
pub const DEFAULT_RIGHT_HAND: u8 = 0;
pub const DEFAULT_LEFT_HAND: u8 = 1;
/// ITM-030 (Q-2609): the most `companions` entries of one `equipment_slots` row.
pub const MAX_COMPANIONS: u32 = 8;
/// ITM-030 (Q-2609): the largest `companions` offset.
pub const MAX_COMPANION_OFFSET: u32 = 100_000;

pub const VARIANT_DIVISOR: &str = "items.variant_divisor";
pub const MISSING_VARIANT: &str = "items.missing_variant";
pub const START_EQUIPMENT: &str = "items.characters.start_equipment";
pub const PLUG_REFERENCE_HEIGHT: &str = "looks.plug_reference_height";
pub const EMISSIVE: &str = "items.emissive";
pub const EMISSIVE_TIMING: &str = "items.emissive_timing";
const MAX_EMISSIVE_ROWS: u32 = 16;
pub const GROUND_LOOK: &str = "ground.look";
pub const GROUND_MODEL: &str = "ground.model";
pub const GROUND_MODEL_SCALE: &str = "ground.model_scale";
pub const GROUND_MODEL_OFFSET: &str = "ground.model_offset";
pub const ITEMS_PROFILE: &str = "profile/items.toml";
const LOOKS_PROFILE: &str = "profile/looks.toml";
const MAX_DIVISOR: u32 = 1_000_000;

const CATEGORIES: &[&str] = &[
    "other",
    "weapon",
    "shield",
    "armour",
    "accessory",
    "consumable",
    "ammunition",
    "currency",
];
const FLAGS: &[&str] = &[
    "no_trade",
    "no_sell",
    "no_store",
    "no_mail",
    "no_repair",
    "break_at_zero",
    "no_destroy",
    "no_drop",
    "no_store_merge",
];

/// Packaging role of each engine item table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemTableRole {
    Both,
    Client,
}

/// Whether item content is available with its client presentation tables and profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemAudience {
    Client,
    Server,
}

pub fn table_role(name: &str) -> Option<ItemTableRole> {
    match name {
        ITEMS | ITEM_VARIANTS | EQUIPMENT_SLOTS => Some(ItemTableRole::Both),
        ITEM_LOOKS => Some(ItemTableRole::Client),
        _ => None,
    }
}

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(Entry::constant(
        VARIANT_DIVISOR,
        ValueType::int(0, i64::from(MAX_DIVISOR)),
        0,
        "Zero disables item variants. Otherwise the divisor is at least two.",
    ))?;
    schema.register(Entry::switch(
        MISSING_VARIANT,
        ValueType::enumeration(&["unknown", "base"]),
        "unknown",
        "How to resolve an item whose variant row is absent.",
    ))?;
    schema.register(Entry::switch(
        START_EQUIPMENT,
        ValueType::enumeration(&["creation", "none"]),
        "creation",
        "Whether new characters wear the equipment from their creation row.",
    ))?;
    schema.register(Entry::constant(
        GROUND_LOOK,
        ValueType::int(0, i64::from(u32::MAX)),
        0,
        "Default ground bundle look.",
    ))?;
    schema.register(Entry::binding(
        GROUND_MODEL,
        super::profile_fields::optional(ValueType::asset_id()),
        crate::ProfileValue::Unset,
        "Optional ground bundle shape.",
    ))?;
    schema.register(Entry::constant(
        GROUND_MODEL_SCALE,
        ValueType::float(0.01, 100.0),
        1.0,
        "Scale of the ground bundle shape.",
    ))?;
    schema.register(Entry::constant(
        GROUND_MODEL_OFFSET,
        ValueType::float(-10.0, 10.0),
        0.0,
        "Ground bundle offset in corpse radii.",
    ))?;
    schema.register(Entry::constant(
        PLUG_REFERENCE_HEIGHT,
        ValueType::float(0.1, 100.0),
        1.8,
        "Reference height in metres for hand plugs scaled by character height.",
    ))?;
    let seconds = || ValueType::float(0.0, 3600.0);
    schema.register(Entry::binding(
        EMISSIVE,
        super::profile_fields::array(
            super::profile_fields::record(
                &[
                    ("when", ValueType::string(4096)),
                    ("mode", ValueType::enumeration(&["pulse", "steady"])),
                ],
                &[("brighten", ValueType::Bool)],
            ),
            MAX_EMISSIVE_ROWS,
        ),
        ProfileValue::List(Vec::new()),
        "Emissive item rows: the first whose item condition holds lights a worn part or hand plug (ITM-087).",
    ))?;
    let timing = EmissiveTiming::default();
    schema.register(Entry::constant(
        EMISSIVE_TIMING,
        super::profile_fields::record(
            &[],
            &[
                ("rise", seconds()),
                ("hold", seconds()),
                ("fall", seconds()),
                ("cycle", seconds()),
            ],
        ),
        ProfileValue::Record(
            [
                ("rise", timing.rise),
                ("hold", timing.hold),
                ("fall", timing.fall),
                ("cycle", timing.cycle),
            ]
            .into_iter()
            .map(|(name, value)| (name.to_owned(), ProfileValue::Float(f64::from(value))))
            .collect(),
        ),
        "Pulse clock of emissive items in seconds: rise, hold, fall and cycle (ITM-087).",
    ))?;
    super::item_server::register_profile(schema)
}

pub fn register_tables(tables: &mut EngineTables) -> Result<(), DeclareError> {
    for (name, columns) in [
        (ITEMS, items_columns()),
        (ITEM_VARIANTS, variant_columns()),
        (EQUIPMENT_SLOTS, equipment_columns()),
        (ITEM_LOOKS, item_looks_columns()),
    ] {
        let schema = Schema::new(columns).map_err(|error| DeclareError::Schema {
            table: name.to_owned(),
            error,
        })?;
        tables.declare(name, schema)?;
    }
    Ok(())
}

fn items_columns() -> Vec<ColumnDef> {
    use IntType::{I32, U8, U16, U32, U64};
    vec![
        bounded_int("id", U32, 1, None).key(),
        ColumnDef::scalar("name", ScalarType::Text),
        ColumnDef::scalar("description", ScalarType::Text).nullable(),
        asset("icon", "texture"),
        enumeration("category", CATEGORIES),
        integer("kind", U16).with_default(0),
        integer("variant_set", U16).nullable(),
        integer("model", U32).nullable(),
        list("slots", ScalarType::int(U8), 8),
        list("blocks", ScalarType::int(U8), 8),
        integer("grade", U8).with_default(0),
        bounded_int("stack_max", U32, 1, Some(2_147_483_647)).with_default(1),
        integer("weight", U32).with_default(0),
        integer("carry_weight", U32).nullable(),
        integer("price", U64).with_default(0),
        integer("durability_max", U32).with_default(0),
        integer("server_durability", U32).nullable(),
        list("races", ScalarType::int(U16), 32),
        list("classes", ScalarType::int(U16), 64),
        integer("level_min", U16).with_default(0),
        integer("level_max", U16).with_default(0),
        integer("attack", I32).with_default(0),
        integer("defence", I32).with_default(0),
        float("attack_interval", 60.0).with_default(0.0),
        float("reach", 100.0).with_default(0.0),
        reference("glow_effect", "effects"),
        trail_colour(),
        reference("hit_effect", "effects"),
        asset("effect_plug", "effect"),
        boolean("effect_plug_gated", false),
        asset("effect_plug_left", "effect"),
        reference("swing_sound", "sound"),
        reference("struck_sound", "sound"),
        integer("use_skill", U32).nullable(),
        flags(),
        bounded_int("capacity", U16, 0, Some(1024)).with_default(0),
        integer("use_consume", U32).with_default(0),
        float("use_cooldown", 86_400.0).with_default(0.0),
        integer("cooldown_group", U16).with_default(0),
        boolean("use_dead", false),
        enumeration("wear", &["auto", "none", "attack", "defence"]),
        integer("lifetime", U32).with_default(0),
        integer("sell_mode", U8).with_default(0),
        enumeration("familiar", &["none", "egg", "familiar"]),
        integer("familiar_kind", U16).nullable(),
        bounded_int("familiar_food", U16, 0, Some(10_000)).with_default(0),
    ]
}

fn variant_columns() -> Vec<ColumnDef> {
    use IntType::{I32, U8, U16, U32};
    vec![
        integer("id", U32).key(),
        ColumnDef::scalar("name", ScalarType::Text).nullable(),
        enumeration("name_mode", &["suffix", "replace"]),
        bounded_int("upgrade", U8, 0, Some(99)).with_default(0),
        integer("rarity", U8).with_default(0),
        integer("grade", U8).with_default(0),
        asset("icon", "texture"),
        integer("model", U32).nullable(),
        integer("attack", I32).with_default(0),
        integer("defence", I32).with_default(0),
        integer("durability_max", U32).with_default(0),
        integer("level_min", U16).with_default(0),
        integer("level_max", U16).with_default(0),
        bounded_int("interval_percent", U16, 0, Some(10_000)).with_default(100),
        float("price_factor", 1000.0).with_default(1.0),
        reference("glow_effect", "effects"),
        trail_colour(),
        reference("hit_effect", "effects"),
        asset("effect_plug", "effect"),
        boolean("effect_plug_gated", false),
        asset("effect_plug_left", "effect"),
        flags(),
    ]
}

fn equipment_columns() -> Vec<ColumnDef> {
    vec![
        // CSTBL keys are u32, i32, u64 or string (TBL-004). Slot numbers still fit in a u8.
        bounded_int("id", IntType::U32, 0, Some(31)).key(),
        ColumnDef::scalar("key", ScalarType::String { max_len: 32 }),
        ColumnDef::scalar("label", ScalarType::Text).nullable(),
        enumeration(
            "role",
            &["other", "right_hand", "left_hand", "body", "back", "costume"],
        ),
        ColumnDef::scalar("part_slot", ScalarType::String { max_len: 32 }).nullable(),
        list("covers", ScalarType::int(IntType::U8), 8),
        // ITM-030 (Q-2609): further parts a worn costume brings, each from the item at its base + `offset`.
        list(
            "companions",
            ScalarType::Record(vec![
                ColumnDef::scalar("part_slot", ScalarType::String { max_len: 32 }),
                bounded_int("offset", IntType::U32, 1, Some(i128::from(MAX_COMPANION_OFFSET))),
            ]),
            MAX_COMPANIONS,
        ),
        boolean("shown", true),
        enumeration("armour_sound", &["none", "upper", "lower"]),
    ]
}

fn item_looks_columns() -> Vec<ColumnDef> {
    vec![
        integer("id", IntType::U32).key(),
        integer("model", IntType::U32),
        integer("body", IntType::U16).with_default(0),
        asset("part", "part"),
        asset("plug", "plug"),
        list("hides", ScalarType::String { max_len: 32 }, 8),
    ]
}

fn integer(name: &str, ty: IntType) -> ColumnDef {
    ColumnDef::scalar(name, ScalarType::int(ty))
}

fn bounded_int(name: &str, ty: IntType, min: i128, max: Option<i128>) -> ColumnDef {
    ColumnDef::scalar(
        name,
        ScalarType::Int {
            ty,
            min: Some(min),
            max,
        },
    )
}

fn float(name: &str, max: f64) -> ColumnDef {
    ColumnDef::scalar(
        name,
        ScalarType::Float {
            ty: FloatType::F32,
            min: Some(0.0),
            max: Some(max),
        },
    )
}

fn asset(name: &str, kind: &str) -> ColumnDef {
    ColumnDef::scalar(
        name,
        ScalarType::Asset {
            kinds: vec![kind.to_owned()],
        },
    )
    .nullable()
}

fn reference(name: &str, table: &str) -> ColumnDef {
    ColumnDef::scalar(name, ScalarType::reference(table, KeyType::U32)).nullable()
}

fn enumeration(name: &str, values: &[&str]) -> ColumnDef {
    let default = values.first().copied().unwrap_or_default();
    ColumnDef::scalar(name, ScalarType::enumeration(values)).with_default(default)
}

fn boolean(name: &str, value: bool) -> ColumnDef {
    ColumnDef::scalar(name, ScalarType::Bool).with_default(value)
}

fn list(name: &str, item: ScalarType, max_items: u32) -> ColumnDef {
    ColumnDef::new(name, ColumnType::List { item, max_items }).with_default(Vec::<u8>::new())
}

fn flags() -> ColumnDef {
    ColumnDef::scalar("flags", ScalarType::flags(FLAGS)).with_default(Vec::<String>::new())
}

fn trail_colour() -> ColumnDef {
    ColumnDef::new(
        "trail_colour",
        ColumnType::Array {
            item: ScalarType::int(IntType::U8),
            len: 4,
        },
    )
    .nullable()
}

/// The combination rule for a profile column shared by both tables (ITM-026).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombineMode {
    Base,
    Variant,
    Add,
    AddIfBase,
    AddIfNegative,
    Override,
    Percent,
}

impl FromStr for CombineMode {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "base" => Ok(Self::Base),
            "variant" => Ok(Self::Variant),
            "add" => Ok(Self::Add),
            "add_if_base" => Ok(Self::AddIfBase),
            "add_if_negative" => Ok(Self::AddIfNegative),
            "override" => Ok(Self::Override),
            "percent" => Ok(Self::Percent),
            _ => Err("expected base, variant, add, add_if_base, add_if_negative, override or percent"),
        }
    }
}

fn numeric(ty: &ColumnType) -> bool {
    matches!(
        ty,
        ColumnType::Scalar(ScalarType::Int { .. } | ScalarType::Float { .. })
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpgradeGlow {
    pub min_upgrade: u8,
    pub glow_effect: u32,
    pub trail_colour: Option<[u8; 4]>,
}

/// How an emissive item row lights its part or plug (ITM-087).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmissiveMode {
    /// Emissive follows the entity's pulse factor.
    Pulse,
    /// Emissive is always 1.
    Steady,
}

/// The material change one `items.emissive` row gives (ITM-087).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Emissive {
    pub mode: EmissiveMode,
    /// Use `modulate2x` in place of `modulate` for the texture stage.
    pub brighten: bool,
}

/// One `items.emissive` row with its condition compiled on the combined item view.
#[derive(Debug, Clone, PartialEq)]
pub struct EmissiveRow {
    pub when: Condition,
    pub emissive: Emissive,
}

/// `items.emissive_timing` in seconds (ITM-087).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmissiveTiming {
    pub rise: f32,
    pub hold: f32,
    pub fall: f32,
    pub cycle: f32,
}

impl Default for EmissiveTiming {
    fn default() -> Self {
        Self {
            rise: 1.0,
            hold: 3.0,
            fall: 5.0,
            cycle: 5.5,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WearOverlay {
    pub at_most: f64,
    pub texture: String,
}

/// Validated engine profile and structured item options. Use this loader for profiles with item options.
#[derive(Debug, Clone)]
pub struct ItemProfile {
    profile: Profile,
    divisor: u32,
    combine: BTreeMap<String, CombineMode>,
    requirements: BTreeMap<String, String>,
    upgrade_glows: Vec<UpgradeGlow>,
    wear_overlays: Vec<WearOverlay>,
    emissive: Vec<EmissiveRow>,
    emissive_timing: EmissiveTiming,
}

impl ItemProfile {
    /// Loads and checks item options along with the rest of the engine profile.
    pub fn load(
        source: &dyn ProfileSource,
        schema: &ProfileSchema,
        tables: &EngineTables,
    ) -> Result<Self, LoadError> {
        Self::load_with(source, tables, |source| Profile::load(source, schema, tables))
    }

    /// Loads structured item options and validates sandbox rule exports (ARCH-055).
    ///
    /// See [`Profile::load_with_rule_exports`] for the callback contract and rule errors.
    pub fn load_with_rule_exports(
        source: &dyn ProfileSource,
        schema: &ProfileSchema,
        tables: &EngineTables,
        read: impl FnMut(&Profile, &str, &[u8]) -> Result<Vec<String>, String>,
    ) -> Result<Self, LoadError> {
        Self::load_with(source, tables, |source| {
            Profile::load_with_rule_exports(source, schema, tables, read)
        })
    }

    fn load_with(
        source: &dyn ProfileSource,
        tables: &EngineTables,
        load_profile: impl FnOnce(&dyn ProfileSource) -> Result<Profile, LoadError>,
    ) -> Result<Self, LoadError> {
        // Keep manifest/API errors first, as in Profile::load.
        let manifest = source.read(crate::MANIFEST_ID, MAX_FILE_BYTES).map_err(|error| {
            let kind = match error {
                SourceError::NotFound(_) => ProblemKind::MissingFile("a profile must have a manifest".into()),
                other => ProblemKind::Source(other),
            };
            one(Problem::file(crate::MANIFEST_ID, kind))
        })?;
        let manifest = crate::Manifest::parse(&manifest).map_err(|problems| LoadError { problems })?;
        let (items_doc, combine, requirements, upgrade_glows) =
            if manifest.parts.values.iter().any(|g| g == ITEMS)
                && let Some(mut doc) = read_options(source, ITEMS_PROFILE)?
            {
                let combine = take_map(&mut doc, "combine", |value| value.parse())?;
                let requirements = take_map(&mut doc, "requirements", |value| {
                    if ids::is_valid_column_name(value) {
                        Ok(value.to_owned())
                    } else {
                        Err("expected an item column name")
                    }
                })?;
                let upgrade_glows = take_entries(&mut doc, ITEMS_PROFILE, "upgrade_glows", 32, upgrade_glow)?;
                (
                    Some(doc.to_string().into_bytes()),
                    combine,
                    requirements,
                    upgrade_glows,
                )
            } else {
                (None, BTreeMap::new(), BTreeMap::new(), Vec::new())
            };
        let (looks_doc, wear_overlays) = if manifest.parts.values.iter().any(|g| g == looks::LOOKS)
            && let Some(mut doc) = read_options(source, LOOKS_PROFILE)?
        {
            let overlays = take_entries(&mut doc, LOOKS_PROFILE, "wear_overlays", 4, wear_overlay)?;
            (Some(doc.to_string().into_bytes()), overlays)
        } else {
            (None, Vec::new())
        };
        let profile = load_profile(&ScalarProfileSource {
            source,
            items_doc,
            looks_doc,
        })?;
        Self::new(
            profile,
            tables,
            combine,
            requirements,
            upgrade_glows,
            wear_overlays,
        )
    }

    /// Adopts an already loaded profile with empty structured options.
    pub fn from_profile(profile: Profile, tables: &EngineTables) -> Result<Self, LoadError> {
        Self::new(
            profile,
            tables,
            BTreeMap::new(),
            BTreeMap::new(),
            Vec::new(),
            Vec::new(),
        )
    }

    fn new(
        profile: Profile,
        tables: &EngineTables,
        combine: BTreeMap<String, CombineMode>,
        requirements: BTreeMap<String, String>,
        upgrade_glows: Vec<UpgradeGlow>,
        wear_overlays: Vec<WearOverlay>,
    ) -> Result<Self, LoadError> {
        let divisor = u32::try_from(profile.int(VARIANT_DIVISOR).unwrap_or_default())
            .ok()
            .filter(|&d| d == 0 || (2..=MAX_DIVISOR).contains(&d))
            .ok_or_else(|| option_error(ITEMS_PROFILE, "variant_divisor", "expected 0 or 2 to 1,000,000"))?;
        validate_combine(profile.tables(), tables, &combine)?;
        if requirements.len() > 16 {
            return Err(option_error(
                ITEMS_PROFILE,
                "requirements",
                "expected at most 16 entries",
            ));
        }
        for (stat, column) in &requirements {
            if !profile
                .tables()
                .schema(ITEMS)
                .and_then(|s| s.column(column))
                .is_some_and(|c| numeric(&c.ty))
            {
                return Err(option_error(
                    ITEMS_PROFILE,
                    &format!("requirements.{stat}"),
                    "expected a numeric items column",
                ));
            }
        }
        if !upgrade_glows.is_sorted_by_key(|glow| glow.min_upgrade) {
            return Err(option_error(
                ITEMS_PROFILE,
                "upgrade_glows",
                "min_upgrade must be ascending",
            ));
        }
        if !wear_overlays.is_sorted_by(|a, b| a.at_most <= b.at_most) {
            return Err(option_error(
                LOOKS_PROFILE,
                "wear_overlays",
                "at_most must be ascending",
            ));
        }
        let emissive = emissive_rows(&profile)?;
        let emissive_timing = emissive_timing(&profile);
        Ok(Self {
            profile,
            divisor,
            combine,
            requirements,
            upgrade_glows,
            wear_overlays,
            emissive,
            emissive_timing,
        })
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    pub fn variant_divisor(&self) -> u32 {
        self.divisor
    }

    pub fn missing_variant_uses_base(&self) -> bool {
        self.profile.str(MISSING_VARIANT) == Some("base")
    }

    pub fn combine_mode(&self, column: &str) -> Option<CombineMode> {
        self.combine.get(column).copied()
    }

    pub fn requirements(&self) -> &BTreeMap<String, String> {
        &self.requirements
    }

    pub fn upgrade_glows(&self) -> &[UpgradeGlow] {
        &self.upgrade_glows
    }

    pub fn wear_overlays(&self) -> &[WearOverlay] {
        &self.wear_overlays
    }

    /// `items.emissive` in order (ITM-087).
    pub fn emissive(&self) -> &[EmissiveRow] {
        &self.emissive
    }

    /// `items.emissive_timing` (ITM-087).
    pub fn emissive_timing(&self) -> EmissiveTiming {
        self.emissive_timing
    }
}

fn record_field<'a>(value: &'a ProfileValue, name: &str) -> Option<&'a ProfileValue> {
    match value {
        ProfileValue::Record(fields) => fields.get(name),
        _ => None,
    }
}

/// Compiles each row's `when` on the combined item view (ITM-087).
fn emissive_rows(profile: &Profile) -> Result<Vec<EmissiveRow>, LoadError> {
    let parse = super::items_ui::conditions::view_parser(profile.tables());
    let file = match profile.origin(EMISSIVE) {
        Some(crate::Origin::File(file)) => file.as_str(),
        _ => ITEMS_PROFILE,
    };
    profile
        .list(EMISSIVE)
        .unwrap_or_default()
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let text = match record_field(row, "when") {
                Some(ProfileValue::Str(text)) => text.as_str(),
                _ => "false",
            };
            let when = parse(text).map_err(|error| {
                option_error(file, &format!("emissive[{index}].when"), &error.to_string())
            })?;
            let mode = match record_field(row, "mode") {
                Some(ProfileValue::Str(mode)) if mode == "steady" => EmissiveMode::Steady,
                _ => EmissiveMode::Pulse,
            };
            let brighten = matches!(record_field(row, "brighten"), Some(ProfileValue::Bool(true)));
            Ok(EmissiveRow {
                when,
                emissive: Emissive { mode, brighten },
            })
        })
        .collect()
}

/// Reads `items.emissive_timing`; an omitted field keeps its default (ITM-087).
fn emissive_timing(profile: &Profile) -> EmissiveTiming {
    let defaults = EmissiveTiming::default();
    let timing = profile.get(EMISSIVE_TIMING);
    let seconds = |name, default: f32| match timing.and_then(|timing| record_field(timing, name)) {
        Some(ProfileValue::Float(value)) => *value as f32,
        Some(ProfileValue::Int(value)) => *value as f32,
        _ => default,
    };
    EmissiveTiming {
        rise: seconds("rise", defaults.rise),
        hold: seconds("hold", defaults.hold),
        fall: seconds("fall", defaults.fall),
        cycle: seconds("cycle", defaults.cycle),
    }
}

fn validate_combine(
    effective: &EffectiveTables,
    engine: &EngineTables,
    combine: &BTreeMap<String, CombineMode>,
) -> Result<(), LoadError> {
    for (name, other) in [(ITEMS, ITEM_VARIANTS), (ITEM_VARIANTS, ITEMS)] {
        let Some(table) = effective.schema(name) else {
            continue;
        };
        for column in table.columns() {
            let column = column.name.as_str();
            let reserved = matches!(column, "base" | "variant");
            let exists_in_other = engine
                .get(other)
                .is_some_and(|schema| schema.column(column).is_some());
            let is_extension = engine
                .get(name)
                .is_some_and(|schema| schema.column(column).is_none());
            if reserved || (exists_in_other && is_extension) {
                return Err(option_error(
                    &crate::schema_file_id(name),
                    column,
                    "column name is reserved by the item view",
                ));
            }
        }
    }

    let mut shared = BTreeSet::new();
    if let (Some(base), Some(variants)) = (effective.schema(ITEMS), effective.schema(ITEM_VARIANTS)) {
        for column in base.columns() {
            let name = column.name.as_str();
            if [ITEMS, ITEM_VARIANTS]
                .iter()
                .any(|table| engine.get(table).is_some_and(|s| s.column(name).is_some()))
            {
                continue;
            }
            let Some(variant) = variants.column(name) else {
                continue;
            };
            let error = |message| option_error(ITEMS_PROFILE, &format!("combine.{name}"), message);
            if column.ty != variant.ty {
                return Err(error(
                    "shared column has different types in items and item_variants",
                ));
            }
            let mode = combine
                .get(name)
                .ok_or_else(|| error("shared profile column requires a combination mode"))?;
            if matches!(
                mode,
                CombineMode::Add | CombineMode::AddIfBase | CombineMode::AddIfNegative | CombineMode::Percent
            ) && !numeric(&column.ty)
            {
                return Err(error("this mode requires a numeric column"));
            }
            shared.insert(name);
        }
    }
    if let Some(name) = combine.keys().find(|name| !shared.contains(name.as_str())) {
        return Err(option_error(
            ITEMS_PROFILE,
            &format!("combine.{name}"),
            "expected a profile column shared by both item tables",
        ));
    }
    Ok(())
}

fn one(problem: Problem) -> LoadError {
    LoadError {
        problems: vec![problem],
    }
}

fn option_error(file: &str, key: &str, message: &str) -> LoadError {
    one(Problem::key(file, key, ProblemKind::Invalid(message.to_owned())))
}

fn read_options(source: &dyn ProfileSource, file: &str) -> Result<Option<toml::Table>, LoadError> {
    match source.read(file, MAX_FILE_BYTES) {
        Err(SourceError::NotFound(_)) => Ok(None),
        Err(error) => Err(one(Problem::file(file, ProblemKind::Source(error)))),
        Ok(bytes) => toml::from_slice(&bytes)
            .map(Some)
            .map_err(|error| one(Problem::file(file, ProblemKind::Syntax(error.to_string())))),
    }
}

// The shared scalar loader still checks the manifest, scalar keys and all schema files.
struct ScalarProfileSource<'a> {
    source: &'a dyn ProfileSource,
    items_doc: Option<Vec<u8>>,
    looks_doc: Option<Vec<u8>>,
}

impl ProfileSource for ScalarProfileSource<'_> {
    fn is_complete(&self) -> bool {
        self.source.is_complete()
    }

    fn includes_client_assets(&self) -> bool {
        self.source.includes_client_assets()
    }

    fn is_excluded(&self, id: &str) -> bool {
        self.source.is_excluded(id)
    }

    fn asset_kind(&self, id: &str) -> Option<cs_pack_core::AssetKind> {
        self.source.asset_kind(id)
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>, SourceError> {
        self.source.list(prefix)
    }

    fn read(&self, id: &str, max_bytes: usize) -> Result<Vec<u8>, SourceError> {
        let doc = match id {
            ITEMS_PROFILE => self.items_doc.as_ref(),
            LOOKS_PROFILE => self.looks_doc.as_ref(),
            _ => None,
        };
        match doc {
            Some(bytes) if bytes.len() > max_bytes => Err(SourceError::TooLarge {
                id: id.to_owned(),
                len: bytes.len() as u64,
                max: max_bytes,
            }),
            Some(bytes) => Ok(bytes.clone()),
            None => self.source.read(id, max_bytes),
        }
    }
}

fn take_map<T>(
    doc: &mut toml::Table,
    name: &str,
    parse: impl Fn(&str) -> Result<T, &'static str>,
) -> Result<BTreeMap<String, T>, LoadError> {
    let Some(value) = doc.remove(name) else {
        return Ok(BTreeMap::new());
    };
    let toml::Value::Table(values) = value else {
        return Err(option_error(ITEMS_PROFILE, name, "expected a table"));
    };
    values
        .into_iter()
        .map(|(key, value)| {
            let error = |message| option_error(ITEMS_PROFILE, &format!("{name}.{key}"), message);
            if !ids::is_valid_column_name(&key) {
                return Err(error("invalid key"));
            }
            let value = parse(value.as_str().ok_or_else(|| error("expected a string"))?).map_err(error)?;
            Ok((key, value))
        })
        .collect()
}

fn take_entries<T>(
    doc: &mut toml::Table,
    file: &str,
    name: &str,
    max: usize,
    parse: impl Fn(&toml::Table) -> Result<T, (&'static str, &'static str)>,
) -> Result<Vec<T>, LoadError> {
    let Some(value) = doc.remove(name) else {
        return Ok(Vec::new());
    };
    let entries = value
        .as_array()
        .filter(|a| a.len() <= max)
        .ok_or_else(|| option_error(file, name, &format!("expected an array of at most {max} tables")))?;
    entries
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            let path = format!("{name}[{i}]");
            let entry = entry
                .as_table()
                .ok_or_else(|| option_error(file, &path, "expected a table"))?;
            parse(entry).map_err(|(field, message)| option_error(file, &format!("{path}.{field}"), message))
        })
        .collect()
}

fn upgrade_glow(table: &toml::Table) -> Result<UpgradeGlow, (&'static str, &'static str)> {
    if table
        .keys()
        .any(|key| !matches!(key.as_str(), "min_upgrade" | "glow_effect" | "trail_colour"))
    {
        return Err(("entry", "unknown upgrade glow field"));
    }
    let integer = |key| table.get(key).and_then(toml::Value::as_integer);
    let min_upgrade = integer("min_upgrade")
        .and_then(|n| u8::try_from(n).ok())
        .filter(|&n| n <= 99)
        .ok_or(("min_upgrade", "expected an integer from 0 to 99"))?;
    let glow_effect = integer("glow_effect")
        .and_then(|n| u32::try_from(n).ok())
        .ok_or(("glow_effect", "expected a u32 effect ID"))?;
    let trail_colour = table
        .get("trail_colour")
        .map(|value| {
            let parse = || -> Option<[u8; 4]> {
                let values = value.as_array()?;
                let [r, g, b, a] = values.as_slice() else {
                    return None;
                };
                let byte = |v: &toml::Value| u8::try_from(v.as_integer()?).ok();
                Some([byte(r)?, byte(g)?, byte(b)?, byte(a)?])
            };
            parse().ok_or(("trail_colour", "expected four integers from 0 to 255"))
        })
        .transpose()?;
    Ok(UpgradeGlow {
        min_upgrade,
        glow_effect,
        trail_colour,
    })
}

fn wear_overlay(table: &toml::Table) -> Result<WearOverlay, (&'static str, &'static str)> {
    if table
        .keys()
        .any(|key| !matches!(key.as_str(), "at_most" | "texture"))
    {
        return Err(("entry", "unknown wear overlay field"));
    }
    let at_most = table
        .get("at_most")
        .and_then(|v| {
            v.as_float().or_else(|| match v.as_integer()? {
                0 => Some(0.0),
                1 => Some(1.0),
                _ => None,
            })
        })
        .filter(|v| (0.0..=1.0).contains(v))
        .ok_or(("at_most", "expected a number from 0 to 1"))?;
    let texture = table
        .get("texture")
        .and_then(toml::Value::as_str)
        .filter(|id| ids::is_valid_asset_id(id))
        .ok_or(("texture", "expected a texture asset ID"))?
        .to_owned();
    Ok(WearOverlay { at_most, texture })
}

/// Item content available to a build or runtime. A server package can omit client-only tables.
#[derive(Debug, Clone, Copy, Default)]
pub struct ItemTables<'a> {
    pub items: Option<&'a Table>,
    pub variants: Option<&'a Table>,
    pub equipment_slots: Option<&'a Table>,
    pub item_looks: Option<&'a Table>,
    pub effects: Option<&'a Table>,
}

#[derive(Debug, thiserror::Error)]
pub enum ItemContentError {
    #[error("{file}: table {table}, row key {key}, column {column}: {message}")]
    Cell {
        file: String,
        table: &'static str,
        key: u32,
        column: &'static str,
        message: String,
    },
    #[error("{file}: table {table}: {message}")]
    Table {
        file: String,
        table: &'static str,
        message: String,
    },
    #[error("{0}")]
    Profile(#[from] LoadError),
}

fn cell(table: &'static str, key: u32, column: &'static str, message: impl Into<String>) -> ItemContentError {
    ItemContentError::Cell {
        file: compiled_table_id(table),
        table,
        key,
        column,
        message: message.into(),
    }
}

fn table_error(table: &'static str, message: impl Into<String>) -> ItemContentError {
    ItemContentError::Table {
        file: compiled_table_id(table),
        table,
        message: message.into(),
    }
}

fn checked_column<'a, C: cs_formats::table::Bindable>(
    name: &'static str,
    table: &'a Table,
    column: &str,
) -> Result<cs_formats::table::TypedColumn<'a, C>, ItemContentError> {
    table
        .column::<C>(column)
        .map_err(|error| table_error(name, error.to_string()))
}

type LookIndex = BTreeMap<(u32, u16), usize>;

/// The rows an item number resolves to (ITM-001).
#[derive(Debug, Clone, Copy)]
pub struct ItemRows<'t> {
    /// The `items` row of the base key.
    pub base: RowRef<'t>,
    /// The variant number and its `item_variants` row, when that row exists.
    pub variant: Option<(u32, RowRef<'t>)>,
    /// The base row has a variant set but the variant row is missing (`items.missing_variant` = `base`).
    pub missing_variant: bool,
}

/// A full item number that could not be resolved from the supplied tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("unknown item number {0}")]
pub struct UnresolvedItemNumber(pub u32);

/// Splits an item number into its base key and variant number and finds their rows (ITM-001). Returns the
/// unresolved item number on failure (ITM-002). A pure function of the number and the tables (ITM-003).
pub fn resolve_rows<'t>(
    items: Option<&'t Table>,
    variants: Option<&'t Table>,
    divisor: u32,
    missing_variant_uses_base: bool,
    number: u32,
) -> Result<ItemRows<'t>, UnresolvedItemNumber> {
    let unresolved = UnresolvedItemNumber(number);
    if number == 0 {
        return Err(unresolved);
    }
    let variant_number = number.checked_rem(divisor).unwrap_or_default();
    let base = items
        .and_then(|table| table.get(number - variant_number))
        .ok_or(unresolved)?;
    let (variant, missing_variant) = if divisor > 0 {
        if let Some(Value::UInt(set)) = base.get("variant_set") {
            let key = u32::from(u16::try_from(set).map_err(|_| unresolved)?)
                .checked_mul(divisor)
                .and_then(|key| key.checked_add(variant_number))
                .ok_or(unresolved)?;
            let variant = variants.and_then(|table| table.get(key));
            if variant.is_none() && !missing_variant_uses_base {
                return Err(unresolved);
            }
            (variant, variant.is_none())
        } else {
            if variant_number != 0 {
                return Err(unresolved);
            }
            (None, false)
        }
    } else {
        (None, false)
    };
    Ok(ItemRows {
        base,
        variant: variant.map(|row| (variant_number, row)),
        missing_variant,
    })
}

/// Checks cross-column and cross-table item constraints after the effective schemas have been checked.
/// Returns the lookup index into the supplied `item_looks` table (ITM-061).
///
/// The packer should supply the winning effects table when validating visual references. Server loads
/// can omit it along with the other client-only tables.
pub fn validate_tables(
    profile: &ItemProfile,
    tables: ItemTables<'_>,
    audience: ItemAudience,
    mut warn: impl FnMut(ItemContentError),
) -> Result<LookIndex, ItemContentError> {
    for (name, table, max) in [
        (ITEMS, tables.items, MAX_ITEM_ROWS),
        (ITEM_VARIANTS, tables.variants, MAX_ITEM_ROWS),
        (EQUIPMENT_SLOTS, tables.equipment_slots, MAX_EQUIPMENT_SLOTS),
        (ITEM_LOOKS, tables.item_looks, MAX_ITEM_ROWS),
    ] {
        if let Some(table) = table
            && table.len() > max
        {
            return Err(table_error(
                name,
                format!("{} rows exceed the limit of {max}", table.len()),
            ));
        }
    }

    let part_slots = profile.profile().list(PART_SLOTS).unwrap_or_default();
    let part_slots = part_slots
        .iter()
        .filter_map(|value| match value {
            crate::ProfileValue::Str(name) => Some(name.as_str()),
            _ => None,
        })
        .collect::<HashSet<_>>();

    let has_part_slots = audience == ItemAudience::Client
        || matches!(profile.profile().origin(PART_SLOTS), Some(crate::Origin::File(_)));
    let slot_ids = validate_slots(tables.equipment_slots, has_part_slots.then_some(&part_slots))?;
    let divisor = profile.variant_divisor();
    // ITM-011 (Q-968): a variant row warns only when no weapon or shield uses its set.
    let mut weapon_sets = HashSet::new();
    if let Some(table) = tables.items {
        let ids = checked_column::<u32>(ITEMS, table, "id")?;
        let sets = checked_column::<Nullable<u16>>(ITEMS, table, "variant_set")?;
        let slots = checked_column::<Elems<u8>>(ITEMS, table, "slots")?;
        let blocks = checked_column::<Elems<u8>>(ITEMS, table, "blocks")?;
        let stack = checked_column::<u32>(ITEMS, table, "stack_max")?;
        let visuals = VisualColumns::bind(ITEMS, table, tables.effects, audience)?;
        for row in table.rows() {
            let i = row.index();
            let id = ids.get(i).unwrap_or_default();
            if divisor > 0 && !id.is_multiple_of(divisor) {
                return Err(cell(ITEMS, id, "id", format!("must be a multiple of {divisor}")));
            }
            let set = sets.get(i).flatten();
            if let Some(set) = set
                && (u64::from(set) + 1) * u64::from(divisor) > (1_u64 << 32)
            {
                return Err(cell(ITEMS, id, "variant_set", "variant keys would exceed u32"));
            }

            let worn = slots.get(i);
            for (column, values) in [("slots", slots.get(i)), ("blocks", blocks.get(i))] {
                for slot in values.iter().flat_map(|values| values.iter()) {
                    if !slot_ids.contains(&slot) {
                        return Err(cell(ITEMS, id, column, format!("unknown equipment slot {slot}")));
                    }
                    if column == "blocks" && worn.is_some_and(|worn| worn.iter().any(|id| id == slot)) {
                        return Err(cell(
                            ITEMS,
                            id,
                            column,
                            format!("slot {slot} occurs in both slots and blocks"),
                        ));
                    }
                }
            }
            if enum_name(row, "familiar") == Some("familiar") && stack.get(i) != Some(1) {
                return Err(cell(ITEMS, id, "stack_max", "a familiar must have stack_max 1"));
            }
            let weapon = matches!(enum_name(row, "category"), Some("weapon" | "shield"));
            if weapon
                && divisor > 0
                && let Some(set) = set
            {
                weapon_sets.insert(u32::from(set));
            }
            visuals.check(id, i, !weapon, &mut warn)?;
        }
    }
    if divisor > 0
        && let Some(table) = tables.variants
    {
        let ids = checked_column::<u32>(ITEM_VARIANTS, table, "id")?;
        let visuals = VisualColumns::bind(ITEM_VARIANTS, table, tables.effects, audience)?;
        for (i, id) in ids.iter().enumerate() {
            let set = id / divisor;
            if u16::try_from(set).is_err() {
                return Err(cell(
                    ITEM_VARIANTS,
                    id,
                    "id",
                    "variant key implies a set outside u16",
                ));
            }
            visuals.check(id, i, !weapon_sets.contains(&set), &mut warn)?;
        }
    }
    if audience == ItemAudience::Client || tables.effects.is_some() {
        for (index, glow) in profile.upgrade_glows().iter().enumerate() {
            if !tables
                .effects
                .and_then(|effects| effects.get(glow.glow_effect))
                .is_some_and(is_glow)
            {
                return Err(option_error(
                    ITEMS_PROFILE,
                    &format!("upgrade_glows[{index}].glow_effect"),
                    "expected an effect row naming a .csglow",
                )
                .into());
            }
        }
    }

    tables
        .item_looks
        .map_or_else(|| Ok(BTreeMap::new()), |table| index_looks(table, &part_slots))
}

fn enum_name<'a>(row: cs_formats::table::RowRef<'a>, column: &str) -> Option<&'a str> {
    match row.get(column)? {
        cs_formats::table::Value::Enum { name, .. } => Some(name),
        _ => None,
    }
}

/// ITM-030 (Q-2609): the entries of an `equipment_slots` row's `companions` value, in order, as (part slot,
/// offset). An entry missing a field is left out.
#[must_use]
pub fn slot_companions<'a>(value: &Value<'a>) -> Vec<(&'a str, u32)> {
    let Value::List(entries) = value else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let (mut part, mut offset) = (None, None);
            for (name, value) in entry.record_fields()? {
                match (name, value) {
                    ("part_slot", Value::Str(slot)) => part = Some(*slot),
                    ("offset", Value::UInt(number)) => offset = u32::try_from(*number).ok(),
                    _ => {}
                }
            }
            Some((part?, offset?))
        })
        .collect()
}

fn validate_slots(
    slots: Option<&Table>,
    part_slots: Option<&HashSet<&str>>,
) -> Result<BTreeSet<u8>, ItemContentError> {
    let Some(table) = slots else {
        return Ok(BTreeSet::from([DEFAULT_RIGHT_HAND, DEFAULT_LEFT_HAND]));
    };
    let ids = checked_column::<u32>(EQUIPMENT_SLOTS, table, "id")?;
    let keys = checked_column::<Str>(EQUIPMENT_SLOTS, table, "key")?;
    let parts = checked_column::<Nullable<Str>>(EQUIPMENT_SLOTS, table, "part_slot")?;
    let covers = checked_column::<Elems<u8>>(EQUIPMENT_SLOTS, table, "covers")?;
    let mut names = HashSet::new();
    let mut hands = HashSet::new();
    let mut armour_sounds = HashSet::new();
    let mut result = BTreeSet::new();
    for (i, id) in ids.iter().enumerate() {
        let error = |column, message| cell(EQUIPMENT_SLOTS, id, column, message);
        let Some(slot) = u8::try_from(id).ok().filter(|&n| n < MAX_EQUIPMENT_SLOTS as u8) else {
            return Err(error("id", "expected a slot number from 0 to 31"));
        };
        result.insert(slot);
        let key = keys.get(i).unwrap_or_default();
        if !ids::is_valid_symbol(key) || key.len() > 32 {
            return Err(error("key", "expected 1 to 32 bytes from [a-z0-9_]"));
        }
        if !names.insert(key) {
            return Err(error("key", "duplicate equipment key"));
        }
        let Some(row) = table.row(i) else { continue };
        let role = enum_name(row, "role").unwrap_or_default();
        if matches!(role, "right_hand" | "left_hand") && !hands.insert(role) {
            return Err(error("role", "duplicate hand role"));
        }
        match (role, parts.get(i).flatten()) {
            ("body", None) => return Err(error("part_slot", "body slots require a part slot")),
            ("body" | "costume", Some(part))
                if !ids::is_valid_symbol(part) || part_slots.is_some_and(|slots| !slots.contains(part)) =>
            {
                return Err(cell(
                    EQUIPMENT_SLOTS,
                    id,
                    "part_slot",
                    format!("unknown part slot {part:?}"),
                ));
            }
            ("body" | "costume", _) | (_, None) => {}
            _ => {
                return Err(error(
                    "part_slot",
                    "only body and costume slots may name a part slot",
                ));
            }
        }
        let covered_slots = covers.get(i);
        for covered in covered_slots.iter().flat_map(|values| values.iter()) {
            if role != "costume" {
                return Err(error("covers", "only costume slots may cover slots"));
            }
            let covered_role = table
                .get(u32::from(covered))
                .and_then(|row| enum_name(row, "role"));
            if !covered_role.is_some_and(|role| role != "costume") {
                return Err(cell(
                    EQUIPMENT_SLOTS,
                    id,
                    "covers",
                    format!("slot {covered} must name an existing non-costume slot"),
                ));
            }
        }
        // ITM-031 (Q-2609): companions only on costume rows, each naming a part slot of `looks.part_slots`, none
        // twice nor the row's own part slot.
        let companions = row
            .get("companions")
            .map(|value| slot_companions(&value))
            .unwrap_or_default();
        let mut named = HashSet::new();
        for (index, (part, _)) in companions.iter().enumerate() {
            let problem = if role != "costume" {
                "only costume slots may bring companion parts".to_owned()
            } else if !ids::is_valid_symbol(part) || part_slots.is_some_and(|slots| !slots.contains(part)) {
                format!("companions[{index}]: unknown part slot {part:?}")
            } else if parts.get(i).flatten() == Some(*part) {
                format!("companions[{index}]: {part:?} is the slot's own part slot")
            } else if !named.insert(*part) {
                format!("companions[{index}]: part slot {part:?} named twice")
            } else {
                continue;
            };
            return Err(cell(EQUIPMENT_SLOTS, id, "companions", problem));
        }
        if let Some(sound @ ("upper" | "lower")) = enum_name(row, "armour_sound")
            && !armour_sounds.insert(sound)
        {
            return Err(error("armour_sound", "duplicate armour sound role"));
        }
    }
    Ok(result)
}

struct VisualColumns<'a> {
    name: &'static str,
    effects: Option<&'a Table>,
    check_effects: bool,
    glow: cs_formats::table::TypedColumn<'a, Nullable<u32>>,
    trail: cs_formats::table::TypedColumn<'a, Nullable<Elems<u8>>>,
    hit: cs_formats::table::TypedColumn<'a, Nullable<u32>>,
    plug: cs_formats::table::TypedColumn<'a, Nullable<Str>>,
    /// The left-hand effect plug (ITM-081, Q-1878).
    plug_left: cs_formats::table::TypedColumn<'a, Nullable<Str>>,
}

impl<'a> VisualColumns<'a> {
    fn bind(
        name: &'static str,
        table: &'a Table,
        effects: Option<&'a Table>,
        audience: ItemAudience,
    ) -> Result<Self, ItemContentError> {
        Ok(Self {
            name,
            effects,
            check_effects: audience == ItemAudience::Client || effects.is_some(),
            glow: checked_column(name, table, "glow_effect")?,
            trail: checked_column(name, table, "trail_colour")?,
            hit: checked_column(name, table, "hit_effect")?,
            plug: checked_column(name, table, "effect_plug")?,
            plug_left: checked_column(name, table, "effect_plug_left")?,
        })
    }

    fn check(
        &self,
        id: u32,
        i: usize,
        non_weapon: bool,
        warn: &mut impl FnMut(ItemContentError),
    ) -> Result<(), ItemContentError> {
        let name = self.name;
        let glow = self.glow.get(i).flatten();
        if self.check_effects {
            let effect = |id| self.effects.and_then(|effects| effects.get(id));
            if let Some(glow) = glow
                && !effect(glow).is_some_and(is_glow)
            {
                return Err(cell(
                    name,
                    id,
                    "glow_effect",
                    format!("effect {glow} must name a .csglow asset"),
                ));
            }
            if let Some(hit) = self.hit.get(i).flatten() {
                let row = effect(hit)
                    .ok_or_else(|| cell(name, id, "hit_effect", format!("unknown effect {hit}")))?;
                if is_glow(row) {
                    return Err(cell(name, id, "hit_effect", format!("effect {hit} names a glow")));
                }
            }
        }
        for (column, plug) in [("effect_plug", &self.plug), ("effect_plug_left", &self.plug_left)] {
            if plug.get(i).flatten().is_some_and(|id| !id.ends_with(".csfxplug")) {
                return Err(cell(name, id, column, "expected a .csfxplug asset ID"));
            }
        }
        if non_weapon {
            for (column, present) in [
                ("glow_effect", glow.is_some()),
                ("trail_colour", self.trail.get(i).flatten().is_some()),
            ] {
                if present {
                    warn(cell(
                        name,
                        id,
                        column,
                        "used by an item outside the weapon and shield categories",
                    ));
                }
            }
        }
        Ok(())
    }
}

fn is_glow(row: cs_formats::table::RowRef<'_>) -> bool {
    matches!(row.get("effect"), Some(cs_formats::table::Value::Asset(asset)) if asset.ends_with(".csglow"))
}

fn index_looks(table: &Table, part_slots: &HashSet<&str>) -> Result<LookIndex, ItemContentError> {
    let ids = checked_column::<u32>(ITEM_LOOKS, table, "id")?;
    let models = checked_column::<u32>(ITEM_LOOKS, table, "model")?;
    let bodies = checked_column::<u16>(ITEM_LOOKS, table, "body")?;
    let parts = checked_column::<Nullable<Str>>(ITEM_LOOKS, table, "part")?;
    let plugs = checked_column::<Nullable<Str>>(ITEM_LOOKS, table, "plug")?;
    let hides = checked_column::<Elems<Str>>(ITEM_LOOKS, table, "hides")?;
    let mut index = BTreeMap::new();
    for (i, id) in ids.iter().enumerate() {
        let model = models.get(i).unwrap_or_default();
        let body = bodies.get(i).unwrap_or_default();
        if index.insert((model, body), i).is_some() {
            return Err(cell(
                ITEM_LOOKS,
                id,
                "body",
                format!("duplicate model {model}, body {body}"),
            ));
        }
        if parts.get(i).flatten().is_none() && plugs.get(i).flatten().is_none() {
            return Err(cell(
                ITEM_LOOKS,
                id,
                "part",
                "at least one of part or plug is required",
            ));
        }
        let hidden_slots = hides.get(i);
        for slot in hidden_slots.iter().flat_map(|values| values.iter()) {
            if !part_slots.contains(slot) {
                return Err(cell(
                    ITEM_LOOKS,
                    id,
                    "hides",
                    format!("unknown part slot {slot:?}"),
                ));
            }
        }
    }
    Ok(index)
}

#[cfg(test)]
mod tests {
    use crate::engine::{engine_tables, looks, profile_schema};

    use super::*;

    #[test]
    fn loads_rule_assets_with_an_export_reader() {
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let file = "profile/rules/custom/damage.luau";
        let chunk = "return { damage = function(...) return 1 end }";
        let mut source = crate::MemorySource::new();
        source
            .insert(
                crate::MANIFEST_ID,
                "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n",
            )
            .insert(file, chunk);

        let error = ItemProfile::load(&source, &schema, &tables)
            .unwrap_err()
            .to_string();
        assert!(error.contains(file), "{error}");
        assert!(
            error.contains("loading a rule asset requires a Luau sandbox"),
            "{error}"
        );

        let profile = ItemProfile::load_with_rule_exports(&source, &schema, &tables, |_, id, bytes| {
            assert_eq!(id, file);
            assert_eq!(bytes, chunk.as_bytes());
            Ok(vec!["damage".into()])
        })
        .unwrap();
        assert_eq!(profile.profile().rule_bindings()["damage"], file);
    }

    // T-ARCH-04 / T-TBL-02 exercise the shared registries with the M3 hooks wired in.
    #[test]
    fn m3_registrars_preserve_existing_schema_and_tables() {
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        assert!(schema.entry(looks::PART_SLOTS).is_some());
        assert!(schema.entry(VARIANT_DIVISOR).is_some());
        for table in [
            ITEMS,
            ITEM_VARIANTS,
            EQUIPMENT_SLOTS,
            ITEM_LOOKS,
            "effects",
            "sound",
        ] {
            assert!(tables.get(table).is_some(), "missing engine table {table}");
        }
    }

    #[test]
    fn carry_weight_is_a_nullable_u32_without_default_after_weight() {
        let tables = engine_tables().unwrap();
        let items = tables.get(ITEMS).expect("engine table items");
        let column = items.column("carry_weight").expect("items.carry_weight");
        assert_eq!(
            column.ty,
            ColumnType::Scalar(ScalarType::Int {
                ty: IntType::U32,
                min: None,
                max: None,
            })
        );
        assert!(column.nullable, "carry_weight must be nullable");
        assert_eq!(column.default, None, "carry_weight has no default value");
        assert!(!column.key);
        let names: Vec<&str> = items.columns().iter().map(|c| c.name.as_str()).collect();
        let weight = names.iter().position(|n| *n == "weight").expect("items.weight");
        assert_eq!(names.get(weight + 1), Some(&"carry_weight"), "{names:?}");
    }

    /// ISV-012, ITM-010 (Q-2024): `server_durability` is a nullable u32 without a default, after `durability_max`. A
    /// row without it holds null (a new instance then takes `durability_max`); any u32 compiles, and a negative,
    /// wider or non-integer value is refused.
    #[test]
    fn isv_012_q2024_server_durability_is_a_nullable_u32_without_default() {
        use cs_formats::table::{
            NoResolver,
            source::{SourceFormat, SourceOptions, compile_format},
        };

        let tables = engine_tables().unwrap();
        let items = tables.get(ITEMS).expect("engine table items");
        let column = items
            .column("server_durability")
            .expect("items.server_durability");
        assert_eq!(
            column.ty,
            ColumnType::Scalar(ScalarType::Int {
                ty: IntType::U32,
                min: None,
                max: None,
            })
        );
        assert!(column.nullable, "server_durability must be nullable");
        assert_eq!(column.default, None, "server_durability has no default value");
        assert!(!column.key);
        let names: Vec<&str> = items.columns().iter().map(|c| c.name.as_str()).collect();
        let max = names
            .iter()
            .position(|n| *n == "durability_max")
            .expect("items.durability_max");
        assert_eq!(names.get(max + 1), Some(&"server_durability"), "{names:?}");

        let compile = |extra: &str| {
            let text = format!("[[row]]\nid = 1\nname = 'item.test'\ndurability_max = 500\n{extra}");
            compile_format(
                items,
                "tables/items.toml",
                text.as_bytes(),
                SourceFormat::Toml,
                &NoResolver,
                &SourceOptions::default(),
            )
        };
        let value = |extra: &str| {
            let compiled = compile(extra).unwrap_or_else(|errors| panic!("{extra:?}: {errors:?}"));
            let table = Table::from_bytes(&compiled.bytes).unwrap();
            let value = table
                .value_by_name(0, "server_durability")
                .map(|value| match value {
                    Value::Null => None,
                    Value::UInt(value) => Some(value),
                    other => panic!("unexpected {other:?}"),
                });
            value.expect("the column is present")
        };
        assert_eq!(value(""), None);
        assert_eq!(value("server_durability = 700"), Some(700));
        assert_eq!(value("server_durability = 4294967295"), Some(u64::from(u32::MAX)));
        for refused in ["-1", "4294967296", "'700'", "7.5"] {
            assert!(
                compile(&format!("server_durability = {refused}")).is_err(),
                "server_durability = {refused} must be refused"
            );
        }
    }
}
