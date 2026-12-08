//! Feed untrusted HUD, entity settings and animation binding files through normal profile loading.

#![no_main]

use std::sync::OnceLock;

use cs_profile::{
    EngineTables, MANIFEST_ID, MemorySource, Profile, ProfileSchema,
    engine::{self, entities, hud},
};
use libfuzzer_sys::fuzz_target;

static SCHEMA: OnceLock<ProfileSchema> = OnceLock::new();
static TABLES: OnceLock<EngineTables> = OnceLock::new();

fuzz_target!(|data: &[u8]| {
    let Some((&selector, bytes)) = data.split_first() else {
        return;
    };
    let (file, values) = match selector % 3 {
        0 => (hud::FILE, "['hud']"),
        1 => (entities::FILE, "['entities']"),
        _ => (entities::BINDINGS_FILE, "[]"),
    };
    let source = MemorySource::new()
        .with(
            MANIFEST_ID,
            format!("name = 'fuzz'\nversion = '0.0.0'\nprofile_api = '1.2'\n[parts]\nvalues = {values}\n"),
        )
        .with(file, bytes)
        .with_deferred_references();
    let schema = SCHEMA.get_or_init(|| engine::profile_schema().expect("engine profile schema"));
    let tables = TABLES.get_or_init(|| engine::engine_tables().expect("engine tables"));
    match Profile::load(&source, schema, tables) {
        Ok(profile) => {
            for entry in schema.entries() {
                let value = profile.get(&entry.name).expect("profile entry");
                assert_eq!(entry.ty.accept(value.clone()).as_ref(), Ok(value));
            }
            assert!(profile.animation_bindings().len() <= entities::MAX_BINDINGS);
        }
        Err(error) => {
            assert!(!error.problems.is_empty());
            assert!(error.problems.iter().all(|problem| problem.file == file));
        }
    }
});
