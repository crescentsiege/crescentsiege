//! T-MESH-01 (MESH-001, MESH-002, MESH-005, MESH-007): synthetic glb files written with the crate's
//! writer, covering each attribute, both index sizes, quantised and meshopt-compressed data and a
//! non-indexed primitive, load with the expected values; files with an unsupported required extension,
//! out-of-bound accessors and other broken rules are refused.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use cs_formats::gltf::json::{self, Value};
use cs_formats::gltf::meshopt::{MeshoptFilter, MeshoptMode};
use cs_formats::gltf::{
    AccessorData, AccessorSpec, CS_MATERIAL, Document, ElementType, GlbBuilder, Gltf, GltfError, Mesh, Node,
    Primitive, Scene, write_glb,
};
use cs_formats::mesh::{self, Indices, Material, MeshAsset, MeshError};

const POS: [[f32; 3]; 4] = [
    [0.0, 0.0, 0.0],
    [1.0, 0.0, 0.0],
    [1.0, 2.0, 0.0],
    [0.0, 2.0, -0.5],
];
const NRM: [[f32; 3]; 4] = [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.6, 0.8, 0.0]];
const SCALE: [f32; 4] = [1.0, 0.5, 2.0, 0.0];
const UV0: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
const UV1: [[f32; 2]; 4] = [[0.5, 0.5], [0.25, 0.75], [0.0, 1.0], [1.0, 0.0]];
const COLOR: [[u8; 4]; 4] = [
    [255, 0, 0, 255],
    [0, 255, 0, 128],
    [0, 0, 255, 0],
    [51, 102, 153, 204],
];
const JOINTS: [[u8; 4]; 4] = [[0, 1, 2, 3], [3, 2, 1, 0], [0, 0, 0, 0], [7, 6, 5, 4]];
const WEIGHTS: [[f32; 4]; 4] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.5, 0.5, 0.0, 0.0],
    [0.25; 4],
    [0.1, 0.2, 0.3, 0.4],
];
const IDX: [u32; 6] = [0, 1, 2, 0, 2, 3];

#[derive(Clone, Copy, PartialEq)]
enum Store {
    Plain,
    Quantized,
    Meshopt,
    QuantizedMeshopt,
}

fn flat<const N: usize>(v: &[[f32; N]]) -> Vec<f32> {
    v.iter().flatten().copied().collect()
}

fn spec(data: AccessorData, et: ElementType, store: Store) -> AccessorSpec {
    let s = AccessorSpec::new(data, et).vertex();
    if matches!(store, Store::Meshopt | Store::QuantizedMeshopt) {
        s.meshopt(MeshoptMode::Attributes, MeshoptFilter::None)
    } else {
        s
    }
}

fn q16n(v: f32) -> i16 {
    (v * 32767.0).round() as i16
}

/// A one-primitive mesh with every MESH-005 attribute.
fn build(store: Store, index: Option<(bool, Option<MeshoptMode>)>) -> GlbBuilder {
    let mut b = GlbBuilder::new();
    let quant = matches!(store, Store::Quantized | Store::QuantizedMeshopt);
    let pos = if quant {
        b.add_accessor(
            spec(
                AccessorData::I16(POS.iter().flatten().map(|v| (v * 1000.0) as i16).collect()),
                ElementType::Vec3,
                store,
            )
            .bounds(),
        )
    } else {
        b.add_accessor(spec(AccessorData::F32(flat(&POS)), ElementType::Vec3, store).bounds())
    }
    .unwrap();
    let nrm = if quant {
        b.add_accessor(
            spec(
                AccessorData::I16(NRM.iter().flatten().map(|v| q16n(*v)).collect()),
                ElementType::Vec3,
                store,
            )
            .normalized(),
        )
    } else {
        b.add_accessor(spec(AccessorData::F32(flat(&NRM)), ElementType::Vec3, store))
    }
    .unwrap();
    let scale = b
        .add_accessor(spec(
            AccessorData::F32(SCALE.to_vec()),
            ElementType::Scalar,
            store,
        ))
        .unwrap();
    let uv0 = if quant {
        b.add_accessor(
            spec(
                AccessorData::U16(UV0.iter().flatten().map(|v| (v * 65535.0) as u16).collect()),
                ElementType::Vec2,
                store,
            )
            .normalized(),
        )
    } else {
        b.add_accessor(spec(AccessorData::F32(flat(&UV0)), ElementType::Vec2, store))
    }
    .unwrap();
    let uv1 = if quant {
        // Non-normalized integer UVs, allowed by KHR_mesh_quantization.
        b.add_accessor(spec(
            AccessorData::I8(UV1.iter().flatten().map(|v| (v * 4.0) as i8).collect()),
            ElementType::Vec2,
            store,
        ))
    } else {
        b.add_accessor(spec(AccessorData::F32(flat(&UV1)), ElementType::Vec2, store))
    }
    .unwrap();
    let color = b
        .add_accessor(
            spec(
                AccessorData::U8(COLOR.iter().flatten().copied().collect()),
                ElementType::Vec4,
                store,
            )
            .normalized(),
        )
        .unwrap();
    let joints = b
        .add_accessor(spec(
            AccessorData::U8(JOINTS.iter().flatten().copied().collect()),
            ElementType::Vec4,
            store,
        ))
        .unwrap();
    let weights = b
        .add_accessor(spec(AccessorData::F32(flat(&WEIGHTS)), ElementType::Vec4, store))
        .unwrap();
    let indices = index.map(|(wide, mode)| {
        let data = if wide {
            AccessorData::U32(IDX.to_vec())
        } else {
            AccessorData::U16(IDX.iter().map(|v| *v as u16).collect())
        };
        let mut s = AccessorSpec::new(data, ElementType::Scalar).index();
        if let Some(m) = mode {
            s = s.meshopt(m, MeshoptFilter::None);
        }
        b.add_accessor(s).unwrap()
    });
    let doc = b.document_mut();
    let mut p = Primitive::default();
    for (k, v) in [
        ("POSITION", pos),
        ("NORMAL", nrm),
        (mesh::CS_NORMAL_SCALE, scale),
        ("TEXCOORD_0", uv0),
        ("TEXCOORD_1", uv1),
        ("COLOR_0", color),
        ("JOINTS_0", joints),
        ("WEIGHTS_0", weights),
    ] {
        p.attributes.insert(k.to_owned(), v);
    }
    p.indices = indices;
    p.material = Some(0);
    finish_doc(doc, p);
    b
}

fn finish_doc(doc: &mut Document, p: Primitive) {
    let mut m = Mesh::default();
    m.name = Some("quad".into());
    m.primitives.push(p);
    doc.meshes.push(m);
    let mut n = Node::default();
    n.mesh = Some(0);
    doc.nodes.push(n);
    let mut s = Scene::default();
    s.nodes.push(0);
    doc.scenes.push(s);
    doc.scene = Some(0);
    let mut mat = cs_formats::gltf::Material::default();
    mat.extensions
        .insert(CS_MATERIAL.into(), Material::default().to_json());
    doc.materials.push(mat);
}

fn close(a: &[f32], b: &[f32], tol: f32) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() <= tol)
}

fn check(asset: &MeshAsset, store: Store) {
    let p = &asset.meshes()[0].primitives[0];
    let quant = matches!(store, Store::Quantized | Store::QuantizedMeshopt);
    if quant {
        let want: Vec<f32> = POS
            .iter()
            .flatten()
            .map(|v| f32::from((v * 1000.0) as i16))
            .collect();
        assert_eq!(flat(&p.positions), want);
        assert!(close(&flat(p.normals.as_ref().unwrap()), &flat(&NRM), 1e-4));
        assert!(close(&flat(p.uv0.as_ref().unwrap()), &flat(&UV0), 1e-4));
        let want: Vec<f32> = UV1.iter().flatten().map(|v| f32::from((v * 4.0) as i8)).collect();
        assert_eq!(flat(p.uv1.as_ref().unwrap()), want);
    } else {
        assert_eq!(p.positions, POS.to_vec());
        assert_eq!(p.normals.as_ref().unwrap(), &NRM.to_vec());
        assert_eq!(p.uv0.as_ref().unwrap(), &UV0.to_vec());
        assert_eq!(p.uv1.as_ref().unwrap(), &UV1.to_vec());
        assert_eq!(p.bounds.min, [0.0, 0.0, -0.5]);
        assert_eq!(p.bounds.max, [1.0, 2.0, 0.0]);
        assert!((p.bounds.radius() - (1.0f32 + 4.0 + 0.25).sqrt() / 2.0).abs() < 1e-6);
    }
    assert_eq!(p.normal_scales.as_ref().unwrap(), &SCALE.to_vec());
    let want: Vec<f32> = COLOR.iter().flatten().map(|c| f32::from(*c) / 255.0).collect();
    assert_eq!(flat(p.colors.as_ref().unwrap()), want);
    let want: Vec<[u16; 4]> = JOINTS.iter().map(|j| j.map(u16::from)).collect();
    assert_eq!(p.joints.as_ref().unwrap(), &want);
    assert_eq!(p.weights.as_ref().unwrap(), &WEIGHTS.to_vec());
    assert_eq!(p.material, Some(0));
    assert_eq!(asset.materials(), &[Material::default()]);
}

#[test]
fn t_mesh_01_every_attribute_u16_indices() {
    let bytes = build(Store::Plain, Some((false, None))).finish().unwrap();
    let asset = MeshAsset::from_slice(&bytes).unwrap();
    check(&asset, Store::Plain);
    assert_eq!(
        asset.meshes()[0].primitives[0].indices,
        Indices::U16(IDX.iter().map(|v| *v as u16).collect())
    );
    let info = mesh::validate(&bytes).unwrap();
    assert_eq!(
        (info.format_version, info.meshes, info.primitives, info.vertices),
        (3, 1, 1, 4)
    );
    assert_eq!((info.materials, info.progressive), (1, 0));
}

#[test]
fn t_mesh_01_u32_indices() {
    let bytes = build(Store::Plain, Some((true, None))).finish().unwrap();
    let asset = MeshAsset::from_slice(&bytes).unwrap();
    check(&asset, Store::Plain);
    assert_eq!(
        asset.meshes()[0].primitives[0].indices,
        Indices::U32(IDX.to_vec())
    );
}

#[test]
fn t_mesh_01_non_indexed_triangle_list() {
    let mut b = GlbBuilder::new();
    let pos: Vec<f32> = (0..6).flat_map(|i| [i as f32, 0.0, 0.0]).collect();
    let a = b
        .add_accessor(
            AccessorSpec::new(AccessorData::F32(pos.clone()), ElementType::Vec3)
                .vertex()
                .bounds(),
        )
        .unwrap();
    let mut p = Primitive::default();
    p.attributes.insert("POSITION".into(), a);
    finish_doc(b.document_mut(), p);
    let asset = MeshAsset::from_slice(&b.finish().unwrap()).unwrap();
    let prim = &asset.meshes()[0].primitives[0];
    assert_eq!(prim.indices, Indices::None);
    assert_eq!(flat(&prim.positions), pos);
    assert_eq!(prim.material, None);
}

#[test]
fn t_mesh_01_quantized() {
    let b = build(Store::Quantized, Some((false, None)));
    let bytes = b.finish().unwrap();
    let gltf = Gltf::from_slice(&bytes).unwrap();
    assert!(
        gltf.document()
            .extensions_required
            .iter()
            .any(|e| e == "KHR_mesh_quantization")
    );
    check(&MeshAsset::from_gltf(gltf).unwrap(), Store::Quantized);
}

#[test]
fn t_mesh_01_meshopt_every_mode() {
    for mode in [MeshoptMode::Triangles, MeshoptMode::Indices] {
        for wide in [false, true] {
            let bytes = build(Store::Meshopt, Some((wide, Some(mode)))).finish().unwrap();
            let gltf = Gltf::from_slice(&bytes).unwrap();
            let doc = gltf.document();
            assert!(
                doc.extensions_required
                    .iter()
                    .any(|e| e == "EXT_meshopt_compression")
            );
            assert!(
                doc.buffer_views
                    .iter()
                    .all(|v| v.extensions.contains_key("EXT_meshopt_compression"))
            );
            let asset = MeshAsset::from_gltf(gltf).unwrap();
            check(&asset, Store::Meshopt);
            assert_eq!(asset.meshes()[0].primitives[0].indices.to_u32(), IDX.to_vec());
        }
    }
}

#[test]
fn t_mesh_01_quantized_and_meshopt() {
    let bytes = build(
        Store::QuantizedMeshopt,
        Some((false, Some(MeshoptMode::Triangles))),
    )
    .finish()
    .unwrap();
    let plain =
        MeshAsset::from_slice(&build(Store::Quantized, Some((false, None))).finish().unwrap()).unwrap();
    let packed = MeshAsset::from_slice(&bytes).unwrap();
    check(&packed, Store::QuantizedMeshopt);
    assert_eq!(packed.meshes(), plain.meshes());
}

#[test]
fn t_mesh_01_vec3_colour_gets_alpha_one() {
    let mut b = GlbBuilder::new();
    let pos = b
        .add_accessor(
            AccessorSpec::new(AccessorData::F32(flat(&POS[..3])), ElementType::Vec3)
                .vertex()
                .bounds(),
        )
        .unwrap();
    let col = b
        .add_accessor(AccessorSpec::new(AccessorData::F32(vec![0.5; 9]), ElementType::Vec3).vertex())
        .unwrap();
    let mut p = Primitive::default();
    p.attributes.insert("POSITION".into(), pos);
    p.attributes.insert("COLOR_0".into(), col);
    finish_doc(b.document_mut(), p);
    let asset = MeshAsset::from_slice(&b.finish().unwrap()).unwrap();
    assert_eq!(
        asset.meshes()[0].primitives[0].colors.as_ref().unwrap(),
        &vec![[0.5, 0.5, 0.5, 1.0]; 3]
    );
}

type Edit = Box<dyn FnOnce(&mut Document, &mut Vec<u8>)>;

/// Builds the plain test file, lets `edit` change its document, and writes it without checks.
fn edited(edit: impl FnOnce(&mut Document, &mut Vec<u8>)) -> Vec<u8> {
    let (mut doc, mut bin) = build(Store::Plain, Some((false, None))).into_parts();
    edit(&mut doc, &mut bin);
    write_glb(&doc, &bin).unwrap()
}

fn gltf_err(bytes: &[u8]) -> GltfError {
    match MeshAsset::from_slice(bytes) {
        Err(MeshError::Gltf(e)) => e,
        other => panic!("expected a glTF error, got {other:?}"),
    }
}

#[test]
fn t_mesh_01_unsupported_required_extension_is_refused() {
    let bytes = edited(|d, _| {
        d.extensions_used.push("KHR_draco_mesh_compression".into());
        d.extensions_required.push("KHR_draco_mesh_compression".into());
    });
    assert_eq!(
        gltf_err(&bytes),
        GltfError::UnsupportedExtension("KHR_draco_mesh_compression".into())
    );
    // Only used (not required): accepted, ignored.
    let bytes = edited(|d, _| d.extensions_used.push("KHR_materials_emissive_strength".into()));
    assert!(MeshAsset::from_slice(&bytes).is_ok());
    // Every supported extension may be required.
    let bytes = edited(|d, _| {
        for e in cs_formats::gltf::SUPPORTED_EXTENSIONS {
            if !d.extensions_used.iter().any(|u| u == e) {
                d.extensions_used.push((*e).into());
            }
            d.extensions_required.push((*e).into());
        }
    });
    assert!(MeshAsset::from_slice(&bytes).is_ok());
}

#[test]
fn t_mesh_01_out_of_bound_accessors_are_refused() {
    let cases: Vec<(&str, Edit)> = vec![
        ("count", Box::new(|d, _| d.accessors[0].count += 1)),
        ("offset", Box::new(|d, _| d.accessors[2].byte_offset = 4)),
        ("view", Box::new(|d, _| d.accessors[1].buffer_view = Some(99))),
        (
            "view length",
            Box::new(|d, _| d.buffer_views[0].byte_length += 4096),
        ),
        ("buffer length", Box::new(|d, _| d.buffers[0].byte_length += 64)),
        ("stride", Box::new(|d, _| d.buffer_views[0].byte_stride = Some(8))),
        (
            "index value",
            Box::new(|d, b| {
                let off = d.buffer_views[8].byte_offset as usize;
                b[off..off + 2].copy_from_slice(&9u16.to_le_bytes());
            }),
        ),
        (
            "attribute accessor",
            Box::new(|d, _| {
                d.meshes[0].primitives[0]
                    .attributes
                    .insert("TEXCOORD_0".into(), 50);
            }),
        ),
        (
            "material",
            Box::new(|d, _| d.meshes[0].primitives[0].material = Some(3)),
        ),
        ("node mesh", Box::new(|d, _| d.nodes[0].mesh = Some(2))),
    ];
    for (what, edit) in cases {
        let bytes = edited(edit);
        let e = gltf_err(&bytes);
        eprintln!("{what}: {e}");
        assert!(matches!(e, GltfError::Invalid { .. }), "{what}: {e}");
    }
}

#[test]
fn other_glb_rules_are_refused() {
    let cases: Vec<(&str, Edit)> = vec![
        ("lines", Box::new(|d, _| d.meshes[0].primitives[0].mode = Some(1))),
        (
            "u8 indices",
            Box::new(|d, _| d.accessors[8].component_type = cs_formats::gltf::ComponentType::U8),
        ),
        ("index count", Box::new(|d, _| d.accessors[8].count = 5)),
        ("POSITION bounds", Box::new(|d, _| d.accessors[0].min = None)),
        (
            "quantized without extension",
            Box::new(|d, _| {
                d.accessors[3].component_type = cs_formats::gltf::ComponentType::U16;
                d.accessors[3].normalized = false;
            }),
        ),
        (
            "attribute type",
            Box::new(|d, _| d.accessors[1].element_type = ElementType::Vec2),
        ),
        (
            "unknown semantic",
            Box::new(|d, _| {
                d.meshes[0].primitives[0].attributes.insert("FOO".into(), 2);
            }),
        ),
        ("uri", Box::new(|d, _| d.buffers[0].uri = Some("data.bin".into()))),
        (
            "undeclared extension",
            Box::new(|d, _| {
                d.nodes[0]
                    .extensions
                    .insert("CS_shape".into(), Value::Object(Default::default()));
            }),
        ),
        ("version", Box::new(|d, _| d.asset.version = "1.0".into())),
    ];
    for (what, edit) in cases {
        let bytes = edited(edit);
        let e = MeshAsset::from_slice(&bytes).expect_err(what);
        eprintln!("{what}: {e}");
    }
}

#[test]
fn embedded_images_are_refused_and_external_ones_ignored() {
    let (doc, bin) = build(Store::Plain, Some((false, None))).into_parts();
    let mut v = doc.to_json();
    let with = |v: &mut Value, img: &str| {
        let Value::Object(o) = v else { panic!() };
        o.insert("images".into(), json::parse(img.as_bytes()).unwrap());
        o.insert("textures".into(), json::parse(br#"[{"source":0}]"#).unwrap());
        o.insert("samplers".into(), json::parse(br#"[{}]"#).unwrap());
    };
    let glb = |v: &Value| raw_glb(&json::write(v).unwrap(), &bin);
    with(&mut v, r#"[{"bufferView":0,"mimeType":"image/png"}]"#);
    assert_eq!(gltf_err(&glb(&v)), GltfError::EmbeddedImage(0));
    with(
        &mut v,
        r#"[{"uri":"a.png"},{"uri":"DATA:image/png;base64,AAAA"}]"#,
    );
    assert_eq!(gltf_err(&glb(&v)), GltfError::EmbeddedImage(1));
    with(&mut v, r#"[{"uri":"textures/a.ktx2"}]"#);
    assert!(MeshAsset::from_slice(&glb(&v)).is_ok());
}

/// A glb from JSON text and BIN data, built by hand.
fn raw_glb(json: &str, bin: &[u8]) -> Vec<u8> {
    let mut j = json.as_bytes().to_vec();
    while !j.len().is_multiple_of(4) {
        j.push(b' ');
    }
    let mut b = bin.to_vec();
    while !b.len().is_multiple_of(4) {
        b.push(0);
    }
    let total = 12 + 8 + j.len() + 8 + b.len();
    let mut out = Vec::new();
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(j.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&j);
    out.extend_from_slice(&(b.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&b);
    out
}

#[test]
fn mesh_rules_are_refused() {
    // NORMAL must be a unit vector (MESH-006).
    let bytes = edited(|d, b| {
        let off = d.buffer_views[1].byte_offset as usize;
        b[off..off + 4].copy_from_slice(&0.5f32.to_le_bytes());
    });
    assert!(matches!(
        MeshAsset::from_slice(&bytes),
        Err(MeshError::Primitive { .. })
    ));
    // _CS_NORMAL_SCALE must be SCALAR FLOAT and not negative.
    let bytes = edited(|d, b| {
        let off = d.buffer_views[2].byte_offset as usize;
        b[off..off + 4].copy_from_slice(&(-1.0f32).to_le_bytes());
    });
    assert!(matches!(
        MeshAsset::from_slice(&bytes),
        Err(MeshError::Primitive { .. })
    ));
    // POSITION is required.
    let bytes = edited(|d, _| {
        d.meshes[0].primitives[0].attributes.remove("POSITION");
    });
    assert!(matches!(
        MeshAsset::from_slice(&bytes),
        Err(MeshError::Primitive { .. })
    ));
    // Every material is a classic material.
    let bytes = edited(|d, _| d.materials[0].extensions.clear());
    let e = MeshAsset::from_slice(&bytes).unwrap_err();
    assert!(matches!(e, MeshError::Material { index: 0, .. }), "{e}");
    let bytes = edited(|d, _| {
        d.materials[0]
            .extensions
            .insert(CS_MATERIAL.into(), json::parse(br#"{"lit":"yes"}"#).unwrap());
    });
    let e = MeshAsset::from_slice(&bytes).unwrap_err();
    assert_eq!(
        e.to_string(),
        "materials[0]: CS_material.lit: must be true or false"
    );
}

#[test]
fn garbage_is_refused_without_panicking() {
    let bytes = build(Store::Meshopt, Some((false, Some(MeshoptMode::Triangles))))
        .finish()
        .unwrap();
    for cut in [0, 4, 12, 20, bytes.len() / 2, bytes.len() - 4] {
        assert!(MeshAsset::from_slice(&bytes[..cut]).is_err());
    }
    let mut flipped = bytes.clone();
    for i in (24..flipped.len()).step_by(7) {
        flipped[i] ^= 0x5a;
        let _ = MeshAsset::from_slice(&flipped);
    }
}
