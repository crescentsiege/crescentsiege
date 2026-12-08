//! `mesh` assets (spec/specs/14-meshes.md §2 to §4): vertex data (MESH-005 to MESH-007), progressive
//! meshes (MESH-010 to MESH-016) and the classic material (MESH-020 to MESH-023), on top of the shared
//! glTF layer ([`crate::gltf`]).
//!
//! - [`MeshAsset`] reads a `mesh` glb: every primitive's attributes as plain typed arrays (quantised and
//!   meshopt-compressed data decoded), its `u16`/`u32` or absent indices, its validated
//!   `CS_progressive_mesh` data and its bounds; every material's `CS_material`.
//! - [`validate`] is the `mesh` kind validator for `cs-pack build` (PKG-091).
//! - [`ProgressiveMesh`] and [`ProgressiveState`] implement the detail algorithm; [`Material`] the
//!   material model with [`MaterialDefaults`] for profile defaults.
//!
//! Format version [`FORMAT_VERSION`], documented in `docs/formats/mesh.md`. A change to this API or to the
//! data it accepts is a format change (ARCH-012).

pub mod collision;
mod material;
mod progressive;

use std::fmt;

pub use material::{
    Address, AlphaSource, AlphaTest, Blend, BlendFactor, ColourOp, Comparison, Filter, FrameClock,
    MAX_TEXTURE_FRAMES, Material, MaterialDefaults, MaterialError, MipFilter, Pass, Sampling, SecondStage,
    SortGroup, Texture2Mode, Texture2Uv, TextureSource,
};
pub use progressive::{
    LOD_WORDS, LodEntry, ProgressiveData, ProgressiveError, ProgressiveMesh, ProgressiveState, STEP_WORDS,
    Step, Target, lod_from_words, lod_to_words, steps_from_words, steps_to_words,
};

use crate::gltf::json::Value;
use crate::gltf::{CS_MATERIAL, CS_PROGRESSIVE_MESH, ComponentType, ElementType, Gltf, GltfError, Limits};

/// The `mesh` format version.
pub const FORMAT_VERSION: u32 = 3;
/// The asset kind (PKG-050).
pub const KIND: &str = "mesh";
/// The CS attribute holding the lighting length of each normal (MESH-005, MESH-006).
pub const CS_NORMAL_SCALE: &str = "_CS_NORMAL_SCALE";
/// Largest allowed deviation of a `NORMAL` from unit length (covers 8-bit quantisation).
pub const NORMAL_TOLERANCE: f32 = 0.01;

/// Why a `mesh` asset was refused.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum MeshError {
    /// The shared glTF layer refused the file.
    Gltf(GltfError),
    /// A material is not a valid classic material.
    Material {
        /// Material index.
        index: usize,
        /// The reason.
        error: MaterialError,
    },
    /// A primitive breaks a mesh rule.
    Primitive {
        /// Mesh index.
        mesh: usize,
        /// Primitive index.
        primitive: usize,
        /// The reason.
        reason: String,
    },
}

impl fmt::Display for MeshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MeshError::Gltf(e) => write!(f, "{e}"),
            MeshError::Material { index, error } => write!(f, "materials[{index}]: {error}"),
            MeshError::Primitive {
                mesh,
                primitive,
                reason,
            } => {
                write!(f, "meshes[{mesh}].primitives[{primitive}]: {reason}")
            }
        }
    }
}

impl std::error::Error for MeshError {}

impl From<GltfError> for MeshError {
    fn from(e: GltfError) -> Self {
        MeshError::Gltf(e)
    }
}

/// Index data of a primitive (MESH-007).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Indices {
    /// No indices: the vertices form a plain triangle list.
    None,
    /// `u16` indices.
    U16(Vec<u16>),
    /// `u32` indices.
    U32(Vec<u32>),
}

impl Indices {
    /// The indices widened to `u32` (empty for [`Indices::None`]).
    #[must_use]
    pub fn to_u32(&self) -> Vec<u32> {
        match self {
            Indices::None => Vec::new(),
            Indices::U16(v) => v.iter().map(|x| u32::from(*x)).collect(),
            Indices::U32(v) => v.clone(),
        }
    }
}

/// An axis-aligned box (MESH-016).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    /// Minimum corner.
    pub min: [f32; 3],
    /// Maximum corner.
    pub max: [f32; 3],
}

impl Bounds {
    /// The box around `points`, or `None` when there are none.
    #[must_use]
    pub fn of(points: &[[f32; 3]]) -> Option<Bounds> {
        let first = *points.first()?;
        let mut b = Bounds {
            min: first,
            max: first,
        };
        for p in points {
            for ((lo, hi), v) in b.min.iter_mut().zip(b.max.iter_mut()).zip(p) {
                *lo = lo.min(*v);
                *hi = hi.max(*v);
            }
        }
        Some(b)
    }

    /// The box around both.
    #[must_use]
    pub fn union(&self, o: &Bounds) -> Bounds {
        let mut b = *self;
        for (lo, olo) in b.min.iter_mut().zip(o.min) {
            *lo = lo.min(olo);
        }
        for (hi, ohi) in b.max.iter_mut().zip(o.max) {
            *hi = hi.max(ohi);
        }
        b
    }

    /// The centre.
    #[must_use]
    pub fn center(&self) -> [f32; 3] {
        let [a, b, c] = self.min;
        let [x, y, z] = self.max;
        [(a + x) * 0.5, (b + y) * 0.5, (c + z) * 0.5]
    }

    /// Half the diagonal (MESH-016).
    #[must_use]
    pub fn radius(&self) -> f32 {
        let [a, b, c] = self.min;
        let [x, y, z] = self.max;
        let (dx, dy, dz) = (x - a, y - b, z - c);
        (dx * dx + dy * dy + dz * dz).sqrt() * 0.5
    }
}

/// One primitive's vertex data (MESH-005), indices and progressive data.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct PrimitiveData {
    /// `POSITION` (required).
    pub positions: Vec<[f32; 3]>,
    /// `NORMAL` (unit vectors, MESH-006).
    pub normals: Option<Vec<[f32; 3]>>,
    /// `_CS_NORMAL_SCALE`: the lighting length of each normal (MESH-006).
    pub normal_scales: Option<Vec<f32>>,
    /// `TEXCOORD_0`.
    pub uv0: Option<Vec<[f32; 2]>>,
    /// `TEXCOORD_1`.
    pub uv1: Option<Vec<[f32; 2]>>,
    /// `COLOR_0` as RGBA (a `VEC3` colour gets alpha 1).
    pub colors: Option<Vec<[f32; 4]>>,
    /// `JOINTS_0`.
    pub joints: Option<Vec<[u16; 4]>>,
    /// `WEIGHTS_0`.
    pub weights: Option<Vec<[f32; 4]>>,
    /// Indices (MESH-007).
    pub indices: Indices,
    /// Material index.
    pub material: Option<usize>,
    /// `CS_progressive_mesh` (MESH-010).
    pub progressive: Option<ProgressiveMesh>,
    /// Box over all vertices at full detail (MESH-016).
    pub bounds: Bounds,
}

/// One mesh.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct MeshData {
    /// `name`.
    pub name: Option<String>,
    /// Primitives.
    pub primitives: Vec<PrimitiveData>,
    /// Union of the primitives' bounds (MESH-016).
    pub bounds: Bounds,
}

/// A summary of a valid `mesh` asset, from [`validate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct MeshInfo {
    /// [`FORMAT_VERSION`].
    pub format_version: u32,
    /// Meshes.
    pub meshes: usize,
    /// Primitives in all meshes.
    pub primitives: usize,
    /// Vertices in all primitives.
    pub vertices: u64,
    /// Materials.
    pub materials: usize,
    /// Progressive primitives.
    pub progressive: usize,
}

/// A read `mesh` asset.
#[derive(Debug, Clone, PartialEq)]
pub struct MeshAsset {
    gltf: Gltf,
    meshes: Vec<MeshData>,
    materials: Vec<Material>,
}

/// Validates a `mesh` asset for `cs-pack build` (PKG-091).
///
/// # Errors
/// The first problem found.
pub fn validate(bytes: &[u8]) -> Result<MeshInfo, MeshError> {
    Ok(MeshAsset::from_slice(bytes)?.info())
}

impl MeshAsset {
    /// Reads and validates a `mesh` glb with default limits.
    ///
    /// # Errors
    /// The first problem found.
    pub fn from_slice(bytes: &[u8]) -> Result<MeshAsset, MeshError> {
        MeshAsset::from_slice_with(bytes, &Limits::default())
    }

    /// Reads and validates a `mesh` glb.
    ///
    /// # Errors
    /// The first problem found.
    pub fn from_slice_with(bytes: &[u8], limits: &Limits) -> Result<MeshAsset, MeshError> {
        MeshAsset::from_gltf(Gltf::from_slice_with(bytes, limits)?)
    }

    /// Validates the mesh rules on an already-read glb.
    ///
    /// # Errors
    /// The first problem found.
    pub fn from_gltf(gltf: Gltf) -> Result<MeshAsset, MeshError> {
        let doc = gltf.document();
        let materials = doc
            .materials
            .iter()
            .enumerate()
            .map(|(index, m)| {
                let ext = m.extensions.get(CS_MATERIAL).ok_or_else(|| MeshError::Material {
                    index,
                    error: MaterialError {
                        field: String::new(),
                        reason: "the material has no CS_material extension (MESH-020)".into(),
                    },
                })?;
                Material::from_json(ext).map_err(|error| MeshError::Material { index, error })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut meshes = Vec::with_capacity(doc.meshes.len());
        for (mi, mesh) in doc.meshes.iter().enumerate() {
            let mut prims = Vec::with_capacity(mesh.primitives.len());
            for (pi, p) in mesh.primitives.iter().enumerate() {
                let fail = |reason: String| MeshError::Primitive {
                    mesh: mi,
                    primitive: pi,
                    reason,
                };
                prims.push(read_primitive(&gltf, p).map_err(|e| match e {
                    PrimError::Gltf(g) => MeshError::Gltf(g),
                    PrimError::Rule(r) => fail(r),
                })?);
            }
            let mut bounds = prims.first().map_or(
                Bounds {
                    min: [0.0; 3],
                    max: [0.0; 3],
                },
                |p| p.bounds,
            );
            for p in &prims {
                bounds = bounds.union(&p.bounds);
            }
            meshes.push(MeshData {
                name: mesh.name.clone(),
                primitives: prims,
                bounds,
            });
        }
        Ok(MeshAsset {
            gltf,
            meshes,
            materials,
        })
    }

    /// The underlying glb (document, nodes, extensions).
    #[must_use]
    pub fn gltf(&self) -> &Gltf {
        &self.gltf
    }

    /// The meshes, in document order.
    #[must_use]
    pub fn meshes(&self) -> &[MeshData] {
        &self.meshes
    }

    /// The materials, in document order.
    #[must_use]
    pub fn materials(&self) -> &[Material] {
        &self.materials
    }

    /// A summary.
    #[must_use]
    pub fn info(&self) -> MeshInfo {
        let prims = self.meshes.iter().flat_map(|m| &m.primitives);
        MeshInfo {
            format_version: FORMAT_VERSION,
            meshes: self.meshes.len(),
            primitives: prims.clone().count(),
            vertices: prims.clone().map(|p| p.positions.len() as u64).sum(),
            materials: self.materials.len(),
            progressive: prims.filter(|p| p.progressive.is_some()).count(),
        }
    }
}

enum PrimError {
    Gltf(GltfError),
    Rule(String),
}

impl From<GltfError> for PrimError {
    fn from(e: GltfError) -> Self {
        PrimError::Gltf(e)
    }
}

fn rule<T>(msg: impl Into<String>) -> Result<T, PrimError> {
    Err(PrimError::Rule(msg.into()))
}

fn read_primitive(gltf: &Gltf, p: &crate::gltf::Primitive) -> Result<PrimitiveData, PrimError> {
    let doc = gltf.document();
    let attr = |name: &str| p.attributes.get(name).map(|a| *a as usize);
    let Some(pos) = attr("POSITION") else {
        return rule("POSITION is required");
    };
    let positions = gltf.read_vec::<3>(pos)?;
    if positions.iter().flatten().any(|v| !v.is_finite()) {
        return rule("POSITION values must be finite");
    }
    let normals = attr("NORMAL").map(|a| gltf.read_vec::<3>(a)).transpose()?;
    if let Some(n) = &normals
        && let Some(i) = n.iter().position(|[x, y, z]| {
            let l = (x * x + y * y + z * z).sqrt();
            !((1.0 - NORMAL_TOLERANCE)..=(1.0 + NORMAL_TOLERANCE)).contains(&l)
        })
    {
        return rule(format!(
            "NORMAL {i} is not a unit vector (MESH-006; put the length in {CS_NORMAL_SCALE})"
        ));
    }
    let normal_scales = match attr(CS_NORMAL_SCALE) {
        None => None,
        Some(a) => {
            let acc = doc
                .accessors
                .get(a)
                .ok_or_else(|| PrimError::Rule("bad accessor".into()))?;
            if acc.component_type != ComponentType::F32 || acc.element_type != ElementType::Scalar {
                return rule(format!("{CS_NORMAL_SCALE} must be SCALAR FLOAT (MESH-005)"));
            }
            let v = gltf.read_f32(a)?;
            if v.iter().any(|s| !s.is_finite() || *s < 0.0) {
                return rule(format!(
                    "{CS_NORMAL_SCALE} values must be finite and not negative"
                ));
            }
            Some(v)
        }
    };
    let uv0 = attr("TEXCOORD_0").map(|a| gltf.read_vec::<2>(a)).transpose()?;
    let uv1 = attr("TEXCOORD_1").map(|a| gltf.read_vec::<2>(a)).transpose()?;
    let colors = match attr("COLOR_0") {
        None => None,
        Some(a) => {
            let flat = gltf.read_f32(a)?;
            let comps = doc.accessors.get(a).map_or(4, |x| x.element_type.components());
            Some(if comps == 3 {
                flat.as_chunks::<3>()
                    .0
                    .iter()
                    .map(|&[r, g, b]| [r, g, b, 1.0])
                    .collect()
            } else {
                flat.as_chunks::<4>().0.to_vec()
            })
        }
    };
    let joints = match attr("JOINTS_0") {
        None => None,
        Some(a) => Some(
            gltf.read_u32(a)?
                .as_chunks::<4>()
                .0
                .iter()
                .map(|j| j.map(|x| u16::try_from(x).unwrap_or(u16::MAX)))
                .collect(),
        ),
    };
    let weights = attr("WEIGHTS_0").map(|a| gltf.read_vec::<4>(a)).transpose()?;
    let indices = match p.indices {
        None => Indices::None,
        Some(i) => {
            let i = i as usize;
            let values = gltf.read_u32(i)?;
            match doc.accessors.get(i).map(|a| a.component_type) {
                Some(ComponentType::U16) => Indices::U16(values.iter().map(|v| *v as u16).collect()),
                _ => Indices::U32(values),
            }
        }
    };
    let progressive = match p.extensions.get(CS_PROGRESSIVE_MESH) {
        None => None,
        Some(ext) => Some(read_progressive(gltf, ext, &indices, positions.len())?),
    };
    let bounds = Bounds::of(&positions).ok_or_else(|| PrimError::Rule("no vertices".into()))?;
    Ok(PrimitiveData {
        positions,
        normals,
        normal_scales,
        uv0,
        uv1,
        colors,
        joints,
        weights,
        indices,
        material: p.material.map(|m| m as usize),
        progressive,
        bounds,
    })
}

const PM_KEYS: &[&str] = &[
    "min_vertices",
    "min_indices",
    "steps",
    "positions",
    "lod",
    "extensions",
    "extras",
];

fn read_progressive(
    gltf: &Gltf,
    ext: &Value,
    indices: &Indices,
    vertex_count: usize,
) -> Result<ProgressiveMesh, PrimError> {
    let at = CS_PROGRESSIVE_MESH;
    let o = ext
        .as_object()
        .ok_or_else(|| PrimError::Rule(format!("{at} must be an object")))?;
    if let Some(k) = o.keys().find(|k| !PM_KEYS.contains(&k.as_str())) {
        return rule(format!("{at}: unknown field `{k}`"));
    }
    let count = |key: &str| -> Result<u32, PrimError> {
        o.get(key)
            .ok_or_else(|| PrimError::Rule(format!("{at}.{key} is required")))?
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| PrimError::Rule(format!("{at}.{key} must be a non-negative integer")))
    };
    let words = |key: &str, per: usize| -> Result<Vec<u32>, PrimError> {
        let Some(v) = o.get(key) else {
            return Ok(Vec::new());
        };
        let a = v
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| PrimError::Rule(format!("{at}.{key} must be an accessor index")))?;
        let acc = gltf
            .document()
            .accessors
            .get(a)
            .ok_or_else(|| PrimError::Rule(format!("{at}.{key}: accessor {a} does not exist")))?;
        if acc.component_type != ComponentType::U32
            || acc.element_type != ElementType::Scalar
            || acc.normalized
        {
            return rule(format!(
                "{at}.{key} must be a SCALAR UNSIGNED_INT accessor of {per}-word records"
            ));
        }
        Ok(gltf.read_u32(a)?)
    };
    let (stored, index_max) = match indices {
        Indices::None => return rule(format!("{at} needs indices")),
        Indices::U16(v) => (v.iter().map(|x| u32::from(*x)).collect(), u32::from(u16::MAX)),
        Indices::U32(v) => (v.clone(), u32::MAX),
    };
    let wrap = |e: ProgressiveError| PrimError::Rule(format!("{at}: {e}"));
    let data = ProgressiveData {
        vertex_count: u32::try_from(vertex_count).unwrap_or(u32::MAX),
        indices: stored,
        index_max,
        min_vertices: count("min_vertices")?,
        min_indices: count("min_indices")?,
        steps: steps_from_words(&words("steps", STEP_WORDS)?).map_err(wrap)?,
        positions: words("positions", 1)?,
        lod: lod_from_words(&words("lod", LOD_WORDS)?).map_err(wrap)?,
    };
    ProgressiveMesh::new(data).map_err(wrap)
}
