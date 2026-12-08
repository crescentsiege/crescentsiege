#![no_main]

use std::sync::LazyLock;

use cs_profile::engine::{self, controls, front};
use cs_profile::{EngineTables, MANIFEST_ID, MemorySource, Profile, ProfileSchema};
use libfuzzer_sys::fuzz_target;

static SCHEMA: LazyLock<ProfileSchema> = LazyLock::new(|| engine::profile_schema().unwrap());
static TABLES: LazyLock<EngineTables> = LazyLock::new(|| engine::engine_tables().unwrap());

const FILES: &[&str] = &[
    front::FRONT_FILE,
    front::SPLASH_FILE,
    front::LOADING_FILE,
    front::SCREENS_FILE,
    front::MESSAGES_FILE,
    "profile/front/scenes/demo.toml",
    "profile/front/camera/demo.toml",
    controls::CONTROLS_FILE,
    controls::MESSAGES_FILE,
];

// T-GST-02 and T-INP-15 exercise the profile's normal loader.
fuzz_target!(|data: &[u8]| {
    let Some((&selector, bytes)) = data.split_first() else {
        return;
    };
    let file = FILES[usize::from(selector) % FILES.len()];
    let source = MemorySource::new()
        .with_deferred_references()
        .with(MANIFEST_ID, "name='fuzz'\nversion='1.0.0'\nprofile_api='1.0'\n")
        .with("profile/ui/windows.toml", "[splash]\n[loading]\n[demo]\n")
        .with(file, bytes);
    match Profile::load(&source, &SCHEMA, &TABLES) {
        Ok(profile) => {
            for path in profile.front_data().camera_paths.values() {
                assert!(path.duration().is_finite());
                let (eye, target) = path.sample(path.duration() / 2.0);
                assert!(eye.into_iter().chain(target).all(f32::is_finite));
            }
        }
        Err(error) => assert!(error.problems.iter().any(|problem| problem.file == file)),
    }
});
