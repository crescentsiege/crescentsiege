//! Valid seed glb files for the glTF and mesh fuzz targets, built with the crate's writer, so that byte
//! patches reach deep into accepted files without a committed corpus.

use cs_formats::gltf::json::{Object, Value};
use cs_formats::gltf::meshopt::{MeshoptFilter, MeshoptMode};
use cs_formats::gltf::{
    AccessorData, AccessorSpec, Animation, AnimationSampler, CS_MATERIAL, CS_PROGRESSIVE_MESH, Channel,
    ElementType, GlbBuilder, Material, Mesh, Node, Primitive, Scene, Skin, TargetPath,
};
use cs_formats::mesh;

/// A progressive, skinned, animated mesh; `compress` selects meshopt plus quantisation.
pub fn seed(compress: bool) -> Vec<u8> {
    let mut b = GlbBuilder::new();
    let att = |s: AccessorSpec| {
        if compress {
            s.meshopt(MeshoptMode::Attributes, MeshoptFilter::None)
        } else {
            s
        }
    };
    let pos = if compress {
        AccessorSpec::new(
            AccessorData::I16((0..24).map(|i| (i * 37 % 200) as i16).collect()),
            ElementType::Vec3,
        )
        .normalized()
    } else {
        AccessorSpec::new(
            AccessorData::F32((0..24).map(|i| i as f32 * 0.5).collect()),
            ElementType::Vec3,
        )
    };
    let pos = b.add_accessor(att(pos.vertex().bounds())).expect("pos");
    let nrm = b
        .add_accessor(att(AccessorSpec::new(
            AccessorData::F32([0.0, 0.0, 1.0].repeat(8)),
            ElementType::Vec3,
        )
        .vertex()))
        .expect("nrm");
    let scale = b
        .add_accessor(att(AccessorSpec::new(
            AccessorData::F32(vec![0.5; 8]),
            ElementType::Scalar,
        )
        .vertex()))
        .expect("scale");
    let uv = b
        .add_accessor(att(AccessorSpec::new(
            AccessorData::U16((0..16).map(|i| i * 4000).collect()),
            ElementType::Vec2,
        )
        .vertex()
        .normalized()))
        .expect("uv");
    let joints = b
        .add_accessor(att(AccessorSpec::new(
            AccessorData::U8(vec![0, 1, 0, 0].repeat(8)),
            ElementType::Vec4,
        )
        .vertex()))
        .expect("joints");
    let weights = b
        .add_accessor(att(AccessorSpec::new(
            AccessorData::F32([0.75, 0.25, 0.0, 0.0].repeat(8)),
            ElementType::Vec4,
        )
        .vertex()))
        .expect("weights");
    let indices: Vec<u32> = vec![0, 1, 2, 0, 2, 2, 2, 1, 1, 3, 2, 0, 5, 5, 5];
    let mut ispec = AccessorSpec::new(
        AccessorData::U16(indices.iter().map(|v| *v as u16).collect()),
        ElementType::Scalar,
    )
    .index();
    if compress {
        ispec = ispec.meshopt(MeshoptMode::Indices, MeshoptFilter::None);
    }
    let idx = b.add_accessor(ispec).expect("idx");
    let steps = [
        mesh::Step {
            indices_added: 3,
            vertices_added: 1,
            positions_start: 0,
            positions_count: 1,
            collapse_target: 2,
            must_continue: false,
        },
        mesh::Step {
            indices_added: 3,
            vertices_added: 1,
            positions_start: 1,
            positions_count: 1,
            collapse_target: 1,
            must_continue: true,
        },
        mesh::Step {
            indices_added: 3,
            vertices_added: 1,
            positions_start: 2,
            positions_count: 2,
            collapse_target: 2,
            must_continue: false,
        },
        mesh::Step {
            indices_added: 3,
            vertices_added: 2,
            positions_start: 4,
            positions_count: 2,
            collapse_target: 5,
            must_continue: false,
        },
    ];
    let st = b
        .add_accessor(att(AccessorSpec::new(
            AccessorData::U32(mesh::steps_to_words(&steps)),
            ElementType::Scalar,
        )))
        .expect("steps");
    let ps = b
        .add_accessor(AccessorSpec::new(
            AccessorData::U32(vec![5, 8, 10, 4, 13, 14]),
            ElementType::Scalar,
        ))
        .expect("positions");
    let lod = [
        mesh::LodEntry {
            distance_value: 10.0,
            vertex_count: 8,
        },
        mesh::LodEntry {
            distance_value: 40.0,
            vertex_count: 3,
        },
    ];
    let ld = b
        .add_accessor(AccessorSpec::new(
            AccessorData::U32(mesh::lod_to_words(&lod)),
            ElementType::Scalar,
        ))
        .expect("lod");
    let mut ibm = Vec::new();
    for t in [0.0f32, -1.0] {
        ibm.extend_from_slice(&[
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, t, 0.0, 1.0,
        ]);
    }
    let ibm = b
        .add_accessor(AccessorSpec::new(AccessorData::F32(ibm), ElementType::Mat4))
        .expect("ibm");
    let times = b
        .add_accessor(AccessorSpec::new(AccessorData::F32(vec![0.0, 1.0]), ElementType::Scalar).bounds())
        .expect("times");
    let rot = b
        .add_accessor(att(AccessorSpec::new(
            AccessorData::F32(vec![0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0]),
            ElementType::Vec4,
        )))
        .expect("rot");

    let doc = b.document_mut();
    let mut ext = Object::new();
    for (k, v) in [
        ("min_vertices", 3),
        ("min_indices", 3),
        ("steps", st),
        ("positions", ps),
        ("lod", ld),
    ] {
        ext.insert(k.into(), Value::uint(u64::from(v)));
    }
    let mut p = Primitive::default();
    for (k, v) in [
        ("POSITION", pos),
        ("NORMAL", nrm),
        (mesh::CS_NORMAL_SCALE, scale),
        ("TEXCOORD_0", uv),
        ("JOINTS_0", joints),
        ("WEIGHTS_0", weights),
    ] {
        p.attributes.insert(k.into(), v);
    }
    p.indices = Some(idx);
    p.material = Some(0);
    p.extensions
        .insert(CS_PROGRESSIVE_MESH.into(), Value::Object(ext));
    let mut m = Mesh::default();
    m.primitives.push(p);
    doc.meshes.push(m);
    let mut mat = Material::default();
    let mut cm = mesh::Material::default();
    cm.texture = mesh::TextureSource::Frames {
        fps: 12.0,
        frames: vec![Some("fx/a.ktx2".into()), None],
    };
    cm.blend = mesh::Blend::Factors {
        src: mesh::BlendFactor::SrcAlpha,
        dst: mesh::BlendFactor::One,
    };
    cm.alpha_test = Some(mesh::AlphaTest::Compare(mesh::Comparison::Greater, 0.0));
    mat.extensions.insert(CS_MATERIAL.into(), cm.to_json());
    doc.materials.push(mat);
    let mut root = Node::default();
    root.children = vec![1, 2];
    let mut joint = Node::default();
    joint.translation = Some([0.0, 1.0, 0.0]);
    let mut skinned = Node::default();
    skinned.mesh = Some(0);
    skinned.skin = Some(0);
    let mut joint2 = Node::default();
    joint2.rotation = Some([0.0, 0.0, 0.0, 1.0]);
    joint.children = vec![3];
    doc.nodes = vec![root, joint, skinned, joint2];
    let mut s = Scene::default();
    s.nodes.push(0);
    doc.scenes.push(s);
    doc.scene = Some(0);
    let mut skin = Skin::default();
    skin.joints = vec![1, 3];
    skin.inverse_bind_matrices = Some(ibm);
    doc.skins.push(skin);
    let mut anim = Animation::default();
    let mut sampler = AnimationSampler::default();
    sampler.input = times;
    sampler.output = rot;
    anim.samplers.push(sampler);
    let mut ch = Channel::default();
    ch.target.node = Some(3);
    ch.target.path = TargetPath::Rotation;
    anim.channels.push(ch);
    doc.animations.push(anim);
    b.require_extension(CS_PROGRESSIVE_MESH);
    b.require_extension(CS_MATERIAL);
    b.finish().expect("seed glb")
}

/// Applies `data` as 3-byte patches (offset, xor) to `seed`, optionally truncating.
pub fn patch(seed: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = seed.to_vec();
    if out.is_empty() {
        return out;
    }
    for p in data.chunks_exact(3) {
        let at = usize::from(u16::from_le_bytes([p[0], p[1]])) % out.len();
        out[at] ^= p[2];
    }
    if data.len() % 3 == 1 {
        out.truncate(out.len().saturating_sub(usize::from(data[0])));
    }
    out
}
