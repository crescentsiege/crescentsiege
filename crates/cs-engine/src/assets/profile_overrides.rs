//! Developer overrides layered onto a successfully loaded release profile.

use std::collections::BTreeMap;

use cs_profile::{
    EngineTables, EntryKind, MANIFEST_ID, MAX_FILE_BYTES, MemorySource, PROFILE_API, PROFILE_PREFIX,
    ProfileSchema, ProfileSource, SourceError, ValueType, engine::items::ItemProfile,
};
use cs_script::ScriptHost;
use toml::{Table, Value};

use super::{Result, load_item_profile};

pub fn apply(
    original: ItemProfile,
    source: &dyn ProfileSource,
    schema: &ProfileSchema,
    tables: &EngineTables,
    overrides: &[String],
) -> Result<(ItemProfile, Option<ScriptHost>)> {
    let empty = MemorySource::new();
    let source = if original.profile().manifest().is_some() {
        source
    } else {
        &empty
    };
    let visible_files = source.list(PROFILE_PREFIX)?;
    let mut groups = BTreeMap::<String, Table>::new();
    for assignment in overrides {
        let (key, text) = assignment
            .split_once('=')
            .ok_or("--profile-set needs key=value")?;
        let entry = schema
            .entry(key)
            .ok_or_else(|| format!("unknown profile key {key:?}"))?;
        if entry.kind == EntryKind::Binding {
            return Err(format!("--profile-set does not accept binding {key:?}").into());
        }
        let parsed = toml::from_str::<Table>(&format!("value = {text}"));
        let value = match parsed {
            Ok(mut table) if table.len() == 1 => table.remove("value").ok_or("expected a value")?,
            _ if matches!(
                entry.ty,
                ValueType::String { .. }
                    | ValueType::Enum { .. }
                    | ValueType::AssetId
                    | ValueType::Duration { .. }
            ) && !text.trim_start().starts_with(['"', '\'']) =>
            {
                Value::String(text.to_owned())
            }
            _ => return Err(format!("invalid TOML value for profile key {key:?}").into()),
        };
        entry
            .ty
            .from_toml(&value)
            .map_err(|err| format!("{key}: {err}"))?;

        let (file, path) = if entry.group() == "quests_party" {
            // Both files keep the full key under its named table, such as [board].
            (entry.file(), key)
        } else {
            let (_, path) = key.split_once('.').ok_or("profile key must have a group")?;
            (cs_profile::value_file(entry.group()), path)
        };
        let group = match groups.entry(file) {
            std::collections::btree_map::Entry::Occupied(group) => group.into_mut(),
            std::collections::btree_map::Entry::Vacant(group) => {
                let document = if visible_files.contains(group.key()) && !source.is_excluded(group.key()) {
                    read_table(source, group.key())?
                } else {
                    Table::new()
                };
                group.insert(document)
            }
        };
        insert(group, path, value)?;
    }

    let mut manifest = if original.profile().manifest().is_some() {
        read_table(source, MANIFEST_ID)?
    } else {
        toml::from_str(&format!(
            "name = \"viewer-development\"\nversion = \"0.0.0\"\nprofile_api = \"{PROFILE_API}\""
        ))?
    };
    let parts = manifest
        .entry("parts")
        .or_insert_with(|| Value::Table(Table::new()))
        .as_table_mut()
        .ok_or("invalid profile parts")?;
    let declared = parts
        .entry("values")
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or("invalid profile value groups")?;
    let mut overlay = Overlay {
        source,
        files: BTreeMap::new(),
    };
    for (file, table) in groups {
        let group = file
            .rsplit('/')
            .next()
            .and_then(|file| file.strip_suffix(".toml"))
            .ok_or("invalid profile group file")?;
        let group = Value::String(group.to_owned());
        if !declared.contains(&group) {
            declared.push(group);
        }
        overlay.files.insert(file, toml::to_string(&table)?.into_bytes());
    }
    overlay
        .files
        .insert(MANIFEST_ID.into(), toml::to_string(&manifest)?.into_bytes());
    load_item_profile(&overlay, schema, tables)
}

fn read_table(source: &dyn ProfileSource, file: &str) -> Result<Table> {
    let bytes = source.read(file, MAX_FILE_BYTES)?;
    Ok(toml::from_slice(&bytes)?)
}

fn insert(table: &mut Table, path: &str, value: Value) -> Result<()> {
    if let Some((key, remaining)) = path.split_once('.') {
        let table = table
            .entry(key)
            .or_insert_with(|| Value::Table(Table::new()))
            .as_table_mut()
            .ok_or("invalid profile group")?;
        return insert(table, remaining, value);
    }
    table.insert(path.to_owned(), value);
    Ok(())
}

struct Overlay<'a> {
    source: &'a dyn ProfileSource,
    files: BTreeMap<String, Vec<u8>>,
}

impl ProfileSource for Overlay<'_> {
    fn is_excluded(&self, id: &str) -> bool {
        !self.files.contains_key(id) && self.source.is_excluded(id)
    }

    fn is_complete(&self) -> bool {
        self.source.is_complete()
    }

    fn asset_kind(&self, id: &str) -> Option<cs_pack_core::AssetKind> {
        self.source.asset_kind(id)
    }

    fn list(&self, prefix: &str) -> std::result::Result<Vec<String>, SourceError> {
        let mut files = self.source.list(prefix)?;
        files.extend(self.files.keys().filter(|file| file.starts_with(prefix)).cloned());
        files.sort_unstable();
        files.dedup();
        Ok(files)
    }

    fn read(&self, id: &str, max_bytes: usize) -> std::result::Result<Vec<u8>, SourceError> {
        let Some(bytes) = self.files.get(id) else {
            return self.source.read(id, max_bytes);
        };
        if bytes.len() > max_bytes {
            return Err(SourceError::TooLarge {
                id: id.to_owned(),
                len: bytes.len() as u64,
                max: max_bytes,
            });
        }
        Ok(bytes.clone())
    }
}

#[cfg(test)]
mod tests {
    use cs_profile::engine::{engine_tables, profile_schema};
    use cs_profile::{Entry, Origin, Profile, ValueType};

    use super::*;

    #[test]
    fn profile_set_validates_types_ranges_and_keys_and_last_value_wins() {
        let mut schema = profile_schema().unwrap();
        schema
            .register(Entry::constant(
                "view.test.value",
                ValueType::int(0, 10),
                1,
                "Synthetic nested key.",
            ))
            .unwrap();
        let tables = engine_tables().unwrap();
        let source = MemorySource::new()
            .with(MANIFEST_ID, format!("name = \"synthetic\"\nversion = \"0.1.0\"\nprofile_api = \"{PROFILE_API}\"\n[parts]\nvalues = [\"render\"]"))
            .with("profile/render.toml", "color_pipeline = \"linear\"");
        let original = ItemProfile::load(&source, &schema, &tables).unwrap();
        let assignments = [
            "render.normalize_normals=false",
            "render.pixel_center_offset=-1",
            "render.pixel_center_offset=0.5",
            "view.test.value=7",
        ];
        let (result, _) = apply(
            original.clone(),
            &source,
            &schema,
            &tables,
            &assignments.map(str::to_owned),
        )
        .unwrap();
        assert_eq!(result.profile().str("render.color_pipeline"), Some("linear"));
        assert_eq!(result.profile().bool("render.normalize_normals"), Some(false));
        assert_eq!(result.profile().float("render.pixel_center_offset"), Some(0.5));
        assert_eq!(result.profile().int("view.test.value"), Some(7));

        for invalid in [
            "render.pixel_center_offset=1.1",
            "render.normalize_normals=off",
            "render.unknown=true",
            "invalid",
        ] {
            assert!(
                apply(original.clone(), &source, &schema, &tables, &[invalid.to_owned()]).is_err(),
                "{invalid}"
            );
        }
        let (defaults, _) = apply(
            ItemProfile::from_profile(Profile::defaults(&schema, &tables), &tables).unwrap(),
            &MemorySource::new(),
            &schema,
            &tables,
            &["render.pixel_center_offset=1".into()],
        )
        .unwrap();
        assert_eq!(defaults.profile().float("render.pixel_center_offset"), Some(1.0));
    }

    #[test]
    fn profile_set_routes_split_quests_party_keys_to_their_files() {
        const SHARED: &str = "profile/quests_party.toml";
        const WORLD: &str = "profile/world/quests_party.toml";
        let schema = profile_schema().unwrap();
        let tables = engine_tables().unwrap();
        let world_only = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['quests_party']",
            )
            .with(WORLD, "[board]\nmax_entries=128\n[quests]\nmax_active=25");
        for source in [world_only.clone(), world_only.with(SHARED, "[party]\nmax_size=5")] {
            let original = ItemProfile::load(&source, &schema, &tables).unwrap();
            let max_size = original.profile().int("party.max_size");
            let (result, _) = apply(
                original,
                &source,
                &schema,
                &tables,
                &["board.page_size=7".into(), "board.max_entries=32".into()],
            )
            .unwrap();
            let profile = result.profile();
            assert_eq!(profile.int("board.page_size"), Some(7));
            assert_eq!(
                profile.origin("board.page_size"),
                Some(&Origin::File(SHARED.into()))
            );
            assert_eq!(profile.int("board.max_entries"), Some(32));
            assert_eq!(
                profile.origin("board.max_entries"),
                Some(&Origin::File(WORLD.into()))
            );
            assert_eq!(profile.int("quests.max_active"), Some(25));
            assert_eq!(profile.int("party.max_size"), max_size);
            assert_eq!(profile.manifest().unwrap().parts.values, ["quests_party"]);
        }
    }
}
