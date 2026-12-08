#![allow(clippy::unwrap_used)]

use cs_profile::{
    MemorySource, Profile, engine,
    terrain::{TerrainSettings, WaterSettings},
};

#[test]
fn ter_032_to_043_defaults_are_in_the_engine_profile() {
    let schema = engine::profile_schema().unwrap();
    let tables = engine::engine_tables().unwrap();
    let profile = Profile::defaults(&schema, &tables);
    for (name, value) in [
        ("terrain.edge_flat", 10.0),
        ("terrain.edge_margin", 4.0),
        ("terrain.pick_box", 4000.0),
        ("move.max_slope", 0.6430),
        ("water.river_scroll", 0.01),
        ("water.bob_interval", 0.1),
        ("water.bob_step", 0.001),
        ("water.bob_limit", 0.02),
        ("water.pond_diagonal", 4.94974747),
        ("water.pond_force", 0.001),
        ("water.pond_rate", 36.0),
    ] {
        assert_eq!(profile.float(name), Some(value), "{name}");
    }
    assert_eq!(profile.int("water.pond_warmup"), Some(2000));
    assert_eq!(profile.bool("water.pond_warmup_visible_only"), Some(false));
    assert_eq!(WaterSettings::from_profile(&profile), WaterSettings::default());
    assert_eq!(
        TerrainSettings::from_profile(&profile),
        TerrainSettings::default()
    );
}

#[test]
fn ter_032_to_043_profile_overrides_reach_runtime_settings() {
    let source = MemorySource::new()
        .with("profile/profile.toml", "name = 'terrain-test'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['terrain', 'move', 'water']\n")
        .with("profile/terrain.toml", "edge_flat = 1.0\nedge_margin = 4.0\npick_box = 100.0")
        .with("profile/move.toml", "max_slope = 0.75")
        .with("profile/water.toml", "river_scroll = -0.25\nbob_interval = 0.2\nbob_step = 0.003\nbob_limit = 0.025\npond_diagonal = 3.0\npond_force = 0.02\npond_rate = 64.0\npond_warmup = 7\npond_warmup_visible_only = true");
    let profile = Profile::load(
        &source,
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    )
    .unwrap();
    assert_eq!(
        TerrainSettings::from_profile(&profile),
        TerrainSettings {
            edge_flat: 1.0,
            edge_margin: Some(4.0),
            pick_box: 100.0,
            max_slope: 0.75,
        }
    );
    assert_eq!(
        WaterSettings::from_profile(&profile),
        WaterSettings {
            river_scroll: -0.25,
            bob_interval: 0.2,
            bob_step: 0.003,
            bob_limit: 0.025,
            pond_diagonal: 3.0,
            pond_force: 0.02,
            pond_rate: 64.0,
            pond_warmup: 7,
            pond_warmup_visible_only: true,
        }
    );
}
