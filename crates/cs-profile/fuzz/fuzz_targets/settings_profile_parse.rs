#![no_main]

use std::sync::LazyLock;

use cs_formats::layout::registry::{WindowRegistry, read};
use cs_profile::Profile;
use cs_profile::engine::{self, settings};
use libfuzzer_sys::fuzz_target;

static PROFILE: LazyLock<Profile> = LazyLock::new(|| {
    Profile::defaults(
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    )
});
static WINDOWS: LazyLock<WindowRegistry> = LazyLock::new(|| read(b"[demo]").unwrap());

// T-SET-05 checks profile overrides and that effective defaults fit their effective type.
fuzz_target!(|data: &[u8]| {
    if let Ok(settings) = settings::parse(data, &PROFILE, &WINDOWS) {
        for setting in settings.schema.values() {
            if let Some(value) = &setting.default {
                assert!(setting.ty.accepts(value), "{}", setting.key);
            }
        }
    }
});
