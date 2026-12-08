#![cfg(test)]

#[path = "../fuzz/fuzz_targets/shape_seed.rs"]
mod fixture;

use cs_formats::gltf::json::{Object, Value};
use cs_formats::gltf::{
    CS_MATERIAL, CS_PART, CS_SHAPE, GlbBuilder, Gltf, Interpolation, Limits, Node, write_glb,
};
use cs_formats::mesh::collision::CollisionKind;
use cs_formats::shape::{self, EvaluationError, ShapeAsset, ShapeRoot, Transform};

#[test] // T-MESH-05, ARCH-031
fn shape_writer_is_valid_deterministic_and_round_trips() {
    for compressed in [false, true] {
        let bytes = shape::finish_glb(fixture::builder(compressed)).unwrap();
        assert_eq!(bytes, shape::finish_glb(fixture::builder(compressed)).unwrap());
        let asset = ShapeAsset::from_slice(&bytes).unwrap();
        assert_eq!(asset.root_node(), 0);
        assert_eq!(asset.parts().len(), 3);
        let doc = asset.mesh_asset().gltf().document();
        assert!(shape::is_shape(doc));
        assert_eq!(asset.write_glb().unwrap(), bytes);
        assert_eq!(
            ShapeAsset::from_slice(&asset.write_glb().unwrap()).unwrap(),
            asset
        );
        shape::validate(&bytes).unwrap();
    }
}

#[test] // T-MESH-05
fn static_shape_and_scene_root_detection() {
    let mut b = fixture::builder(false);
    let doc = b.document_mut();
    doc.scene = None;
    doc.animations.clear();
    doc.scenes[0].nodes = vec![0];
    doc.nodes[0]
        .extensions
        .insert(CS_SHAPE.into(), ShapeRoot::default().to_json());
    doc.nodes[0].children.pop();
    let bytes = shape::finish_glb(b).unwrap();
    let asset = ShapeAsset::from_slice(&bytes).unwrap();
    assert!(asset.animation().is_none());
    assert!(asset.collision(CollisionKind::Solid).is_none());
    assert_eq!(asset.root_at(9.0).unwrap(), asset.bind_transform());
    assert_eq!(asset.root_at(f64::NAN), Err(EvaluationError::Time));
    assert_eq!(
        asset.evaluate(0., Transform::default(), [f32::NAN; 3], |_| 0.),
        Err(EvaluationError::Camera)
    );
    assert_eq!(
        asset.evaluate(0., Transform::default(), [0.; 3], |_| f64::NAN),
        Err(EvaluationError::Sway)
    );

    let mut b = fixture::builder(false);
    let doc = b.document_mut();
    let shape = doc.nodes[0].extensions.remove(CS_SHAPE).unwrap();
    doc.nodes[1].extensions.insert(CS_SHAPE.into(), shape);
    let gltf = Gltf::from_slice(&b.finish().unwrap()).unwrap();
    assert!(!shape::is_shape(gltf.document()));
    assert!(
        ShapeAsset::from_gltf(gltf)
            .unwrap_err()
            .to_string()
            .contains("root of the selected scene")
    );
}

type Mutation = fn(&mut GlbBuilder);

#[test] // T-MESH-05, MESH-040 to MESH-043 refusal cases.
fn rejects_invalid_shape_rules() {
    let cases: &[(&str, Mutation)] = &[
        ("exactly one", |b| {
            b.document_mut().nodes[5]
                .extensions
                .insert(CS_SHAPE.into(), ShapeRoot::default().to_json());
        }),
        ("root is a TRS", |b| {
            b.document_mut().nodes[0].mesh = Some(0);
        }),
        ("translation-only", |b| {
            b.document_mut().nodes[1].scale = Some([2., 1., 1.]);
        }),
        ("part needs a mesh", |b| {
            b.document_mut().nodes[1].mesh = None;
        }),
        ("share one material", |b| {
            let doc = b.document_mut();
            let mut other = doc.meshes[0].primitives[0].clone();
            other.material = None;
            doc.meshes[0].primitives.push(other);
        }),
        ("no CS_material", |b| {
            b.document_mut().materials[0].extensions.remove(CS_MATERIAL);
        }),
        ("node 99 does not exist", |b| {
            b.document_mut().nodes[0].extensions.insert(
                CS_SHAPE.into(),
                ShapeRoot {
                    collision: Some(99),
                    climb: Some(5),
                }
                .to_json(),
            );
        }),
        ("must carry a Solid", |b| {
            b.document_mut().nodes[0].extensions.insert(
                CS_SHAPE.into(),
                ShapeRoot {
                    collision: Some(5),
                    climb: None,
                }
                .to_json(),
            );
        }),
        ("cannot be a drawable part", |b| {
            b.document_mut().nodes[1].mesh = Some(1);
        }),
        ("may only root", |b| {
            let doc = b.document_mut();
            doc.nodes.push(Node::default());
            doc.scenes[0].nodes.push(6);
        }),
        ("face_camera_y", |b| {
            b.document_mut().nodes[2].extensions.insert(
                CS_PART.into(),
                Value::Object(Object::from([("face_camera_y".into(), Value::uint(1))])),
            );
        }),
        ("face_axis", |b| {
            b.document_mut().nodes[2].extensions.insert(
                CS_PART.into(),
                Value::Object(Object::from([(
                    "face_axis".into(),
                    Value::String("plus_x".into()),
                )])),
            );
        }),
        ("retarget_max", |b| {
            let part = cs_formats::shape::PartBehavior {
                sway: Some(cs_formats::shape::Sway {
                    angles: [1., 0., 0.],
                    retarget_max: -1.,
                }),
                ..Default::default()
            };
            b.document_mut().nodes[3]
                .extensions
                .insert(CS_PART.into(), part.to_json());
        }),
        ("must target the root", |b| {
            b.document_mut().animations[0].channels[0].target.node = Some(1);
        }),
        ("requires LINEAR", |b| {
            b.document_mut().animations[0].samplers[0].interpolation = Interpolation::Step;
        }),
        ("one root animation", |b| {
            let doc = b.document_mut();
            doc.animations.push(doc.animations[0].clone());
        }),
    ];
    for (needle, mutate) in cases {
        let mut b = fixture::builder(false);
        mutate(&mut b);
        let bytes = b.finish().unwrap();
        let err = shape::validate(&bytes).unwrap_err().to_string();
        assert!(err.contains(needle), "{needle}: {err}");
    }
}

#[test] // ARCH-121: validate key payloads after glTF validation.
fn rejects_invalid_animation_accessor_data() {
    for (sampler, output, word, value, reason) in [
        (0, false, 1, 0.0, "strictly increasing"),
        (0, false, 0, -1.0, "non-negative"),
        (0, false, 1, f32::NAN, "finite"),
        (0, true, 0, f32::INFINITY, "key values must be finite"),
        (1, true, 3, 0., "unit quaternions"),
    ] {
        let (doc, mut bin) = fixture::builder(false).into_parts();
        let track = &doc.animations[0].samplers[sampler];
        let index = if output { track.output } else { track.input };
        let accessor = &doc.accessors[index as usize];
        let view = &doc.buffer_views[accessor.buffer_view.unwrap() as usize];
        let offset = view.byte_offset as usize + word * 4;
        bin[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        let bytes = write_glb(&doc, &bin).unwrap();
        let error = shape::validate(&bytes).unwrap_err().to_string();
        assert!(error.contains(reason), "{reason}: {error}");
    }
}

#[test] // ARCH-121: repeated references cannot bypass the cumulative decoded data limit.
fn limits_decoded_copies() {
    let bytes = shape::finish_glb(fixture::builder(false)).unwrap();
    let result = ShapeAsset::from_slice_with(
        &bytes,
        &Limits {
            max_glb_bytes: 65_536,
            max_decoded_bytes: 128,
        },
    );
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("decoded mesh and animation data")
    );
}
