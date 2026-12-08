#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use std::convert::Infallible;
use std::f32::consts::FRAC_PI_2;
use std::ops::Range;
use std::sync::mpsc;
use std::time::Duration;

use cs_formats::character::descriptor::{Character, JointRange, Layers, LodThresholds};
use cs_formats::character::part::{self, PartData, PartJoint, PartPrimitive};
use cs_formats::character::plug::{self, JointRef, Plug, Trail};
use cs_formats::character::skeleton::{IDENTITY, transform_point};
use cs_formats::character::timeline::sample_pose;
use cs_formats::character::{
    Channel, ChannelKeys, Clip, ClipEvent, ClipTable, EventKind, Joint, JointTransform, Skeleton, Timeline,
    clips,
};
use cs_formats::gltf::json::{Object, Value};
use cs_formats::gltf::{
    AccessorData, AccessorSpec, CS_PROGRESSIVE_MESH, ElementType, GlbBuilder, Mesh, Node, Primitive, Scene,
};
use cs_formats::mesh::{
    Address, AlphaSource, Filter, Indices, LodEntry, Material, MeshAsset, SecondStage, Step, Texture2Mode,
    Texture2Uv, TextureSource, lod_to_words, steps_to_words,
};
use cs_formats::texture::{
    ColorSpace, Payload, PixelFormat, Supercompression, TextureInfo, TextureShape, WriteTexture, write,
};
use cs_platform::window::PixelSize;
use cs_profile::{EngineTables, MemorySource, Profile, ProfileSchema};
use cs_render::character::{
    CharacterDraw, CharacterState, CharacterTexture, CloakDraw, CloakDressing, PartDraw, PlugDraw, PlugMesh,
};
use cs_render::material::{MaterialDefaults, MaterialTexture, MaterialViews};
use cs_render::passes::{ClassicRenderer, PassSettings};
use cs_render::shading::{
    Camera, Light, LightKind, LightingSettings, Mat4, Scene as RenderScene, Vec3, Vertex,
};
use cs_render::testing::{GPU_FILTER_LINEAR_ERROR, assert_matches, cpu_reference as cpu};
use cs_render::{
    CharacterDrawer, Color, ColourPipeline, GpuCharacterPart, GpuDevice, MeshCache, MeshVertexLayout,
    OffscreenTarget, RenderOptions, RgbaImage, TextureCache, TextureCacheConfig, TextureHandle, wgpu,
};
use cs_world::animation::{Animation, Playback, Pose};
use cs_world::character_runtime::cloak::{CloakFrame, CloakSimulation, Movement};
use cs_world::character_runtime::lod::{LodInput, LodPass, LodSelection, part_primitives, select_lod};
use cs_world::character_runtime::plug::{TrailSettings, trail_vertices, world_matrix};
use glam::{Quat, Vec4};
use wgpu::util::DeviceExt as _;

const SIZE: PixelSize = PixelSize {
    width: 128,
    height: 128,
};
const WAIT: Duration = Duration::from_secs(20);
const PLACEMENT: Mat4 = Mat4::from_cols(
    glam::Vec4::X,
    glam::Vec4::Y,
    glam::Vec4::Z,
    glam::Vec4::new(0.0, 0.0, -4.0, 1.0),
);

fn read_buffer(gpu: &GpuDevice, buffer: &wgpu::Buffer, bytes: Range<u64>) -> Vec<u8> {
    let size = bytes.end - bytes.start;
    let device = gpu.device();
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("character vertex readback"),
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(buffer, bytes.start, &readback, 0, size);
    let submission = gpu.queue().submit([encoder.finish()]);
    let slice = readback.slice(..);
    let (send, receive) = mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = send.send(result);
    });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(WAIT),
        })
        .unwrap();
    receive.recv_timeout(WAIT).unwrap().unwrap();
    slice.get_mapped_range().unwrap().to_vec()
}

fn read_vertices(gpu: &GpuDevice, draw: &CharacterDraw) -> Vec<Vec<[f32; 21]>> {
    draw.skinned_vertices()
        .map(|range| {
            let (buffer, range) = range.unwrap();
            let bytes = read_buffer(gpu, buffer, range);
            assert_eq!(bytes.len() % MeshVertexLayout::STRIDE, 0);
            bytes
                .as_chunks::<84>()
                .0
                .iter()
                .map(|vertex| {
                    vertex
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .copied()
                        .map(f32::from_le_bytes)
                        .collect::<Vec<_>>()
                        .try_into()
                        .unwrap()
                })
                .collect()
        })
        .collect()
}

fn reference(primitive: &PartPrimitive, vertex: usize, palette: &[Mat4]) -> Vec3 {
    let p = primitive.positions[vertex];
    let mut influences = primitive.influences(vertex).peekable();
    if influences.peek().is_none() {
        return p.into();
    }
    influences
        .map(|(joint, w)| w * Vec3::from(transform_point(&palette[joint as usize].to_cols_array(), p)))
        .sum()
}

fn near(actual: Vec3, expected: Vec3) {
    let error = (actual - expected).abs().max_element();
    assert!(
        error <= 1e-4 && error <= 2e-6 * expected.abs().max_element().max(1.0),
        "GPU {actual:?}, CPU {expected:?}, error {error}"
    );
}

fn test_skeleton(arm_rotation: Quat) -> Skeleton {
    let skeleton = Skeleton::new(
        ["root", "leg", "arm"]
            .into_iter()
            .enumerate()
            .map(|(index, name)| Joint {
                name: Some(name.into()),
                parent: (index != 0).then_some(0),
                rest: JointTransform {
                    rotation: if index == 2 {
                        arm_rotation.to_array()
                    } else {
                        Quat::IDENTITY.to_array()
                    },
                    ..JointTransform::IDENTITY
                },
                scale_in_parent_space: false,
                inverse_bind: if index == 2 {
                    Mat4::from_scale(Vec3::new(1.0, 1.0, 1.25)).to_cols_array()
                } else {
                    IDENTITY
                },
            })
            .collect(),
    )
    .unwrap();
    Skeleton::from_slice(&skeleton.to_glb().unwrap()).unwrap()
}

fn test_timeline(skeleton: &Skeleton) -> Timeline {
    let timeline = Timeline::for_skeleton(
        skeleton,
        1.0,
        vec![
            Channel {
                node: 1,
                times: vec![0.0, 8.0],
                keys: ChannelKeys::Translation(vec![[0.0; 3], [-0.4, 0.0, 0.0]]),
                keys_per_second: None,
            },
            Channel {
                node: 2,
                times: vec![0.0, 8.0],
                keys: ChannelKeys::Translation(vec![[0.0; 3], [1.6, 0.0, 0.0]]),
                keys_per_second: None,
            },
        ],
    )
    .unwrap();
    Timeline::from_slice(&timeline.to_glb().unwrap()).unwrap()
}

fn test_clips() -> ClipTable {
    let mut main = Clip::new("move", 0.0, 8.0);
    main.rate = 1.0;
    main.events = vec![
        ClipEvent {
            kind: EventKind::TrailStart,
            frame: 0.0,
        },
        ClipEvent {
            kind: EventKind::TrailEnd,
            frame: 4.0,
        },
    ];
    let mut upper = Clip::new("reach", 4.0, 8.0);
    upper.rate = 1.0;
    let table = ClipTable::new(vec![main, upper]).unwrap();
    clips::parse(table.to_toml().as_bytes()).unwrap()
}

fn test_part(skeleton: &Skeleton, lods: impl IntoIterator<Item = (usize, PartPrimitive)>) -> PartData {
    let mut material = Material::default();
    material.lit = false;
    test_part_with(skeleton, material, lods)
}

fn test_part_with(
    skeleton: &Skeleton,
    material: Material,
    lods: impl IntoIterator<Item = (usize, PartPrimitive)>,
) -> PartData {
    let mut data = PartData::new(
        skeleton
            .joints()
            .iter()
            .map(|joint| PartJoint {
                name: joint.name.clone(),
                parent: joint.parent,
                inverse_bind_matrix: joint.inverse_bind,
            })
            .collect(),
    );
    data.static_normals = true;
    data.materials.push(material);
    for (lod, primitive) in lods {
        data.lods[lod] = Some(vec![primitive]);
    }
    let part = part::read(&data.to_glb().unwrap()).unwrap();
    assert!(part.check_skeleton(skeleton).is_empty());
    part
}

#[test]
fn t_chr_03_gpu_preserves_weights_and_static_normals() {
    common::gpu_test("t_chr_03_gpu_preserves_weights_and_static_normals", || {
        let gpu = GpuDevice::headless().unwrap();
        let drawer = CharacterDrawer::new(&gpu).unwrap();
        let skeleton = test_skeleton(Quat::from_rotation_y(FRAC_PI_2));
        let timeline = test_timeline(&skeleton);
        let clips = test_clips();
        let mut animation = Animation::new(
            &skeleton,
            &timeline,
            &clips,
            0,
            &Layers::default(),
            Default::default(),
        )
        .unwrap();
        let pose = animation.pose();

        let mut primitive = PartPrimitive::new(
            vec![[2.0, -1.0, 0.5], [0.0; 3], [0.5, 1.0, 0.25], [1.0, 2.0, 1.0]],
            vec![[0; 4]; 4],
            vec![[0.0; 4]; 4],
            0,
        );
        primitive.normals = Some(vec![[0.0, 0.0, 1.0]; 4]);
        primitive.normal_scales = Some(vec![0.5, 1.0, 1.0, 2.0]);
        primitive.uv0 = Some(vec![[0.25, 0.75]; 4]);
        primitive.indices = Indices::U16(vec![0, 1, 2, 0, 2, 3]);
        primitive.joints.resize(part::MAX_INFLUENCE_SETS, vec![[0; 4]; 4]);
        primitive
            .weights
            .resize(part::MAX_INFLUENCE_SETS, vec![[0.0; 4]; 4]);
        for set in &mut primitive.weights {
            set[0] = [0.9 / 64.0; 4];
        }
        primitive.joints.last_mut().unwrap()[3][3] = 2;
        primitive.weights.last_mut().unwrap()[3][3] = 1.0;
        let part = test_part(&skeleton, [(0, primitive)]);
        let uploaded = GpuCharacterPart::new(&gpu, &part).unwrap();
        let draw = drawer
            .prepare(CharacterState {
                pose,
                lod: Some(LodSelection { index: 0, value: 0.0 }),
                placement: PLACEMENT,
                parts: &[PartDraw {
                    part: &uploaded,
                    textures: &[MaterialViews::default()],
                    overlay: None,
                    emissive: None,
                }],
                plugs: &mut [],
                cloak: None,
                lights: &[],
                mesh_settings: Default::default(),
            })
            .unwrap();
        let vertices = &read_vertices(&gpu, &draw)[0];
        let source = part_primitives(&part, 0).next().unwrap();
        assert_eq!(source.influences(0).count(), 64);
        assert_eq!(vertices.len(), 4);
        for (i, vertex) in vertices.iter().enumerate() {
            near(
                Vec3::from_slice(vertex),
                reference(source, i, pose.skin_matrices()),
            );
            assert_eq!(&vertex[3..6], &[0.0, 0.0, 1.0]);
            assert_eq!(vertex[6], source.normal_scales.as_ref().unwrap()[i]);
            assert_eq!(&vertex[7..9], &[0.25, 0.75]);
        }
        near(
            Vec3::from_slice(&vertices[0]),
            0.9 * Vec3::from(source.positions[0]),
        );
        assert_eq!(&vertices[1][..3], &[0.0; 3]);
        assert_eq!(&vertices[2][..3], &source.positions[2]);
        near(Vec3::from_slice(&vertices[3]), Vec3::new(1.25, 2.0, -1.0));
    });
}

#[test]
fn t_ren_05_batched_skinning_matches_individual_instances() {
    common::gpu_test("t_ren_05_batched_skinning_matches_individual_instances", || {
        let gpu = GpuDevice::headless().unwrap();
        let drawer = CharacterDrawer::new(&gpu).unwrap();
        let skeleton = test_skeleton(Quat::IDENTITY);
        let timeline = test_timeline(&skeleton);
        let clips = test_clips();
        let layers = Layers::default();
        let mut animation =
            Animation::new(&skeleton, &timeline, &clips, 0, &layers, Default::default()).unwrap();
        let primitive = |x, count| {
            PartPrimitive::new(
                triangle(x, 0.0).into_iter().cycle().take(count).collect(),
                vec![[1, 0, 0, 0]; count],
                vec![[1.0, 0.0, 0.0, 0.0]; count],
                0,
            )
        };
        let part = test_part(&skeleton, [(0, primitive(0.0, 69)), (1, primitive(0.5, 3))]);
        let uploaded = GpuCharacterPart::new(&gpu, &part).unwrap();
        let inputs = [PartDraw {
            part: &uploaded,
            textures: &[MaterialViews::default()],
            overlay: None,
            emissive: None,
        }];
        fn state<'a, 'assets>(
            pose: &'a Pose,
            parts: &'a [PartDraw<'assets>],
            index: usize,
            placement: Mat4,
        ) -> CharacterState<'a, 'assets> {
            CharacterState {
                pose,
                lod: Some(LodSelection { index, value: 0.0 }),
                placement,
                parts,
                plugs: &mut [],
                cloak: None,
                lights: &[],
                mesh_settings: Default::default(),
            }
        }

        let mut batch = drawer.batch();
        let initial = animation.pose();
        let individual = drawer.prepare(state(initial, &inputs, 0, PLACEMENT)).unwrap();
        let first = batch
            .prepare(state(initial, &inputs, 0, PLACEMENT), None)
            .unwrap();
        let moved = batch
            .prepare(state(initial, &inputs, 0, Mat4::IDENTITY), None)
            .unwrap();
        let other_lod = batch
            .prepare(state(initial, &inputs, 1, PLACEMENT), None)
            .unwrap();
        animation.advance(Playback::PoseAt(4.0)).unwrap();
        let updated = animation.pose();
        let other_pose = batch
            .prepare(state(updated, &inputs, 0, PLACEMENT), None)
            .unwrap();
        let individual_update = drawer.prepare(state(updated, &inputs, 0, PLACEMENT)).unwrap();
        animation.advance(Playback::PoseAt(8.0)).unwrap();
        let later = animation.pose();
        let later_pose = batch.prepare(state(later, &inputs, 0, PLACEMENT), None).unwrap();
        let individual_later = drawer.prepare(state(later, &inputs, 0, PLACEMENT)).unwrap();
        batch.submit().unwrap();

        let buffers = |draw: &CharacterDraw| {
            draw.skinned_vertices()
                .map(|range| {
                    let (buffer, range) = range.unwrap();
                    (buffer.clone(), range)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(buffers(&first), buffers(&moved));
        assert_ne!(buffers(&first), buffers(&other_lod));
        assert_ne!(buffers(&first), buffers(&other_pose));
        assert_eq!(buffers(&first)[0].0, buffers(&other_pose)[0].0);
        let bytes = |draw: &CharacterDraw| {
            draw.skinned_vertices()
                .map(|range| {
                    let (buffer, range) = range.unwrap();
                    read_buffer(&gpu, buffer, range)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(bytes(&first), bytes(&individual));
        assert_eq!(bytes(&other_pose), bytes(&individual_update));
        assert_eq!(bytes(&later_pose), bytes(&individual_later));
        assert_ne!(bytes(&first), bytes(&other_pose));
    });
}

fn triangle(x: f32, y: f32) -> [[f32; 3]; 3] {
    [
        [x - 0.34, y - 0.28, 0.0],
        [x + 0.34, y - 0.28, 0.0],
        [x, y + 0.42, 0.0],
    ]
}

fn part_triangle(x: f32, y: f32, joint: u16, colour: [f32; 4], wide: bool) -> PartPrimitive {
    let mut p = PartPrimitive::new(
        triangle(x, y).to_vec(),
        vec![[joint, 0, 0, 0]; 3],
        vec![[1.0, 0.0, 0.0, 0.0]; 3],
        0,
    );
    p.colors = Some(vec![colour; 3]);
    p.indices = if wide {
        Indices::U32(vec![0, 1, 2])
    } else {
        Indices::U16(vec![0, 1, 2])
    };
    p
}

fn mesh_glb(positions: &[[f32; 3]], cloak: bool) -> Vec<u8> {
    let mut builder = GlbBuilder::new();
    let mut primitive = Primitive::default();
    let mut attribute = |name: &str, dim, values: Vec<f32>, bounds| {
        let mut spec = AccessorSpec::new(AccessorData::F32(values), dim).vertex();
        if bounds {
            spec = spec.bounds();
        }
        primitive
            .attributes
            .insert(name.into(), builder.add_accessor(spec).unwrap());
    };
    attribute(
        "POSITION",
        ElementType::Vec3,
        positions.iter().flatten().copied().collect(),
        true,
    );
    if cloak {
        attribute(
            "NORMAL",
            ElementType::Vec3,
            vec![[0.0, 0.0, 1.0]; positions.len()]
                .into_iter()
                .flatten()
                .collect(),
            false,
        );
    } else {
        attribute(
            "COLOR_0",
            ElementType::Vec4,
            vec![[0.0, 0.0, 1.0, 1.0]; positions.len()]
                .into_iter()
                .flatten()
                .collect(),
            false,
        );
    }
    let indices = if cloak {
        vec![0, 1, 2, 1, 3, 2]
    } else {
        vec![0, 1, 2, 1, 1, 2]
    };
    primitive.indices = Some(
        builder
            .add_accessor(AccessorSpec::new(AccessorData::U16(indices), ElementType::Scalar).index())
            .unwrap(),
    );
    if !cloak {
        let mut words = |values| {
            builder
                .add_accessor(AccessorSpec::new(AccessorData::U32(values), ElementType::Scalar))
                .unwrap()
        };
        let steps = words(steps_to_words(&[Step {
            indices_added: 3,
            vertices_added: 1,
            positions_count: 1,
            collapse_target: 1,
            ..Step::default()
        }]));
        let positions = words(vec![4]);
        let lod = words(lod_to_words(&[
            LodEntry {
                distance_value: 7.0,
                vertex_count: 4,
            },
            LodEntry {
                distance_value: 8.0,
                vertex_count: 3,
            },
        ]));
        let extension: Object = [
            ("min_vertices", 3),
            ("min_indices", 3),
            ("steps", steps),
            ("positions", positions),
            ("lod", lod),
        ]
        .into_iter()
        .map(|(key, value)| (key.into(), Value::uint(u64::from(value))))
        .collect();
        primitive
            .extensions
            .insert(CS_PROGRESSIVE_MESH.into(), Value::Object(extension));
        builder.require_extension(CS_PROGRESSIVE_MESH);
    }
    let document = builder.document_mut();
    let mut mesh = Mesh::default();
    mesh.primitives.push(primitive);
    document.meshes.push(mesh);
    let mut node = Node::default();
    node.mesh = Some(0);
    document.nodes.push(node);
    let mut scene = Scene::default();
    scene.nodes.push(0);
    document.scenes.push(scene);
    builder.finish().unwrap()
}

fn make_plug() -> Plug {
    let mut plug = Plug::new("props/fixture.glb", JointRef::Index(2));
    plug.material.lit = false;
    plug.offset = [0.9, 1.75, 0.0];
    plug.trail = Some(Trail {
        steps: 8,
        point_a: -1.25,
        point_b: -0.35,
        colour: [255, 0, 255, 255],
    });
    plug::parse(plug.to_toml().as_bytes()).unwrap()
}

fn make_cloak(render: &str) -> Plug {
    let mut descriptor = br#"
joint = 0

[cloak]
grid = "props/grid.glb"
columns = 2
rows = 2
fixed_rows = 1
anchor_row = 0
lod_grids = [{columns = [0, 1], rows = [0, 1]}, "none"]
model = "simple"

[cloak.simple]
mass = 1.0
damping = 0.0
spring_k = 0.0
angle_base = 0.0
angle_step = 0.0

stand = { gravity = [0.0, -0.42, -0.35], force = 0.0, angle_scale = 0.0 }
walk = { gravity = [0.0, -0.42, -0.35], force = 0.0, angle_scale = 0.0 }
run = { gravity = [0.0, -0.42, -0.35], force = 0.0, angle_scale = 0.0 }
back = { gravity = [0.0, -0.42, -0.35], force = 0.0, angle_scale = 0.0 }
"#
    .to_vec();
    descriptor.extend_from_slice(render.as_bytes());
    let cloak = plug::parse(&descriptor).unwrap();
    plug::parse(cloak.to_toml().as_bytes()).unwrap()
}

fn texel(gpu: &GpuDevice, pixel: [u8; 4]) -> MaterialTexture {
    texture_row(gpu, &[pixel])
}

fn texture_row(gpu: &GpuDevice, pixels: &[[u8; 4]]) -> MaterialTexture {
    texture_image(gpu, pixels.len() as u32, 1, pixels.as_flattened())
}

fn texture_image(gpu: &GpuDevice, width: u32, height: u32, rgba: &[u8]) -> MaterialTexture {
    let view = gpu
        .device()
        .create_texture_with_data(
            gpu.queue(),
            &wgpu::TextureDescriptor {
                label: Some("character test texture"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            rgba,
        )
        .create_view(&Default::default());
    MaterialTexture {
        view,
        uv_scale: [1.0; 2],
    }
}

fn render_scene() -> RenderScene {
    RenderScene {
        camera: Camera::perspective(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y, FRAC_PI_2, 1.0, 0.1, 10.0).unwrap(),
        ambient: [0.0; 3],
        fog: None,
        lighting: LightingSettings::default(),
    }
}

fn render(gpu: &GpuDevice, draw: &CharacterDraw, scene: RenderScene) -> RgbaImage {
    let options = RenderOptions {
        color_pipeline: ColourPipeline::Gamma,
        ..RenderOptions::default()
    };
    let mut renderer =
        ClassicRenderer::with_vertex_layout(gpu, options, CharacterDrawer::VERTEX_LAYOUT).unwrap();
    let target = renderer.create_target(SIZE).unwrap();
    let mut offscreen = OffscreenTarget::with_device(gpu, SIZE, options).unwrap();
    let mut frame = renderer.begin_frame(scene, MaterialDefaults::default(), PassSettings::default());
    draw.submit(&mut frame).unwrap();
    let prepared = target.prepare(frame, Color::BLACK, |_, _| {}).unwrap();
    // T-ENG-16: character geometry goes through the classic draw counters.
    assert!(prepared.stats().draw_calls > 0);
    assert!(prepared.stats().triangles > 0);
    offscreen
        .render(Color::BLACK, |pass| prepared.present(pass))
        .unwrap();
    offscreen.read_back().unwrap()
}

fn sample(image: &RgbaImage, scene: RenderScene, point: Vec3) -> [f32; 3] {
    let camera = scene.camera;
    let clip = camera.projection * camera.view * point.extend(1.0);
    let ndc = clip.truncate() / clip.w;
    let x = ((1.0 + ndc.x) * 0.5 * SIZE.width as f32) as usize;
    let y = ((1.0 - ndc.y) * 0.5 * SIZE.height as f32) as usize;
    let offset = (y * SIZE.width as usize + x) * 4;
    std::array::from_fn(|i| f32::from(image.rgba[offset + i]) / 255.0)
}

fn colour(actual: [f32; 3], expected: [f32; 3]) {
    for (actual, expected) in actual.into_iter().zip(expected) {
        let limit = GPU_FILTER_LINEAR_ERROR + (1.0 + expected.abs()) / 255.0;
        assert!(
            (actual - expected).abs() <= limit,
            "actual {actual}, expected {expected}"
        );
    }
}

// CHR-043 rendering coverage alongside the T-CHR-05 simulation fixtures.
#[test]
fn t_chr_043_default_cloak_combines_textures_with_capped_fixed_lights() {
    common::gpu_test(
        "t_chr_043_default_cloak_combines_textures_with_capped_fixed_lights",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let drawer = CharacterDrawer::new(&gpu).unwrap();
            let skeleton = test_skeleton(Quat::IDENTITY);
            let timeline = test_timeline(&skeleton);
            let clips = test_clips();
            let mut animation = Animation::new(
                &skeleton,
                &timeline,
                &clips,
                0,
                &Layers::default(),
                Default::default(),
            )
            .unwrap();
            let cloak = make_cloak("");
            let grid_positions = [
                [-1.0, -1.0, 0.0],
                [1.0, -1.0, 0.0],
                [-1.0, 1.0, 0.0],
                [1.0, 1.0, 0.0],
            ];
            let grid_asset = MeshAsset::from_slice(&mesh_glb(&grid_positions, true)).unwrap();
            let mut grid = grid_asset.meshes()[0].primitives[0].clone();
            grid.uv0 = Some(vec![[1.25, 0.5]; 4]);
            grid.normals = Some(vec![[0.0, 0.8, -0.6]; 4]);
            let simulation = CloakSimulation::new(
                cloak.cloak.as_ref().unwrap(),
                &grid.positions,
                grid.normals.as_deref(),
            )
            .unwrap();
            let base_pixel = [224, 38, 13, 255];
            let blend_pixel = [35, 160, 100, 96];
            let base = texture_row(&gpu, &[[0, 255, 0, 255], base_pixel]);
            let blend = texel(&gpu, blend_pixel);
            let diffuse = [0.75, 0.5, 0.5];
            let draw = drawer
                .prepare(CharacterState {
                    pose: animation.pose(),
                    lod: Some(LodSelection { index: 0, value: 0.0 }),
                    // Reverse the winding so the cloak is visible only with two-sided faces.
                    placement: PLACEMENT * Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0)),
                    parts: &[],
                    plugs: &mut [],
                    cloak: Some(CloakDraw {
                        plug: &cloak,
                        joint: 0,
                        simulation: &simulation,
                        grid: &grid,
                        dressing: CloakDressing {
                            colour: diffuse,
                            base: Some(&base),
                            blend: Some(CharacterTexture {
                                asset: "tex/blend.ktx2",
                                view: &blend,
                            }),
                            emblem: None,
                        },
                    }),
                    lights: &[],
                    mesh_settings: Default::default(),
                })
                .unwrap();

            let schema = ProfileSchema::from_registrars(&[cs_render::shading::register_profile]).unwrap();
            let alpha = f32::from(blend_pixel[3]) / 255.0;
            // The tilted world normal gives the first default light a larger contribution.
            for (limit, dot_sum) in [
                (0, 0.0),
                (1, 0.6),
                (8, 0.6 + 0.2 * std::f32::consts::FRAC_1_SQRT_2),
            ] {
                let source = MemorySource::new()
                    .with(
                        "profile/profile.toml",
                        r#"
                        name = "cloak-test"
                        version = "0.1.0"
                        profile_api = "1.0"
                        [parts]
                        values = ["render"]
                        "#,
                    )
                    .with("profile/render.toml", format!("light_limit = {limit}"));
                let profile = Profile::load(&source, &schema, &EngineTables::new()).unwrap();
                let scene = RenderScene {
                    lighting: LightingSettings::from_profile(&profile),
                    ..render_scene()
                };
                let expected = std::array::from_fn(|i| {
                    let lit = diffuse[i] * dot_sum;
                    let base = lit + f32::from(base_pixel[i]) / 255.0;
                    base * (1.0 - alpha) + f32::from(blend_pixel[i]) / 255.0 * alpha
                });
                let image = render(&gpu, &draw, scene);
                colour(
                    sample(&image, scene, PLACEMENT.transform_point3(Vec3::ZERO)),
                    expected,
                );
            }
        },
    );
}

#[derive(Clone, Copy)]
enum CloakImageCase {
    ZeroColour,
    LitColour,
    OpaqueBlend,
    MissingBlend,
    MissingBase,
    Emblem,
    Item,
}

fn assert_cloak_image(name: &'static str, case: CloakImageCase) {
    common::gpu_test(name, move || {
        let gpu = GpuDevice::headless().unwrap();
        let drawer = CharacterDrawer::new(&gpu).unwrap();
        let skeleton = test_skeleton(Quat::IDENTITY);
        let timeline = test_timeline(&skeleton);
        let clips = test_clips();
        let mut animation = Animation::new(
            &skeleton,
            &timeline,
            &clips,
            0,
            &Layers::default(),
            Default::default(),
        )
        .unwrap();
        let mut plug = make_cloak(
            r#"
[material]
texture = "tex/plug.ktx2"
texture2 = "tex/authored_blend.ktx2"
diffuse = [0.9, 0.1, 0.9, 1.0]
ambient = [0.6, 0.5, 0.6, 1.0]
emissive = [0.4, 0.5, 0.6, 1.0]
filter = "point"
"#,
        );
        let cloak = plug.cloak.as_mut().unwrap();
        cloak.columns = 4;
        cloak.lod_grids[0].as_mut().unwrap().columns = vec![0, 1, 2, 3];
        cloak.emblem_cells = vec![[0, 0], [1, 0]];
        let positions: Vec<_> = [-1.25, 1.25]
            .into_iter()
            .flat_map(|y| [-2.25, -0.75, 0.75, 2.25].map(move |x| [x, y, 0.0]))
            .collect();
        let mesh = MeshAsset::from_slice(&mesh_glb(&positions, true)).unwrap();
        let mut grid = mesh.meshes()[0].primitives[0].clone();
        grid.uv0 = Some(vec![[0.25, 0.25]; positions.len()]);
        grid.uv1 = Some(vec![[0.0, 0.0]; positions.len()]);
        let simulation = CloakSimulation::new(
            plug.cloak.as_ref().unwrap(),
            &grid.positions,
            grid.normals.as_deref(),
        )
        .unwrap();
        let pose = animation.pose();
        let scene = RenderScene {
            ambient: [0.15; 3],
            ..render_scene()
        };
        let image_data = |width, height, rgba: Vec<u8>| RgbaImage { width, height, rgba };
        let base = image_data(1, 1, vec![68, 114, 28, 255]);
        let plug_base = image_data(1, 1, vec![117, 12, 198, 255]);
        let blend = image_data(
            1,
            1,
            vec![
                210,
                18,
                90,
                if matches!(case, CloakImageCase::Emblem) {
                    192
                } else {
                    255
                },
            ],
        );
        let emblem = image_data(
            2,
            2,
            vec![
                240, 30, 80, 255, 40, 30, 240, 0, 20, 200, 90, 128, 90, 190, 220, 255,
            ],
        );
        let upload = |img: &RgbaImage| texture_image(&gpu, img.width, img.height, &img.rgba);
        let base_view = upload(&base);
        let blend_view = upload(&blend);
        assert!(matches!(&plug.material.texture, TextureSource::Single(id) if id == "tex/plug.ktx2"));
        let plug_view = upload(&plug_base);
        let colour = match case {
            CloakImageCase::ZeroColour | CloakImageCase::Item => [0.0; 3],
            _ => [0.22, 0.38, 0.55],
        };
        let blend_enabled = matches!(case, CloakImageCase::OpaqueBlend | CloakImageCase::Emblem);
        let base_enabled = !matches!(case, CloakImageCase::MissingBase);
        let blend_texture = CharacterTexture {
            asset: "tex/blend.ktx2",
            view: &blend_view,
        };
        let render_state = |emblem: Option<CharacterTexture<'_>>| {
            let dressing = if matches!(case, CloakImageCase::Item) {
                CloakDressing::item(Some(&plug_view))
            } else {
                CloakDressing {
                    colour,
                    base: base_enabled.then_some(&base_view),
                    blend: blend_enabled.then_some(blend_texture),
                    emblem,
                }
            };
            let draw = drawer
                .prepare(CharacterState {
                    pose,
                    lod: Some(LodSelection { index: 0, value: 0.0 }),
                    placement: PLACEMENT,
                    parts: &[],
                    plugs: &mut [],
                    cloak: Some(CloakDraw {
                        plug: &plug,
                        joint: 0,
                        simulation: &simulation,
                        grid: &grid,
                        dressing,
                    }),
                    lights: &[],
                    mesh_settings: Default::default(),
                })
                .unwrap();
            render(&gpu, &draw, scene)
        };
        let reference_base = match case {
            CloakImageCase::Item => Some(&plug_base),
            _ => base_enabled.then_some(&base),
        };
        let reference_blend = blend_enabled.then_some(&blend);
        let expected = |emblem| {
            cloak_image_reference(&positions, scene, colour, reference_base, reference_blend, emblem)
        };
        let without_emblem = expected(None);
        if matches!(case, CloakImageCase::Emblem) {
            let render_emblem = |texture: Option<&TextureHandle>| {
                let view = texture.and_then(CloakDressing::loaded_view);
                render_state(
                    texture
                        .zip(view.as_ref())
                        .map(|(texture, view)| CharacterTexture {
                            asset: texture.id().as_str(),
                            view,
                        }),
                )
            };
            let bytes = write(&WriteTexture {
                info: TextureInfo {
                    width: emblem.width,
                    height: emblem.height,
                    shape: TextureShape::D2,
                    payload: Payload::Native(PixelFormat::Rgba8),
                    color_space: ColorSpace::Linear,
                    color_primaries: 1,
                    premultiplied_alpha: false,
                    metadata: Default::default(),
                },
                supercompression: Supercompression::None,
                levels: &[&emblem.rgba],
                global_data: &[],
            })
            .unwrap();
            let config = TextureCacheConfig {
                color_pipeline: ColourPipeline::Gamma,
                ..Default::default()
            };
            let mut textures =
                TextureCache::new(gpu.clone(), config, move |_| Ok::<_, Infallible>(bytes.clone())).unwrap();
            assert_matches(&format!("{name}_unset"), &without_emblem, &render_emblem(None)).unwrap();
            let handle = textures.load("tex/emblem.ktx2".parse().unwrap());
            assert!(!handle.is_ready());
            assert_matches(
                &format!("{name}_loading"),
                &without_emblem,
                &render_emblem(Some(&handle)),
            )
            .unwrap();
            textures.finish_pending(WAIT).unwrap();
            assert!(handle.is_ready());
            assert_matches(name, &expected(Some(&emblem)), &render_emblem(Some(&handle))).unwrap();
            assert_matches(&format!("{name}_removed"), &without_emblem, &render_emblem(None)).unwrap();
        } else {
            assert_matches(name, &without_emblem, &render_state(None)).unwrap();
        }
    });
}

fn cloak_image_reference(
    positions: &[[f32; 3]],
    scene: RenderScene,
    colour: [f32; 3],
    base: Option<&RgbaImage>,
    blend: Option<&RgbaImage>,
    emblem: Option<&RgbaImage>,
) -> RgbaImage {
    let mut surface = cpu::Surface::new(SIZE.width, SIZE.height, ColourPipeline::Gamma, Vec4::W).unwrap();
    let defaults = MaterialDefaults::default();
    let [r, g, b] = colour;
    let mut material = Material::default();
    material.diffuse = [r, g, b, 1.0];
    material.ambient = [0.0; 4];
    material.alpha_source = AlphaSource::Vertex;
    material.address = Some(Address::Clamp);
    material.two_sided = true;
    material.filter = Some(Filter::Point);
    let diagonal = -std::f32::consts::FRAC_1_SQRT_2;
    let lights = [Vec3::Z, Vec3::new(0.0, diagonal, diagonal)].map(|direction| Light {
        kind: LightKind::Directional { direction },
        diffuse: [1.0; 3],
        ambient: [0.0; 3],
        specular: [0.0; 3],
    });
    let mut draw = |material: &Material, second: Option<&RgbaImage>, cells: &[[usize; 6]]| {
        let tex = |img| cpu::Texture {
            mips: std::slice::from_ref(img),
            srgb: false,
        };
        let state = cpu::TriangleMaterial {
            material,
            defaults: &defaults,
            first: base.map(tex),
            second: second.map(tex),
            fog: None,
        };
        for &[a, b, c, d, e, f] in cells {
            for triangle in [[a, b, c], [d, e, f]] {
                let varyings = triangle.map(|i| {
                    let [x, y, z] = positions[i];
                    cpu::vertex(
                        Vertex {
                            position: [x, y, z],
                            normal: [0.0, 0.0, 1.0],
                            normal_scale: 1.0,
                            uv0: [0.25, 0.25],
                            uv1: [(x + 2.25) / 3.0, (1.25 - y) / 2.5],
                            colour: [1.0; 4],
                        },
                        PLACEMENT,
                        material,
                        scene,
                        &lights,
                    )
                });
                surface.triangle_with_base_op(varyings, state, Some(Texture2Mode::Add));
            }
        }
    };
    let stage = |uv| SecondStage {
        texture: "tex/second.ktx2".into(),
        mode: Texture2Mode::BlendByAlpha,
        uv,
    };
    let cells = [[0, 1, 4, 1, 5, 4], [1, 2, 5, 2, 6, 5], [2, 3, 6, 3, 7, 6]];
    material.texture2 = blend.map(|_| stage(Texture2Uv::Uv0));
    draw(&material, blend, &cells);
    if let Some(emblem) = emblem {
        material.texture2 = Some(stage(Texture2Uv::Uv1));
        material.depth_write = false;
        draw(&material, Some(emblem), &cells[..2]);
    }
    surface.image()
}

#[test]
fn t_chr_07_zero_colour_preserves_the_base_texture() {
    assert_cloak_image("t_chr_07_zero_colour", CloakImageCase::ZeroColour);
}

#[test]
fn t_chr_07_colour_adds_its_lit_value() {
    assert_cloak_image("t_chr_07_lit_colour", CloakImageCase::LitColour);
}

#[test]
fn t_chr_07_an_opaque_blend_hides_the_base_texture() {
    assert_cloak_image("t_chr_07_opaque_blend", CloakImageCase::OpaqueBlend);
}

#[test]
fn t_chr_07_a_missing_blend_skips_the_stage() {
    assert_cloak_image("t_chr_07_missing_blend", CloakImageCase::MissingBlend);
}

#[test]
fn t_chr_07_a_missing_base_adds_nothing() {
    assert_cloak_image("t_chr_07_missing_base", CloakImageCase::MissingBase);
}

#[test]
fn t_chr_07_the_emblem_stretches_across_its_cells_while_set_and_loaded() {
    assert_cloak_image("t_chr_07_emblem", CloakImageCase::Emblem);
}

#[test]
fn t_chr_07_an_item_cloak_uses_the_untinted_plug_texture() {
    assert_cloak_image("t_chr_07_item_cloak", CloakImageCase::Item);
}

#[test]
fn t_chr_04_05_06_character_renders_animated_attachments_and_selected_lod() {
    common::gpu_test(
        "t_chr_04_05_06_character_renders_animated_attachments_and_selected_lod",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let drawer = CharacterDrawer::new(&gpu).unwrap();
            let skeleton = test_skeleton(Quat::IDENTITY);
            let timeline = test_timeline(&skeleton);
            let clips = test_clips();
            let layers = Layers {
                lower: Some(JointRange {
                    first: JointRef::Index(1),
                    last: JointRef::Index(1),
                }),
                upper: Some(JointRange {
                    first: JointRef::Index(2),
                    last: JointRef::Index(2),
                }),
            };
            let mut animation =
                Animation::new(&skeleton, &timeline, &clips, 0, &layers, Default::default()).unwrap();
            let main = test_part(
                &skeleton,
                [
                    (0, part_triangle(-2.4, 1.4, 2, [0.0, 1.0, 0.0, 1.0], false)),
                    (1, part_triangle(-2.4, 0.25, 2, [0.0, 1.0, 0.0, 1.0], true)),
                ],
            );
            let extra = test_part(
                &skeleton,
                [(0, part_triangle(-2.2, -1.6, 1, [1.0, 0.0, 0.0, 1.0], false))],
            );
            let gpu_main = GpuCharacterPart::new(&gpu, &main).unwrap();
            let gpu_extra = GpuCharacterPart::new(&gpu, &extra).unwrap();
            let overlay_view = texel(&gpu, [255, 166, 255, 255]);
            let base_view = texel(&gpu, [153, 38, 13, 255]);
            let overlay = CharacterTexture {
                asset: "tex/overlay.ktx2",
                view: &overlay_view,
            };
            let base = CharacterTexture {
                asset: "tex/cloak.ktx2",
                view: &base_view,
            };
            let materials = [MaterialViews::default()];
            let parts = [
                PartDraw {
                    part: &gpu_main,
                    textures: &materials,
                    overlay: Some(overlay),
                    emissive: None,
                },
                PartDraw {
                    part: &gpu_extra,
                    textures: &materials,
                    overlay: None,
                    emissive: None,
                },
            ];
            let plug = make_plug();
            let [a, b, c] = triangle(0.0, 0.0);
            let bytes = mesh_glb(&[a, b, c, [0.65, 0.42, 0.0]], false);
            let mut cache = MeshCache::new(gpu.clone(), Default::default(), move |_| {
                Ok::<_, Infallible>(bytes.clone())
            })
            .unwrap();
            let handle = cache.load("props/fixture.glb".parse().unwrap());
            cache.finish(&handle, WAIT).unwrap();
            assert!(handle.asset().is_some());
            let mut plug_mesh = PlugMesh::new(handle, 0);

            let cloak = make_cloak(
                r#"
[cloak.render]
lights = [
    {direction = [0.0, 0.0, -1.0], colour = [0.2, 0.4, 0.4, 1.0]},
    {direction = [0.0, 0.0, -1.0], colour = [0.2, 0.1, 0.1, 1.0]},
]
"#,
            );
            let grid_positions = [
                [0.9, -1.6, 0.0],
                [1.9, -1.6, 0.0],
                [0.9, -0.8, 0.0],
                [1.9, -0.8, 0.0],
            ];
            let grid_asset = MeshAsset::from_slice(&mesh_glb(&grid_positions, true)).unwrap();
            let grid = &grid_asset.meshes()[0].primitives[0];
            let mut simulation = CloakSimulation::new(
                cloak.cloak.as_ref().unwrap(),
                &grid.positions,
                grid.normals.as_deref(),
            )
            .unwrap();
            let character = Character::new("fixture.skel.glb", "fixture.timeline.glb", "fixture.csclips");
            let thresholds = LodThresholds::new(vec![vec![10.0, 20.0], vec![4.0, 20.0]]).unwrap();

            let scene = render_scene();
            let mut detailed = None;
            for (step, seconds) in [1.0, 2.0, 1.6].into_iter().enumerate() {
                let reduced = step == 2;
                let distance = if reduced { 6.0 } else { 4.0 };
                let placement = Mat4::from_translation(Vec3::new(0.0, 0.0, -distance));
                let lod_input = LodInput {
                    vertical_fov: FRAC_PI_2,
                    distance,
                    horizontal_scale: 1.0,
                    radius: 1.0,
                };
                let update_lod =
                    select_lod(&character, &thresholds, &[], LodPass::Update, lod_input).map(|lod| lod.index);
                if reduced {
                    animation.start_upper(1, 0.0).unwrap();
                }
                animation.advance(Playback::Step { seconds, speed: 1.0 }).unwrap();
                let frame = animation.main().frame;
                let trail = animation
                    .trail_window()
                    .and_then(|window| {
                        trail_vertices(
                            &plug,
                            2,
                            clips.get(window.clip).unwrap(),
                            frame,
                            TrailSettings::default(),
                            |time, joint| {
                                skeleton
                                    .pose_matrices(&sample_pose(&timeline, &skeleton, time))
                                    .get(joint)
                                    .copied()
                            },
                        )
                    })
                    .unwrap_or_default();
                assert_eq!(trail.len(), if reduced { 0 } else { 16 });
                simulation
                    .advance(
                        CloakFrame {
                            lod: update_lod,
                            seconds,
                            facing: 0.0,
                            movement: Movement::Walk,
                        },
                        &mut || 0,
                    )
                    .unwrap();
                let lod = select_lod(
                    &character,
                    &thresholds,
                    &[],
                    LodPass::Draw {
                        nearby: 0,
                        reduced_detail: reduced,
                    },
                    lod_input,
                )
                .unwrap();
                assert_eq!(lod.index, usize::from(reduced));
                let arm_x = 0.2 * animation.upper().map_or(frame, |upper| upper.frame);
                let pose = animation.pose();
                near(
                    pose.joint_matrices()[1].w_axis.truncate(),
                    Vec3::new(-0.05 * frame, 0.0, 0.0),
                );
                near(
                    pose.joint_matrices()[2].w_axis.truncate(),
                    Vec3::new(arm_x, 0.0, 0.0),
                );
                let joint_matrices: Vec<_> = pose.joint_matrices().iter().map(Mat4::to_cols_array).collect();
                let expected_plug = Mat4::from_cols_array(
                    &world_matrix(&plug, 2, &joint_matrices, &placement.to_cols_array()).unwrap(),
                );
                let mut plugs = [PlugDraw {
                    plug: &plug,
                    joint: 2,
                    mesh: Some(&mut plug_mesh),
                    textures: &materials[0],
                    trail: &trail,
                    emissive: None,
                }];
                let draw = drawer
                    .prepare(CharacterState {
                        pose,
                        lod: Some(lod),
                        placement,
                        parts: &parts,
                        plugs: &mut plugs,
                        cloak: Some(CloakDraw {
                            plug: &cloak,
                            joint: 0,
                            simulation: &simulation,
                            grid,
                            dressing: CloakDressing {
                                colour: [0.75, 0.5, 0.5],
                                base: Some(base.view),
                                ..CloakDressing::default()
                            },
                        }),
                        lights: &[],
                        mesh_settings: Default::default(),
                    })
                    .unwrap();
                let actual = read_vertices(&gpu, &draw);
                assert_eq!(actual.len(), if reduced { 1 } else { 2 });
                let expected = [&main, &extra]
                    .into_iter()
                    .flat_map(|part| part_primitives(part, lod.index));
                for (vertices, primitive) in actual.iter().zip(expected) {
                    for (i, vertex) in vertices.iter().enumerate() {
                        near(
                            Vec3::from_slice(vertex),
                            reference(primitive, i, pose.skin_matrices()),
                        );
                    }
                }
                let image = render(&gpu, &draw, scene);
                let pixel = |x, y| sample(&image, scene, Vec3::new(x, y, -distance));
                let visible_y = if reduced { 0.25 } else { 1.4 };
                let hidden_y = if reduced { 1.4 } else { 0.25 };
                colour(pixel(-2.4 + arm_x, visible_y), [0.0, 166.0 / 255.0, 0.0]);
                colour(pixel(-2.4 + arm_x, hidden_y), [0.0; 3]);
                colour(
                    pixel(-2.2 - 0.05 * frame, -1.6),
                    if reduced { [0.0; 3] } else { [1.0, 0.0, 0.0] },
                );
                colour(
                    sample(&image, scene, expected_plug.transform_point3(Vec3::ZERO)),
                    [0.0, 0.0, 1.0],
                );
                let refined_plug = expected_plug.transform_point3(Vec3::new(0.35, 0.2, 0.0));
                colour(
                    sample(&image, scene, refined_plug),
                    if reduced { [0.0; 3] } else { [0.0, 0.0, 1.0] },
                );

                if reduced {
                    colour(pixel(1.35, -1.25), [0.0; 3]);
                    colour(pixel(0.9 + 0.2 * 3.0 - 0.1, 1.05), [0.0; 3]);
                } else {
                    let inside = Vec3::from(trail[1].position).lerp(Vec3::from(trail[15].position), 0.4)
                        - Vec3::Y * 0.2;
                    let rgb = sample(&image, scene, PLACEMENT.transform_point3(inside));
                    assert!(
                        rgb[0] > 0.04 && rgb[2] > 0.04 && rgb[1] == 0.0,
                        "trail at {inside:?} is {rgb:?}"
                    );
                    let bottom = Vec3::from(simulation.positions()[0]);
                    let top = Vec3::from(simulation.positions()[2]);
                    let moved = bottom.lerp(top, 0.1) + 0.45 * Vec3::X;
                    assert!(moved.y < grid.positions[0][1] && moved.z < 0.0);
                    colour(
                        sample(&image, scene, placement.transform_point3(moved)),
                        [0.3 + 153.0 / 255.0, 0.25 + 38.0 / 255.0, 0.25 + 13.0 / 255.0],
                    );
                }
                if step == 1 {
                    detailed = Some((draw, refined_plug));
                }
            }
            // The detailed snapshot can be presented after the plug has coarsened.
            let (draw, refined_plug) = detailed.unwrap();
            colour(
                sample(&render(&gpu, &draw, scene), scene, refined_plug),
                [0.0, 0.0, 1.0],
            );
        },
    );
}

fn render_characters(gpu: &GpuDevice, draw: &CharacterDraw, scene: RenderScene) -> RgbaImage {
    let options = RenderOptions {
        color_pipeline: ColourPipeline::Gamma,
        ..RenderOptions::default()
    };
    let mut renderer =
        ClassicRenderer::with_vertex_layout(gpu, options, CharacterDrawer::VERTEX_LAYOUT).unwrap();
    let target = renderer.create_target(SIZE).unwrap();
    let mut offscreen = OffscreenTarget::with_device(gpu, SIZE, options).unwrap();
    let mut frame = renderer.begin_frame(scene, MaterialDefaults::default(), PassSettings::default());
    // As the engine draws characters (step 4, in submission order).
    frame.character_pass(true);
    draw.submit(&mut frame).unwrap();
    frame.character_pass(false);
    let prepared = target.prepare(frame, Color::BLACK, |_, _| {}).unwrap();
    offscreen
        .render(Color::BLACK, |pass| prepared.present(pass))
        .unwrap();
    offscreen.read_back().unwrap()
}

fn flat_part(z: f32, half: f32, colour: [f32; 4]) -> PartPrimitive {
    let mut p = PartPrimitive::new(
        vec![[-half, -half, z], [half, -half, z], [0.0, half, z]],
        vec![[0, 0, 0, 0]; 3],
        vec![[1.0, 0.0, 0.0, 0.0]; 3],
        0,
    );
    p.colors = Some(vec![colour; 3]);
    p.indices = Indices::U16(vec![0, 1, 2]);
    p
}

// T-ANI-07 (ANI-051, Q-1572): a translucent character keeps depth writes and slot order, so a part
// covered by an earlier slot stays hidden at any opacity.
#[test]
fn t_ani_07_a_covered_part_stays_hidden_at_half_opacity() {
    common::gpu_test("t_ani_07_a_covered_part_stays_hidden_at_half_opacity", || {
        let gpu = GpuDevice::headless().unwrap();
        let drawer = CharacterDrawer::new(&gpu).unwrap();
        let skeleton = test_skeleton(Quat::IDENTITY);
        let timeline = test_timeline(&skeleton);
        let clips = test_clips();
        let mut animation = Animation::new(
            &skeleton,
            &timeline,
            &clips,
            0,
            &Layers::default(),
            Default::default(),
        )
        .unwrap();
        let pose = animation.pose();
        // Slot 0, the robe: nearer the camera and larger than slot 4, the legs, which it covers.
        let robe = test_part(&skeleton, [(0, flat_part(0.3, 1.0, [1.0, 0.0, 0.0, 1.0]))]);
        let legs = test_part(&skeleton, [(0, flat_part(-0.3, 0.4, [0.0, 1.0, 0.0, 1.0]))]);
        let gpu_robe = GpuCharacterPart::new(&gpu, &robe).unwrap();
        let gpu_legs = GpuCharacterPart::new(&gpu, &legs).unwrap();
        let materials = [MaterialViews::default()];
        let placement = Mat4::from_translation(Vec3::new(0.0, 0.0, -4.0));
        let scene = render_scene();
        let draw_parts = |parts: &[&GpuCharacterPart]| {
            let parts: Vec<_> = parts
                .iter()
                .map(|part| PartDraw {
                    part,
                    textures: &materials,
                    overlay: None,
                    emissive: None,
                })
                .collect();
            let mut draw = drawer
                .prepare(CharacterState {
                    pose,
                    lod: Some(LodSelection { index: 0, value: 0.0 }),
                    placement,
                    parts: &parts,
                    plugs: &mut [],
                    cloak: None,
                    lights: &[],
                    mesh_settings: Default::default(),
                })
                .unwrap();
            draw.set_opacity(0.5);
            render_characters(&gpu, &draw, scene)
        };
        let both = draw_parts(&[&gpu_robe, &gpu_legs]);
        let robe_only = draw_parts(&[&gpu_robe]);
        let point = Vec3::new(0.0, 0.0, -3.7);
        let covered = sample(&both, scene, point);
        colour(covered, sample(&robe_only, scene, point));
        // No green from the legs behind it, and the robe itself is drawn.
        assert!(
            covered[1] <= GPU_FILTER_LINEAR_ERROR + 1.0 / 255.0,
            "legs show: {covered:?}"
        );
        assert!(covered[0] > 0.1, "robe missing: {covered:?}");
    });
}

// ITM-087 (Q-1582): with no light in the scene, a worn part's and a hand plug's emissive lights them
// (modulated by their texture); brighten turns the texture stage into modulate2x. Without a row they stay
// as authored: black here.
#[test]
fn t_itm_087_item_emissive_lights_parts_and_plugs_and_brighten_doubles() {
    common::gpu_test(
        "t_itm_087_item_emissive_lights_parts_and_plugs_and_brighten_doubles",
        || {
            use cs_render::character::ItemEmissive;
            let gpu = GpuDevice::headless().unwrap();
            let drawer = CharacterDrawer::new(&gpu).unwrap();
            let skeleton = test_skeleton(Quat::IDENTITY);
            let timeline = test_timeline(&skeleton);
            let clips = test_clips();
            let mut animation = Animation::new(
                &skeleton,
                &timeline,
                &clips,
                0,
                &Layers::default(),
                Default::default(),
            )
            .unwrap();
            let pose = animation.pose();
            // Lit, modulate, no texture name: the drawn texture comes from the views.
            let part = test_part_with(
                &skeleton,
                Material::default(),
                [(0, flat_part(0.0, 0.5, [1.0; 4]))],
            );
            let gpu_part = GpuCharacterPart::new(&gpu, &part).unwrap();
            let grey = texel(&gpu, [128, 128, 128, 255]);
            let views = MaterialViews {
                first: Some(grey),
                second: None,
            };
            let materials = [views.clone()];
            let plug = plug::parse(
                Plug::new("props/fixture.glb", JointRef::Index(0))
                    .to_toml()
                    .as_bytes(),
            )
            .unwrap();
            assert!(plug.material.lit);
            let [a, b, c] = triangle(0.0, 0.0);
            let bytes = mesh_glb(&[a, b, c, [0.65, 0.42, 0.0]], false);
            let mut cache = MeshCache::new(gpu.clone(), Default::default(), move |_| {
                Ok::<_, Infallible>(bytes.clone())
            })
            .unwrap();
            let handle = cache.load("props/fixture.glb".parse().unwrap());
            cache.finish(&handle, WAIT).unwrap();
            let mut plug_mesh = PlugMesh::new(handle, 0);
            let placement = Mat4::from_translation(Vec3::new(0.0, 0.0, -4.0));
            let joints: Vec<_> = pose.joint_matrices().iter().map(Mat4::to_cols_array).collect();
            let plug_world =
                Mat4::from_cols_array(&world_matrix(&plug, 0, &joints, &placement.to_cols_array()).unwrap());
            let scene = render_scene();
            let part_pixel = |emissive| {
                let parts = [PartDraw {
                    part: &gpu_part,
                    textures: &materials,
                    overlay: None,
                    emissive,
                }];
                let draw = drawer
                    .prepare(CharacterState {
                        pose,
                        lod: Some(LodSelection { index: 0, value: 0.0 }),
                        placement,
                        parts: &parts,
                        plugs: &mut [],
                        cloak: None,
                        lights: &[],
                        mesh_settings: Default::default(),
                    })
                    .unwrap();
                sample(&render(&gpu, &draw, scene), scene, Vec3::new(0.0, 0.0, -4.0))
            };
            let texel = 128.0 / 255.0;
            let glow = |factor, brighten| Some(ItemEmissive { factor, brighten });
            colour(part_pixel(None), [0.0; 3]);
            colour(part_pixel(glow(0.5, false)), [0.5 * texel; 3]);
            colour(part_pixel(glow(0.5, true)), [texel; 3]);
            colour(part_pixel(glow(1.0, false)), [texel; 3]);
            let mut plug_pixel = |emissive| {
                let mut plugs = [PlugDraw {
                    plug: &plug,
                    joint: 0,
                    mesh: Some(&mut plug_mesh),
                    textures: &views,
                    trail: &[],
                    emissive,
                }];
                let draw = drawer
                    .prepare(CharacterState {
                        pose,
                        lod: Some(LodSelection { index: 0, value: 0.0 }),
                        placement,
                        parts: &[],
                        plugs: &mut plugs,
                        cloak: None,
                        lights: &[],
                        mesh_settings: Default::default(),
                    })
                    .unwrap();
                let point = plug_world.transform_point3(Vec3::new(0.0, -0.05, 0.0));
                sample(&render(&gpu, &draw, scene), scene, point)
            };
            colour(plug_pixel(None), [0.0; 3]);
            colour(plug_pixel(glow(0.5, false)), [0.5 * texel; 3]);
            colour(plug_pixel(glow(0.5, true)), [texel; 3]);
        },
    );
}
