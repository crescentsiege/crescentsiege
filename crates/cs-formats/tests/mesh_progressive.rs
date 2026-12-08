//! T-MESH-02 (MESH-010 to MESH-014): a synthetic progressive mesh with known steps; scripted sequences of
//! target counts give the specified V, I, c and index arrays, including `must_continue` chains and the
//! overshoot rule; refining fully then coarsening fully restores the stored array; fuzzed step data is
//! rejected by the validator and never crashes. Also MESH-015 and the glb form of `CS_progressive_mesh`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use cs_formats::gltf::json::{Object, Value};
use cs_formats::gltf::{
    AccessorData, AccessorSpec, CS_PROGRESSIVE_MESH, Document, ElementType, GlbBuilder, Mesh, Node,
    Primitive, Scene, write_glb,
};
use cs_formats::mesh::{
    LodEntry, MeshAsset, MeshError, ProgressiveData, ProgressiveMesh, ProgressiveState, Step, Target,
    lod_to_words, steps_from_words, steps_to_words,
};
use proptest::prelude::*;

/// Stored (lowest-detail) indices of the test mesh: 5 triangles over 8 vertices.
const STORED: [u32; 15] = [0, 1, 2, 0, 2, 2, 2, 1, 1, 3, 2, 0, 5, 5, 5];
const POSITIONS: [u32; 6] = [5, 8, 10, 4, 13, 14];

fn step(ia: i32, va: i32, ps: u32, pc: u32, ct: u32, mc: bool) -> Step {
    Step {
        indices_added: ia,
        vertices_added: va,
        positions_start: ps,
        positions_count: pc,
        collapse_target: ct,
        must_continue: mc,
    }
}

fn steps() -> Vec<Step> {
    vec![
        step(3, 1, 0, 1, 2, false), // V 3→4: slot 5 → 3
        step(3, 1, 1, 1, 1, true),  // V 4→5: slot 8 → 4; must_continue: reaching c = 1 continues here
        step(3, 1, 2, 2, 2, false), // V 5→6: slots 10, 4 → 5
        step(3, 2, 4, 2, 5, false), // V 6→8: slots 13, 14 → 7
    ]
}

fn lod() -> Vec<LodEntry> {
    vec![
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
    ]
}

fn data() -> ProgressiveData {
    ProgressiveData {
        vertex_count: 8,
        indices: STORED.to_vec(),
        index_max: u32::from(u16::MAX),
        min_vertices: 3,
        min_indices: 3,
        steps: steps(),
        positions: POSITIONS.to_vec(),
        lod: lod(),
    }
}

fn mesh() -> ProgressiveMesh {
    ProgressiveMesh::new(data()).unwrap()
}

fn expect(s: &ProgressiveState, v: u32, i: u32, c: usize, indices: &[u32]) {
    assert_eq!(
        (s.vertex_count(), s.index_count(), s.cursor()),
        (v, i, c),
        "V, I, c"
    );
    assert_eq!(s.indices(), indices);
    assert_eq!(s.active_indices(), &indices[..i as usize]);
}

#[test]
fn t_mesh_02_scripted_targets() {
    let m = mesh();
    let mut s = m.lowest();
    expect(&s, 3, 3, 0, &STORED);

    // Up to 4: step 0 refines to V 4 = T; then the step at c = 1 has must_continue, so it is refined too.
    s.go_to(&m, 4);
    let lvl2 = [0, 1, 2, 0, 2, 3, 2, 1, 4, 3, 2, 0, 5, 5, 5];
    expect(&s, 5, 9, 2, &lvl2);

    // T equal to V: nothing changes.
    s.go_to(&m, 5);
    expect(&s, 5, 9, 2, &lvl2);

    // Up to 7: step 2 (V 6) applies; step 3 would take V to 8, past 7 (overshoot rule): stop.
    s.go_to(&m, 7);
    let lvl3 = [0, 1, 2, 0, 5, 3, 2, 1, 4, 3, 5, 0, 5, 5, 5];
    expect(&s, 6, 12, 3, &lvl3);

    // Far above: stops at c = N.
    s.go_to(&m, 100);
    let full = [0, 1, 2, 0, 5, 3, 2, 1, 4, 3, 5, 0, 5, 7, 7];
    expect(&s, 8, 15, 4, &full);

    // Down to 4: coarsen steps 3, 2, 1 (V 8→6→5→4); then the step at c = 1 has must_continue: refine
    // it again (V 5).
    s.go_to(&m, 4);
    expect(&s, 5, 9, 2, &lvl2);

    // Down to 3: back to the stored state exactly.
    s.go_to(&m, 3);
    expect(&s, 3, 3, 0, &STORED);

    // Below everything: stays at c = 0.
    s.go_to(&m, -5);
    expect(&s, 3, 3, 0, &STORED);
}

#[test]
fn t_mesh_02_refine_fully_then_coarsen_fully_restores() {
    let m = mesh();
    let mut s = m.lowest();
    s.apply(&m, Target::Everything);
    assert_eq!(s.cursor(), 4);
    while s.coarsen(&m) {}
    expect(&s, 3, 3, 0, &STORED);
    assert!(!s.coarsen(&m));
    for _ in 0..4 {
        assert!(s.refine(&m));
    }
    assert!(!s.refine(&m));
    assert_eq!(s.vertex_count(), 8);
}

#[test]
fn t_mesh_02_single_steps() {
    let m = mesh();
    let mut s = m.lowest();
    assert!(s.refine(&m));
    expect(&s, 4, 6, 1, &[0, 1, 2, 0, 2, 3, 2, 1, 1, 3, 2, 0, 5, 5, 5]);
    assert!(s.coarsen(&m));
    expect(&s, 3, 3, 0, &STORED);
}

#[test]
fn t_mesh_02_targets_from_detail() {
    let m = mesh();
    assert_eq!(m.target(5.0), Target::Count(8));
    assert_eq!(m.target(10.0), Target::Count(8));
    assert_eq!(m.target(15.0), Target::Count(6));
    assert_eq!(m.target(17.5), Target::Count(5));
    // The scaled difference is truncated toward zero before it is added (51a §4.3), so falling counts round up:
    assert_eq!(m.target(19.0), Target::Count(5)); // 8 + trunc(-3.6) = 8 - 3
    assert_eq!(m.target(30.0), Target::Count(4)); // 4 + trunc(-0.5) = 4 + 0
    assert_eq!(m.target(40.0), Target::Unchanged); // exactly the last distance
    assert_eq!(m.target(50.0), Target::Count(3));
    assert_eq!(m.target(f32::NAN), Target::Unchanged);

    let none = ProgressiveMesh::new(ProgressiveData {
        lod: vec![],
        ..data()
    })
    .unwrap();
    assert_eq!(none.target(123.0), Target::Everything);
    let mut s = none.lowest();
    s.set_detail(&none, 1.0);
    assert_eq!(s.cursor(), 4);

    // The scaled difference truncates toward zero, not floors.
    let neg = ProgressiveMesh::new(ProgressiveData {
        lod: vec![
            LodEntry {
                distance_value: 0.0,
                vertex_count: -10,
            },
            LodEntry {
                distance_value: 10.0,
                vertex_count: 10,
            },
        ],
        ..data()
    })
    .unwrap();
    assert_eq!(neg.target(4.6), Target::Count(-1)); // -10 + trunc(9.2)
    assert_eq!(neg.target(3.0), Target::Count(-4));

    // set_detail drives go_to: above the last distance the target is 3, from full detail.
    let mut s = m.lowest();
    s.apply(&m, Target::Everything);
    s.set_detail(&m, 50.0);
    expect(&s, 3, 3, 0, &STORED);
    s.set_detail(&m, 40.0);
    expect(&s, 3, 3, 0, &STORED);
}

#[test]
fn mesh_015_minimum_opaque_indices() {
    let m = mesh();
    let s = m.lowest();
    assert!(s.draws_opaque(0));
    assert!(!s.draws_opaque(3));
    assert!(s.draws_opaque(2));
}

#[test]
fn t_mesh_02_validator_refuses_bad_steps() {
    type Edit = Box<dyn Fn(&mut ProgressiveData)>;
    let cases: Vec<(&str, Edit)> = vec![
        ("position past index array", Box::new(|d| d.positions[0] = 15)),
        ("positions range", Box::new(|d| d.steps[3].positions_count = 3)),
        ("positions start", Box::new(|d| d.steps[0].positions_start = 6)),
        ("collapse target", Box::new(|d| d.steps[2].collapse_target = 8)),
        ("vertex overflow", Box::new(|d| d.steps[3].vertices_added = 3)),
        ("vertex underflow", Box::new(|d| d.steps[0].vertices_added = -4)),
        ("index overflow", Box::new(|d| d.steps[3].indices_added = 4)),
        ("index underflow", Box::new(|d| d.steps[0].indices_added = -4)),
        ("min vertices", Box::new(|d| d.min_vertices = 9)),
        ("min indices", Box::new(|d| d.min_indices = 16)),
        ("unsorted lod", Box::new(|d| d.lod.swap(0, 1))),
        ("nan lod", Box::new(|d| d.lod[1].distance_value = f32::NAN)),
        (
            "u16 index range",
            Box::new(|d| {
                d.index_max = 4;
            }),
        ),
    ];
    for (what, edit) in cases {
        let mut d = data();
        edit(&mut d);
        let e = ProgressiveMesh::new(d).expect_err(what);
        assert!(!e.to_string().is_empty());
    }
}

#[test]
fn record_words() {
    let s = steps();
    let words = steps_to_words(&s);
    assert_eq!(words.len(), 24);
    assert_eq!(steps_from_words(&words).unwrap(), s);
    let mut bad = words.clone();
    bad[5] = 0x100; // padding byte set
    assert!(steps_from_words(&bad).is_err());
    assert!(steps_from_words(&words[..23]).is_err());
    let mut neg = words.clone();
    neg[4] = (-1i32) as u32;
    assert!(steps_from_words(&neg).is_err());
    let mut nonzero = words;
    nonzero[5] = 7;
    assert!(steps_from_words(&nonzero).unwrap()[0].must_continue);
}

/// Writes the test mesh as a glb with `CS_progressive_mesh`.
fn glb_parts() -> (Document, Vec<u8>) {
    let mut b = GlbBuilder::new();
    let pos: Vec<f32> = (0..8).flat_map(|i| [i as f32, (i * i) as f32, 0.0]).collect();
    let p = b
        .add_accessor(
            AccessorSpec::new(AccessorData::F32(pos), ElementType::Vec3)
                .vertex()
                .bounds(),
        )
        .unwrap();
    let idx = b
        .add_accessor(
            AccessorSpec::new(
                AccessorData::U16(STORED.iter().map(|v| *v as u16).collect()),
                ElementType::Scalar,
            )
            .index(),
        )
        .unwrap();
    let st = b
        .add_accessor(AccessorSpec::new(
            AccessorData::U32(steps_to_words(&steps())),
            ElementType::Scalar,
        ))
        .unwrap();
    let ps = b
        .add_accessor(AccessorSpec::new(
            AccessorData::U32(POSITIONS.to_vec()),
            ElementType::Scalar,
        ))
        .unwrap();
    let ld = b
        .add_accessor(AccessorSpec::new(
            AccessorData::U32(lod_to_words(&lod())),
            ElementType::Scalar,
        ))
        .unwrap();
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
    let mut prim = Primitive::default();
    prim.attributes.insert("POSITION".into(), p);
    prim.indices = Some(idx);
    prim.extensions
        .insert(CS_PROGRESSIVE_MESH.into(), Value::Object(ext));
    let mut m = Mesh::default();
    m.primitives.push(prim);
    doc.meshes.push(m);
    let mut n = Node::default();
    n.mesh = Some(0);
    doc.nodes.push(n);
    let mut s = Scene::default();
    s.nodes.push(0);
    doc.scenes.push(s);
    b.require_extension(CS_PROGRESSIVE_MESH);
    b.into_parts()
}

#[test]
fn t_mesh_02_glb_round_trip() {
    let (doc, bin) = glb_parts();
    let bytes = write_glb(&doc, &bin).unwrap();
    let asset = MeshAsset::from_slice(&bytes).unwrap();
    let prim = &asset.meshes()[0].primitives[0];
    let pm = prim.progressive.as_ref().unwrap();
    assert_eq!(pm, &mesh());
    assert_eq!(asset.info().progressive, 1);
    // MESH-016: bounds over all vertices at full detail, radius half the diagonal.
    assert_eq!(prim.bounds.min, [0.0, 0.0, 0.0]);
    assert_eq!(prim.bounds.max, [7.0, 49.0, 0.0]);
    assert!((prim.bounds.radius() - (49.0f32 + 2401.0).sqrt() / 2.0).abs() < 1e-5);
}

#[test]
fn t_mesh_02_glb_refusals() {
    type Edit = Box<dyn Fn(&mut Document, &mut Vec<u8>)>;
    fn ext(d: &mut Document) -> &mut Object {
        match d.meshes[0].primitives[0]
            .extensions
            .get_mut(CS_PROGRESSIVE_MESH)
            .unwrap()
        {
            Value::Object(o) => o,
            _ => panic!(),
        }
    }
    let cases: Vec<(&str, Edit)> = vec![
        (
            "unknown key",
            Box::new(|d, _| {
                ext(d).insert("bogus".into(), Value::uint(1));
            }),
        ),
        (
            "missing min_vertices",
            Box::new(|d, _| {
                ext(d).remove("min_vertices");
            }),
        ),
        (
            "steps accessor type",
            Box::new(|d, _| d.accessors[2].component_type = cs_formats::gltf::ComponentType::F32),
        ),
        (
            "steps record size",
            Box::new(|d, _| {
                d.accessors[2].count = 23;
            }),
        ),
        (
            "no indices",
            Box::new(|d, _| {
                // Nine vertices so that the shared layer accepts the non-indexed primitive.
                d.meshes[0].primitives[0].indices = None;
                let a = d.meshes[0].primitives[0].attributes["POSITION"] as usize;
                d.accessors[a].count = 9;
                d.buffer_views[0].byte_length = 9 * 12;
                d.accessors[a].max = Some(vec![7.0, 49.0, 0.0]);
            }),
        ),
        (
            "position out of range",
            Box::new(|d, b| {
                let off = d.buffer_views[3].byte_offset as usize;
                b[off..off + 4].copy_from_slice(&99u32.to_le_bytes());
            }),
        ),
        (
            "collapse target",
            Box::new(|d, b| {
                let off = d.buffer_views[2].byte_offset as usize + 16;
                b[off..off + 4].copy_from_slice(&8u32.to_le_bytes());
            }),
        ),
        (
            "accessor index",
            Box::new(|d, _| {
                ext(d).insert("lod".into(), Value::uint(77));
            }),
        ),
    ];
    for (what, edit) in cases {
        let (mut doc, mut bin) = glb_parts();
        edit(&mut doc, &mut bin);
        let bytes = write_glb(&doc, &bin).unwrap();
        let e = MeshAsset::from_slice(&bytes).expect_err(what);
        assert!(matches!(e, MeshError::Primitive { .. }), "{what}: {e}");
    }
}

fn arb_step() -> impl Strategy<Value = Step> {
    (-4i32..8, -3i32..4, 0u32..12, 0u32..5, 0u32..12, any::<bool>())
        .prop_map(|(ia, va, ps, pc, ct, mc)| step(ia, va, ps, pc, ct, mc))
}

proptest! {
    /// T-MESH-02: random step data is either refused by the validator or, when accepted, any sequence of
    /// targets keeps V, I and c in range and every index below the vertex count. Never panics.
    #[test]
    fn t_mesh_02_fuzzed_steps(
        vertex_count in 1u32..12,
        indices in prop::collection::vec(0u32..12, 0..24),
        min_vertices in 0u32..12,
        min_indices in 0u32..24,
        steps in prop::collection::vec(arb_step(), 0..10),
        positions in prop::collection::vec(0u32..26, 0..14),
        targets in prop::collection::vec(-3i64..15, 0..20),
    ) {
        let indices: Vec<u32> = indices.into_iter().map(|i| i % vertex_count).collect();
        let d = ProgressiveData {
            vertex_count,
            indices: indices.clone(),
            index_max: u32::MAX,
            min_vertices,
            min_indices,
            steps,
            positions,
            lod: vec![],
        };
        if let Ok(m) = ProgressiveMesh::new(d) {
            let mut s = m.lowest();
            for t in targets {
                s.go_to(&m, t);
                prop_assert!(s.vertex_count() <= vertex_count);
                prop_assert!(s.index_count() as usize <= indices.len());
                prop_assert!(s.cursor() <= m.steps().len());
                prop_assert!(s.indices().iter().all(|i| *i < vertex_count));
            }
            while s.coarsen(&m) {}
            prop_assert_eq!(s.vertex_count(), m.min_vertices());
            prop_assert_eq!(s.index_count(), m.min_indices());
        }
    }
}
