#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::f32::consts::{FRAC_PI_2, FRAC_PI_3, FRAC_PI_6, PI, TAU};
use std::num::NonZeroU32;
use std::sync::Arc;

use cs_formats::effect::{Effect, EffectPart, GroundPart, PartCommon, PartKind};
use cs_formats::mesh::BlendFactor;
use cs_profile::{MemorySource, Profile, engine};
use cs_world::effects::instance::{CreateError, EffectRuntime, InstanceLife};
use cs_world::effects::math::{QUAD_CORNERS, QUAD_TRIANGLES, TurnDegenerate, euler, rotation, turn};
use cs_world::effects::part::{EffectFrame, PartLife};
use cs_world::effects::random::Pcg32;
use cs_world::effects::shake::{MAX_PENDING_SHAKES, ShakeCurve, ShakeImpact, ShakeQueue};
use cs_world::effects::{EffectCamera, EffectDetail, FlatGround, GroundQuery, Primitive};
use glam::{Mat3, Vec2, Vec3};

fn near(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 2e-6, "{actual} != {expected}");
}

fn near_vec(actual: Vec3, expected: Vec3) {
    assert!(actual.abs_diff_eq(expected, 2e-6), "{actual} != {expected}");
}

fn camera() -> EffectCamera {
    EffectCamera {
        eye: Vec3::new(0.0, 5.0, 10.0),
        look_at: Vec3::new(0.0, 5.0, 0.0),
        direction: Vec3::NEG_Z,
        rotation: Mat3::IDENTITY,
        near: 0.25,
        vertical_fov: 1.0,
        far: f32::INFINITY,
        aspect: None,
    }
}

const FLAT: FlatGround = FlatGround {
    height: 0.0,
    lift: 0.1,
};

fn frame<'a>(camera: &'a EffectCamera, ground: &'a dyn GroundQuery) -> EffectFrame<'a> {
    EffectFrame {
        camera,
        ground,
        detail: EffectDetail::Full,
    }
}

fn ground_part() -> EffectPart {
    EffectPart {
        common: PartCommon {
            state: 1,
            src_factor: BlendFactor::SrcAlpha,
            dst_factor: BlendFactor::InvSrcAlpha,
            start_time: 0.0,
            life: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            hide_time: 0.0,
            show_time: 0.0,
            offset: [0.0; 3],
            velocity: [0.0; 3],
            acceleration: [0.0; 3],
            spin: [0.0; 3],
            frame_rate: 0.0,
            frame_flags: 0,
            frames: vec![Some("a.png".into())],
        },
        kind: PartKind::Ground(GroundPart {
            size: [1.0; 2],
            grow: [0.0; 2],
            lift: 0.0,
            flags: 0,
        }),
    }
}

fn bundle() -> Effect {
    Effect {
        life: 0.0,
        speed: 0.0,
        shake_delay: 0.0,
        forward: -1,
        flags: 0,
        parts: vec![ground_part()],
    }
}

#[test]
fn t_fxr_01_cardinal_and_degenerate_turns() {
    for a in [Vec3::Z, Vec3::NEG_Z] {
        for quantum in [0.0, 0.0001] {
            for fallback in [TurnDegenerate::HalfTurn, TurnDegenerate::Negate] {
                for direction in [Vec3::X, Vec3::NEG_X, Vec3::Y, Vec3::NEG_Y, Vec3::Z, Vec3::NEG_Z] {
                    let map = turn(a, 2.0 * direction, quantum, fallback, false);
                    near_vec(map * a, direction);
                    if direction == -a {
                        let y = if fallback == TurnDegenerate::HalfTurn {
                            Vec3::Y
                        } else {
                            Vec3::NEG_Y
                        };
                        near_vec(map * Vec3::Y, y);
                    }
                }
                let zero = turn(a, Vec3::ZERO, quantum, fallback, false);
                let sign = if fallback == TurnDegenerate::HalfTurn {
                    1.0
                } else {
                    -1.0
                };
                near_vec(zero * Vec3::ONE, sign * Vec3::ONE);
                let y_fallback = turn(a, Vec3::ZERO, quantum, fallback, true);
                near_vec(y_fallback * a, Vec3::X * a.z);
            }
        }

        let direction = a + 0.00005 * Vec3::Y;
        near_vec(
            turn(a, direction, 0.0, TurnDegenerate::Negate, false) * a,
            direction,
        );
        let quantum = 0.0001;
        let fallback = turn(a, direction, quantum, TurnDegenerate::Negate, false);
        near_vec(fallback * a, -a);
        // Quantising away the axis leaves the angle for the +y fallback.
        let fallback = turn(a, direction, quantum, TurnDegenerate::Negate, true);
        near_vec(fallback * a, a + Vec3::X * (0.00005 * a.z));
    }
    assert_eq!(rotation(Vec3::ZERO, PI), Mat3::IDENTITY);
    near_vec(euler(Vec3::splat(FRAC_PI_2)) * Vec3::Y, Vec3::Y);
    let camera = camera();
    assert_eq!(camera.horizontal_back(), Vec3::Z);
    assert_eq!(camera.screen_right(), Vec3::X);
    assert_eq!(
        QUAD_CORNERS.map(|(_, uv)| uv),
        [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y]
    );
    for triangle in QUAD_TRIANGLES {
        let [a, b, c] = triangle.map(|i| QUAD_CORNERS[usize::from(i)].0.extend(0.0));
        assert!((b - a).cross(c - a).z > 0.0);
    }
}

#[test]
fn t_fxr_03_parts_start_blink_stop_restart_and_reset() {
    let mut asset = bundle();
    let common = &mut asset.parts[0].common;
    common.start_time = 0.25;
    common.fade_in = 0.5;
    common.life = 0.5;
    common.fade_out = 0.25;
    common.show_time = 0.25;
    common.hide_time = 0.125;
    common.offset = [0.0, 1.0, 0.0];
    common.velocity = [1.0, 0.0, 0.0];
    asset.parts.push(ground_part());

    let mut runtime = EffectRuntime::<()>::new(42);
    let mut instance = runtime.create_persistent(Arc::new(asset)).unwrap();
    let camera = camera();
    let frame = frame(&camera, &FLAT);
    let mut submitted = Vec::new();

    assert_eq!(instance.life(), InstanceLife::Dead);
    assert_eq!(instance.placement.direction(), Vec3::NEG_Z);
    instance.placement.set_direction(Vec3::new(0.0, 12.0, 0.0));
    assert_eq!(instance.placement.direction(), Vec3::Y);
    assert!(!instance.placement.scale_applies());
    instance.placement.plug_scale = 2.0;
    assert!(instance.placement.scale_applies());
    assert_eq!(instance.placement.scale(), 2.0);

    let reset = instance.parts()[0].state();
    instance.start();
    assert_eq!(instance.parts()[0].state().life, PartLife::Ready);
    instance.draw(frame, &mut submitted);
    assert!(submitted.is_empty());
    instance.update(0.125, frame, 60.0);
    assert_eq!(instance.parts()[0].state().life, PartLife::Ready);
    assert_eq!(instance.parts()[1].state().life, PartLife::Live);
    instance.update(0.125, frame, 60.0);
    let part = instance.parts()[0].state();
    assert_eq!(part.life, PartLife::Live);
    near(part.clock, 0.125);
    near_vec(part.position, Vec3::new(0.125, 1.0, 0.0));
    let alpha = |instance: &cs_world::effects::instance::Instance| {
        instance.parts()[0]
            .state()
            .alpha(&instance.asset().parts[0].common)
    };
    assert_eq!(alpha(&instance), 63);

    instance.update(0.125, frame, 60.0);
    assert!(!instance.parts()[0].state().shown);
    instance.update(0.125, frame, 60.0);
    assert!(instance.parts()[0].state().shown);
    near(instance.parts()[0].state().blink_clock, 0.0);

    instance.update(0.125, frame, 60.0);
    instance.start();
    near(instance.clock(), 0.625);
    near(instance.parts()[0].state().clock, 0.5);
    instance.update(0.125, frame, 60.0);
    assert_eq!(alpha(&instance), 255);
    assert_eq!(
        instance.parts()[1]
            .state()
            .alpha(&instance.asset().parts[1].common),
        255
    );
    instance.stop(false);
    assert_eq!(instance.life(), InstanceLife::Dying);
    near(instance.parts()[0].state().clock, 1.0);
    assert_eq!(alpha(&instance), 255);
    assert_eq!(
        instance.parts()[1]
            .state()
            .alpha(&instance.asset().parts[1].common),
        0
    );
    instance.update(0.125, frame, 60.0);
    assert_eq!(alpha(&instance), 127);
    assert_eq!(instance.parts()[1].state().life, PartLife::Dead);

    instance.start();
    near(instance.clock(), 0.875);
    near(instance.parts()[0].state().clock, 1.125);
    instance.update(0.125, frame, 60.0);
    assert_eq!(instance.parts()[0].state().life, PartLife::Dying);
    near(instance.parts()[0].state().clock, 1.0);
    for _ in 0..2 {
        instance.update(0.125, frame, 60.0);
    }
    assert_eq!(instance.parts()[0].state(), reset);
    instance.stop(true);
    assert_eq!(instance.life(), InstanceLife::Dead);
    near(instance.clock(), 0.0);
    assert_eq!(instance.parts()[0].state(), reset);
}

#[test]
fn t_fxr_03_ready_parts_use_the_rounded_instance_clock() {
    let mut asset = bundle();
    asset.parts[0].common.start_time = 0.2;
    let asset = Arc::new(asset);
    for (dt, start_step) in [(0.033_333_333_f64 as f32, 7), (1.0_f32 / 30.0, 6)] {
        let camera = camera();
        let frame = frame(&camera, &FLAT);
        let mut instance = EffectRuntime::<()>::new(1)
            .create_persistent(Arc::clone(&asset))
            .unwrap();
        instance.start();
        for _ in 1..start_step {
            instance.update(dt, frame, 60.0);
            assert_eq!(instance.parts()[0].state().life, PartLife::Ready);
        }
        instance.update(dt, frame, 60.0);
        assert_eq!(instance.parts()[0].state().life, PartLife::Live);
        assert_eq!(instance.parts()[0].state().clock, dt);
    }
}

#[test]
fn t_fxr_03_bundle_life_request_timeout_and_cleanup() {
    let mut runtime = EffectRuntime::new(11);
    let camera = camera();
    let frame = frame(&camera, &FLAT);
    let mut finite = bundle();
    finite.life = 0.5;
    let finite = Arc::new(finite);
    let request = runtime
        .spawn_request(Arc::clone(&finite), "finite", |_| {})
        .unwrap();
    let first_serial = request.serial();
    let mut unlimited = bundle();
    unlimited.parts[0].common.fade_out = 100.0;
    let unlimited = Arc::new(unlimited);
    let mut attached = runtime.create_persistent(Arc::clone(&unlimited)).unwrap();
    let attached_serial = attached.serial();
    attached.start();
    attached.stop(false);
    let request = runtime.spawn_request(unlimited, "unlimited", |_| {}).unwrap();
    let last_serial = request.serial();
    request.stop(false);
    assert_eq!([first_serial, attached_serial, last_serial], [1, 2, 3]);

    let mut expected = Pcg32::new(11, 0);
    assert_eq!(runtime.presentation_random().next(), expected.next());
    let mut expected = Pcg32::new(11, last_serial);
    let bound = NonZeroU32::new(64).unwrap();
    assert_eq!(
        request_draw(&mut runtime, last_serial, bound),
        expected.integer(bound.get())
    );

    let mut before = Vec::new();
    runtime.update_requests(0.5, frame, |r| before.push(*r.request().unwrap()));
    assert_eq!(before, ["finite", "unlimited"]);
    assert_eq!(runtime.requests()[0].life(), InstanceLife::Live);
    runtime.update_requests(59.5, frame, |_| {});
    assert_eq!(runtime.requests()[0].life(), InstanceLife::Dead);
    assert_eq!(runtime.requests()[1].life(), InstanceLife::Dying);
    runtime.update_requests(0.125, frame, |_| {});
    assert_eq!(runtime.requests().len(), 1);
    assert_eq!(runtime.requests()[0].life(), InstanceLife::Dead);
    runtime.update_requests(0.125, frame, |_| unreachable!());
    assert!(runtime.requests().is_empty());

    attached.update(60.125, frame, 60.0);
    assert_eq!(attached.life(), InstanceLife::Dying);
    let mut asset = bundle();
    asset.parts[0].common.life = 0.1;
    asset.parts[0].common.fade_in = 0.2;
    asset.parts[0].common.fade_out = 0.2;
    let mut short = runtime.create_persistent(Arc::new(asset)).unwrap();
    short.start();
    short.update(0.3, frame, 60.0);
    assert_eq!(short.parts()[0].state().life, PartLife::Dying);
    assert_eq!(short.parts()[0].state().clock, 0.3);
    short.update(0.2, frame, 60.0);
    assert_eq!(short.parts()[0].state().life, PartLife::Dead);
    assert_eq!(short.life(), InstanceLife::Live);
    short.update(0.0, frame, 60.0);
    assert_eq!(short.life(), InstanceLife::Dead);
}

fn request_draw(runtime: &mut EffectRuntime<&str>, serial: u64, bound: NonZeroU32) -> u32 {
    runtime.request_mut(serial).unwrap().random().rand_int(bound)
}

#[test]
fn t_fxr_03_bundle_expires_strictly_after_its_lifetime() {
    let mut asset = bundle();
    asset.life = 0.5;
    asset.parts[0].common.start_time = 0.5;
    let mut instance = EffectRuntime::<()>::new(7)
        .create_persistent(Arc::new(asset))
        .unwrap();
    let camera = camera();
    let frame = frame(&camera, &FLAT);
    instance.start();
    instance.update(0.5, frame, 60.0);
    assert_eq!(instance.life(), InstanceLife::Live);
    assert_eq!(instance.parts()[0].state().life, PartLife::Live);
    instance.update(0.25, frame, 60.0);
    assert_eq!(instance.life(), InstanceLife::Dead);
    assert_eq!(instance.clock(), 0.0);
}

#[test]
fn f05_t_fxr_07_ground_growth_extends_z_and_keeps_flat_ground_height() {
    for grow in [10.0, 12.0] {
        let mut asset = bundle();
        asset.parts[0].kind = PartKind::Ground(GroundPart {
            size: [0.3; 2],
            grow: [0.0, grow],
            lift: 0.0,
            flags: 0,
        });
        let camera = camera();
        let frame = frame(&camera, &FLAT);
        let mut instance = EffectRuntime::<()>::new(1)
            .create_persistent(Arc::new(asset))
            .unwrap();
        instance.placement.plug_scale = 1.0;
        instance.start();
        for age in [0.25, 0.5] {
            instance.update(0.125, frame, 60.0);
            instance.update(0.125, frame, 60.0);
            let mut draws = Vec::new();
            instance.draw(frame, &mut draws);
            let [Primitive::GroundFan { vertices, .. }] = draws.as_slice() else {
                panic!("expected one ground fan");
            };
            let [_, low, _, high, ..] = vertices;
            near(high.position.z - low.position.z, 0.3 + grow * age);
            for vertex in vertices {
                near(vertex.position.y, 0.1);
            }
        }
    }
}

#[test]
fn t_fxr_07_sloped_ground_fan_standing_height_and_frame_selection() {
    struct Slope;
    impl GroundQuery for Slope {
        fn ground_height(&self, xz: Vec2) -> Option<f32> {
            (xz.y > -3.99999 || xz.x < 8.99999).then_some(0.25 + xz.x * 0.5 + xz.y * 0.25)
        }

        fn standing_height(&self, xz: Vec2, _origin: f32) -> Option<f32> {
            Some(5.0 + xz.y * 0.125)
        }
    }

    for (flags, frame_flags) in [(0, 0), (1, 1)] {
        let mut asset = bundle();
        asset.flags = 1;
        let part = &mut asset.parts[0];
        part.common.fade_in = 1.0;
        part.common.show_time = 0.25;
        part.common.offset = [1.0, 3.0, 2.0];
        part.common.velocity = [2.0, 0.0, 0.0];
        part.common.acceleration = [4.0, 0.0, 0.0];
        part.common.spin = [15.0, PI, 20.0];
        // Off frame boundaries: an exact boundary shows the previous frame (trailing clock).
        part.common.frame_rate = 2.5;
        part.common.frames = vec![None, Some("b.png".into())];
        part.common.frame_flags = frame_flags;
        part.kind = PartKind::Ground(GroundPart {
            size: [3.0; 2],
            grow: [2.0, -2.0],
            lift: 0.5,
            flags,
        });
        let camera = camera();
        let frame = frame(&camera, &Slope);
        let mut runtime = EffectRuntime::<()>::new(1);
        let mut instance = runtime.create_persistent(Arc::new(asset)).unwrap();
        instance.placement.position = Vec3::new(4.0, 10.0, -2.0);
        instance.placement.set_direction(Vec3::X);
        instance.placement.target_scale = 2.0;
        instance.placement.plug_scale = 15.0;
        instance.start();
        instance.update(0.5, frame, 60.0);
        assert!(!instance.parts()[0].state().shown);

        let mut draws = Vec::new();
        instance.draw(frame, &mut draws);
        let [Primitive::GroundFan { vertices, surface }] = draws.as_slice() else {
            panic!("expected a ground fan")
        };
        let xz = [
            [7., 0.],
            [5., 4.],
            [7., 4.],
            [9., 4.],
            [9., 0.],
            [9., -4.],
            [7., -4.],
            [5., -4.],
            [5., 0.],
            [5., 4.],
        ];
        let uvs = [
            [0.5, 0.5],
            [0., 0.],
            [0., 0.5],
            [0., 1.],
            [0.5, 1.],
            [1., 1.],
            [1., 0.5],
            [1., 0.],
            [0.5, 0.],
            [0., 0.],
        ];
        for (index, (vertex, ([x, z], uv))) in vertices.iter().zip(xz.into_iter().zip(uvs)).enumerate() {
            let y = if flags == 1 {
                5.5 + z * 0.125
            } else if index == 5 {
                13.5
            } else {
                0.75 + 0.5 * x + 0.25 * z
            };
            near_vec(vertex.position, Vec3::new(x, y, z));
            assert_eq!(vertex.uv.to_array(), uv);
            assert_eq!(vertex.colour, [255, 255, 255, 127]);
        }
        for edge in vertices[1..].windows(2) {
            assert!(
                (edge[0].position - vertices[0].position)
                    .cross(edge[1].position - vertices[0].position)
                    .y
                    > 0.0
            );
        }
        assert_eq!(surface.texture.as_deref(), Some("b.png"));
        near(
            surface.sort_distance,
            camera
                .eye
                .distance(Vec3::new(7.0, if flags == 1 { 5.875 } else { 5.0 }, 3.0))
                + 20_f32.sqrt(),
        );
        draws.clear();
        instance.update(0.5, frame, 60.0);
        instance.draw(frame, &mut draws);
        if frame_flags == 1 {
            let [Primitive::GroundFan { surface, .. }] = draws.as_slice() else {
                panic!("expected wrapped frame")
            };
            assert!(surface.texture.is_none());
        } else {
            assert!(draws.is_empty());
        }
    }
}

#[test]
fn t_fxr_12_delayed_shake_curve_retrigger_and_fixed_camera() {
    let base = camera();
    let curve = ShakeCurve::default();
    let mut queue = ShakeQueue::default();
    let mut effect = bundle();
    effect.flags = 2;
    effect.shake_delay = 0.25;
    assert!(!queue.schedule_impact(&effect, false, ShakeImpact::LocalPlayer, 1.0));
    let area = ShakeImpact::GroundArea {
        enemy_player: true,
        area_effect_filter: true,
        local_distance: 4.0,
        radius: 3.0,
    };
    assert!(!queue.schedule_impact(&effect, true, area, 0.5));
    assert!(queue.schedule_impact(&effect, true, area, 1.0));
    let mut after = base;
    queue.update(0.125, false, &curve, &mut after, |_| None);
    assert_eq!(queue.phase(), None);
    assert_eq!(after, base);

    let dt = 0.125;
    let y = |phase: f32| -3.0 * (3.0 * phase).sin() / (FRAC_PI_3 + phase).powi(2);
    let mut phase = 0.0;
    let mut previous = 0.0;
    loop {
        after = base;
        queue.update(dt, false, &curve, &mut after, |_| None);
        let delta = if phase > 0.0 {
            let delta = y(phase) - previous;
            previous = y(phase);
            delta
        } else {
            0.0
        };
        near(after.eye.y, base.eye.y + delta);
        near(after.look_at.y, base.look_at.y + 2.0 * delta);
        near_vec(after.rotation.z_axis, -after.direction);
        if phase >= 3.0 * PI {
            assert_eq!(queue.phase(), None);
            break;
        }
        let rate = if (FRAC_PI_6..FRAC_PI_2).contains(&phase) {
            PI
        } else {
            TAU
        };
        phase += rate * dt;
        near(queue.phase().unwrap(), phase);
    }

    for _ in 0..MAX_PENDING_SHAKES {
        assert!(queue.schedule(0.0));
    }
    assert!(!queue.schedule(0.0));
    after = base;
    queue.update(dt, true, &curve, &mut after, |_| None);
    assert_eq!(queue.phase(), None);
    assert_eq!(queue.pending_count(), 0);
    assert_eq!(after, base);

    assert!(queue.schedule(0.0));
    queue.update(dt, false, &curve, &mut after, |_| None);
    assert_eq!(after, base);
    assert!(queue.schedule(0.0));
    queue.update(dt, false, &curve, &mut after, |_| None);
    near(after.eye.y, base.eye.y + y(dt * TAU) - previous);
    near(queue.phase().unwrap(), dt * (TAU + PI));
    after = base;
    queue.update(dt, false, &curve, &mut after, |_| Some(6.0));
    near(after.eye.y, 6.25);
}

#[test]
fn fxr_122_request_limit_counts_refusals_and_asset_limit_is_checked() {
    let source = MemorySource::new()
        .with(
            "profile/profile.toml",
            "name = 'effects'
version = '1.0.0'
profile_api = '3.0'
[parts]
values = ['effects']",
        )
        .with("profile/effects.toml", "max_instances = 16");
    let schema = engine::profile_schema().unwrap();
    let profile = Profile::load(&source, &schema, &engine::engine_tables().unwrap()).unwrap();
    let mut runtime = EffectRuntime::from_profile(11, &profile).unwrap();
    let asset = Arc::new(bundle());
    for n in 0..16 {
        runtime.spawn_request(Arc::clone(&asset), n, |_| {}).unwrap();
    }
    assert_eq!(
        runtime.spawn_request(Arc::clone(&asset), 16, |_| {}).unwrap_err(),
        CreateError::RequestLimit
    );
    assert_eq!(runtime.refused_requests(), 1);
    runtime.request_mut(1).unwrap().stop(true);
    assert_eq!(runtime.spawn_request(asset, 16, |_| {}).unwrap().serial(), 17);
    let mut asset = bundle();
    asset.parts = vec![ground_part(); 33];
    assert_eq!(
        runtime.create_persistent(Arc::new(asset)).unwrap_err(),
        CreateError::AssetLimit("parts")
    );
}

#[test]
fn t_fxr_03_creation_resets_each_particle_pool_before_start() {
    use cs_formats::effect::{EmitKind, ParticlePart};
    let mut asset = bundle();
    let particle = ParticlePart {
        max_particles: 2,
        burst: 2,
        emit_kind: EmitKind::Gather,
        flags: 1,
        size_min: 10.0,
        size_max: 11.0,
        life_min: 0.0,
        life_max: 1.0,
        box_min: [0.0; 3],
        box_max: [0.0; 3],
        emit_interval: 0.0,
        spread: 0.0,
        gather_point: [0.0; 3],
        emit_direction: [0.0; 3],
        speed: 0.0,
        particle_spin: 0.0,
        gravity: 0.0,
        texture_spin: 0.0,
        grow: [0.0; 2],
        keys: Vec::new(),
        emitter_shape: None,
        emitter_rate: 0.0,
        thin_near: 0.0,
        thin_far: 0.0,
    };
    let mut first = ground_part();
    first.kind = PartKind::Particle(particle.clone());
    let mut second = ground_part();
    second.kind = PartKind::Particle(particle);
    second.common.start_time = 1.0;
    asset.parts.insert(0, first);
    asset.parts.push(second);

    let mut runtime = EffectRuntime::<()>::new(42);
    let mut draws = 1..;
    let mut instance = runtime
        .create_persistent_with(Arc::new(asset), |random| {
            random.with_replay(move |bound| draws.next().unwrap() * (bound.get() / 16))
        })
        .unwrap();
    // Eight pool draws have been consumed, so the next scripted value is 9.
    assert_eq!(instance.random().rand_int(NonZeroU32::new(16).unwrap()), 9);
    assert!(
        instance
            .parts()
            .iter()
            .all(|part| part.state().life == PartLife::Dead)
    );
    instance.start();
    let camera = camera();
    let frame = frame(&camera, &FLAT);
    instance.update(1.0, frame, 60.0);
    let mut primitives = Vec::new();
    instance.draw(frame, &mut primitives);
    let widths: Vec<_> = primitives
        .iter()
        .filter_map(|primitive| match primitive {
            Primitive::Quad {
                vertices: [a, b, ..],
                is_particle: true,
                ..
            } => Some(b.position.x - a.position.x),
            _ => None,
        })
        .collect();
    assert_eq!(widths, [2.0, 4.0, 6.0, 8.0].map(|draw| 10.0 + draw / 16.0));
}
