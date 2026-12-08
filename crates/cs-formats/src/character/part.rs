//! `part` assets (spec/specs/15-characters.md §3, CHR-020 to CHR-023): skinned body pieces
//! (`*.part.glb`), read through the shared glTF layer ([`crate::gltf`]) and the mesh rules
//! ([`crate::mesh`]).
//!
//! - [`read`] reads and validates a part into [`PartData`]: up to four skinned LOD meshes on nodes named
//!   `lod0` to `lod3` sharing the part's one skin (CHR-020), every influence set `JOINTS_n`/`WEIGHTS_n`
//!   (at least set 0, at most [`MAX_INFLUENCE_SETS`]), joint indices below the skin's joint count, weights
//!   finite and not negative and kept exactly as stored, without renormalising (CHR-021), a classic
//!   material (`CS_material`, MESH-020) on every primitive (CHR-022), and `CS_part_skin`.
//! - [`PartData::to_glb`] writes a part deterministically; reading what it writes gives the same
//!   [`PartData`].
//! - [`PartData::check_skeleton`] checks the part's skin joints against the skeleton (CHR-001: parts refer
//!   to joints by index; named joints must have the same index in the skeleton).
//!
//! Part slot names are profile data (CHR-023, [`super::descriptor::Character::check_part_slots`]). Format
//! version [`FORMAT_VERSION`], documented in `docs/formats/character.md` (`## Parts`). A change to this API
//! or to the data it accepts is a format change (ARCH-012).

use std::collections::BTreeMap;
use std::fmt;

use super::descriptor::{JointIssue, JointNames, JointProblem, JointRef};
use crate::gltf::json::{Object, Value};
use crate::gltf::{
    AccessorData, AccessorSpec, CS_MATERIAL, CS_PART_SKIN, CS_PROGRESSIVE_MESH, ElementType, GlbBuilder,
    Gltf, GltfError, Limits, Material as GltfMaterial, Mesh, Node, Primitive, Scene, Skin,
};
use crate::mesh::{CS_NORMAL_SCALE, Indices, Material, MeshAsset, MeshError};

/// The `part` format version.
pub const FORMAT_VERSION: u32 = 3;
/// The asset kind (PKG-082: `*.part.glb`).
pub const KIND: &str = "part";
/// Character LODs (CHR-020).
pub const LOD_COUNT: usize = 4;
/// The LOD node names, by LOD (CHR-020).
pub const LOD_NODE_NAMES: [&str; LOD_COUNT] = ["lod0", "lod1", "lod2", "lod3"];
/// Most `JOINTS_n`/`WEIGHTS_n` sets per primitive: 64 influences per vertex (CHR-021).
pub const MAX_INFLUENCE_SETS: usize = 16;

/// The identity matrix (column-major).
pub const IDENTITY: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

/// Why a `part` asset was refused.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum PartError {
    /// The shared glTF layer or the mesh rules refused the file.
    Mesh(MeshError),
    /// A part rule is broken.
    Rule {
        /// Where, as a glTF JSON path (for example `meshes[0].primitives[1]`).
        at: String,
        /// What is wrong.
        reason: String,
    },
}

impl fmt::Display for PartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PartError::Mesh(e) => write!(f, "{e}"),
            PartError::Rule { at, reason } => write!(f, "{at}: {reason}"),
        }
    }
}

impl std::error::Error for PartError {}

impl From<MeshError> for PartError {
    fn from(e: MeshError) -> Self {
        PartError::Mesh(e)
    }
}

impl From<GltfError> for PartError {
    fn from(e: GltfError) -> Self {
        PartError::Mesh(MeshError::Gltf(e))
    }
}

fn rule<T>(at: impl Into<String>, reason: impl Into<String>) -> Result<T, PartError> {
    Err(PartError::Rule {
        at: at.into(),
        reason: reason.into(),
    })
}

/// One joint of the part's skin, in skin order.
#[derive(Debug, Clone, PartialEq)]
pub struct PartJoint {
    /// The joint node's name, matched against the skeleton by [`PartData::check_skeleton`].
    pub name: Option<String>,
    /// The parent joint (skin index), when the node's parent is a joint of the skin.
    pub parent: Option<usize>,
    /// The inverse bind matrix, column-major (identity when the skin has none).
    pub inverse_bind_matrix: [f32; 16],
}

/// One primitive of a LOD mesh.
#[derive(Debug, Clone, PartialEq)]
pub struct PartPrimitive {
    /// `POSITION`.
    pub positions: Vec<[f32; 3]>,
    /// `NORMAL` (unit vectors, MESH-006).
    pub normals: Option<Vec<[f32; 3]>>,
    /// `_CS_NORMAL_SCALE` (MESH-006).
    pub normal_scales: Option<Vec<f32>>,
    /// `TEXCOORD_0`.
    pub uv0: Option<Vec<[f32; 2]>>,
    /// `TEXCOORD_1`.
    pub uv1: Option<Vec<[f32; 2]>>,
    /// `COLOR_0` as RGBA.
    pub colors: Option<Vec<[f32; 4]>>,
    /// `JOINTS_0`, `JOINTS_1`, …: one entry per influence set, each with one value per vertex.
    pub joints: Vec<Vec<[u16; 4]>>,
    /// `WEIGHTS_0`, `WEIGHTS_1`, …: as stored (not renormalised, CHR-021).
    pub weights: Vec<Vec<[f32; 4]>>,
    /// Indices (MESH-007).
    pub indices: Indices,
    /// Material index (required, CHR-022).
    pub material: usize,
}

impl PartPrimitive {
    /// Number of corners in the stored triangle list.
    pub fn corner_count(&self) -> usize {
        match &self.indices {
            Indices::None => self.positions.len(),
            Indices::U16(indices) => indices.len(),
            Indices::U32(indices) => indices.len(),
        }
    }

    /// A primitive with positions, one influence set and a material; other attributes empty.
    #[must_use]
    pub fn new(
        positions: Vec<[f32; 3]>,
        joints: Vec<[u16; 4]>,
        weights: Vec<[f32; 4]>,
        material: usize,
    ) -> Self {
        PartPrimitive {
            positions,
            normals: None,
            normal_scales: None,
            uv0: None,
            uv1: None,
            colors: None,
            joints: vec![joints],
            weights: vec![weights],
            indices: Indices::None,
            material,
        }
    }

    /// The influences `(joint, weight)` of vertex `v` with non-zero weight, in set order (CHR-021: zero
    /// weights are ignored).
    pub fn influences(&self, v: usize) -> impl Iterator<Item = (u16, f32)> + '_ {
        self.joints
            .iter()
            .zip(&self.weights)
            .filter_map(move |(j, w)| Some((j.get(v)?, w.get(v)?)))
            .flat_map(|(j, w)| j.iter().copied().zip(w.iter().copied()))
            .filter(|(_, w)| *w != 0.0)
    }

    /// The sum of vertex `v`'s weights, as stored (a sum of 0 means the vertex stays at its stored
    /// position, CHR-021).
    #[must_use]
    pub fn weight_sum(&self, v: usize) -> f32 {
        self.influences(v).map(|(_, w)| w).sum()
    }
}

/// A part: its skin's joints, materials and up to four LOD meshes.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct PartData {
    /// The skin's joints, in skin order (joint indices, CHR-001). Empty only for a part without meshes.
    pub joints: Vec<PartJoint>,
    /// `CS_part_skin.static_normals` (CHR-021): normals are not skinned.
    pub static_normals: bool,
    /// Leading triangle corners used by point shadows, one count per LOD (CHR-020).
    pub shadow_corners: Option<[u32; LOD_COUNT]>,
    /// The classic materials (MESH-020).
    pub materials: Vec<Material>,
    /// The primitives of each LOD mesh, `None` where the LOD is missing (not drawn at that LOD, CHR-020).
    pub lods: [Option<Vec<PartPrimitive>>; LOD_COUNT],
}

impl PartData {
    /// An empty part with `joints`.
    #[must_use]
    pub fn new(joints: Vec<PartJoint>) -> Self {
        PartData {
            joints,
            static_normals: false,
            shadow_corners: None,
            materials: Vec::new(),
            lods: [None, None, None, None],
        }
    }

    /// Checks the skin's joints against the skeleton: each joint index must exist in the skeleton, and a
    /// named joint must have the same index there (CHR-001). Returns every problem, keyed `joints[i]`.
    #[must_use]
    pub fn check_skeleton(&self, skeleton: &dyn JointNames) -> Vec<JointIssue> {
        let count = skeleton.joint_count();
        let mut issues = Vec::new();
        for (i, j) in self.joints.iter().enumerate() {
            let key = format!("joints[{i}]");
            let (joint, problem) = match &j.name {
                Some(n) => match skeleton.joint_index(n) {
                    None => (JointRef::Name(n.clone()), Some(JointProblem::UnknownName)),
                    Some(k) if k != i => (
                        JointRef::Name(n.clone()),
                        Some(JointProblem::Mismatch { skeleton_index: k }),
                    ),
                    Some(_) => (JointRef::Name(n.clone()), None),
                },
                None => (JointRef::Index(u32::try_from(i).unwrap_or(u32::MAX)), None),
            };
            let problem = problem.or((i >= count).then_some(JointProblem::OutOfRange { count }));
            if let Some(problem) = problem {
                issues.push(JointIssue { key, joint, problem });
            }
        }
        issues
    }

    /// A summary.
    #[must_use]
    pub fn info(&self) -> PartInfo {
        let prims = self.lods.iter().flatten().flatten();
        PartInfo {
            format_version: FORMAT_VERSION,
            joints: self.joints.len(),
            lods: self.lods.iter().filter(|l| l.is_some()).count(),
            vertices: prims.map(|p| p.positions.len() as u64).sum(),
            materials: self.materials.len(),
        }
    }

    /// Writes the part as a glb: the skin's joints as nodes 0.. (in order, without transforms; the
    /// skeleton holds the rest pose), one skin with explicit inverse bind matrices, one mesh per present
    /// LOD on a node named `lodN`, plain `FLOAT` attributes (joints as `UNSIGNED_BYTE` when every index
    /// of the set fits, otherwise `UNSIGNED_SHORT`), and optional `CS_part_skin` metadata. The
    /// output depends only on the value (ARCH-031) and is checked by reading it back.
    ///
    /// # Errors
    /// The data breaks a part rule (the read-back fails) or a joint's parent is not an earlier joint.
    pub fn to_glb(&self) -> Result<Vec<u8>, PartError> {
        let mut b = GlbBuilder::new();
        let mut lod_meshes = Vec::new();
        for (l, lod) in self.lods.iter().enumerate() {
            let Some(prims) = lod else { continue };
            let mut mesh = Mesh {
                name: LOD_NODE_NAMES.get(l).map(|s| (*s).to_owned()),
                ..Mesh::default()
            };
            for p in prims {
                mesh.primitives.push(write_primitive(&mut b, p)?);
            }
            lod_meshes.push((l, mesh));
        }
        let mut skin_index = None;
        if !self.joints.is_empty() {
            let ibm: Vec<f32> = self.joints.iter().flat_map(|j| j.inverse_bind_matrix).collect();
            let acc = b.add_accessor(AccessorSpec::new(AccessorData::F32(ibm), ElementType::Mat4))?;
            skin_index = Some(acc);
        }
        let doc = b.document_mut();
        let mut roots = Vec::new();
        for (i, j) in self.joints.iter().enumerate() {
            let at = format!("joints[{i}]");
            let index = u32::try_from(i).map_err(|_| PartError::Rule {
                at: at.clone(),
                reason: "too many joints".into(),
            })?;
            doc.nodes.push(Node {
                name: j.name.clone(),
                ..Node::default()
            });
            match j.parent {
                None => roots.push(index),
                Some(p) if p < i => {
                    if let Some(parent) = doc.nodes.get_mut(p) {
                        parent.children.push(index);
                    }
                }
                Some(p) => return rule(at, format!("parent {p} is not an earlier joint")),
            }
        }
        let joint_nodes: Vec<u32> = (0..self.joints.len())
            .filter_map(|i| u32::try_from(i).ok())
            .collect();
        if let Some(acc) = skin_index {
            doc.skins.push(Skin {
                inverse_bind_matrices: Some(acc),
                joints: joint_nodes,
                ..Skin::default()
            });
        }
        for (l, mesh) in lod_meshes {
            let mesh_index = u32::try_from(doc.meshes.len()).unwrap_or(u32::MAX);
            doc.meshes.push(mesh);
            let node = u32::try_from(doc.nodes.len()).unwrap_or(u32::MAX);
            doc.nodes.push(Node {
                name: LOD_NODE_NAMES.get(l).map(|s| (*s).to_owned()),
                mesh: Some(mesh_index),
                skin: skin_index.map(|_| 0),
                ..Node::default()
            });
            roots.push(node);
        }
        for m in &self.materials {
            let mut ext = Object::new();
            ext.insert(CS_MATERIAL.into(), m.to_json());
            doc.materials.push(GltfMaterial {
                extensions: ext,
                ..GltfMaterial::default()
            });
        }
        if self.static_normals || self.shadow_corners.is_some() {
            let mut o = Object::new();
            if self.static_normals {
                o.insert("static_normals".into(), Value::Bool(true));
            }
            if let Some(corners) = self.shadow_corners {
                o.insert(
                    "shadow_corners".into(),
                    Value::Array(
                        corners
                            .into_iter()
                            .map(|count| Value::uint(u64::from(count)))
                            .collect(),
                    ),
                );
            }
            doc.extensions.insert(CS_PART_SKIN.into(), Value::Object(o));
        }
        if !roots.is_empty() {
            doc.scenes.push(Scene {
                nodes: roots,
                ..Scene::default()
            });
            doc.scene = Some(0);
        }
        let bytes = b.finish()?;
        read(&bytes)?;
        Ok(bytes)
    }
}

fn write_primitive(b: &mut GlbBuilder, p: &PartPrimitive) -> Result<Primitive, PartError> {
    let mut prim = Primitive::default();
    let mut attr = |b: &mut GlbBuilder, name: &str, spec: AccessorSpec| -> Result<(), PartError> {
        let a = b.add_accessor(spec)?;
        prim.attributes.insert(name.to_owned(), a);
        Ok(())
    };
    let f3 = |v: &[[f32; 3]]| AccessorData::F32(v.iter().flatten().copied().collect());
    let f2 = |v: &[[f32; 2]]| AccessorData::F32(v.iter().flatten().copied().collect());
    let f4 = |v: &[[f32; 4]]| AccessorData::F32(v.iter().flatten().copied().collect());
    attr(
        b,
        "POSITION",
        AccessorSpec::new(f3(&p.positions), ElementType::Vec3)
            .vertex()
            .bounds(),
    )?;
    if let Some(n) = &p.normals {
        attr(b, "NORMAL", AccessorSpec::new(f3(n), ElementType::Vec3).vertex())?;
    }
    if let Some(s) = &p.normal_scales {
        attr(
            b,
            CS_NORMAL_SCALE,
            AccessorSpec::new(AccessorData::F32(s.clone()), ElementType::Scalar).vertex(),
        )?;
    }
    if let Some(u) = &p.uv0 {
        attr(
            b,
            "TEXCOORD_0",
            AccessorSpec::new(f2(u), ElementType::Vec2).vertex(),
        )?;
    }
    if let Some(u) = &p.uv1 {
        attr(
            b,
            "TEXCOORD_1",
            AccessorSpec::new(f2(u), ElementType::Vec2).vertex(),
        )?;
    }
    if let Some(c) = &p.colors {
        attr(b, "COLOR_0", AccessorSpec::new(f4(c), ElementType::Vec4).vertex())?;
    }
    for (n, j) in p.joints.iter().enumerate() {
        let flat: Vec<u16> = j.iter().flatten().copied().collect();
        let data = if flat.iter().all(|x| *x <= u16::from(u8::MAX)) {
            AccessorData::U8(flat.iter().map(|x| u8::try_from(*x).unwrap_or(u8::MAX)).collect())
        } else {
            AccessorData::U16(flat)
        };
        attr(
            b,
            &format!("JOINTS_{n}"),
            AccessorSpec::new(data, ElementType::Vec4).vertex(),
        )?;
    }
    for (n, w) in p.weights.iter().enumerate() {
        attr(
            b,
            &format!("WEIGHTS_{n}"),
            AccessorSpec::new(f4(w), ElementType::Vec4).vertex(),
        )?;
    }
    prim.indices = match &p.indices {
        Indices::None => None,
        Indices::U16(v) => Some(
            b.add_accessor(AccessorSpec::new(AccessorData::U16(v.clone()), ElementType::Scalar).index())?,
        ),
        Indices::U32(v) => Some(
            b.add_accessor(AccessorSpec::new(AccessorData::U32(v.clone()), ElementType::Scalar).index())?,
        ),
    };
    prim.material = Some(u32::try_from(p.material).unwrap_or(u32::MAX));
    Ok(prim)
}

/// A summary of a valid part, from [`validate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PartInfo {
    /// [`FORMAT_VERSION`].
    pub format_version: u32,
    /// Skin joints.
    pub joints: usize,
    /// LODs present.
    pub lods: usize,
    /// Vertices in all LOD meshes.
    pub vertices: u64,
    /// Materials.
    pub materials: usize,
}

/// Validates a `part` asset for `cs-pack build` (PKG-091).
///
/// # Errors
/// The first problem found.
pub fn validate(bytes: &[u8]) -> Result<PartInfo, PartError> {
    Ok(read(bytes)?.info())
}

/// Reads and validates a part with default limits.
///
/// # Errors
/// The first problem found.
pub fn read(bytes: &[u8]) -> Result<PartData, PartError> {
    read_with(bytes, &Limits::default())
}

const PART_SKIN_KEYS: &[&str] = &["static_normals", "shadow_corners", "extensions", "extras"];

/// Reads and validates a part.
///
/// # Errors
/// The first problem found.
pub fn read_with(bytes: &[u8], limits: &Limits) -> Result<PartData, PartError> {
    let gltf = Gltf::from_slice_with(bytes, limits)?;
    for (m, mesh) in gltf.document().meshes.iter().enumerate() {
        if let Some(pi) = mesh
            .primitives
            .iter()
            .position(|p| p.extensions.contains_key(CS_PROGRESSIVE_MESH))
        {
            return rule(
                format!("meshes[{m}].primitives[{pi}]"),
                "part meshes are not progressive (detail comes from the LOD meshes, CHR-020)",
            );
        }
    }
    let asset = MeshAsset::from_gltf(gltf)?;
    let gltf = asset.gltf();
    let doc = gltf.document();

    let (static_normals, shadow_corners) = match doc.extensions.get(CS_PART_SKIN) {
        None => (false, None),
        Some(v) => {
            let at = format!("extensions.{CS_PART_SKIN}");
            let o = v.as_object().ok_or_else(|| PartError::Rule {
                at: at.clone(),
                reason: "must be an object".into(),
            })?;
            if let Some(k) = o.keys().find(|k| !PART_SKIN_KEYS.contains(&k.as_str())) {
                return rule(at, format!("unknown field `{k}`"));
            }
            let static_normals = match o.get("static_normals") {
                None => false,
                Some(x) => x.as_bool().ok_or_else(|| PartError::Rule {
                    at: format!("{at}.static_normals"),
                    reason: "must be true or false".into(),
                })?,
            };
            let shadow_corners = o
                .get("shadow_corners")
                .map(|value| {
                    read_shadow_corners(value).ok_or_else(|| PartError::Rule {
                        at: format!("{at}.shadow_corners"),
                        reason: "must be an array of four unsigned 32-bit integers".into(),
                    })
                })
                .transpose()?;
            (static_normals, shadow_corners)
        }
    };

    if doc.skins.len() > 1 {
        return rule("skins", "a part has one skin, shared by its LOD meshes (CHR-020)");
    }
    let mut lod_nodes: [Option<usize>; LOD_COUNT] = [None; LOD_COUNT];
    for (ni, node) in doc.nodes.iter().enumerate() {
        let at = format!("nodes[{ni}]");
        let lod = node
            .name
            .as_deref()
            .and_then(|n| LOD_NODE_NAMES.iter().position(|l| *l == n));
        match lod {
            Some(l) => {
                let Some(slot) = lod_nodes.get_mut(l) else {
                    return rule(at, "bad LOD");
                };
                if slot.is_some() {
                    return rule(
                        at,
                        format!("a second node named `{}`", LOD_NODE_NAMES.get(l).unwrap_or(&"")),
                    );
                }
                if node.mesh.is_none() {
                    return rule(at, "a LOD node needs a mesh");
                }
                if node.skin.is_none() {
                    return rule(at, "a LOD node needs the part's skin (CHR-020)");
                }
                *slot = Some(ni);
            }
            None if node.mesh.is_some() => {
                return rule(
                    at,
                    "a part's meshes must be on nodes named lod0 to lod3 (CHR-020)",
                );
            }
            None => {}
        }
    }

    if let Some(m) = (0..doc.meshes.len()).find(|m| {
        !lod_nodes
            .iter()
            .flatten()
            .any(|ni| doc.nodes.get(*ni).and_then(|n| n.mesh) == u32::try_from(*m).ok())
    }) {
        return rule(
            format!("meshes[{m}]"),
            "every mesh of a part is a LOD mesh on a node lod0 to lod3 (CHR-020)",
        );
    }

    let joints = match doc.skins.first() {
        None => Vec::new(),
        Some(skin) => read_joints(gltf, skin)?,
    };
    let joint_count = joints.len();

    let mut lods: [Option<Vec<PartPrimitive>>; LOD_COUNT] = [None, None, None, None];
    for (slot, node) in lods.iter_mut().zip(lod_nodes) {
        let Some(ni) = node else { continue };
        let m = doc.nodes.get(ni).and_then(|n| n.mesh).unwrap_or(0) as usize;
        let (Some(gm), Some(md)) = (doc.meshes.get(m), asset.meshes().get(m)) else {
            return rule(format!("nodes[{ni}]"), "bad mesh index");
        };
        let mut prims = Vec::with_capacity(gm.primitives.len());
        for (pi, (gp, pd)) in gm.primitives.iter().zip(&md.primitives).enumerate() {
            let at = format!("meshes[{m}].primitives[{pi}]");
            let Some(material) = gp.material else {
                return rule(at, "a part primitive needs a classic material (CHR-022)");
            };
            let (jsets, wsets) = read_influences(gltf, gp, &at, joint_count)?;
            prims.push(PartPrimitive {
                positions: pd.positions.clone(),
                normals: pd.normals.clone(),
                normal_scales: pd.normal_scales.clone(),
                uv0: pd.uv0.clone(),
                uv1: pd.uv1.clone(),
                colors: pd.colors.clone(),
                joints: jsets,
                weights: wsets,
                indices: pd.indices.clone(),
                material: material as usize,
            });
        }
        *slot = Some(prims);
    }

    if let Some(counts) = shadow_corners {
        for (lod, (count, mesh)) in counts.into_iter().zip(&lods).enumerate() {
            let available: usize = mesh.iter().flatten().map(PartPrimitive::corner_count).sum();
            if count as usize > available {
                return rule(
                    format!("extensions.{CS_PART_SKIN}.shadow_corners[{lod}]"),
                    format!("{count} exceeds the mesh's {available} triangle corners"),
                );
            }
        }
    }
    Ok(PartData {
        joints,
        static_normals,
        shadow_corners,
        materials: asset.materials().to_vec(),
        lods,
    })
}

fn read_shadow_corners(value: &Value) -> Option<[u32; LOD_COUNT]> {
    let values: &[Value; LOD_COUNT] = value.as_array()?.try_into().ok()?;
    let mut corners = [0; LOD_COUNT];
    for (count, value) in corners.iter_mut().zip(values) {
        *count = value.as_u64()?.try_into().ok()?;
    }
    Some(corners)
}

fn read_joints(gltf: &Gltf, skin: &Skin) -> Result<Vec<PartJoint>, PartError> {
    let doc = gltf.document();
    let mut joint_of_node: BTreeMap<u32, usize> = BTreeMap::new();
    for (i, n) in skin.joints.iter().enumerate() {
        joint_of_node.insert(*n, i);
    }
    let mut parent_of_joint: BTreeMap<usize, usize> = BTreeMap::new();
    for (ni, node) in doc.nodes.iter().enumerate() {
        let Some(p) = u32::try_from(ni)
            .ok()
            .and_then(|n| joint_of_node.get(&n))
            .copied()
        else {
            continue;
        };
        for c in &node.children {
            if let Some(ci) = joint_of_node.get(c) {
                parent_of_joint.insert(*ci, p);
            }
        }
    }
    let ibms = match skin.inverse_bind_matrices {
        None => vec![IDENTITY; skin.joints.len()],
        Some(a) => {
            let m = gltf.read_vec::<16>(a as usize)?;
            if m.iter().take(skin.joints.len()).flatten().any(|x| !x.is_finite()) {
                return rule("skins[0].inverseBindMatrices", "values must be finite");
            }
            m
        }
    };
    let mut joints = Vec::with_capacity(skin.joints.len());
    for (i, (n, ibm)) in skin.joints.iter().zip(ibms).enumerate() {
        joints.push(PartJoint {
            name: doc.nodes.get(*n as usize).and_then(|x| x.name.clone()),
            parent: parent_of_joint.get(&i).copied(),
            inverse_bind_matrix: ibm,
        });
    }
    Ok(joints)
}

type InfluenceSets = (Vec<Vec<[u16; 4]>>, Vec<Vec<[f32; 4]>>);

fn set_index(semantic: &str) -> Option<usize> {
    let n = semantic
        .strip_prefix("JOINTS_")
        .or_else(|| semantic.strip_prefix("WEIGHTS_"))?;
    n.parse().ok()
}

fn read_influences(
    gltf: &Gltf,
    p: &Primitive,
    at: &str,
    joint_count: usize,
) -> Result<InfluenceSets, PartError> {
    let mut sets = 0;
    while sets <= MAX_INFLUENCE_SETS {
        let j = p.attributes.contains_key(&format!("JOINTS_{sets}"));
        let w = p.attributes.contains_key(&format!("WEIGHTS_{sets}"));
        match (j, w) {
            (true, true) => sets += 1,
            (false, false) => break,
            _ => {
                return rule(
                    at,
                    format!("JOINTS_{sets} and WEIGHTS_{sets} must come together (CHR-021)"),
                );
            }
        }
    }
    if sets == 0 {
        return rule(at, "a part primitive needs JOINTS_0 and WEIGHTS_0 (CHR-020)");
    }
    if sets > MAX_INFLUENCE_SETS {
        return rule(
            at,
            format!(
                "more than {MAX_INFLUENCE_SETS} influence sets ({} influences per vertex)",
                MAX_INFLUENCE_SETS * 4
            ),
        );
    }
    if let Some(s) = p
        .attributes
        .keys()
        .find(|s| set_index(s).is_some_and(|n| n >= sets))
    {
        return rule(
            at,
            format!("{s} has no matching set below it (sets must be numbered from 0)"),
        );
    }
    let mut jsets = Vec::with_capacity(sets);
    let mut wsets = Vec::with_capacity(sets);
    for n in 0..sets {
        let ja = p.attributes.get(&format!("JOINTS_{n}")).copied().unwrap_or(0) as usize;
        let wa = p.attributes.get(&format!("WEIGHTS_{n}")).copied().unwrap_or(0) as usize;
        let flat = gltf.read_u32(ja)?;
        let mut js = Vec::with_capacity(flat.len() / 4);
        for (v, chunk) in flat.as_chunks::<4>().0.iter().enumerate() {
            if let Some(bad) = chunk.iter().find(|j| **j as usize >= joint_count) {
                return rule(
                    format!("{at}.JOINTS_{n}"),
                    format!(
                        "vertex {v}: joint index {bad} is not below the skin's joint count {joint_count}"
                    ),
                );
            }
            js.push(chunk.map(|j| u16::try_from(j).unwrap_or(u16::MAX)));
        }
        let ws = gltf.read_vec::<4>(wa)?;
        if let Some((v, w)) = ws
            .iter()
            .enumerate()
            .find(|(_, w)| w.iter().any(|x| !x.is_finite() || *x < 0.0))
        {
            return rule(
                format!("{at}.WEIGHTS_{n}"),
                format!("vertex {v}: weights {w:?} must be finite and not negative"),
            );
        }
        jsets.push(js);
        wsets.push(ws);
    }
    Ok((jsets, wsets))
}
