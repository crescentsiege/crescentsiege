#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

mod common;

use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use cs_formats::gltf::json::{Object, Value};
use cs_formats::gltf::meshopt::{MeshoptFilter, MeshoptMode};
use cs_formats::gltf::{
    AccessorData, AccessorSpec, CS_MATERIAL, CS_PROGRESSIVE_MESH, ElementType, GlbBuilder, Mesh, Node,
    Primitive, Scene, write_glb,
};
use cs_formats::mesh::{
    CS_NORMAL_SCALE, Indices, LodEntry, MeshAsset, ProgressiveState, Step, Target, lod_to_words,
    steps_to_words,
};
use cs_platform::window::PixelSize;
use cs_profile::{EngineTables, MemorySource, Profile, ProfileSchema};
use cs_render::resources::AssetId;
use cs_render::testing::{Tolerance, assert_matches_with_tolerance};
use cs_render::wgpu;
use cs_render::{
    Color, GpuDevice, MeshCache, MeshCacheConfig, MeshDebugDraw, MeshDraw, MeshHandle, MeshLoadError,
    MeshLoadState, MeshProfileSettings, MeshVertexLayout, OffscreenTarget, ProgressiveInstance, RgbaImage,
};

const TRIANGLE: [f32; 9] = [5.0, 4.0, 0.0, 5.0, 22.25, 0.0, 23.25, 4.0, 0.0];

fn id(name: &str) -> AssetId {
    format!("mesh/{name}.glb").parse().unwrap()
}

fn cache_for(gpu: &GpuDevice, bytes: Vec<u8>, budget: usize) -> MeshCache {
    MeshCache::new(
        gpu.clone(),
        MeshCacheConfig {
            upload_budget: budget,
        },
        move |_| Ok::<_, Infallible>(bytes.clone()),
    )
    .unwrap()
}

const LOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// Sleeps until the mesh worker has a result or an upload is in progress, without spinning.
fn wait_for_worker(cache: &mut MeshCache, deadline: Instant) {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let progress = cache
        .wait_for_worker(remaining)
        .unwrap_or_else(|error| panic!("mesh load timed out: {error}"));
    assert!(
        progress,
        "a mesh is still loading but the cache has no pending work"
    );
}

fn finish(cache: &mut MeshCache, handle: &MeshHandle) -> (usize, usize) {
    let deadline = Instant::now() + LOAD_TIMEOUT;
    let mut total = 0;
    let mut frames = 0;
    while handle.state() == MeshLoadState::Loading {
        assert!(Instant::now() < deadline, "mesh upload timed out");
        let written = cache.upload_frame().unwrap();
        assert!(written <= cache.config().upload_budget);
        total += written;
        if written > 0 {
            frames += 1;
        } else if handle.state() == MeshLoadState::Loading {
            wait_for_worker(cache, deadline);
        }
    }
    assert_eq!(handle.state(), MeshLoadState::Ready, "{:?}", handle.error());
    (total, frames)
}

fn read_buffer(gpu: &GpuDevice, buffer: &wgpu::Buffer) -> Vec<u8> {
    let device = gpu.device();
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("mesh test readback"),
        size: buffer.size(),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_buffer_to_buffer(buffer, 0, &readback, 0, buffer.size());
    let submission = gpu.queue().submit([encoder.finish()]);
    let slice = readback.slice(..);
    let (send, receive) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| send.send(result).unwrap());
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(Duration::from_secs(20)),
        })
        .unwrap();
    receive.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
    slice.get_mapped_range().unwrap().to_vec()
}

fn vertex(
    builder: &mut GlbBuilder,
    data: AccessorData,
    element: ElementType,
    normalized: bool,
    bounds: bool,
    compressed: bool,
) -> u32 {
    let mut spec = AccessorSpec::new(data, element).vertex();
    if normalized {
        spec = spec.normalized();
    }
    if bounds {
        spec = spec.bounds();
    }
    if compressed {
        spec = spec.meshopt(MeshoptMode::Attributes, MeshoptFilter::None);
    }
    builder.add_accessor(spec).unwrap()
}

fn indices(builder: &mut GlbBuilder, values: &[u32], wide: bool, compressed: bool) -> u32 {
    let data = if wide {
        AccessorData::U32(values.to_vec())
    } else {
        AccessorData::U16(values.iter().map(|&value| value as u16).collect())
    };
    let mut spec = AccessorSpec::new(data, ElementType::Scalar).index();
    if compressed {
        spec = spec.meshopt(MeshoptMode::Indices, MeshoptFilter::None);
    }
    builder.add_accessor(spec).unwrap()
}

fn add_mesh(builder: &mut GlbBuilder, primitives: Vec<Primitive>) {
    let doc = builder.document_mut();
    let mesh_index = doc.meshes.len() as u32;
    let node_index = doc.nodes.len() as u32;
    let mut mesh = Mesh::default();
    mesh.primitives = primitives;
    doc.meshes.push(mesh);
    let mut node = Node::default();
    node.mesh = Some(mesh_index);
    doc.nodes.push(node);
    if let Some(scene) = doc.scenes.first_mut() {
        scene.nodes.push(node_index);
    } else {
        let mut scene = Scene::default();
        scene.nodes.push(node_index);
        doc.scenes.push(scene);
    }
}

fn static_glb(quantized: bool, compressed: bool) -> Vec<u8> {
    let mut b = GlbBuilder::new();
    let floats = |values: &[f32]| AccessorData::F32(values.to_vec());
    let (positions, normals, uv0, uv1) = if quantized {
        (
            AccessorData::I16(TRIANGLE.iter().map(|x| (x * 4.0) as i16).collect()),
            AccessorData::I8(vec![0, 0, 127, 0, -128, 0, 127, 0, 0]),
            AccessorData::U16(vec![0, 0, 23_000, 65_535, 65_535, 15_000]),
            AccessorData::I8(vec![0, 1, 2, -3, 4, 5]),
        )
    } else {
        (
            floats(&TRIANGLE),
            floats(&[0.0, 0.0, 1.0, 0.0, -1.0, 0.0, 1.0, 0.0, 0.0]),
            floats(&[0.0, 0.0, 0.3, 1.0, 1.0, 0.2]),
            floats(&[0.0, 1.0, 2.0, -3.0, 4.0, 5.0]),
        )
    };
    let mut full = Primitive::default();
    for (name, data, element, normalized, bounds) in [
        ("POSITION", positions, ElementType::Vec3, false, true),
        ("NORMAL", normals, ElementType::Vec3, quantized, false),
        (
            CS_NORMAL_SCALE,
            floats(&[0.5, 1.0, 2.0]),
            ElementType::Scalar,
            false,
            false,
        ),
        ("TEXCOORD_0", uv0, ElementType::Vec2, quantized, false),
        ("TEXCOORD_1", uv1, ElementType::Vec2, false, false),
        (
            "COLOR_0",
            AccessorData::U8(vec![1, 2, 3, 4, 5, 6, 7, 127, 255]),
            ElementType::Vec3,
            true,
            false,
        ),
        (
            "JOINTS_0",
            AccessorData::U16(vec![512, 3, 5, 11, 1, 2, 3, 4, 3, 5, 7, 9]),
            ElementType::Vec4,
            false,
            false,
        ),
        (
            "WEIGHTS_0",
            AccessorData::U8(vec![10, 15, 20, 210, 0, 0, 255, 0, 64, 64, 64, 63]),
            ElementType::Vec4,
            true,
            false,
        ),
    ] {
        full.attributes.insert(
            name.into(),
            vertex(&mut b, data, element, normalized, bounds, compressed),
        );
    }
    full.material = Some(0);
    let mut material = cs_formats::gltf::Material::default();
    material
        .extensions
        .insert(CS_MATERIAL.into(), Value::Object(Object::new()));
    b.document_mut().materials.push(material);
    let mut wide = full.clone();
    full.indices = Some(indices(&mut b, &[0, 1, 2], false, compressed));
    wide.indices = Some(indices(&mut b, &[2, 0, 1], true, compressed));
    let mut plain = Primitive::default();
    plain
        .attributes
        .insert("POSITION".into(), full.attributes["POSITION"]);
    add_mesh(&mut b, vec![full, wide]);
    add_mesh(&mut b, vec![plain]);
    b.finish().unwrap()
}

fn assert_indices(gpu: &GpuDevice, draw: &MeshDraw<'_>, expected: &[u32], format: wgpu::IndexFormat) {
    let index = draw.indices.as_ref().unwrap();
    assert_eq!(index.format, format);
    let expected_bytes: Vec<_> = match format {
        wgpu::IndexFormat::Uint16 => expected.iter().flat_map(|&v| (v as u16).to_le_bytes()).collect(),
        wgpu::IndexFormat::Uint32 => expected.iter().flat_map(|&v| v.to_le_bytes()).collect(),
    };
    let mut padded = expected_bytes;
    padded.resize(padded.len().next_multiple_of(4), 0);
    assert_eq!(read_buffer(gpu, index.buffer), padded);
}

#[test]
fn t_mesh_01_gpu_accessors_match_in_all_storage_modes() {
    common::gpu_test("t_mesh_01_gpu_accessors_match_in_all_storage_modes", || {
        let gpu = GpuDevice::headless().unwrap();
        let layout = MeshVertexLayout::LAYOUT;
        assert_eq!(layout.array_stride, 84);
        assert_eq!(
            layout.attributes.iter().map(|a| a.offset).collect::<Vec<_>>(),
            [0, 12, 24, 28, 36, 44, 60, 68],
        );
        for (quantized, compressed) in [(false, false), (true, false), (false, true), (true, true)] {
            let bytes = static_glb(quantized, compressed);
            let decoded = MeshAsset::from_slice(&bytes).unwrap();
            let mut cache = cache_for(&gpu, bytes, 65);
            let handle = cache.load(id("all-attributes"));
            finish(&mut cache, &handle);
            let loaded = handle.asset().unwrap();
            assert_eq!(&loaded.document, decoded.gltf().document());
            assert_eq!(loaded.materials, decoded.materials());
            for (mesh, cpu_mesh) in loaded.meshes.iter().zip(decoded.meshes()) {
                assert_eq!(mesh.bounds, cpu_mesh.bounds);
                for (primitive, cpu) in mesh.primitives.iter().zip(&cpu_mesh.primitives) {
                    assert_eq!(primitive.bounds, cpu.bounds);
                    assert_eq!(primitive.material, cpu.material);
                    let draw = primitive.draw();
                    let vertices = read_buffer(&gpu, draw.vertex_buffer);
                    assert_eq!(vertices.len(), cpu.positions.len() * 84);
                    assert_eq!(draw.vertices, 0..3);
                    for (i, row) in vertices.as_chunks::<84>().0.iter().enumerate() {
                        let f32s = |range: std::ops::Range<usize>| {
                            row[range]
                                .as_chunks::<4>()
                                .0
                                .iter()
                                .copied()
                                .map(f32::from_le_bytes)
                                .collect::<Vec<_>>()
                        };
                        let joints = row[60..68]
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .copied()
                            .map(u16::from_le_bytes)
                            .collect::<Vec<_>>();
                        assert_eq!(f32s(0..12), cpu.positions[i]);
                        if let Some(normals) = &cpu.normals {
                            assert_eq!(f32s(12..24), normals[i]);
                            assert_eq!(f32s(24..28), [cpu.normal_scales.as_ref().unwrap()[i]]);
                            assert_eq!(f32s(28..36), cpu.uv0.as_ref().unwrap()[i]);
                            assert_eq!(f32s(36..44), cpu.uv1.as_ref().unwrap()[i]);
                            assert_eq!(f32s(44..60), cpu.colors.as_ref().unwrap()[i]);
                            assert_eq!(joints, cpu.joints.as_ref().unwrap()[i]);
                            assert_eq!(f32s(68..84), cpu.weights.as_ref().unwrap()[i]);
                        } else {
                            assert_eq!(f32s(12..44), [0., 0., 1., 1., 0., 0., 0., 0.]);
                            assert_eq!(f32s(44..60), [1.; 4]);
                            assert_eq!(joints, [0; 4]);
                            assert_eq!(f32s(68..84), [0.; 4]);
                        }
                    }
                    match &cpu.indices {
                        Indices::None => assert!(draw.indices.is_none()),
                        Indices::U16(_) => {
                            assert_eq!(draw.indices.as_ref().unwrap().range, 0..3);
                            assert_indices(&gpu, &draw, &cpu.indices.to_u32(), wgpu::IndexFormat::Uint16);
                        }
                        Indices::U32(_) => {
                            assert_eq!(draw.indices.as_ref().unwrap().range, 0..3);
                            assert_indices(&gpu, &draw, &cpu.indices.to_u32(), wgpu::IndexFormat::Uint32);
                        }
                    }
                }
            }
        }
    });
}

const STORED: [u32; 15] = [0, 1, 2, 0, 2, 2, 2, 1, 1, 3, 2, 0, 5, 5, 5];

fn step(
    positions_start: u32,
    positions_count: u32,
    collapse_target: u32,
    vertices_added: i32,
    must_continue: bool,
) -> Step {
    Step {
        indices_added: 3,
        vertices_added,
        positions_start,
        positions_count,
        collapse_target,
        must_continue,
    }
}

fn progressive_glb(wide: bool, with_lod: bool) -> Vec<u8> {
    let mut b = GlbBuilder::new();
    let positions = (0..8).flat_map(|i| [i as f32, (i * i) as f32, 0.0]).collect();
    let position = vertex(
        &mut b,
        AccessorData::F32(positions),
        ElementType::Vec3,
        false,
        true,
        true,
    );
    let index = indices(&mut b, &STORED, wide, true);
    let mut record = |words| {
        b.add_accessor(
            AccessorSpec::new(AccessorData::U32(words), ElementType::Scalar)
                .meshopt(MeshoptMode::Attributes, MeshoptFilter::None),
        )
        .unwrap()
    };
    let steps = record(steps_to_words(&[
        step(0, 1, 2, 1, false),
        step(1, 1, 1, 1, true),
        step(2, 3, 2, 1, false),
        step(5, 2, 5, 2, false),
    ]));
    // Nonmonotonic positions, a repeated rewrite, and an odd final index.
    let slots = record(vec![5, 8, 10, 4, 10, 13, 14]);
    let lod = with_lod.then(|| {
        record(lod_to_words(&[
            LodEntry {
                distance_value: 10.0,
                vertex_count: 8,
            },
            LodEntry {
                distance_value: 20.0,
                vertex_count: 4,
            },
            LodEntry {
                distance_value: 40.0,
                vertex_count: 3,
            },
        ]))
    });
    let mut ext = Object::new();
    for (key, value) in [
        ("min_vertices", 3),
        ("min_indices", 3),
        ("steps", steps),
        ("positions", slots),
    ] {
        ext.insert(key.into(), Value::uint(u64::from(value)));
    }
    if let Some(lod) = lod {
        ext.insert("lod".into(), Value::uint(u64::from(lod)));
    }
    let mut p = Primitive::default();
    p.attributes.insert("POSITION".into(), position);
    p.indices = Some(index);
    p.extensions
        .insert(CS_PROGRESSIVE_MESH.into(), Value::Object(ext));
    add_mesh(&mut b, vec![p]);
    b.require_extension(CS_PROGRESSIVE_MESH);
    b.finish().unwrap()
}

fn assert_progressive(
    gpu: &GpuDevice,
    instance: &ProgressiveInstance,
    cpu: &ProgressiveState,
    format: wgpu::IndexFormat,
) {
    assert_eq!(instance.state(), cpu);
    let draw = instance.draw().unwrap();
    assert_eq!(draw.vertices, 0..cpu.vertex_count());
    assert_eq!(draw.indices.as_ref().unwrap().range, 0..cpu.index_count());
    assert_indices(gpu, &draw, cpu.indices(), format);
}

fn changed_bytes(before: &[u32], after: &[u32], format: wgpu::IndexFormat) -> usize {
    let indices_per_word = if format == wgpu::IndexFormat::Uint16 { 2 } else { 1 };
    before
        .chunks(indices_per_word)
        .zip(after.chunks(indices_per_word))
        .filter(|(a, b)| a != b)
        .count()
        * 4
}

#[test]
fn t_mesh_02_gpu_refines_coarsens_and_keeps_instances_independent() {
    common::gpu_test(
        "t_mesh_02_gpu_refines_coarsens_and_keeps_instances_independent",
        || {
            let gpu = GpuDevice::headless().unwrap();
            for (wide, format) in [
                (false, wgpu::IndexFormat::Uint16),
                (true, wgpu::IndexFormat::Uint32),
            ] {
                let mut cache = cache_for(&gpu, progressive_glb(wide, true), 128);
                let id = id("progressive");
                let handle = cache.load(id.clone());
                finish(&mut cache, &handle);
                let mesh = &handle.asset().unwrap().meshes[0];
                let p = &mesh.primitives[0];
                let source = p.progressive_mesh().unwrap();
                assert_eq!(mesh.bounds.min, [0., 0., 0.]);
                assert_eq!(p.bounds.max, [7., 49., 0.]);
                assert_eq!(p.bounds.radius(), 2450.0_f32.sqrt() * 0.5);
                let mut cpu = source.lowest();
                let untouched = ProgressiveInstance::new(&handle, 0, 0).unwrap();
                let mut moving = ProgressiveInstance::new(&handle, 0, 0).unwrap();
                let a = untouched.draw().unwrap();
                let b = moving.draw().unwrap();
                assert_eq!(a.vertex_buffer, b.vertex_buffer);
                assert_eq!(b.vertex_buffer, p.draw().vertex_buffer);
                assert_ne!(a.indices.unwrap().buffer, b.indices.unwrap().buffer);
                assert_progressive(&gpu, &moving, &cpu, format);
                for (target, expected) in [
                    (4, (5, 9, 2)),
                    (4, (5, 9, 2)),
                    (5, (5, 9, 2)),
                    (7, (6, 12, 3)),
                    (100, (8, 15, 4)),
                    (4, (5, 9, 2)),
                    (3, (3, 3, 0)),
                    (-5, (3, 3, 0)),
                ] {
                    let before = cpu.indices().to_vec();
                    cpu.go_to(source, target);
                    moving.set_target(target);
                    assert_eq!(
                        moving.update(gpu.queue()),
                        changed_bytes(&before, cpu.indices(), format)
                    );
                    assert_eq!((cpu.vertex_count(), cpu.index_count(), cpu.cursor()), expected);
                    assert_progressive(&gpu, &moving, &cpu, format);
                }
                assert_eq!(cpu.indices(), STORED);
                // A full transition can also share the upload budget, with bindings exposed once complete.
                cpu.apply(source, Target::Everything);
                moving.set_target(8);
                assert_eq!(moving.update_budgeted(gpu.queue(), 3), 0);
                assert!(moving.draw().is_some());
                let mut bytes = 0;
                loop {
                    let written = moving.update_budgeted(gpu.queue(), 5);
                    assert_eq!(written, 4);
                    bytes += written;
                    if moving.draw().is_some() {
                        break;
                    }
                    assert!(bytes < 32);
                }
                assert_eq!(bytes, changed_bytes(&STORED, cpu.indices(), format));
                assert_progressive(&gpu, &moving, &cpu, format);
                assert_progressive(&gpu, &untouched, &source.lowest(), format);
                assert_indices(&gpu, &p.draw(), &STORED, format);
                drop(handle);
                assert!(cache.is_cached(&id));
                drop(moving);
                drop(untouched);
                assert!(!cache.is_cached(&id));
            }
        },
    );
}

#[test]
fn mesh_014_distance_matches_pure_target_across_lod_table_and_edges() {
    common::gpu_test(
        "mesh_014_distance_matches_pure_target_across_lod_table_and_edges",
        || {
            let gpu = GpuDevice::headless().unwrap();
            for with_lod in [true, false] {
                let format = wgpu::IndexFormat::Uint32;
                let mut cache = cache_for(&gpu, progressive_glb(true, with_lod), 1024);
                let handle = cache.load(id("distance"));
                finish(&mut cache, &handle);
                let source = handle.asset().unwrap().meshes[0].primitives[0]
                    .progressive_mesh()
                    .unwrap();
                let mut instance = ProgressiveInstance::new(&handle, 0, 0).unwrap();
                let mut cpu = source.lowest();
                for (distance, expected) in [
                    (f32::NEG_INFINITY, Target::Count(8)),
                    (10.0_f32.next_down(), Target::Count(8)),
                    (10.0, Target::Count(8)),
                    (15.0, Target::Count(6)),
                    (17.5, Target::Count(5)),
                    // The scaled difference truncates toward zero before it is added (MESH-014, 51a §4.3).
                    (19.0, Target::Count(5)),
                    (20.0, Target::Count(4)),
                    (30.0, Target::Count(4)),
                    (15.0, Target::Count(6)),
                    (40.0, Target::Unchanged),
                    (f32::NAN, Target::Unchanged),
                    (40.0_f32.next_up(), Target::Count(3)),
                    (f32::INFINITY, Target::Count(3)),
                ] {
                    let expected = if with_lod { expected } else { Target::Everything };
                    assert_eq!(instance.set_distance(distance), expected);
                    assert_eq!(source.target(distance), expected);
                    cpu.set_detail(source, distance);
                    instance.update(gpu.queue());
                    assert_progressive(&gpu, &instance, &cpu, format);
                }
            }
        },
    );
}

#[test]
fn mesh_015_profile_threshold_suppresses_opaque_draw_at_equality() {
    common::gpu_test(
        "mesh_015_profile_threshold_suppresses_opaque_draw_at_equality",
        || {
            let schema = ProfileSchema::from_registrars(&[
                cs_render::settings::register_profile,
                cs_render::mesh::register_profile,
            ])
            .unwrap();
            let tables = EngineTables::new();
            let defaults = Profile::defaults(&schema, &tables);
            let neutral = MeshProfileSettings::from_profile(&defaults);
            assert_eq!(neutral, MeshProfileSettings::default());
            assert_eq!(neutral.min_opaque_indices, 0);
            let source = MemorySource::new()
                .with(
                    "profile/profile.toml",
                    r#"
            name = "mesh-test"
            version = "0.1.0"
            profile_api = "1.0"
            [parts]
            values = ["render"]
        "#,
                )
                .with("profile/render.toml", "min_opaque_indices = 3");
            let settings =
                MeshProfileSettings::from_profile(&Profile::load(&source, &schema, &tables).unwrap());
            assert_eq!(settings.min_opaque_indices, 3);

            let gpu = GpuDevice::headless().unwrap();
            let mut cache = cache_for(&gpu, progressive_glb(false, false), 1024);
            let handle = cache.load(id("opaque"));
            finish(&mut cache, &handle);
            let mut instance = ProgressiveInstance::new(&handle, 0, 0).unwrap();
            assert!(instance.opaque_draw(neutral).is_some());
            assert!(instance.opaque_draw(settings).is_none());
            assert!(instance.draw().is_some());
            instance.set_target(4);
            instance.update(gpu.queue());
            assert!(instance.opaque_draw(settings).is_some());
        },
    );
}

#[test]
fn ren_003_meshes_share_streaming_uploads_and_release_on_last_drop() {
    common::gpu_test(
        "ren_003_meshes_share_streaming_uploads_and_release_on_last_drop",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let bytes = static_glb(false, true);
            let caller = thread::current().id();
            let calls = Arc::new(AtomicUsize::new(0));
            let mut cache = {
                let calls = calls.clone();
                MeshCache::new(gpu.clone(), MeshCacheConfig { upload_budget: 65 }, move |_| {
                    assert_ne!(thread::current().id(), caller);
                    calls.fetch_add(1, Ordering::Relaxed);
                    Ok::<_, Infallible>(bytes.clone())
                })
                .unwrap()
            };
            let shared_id = id("shared");
            let abandoned = cache.load(shared_id.clone());
            let deadline = Instant::now() + LOAD_TIMEOUT;
            loop {
                let written = cache.upload_frame().unwrap();
                if written != 0 {
                    assert_eq!(written, 64);
                    break;
                }
                assert!(Instant::now() < deadline, "mesh upload did not start");
                wait_for_worker(&mut cache, deadline);
            }
            assert!(abandoned.asset().is_none());
            drop(abandoned);
            assert!(!cache.is_cached(&shared_id));
            assert_eq!(cache.upload_frame().unwrap(), 0);

            let a = cache.load(shared_id.clone());
            let b = cache.load(shared_id.clone());
            assert!(a.shares_resource(&b));
            assert_eq!(a.id(), &shared_id);
            // 3 primitives of 3 vertices each, with padded u16 and u32 index buffers.
            let bytes: usize = 9 * 84 + 8 + 12;
            assert_eq!(finish(&mut cache, &a), (bytes, bytes.div_ceil(64)));
            assert_eq!(calls.load(Ordering::Relaxed), 2);
            assert!(std::ptr::eq(a.asset().unwrap(), b.asset().unwrap()));
            drop(a);
            assert!(cache.is_cached(&shared_id));
            drop(b);
            assert!(!cache.is_cached(&shared_id));
            cache.prune();
            let replacement = cache.load(shared_id);
            let distinct = cache.load(id("distinct"));
            assert!(!replacement.shares_resource(&distinct));
            let (first_bytes, _) = finish(&mut cache, &replacement);
            let (rest_bytes, _) = finish(&mut cache, &distinct);
            assert_eq!(first_bytes + rest_bytes, 2 * bytes);
            assert_ne!(
                replacement.asset().unwrap().meshes[0].primitives[0]
                    .draw()
                    .vertex_buffer,
                distinct.asset().unwrap().meshes[0].primitives[0]
                    .draw()
                    .vertex_buffer,
            );
            assert_eq!(calls.load(Ordering::Relaxed), 4);
        },
    );
}

/// ENG-046: a mesh whose last handle is dropped while its load waits for the worker is never read or decoded; the
/// loads around it go on.
#[test]
fn eng_046_a_mesh_dropped_while_queued_is_never_read() {
    common::gpu_test("eng_046_a_mesh_dropped_while_queued_is_never_read", || {
        let gpu = GpuDevice::headless().unwrap();
        let bytes = static_glb(false, true);
        let (open, gate) = std::sync::mpsc::channel::<()>();
        let gate = std::sync::Mutex::new(gate);
        let read = Arc::new(std::sync::Mutex::new(Vec::new()));
        let reads = Arc::clone(&read);
        let mut cache = MeshCache::new(gpu.clone(), MeshCacheConfig { upload_budget: 1024 }, move |id| {
            if *id == self::id("held") {
                // Holds the worker until the test has dropped the queued mesh's handle.
                if gate.lock().unwrap().recv().is_err() {
                    return Err("gate closed");
                }
            }
            reads.lock().unwrap().push(id.as_str().to_owned());
            Ok::<_, &str>(bytes.clone())
        })
        .unwrap();
        let held = cache.load(id("held"));
        let dropped = cache.load(id("dropped"));
        let after = cache.load(id("after"));
        drop(dropped);
        open.send(()).unwrap();
        finish(&mut cache, &held);
        finish(&mut cache, &after);
        assert_eq!(held.state(), MeshLoadState::Ready);
        assert_eq!(after.state(), MeshLoadState::Ready);
        assert_eq!(*read.lock().unwrap(), ["mesh/held.glb", "mesh/after.glb"]);
        assert!(!cache.is_cached(&id("dropped")));
    });
}

#[test]
fn t_mesh_01_unsupported_required_extension_fails_before_upload() {
    common::gpu_test(
        "t_mesh_01_unsupported_required_extension_fails_before_upload",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let mut b = GlbBuilder::new();
            b.require_extension("unsupported");
            let (document, bin) = b.into_parts();
            let mut cache = cache_for(&gpu, write_glb(&document, &bin).unwrap(), 1024);
            let handle = cache.load(id("unknown-extension"));
            let deadline = Instant::now() + LOAD_TIMEOUT;
            while handle.state() == MeshLoadState::Loading {
                assert_eq!(cache.upload_frame().unwrap(), 0);
                assert!(Instant::now() < deadline, "mesh load timed out");
                if handle.state() == MeshLoadState::Loading {
                    wait_for_worker(&mut cache, deadline);
                }
            }
            assert!(matches!(handle.error(), Some(MeshLoadError::Format(_))));
            assert!(handle.error().unwrap().to_string().contains("unsupported"));
            assert!(handle.asset().is_none());
        },
    );
}

#[test]
fn t_ren_01_flat_debug_draw_matches_triangle_coverage() {
    common::gpu_test("t_ren_01_flat_debug_draw_matches_triangle_coverage", || {
        let size = PixelSize::new(37, 29);
        let mut target = OffscreenTarget::new(size).unwrap();
        let gpu = target.gpu().clone();
        let mut cache = cache_for(&gpu, static_glb(false, false), 1024);
        let mesh = cache.load(id("debug"));
        finish(&mut cache, &mesh);
        let shader = MeshDebugDraw::new(gpu.device(), target.options().color_pipeline.scene_format(), 1);
        let uniforms = shader.uniforms(
            gpu.device(),
            [
                [2.0 / size.width as f32, 0., 0., 0.],
                [0., -2.0 / size.height as f32, 0., 0.],
                [0., 0., 1., 0.],
                [-1., 1., 0., 1.],
            ],
            [0., 1., 0., 1.],
        );
        let reference = RgbaImage {
            width: size.width,
            height: size.height,
            rgba: (0..size.height)
                .flat_map(|y| {
                    (0..size.width).flat_map(move |x| {
                        if x >= 5 && y >= 4 && x + y <= 26 {
                            [0, 255, 0, 255]
                        } else {
                            [0, 0, 0, 255]
                        }
                    })
                })
                .collect(),
        };
        for (i, primitive) in mesh
            .asset()
            .unwrap()
            .meshes
            .iter()
            .flat_map(|mesh| &mesh.primitives)
            .enumerate()
        {
            target
                .render(Color::BLACK, |pass| {
                    shader.draw(pass, &uniforms, &primitive.draw())
                })
                .unwrap();
            assert_matches_with_tolerance(
                &format!("mesh_debug_coverage_{i}"),
                &reference,
                &target.read_back().unwrap(),
                Tolerance {
                    min_matching_percent: 100,
                    max_channel_error: 0,
                    max_mean_channel_error: 0,
                },
            )
            .unwrap();
        }
    });
}

#[test]
fn ren_003_mesh_loader_panic_fails_the_handle_and_finish_is_bounded() {
    common::gpu_test(
        "ren_003_mesh_loader_panic_fails_the_handle_and_finish_is_bounded",
        || {
            let gpu = GpuDevice::headless().unwrap();
            let bytes = static_glb(false, false);
            let mut cache = MeshCache::new(gpu, MeshCacheConfig::default(), move |id: &AssetId| {
                if id.as_str().contains("panics") {
                    panic!("synthetic loader panic");
                }
                Ok::<_, Infallible>(bytes.clone())
            })
            .unwrap();
            let failed = cache.load(id("panics"));
            cache.finish(&failed, LOAD_TIMEOUT).unwrap();
            assert_eq!(failed.state(), MeshLoadState::Failed);
            assert!(failed.error().unwrap().to_string().contains("panicked"));

            // The worker survived the panic and serves the next load.
            let ok = cache.load(id("after-panic"));
            assert!(cache.finish(&ok, LOAD_TIMEOUT).unwrap() > 0);
            assert_eq!(ok.state(), MeshLoadState::Ready);
            // ENG-056: only the failed live mesh is listed, for a caller to report.
            assert_eq!(cache.failed_ids(), [id("panics")]);
            assert!(!cache.has_pending_work());
            assert!(!cache.wait_for_worker(Duration::ZERO).unwrap());
        },
    );
}
