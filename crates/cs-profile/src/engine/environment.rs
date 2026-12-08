//! Clock and weather profile entries (ENV-001 through ENV-005, ENV-072, NQS-112, WRN-001).

use cs_formats::zone_server::{MAX_WORLD_WEATHER_BYTES, Weather, parse_world_weather};
use cs_pack_core::Role;

use crate::{Entry, Problem, ProblemKind, ProfileSchema, ProfileSource, RegisterError, ValueType};

pub const DAY_LENGTH: &str = "time.day_length";
pub const SCALE: &str = "time.scale";
pub const DAY_MAX: &str = "time.day_max";
pub const MONTH_MAX: &str = "time.month_max";
pub const INITIAL: &str = "time.initial";
pub const TRANSITIONS: &str = "weather.transitions";
pub const TIME_SET_SKIPS: &str = "weather.time_set_skips";
pub const SCHEDULE_LOOKUP: &str = "weather.schedule_lookup";
pub const LOOKAHEAD: &str = "weather.lookahead";
pub const FOG: &str = "weather.fog";
pub const SCOPE: &str = "weather.scope";
pub const TIMING: &str = "weather.timing";
pub const WORLD_WEATHER_FILE: &str = "profile/world/weather.toml";
pub const WORLD_WEATHER_ROLE: Role = Role::Server;

pub(crate) fn load_world_weather(
    source: &dyn ProfileSource,
    files: &[String],
    problems: &mut Vec<Problem>,
) -> Option<Weather> {
    if !files.iter().any(|id| id == WORLD_WEATHER_FILE) {
        return None;
    }
    let parsed = source
        .read(WORLD_WEATHER_FILE, MAX_WORLD_WEATHER_BYTES)
        .map_err(ProblemKind::Source)
        .and_then(|bytes| {
            parse_world_weather(&bytes).map_err(|error| ProblemKind::Syntax(error.to_string()))
        });
    match parsed {
        Ok(weather) => Some(weather),
        Err(error) => {
            problems.push(Problem::file(WORLD_WEATHER_FILE, error));
            None
        }
    }
}

pub const DEFAULT_DAY_LENGTH: u32 = cs_formats::environment::DEFAULT_DAY_LENGTH;
pub const DEFAULT_SCALE: f64 = 1.0;
pub const DEFAULT_DAY_MAX: u16 = 30;
pub const DEFAULT_MONTH_MAX: u16 = 12;
pub const DEFAULT_INITIAL: u32 = 36_000;
pub const DEFAULT_TIME_SET_SKIPS: bool = true;
pub const DEFAULT_LOOKAHEAD: f64 = 100.0;
pub const DEFAULT_FOG: bool = false;

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    for entry in [
        Entry::constant(
            DAY_LENGTH,
            ValueType::int(1, i64::from(u32::MAX)),
            i64::from(DEFAULT_DAY_LENGTH),
            "Game seconds per day.",
        ),
        Entry::constant(
            SCALE,
            ValueType::float(f64::from(f32::MIN_POSITIVE), f64::from(f32::MAX)),
            DEFAULT_SCALE,
            "Game seconds per real second.",
        ),
        Entry::constant(
            DAY_MAX,
            ValueType::int(0, i64::from(u16::MAX)),
            i64::from(DEFAULT_DAY_MAX),
            "Last day index in a game month.",
        ),
        Entry::constant(
            MONTH_MAX,
            ValueType::int(0, i64::from(u16::MAX)),
            i64::from(DEFAULT_MONTH_MAX),
            "Last month index in a game year.",
        ),
        Entry::constant(
            INITIAL,
            ValueType::int(0, i64::from(u32::MAX) - 1),
            i64::from(DEFAULT_INITIAL),
            "Game seconds since midnight before receiving server time.",
        ),
        Entry::switch(
            TRANSITIONS,
            ValueType::enumeration(&["strict", "full"]),
            "full",
            "Weather transition rules.",
        ),
        Entry::switch(
            TIME_SET_SKIPS,
            ValueType::Bool,
            DEFAULT_TIME_SET_SKIPS,
            "Skip weather-controlled changes when setting the time during non-base weather.",
        ),
        Entry::switch(
            SCHEDULE_LOOKUP,
            ValueType::enumeration(&["now", "ahead"]),
            "now",
            "Schedule lookup for weather restore and darkening.",
        ),
        Entry::constant(
            LOOKAHEAD,
            ValueType::float(0.0, f64::from(f32::MAX)),
            DEFAULT_LOOKAHEAD,
            "Weather schedule lookahead in game seconds.",
        ),
        Entry::switch(
            FOG,
            ValueType::Bool,
            DEFAULT_FOG,
            "Apply world fog to weather particles.",
        ),
        Entry::switch(
            SCOPE,
            ValueType::enumeration(&["zone", "world"]),
            "zone",
            "Scope of the server weather state.",
        ),
        Entry::switch(
            TIMING,
            ValueType::enumeration(&["interval", "game_hour"]),
            "interval",
            "When the server changes weather.",
        ),
    ] {
        schema.register(entry)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MANIFEST_ID, MemorySource, Profile, engine};

    #[test]
    fn environment_switches_validate_types_ranges_and_defaults() {
        let schema = engine::profile_schema().unwrap();
        let tables = engine::engine_tables().unwrap();
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['sky','weather']",
            )
            .with("profile/sky.toml", "")
            .with("profile/weather.toml", "");
        let profile = Profile::load(&source, &schema, &tables).unwrap();
        assert_eq!(profile.str(engine::sky::CLOUD_CHANGES), Some("by_layer"));
        assert_eq!(profile.bool(TIME_SET_SKIPS), Some(true));
        assert_eq!(profile.str(SCHEDULE_LOOKUP), Some("now"));
        assert_eq!(profile.float(LOOKAHEAD), Some(100.0));
        let custom = source
            .clone()
            .with("profile/sky.toml", "cloud_changes='by_set'")
            .with(
                "profile/weather.toml",
                "time_set_skips=false\nschedule_lookup='ahead'\nlookahead=75",
            );
        let profile = Profile::load(&custom, &schema, &tables).unwrap();
        assert_eq!(profile.str(engine::sky::CLOUD_CHANGES), Some("by_set"));
        assert_eq!(profile.bool(TIME_SET_SKIPS), Some(false));
        assert_eq!(profile.str(SCHEDULE_LOOKUP), Some("ahead"));
        assert_eq!(profile.float(LOOKAHEAD), Some(75.0));
        for (file, value, key) in [
            (
                "profile/sky.toml",
                "cloud_changes='invalid'",
                engine::sky::CLOUD_CHANGES,
            ),
            ("profile/weather.toml", "time_set_skips=1", TIME_SET_SKIPS),
            (
                "profile/weather.toml",
                "schedule_lookup='invalid'",
                SCHEDULE_LOOKUP,
            ),
            ("profile/weather.toml", "lookahead=-1", LOOKAHEAD),
            ("profile/weather.toml", "lookahead=1e40", LOOKAHEAD),
        ] {
            let source = source.clone().with(file, value);
            let error = Profile::load(&source, &schema, &tables).unwrap_err();
            let (_, leaf) = key.rsplit_once('.').unwrap();
            assert!(
                error
                    .problems
                    .iter()
                    .any(|problem| problem.file == file && problem.key.as_deref() == Some(leaf)),
                "{error}"
            );
        }
    }
}
