use std::{fs, path::Path};

use cs_formats::{
    character::{Skeleton, Timeline, clips, descriptor as character_descriptor, part, plug},
    gltf::{
        AccessorData, AccessorSpec, Animation, AnimationSampler, CS_JOINT, CS_MATERIAL, CS_PART,
        CS_PART_SKIN, CS_SHAPE, CS_TIMELINE, Channel, ComponentType, EXT_MESHOPT_COMPRESSION, ElementType,
        GlbBuilder, Gltf, KHR_MESH_QUANTIZATION, Material, Mesh, Node, Primitive, Scene, Skin, json::Value,
        write_glb,
    },
    mesh::{self, CS_NORMAL_SCALE},
    shape as shape_format,
};
use cs_pack_core::{AssetId, AssetKind, BlobStore, Limits, PackageManifest};

use super::{build, descriptor, failed, put, snapshot, success};

fn load(root: &Path, path: &str, kind: AssetKind) -> Vec<u8> {
    let store = BlobStore::new(root, Limits::default());
    let index = fs::read_to_string(root.join("packages/base/1.0.0.manifest")).unwrap();
    let manifest = PackageManifest::read(&store, index.trim().parse().unwrap()).unwrap();
    let id: AssetId = path.parse().unwrap();
    let entry = manifest.assets().iter().find(|entry| entry.id == id).unwrap();
    assert_eq!(entry.kind, kind);
    let version = match kind {
        AssetKind::Mesh => mesh::FORMAT_VERSION,
        AssetKind::Part => part::FORMAT_VERSION,
        AssetKind::Plug => plug::FORMAT_VERSION,
        _ => 1,
    };
    assert_eq!(entry.format, version);
    store.read_asset(entry).unwrap()
}

fn vertex(writer: &mut GlbBuilder, values: Vec<f32>, ty: ElementType) -> u32 {
    writer
        .add_accessor(AccessorSpec::new(AccessorData::F32(values), ty).vertex())
        .unwrap()
}

fn geometry(writer: &mut GlbBuilder, extent: f32, side: u16, skinned: bool) {
    let uv: Vec<_> = (0..side)
        .flat_map(|y| {
            (0..side).map(move |x| {
                [
                    f32::from(x) / f32::from(side - 1),
                    f32::from(y) / f32::from(side - 1),
                ]
            })
        })
        .collect();
    let positions = uv
        .iter()
        .flat_map(|&[x, y]| {
            [
                (x - 0.47) * extent,
                (y - 0.2) * extent,
                (x * y - 0.24) * extent * 0.05,
            ]
        })
        .collect();
    let position = writer
        .add_accessor(
            AccessorSpec::new(AccessorData::F32(positions), ElementType::Vec3)
                .vertex()
                .bounds(),
        )
        .unwrap();
    let normals = vertex(
        writer,
        uv.iter()
            .flat_map(|&[x, _]| [x * 0.3, -0.3, (0.91 - x * x * 0.09).sqrt()])
            .collect(),
        ElementType::Vec3,
    );
    let uv0 = vertex(writer, uv.as_flattened().to_vec(), ElementType::Vec2);
    let uv1 = vertex(
        writer,
        uv.iter().flat_map(|&[x, y]| [x + 1.0, y - 1.0]).collect(),
        ElementType::Vec2,
    );
    let scales = vertex(writer, vec![0.57; uv.len()], ElementType::Scalar);
    let indices: Vec<u16> = (0..side - 1)
        .flat_map(|y| {
            (0..side - 1).flat_map(move |x| {
                let n = y * side + x;
                [n, n + 1, n + side, n + 1, n + side + 1, n + side]
            })
        })
        .collect();
    let data = if skinned {
        AccessorData::U32(indices.into_iter().map(u32::from).collect())
    } else {
        AccessorData::U16(indices)
    };
    let indices = writer
        .add_accessor(AccessorSpec::new(data, ElementType::Scalar).index())
        .unwrap();

    let mut primitive = Primitive::default();
    primitive.attributes.extend([
        ("POSITION".into(), position),
        ("NORMAL".into(), normals),
        ("TEXCOORD_0".into(), uv0),
        ("TEXCOORD_1".into(), uv1),
        (CS_NORMAL_SCALE.into(), scales),
    ]);
    primitive.indices = Some(indices);
    primitive.material = Some(0);
    if skinned {
        let joints = writer
            .add_accessor(
                AccessorSpec::new(AccessorData::U8(vec![0; 4 * uv.len()]), ElementType::Vec4).vertex(),
            )
            .unwrap();
        let weights = uv.iter().flat_map(|&[x, _]| [x * 0.91, 0.0, 0.0, 0.0]).collect();
        let weights = vertex(writer, weights, ElementType::Vec4);
        primitive
            .attributes
            .extend([("JOINTS_0".into(), joints), ("WEIGHTS_0".into(), weights)]);
    }
    let doc = writer.document_mut();
    let mut material = Material::default();
    material
        .extensions
        .insert(CS_MATERIAL.into(), Value::Object(Default::default()));
    doc.materials.push(material);
    let mut mesh = Mesh::default();
    mesh.primitives.push(primitive);
    doc.meshes.push(mesh);
}

fn scene(writer: &mut GlbBuilder, roots: Vec<u32>) {
    let mut scene = Scene::default();
    scene.nodes = roots;
    writer.document_mut().scenes.push(scene);
    writer.document_mut().scene = Some(0);
}

fn skin(writer: &mut GlbBuilder) {
    let inverse = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -0.1, 0.0, 0.0, 1.0,
    ];
    let inverse = writer
        .add_accessor(AccessorSpec::new(
            AccessorData::F32(inverse.to_vec()),
            ElementType::Mat4,
        ))
        .unwrap();
    let mut skin = Skin::default();
    skin.joints.push(0);
    skin.skeleton = Some(0);
    skin.inverse_bind_matrices = Some(inverse);
    writer.document_mut().skins.push(skin);
}

fn animate(writer: &mut GlbBuilder, timeline: bool) {
    let times = writer
        .add_accessor(AccessorSpec::new(AccessorData::F32(vec![0.0, 0.5, 1.0]), ElementType::Scalar).bounds())
        .unwrap();
    let translations = writer
        .add_accessor(AccessorSpec::new(
            AccessorData::F32(vec![0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 2.0, 0.0, 2.0]),
            ElementType::Vec3,
        ))
        .unwrap();
    let mut sampler = AnimationSampler::default();
    sampler.input = times;
    sampler.output = translations;
    let mut channel = Channel::default();
    channel.target.node = Some(0);
    let mut animation = Animation::default();
    animation.samplers.push(sampler);
    animation.channels.push(channel);
    if timeline {
        animation.extensions.insert(
            CS_TIMELINE.into(),
            Value::Object([("frame_rate".into(), Value::uint(30))].into()),
        );
    }
    writer.document_mut().animations.push(animation);
}

fn model(extent: f32, side: u16) -> Vec<u8> {
    let mut writer = GlbBuilder::new();
    geometry(&mut writer, extent, side, false);
    let mut node = Node::default();
    node.mesh = Some(0);
    writer.document_mut().nodes.push(node);
    scene(&mut writer, vec![0]);
    writer.finish().unwrap()
}

fn shape(extent: f32) -> Vec<u8> {
    let mut writer = GlbBuilder::new();
    geometry(&mut writer, extent, 5, false);
    let mut root = Node::default();
    root.children.push(1);
    root.extensions
        .insert(CS_SHAPE.into(), Value::Object(Default::default()));
    let mut part = Node::default();
    part.mesh = Some(0);
    part.translation = Some([2.0, 0.0, -3.0]);
    part.extensions.insert(
        CS_PART.into(),
        cs_formats::shape::PartBehavior {
            face_camera_y: true,
            ..Default::default()
        }
        .to_json_with_face_axis(cs_formats::shape::FaceAxis::MinusZ),
    );
    writer.document_mut().nodes.extend([root, part]);
    animate(&mut writer, false);
    scene(&mut writer, vec![0]);
    writer.finish().unwrap()
}

fn character(part_extent: Option<f32>) -> Vec<u8> {
    let mut writer = GlbBuilder::new();
    let mut joint = Node::default();
    joint.name = Some("root".into());
    joint
        .extensions
        .insert(CS_JOINT.into(), Value::Object(Default::default()));
    writer.document_mut().nodes.push(joint);
    skin(&mut writer);
    if let Some(extent) = part_extent {
        geometry(&mut writer, extent, 5, true);
        let mut lod = Node::default();
        lod.name = Some("lod0".into());
        lod.mesh = Some(0);
        lod.skin = Some(0);
        writer.document_mut().nodes.push(lod);
        writer.document_mut().extensions.insert(
            CS_PART_SKIN.into(),
            Value::Object(
                [
                    ("static_normals".into(), Value::Bool(true)),
                    (
                        "shadow_corners".into(),
                        Value::Array([2, 0, 0, 0].map(Value::uint).into()),
                    ),
                ]
                .into(),
            ),
        );
        scene(&mut writer, vec![0, 1]);
    } else {
        scene(&mut writer, vec![0]);
    }
    writer.finish().unwrap()
}

fn timeline() -> Vec<u8> {
    let mut writer = GlbBuilder::new();
    writer.document_mut().nodes.push(Node::default());
    animate(&mut writer, true);
    scene(&mut writer, vec![0]);
    writer.finish().unwrap()
}

fn has_extension(gltf: &Gltf, name: &str) -> bool {
    gltf.document()
        .extensions_required
        .iter()
        .any(|extension| extension == name)
}

fn compare_geometry(source: &Gltf, packed: &Gltf, packed_node: usize) {
    let input = &source.document().meshes[0].primitives[0];
    let output = &packed.document().meshes[0].primitives[0];
    let source_node = source
        .document()
        .nodes
        .iter()
        .find(|node| node.mesh == Some(0))
        .unwrap();
    let node = &packed.document().nodes[packed_node];
    assert_eq!(node.mesh, Some(0));
    let position = usize::try_from(output.attributes["POSITION"]).unwrap();
    let accessor = &packed.document().accessors[position];
    assert!(matches!(
        accessor.component_type,
        ComponentType::U16 | ComponentType::I16
    ));
    assert!(accessor.normalized);
    let src_translation = source_node.translation.unwrap_or_default();
    let dst_translation = node.translation.unwrap_or_default();
    let src_scale = source_node.scale.unwrap_or([1.0; 3]);
    let dst_scale = node.scale.unwrap_or([1.0; 3]);
    let before = source
        .read_vec::<3>(input.attributes["POSITION"] as usize)
        .unwrap();
    let after = packed.read_vec::<3>(position).unwrap();
    for (before, after) in before.into_iter().zip(after) {
        let distance_squared: f32 = (0..3)
            .map(|i| {
                let expected = before[i] * src_scale[i] + src_translation[i];
                let actual = after[i] * dst_scale[i] + dst_translation[i];
                (expected - actual).powi(2)
            })
            .sum();
        assert!(distance_squared.sqrt() <= 0.0005);
    }

    for (name, step, component) in [
        ("NORMAL", 1.0 / 127.0, ComponentType::I8),
        ("TEXCOORD_0", 1.0 / 65535.0, ComponentType::U16),
        ("TEXCOORD_1", 0.0, ComponentType::F32),
        (CS_NORMAL_SCALE, 0.0, ComponentType::F32),
        ("WEIGHTS_0", 0.0, ComponentType::F32),
        ("JOINTS_0", 0.0, ComponentType::U8),
    ] {
        if let Some(&i) = input.attributes.get(name) {
            let o = output.attributes[name] as usize;
            assert_eq!(packed.document().accessors[o].component_type, component);
            let before = source.read_f32(i as usize).unwrap();
            let after = packed.read_f32(o).unwrap();
            for (before, after) in before.into_iter().zip(after) {
                assert!((before - after).abs() <= step, "{name} {before} vs {after}");
            }
        }
    }
    assert_eq!(
        source.read_u32(input.indices.unwrap() as usize).unwrap(),
        packed.read_u32(output.indices.unwrap() as usize).unwrap()
    );
}

#[test]
fn t_mesh_004_pkg_091_all_glb_kinds_validate_and_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let store = dir.path().join("store");
    descriptor(&input, "base", "");
    let cases = [
        ("models/sample.glb", AssetKind::Mesh, model(3.0, 5), Some(0)),
        ("models/sample-shape.glb", AssetKind::Mesh, shape(1.0), Some(1)),
    ];
    for (path, _, source, _) in &cases {
        put(&input, path, source);
    }
    success(&mut build(&input, &store));

    for (path, kind, source, node) in cases {
        let original = Gltf::from_slice(&source).unwrap();
        let bytes = load(&store, path, kind);
        let packed = Gltf::from_slice(&bytes).unwrap();
        assert!(has_extension(&packed, EXT_MESHOPT_COMPRESSION), "{path}");
        assert_eq!(
            packed.document().buffers[1].extensions[EXT_MESHOPT_COMPRESSION]
                .as_object()
                .unwrap()["fallback"],
            Value::Bool(true)
        );
        for view in &packed.document().buffer_views {
            assert_eq!(view.buffer, 1);
            assert!(view.extensions.contains_key(EXT_MESHOPT_COMPRESSION));
        }
        if let Some(node) = node {
            mesh::validate(&bytes).unwrap();
            assert!(has_extension(&packed, KHR_MESH_QUANTIZATION));
            compare_geometry(&original, &packed, node);
        } else {
            assert!(!has_extension(&packed, KHR_MESH_QUANTIZATION));
            assert_eq!(packed.document().nodes, original.document().nodes);
        }
        assert_eq!(packed.document().extensions, original.document().extensions);
        assert_eq!(packed.document().skins, original.document().skins);
        assert_eq!(packed.document().animations, original.document().animations);
        for skin in &original.document().skins {
            let id = skin.inverse_bind_matrices.unwrap() as usize;
            assert_eq!(
                original.accessor_data(id).unwrap(),
                packed.accessor_data(id).unwrap()
            );
        }
        for animation in &original.document().animations {
            for sampler in &animation.samplers {
                for id in [sampler.input, sampler.output] {
                    assert_eq!(
                        original.accessor_data(id as usize).unwrap(),
                        packed.accessor_data(id as usize).unwrap()
                    );
                }
            }
        }
        if path.ends_with("shape.glb") {
            shape_format::validate(&bytes).unwrap();
            assert_eq!(packed.document().nodes[0], original.document().nodes[0]);
            assert_eq!(
                packed.document().nodes[1].translation,
                original.document().nodes[1].translation
            );
            assert_eq!(
                packed.document().nodes[1].extensions,
                original.document().nodes[1].extensions
            );
        }
    }
}

const CHARACTER: &str = r#"
skeleton = "models/sample.skel.glb"
timeline = "models/sample.timeline.glb"
clips = "models/sample.csclips"

[parts]
upper = "models/sample.part.glb"
lower = "models/lower.part.glb"

[plugs]
hand = "models/held.csplug"

[layers]
upper = { first = "root", last = "root" }
"#;
const CLIPS: &str = "[[clip]]\nname = 'walk'\nstart = 0\nend = 30\n";
const PLUG: &str = "mesh = 'items/held.glb'\njoint = 'root'\n";

#[test]
fn t_mesh_004_pkg_091_character_glb_kinds_validate_and_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let store = dir.path().join("store");
    let rebuilt = dir.path().join("rebuilt");
    descriptor(&input, "base", "");
    let cases = [
        (
            "models/sample.part.glb",
            AssetKind::Part,
            character(Some(1.0)),
            Some(1),
        ),
        (
            "models/lower.part.glb",
            AssetKind::Part,
            character(Some(0.75)),
            Some(1),
        ),
        (
            "models/sample.skel.glb",
            AssetKind::Skeleton,
            character(None),
            None,
        ),
        (
            "models/sample.timeline.glb",
            AssetKind::Animation,
            timeline(),
            None,
        ),
    ];
    for (path, _, source, _) in &cases {
        put(&input, path, source);
    }
    put(&input, "models/sample.csclips", CLIPS);
    put(&input, "models/held.csplug", PLUG);
    put(&input, "models/sample.cschr", CHARACTER);
    assert_eq!(
        success(&mut build(&input, &store)),
        success(&mut build(&input, &rebuilt))
    );
    assert_eq!(snapshot(&store), snapshot(&rebuilt));

    let bytes = load(&store, "models/sample.csclips", AssetKind::Animation);
    assert_eq!(bytes, CLIPS.as_bytes());
    assert_eq!(clips::parse(&bytes).unwrap().clips()[0].name, "walk");
    let bytes = load(&store, "models/held.csplug", AssetKind::Plug);
    assert_eq!(bytes, PLUG.as_bytes());
    assert_eq!(
        plug::parse(&bytes).unwrap().mesh.as_deref(),
        Some("items/held.glb")
    );
    let bytes = load(&store, "models/sample.cschr", AssetKind::Character);
    assert_eq!(bytes, CHARACTER.as_bytes());
    assert_eq!(character_descriptor::parse(&bytes).unwrap().parts.len(), 2);

    for (path, kind, source, node) in cases {
        let original = Gltf::from_slice(&source).unwrap();
        let bytes = load(&store, path, kind);
        let packed = Gltf::from_slice(&bytes).unwrap();
        assert!(has_extension(&packed, EXT_MESHOPT_COMPRESSION), "{path}");
        assert_eq!(
            packed.document().buffers[1].extensions[EXT_MESHOPT_COMPRESSION]
                .as_object()
                .unwrap()["fallback"],
            Value::Bool(true)
        );
        for view in &packed.document().buffer_views {
            assert_eq!(view.buffer, 1);
            assert!(view.extensions.contains_key(EXT_MESHOPT_COMPRESSION));
        }
        if let Some(node) = node {
            let source_part = part::read(&source).unwrap();
            let packed_part = part::read(&bytes).unwrap();
            assert_eq!(packed_part.joints[0].name.as_deref(), Some("root"));
            assert_eq!(packed_part.shadow_corners, Some([2, 0, 0, 0]));
            assert_eq!(
                packed_part.lods[0].as_ref().unwrap()[0].indices,
                source_part.lods[0].as_ref().unwrap()[0].indices,
            );
            assert!(has_extension(&packed, KHR_MESH_QUANTIZATION));
            compare_geometry(&original, &packed, node);
            assert_eq!(packed.document().nodes, original.document().nodes);
        } else {
            assert!(!has_extension(&packed, KHR_MESH_QUANTIZATION));
            assert_eq!(packed.document().nodes, original.document().nodes);
            if kind == AssetKind::Skeleton {
                assert_eq!(
                    Skeleton::from_slice(&bytes).unwrap(),
                    Skeleton::from_slice(&source).unwrap()
                );
            } else {
                assert_eq!(
                    Timeline::from_slice(&bytes).unwrap(),
                    Timeline::from_slice(&source).unwrap()
                );
            }
        }
        assert_eq!(packed.document().extensions, original.document().extensions);
        assert_eq!(packed.document().skins, original.document().skins);
        assert_eq!(packed.document().animations, original.document().animations);
        for skin in &original.document().skins {
            let id = skin.inverse_bind_matrices.unwrap() as usize;
            assert_eq!(
                original.accessor_data(id).unwrap(),
                packed.accessor_data(id).unwrap()
            );
        }
        for animation in &original.document().animations {
            for sampler in &animation.samplers {
                for id in [sampler.input, sampler.output] {
                    assert_eq!(
                        original.accessor_data(id as usize).unwrap(),
                        packed.accessor_data(id as usize).unwrap()
                    );
                }
            }
        }
    }
}

#[test]
fn t_pkg_091_rejects_invalid_character_assets_and_shapes_by_filename() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let store = dir.path().join("store");
    descriptor(&input, "base", "");
    let mesh = model(1.0, 5);
    let shape = Gltf::from_slice(&shape(1.0)).unwrap();
    let mut doc = shape.document().clone();
    let marker = doc.nodes[0].extensions.remove(CS_SHAPE).unwrap();
    doc.nodes[1].extensions.insert(CS_SHAPE.into(), marker);
    let invalid_shape = write_glb(&doc, shape.bin()).unwrap();
    for (path, bytes, reason) in [
        ("bad.skel.glb", mesh.as_slice(), "a skeleton has exactly one skin"),
        ("bad.part.glb", mesh.as_slice(), "nodes named lod0 to lod3"),
        (
            "bad.timeline.glb",
            mesh.as_slice(),
            "a timeline has exactly one animation",
        ),
        ("bad.timeline.glb", CLIPS.as_bytes(), "not a valid glb container"),
        ("bad.csclips", timeline().as_slice(), "expected a clip table"),
        ("bad.csplug", b"joint = -1\nmesh = 'item.glb'", "joint"),
        ("bad.cschr", b"skeleton = 0", "skeleton"),
        (
            "bad-shape.glb",
            invalid_shape.as_slice(),
            "CS_shape must be on a root",
        ),
    ] {
        put(&input, path, bytes);
        failed(&mut build(&input, &store), &[path, reason]);
        fs::remove_file(input.join(path)).unwrap();
    }
}

#[test]
fn t_pkg_091_character_joint_checks_use_local_references() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let store = dir.path().join("store");
    descriptor(&input, "base", "");
    let descriptor = "models/sample.cschr";
    let skeleton = "models/sample.skel.glb";
    let plug = "models/held.csplug";
    let part = "models/sample.part.glb";
    put(
        &input,
        descriptor,
        CHARACTER.replace("first = \"root\"", "first = \"missing\""),
    );
    success(&mut build(&input, &store));

    put(&input, skeleton, character(None));
    failed(
        &mut build(&input, &store),
        &[descriptor, skeleton, "layers.upper.first", "missing"],
    );

    put(&input, descriptor, CHARACTER);
    put(&input, plug, PLUG.replace("'root'", "'missing'"));
    failed(
        &mut build(&input, &store),
        &[descriptor, skeleton, plug, "missing"],
    );
    put(&input, plug, PLUG.replace("'root'", "1"));
    success(&mut build(&input, &store));

    let gltf = Gltf::from_slice(&character(Some(1.0))).unwrap();
    let mut doc = gltf.document().clone();
    doc.nodes[0].name = Some("missing".into());
    put(&input, part, write_glb(&doc, gltf.bin()).unwrap());
    failed(
        &mut build(&input, &store),
        &[descriptor, skeleton, part, "missing"],
    );
}

#[test]
fn t_pkg_091_checks_local_timeline_hierarchy_and_clip_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let store = dir.path().join("store");
    descriptor(&input, "base", "");
    let descriptor = "models/sample.cschr";
    let skeleton = "models/sample.skel.glb";
    let timeline_path = "models/sample.timeline.glb";
    let clips = "models/sample.csclips";
    put(&input, descriptor, CHARACTER);
    put(&input, timeline_path, timeline());
    // A clip running past the timeline's last key is valid (CHR-012 as widened by spec#14): sampling holds
    // the last key, so the build succeeds.
    put(&input, clips, CLIPS.replace("end = 30", "end = 31"));
    success(&mut build(&input, &store));

    put(&input, clips, CLIPS);
    put(&input, skeleton, character(None));
    let gltf = Gltf::from_slice(&timeline()).unwrap();
    let mut doc = gltf.document().clone();
    doc.nodes.push(Node::default());
    doc.nodes[0].children.push(1);
    put(&input, timeline_path, write_glb(&doc, gltf.bin()).unwrap());
    failed(
        &mut build(&input, &store),
        &[
            descriptor,
            timeline_path,
            skeleton,
            "a timeline targets a skeleton of the same structure",
        ],
    );
}

#[test]
fn t_mesh_004_large_extent_keeps_float_and_logs() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let store = dir.path().join("store");
    descriptor(&input, "base", "");
    let source = model(1000.0, 5);
    put(&input, "huge.glb", &source);
    let result = build(&input, &store).arg("--quiet").output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert_eq!(
        stderr,
        "huge.glb: meshes[0] keeps f32 POSITION (position extent exceeds the 0.5 mm quantisation tolerance)\n"
    );
    let packed = Gltf::from_slice(&load(&store, "huge.glb", AssetKind::Mesh)).unwrap();
    let index = packed.document().meshes[0].primitives[0].attributes["POSITION"] as usize;
    assert_eq!(
        packed.document().accessors[index].component_type,
        ComponentType::F32
    );
    assert_eq!(
        packed.accessor_data(index).unwrap(),
        Gltf::from_slice(&source).unwrap().accessor_data(index).unwrap()
    );
    assert!(has_extension(&packed, EXT_MESHOPT_COMPRESSION));
}

// Engine #43: an identity-only part whose positions don't sit on the identity grid keeps f32 silently.
#[test]
fn t_mesh_004_identity_only_part_keeps_float_without_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let store = dir.path().join("store");
    descriptor(&input, "base", "");
    let path = "models/wide.part.glb";
    let source = character(Some(3.0));
    put(&input, path, &source);

    let result = build(&input, &store).arg("--quiet").output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&result.stderr), "");
    let packed = Gltf::from_slice(&load(&store, path, AssetKind::Part)).unwrap();
    let original = Gltf::from_slice(&source).unwrap();
    let position = |gltf: &Gltf| gltf.document().meshes[0].primitives[0].attributes["POSITION"] as usize;
    assert_eq!(
        packed.document().accessors[position(&packed)].component_type,
        ComponentType::F32
    );
    assert_eq!(
        original.accessor_data(position(&original)).unwrap(),
        packed.accessor_data(position(&packed)).unwrap()
    );
}

#[test]
fn t_mesh_004_mesh_rules_defaults_and_last_declared_match() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let store = dir.path().join("store");
    descriptor(
        &input,
        "base",
        r#"
[meshes]
"special/*.glb" = { quantize = false, compress = false }
"special/*-raw.glb" = { quantize = false, compress = false }
"special/quant.glb" = { compress = false }
"special/*-last.glb" = { quantize = false }
"special/?" = {}
"#,
    );
    let bytes = model(3.0, 5);
    let cases = [
        ("default.glb", true, true),
        ("special/sub/default.glb", true, true),
        ("special/plain-raw.glb", false, false),
        ("special/quant.glb", true, false),
        ("special/keep-last.glb", false, true),
    ];
    for (path, _, _) in cases {
        put(&input, path, &bytes);
    }
    success(&mut build(&input, &store));
    for (path, quantize, compress) in cases {
        let output = load(&store, path, AssetKind::Mesh);
        let gltf = Gltf::from_slice(&output).unwrap();
        assert_eq!(has_extension(&gltf, KHR_MESH_QUANTIZATION), quantize, "{path}");
        assert_eq!(has_extension(&gltf, EXT_MESHOPT_COMPRESSION), compress, "{path}");
        if !quantize && !compress {
            assert_eq!(output, bytes);
        }
    }
    let replay = dir.path().join("replay");
    let packed = load(&store, "default.glb", AssetKind::Mesh);
    put(&input, "special/packed-raw.glb", &packed);
    success(&mut build(&input, &replay));
    let decoded = load(&replay, "special/packed-raw.glb", AssetKind::Mesh);
    let packed = Gltf::from_slice(&packed).unwrap();
    let decoded = Gltf::from_slice(&decoded).unwrap();
    assert!(has_extension(&decoded, KHR_MESH_QUANTIZATION));
    assert!(!has_extension(&decoded, EXT_MESHOPT_COMPRESSION));
    for id in 0..packed.document().accessors.len() {
        assert_eq!(
            packed.accessor_data(id).unwrap(),
            decoded.accessor_data(id).unwrap()
        );
    }
}

#[test]
fn t_mesh_004_arch_031_rebuilds_are_identical_and_typical_mesh_is_smaller() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    descriptor(
        &input,
        "base",
        r#"
[meshes]
"lossless.glb" = { quantize = false }
"#,
    );
    let source = model(5.0, 64);
    put(&input, "grid.glb", &source);
    put(&input, "lossless.glb", &source);
    assert_eq!(
        success(&mut build(&input, &first)),
        success(&mut build(&input, &second))
    );
    assert_eq!(snapshot(&first), snapshot(&second));
    for name in ["grid.glb", "lossless.glb"] {
        let packed = load(&first, name, AssetKind::Mesh);
        assert_eq!(packed, load(&second, name, AssetKind::Mesh));
        let ratio = packed.len() as f64 / source.len() as f64;
        eprintln!(
            "{name} GLB: {} / {} bytes ({:.2}% of input)",
            packed.len(),
            source.len(),
            100.0 * ratio
        );
        assert!(ratio < 1.0);
    }
}

#[test]
fn t_mesh_004_pkg_091_refuses_invalid_assets_with_features_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let store = dir.path().join("store");
    descriptor(
        &input,
        "base",
        r#"
[meshes]
"**" = { quantize = false, compress = false }
"#,
    );
    let mut bytes = model(3.0, 5);
    bytes[0] = 0;
    let path = "invalid.glb";
    put(&input, path, &bytes);
    failed(&mut build(&input, &store), &[path, "not a valid glb container"]);
    fs::remove_file(input.join(path)).unwrap();
    let mut writer = GlbBuilder::new();
    geometry(&mut writer, 1.0, 5, false);
    writer.document_mut().materials[0].extensions.clear();
    put(&input, "invalid.glb", writer.finish().unwrap());
    failed(&mut build(&input, &store), &["invalid.glb", "CS_material"]);
}

#[test]
fn t_mesh_004_quantisation_preserves_shape_pivots_and_animated_nodes() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input");
    let store = dir.path().join("store");
    descriptor(&input, "base", "");
    let shape = shape(3.0);
    put(&input, "shape.glb", &shape);

    let mut writer = GlbBuilder::new();
    geometry(&mut writer, 3.0, 5, false);
    scene(&mut writer, vec![0]);
    let mut node = Node::default();
    node.mesh = Some(0);
    node.children.push(1);
    let mut existing_child = Node::default();
    existing_child.translation = Some([2.0, 1.0, 0.0]);
    writer.document_mut().nodes.extend([node, existing_child]);
    animate(&mut writer, false);
    let animated = writer.finish().unwrap();
    put(&input, "animated.glb", &animated);
    success(&mut build(&input, &store));

    let original = Gltf::from_slice(&shape).unwrap();
    let packed = Gltf::from_slice(&load(&store, "shape.glb", AssetKind::Mesh)).unwrap();
    let positions = packed.document().meshes[0].primitives[0].attributes["POSITION"] as usize;
    assert_eq!(packed.document().nodes, original.document().nodes);
    assert_eq!(
        packed.document().accessors[positions].component_type,
        ComponentType::F32
    );
    assert_eq!(
        packed.accessor_data(positions).unwrap(),
        original.accessor_data(positions).unwrap()
    );

    let original = Gltf::from_slice(&animated).unwrap();
    let packed = Gltf::from_slice(&load(&store, "animated.glb", AssetKind::Mesh)).unwrap();
    assert_eq!(packed.document().animations, original.document().animations);
    assert_eq!(packed.document().scenes, original.document().scenes);
    assert_eq!(packed.document().nodes[1], original.document().nodes[1]);
    let root = &packed.document().nodes[0];
    assert_eq!(root.children, [1, 2]);
    assert_eq!(root.mesh, None);
    compare_geometry(&original, &packed, 2);
}
