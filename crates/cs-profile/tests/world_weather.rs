//! NQS-112 and ZON-101 world weather profile loading.

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use cs_profile::engine::{engine_tables, environment::WORLD_WEATHER_FILE, profile_schema};
use cs_profile::{LoadError, MAX_FILE_BYTES, MemorySource, Profile};

const WEATHER: &str = "
[weather]
presets = [
    { id = 7, weight = 2, intensity = [10, 25] },
    { id = 7, weight = 5, intensity = [30, 45] },
]
interval = [60, 120]
";

fn load(weather: Option<&str>) -> Result<Profile, LoadError> {
    let mut source = MemorySource::new().with(
        cs_profile::MANIFEST_ID,
        "name = 'weather-test'\nversion = '1.0.0'\nprofile_api = '1.1'\n",
    );
    if let Some(weather) = weather {
        source.insert(WORLD_WEATHER_FILE, weather);
    }
    Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap())
}

#[test]
fn optional_world_weather_preserves_weighted_rows_and_ranges() {
    assert!(load(None).unwrap().world_weather().is_none());
    let profile = load(Some(WEATHER)).unwrap();
    let weather = profile.world_weather().unwrap();
    assert_eq!(weather.interval, Some([60., 120.]));
    assert_eq!(weather.presets.len(), 2);
    assert_eq!(weather.presets[0].id, weather.presets[1].id);
    assert_eq!(weather.presets[0].weight, 2.);
    assert_eq!(weather.presets[1].weight, 5.);
    assert_eq!(weather.presets[1].intensity, [30., 45.]);
}

#[test]
fn rejects_invalid_and_unbounded_world_weather_documents() {
    let too_many = format!(
        "[weather]\npresets = [{}]\ninterval = [1, 2]",
        ["{ id = 7, weight = 1, intensity = [0, 0] }"; 33].join(", ")
    );
    for (input, expected) in [
        (
            WEATHER.replace("\n[weather]", "format = 2\n[weather]"),
            "format must be 1",
        ),
        (WEATHER.replace("weight = 2", "weight = -2"), "weight"),
        (
            WEATHER
                .replace("weight = 2", "weight = 0")
                .replace("weight = 5", "weight = 0"),
            "positive weight",
        ),
        (WEATHER.replace("10, 25", "10, 101"), "intensity"),
        (WEATHER.replace("60, 120", "120, 60"), "interval"),
        (WEATHER.replace("id = 7", "id = 0"), "id"),
        (
            WEATHER.replace("weight = 2", "unknown = 1, weight = 2"),
            "unknown",
        ),
        (too_many, "32 weather presets"),
        (" ".repeat(MAX_FILE_BYTES + 1), "limit"),
        (WEATHER.trim_end().trim_end_matches(']').to_owned(), "expected"),
    ] {
        let error = load(Some(&input)).unwrap_err().to_string();
        assert!(
            error.contains(WORLD_WEATHER_FILE) && error.contains(expected),
            "{error}"
        );
    }
}
