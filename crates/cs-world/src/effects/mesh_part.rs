//! Mesh effect animation, placement and culling (FXR-050 to FXR-054).

use std::sync::Arc;

use cs_formats::effect::{FaceCamera, MeshPart as MeshPartAsset, PartCommon};
use cs_formats::mesh::{Bounds, TextureSource};
use cs_formats::shape::{RootAnimation, ShapeAsset, Transform};
use cs_profile::Profile;
use glam::{Mat3, Mat4, Vec2, Vec3, Vec3Swizzles};

use super::instance::EffectRandom;
use super::math::{TurnDegenerate, alpha_byte, euler, turn};
use super::part::{MeshFactory, PartBehavior, PartContext, PartLife, PartState, fade_end};
use super::{EffectSurface, Primitive, PrimitiveSink};

/// Mesh effect settings (FXR-121).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshTuning {
    pub turn_quantum: f32,
    pub turn_degenerate: TurnDegenerate,
    pub mesh_grow_clock: bool,
    pub mesh_cull_factor: f32,
}

impl Default for MeshTuning {
    fn default() -> Self {
        Self {
            turn_quantum: 0.0,
            turn_degenerate: TurnDegenerate::default(),
            mesh_grow_clock: false,
            mesh_cull_factor: 3.0,
        }
    }
}

impl MeshTuning {
    pub fn from_profile(profile: &Profile) -> Self {
        Self {
            turn_quantum: profile.float("effects.turn_quantum").unwrap_or_default() as f32,
            turn_degenerate: if profile.str("effects.turn_degenerate") == Some("negate") {
                TurnDegenerate::Negate
            } else {
                TurnDegenerate::HalfTurn
            },
            mesh_grow_clock: profile.bool("effects.mesh_grow_clock").unwrap_or_default(),
            mesh_cull_factor: profile
                .float("effects.mesh_cull_factor")
                .map_or(Self::default().mesh_cull_factor, |n| n as f32),
        }
    }

    /// Registers mesh effects through [`super::part::PartFactories::mesh_part`]. The resolver looks
    /// up prepared shapes by asset ID at instance creation. A missing shape produces no primitives.
    pub fn factory(self, resolve: impl Fn(&str) -> Option<Arc<MeshShape>> + 'static) -> MeshFactory {
        Box::new(move |_, asset| Box::new(MeshPart::new(asset, self, resolve(&asset.shape))))
    }
}

/// Shape data shared by all running mesh parts using that shape. Prepare once when loading the asset.
#[derive(Debug)]
pub struct MeshShape {
    bind: Transform,
    animation: Option<RootAnimation>,
    parts: Vec<ShapePart>,
}

#[derive(Debug)]
struct ShapePart {
    pivot: Vec3,
    bounds: Bounds,
    textures: Vec<Option<Arc<str>>>,
}

impl ShapePart {
    fn world_sphere(&self, model: Mat4, factor: f32) -> (Vec3, f32) {
        let min = Vec3::from(self.bounds.min);
        let max = Vec3::from(self.bounds.max);
        let centre = model.transform_point3(min * 0.5 + max * 0.5);
        let extent = max * 0.5 - min * 0.5;
        (centre, extent.length() * factor)
    }
}

impl MeshShape {
    /// Prepares the validated shape's root channels for sampling on the effect's frame clock.
    pub fn new(shape: &ShapeAsset) -> Self {
        let mesh = shape.mesh_asset();
        let parts = shape.parts().iter().filter_map(|part| {
            let bounds = mesh.meshes().get(part.mesh)?.bounds;
            let textures = match mesh
                .materials()
                .get(part.material)
                .map(|material| &material.texture)
            {
                Some(TextureSource::Single(id)) => vec![Some(Arc::from(id.as_str()))],
                Some(TextureSource::Frames { frames, .. }) => frames
                    .iter()
                    .map(|frame| frame.as_deref().map(Arc::from))
                    .collect(),
                Some(TextureSource::None) | None => Vec::new(),
            };
            Some(ShapePart {
                pivot: Vec3::from(part.pivot),
                bounds,
                textures,
            })
        });
        Self {
            bind: shape.bind_transform(),
            animation: shape.animation().cloned(),
            parts: parts.collect(),
        }
    }

    /// Length of the root animation in whole effect frames (FXR-051).
    pub fn frame_count(&self) -> f32 {
        self.animation
            .as_ref()
            .map_or(0.0, RootAnimation::effect_frame_count)
    }

    /// Samples the FXR-051 root transform with the shape's static values for unkeyed components.
    pub fn root_at_frame(&self, frame: f32) -> Transform {
        self.root_with_translation(frame, self.bind.translation)
    }

    fn root_with_translation(&self, frame: f32, translation: [f32; 3]) -> Transform {
        let bind = Transform {
            translation,
            ..self.bind
        };
        self.animation
            .as_ref()
            .map_or(bind, |animation| animation.sample_effect_frame(bind, frame))
    }
}

#[derive(Debug)]
struct MeshPart {
    asset: MeshPartAsset,
    tuning: MeshTuning,
    shape_id: Arc<str>,
    shape: Option<Arc<MeshShape>>,
    growth: Vec3,
    uv_offset: Vec2,
    parts: Vec<ShapePartFrame>,
}

#[derive(Debug, Default, Clone)]
struct ShapePartFrame {
    flipbook: f32,
    visible: Option<(Mat4, f32)>,
}

impl MeshPart {
    fn new(asset: &MeshPartAsset, tuning: MeshTuning, shape: Option<Arc<MeshShape>>) -> Self {
        let parts = shape.as_ref().map_or_else(Vec::new, |shape| {
            vec![ShapePartFrame::default(); shape.parts.len()]
        });
        Self {
            asset: asset.clone(),
            tuning,
            shape_id: Arc::from(asset.shape.as_str()),
            shape,
            growth: Vec3::from(asset.grow),
            uv_offset: Vec2::ZERO,
            parts,
        }
    }

    fn blink_fade(&self) -> bool {
        self.asset.flags & 2 != 0
    }

    fn alpha(&self, state: PartState, context: PartContext<'_>) -> u8 {
        let common = context.common;
        if state.life == PartLife::Dying || !self.blink_fade() {
            return state.alpha(common);
        }
        let blink = state.blink_clock;
        let fraction = if blink <= common.fade_in {
            if common.fade_in == 0.0 {
                1.0
            } else {
                blink / common.fade_in
            }
        } else if blink < common.show_time - common.fade_out {
            1.0
        } else if common.fade_out > 0.0 {
            (common.show_time - blink) / common.fade_out
        } else {
            0.0
        };
        alpha_byte(fraction)
    }

    fn shape_frame(&self, clock: f32, count: f32) -> f32 {
        if count <= 1.0 {
            return 0.0;
        }
        let frame = clock * self.asset.shape_rate;
        if frame <= count - 1.0 {
            frame
        } else if self.asset.flags & 1 != 0 {
            frame - ((frame + 1.0) / count).floor() * count
        } else {
            count - 1.0
        }
    }

    fn part_matrix(&self, state: PartState, context: PartContext<'_>) -> Mat4 {
        let placement = context.placement;
        let forward = placement.forward();
        let orient = turn(
            forward,
            placement.direction(),
            self.tuning.turn_quantum,
            self.tuning.turn_degenerate,
            true,
        );
        let position = placement.position + orient * state.position;
        let mut rotation = orient * euler(state.clock * Vec3::from(context.common.spin));
        let mut delta = context.frame.camera.horizontal_back().xz();
        if self.asset.face_camera == FaceCamera::Back {
            delta = -delta;
        }
        let axis = placement.direction().xz();
        if self.asset.face_camera != FaceCamera::None && axis != Vec2::ZERO && delta != Vec2::ZERO {
            let yaw = delta.x.atan2(delta.y) - axis.x.atan2(axis.y);
            rotation = Mat3::from_rotation_y(yaw) * rotation;
        }
        let scale = ((self.growth * state.clock + Vec3::from(self.asset.base_scale)) * placement.scale())
            .max(Vec3::ZERO);
        Mat4::from_translation(position) * Mat4::from_scale(scale) * Mat4::from_mat3(rotation)
    }

    /// Each shape part's model matrix and camera distance for the current state, or none where it is hidden or
    /// culled.
    fn place(&mut self, state: PartState, context: PartContext<'_>) {
        let Some(shape) = self.shape.clone() else {
            return;
        };
        let world_from_root = state
            .shown
            .then(|| self.world_from_root(&shape, state, context))
            .flatten();
        for (part, frame) in shape.parts.iter().zip(&mut self.parts) {
            frame.visible = world_from_root.and_then(|world_from_root| {
                let model = world_from_root * Mat4::from_translation(part.pivot);
                let (centre, radius) = part.world_sphere(model, self.tuning.mesh_cull_factor);
                let distance = context.frame.camera.mesh_distance(centre, radius)?;
                Some((model, distance))
            });
        }
    }

    fn world_from_root(&self, shape: &MeshShape, state: PartState, context: PartContext<'_>) -> Option<Mat4> {
        let frame = self.shape_frame(state.clock, shape.frame_count());
        let root = shape
            .root_with_translation(frame, context.common.offset)
            .matrix()
            .ok()?;
        let root = Mat4::from_cols_array_2d(&root.columns().map(|col| col.map(|v| v as f32)));
        Some(self.part_matrix(state, context) * root)
    }
}

impl PartBehavior for MeshPart {
    fn reset(&mut self, _random: &mut EffectRandom) {
        self.growth = Vec3::from(self.asset.grow);
        self.uv_offset = Vec2::ZERO;
        for frame in &mut self.parts {
            frame.visible = None;
        }
    }

    fn step(&mut self, state: &mut PartState, context: PartContext<'_>, dt: f32, _random: &mut EffectRandom) {
        let common = context.common;
        self.uv_offset += Vec2::from(self.asset.uv_scroll) * dt;
        let growth_time = if self.tuning.mesh_grow_clock {
            state.clock
        } else {
            dt
        };
        self.growth += Vec3::from(self.asset.grow_acceleration) * growth_time;
        state.move_by(common, dt);
        self.place(*state, context);
        let Some(shape) = &self.shape else {
            return;
        };
        for (part, frame) in shape.parts.iter().zip(&mut self.parts) {
            if frame.visible.is_some() && part.textures.len() > 1 {
                frame.flipbook += dt * common.frame_rate;
            }
        }
    }

    fn refresh(&mut self, state: PartState, context: PartContext<'_>) {
        self.place(state, context);
    }

    fn ended(&self, state: PartState, common: &PartCommon) -> bool {
        self.blink_fade() || state.clock >= fade_end(common)
    }

    fn draw(&self, state: PartState, context: PartContext<'_>, sink: &mut dyn PrimitiveSink) {
        let Some(shape) = &self.shape else {
            return;
        };
        let common = context.common;
        let camera = context.frame.camera;
        let alpha = self.alpha(state, context);
        let force_blend = state.life == PartLife::Dying || state.clock <= common.fade_in;
        for (part, (shape_part, frame)) in shape.parts.iter().zip(&self.parts).enumerate() {
            let Some((world_from_mesh, distance)) = frame.visible else {
                continue;
            };
            let count = shape_part.textures.len();
            let frame = frame.flipbook.floor();
            let index = match count {
                0 | 1 => 0,
                _ if common.frame_flags & 1 != 0 => frame.rem_euclid(count as f32) as usize,
                _ if frame < count as f32 => frame as usize,
                _ => continue,
            };
            sink.submit(Primitive::MeshPart {
                shape: Arc::clone(&self.shape_id),
                part,
                world_from_mesh,
                uv_offset: self.uv_offset,
                lod: distance * camera.vertical_fov,
                alpha,
                surface: EffectSurface {
                    texture: shape_part.textures.get(index).cloned().flatten(),
                    state: common.state | u8::from(force_blend),
                    src_factor: common.src_factor,
                    dst_factor: common.dst_factor,
                    sort_distance: distance,
                },
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::{FRAC_1_SQRT_2, PI};

    use cs_formats::effect::{Effect, EffectPart, PartCommon, PartKind};
    use cs_formats::gltf::{
        AccessorData, AccessorSpec, Animation, AnimationSampler, CS_MATERIAL, CS_SHAPE, CS_TIMELINE,
        ElementType, GlbBuilder, Material, Mesh, Node, Primitive as GltfPrimitive, Scene, TargetPath,
        json::Value,
    };
    use cs_formats::mesh::{self, BlendFactor};
    use cs_formats::shape::{self, ShapeRoot};
    use cs_profile::{MemorySource, engine};

    use super::*;
    use crate::effects::instance::{EffectRuntime, Instance};
    use crate::effects::part::{EffectFrame, PartFactories};
    use crate::effects::{EffectCamera, EffectDetail, FlatGround};

    fn fixture(animated: bool) -> Arc<MeshShape> {
        shape_fixture(animated, false)
    }

    fn shape_fixture(animated: bool, rotation_only: bool) -> Arc<MeshShape> {
        shape_fixture_with_depth(animated, rotation_only, 0.0)
    }

    fn shape_fixture_with_depth(animated: bool, rotation_only: bool, depth: f32) -> Arc<MeshShape> {
        let mut builder = GlbBuilder::new();
        let positions = builder
            .add_accessor(
                AccessorSpec::new(
                    AccessorData::F32(vec![0., 0., 0., 2., 0., 0., 0., 2., depth]),
                    ElementType::Vec3,
                )
                .vertex()
                .bounds(),
            )
            .unwrap();
        let indices = builder
            .add_accessor(AccessorSpec::new(AccessorData::U16(vec![0, 1, 2]), ElementType::Scalar).index())
            .unwrap();
        let mut root = Node::default();
        root.translation = Some([10., 10., 10.]);
        root.rotation = Some([0.0, FRAC_1_SQRT_2, 0.0, FRAC_1_SQRT_2]);
        root.scale = Some([2.0, 3.0, 4.0]);
        root.children = vec![1, 2];
        root.extensions
            .insert(CS_SHAPE.into(), ShapeRoot::default().to_json());
        builder.document_mut().nodes.push(root);

        for (index, frames) in [
            vec![Some("textures/a0".into()), None, Some("textures/a2".into())],
            vec![Some("textures/b0".into()), Some("textures/b1".into())],
        ]
        .into_iter()
        .enumerate()
        {
            let mut material = Material::default();
            let mut classic = mesh::Material::default();
            classic.texture = TextureSource::Frames { frames, fps: 1.0 };
            material.extensions.insert(CS_MATERIAL.into(), classic.to_json());
            let mut primitive = GltfPrimitive::default();
            primitive.attributes.insert("POSITION".into(), positions);
            primitive.indices = Some(indices);
            primitive.material = Some(index as u32);
            let mut mesh = Mesh::default();
            mesh.primitives.push(primitive);
            let mut node = Node::default();
            node.mesh = Some(index as u32);
            node.translation = Some([index as f32; 3]);
            let doc = builder.document_mut();
            doc.materials.push(material);
            doc.meshes.push(mesh);
            doc.nodes.push(node);
        }

        let mut scene = Scene::default();
        scene.nodes.push(0);
        let doc = builder.document_mut();
        doc.scene = Some(0);
        doc.scenes.push(scene);
        builder.require_extension(CS_MATERIAL);
        if animated {
            add_animation(&mut builder, rotation_only);
        }
        let bytes = shape::finish_glb(builder).unwrap();
        Arc::new(MeshShape::new(&ShapeAsset::from_slice(&bytes).unwrap()))
    }

    fn add_animation(builder: &mut GlbBuilder, rotation_only: bool) {
        let mut animation = Animation::default();
        for (path, times, values, kind, rate) in [
            (
                TargetPath::Translation,
                (0..=10).map(|i| i as f32 / 30.0).collect(),
                (0..=10).flat_map(|i| [1.0 + i.min(9) as f32, 0.0, 0.0]).collect(),
                ElementType::Vec3,
                Some(2.0),
            ),
            (
                TargetPath::Rotation,
                vec![0., 1. / 30., 2. / 30.],
                vec![
                    0.,
                    0.,
                    0.,
                    1.,
                    0.,
                    -FRAC_1_SQRT_2,
                    0.,
                    -FRAC_1_SQRT_2,
                    0.,
                    -1.,
                    0.,
                    0.,
                ],
                ElementType::Vec4,
                None,
            ),
            (
                TargetPath::Scale,
                vec![1. / 60., 1. / 30.],
                vec![1., 2., 1., 2., 2., 1.],
                ElementType::Vec3,
                None,
            ),
        ] {
            if rotation_only && path != TargetPath::Rotation {
                continue;
            }
            let mut sampler = AnimationSampler::default();
            sampler.input = builder
                .add_accessor(AccessorSpec::new(AccessorData::F32(times), ElementType::Scalar).bounds())
                .unwrap();
            sampler.output = builder
                .add_accessor(AccessorSpec::new(AccessorData::F32(values), kind))
                .unwrap();
            if let Some(rate) = rate {
                sampler.extensions.insert(
                    CS_TIMELINE.into(),
                    Value::Object([("keys_per_second".into(), Value::float(rate))].into()),
                );
            }
            let mut channel = cs_formats::gltf::Channel::default();
            channel.sampler = animation.samplers.len() as u32;
            animation.samplers.push(sampler);
            channel.target.node = Some(0);
            channel.target.path = path;
            animation.channels.push(channel);
        }
        builder.document_mut().animations.push(animation);
        builder.require_extension(CS_TIMELINE);
    }

    fn asset() -> (PartCommon, MeshPartAsset) {
        let common = PartCommon {
            state: 2,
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
            frame_rate: 5.0,
            frame_flags: 1,
            frames: Vec::new(),
        };
        let mesh = MeshPartAsset {
            shape: "meshes/shape".into(),
            shape_rate: 2.0,
            flags: 0,
            face_camera: FaceCamera::None,
            uv_scroll: [2.0, -3.0],
            base_scale: [1.0; 3],
            grow: [0.0; 3],
            grow_acceleration: [0.0; 3],
        };
        (common, mesh)
    }

    fn instance(
        common: PartCommon,
        asset: MeshPartAsset,
        tuning: MeshTuning,
        shape: Arc<MeshShape>,
    ) -> Instance {
        let factories = PartFactories {
            mesh_part: tuning.factory(move |id| (id == "meshes/shape").then(|| Arc::clone(&shape))),
            ..PartFactories::default()
        };
        let mut instance = EffectRuntime::<()>::new(1)
            .with_factories(factories)
            .create_persistent(Arc::new(Effect {
                life: 0.0,
                speed: 0.0,
                shake_delay: 0.0,
                forward: 1,
                flags: 1,
                parts: vec![EffectPart {
                    common,
                    kind: PartKind::Mesh(asset),
                }],
            }))
            .unwrap();
        instance.start();
        instance
    }

    const CAMERA: EffectCamera = EffectCamera {
        eye: Vec3::new(12.25, 20.0, 40.0),
        look_at: Vec3::new(12.25, 20.0, 30.0),
        direction: Vec3::NEG_Z,
        rotation: Mat3::IDENTITY,
        near: 0.25,
        vertical_fov: 0.5,
        far: f32::INFINITY,
        aspect: None,
    };
    const FRAME: EffectFrame<'static> = EffectFrame {
        camera: &CAMERA,
        ground: &FlatGround {
            height: 0.0,
            lift: 0.0,
        },
        detail: EffectDetail::Full,
    };

    fn draws(instance: &Instance) -> Vec<Primitive> {
        let mut out = Vec::new();
        instance.draw(FRAME, &mut out);
        out
    }

    #[test]
    fn t_fxr_06_back_face_uses_view_direction_and_keeps_y_spin() {
        let (mut common, mut mesh) = asset();
        common.spin = [0.0, PI, 0.0];
        mesh.face_camera = FaceCamera::Back;
        for offset in [0.0, 3.64] {
            let mut instance = instance(
                common.clone(),
                mesh.clone(),
                MeshTuning::default(),
                fixture(false),
            );
            instance.placement.position = CAMERA.look_at + Vec3::X * offset;
            instance.placement.set_direction(Vec3::X);
            instance.update(0.25, FRAME, 60.0);
            let Primitive::MeshPart { world_from_mesh, .. } = draws(&instance)[0] else {
                panic!("expected a mesh part");
            };
            // Undo the fixture root's quarter-turn to inspect the mesh part's forward axis.
            let axis = world_from_mesh.transform_vector3(Vec3::NEG_X).normalize();
            assert!(axis.abs_diff_eq(Mat3::from_rotation_y(PI * 0.25) * Vec3::NEG_Z, 1e-5));
        }
    }

    #[test]
    fn t_fxr_11_fixed_landing_mesh_follows_only_its_own_source_heading() {
        use super::super::{
            hit::ProjectileSettings,
            motion::{Motion, MotionSettings},
            request::{Destination, EffectRequest, EntityJoint, tests as request_tests},
        };
        let mut world = request_tests::World {
            entities: vec![
                request_tests::character(1, CAMERA.look_at),
                request_tests::character(2, CAMERA.look_at + Vec3::X),
            ],
            local: None,
        };
        let (common, mesh) = asset();
        let shape = fixture(false);
        let mut runtime = EffectRuntime::new(1).with_factories(PartFactories {
            mesh_part: MeshTuning::default().factory(move |_| Some(Arc::clone(&shape))),
            ..PartFactories::default()
        });
        let mut effect = request_tests::bundle();
        effect.forward = 1;
        effect.parts = vec![EffectPart {
            common,
            kind: PartKind::Mesh(mesh),
        }];
        let effect = Arc::new(effect);
        let settings = MotionSettings::default();
        for target in [1, 2] {
            runtime
                .start_bundle(
                    effect.clone(),
                    EffectRequest {
                        effect_id: 1,
                        source: Some(EntityJoint { entity: 1, joint: 1 }),
                        destination: Destination::Entity(EntityJoint {
                            entity: target,
                            joint: -1,
                        }),
                        motion: Motion::Fixed,
                        tag: None,
                    },
                    &world,
                    &CAMERA,
                    settings,
                )
                .unwrap();
        }
        let mut neutral = None;
        for heading in [0.0, PI / 2.0, PI, -PI / 2.0] {
            world.entities[0].heading = heading;
            world.entities[1].heading = heading;
            runtime.update_effects(
                0.05,
                FRAME,
                &world,
                settings,
                ProjectileSettings::default(),
                |_| unreachable!(),
            );
            let mut output = Vec::new();
            runtime.draw_effects(FRAME, &mut output);
            let matrices: Vec<_> = output
                .iter()
                .filter_map(|part| match part {
                    Primitive::MeshPart {
                        part: 0,
                        world_from_mesh,
                        ..
                    } => Some(*world_from_mesh),
                    _ => None,
                })
                .collect();
            assert_eq!(matrices.len(), 2);
            let baseline = neutral.get_or_insert(matrices[0]);
            let around_caster = Mat4::from_translation(CAMERA.look_at)
                * Mat4::from_rotation_y(heading)
                * Mat4::from_translation(-CAMERA.look_at);
            assert!(matrices[0].abs_diff_eq(around_caster * *baseline, 1e-5));
            assert!(
                matrices[1]
                    .transform_vector3(Vec3::NEG_X)
                    .normalize()
                    .abs_diff_eq(Vec3::X, 1e-5)
            );
        }
    }

    #[test]
    fn f05_t_fxr_06_vertical_scale_uses_part_age_and_profile_growth_clock() {
        let shape = fixture(false);
        let (common, mut mesh) = asset();
        mesh.base_scale = [1.0, 0.3, 1.0];
        for (profile_text, growth_times) in [("", [0.25, 0.5]), ("mesh_grow_clock = true", [0.25, 0.75])] {
            let source = MemorySource::new()
                .with("profile/profile.toml", "name = 'mesh-growth-test'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['effects']")
                .with("profile/effects.toml", profile_text);
            let profile = Profile::load(
                &source,
                &engine::profile_schema().unwrap(),
                &engine::engine_tables().unwrap(),
            )
            .unwrap();
            let tuning = MeshTuning::from_profile(&profile);
            for grow in [10.0, 12.0] {
                mesh.grow = [0.0, grow, 0.0];
                for acceleration in [0.0, 2.0] {
                    mesh.grow_acceleration = [0.0, acceleration, 0.0];
                    let mut instance = instance(common.clone(), mesh.clone(), tuning, Arc::clone(&shape));
                    instance.placement.target_scale = 1.0;
                    for (age, growth_time) in [0.25, 0.5].into_iter().zip(growth_times) {
                        instance.update(0.25, FRAME, 60.0);
                        let primitives = draws(&instance);
                        let Some(Primitive::MeshPart { world_from_mesh, .. }) = primitives.first() else {
                            panic!("expected a visible mesh part");
                        };
                        let bottom = world_from_mesh.transform_point3(Vec3::ZERO);
                        let top = world_from_mesh.transform_point3(2.0 * Vec3::Y);
                        // The fixture has a 2 m local edge and a static root Y scale of 3.
                        let expected = 6.0 * (0.3 + (grow + acceleration * growth_time) * age);
                        assert!((top.y - bottom.y - expected).abs() < 1e-5);
                    }
                }
            }
        }
    }

    // ENG-012 (Q-1642): with the growth clock (`effects.mesh_grow_clock`) a mesh part grows once per frame, in its
    // step; the draw pass's rebuild places it again without growing it.
    #[test]
    fn eng_012_a_grow_clock_mesh_grows_once_per_frame() {
        let shape = fixture(false);
        let (common, mut mesh) = asset();
        mesh.grow = [0.0, 2.0, 0.0];
        mesh.grow_acceleration = [0.0, 4.0, 0.0];
        let tuning = MeshTuning {
            mesh_grow_clock: true,
            ..MeshTuning::default()
        };
        let new = || {
            let mut instance = instance(common.clone(), mesh.clone(), tuning, Arc::clone(&shape));
            instance.placement.target_scale = 1.0;
            instance
        };
        let (mut refreshed, mut stepped) = (new(), new());
        for _ in 0..4 {
            refreshed.update(0.25, FRAME, 60.0);
            refreshed.refresh(FRAME);
            stepped.update(0.25, FRAME, 60.0);
            let drawn = draws(&refreshed);
            assert!(!drawn.is_empty());
            assert_eq!(drawn, draws(&stepped));
        }
    }

    #[test]
    fn t_fxr_06_matrix_motion_growth_face_camera_and_flipbooks() {
        let shape = fixture(true);
        let (mut common, mut mesh) = asset();
        common.fade_in = 1.0;
        common.fade_out = 1.0;
        common.offset = [0.0, 0.0, 1.0];
        common.velocity = [0.0, 0.0, 1.0];
        common.acceleration = [0.0, 0.0, 4.0];
        common.spin = [0.0, 0.0, PI];
        mesh.base_scale = [1.0, 2.0, 3.0];
        mesh.grow = [1.0, 0.0, 0.0];
        mesh.grow_acceleration = [4.0, 0.0, 0.0];

        for (face, grow_clock, x_edge, z_edge) in [
            (FaceCamera::Front, false, -10.0, -12.0),
            (FaceCamera::Back, true, 12.0, 12.0),
        ] {
            mesh.face_camera = face;
            let tuning = MeshTuning {
                mesh_grow_clock: grow_clock,
                ..MeshTuning::default()
            };
            let mut instance = instance(common.clone(), mesh.clone(), tuning, Arc::clone(&shape));
            instance.placement.position = Vec3::new(10.0, 20.0, 30.0);
            instance.placement.set_direction(Vec3::X);
            instance.placement.target_scale = 2.0;
            instance.placement.plug_scale = 7.0;
            instance.update(0.25, FRAME, 60.0);
            let first = draws(&instance);
            assert!(matches!(&first[0], Primitive::MeshPart { surface, .. } if surface.texture.is_none()));
            instance.update(0.25, FRAME, 60.0);
            assert_eq!(instance.parts()[0].state().position, 2.25 * Vec3::Z);

            let expected = Mat4::from_cols(
                (z_edge * Vec3::Z).extend(0.0),
                (x_edge * Vec3::X).extend(0.0),
                (4.0 * Vec3::Y).extend(0.0),
                Vec3::new(12.25, 28.0, 30.0).extend(1.0),
            );
            let primitives = draws(&instance);
            assert_eq!(primitives.len(), 2);
            for (i, (draw, texture)) in primitives.iter().zip(["textures/a2", "textures/b0"]).enumerate() {
                let Primitive::MeshPart {
                    shape,
                    part,
                    world_from_mesh,
                    uv_offset,
                    alpha,
                    surface,
                    ..
                } = draw
                else {
                    panic!("expected mesh submission");
                };
                assert_eq!(shape.as_ref(), "meshes/shape");
                assert_eq!(*part, i);
                let expected = expected * Mat4::from_translation(Vec3::splat(i as f32));
                assert!(
                    world_from_mesh.abs_diff_eq(expected, 1e-5),
                    "{world_from_mesh:?} != {expected:?}"
                );
                assert_eq!(*uv_offset, Vec2::new(1.0, -1.5));
                assert_eq!(*alpha, 127);
                assert_eq!(surface.texture.as_deref(), Some(texture));
            }
            instance.update(0.125, FRAME, 60.0);
            assert!(matches!(&draws(&instance)[1], Primitive::MeshPart { surface, .. }
                if surface.texture.as_deref() == Some("textures/b1")));
            instance.stop(false);
            instance.update(0.5, FRAME, 60.0);
            assert!(matches!(
                draws(&instance)[0],
                Primitive::MeshPart { alpha: 127, .. }
            ));
            instance.update(0.5, FRAME, 60.0);
            assert!(draws(&instance).is_empty());
        }
    }

    #[test]
    fn t_fxr_06_shape_length_uses_end_time_and_wrap_extrapolates() {
        let shape = fixture(true);
        assert_eq!(shape.frame_count(), 10.0);
        let frame = shape.root_at_frame(0.5);
        assert_eq!(frame.translation, [1.5, 0.0, 0.0]);
        assert_eq!(frame.scale, [1.0, 2.0, 1.0]);
        let matrix = frame.matrix().unwrap();
        let [x, y, z] = matrix.transform_point([0., 0., 1.]);
        assert!((x - f64::from(1.5 + FRAC_1_SQRT_2)).abs() < 1e-6);
        assert_eq!(y, 0.0);
        assert!((z - f64::from(FRAC_1_SQRT_2)).abs() < 1e-6);
        assert_eq!(shape.root_at_frame(0.75).scale, [1.5, 2., 1.]);

        let (common, mut mesh) = asset();
        for (flags, x) in [(0, 10.0), (1, 0.5)] {
            mesh.flags = flags;
            let mut instance = instance(
                common.clone(),
                mesh.clone(),
                MeshTuning::default(),
                Arc::clone(&shape),
            );
            instance.update(4.75, FRAME, 60.0); // Shape frame 9.5 wraps to -0.5.
            let Primitive::MeshPart { world_from_mesh, .. } = draws(&instance)[0] else {
                panic!("expected mesh submission");
            };
            assert_eq!(world_from_mesh.transform_point3(Vec3::ZERO), x * Vec3::X);
        }
    }

    #[test]
    fn t_fxr_06_static_root_degenerate_turn_and_scale_floor() {
        let shape = fixture(false);
        assert_eq!(shape.frame_count(), 0.0);
        assert_eq!(shape.root_at_frame(5.0).translation, [10.0; 3]);

        let (mut common, mut mesh) = asset();
        common.offset = [0.0, 1.0, 0.0];
        mesh.grow = [0.0, -8.0, 0.0];
        for turn_degenerate in [TurnDegenerate::HalfTurn, TurnDegenerate::Negate] {
            let tuning = MeshTuning {
                turn_quantum: 0.0001,
                turn_degenerate,
                ..MeshTuning::default()
            };
            let mut instance = instance(common.clone(), mesh.clone(), tuning, Arc::clone(&shape));
            instance.placement.set_direction(Vec3::NEG_Z);
            instance.update(0.25, FRAME, 60.0);
            let Primitive::MeshPart { world_from_mesh, .. } = draws(&instance)[0] else {
                panic!("expected mesh submission");
            };
            let origin = world_from_mesh.transform_point3(Vec3::ZERO);
            assert!(origin.abs_diff_eq(Vec3::Y, 1e-5));
            assert!(
                world_from_mesh
                    .transform_vector3(Vec3::Z)
                    .normalize()
                    .abs_diff_eq(Vec3::NEG_X, 1e-5)
            );
            assert_eq!(world_from_mesh.transform_vector3(Vec3::Y), Vec3::ZERO);
        }
    }

    #[test]
    fn t_fxr_06_root_translation_uses_offset_only_without_keys() {
        let (mut common, mut mesh) = asset();
        common.offset = [1.0, 0.0, 2.0];
        mesh.base_scale = [2.0; 3];
        for (shape, shape_rate, expected_origin, expected_x, expected_y_scale) in [
            (
                fixture(false),
                2.0,
                Vec3::new(6.0, 0.0, -3.0),
                -4.0 * Vec3::X,
                6.0,
            ),
            (
                shape_fixture(true, true),
                0.0,
                Vec3::new(6.0, 0.0, -3.0),
                -4.0 * Vec3::Z,
                6.0,
            ),
            (fixture(true), 2.0, Vec3::new(2.0, 0.0, -5.0), -4.0 * Vec3::X, 4.0),
        ] {
            mesh.shape_rate = shape_rate;
            let mut instance = instance(common.clone(), mesh.clone(), MeshTuning::default(), shape);
            instance.placement.set_direction(Vec3::X);
            instance.update(0.5, FRAME, 60.0);
            let Primitive::MeshPart { world_from_mesh, .. } = draws(&instance)[0] else {
                panic!("expected mesh submission");
            };
            assert!(
                world_from_mesh
                    .transform_point3(Vec3::ZERO)
                    .abs_diff_eq(expected_origin, 1e-5)
            );
            assert!(
                world_from_mesh
                    .transform_vector3(Vec3::X)
                    .abs_diff_eq(expected_x, 1e-5)
            );
            assert!(
                world_from_mesh
                    .transform_vector3(Vec3::Y)
                    .abs_diff_eq(expected_y_scale * Vec3::Y, 1e-5)
            );
        }
    }

    #[test]
    fn t_fxr_06_flipbooks_use_f32_accumulators_and_expire_without_looping() {
        let (mut common, mesh) = asset();
        let dt = 0.033_333_333_f64 as f32;
        for (rate, count, steps, expected) in [(18.0, 7, 30, 4), (15.0, 3, 12, 2)] {
            common.frame_rate = rate;
            let mut shape = fixture(false);
            Arc::get_mut(&mut shape).unwrap().parts[0].textures = (0..count)
                .map(|i| Some(Arc::from(format!("textures/f{i}"))))
                .collect();
            let mut instance = instance(common.clone(), mesh.clone(), MeshTuning::default(), shape);
            for _ in 0..steps {
                instance.update(dt, FRAME, 60.0);
            }
            let expected = format!("textures/f{expected}");
            assert!(matches!(&draws(&instance)[0], Primitive::MeshPart { surface, .. }
                if surface.texture.as_deref() == Some(expected.as_str())));
        }

        common.frame_flags = 0;
        common.frame_rate = 15.0;
        let mut instance = instance(common, mesh, MeshTuning::default(), fixture(false));
        for _ in 0..5 {
            instance.update(dt, FRAME, 60.0);
        }
        assert!(matches!(
            draws(&instance).as_slice(),
            [Primitive::MeshPart { part: 0, .. }]
        ));
        for _ in 0..2 {
            instance.update(dt, FRAME, 60.0);
        }
        assert!(draws(&instance).is_empty());
    }

    #[test]
    fn t_fxr_06_flipbooks_pause_when_culled_and_survive_restart() {
        let (mut common, mesh) = asset();
        common.frame_rate = 4.0;
        let mut instance = instance(common, mesh, MeshTuning::default(), fixture(false));
        let camera = EffectCamera {
            eye: Vec3::Z * 5.0,
            look_at: Vec3::ZERO,
            vertical_fov: PI / 2.0,
            far: 50.0,
            aspect: Some(1.0),
            ..CAMERA
        };
        let bounded = EffectFrame {
            camera: &camera,
            ..FRAME
        };
        instance.update(0.25, bounded, 60.0); // Each flip-book advances to frame 1.
        instance.placement.position = Vec3::splat(100.0);
        instance.update(0.25, bounded, 60.0);
        let mut primitives = Vec::new();
        instance.draw(bounded, &mut primitives);
        assert!(primitives.is_empty());
        instance.stop(true);
        instance.start();
        instance.placement.position = Vec3::ZERO;
        instance.update(0.25, bounded, 60.0);
        instance.draw(bounded, &mut primitives);
        assert!(matches!(&primitives[0], Primitive::MeshPart { surface, .. }
            if surface.texture.as_deref() == Some("textures/a2")));
    }

    #[test]
    fn t_fxr_06_local_box_cull_and_step_12_flipbook() {
        let (mut common, mut mesh) = asset();
        common.frame_rate = 15.0;
        mesh.base_scale = [4.0; 3];
        let mut shape = shape_fixture_with_depth(false, false, 1.9);
        Arc::get_mut(&mut shape).unwrap().parts.truncate(1);
        let mut instance = instance(common, mesh, MeshTuning::default(), shape);

        let aspect = 1.5_f32;
        let depth = 12.0;
        let centre = Vec3::new(depth * aspect + 5.2 * (1.0 + aspect * aspect).sqrt(), 0.0, -depth);
        // The fixture root scales by (2, 3, 4) and then turns 90 degrees about +y.
        instance.placement.position = centre - Vec3::new(3.8, 3.0, -2.0) * 4.0;
        let mut camera = EffectCamera {
            eye: Vec3::ZERO,
            look_at: Vec3::NEG_Z,
            vertical_fov: PI / 2.0,
            far: 64.0,
            aspect: Some(aspect),
            ..CAMERA
        };
        let dt = 0.033_333_333_f64 as f32;
        for step in 1..=12 {
            if step == 11 {
                camera.eye.x += 16.0;
                camera.look_at.x += 16.0;
            }
            let frame = EffectFrame {
                camera: &camera,
                ..FRAME
            };
            instance.update(dt, frame, 60.0);
            let mut primitives = Vec::new();
            instance.draw(frame, &mut primitives);
            if step <= 10 {
                assert!(primitives.is_empty(), "step {step}");
            } else {
                let [
                    Primitive::MeshPart {
                        world_from_mesh,
                        lod,
                        surface,
                        ..
                    },
                ] = primitives.as_slice()
                else {
                    panic!("expected a visible mesh on step {step}");
                };
                let placed_centre = world_from_mesh.transform_point3(Vec3::new(1.0, 1.0, 0.95));
                assert!(placed_centre.abs_diff_eq(centre, 1e-5));
                let distance = camera.eye.distance(centre);
                assert!((surface.sort_distance - distance).abs() < 1e-5);
                assert!((*lod - distance * camera.vertical_fov).abs() < 1e-5);
                assert_eq!(surface.texture.as_deref(), Some("textures/a0"), "step {step}");
            }
        }
    }

    #[test]
    fn t_fxr_06_legacy_near_plane_and_radial_far_limit() {
        let camera = EffectCamera {
            eye: Vec3::ZERO,
            look_at: Vec3::NEG_Z,
            near: 2.0,
            vertical_fov: PI / 2.0,
            far: 8.0,
            aspect: Some(1.0),
            ..CAMERA
        };
        let near = 8.0 / 7.0;
        assert!(camera.mesh_distance(Vec3::NEG_Z * 1.5, 0.0).is_some());
        assert!(camera.mesh_distance(Vec3::NEG_Z * (near - 0.5), 0.5).is_none());
        assert!(camera.mesh_distance(Vec3::NEG_Z * 8.5, 0.5).is_none());
        assert!(camera.mesh_distance(Vec3::new(4.5, 0.0, -7.5), 0.5).is_none());
        assert!(camera.mesh_distance(Vec3::new(4.0, 0.0, -7.5), 0.5).is_some());
    }

    // FXR-052: the effect part's state and blend factors replace the shape materials' own; the
    // part's fade gives the alpha and its scroll the UV offset.
    #[test]
    fn fxr_052_part_state_and_blend_replace_the_shape_material() {
        let (mut common, mesh) = asset();
        common.src_factor = BlendFactor::One;
        common.dst_factor = BlendFactor::One;
        common.fade_out = 1.0;
        let mut instance = instance(common, mesh, MeshTuning::default(), fixture(false));
        instance.update(0.25, FRAME, 60.0);
        let primitives = draws(&instance);
        assert_eq!(primitives.len(), 2);
        for draw in &primitives {
            let Primitive::MeshPart {
                surface,
                alpha,
                uv_offset,
                ..
            } = draw
            else {
                panic!("expected mesh submission");
            };
            assert_eq!(surface.state, 2);
            assert_eq!(surface.src_factor, BlendFactor::One);
            assert_eq!(surface.dst_factor, BlendFactor::One);
            assert_eq!(*alpha, 255);
            assert_eq!(*uv_offset, Vec2::new(0.5, -0.75));
        }
    }

    #[test]
    fn t_fxr_06_blink_fade_hidden_and_immediate_dying_end() {
        let (mut common, mut mesh) = asset();
        common.fade_in = 0.5;
        common.fade_out = 0.5;
        common.show_time = 2.0;
        common.hide_time = 0.5;
        mesh.flags = 2;
        let mut instance = instance(common, mesh, MeshTuning::default(), fixture(true));
        for (dt, alpha) in [(0.25, 127), (0.5, 255), (1.0, 127)] {
            instance.update(dt, FRAME, 60.0);
            assert!(matches!(draws(&instance)[0], Primitive::MeshPart { alpha: a, .. } if a == alpha));
        }
        instance.update(0.25, FRAME, 60.0);
        assert!(draws(&instance).is_empty());
        instance.update(0.5, FRAME, 60.0);
        assert!(matches!(
            draws(&instance)[0],
            Primitive::MeshPart { alpha: 0, .. }
        ));
        instance.stop(false);
        instance.update(0.25, FRAME, 60.0);
        assert!(draws(&instance).is_empty());
        assert_eq!(instance.parts()[0].state().life, PartLife::Dead);
        instance.start();
        instance.update(0.25, FRAME, 60.0);
        assert!(
            matches!(&draws(&instance)[0], Primitive::MeshPart { uv_offset, surface, .. }
            if *uv_offset == Vec2::new(0.5, -0.75) && surface.texture.as_deref() == Some("textures/a0"))
        );
    }
}
