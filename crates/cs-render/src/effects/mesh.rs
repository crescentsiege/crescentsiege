//! Shape parts and weapon glow layers with effect material overrides.

use cs_world::effects::{EffectSurface, Primitive};
use glam::Mat4;

use super::{EffectDraw, EmptyFrame, MeshStyle, effect_material};
use crate::material::{MaterialTexture, MaterialViews};
use crate::mesh::{GpuMesh, MeshHandle, MeshProfileSettings, ProgressiveInstance};
use crate::passes::ClassicFrame;
use crate::world::objects::{ShapeResources, shape_bindings};
use crate::{GpuDevice, RenderError};

/// Resources resolved from a submission's shape or weapon effect mesh asset ID.
#[derive(Debug)]
pub enum EffectMeshAsset<'a> {
    Shape(&'a ShapeResources),
    /// Use the same mesh index as the one that supplied the glow's local bounds and normal.
    Glow {
        asset: &'a MeshHandle,
        mesh: usize,
    },
}

/// The working index buffers of one effect shape part or one weapon glow layer.
/// Keep one slot per submission identity across frames, including while it is hidden.
#[derive(Debug, Default)]
pub struct EffectMeshInstance(Option<Geometry>);

#[derive(Debug)]
struct Geometry {
    asset: MeshHandle,
    mesh: usize,
    progressive: Vec<Option<ProgressiveInstance>>,
}

/// Visible geometry and the simulation's resolved placement and material parameters.
#[derive(Debug)]
pub struct PreparedEffectMesh<'geometry, 'primitive> {
    mesh: &'geometry GpuMesh,
    progressive: &'geometry [Option<ProgressiveInstance>],
    settings: MeshProfileSettings,
    surface: &'primitive EffectSurface,
    model: Mat4,
    style: Option<MeshStyle>,
}

impl EffectMeshInstance {
    /// Prepare a mesh part or glow layer submitted by simulation, using the GPU device that owns
    /// the mesh asset. Unavailable assets, wrong asset kinds and absent parts return `None`.
    pub fn prepare<'geometry, 'primitive>(
        &'geometry mut self,
        gpu: &GpuDevice,
        settings: MeshProfileSettings,
        primitive: &'primitive Primitive,
        asset: EffectMeshAsset<'_>,
    ) -> Option<PreparedEffectMesh<'geometry, 'primitive>> {
        let (asset, mesh, model, lod, surface, style) = match (primitive, asset) {
            (
                Primitive::MeshPart {
                    part,
                    world_from_mesh,
                    uv_offset,
                    lod,
                    alpha,
                    surface,
                    ..
                },
                EffectMeshAsset::Shape(shape),
            ) => {
                let (asset, mesh) = shape.part_geometry(*part)?;
                let style = MeshStyle {
                    uv_offset: *uv_offset,
                    alpha: *alpha,
                };
                (asset, mesh, *world_from_mesh, *lod, surface, Some(style))
            }
            (
                Primitive::GlowLayer {
                    world_from_mesh,
                    lod,
                    surface,
                    ..
                },
                EffectMeshAsset::Glow { asset, mesh },
            ) => (asset, mesh, *world_from_mesh, *lod, surface, None),
            _ => return None,
        };
        let source = asset.asset()?.meshes.get(mesh)?;
        if !model.is_finite() {
            return None;
        }

        if self
            .0
            .as_ref()
            .is_none_or(|geometry| geometry.mesh != mesh || !geometry.asset.shares_resource(asset))
        {
            self.0 = Some(Geometry {
                asset: asset.clone(),
                mesh,
                progressive: source
                    .primitives
                    .iter()
                    .enumerate()
                    .map(|(index, _)| ProgressiveInstance::new(asset, mesh, index))
                    .collect(),
            });
        }
        let geometry = self.0.as_mut()?;
        for detail in geometry.progressive.iter_mut().flatten() {
            detail.set_distance(lod);
            detail.update(gpu.queue());
        }
        Some(PreparedEffectMesh {
            mesh: geometry.asset.asset()?.meshes.get(mesh)?,
            progressive: &geometry.progressive,
            settings,
            surface,
            model,
            style,
        })
    }
}

impl EffectDraw {
    /// Submit a prepared mesh part or glow layer at its position in simulation order. Interleave
    /// this with [`Self::draw`] for quads, ground parts and trails in the same classic frame.
    pub fn draw_mesh<'frame>(
        &mut self,
        frame: &mut ClassicFrame<'frame>,
        effect: PreparedEffectMesh<'frame, '_>,
        mut texture: impl FnMut(&str) -> Option<MaterialTexture>,
    ) -> Result<(), RenderError> {
        let mut material = effect_material(effect.surface);
        if effect.style.is_none() {
            material.two_sided = true;
        }
        let first = match effect.surface.texture.as_deref() {
            Some(id) => {
                let Some(view) = texture(id) else {
                    return Ok(());
                };
                Some(view)
            }
            None if frame.empty_effect_frame() == EmptyFrame::Untextured => None,
            None => return Ok(()),
        };
        let textures = MaterialViews { first, second: None };
        for (primitive, progressive) in effect.mesh.primitives.iter().zip(effect.progressive) {
            if let Some(mesh) = shape_bindings(primitive, progressive.as_ref(), &material, effect.settings) {
                frame.submit_effect_mesh(
                    mesh,
                    effect.model,
                    effect.style,
                    &material,
                    &textures,
                    effect.surface.sort_distance,
                )?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[cfg(feature = "gpu")]
mod tests {
    use std::convert::Infallible;
    use std::time::Duration;

    use cs_formats::gltf::{
        self, AccessorData, AccessorSpec, CS_MATERIAL, CS_PROGRESSIVE_MESH, CS_SHAPE, ElementType,
        GlbBuilder, Mesh, Node, json::Value,
    };
    use cs_formats::mesh::{Address, AlphaSource, Blend, BlendFactor, ColourOp, LodEntry, Step};
    use cs_formats::shape::{self, ShapeAsset, ShapeRoot};
    use cs_platform::window::PixelSize;
    use cs_profile::{MemorySource, Profile};
    use cs_world::effects::EffectVertex;
    use glam::{Vec2, Vec3, Vec4};
    use wgpu::util::DeviceExt as _;

    use super::*;
    use crate::material::{Material, MaterialDefaults};
    use crate::passes::{ClassicRenderer, PassSettings};
    use crate::shading::{Camera, LightingSettings, Scene};
    use crate::testing::{
        GPU_FILTER_LINEAR_ERROR, assert_matches, assert_matches_linear, cpu_reference as cpu,
    };
    use crate::{
        ColourPipeline, MeshCache, MeshCacheConfig, OffscreenTarget, RenderOptions, RgbaImage, TextureCache,
        TextureCacheConfig,
    };

    const ASSET: &str = "mesh/shape.glb";
    const SIZE: PixelSize = PixelSize::new(48, 48);
    const POSITIONS: [[f32; 3]; 4] = [
        [-1.0, -1.0, 0.0],
        [1.0, -1.0, 0.0],
        [-1.0, 1.0, 0.0],
        [1.0, 1.0, 0.0],
    ];
    const UV: [[f32; 2]; 4] = [[0.0, 1.0], [1.0, 1.0], [0.0, 0.0], [1.0, 0.0]];
    const COLOUR: [u8; 4] = [64, 128, 192, 160];
    const FRONT: [usize; 3] = [0, 1, 2];
    const REFINED: [usize; 3] = [2, 1, 3];
    const BACK: [usize; 3] = [2, 3, 1];

    fn shape_bytes() -> Vec<u8> {
        let mut builder = GlbBuilder::new();
        let positions = builder
            .add_accessor(
                AccessorSpec::new(AccessorData::F32(POSITIONS.concat()), ElementType::Vec3)
                    .vertex()
                    .bounds(),
            )
            .unwrap();
        let texcoords = builder
            .add_accessor(AccessorSpec::new(AccessorData::F32(UV.concat()), ElementType::Vec2).vertex())
            .unwrap();
        let colour = builder
            .add_accessor(
                AccessorSpec::new(AccessorData::U8(COLOUR.repeat(4)), ElementType::Vec4)
                    .normalized()
                    .vertex(),
            )
            .unwrap();
        let mut indices = |values| {
            builder
                .add_accessor(AccessorSpec::new(AccessorData::U16(values), ElementType::Scalar).index())
                .unwrap()
        };
        let low = indices(vec![0, 1, 2, 2, 1, 2]);
        let back = indices(vec![2, 3, 1]);
        let mut words = |values| {
            builder
                .add_accessor(AccessorSpec::new(AccessorData::U32(values), ElementType::Scalar))
                .unwrap()
        };
        let slots = words(vec![5]);
        let steps = words(cs_formats::mesh::steps_to_words(&[Step {
            indices_added: 3,
            vertices_added: 1,
            positions_start: 0,
            positions_count: 1,
            collapse_target: 2,
            must_continue: false,
        }]));
        let lod = words(cs_formats::mesh::lod_to_words(&[
            LodEntry {
                distance_value: 2.0,
                vertex_count: 4,
            },
            LodEntry {
                distance_value: 20.0,
                vertex_count: 3,
            },
        ]));
        let mut static_primitive = gltf::Primitive::default();
        static_primitive.attributes = [
            ("POSITION".into(), positions),
            ("TEXCOORD_0".into(), texcoords),
            ("COLOR_0".into(), colour),
        ]
        .into();
        static_primitive.indices = Some(back);
        static_primitive.material = Some(0);
        let mut progressive_primitive = static_primitive.clone();
        progressive_primitive.indices = Some(low);
        progressive_primitive.extensions.insert(
            CS_PROGRESSIVE_MESH.into(),
            Value::Object(
                [
                    ("min_vertices".into(), Value::uint(3)),
                    ("min_indices".into(), Value::uint(3)),
                    ("steps".into(), Value::uint(u64::from(steps))),
                    ("positions".into(), Value::uint(u64::from(slots))),
                    ("lod".into(), Value::uint(u64::from(lod))),
                ]
                .into(),
            ),
        );

        let mut root = Node::default();
        root.children = vec![1, 2];
        root.extensions
            .insert(CS_SHAPE.into(), ShapeRoot::default().to_json());
        let mut part = Node::default();
        part.mesh = Some(1);
        let mut other_part = Node::default();
        other_part.mesh = Some(0);
        let mut scene = gltf::Scene::default();
        scene.nodes = vec![0];
        let mut base_material = Material::default();
        base_material.two_sided = true;
        base_material.colour_op = ColourOp::Diffuse;
        let mut material = gltf::Material::default();
        material
            .extensions
            .insert(CS_MATERIAL.into(), base_material.to_json());
        let mut simple_mesh = Mesh::default();
        simple_mesh.primitives = vec![static_primitive.clone()];
        let mut effect_mesh = Mesh::default();
        effect_mesh.primitives = vec![progressive_primitive, static_primitive];
        let doc = builder.document_mut();
        doc.meshes = vec![simple_mesh, effect_mesh];
        doc.materials = vec![material];
        doc.nodes = vec![root, part, other_part];
        doc.scenes = vec![scene];
        doc.scene = Some(0);
        builder.require_extension(CS_MATERIAL);
        builder.require_extension(CS_PROGRESSIVE_MESH);
        shape::finish_glb(builder).unwrap()
    }

    fn resources(gpu: &GpuDevice, pipeline: ColourPipeline) -> (ShapeResources, MeshHandle) {
        let bytes = shape_bytes();
        let shape = ShapeAsset::from_slice(&bytes).unwrap();
        let mut meshes =
            MeshCache::with_colour_pipeline(gpu.clone(), MeshCacheConfig::default(), pipeline, move |_| {
                Ok::<_, Infallible>(bytes.clone())
            })
            .unwrap();
        let mesh = meshes.load(ASSET.parse().unwrap());
        meshes.finish(&mesh, Duration::from_secs(30)).unwrap();
        let mut textures = TextureCache::new(gpu.clone(), TextureCacheConfig::default(), |_| {
            Ok::<_, Infallible>(Vec::new())
        })
        .unwrap();
        (
            ShapeResources::new(shape, mesh.clone(), &mut textures).unwrap(),
            mesh,
        )
    }

    fn scene() -> Scene {
        Scene {
            camera: Camera {
                eye: Vec3::ZERO,
                view: Mat4::IDENTITY,
                projection: Mat4::IDENTITY,
                far: 1.0,
            },
            ambient: [0.4; 3],
            fog: None,
            lighting: LightingSettings::default(),
        }
    }

    fn profile(shared: bool) -> Profile {
        let source = MemorySource::new()
            .with("profile/profile.toml", "name='effect-mesh-test'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['effects','render']")
            .with("profile/render.toml", "transparent_max=64\npass_order=['opaque','water','effects','transparent','weather']")
            .with("profile/effects.toml", format!("shared_transparent_pass={shared}\nempty_frame='untextured'"));
        Profile::load(
            &source,
            &cs_profile::engine::profile_schema().unwrap(),
            &cs_profile::engine::engine_tables().unwrap(),
        )
        .unwrap()
    }

    fn surface(texture: Option<&str>, distance: f32) -> EffectSurface {
        EffectSurface {
            texture: texture.map(Into::into),
            // Blend, no depth write, clamp.
            state: 1 | 16 | 64,
            src_factor: BlendFactor::SrcAlpha,
            dst_factor: BlendFactor::InvSrcAlpha,
            sort_distance: distance,
        }
    }

    #[test]
    fn t_fxr_06_render_uses_the_submitted_lod_per_instance() {
        let gpu = GpuDevice::headless().unwrap();
        let (shape, _) = resources(&gpu, ColourPipeline::Gamma);
        let mut first_slot = EffectMeshInstance::default();
        let mut second_slot = EffectMeshInstance::default();
        let source = || EffectMeshAsset::Shape(&shape);
        let edge = Mat4::from_translation(Vec3::new(3.5, 0.0, 0.5))
            * Mat4::from_rotation_z(std::f32::consts::FRAC_PI_4)
            * Mat4::from_scale(Vec3::new(1.0, 0.1, 1.0));
        let submission = |world_from_mesh, lod| Primitive::MeshPart {
            shape: ASSET.into(),
            part: 0,
            world_from_mesh,
            uv_offset: Vec2::ZERO,
            lod,
            alpha: 255,
            surface: surface(None, 0.0),
        };
        let count = |mesh: PreparedEffectMesh<'_, '_>| {
            mesh.progressive
                .first()
                .unwrap()
                .as_ref()
                .unwrap()
                .draw()
                .unwrap()
                .indices
                .unwrap()
                .range
                .end
        };
        let settings = MeshProfileSettings::default();
        let near = submission(edge, 1.0);
        assert_eq!(
            count(first_slot.prepare(&gpu, settings, &near, source()).unwrap()),
            6
        );

        // A second instance at the threshold has its own progressive mesh state.
        let boundary = submission(edge, 20.0);
        assert_eq!(
            count(first_slot.prepare(&gpu, settings, &boundary, source()).unwrap()),
            6
        );
        assert_eq!(
            count(second_slot.prepare(&gpu, settings, &boundary, source()).unwrap()),
            3
        );
        let far = submission(edge, 21.0);
        assert_eq!(
            count(first_slot.prepare(&gpu, settings, &far, source()).unwrap()),
            3
        );
    }

    fn texture(gpu: &GpuDevice, pipeline: ColourPipeline, image: &RgbaImage) -> MaterialTexture {
        let texture = gpu.device().create_texture_with_data(
            gpu.queue(),
            &wgpu::TextureDescriptor {
                label: Some("effect mesh frame"),
                size: wgpu::Extent3d {
                    width: image.width,
                    height: image.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: pipeline.color_texture_format(wgpu::TextureFormat::Rgba8UnormSrgb),
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &image.rgba,
        );
        MaterialTexture {
            view: texture.create_view(&Default::default()),
            uv_scale: [1.0; 2],
        }
    }

    #[test]
    fn t_fxr_08_mesh_and_glow_geometry_sort_with_boards() {
        let gpu = GpuDevice::headless().unwrap();
        let pipeline = ColourPipeline::Linear;
        let (shape, mesh) = resources(&gpu, pipeline);
        let scene = scene();
        let options = RenderOptions {
            color_pipeline: pipeline,
            ..RenderOptions::default()
        };
        let mut renderer = ClassicRenderer::new(&gpu, options).unwrap();
        let target = renderer.create_target(SIZE).unwrap();
        let mut output = OffscreenTarget::with_device(&gpu, SIZE, options).unwrap();
        let defaults = MaterialDefaults::default();
        let effect_frames = [RgbaImage {
            width: 2,
            height: 1,
            rgba: vec![177, 117, 198, 198, 101, 210, 153, 231],
        }];
        let glow_frames = [RgbaImage {
            width: 1,
            height: 1,
            rgba: vec![226, 112, 93, 222],
        }];
        let effect_texture = texture(&gpu, pipeline, &effect_frames[0]);
        let glow_texture = texture(&gpu, pipeline, &glow_frames[0]);
        let base = Mat4::from_scale(Vec3::splat(0.55));
        let effect_model = Mat4::from_translation(Vec3::new(-0.15, 0.19, 0.45)) * base;
        let glow_model =
            Mat4::from_translation(Vec3::new(0.19, 0.08, 0.57)) * Mat4::from_rotation_z(0.23) * base;
        let scroll = Vec2::new(0.25, 0.0);
        let alpha = 123;
        let shape_part = Primitive::MeshPart {
            shape: ASSET.into(),
            part: 0,
            world_from_mesh: effect_model,
            uv_offset: scroll,
            lod: 1.0,
            alpha,
            surface: surface(Some("test/shape-frame"), 4.0),
        };
        let glow_layer = Primitive::GlowLayer {
            mesh: ASSET.into(),
            world_from_mesh: glow_model,
            lod: 21.0,
            surface: surface(Some("test/glow-frame"), 8.0),
        };
        let vertices = [0, 2, 3, 1].map(|i| EffectVertex {
            position: Vec3::from(POSITIONS[i]) * 0.35 + Vec3::new(0.03, -0.29, 0.25),
            uv: Vec2::ZERO,
            colour: [128, 193, 69, 139],
        });
        let board = Primitive::Quad {
            vertices,
            surface: surface(None, 2.0),
            is_particle: false,
        };
        let mut shape_slot = EffectMeshInstance::default();
        let mut glow_slot = EffectMeshInstance::default();
        let lookup = |id: &str| match id {
            "test/shape-frame" => Some(effect_texture.clone()),
            "test/glow-frame" => Some(glow_texture.clone()),
            _ => None,
        };

        let mut expected = cpu::Surface::new(SIZE.width, SIZE.height, pipeline, Vec4::W).unwrap();
        let mut material = Material::default();
        material.blend = Blend::Factors {
            src: BlendFactor::SrcAlpha,
            dst: BlendFactor::InvSrcAlpha,
        };
        material.lit = false;
        material.depth_write = false;
        material.address = Some(Address::Clamp);
        material.alpha_source = AlphaSource::VertexTimesTexture;
        for (model, triangles, colour, offset, mips) in [
            (
                glow_model,
                [FRONT, BACK],
                COLOUR,
                Vec2::ZERO,
                glow_frames.as_slice(),
            ),
            (
                effect_model,
                [FRONT, REFINED],
                [255, 255, 255, alpha],
                scroll,
                effect_frames.as_slice(),
            ),
        ] {
            material.two_sided = model == glow_model;
            for triangle in triangles {
                expected.triangle(
                    triangle.map(|i| {
                        cpu::effect_vertex(
                            EffectVertex {
                                position: POSITIONS[i].into(),
                                uv: Vec2::from(UV[i]) + offset,
                                colour,
                            },
                            model,
                            &material,
                            scene,
                            &[],
                            pipeline,
                        )
                    }),
                    cpu::TriangleMaterial {
                        material: &material,
                        defaults: &defaults,
                        first: Some(cpu::Texture { mips, srgb: true }),
                        second: None,
                        fog: None,
                    },
                );
            }
        }
        material.colour_op = ColourOp::Diffuse;
        for triangle in [[0, 2, 1], [0, 3, 2]] {
            expected.triangle(
                triangle.map(|i| {
                    cpu::effect_vertex(vertices[i], Mat4::IDENTITY, &material, scene, &[], pipeline)
                }),
                cpu::TriangleMaterial {
                    material: &material,
                    defaults: &defaults,
                    first: None,
                    second: None,
                    fog: None,
                },
            );
        }
        let expected = expected.image();

        for shared in [false, true] {
            let profile = profile(shared);
            let settings = MeshProfileSettings::from_profile(&profile);
            let shape_draw = shape_slot
                .prepare(&gpu, settings, &shape_part, EffectMeshAsset::Shape(&shape))
                .unwrap();
            let glow_draw = glow_slot
                .prepare(
                    &gpu,
                    settings,
                    &glow_layer,
                    EffectMeshAsset::Glow {
                        asset: &mesh,
                        mesh: 1,
                    },
                )
                .unwrap();
            let mut frame =
                renderer.begin_frame(scene, defaults, PassSettings::from_profile(&profile).unwrap());
            EffectDraw.draw_mesh(&mut frame, shape_draw, lookup).unwrap();
            EffectDraw
                .draw(&mut frame, std::slice::from_ref(&board), lookup, |_| None)
                .unwrap();
            EffectDraw.draw_mesh(&mut frame, glow_draw, lookup).unwrap();
            let prepared = target.prepare(frame, wgpu::Color::BLACK, |_, _| {}).unwrap();
            output
                .render(wgpu::Color::BLACK, |pass| prepared.present(pass))
                .unwrap();
            let actual = output.read_back().unwrap();
            assert_matches("t_fxr_08_mesh_and_glow", &expected, &actual).unwrap();
            assert_matches_linear(
                "t_fxr_08_mesh_and_glow",
                &expected,
                &actual,
                GPU_FILTER_LINEAR_ERROR,
            )
            .unwrap();
        }
    }
}
