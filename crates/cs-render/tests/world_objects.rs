#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use std::{convert::Infallible, f32::consts::FRAC_PI_2, num::NonZeroU8, time::Duration};

use cs_formats::{
    environment,
    gltf::{
        AccessorData, AccessorSpec, Animation, AnimationSampler, CS_MATERIAL, CS_SHAPE, Channel, ElementType,
        GlbBuilder, Mesh, Node, Primitive, Scene as GltfScene, TargetPath,
    },
    mesh::{Blend, BlendFactor, ColourOp, Filter},
    shape::{self, ShapeAsset, ShapeRoot},
    zone::{
        self, Area, AreaAction, AreaShape, Bird, CellType, Flag, GridLists, Header, Object, ObjectFlags, Zone,
    },
};
use cs_platform::window::PixelSize;
use cs_profile::{EngineTables, MemorySource, Profile, ProfileSchema};
use cs_render::{
    Color, ColourPipeline, GpuDevice, MeshCache, MeshCacheConfig, MeshVertexLayout, OffscreenTarget,
    RenderOptions, RgbaImage, TextureCache, TextureCacheConfig,
    material::{Material, MaterialDefaults, MaterialTexture, MaterialViews},
    passes::{ClassicFrame, ClassicRenderer, Draw, DrawKind, DrawRange, PassSettings, ScenePass},
    shading::{Camera, Fog, FogMeasure, FogMode, LightKind, LightingSettings, Mat4, Scene, Vec3, Vertex},
    testing::{assert_matches, cpu_reference as cpu},
    wgpu,
    world::{
        birds::ZoneBirds,
        flags::{FlagPass, FlagSettings, ZoneFlags},
        objects::{
            CellRange, DebugViews, ObjectCells, SceneLighting, ShapeRenderSettings, ShapeResources,
            ZoneDebugGeometry, ZoneDebugRenderer, ZoneObjects,
        },
    },
};
use cs_world::{
    environment::{Camera as EnvironmentCamera, Environment, PresentationRandom, Settings, ZoneHolds},
    zone::{BirdRates, Emblem, LightSlots, ObjectMotion, PartTarget},
};
use glam::{DMat4, DVec3, Quat, Vec4};
use wgpu::util::DeviceExt as _;

const SHAPE: &str = "mesh/shape.glb";
const POSITIONS: [[f32; 3]; 3] = [[-0.25, -0.25, 0.0], [0.5, -0.25, 0.0], [-0.25, 0.5, 0.0]];
const SIZE: PixelSize = PixelSize::new(96, 96);
const CLEAR: Vec4 = Vec4::new(0.12, 0.14, 0.22, 0.9);
const DEFAULTS: MaterialDefaults = MaterialDefaults {
    alpha_test: cs_formats::mesh::AlphaTest::Disabled,
    filter: Filter::Linear,
    mip_filter: cs_formats::mesh::MipFilter::Linear,
    lod_bias: 0.0,
    address: cs_formats::mesh::Address::Wrap,
};

fn zone() -> Zone {
    let cell_types = vec![CellType::Normal; 12];
    let lists = GridLists::from_lists(&cell_types, 2, (0..48).map(|_| [])).unwrap();
    Zone {
        header: Header {
            grid_origin: [-16.0, -28.0],
            sub_cell_size: 8.0,
            sub_cells_per_cell: 2,
            cells_x: 4,
            cells_z: 3,
            map_min: [-16.0, -28.0],
            map_max: [48.0, 20.0],
            ray_top: 20.0,
            terrain: "world/terrain.csterrain".to_owned(),
        },
        shapes: vec![SHAPE.to_owned()],
        objects: vec![],
        object_effects: vec![],
        grid: zone::Grid { cell_types, lists },
        faces: vec![],
        arrival: None,
        areas: vec![],
        sound_sets: vec![],
        sound_areas: vec![],
        lights: vec![],
        flags: vec![],
        birds: vec![],
    }
}

fn object(home_cell: [u16; 2], position: [f32; 3]) -> Object {
    Object {
        shape: 0,
        position,
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        home_cell,
        flags: ObjectFlags::default(),
        event_id: 0,
        event_kind: 0,
        nation: 0,
        link_id: 0,
        link_state: 0,
    }
}

fn profile(x: &str, z: &str, flag_pass: &str) -> Profile {
    let schema = ProfileSchema::from_registrars(&[cs_profile::engine::zone::register_profile]).unwrap();
    let source = MemorySource::new()
        .with(
            "profile/profile.toml",
            "name='draw-test'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['objects','flags']",
        )
        .with("profile/objects.toml", format!("cell_range=['{x}','{z}']"))
        .with("profile/flags.toml", format!("pass='{flag_pass}'"));
    Profile::load(&source, &schema, &EngineTables::new()).unwrap()
}

#[test]
fn t_wrn_05_candidate_cells_in_all_nine_profile_combinations() {
    let mut zone = zone();
    zone.objects = [
        [2, 2],
        [1, 0],
        [0, 1],
        [2, 0],
        [0, 0],
        [1, 1],
        [2, 1],
        [0, 2],
        [1, 2],
        [1, 1],
        [3, 1],
    ]
    .map(|home| object(home, [0.0; 3]))
    .to_vec();
    zone.grid.cell_types[5] = CellType::NoCamera;
    let zone = Zone::from_slice(&zone.to_bytes().unwrap()).unwrap();
    let cells = ObjectCells::new(&zone);
    let modes = ["inclusive", "exclusive_high", "exclusive_low"];
    let expected: [[&[usize]; 3]; 3] = [
        [
            &[4, 1, 3, 2, 5, 9, 6, 7, 8, 0],
            &[4, 1, 3, 2, 5, 9, 6],
            &[2, 5, 9, 6, 7, 8, 0],
        ],
        [&[4, 1, 2, 5, 9, 7, 8], &[4, 1, 2, 5, 9], &[2, 5, 9, 7, 8]],
        [&[1, 3, 5, 9, 6, 8, 0], &[1, 3, 5, 9, 6], &[5, 9, 6, 8, 0]],
    ];
    for (x, answers) in modes.into_iter().zip(expected) {
        for (z, answer) in modes.into_iter().zip(answers) {
            let range = CellRange::from_profile(&profile(x, z, "sorted"));
            assert_eq!(
                cells
                    .candidates(Vec3::new(8.0, 5.0, -4.0), 9.0, range)
                    .collect::<Vec<_>>(),
                answer
            );
        }
    }
    use CellRange::*;
    let edge = Vec3::new(-20.0, 0.0, -4.0);
    assert_eq!(
        cells
            .candidates(edge, 5.0, [ExclusiveLow, Inclusive])
            .collect::<Vec<_>>(),
        [2]
    );
    assert_eq!(cells.candidates(edge, 5.0, [ExclusiveHigh, Inclusive]).count(), 0);
    assert_eq!(cells.candidates(edge, 3.0, [Inclusive; 2]).count(), 0);
    assert_eq!(
        cells
            .candidates(Vec3::new(48.0, 0.0, 20.0), 0.0, [Inclusive; 2])
            .count(),
        0
    );
    let boundary = Vec3::new(0.0, 0.0, -12.0);
    assert_eq!(
        cells
            .candidates(boundary, 0.0, [Inclusive; 2])
            .collect::<Vec<_>>(),
        [5, 9]
    );
    assert_eq!(
        cells.candidates(boundary, 0.0, [Inclusive, ExclusiveLow]).count(),
        0
    );
}

#[derive(Clone, Copy)]
enum ShapeFixture {
    Static,
    Animated,
    Swaying,
    Bird,
}

fn shape_bytes(fixture: ShapeFixture) -> Vec<u8> {
    let mut builder = GlbBuilder::new();
    let positions = builder
        .add_accessor(
            AccessorSpec::new(
                AccessorData::F32(POSITIONS.into_iter().flatten().collect()),
                ElementType::Vec3,
            )
            .vertex()
            .bounds(),
        )
        .unwrap();
    let times = builder
        .add_accessor(AccessorSpec::new(AccessorData::F32(vec![0.0, 2.0]), ElementType::Scalar).bounds())
        .unwrap();
    let offsets = builder
        .add_accessor(AccessorSpec::new(
            AccessorData::F32(vec![0.0, 0.0, 0.0, 0.0, 0.5, 0.0]),
            ElementType::Vec3,
        ))
        .unwrap();

    let mut primitive = Primitive::default();
    primitive.attributes.insert("POSITION".into(), positions);
    primitive.material = Some(0);
    let mut material = cs_formats::gltf::Material::default();
    material
        .extensions
        .insert(CS_MATERIAL.into(), Material::default().to_json());
    let mut mesh = Mesh::default();
    mesh.primitives.push(primitive);
    let mut root = Node::default();
    if matches!(fixture, ShapeFixture::Bird) {
        root.rotation = Some(Quat::from_rotation_y(0.7).to_array());
        root.scale = Some([1.5, 1.0, 1.0]);
    }
    root.children.push(1);
    root.extensions.insert(
        CS_SHAPE.into(),
        ShapeRoot {
            collision: None,
            climb: None,
        }
        .to_json(),
    );
    let mut part = Node::default();
    part.mesh = Some(0);
    if matches!(fixture, ShapeFixture::Swaying) {
        part.extensions.insert(
            cs_formats::gltf::CS_PART.into(),
            shape::PartBehavior {
                sway: Some(shape::Sway {
                    angles: [0.0, 0.0, 1.0],
                    retarget_max: 0.0,
                }),
                ..Default::default()
            }
            .to_json(),
        );
    }
    let mut scene = GltfScene::default();
    scene.nodes.push(0);
    let mut animation = Animation::default();
    let mut sampler = AnimationSampler::default();
    sampler.input = times;
    sampler.output = offsets;
    animation.samplers.push(sampler);
    let mut channel = Channel::default();
    channel.target.node = Some(0);
    channel.target.path = TargetPath::Translation;
    animation.channels.push(channel);

    let doc = builder.document_mut();
    doc.meshes.push(mesh);
    doc.materials.push(material);
    doc.nodes.extend([root, part]);
    doc.scenes.push(scene);
    doc.scene = Some(0);
    if !matches!(fixture, ShapeFixture::Static) {
        doc.animations.push(animation);
    }
    builder.require_extension(CS_MATERIAL);
    shape::finish_glb(builder).unwrap()
}

fn shape_resources(gpu: &GpuDevice, fixture: ShapeFixture) -> ShapeResources {
    let bytes = shape_bytes(fixture);
    let shape = ShapeAsset::from_slice(&bytes).unwrap();
    let mut meshes = MeshCache::new(gpu.clone(), MeshCacheConfig::default(), move |_| {
        Ok::<_, Infallible>(bytes.clone())
    })
    .unwrap();
    let mesh = meshes.load(SHAPE.parse().unwrap());
    meshes.finish(&mesh, Duration::from_secs(30)).unwrap();
    let mut textures = TextureCache::new(gpu.clone(), TextureCacheConfig::default(), |_| {
        Ok::<_, Infallible>(Vec::new())
    })
    .unwrap();
    ShapeResources::new(shape, mesh, &mut textures).unwrap()
}

#[test]
fn mesh_045_zone_shapes_use_the_configured_sphere_scale() {
    common::gpu_test("mesh_045_zone_shapes_use_the_configured_sphere_scale", || {
        let gpu = GpuDevice::headless().unwrap();
        let camera = camera(10.0);
        let modes = [CellRange::Inclusive; 2];
        let mut zone = zone();
        zone.objects.push(object([1, 1], [5.0, 0.0, -4.0]));
        zone.objects[0].scale = [3.0, 0.25, 1.0];
        zone.objects[0].event_id = 7;
        for (fixture, movable) in [
            (ShapeFixture::Static, false),
            (ShapeFixture::Animated, false),
            (ShapeFixture::Animated, true),
        ] {
            zone.objects[0].flags.movable = movable;
            let assets = shape_resources(&gpu, fixture);
            let mut objects = ZoneObjects::new(&zone, |_| Some(&assets)).unwrap();
            let mut settings = ShapeRenderSettings {
                vertical_fov: FRAC_PI_2,
                ..ShapeRenderSettings::default()
            };
            objects
                .prepare(&gpu, camera, Duration::ZERO, modes, settings, &mut sway())
                .unwrap();
            assert_eq!(objects.drawable_indices(), [0]);
            settings.visibility.shape_sphere_scale = shape::ShapeSphereScale::Y;
            objects
                .prepare(&gpu, camera, Duration::ZERO, modes, settings, &mut sway())
                .unwrap();
            assert!(objects.drawable_indices().is_empty());
        }
    });
}

#[test]
fn wrn_051_culled_candidates_advance_root_motion_sway_and_collision() {
    common::gpu_test(
        "wrn_051_culled_candidates_advance_root_motion_sway_and_collision",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let assets = shape_resources(&gpu, ShapeFixture::Swaying);
            let mut zone = zone();
            zone.objects.push(object([1, 1], [0.0, 0.0, -3.0]));
            zone.objects[0].event_id = 7;
            zone.objects[0].flags.movable = true;
            zone.objects[0].flags.part_collision = true;
            let make_objects = || {
                let mut objects = ZoneObjects::new(&zone, |_| Some(&assets)).unwrap();
                objects
                    .link(7, 42, 1, |_, _| {
                        Some(ObjectMotion {
                            visible: true,
                            rate: 2.0,
                            parts: &[PartTarget {
                                part: 0,
                                axis: Vec3::Z,
                                angle: 0.5,
                            }],
                        })
                    })
                    .unwrap();
                objects
            };
            let front = camera(10.0);
            let rear = Camera::perspective(Vec3::ZERO, Vec3::Z, Vec3::Y, FRAC_PI_2, 1.0, 0.1, 10.0).unwrap();
            let elapsed = Duration::from_millis(250);
            let modes = [CellRange::Inclusive; 2];
            let settings = ShapeRenderSettings::default();
            let mut culled = make_objects();
            culled
                .prepare(&gpu, rear, elapsed, modes, settings, &mut sway())
                .unwrap();
            assert!(culled.drawable_indices().is_empty());
            let placement = &culled.placements().objects()[0];
            assert_eq!(placement.root_matrix().w_axis.y, 0.0625);
            assert_eq!(placement.part_rotation(0).unwrap().angle, 0.5);
            let collision = culled.placements().collision_triangles(0).next().unwrap();
            let collision_model = Mat4::from_rotation_translation(
                glam::Quat::from_rotation_z(0.5),
                Vec3::new(0.0, 0.0625, -3.0),
            );
            assert!(collision[0].abs_diff_eq(collision_model.transform_point3(POSITIONS[0].into()), 1e-6));

            let mut visible = make_objects();
            visible
                .prepare(&gpu, front, elapsed, modes, settings, &mut sway())
                .unwrap();
            culled
                .prepare(&gpu, front, Duration::ZERO, modes, settings, &mut sway())
                .unwrap();
            let triangles = |objects: &ZoneObjects<'_>| {
                let mut triangles = Vec::new();
                objects.for_each_triangle(|triangle| triangles.push(triangle));
                triangles
            };
            let visible = triangles(&visible);
            assert_eq!(visible.len(), 1);
            assert!(
                !visible[0][0].abs_diff_eq(collision[0], 1e-6),
                "sway should change the rendered pose"
            );
            assert_eq!(triangles(&culled), visible);
        },
    );
}

/// A fresh source of sway words on ENG-100's sway stream.
fn sway() -> impl FnMut() -> u64 {
    let mut random = cs_world::effects::random::Pcg32::new(0, cs_world::effects::random::streams::SWAY);
    move || random.word64()
}

fn camera(far: f32) -> Camera {
    Camera::perspective(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y, FRAC_PI_2, 1.0, 0.1, far).unwrap()
}

fn scene(camera: Camera) -> Scene {
    Scene {
        camera,
        ambient: [0.63, 0.41, 0.2],
        fog: None,
        lighting: LightingSettings::default(),
    }
}

fn targets(gpu: &GpuDevice) -> (ClassicRenderer, cs_render::passes::ClassicTarget, OffscreenTarget) {
    let options = RenderOptions {
        color_pipeline: ColourPipeline::Linear,
        ..RenderOptions::default()
    };
    let renderer = ClassicRenderer::with_vertex_layout(gpu, options, MeshVertexLayout::LAYOUT).unwrap();
    let target = renderer.create_target(SIZE).unwrap();
    let output = OffscreenTarget::with_device(gpu, SIZE, options).unwrap();
    (renderer, target, output)
}

fn present(
    target: &cs_render::passes::ClassicTarget,
    output: &mut OffscreenTarget,
    frame: ClassicFrame<'_>,
    extra: impl FnMut(ScenePass, &mut wgpu::RenderPass<'_>),
) -> RgbaImage {
    let [r, g, b, a] = CLEAR.to_array().map(f64::from);
    let commands = target.prepare(frame, Color { r, g, b, a }, extra).unwrap();
    output
        .render(Color::TRANSPARENT, |pass| commands.present(pass))
        .unwrap();
    output.read_back().unwrap()
}

#[test]
fn t_wrn_05_hidden_candidates_and_never_culled_scope() {
    common::gpu_test("t_wrn_05_hidden_candidates_and_never_culled_scope", || {
        let gpu = GpuDevice::headless().unwrap();
        let assets = shape_resources(&gpu, ShapeFixture::Animated);
        let mut zone = zone();
        zone.objects = vec![
            object([1, 1], [0.0, 0.0, -3.0]),
            object([1, 1], [4.0, 0.0, -4.0]),
            object([1, 1], [4.0, 0.0, -4.0]),
            object([1, 1], [7.0, 0.0, -4.0]),
            object([1, 1], [0.0, 0.0, -10.05]),
            object([3, 1], [0.0, 0.0, -3.0]),
        ];
        zone.objects[0].flags.server_owned = true;
        zone.objects[0].flags.movable = true;
        zone.objects[0].event_id = 7;
        for object in &mut zone.objects[2..5] {
            object.flags.never_culled = true;
        }
        let mut objects = ZoneObjects::new(&zone, |_| Some(&assets)).unwrap();
        let mut settings = ShapeRenderSettings {
            vertical_fov: FRAC_PI_2,
            ..ShapeRenderSettings::default()
        };
        settings.visibility.shape_far_factor = 0.0;
        settings.visibility.shape_sphere_factor = 0.0;
        let camera = camera(10.0);
        let elapsed = Duration::from_millis(250);
        let modes = [CellRange::Inclusive; 2];
        objects
            .prepare(&gpu, camera, elapsed, modes, settings, &mut sway())
            .unwrap();
        assert_eq!(objects.drawable_indices(), [2]);
        let root_y =
            |i: usize, state: &ZoneObjects<'_>| state.placements().objects()[i].root_matrix().w_axis.y;
        assert_eq!(root_y(0, &objects), 0.0);
        assert_eq!(root_y(3, &objects), 0.0625);
        assert_eq!(root_y(4, &objects), 0.0625);
        assert_eq!(root_y(5, &objects), 0.0);

        let parts = [PartTarget {
            part: 0,
            axis: Vec3::Z,
            angle: FRAC_PI_2,
        }];
        objects
            .link(7, 42, 1, |_, _| {
                Some(ObjectMotion {
                    visible: true,
                    rate: 2.0,
                    parts: &parts,
                })
            })
            .unwrap();
        objects
            .prepare(&gpu, camera, elapsed, modes, settings, &mut sway())
            .unwrap();
        assert_eq!(objects.drawable_indices(), [0, 2]);
        assert_eq!(root_y(0, &objects), 0.0625);
        assert_eq!(
            objects.placements().objects()[0].part_rotation(0).unwrap().angle,
            0.5
        );
        let (mut renderer, target, mut output) = targets(&gpu);
        let scene = scene(camera);
        let mut frame = renderer.begin_frame(scene, DEFAULTS, PassSettings::default());
        objects.submit(&mut frame).unwrap();
        let image = present(&target, &mut output, frame, |_, _| {});
        // This pixel is inside the turned triangle and outside the resting triangle.
        let pixel = (46 * SIZE.width as usize + 55) * 4;
        let [r, g, b] = cpu::authored_rgb(scene.ambient, ColourPipeline::Linear);
        let expected = cpu::display_pixel(Vec4::new(r, g, b, 1.0), ColourPipeline::Linear);
        assert!(
            image.rgba[pixel..pixel + 4]
                .iter()
                .zip(expected)
                .all(|(a, b)| a.abs_diff(b) <= 2),
            "the linked object did not draw at its rotated pose"
        );

        objects.unlink(7, 42);
        objects
            .prepare(&gpu, camera, elapsed, modes, settings, &mut sway())
            .unwrap();
        assert_eq!(objects.drawable_indices(), [2]);
        assert_eq!(root_y(0, &objects), 0.0);
    });
}

fn flag(position: [f32; 3], texture: Option<&str>) -> Flag {
    Flag {
        position,
        texture: texture.map(str::to_owned),
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        divisions: 3,
        emblem_slot: 0,
        is_static: false,
        speed: 0.7,
        amplitude: 0.65,
        width: 2.7,
        height: 2.2,
        last_column_inset: 0.08,
    }
}

#[test]
fn t_wrn_06_inclusive_distance_and_scaled_frustum_limits() {
    let profile = profile("inclusive", "inclusive", "objects");
    let mut settings = FlagSettings::from_profile(&profile);
    assert_eq!(settings.pass, FlagPass::Objects);
    let perspective = camera(30.0);
    for (depth, visible) in [(19.99, true), (20.0, true), (20.01, false)] {
        assert_eq!(
            settings.visible(perspective, Mat4::from_translation(Vec3::new(0.0, 0.0, -depth))),
            visible
        );
    }
    let clip = Camera {
        eye: Vec3::ZERO,
        view: Mat4::IDENTITY,
        projection: Mat4::IDENTITY,
        far: 30.0,
    };
    settings.cull_radius = 0.25;
    // The right plane is x = 1 and a (3, 4, 12) basis sum has length 13.
    for (x, visible) in [(4.249, true), (4.25, true), (4.251, false)] {
        let model =
            Mat4::from_translation(Vec3::new(x, 0.0, 0.5)) * Mat4::from_scale(Vec3::new(3.0, 4.0, 12.0));
        assert_eq!(settings.visible(clip, model), visible);
    }
}

const BACKDROP: [[f32; 3]; 4] = [
    [-6.0, -6.0, -7.0],
    [6.0, -6.0, -7.0],
    [-6.0, 6.0, -7.0],
    [6.0, 6.0, -7.0],
];
const BACKDROP_COLOUR: [f32; 4] = [0.24, 0.13, 0.34, 1.0];
const QUAD: [[usize; 3]; 2] = [[0, 1, 2], [1, 3, 2]];

fn flag_texture(gpu: &GpuDevice, image: &RgbaImage) -> MaterialTexture {
    let size = wgpu::Extent3d {
        width: image.width,
        height: image.height,
        depth_or_array_layers: 1,
    };
    let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("flag test artwork"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    gpu.queue().write_texture(
        texture.as_image_copy(),
        &image.rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * size.width),
            rows_per_image: Some(size.height),
        },
        size,
    );
    MaterialTexture {
        view: texture.create_view(&Default::default()),
        uv_scale: [1.0; 2],
    }
}

fn reference_flag(
    surface: &mut cpu::Surface,
    scene: Scene,
    flag: &Flag,
    delta: Duration,
    image: Option<&[RgbaImage]>,
) {
    let mut material = Material::default();
    material.ambient = [0.5, 0.5, 0.5, 1.0];
    material.colour_op = ColourOp::Texture;
    material.blend = Blend::Factors {
        src: BlendFactor::SrcAlpha,
        dst: BlendFactor::InvSrcAlpha,
    };
    material.two_sided = true;
    material.fog = false;
    let material = cpu::authored_material(material, surface.pipeline());
    let scene = cpu::authored_scene(scene, surface.pipeline());
    let state = cpu::TriangleMaterial {
        material: &material,
        defaults: &DEFAULTS,
        first: image.map(|mips| cpu::Texture { mips, srgb: true }),
        second: None,
        fog: scene.fog,
    };
    let model = Mat4::from_translation(flag.position.into());
    let phase = 30.0 * delta.as_secs_f64() * f64::from(flag.speed);
    let divisions = usize::from(flag.divisions);
    let vertex = |c: usize, r: usize| {
        let mut u = c as f32 / divisions as f32;
        let v = r as f32 / divisions as f32;
        if c == divisions {
            u -= flag.last_column_inset;
        }
        let offset = if flag.is_static {
            0.0
        } else {
            let column = c as f64;
            ((column - 6.0 * phase).sin() * column * f64::from(flag.amplitude) / (divisions + 1) as f64)
                as f32
        };
        cpu::vertex(
            Vertex {
                position: [u * flag.width, v * flag.height, offset],
                normal: [0.0, 0.0, 1.0],
                uv0: [u, 1.0 - v],
                ..Vertex::default()
            },
            model,
            &material,
            scene,
            &[],
        )
    };
    for r in 0..divisions {
        for c in 0..divisions {
            let quad = [
                vertex(c, r),
                vertex(c + 1, r),
                vertex(c, r + 1),
                vertex(c + 1, r + 1),
            ];
            for triangle in QUAD {
                surface.triangle(triangle.map(|index| quad[index]), state);
            }
        }
    }
}

#[test]
fn t_wrn_06_waving_flags_match_cpu_in_both_passes() {
    common::gpu_test("t_wrn_06_waving_flags_match_cpu_in_both_passes", || {
        let gpu = GpuDevice::headless().unwrap();
        let mut zone = zone();
        zone.flags = vec![
            flag([-1.22, -0.94, -3.6], Some("cloth/unused.ktx2")),
            flag([-1.41, -1.04, -4.8], Some("cloth/far.ktx2")),
            flag([-2.35, -0.71, -3.6], None),
            flag([0.0, 0.0, -15.0], None),
        ];
        zone.flags[0].emblem_slot = 3;
        zone.flags[2].emblem_slot = 4;
        zone.flags[2].width = 0.8;
        zone.flags[2].height = 1.1;
        zone.flags[2].is_static = true;
        let near = [RgbaImage {
            width: 2,
            height: 2,
            rgba: vec![
                91, 175, 223, 155, 234, 212, 92, 126, 215, 81, 52, 137, 100, 224, 171, 179,
            ],
        }];
        let far = [RgbaImage {
            width: 1,
            height: 1,
            rgba: vec![173, 199, 246, 176],
        }];
        let near_view = flag_texture(&gpu, &near[0]);
        let far_view = flag_texture(&gpu, &far[0]);

        let mut backdrop = Material::default();
        backdrop.lit = false;
        backdrop.colour_op = ColourOp::Diffuse;
        backdrop.fog = false;
        let backdrop_vertices = BACKDROP.map(|position| Vertex {
            position,
            colour: BACKDROP_COLOUR,
            ..Vertex::default()
        });
        let vertex_bytes: Vec<_> = QUAD
            .into_iter()
            .flatten()
            .flat_map(|index| {
                backdrop_vertices[index]
                    .to_bytes()
                    .into_iter()
                    .chain([0; MeshVertexLayout::STRIDE - 60])
            })
            .collect();
        let buffer = gpu
            .device()
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("opaque flag backdrop"),
                contents: &vertex_bytes,
                usage: wgpu::BufferUsages::VERTEX,
            });
        let mut scene = scene(camera(20.0));
        scene.fog = Some(Fog {
            mode: FogMode::Linear { start: 1.0, end: 3.0 },
            measure: FogMeasure::Depth,
            colour: [0.0, 1.0, 0.0],
        });
        let elapsed = Duration::from_millis(102);
        let slot = NonZeroU8::new(3).unwrap();
        let (mut renderer, target, mut output) = targets(&gpu);
        let mut references = Vec::new();

        for (mode, order) in [("sorted", [1, 2, 0]), ("objects", [0, 1, 2])] {
            let settings = FlagSettings::from_profile(&profile("inclusive", "inclusive", mode));
            let mut flags = ZoneFlags::new(&gpu, &zone);
            flags
                .prepare(
                    &gpu,
                    camera(4.8),
                    Duration::from_secs(1),
                    settings,
                    |_| unreachable!(),
                )
                .unwrap();
            assert_eq!(flags.drawable_indices().count(), 0);
            let mut requested = Vec::new();
            flags
                .prepare(&gpu, scene.camera, Duration::ZERO, settings, |id| {
                    requested.push(id.to_owned());
                    None
                })
                .unwrap();
            assert_eq!(requested, ["cloth/unused.ktx2", "cloth/far.ktx2"]);
            assert_eq!(flags.drawable_indices().collect::<Vec<_>>(), [0, 1, 2]);
            flags.emblems_mut().set(slot, Emblem::Hidden);
            flags
                .prepare(&gpu, scene.camera, Duration::from_millis(500), settings, |_| None)
                .unwrap();
            assert_eq!(flags.drawable_indices().collect::<Vec<_>>(), [1, 2]);
            flags
                .emblems_mut()
                .set(slot, Emblem::Texture("cloth/emblem.ktx2".to_owned()));
            flags
                .prepare(&gpu, scene.camera, elapsed, settings, |id| {
                    Some(match id {
                        "cloth/emblem.ktx2" => near_view.clone(),
                        "cloth/far.ktx2" => far_view.clone(),
                        _ => unreachable!(),
                    })
                })
                .unwrap();
            assert_eq!(flags.drawable_indices().collect::<Vec<_>>(), [0, 1, 2]);

            let mut frame = renderer.begin_frame(scene, DEFAULTS, PassSettings::default());
            // Submit the flags before the opaque backdrop to verify ordering by pass.
            flags.submit(&mut frame).unwrap();
            frame
                .submit(Draw {
                    vertices: buffer.slice(..),
                    range: DrawRange::Vertices(0..6),
                    material: &backdrop,
                    textures: &MaterialViews::default(),
                    model: Mat4::IDENTITY,
                    sort_position: Vec3::new(0.0, 0.0, -7.0),
                    lights: &[],
                    kind: DrawKind::Shape,
                })
                .unwrap();
            let actual = present(&target, &mut output, frame, |_, _| {});
            let mut reference = cpu::Surface::new(
                SIZE.width,
                SIZE.height,
                ColourPipeline::Linear,
                cpu::authored_rgba(CLEAR.to_array(), ColourPipeline::Linear).into(),
            )
            .unwrap();
            for triangle in QUAD {
                reference.triangle(
                    triangle
                        .map(|i| cpu::vertex(backdrop_vertices[i], Mat4::IDENTITY, &backdrop, scene, &[])),
                    cpu::TriangleMaterial {
                        material: &backdrop,
                        defaults: &DEFAULTS,
                        first: None,
                        second: None,
                        fog: scene.fog,
                    },
                );
            }
            for index in order {
                let (wave_time, image): (_, Option<&[RgbaImage]>) = match index {
                    0 => (elapsed, Some(&near)),
                    1 => (elapsed + Duration::from_millis(500), Some(&far)),
                    _ => (elapsed, None),
                };
                reference_flag(&mut reference, scene, &zone.flags[index], wave_time, image);
            }
            let expected = reference.image();
            assert_matches(&format!("t_wrn_06_flags_{mode}"), &expected, &actual).unwrap();
            references.push(expected);
        }

        // Reversing the two overlapping cloth draws changes a substantial patch of the frame.
        let changed = references[0]
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(references[1].rgba.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 8))
            .count();
        assert!(changed > 100, "{changed} pixels actually test ordering");
    });
}

fn environment_state() -> Environment {
    let settings = Settings::default();
    let bytes = include_bytes!("../../cs-world/tests/environment/fixture.csenv");
    let asset = environment::parse("fixture.csenv", bytes, settings.clock.day_length).unwrap();
    Environment::load(
        asset,
        settings,
        0.0,
        ZoneHolds::default(),
        None,
        EnvironmentCamera {
            eye: [0.0; 3],
            look_at: [0.0, 0.0, -1.0],
            player: None,
        },
        &mut PresentationRandom::new(0),
    )
    .unwrap()
}

#[test] // ENV-050 and ZON-070
fn scene_lights_preserve_environment_order_and_zone_slot_holes() {
    let env = environment_state();
    let frame = env.frame(40.0);
    let point = |x, diffuse| zone::Light {
        position: [x, 1.0, -2.5],
        diffuse,
        specular: [0.2, 0.3, 0.4, 1.0],
        ambient: [0.1, 0.2, 0.3, 1.0],
        range: 5.0,
        attenuation: [1.0, 0.25, 0.0],
    };
    let zone = [
        point(-6.0, [0.8, 0.1, 0.2, 1.0]),
        point(2.0, [0.2, 0.7, 0.3, 1.0]),
    ];
    let mut slots = LightSlots::new(&zone, 2, 10.0);
    let lights = SceneLighting::new(&frame, &mut slots, Vec3::ZERO);
    assert_eq!(lights.ambient, [17.0 / 255.0, 34.0 / 255.0, 51.0 / 255.0]);
    assert!(matches!(
        lights.fog.mode,
        FogMode::Linear {
            start: 10.0,
            end: 40.0
        }
    ));
    assert!(matches!(lights.lights[0].kind, LightKind::Directional { .. }));
    assert_eq!(
        lights.lights[0].diffuse,
        [32.0 / 255.0, 64.0 / 255.0, 96.0 / 255.0]
    );
    assert!(
        matches!(lights.lights[1].kind, LightKind::Directional { direction } if direction == Vec3::new(0.0, -0.6, 0.8))
    );
    assert!(matches!(lights.lights[2].kind, LightKind::Point { .. }));
    assert!(lights.lights[..3].iter().all(|light| light.specular == [0.0; 3]));
    assert_eq!(lights.lights[3].diffuse, [0.8, 0.1, 0.2]);

    let moved = SceneLighting::new(&frame, &mut slots, Vec3::new(5.0, 0.0, 0.0));
    assert_eq!(slots.indices(), [None, Some(1)]);
    assert_eq!(moved.lights[3].diffuse, [0.0; 3]);
    let retained = moved.lights[4];
    assert!(
        matches!(retained.kind, LightKind::Point { position, range: 5.0, attenuation: [1.0, 0.25, 0.0] }
        if position == Vec3::new(2.0, 1.0, -2.5))
    );
    assert_eq!(retained.diffuse, [0.2, 0.7, 0.3]);
    assert_eq!(retained.ambient, [0.1, 0.2, 0.3]);
    assert_eq!(retained.specular, [0.2, 0.3, 0.4]);
}

#[test] // WRN-057, ZON-081
fn t_zon_081_birds_ignore_root_motion_and_align_their_noses_with_velocity() {
    common::gpu_test(
        "t_zon_081_birds_ignore_root_motion_and_align_their_noses_with_velocity",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let assets = shape_resources(&gpu, ShapeFixture::Bird);
            let mut zone = zone();
            zone.birds.push(Bird {
                shape: SHAPE.to_owned(),
                pivot: [-0.5, -0.3, -2.4],
                radius: 0.8,
                radius_y: 0.55,
                speed: 1.0,
                heading_offset: 0.0,
            });
            let rate_values = [0.34_f64, 0.67, 0.8, 0.36];
            let rates = BirdRates::new(rate_values.map(|value| [value, value, 1.0])).unwrap();
            let mut birds = ZoneBirds::new(&zone, rates, || 0, |_| Some(&assets)).unwrap();
            let camera = camera(16.0);
            let elapsed = Duration::from_millis(400);
            let settings = ShapeRenderSettings {
                vertical_fov: FRAC_PI_2,
                ..ShapeRenderSettings::default()
            };
            birds
                .prepare(&gpu, camera, elapsed, settings, &mut sway())
                .unwrap();

            let dt = elapsed.as_secs_f64();
            let bird = &zone.birds[0];
            let radius = f64::from(bird.radius);
            let omega = f64::from(bird.speed) / radius;
            let (sin, cos) = (dt * omega).sin_cos();
            let [sx, sz, ..] = rate_values;
            let [x, z, y1, y2] = rate_values.map(|s| s * dt);
            let position = DVec3::from_array(bird.pivot.map(f64::from))
                + DVec3::new(
                    radius * x.sin() * cos,
                    f64::from(bird.radius_y) * (y1.sin() + y2.cos()) * 0.5,
                    radius * z.sin() * sin,
                );
            let dx = sx * x.cos() * cos - omega * x.sin() * sin;
            let dz = sz * z.cos() * sin + omega * z.sin() * cos;
            let heading = dx.atan2(dz);
            let matrix = DMat4::from_translation(position) * DMat4::from_rotation_y(heading);
            assert!(matrix.abs_diff_eq(birds.world_matrices().next().unwrap(), 1e-12));
            assert!(
                matrix
                    .transform_vector3(DVec3::Z)
                    .abs_diff_eq(DVec3::new(dx, 0.0, dz).normalize(), 1e-12)
            );

            let env = environment_state();
            let mut slots = LightSlots::new(&[], 0, 100.0);
            let lights = SceneLighting::new(&env.frame(f64::from(camera.far)), &mut slots, camera.eye);
            let lighting = LightingSettings::default();
            let scene = Scene {
                camera,
                ambient: lights.ambient,
                fog: Some(lights.fog),
                lighting,
            };
            let (mut renderer, target, mut output) = targets(&gpu);
            let mut frame =
                lights.begin_frame(&mut renderer, camera, lighting, DEFAULTS, PassSettings::default());
            birds.submit(&mut frame).unwrap();
            let actual = present(&target, &mut output, frame, |_, _| {});
            let material = Material::default();
            let model = matrix.as_mat4() * Mat4::from_scale(Vec3::new(1.5, 1.0, 1.0));
            let mut triangles = Vec::new();
            birds.for_each_triangle(|triangle| triangles.push(triangle));
            assert_eq!(triangles.len(), 1);
            for (actual, vertex) in triangles[0].into_iter().zip(POSITIONS) {
                assert!(actual.abs_diff_eq(model.transform_point3(vertex.into()), 1e-5));
            }
            let verts = POSITIONS.map(|position| {
                cpu::vertex(
                    Vertex {
                        position,
                        normal: Vec3::Z.to_array(),
                        ..Vertex::default()
                    },
                    model,
                    &cpu::authored_material(material.clone(), ColourPipeline::Linear),
                    cpu::authored_scene(scene, ColourPipeline::Linear),
                    &lights
                        .lights
                        .iter()
                        .map(|&light| cpu::authored_light(light, ColourPipeline::Linear))
                        .collect::<Vec<_>>(),
                )
            });
            let mut surface = cpu::Surface::new(
                SIZE.width,
                SIZE.height,
                ColourPipeline::Linear,
                cpu::authored_rgba(CLEAR.to_array(), ColourPipeline::Linear).into(),
            )
            .unwrap();
            surface.triangle(
                verts,
                cpu::TriangleMaterial {
                    material: &material,
                    defaults: &DEFAULTS,
                    first: None,
                    second: None,
                    fog: scene.fog,
                },
            );
            let expected = surface.image();
            assert_matches("bird_flight_shape", &expected, &actual).unwrap();
            // A missing draw can fall inside the whole-image percentage on thin triangles.
            let clear = cpu::display_pixel(
                cpu::authored_rgba(CLEAR.to_array(), ColourPipeline::Linear).into(),
                ColourPipeline::Linear,
            );
            let covered = expected
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .zip(actual.rgba.as_chunks::<4>().0.iter())
                .filter(|(a, b)| **a != clear && a.iter().zip(*b).all(|(a, b)| a.abs_diff(*b) <= 4))
                .count();
            assert!(covered > 50, "{covered} matching bird pixels");
        },
    );
}

#[test] // WRN-052
fn zone_debug_views_render_collision_cells_and_areas() {
    common::gpu_test("zone_debug_views_render_collision_cells_and_areas", || {
        let gpu = GpuDevice::headless().unwrap();
        let mut zone = zone();
        zone.grid.cell_types[5] = CellType::NoCamera;
        zone.faces.push(zone::Face {
            wall: true,
            arrival: false,
            vertices: [[-0.7, 0.1, -3.0], [0.7, 0.1, -3.0], [0.0, 0.7, -3.0]],
        });
        zone.areas.push(Area {
            shape: AreaShape::Circle {
                center: [-0.8, -3.0],
                radius: 0.7,
            },
            action: AreaAction::None,
            code: 0,
            colour: 0,
            timing: [0.0; 3],
            keep_effect: false,
            text: String::new(),
        });
        let options = RenderOptions {
            color_pipeline: ColourPipeline::Linear,
            ..RenderOptions::default()
        };
        let debug = ZoneDebugRenderer::new(&gpu, options).unwrap();
        let geometry = ZoneDebugGeometry::new(
            &gpu,
            &zone,
            DebugViews {
                collision: true,
                cells: true,
                areas: true,
            },
            |_, _| -1.0,
        );
        let (mut renderer, target, mut output) = targets(&gpu);
        let camera = camera(16.0);
        let frame = renderer.begin_frame(scene(camera), DEFAULTS, PassSettings::default());
        let image = present(&target, &mut output, frame, |stage, pass| {
            if stage == ScenePass::WorldUi {
                debug.record(&gpu, pass, camera, &geometry);
            }
        });
        for colour in [[1.0, 0.35, 0.2], [0.2, 0.6, 1.0], [1.0, 0.85, 0.1]] {
            let [r, g, b] = colour;
            let expected = cpu::display_pixel(Vec4::new(r, g, b, 1.0), ColourPipeline::Linear);
            assert!(
                image
                    .rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|pixel| pixel.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 2)),
                "missing overlay colour {colour:?}"
            );
        }
    });
}

#[test]
fn t_hud_06_marker_renders_synthetic_ring_on_gpu() {
    use cs_profile::engine::hud::{MarkerClass, RingGround};
    use cs_render::hud::marker::{Marker, Placement};

    common::gpu_test("t_hud_06_marker_renders_synthetic_ring_on_gpu", || {
        let gpu = GpuDevice::headless().unwrap();
        let mut builder = GlbBuilder::new();
        let positions = builder
            .add_accessor(
                AccessorSpec::new(
                    AccessorData::F32(vec![
                        -1.0, 0.0, -1.0, -1.0, 0.0, 1.0, 1.0, 0.0, 1.0, 1.0, 0.0, -1.0,
                    ]),
                    ElementType::Vec3,
                )
                .vertex()
                .bounds(),
            )
            .unwrap();
        let indices = builder
            .add_accessor(
                AccessorSpec::new(AccessorData::U16(vec![0, 1, 2, 0, 2, 3]), ElementType::Scalar).index(),
            )
            .unwrap();
        let mut primitive = Primitive::default();
        primitive.attributes.insert("POSITION".into(), positions);
        primitive.indices = Some(indices);
        primitive.material = Some(0);
        let mut material = cs_formats::gltf::Material::default();
        let mut surface = Material::default();
        surface.two_sided = true;
        material.extensions.insert(CS_MATERIAL.into(), surface.to_json());
        let mut mesh = Mesh::default();
        mesh.primitives.push(primitive);
        let mut root = Node::default();
        root.children.push(1);
        root.extensions.insert(
            CS_SHAPE.into(),
            ShapeRoot {
                collision: None,
                climb: None,
            }
            .to_json(),
        );
        let mut part = Node::default();
        part.mesh = Some(0);
        let mut scene_doc = GltfScene::default();
        scene_doc.nodes.push(0);
        let doc = builder.document_mut();
        doc.meshes.push(mesh);
        doc.materials.push(material);
        doc.nodes.extend([root, part]);
        doc.scenes.push(scene_doc);
        doc.scene = Some(0);
        builder.require_extension(CS_MATERIAL);
        let bytes = shape::finish_glb(builder).unwrap();
        let shape = ShapeAsset::from_slice(&bytes).unwrap();
        let mut meshes = MeshCache::new(gpu.clone(), MeshCacheConfig::default(), move |_| {
            Ok::<_, Infallible>(bytes.clone())
        })
        .unwrap();
        let mesh = meshes.load("mesh/target-ring.glb".parse().unwrap());
        meshes.finish(&mesh, Duration::from_secs(30)).unwrap();
        let mut textures = TextureCache::new(gpu.clone(), TextureCacheConfig::default(), |_| {
            Ok::<_, Infallible>(Vec::new())
        })
        .unwrap();
        let marker = Marker::new(shape, mesh, &mut textures).unwrap();
        let center = Vec3::new(0.0, 0.0, -3.0);
        let eye = Vec3::new(0.0, 3.0, -0.5);
        let camera = Camera::perspective(eye, center, Vec3::Y, FRAC_PI_2, 1.0, 0.1, 50.0).unwrap();
        let (mut renderer, target, mut output) = targets(&gpu);
        let mut draw = |mode| {
            let placement = Placement::character(
                center,
                0.5,
                2.0,
                MarkerClass {
                    width: 2.0,
                    height: 1.5,
                    lift: 0.1,
                    ring_ground: mode,
                },
            );
            let prepared = marker
                .prepare(&gpu, placement, 0, Duration::ZERO, eye, |point| {
                    Some(point.x * 0.3)
                })
                .unwrap();
            let mut frame = renderer.begin_frame(scene(camera), DEFAULTS, PassSettings::default());
            prepared.submit(&mut frame).unwrap();
            present(&target, &mut output, frame, |_, _| {})
        };
        let slope = draw(RingGround::Vertex);
        let flat = draw(RingGround::Centre);
        let clear = present(
            &target,
            &mut output,
            renderer.begin_frame(scene(camera), DEFAULTS, PassSettings::default()),
            |_, _| {},
        );
        assert_ne!(slope.rgba, clear.rgba, "the target ring should draw");
        assert_ne!(
            slope.rgba, flat.rgba,
            "world-space vertex heights should change the silhouette"
        );
    });
}
