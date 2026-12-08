//! Synthetic profile and source tables for the character's slots and equipment.

use cs_formats::table::source::{self, SourceFormat, SourceOptions};
use cs_formats::table::{NoResolver, RefResolver, Table};
use cs_profile::engine::{engine_tables, items, looks, profile_schema};
use cs_profile::{MemorySource, Profile};

use crate::character::{PART_SLOTS, PLUG_SLOTS};
use crate::error::Error;
use crate::textures::GeneratedFile;

const PROFILE_MANIFEST: &str = r#"
name = "synthetic"
version = "1.0.0"
profile_api = "1.0"

[parts]
values = ["looks"]
"#;

const EQUIPMENT_SLOTS_DATA: &str = r#"
[[row]]
id = 0
key = "right_hand"
role = "right_hand"

[[row]]
id = 1
key = "back"
role = "back"

[[row]]
id = 2
key = "mantle"
role = "costume"
"#;

const ITEMS_DATA: &str = r#"
[[row]]
id = 1001
name = "item.synthetic_blade"
category = "weapon"
model = 1
slots = [0]
weight = 3500
trail_colour = [255, 224, 160, 255]

[[row]]
id = 2001
name = "item.simple_cloak"
category = "armour"
model = 2
slots = [1]
weight = 1200

[[row]]
id = 2002
name = "item.cloth_mantle"
category = "armour"
model = 3
slots = [2]
weight = 1500
"#;

const ITEM_LOOKS_DATA: &str = r#"
[[row]]
id = 1
model = 1
plug = "characters/hero/sword.csplug"

[[row]]
id = 2
model = 2
plug = "characters/hero/cloak_simple.csplug"

[[row]]
id = 3
model = 3
plug = "characters/hero/cloak_cloth.csplug"
"#;

/// Generates the profile and engine table sources, compiling and validating them as a self-check.
pub(crate) fn generate_all() -> Result<Vec<GeneratedFile>, Error> {
    let looks = format!("part_slots = {PART_SLOTS:?}\nplug_slots = {PLUG_SLOTS:?}\n");
    let profile_files = [
        ("profile/profile.toml", PROFILE_MANIFEST),
        ("profile/looks.toml", looks.as_str()),
    ];

    let mut memory = MemorySource::new();
    for (id, text) in profile_files {
        memory.insert(id, text.as_bytes().to_vec());
    }
    let options = load_profile(&memory)?;
    let profile = options.profile();
    let item_table = compile(profile, items::ITEMS, ITEMS_DATA, &NoResolver)?;
    let equipment_slots = compile(profile, items::EQUIPMENT_SLOTS, EQUIPMENT_SLOTS_DATA, &NoResolver)?;
    let item_looks = compile(profile, items::ITEM_LOOKS, ITEM_LOOKS_DATA, &NoResolver)?;
    items::validate_tables(
        &options,
        items::ItemTables {
            items: Some(&item_table),
            equipment_slots: Some(&equipment_slots),
            item_looks: Some(&item_looks),
            ..items::ItemTables::default()
        },
        items::ItemAudience::Client,
        |_| {},
    )
    .map_err(|error| Error::ProfileOrTable {
        asset_id: "tables/items.toml".into(),
        message: error.to_string(),
    })?;

    Ok(profile_files
        .into_iter()
        .chain([
            ("tables/equipment_slots.toml", EQUIPMENT_SLOTS_DATA),
            ("tables/items.toml", ITEMS_DATA),
            ("tables/item_looks.toml", ITEM_LOOKS_DATA),
        ])
        .map(|(id, text)| GeneratedFile {
            id: id.into(),
            bytes: text.as_bytes().to_vec(),
        })
        .collect())
}

pub(crate) fn compile(
    profile: &Profile,
    name: &str,
    data: &str,
    resolver: &impl RefResolver,
) -> Result<Table, Error> {
    let path = format!("tables/{name}.toml");
    let error = |message| Error::ProfileOrTable {
        asset_id: path.clone(),
        message,
    };
    let schema = profile
        .tables()
        .schema(name)
        .ok_or_else(|| error(format!("missing effective schema for {name}")))?;
    let compiled = source::compile_format(
        schema,
        &path,
        data.as_bytes(),
        SourceFormat::Toml,
        resolver,
        &SourceOptions::default(),
    )
    .map_err(|errors| {
        error(
            errors
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        )
    })?;
    let table = Table::from_bytes_expecting(&compiled.bytes, schema).map_err(|e| error(e.to_string()))?;
    looks::validate_table(name, &table).map_err(error)?;
    Ok(table)
}

fn profile_error(error: impl std::fmt::Display) -> Error {
    Error::ProfileOrTable {
        asset_id: "profile/profile.toml".into(),
        message: error.to_string(),
    }
}

pub(crate) fn load_profile(memory: &MemorySource) -> Result<items::ItemProfile, Error> {
    let schema = profile_schema().map_err(profile_error)?;
    let tables = engine_tables().map_err(profile_error)?;
    let profile = items::ItemProfile::load(memory, &schema, &tables).map_err(profile_error)?;
    looks::validate_profile(profile.profile()).map_err(|message| Error::ProfileOrTable {
        asset_id: "profile/looks.toml".into(),
        message,
    })?;
    Ok(profile)
}
