//! Looks declarations shared by the engine, packer and fixture generator.

use crate::{
    DeclareError, EngineTables, Entry, Profile, ProfileSchema, ProfileValue, RegisterError, ValueType,
};
use cs_formats::{
    character::descriptor::{MAX_SLOT_NAME_BYTES, MAX_SLOTS},
    table::{
        ColumnDef, ColumnType, FloatType, IntType, KeyType, Nullable, ScalarType, Schema, Str, Table, ids,
    },
};

pub const PART_SLOTS: &str = "looks.part_slots";
pub const PLUG_SLOTS: &str = "looks.plug_slots";
pub const FACE_SLOT: &str = "looks.face_slot";
pub const HAIR_SLOT: &str = "looks.hair_slot";
pub const DEFAULT_FACE_SLOT: &str = "face";
pub const DEFAULT_HAIR_SLOT: &str = "hair";
pub const LOOKS: &str = "looks";
pub const MAX_LOOKS_ROWS: usize = 100_000;
const MAX_EFFECTS_ROWS: usize = 100_000;
const PART_SLOT_NAME_BYTES: u32 = 32;

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(Entry::constant(
        PART_SLOTS,
        ValueType::list(ValueType::string(PART_SLOT_NAME_BYTES), 1, 16),
        ProfileValue::List(
            [
                "upper",
                "lower",
                DEFAULT_FACE_SLOT,
                "hands",
                "feet",
                DEFAULT_HAIR_SLOT,
            ]
            .into_iter()
            .map(ProfileValue::from)
            .collect(),
        ),
        "Part slot names in draw order.",
    ))?;
    for (key, default, description) in [
        (
            FACE_SLOT,
            DEFAULT_FACE_SLOT,
            "Part slot filled by the face pattern.",
        ),
        (
            HAIR_SLOT,
            DEFAULT_HAIR_SLOT,
            "Part slot filled by the hair pattern.",
        ),
    ] {
        schema.register(Entry::constant(
            key,
            ValueType::string(PART_SLOT_NAME_BYTES),
            default,
            description,
        ))?;
    }
    schema.register(Entry::constant(
        PLUG_SLOTS,
        ValueType::list(ValueType::string(MAX_SLOT_NAME_BYTES as u32), 0, MAX_SLOTS as u32),
        ProfileValue::List(Vec::new()),
        "Plug slot names in draw order. Empty allows any slot.",
    ))
}

/// Checks the slot-name syntax that the profile's generic string types cannot express.
pub fn validate_profile(profile: &Profile) -> Result<(), String> {
    let check = |key, name: &str| {
        if !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        {
            Ok(())
        } else {
            Err(format!("{key}: invalid part slot {name:?}, expected [a-z0-9_]+"))
        }
    };
    if let Some(slots) = profile.list(PART_SLOTS) {
        for slot in slots {
            if let ProfileValue::Str(name) = slot {
                check(PART_SLOTS, name)?;
            }
        }
    }
    for key in [FACE_SLOT, HAIR_SLOT] {
        if let Some(name) = profile.str(key) {
            check(key, name)?;
        }
    }
    Ok(())
}

pub fn register_tables(tables: &mut EngineTables) -> Result<(), DeclareError> {
    let mut declare = |name: &str, columns| {
        let schema = Schema::new(columns).map_err(|error| DeclareError::Schema {
            table: name.to_owned(),
            error,
        })?;
        tables.declare(name, schema)
    };

    declare(LOOKS, looks_columns())?;
    // TBL-010 schemas only. These two tables provide the targets of the looks references.
    declare(
        "sound",
        vec![
            id_column(),
            asset("asset", &["sound", "music"]).nullable(),
            enumeration("kind", &["ui", "positional", "music"]),
            integer("max_instances", IntType::U8),
        ],
    )?;
    let color = |name| {
        ColumnDef::new(
            name,
            ColumnType::Array {
                item: ScalarType::int(IntType::U8),
                len: 4,
            },
        )
        .with_default(vec![255u8; 4])
    };
    declare(
        "effects",
        vec![
            id_column(),
            string("label", 64).with_default(""),
            asset("effect", &["effect"]).nullable(),
            reference("sound", "sound"),
            float("line_length", 0.0, 100.0).with_default(0.0),
            color("line_head"),
            color("line_tail"),
            ColumnDef::scalar("preload", ScalarType::Bool).with_default(true),
        ],
    )
}

fn looks_columns() -> Vec<ColumnDef> {
    // The compiler rounds f32 cells before applying the bounds.
    let min_dimension = f64::from(0.01_f32);
    let mut columns = vec![
        id_column(),
        string("label", 64).with_default(""),
        asset("character", &["character"]),
        integer("body", IntType::U16).with_default(0),
        string("face_pattern", 255).nullable(),
        string("hair_pattern", 255).nullable(),
        float("radius", min_dimension, 1000.0).nullable(),
        float("height", min_dimension, 1000.0).nullable(),
    ];
    for name in [
        "joint_right",
        "joint_left",
        "joint_right_shield",
        "joint_left_shield",
        "joint_back",
        "joint_flag",
    ] {
        columns.push(
            ColumnDef::scalar(
                name,
                ScalarType::Int {
                    ty: IntType::I16,
                    min: Some(-1),
                    max: Some(1023),
                },
            )
            .with_default(-1),
        );
    }

    columns.extend([
        enumeration("plug_scale", &["own", "by_height"]).with_default("own"),
        asset("effect_plug", &["effect"]).nullable(),
        reference("death_effect", "effects"),
    ]);
    for name in [
        "sound_move",
        "sound_attack",
        "sound_struck",
        "sound_breathe",
        "sound_death_a",
        "sound_death_b",
    ] {
        columns.push(reference(name, "sound"));
    }
    columns.push(float("opacity", 0.0, 1.0).with_default(1.0));
    for (name, default) in [
        ("remove_on_death", false),
        ("selectable", true),
        ("name_always", false),
        ("turns", true),
        ("walk_on", false),
    ] {
        columns.push(ColumnDef::scalar(name, ScalarType::Bool).with_default(default));
    }
    // ENT-084 (Q-2672): an open character's lean in degrees and its speed in degrees per second.
    columns.extend([
        float("open_lean", -180.0, 180.0).with_default(0.0),
        float("lean_speed", 1.0, 3600.0).with_default(45.0),
    ]);
    columns
}

fn id_column() -> ColumnDef {
    integer("id", IntType::U32).key()
}

fn integer(name: &str, ty: IntType) -> ColumnDef {
    ColumnDef::scalar(name, ScalarType::int(ty))
}

fn string(name: &str, max_len: u32) -> ColumnDef {
    ColumnDef::scalar(name, ScalarType::String { max_len })
}

fn float(name: &str, min: f64, max: f64) -> ColumnDef {
    ColumnDef::scalar(
        name,
        ScalarType::Float {
            ty: FloatType::F32,
            min: Some(min),
            max: Some(max),
        },
    )
}

fn asset(name: &str, kinds: &[&str]) -> ColumnDef {
    ColumnDef::scalar(
        name,
        ScalarType::Asset {
            kinds: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
        },
    )
}

fn enumeration(name: &str, values: &[&str]) -> ColumnDef {
    ColumnDef::scalar(
        name,
        ScalarType::Enum {
            values: values.iter().map(|value| (*value).to_owned()).collect(),
        },
    )
}

fn reference(name: &str, table: &str) -> ColumnDef {
    ColumnDef::scalar(
        name,
        ScalarType::Ref {
            table: table.to_owned(),
            key_type: KeyType::U32,
        },
    )
    .nullable()
}

/// Checks table-specific row limits and values after the generic table schema has been checked.
pub fn validate_table(name: &str, table: &Table) -> Result<(), String> {
    let limit = match name {
        LOOKS => MAX_LOOKS_ROWS,
        "effects" => MAX_EFFECTS_ROWS,
        _ => return Ok(()),
    };
    if table.len() > limit {
        return Err(format!(
            "table {name}: {} rows exceed the limit of {limit}",
            table.len()
        ));
    }
    if name == LOOKS {
        let face = table
            .column::<Nullable<Str>>("face_pattern")
            .map_err(|error| error.to_string())?;
        let hair = table
            .column::<Nullable<Str>>("hair_pattern")
            .map_err(|error| error.to_string())?;
        let effect = table
            .column::<Nullable<Str>>("effect_plug")
            .map_err(|error| error.to_string())?;
        for (row, ((face, hair), effect)) in table.rows().zip(face.iter().zip(hair.iter()).zip(effect.iter()))
        {
            for (column, pattern) in [("face_pattern", face), ("hair_pattern", hair)] {
                if let Some(pattern) = pattern
                    && pattern_asset(pattern, 0).is_none()
                {
                    return Err(format!(
                        "table {name}, row key {}, column {column}: expected exactly one {{nn}} and a valid asset ID after substitution",
                        row.key(),
                    ));
                }
            }
            if effect.is_some_and(|asset| !asset.ends_with(".csfxplug")) {
                return Err(format!(
                    "table {name}, row key {}, column effect_plug: expected a .csfxplug asset ID",
                    row.key(),
                ));
            }
        }
    }
    Ok(())
}

/// Substitutes a two-digit number into a looks pattern and checks the resulting asset ID.
pub fn pattern_asset(pattern: &str, number: u32) -> Option<String> {
    let (prefix, suffix) = pattern.split_once("{nn}")?;
    if number > 99 || suffix.contains("{nn}") {
        return None;
    }
    let id = format!("{prefix}{number:02}{suffix}");
    ids::is_valid_asset_id(&id).then_some(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_formats::table::{NoResolver, RowInput, TableBuilder, Value};

    // ENT-021, INP-058, HUD-005: the looks columns the presentation reads, with their types and defaults.
    #[test]
    fn ent_021_looks_declares_the_presentation_columns_and_defaults() {
        use cs_formats::table::InputValue;
        let mut tables = EngineTables::new();
        register_tables(&mut tables).unwrap();
        let schema = tables.get(LOOKS).unwrap();
        for (name, default) in [
            ("remove_on_death", false),
            ("selectable", true),
            ("name_always", false),
            ("turns", true),
            ("walk_on", false),
        ] {
            let column = schema.column(name).unwrap();
            assert_eq!(column.ty.item(), &ScalarType::Bool, "{name}");
            assert_eq!(column.default, Some(InputValue::Bool(default)), "{name}");
            assert!(!column.nullable, "{name}");
        }
        for (name, default, range) in [
            ("open_lean", 0.0, (-180.0, 180.0)),
            ("lean_speed", 45.0, (1.0, 3600.0)),
        ] {
            let column = schema.column(name).unwrap();
            assert_eq!(column.default, Some(InputValue::Float(default)), "{name}");
            assert!(
                matches!(
                    column.ty.item(),
                    ScalarType::Float { ty: FloatType::F32, min: Some(min), max: Some(max) }
                        if (*min, *max) == range
                ),
                "{name}"
            );
        }
        let opacity = schema.column("opacity").unwrap();
        assert_eq!(opacity.default, Some(InputValue::Float(1.0)));
        assert!(matches!(
            opacity.ty.item(),
            ScalarType::Float {
                min: Some(0.0),
                max: Some(1.0),
                ..
            }
        ));
        let plug = schema.column("effect_plug").unwrap();
        assert!(plug.nullable);
        assert!(matches!(plug.ty.item(), ScalarType::Asset { kinds } if kinds == &["effect"]));
        assert!(schema.column("death_effect").is_some());
    }

    #[test]
    fn auf_010_sound_schema_round_trips_a_null_asset() {
        let mut tables = EngineTables::new();
        register_tables(&mut tables).unwrap();
        let schema = tables.get("sound").unwrap();
        let mut builder = TableBuilder::new(schema);
        assert!(
            builder.push_row(
                RowInput::new(())
                    .with("id", 42_u32)
                    .with("kind", "positional")
                    .with("max_instances", 1_u8)
            )
        );
        let bytes = builder.finish(&NoResolver).unwrap().into_bytes();
        let table = Table::from_bytes_expecting(&bytes, schema).unwrap();
        assert_eq!(table.get(42_u32).unwrap().get("asset"), Some(Value::Null));
    }
}
