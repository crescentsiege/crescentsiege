//! Shape GLBs, identified by a scene root's `CS_shape` extension (MESH-040 to MESH-045).
//!
//! See `docs/formats/mesh.md` for the format and renderer-facing evaluation API.

mod animation;
mod evaluation;
mod sway;
mod transform;

pub use animation::RootAnimation;
pub use evaluation::{
    CullSettings, CullView, EvaluationError, PartPose, ShapePose, ShapeSphereScale, VisiblePart,
};
pub use sway::{DEFAULT_RETARGET_MAX, Sway, SwayState};
pub use transform::{Matrix, Transform};

use crate::gltf::json::{Object, Value};
use crate::gltf::{
    CS_COLLISION, CS_PART, CS_SHAPE, Document, GlbBuilder, Gltf, GltfError, Limits, Node, write_glb,
};
use crate::mesh::collision::{self, CollisionKind, CollisionMesh, DecodedBudget};
use crate::mesh::{Bounds, MeshAsset, MeshError};

/// Shape format version.
pub const FORMAT_VERSION: u32 = crate::mesh::FORMAT_VERSION;

/// Why a shape file could not be read or written.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ShapeError {
    /// The shared glTF layer refused the file.
    #[error(transparent)]
    Gltf(#[from] GltfError),
    /// The mesh layer refused geometry or a material.
    #[error(transparent)]
    Mesh(#[from] MeshError),
    /// A shape rule was broken.
    #[error("{at}: {reason}")]
    Invalid {
        /// Path in the glTF document.
        at: String,
        /// Rule broken at that path.
        reason: String,
    },
}

fn invalid(at: impl Into<String>, reason: impl Into<String>) -> ShapeError {
    ShapeError::Invalid {
        at: at.into(),
        reason: reason.into(),
    }
}

/// The optional collision node references in `CS_shape`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShapeRoot {
    /// Node index of a solid collision mesh.
    pub collision: Option<u32>,
    /// Node index of a climb collision mesh.
    pub climb: Option<u32>,
}

impl ShapeRoot {
    /// Encodes the root node's `CS_shape` extension.
    #[must_use]
    pub fn to_json(self) -> Value {
        Value::Object(
            [("collision", self.collision), ("climb", self.climb)]
                .into_iter()
                .filter_map(|(name, node)| Some((name.into(), Value::uint(u64::from(node?)))))
                .collect(),
        )
    }

    fn read(value: &Value, at: &str) -> Result<Self, ShapeError> {
        let object = fields(value, at, &["collision", "climb"])?;
        let node = |key: &str| {
            object
                .get(key)
                .map(|v| {
                    v.as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .ok_or_else(|| invalid(format!("{at}.{key}"), "expected a node index"))
                })
                .transpose()
        };
        Ok(Self {
            collision: node("collision")?,
            climb: node("climb")?,
        })
    }
}

/// The local axis a Y-facing part turns toward the camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FaceAxis {
    #[default]
    PlusZ,
    MinusZ,
}

/// The optional per-part behaviours defined by `CS_part`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PartBehavior {
    /// Face the camera about world Y while keeping the world pivot.
    pub face_camera_y: bool,
    /// Rock about the pivot using a per-instance sway state.
    pub sway: Option<Sway>,
}

impl PartBehavior {
    /// Encodes a node's `CS_part` extension, omitting defaults.
    #[must_use]
    pub fn to_json(self) -> Value {
        self.to_json_with_face_axis(FaceAxis::PlusZ)
    }

    /// Encodes a node's `CS_part` extension with the supplied camera-facing axis.
    #[must_use]
    pub fn to_json_with_face_axis(self, face_axis: FaceAxis) -> Value {
        let mut object = Object::new();
        if self.face_camera_y {
            object.insert("face_camera_y".into(), Value::Bool(true));
        }
        if face_axis == FaceAxis::MinusZ {
            object.insert("face_axis".into(), Value::String("minus_z".into()));
        }
        if let Some(sway) = self.sway {
            let mut fields = Object::from([(
                "angles".into(),
                Value::Array(sway.angles.map(|angle| Value::float(f64::from(angle))).into()),
            )]);
            if sway.retarget_max != DEFAULT_RETARGET_MAX {
                fields.insert("retarget_max".into(), Value::float(f64::from(sway.retarget_max)));
            }
            object.insert("sway".into(), Value::Object(fields));
        }
        Value::Object(object)
    }

    fn read(value: &Value, at: &str) -> Result<(Self, FaceAxis), ShapeError> {
        let object = fields(value, at, &["face_camera_y", "face_axis", "sway"])?;
        let face_camera_y = match object.get("face_camera_y") {
            None => false,
            Some(v) => v
                .as_bool()
                .ok_or_else(|| invalid(format!("{at}.face_camera_y"), "expected a boolean"))?,
        };
        let face_axis = match object.get("face_axis") {
            None => FaceAxis::PlusZ,
            Some(value) => match value.as_str() {
                Some("plus_z") => FaceAxis::PlusZ,
                Some("minus_z") => FaceAxis::MinusZ,
                _ => return Err(invalid(format!("{at}.face_axis"), "expected plus_z or minus_z")),
            },
        };
        let sway = object
            .get("sway")
            .map(|v| {
                let at = format!("{at}.sway");
                let object = fields(v, &at, &["angles", "retarget_max"])?;
                let angle_error =
                    || invalid(format!("{at}.angles"), "expected three finite numbers in radians");
                let Some([x, y, z]) = object.get("angles").and_then(Value::as_array) else {
                    return Err(angle_error());
                };
                let angles = [
                    finite_float(x).ok_or_else(angle_error)?,
                    finite_float(y).ok_or_else(angle_error)?,
                    finite_float(z).ok_or_else(angle_error)?,
                ];
                let retarget_max = match object.get("retarget_max") {
                    None => DEFAULT_RETARGET_MAX,
                    Some(v) => finite_float(v)
                        .filter(|_| v.as_f64().is_some_and(|n| n >= 0.0))
                        .ok_or_else(|| {
                            invalid(
                                format!("{at}.retarget_max"),
                                "expected a finite, non-negative time",
                            )
                        })?,
                };
                Ok(Sway { angles, retarget_max })
            })
            .transpose()?;
        Ok((Self { face_camera_y, sway }, face_axis))
    }
}

/// A drawable part, in the order of the root's children.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Part {
    /// Node index in the glTF document.
    pub node: u32,
    /// Index into [`MeshAsset::meshes`].
    pub mesh: usize,
    /// Index into [`MeshAsset::materials`], shared by this part's primitives.
    pub material: usize,
    /// Pivot relative to the shape root.
    pub pivot: [f32; 3],
    /// Optional camera and wind behaviours.
    pub behavior: PartBehavior,
    /// Which local Z axis faces the camera when `face_camera_y` is enabled.
    pub face_axis: FaceAxis,
}

/// A collision node attached to the shape root for physics or debug drawing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapeCollision {
    /// Node index in the glTF document.
    pub node: u32,
    /// Index into [`MeshAsset::meshes`].
    pub mesh: usize,
    local: Matrix,
}

impl ShapeCollision {
    /// Collision transform relative to the shape root.
    #[must_use]
    pub fn local_matrix(self) -> Matrix {
        self.local
    }

    /// Collision transform including the evaluated shape root.
    #[must_use]
    pub fn world_matrix(self, pose: &ShapePose) -> Matrix {
        pose.root_matrix().mul(self.local)
    }
}

/// A validated, renderable shape asset.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapeAsset {
    asset: MeshAsset,
    root_node: u32,
    bind: Transform,
    parts: Vec<Part>,
    collision: Option<ShapeCollision>,
    climb: Option<ShapeCollision>,
    mesh_kinds: Vec<Option<CollisionKind>>,
    animation: Option<RootAnimation>,
    bounds: Bounds,
}

impl ShapeAsset {
    /// Reads a shape GLB with default limits.
    ///
    /// # Errors
    /// The first glTF, mesh, collision or shape rule broken.
    pub fn from_slice(bytes: &[u8]) -> Result<Self, ShapeError> {
        Self::from_slice_with(bytes, &Limits::default())
    }

    /// Reads a shape GLB with the supplied limits.
    ///
    /// # Errors
    /// The first glTF, mesh, collision or shape rule broken.
    pub fn from_slice_with(bytes: &[u8], limits: &Limits) -> Result<Self, ShapeError> {
        Self::from_gltf(Gltf::from_slice_with(bytes, limits)?)
    }

    /// Reads the shape in an already validated glTF document.
    ///
    /// # Errors
    /// The document lacks a shape or breaks a mesh, collision or shape rule.
    pub fn from_gltf(gltf: Gltf) -> Result<Self, ShapeError> {
        let doc = gltf.document();
        let mut marked = doc
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(i, n)| Some((i as u32, n, n.extensions.get(CS_SHAPE)?)));
        let Some((root_node, root, extension)) = marked.next() else {
            return Err(invalid("nodes", "a shape needs a scene root with CS_shape"));
        };
        if marked.next().is_some() {
            return Err(invalid(
                "nodes",
                "a shape GLB must have exactly one CS_shape root",
            ));
        }
        let scene = match doc.scene {
            Some(index) => doc.scenes.get(index as usize),
            None => doc.scenes.iter().find(|scene| scene.nodes.contains(&root_node)),
        };
        let scene = scene
            .filter(|scene| scene.nodes.contains(&root_node))
            .ok_or_else(|| invalid("scenes", "CS_shape must be on a root of the selected scene"))?;
        if root.matrix.is_some()
            || root.mesh.is_some()
            || root.skin.is_some()
            || root.extensions.contains_key(CS_PART)
        {
            return Err(invalid(
                format!("nodes[{root_node}]"),
                "a shape root is a TRS node without a mesh or part behaviour",
            ));
        }
        let bind = Transform::from_node(root);
        bind.matrix()
            .map_err(|e| invalid(format!("nodes[{root_node}]"), e.to_string()))?;

        let ext = ShapeRoot::read(extension, &format!("nodes[{root_node}].extensions.{CS_SHAPE}"))?;
        let mesh_kinds = doc
            .meshes
            .iter()
            .enumerate()
            .map(|(index, mesh)| collision::classify(index, mesh))
            .collect::<Result<Vec<_>, _>>()?;
        let mesh_materials = doc
            .meshes
            .iter()
            .map(|mesh| {
                let material = mesh.primitives.first()?.material?;
                mesh.primitives
                    .iter()
                    .all(|p| p.material == Some(material))
                    .then_some(material as usize)
            })
            .collect::<Vec<_>>();
        let collision = read_collision(doc, root_node, ext.collision, CollisionKind::Solid, &mesh_kinds)?;
        let climb = read_collision(doc, root_node, ext.climb, CollisionKind::Climb, &mesh_kinds)?;

        let is_collision_node = |index| ext.collision == Some(index) || ext.climb == Some(index);
        if scene
            .nodes
            .iter()
            .any(|&index| index != root_node && !is_collision_node(index))
        {
            return Err(invalid(
                "scenes",
                "a shape scene may only root the shape and its collision nodes",
            ));
        }

        let parts = root
            .children
            .iter()
            .copied()
            .filter(|&node| !is_collision_node(node))
            .map(|node| read_part(doc, node, &mesh_kinds, &mesh_materials))
            .collect::<Result<Vec<_>, _>>()?;
        if parts.is_empty() {
            return Err(invalid(
                format!("nodes[{root_node}].children"),
                "a shape needs at least one drawable part",
            ));
        }

        let mut budget = DecodedBudget::new(&gltf);
        budget.charge_meshes()?;
        let animation = RootAnimation::read(&gltf, root_node, &mut budget)?;
        let asset = MeshAsset::from_gltf(gltf)?;
        let bounds = shape_bounds(&asset, &parts)?;
        Ok(Self {
            asset,
            root_node,
            bind,
            parts,
            collision,
            climb,
            mesh_kinds,
            animation,
            bounds,
        })
    }

    /// Root node index in the glTF document.
    #[must_use]
    pub fn root_node(&self) -> u32 {
        self.root_node
    }

    /// Root transform stored on the node, before sampling animation.
    #[must_use]
    pub fn bind_transform(&self) -> Transform {
        self.bind
    }

    /// Drawing parts in root child order.
    #[must_use]
    pub fn parts(&self) -> &[Part] {
        &self.parts
    }

    /// Full-detail geometry, materials and the underlying glTF document.
    #[must_use]
    pub fn mesh_asset(&self) -> &MeshAsset {
        &self.asset
    }

    /// Collision attachment of this kind, if present.
    #[must_use]
    pub fn collision(&self, kind: CollisionKind) -> Option<ShapeCollision> {
        match kind {
            CollisionKind::Solid => self.collision,
            CollisionKind::Climb => self.climb,
        }
    }

    /// A document mesh's collision geometry, if it has `CS_collision`.
    #[must_use]
    pub fn collision_mesh(&self, index: usize) -> Option<CollisionMesh<'_>> {
        let kind = self.mesh_kinds.get(index).copied().flatten()?;
        let geometry = self.asset.meshes().get(index)?;
        Some(CollisionMesh { kind, geometry })
    }

    /// The looping root animation, when supplied.
    #[must_use]
    pub fn animation(&self) -> Option<&RootAnimation> {
        self.animation.as_ref()
    }

    /// Union of the rest-pose part boxes in shape space.
    #[must_use]
    pub fn bounds(&self) -> Bounds {
        self.bounds
    }

    /// Writes the validated document deterministically, preserving binary accessor storage.
    ///
    /// # Errors
    /// The shared writer could not encode the document.
    pub fn write_glb(&self) -> Result<Vec<u8>, GltfError> {
        let gltf = self.asset.gltf();
        write_glb(gltf.document(), gltf.bin())
    }
}

/// Whether a scene root identifies a GLB as a shape. The extension's contents are checked by [`validate`].
#[must_use]
pub fn is_shape(doc: &Document) -> bool {
    doc.scenes.iter().flat_map(|scene| &scene.nodes).any(|&index| {
        doc.nodes
            .get(index as usize)
            .is_some_and(|node| node.extensions.contains_key(CS_SHAPE))
    })
}

/// Validates a shape GLB.
///
/// # Errors
/// The first glTF, mesh, collision or shape rule broken.
pub fn validate(bytes: &[u8]) -> Result<(), ShapeError> {
    ShapeAsset::from_slice(bytes).map(|_| ())
}

/// Finishes a new shape GLB and checks it before returning it.
///
/// # Errors
/// The first glTF, mesh, collision or shape rule broken.
pub fn finish_glb(mut builder: GlbBuilder) -> Result<Vec<u8>, ShapeError> {
    builder.require_extension(CS_SHAPE);
    let doc = builder.document();
    let has_parts = doc.nodes.iter().any(|node| node.extensions.contains_key(CS_PART));
    let has_collision = doc
        .meshes
        .iter()
        .flat_map(|m| &m.primitives)
        .any(|p| p.extensions.contains_key(CS_COLLISION));
    if has_parts {
        builder.require_extension(CS_PART);
    }
    if has_collision {
        builder.require_extension(CS_COLLISION);
    }
    let (doc, bin) = builder.into_parts();
    let bytes = write_glb(&doc, &bin)?;
    validate(&bytes)?;
    Ok(bytes)
}

fn fields<'a>(value: &'a Value, at: &str, keys: &[&str]) -> Result<&'a Object, ShapeError> {
    let object = value
        .as_object()
        .ok_or_else(|| invalid(at, "expected an object"))?;
    if let Some(key) = object
        .keys()
        .find(|k| !matches!(k.as_str(), "extensions" | "extras") && !keys.contains(&k.as_str()))
    {
        return Err(invalid(at, format!("unknown field `{key}`")));
    }
    Ok(object)
}

fn finite_float(value: &Value) -> Option<f32> {
    let v = value.as_f64()? as f32;
    v.is_finite().then_some(v)
}

fn read_collision(
    doc: &Document,
    root: u32,
    node: Option<u32>,
    kind: CollisionKind,
    kinds: &[Option<CollisionKind>],
) -> Result<Option<ShapeCollision>, ShapeError> {
    let Some(index) = node else { return Ok(None) };
    let field = match kind {
        CollisionKind::Solid => "collision",
        CollisionKind::Climb => "climb",
    };
    let at = format!("nodes[{root}].extensions.{CS_SHAPE}.{field}");
    let node = doc
        .nodes
        .get(index as usize)
        .ok_or_else(|| invalid(&at, format!("node {index} does not exist")))?;
    let mesh = node
        .mesh
        .map(|m| m as usize)
        .filter(|&m| kinds.get(m) == Some(&Some(kind)))
        .ok_or_else(|| invalid(&at, format!("node {index} must carry a {kind:?} collision mesh")))?;
    if !node.children.is_empty()
        || node.skin.is_some()
        || node.extensions.contains_key(CS_PART)
        || doc
            .nodes
            .iter()
            .enumerate()
            .any(|(i, parent)| i != root as usize && parent.children.contains(&index))
    {
        return Err(invalid(
            &at,
            "a collision node must be an unskinned leaf parented by the shape root or detached",
        ));
    }
    let local = match node.matrix {
        Some(matrix) => Matrix::from_gltf(matrix)
            .ok_or_else(|| invalid(&at, "a collision node needs an affine matrix"))?,
        None => Transform::from_node(node)
            .matrix()
            .map_err(|e| invalid(&at, e.to_string()))?,
    };
    Ok(Some(ShapeCollision {
        node: index,
        mesh,
        local,
    }))
}

fn read_part(
    doc: &Document,
    index: u32,
    kinds: &[Option<CollisionKind>],
    materials: &[Option<usize>],
) -> Result<Part, ShapeError> {
    let at = format!("nodes[{index}]");
    let node: &Node = doc
        .nodes
        .get(index as usize)
        .ok_or_else(|| invalid(&at, "no such node"))?;
    if node.matrix.is_some()
        || node.skin.is_some()
        || !node.children.is_empty()
        || node
            .rotation
            .is_some_and(|[x, y, z, w]| x != 0.0 || y != 0.0 || z != 0.0 || w.abs() != 1.0)
        || node.scale.is_some_and(|s| s != [1.0; 3])
    {
        return Err(invalid(
            &at,
            "a part must be an unskinned leaf with a translation-only transform",
        ));
    }
    let mesh = node
        .mesh
        .map(|m| m as usize)
        .ok_or_else(|| invalid(&at, "a part needs a mesh"))?;
    if kinds.get(mesh).is_some_and(Option::is_some) {
        return Err(invalid(&at, "a collision mesh cannot be a drawable part"));
    }
    let material = materials
        .get(mesh)
        .copied()
        .flatten()
        .ok_or_else(|| invalid(&at, "all primitives of a part mesh must share one material"))?;
    let (behavior, face_axis) = node
        .extensions
        .get(CS_PART)
        .map(|v| PartBehavior::read(v, &format!("{at}.extensions.{CS_PART}")))
        .transpose()?
        .unwrap_or_default();
    Ok(Part {
        node: index,
        mesh,
        material,
        pivot: node.translation.unwrap_or([0.0; 3]),
        behavior,
        face_axis,
    })
}

fn shape_bounds(asset: &MeshAsset, parts: &[Part]) -> Result<Bounds, ShapeError> {
    let mut result: Option<Bounds> = None;
    for part in parts {
        let at = || format!("nodes[{}]", part.node);
        let mesh_bounds = asset
            .meshes()
            .get(part.mesh)
            .ok_or_else(|| invalid(at(), "no such mesh"))?
            .bounds;
        let shift = |mut corner: [f32; 3]| {
            for (v, t) in corner.iter_mut().zip(part.pivot) {
                *v += t;
            }
            corner
        };
        let bounds = Bounds {
            min: shift(mesh_bounds.min),
            max: shift(mesh_bounds.max),
        };
        if !bounds.min.into_iter().chain(bounds.max).all(f32::is_finite) {
            return Err(invalid(at(), "part bounds exceed the shape coordinate range"));
        }
        result = Some(result.map_or(bounds, |previous| previous.union(&bounds)));
    }
    result.ok_or_else(|| invalid("nodes", "no drawable part bounds"))
}
