//! `skeleton` assets (`*.skel.glb`, spec/specs/15-characters.md §1, CHR-001 to CHR-004): the joint
//! hierarchy, its rest pose, the authoritative inverse bind matrices and the character bounds, with the
//! joint-matrix rules every posed character uses.
//!
//! Matrices are column-major `[f32; 16]` like glTF (element `(row, col)` at `col * 4 + row`) and act on
//! column vectors: a skinning matrix is `joint matrix × inverse bind matrix`, which is the spec's
//! row-vector "position × inverse bind matrix × current joint matrix" (CHR-021) written the glTF way.

use std::fmt;

use crate::gltf::json::{Object, Value};
use crate::gltf::{
    AccessorData, AccessorSpec, CS_JOINT, ElementType, GlbBuilder, Gltf, GltfError, Limits, Node, Scene, Skin,
};
use crate::mesh::Bounds;

/// The `skeleton` format version.
pub const FORMAT_VERSION: u32 = 1;
/// The asset kind (PKG-050, PKG-082: `*.skel.glb`).
pub const KIND: &str = "skeleton";
/// Most joints in a skeleton (checked before anything sized by the joint count is allocated).
pub const MAX_JOINTS: usize = 1024;
/// A box axis thinner than this, in metres, is widened (CHR-004).
pub const THIN_AXIS: f32 = 0.5;
/// How far a thin axis is widened on each side, in metres (CHR-004).
pub const THIN_AXIS_MARGIN: f32 = 0.25;

/// A 4×4 matrix, column-major (glTF order).
pub type Mat4 = [f32; 16];

/// The identity matrix.
pub const IDENTITY: Mat4 = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

/// A joint's local transform: translation, rotation (quaternion `x, y, z, w`, as stored: not necessarily
/// unit length, see [`normalize_rotation`]) and scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JointTransform {
    /// Translation, metres.
    pub translation: [f32; 3],
    /// Rotation quaternion `x, y, z, w`.
    pub rotation: [f32; 4],
    /// Scale.
    pub scale: [f32; 3],
}

impl JointTransform {
    /// No translation, no rotation, unit scale.
    pub const IDENTITY: JointTransform = JointTransform {
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
    };

    fn is_finite(&self) -> bool {
        self.translation
            .iter()
            .chain(&self.rotation)
            .chain(&self.scale)
            .all(|v| v.is_finite())
    }
}

impl Default for JointTransform {
    fn default() -> Self {
        JointTransform::IDENTITY
    }
}

/// One joint of a skeleton.
#[derive(Debug, Clone, PartialEq)]
pub struct Joint {
    /// The node's `name`.
    pub name: Option<String>,
    /// The parent joint's index; `None` for a root. Always below this joint's own index (CHR-001).
    pub parent: Option<usize>,
    /// The rest pose (the node's translation, rotation and scale).
    pub rest: JointTransform,
    /// `CS_joint.scale_in_parent_space` (CHR-003): the local matrix is T × S × R instead of T × R × S.
    pub scale_in_parent_space: bool,
    /// The joint's inverse bind matrix, used as stored (CHR-002).
    pub inverse_bind: Mat4,
}

/// Why a skeleton was refused, or could not be written.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum SkeletonError {
    /// The shared glTF layer refused the file, or the writer failed.
    Gltf(GltfError),
    /// A skeleton rule is broken.
    Invalid {
        /// Where, for example `skins[0]` or `joints[3]`.
        at: String,
        /// What is wrong.
        reason: String,
    },
}

impl SkeletonError {
    fn invalid(at: impl Into<String>, reason: impl Into<String>) -> Self {
        SkeletonError::Invalid {
            at: at.into(),
            reason: reason.into(),
        }
    }
}

impl fmt::Display for SkeletonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SkeletonError::Gltf(e) => write!(f, "{e}"),
            SkeletonError::Invalid { at, reason } => write!(f, "skeleton: {at}: {reason}"),
        }
    }
}

impl std::error::Error for SkeletonError {}

impl From<GltfError> for SkeletonError {
    fn from(e: GltfError) -> Self {
        SkeletonError::Gltf(e)
    }
}

/// A summary of a valid skeleton, from [`validate`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct SkeletonInfo {
    /// [`FORMAT_VERSION`].
    pub format_version: u32,
    /// Joints.
    pub joints: usize,
    /// Root joints.
    pub roots: usize,
    /// The character box (CHR-004).
    pub bounds: Bounds,
}

/// A validated skeleton.
#[derive(Debug, Clone, PartialEq)]
pub struct Skeleton {
    joints: Vec<Joint>,
    /// The glb node index of each joint.
    nodes: Vec<u32>,
    bounds: Bounds,
}

/// Validates a `skeleton` asset for `cs-pack build` (PKG-091).
///
/// # Errors
/// The first problem found.
pub fn validate(bytes: &[u8]) -> Result<SkeletonInfo, SkeletonError> {
    Ok(Skeleton::from_slice(bytes)?.info())
}

impl Skeleton {
    /// A skeleton from joints in joint-index order, checking every rule a file must follow: 1 to
    /// [`MAX_JOINTS`] joints in depth-first pre-order (CHR-001), finite rest values, finite and invertible
    /// inverse bind matrices.
    ///
    /// # Errors
    /// The first broken rule.
    pub fn new(joints: Vec<Joint>) -> Result<Skeleton, SkeletonError> {
        let n = joints.len();
        let nodes = (0..n)
            .map(|i| u32::try_from(i).map_err(|_| SkeletonError::invalid("joints", "too many joints")))
            .collect::<Result<Vec<_>, _>>()?;
        Skeleton::build(joints, nodes)
    }

    fn build(joints: Vec<Joint>, nodes: Vec<u32>) -> Result<Skeleton, SkeletonError> {
        if joints.is_empty() {
            return Err(SkeletonError::invalid(
                "joints",
                "a skeleton needs at least one joint",
            ));
        }
        if joints.len() > MAX_JOINTS {
            return Err(SkeletonError::invalid(
                "joints",
                format!("{} joints; at most {MAX_JOINTS} allowed", joints.len()),
            ));
        }
        // Depth-first pre-order (CHR-001): each joint's parent is the previous joint or one of its
        // ancestors; a root closes every open subtree.
        let mut path: Vec<usize> = Vec::new();
        for (j, joint) in joints.iter().enumerate() {
            let at = || format!("joints[{j}]");
            match joint.parent {
                None => path.clear(),
                Some(p) => {
                    while path.last().is_some_and(|&top| top != p) {
                        path.pop();
                    }
                    if path.is_empty() {
                        return Err(SkeletonError::invalid(
                            at(),
                            format!(
                                "parent {p} is not the previous joint or one of its ancestors; joints must be \
                                 in depth-first pre-order (CHR-001)"
                            ),
                        ));
                    }
                }
            }
            path.push(j);
            if !joint.rest.is_finite() {
                return Err(SkeletonError::invalid(at(), "rest values must be finite"));
            }
            if joint.inverse_bind.iter().any(|v| !v.is_finite()) {
                return Err(SkeletonError::invalid(
                    at(),
                    "the inverse bind matrix must be finite",
                ));
            }
            if mat4_inverse(&joint.inverse_bind).is_none() {
                return Err(SkeletonError::invalid(
                    at(),
                    "the inverse bind matrix is not invertible (CHR-004 needs the bind position)",
                ));
            }
        }
        let bounds = character_box(&joints);
        Ok(Skeleton {
            joints,
            nodes,
            bounds,
        })
    }

    /// Reads and validates a skeleton glb with default limits.
    ///
    /// # Errors
    /// The first problem found.
    pub fn from_slice(bytes: &[u8]) -> Result<Skeleton, SkeletonError> {
        Skeleton::from_slice_with(bytes, &Limits::default())
    }

    /// Reads and validates a skeleton glb.
    ///
    /// # Errors
    /// The first problem found.
    pub fn from_slice_with(bytes: &[u8], limits: &Limits) -> Result<Skeleton, SkeletonError> {
        Skeleton::from_gltf(&Gltf::from_slice_with(bytes, limits)?)
    }

    /// Checks the skeleton rules on an already-read glb (CHR-001 to CHR-003): one skin listing every node
    /// of the document in depth-first pre-order of the scene, joints given by translation, rotation and
    /// scale (no `matrix`), explicit `MAT4` `FLOAT` inverse bind matrices; no meshes or animations.
    ///
    /// # Errors
    /// The first problem found.
    pub fn from_gltf(gltf: &Gltf) -> Result<Skeleton, SkeletonError> {
        let doc = gltf.document();
        if doc.skins.len() != 1 {
            return Err(SkeletonError::invalid(
                "skins",
                format!(
                    "a skeleton has exactly one skin (CHR-001); found {}",
                    doc.skins.len()
                ),
            ));
        }
        if !doc.meshes.is_empty() {
            return Err(SkeletonError::invalid("meshes", "a skeleton has no meshes"));
        }
        if !doc.animations.is_empty() {
            return Err(SkeletonError::invalid(
                "animations",
                "a skeleton has no animations (timelines are separate assets, CHR-010)",
            ));
        }
        let skin = doc
            .skins
            .first()
            .ok_or_else(|| SkeletonError::invalid("skins", "missing"))?;
        let n = skin.joints.len();
        if n > MAX_JOINTS {
            return Err(SkeletonError::invalid(
                "skins[0].joints",
                format!("{n} joints; at most {MAX_JOINTS} allowed"),
            ));
        }
        if doc.nodes.len() != n {
            return Err(SkeletonError::invalid(
                "nodes",
                format!(
                    "{} nodes but {n} joints; every node of a skeleton is a joint (CHR-001)",
                    doc.nodes.len()
                ),
            ));
        }
        let scene = select_scene(doc.scene, &doc.scenes)?;
        // Depth-first pre-order of the scene, children in order (CHR-001).
        let mut order: Vec<(u32, Option<usize>)> = Vec::with_capacity(n);
        let mut stack: Vec<(u32, Option<usize>)> = scene.nodes.iter().rev().map(|&r| (r, None)).collect();
        while let Some((node, parent)) = stack.pop() {
            if order.len() >= n {
                return Err(SkeletonError::invalid(
                    "scene",
                    "the hierarchy has more entries than nodes",
                ));
            }
            let me = order.len();
            order.push((node, parent));
            let children = &doc
                .nodes
                .get(node as usize)
                .ok_or_else(|| SkeletonError::invalid("scene", format!("node {node} does not exist")))?
                .children;
            stack.extend(children.iter().rev().map(|&c| (c, Some(me))));
        }
        if order.len() != n {
            return Err(SkeletonError::invalid(
                "scene",
                format!(
                    "the scene holds {} nodes; every node must be a joint in the scene",
                    order.len()
                ),
            ));
        }
        if let Some(j) = order
            .iter()
            .zip(&skin.joints)
            .position(|((node, _), joint)| node != joint)
        {
            return Err(SkeletonError::invalid(
                "skins[0].joints",
                format!(
                    "joint {j} is node {}, but depth-first pre-order of the scene gives node {} (CHR-001)",
                    skin.joints.get(j).copied().unwrap_or_default(),
                    order.get(j).map_or(0, |o| o.0)
                ),
            ));
        }
        let Some(ibm) = skin.inverse_bind_matrices else {
            return Err(SkeletonError::invalid(
                "skins[0]",
                "inverseBindMatrices is required: a skeleton's inverse bind matrices are explicit (CHR-002)",
            ));
        };
        let matrices = gltf.read_vec::<16>(ibm as usize)?;
        let mut joints = Vec::with_capacity(n);
        let mut nodes = Vec::with_capacity(n);
        for ((node, parent), inverse_bind) in order.into_iter().zip(matrices) {
            let at = format!("nodes[{node}]");
            let nd = doc
                .nodes
                .get(node as usize)
                .ok_or_else(|| SkeletonError::invalid(&at, "does not exist"))?;
            if nd.matrix.is_some() {
                return Err(SkeletonError::invalid(
                    &at,
                    "a joint gives translation, rotation and scale, not a matrix (CHR-003)",
                ));
            }
            if nd.mesh.is_some() || nd.skin.is_some() {
                return Err(SkeletonError::invalid(&at, "a joint has no mesh or skin"));
            }
            let scale_in_parent_space = read_cs_joint(&at, &nd.extensions)?;
            let d = JointTransform::IDENTITY;
            joints.push(Joint {
                name: nd.name.clone(),
                parent,
                rest: JointTransform {
                    translation: nd.translation.unwrap_or(d.translation),
                    rotation: nd.rotation.unwrap_or(d.rotation),
                    scale: nd.scale.unwrap_or(d.scale),
                },
                scale_in_parent_space,
                inverse_bind,
            });
            nodes.push(node);
        }
        Skeleton::build(joints, nodes)
    }

    /// The joints, in joint-index order.
    #[must_use]
    pub fn joints(&self) -> &[Joint] {
        &self.joints
    }

    /// Number of joints.
    #[must_use]
    pub fn len(&self) -> usize {
        self.joints.len()
    }

    /// Always false: a skeleton has at least one joint.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.joints.is_empty()
    }

    /// The glb node index of joint `joint` (timelines target nodes, CHR-010). For skeletons made with
    /// [`Skeleton::new`] it equals the joint index.
    #[must_use]
    pub fn joint_node(&self, joint: usize) -> Option<u32> {
        self.nodes.get(joint).copied()
    }

    /// The joint whose glb node is `node`.
    #[must_use]
    pub fn node_joint(&self, node: u32) -> Option<usize> {
        self.nodes.iter().position(|&n| n == node)
    }

    /// The node structure: the children of each glb node, in node-index order. A timeline of "the same
    /// structure" (CHR-010) has the same list.
    #[must_use]
    pub fn node_children(&self) -> Vec<Vec<u32>> {
        let mut children = vec![Vec::new(); self.joints.len()];
        for (j, joint) in self.joints.iter().enumerate() {
            if let Some(p) = joint.parent
                && let (Some(&pn), Some(&me)) = (self.nodes.get(p), self.nodes.get(j))
                && let Some(c) = children.get_mut(pn as usize)
            {
                c.push(me);
            }
        }
        children
    }

    /// The rest pose of every joint.
    #[must_use]
    pub fn rest_pose(&self) -> Vec<JointTransform> {
        self.joints.iter().map(|j| j.rest).collect()
    }

    /// The character box (CHR-004): the box around the joints' bind-pose positions (the translations of
    /// the inverses of the inverse bind matrices), each axis thinner than [`THIN_AXIS`] widened by
    /// [`THIN_AXIS_MARGIN`] on each side.
    #[must_use]
    pub fn bounds(&self) -> Bounds {
        self.bounds
    }

    /// The character radius (CHR-004): half the box diagonal.
    #[must_use]
    pub fn radius(&self) -> f32 {
        self.bounds.radius()
    }

    /// The character height (CHR-004): the box's top times the character's vertical scale.
    #[must_use]
    pub fn height(&self, vertical_scale: f32) -> f32 {
        self.bounds.max[1] * vertical_scale
    }

    /// Joint `joint`'s local matrix for `transform` (CHR-003), or the identity for a joint that does
    /// not exist.
    #[must_use]
    pub fn local_matrix(&self, joint: usize, transform: &JointTransform) -> Mat4 {
        self.joints
            .get(joint)
            .map_or(IDENTITY, |j| local_matrix(transform, j.scale_in_parent_space))
    }

    /// The character-space matrix of every joint for `pose` (one transform per joint; a missing entry
    /// uses the joint's rest value), parents before children (ANI-010).
    #[must_use]
    pub fn pose_matrices(&self, pose: &[JointTransform]) -> Vec<Mat4> {
        let mut out: Vec<Mat4> = Vec::with_capacity(self.joints.len());
        for (j, joint) in self.joints.iter().enumerate() {
            let t = pose.get(j).unwrap_or(&joint.rest);
            let local = local_matrix(t, joint.scale_in_parent_space);
            let m = match joint.parent.and_then(|p| out.get(p)) {
                Some(parent) => mat4_mul(parent, &local),
                None => local,
            };
            out.push(m);
        }
        out
    }

    /// The skinning matrix of every joint: its matrix in `pose_matrices` (from
    /// [`Skeleton::pose_matrices`]) times its stored inverse bind matrix, never one recomputed from the
    /// rest pose (CHR-002). A vertex in bind space maps to character space by
    /// [`transform_point`]`(&skin[j], p)`.
    #[must_use]
    pub fn skin_matrices(&self, pose_matrices: &[Mat4]) -> Vec<Mat4> {
        self.joints
            .iter()
            .zip(pose_matrices)
            .map(|(j, m)| mat4_mul(m, &j.inverse_bind))
            .collect()
    }

    /// A summary.
    #[must_use]
    pub fn info(&self) -> SkeletonInfo {
        SkeletonInfo {
            format_version: FORMAT_VERSION,
            joints: self.joints.len(),
            roots: self.joints.iter().filter(|j| j.parent.is_none()).count(),
            bounds: self.bounds,
        }
    }

    /// Writes the skeleton as a glb: node `i` is joint `i`, the scene lists the root joints in order, one
    /// skin lists every joint, rest values other than the default are written, `CS_joint` appears (and is
    /// required) only on joints with `scale_in_parent_space`. The same skeleton always gives the same
    /// bytes, and reading them gives an equal skeleton.
    ///
    /// # Errors
    /// The writer's checks fail (not expected for a valid skeleton).
    pub fn to_glb(&self) -> Result<Vec<u8>, SkeletonError> {
        let n = u32::try_from(self.joints.len())
            .map_err(|_| SkeletonError::invalid("joints", "too many joints"))?;
        let mut b = GlbBuilder::new();
        let ibm = b.add_accessor(AccessorSpec::new(
            AccessorData::F32(self.joints.iter().flat_map(|j| j.inverse_bind).collect()),
            ElementType::Mat4,
        ))?;
        let d = JointTransform::IDENTITY;
        let mut nodes: Vec<Node> = Vec::with_capacity(self.joints.len());
        let mut roots = Vec::new();
        let mut needs_ext = false;
        for (i, j) in (0u32..).zip(&self.joints) {
            let mut node = Node {
                name: j.name.clone(),
                translation: (j.rest.translation != d.translation).then_some(j.rest.translation),
                rotation: (j.rest.rotation != d.rotation).then_some(j.rest.rotation),
                scale: (j.rest.scale != d.scale).then_some(j.rest.scale),
                ..Node::default()
            };
            if j.scale_in_parent_space {
                needs_ext = true;
                let mut ext = Object::new();
                ext.insert("scale_in_parent_space".into(), Value::Bool(true));
                node.extensions.insert(CS_JOINT.into(), Value::Object(ext));
            }
            nodes.push(node);
            match j.parent.and_then(|p| nodes.get_mut(p)) {
                Some(parent) => parent.children.push(i),
                None => roots.push(i),
            }
        }
        if needs_ext {
            b.require_extension(CS_JOINT);
        }
        let doc = b.document_mut();
        doc.nodes = nodes;
        doc.scenes = vec![Scene {
            nodes: roots,
            ..Scene::default()
        }];
        doc.scene = Some(0);
        doc.skins = vec![Skin {
            inverse_bind_matrices: Some(ibm),
            joints: (0..n).collect(),
            ..Skin::default()
        }];
        Ok(b.finish()?)
    }
}

fn select_scene(scene: Option<u32>, scenes: &[Scene]) -> Result<&Scene, SkeletonError> {
    match scene {
        Some(s) => scenes
            .get(s as usize)
            .ok_or_else(|| SkeletonError::invalid("scene", "does not exist")),
        None if scenes.len() == 1 => scenes
            .first()
            .ok_or_else(|| SkeletonError::invalid("scenes", "missing")),
        None => Err(SkeletonError::invalid(
            "scene",
            "a skeleton needs one scene, or `scene` naming the joint hierarchy",
        )),
    }
}

const CS_JOINT_KEYS: &[&str] = &["scale_in_parent_space", "extensions", "extras"];

fn read_cs_joint(at: &str, ext: &Object) -> Result<bool, SkeletonError> {
    let Some(v) = ext.get(CS_JOINT) else {
        return Ok(false);
    };
    let at = format!("{at}.extensions.{CS_JOINT}");
    let o = v
        .as_object()
        .ok_or_else(|| SkeletonError::invalid(&at, "must be an object"))?;
    if let Some(k) = o.keys().find(|k| !CS_JOINT_KEYS.contains(&k.as_str())) {
        return Err(SkeletonError::invalid(&at, format!("unknown field `{k}`")));
    }
    match o.get("scale_in_parent_space") {
        None => Ok(false),
        Some(v) => v
            .as_bool()
            .ok_or_else(|| SkeletonError::invalid(&at, "scale_in_parent_space must be true or false")),
    }
}

fn character_box(joints: &[Joint]) -> Bounds {
    let points: Vec<[f32; 3]> = joints
        .iter()
        .filter_map(|j| mat4_inverse(&j.inverse_bind))
        .map(|m| [m[12], m[13], m[14]])
        .collect();
    let mut b = Bounds::of(&points).unwrap_or(Bounds {
        min: [0.0; 3],
        max: [0.0; 3],
    });
    for (lo, hi) in b.min.iter_mut().zip(b.max.iter_mut()) {
        if *hi - *lo < THIN_AXIS {
            *lo -= THIN_AXIS_MARGIN;
            *hi += THIN_AXIS_MARGIN;
        }
    }
    b
}

/// A rotation ready for use (CHR-003): `q` normalised, or no rotation (`0, 0, 0, 1`) when `q` is all
/// zero (or cannot be normalised).
#[must_use]
pub fn normalize_rotation(q: [f32; 4]) -> [f32; 4] {
    let [x, y, z, w] = q.map(f64::from);
    let len = (x * x + y * y + z * z + w * w).sqrt();
    if len == 0.0 || !len.is_finite() {
        return [0.0, 0.0, 0.0, 1.0];
    }
    [x / len, y / len, z / len, w / len].map(|v| v as f32)
}

/// A joint's local matrix (CHR-003): translation × rotation × scale, or translation × scale × rotation
/// when `scale_in_parent_space`; the rotation is normalised first ([`normalize_rotation`]).
#[must_use]
pub fn local_matrix(t: &JointTransform, scale_in_parent_space: bool) -> Mat4 {
    let [x, y, z, w] = normalize_rotation(t.rotation);
    // r[row][col]
    let r = [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - z * w),
            2.0 * (x * z + y * w),
        ],
        [
            2.0 * (x * y + z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - x * w),
        ],
        [
            2.0 * (x * z - y * w),
            2.0 * (y * z + x * w),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ];
    let s = t.scale;
    let mut m = IDENTITY;
    for (row, (r_row, s_row)) in r.iter().zip(s).enumerate() {
        for (col, (rv, s_col)) in r_row.iter().zip(s).enumerate() {
            let k = if scale_in_parent_space { s_row } else { s_col };
            if let Some(e) = m.get_mut(col * 4 + row) {
                *e = rv * k;
            }
        }
    }
    let [tx, ty, tz] = t.translation;
    m[12] = tx;
    m[13] = ty;
    m[14] = tz;
    m
}

/// `a × b`.
#[must_use]
pub fn mat4_mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [0.0f32; 16];
    for (i, o) in out.iter_mut().enumerate() {
        let (col, row) = (i / 4, i % 4);
        *o = (0..4)
            .map(|k| a.get(k * 4 + row).copied().unwrap_or(0.0) * b.get(col * 4 + k).copied().unwrap_or(0.0))
            .sum();
    }
    out
}

/// `m × (p, 1)`, the point `p` transformed by `m`.
#[must_use]
pub fn transform_point(m: &Mat4, p: [f32; 3]) -> [f32; 3] {
    let [x, y, z] = p;
    [
        m[0] * x + m[4] * y + m[8] * z + m[12],
        m[1] * x + m[5] * y + m[9] * z + m[13],
        m[2] * x + m[6] * y + m[10] * z + m[14],
    ]
}

/// The inverse of `m` (computed in `f64`), or `None` when it is singular or the result is not finite.
#[must_use]
pub fn mat4_inverse(m: &Mat4) -> Option<Mat4> {
    let a = m.map(f64::from);
    let mut inv = [0.0f64; 16];
    inv[0] = a[5] * a[10] * a[15] - a[5] * a[11] * a[14] - a[9] * a[6] * a[15]
        + a[9] * a[7] * a[14]
        + a[13] * a[6] * a[11]
        - a[13] * a[7] * a[10];
    inv[4] = -a[4] * a[10] * a[15] + a[4] * a[11] * a[14] + a[8] * a[6] * a[15]
        - a[8] * a[7] * a[14]
        - a[12] * a[6] * a[11]
        + a[12] * a[7] * a[10];
    inv[8] = a[4] * a[9] * a[15] - a[4] * a[11] * a[13] - a[8] * a[5] * a[15]
        + a[8] * a[7] * a[13]
        + a[12] * a[5] * a[11]
        - a[12] * a[7] * a[9];
    inv[12] = -a[4] * a[9] * a[14] + a[4] * a[10] * a[13] + a[8] * a[5] * a[14]
        - a[8] * a[6] * a[13]
        - a[12] * a[5] * a[10]
        + a[12] * a[6] * a[9];
    inv[1] = -a[1] * a[10] * a[15] + a[1] * a[11] * a[14] + a[9] * a[2] * a[15]
        - a[9] * a[3] * a[14]
        - a[13] * a[2] * a[11]
        + a[13] * a[3] * a[10];
    inv[5] = a[0] * a[10] * a[15] - a[0] * a[11] * a[14] - a[8] * a[2] * a[15]
        + a[8] * a[3] * a[14]
        + a[12] * a[2] * a[11]
        - a[12] * a[3] * a[10];
    inv[9] = -a[0] * a[9] * a[15] + a[0] * a[11] * a[13] + a[8] * a[1] * a[15]
        - a[8] * a[3] * a[13]
        - a[12] * a[1] * a[11]
        + a[12] * a[3] * a[9];
    inv[13] = a[0] * a[9] * a[14] - a[0] * a[10] * a[13] - a[8] * a[1] * a[14]
        + a[8] * a[2] * a[13]
        + a[12] * a[1] * a[10]
        - a[12] * a[2] * a[9];
    inv[2] = a[1] * a[6] * a[15] - a[1] * a[7] * a[14] - a[5] * a[2] * a[15]
        + a[5] * a[3] * a[14]
        + a[13] * a[2] * a[7]
        - a[13] * a[3] * a[6];
    inv[6] = -a[0] * a[6] * a[15] + a[0] * a[7] * a[14] + a[4] * a[2] * a[15]
        - a[4] * a[3] * a[14]
        - a[12] * a[2] * a[7]
        + a[12] * a[3] * a[6];
    inv[10] = a[0] * a[5] * a[15] - a[0] * a[7] * a[13] - a[4] * a[1] * a[15]
        + a[4] * a[3] * a[13]
        + a[12] * a[1] * a[7]
        - a[12] * a[3] * a[5];
    inv[14] = -a[0] * a[5] * a[14] + a[0] * a[6] * a[13] + a[4] * a[1] * a[14]
        - a[4] * a[2] * a[13]
        - a[12] * a[1] * a[6]
        + a[12] * a[2] * a[5];
    inv[3] = -a[1] * a[6] * a[11] + a[1] * a[7] * a[10] + a[5] * a[2] * a[11]
        - a[5] * a[3] * a[10]
        - a[9] * a[2] * a[7]
        + a[9] * a[3] * a[6];
    inv[7] = a[0] * a[6] * a[11] - a[0] * a[7] * a[10] - a[4] * a[2] * a[11]
        + a[4] * a[3] * a[10]
        + a[8] * a[2] * a[7]
        - a[8] * a[3] * a[6];
    inv[11] = -a[0] * a[5] * a[11] + a[0] * a[7] * a[9] + a[4] * a[1] * a[11]
        - a[4] * a[3] * a[9]
        - a[8] * a[1] * a[7]
        + a[8] * a[3] * a[5];
    inv[15] = a[0] * a[5] * a[10] - a[0] * a[6] * a[9] - a[4] * a[1] * a[10]
        + a[4] * a[2] * a[9]
        + a[8] * a[1] * a[6]
        - a[8] * a[2] * a[5];
    let det = a[0] * inv[0] + a[1] * inv[4] + a[2] * inv[8] + a[3] * inv[12];
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    let out = inv.map(|v| (v / det) as f32);
    out.iter().all(|v| v.is_finite()).then_some(out)
}
