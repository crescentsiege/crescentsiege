#![cfg(test)]

use cs_formats::gltf::json::{Object, Value};
use cs_formats::gltf::meshopt::{MeshoptFilter, MeshoptMode};
use cs_formats::gltf::{
    AccessorData, AccessorSpec, CS_COLLISION, CS_MATERIAL, CS_PROGRESSIVE_MESH, ElementType, GlbBuilder,
    Material, Mesh, Primitive, write_glb,
};
use cs_formats::mesh::collision::{self, CollisionAsset, CollisionKind};
use cs_formats::mesh::{Indices, Material as ClassicMaterial};

fn builder(kind: CollisionKind, quantized: bool) -> GlbBuilder {
    let mut b = GlbBuilder::new();
    let positions = if quantized {
        AccessorSpec::new(
            AccessorData::I16(vec![0, 0, 0, 1, 0, 0, 0, 1, 0]),
            ElementType::Vec3,
        )
        .meshopt(MeshoptMode::Attributes, MeshoptFilter::None)
    } else {
        AccessorSpec::new(
            AccessorData::F32(vec![0., 0., 0., 1., 0., 0., 0., 1., 0.]),
            ElementType::Vec3,
        )
    };
    let positions = b.add_accessor(positions.vertex().bounds()).unwrap();
    let mut mesh = Mesh::default();
    for data in [AccessorData::U16(vec![2, 0, 1]), AccessorData::U32(vec![0, 2, 1])] {
        let indices = b
            .add_accessor(AccessorSpec::new(data, ElementType::Scalar).index())
            .unwrap();
        let mut primitive = Primitive::default();
        primitive.indices = Some(indices);
        primitive.attributes.insert("POSITION".into(), positions);
        primitive.extensions.insert(CS_COLLISION.into(), kind.to_json());
        mesh.primitives.push(primitive);
    }
    b.document_mut().meshes.push(mesh);
    b
}

#[test] // MESH-030, ARCH-031
fn collision_meshes_round_trip_with_both_index_widths() {
    for kind in [CollisionKind::Solid, CollisionKind::Climb] {
        for quantized in [false, true] {
            let bytes = collision::finish_glb(builder(kind, quantized)).unwrap();
            assert_eq!(bytes, collision::finish_glb(builder(kind, quantized)).unwrap());
            let asset = CollisionAsset::from_slice(&bytes).unwrap();
            let mut meshes = asset.meshes();
            assert_eq!(meshes.len(), 1);
            let mesh = meshes.next().unwrap();
            assert_eq!(mesh.kind, kind);
            assert_eq!(mesh.geometry.bounds.max, [1., 1., 0.]);
            let primitives = &mesh.geometry.primitives;
            assert_eq!(
                primitives[0].positions,
                [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]]
            );
            assert_eq!(primitives[0].indices, Indices::U16(vec![2, 0, 1]));
            assert_eq!(primitives[1].indices, Indices::U32(vec![0, 2, 1]));
            assert!(
                primitives
                    .iter()
                    .all(|p| p.material.is_none() && p.progressive.is_none())
            );
            let rewritten = asset.write_glb().unwrap();
            assert_eq!(rewritten, bytes);
            assert_eq!(CollisionAsset::from_slice(&rewritten).unwrap(), asset);
        }
    }
}

type Mutation = fn(&mut GlbBuilder);

#[test] // MESH-030
fn rejects_invalid_collision_primitives() {
    let cases: &[(&str, Mutation)] = &[
        ("kind must be", |b| {
            b.document_mut().meshes[0].primitives[0].extensions.insert(
                CS_COLLISION.into(),
                Value::Object(Object::from([("kind".into(), Value::string("water"))])),
            );
        }),
        ("same kind", |b| {
            b.document_mut().meshes[0].primitives[1]
                .extensions
                .insert(CS_COLLISION.into(), CollisionKind::Climb.to_json());
        }),
        ("needs CS_collision", |b| {
            b.document_mut().meshes[0].primitives[1]
                .extensions
                .remove(CS_COLLISION);
        }),
        ("unknown field", |b| {
            b.document_mut().meshes[0].primitives[0].extensions.insert(
                CS_COLLISION.into(),
                Value::Object(Object::from([
                    ("kind".into(), Value::string("solid")),
                    ("knd".into(), Value::string("climb")),
                ])),
            );
        }),
        ("only POSITION", |b| {
            b.document_mut().meshes[0].primitives[0]
                .attributes
                .insert("_EXTRA".into(), 0);
        }),
        ("requires indices", |b| {
            b.document_mut().meshes[0].primitives[0].indices = None;
        }),
        ("cannot have a material", |b| {
            let doc = b.document_mut();
            let mut material = Material::default();
            material
                .extensions
                .insert(CS_MATERIAL.into(), ClassicMaterial::default().to_json());
            doc.materials.push(material);
            doc.meshes[0].primitives[0].material = Some(0);
        }),
        ("progressive detail", |b| {
            b.document_mut().meshes[0].primitives[0]
                .extensions
                .insert(CS_PROGRESSIVE_MESH.into(), Value::Object(Object::new()));
        }),
    ];
    for (needle, mutate) in cases {
        let mut b = builder(CollisionKind::Solid, false);
        mutate(&mut b);
        let error = collision::finish_glb(b).unwrap_err().to_string();
        assert!(error.contains(needle), "{needle}: {error}");
    }
}

#[test] // MESH-030, ARCH-121
fn rejects_bad_index_and_non_finite_position_data() {
    let (doc, bin) = builder(CollisionKind::Solid, false).into_parts();
    for (accessor, replacement, reason) in [
        (
            0,
            f32::NAN.to_le_bytes().to_vec(),
            "POSITION values must be finite",
        ),
        (1, 3u16.to_le_bytes().to_vec(), "not below the vertex count"),
    ] {
        let mut bin = bin.clone();
        let view = doc.accessors[accessor].buffer_view.unwrap();
        let offset = doc.buffer_views[view as usize].byte_offset as usize;
        bin[offset..offset + replacement.len()].copy_from_slice(&replacement);
        let bytes = write_glb(&doc, &bin).unwrap();
        let error = collision::validate(&bytes).unwrap_err().to_string();
        assert!(error.contains(reason), "{reason}: {error}");
    }
}
