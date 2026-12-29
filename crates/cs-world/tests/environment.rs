#![allow(clippy::unwrap_used)]

use std::f64::consts::{FRAC_1_SQRT_2, PI};

use cs_formats::environment::{self as format, ChangeKind, Colour, FogMeasure, Target};
use cs_profile::{MemorySource, Profile, engine};
use cs_world::environment::{
    Camera, ClockSettings, CloudChanges, Date, Environment, FogCurve, Interpolator, LightSource,
    ParticleFade, ParticleGeometry, ParticleKind, PresentationRandom, ScheduleLookup, ServerTime, Settings,
    Transitions, WeatherSound, WeatherState, ZoneHolds,
};
use glam::DVec3;

const FIXTURE: &str = include_str!("environment/fixture.csenv");
const CAMERA: Camera = Camera {
    eye: [4.0, 5.0, 6.0],
    look_at: [4.0, 5.0, 7.0],
    player: None,
};

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-6, "expected {b}, got {a}");
}

fn vector(actual: [f32; 3], expected: [f64; 3]) {
    for (a, b) in actual.into_iter().zip(expected) {
        near(f64::from(a), b);
    }
}

fn asset(source: &str, settings: Settings) -> format::Environment {
    format::parse("test.csenv", source.as_bytes(), settings.clock.day_length).unwrap()
}

fn load(source: &str, settings: Settings, rng: &mut PresentationRandom) -> Environment {
    Environment::load(
        asset(source, settings),
        settings,
        0.0,
        ZoneHolds::default(),
        None,
        CAMERA,
        rng,
    )
    .unwrap()
}

fn weather(preset: u8, intensity: f32) -> WeatherState {
    WeatherState { preset, intensity }
}

#[test]
fn t_env_02_clock_midnight_date_and_server_sync_at_scale_ten() {
    let profile_schema = engine::profile_schema().unwrap();
    let tables = engine::engine_tables().unwrap();
    let source = MemorySource::new()
        .with(
            "profile/profile.toml",
            "name='synthetic'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['time', 'weather']",
        )
        .with("profile/time.toml", "scale=10.0\nday_max=30\nmonth_max=12")
        .with(
            "profile/weather.toml",
            "transitions='strict'\nfog=true\nscope='world'\ntiming='game_hour'",
        );
    let profile = Profile::load(&source, &profile_schema, &tables).unwrap();
    let settings = Settings::from_profile(&profile);
    assert_eq!(settings.clock.scale, 10.0);
    assert_eq!(settings.transitions, Transitions::Strict);
    assert!(settings.weather_fog);
    let mut rng = PresentationRandom::new(42);
    let mut env = load(FIXTURE, settings, &mut rng);
    let d = f64::from(settings.clock.day_length);
    for (before, after, phase, real) in [
        (
            Date {
                year: 8,
                month: 2,
                day: 11,
            },
            Date {
                year: 8,
                month: 2,
                day: 12,
            },
            72,
            0.0,
        ),
        (
            Date {
                year: 8,
                month: 2,
                day: 30,
            },
            Date {
                year: 8,
                month: 3,
                day: 0,
            },
            91,
            2.0,
        ),
        (
            Date {
                year: 8,
                month: 12,
                day: 30,
            },
            Date {
                year: 9,
                month: 0,
                day: 0,
            },
            391,
            4.0,
        ),
    ] {
        env.advance(real, CAMERA, &mut rng).unwrap();
        env.receive_server_time(
            ServerTime {
                game_time: d - 10.0,
                date: before,
                weather: weather(1, 0.0),
            },
            &mut rng,
        )
        .unwrap();
        env.advance(real + 0.9, CAMERA, &mut rng).unwrap();
        near(env.clock().time(), d - 1.0);
        assert_eq!(env.clock().date(), before);
        env.advance(real + 1.0, CAMERA, &mut rng).unwrap();
        near(env.clock().time(), 0.0);
        assert_eq!(env.clock().date(), after);
        assert_eq!(env.frame(100.0).moon.phase, phase);
        env.advance(real + 1.25, CAMERA, &mut rng).unwrap();
        near(env.clock().time(), 2.5);
    }
}

#[test]
fn t_env_03_interpolators_at_30_and_144_fps() {
    for (fps, cadence, quarters) in [(30, 4, [0, 3, 7]), (144, 15, [0, 4, 9])] {
        let mut colour = Interpolator::new(Colour([200, 10, 7, 255]));
        let mut size = Interpolator::new(0.25);
        colour.start(Colour([1, 35, 0, 255]), 2.0);
        size.start(0.75, 2.0);
        for frame in 1..=fps {
            colour.update(1.0 / f64::from(fps));
            size.update(1.0 / f64::from(fps));
            let expected_updates = match frame {
                n if n == cadence - 1 => quarters[0],
                n if n == fps / 2 => quarters[1],
                n if n == fps => quarters[2],
                _ => continue,
            };
            let p = f64::from(expected_updates * cadence) / f64::from(fps) / 2.0;
            assert_eq!(
                colour.value().0,
                [
                    200 + (-199.0 * p).trunc() as i16,
                    10 + (25.0 * p).trunc() as i16,
                    7 + (-7.0 * p).trunc() as i16,
                    255
                ]
                .map(|c| c as u8)
            );
            near(f64::from(size.value()), 0.25 + 0.5 * p);
        }
        colour.set_progress(-0.01);
        size.set_progress(1.01);
        let before = colour.value();
        colour.set_progress(f64::NAN);
        assert_eq!(colour.value(), before);
        colour.set_progress(0.25);
        assert_eq!(colour.value(), Colour([151, 16, 6, 255]));
        size.set_progress(0.25);
        near(f64::from(size.value()), 0.375);
        colour.update(0.1);
        assert_eq!(colour.value(), Colour([151, 16, 6, 255]));
        size.update(0.1);
        near(f64::from(size.value()), 0.375);
        size.update(0.025);
        near(f64::from(size.value()), 0.40625);
        colour.set_progress(1.0);
        assert!(!colour.is_running());
        assert_eq!(colour.value(), Colour([1, 35, 0, 255]));
    }
}

const DAY_SCHEDULE: &str = r##"
[[change]]
at = "23:59"
kind = "sky_colour"
duration = 120
colour = "#282828FF"
[[change]]
at = "06:00"
kind = "sky_colour"
duration = 180
colour = "#BEBEBEFF"
[[change]]
at = "00:02"
kind = "stars"
duration = 0
count = 1
[[change]]
at = "00:02"
kind = "stars"
duration = 0
count = 65535
[[change]]
at = "00:03"
kind = "light_sun"
duration = 0
colour = "#FF0000FF"
ambient = "#000000FF"
[[change]]
at = "00:00"
kind = "moon_phase"
duration = 0
"##;

#[test]
fn t_env_04_schedule_runs_and_seeks_at_every_minute_through_midnight_and_weather() {
    let source = format!("{FIXTURE}\n{DAY_SCHEDULE}");
    let settings = Settings {
        clock: ClockSettings {
            initial: 0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut rng = PresentationRandom::new(3);
    let mut running = load(&source, settings, &mut rng);
    assert_eq!(running.frame(10.0).sky_colour, Colour([200, 200, 200, 255]));
    let sample = ServerTime {
        game_time: 0.0,
        date: Date::default(),
        weather: weather(3, 64.0),
    };
    running = Environment::load(
        asset(&source, settings),
        settings,
        0.0,
        ZoneHolds::default(),
        Some(sample),
        CAMERA,
        &mut rng,
    )
    .unwrap();
    assert_eq!(running.weather(), weather(1, 0.0));
    assert_eq!(running.frame(10.0).particle_systems().count(), 0);
    let mut seeking = load(&source, settings, &mut rng);
    for minute in 0..=1441 {
        let time = f64::from(minute * 60);
        let minute_of_day = minute % 1440;
        running.advance(time, CAMERA, &mut rng).unwrap();
        seeking.set_time(f64::from(minute_of_day * 60)).unwrap();
        let expected = match minute_of_day {
            0 => 115,
            1..=360 => 40,
            361 => 90,
            362 => 140,
            _ => 190,
        };
        let target = Colour([expected, expected, expected, 255]);
        assert_eq!(running.frame(10.0).sky_colour, target, "running minute {minute}");
        assert_eq!(seeking.frame(10.0).sky_colour, target, "seeking minute {minute}");
        assert_eq!(running.frame(10.0).star_count, 4);
    }
    assert_eq!(running.frame(10.0).moon.phase, 2);

    let mut wet = load(&source, settings, &mut rng);
    wet.set_time(0.0).unwrap();
    wet.receive_weather(weather(3, 64.0), &mut rng).unwrap();
    wet.advance(1.0, CAMERA, &mut rng).unwrap();
    assert_eq!(wet.frame(10.0).sky_colour.0[0], 114);
    wet.advance(4.0, CAMERA, &mut rng).unwrap();
    for minute in 1..=1440 {
        wet.advance(f64::from(minute * 60), CAMERA, &mut rng).unwrap();
        wet.set_time(f64::from((minute % 1440) * 60)).unwrap();
        assert_eq!(
            wet.frame(10.0).sky_colour,
            Colour([57, 57, 57, 255]),
            "wet minute {minute}"
        );
        if minute >= 3 {
            let [sun, ..] = wet.frame(10.0).lights;
            assert_eq!(sun.diffuse, [1.0, 0.0, 0.0]);
        }
    }
}

const SKY_SCHEDULE: &str = r##"
[[change]]
at = 0
kind = "cloud_textures"
duration = 0
textures = [0, 1]
[[change]]
at = 1
kind = "cloud_textures"
duration = 2
textures = [2, 0]
[[change]]
at = 0
kind = "stars"
duration = 0
count = 0
[[change]]
at = 1
kind = "stars"
duration = 2
count = 4
[[change]]
at = 2
kind = "moon_phase"
duration = 0
[[change]]
at = "12:00"
kind = "sky_colour"
duration = 0
colour = "#555555FF"
[[change]]
at = 21598
kind = "sky_colour"
duration = 4
colour = "#C8C8C8FF"
[[change]]
at = "06:00"
kind = "light_sun"
duration = 0
colour = "#FF0000FF"
ambient = "#000000FF"
[[change]]
at = "12:00"
kind = "light_sun"
duration = 0
colour = "#00FF00FF"
ambient = "#000000FF"
"##;

#[test]
fn t_env_05_sky_geometry_cloud_cross_fades_star_count_and_zone_holds() {
    let source = format!("{FIXTURE}\n{SKY_SCHEDULE}");
    let settings = Settings {
        clock: ClockSettings {
            initial: 0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut rng = PresentationRandom::new(77);
    let mut env = load(&source, settings, &mut rng);
    let frame = env.frame(10.0);
    vector(frame.sun_direction, [1.0, 0.0, 0.0]);
    vector(frame.moon.direction, [-1.0, 0.0, 0.0]);
    assert_eq!((frame.moon.phase, frame.moon.column, frame.moon.row), (19, 1, 3));
    assert_eq!(frame.star_count, 0);
    assert_eq!(
        frame.stars.iter().map(|s| s.colour.0[3]).collect::<Vec<_>>(),
        [255, 224, 192, 160]
    );
    let stars = frame.stars.to_vec();
    assert!(
        stars
            .iter()
            .all(|s| s.position.iter().map(|v| v * v).sum::<f32>() >= 4.0)
    );
    assert_eq!(load(&source, settings, &mut rng).frame(10.0).stars, stars);

    env.advance(0.0625, CAMERA, &mut rng).unwrap();
    assert_eq!(env.frame(10.0).clouds[0].uv_offset, [0.0, 0.0]);
    env.advance(0.125, CAMERA, &mut rng).unwrap();
    let [first, second] = env.frame(10.0).clouds;
    assert_eq!(first.uv_offset, [0.015625, 0.03125]);
    assert_eq!(second.uv_offset, [0.0625, 0.125]);
    env.advance(1.0, CAMERA, &mut rng).unwrap();
    assert_eq!(env.frame(10.0).clouds[0].texture, 0);
    near(f64::from(env.frame(10.0).clouds[0].alpha), 128.0 / 255.0);
    env.advance(1.75, CAMERA, &mut rng).unwrap();
    let [first, second] = env.frame(10.0).clouds;
    assert_eq!(first.alpha, 0.25);
    assert_eq!(first.incoming.unwrap().texture, 2);
    assert_eq!(first.incoming.unwrap().alpha, 0.75);
    assert!(second.incoming.is_none());
    assert_eq!(env.frame(10.0).visible_stars().count(), 1);
    env.advance(2.5, CAMERA, &mut rng).unwrap();
    let [first, second] = env.frame(10.0).clouds;
    assert_eq!((first.texture, second.texture), (2, 1));
    assert_eq!(second.incoming.unwrap().alpha, 0.5);
    assert_eq!(env.frame(10.0).moon.phase, 20);
    assert_eq!(env.frame(10.0).visible_stars().count(), 3);
    env.advance(3.0, CAMERA, &mut rng).unwrap();
    assert_eq!(env.frame(10.0).clouds.map(|layer| layer.texture), [2, 0]);
    assert_eq!(env.frame(10.0).star_count, 4);

    let holds = ZoneHolds {
        sun_hour: Some(6.0),
        ..Default::default()
    };
    env.change_zone(holds).unwrap();
    near(env.clock().time(), 21_600.0);
    let assert_held = |env: &Environment| {
        let frame = env.frame(10.0);
        assert_eq!(frame.sky_colour, Colour([142, 142, 142, 255]));
        let [sun, ..] = frame.lights;
        assert_eq!(sun.diffuse, [1.0, 0.0, 0.0]);
        vector(frame.sun_direction, [0.0, 1.0, 0.0]);
        vector(frame.moon.direction, [0.0, -1.0, 0.0]);
        assert_eq!(frame.star_count, 4);
        assert_eq!(frame.clouds.map(|layer| layer.texture), [2, 0]);
    };
    assert_held(&env);
    env.set_time(43_200.0).unwrap();
    assert_eq!(env.clock().time(), 43_200.0);
    assert_held(&env);
    env.advance(21_603.0, CAMERA, &mut rng).unwrap();
    assert_eq!(env.clock().time(), 64_800.0);
    assert_held(&env);
    env.advance(43_203.0, CAMERA, &mut rng).unwrap();
    assert_eq!(env.clock().time(), 0.0);
    assert_eq!(env.clock().date().day, 1);
    assert_eq!(env.frame(10.0).moon.phase, 1);
    assert_held(&env);

    env.change_zone(ZoneHolds::default()).unwrap();
    assert_eq!(env.frame(10.0).sky_colour, Colour([85, 85, 85, 255]));
    assert_eq!(env.frame(10.0).star_count, 0);
    vector(env.frame(10.0).sun_direction, [1.0, 0.0, 0.0]);

    let date = Date {
        year: 3,
        month: 8,
        day: 12,
    };
    env.change_zone(ZoneHolds {
        sun_hour: Some(6.0),
        clock_lock: Some(64_800.0),
        clock_lock_date: Some(date),
        ..Default::default()
    })
    .unwrap();
    env.receive_server_time(
        ServerTime {
            game_time: 123.0,
            date: Date::default(),
            weather: weather(1, 0.0),
        },
        &mut rng,
    )
    .unwrap();
    env.advance(65_000.0, CAMERA, &mut rng).unwrap();
    assert_eq!(env.clock().time(), 64_800.0);
    assert_eq!(env.clock().date(), date);
    assert_eq!(env.frame(10.0).moon.phase, 252);
    vector(env.frame(10.0).sun_direction, [0.0, -1.0, 0.0]);
    env.change_zone(ZoneHolds::default()).unwrap();
    env.advance(65_010.0, CAMERA, &mut rng).unwrap();
    assert_eq!(env.clock().time(), 64_810.0);
}

#[test]
fn t_env_05_load_and_server_sync_hold_scheduled_transitions_at_the_zone_hour() {
    let changes = r##"
[[change]]
at = 21598
kind = "stars"
duration = 4
count = 0
[[change]]
at = 21599
kind = "cloud_textures"
duration = 4
textures = [0, 1]
"##;
    let source = format!("{FIXTURE}\n{SKY_SCHEDULE}\n{changes}");
    let settings = Settings::default();
    let mut rng = PresentationRandom::new(77);
    let mut sample = ServerTime {
        game_time: 43_200.0,
        date: Date::default(),
        weather: weather(1, 0.0),
    };
    let mut env = Environment::load(
        asset(&source, settings),
        settings,
        0.0,
        ZoneHolds {
            sun_hour: Some(6.0),
            ..Default::default()
        },
        Some(sample),
        CAMERA,
        &mut rng,
    )
    .unwrap();
    let assert_held = |env: &Environment| {
        let frame = env.frame(10.0);
        assert_eq!(frame.sky_colour, Colour([142, 142, 142, 255]));
        assert_eq!(frame.star_count, 2);
        let [first, second] = frame.clouds;
        assert_eq!([first.texture, second.texture], [2, 0]);
        let incoming = first.incoming.unwrap();
        assert_eq!(incoming.texture, 0);
        assert_eq!(incoming.alpha, 0.5);
    };
    assert_held(&env);
    env.advance(10.0, CAMERA, &mut rng).unwrap();
    assert_held(&env);
    sample.date.day = 3;
    env.receive_server_time(sample, &mut rng).unwrap();
    assert_eq!(env.clock().date(), sample.date);
    assert_eq!(env.clock().time(), 43_200.0);
    assert_held(&env);

    sample.game_time = 86_399.0;
    sample.date.day = 30;
    env.receive_server_time(sample, &mut rng).unwrap();
    env.advance(11.0, CAMERA, &mut rng).unwrap();
    assert_eq!(env.clock().date().month, 1);
    assert_eq!(env.frame(10.0).moon.phase, 31);
    assert_held(&env);
}

#[test]
fn t_env_05_weather_schedule_compares_running_due_times_with_the_held_hour() {
    let hour = 21_600.0;
    let holds = ZoneHolds {
        sun_hour: Some(6.0),
        ..Default::default()
    };
    let mut rng = PresentationRandom::new(5);
    for (offset, expected) in [(-4.0, 150), (-2.0, 200), (-1.0, 200)] {
        let mut env = load(FIXTURE, Settings::default(), &mut rng);
        env.set_clock_scale(2.0).unwrap();
        env.change_zone(holds).unwrap();
        env.set_time(hour + offset).unwrap();
        env.receive_weather(weather(3, 90.0), &mut rng).unwrap();
        assert_eq!(env.frame(10.0).sky_colour, Colour([200, 200, 200, 255]));
        env.advance(0.25, CAMERA, &mut rng).unwrap();
        assert_eq!(
            env.frame(10.0).sky_colour,
            Colour([expected, expected, expected, 255])
        );
        if offset < -2.0 {
            // Restoration is also queued at the running time and starts at the held progress.
            env.set_time(hour - 2.0).unwrap();
            env.receive_weather(weather(1, 0.0), &mut rng).unwrap();
            assert_eq!(env.frame(10.0).sky_colour, Colour([150, 150, 150, 255]));
            env.advance(0.25, CAMERA, &mut rng).unwrap();
            assert_eq!(env.frame(10.0).sky_colour, Colour([175, 175, 175, 255]));
        } else {
            env.advance(10.0, CAMERA, &mut rng).unwrap();
            assert!(env.clock().time() > hour);
            assert_eq!(env.frame(10.0).sky_colour, Colour([200, 200, 200, 255]));
        }
    }
}

// ENV-051, FAM-032A (Q-2567): the support light as it is now is the frame's second sky light, its direction and its
// colours of the moment, a lightning flash's included.
#[test]
fn env_051_fam_032a_the_support_light_now_is_the_frame_s() {
    let mut rng = PresentationRandom::new(42);
    let settings = Settings {
        clock: ClockSettings {
            initial: 21_600,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut env = load(FIXTURE, settings, &mut rng);
    let steady = env.support_light();
    assert_eq!(steady, env.frame(10.0).lights[1]);
    let LightSource::Directional { direction } = steady.source else {
        panic!("support is directional")
    };
    vector(direction, [0.0, -0.6, 0.8]);
    env.flash_lightning();
    env.advance(0.25, CAMERA, &mut rng).unwrap();
    let flashed = env.support_light();
    assert_eq!(flashed, env.frame(10.0).lights[1]);
    assert!(
        flashed.diffuse[2] > steady.diffuse[2],
        "the flash brightens it: {:?} then {:?}",
        steady.diffuse,
        flashed.diffuse
    );
}

#[test]
fn t_env_06_directions_point_light_for_four_views_and_lightning_curve() {
    let mut rng = PresentationRandom::new(42);
    let settings = Settings {
        clock: ClockSettings {
            initial: 21_600,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut env = load(FIXTURE, settings, &mut rng);
    let [sun, support, _] = env.frame(10.0).lights;
    let LightSource::Directional { direction } = sun.source else {
        panic!("sun is directional")
    };
    vector(direction, [0.0, FRAC_1_SQRT_2, FRAC_1_SQRT_2]);
    let LightSource::Directional { direction } = support.source else {
        panic!("support is directional")
    };
    vector(direction, [0.0, -0.6, 0.8]);
    assert_eq!(env.frame(10.0).global_ambient, Colour([17, 34, 51, 255]));
    assert_eq!(env.frame(10.0).lights_with_zone(&[sun]).count(), 4);

    for (look_at, position) in [
        ([1.0, 9.0, 0.0], [15.0, 4.0, 10.0]),
        ([-1.0, -5.0, 0.0], [5.0, 4.0, 10.0]),
        ([0.0, 9.0, 1.0], [10.0, 4.0, 5.0]),
        ([0.0, -5.0, -1.0], [10.0, 4.0, 15.0]),
    ] {
        let camera = Camera {
            eye: [0.0; 3],
            look_at,
            player: Some([10.0, 1.0, 10.0]),
        };
        env.advance(0.0, camera, &mut rng).unwrap();
        let [_, _, light] = env.frame(10.0).lights;
        assert_eq!(
            light.source,
            LightSource::Point {
                position,
                range: 32.0,
                attenuation: [1.0, 0.0, 0.0]
            }
        );
        assert_eq!(light.specular, [0.0; 3]);
    }
    env.advance(0.0, CAMERA, &mut rng).unwrap();
    assert_eq!(
        env.frame(10.0).lights[2].source,
        LightSource::Point {
            position: [4.0, 8.0, 2.0],
            range: 32.0,
            attenuation: [1.0, 0.0, 0.0],
        }
    );

    env.flash_lightning();
    for (now, [sun_factor, support_factor, camera_factor]) in [
        (0.25, [1.0, 0.5, 1.0]),
        (0.50, [5.0 / 6.0, 2.0 / 3.0, 0.5]),
        (0.75, [1.0 / 3.0, 1.0 / 6.0, 0.0]),
        (1.0, [0.0; 3]),
    ] {
        env.advance(now, CAMERA, &mut rng).unwrap();
        let [sun, support, camera] = env.frame(10.0).lights;
        vector(
            camera.diffuse,
            [0.25 * camera_factor, 0.5 * camera_factor, camera_factor],
        );
        near(
            f64::from(sun.diffuse[0]),
            32.0 / 255.0 + (1.0 - 32.0 / 255.0) * 0.25 * sun_factor,
        );
        near(
            f64::from(support.diffuse[2]),
            128.0 / 255.0 + (1.0 - 128.0 / 255.0) * support_factor,
        );
        near(f64::from(sun.ambient[0]), 16.0 / 255.0);
    }

    let mut automatic = load(FIXTURE, settings, &mut rng);
    automatic.receive_weather(weather(5, 0.0), &mut rng).unwrap();
    automatic.advance(19.0, CAMERA, &mut rng).unwrap();
    let before = automatic.frame(10.0).lights[0].diffuse;
    automatic.advance(20.0, CAMERA, &mut rng).unwrap();
    assert_ne!(automatic.frame(10.0).lights[0].diffuse, before);
}

#[test]
fn t_env_07_fog_and_visibility_follow_each_preset() {
    let settings = Settings {
        weather_fog: true,
        ..Default::default()
    };
    let mut rng = PresentationRandom::new(2);
    for (id, intensity, target) in [
        (1, 100.0, 1.0),
        (2, 25.0, 0.85),
        (3, 64.0, 0.49),
        (4, 50.0, 0.25),
        (5, 80.0, 0.3),
    ] {
        let mut env = load(FIXTURE, settings, &mut rng);
        env.receive_weather(weather(id, intensity), &mut rng).unwrap();
        let mut expected = 1.0;
        for i in 1..=20 {
            env.advance(f64::from(i) * 0.125, CAMERA, &mut rng).unwrap();
            expected += (target - expected) * 0.125 / 5.0;
            let frame = env.frame(200.0);
            near(frame.visibility, expected);
            near(frame.far_plane, expected * 200.0);
            assert!(frame.weather_fog);
            let fog = frame.fog;
            assert_eq!(fog.measure, FogMeasure::Depth);
            let FogCurve::Linear { start, end } = fog.curve else {
                panic!("linear fog")
            };
            near(start, 0.25 * frame.far_plane);
            near(end, frame.far_plane);
            let [r, g, b, _] = frame.fog_colour.0;
            assert_eq!(fog.colour, [r, g, b]);
        }
    }

    for (mode, expected) in [
        ("exp", FogCurve::Exp { density: 0.125 }),
        ("exp2", FogCurve::Exp2 { density: 0.125 }),
    ] {
        let source = FIXTURE.replace(
            "measure = \"depth\"",
            &format!("mode = '{mode}'\ndensity = 0.125"),
        );
        let env = load(&source, settings, &mut rng);
        let fog = env.frame(100.0).fog;
        assert_eq!(fog.curve, expected);
        assert_eq!(fog.measure, FogMeasure::Range);
    }
    let default = load(FIXTURE, Settings::default(), &mut rng);
    assert!(!default.frame(10.0).weather_fog);
    assert_eq!(default.frame(10.0).fog.measure, FogMeasure::Depth);
}

fn preset_systems(id: u8) -> &'static [ParticleKind] {
    use ParticleKind::*;
    match id {
        1 => &[],
        2 => &[Petals],
        3 => &[Rain],
        4 => &[Snow],
        5 => &[Rain, Snow, Petals],
        _ => unreachable!(),
    }
}

fn start_sound(kind: ParticleKind, id: u8, percent: f32) -> WeatherSound {
    let scale = if id == 3 { 0.015625 } else { f64::from(0.01_f32) };
    WeatherSound::Start {
        kind,
        volume: 0.7 * (f64::from(percent) * scale),
        fade_seconds: 2.0,
    }
}

#[test]
fn t_env_08_weather_transitions_every_preset_pair_and_sound_queue() {
    use ParticleKind::{Petals, Rain, Snow};
    let intensity = 64.0;
    for transitions in [Transitions::Strict, Transitions::Full] {
        let settings = Settings {
            transitions,
            ..Default::default()
        };
        for from in 1..=5 {
            for to in 1..=5 {
                for next_intensity in [intensity, 80.0] {
                    let mut rng = PresentationRandom::new(42);
                    let mut env = load(FIXTURE, settings, &mut rng);
                    env.receive_weather(weather(from, intensity), &mut rng).unwrap();
                    env.drain_weather_sounds().for_each(drop);
                    let source_systems = if from == 2 && transitions == Transitions::Strict {
                        &[]
                    } else {
                        preset_systems(from)
                    };
                    let (start, fade, darken) = match transitions {
                        Transitions::Strict => (
                            (from == 1 && to >= 3) || (from != 1 && to <= 2),
                            from != 1 && to <= 2,
                            from == 1 && to >= 3,
                        ),
                        Transitions::Full if from == to && intensity == next_intensity => {
                            (false, false, false)
                        }
                        Transitions::Full => (true, from != 1, to >= 3),
                    };
                    env.receive_weather(weather(to, next_intensity), &mut rng)
                        .unwrap();
                    let label = format!("{transitions:?} {from} -> {to} ({next_intensity}%)");
                    assert_eq!(env.weather(), weather(to, next_intensity), "{label}");
                    let mut expected_sounds = Vec::new();
                    if fade {
                        for &kind in source_systems.iter().filter(|&&kind| kind != Petals) {
                            expected_sounds.push(WeatherSound::Stop {
                                kind,
                                fade_seconds: 5.0,
                            });
                        }
                    }
                    if start {
                        for &kind in preset_systems(to).iter().filter(|&&kind| kind != Petals) {
                            expected_sounds.push(start_sound(kind, to, next_intensity));
                        }
                    }
                    assert_eq!(
                        env.drain_weather_sounds().collect::<Vec<_>>(),
                        expected_sounds,
                        "{label}"
                    );
                    let frame = env.frame(100.0);
                    let systems = frame
                        .particle_systems()
                        .map(|system| (system.kind(), system.fade()))
                        .collect::<Vec<_>>();
                    let expected_systems = [Rain, Snow, Petals]
                        .into_iter()
                        .filter_map(|kind| {
                            if (start && preset_systems(to).contains(&kind))
                                || (source_systems.contains(&kind) && !fade)
                            {
                                Some((
                                    kind,
                                    ParticleFade::In {
                                        elapsed: 0.0,
                                        duration: 2.0,
                                    },
                                ))
                            } else if source_systems.contains(&kind) {
                                Some((
                                    kind,
                                    ParticleFade::Out {
                                        elapsed: 0.0,
                                        duration: 2.0,
                                    },
                                ))
                            } else {
                                None
                            }
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(systems, expected_systems, "{label}");
                    let prior_is_wet = from >= 3 && !fade;
                    let pending = env.pending_darkening();
                    assert_eq!(pending.is_some(), darken || prior_is_wet, "{label}");
                    if let Some(queued) = pending {
                        assert_eq!((queued.delay, queued.duration), (2.0, 2.0), "{label}");
                        assert_eq!(
                            queued.targets.iter().map(|t| t.kind()).collect::<Vec<_>>(),
                            [
                                ChangeKind::SunDisc,
                                ChangeKind::SunGlow,
                                ChangeKind::SunFlare,
                                ChangeKind::SkyColour,
                                ChangeKind::FogColour,
                                ChangeKind::CloudColour1,
                                ChangeKind::CloudColour2,
                                ChangeKind::LightSun,
                                ChangeKind::LightSupport,
                                ChangeKind::LightCamera,
                                ChangeKind::CloudTextures,
                            ]
                        );
                        assert!(queued.targets.contains(&Target::SunDisc {
                            colour: Colour::BLACK,
                            size: 0.25
                        }));
                        assert!(queued.targets.contains(&Target::SkyColour {
                            colour: Colour([100, 100, 100, 255])
                        }));
                        assert!(
                            queued
                                .targets
                                .contains(&Target::CloudTextures { textures: [2, 0] })
                        );
                    }
                }
            }
        }
    }

    let mut rng = PresentationRandom::new(5);
    let mut env = load(FIXTURE, Settings::default(), &mut rng);
    env.change_zone(ZoneHolds {
        weather_lock: Some(3),
        ..Default::default()
    })
    .unwrap();
    env.receive_weather(weather(5, 100.0), &mut rng).unwrap();
    assert_eq!(env.weather(), weather(3, 90.0));
    env.advance(4.0, CAMERA, &mut rng).unwrap();
    assert_eq!(env.frame(100.0).sky_colour, Colour([100, 100, 100, 255]));
    env.change_zone(ZoneHolds::default()).unwrap();
    env.receive_weather(weather(0, -20.0), &mut rng).unwrap();
    assert_eq!(env.weather(), weather(1, 0.0));
    env.advance(6.0, CAMERA, &mut rng).unwrap();
    let frame = env.frame(100.0);
    assert_eq!(frame.sky_colour, Colour([200, 200, 200, 255]));
    assert_eq!(frame.sun_parts[0].size, 0.1);
    assert_eq!(frame.clouds.map(|layer| layer.texture), [0, 1]);
    assert_eq!(frame.particle_systems().count(), 0);
}

fn particle_totals(env: &Environment) -> Vec<(usize, usize)> {
    env.frame(100.0)
        .particle_systems()
        .map(|s| (s.count(), s.visible_count()))
        .collect()
}

#[test]
fn t_env_09_seeded_particles_fades_bounds_and_geometry() {
    for fps in [30, 144] {
        let mut rng = PresentationRandom::new(97);
        let mut env = load(FIXTURE, Settings::default(), &mut rng);
        env.receive_weather(weather(5, 64.0), &mut rng).unwrap();
        assert_eq!(particle_totals(&env), [(16, 0), (16, 0), (8, 0)]);
        for step in 1..=fps * 2 {
            let now = f64::from(step) / f64::from(fps);
            env.advance(now, CAMERA, &mut rng).unwrap();
            let frame = env.frame(100.0);
            let [_, ey, _] = CAMERA.eye;
            for (_, [x, y, z]) in frame.particle_origins() {
                assert!((-2.0..2.0).contains(&x));
                assert!((ey - 2.0..=ey + 2.0).contains(&y));
                assert!((-2.0..2.0).contains(&z));
            }
            if step % fps == 0 {
                assert_eq!(
                    particle_totals(&env),
                    [
                        (16, (8.0 * now) as usize),
                        (16, (8.0 * now) as usize),
                        (8, (4.0 * now) as usize),
                    ]
                );
            }
        }
        env.receive_weather(weather(1, 0.0), &mut rng).unwrap();
        env.advance(3.0, CAMERA, &mut rng).unwrap();
        assert_eq!(particle_totals(&env), [(16, 8), (16, 8), (8, 4)]);
        env.advance(4.0, CAMERA, &mut rng).unwrap();
        assert!(particle_totals(&env).is_empty());
        env.receive_weather(weather(3, 64.0), &mut rng).unwrap();
        assert_eq!(particle_totals(&env), [(16, 0)]);
    }

    let source = FIXTURE.replace("fade_in = 2", "fade_in = 0");
    let mut rng = PresentationRandom::new(97);
    let mut rng2 = PresentationRandom::new(97);
    let mut env = load(&source, Settings::default(), &mut rng);
    let mut copy = load(&source, Settings::default(), &mut rng2);
    env.receive_weather(weather(5, 64.0), &mut rng).unwrap();
    copy.receive_weather(weather(5, 64.0), &mut rng2).unwrap();
    let frame = env.frame(100.0);
    assert_eq!(
        frame.particles().collect::<Vec<_>>(),
        copy.frame(100.0).particles().collect::<Vec<_>>()
    );
    let first_snow = frame
        .particle_origins()
        .find(|(kind, _)| *kind == ParticleKind::Snow)
        .unwrap()
        .1;
    let mut particles = frame.particles();
    let ParticleGeometry::Rain { tail, head } = particles.next().unwrap() else {
        panic!("rain line")
    };
    let expected_direction = DVec3::new(1.0, -3.0, 0.0).normalize();
    let line = DVec3::from_array(head) - DVec3::from_array(tail);
    near(line.length(), 0.25);
    near((line.normalize() - expected_direction).length(), 0.0);

    let ParticleGeometry::Snow {
        vertices: [top, right, left],
    } = particles.nth(15).unwrap()
    else {
        panic!("snow triangle")
    };
    near(top[1] - first_snow[1], 0.25);
    near(top[1] - left[1], 0.5);
    near(left[1], right[1]);
    near((DVec3::from_array(right) - DVec3::from_array(left)).length(), 0.5);
    near(
        (DVec3::new(top[0], first_snow[1], top[2]) - DVec3::from_array(first_snow)).length(),
        1.0,
    );

    let ParticleGeometry::Petal { vertices, texture } = particles.nth(15).unwrap() else {
        panic!("petal triangle")
    };
    assert!(texture < 2);
    equilateral(vertices);
    let [_, old_right, old_left] = vertices.map(DVec3::from_array);
    let old_side = old_right - old_left;
    drop(particles);
    env.advance(0.25, CAMERA, &mut rng).unwrap();
    let frame = env.frame(100.0);
    let ParticleGeometry::Petal { vertices, .. } = frame.particles().nth(32).unwrap() else {
        panic!("petal triangle")
    };
    let [_, right, left] = vertices.map(DVec3::from_array);
    let expected = glam::DQuat::from_rotation_y(0.25) * old_side;
    near((right - left - expected).length(), 0.0);

    env.advance(0.75, CAMERA, &mut rng).unwrap();
    let frame = env.frame(100.0);
    for geometry in frame.particles().skip(16).take(16) {
        let ParticleGeometry::Snow { vertices } = geometry else {
            panic!("snow triangle")
        };
        equilateral(vertices);
    }
    env.advance(1.0, CAMERA, &mut rng).unwrap();
    let frame = env.frame(100.0);
    let ParticleGeometry::Petal { vertices, .. } = frame.particles().nth(32).unwrap() else {
        panic!("petal triangle")
    };
    equilateral(vertices);
    let [_, reshaped_right, reshaped_left] = vertices.map(DVec3::from_array);
    let rotation_only = glam::DQuat::from_rotation_y(1.0) * old_side;
    assert!((reshaped_right - reshaped_left - rotation_only).length() > 1e-3);
}

fn equilateral(vertices: [[f64; 3]; 3]) {
    let [top, right, left] = vertices.map(DVec3::from_array);
    near((right - left).length(), 0.5);
    near((right - top).length(), 0.5);
    near((left - top).length(), 0.5);
    near(top.y - left.y, 0.25 * (PI / 3.0).tan());
}

#[test]
fn time_set_can_apply_weather_colours_while_running_schedule_still_skips_them() {
    let source = format!(
        r##"{FIXTURE}
[[change]]
at = 10
kind = "fog_colour"
duration = 0
colour = "#112233FF"
[[change]]
at = 20
kind = "fog_colour"
duration = 0
colour = "#445566FF"
"##
    );
    for time_set_skips in [true, false] {
        let settings = Settings {
            clock: ClockSettings {
                initial: 0,
                ..Default::default()
            },
            time_set_skips,
            ..Default::default()
        };
        let mut random = PresentationRandom::new(0);
        let mut env = load(&source, settings, &mut random);
        env.receive_weather(weather(3, 50.0), &mut random).unwrap();
        env.advance(4.0, CAMERA, &mut random).unwrap();
        let dark = env.frame(500.0).fog.colour;
        env.advance(10.0, CAMERA, &mut random).unwrap();
        assert_eq!(env.frame(500.0).fog.colour, dark);
        env.set_time(10.0).unwrap();
        let expected = if time_set_skips { dark } else { [17, 34, 51] };
        assert_eq!(env.frame(500.0).fog.colour, expected);
        env.advance(20.0, CAMERA, &mut random).unwrap();
        assert_eq!(env.frame(500.0).fog.colour, expected);
    }
}

#[test]
fn cloud_set_changes_keep_a_texture_move_offsets_and_cancel_an_in_flight_fade() {
    let source = format!(
        r#"{FIXTURE}
[[change]]
at = 1
kind = "cloud_textures"
duration = 2
textures = [2, 1]
[[change]]
at = 4
kind = "cloud_textures"
duration = 4
textures = [0, 3]
[[change]]
at = 7
kind = "cloud_textures"
duration = 6
textures = [1, 0]
"#
    )
    .replace(r#""sky/c.ktx2"]"#, r#""sky/c.ktx2", "sky/d.ktx2"]"#);
    let settings = Settings {
        clock: ClockSettings {
            initial: 0,
            ..Default::default()
        },
        cloud_changes: CloudChanges::BySet,
        ..Default::default()
    };
    let mut random = PresentationRandom::new(0);
    let mut env = load(&source, settings, &mut random);
    env.advance(1.0, CAMERA, &mut random).unwrap();
    let [kept, fading] = env.frame(500.0).clouds;
    assert_eq!([kept.texture, fading.texture], [1, 0]);
    assert_eq!(kept.uv_offset, [0.125, 0.25]);
    assert!(kept.incoming.is_none());
    assert_eq!(fading.incoming.unwrap().texture, 2);
    env.advance(4.0, CAMERA, &mut random).unwrap();
    let [first, second] = env.frame(500.0).clouds;
    assert_eq!([first.texture, second.texture], [1, 2]);
    assert_eq!(second.incoming.unwrap().texture, 0);
    env.advance(6.0, CAMERA, &mut random).unwrap();
    let [first, second] = env.frame(500.0).clouds;
    assert_eq!([first.texture, second.texture], [0, 1]);
    assert_eq!(first.uv_offset, [3.0, 6.0]);
    assert_eq!(second.uv_offset, [0.75, 1.5]);
    assert_eq!(second.incoming.unwrap().texture, 3);
    env.advance(7.0, CAMERA, &mut random).unwrap();
    assert!(
        env.frame(500.0)
            .clouds
            .iter()
            .all(|layer| layer.incoming.is_none())
    );
    env.advance(9.0, CAMERA, &mut random).unwrap();
    assert_eq!(env.frame(500.0).clouds.map(|layer| layer.texture), [0, 1]);
    let cancellation = source.replace(
        r#"at = 7
kind = "cloud_textures"
duration = 6
textures = [1, 0]"#,
        r#"at = 5
kind = "cloud_textures"
duration = 6
textures = [2, 1]"#,
    );
    let mut env = load(&cancellation, settings, &mut random);
    for now in [1.0, 4.0, 5.0, 10.0] {
        env.advance(now, CAMERA, &mut random).unwrap();
    }
    let layers = env.frame(500.0).clouds;
    assert_eq!(layers.map(|layer| layer.texture), [1, 2]);
    assert!(layers.iter().all(|layer| layer.incoming.is_none()));
}

#[test]
fn cloud_layer_changes_complete_both_halves_before_starting_a_replacement() {
    let source = format!(
        r#"{FIXTURE}
{SKY_SCHEDULE}
[[change]]
at = 2
kind = "cloud_textures"
duration = 2
textures = [2, 1]
"#
    );
    let settings = Settings {
        clock: ClockSettings {
            initial: 0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut random = PresentationRandom::new(0);
    let mut env = load(&source, settings, &mut random);
    env.advance(1.0, CAMERA, &mut random).unwrap();
    env.advance(2.0, CAMERA, &mut random).unwrap();
    let [first, second] = env.frame(500.0).clouds;
    assert_eq!([first.texture, second.texture], [2, 0]);
    assert!(first.incoming.is_none());
    assert_eq!(second.incoming.unwrap().texture, 1);
}

#[test]
fn weather_lookup_uses_fixed_ring_positions_for_restore_and_darken() {
    let source = format!(
        r##"{FIXTURE}
[[change]]
at = 100
kind = "fog_colour"
duration = 0
colour = "#102030FF"
[[change]]
at = 150
kind = "light_support"
duration = 0
colour = "#000000FF"
ambient = "#203040FF"
[[change]]
at = 500
kind = "fog_colour"
duration = 0
colour = "#506070FF"
[[change]]
at = 550
kind = "light_support"
duration = 0
colour = "#FFFFFFFF"
ambient = "#FFFFFFFF"
[[change]]
at = 700
kind = "fog_colour"
duration = 0
colour = "#A0B0C0FF"
"##
    );
    for (schedule_lookup, time, restored, factor) in [
        (ScheduleLookup::Now, 450, [16, 32, 48], 1.0),
        (
            ScheduleLookup::Ahead { lookahead: 100.0 },
            450,
            [80, 96, 112],
            0.75,
        ),
        (ScheduleLookup::Ahead { lookahead: 50.0 }, 450, [16, 32, 48], 1.0),
        (
            ScheduleLookup::Ahead { lookahead: 100.0 },
            800,
            [80, 96, 112],
            0.75,
        ),
        (
            ScheduleLookup::Ahead { lookahead: 100.0 },
            86_350,
            [160, 176, 192],
            0.75,
        ),
    ] {
        let settings = Settings {
            schedule_lookup,
            ..Default::default()
        };
        let mut random = PresentationRandom::new(0);
        let mut env = load(&source, settings, &mut random);
        env.set_time(f64::from(time)).unwrap();
        let before = env.frame(500.0).fog.colour;
        env.receive_weather(weather(3, 50.0), &mut random).unwrap();
        let expected = before.map(|channel| (f64::from(channel) * factor) as u8);
        assert!(
            env.pending_darkening()
                .unwrap()
                .targets
                .contains(&Target::FogColour {
                    colour: Colour([expected[0], expected[1], expected[2], 255]),
                })
        );
        env.receive_weather(weather(1, 0.0), &mut random).unwrap();
        env.advance(2.0, CAMERA, &mut random).unwrap();
        let frame = env.frame(500.0);
        assert_eq!(frame.fog.colour, restored);
        let support = if factor == 1.0 { [0.0; 3] } else { [1.0; 3] };
        assert_eq!(frame.lights[1].diffuse, support);
    }
    let settings = Settings {
        schedule_lookup: ScheduleLookup::Ahead { lookahead: 100.0 },
        ..Default::default()
    };
    let mut random = PresentationRandom::new(0);
    let no_schedule = FIXTURE.replace(
        r##"light_camera = { diffuse = "#000000FF" }"##,
        r##"light_camera = { diffuse = "#908070FF", ambient = "#302010FF" }"##,
    );
    let mut no_schedule = load(&no_schedule, settings, &mut random);
    let initial_lights = no_schedule.frame(500.0).lights;
    no_schedule
        .receive_weather(weather(3, 50.0), &mut random)
        .unwrap();
    assert!(
        no_schedule
            .pending_darkening()
            .unwrap()
            .targets
            .contains(&Target::FogColour {
                colour: Colour([96, 96, 96, 255]),
            })
    );
    no_schedule.advance(4.0, CAMERA, &mut random).unwrap();
    for (actual, expected) in no_schedule.frame(500.0).lights.iter().zip(initial_lights) {
        assert_ne!(actual.diffuse, expected.diffuse);
    }
    no_schedule.receive_weather(weather(1, 0.0), &mut random).unwrap();
    no_schedule.advance(6.0, CAMERA, &mut random).unwrap();
    for (actual, expected) in no_schedule.frame(500.0).lights.iter().zip(initial_lights) {
        assert_eq!(actual.diffuse, expected.diffuse);
        assert_eq!(actual.ambient, expected.ambient);
    }
}
