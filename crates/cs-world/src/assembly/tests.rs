#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use cs_formats::table::{NoResolver, SourceOptions, compile_with_schema};
use cs_formats::zone::{Arrival, CellType, GridLists, Header};
use cs_profile::engine;

use super::*;

/// Row 1 has no holds; row 2 shares its environment and holds sun, clock and weather.
fn held_zones(profile: &Profile) -> Zones {
    let source = r#"
[[row]]
id = 1
name = "zone.sample.name"
label = "zone.sample.label"
zone = "zones/sample.cszone"
environment = "environment/sample.csenv"

[[row]]
id = 2
name = "zone.sample.name"
label = "zone.sample.label"
zone = "zones/sample.cszone"
environment = "environment/sample.csenv"
sun_hour = 4
clock_lock = 60000
clock_lock_date = [4, 3, 2]
weather_lock = 3
view_factor = 0.75
preload = ["textures/sample.ktx2"]
"#;
    let name = engine::zone::ZONES;
    let bytes = compile_with_schema(
        profile.tables().schema(name).unwrap(),
        "tables/zones.toml",
        source.as_bytes(),
        &NoResolver,
        &SourceOptions::default(),
    )
    .unwrap()
    .bytes;
    Zones::open(profile.tables(), &bytes, 86_400).unwrap()
}

// T-ZON-11, ENV-004/005 and ENV-070. A row change reuses one live environment.
#[test]
fn t_zon_11_applies_holds_and_releases_them_on_a_shared_asset() {
    let profile = Profile::defaults(
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    );
    let zones = held_zones(&profile);
    let first = zones.get(1u32).unwrap();
    let held = zones.get(2u32).unwrap();
    assert!(first.shares_world_with(&held));
    let mut requested = Vec::new();
    preload(&held, |id| {
        requested.push(id.to_owned());
        Ok(())
    })
    .unwrap();
    assert_eq!(requested, ["textures/sample.ktx2"]);
    assert!(preload(&held, |_| Err("missing texture".into())).is_err());

    let camera = environment::Camera::default();
    let mut state = WorldEnvironment::load(
        EnvironmentAsset::load(&first, &profile, |_, _| {
            Ok(include_bytes!("../../../cs-testdata/fixtures/world/synthetic.csenv").to_vec())
        })
        .unwrap(),
        &first,
        camera,
        None,
        0,
    )
    .unwrap();
    assert_eq!(state.runtime.visibility(), 1.0);
    assert_eq!(state.runtime.clock().time(), 36_000.0);
    assert_eq!(state.runtime.weather().preset, 1);
    state.runtime.set_clock_scale(2.0).unwrap();
    state.advance(3.0, camera).unwrap();
    assert_eq!(state.runtime.clock().time(), 36_006.0);
    state
        .set_weather(WeatherState {
            preset: 2,
            intensity: 70.0,
        })
        .unwrap();

    state.change_row(&held).unwrap();
    assert_eq!(state.runtime.clock().time(), 60_000.0);
    assert_eq!(
        state.runtime.clock().date(),
        environment::Date {
            year: 4,
            month: 3,
            day: 2
        }
    );
    assert!(state.runtime.clock().is_locked());
    assert_eq!(state.runtime.weather().preset, 3);
    let sun = state.runtime.frame(512.0).sun_direction;
    assert!((sun[0] + 0.9396926).abs() < 1e-5 && (sun[1] - 0.3420201).abs() < 1e-5);
    state.set_weather_intensity(80.0).unwrap();
    let projected = state.runtime.visibility_after(0.5);
    state.advance(3.5, camera).unwrap();
    assert_eq!(state.runtime.frame(512.0).visibility, projected);
    assert_eq!(state.runtime.clock().time(), 60_000.0);

    state.change_row(&first).unwrap();
    assert_eq!(
        state.runtime.weather(),
        WeatherState {
            preset: 2,
            intensity: 80.0
        }
    );
    state.advance(4.0, camera).unwrap();
    assert_eq!(state.runtime.clock().time(), 60_001.0);

    let changed = EnvironmentAsset::load(&first, &profile, |_, _| {
        let data = include_str!("../../../cs-testdata/fixtures/world/synthetic.csenv");
        Ok(data
            .replace("format = 1", "format = 1\n\n[fog]\nstart = 0.6")
            .into_bytes())
    })
    .unwrap();
    let previous_visibility = state.runtime.visibility();
    assert!(previous_visibility < 1.0);
    let next = WorldEnvironment::load(changed, &first, camera, Some(&state), 0).unwrap();
    assert_eq!(next.runtime.visibility(), previous_visibility);
    assert_eq!(next.runtime.frame(512.0).far_plane, 512.0 * previous_visibility);
}

// ENV-003, ENV-004 and ENV-005. A server time sets the clock and weather of a live environment;
// one received before the environment loaded sets only its clock; a clock lock keeps its own.
#[test]
fn env_003_server_time_sets_clock_date_and_weather_and_a_lock_keeps_its_own() {
    let profile = Profile::defaults(
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    );
    let zones = held_zones(&profile);
    let first = zones.get(1u32).unwrap();
    let held = zones.get(2u32).unwrap();
    let camera = environment::Camera::default();
    let mut state = WorldEnvironment::load(
        EnvironmentAsset::load(&first, &profile, |_, _| {
            Ok(include_bytes!("../../../cs-testdata/fixtures/world/synthetic.csenv").to_vec())
        })
        .unwrap(),
        &first,
        camera,
        None,
        0,
    )
    .unwrap();
    let date = |year, month, day| environment::Date { year, month, day };
    let base = state.runtime.weather();

    // ENV-004: the clock of an earlier server time, the weather left as loaded.
    state.set_server_clock(50_000.0, date(9, 4, 6)).unwrap();
    assert_eq!(state.runtime.clock().time(), 50_000.0);
    assert_eq!(state.runtime.clock().date(), date(9, 4, 6));
    assert_eq!(state.runtime.weather(), base);
    state.advance(2.0, camera).unwrap();
    assert_eq!(state.runtime.clock().time(), 50_002.0);

    // ENV-003: time, date and weather; the clock then runs from the new time (ENV-001).
    let rain = WeatherState {
        preset: 3,
        intensity: 40.0,
    };
    let server = |game_time, date| environment::ServerTime {
        game_time,
        date,
        weather: rain,
    };
    state
        .receive_server_time(server(86_399.0, date(9, 4, 7)))
        .unwrap();
    assert_eq!(state.runtime.clock().time(), 86_399.0);
    assert_eq!(state.runtime.clock().date(), date(9, 4, 7));
    assert_eq!(state.runtime.weather(), rain);
    state.advance(3.5, camera).unwrap();
    assert_eq!(state.runtime.clock().time(), 0.5);
    assert_eq!(state.runtime.clock().date(), date(9, 4, 8));

    // ENV-005: a clock lock keeps its time and date; the weather lock wins over the server's.
    state.change_row(&held).unwrap();
    let clear = WeatherState {
        preset: 2,
        intensity: 30.0,
    };
    state
        .receive_server_time(environment::ServerTime {
            weather: clear,
            ..server(1_000.0, date(9, 5, 1))
        })
        .unwrap();
    state.set_server_clock(2_000.0, date(9, 5, 2)).unwrap();
    assert_eq!(state.runtime.clock().time(), 60_000.0);
    assert_eq!(state.runtime.clock().date(), date(4, 3, 2));
    assert_eq!(state.runtime.weather().preset, 3);
    // The server's weather was kept as requested and returns with the lock.
    state.change_row(&first).unwrap();
    assert_eq!(state.runtime.weather(), clear);
}

// ZON-090, ZON-040 and ZON-046. Both collision list streams skip absent cells.
#[test]
fn t_zon_11_maps_faces_and_sub_cells_in_file_order() {
    let cell_types = vec![CellType::Normal, CellType::Absent, CellType::NoCamera];
    let first_face = format_zone::Face {
        vertices: [[0.0, 1.0, 0.0], [0.0, 1.0, 1.0], [1.0, 1.0, 0.0]],
        wall: true,
        arrival: false,
    };
    let second_face = format_zone::Face {
        arrival: true,
        ..first_face
    };
    let lists = GridLists::from_lists(
        &cell_types,
        2,
        [&[1, 0, 1][..], &[], &[0], &[], &[1], &[], &[], &[]],
    )
    .unwrap();
    let arrival = Arrival {
        faces: vec![second_face],
        lists: GridLists::from_lists(&cell_types, 2, [&[][..], &[0], &[], &[], &[], &[0, 0], &[], &[]])
            .unwrap(),
    };
    let zone = format_zone::Zone {
        header: Header {
            grid_origin: [-2.0, -4.0],
            sub_cell_size: 2.0,
            sub_cells_per_cell: 2,
            cells_x: 3,
            cells_z: 1,
            map_min: [-2.0, -4.0],
            map_max: [10.0, 0.0],
            ray_top: 30.0,
            terrain: "terrain/sample.csterrain".into(),
        },
        shapes: Vec::new(),
        objects: Vec::new(),
        object_effects: Vec::new(),
        grid: format_zone::Grid { cell_types, lists },
        faces: vec![first_face, second_face],
        arrival: Some(arrival),
        areas: Vec::new(),
        sound_sets: Vec::new(),
        sound_areas: Vec::new(),
        lights: Vec::new(),
        flags: Vec::new(),
        birds: Vec::new(),
    };
    let zone = format_zone::Zone::from_slice(&zone.to_bytes().unwrap()).unwrap();
    let collision = map_collision(&zone);
    assert_eq!(collision.grid.origin, Vec2::new(-2.0, -4.0));
    assert_eq!(collision.ray_top, 30.0);
    let [normal, absent, no_camera] = collision.cells.as_slice() else {
        panic!("expected three cells")
    };
    assert_eq!(normal.kind, CellKind::Normal);
    assert_eq!(normal.face_lists, [vec![1, 0, 1], vec![], vec![0], vec![]]);
    assert_eq!(normal.arrival_face_lists, [vec![], vec![0], vec![], vec![]]);
    assert_eq!(absent.kind, CellKind::Absent);
    assert!(absent.face_lists.is_empty() && absent.arrival_face_lists.is_empty());
    assert_eq!(no_camera.kind, CellKind::NoCamera);
    assert_eq!(no_camera.face_lists, [vec![1], vec![], vec![], vec![]]);
    assert_eq!(no_camera.arrival_face_lists, [vec![], vec![0, 0], vec![], vec![]]);
    assert_eq!(
        collision.faces.iter().map(|face| face.flags).collect::<Vec<_>>(),
        [Face::WALL, Face::WALL | Face::ARRIVAL]
    );
    assert_eq!(
        collision.arrival_faces.unwrap()[0].vertices,
        first_face.vertices.map(Vec3::from_array)
    );
}

// T-ENG-03 (ENG-100): a zone's stars come from their own stream, seeded again at every environment load, so the
// draws other presentation users made before entering it (the carried weather stream, effects' generators) do
// not change them.
#[test]
fn t_eng_03_zone_stars_are_the_same_whatever_was_drawn_before_entering() {
    let profile = Profile::defaults(
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    );
    let zones = held_zones(&profile);
    let row = zones.get(1u32).unwrap();
    let camera = environment::Camera::default();
    let load = |previous: Option<&WorldEnvironment>, seed| {
        let asset = EnvironmentAsset::load(&row, &profile, |_, _| {
            Ok(include_bytes!("../../../cs-testdata/fixtures/world/synthetic.csenv").to_vec())
        })
        .unwrap();
        WorldEnvironment::load(asset, &row, camera, previous, seed).unwrap()
    };
    let stars = |state: &WorldEnvironment| state.runtime.frame(512.0).stars.to_vec();

    let fresh = load(None, 77);
    assert_eq!(stars(&fresh).len(), 40);

    let mut played = load(None, 77);
    // Effects draw from their own generators with the same seed (FXR-004's streams 0, 1, …).
    let mut effects = crate::effects::random::Pcg32::new(77, 0);
    let mut instance = crate::effects::random::Pcg32::new(77, 1);
    for _ in 0..500 {
        effects.next();
        instance.next();
    }
    let before = played.random_draws();
    let mut now = 0.0;
    for (preset, intensity) in [(2, 70.0), (3, 40.0), (1, 0.0)] {
        played.set_weather(WeatherState { preset, intensity }).unwrap();
        for _ in 0..20 {
            now += 0.1;
            played.advance(now, camera).unwrap();
        }
    }
    assert!(
        played.random_draws() > before,
        "the weather stream was drawn from"
    );
    let entered = load(Some(&played), 77);
    assert_eq!(stars(&entered), stars(&fresh));
    assert_ne!(stars(&load(None, 78)), stars(&fresh), "the stars follow the seed");
}

// T-ENG-03 (ENG-100): the environment's draws follow `effects.seed`: two loads with the same seed give the same
// stars and weather particles, and another seed gives others.
#[test]
fn t_eng_03_environment_draws_follow_the_seed() {
    let profile = Profile::defaults(
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    );
    let zones = held_zones(&profile);
    let row = zones.get(1u32).unwrap();
    let camera = environment::Camera::default();
    let run = |seed| {
        let asset = EnvironmentAsset::load(&row, &profile, |_, _| {
            Ok(include_bytes!("../../../cs-testdata/fixtures/world/synthetic.csenv").to_vec())
        })
        .unwrap();
        let mut state = WorldEnvironment::load(asset, &row, camera, None, seed).unwrap();
        state
            .set_weather(WeatherState {
                preset: 3,
                intensity: 70.0,
            })
            .unwrap();
        let mut now = 0.0;
        for _ in 0..20 {
            now += 0.1;
            state.advance(now, camera).unwrap();
        }
        let frame = state.runtime.frame(512.0);
        (frame.stars.to_vec(), frame.particle_origins().collect::<Vec<_>>())
    };
    let (stars, particles) = run(77);
    assert!(!particles.is_empty(), "the weather drew particles");
    assert_eq!(run(77), (stars.clone(), particles.clone()));
    let (other_stars, other_particles) = run(78);
    assert_ne!(other_stars, stars, "the stars follow the seed");
    assert_ne!(
        other_particles, particles,
        "the weather particles follow the seed"
    );
}
