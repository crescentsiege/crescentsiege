#![allow(clippy::unwrap_used)]

use std::cell::RefCell;
use std::rc::Rc;

use cs_formats::effect::{Effect, EffectPart, PartKind};
use cs_formats::gltf::json::{Object, Value};
use cs_formats::gltf::{
    AccessorData, AccessorSpec, Animation, AnimationSampler, CS_MATERIAL, CS_SHAPE, CS_TIMELINE, Channel,
    ElementType, GlbBuilder, Material, Mesh, Node, Primitive as GltfPrimitive, Scene, TargetPath,
};
use cs_formats::mesh::{BlendFactor, Material as ClassicMaterial};
use cs_formats::shape::{self, ShapeRoot};
use cs_profile::{MemorySource, engine};
use glam::DVec3;

use super::*;
use crate::effects::FlatGround;
use crate::effects::instance::{EffectRuntime, Instance, InstanceLife};
use crate::effects::part::{EffectFrame, PartFactories};

const DT: f32 = 1.0 / 64.0;
const EYE: Vec3 = Vec3::new(4.0, 3.0, 6.0);
const CAMERA: EffectCamera = EffectCamera {
    eye: EYE,
    look_at: Vec3::new(4.0, 3.0, 0.0),
    direction: Vec3::NEG_Z,
    rotation: Mat3::IDENTITY,
    near: 0.25,
    vertical_fov: 1.0,
    far: f32::INFINITY,
    aspect: None,
};
const GROUND: FlatGround = FlatGround {
    height: 0.0,
    lift: 0.0,
};
const FRAME: EffectFrame<'static> = EffectFrame {
    camera: &CAMERA,
    ground: &GROUND,
    detail: EffectDetail::Full,
};

fn particle_asset() -> ParticlePart {
    ParticlePart {
        max_particles: 1,
        burst: 1,
        emit_kind: EmitKind::Spread,
        flags: 0,
        size_min: 1.0,
        size_max: 1.0,
        life_min: 2.0,
        life_max: 2.0,
        box_min: [0.0; 3],
        box_max: [0.0; 3],
        emit_interval: 0.0,
        spread: 0.0,
        gather_point: [0.0; 3],
        emit_direction: [0.0, 0.0, 1.0],
        speed: 0.0,
        particle_spin: 0.0,
        gravity: 0.0,
        texture_spin: 0.0,
        grow: [0.0; 2],
        keys: Vec::new(),
        emitter_shape: None,
        emitter_rate: 0.0,
    }
}

fn common() -> PartCommon {
    PartCommon {
        state: 0b1111_0011,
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
        frame_rate: 16.0,
        frame_flags: 0,
        frames: vec![
            Some("textures/a.ktx2".into()),
            Some("textures/b.ktx2".into()),
            Some("textures/c.ktx2".into()),
        ],
    }
}

fn bundle(common: PartCommon, particle: ParticlePart) -> Effect {
    Effect {
        life: 0.0,
        speed: 0.0,
        forward: 1,
        flags: 0,
        shake_delay: 0.0,
        parts: vec![EffectPart {
            common,
            kind: PartKind::Particle(particle),
        }],
    }
}

fn draw(instance: &Instance, frame: EffectFrame<'_>) -> Vec<Primitive> {
    let mut quads = Vec::new();
    instance.draw(frame, &mut quads);
    quads
}

fn assert_quad(
    primitive: &Primitive,
    geometry: [[f64; 3]; 3],
    colour: [u8; 4],
    texture: Option<&str>,
    state: u8,
) {
    let Primitive::Quad {
        vertices,
        surface,
        is_particle,
    } = primitive
    else {
        panic!("expected a particle quad, got {primitive:?}");
    };
    assert!(*is_particle);
    assert_eq!(surface.texture.as_deref(), texture);
    assert_eq!(surface.state, state);
    assert_eq!(surface.src_factor, BlendFactor::SrcAlpha);
    assert_eq!(surface.dst_factor, BlendFactor::InvSrcAlpha);
    let [center, right, up] = geometry.map(DVec3::from_array);
    let [a, b, c, d] = vertices.map(|vertex| vertex.position.as_dvec3());
    let expected = [
        center + (up - right) * 0.5,
        center + (up + right) * 0.5,
        center + (right - up) * 0.5,
        center - (right + up) * 0.5,
    ];
    for (actual, expected) in [a, b, c, d].into_iter().zip(expected) {
        assert!(actual.distance(expected) <= 1e-5, "{actual} != {expected}");
    }
    assert!(((a + b + c + d) * 0.25).distance(center) <= 1e-5);
    assert!((f64::from(surface.sort_distance) - EYE.as_dvec3().distance((a + b + c) / 3.0)).abs() <= 1e-5);
    assert_eq!(vertices.map(|v| v.uv), [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y]);
    assert_eq!(vertices.map(|v| v.colour), [colour; 4]);
}

#[test]
fn f05_t_fxr_04_vertical_growth_uses_age_before_the_step() {
    for grow in [10.0, 12.0] {
        let mut particle = particle_asset();
        particle.size_min = 0.3;
        particle.size_max = 0.3;
        particle.grow = [0.0, grow];
        let mut common = common();
        common.frame_rate = 0.0;
        let mut instance = EffectRuntime::<()>::new(1)
            .create_persistent(Arc::new(bundle(common, particle)))
            .unwrap();
        instance.placement.plug_scale = 1.0;
        instance.start();
        // The emission step draws age 0, then advances the particle's age.
        instance.update(0.125, FRAME, 60.0);
        for age in [0.25, 0.5] {
            instance.update(0.125, FRAME, 60.0);
            instance.update(0.125, FRAME, 60.0);
            let quads = draw(&instance, FRAME);
            let [Primitive::Quad { vertices, .. }] = quads.as_slice() else {
                panic!("expected one particle quad");
            };
            let [top_left, top_right, _, bottom_left] = vertices.map(|v| v.position);
            assert!((top_right.x - top_left.x - 0.3).abs() < 1e-6);
            assert!((top_left.y - bottom_left.y - (0.3 + grow * age)).abs() < 1e-6);
        }
    }
}

#[test]
fn t_fxr_04_seeded_spread_checkpoints() {
    let mut common = common();
    common.offset = [0.25, -0.25, 0.5];
    common.velocity = [0.0, 0.0, 1.0];
    common.acceleration = [0.0, 0.0, 2.0];
    common.fade_in = 0.25;
    common.fade_out = 0.5;
    common.frame_flags = 1;
    common.frames = vec![
        Some("textures/a.ktx2".into()),
        None,
        Some("textures/c.ktx2".into()),
    ];
    let state = common.state;
    let asset = ParticlePart {
        max_particles: 2,
        burst: 2,
        size_min: 0.75,
        size_max: 1.25,
        life_min: 1.75,
        life_max: 2.25,
        box_min: [0.25, -0.75, -0.5],
        box_max: [-0.25, 0.75, 0.5],
        spread: 47.5,
        speed: 1.5,
        particle_spin: 0.625,
        gravity: 1.5,
        texture_spin: -0.5,
        grow: [0.5, -0.75],
        ..particle_asset()
    };
    let mut instance = EffectRuntime::<()>::new(42)
        .create_persistent(Arc::new(bundle(common, asset)))
        .unwrap();
    instance.placement.position = Vec3::new(1.0, -1.0, 2.0);
    instance.placement.set_direction(Vec3::X);
    instance.placement.plug_scale = 1.5;
    instance.start();

    // Independent PCG32 draws followed by the closed forms for constant velocity and gravity.
    let golden = [
        (
            1,
            0,
            Some("textures/a.ktx2"),
            [
                [
                    [1.55754090, -1.35934830, 1.40758133],
                    [1.79739761, 0.0, 0.0],
                    [0.0, 1.79739761, 0.0],
                ],
                [
                    [1.29881286, -2.19437790, 1.57033920],
                    [1.83951187, 0.0, 0.0],
                    [0.0, 1.83951187, 0.0],
                ],
            ],
        ),
        (
            10,
            143,
            Some("textures/c.ktx2"),
            [
                [
                    [1.85803164, -1.30352914, 1.48913413],
                    [1.86309518, -0.13121519, 0.0],
                    [0.11886575, 1.68774827, 0.0],
                ],
                [
                    [1.60858896, -2.12709891, 1.49154989],
                    [1.90510538, -0.13417391, 0.0],
                    [0.12182447, 1.72975846, 0.0],
                ],
            ],
        ),
        (
            100,
            255,
            None,
            [
                [
                    [4.86293903, -3.31041951, 2.45017624],
                    [1.83946715, -1.79598268, 0.0],
                    [0.44517614, 0.45595478, 0.0],
                ],
                [
                    [4.70635003, -3.02856818, 1.43963694],
                    [1.86960047, -1.82540366, 0.0],
                    [0.47459712, 0.48608810, 0.0],
                ],
            ],
        ),
    ];
    let mut previous = 0;
    for (step, alpha, texture, geometry) in golden {
        for _ in previous..step {
            instance.update(DT, FRAME, 60.0);
        }
        let quads = draw(&instance, FRAME);
        assert_eq!(quads.len(), 2, "step {step}");
        for (quad, geometry) in quads.iter().zip(geometry) {
            assert_quad(quad, geometry, [255, 255, 255, alpha], texture, state);
        }
        previous = step;
    }
}

#[test]
fn t_fxr_04_seeded_gather_checkpoints() {
    let mut common = common();
    common.state &= !1;
    common.fade_in = 0.5;
    common.fade_out = 0.5;
    let state = common.state;
    let keys = [[1, 2, 3, 4], [5, 6, 7, 8], [9, 10, 11, 12]];
    let asset = ParticlePart {
        emit_kind: EmitKind::Gather,
        flags: 2,
        emit_direction: [0.0, 0.0, -1.0],
        box_min: [1.0, 0.0, 0.0],
        box_max: [1.0, 0.0, 0.0],
        gather_point: [2.0, 0.0, 2.0],
        speed: 2.0,
        texture_spin: 0.5,
        grow: [-2.0, 1.0],
        keys: keys.into(),
        ..particle_asset()
    };
    let mut effect = bundle(common, asset);
    effect.forward = -1;
    effect.flags = 1;
    let mut instance = EffectRuntime::<()>::new(42)
        .create_persistent(Arc::new(effect))
        .unwrap();
    instance.placement.position = Vec3::new(1.0, -1.0, 2.0);
    instance.placement.plug_scale = 3.0;
    instance.placement.target_scale = 2.0;
    instance.start();
    let golden = [
        (
            1,
            keys[0],
            "textures/a.ktx2",
            [[3.0, -1.0, 2.0], [1.94028500, 0.0, -0.48507125], [0.0, 2.0, 0.0]],
        ),
        (
            10,
            keys[0],
            "textures/c.ktx2",
            [
                [3.0, -1.0, 2.28125],
                [1.65568550, 0.12075006, -0.44522635],
                [-0.14522948, 2.13533572, 0.03905331],
            ],
        ),
        (
            100,
            keys[2],
            "textures/c.ktx2",
            [
                [3.0, -1.0, 5.09375],
                [0.0, 0.0, 0.0],
                [-1.66391978, 2.53783683, 1.83604941],
            ],
        ),
    ];
    let mut previous = 0;
    for (step, colour, texture, geometry) in golden {
        for _ in previous..step {
            instance.update(DT, FRAME, 60.0);
        }
        let quads = draw(&instance, FRAME);
        let [quad] = quads.as_slice() else {
            panic!("step {step} expected one quad, got {quads:?}");
        };
        assert_quad(quad, geometry, colour, Some(texture), state);
        previous = step;
    }

    instance.stop(false);
    instance.update(0.5, FRAME, 60.0);
    assert_eq!(instance.parts()[0].state().life, PartLife::Dying);
    instance.update(DT, FRAME, 60.0);
    assert_eq!(instance.parts()[0].state().life, PartLife::Dying);
    assert!(draw(&instance, FRAME).is_empty());
    instance.update(DT, FRAME, 60.0);
    assert_eq!(instance.parts()[0].state().life, PartLife::Dead);
    assert_eq!(instance.life(), InstanceLife::Dying);
    instance.update(0.0, FRAME, 60.0);
    assert_eq!(instance.life(), InstanceLife::Dead);
}

fn animated_shape(end_frame: u16) -> Arc<EmitterShape> {
    let mut builder = GlbBuilder::new();
    let positions = builder
        .add_accessor(
            AccessorSpec::new(
                AccessorData::F32(vec![0., 0., 0., 2., 2., 0., 0., 1., 1.]),
                ElementType::Vec3,
            )
            .vertex()
            .bounds(),
        )
        .unwrap();
    let indices = builder
        .add_accessor(AccessorSpec::new(AccessorData::U16(vec![0, 1, 2]), ElementType::Scalar).index())
        .unwrap();
    let mut primitive = GltfPrimitive::default();
    primitive.attributes.insert("POSITION".into(), positions);
    primitive.indices = Some(indices);
    primitive.material = Some(0);
    let mut mesh = Mesh::default();
    mesh.primitives.push(primitive);
    let mut material = Material::default();
    material
        .extensions
        .insert(CS_MATERIAL.into(), ClassicMaterial::default().to_json());
    let mut root = Node::default();
    root.extensions
        .insert(CS_SHAPE.into(), ShapeRoot::default().to_json());
    root.children.push(1);
    let half = std::f32::consts::FRAC_1_SQRT_2;
    root.rotation = Some([0.0, 0.0, half, half]);
    let mut part = Node::default();
    part.mesh = Some(0);
    let mut scene = Scene::default();
    scene.nodes.push(0);

    let mut animation = Animation::default();
    for (path, times, values, rate) in [
        (
            TargetPath::Translation,
            vec![0.0, 1.0 / 30.0, 2.0 / 30.0, f32::from(end_frame) / 30.0],
            vec![0., 0., 0., 0.5, 0., 0., 1., 0.5, 0., 1., 0.5, 0.],
            8,
        ),
        (
            TargetPath::Scale,
            vec![0.0, 1.0 / 30.0],
            vec![1., 2., 1., 3., 1., 2.],
            4,
        ),
    ] {
        let mut sampler = AnimationSampler::default();
        sampler.input = builder
            .add_accessor(AccessorSpec::new(AccessorData::F32(times), ElementType::Scalar).bounds())
            .unwrap();
        sampler.output = builder
            .add_accessor(AccessorSpec::new(AccessorData::F32(values), ElementType::Vec3))
            .unwrap();
        sampler.extensions.insert(
            CS_TIMELINE.into(),
            Value::Object(Object::from([("keys_per_second".into(), Value::uint(rate))])),
        );
        let mut channel = Channel::default();
        channel.sampler = animation.samplers.len() as u32;
        channel.target.node = Some(0);
        channel.target.path = path;
        animation.samplers.push(sampler);
        animation.channels.push(channel);
    }

    let document = builder.document_mut();
    document.materials.push(material);
    document.meshes.push(mesh);
    document.nodes.extend([root, part]);
    document.scenes.push(scene);
    document.scene = Some(0);
    document.animations.push(animation);
    let shape = ShapeAsset::from_slice(&shape::finish_glb(builder).unwrap()).unwrap();
    Arc::new(EmitterShape::new(Arc::new(shape)))
}

#[test]
fn t_fxr_04_seeded_shape_checkpoints_and_root_hold() {
    let shape = animated_shape(3);
    // Effects hold the exact last keys from frame 2 through the wrap at 3.
    for clock in [0.25, 0.3125] {
        let (center, scale) = shape.sample(clock, 8.0).unwrap();
        assert!(center.distance(Vec3::new(0.0, 3.5, 1.0)) <= 1e-5);
        assert_eq!(scale, Vec3::new(3.0, 1.0, 2.0));
    }
    let (center, scale) = shape.sample(0.375, 8.0).unwrap();
    assert!(center.distance(Vec3::new(-2.0, 1.0, 0.5)) <= 1e-5);
    assert_eq!(scale, Vec3::new(1.0, 2.0, 1.0));

    let mut common = common();
    common.offset = [0.25, 0.5, 0.0];
    common.velocity = [0.25, 0.0, 0.0];
    common.spin = [0.0, 0.125, 0.0];
    common.frame_rate = 64.0;
    let state = common.state;
    let asset = ParticlePart {
        emitter_shape: Some("meshes/emitter.glb".into()),
        emitter_rate: 8.0,
        life_min: 2.0 * DT,
        life_max: 2.0 * DT,
        size_min: 0.5,
        size_max: 0.5,
        box_min: [0.25, 0.125, -0.5],
        box_max: [0.25, 0.125, -0.5],
        ..particle_asset()
    };
    let factories = PartFactories {
        particle: factory(ParticleTuning::default(), move |id| {
            (id == "meshes/emitter.glb").then(|| Arc::clone(&shape))
        }),
        ..PartFactories::default()
    };
    let mut instance = EffectRuntime::<()>::new(42)
        .with_factories(factories)
        .create_persistent(Arc::new(bundle(common, asset)))
        .unwrap();
    instance.placement.position = Vec3::new(1.0, -1.0, 2.0);
    instance.placement.set_direction(Vec3::X);
    instance.placement.plug_scale = 1.5;
    instance.start();
    let golden = [
        (1, [-2.02569062, 1.60937500, 2.53655845]),
        (10, [1.51169573, 3.42264416, 4.16030812]),
        (100, [0.41304112, 1.71584224, 3.74671438]),
    ];
    let mut previous = 0;
    for (step, center) in golden {
        for _ in previous..step {
            instance.update(DT, FRAME, 60.0);
        }
        let quads = draw(&instance, FRAME);
        let [quad] = quads.as_slice() else {
            panic!("step {step} expected only one particle quad, got {quads:?}");
        };
        assert_quad(
            quad,
            [center, [0.75, 0.0, 0.0], [0.0, 0.75, 0.0]],
            [255; 4],
            Some("textures/b.ktx2"),
            state,
        );
        previous = step;
    }
    instance.stop(true);
    instance.start();
    instance.update(DT, FRAME, 60.0);
    let quads = draw(&instance, FRAME);
    let [quad] = quads.as_slice() else {
        panic!("expected one quad after restart")
    };
    assert_quad(
        quad,
        [golden[0].1, [0.75, 0.0, 0.0], [0.0, 0.75, 0.0]],
        [255; 4],
        Some("textures/b.ktx2"),
        state,
    );
}

#[test]
fn t_fxr_06_emitter_holds_the_last_key_at_frame_nine_and_a_half() {
    let shape = animated_shape(10);
    assert_eq!(shape.frame_count, 10.0);
    let (center, scale) = shape.sample(1.0, 9.5).unwrap();
    assert!(center.distance(Vec3::new(0.0, 3.5, 1.0)) <= 1e-5);
    assert_eq!(scale, Vec3::new(3.0, 1.0, 2.0));
    let (center, scale) = shape.sample(1.0, 10.0).unwrap();
    assert!(center.distance(Vec3::new(-2.0, 1.0, 0.5)) <= 1e-5);
    assert_eq!(scale, Vec3::new(1.0, 2.0, 1.0));
}

#[test]
fn t_fxr_04_thinning_at_near_far_and_beyond() {
    for (distance, detail, no_thinning, expected) in [
        (5.0, EffectDetail::Full, false, 12),
        (10.0, EffectDetail::Full, false, 10),
        (20.0, EffectDetail::Full, false, 6),
        (30.0, EffectDetail::Full, false, 0),
        (40.0, EffectDetail::Full, false, 0),
        (20.0, EffectDetail::Reduced, false, 4),
        (40.0, EffectDetail::Full, true, 12),
        (40.0, EffectDetail::Reduced, true, 8),
    ] {
        let camera = EffectCamera {
            eye: Vec3::Z * distance,
            ..CAMERA
        };
        let frame = EffectFrame {
            camera: &camera,
            detail,
            ..FRAME
        };
        let asset = ParticlePart {
            max_particles: 12,
            burst: 2,
            flags: u8::from(no_thinning),
            ..particle_asset()
        };
        let mut instance = EffectRuntime::<()>::new(42)
            .create_persistent(Arc::new(bundle(common(), asset)))
            .unwrap();
        instance.start();
        for _ in 0..10 {
            instance.update(DT, frame, 60.0);
        }
        assert_eq!(
            draw(&instance, frame).len(),
            expected,
            "distance {distance}, detail {detail:?}"
        );
    }
}

#[test]
fn t_fxr_04_profile_tuning_is_applied_to_the_runtime() {
    let source = MemorySource::new()
        .with(
            "profile/profile.toml",
            "name = 'effects'
version = '1.0.0'
profile_api = '1.0'
[parts]
values = ['effects']",
        )
        .with(
            "profile/effects.toml",
            "thin_near = 1.0\nthin_far = 5.0\nspread_roll_unit = 1.0\nturn_degenerate = 'negate'",
        );
    let profile = Profile::load(
        &source,
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    )
    .unwrap();
    let tuning = ParticleTuning::from_profile(&profile).unwrap();
    assert_eq!(tuning.spread_roll_unit, 1.0);
    assert_eq!(tuning.turn(Vec3::Z, Vec3::NEG_Z) * Vec3::Y, Vec3::NEG_Y);
    let asset = Arc::new(bundle(common(), particle_asset()));
    let mut runtime = EffectRuntime::from_profile(42, &profile).unwrap();
    runtime.spawn_request(asset, (), |_| {}).unwrap();
    runtime.update_requests(DT, FRAME, |_| {});
    let mut quads = Vec::new();
    runtime.draw_requests(FRAME, &mut quads);
    assert!(quads.is_empty());
}

#[test]
fn t_fxr_04_zero_thinning_limit_hides_moving_particles() {
    let asset = ParticlePart {
        max_particles: 50,
        emit_interval: 4.0 * DT,
        emit_kind: EmitKind::Gather,
        gather_point: [1.0, 0.0, 0.0],
        speed: 1.0,
        ..particle_asset()
    };
    let tuning = ParticleTuning::default();
    assert_eq!(tuning.limit(&asset, EffectDetail::Full, 29.5), 0);
    assert_eq!(tuning.limit(&asset, EffectDetail::Full, 29.0), 1);
    assert_eq!(tuning.limit(&asset, EffectDetail::Reduced, 29.0), 0);
    assert_eq!(tuning.limit(&asset, EffectDetail::Reduced, 31.0), 0);
    let camera = EffectCamera {
        eye: Vec3::Z * 29.5,
        ..CAMERA
    };
    let thinned = EffectFrame {
        camera: &camera,
        ..FRAME
    };
    let mut instance = EffectRuntime::<()>::new(42)
        .create_persistent(Arc::new(bundle(common(), asset)))
        .unwrap();
    instance.start();
    for _ in 0..2 {
        instance.update(DT, thinned, 60.0);
        assert!(draw(&instance, thinned).is_empty());
    }
    instance.update(DT, FRAME, 60.0);
    let quads = draw(&instance, FRAME);
    let [quad] = quads.as_slice() else {
        panic!("expected the particle that emitted at 29.5 m");
    };
    assert_quad(
        quad,
        [[f64::from(2.0 * DT), 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        [255; 4],
        Some("textures/a.ktx2"),
        common().state,
    );
}

#[test]
fn t_fxr_04_four_particle_pool_draw_order() {
    const GRID: u32 = keys::DEFAULT_RANDOM_STEPS;
    let dimensions = |life, size| [(GRID, life * GRID / 8), (GRID, size * GRID / 8)];
    let spawn = |x, y, z| {
        [
            (360, 0),
            (GRID, z * GRID / 8),
            (GRID, y * GRID / 8),
            (GRID, x * GRID / 8),
        ]
    };
    let mut draws = Vec::new();
    draws.extend(
        [(3, 0), (0, 1), (3, 2), (1, 3)]
            .into_iter()
            .flat_map(|(l, s)| dimensions(l, s)),
    );
    draws.extend(spawn(1, 2, 3)); // Step 1 emits slots 0 and 1.
    draws.extend(spawn(2, 3, 4));
    draws.extend(dimensions(1, 4)); // Step 2 ends slot 1.
    draws.extend(spawn(3, 4, 5)); // Step 3 emits slots 2 and 3.
    draws.extend(spawn(4, 5, 6));
    draws.extend(spawn(5, 6, 7)); // Step 5 reuses slot 1, then ends slots 0 and 3.
    draws.extend(dimensions(3, 5));
    draws.extend(dimensions(3, 6));
    draws.extend(spawn(6, 1, 2)); // Step 7 reuses slots 0 and 3, then ends slots 2 and 1.
    draws.extend(spawn(7, 2, 3));
    draws.extend(dimensions(0, 7));
    draws.extend(dimensions(3, 0));
    draws.extend(spawn(1, 3, 5)); // Step 9 reuses slots 2 and 1, in that order.
    draws.extend(spawn(2, 4, 6));
    draws.extend(dimensions(3, 1)); // Step 10 ends slot 2.
    // Reset appends alive slots 0, 3, 1 to free slot 2 and redraws the whole queue.
    draws.extend(
        [(0, 2), (0, 3), (3, 4), (3, 5)]
            .into_iter()
            .flat_map(|(l, s)| dimensions(l, s)),
    );
    draws.extend(spawn(3, 5, 7)); // First restarted step emits slots 2 and 0.
    draws.extend(spawn(4, 6, 1));
    draws.extend(dimensions(3, 0)); // The second step ends both particles.
    draws.extend(dimensions(3, 1));
    // The following step resets the dying part in free order 3, 1, 2, 0.
    draws.extend(
        [(3, 2), (3, 3), (3, 4), (3, 5)]
            .into_iter()
            .flat_map(|(l, s)| dimensions(l, s)),
    );

    let draw_count = draws.len();
    let script = Rc::new(RefCell::new(draws.into_iter()));
    let replay = Rc::clone(&script);
    let asset = ParticlePart {
        max_particles: 4,
        burst: 2,
        emit_interval: 2.0 * DT,
        life_min: DT,
        life_max: 9.0 * DT,
        size_min: 1.0,
        size_max: 5.0,
        spread: 0.75,
        box_max: [8.0, 16.0, 24.0],
        ..particle_asset()
    };
    let mut instance = EffectRuntime::<()>::new(42)
        .create_persistent_with(Arc::new(bundle(common(), asset)), |random| {
            random.with_replay(move |bound| {
                let (expected, value) = replay.borrow_mut().next().unwrap();
                assert_eq!(bound.get(), expected);
                value
            })
        })
        .unwrap();
    assert_eq!(script.borrow().len(), draw_count - 8);
    instance.start();

    fn check(instance: &Instance, expected: &[([f32; 3], f32)]) {
        let quads = draw(instance, FRAME);
        assert_eq!(quads.len(), expected.len());
        for (quad, &(centre, width)) in quads.iter().zip(expected) {
            let Primitive::Quad {
                vertices: [a, b, c, d],
                ..
            } = quad
            else {
                panic!("expected a quad");
            };
            assert_eq!(
                (a.position + b.position + c.position + d.position) * 0.25,
                Vec3::from(centre)
            );
            assert_eq!(b.position.x - a.position.x, width);
        }
    }

    // Submissions retain FXR-072 slot order.
    for step in 1..=10 {
        instance.update(DT, FRAME, 60.0);
        match step {
            1 => check(&instance, &[([1.0, 4.0, 9.0], 1.0), ([2.0, 6.0, 12.0], 1.5)]),
            3 => check(
                &instance,
                &[
                    ([1.0, 4.0, 9.0], 1.0),
                    ([3.0, 8.0, 15.0], 2.0),
                    ([4.0, 10.0, 18.0], 2.5),
                ],
            ),
            5 => check(&instance, &[([5.0, 12.0, 21.0], 3.0), ([3.0, 8.0, 15.0], 2.0)]),
            7 => check(&instance, &[([6.0, 2.0, 6.0], 3.5), ([7.0, 4.0, 9.0], 4.0)]),
            9 => check(
                &instance,
                &[
                    ([6.0, 2.0, 6.0], 3.5),
                    ([2.0, 8.0, 18.0], 1.0),
                    ([1.0, 6.0, 15.0], 4.5),
                    ([7.0, 4.0, 9.0], 4.0),
                ],
            ),
            _ => {}
        }
    }
    instance.stop(true);
    check(&instance, &[]);
    instance.start();
    instance.update(DT, FRAME, 60.0);
    check(&instance, &[([4.0, 12.0, 3.0], 2.5), ([3.0, 10.0, 21.0], 2.0)]);
    instance.stop(false);
    instance.update(DT, FRAME, 60.0);
    check(&instance, &[]);
    assert_eq!(instance.parts()[0].state().life, PartLife::Dying);
    assert_eq!(script.borrow().len(), 8);
    instance.update(DT, FRAME, 60.0);
    assert_eq!(instance.parts()[0].state().life, PartLife::Dead);
    assert_eq!(script.borrow().len(), 0);
}

#[test]
fn t_fxr_04_blink_timer_and_independent_particle_fade() {
    let mut common = common();
    common.show_time = 0.25;
    common.hide_time = 0.5;
    common.fade_in = 0.125;
    common.fade_out = 0.25;
    let mut particle = particle_asset();
    particle.emit_interval = 0.25;
    particle.life_min = 0.125;
    particle.life_max = 0.125;
    let mut instance = EffectRuntime::<()>::new(42)
        .create_persistent(Arc::new(bundle(common, particle)))
        .unwrap();
    instance.start();
    instance.update(0.25, FRAME, 60.0);
    assert!(draw(&instance, FRAME).is_empty());
    instance.update(0.375, FRAME, 60.0);
    assert!(draw(&instance, FRAME).is_empty());
    instance.update(0.125, FRAME, 60.0);
    assert!(draw(&instance, FRAME).is_empty());
    instance.update(0.125, FRAME, 60.0);

    let alpha = |expected| {
        move |instance: &Instance| {
            let quads = draw(instance, FRAME);
            let [
                Primitive::Quad {
                    vertices: [v, ..], ..
                },
            ] = quads.as_slice()
            else {
                panic!("expected one live particle quad");
            };
            assert_eq!(v.colour, [255, 255, 255, expected]);
        }
    };
    alpha(0)(&instance);
    instance.update(0.25, FRAME, 60.0);
    assert!(!instance.parts()[0].state().shown);
    alpha(255)(&instance);
    instance.stop(false);
    instance.update(0.125, FRAME, 60.0);
    assert_eq!(instance.parts()[0].state().life, PartLife::Dying);
    alpha(127)(&instance);
    instance.update(0.0, FRAME, 60.0);
    assert_eq!(instance.parts()[0].state().life, PartLife::Dying);
    assert!(draw(&instance, FRAME).is_empty());
    instance.update(0.0, FRAME, 60.0);
    assert_eq!(instance.parts()[0].state().life, PartLife::Dead);
}

#[test]
fn t_fxr_04_empty_frames_and_missing_shape() {
    for (state, frames, shape, expected) in [
        (0, vec![], None, 0),
        (0, vec![None], None, 0),
        (1, vec![], None, 1),
        (1, vec![None], None, 1),
        (1, vec![], Some("meshes/missing.glb".into()), 0),
    ] {
        let common = PartCommon {
            state,
            frames,
            ..common()
        };
        let asset = ParticlePart {
            emitter_shape: shape,
            ..particle_asset()
        };
        let mut instance = EffectRuntime::<()>::new(42)
            .create_persistent(Arc::new(bundle(common, asset)))
            .unwrap();
        instance.start();
        instance.update(DT, FRAME, 60.0);
        let quads = draw(&instance, FRAME);
        assert_eq!(quads.len(), expected);
        if let [Primitive::Quad { surface, .. }] = quads.as_slice() {
            assert!(surface.texture.is_none());
        }
    }
}

// FXR-030 and FXR-034 (Q-292): a re-emitted particle keeps the spin its slot's previous particle ended with, and a
// reset of the part keeps it too; only a new instance starts at 0.
#[test]
fn t_fxr_04_reused_slot_keeps_the_previous_spin() {
    let asset = particle_asset();
    let mut random = EffectRandom::new(7, 1, std::num::NonZeroU32::new(100).unwrap());
    let blank = || Particle {
        anchor: Vec3::ZERO,
        axis: Vec3::Y,
        offset: Vec3::X,
        velocity: Vec3::ZERO,
        size: 1.0,
        age: 0.0,
        spin: 0.0,
        drop_speed: 0.0,
        drop: 0.0,
        vertices: [EffectVertex {
            position: Vec3::ZERO,
            uv: Vec2::ZERO,
            colour: [0; 4],
        }; 4],
        frame: 0,
        hidden: false,
    };
    let mut slot = Slot::default();
    slot.occupy(blank());
    assert_eq!(slot.live.as_ref().unwrap().spin, 0.0);
    slot.live.as_mut().unwrap().spin = -0.2909;
    slot.end(&asset, &mut random);
    assert!(slot.live.is_none());
    slot.occupy(blank());
    assert_eq!(slot.live.as_ref().unwrap().spin, -0.2909);
    // A part reset frees the slot and keeps the particle's spin (Particles::reset).
    slot.live.as_mut().unwrap().spin = 1.5;
    slot.end(&asset, &mut random);
    slot.release(&asset, &mut random);
    slot.occupy(blank());
    assert_eq!(slot.live.as_ref().unwrap().spin, 1.5);
    // A new instance starts at 0.
    assert_eq!(Slot::default().carried_spin, 0.0);
}

/// A started instance of the particle part `particle` with the [`common`] part fields.
fn started(particle: &ParticlePart) -> Instance {
    let mut instance = EffectRuntime::<()>::new(1)
        .create_persistent(Arc::new(bundle(common(), particle.clone())))
        .unwrap();
    instance.placement.plug_scale = 1.0;
    instance.start();
    instance
}

// ENG-012 (Q-1642): an interval-0 emitter emits once per frame, in its step. The draw pass's rebuild after the step
// emits nothing and draws no random number: each frame adds one particle, and the instance draws the same random
// numbers as one that is only stepped.
#[test]
fn eng_012_an_interval_0_emitter_emits_once_per_frame() {
    let mut particle = particle_asset();
    particle.max_particles = 16;
    let (mut refreshed, mut stepped) = (started(&particle), started(&particle));
    for frame in 1..=6 {
        refreshed.update(DT, FRAME, 60.0);
        refreshed.refresh(FRAME);
        stepped.update(DT, FRAME, 60.0);
        assert_eq!(draw(&refreshed, FRAME).len(), frame, "one new particle per frame");
        assert_eq!(refreshed.random_draws(), stepped.random_draws());
    }
}

// ENG-012 (Q-1642): the draw pass rebuilds each particle's quad from its state after the step, seen from the frame's
// camera, and hides one past its end age without ending it; the next step ends it as it would have.
#[test]
fn eng_012_the_rebuild_hides_a_particle_past_its_end_age_until_the_next_step() {
    let mut particle = particle_asset();
    particle.life_min = DT;
    particle.life_max = DT;
    particle.emit_interval = 1.0;
    let (mut refreshed, mut stepped) = (started(&particle), started(&particle));
    for instance in [&mut refreshed, &mut stepped] {
        // The step emits the particle, draws it at age 0 and ages it to its end age.
        instance.update(DT, FRAME, 60.0);
    }
    assert_eq!(draw(&refreshed, FRAME).len(), 1);
    refreshed.refresh(FRAME);
    assert!(draw(&refreshed, FRAME).is_empty(), "hidden past its end age");
    assert_eq!(refreshed.random_draws(), stepped.random_draws());
    refreshed.update(DT, FRAME, 60.0);
    stepped.update(DT, FRAME, 60.0);
    assert_eq!(refreshed.random_draws(), stepped.random_draws());
    assert_eq!(draw(&refreshed, FRAME), draw(&stepped, FRAME));
}
