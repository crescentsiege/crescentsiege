//! UIS-071 / ARCH-121: exercise the profile loader and the hardware cursor texture decoder.
#![no_main]

use std::sync::LazyLock;

use cs_profile::{
    EngineTables, MANIFEST_ID, MemorySource, Profile, ProfileSchema,
    engine::{self, ui::CURSORS_FILE},
};
use libfuzzer_sys::fuzz_target;

static SCHEMA: LazyLock<ProfileSchema> = LazyLock::new(|| engine::profile_schema().unwrap());
static TABLES: LazyLock<EngineTables> = LazyLock::new(|| engine::engine_tables().unwrap());

fuzz_target!(|data: &[u8]| {
    let Some((&selector, bytes)) = data.split_first() else {
        return;
    };
    let source = MemorySource::new().with(MANIFEST_ID, "name='fuzz'\nversion='1.0.0'\nprofile_api='1.0'");
    let source = if selector % 2 == 0 {
        source.with(CURSORS_FILE, bytes)
    } else {
        source
            .with(CURSORS_FILE, "[shared]\nnormal={image='cursor.ktx2'}")
            .with("cursor.ktx2", bytes)
    };
    if let Err(error) = Profile::load(&source, &SCHEMA, &TABLES) {
        assert!(error.problems.iter().any(|problem| problem.file == CURSORS_FILE));
    }
});
