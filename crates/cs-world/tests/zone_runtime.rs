#![cfg(test)]

use std::{f64::consts::TAU, num::NonZeroU8};

use cs_formats::zone::{Area, AreaAction, AreaShape, Bird, Flag, Light, Rect};
use cs_profile::{Profile, engine};
use cs_world::zone::{
    AreaEvent, AreaSettings, AreaState, BirdFlight, BirdRates, Emblem, EmblemSlots, FlagCloth, FlagTexture,
    LightSlots, area_codes,
};

#[test]
fn t_zon_08_walk_through_overlapping_and_repeated_codes() {
    let rect = |min, max| {
        AreaShape::Rectangle(Rect {
            min: [min, -1.0],
            max: [max, 1.0],
        })
    };
    let area = |shape, action, code, text: &str, colour, keep_effect| Area {
        shape,
        action,
        code,
        text: text.to_owned(),
        colour,
        keep_effect,
        timing: [0.2, 2.0, 0.3],
    };
    let areas = [
        area(rect(0.0, 4.0), AreaAction::Notice, 10, "area.first", 0, false),
        area(rect(2.0, 6.0), AreaAction::Chat, 10, "area.repeat", 0, true),
        area(
            AreaShape::Circle {
                center: [5.0, 0.0],
                radius: 1.5,
            },
            AreaAction::Chat,
            20,
            "area.new",
            17,
            true,
        ),
        area(rect(6.0, 8.0), AreaAction::None, 30, "", 0, false),
    ];
    let settings = AreaSettings {
        notice_colour: 91,
        chat_system_colour: 92,
        stop_effect: Some(42),
    };
    let stop = AreaEvent::StopEffect(42);
    let mut state = AreaState::default();
    let frames: &[(f32, &[AreaEvent<'_>])] = &[
        (-1.0, &[stop]),
        (
            0.0,
            &[
                AreaEvent::Notice {
                    text: "area.first",
                    colour: 91,
                    timing: [0.2, 2.0, 0.3],
                },
                stop,
            ],
        ),
        (2.0, &[]),
        (
            4.0,
            &[AreaEvent::Chat {
                text: "area.new",
                colour: 17,
            }],
        ),
        (5.0, &[]),
        (6.0, &[stop]),
        (6.5, &[]),
        (7.0, &[stop]),
        (8.0, &[]),
        (9.0, &[stop]),
        (9.0, &[stop]),
        (
            5.0,
            &[AreaEvent::Chat {
                text: "area.repeat",
                colour: 92,
            }],
        ),
        (5.0, &[]),
    ];
    for (frame, &(x, expected)) in frames.iter().enumerate() {
        let mut events = Vec::new();
        state.update(&areas, [x, 0.0], settings, |event| events.push(event));
        assert_eq!(events, expected, "frame {frame} at x={x}");
    }
    assert_eq!(area_codes(&areas, [4.0, 0.0]).collect::<Vec<_>>(), [10, 10, 20]);
    assert_eq!(area_codes(&areas, [6.5, 0.0]).collect::<Vec<_>>(), [20, 30]);
    assert!(area_codes(&areas, [6.5, 1.001]).next().is_none());
}

#[test]
fn t_zon_09_slots_with_eight_lights_and_a_moving_camera() {
    let make_light = |x, y, z| Light {
        position: [x, y, z],
        diffuse: [0.1, 0.2, 0.3, 1.0],
        specular: [0.5, 0.5, 0.5, 1.0],
        ambient: [0.0; 4],
        range: 11.0,
        attenuation: [1.0, 0.2, 0.1],
    };
    let lights = [
        make_light(0.0, 250.0, 0.0),
        make_light(15.0, 1.0, 0.0),
        make_light(90.0, 2.0, 0.0),
        make_light(99.0, 3.0, 90.0),
        make_light(100.0, 4.0, 0.0),
        make_light(110.0, 5.0, 0.0),
        make_light(150.0, 6.0, 100.0),
        make_light(-60.0, 7.0, 0.0),
    ];
    let profile = Profile::defaults(
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    );
    let mut slots = LightSlots::from_profile(&lights, &profile);
    assert_eq!(slots.indices(), [None; 5]);
    for ([x, z], expected) in [
        ([0.0, 0.0], [Some(0), Some(1), Some(2), Some(3), Some(7)]),
        ([25.0, 0.0], [Some(0), Some(1), Some(2), Some(3), Some(7)]),
        ([40.0, 0.0], [Some(0), Some(1), Some(2), Some(3), Some(4)]),
        ([101.0, 0.0], [Some(5), Some(1), Some(2), Some(3), Some(4)]),
        ([101.0, 101.0], [Some(6), None, None, Some(3), None]),
        // Light 7 still precedes the lights released in later frames.
        ([0.0, 0.0], [Some(7), Some(0), Some(1), Some(3), Some(2)]),
    ] {
        slots.update([x, 0.0, z]);
        assert_eq!(slots.indices(), expected, "camera at [{x}, {z}]");
        assert_eq!(
            slots.lights().collect::<Vec<_>>(),
            expected.map(|slot| slot.map(|i| &lights[i]))
        );
    }
}

fn flag() -> Flag {
    Flag {
        position: [2.0, 3.0, 4.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0, 2.0, 3.0],
        texture: Some("textures/flag.ktx2".to_owned()),
        divisions: 2,
        emblem_slot: 3,
        is_static: false,
        speed: 0.67,
        amplitude: -1.25,
        width: 3.0,
        height: 4.0,
        last_column_inset: 0.125,
    }
}

fn check_flag(cloth: &FlagCloth<'_>, flag: &Flag, time: f64) {
    let phase = 30.0 * time * f64::from(flag.speed);
    for (r, v) in [0.0, 0.5, 1.0].into_iter().enumerate() {
        for (c, u) in [0.0, 0.5, 0.875].into_iter().enumerate() {
            let vertex = cloth.vertices()[r * 3 + c];
            assert_eq!(vertex.uv, [u, 1.0 - v]);
            assert_eq!(vertex.normal, [0.0, 0.0, 1.0]);
            let [x, y, wave] = vertex.position;
            assert_eq!([x, y], [u * flag.width, v * flag.height]);
            let c = c as f64;
            let expected = (c - 6.0 * phase).sin() * c * f64::from(flag.amplitude) / 3.0;
            assert!((f64::from(wave) - expected).abs() <= 1e-5, "{wave} != {expected}");
        }
    }
}

#[test]
fn t_zon_10_flag_and_bird_formulas_at_30_and_144_fps() {
    let bird = Bird {
        shape: "shapes/bird.glb".to_owned(),
        pivot: [23.0, -7.0, 12.0],
        radius: 5.0,
        radius_y: 0.8,
        speed: -8.5,
        heading_offset: 0.3,
    };
    let flag = flag();
    let profile = Profile::defaults(
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    );
    let rates = BirdRates::from_profile(&profile).unwrap();
    for fps in [30, 144] {
        let mut seed = 4u64;
        let mut random = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            seed
        };
        let mut flight = BirdFlight::new(&bird, rates, &mut random);
        let [s1, s2, sy1, sy2] = flight.rates();
        for (real, expected) in [s1, s2, sy1, sy2]
            .into_iter()
            .zip([0.1405, 0.03202, 0.4127, 0.3492])
        {
            assert!((real - expected).abs() < 1e-12, "{real} != {expected}");
        }
        let mut cloth = FlagCloth::new(&flag);
        assert_eq!(
            cloth.indices(),
            [
                0, 1, 3, 1, 4, 3, 1, 2, 4, 2, 5, 4, 3, 4, 6, 4, 7, 6, 4, 5, 7, 5, 8, 7
            ]
        );
        for frame in 0..=9 * fps {
            if frame % fps == 0 {
                let t = f64::from(frame / fps);
                let omega = f64::from(bird.speed) / f64::from(bird.radius);
                let theta = omega * t % TAU;
                let [x, y, z] = bird.pivot.map(f64::from);
                let r = f64::from(bird.radius);
                let [f1, f2] = [s1 * t, s2 * t];
                let expected = [
                    x + f1.sin() * r * theta.cos(),
                    y + f64::from(bird.radius_y) * ((sy1 * t).sin() + (sy2 * t).cos()) * 0.5,
                    z + f2.sin() * r * theta.sin(),
                ];
                for (actual, expected) in flight.position().to_array().into_iter().zip(expected) {
                    assert!(
                        (actual - expected).abs() <= 1e-5,
                        "{actual} != {expected}, {fps} fps at {t}s"
                    );
                }
                let dx = s1 * f1.cos() * theta.cos() - omega * f1.sin() * theta.sin();
                let dz = s2 * f2.cos() * theta.sin() + omega * f2.sin() * theta.cos();
                let angle = dx.atan2(dz) + f64::from(bird.heading_offset);
                assert!((flight.heading() - angle).abs() <= 1e-5);
                assert_eq!(flight.world_matrix().w_axis.truncate(), flight.position());
                check_flag(&cloth, &flag, t);
            }
            flight.advance(1.0 / f64::from(fps)).unwrap();
            cloth.advance(1.0 / f64::from(fps), false).unwrap();
        }
    }
}

#[test]
fn flags_preserve_phase_while_culled_and_follow_shared_emblem_slots() {
    let flag = flag();
    let mut cloth = FlagCloth::new(&flag);
    cloth.advance(7.0, true).unwrap();
    check_flag(&cloth, &flag, 0.0);
    cloth.advance(0.5, false).unwrap();
    check_flag(&cloth, &flag, 0.5);
    assert_eq!(
        cloth.world_matrix().transform_point3(glam::Vec3::ONE),
        glam::Vec3::new(3.0, 5.0, 7.0)
    );

    let static_flag = Flag {
        is_static: true,
        texture: None,
        ..flag.clone()
    };
    let mut cloth = FlagCloth::new(&static_flag);
    cloth.advance(2.0, false).unwrap();
    assert!(cloth.vertices().iter().all(|vertex| vertex.position[2] == 0.0));

    let slot = NonZeroU8::new(3).unwrap();
    let mut emblems = EmblemSlots::default();
    assert_eq!(emblems.texture(&flag), FlagTexture::Texture("textures/flag.ktx2"));
    assert_eq!(emblems.texture(&static_flag), FlagTexture::Untextured);
    emblems.set(slot, Emblem::Texture("textures/emblem.ktx2".to_owned()));
    assert_eq!(
        emblems.texture(&flag),
        FlagTexture::Texture("textures/emblem.ktx2")
    );
    assert_eq!(
        emblems.texture(&static_flag),
        FlagTexture::Texture("textures/emblem.ktx2")
    );
    emblems.set(slot, Emblem::Hidden);
    assert_eq!(emblems.texture(&flag), FlagTexture::Hidden);
    assert_eq!(emblems.texture(&static_flag), FlagTexture::Hidden);
    emblems.clear(slot);
    assert_eq!(emblems.texture(&flag), FlagTexture::Texture("textures/flag.ktx2"));
    assert_eq!(emblems.texture(&static_flag), FlagTexture::Untextured);
}
