//! Parts (spec 15 §3, CHR-020 to CHR-023): T-CHR-03 (data side) and the part rules. Synthetic glb files
//! written with the crate's part writer, some then edited through the shared glTF layer to break a rule.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::BTreeMap;

use cs_formats::character::descriptor::{JointNames, JointProblem, JointRef};
use cs_formats::character::part::{self, IDENTITY, LOD_COUNT, PartData, PartError, PartJoint, PartPrimitive};
use cs_formats::gltf::json::{Object, Value};
use cs_formats::gltf::{CS_PART_SKIN, CS_PROGRESSIVE_MESH, Gltf, write_glb};
use cs_formats::mesh::{Indices, Material, MeshError};

const POS: [[f32; 3]; 4] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 2.0, 0.0], [0.0, 2.0, 0.5]];

fn joints(n: usize) -> Vec<PartJoint> {
    (0..n)
        .map(|i| {
            let mut ibm = IDENTITY;
            ibm[13] = -(i as f32);
            PartJoint {
                name: Some(format!("j{i}")),
                parent: i.checked_sub(1),
                inverse_bind_matrix: ibm,
            }
        })
        .collect()
}

/// A part whose vertex 0 has weights summing to 0.9, vertex 1 all-zero weights.
fn sample() -> PartData {
    let mut p = PartData::new(joints(3));
    p.materials.push(Material::default());
    let mut m = Material::default();
    m.two_sided = true;
    p.materials.push(m);
    let mut prim = PartPrimitive::new(
        POS.to_vec(),
        vec![[0, 1, 0, 0], [0, 0, 0, 0], [2, 0, 0, 0], [1, 2, 0, 0]],
        vec![
            [0.5, 0.4, 0.0, 0.0],
            [0.0; 4],
            [1.0, 0.0, 0.0, 0.0],
            [0.25, 0.75, 0.0, 0.0],
        ],
        1,
    );
    prim.normals = Some(vec![[0.0, 0.0, 1.0]; 4]);
    prim.uv0 = Some(vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
    prim.indices = Indices::U16(vec![0, 1, 2, 0, 2, 3]);
    p.lods[0] = Some(vec![prim.clone()]);
    let mut low = prim;
    low.normals = None;
    low.uv0 = None;
    low.material = 0;
    low.indices = Indices::U32(vec![0, 1, 2]);
    p.lods[2] = Some(vec![low]);
    p
}

/// Rewrites a valid part's document through `edit` (BIN data unchanged).
fn edited(p: &PartData, edit: impl FnOnce(&mut cs_formats::gltf::Document)) -> Vec<u8> {
    let g = Gltf::from_slice(&p.to_glb().unwrap()).unwrap();
    let mut doc = g.document().clone();
    edit(&mut doc);
    write_glb(&doc, g.bin()).unwrap()
}

fn rule_err(r: Result<PartData, PartError>) -> String {
    match r {
        Err(PartError::Rule { at, reason }) => format!("{at}: {reason}"),
        other => panic!("expected a part rule error, got {other:?}"),
    }
}

#[test]
fn t_chr_03_weights_kept_as_stored_and_zero_weights_valid() {
    let p = sample();
    let back = part::read(&p.to_glb().unwrap()).unwrap();
    assert_eq!(back, p);
    let prim = &back.lods[0].as_ref().unwrap()[0];
    // Sum 0.9: kept exactly as stored, not renormalised (CHR-021).
    assert_eq!(prim.weights[0][0], [0.5, 0.4, 0.0, 0.0]);
    assert!((prim.weight_sum(0) - 0.9).abs() < 1e-6);
    // All-zero weights: valid; no influences.
    assert_eq!(prim.weight_sum(1), 0.0);
    assert_eq!(prim.influences(1).count(), 0);
    // Zero weights in a partly used set are ignored.
    assert_eq!(prim.influences(2).collect::<Vec<_>>(), vec![(2, 1.0)]);
    assert_eq!(prim.influences(3).collect::<Vec<_>>(), vec![(1, 0.25), (2, 0.75)]);
}

#[test]
fn chr_020_shadow_corner_counts_round_trip_and_check_mesh_bounds() {
    let mut part = sample();
    part.shadow_corners = Some([4, 0, 2, 0]);
    assert_eq!(
        cs_formats::character::part::read(&part.to_glb().unwrap()).unwrap(),
        part
    );
    for invalid in [
        &[4.0, 0.0, 2.0][..],
        &[4.0, 0.0, -1.0, 0.0],
        &[7.0, 0.0, 2.0, 0.0],
    ] {
        let bytes = edited(&part, |doc| {
            let Some(Value::Object(extension)) = doc.extensions.get_mut(CS_PART_SKIN) else {
                panic!("expected part skin extension");
            };
            extension.insert(
                "shadow_corners".into(),
                Value::Array(invalid.iter().copied().map(Value::float).collect()),
            );
        });
        assert!(rule_err(cs_formats::character::part::read(&bytes)).contains("shadow_corners"));
    }
}

#[test]
fn t_chr_03_out_of_range_joint_indices_are_refused() {
    // Writer path: index 3 with a 3-joint skin.
    let mut p = sample();
    p.lods[0].as_mut().unwrap()[0].joints[0][3] = [0, 0, 0, 3];
    let e = p.to_glb().unwrap_err().to_string();
    assert!(e.contains("JOINTS_0") && e.contains("joint index 3"), "{e}");

    // Reader path: shrink the skin under valid data.
    let bytes = edited(&sample(), |d| d.skins[0].joints.truncate(2));
    let e = rule_err(part::read(&bytes));
    assert!(
        e.contains("joint index 2 is not below the skin's joint count 2"),
        "{e}"
    );

    // Even with weight 0 (strict: every stored index must be valid).
    let mut p = sample();
    let prim = &mut p.lods[0].as_mut().unwrap()[0];
    prim.joints[0][1] = [0, 0, 0, 7];
    assert!(p.to_glb().is_err());
}

#[test]
fn chr_021_several_influence_sets_round_trip() {
    let mut p = PartData::new(joints(300));
    p.materials.push(Material::default());
    let n = POS.len();
    let sets = 12; // 48 influences, as full content packages need
    let mut prim = PartPrimitive::new(POS.to_vec(), vec![[0; 4]; n], vec![[0.0; 4]; n], 0);
    prim.joints = (0..sets)
        .map(|s| (0..n).map(|v| [(s * 20 + v) as u16, 299, 0, 1]).collect())
        .collect();
    prim.weights = (0..sets)
        .map(|s| (0..n).map(|_| [0.01 * s as f32, 0.0, 0.002, 0.0]).collect())
        .collect();
    prim.indices = Indices::U32(vec![0, 1, 2, 2, 3, 0]);
    p.lods[3] = Some(vec![prim]);
    let bytes = p.to_glb().unwrap();
    let back = part::read(&bytes).unwrap();
    assert_eq!(back, p);
    assert_eq!(back.lods[3].as_ref().unwrap()[0].joints.len(), sets);
    let info = part::validate(&bytes).unwrap();
    assert_eq!((info.format_version, info.joints, info.lods), (3, 300, 1));
}

#[test]
fn writer_is_deterministic_and_reads_back_identically() {
    let p = sample();
    let a = p.to_glb().unwrap();
    let b = p.to_glb().unwrap();
    assert_eq!(a, b);
    let back = part::read(&a).unwrap();
    assert_eq!(back.to_glb().unwrap(), a);
    // LOD 1 and 3 are missing: not drawn there (CHR-020).
    assert!(back.lods[1].is_none() && back.lods[3].is_none());
    assert_eq!(back.lods.len(), LOD_COUNT);
    assert_eq!(back.joints[2].parent, Some(1));
    assert_eq!(back.joints[0].parent, None);
}

#[test]
fn chr_021_static_normals() {
    let mut p = sample();
    assert!(!part::read(&p.to_glb().unwrap()).unwrap().static_normals);
    p.static_normals = true;
    let bytes = p.to_glb().unwrap();
    assert!(part::read(&bytes).unwrap().static_normals);

    let bad = edited(&sample(), |d| {
        let mut o = Object::new();
        o.insert("static_normals".into(), Value::string("yes"));
        d.extensions.insert(CS_PART_SKIN.into(), Value::Object(o));
        d.extensions_used.push(CS_PART_SKIN.into());
    });
    assert!(rule_err(part::read(&bad)).contains("static_normals"));
    let bad = edited(&sample(), |d| {
        let mut o = Object::new();
        o.insert("normals".into(), Value::Bool(true));
        d.extensions.insert(CS_PART_SKIN.into(), Value::Object(o));
        d.extensions_used.push(CS_PART_SKIN.into());
    });
    assert!(rule_err(part::read(&bad)).contains("unknown field `normals`"));
}

#[test]
fn chr_022_classic_material_required() {
    let bytes = edited(&sample(), |d| d.meshes[0].primitives[0].material = None);
    assert!(rule_err(part::read(&bytes)).contains("CHR-022"));
    let bytes = edited(&sample(), |d| d.materials[0].extensions.clear());
    assert!(matches!(
        part::read(&bytes),
        Err(PartError::Mesh(MeshError::Material { index: 0, .. }))
    ));
}

#[test]
fn chr_020_structure_rules() {
    // JOINTS_0 / WEIGHTS_0 required.
    let bytes = edited(&sample(), |d| {
        let a = &mut d.meshes[0].primitives[0].attributes;
        a.remove("JOINTS_0");
        a.remove("WEIGHTS_0");
    });
    assert!(rule_err(part::read(&bytes)).contains("needs JOINTS_0 and WEIGHTS_0"));
    // Sets come in pairs.
    let bytes = edited(&sample(), |d| {
        d.meshes[0].primitives[0].attributes.remove("WEIGHTS_0");
    });
    assert!(rule_err(part::read(&bytes)).contains("must come together"));
    // Sets numbered from 0.
    let bytes = edited(&sample(), |d| {
        let a = &mut d.meshes[0].primitives[0].attributes;
        let (j, w) = (a["JOINTS_0"], a["WEIGHTS_0"]);
        a.insert("JOINTS_2".into(), j);
        a.insert("WEIGHTS_2".into(), w);
    });
    assert!(rule_err(part::read(&bytes)).contains("numbered from 0"));
    // A LOD node needs the skin.
    let bytes = edited(&sample(), |d| {
        let n = d
            .nodes
            .iter_mut()
            .find(|n| n.name.as_deref() == Some("lod0"))
            .unwrap();
        n.skin = None;
    });
    assert!(rule_err(part::read(&bytes)).contains("skin"));
    // Meshes only on LOD nodes.
    let bytes = edited(&sample(), |d| {
        let n = d
            .nodes
            .iter_mut()
            .find(|n| n.name.as_deref() == Some("lod2"))
            .unwrap();
        n.name = Some("extra".into());
    });
    assert!(rule_err(part::read(&bytes)).contains("lod0 to lod3"));
    // Two nodes with the same LOD name.
    let bytes = edited(&sample(), |d| {
        let n = d
            .nodes
            .iter_mut()
            .find(|n| n.name.as_deref() == Some("lod2"))
            .unwrap();
        n.name = Some("lod0".into());
    });
    assert!(rule_err(part::read(&bytes)).contains("a second node named `lod0`"));
    // One skin only.
    let bytes = edited(&sample(), |d| {
        let s = d.skins[0].clone();
        d.skins.push(s);
    });
    assert!(rule_err(part::read(&bytes)).contains("one skin"));
    // Not progressive.
    let bytes = edited(&sample(), |d| {
        d.meshes[0].primitives[0]
            .extensions
            .insert(CS_PROGRESSIVE_MESH.into(), Value::Object(Object::new()));
        d.extensions_used.push(CS_PROGRESSIVE_MESH.into());
    });
    assert!(rule_err(part::read(&bytes)).contains("not progressive"));
}

#[test]
fn chr_021_weights_must_be_finite_and_not_negative() {
    let mut p = sample();
    p.lods[0].as_mut().unwrap()[0].weights[0][2] = [-0.5, 0.0, 0.0, 0.0];
    let e = p.to_glb().unwrap_err().to_string();
    assert!(e.contains("WEIGHTS_0") && e.contains("vertex 2"), "{e}");
    let mut p = sample();
    p.lods[0].as_mut().unwrap()[0].weights[0][2] = [f32::NAN, 0.0, 0.0, 0.0];
    assert!(p.to_glb().is_err());
}

#[test]
fn garbage_never_panics() {
    for bytes in [&b""[..], b"glTF", &[0u8; 64][..]] {
        assert!(part::read(bytes).is_err());
    }
    let good = sample().to_glb().unwrap();
    for cut in (0..good.len()).step_by(7) {
        let _ = part::read(&good[..cut]);
    }
}

struct Skel(BTreeMap<String, usize>, usize);

impl JointNames for Skel {
    fn joint_index(&self, name: &str) -> Option<usize> {
        self.0.get(name).copied()
    }
    fn joint_count(&self) -> usize {
        self.1
    }
}

#[test]
fn chr_001_part_joints_checked_against_the_skeleton() {
    let p = sample();
    let names = |v: &[&str]| -> BTreeMap<String, usize> {
        v.iter().enumerate().map(|(i, n)| ((*n).to_owned(), i)).collect()
    };
    let ok = Skel(names(&["j0", "j1", "j2", "j3"]), 4);
    assert!(p.check_skeleton(&ok).is_empty());
    let swapped = Skel(names(&["j0", "j2", "j1"]), 3);
    let issues = p.check_skeleton(&swapped);
    assert_eq!(issues.len(), 2);
    assert_eq!(issues[0].key, "joints[1]");
    assert_eq!(issues[0].problem, JointProblem::Mismatch { skeleton_index: 2 });
    let short = Skel(names(&["j0", "j1"]), 2);
    let issues = p.check_skeleton(&short);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].joint, JointRef::Name("j2".into()));
    assert_eq!(issues[0].problem, JointProblem::UnknownName);
}
