use std::collections::BTreeSet;

use cs_formats::table::{self, KeyRef, KeyType, ReadOptions, ScalarType, Schema, Table, Value};
use cs_pack_core::Limits;
use cs_profile::engine::{
    companion_tables, engine_tables, front, items::ItemProfile, looks, npcs, profile_schema,
};
use cs_profile::{EffectiveTables, Profile, ProfileSource};
use cs_script::{Side, profile::RuleLoader};
use cs_server_data::events::{EventAssets, event_rules};

use crate::files::{Context, Result};
use crate::progress::Progress;

/// Loads the package's profile, or the defaults without `source`. The profile's own warnings go to `progress`
/// when it has a sink, and to standard error otherwise.
pub(crate) fn load_profile(
    source: Option<&dyn ProfileSource>,
    events: &EventAssets,
    progress: &Progress,
) -> Result<(Profile, BTreeSet<String>)> {
    let mut event_names = BTreeSet::new();
    for event in events.values().flat_map(|set| &set.events) {
        event_rules(event, &mut |name, _| {
            event_names.insert(name.to_owned());
        });
    }
    let mut event_exports = BTreeSet::new();
    let schema = profile_schema()?;
    let tables = engine_tables()?;
    let profile = match source {
        // The structured item and looks options (ITM, MAP-347) load as the runtime loads them.
        Some(source) => {
            let mut loader = RuleLoader::new(Side::Server).with_table_source(source);
            progress
                .profile_load(|| {
                    ItemProfile::load_with_rule_exports(source, &schema, &tables, |profile, file, bytes| {
                        let mut exports = loader.exports(profile, file, bytes)?;
                        exports.retain(|name| {
                            if event_names.contains(name) && cs_profile::rules::engine_rule(name).is_none() {
                                event_exports.insert(name.clone());
                                false
                            } else {
                                true
                            }
                        });
                        Ok(exports)
                    })
                })?
                .profile()
                .clone()
        }
        None => Profile::defaults(&schema, &tables),
    };
    looks::validate_profile(&profile)?;
    for (name, engine) in tables.iter() {
        if let Some(schema) = profile.tables().schema(name) {
            check_extension(name, engine, schema)?;
        }
    }
    Ok((profile, event_exports))
}

fn check_extension(name: &str, engine: &Schema, profile: &Schema) -> Result<()> {
    fn names(schema: &Schema) -> impl Iterator<Item = &str> {
        schema
            .key_indices()
            .iter()
            .filter_map(|&index| schema.columns().get(index))
            .map(|col| col.name.as_str())
    }
    if !names(engine).eq(names(profile)) {
        return Err(format!("profile table {name}: key parts must retain their order (TBL-011)").into());
    }
    for reference in engine.references() {
        if !profile.references().contains(reference) {
            return Err(format!("profile table {name}: missing reference {reference:?} (TBL-011)").into());
        }
    }
    Ok(())
}

pub(crate) fn check_reference_schemas<'a>(
    file: &str,
    name: &str,
    schema: &Schema,
    target: impl Fn(&str) -> Option<&'a Schema>,
) -> Result<()> {
    for reference in schema.references() {
        if let Some(target) = target(&reference.table)
            && !schema.reference_matches(reference, target)
        {
            return Err(format!(
                "{file}: table {name}, columns ({}): types must match the compound key of table {}",
                reference.columns.join(", "),
                reference.table
            )
            .into());
        }
    }
    Ok(())
}

pub(crate) fn schema<'a>(tables: &'a EffectiveTables, name: &str) -> Result<&'a Schema> {
    tables
        .schema(name)
        .ok_or_else(|| format!("no effective schema for table {name}").into())
}

pub(crate) fn options(limits: &Limits, schema: &Schema) -> ReadOptions {
    ReadOptions {
        max_bytes: asset_size(limits),
        expected_schema: Some(schema.hash()),
    }
}

pub(crate) fn asset_size(limits: &Limits) -> usize {
    usize::try_from(limits.max_asset_size).unwrap_or(usize::MAX)
}

pub(crate) fn check_item_numbers<'a>(
    profile: &Profile,
    file: &str,
    name: &str,
    table: &Table,
    target: impl Fn(&str) -> Option<&'a Table>,
    progress: &crate::progress::Progress,
) -> Result<()> {
    use cs_profile::engine::{
        item_server,
        items::{ITEM_VARIANTS, ITEMS},
    };
    let mut refusal = None;
    item_server::validate_item_numbers(
        profile,
        name,
        table,
        target(ITEMS),
        target(ITEM_VARIANTS),
        |warning, message| {
            if warning {
                progress.diagnostic(format_args!("warning: {file}: {message}"));
            } else if refusal.is_none() {
                refusal = Some(format!("{file}: {message}"));
            }
        },
    );
    match refusal {
        Some(message) => Err(message.into()),
        None => Ok(()),
    }
}

pub(crate) fn check_refs(
    profile: &Profile,
    file: &str,
    name: &str,
    table: &Table,
    mut lookup: impl FnMut(&str, KeyRef<'_>) -> Option<bool>,
) -> Result<()> {
    // Called for built-in server-data tables and precompiled inputs at build, and for winning tables at release.
    looks::validate_table(name, table).context(file)?;
    front::validate_table(name, table).context(file)?;
    npcs::validate_table(file, name, table, &mut lookup)?;
    companion_tables::validate(
        profile.tables(),
        file,
        name,
        table,
        &profile.front_data().windows,
        &mut lookup,
    )?;
    for reference in table.schema().references() {
        let Some(column) = reference.columns.first() else {
            continue;
        };
        for row in table.rows() {
            let Some(tuple) = table.reference_key(row.index(), reference) else {
                continue;
            };
            let key = KeyRef::Tuple(tuple);
            if lookup(&reference.table, key) == Some(false) {
                return Err(format!(
                    "{file}: table {name}, row key {}, column {:?}: missing key {key} in table {}",
                    row.key(),
                    column,
                    reference.table,
                )
                .into());
            }
        }
    }
    for col in table.schema().columns() {
        let has_refs = match col.ty.item() {
            ScalarType::Ref { .. } => true,
            ScalarType::Record(fields) => fields
                .iter()
                .any(|field| matches!(field.ty.item(), ScalarType::Ref { .. })),
            _ => false,
        };
        if has_refs {
            for row in table.rows() {
                if let Some(value) = row.get(&col.name) {
                    check_value_refs(
                        file,
                        name,
                        row.key(),
                        &col.name,
                        col.ty.item(),
                        &value,
                        &mut lookup,
                    )?;
                }
            }
        }
    }
    Ok(())
}

fn check_value_refs(
    file: &str,
    name: &str,
    row: KeyRef<'_>,
    column: &str,
    ty: &ScalarType,
    value: &Value<'_>,
    lookup: &mut impl FnMut(&str, KeyRef<'_>) -> Option<bool>,
) -> Result<()> {
    match (ty, value) {
        (_, Value::Null) => {}
        (ScalarType::Record(fields), _) if let Some(values) = value.record_fields() => {
            for (field, (_, value)) in fields.iter().zip(values) {
                if matches!(field.ty.item(), ScalarType::Ref { .. }) {
                    let column = format!("{column}.{}", field.name);
                    check_value_refs(file, name, row, &column, field.ty.item(), value, lookup)?;
                }
            }
        }
        (_, Value::List(items)) => {
            for item in items {
                check_value_refs(file, name, row, column, ty, item, lookup)?;
            }
        }
        (
            ScalarType::Ref {
                table: target,
                key_type,
            },
            value,
        ) => {
            if target == cs_profile::engine::items::ITEMS
                && cs_profile::engine::item_server::is_item_number_reference(name, column)
            {
                return Ok(());
            }
            let location = || format!("{file}: row key {row}, column {column:?} (ref to {target})");
            let key = ref_key(*key_type, value).context(location())?;
            if lookup(target, key) == Some(false) {
                return Err(format!("{}: missing key {key}", location()).into());
            }
        }
        _ => {}
    }
    Ok(())
}

fn ref_key<'a>(key_type: KeyType, value: &Value<'a>) -> Result<KeyRef<'a>> {
    match (key_type, value) {
        (KeyType::U32, Value::UInt(value)) => Ok(KeyRef::U32(u32::try_from(*value)?)),
        (KeyType::I32, Value::Int(value)) => Ok(KeyRef::I32(i32::try_from(*value)?)),
        (KeyType::U64, Value::UInt(value)) => Ok(KeyRef::U64(*value)),
        (KeyType::String, Value::Str(value)) => Ok(KeyRef::Str(value)),
        _ => Err("reference value does not match its key type".into()),
    }
}

pub(crate) fn compile(
    schema: &Schema,
    path: &str,
    bytes: &[u8],
    name: &str,
    format: table::SourceFormat,
    limits: &Limits,
) -> Result<table::CompiledSource> {
    let max_bytes = asset_size(limits);
    let compiled = table::source::compile_format_with_limit(
        schema,
        path,
        bytes,
        format,
        &table::NoResolver,
        &table::SourceOptions {
            max_bytes,
            table_name: Some(name.into()),
        },
        max_bytes,
    )
    .map_err(|errors| {
        errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    if matches!(name, looks::LOOKS | "effects" | "forms")
        || front::CREATION_TABLES.iter().any(|(table, _)| *table == name)
    {
        let table = Table::from_bytes_with(&compiled.bytes, &options(limits, schema)).context(path)?;
        looks::validate_table(name, &table).context(path)?;
        front::validate_table(name, &table).context(path)?;
    }
    Ok(compiled)
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use cs_pack_core::{BlobStore, PackageManifest};

    use super::*;

    // PKG-033 and T-ARCH-04: the build command accepts every engine key and rejects unknown keys.
    #[test]
    fn t_pkg_033_build_accepts_the_complete_engine_profile() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../cs-profile/tests/fixtures/complete-profile");
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("input");
        let profile_dir = input.join("profile");
        fs::create_dir_all(&profile_dir).unwrap();
        fs::copy(fixture.join("package.toml"), input.join("package.toml")).unwrap();
        let source = cs_profile::FolderSource::new(&fixture);
        for id in source.list(cs_profile::PROFILE_PREFIX).unwrap() {
            let file = input.join(&id);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::copy(fixture.join(id), file).unwrap();
        }

        let icon = "textures/familiar-lock.ktx2";
        fs::create_dir_all(input.join("textures")).unwrap();
        fs::copy(fixture.join(icon), input.join(icon)).unwrap();

        let out = temp.path().join("store");
        let store = BlobStore::new(&out, Limits::default());
        let hash =
            crate::build::package(&input, &out, None, &store, &crate::progress::Progress::default()).unwrap();
        let manifest = PackageManifest::read(&store, hash).unwrap();
        assert_eq!(manifest.profile_api(), Some(cs_profile::PROFILE_API.major));

        let familiar_file = input.join(cs_profile::engine::familiar_profile::FILE);
        let familiar = fs::read_to_string(&familiar_file).unwrap();
        for (invalid, expected) in [
            (
                familiar.replace("aim_at_target = []", "aim_at_target = [123]"),
                "missing key 123 in skills",
            ),
            (
                familiar.replace(icon, "textures/missing.ktx2"),
                "expected a client-visible texture",
            ),
        ] {
            fs::write(&familiar_file, invalid).unwrap();
            let error =
                crate::build::package(&input, &out, None, &store, &crate::progress::Progress::default())
                    .unwrap_err()
                    .to_string();
            assert!(error.contains(expected), "{error}");
        }
        fs::write(familiar_file, familiar).unwrap();

        let render = profile_dir.join("render.toml");
        let values = fs::read_to_string(&render).unwrap();
        fs::write(render, format!("{values}\nunknown_engine_key = true\n")).unwrap();
        let error = crate::build::package(&input, &out, None, &store, &crate::progress::Progress::default())
            .unwrap_err()
            .to_string();
        for expected in ["profile/render.toml", "unknown_engine_key", "unknown key"] {
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn complete_profile_table_bytes_match_golden_hashes() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../cs-profile/tests/fixtures/complete-profile");
        let profile = load_profile(
            Some(&cs_profile::FolderSource::new(&fixture)),
            &EventAssets::new(),
            &Progress::default(),
        )
        .unwrap()
        .0;
        // Golden hashes from the pre-TBL-005 writer, except for forms whose schema gained siege (INP-064)
        // and skills whose flags gained locks_background (Q-1262); items last changed with server_durability (Q-2024).
        let golden: &[(&str, &str)] = &[
            (
                "chat_filter",
                "7156cd55524a541e98060c1048011521a9f406bc29a3edd2773cb72a6fb81cb4",
            ),
            (
                "classes",
                "2aec9167b557db4c3a99334ec9a09d3481dbfa17f15358703a0f442fcf34465d",
            ),
            (
                "creation",
                "1a44a8c9ac454a11c978cbf5b222087bf051f607220e102e554270c0d15dc38e",
            ),
            (
                "creation_stat_limits",
                "96dcf29e17053870494ee765d402670eeec9eb29b6699cd20e54b91ed5faf31c",
            ),
            (
                "creation_stats",
                "7651eca26028cce56fa9c330026645f03f83a0be2243a46ea1cb3f53384284ee",
            ),
            (
                "effects",
                "756b9af905093521eddad0c86470fe0dc933c0c94a99e6c6f175a4548f4cfd8f",
            ),
            (
                "equipment_slots",
                "940cdea42fd11df83296b6a1cb1402e23cda61a86ae02b38b386427197602f42",
            ),
            (
                "forms",
                "b7447aff8ae13224fbcb0569e5d6ad564eb41c27d8a8972cd63005e560fdc592",
            ),
            (
                "help_topics",
                "8520d013abd7bb948209a3893b800bb604778876af2411e186cfa0b84e60ebbf",
            ),
            (
                "item_looks",
                "4bf1bce490a7a887a820a3e1517bf5261aa53441338ade3a57212207732f0b02",
            ),
            (
                "item_variants",
                "149fc74f186132eb655057c91db5de81bc4367ae3f89eb378aa2dc8eedd63fd1",
            ),
            (
                "items",
                "9eee5cbb7c9995dca9124f18b94c821f79778655e3a7a888acf767def417d3a1",
            ),
            (
                "levels",
                "2ed6e483f752689718037a340a062b214a2aab376759e316a270a08ef27e83f4",
            ),
            // ENT-084 (Q-2672) adds `open_lean` and `lean_speed` to `looks`.
            (
                "looks",
                "f85b1b6394e8ad48689a76884db6d303277d29446b092687d29277c201c64ebc",
            ),
            (
                "name_filter",
                "7156cd55524a541e98060c1048011521a9f406bc29a3edd2773cb72a6fb81cb4",
            ),
            (
                "nations",
                "b5d7fdfb36385fa4d36b542a87286dc8102efc947cb2eeff7e0521742a3a5ca4",
            ),
            // WLD-056 and WLD-070 extend the flags enum and change the compiled schema bytes;
            // SVD-002 (Q-1781) makes `attack_range` nullable with no default.
            (
                "npc_combat",
                "54527e85a2eeea329840dbababda53ca6650d4d4dd1c93327a8af7b0b4bd508d",
            ),
            (
                "npc_shouts",
                "8cc9f533eae95f863e8d89e712e31c6de1e18142207075d65785181855e59a30",
            ),
            (
                "npc_templates",
                "22d331e3363131f9cd92c5dcf553744cf0b9d835130c65e2031c8a133efc1537",
            ),
            (
                "quest_locations",
                "fcaacce5a7d6f918819ee02d2ca8fe35c51ea78b0b8c0c189fa9e72b5264b841",
            ),
            (
                "race_looks",
                "8789cab555b54cdf6d32333e8859bcee4edbef645876f29cee8963b814671087",
            ),
            (
                "races",
                "73e20f5e6d9b161d3e58821e46ebf7ec897da6fe13e2dee0a23afa178e2fe055",
            ),
            (
                "respawn_points",
                "9e6abca6ed1fda4f6dc812e10f6efebb5e16f314314aab4450e86c6eab589dc1",
            ),
            // M9 (SKS-001, issue #9) extends `skills` beyond the HUD's id and icon; this is the extended schema's hash.
            (
                "skills",
                "4e87bb799c05ee203707b8f42674e372efbe3b95e4cdef35203e3a2b94b82378",
            ),
            (
                "sound",
                "b38473d66517d0067d56929a587d0c2eb4fcac8cb014e7dd23e6246b2c249b0d",
            ),
            (
                "stats",
                "393c785ebb5131646903d8f23fac954c95205b0f090ca1712933f2f26fd2418f",
            ),
            (
                "zones",
                "2dd099571527b9b6e3bcf97a8ffb93e373ebd9c84c7bbcfb61fb205f8d2df276",
            ),
        ];
        let mut compared = 0;
        for (name, effective) in profile.tables().iter() {
            let Some((_, expected)) = golden.iter().find(|(table, _)| *table == name) else {
                continue;
            };
            let source = if name == "stats" {
                b"[[row]]\nid = 2\nkey = 'skill'\nbonus = 7\n[[row]]\nid = 1\nkey = 'power'\n".as_slice()
            } else {
                b""
            };
            let compiled = table::compile_with_schema(
                &effective.schema,
                &format!("tables/{name}.toml"),
                source,
                &table::NoResolver,
                &table::SourceOptions::default(),
            )
            .unwrap();
            assert_eq!(
                cs_pack_core::BlobHash::digest(&compiled.bytes).to_string(),
                *expected,
                "{name}"
            );
            compared += 1;
        }
        assert_eq!(compared, golden.len(), "every covered table is still registered");
    }

    // NQS-070 (Q-1667, Q-1669): `cs-pack build` refuses a profile whose `entities.quest_state_bits` uses a bit twice.
    #[test]
    fn nqs_070_build_refuses_a_quest_state_bit_used_twice() {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("input");
        let entities = input.join(cs_profile::engine::entities::FILE);
        fs::create_dir_all(entities.parent().unwrap()).unwrap();
        fs::write(input.join("package.toml"), "name = 'test'\nversion = '1.0.0'").unwrap();
        fs::write(
            input.join(cs_profile::MANIFEST_ID),
            format!(
                "name = 'test'\nversion = '1.0.0'\nprofile_api = '{}'\n[parts]\nvalues = ['entities']",
                cs_profile::PROFILE_API
            ),
        )
        .unwrap();
        let out = temp.path().join("store");
        let store = BlobStore::new(&out, Limits::default());
        let build =
            || crate::build::package(&input, &out, None, &store, &crate::progress::Progress::default());

        fs::write(
            &entities,
            "quest_state_bits = [{ bit = 16, quest = 3, status = 'active' }, { bit = 17, quest = 3, status = 'done' }]",
        )
        .unwrap();
        build().unwrap();

        fs::write(
            &entities,
            "quest_state_bits = [{ bit = 16, quest = 3, status = 'active' }, { bit = 16, quest = 4, status = 'done' }]",
        )
        .unwrap();
        let error = build().unwrap_err().to_string();
        for expected in [
            cs_profile::engine::entities::FILE,
            "quest_state_bits.1.bit",
            "uses bit 16 twice",
        ] {
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn reordered_compound_key_is_not_an_extension() {
        let source = r#"
key = ["x", "y"]
[[column]]
name = "x"
type = "u32"
[[column]]
name = "y"
type = "bool"
"#;
        let engine = Schema::from_toml(source).unwrap();
        let reordered = Schema::from_toml(&source.replace(r#"["x", "y"]"#, r#"["y", "x"]"#)).unwrap();
        let error = check_extension("coordinates", &engine, &reordered).unwrap_err();
        assert!(error.to_string().contains("key parts must retain their order"));
    }

    #[test]
    fn t_itm_02_looks_bad_patterns_fail_source_and_precompiled_builds_with_row_and_column() {
        let profile = load_profile(None, &EventAssets::new(), &Progress::default())
            .unwrap()
            .0;
        let schema = schema(profile.tables(), looks::LOOKS).unwrap();
        for (column, pattern) in [
            ("face_pattern", "parts/face00.part.glb"),
            ("face_pattern", "parts/face{nn}{nn}.part.glb"),
            ("face_pattern", "Parts/face{nn}.part.glb"),
            ("hair_pattern", "parts/../hair{nn}.part.glb"),
            ("hair_pattern", "parts//hair{nn}.part.glb"),
            ("hair_pattern", "parts/hair{nn}.part.glb/"),
        ] {
            let toml = format!("[[row]]\nid = 42\ncharacter = 'looks/42.cschr'\n{column} = '{pattern}'\n");
            let csv = format!("id,character,{column}\n42,looks/42.cschr,{pattern}\n");
            for (format, file, source) in [
                (table::SourceFormat::Toml, "tables/looks.toml", toml),
                (table::SourceFormat::Csv, "tables/looks.csv", csv),
            ] {
                let error = compile(
                    schema,
                    file,
                    source.as_bytes(),
                    looks::LOOKS,
                    format,
                    &Limits::default(),
                )
                .unwrap_err()
                .to_string();
                assert!(
                    error.contains(&format!("{file}: table looks, row key 42, column {column}")),
                    "{error}"
                );
                let raw = table::source::compile_format(
                    schema,
                    file,
                    source.as_bytes(),
                    format,
                    &table::NoResolver,
                    &table::SourceOptions::default(),
                )
                .unwrap();
                let table = Table::from_bytes_expecting(&raw.bytes, schema).unwrap();
                let id = "tables/looks.cstbl";
                let error = check_refs(&profile, id, looks::LOOKS, &table, |_, _| None)
                    .unwrap_err()
                    .to_string();
                assert!(
                    error.contains(&format!("{id}: table looks, row key 42, column {column}")),
                    "{error}"
                );
            }
        }
    }
}
