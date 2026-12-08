//! The shared glTF layer (MESH-001 to MESH-004, ARCH-031, ARCH-121): round trips through the writer,
//! deterministic output, typed access to nodes, skins, animations and extension JSON, sparse accessors,
//! the node-hierarchy rules, limits, and malformed containers.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use cs_formats::gltf::json::{self, Object, Value};
use cs_formats::gltf::meshopt::{MeshoptFilter, MeshoptMode};
use cs_formats::gltf::{
    AccessorData, AccessorSpec, Animation, AnimationSampler, CS_SHAPE, Channel, ComponentType, Document,
    ElementType, GlbBuilder, Gltf, GltfError, Interpolation, Limits, Mesh, Node, Primitive, Scene, Skin,
    Sparse, SparseIndices, SparseValues, TargetPath, write_glb,
};

/// A scene with a skinned mesh, a shape-like root node with a CS extension, and an animation.
fn rich(compress: bool) -> GlbBuilder {
    let mut b = GlbBuilder::new();
    let ms = |s: AccessorSpec| {
        if compress {
            s.meshopt(MeshoptMode::Attributes, MeshoptFilter::None)
        } else {
            s
        }
    };
    let pos = b
        .add_accessor(ms(AccessorSpec::new(
            AccessorData::F32(vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]),
            ElementType::Vec3,
        )
        .vertex()
        .bounds()))
        .unwrap();
    let joints = b
        .add_accessor(ms(AccessorSpec::new(
            AccessorData::U16(vec![0, 1, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0]),
            ElementType::Vec4,
        )
        .vertex()))
        .unwrap();
    let weights = b
        .add_accessor(ms(AccessorSpec::new(
            AccessorData::U8(vec![255, 0, 0, 0, 128, 127, 0, 0, 0, 255, 0, 0]),
            ElementType::Vec4,
        )
        .vertex()
        .normalized()))
        .unwrap();
    let mut ibm = Vec::new();
    for t in [0.0f32, -1.0] {
        ibm.extend_from_slice(&[
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, t, 0.0, 1.0,
        ]);
    }
    let ibm = b
        .add_accessor(AccessorSpec::new(AccessorData::F32(ibm), ElementType::Mat4))
        .unwrap();
    let times = b
        .add_accessor(ms(AccessorSpec::new(
            AccessorData::F32(vec![0.0, 0.5, 1.0]),
            ElementType::Scalar,
        )
        .bounds()))
        .unwrap();
    let rot = b
        .add_accessor(ms(AccessorSpec::new(
            AccessorData::I16(vec![0, 0, 0, 32767, 0, 23170, 0, 23170, 0, 32767, 0, 0]),
            ElementType::Vec4,
        )
        .normalized()))
        .unwrap();
    let doc = b.document_mut();
    let mut prim = Primitive::default();
    prim.attributes.insert("POSITION".into(), pos);
    prim.attributes.insert("JOINTS_0".into(), joints);
    prim.attributes.insert("WEIGHTS_0".into(), weights);
    let mut mesh = Mesh::default();
    mesh.primitives.push(prim);
    doc.meshes.push(mesh);
    // 0: root (CS_shape), 1: joint a, 2: joint b (child of 1), 3: skinned mesh node.
    let mut root = Node::default();
    root.name = Some("root".into());
    root.children = vec![1, 3];
    root.translation = Some([1.0, 2.0, 3.0]);
    root.rotation = Some([0.0, 0.0, 0.0, 1.0]);
    let mut ext = Object::new();
    ext.insert("collision".into(), Value::uint(3));
    root.extensions.insert(CS_SHAPE.into(), Value::Object(ext));
    let mut a = Node::default();
    a.children = vec![2];
    a.matrix = Some([
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.1, 0.2, 0.3, 1.0,
    ]);
    let mut j = Node::default();
    j.translation = Some([0.0, 1.0, 0.0]);
    j.scale = Some([1.0, 0.5, 2.0]);
    let mut m = Node::default();
    m.mesh = Some(0);
    m.skin = Some(0);
    doc.nodes = vec![root, a, j, m];
    let mut s = Scene::default();
    s.nodes.push(0);
    doc.scenes.push(s);
    doc.scene = Some(0);
    let mut skin = Skin::default();
    skin.joints = vec![1, 2];
    skin.inverse_bind_matrices = Some(ibm);
    skin.skeleton = Some(1);
    doc.skins.push(skin);
    let mut anim = Animation::default();
    anim.name = Some("spin".into());
    let mut sampler = AnimationSampler::default();
    sampler.input = times;
    sampler.output = rot;
    sampler.interpolation = Interpolation::Step;
    anim.samplers.push(sampler);
    let mut ch = Channel::default();
    ch.sampler = 0;
    ch.target.node = Some(2);
    ch.target.path = TargetPath::Rotation;
    anim.channels.push(ch);
    doc.animations.push(anim);
    b
}

#[test]
fn written_files_read_back_identically() {
    for compress in [false, true] {
        let b = rich(compress);
        let expected = b.clone().into_parts().0;
        let bytes = b.clone().finish().unwrap();
        // Writing twice gives the same bytes (ARCH-031).
        assert_eq!(rich(compress).finish().unwrap(), bytes);
        let g = Gltf::from_slice(&bytes).unwrap();
        assert_eq!(g.document(), &expected);
        // Re-writing what was read gives the same bytes.
        let again = write_glb(g.document(), g.bin()).unwrap();
        assert_eq!(again, bytes);
        assert_eq!(Gltf::from_slice(&again).unwrap(), g);
    }
}

#[test]
fn compressed_and_plain_data_read_the_same() {
    let plain = Gltf::from_slice(&rich(false).finish().unwrap()).unwrap();
    let packed = Gltf::from_slice(&rich(true).finish().unwrap()).unwrap();
    for i in 0..plain.document().accessors.len() {
        assert_eq!(
            plain.accessor_data(i).unwrap(),
            packed.accessor_data(i).unwrap(),
            "accessor {i}"
        );
    }
}

#[test]
fn typed_access() {
    let g = Gltf::from_slice(&rich(true).finish().unwrap()).unwrap();
    let d = g.document();
    assert_eq!(d.asset.generator.as_deref(), Some("cs-formats"));
    assert_eq!(d.nodes[0].name.as_deref(), Some("root"));
    assert_eq!(d.nodes[0].translation, Some([1.0, 2.0, 3.0]));
    assert_eq!(d.nodes[1].matrix.unwrap()[12..15], [0.1, 0.2, 0.3]);
    assert_eq!(d.nodes[2].scale, Some([1.0, 0.5, 2.0]));
    let shape = Gltf::extension(&d.nodes[0].extensions, CS_SHAPE).unwrap();
    assert_eq!(shape.get("collision").and_then(Value::as_u64), Some(3));
    assert!(d.extensions_used.iter().any(|e| e == CS_SHAPE));
    assert_eq!(d.skins[0].joints, vec![1, 2]);
    let ibm = g
        .read_vec::<16>(d.skins[0].inverse_bind_matrices.unwrap() as usize)
        .unwrap();
    assert_eq!(ibm[1][13], -1.0);
    let a = &d.animations[0];
    assert_eq!(
        (a.channels[0].target.node, a.channels[0].target.path),
        (Some(2), TargetPath::Rotation)
    );
    assert_eq!(a.samplers[0].interpolation, Interpolation::Step);
    let rot = g.read_vec::<4>(a.samplers[0].output as usize).unwrap();
    assert_eq!(rot[0], [0.0, 0.0, 0.0, 1.0]);
    assert!((rot[1][1] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-4);
    let w = g
        .read_vec::<4>(d.meshes[0].primitives[0].attributes["WEIGHTS_0"] as usize)
        .unwrap();
    assert_eq!(w[0], [1.0, 0.0, 0.0, 0.0]);
    let j = g
        .read_u32(d.meshes[0].primitives[0].attributes["JOINTS_0"] as usize)
        .unwrap();
    assert_eq!(&j[..4], &[0, 1, 0, 0]);
    assert!(
        g.read_u32(d.meshes[0].primitives[0].attributes["WEIGHTS_0"] as usize)
            .is_err()
    );
    assert!(
        g.read_vec::<3>(d.meshes[0].primitives[0].attributes["WEIGHTS_0"] as usize)
            .is_err()
    );
    assert_eq!(g.vertex_count(&d.meshes[0].primitives[0]), 3);
    assert!(g.view_data(0).is_some());
    assert!(g.view_data(999).is_none());
}

#[test]
fn sparse_accessors() {
    let mut b = rich(false);
    let idx = b
        .add_accessor(AccessorSpec::new(
            AccessorData::U16(vec![1, 2]),
            ElementType::Scalar,
        ))
        .unwrap();
    let val = b
        .add_accessor(AccessorSpec::new(
            AccessorData::F32(vec![9.0, 9.5, 10.0, 11.0, 12.0, 13.0]),
            ElementType::Vec3,
        ))
        .unwrap();
    let iv = b.document().accessors[idx as usize].buffer_view.unwrap();
    let vv = b.document().accessors[val as usize].buffer_view.unwrap();
    let doc = b.document_mut();
    let mut acc = doc.accessors[0].clone();
    acc.sparse = Some(Sparse {
        count: 2,
        indices: SparseIndices {
            buffer_view: iv,
            byte_offset: 0,
            component_type: ComponentType::U16,
        },
        values: SparseValues {
            buffer_view: vv,
            byte_offset: 0,
        },
    });
    acc.buffer_view = None;
    doc.accessors.push(acc.clone());
    let sparse_index = doc.accessors.len() - 1;
    let (doc, bin) = b.into_parts();
    let bytes = write_glb(&doc, &bin).unwrap();
    let g = Gltf::from_slice(&bytes).unwrap();
    assert_eq!(
        g.read_vec::<3>(sparse_index).unwrap(),
        vec![[0.0, 0.0, 0.0], [9.0, 9.5, 10.0], [11.0, 12.0, 13.0]]
    );
    assert_eq!(write_glb(g.document(), g.bin()).unwrap(), bytes);
    // Indices must increase.
    let mut bad = doc.clone();
    let mut bin2 = bin.clone();
    let off = bad.buffer_views[iv as usize].byte_offset as usize;
    bin2[off..off + 4].copy_from_slice(&[2, 0, 1, 0]);
    assert!(Gltf::from_slice(&write_glb(&bad, &bin2).unwrap()).is_err());
    bad.accessors[sparse_index].sparse.as_mut().unwrap().count = 4;
    assert!(Gltf::from_slice(&write_glb(&bad, &bin).unwrap()).is_err());
}

fn refused(edit: impl FnOnce(&mut Document)) -> GltfError {
    let (mut doc, bin) = rich(false).into_parts();
    edit(&mut doc);
    Gltf::from_slice(&write_glb(&doc, &bin).unwrap()).unwrap_err()
}

#[test]
fn hierarchy_and_reference_rules() {
    type Edit = Box<dyn FnOnce(&mut Document)>;
    let cases: Vec<(&str, Edit)> = vec![
        (
            "cycle",
            Box::new(|d| {
                d.nodes[0].children = vec![3];
                d.nodes[2].children = vec![1];
            }),
        ),
        ("two parents", Box::new(|d| d.nodes[2].children = vec![3])),
        ("own child", Box::new(|d| d.nodes[3].children = vec![3])),
        ("matrix with TRS", Box::new(|d| d.nodes[1].scale = Some([1.0; 3]))),
        ("scene non-root", Box::new(|d| d.scenes[0].nodes.push(2))),
        ("scene index", Box::new(|d| d.scene = Some(4))),
        ("skin without mesh", Box::new(|d| d.nodes[2].skin = Some(0))),
        ("joint repeat", Box::new(|d| d.skins[0].joints = vec![1, 1])),
        ("ibm count", Box::new(|d| d.skins[0].joints = vec![0, 1, 2])),
        (
            "ibm type",
            Box::new(|d| d.skins[0].inverse_bind_matrices = Some(0)),
        ),
        (
            "channel node",
            Box::new(|d| d.animations[0].channels[0].target.node = None),
        ),
        (
            "channel sampler",
            Box::new(|d| d.animations[0].channels[0].sampler = 1),
        ),
        (
            "duplicate channel",
            Box::new(|d| {
                let c = d.animations[0].channels[0].clone();
                d.animations[0].channels.push(c);
            }),
        ),
        (
            "weights path",
            Box::new(|d| d.animations[0].channels[0].target.path = TargetPath::Weights),
        ),
        (
            "output type",
            Box::new(|d| d.animations[0].channels[0].target.path = TargetPath::Translation),
        ),
        ("input type", Box::new(|d| d.animations[0].samplers[0].input = 5)),
        (
            "output count",
            Box::new(|d| d.animations[0].samplers[0].interpolation = Interpolation::CubicSpline),
        ),
        (
            "required not used",
            Box::new(|d| d.extensions_required.push("KHR_lights_punctual".into())),
        ),
        (
            "listed twice",
            Box::new(|d| d.extensions_used.push(CS_SHAPE.into())),
        ),
        ("normalized float", Box::new(|d| d.accessors[0].normalized = true)),
        (
            "matrix of ints",
            Box::new(|d| {
                d.accessors[3].component_type = ComponentType::U8;
                d.accessors[3].count = 2;
            }),
        ),
        ("min length", Box::new(|d| d.accessors[0].min = Some(vec![0.0]))),
        ("empty mesh", Box::new(|d| d.meshes[0].primitives.clear())),
        ("zero count", Box::new(|d| d.accessors[4].count = 0)),
        (
            "min version",
            Box::new(|d| d.asset.min_version = Some("2.1".into())),
        ),
    ];
    for (what, edit) in cases {
        let e = refused(edit);
        eprintln!("{what}: {e}");
    }
    // A later 2.x minor version without minVersion is read.
    let (mut doc, bin) = rich(false).into_parts();
    doc.asset.version = "2.1".into();
    assert!(Gltf::from_slice(&write_glb(&doc, &bin).unwrap()).is_ok());
}

#[test]
fn meshopt_rules() {
    let (doc, bin) = rich(true).into_parts();
    let ok = write_glb(&doc, &bin).unwrap();
    assert!(Gltf::from_slice(&ok).is_ok());
    let edit = |f: &dyn Fn(&mut Object)| {
        let mut d = doc.clone();
        match d.buffer_views[0]
            .extensions
            .get_mut("EXT_meshopt_compression")
            .unwrap()
        {
            Value::Object(o) => f(o),
            _ => panic!(),
        }
        Gltf::from_slice(&write_glb(&d, &bin).unwrap())
    };
    assert!(matches!(
        edit(&|o| {
            o.insert("count".into(), Value::uint(4));
        }),
        Err(GltfError::Invalid { .. })
    ));
    assert!(matches!(
        edit(&|o| {
            o.insert("mode".into(), Value::string("BOGUS"));
        }),
        Err(GltfError::Invalid { .. })
    ));
    assert!(matches!(
        edit(&|o| {
            o.insert("filter".into(), Value::string("QUATERNION"));
        }),
        Err(GltfError::Meshopt { .. })
    ));
    assert!(matches!(
        edit(&|o| {
            o.insert("byteLength".into(), Value::uint(9));
        }),
        Err(GltfError::Meshopt { .. })
    ));
    assert!(matches!(
        edit(&|o| {
            o.insert("byteOffset".into(), Value::uint(1 << 20));
        }),
        Err(GltfError::Invalid { .. })
    ));
    assert!(matches!(
        edit(&|o| {
            o.insert("buffer".into(), Value::uint(1));
        }),
        Err(GltfError::Invalid { .. })
    ));
    assert!(matches!(
        edit(&|o| {
            o.insert("level".into(), Value::uint(1));
        }),
        Err(GltfError::Invalid { .. })
    ));
    // The fallback buffer needs the extension to be required.
    let mut d = doc.clone();
    d.extensions_required.clear();
    assert!(Gltf::from_slice(&write_glb(&d, &bin).unwrap()).is_err());
    // A view on the fallback buffer must be compressed.
    let mut d = doc.clone();
    d.buffer_views[0].extensions.clear();
    assert!(Gltf::from_slice(&write_glb(&d, &bin).unwrap()).is_err());
}

#[test]
fn limits_are_enforced() {
    let bytes = rich(true).finish().unwrap();
    let tight = Limits {
        max_glb_bytes: bytes.len() as u64 - 1,
        ..Limits::default()
    };
    assert!(matches!(
        Gltf::from_slice_with(&bytes, &tight),
        Err(GltfError::Limit { .. })
    ));
    let tight = Limits {
        max_decoded_bytes: 16,
        ..Limits::default()
    };
    assert!(matches!(
        Gltf::from_slice_with(&bytes, &tight),
        Err(GltfError::Limit { .. })
    ));
    // Counts are bounded while the JSON is converted.
    let mut nodes = String::from(r#"{"asset":{"version":"2.0"},"nodes":["#);
    for i in 0..65_537 {
        nodes.push_str(if i == 0 { "{}" } else { ",{}" });
    }
    nodes.push_str("]}");
    let e = Gltf::from_slice(&glb(&nodes, &[])).unwrap_err();
    assert!(
        matches!(
            e,
            GltfError::Limit {
                what: "node count",
                ..
            }
        ),
        "{e}"
    );
    // The JSON value budget.
    let big = format!(
        r#"{{"asset":{{"version":"2.0"}},"extras":[{}]}}"#,
        vec!["0"; 600_000].join(",")
    );
    assert!(matches!(
        Gltf::from_slice(&glb(&big, &[])),
        Err(GltfError::Json(_))
    ));
    // An accessor count above the maximum.
    let (mut doc, bin) = rich(false).into_parts();
    doc.accessors[0].count = (1 << 24) + 1;
    assert!(matches!(
        Gltf::from_slice(&write_glb(&doc, &bin).unwrap()),
        Err(GltfError::Limit { .. })
    ));
}

fn glb(json: &str, bin: &[u8]) -> Vec<u8> {
    let mut j = json.as_bytes().to_vec();
    while !j.len().is_multiple_of(4) {
        j.push(b' ');
    }
    let mut out = Vec::new();
    let total = 12 + 8 + j.len() + if bin.is_empty() { 0 } else { 8 + bin.len() };
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(j.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&j);
    if !bin.is_empty() {
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(bin);
    }
    out
}

#[test]
fn malformed_containers_and_json() {
    assert!(Gltf::from_slice(&glb(r#"{"asset":{"version":"2.0"}}"#, &[])).is_ok());
    for bad in [
        &b""[..],
        b"glTF",
        b"glTF\x01\x00\x00\x00\x0c\x00\x00\x00",
        b"GLTF\x02\x00\x00\x00\x0c\x00\x00\x00",
        b"glTF\x02\x00\x00\x00\x0c\x00\x00\x00",
    ] {
        assert!(
            matches!(Gltf::from_slice(bad), Err(GltfError::Container(_))),
            "{bad:?}"
        );
    }
    for text in [
        r#"{"asset":{"version":"2.0"},}"#,
        r#"{"asset":{"version":2}}"#,
        r#"{"nodes":[]}"#,
        r#"{"asset":{"version":"2.0"},"nodes":{}}"#,
        r#"{"asset":{"version":"2.0"},"nodes":[{"mesh":-1}]}"#,
        r#"{"asset":{"version":"2.0"},"nodes":[{"translation":[1,2]}]}"#,
        r#"{"asset":{"version":"2.0"},"nodes":[{"translation":[1e39,0,0]}]}"#,
        r#"{"asset":{"version":"2.0"},"asset":{"version":"2.0"}}"#,
        r#"{"asset":{"version":"2.0"},"accessors":[{"componentType":5124,"count":1,"type":"SCALAR"}]}"#,
        r#"{"asset":{"version":"2.0"},"accessors":[{"componentType":5126,"count":1,"type":"VEC5"}]}"#,
        r#"{"asset":{"version":"2.0"},"extensions":{"X":1}}"#,
        r#"{"asset":{"version":"2.0"},"meshes":[{"primitives":[{"attributes":{"POSITION":0},"targets":[{}]}]}]}"#,
    ] {
        assert!(Gltf::from_slice(&glb(text, &[])).is_err(), "{text}");
    }
    // A BIN chunk without a buffer is allowed; a buffer without a BIN chunk is not.
    assert!(Gltf::from_slice(&glb(r#"{"asset":{"version":"2.0"}}"#, &[0; 4])).is_ok());
    assert!(
        Gltf::from_slice(&glb(
            r#"{"asset":{"version":"2.0"},"buffers":[{"byteLength":4}]}"#,
            &[]
        ))
        .is_err()
    );
}

#[test]
fn json_round_trip_is_exact() {
    let text = br#"{"a":[1.5,-0.0,1e-7,3,-4,"x\u0001"],"b":{"c":null,"d":true}}"#;
    let v = json::parse(text).unwrap();
    let w = json::write(&v).unwrap();
    assert_eq!(json::parse(w.as_bytes()).unwrap(), v);
    assert_eq!(
        w,
        r#"{"a":[1.5,-0.0,1e-7,3,-4,"x\u0001"],"b":{"c":null,"d":true}}"#
    );
}
