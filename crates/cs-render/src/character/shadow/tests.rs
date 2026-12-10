use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, TAU};
#[cfg(feature = "gpu")]
use std::{sync::mpsc, time::Duration};

#[cfg(feature = "gpu")]
use cs_formats::character::{
    Channel, ChannelKeys, Clip, ClipTable, Joint, JointTransform, Skeleton, Timeline,
    descriptor::Layers,
    part::{PartData, PartJoint, PartPrimitive},
    plug::{JointRef, Plug},
};
#[cfg(feature = "gpu")]
use cs_formats::gltf::{AccessorData, AccessorSpec, ElementType, GlbBuilder, Mesh, Node, Primitive, Scene};
#[cfg(feature = "gpu")]
use cs_formats::mesh::Indices;
#[cfg(feature = "gpu")]
use cs_platform::window::PixelSize;
#[cfg(feature = "gpu")]
use cs_world::{
    animation::{Animation, Playback, Pose},
    character_runtime::lod::LodSelection,
};
#[cfg(feature = "gpu")]
use glam::{Vec2, Vec4};

use super::*;
#[cfg(feature = "gpu")]
use crate::character::{CharacterState, GpuCharacterPart, PartDraw, PlugDraw, PlugMesh};
#[cfg(feature = "gpu")]
use crate::material::MaterialDefaults;
#[cfg(feature = "gpu")]
use crate::passes::{ClassicRenderer, PassSettings};
#[cfg(feature = "gpu")]
use crate::shading::{Camera, Fog, FogMeasure, FogMode, LightingSettings, Scene as RenderScene};
#[cfg(feature = "gpu")]
use crate::testing::{assert_matches, cpu_reference as cpu};
#[cfg(feature = "gpu")]
use crate::{ColourPipeline, MeshCache, OffscreenTarget, RenderOptions, RgbaImage};

#[cfg(feature = "gpu")]
const WAIT: Duration = Duration::from_secs(20);
const POSITION: Vec3 = Vec3::new(5.0, 2.0, -4.0);
#[cfg(feature = "gpu")]
const LOD0: [[f32; 3]; 3] = [[-1.4, 0.8, -1.2], [-0.6, 0.8, -1.19], [-1.1, 1.15, -0.65]];
#[cfg(feature = "gpu")]
const LOD2: [[f32; 3]; 3] = [[-0.91, 0.86, 0.21], [0.6, 0.77, 0.24], [-0.11, 1.27, 1.31]];
#[cfg(feature = "gpu")]
const PLUG: [[f32; 3]; 3] = [[-0.4, 0.8, -1.09], [0.39, 0.77, -1.11], [0.08, 1.07, -0.43]];

fn caster() -> ShadowCaster {
    ShadowCaster {
        drawn_lod: Some(0),
        position: POSITION,
        ground: ShadowGround {
            height: 1.6,
            normal: Vec3::Y,
        },
        height: 2.0,
        radius: 1.0,
        opacity: 0.6,
        sun_angle: FRAC_PI_2,
    }
}

fn settings() -> ShadowSettings {
    ShadowSettings {
        texture_size: 32,
        quad_size: 2.5,
        scale: 0.6,
        large_size: 2.0,
        large_scale: 1.0,
        alpha: 0.57,
        lift: 0.15,
        elevation: [FRAC_PI_4 as f32, (3.0 * FRAC_PI_4) as f32],
        ..ShadowSettings::default()
    }
}

#[test]
fn t_ent_17_shadow_lod_can_use_the_fourth_mesh() {
    let mut caster = caster();
    caster.drawn_lod = Some(1);
    assert!(ShadowProjection::new(settings(), caster).is_none());
    assert_eq!(
        ShadowProjection::new(
            ShadowSettings {
                lod_max: 3,
                ..settings()
            },
            caster
        )
        .unwrap()
        .lod(),
        3
    );
    caster.drawn_lod = Some(2);
    assert!(
        ShadowProjection::new(
            ShadowSettings {
                lod_max: 3,
                ..settings()
            },
            caster
        )
        .is_none()
    );
}

#[test]
fn t_ent_17_split_mask_is_horizontal_and_independently_sized() {
    let mut caster = caster();
    caster.ground.normal = Vec3::new(0.0, 1.0, 1.0);
    caster.sun_angle = FRAC_PI_4;
    let settings = ShadowSettings {
        mask_frame: ShadowMaskFrame::Split,
        large_scale: 1.804,
        ..settings()
    };
    for (radius, scale, raster) in [(1.0, settings.scale, 1.0), (2.0, 1.804, 2.2)] {
        caster.radius = radius;
        let projection = ShadowProjection::new(settings, caster).unwrap();
        let point = projection
            .mask_from_relative_world
            .transform_point3(Vec3::new(2.0, 1.0, -1.0));
        let expected = Vec3::new(1.0 + settings.lift, 1.0, 0.0) / (settings.quad_size * raster)
            + Vec3::Z * (1.0 - settings.lift);
        assert!(point.abs_diff_eq(expected, 1e-6));
        let [a, b, c, d] = projection.corners;
        let normal = caster.ground.normal.normalize();
        let centre =
            Vec3::new(caster.position.x, caster.ground.height, caster.position.z) + normal * settings.lift;
        assert!(((a + d) * 0.5).abs_diff_eq(centre, 1e-6));
        assert!(((b - a).length() - 2.0 * settings.quad_size * scale).abs() < 1e-5);
        assert!(normal.dot(c - a).abs() < 1e-6);
    }
}

#[test]
fn t_ent_17_sun_angle_folds_before_clamping() {
    let clamp = ShadowSettings::default();
    let fold = ShadowSettings {
        angle_rule: ShadowAngleRule::Fold,
        ..clamp
    };
    for (angle, expected) in [(3.0 * FRAC_PI_2, 90.0), (5.0 * TAU / 3.0, 60.0), (6.15, 40.0)] {
        assert!((shadow_elevation(clamp, angle).to_degrees() - 140.0).abs() < 0.01);
        assert!((shadow_elevation(fold, angle).to_degrees() - expected).abs() < 0.01);
    }
}

#[cfg(feature = "gpu")]
fn read_mask(gpu: &GpuDevice, shadow: &ShadowDraw) -> RgbaImage {
    let texture = shadow.textures.first.as_ref().unwrap().view.texture();
    let size = texture.size();
    let row = (size.width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = gpu.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some("character shadow mask readback"),
        size: u64::from(row * size.height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = character_encoder(gpu, "read shadow test image");
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: Some(size.height),
            },
        },
        size,
    );
    let submission = gpu.queue().submit([encoder.finish()]);
    let (send, receive) = mpsc::channel();
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = send.send(result);
    });
    gpu.device()
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(WAIT),
        })
        .unwrap();
    receive.recv_timeout(WAIT).unwrap().unwrap();
    let mapped = slice.get_mapped_range().unwrap();
    RgbaImage {
        width: size.width,
        height: size.height,
        rgba: mapped
            .chunks_exact(row as usize)
            .flat_map(|row| &row[..size.width as usize * 4])
            .copied()
            .collect(),
    }
}

#[cfg(feature = "gpu")]
fn part(gpu: &GpuDevice) -> GpuCharacterPart {
    let mut part = PartData::new(vec![PartJoint {
        name: None,
        parent: None,
        inverse_bind_matrix: Mat4::IDENTITY.to_cols_array(),
    }]);
    part.materials.push(Material::default());
    for (i, triangle) in [(0, LOD0), (2, LOD2), (3, LOD0)] {
        let mut primitive = PartPrimitive::new(
            triangle.to_vec(),
            vec![[0; 4]; 3],
            vec![[1.0, 0.0, 0.0, 0.0]; 3],
            0,
        );
        primitive.indices = Indices::U16(vec![0, 1, 2]);
        part.lods[i] = Some(vec![primitive]);
    }
    GpuCharacterPart::new(gpu, &part).unwrap()
}

#[cfg(feature = "gpu")]
fn plug(gpu: &GpuDevice) -> (Plug, PlugMesh) {
    let mut builder = GlbBuilder::new();
    let position = builder
        .add_accessor(
            AccessorSpec::new(
                AccessorData::F32(PLUG.into_iter().chain([[-2.0, 1.0, 2.0]]).flatten().collect()),
                ElementType::Vec3,
            )
            .bounds()
            .vertex(),
        )
        .unwrap();
    let mut primitive = Primitive::default();
    primitive.attributes.insert("POSITION".into(), position);
    primitive.indices = Some(
        builder
            .add_accessor(AccessorSpec::new(AccessorData::U16(vec![0, 1, 2]), ElementType::Scalar).index())
            .unwrap(),
    );
    let mut mesh = Mesh::default();
    mesh.primitives.push(primitive);
    let mut node = Node::default();
    node.mesh = Some(0);
    let mut scene = Scene::default();
    scene.nodes.push(0);
    let doc = builder.document_mut();
    doc.nodes.push(node);
    doc.meshes.push(mesh);
    doc.scenes.push(scene);
    doc.scene = Some(0);
    let bytes = builder.finish().unwrap();
    let mut cache = MeshCache::new(gpu.clone(), Default::default(), move |_| {
        Ok::<_, std::convert::Infallible>(bytes.clone())
    })
    .unwrap();
    let handle = cache.load("mesh/plug.glb".parse().unwrap());
    cache.finish(&handle, WAIT).unwrap();
    let mut plug = Plug::new("mesh/plug.glb", JointRef::Index(0));
    plug.offset = [0.75, 0.0, 0.0];
    (plug, PlugMesh::new(handle, 0))
}

#[cfg(feature = "gpu")]
struct Fixture<'a> {
    drawer: &'a CharacterDrawer,
    part: GpuCharacterPart,
    plug: Plug,
    plug_mesh: PlugMesh,
}

#[cfg(feature = "gpu")]
impl Fixture<'_> {
    fn prepare(&mut self, caster: ShadowCaster, settings: ShadowSettings, pose: &Pose) -> Option<ShadowDraw> {
        let projection = ShadowProjection::new(settings, caster)?;
        let mut batch = self.drawer.batch();
        let views = MaterialViews::default();
        let geometry = batch
            .prepare_silhouette(
                CharacterState {
                    pose,
                    lod: Some(LodSelection {
                        index: projection.lod(),
                        value: 0.0,
                    }),
                    placement: Mat4::from_translation(caster.position),
                    parts: &[PartDraw {
                        part: &self.part,
                        textures: std::slice::from_ref(&views),
                        overlay: None,
                        emissive: None,
                    }],
                    plugs: &mut [PlugDraw {
                        plug: &self.plug,
                        joint: 0,
                        mesh: Some(&mut self.plug_mesh),
                        textures: &views,
                        trail: &[],
                        emissive: None,
                    }],
                    cloak: None,
                    lights: &[],
                    mesh_settings: Default::default(),
                },
                settings.mask_fill,
            )
            .unwrap();
        batch.submit().unwrap();
        let draw = self.drawer.prepare_shadow(projection, vec![geometry]).unwrap()?;
        self.drawer.render_shadow_masks([&draw]).unwrap();
        Some(draw)
    }
}

#[cfg(feature = "gpu")]
fn with_fixture(run: impl FnOnce(&GpuDevice, &mut Fixture<'_>, &mut Animation<'_>)) {
    let gpu = GpuDevice::headless().unwrap();
    let drawer = CharacterDrawer::new(&gpu).unwrap();
    let (plug, plug_mesh) = plug(&gpu);
    let mut fixture = Fixture {
        drawer: &drawer,
        part: part(&gpu),
        plug,
        plug_mesh,
    };
    let skeleton = Skeleton::new(vec![Joint {
        name: None,
        parent: None,
        rest: JointTransform::IDENTITY,
        scale_in_parent_space: false,
        inverse_bind: Mat4::IDENTITY.to_cols_array(),
    }])
    .unwrap();
    let timeline = Timeline::for_skeleton(
        &skeleton,
        1.0,
        vec![Channel {
            node: 0,
            times: vec![0.0, 1.0],
            keys: ChannelKeys::Translation(vec![[0.0; 3], [0.4, 0.0, 0.0]]),
            keys_per_second: None,
        }],
    )
    .unwrap();
    let clips = ClipTable::new(vec![Clip::new("move", 0.0, 1.0)]).unwrap();
    let mut animation = Animation::new(
        &skeleton,
        &timeline,
        &clips,
        0,
        &Layers::default(),
        Default::default(),
    )
    .unwrap();
    run(&gpu, &mut fixture, &mut animation);
}

#[cfg(feature = "gpu")]
// Reference for mask coverage, using explicitly projected texel positions and a scalar edge test.
fn reference_mask(
    size: u16,
    half: f32,
    triangles: &[[Vec3; 3]],
    normal: Vec3,
    angle: f64,
    scale: f32,
) -> RgbaImage {
    let (sin, cos) = angle.sin_cos();
    let ray = Vec3::new(-cos as f32, -sin as f32, 0.0);
    let z = Vec3::X.cross(normal);
    let width = f32::from(size);
    let triangles: Vec<_> = triangles
        .iter()
        .map(|triangle| {
            triangle.map(|vertex| {
                let p = scale * vertex;
                let p = p - ray * (normal.dot(p) / normal.dot(ray));
                (Vec2::new(p.x, p.dot(z)) / (2.0 * half) + 0.5) * width
            })
        })
        .collect();
    let mut rgba = Vec::new();
    for y in 0..size {
        for x in 0..size {
            let p = Vec2::new(f32::from(x) + 0.5, f32::from(y) + 0.5);
            let covered = triangles.iter().any(|&[a, b, c]| {
                let edges = [
                    (b - a).perp_dot(p - a),
                    (c - b).perp_dot(p - b),
                    (a - c).perp_dot(p - c),
                ];
                edges.iter().all(|&e| e > 0.0) || edges.iter().all(|&e| e < 0.0)
            });
            // 0.57 rounds to 9 out of 15, expanded to 153 out of 255.
            rgba.extend([0, 0, 0, if covered { 153 } else { 0 }]);
        }
    }
    RgbaImage {
        width: u32::from(size),
        height: u32::from(size),
        rgba,
    }
}

#[cfg(feature = "gpu")]
#[test]
fn t_ent_17_lod_cutoff_pose_and_plug() {
    with_fixture(|gpu, fixture, animation| {
        let settings = settings();
        let mut caster = caster();
        for lod in [None, Some(1), Some(3)] {
            caster.drawn_lod = lod;
            assert!(fixture.prepare(caster, settings, animation.pose()).is_none());
        }
        caster.drawn_lod = Some(1);
        let coarsest = fixture
            .prepare(
                caster,
                ShadowSettings {
                    lod_max: 3,
                    ..settings
                },
                animation.pose(),
            )
            .unwrap();
        assert_eq!(coarsest.projection.lod(), 3);
        assert!(
            read_mask(gpu, &coarsest)
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] != 0)
        );
        caster.drawn_lod = Some(0);
        for frame in [0.0, 1.0] {
            animation.advance(Playback::PoseAt(frame)).unwrap();
            let draw = fixture.prepare(caster, settings, animation.pose()).unwrap();
            assert_eq!(draw.projection.lod(), 2);
            let shift = Vec3::X * (frame * 0.4);
            let triangles = [
                LOD2.map(|p| Vec3::from(p) + shift),
                PLUG.map(|p| Vec3::from(p) + shift + Vec3::X * 0.75),
            ];
            let expected = reference_mask(
                settings.texture_size,
                settings.quad_size,
                &triangles,
                Vec3::Y,
                FRAC_PI_2,
                0.6,
            );
            assert_eq!(read_mask(gpu, &draw).rgba, expected.rgba);
        }
    });
}

#[cfg(feature = "gpu")]
#[test]
fn t_ent_17_large_split_triangle_mask_uses_unscaled_geometry() {
    with_fixture(|gpu, fixture, animation| {
        let mut caster = caster();
        caster.radius = 2.0;
        caster.ground.normal = Vec3::new(0.0, 1.0, 0.5);
        let settings = ShadowSettings {
            mask_frame: ShadowMaskFrame::Split,
            ..settings()
        };
        let draw = fixture.prepare(caster, settings, animation.pose()).unwrap();
        let triangles = [LOD2.map(Vec3::from), PLUG.map(|p| Vec3::from(p) + Vec3::X * 0.75)]
            .map(|triangle| triangle.map(|p| p - Vec3::Y * settings.lift));
        let expected = reference_mask(
            settings.texture_size,
            settings.quad_size * settings.large_raster,
            &triangles,
            Vec3::Y,
            caster.sun_angle,
            1.0,
        );
        assert_eq!(read_mask(gpu, &draw).rgba, expected.rgba);
    });
}

#[cfg(feature = "gpu")]
#[test]
fn t_ent_17_vertex_mask_uses_leading_corners_and_excludes_edges() {
    with_fixture(|gpu, fixture, animation| {
        let mut part = PartData::new(vec![PartJoint {
            name: None,
            parent: None,
            inverse_bind_matrix: Mat4::IDENTITY.to_cols_array(),
        }]);
        let positions = vec![
            [-4.0, 1.0, 0.0],
            [0.0, 1.0, 4.0],
            [0.0, -0.25, -1.0],
            [1.25, 1.0, 1.25],
            [-1.25, 1.0, -1.25],
            [0.0, 1.0, -2.0],
        ];
        let mut primitive = PartPrimitive::new(positions, vec![[0; 4]; 6], vec![[1.0, 0.0, 0.0, 0.0]; 6], 0);
        primitive.indices = Indices::U16(vec![3, 0, 1, 2, 4, 5]);
        part.lods[2] = Some(vec![primitive]);
        part.materials.push(Material::default());
        let covered = |draw: &ShadowDraw| {
            let mask = read_mask(gpu, draw);
            mask.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .filter_map(|(i, pixel)| (pixel[3] == 153).then_some((i % 8, i / 8)))
                .collect::<Vec<_>>()
        };
        for mask_frame in [ShadowMaskFrame::Quad, ShadowMaskFrame::Split] {
            let settings = ShadowSettings {
                texture_size: 8,
                quad_size: 4.0,
                scale: 1.0,
                lift: 0.125,
                mask_frame,
                mask_fill: ShadowMaskFill::Vertices,
                ..settings()
            };
            part.shadow_corners = Some([0, 0, 4, 0]);
            fixture.part = GpuCharacterPart::new(gpu, &part).unwrap();
            let draw = fixture.prepare(caster(), settings, animation.pose()).unwrap();
            assert_eq!(covered(&draw), [(2, 2), (5, 2), (4, 4), (4, 5), (5, 5)]);

            part.shadow_corners = None;
            fixture.part = GpuCharacterPart::new(gpu, &part).unwrap();
            let draw = fixture.prepare(caster(), settings, animation.pose()).unwrap();
            assert_eq!(
                covered(&draw),
                [(2, 2), (5, 2), (4, 4), (2, 5), (4, 5), (5, 5), (4, 6)]
            );
        }
    });
}

#[cfg(feature = "gpu")]
#[test]
fn t_ent_17_point_only_attachment_can_populate_the_mask() {
    use crate::character::PrimitiveDraw;

    with_fixture(|gpu, fixture, _| {
        let caster = caster();
        let projection = ShadowProjection::new(
            ShadowSettings {
                mask_fill: ShadowMaskFill::Vertices,
                ..settings()
            },
            caster,
        )
        .unwrap();
        let geometry = Geometry::upload(
            gpu,
            [Vertex {
                position: [0.0, 1.0, 0.0],
                ..Vertex::default()
            }]
            .into_iter(),
            &[],
        )
        .unwrap();
        let caster = CharacterDraw {
            draws: vec![PrimitiveDraw {
                geometry,
                shadow_corners: None,
                material: Material::default(),
                base_op: None,
                textures: MaterialViews::default(),
                model: Mat4::from_translation(caster.position),
                sort_position: caster.position,
                lights: Default::default(),
                kind: DrawKind::Character,
            }],
            ..CharacterDraw::default()
        };
        let draw = fixture
            .drawer
            .prepare_shadow(projection, vec![caster])
            .unwrap()
            .unwrap();
        fixture.drawer.render_shadow_masks([&draw]).unwrap();
        assert_eq!(
            read_mask(gpu, &draw)
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[3] == 153)
                .count(),
            1
        );
    });
}

#[cfg(feature = "gpu")]
#[test]
fn t_ent_17_clamped_sun_and_mask_scale() {
    with_fixture(|gpu, fixture, animation| {
        let triangles = [LOD2.map(Vec3::from), PLUG.map(|p| Vec3::from(p) + Vec3::X * 0.75)];
        for (sun, clamped) in [
            (0.01, FRAC_PI_4),
            (TAU + 0.01, FRAC_PI_4),
            (FRAC_PI_2, FRAC_PI_2),
            (3.8, 3.0 * FRAC_PI_4),
            (-0.4, 3.0 * FRAC_PI_4),
        ] {
            for (height, scale, size) in [(2.0, 0.6, 32), (2.01, 1.0, 17)] {
                let caster = ShadowCaster {
                    sun_angle: sun,
                    height,
                    ..caster()
                };
                let settings = ShadowSettings {
                    texture_size: size,
                    ..settings()
                };
                let draw = fixture.prepare(caster, settings, animation.pose()).unwrap();
                let mask = read_mask(gpu, &draw);
                let expected = reference_mask(size, settings.quad_size, &triangles, Vec3::Y, clamped, scale);
                assert_eq!((mask.width, mask.height), (expected.width, expected.height));
                assert_eq!(mask.rgba, expected.rgba, "sun {sun}, scale {scale}");
            }
        }
    });
}

#[cfg(feature = "gpu")]
#[test]
fn t_ent_17_quad_on_flat_and_sloped_ground_opacity_fog_and_filter() {
    with_fixture(|gpu, fixture, animation| {
        let options = RenderOptions {
            color_pipeline: ColourPipeline::Gamma,
            ..RenderOptions::default()
        };
        let size = PixelSize::new(96, 96);
        let mut renderer =
            ClassicRenderer::with_vertex_layout(gpu, options, CharacterDrawer::VERTEX_LAYOUT).unwrap();
        let target = renderer.create_target(size).unwrap();
        let mut output = OffscreenTarget::with_device(gpu, size, options).unwrap();
        let defaults = MaterialDefaults {
            filter: Filter::Point,
            address: Address::Wrap,
            ..MaterialDefaults::default()
        };
        let settings = settings();
        for (normal, fog) in [
            (Vec3::Y, None),
            (
                Vec3::new(0.0, 2.0, 1.0),
                Some(Fog {
                    mode: FogMode::Linear {
                        start: 1.0,
                        end: 11.0,
                    },
                    measure: FogMeasure::Depth,
                    colour: [0.7, 0.25, 0.1],
                }),
            ),
        ] {
            let caster = ShadowCaster {
                ground: ShadowGround {
                    normal,
                    ..caster().ground
                },
                ..caster()
            };
            let draw = fixture.prepare(caster, settings, animation.pose()).unwrap();
            let scene = RenderScene {
                camera: Camera::perspective(
                    POSITION + Vec3::Y * 7.0,
                    POSITION,
                    Vec3::NEG_Z,
                    1.1,
                    1.0,
                    0.1,
                    50.0,
                )
                .unwrap(),
                ambient: [0.9; 3],
                fog,
                lighting: LightingSettings::default(),
            };
            let mut frame = renderer.begin_frame(scene, defaults, PassSettings::default());
            draw.submit(&mut frame).unwrap();
            let prepared = target.prepare(frame, wgpu::Color::WHITE, |_, _| {}).unwrap();
            output
                .render(wgpu::Color::WHITE, |pass| prepared.present(pass))
                .unwrap();
            let image = output.read_back().unwrap();

            let normal = normal.normalize();
            let centre = Vec3::new(POSITION.x, 1.6, POSITION.z) + normal * 0.15;
            let z = Vec3::X.cross(normal);
            let expected_corners = [
                centre - (Vec3::X + z) * 2.5,
                centre + (Vec3::X - z) * 2.5,
                centre - (Vec3::X - z) * 2.5,
                centre + (Vec3::X + z) * 2.5,
            ];
            for (actual, expected) in draw.projection.corners.into_iter().zip(expected_corners) {
                assert!(
                    actual.abs_diff_eq(expected, 1e-6),
                    "{actual:?}, expected {expected:?}"
                );
            }

            let triangles = [LOD2.map(Vec3::from), PLUG.map(|p| Vec3::from(p) + Vec3::X * 0.75)];
            let mips = [reference_mask(32, 2.5, &triangles, normal, FRAC_PI_2, 0.6)];
            let mut material = Material::default();
            material.lit = false;
            material.two_sided = true;
            material.alpha_source = AlphaSource::VertexTimesTexture;
            material.blend = Blend::Factors {
                src: BlendFactor::SrcAlpha,
                dst: BlendFactor::InvSrcAlpha,
            };
            material.depth_write = false;
            material.filter = Some(Filter::Linear);
            material.address = Some(Address::Clamp);
            let state = cpu::TriangleMaterial {
                material: &material,
                defaults: &defaults,
                first: Some(cpu::Texture {
                    mips: &mips,
                    srgb: false,
                }),
                second: None,
                fog,
            };
            let vertices: [_; 4] = std::array::from_fn(|i| {
                cpu::vertex(
                    Vertex {
                        position: expected_corners[i].to_array(),
                        uv0: WEIGHTS[i],
                        colour: [1.0, 1.0, 1.0, 0.6],
                        ..Vertex::default()
                    },
                    Mat4::IDENTITY,
                    &material,
                    scene,
                    &[],
                )
            });
            let mut expected =
                cpu::Surface::new(size.width, size.height, ColourPipeline::Gamma, Vec4::ONE).unwrap();
            for tri in [[0, 2, 1], [1, 2, 3]] {
                expected.triangle(tri.map(|i| vertices[i]), state);
            }
            // The mask is black and the centre of a fully covered texel darkens white by 0.6 × 9/15.
            if fog.is_none() {
                assert!(
                    image
                        .rgba
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .any(|pixel| pixel[0].abs_diff(163) <= 1)
                );
            }
            assert_matches("t_ent_17_shadow_quad", &expected.image(), &image).unwrap();
        }
    });
}

#[cfg(feature = "gpu")]
#[test]
fn t_ent_17_sorted_at_the_caster_and_depth_test_without_writes() {
    with_fixture(|gpu, fixture, animation| {
        let caster = caster();
        let shadow = fixture.prepare(caster, settings(), animation.pose()).unwrap();
        let immediate = fixture
            .prepare(
                caster,
                ShadowSettings {
                    pass: ShadowPass::AfterCharacter,
                    ..settings()
                },
                animation.pose(),
            )
            .unwrap();
        let size = PixelSize::new(96, 96);
        let options = RenderOptions::default();
        let mut renderer =
            ClassicRenderer::with_vertex_layout(gpu, options, CharacterDrawer::VERTEX_LAYOUT).unwrap();
        let target = renderer.create_target(size).unwrap();
        let mut output = OffscreenTarget::with_device(gpu, size, options).unwrap();
        let scene = RenderScene {
            camera: Camera::perspective(
                POSITION + Vec3::Y * 7.0,
                POSITION,
                Vec3::NEG_Z,
                1.1,
                1.0,
                0.1,
                50.0,
            )
            .unwrap(),
            ambient: [1.0; 3],
            fog: None,
            lighting: LightingSettings::default(),
        };
        let quad = |y, colour| {
            let vertices = WEIGHTS.map(|[u, v]| Vertex {
                position: [
                    POSITION.x + (2.0 * u - 1.0) * 5.0,
                    y,
                    POSITION.z + (2.0 * v - 1.0) * 5.0,
                ],
                colour,
                ..Vertex::default()
            });
            Geometry::upload(gpu, vertices.into_iter(), &[0, 2, 1, 1, 2, 3]).unwrap()
        };
        let occluder = quad(2.0, [1.0; 4]);
        let probe = quad(1.65, [1.0, 0.0, 0.0, 0.5]);
        let mut opaque = Material::default();
        opaque.lit = false;
        opaque.two_sided = true;
        let mut translucent = opaque.clone();
        translucent.blend = Blend::Factors {
            src: BlendFactor::SrcAlpha,
            dst: BlendFactor::InvSrcAlpha,
        };
        translucent.depth_write = false;
        let textures = MaterialViews::default();
        let mut render = |shadow: &ShadowDraw,
                          other: Option<(&Geometry, &Material, Vec3)>,
                          character_pass| {
            let mut frame = renderer.begin_frame(scene, MaterialDefaults::default(), PassSettings::default());
            frame.character_pass(character_pass);
            if let Some((geometry, material, sort_position)) = other {
                let (vertices, range) = geometry.vertex_buffer().unwrap();
                let indices = geometry.indices().unwrap();
                frame
                    .submit(Draw {
                        vertices: vertices.slice(range),
                        range: DrawRange::Indices(IndexDraw {
                            buffer: indices.buffer.slice(..),
                            format: indices.format,
                            range: indices.range,
                            base_vertex: 0,
                        }),
                        material,
                        textures: &textures,
                        model: Mat4::IDENTITY,
                        sort_position,
                        lights: &[],
                        kind: DrawKind::Shape,
                    })
                    .unwrap();
            }
            shadow.submit(&mut frame).unwrap();
            let prepared = target.prepare(frame, wgpu::Color::WHITE, |_, _| {}).unwrap();
            output
                .render(wgpu::Color::WHITE, |pass| prepared.present(pass))
                .unwrap();
            output.read_back().unwrap()
        };
        let baseline = render(&shadow, None, false);
        let darkest = baseline
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .min_by_key(|(_, rgba)| rgba[0])
            .unwrap()
            .0;
        let pixel = |image: RgbaImage| image.rgba.as_chunks::<4>().0[darkest];
        let dark = baseline.rgba.as_chunks::<4>().0[darkest][0];
        assert!(dark < 220);
        assert_eq!(
            pixel(render(&shadow, Some((&occluder, &opaque, POSITION)), false)),
            [255; 4]
        );

        // The probe is physically behind the shadow. It can still draw after the shadow because the
        // shadow leaves the depth buffer alone. Its sort point here is nearer than P.
        let after = pixel(render(
            &shadow,
            Some((&probe, &translucent, POSITION + Vec3::Y * 0.1)),
            false,
        ));
        assert!(after[0].abs_diff((255_u16 + u16::from(dark)).div_ceil(2) as u8) <= 1);
        assert!(after[1].abs_diff(dark.div_ceil(2)) <= 1);

        // This sort point is farther than P but nearer than the lifted ground quad.
        let far_probe = Some((&probe, &translucent, POSITION - Vec3::Y * 0.1));
        let before = pixel(render(&shadow, far_probe, false));
        assert!(before[0].abs_diff(dark) <= 1);
        assert!(before[1].abs_diff(dark.div_ceil(2)) <= 1);
        // Both shadow modes also apply while the character stage is drawing HUD text.
        assert_eq!(pixel(render(&shadow, far_probe, true)), before);
        for character_pass in [false, true] {
            assert_eq!(pixel(render(&immediate, far_probe, character_pass)), after);
        }
    });
}
