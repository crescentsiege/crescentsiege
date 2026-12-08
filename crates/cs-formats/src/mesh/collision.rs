//! Collision meshes (MESH-030), standalone or referenced by a [shape](crate::shape).

use crate::gltf::json::{Object, Value};
use crate::gltf::{CS_COLLISION, CS_PROGRESSIVE_MESH, GlbBuilder, Gltf, GltfError, Limits, Mesh, write_glb};

use super::{MeshAsset, MeshData, MeshError};

/// Version of the collision mesh format.
pub const FORMAT_VERSION: u32 = 1;

/// How a collision mesh is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollisionKind {
    /// Blocks movement and picking.
    Solid,
    /// Surface a character may walk up.
    Climb,
}

impl CollisionKind {
    /// Encodes a primitive's `CS_collision` extension.
    #[must_use]
    pub fn to_json(self) -> Value {
        Value::Object(Object::from([(
            "kind".into(),
            Value::string(match self {
                Self::Solid => "solid",
                Self::Climb => "climb",
            }),
        )]))
    }
}

/// A validated collision mesh. Its geometry has only positions and indices.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CollisionMesh<'a> {
    /// Collision category.
    pub kind: CollisionKind,
    /// Triangles and bounds, in mesh-local space.
    pub geometry: &'a MeshData,
}

/// A standalone GLB containing collision meshes.
#[derive(Debug, Clone, PartialEq)]
pub struct CollisionAsset {
    asset: MeshAsset,
    kinds: Vec<CollisionKind>,
}

impl CollisionAsset {
    /// Reads a standalone collision GLB with default limits.
    ///
    /// # Errors
    /// The first glTF or collision rule broken.
    pub fn from_slice(bytes: &[u8]) -> Result<Self, MeshError> {
        Self::from_slice_with(bytes, &Limits::default())
    }

    /// Reads a standalone collision GLB with the supplied limits.
    ///
    /// # Errors
    /// The first glTF or collision rule broken.
    pub fn from_slice_with(bytes: &[u8], limits: &Limits) -> Result<Self, MeshError> {
        Self::from_gltf(Gltf::from_slice_with(bytes, limits)?)
    }

    /// Validates an already-read GLB as a standalone collision asset.
    ///
    /// # Errors
    /// Empty geometry, a shape root, or an invalid or unmarked collision mesh.
    pub fn from_gltf(gltf: Gltf) -> Result<Self, MeshError> {
        if crate::shape::is_shape(gltf.document()) {
            return Err(GltfError::invalid("nodes", "CS_shape identifies this file as a shape").into());
        }
        let kinds = gltf
            .document()
            .meshes
            .iter()
            .enumerate()
            .map(|(i, mesh)| {
                classify(i, mesh)?.ok_or_else(|| {
                    GltfError::invalid(format!("meshes[{i}]"), "a collision mesh needs CS_collision").into()
                })
            })
            .collect::<Result<Vec<_>, MeshError>>()?;
        if kinds.is_empty() {
            return Err(GltfError::invalid("meshes", "a collision asset needs a mesh").into());
        }
        DecodedBudget::new(&gltf).charge_meshes()?;
        Ok(Self {
            asset: MeshAsset::from_gltf(gltf)?,
            kinds,
        })
    }

    /// Collision meshes in document order.
    pub fn meshes(&self) -> impl ExactSizeIterator<Item = CollisionMesh<'_>> {
        self.kinds
            .iter()
            .zip(self.asset.meshes())
            .map(|(&kind, geometry)| CollisionMesh { kind, geometry })
    }

    /// The validated glTF document and binary data.
    #[must_use]
    pub fn gltf(&self) -> &Gltf {
        self.asset.gltf()
    }

    /// Writes the validated document deterministically, preserving binary accessor storage.
    ///
    /// # Errors
    /// The shared writer could not encode the document.
    pub fn write_glb(&self) -> Result<Vec<u8>, GltfError> {
        write_glb(self.gltf().document(), self.gltf().bin())
    }
}

/// Validates a standalone collision GLB.
///
/// # Errors
/// The first glTF or collision rule broken.
pub fn validate(bytes: &[u8]) -> Result<(), MeshError> {
    CollisionAsset::from_slice(bytes).map(|_| ())
}

/// Finishes a new GLB and checks the collision format before returning it.
///
/// # Errors
/// The first glTF or collision rule broken.
pub fn finish_glb(mut builder: GlbBuilder) -> Result<Vec<u8>, MeshError> {
    builder.require_extension(CS_COLLISION);
    let (doc, bin) = builder.into_parts();
    let bytes = write_glb(&doc, &bin)?;
    validate(&bytes)?;
    Ok(bytes)
}

/// Checks the constraints common to standalone and embedded collision meshes.
pub(crate) fn classify(index: usize, mesh: &Mesh) -> Result<Option<CollisionKind>, MeshError> {
    let marked = mesh
        .primitives
        .iter()
        .any(|p| p.extensions.contains_key(CS_COLLISION));
    if !marked {
        return Ok(None);
    }
    let mut kind = None;
    for (primitive, p) in mesh.primitives.iter().enumerate() {
        let error = |reason: &str| MeshError::Primitive {
            mesh: index,
            primitive,
            reason: reason.into(),
        };
        let extension = p
            .extensions
            .get(CS_COLLISION)
            .and_then(Value::as_object)
            .ok_or_else(|| error("every primitive in a collision mesh needs CS_collision"))?;
        for key in extension.keys() {
            if !matches!(key.as_str(), "kind" | "extensions" | "extras") {
                return Err(MeshError::Primitive {
                    mesh: index,
                    primitive,
                    reason: format!("CS_collision: unknown field `{key}`"),
                });
            }
        }
        let current = match extension.get("kind").and_then(Value::as_str) {
            Some("solid") => CollisionKind::Solid,
            Some("climb") => CollisionKind::Climb,
            _ => return Err(error("CS_collision.kind must be solid or climb")),
        };
        if kind.is_some_and(|k| k != current) {
            return Err(error(
                "all primitives in a collision mesh must have the same kind",
            ));
        }
        kind = Some(current);
        if p.attributes.len() != 1 || !p.attributes.contains_key("POSITION") {
            return Err(error("a collision primitive must have only POSITION"));
        }
        if p.indices.is_none() {
            return Err(error("a collision primitive requires indices"));
        }
        if p.material.is_some() || p.extensions.contains_key(CS_PROGRESSIVE_MESH) {
            return Err(error(
                "a collision primitive cannot have a material or progressive detail",
            ));
        }
    }
    Ok(kind)
}

/// Bounds the combined copies retained by the typed mesh and animation readers. glTF already bounds
/// individual reads, but the same accessor can be referenced from many primitives or channels.
pub(crate) struct DecodedBudget<'a> {
    gltf: &'a Gltf,
    used: u64,
}

impl<'a> DecodedBudget<'a> {
    pub(crate) fn new(gltf: &'a Gltf) -> Self {
        Self { gltf, used: 0 }
    }

    pub(crate) fn charge_accessor(&mut self, index: u32, bytes_per_component: u64) -> Result<(), GltfError> {
        if let Some(accessor) = self.gltf.document().accessors.get(index as usize) {
            self.used = self.used.saturating_add(
                u64::from(accessor.count) * accessor.element_type.components() as u64 * bytes_per_component,
            );
        }
        let max = self.gltf.limits().max_decoded_bytes;
        if self.used > max {
            return Err(GltfError::Limit {
                what: "decoded mesh and animation data",
                value: self.used,
                max,
            });
        }
        Ok(())
    }

    pub(crate) fn charge_meshes(&mut self) -> Result<(), GltfError> {
        for p in self.gltf.document().meshes.iter().flat_map(|m| &m.primitives) {
            for (semantic, &index) in &p.attributes {
                let bytes = match semantic.as_str() {
                    "POSITION" | "NORMAL" | "_CS_NORMAL_SCALE" | "TEXCOORD_0" | "TEXCOORD_1" | "JOINTS_0"
                    | "WEIGHTS_0" => 4,
                    "COLOR_0" => 6, // A VEC3 is widened to RGBA.
                    _ => continue,
                };
                self.charge_accessor(index, bytes)?;
            }
            let progressive = p.extensions.get(CS_PROGRESSIVE_MESH);
            if let Some(index) = p.indices {
                self.charge_accessor(index, if progressive.is_some() { 8 } else { 4 })?;
            }
            if let Some(ext) = progressive {
                for key in ["steps", "positions", "lod"] {
                    if let Some(index) = ext
                        .get(key)
                        .and_then(Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok())
                    {
                        self.charge_accessor(index, 4)?;
                    }
                }
            }
        }
        Ok(())
    }
}
