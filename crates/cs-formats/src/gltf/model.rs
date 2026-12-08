//! The glTF JSON model: the subset of glTF 2.0 the engine reads (MESH-001), converted from and to
//! [`json::Value`](super::json::Value) by hand so that every array is bounded before it is converted and
//! every error names its JSON path. The writer emits objects with keys in byte order, so the output is
//! deterministic.
//!
//! Properties the engine ignores (`extras`, cameras, textures, samplers, PBR material fields, morph
//! weights, unknown properties) are skipped. Extension objects are kept as raw JSON ([`Extensions`]) so
//! that each format reads its own CS extension.

use std::collections::BTreeMap;

use super::error::GltfError;
use super::json::{Object, Value};
use super::limits::{
    MAX_ACCESSORS, MAX_ANIMATIONS, MAX_ATTRIBUTES, MAX_BUFFER_VIEWS, MAX_BUFFERS, MAX_CHANNELS,
    MAX_EXTENSION_NAMES, MAX_IMAGES, MAX_JOINTS, MAX_MATERIALS, MAX_MESHES, MAX_NODES, MAX_PRIMITIVES,
    MAX_SCENES, MAX_SKINS,
};

/// An object's `extensions`: extension name to its JSON value.
pub type Extensions = Object;

/// `ELEMENT_ARRAY_BUFFER`, the buffer-view target for indices.
pub const TARGET_ELEMENT_ARRAY_BUFFER: u32 = 34963;
/// `ARRAY_BUFFER`, the buffer-view target for vertex attributes.
pub const TARGET_ARRAY_BUFFER: u32 = 34962;
/// The only primitive mode the engine draws: triangle lists (MESH-001).
pub const MODE_TRIANGLES: u32 = 4;

/// The root of a glTF document.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Document {
    /// `asset`.
    pub asset: Asset,
    /// `extensionsUsed`.
    pub extensions_used: Vec<String>,
    /// `extensionsRequired`.
    pub extensions_required: Vec<String>,
    /// `scene`: the default scene.
    pub scene: Option<u32>,
    /// `scenes`.
    pub scenes: Vec<Scene>,
    /// `nodes`.
    pub nodes: Vec<Node>,
    /// `meshes`.
    pub meshes: Vec<Mesh>,
    /// `materials`.
    pub materials: Vec<Material>,
    /// `skins`.
    pub skins: Vec<Skin>,
    /// `animations`.
    pub animations: Vec<Animation>,
    /// `accessors`.
    pub accessors: Vec<Accessor>,
    /// `bufferViews`.
    pub buffer_views: Vec<BufferView>,
    /// `buffers`.
    pub buffers: Vec<Buffer>,
    /// Root `extensions`.
    pub extensions: Extensions,
    /// `images`, read only to refuse embedded image data (MESH-002), then dropped.
    pub(crate) images: Vec<ImageRef>,
}

/// `asset`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Asset {
    /// `version`: `2.0` (a later `2.x` is accepted when `minVersion` is absent or `2.0`).
    pub version: String,
    /// `minVersion`.
    pub min_version: Option<String>,
    /// `generator`.
    pub generator: Option<String>,
    /// `copyright`.
    pub copyright: Option<String>,
}

impl Default for Asset {
    fn default() -> Self {
        Asset {
            version: "2.0".to_owned(),
            min_version: None,
            generator: None,
            copyright: None,
        }
    }
}

/// A scene.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Scene {
    /// `name`.
    pub name: Option<String>,
    /// Root nodes.
    pub nodes: Vec<u32>,
    /// `extensions`.
    pub extensions: Extensions,
}

/// A node.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Node {
    /// `name`.
    pub name: Option<String>,
    /// Child nodes.
    pub children: Vec<u32>,
    /// The node's mesh.
    pub mesh: Option<u32>,
    /// The node's skin (requires `mesh`).
    pub skin: Option<u32>,
    /// Column-major local matrix; exclusive with translation, rotation and scale.
    pub matrix: Option<[f32; 16]>,
    /// Translation.
    pub translation: Option<[f32; 3]>,
    /// Rotation quaternion `[x, y, z, w]`.
    pub rotation: Option<[f32; 4]>,
    /// Scale.
    pub scale: Option<[f32; 3]>,
    /// `extensions`.
    pub extensions: Extensions,
}

/// A mesh.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Mesh {
    /// `name`.
    pub name: Option<String>,
    /// Primitives (at least one).
    pub primitives: Vec<Primitive>,
    /// `extensions`.
    pub extensions: Extensions,
}

/// A primitive.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Primitive {
    /// Attribute semantic to accessor index.
    pub attributes: BTreeMap<String, u32>,
    /// Index accessor; absent: a plain triangle list (MESH-007).
    pub indices: Option<u32>,
    /// Material.
    pub material: Option<u32>,
    /// Mode; only 4 (triangles) is accepted.
    pub mode: Option<u32>,
    /// `extensions`.
    pub extensions: Extensions,
    /// Whether the file had morph `targets` (refused).
    pub(crate) has_targets: bool,
}

/// A material: only its extensions matter (`CS_material`, MESH-020); glTF's PBR fields are ignored.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Material {
    /// `name`.
    pub name: Option<String>,
    /// `extensions`.
    pub extensions: Extensions,
}

/// A skin.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Skin {
    /// `name`.
    pub name: Option<String>,
    /// `MAT4` `FLOAT` accessor of inverse bind matrices.
    pub inverse_bind_matrices: Option<u32>,
    /// Skeleton root node.
    pub skeleton: Option<u32>,
    /// Joint nodes (at least one, no repeats).
    pub joints: Vec<u32>,
    /// `extensions`.
    pub extensions: Extensions,
}

/// An animation.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Animation {
    /// `name`.
    pub name: Option<String>,
    /// Channels (at least one).
    pub channels: Vec<Channel>,
    /// Samplers (at least one).
    pub samplers: Vec<AnimationSampler>,
    /// `extensions`.
    pub extensions: Extensions,
}

/// An animation channel.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Channel {
    /// Sampler index within the animation.
    pub sampler: u32,
    /// Target.
    pub target: ChannelTarget,
    /// `extensions`.
    pub extensions: Extensions,
}

/// An animation channel's target.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct ChannelTarget {
    /// Target node (required by the engine).
    pub node: Option<u32>,
    /// Animated property.
    pub path: TargetPath,
    /// `extensions`.
    pub extensions: Extensions,
}

/// An animated property.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TargetPath {
    /// `translation`.
    #[default]
    Translation,
    /// `rotation`.
    Rotation,
    /// `scale`.
    Scale,
    /// `weights` (morph weights; refused, the engine has no morph targets).
    Weights,
}

/// An animation sampler.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct AnimationSampler {
    /// `SCALAR` `FLOAT` accessor of key times, with `min` and `max`.
    pub input: u32,
    /// Interpolation.
    pub interpolation: Interpolation,
    /// Accessor of key values.
    pub output: u32,
    /// `extensions`.
    pub extensions: Extensions,
}

/// Sampler interpolation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Interpolation {
    /// `LINEAR` (the default).
    #[default]
    Linear,
    /// `STEP`.
    Step,
    /// `CUBICSPLINE`: three output values per key.
    CubicSpline,
}

/// An accessor.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Accessor {
    /// `name`.
    pub name: Option<String>,
    /// Buffer view; absent: all zeros (before sparse substitution).
    pub buffer_view: Option<u32>,
    /// Offset in the buffer view.
    pub byte_offset: u64,
    /// Component type.
    pub component_type: ComponentType,
    /// Whether integer components are normalised.
    pub normalized: bool,
    /// Element count (1 to [`MAX_ACCESSOR_COUNT`](super::MAX_ACCESSOR_COUNT)).
    pub count: u32,
    /// Element type.
    pub element_type: ElementType,
    /// Per-component maximum.
    pub max: Option<Vec<f64>>,
    /// Per-component minimum.
    pub min: Option<Vec<f64>>,
    /// Sparse substitution.
    pub sparse: Option<Sparse>,
    /// `extensions`.
    pub extensions: Extensions,
}

impl Accessor {
    /// A tightly packed accessor of `count` elements over `buffer_view`.
    #[must_use]
    pub fn new(
        buffer_view: Option<u32>,
        component_type: ComponentType,
        element_type: ElementType,
        count: u32,
    ) -> Self {
        Accessor {
            name: None,
            buffer_view,
            byte_offset: 0,
            component_type,
            normalized: false,
            count,
            element_type,
            max: None,
            min: None,
            sparse: None,
            extensions: Extensions::new(),
        }
    }
}

/// Sparse storage of an accessor.
#[derive(Debug, Clone, PartialEq)]
pub struct Sparse {
    /// Number of substituted elements.
    pub count: u32,
    /// Element indices (strictly increasing).
    pub indices: SparseIndices,
    /// Substituted values.
    pub values: SparseValues,
}

/// Sparse indices.
#[derive(Debug, Clone, PartialEq)]
pub struct SparseIndices {
    /// Buffer view.
    pub buffer_view: u32,
    /// Offset in the view.
    pub byte_offset: u64,
    /// `UNSIGNED_BYTE`, `UNSIGNED_SHORT` or `UNSIGNED_INT`.
    pub component_type: ComponentType,
}

/// Sparse values.
#[derive(Debug, Clone, PartialEq)]
pub struct SparseValues {
    /// Buffer view.
    pub buffer_view: u32,
    /// Offset in the view.
    pub byte_offset: u64,
}

/// A buffer view.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct BufferView {
    /// `name`.
    pub name: Option<String>,
    /// Buffer.
    pub buffer: u32,
    /// Offset in the buffer.
    pub byte_offset: u64,
    /// Length (at least 1).
    pub byte_length: u64,
    /// Stride of vertex data (4 to 252, a multiple of 4).
    pub byte_stride: Option<u32>,
    /// `target` (34962 or 34963).
    pub target: Option<u32>,
    /// `extensions` (`EXT_meshopt_compression`).
    pub extensions: Extensions,
}

/// A buffer: the BIN chunk (index 0, no `uri`) or an `EXT_meshopt_compression` fallback buffer.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct Buffer {
    /// `name`.
    pub name: Option<String>,
    /// Length.
    pub byte_length: u64,
    /// `uri`: refused (CS assets are self-contained).
    pub uri: Option<String>,
    /// `extensions`.
    pub extensions: Extensions,
}

/// The parts of an image the reader looks at: whether it embeds data.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct ImageRef {
    pub(crate) uri_is_data: bool,
    pub(crate) buffer_view: Option<u32>,
}

/// Accessor component type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ComponentType {
    /// `BYTE` (5120).
    I8,
    /// `UNSIGNED_BYTE` (5121).
    U8,
    /// `SHORT` (5122).
    I16,
    /// `UNSIGNED_SHORT` (5123).
    U16,
    /// `UNSIGNED_INT` (5125).
    U32,
    /// `FLOAT` (5126).
    F32,
}

impl ComponentType {
    /// Size in bytes.
    #[must_use]
    pub fn size(self) -> usize {
        match self {
            ComponentType::I8 | ComponentType::U8 => 1,
            ComponentType::I16 | ComponentType::U16 => 2,
            ComponentType::U32 | ComponentType::F32 => 4,
        }
    }

    /// The glTF code.
    #[must_use]
    pub fn code(self) -> u32 {
        match self {
            ComponentType::I8 => 5120,
            ComponentType::U8 => 5121,
            ComponentType::I16 => 5122,
            ComponentType::U16 => 5123,
            ComponentType::U32 => 5125,
            ComponentType::F32 => 5126,
        }
    }

    /// The name used in messages and docs.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ComponentType::I8 => "BYTE",
            ComponentType::U8 => "UNSIGNED_BYTE",
            ComponentType::I16 => "SHORT",
            ComponentType::U16 => "UNSIGNED_SHORT",
            ComponentType::U32 => "UNSIGNED_INT",
            ComponentType::F32 => "FLOAT",
        }
    }
}

impl TryFrom<u32> for ComponentType {
    type Error = String;

    fn try_from(v: u32) -> Result<Self, String> {
        Ok(match v {
            5120 => ComponentType::I8,
            5121 => ComponentType::U8,
            5122 => ComponentType::I16,
            5123 => ComponentType::U16,
            5125 => ComponentType::U32,
            5126 => ComponentType::F32,
            _ => return Err(format!("unknown componentType {v}")),
        })
    }
}

impl From<ComponentType> for u32 {
    fn from(c: ComponentType) -> u32 {
        c.code()
    }
}

/// Accessor element type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ElementType {
    /// `SCALAR`.
    Scalar,
    /// `VEC2`.
    Vec2,
    /// `VEC3`.
    Vec3,
    /// `VEC4`.
    Vec4,
    /// `MAT2` (`FLOAT` only in CS files).
    Mat2,
    /// `MAT3` (`FLOAT` only in CS files).
    Mat3,
    /// `MAT4` (`FLOAT` only in CS files).
    Mat4,
}

impl ElementType {
    /// Components per element.
    #[must_use]
    pub fn components(self) -> usize {
        match self {
            ElementType::Scalar => 1,
            ElementType::Vec2 => 2,
            ElementType::Vec3 => 3,
            ElementType::Vec4 | ElementType::Mat2 => 4,
            ElementType::Mat3 => 9,
            ElementType::Mat4 => 16,
        }
    }

    /// Whether this is a matrix type.
    #[must_use]
    pub fn is_matrix(self) -> bool {
        matches!(self, ElementType::Mat2 | ElementType::Mat3 | ElementType::Mat4)
    }

    /// The JSON name.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ElementType::Scalar => "SCALAR",
            ElementType::Vec2 => "VEC2",
            ElementType::Vec3 => "VEC3",
            ElementType::Vec4 => "VEC4",
            ElementType::Mat2 => "MAT2",
            ElementType::Mat3 => "MAT3",
            ElementType::Mat4 => "MAT4",
        }
    }
}

/// Reads the members of one JSON object, with errors that name `at.key`.
pub(crate) struct Fields<'a> {
    obj: &'a Object,
    at: String,
}

fn type_error(at: &str, key: &str, what: &str) -> GltfError {
    GltfError::invalid(format!("{at}.{key}"), format!("must be {what}"))
}

impl<'a> Fields<'a> {
    pub(crate) fn new(v: &'a Value, at: impl Into<String>) -> Result<Self, GltfError> {
        let at = at.into();
        match v.as_object() {
            Some(obj) => Ok(Fields { obj, at }),
            None => Err(GltfError::invalid(at, "must be a JSON object")),
        }
    }

    fn get(&self, key: &str) -> Option<&'a Value> {
        self.obj.get(key)
    }

    fn u32(&self, key: &str) -> Result<Option<u32>, GltfError> {
        self.get(key)
            .map(|v| {
                v.as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| type_error(&self.at, key, "an integer from 0 to 4294967295"))
            })
            .transpose()
    }

    fn req_u32(&self, key: &str) -> Result<u32, GltfError> {
        self.u32(key)?
            .ok_or_else(|| GltfError::invalid(&self.at, format!("missing `{key}`")))
    }

    fn u64(&self, key: &str) -> Result<Option<u64>, GltfError> {
        self.get(key)
            .map(|v| {
                v.as_u64()
                    .ok_or_else(|| type_error(&self.at, key, "a non-negative integer"))
            })
            .transpose()
    }

    fn req_u64(&self, key: &str) -> Result<u64, GltfError> {
        self.u64(key)?
            .ok_or_else(|| GltfError::invalid(&self.at, format!("missing `{key}`")))
    }

    fn bool(&self, key: &str) -> Result<Option<bool>, GltfError> {
        self.get(key)
            .map(|v| v.as_bool().ok_or_else(|| type_error(&self.at, key, "a boolean")))
            .transpose()
    }

    fn string(&self, key: &str) -> Result<Option<String>, GltfError> {
        self.get(key)
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| type_error(&self.at, key, "a string"))
            })
            .transpose()
    }

    fn req_string(&self, key: &str) -> Result<String, GltfError> {
        self.string(key)?
            .ok_or_else(|| GltfError::invalid(&self.at, format!("missing `{key}`")))
    }

    fn array(&self, key: &str, max: usize, what: &'static str) -> Result<&'a [Value], GltfError> {
        let Some(v) = self.get(key) else {
            return Ok(&[]);
        };
        let a = v
            .as_array()
            .ok_or_else(|| type_error(&self.at, key, "an array"))?;
        if a.len() > max {
            return Err(GltfError::Limit {
                what,
                value: a.len() as u64,
                max: max as u64,
            });
        }
        Ok(a)
    }

    fn floats<const N: usize>(&self, key: &str) -> Result<Option<[f32; N]>, GltfError> {
        let Some(v) = self.get(key) else {
            return Ok(None);
        };
        let what = format!("an array of {N} numbers");
        let a = v
            .as_array()
            .filter(|a| a.len() == N)
            .ok_or_else(|| type_error(&self.at, key, &what))?;
        let mut out = [0.0f32; N];
        for (o, x) in out.iter_mut().zip(a) {
            *o = x.as_f64().ok_or_else(|| type_error(&self.at, key, &what))? as f32;
        }
        Ok(Some(out))
    }

    fn f64s(&self, key: &str) -> Result<Option<Vec<f64>>, GltfError> {
        let Some(v) = self.get(key) else {
            return Ok(None);
        };
        let a = v
            .as_array()
            .filter(|a| (1..=16).contains(&a.len()))
            .ok_or_else(|| type_error(&self.at, key, "an array of 1 to 16 numbers"))?;
        a.iter()
            .map(|x| {
                x.as_f64()
                    .ok_or_else(|| type_error(&self.at, key, "an array of numbers"))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some)
    }

    fn u32s(&self, key: &str, max: usize, what: &'static str) -> Result<Vec<u32>, GltfError> {
        self.array(key, max, what)?
            .iter()
            .map(|x| {
                x.as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| type_error(&self.at, key, "an array of indices"))
            })
            .collect()
    }

    fn strings(&self, key: &str, max: usize, what: &'static str) -> Result<Vec<String>, GltfError> {
        self.array(key, max, what)?
            .iter()
            .map(|x| {
                x.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| type_error(&self.at, key, "an array of strings"))
            })
            .collect()
    }

    fn extensions(&self) -> Result<Extensions, GltfError> {
        let Some(v) = self.get("extensions") else {
            return Ok(Extensions::new());
        };
        let obj = v
            .as_object()
            .ok_or_else(|| type_error(&self.at, "extensions", "an object"))?;
        for (k, x) in obj {
            if x.as_object().is_none() {
                return Err(GltfError::invalid(
                    format!("{}.extensions.{k}", self.at),
                    "must be an object",
                ));
            }
        }
        Ok(obj.clone())
    }

    fn sub(&self, key: &str) -> Result<Option<Fields<'a>>, GltfError> {
        self.get(key)
            .map(|v| Fields::new(v, format!("{}.{key}", self.at)))
            .transpose()
    }

    fn req_sub(&self, key: &str) -> Result<Fields<'a>, GltfError> {
        self.sub(key)?
            .ok_or_else(|| GltfError::invalid(&self.at, format!("missing `{key}`")))
    }
}

fn list<T>(
    f: &Fields<'_>,
    key: &str,
    max: usize,
    what: &'static str,
    read: impl Fn(&Value, String) -> Result<T, GltfError>,
) -> Result<Vec<T>, GltfError> {
    f.array(key, max, what)?
        .iter()
        .enumerate()
        .map(|(i, v)| read(v, format!("{key}[{i}]")))
        .collect()
}

fn component_type(f: &Fields<'_>, key: &str) -> Result<ComponentType, GltfError> {
    let code = f.req_u32(key)?;
    ComponentType::try_from(code).map_err(|e| GltfError::invalid(format!("{}.{key}", f.at), e))
}

impl Document {
    /// Converts a parsed glTF JSON document, checking types and array sizes (not references; the reader
    /// checks those).
    ///
    /// # Errors
    /// The first property of the wrong type, a missing required property, or an array over its maximum.
    pub fn from_json(v: &Value) -> Result<Document, GltfError> {
        let f = Fields::new(v, "glTF")?;
        let asset = {
            let a = f.req_sub("asset")?;
            Asset {
                version: a.req_string("version")?,
                min_version: a.string("minVersion")?,
                generator: a.string("generator")?,
                copyright: a.string("copyright")?,
            }
        };
        let images = list(&f, "images", MAX_IMAGES, "image count", |v, at| {
            let i = Fields::new(v, at)?;
            Ok(ImageRef {
                uri_is_data: i
                    .string("uri")?
                    .is_some_and(|u| u.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("data:"))),
                buffer_view: i.u32("bufferView")?,
            })
        })?;
        Ok(Document {
            asset,
            extensions_used: f.strings("extensionsUsed", MAX_EXTENSION_NAMES, "extensionsUsed count")?,
            extensions_required: f.strings(
                "extensionsRequired",
                MAX_EXTENSION_NAMES,
                "extensionsRequired count",
            )?,
            scene: f.u32("scene")?,
            scenes: list(&f, "scenes", MAX_SCENES, "scene count", |v, at| {
                let s = Fields::new(v, at)?;
                Ok(Scene {
                    name: s.string("name")?,
                    nodes: s.u32s("nodes", MAX_NODES, "scene node count")?,
                    extensions: s.extensions()?,
                })
            })?,
            nodes: list(&f, "nodes", MAX_NODES, "node count", node_from_json)?,
            meshes: list(&f, "meshes", MAX_MESHES, "mesh count", mesh_from_json)?,
            materials: list(&f, "materials", MAX_MATERIALS, "material count", |v, at| {
                let m = Fields::new(v, at)?;
                Ok(Material {
                    name: m.string("name")?,
                    extensions: m.extensions()?,
                })
            })?,
            skins: list(&f, "skins", MAX_SKINS, "skin count", |v, at| {
                let s = Fields::new(v, at)?;
                Ok(Skin {
                    name: s.string("name")?,
                    inverse_bind_matrices: s.u32("inverseBindMatrices")?,
                    skeleton: s.u32("skeleton")?,
                    joints: s.u32s("joints", MAX_JOINTS, "joint count")?,
                    extensions: s.extensions()?,
                })
            })?,
            animations: list(
                &f,
                "animations",
                MAX_ANIMATIONS,
                "animation count",
                animation_from_json,
            )?,
            accessors: list(
                &f,
                "accessors",
                MAX_ACCESSORS,
                "accessor count",
                accessor_from_json,
            )?,
            buffer_views: list(
                &f,
                "bufferViews",
                MAX_BUFFER_VIEWS,
                "buffer view count",
                |v, at| {
                    let b = Fields::new(v, at)?;
                    Ok(BufferView {
                        name: b.string("name")?,
                        buffer: b.req_u32("buffer")?,
                        byte_offset: b.u64("byteOffset")?.unwrap_or(0),
                        byte_length: b.req_u64("byteLength")?,
                        byte_stride: b.u32("byteStride")?,
                        target: b.u32("target")?,
                        extensions: b.extensions()?,
                    })
                },
            )?,
            buffers: list(&f, "buffers", MAX_BUFFERS, "buffer count", |v, at| {
                let b = Fields::new(v, at)?;
                Ok(Buffer {
                    name: b.string("name")?,
                    byte_length: b.req_u64("byteLength")?,
                    uri: b.string("uri")?,
                    extensions: b.extensions()?,
                })
            })?,
            extensions: f.extensions()?,
            images,
        })
    }

    /// The document as glTF JSON (images are never written).
    #[must_use]
    pub fn to_json(&self) -> Value {
        let mut w = Writer::default();
        w.put("asset", {
            let mut a = Writer::default();
            a.put("version", Value::string(&self.asset.version));
            a.str_opt("minVersion", self.asset.min_version.as_deref());
            a.str_opt("generator", self.asset.generator.as_deref());
            a.str_opt("copyright", self.asset.copyright.as_deref());
            a.done()
        });
        w.strings("extensionsUsed", &self.extensions_used);
        w.strings("extensionsRequired", &self.extensions_required);
        w.u32_opt("scene", self.scene);
        w.list("scenes", &self.scenes, |s| {
            let mut o = Writer::default();
            o.str_opt("name", s.name.as_deref());
            o.u32s("nodes", &s.nodes);
            o.ext(&s.extensions);
            o.done()
        });
        w.list("nodes", &self.nodes, node_to_json);
        w.list("meshes", &self.meshes, |m| {
            let mut o = Writer::default();
            o.str_opt("name", m.name.as_deref());
            o.put(
                "primitives",
                Value::Array(m.primitives.iter().map(primitive_to_json).collect()),
            );
            o.ext(&m.extensions);
            o.done()
        });
        w.list("materials", &self.materials, |m| {
            let mut o = Writer::default();
            o.str_opt("name", m.name.as_deref());
            o.ext(&m.extensions);
            o.done()
        });
        w.list("skins", &self.skins, |s| {
            let mut o = Writer::default();
            o.str_opt("name", s.name.as_deref());
            o.u32_opt("inverseBindMatrices", s.inverse_bind_matrices);
            o.u32_opt("skeleton", s.skeleton);
            o.put(
                "joints",
                Value::Array(s.joints.iter().map(|j| Value::uint(u64::from(*j))).collect()),
            );
            o.ext(&s.extensions);
            o.done()
        });
        w.list("animations", &self.animations, animation_to_json);
        w.list("accessors", &self.accessors, accessor_to_json);
        w.list("bufferViews", &self.buffer_views, |b| {
            let mut o = Writer::default();
            o.str_opt("name", b.name.as_deref());
            o.put("buffer", Value::uint(u64::from(b.buffer)));
            o.u64_nonzero("byteOffset", b.byte_offset);
            o.put("byteLength", Value::uint(b.byte_length));
            o.u32_opt("byteStride", b.byte_stride);
            o.u32_opt("target", b.target);
            o.ext(&b.extensions);
            o.done()
        });
        w.list("buffers", &self.buffers, |b| {
            let mut o = Writer::default();
            o.str_opt("name", b.name.as_deref());
            o.put("byteLength", Value::uint(b.byte_length));
            o.str_opt("uri", b.uri.as_deref());
            o.ext(&b.extensions);
            o.done()
        });
        w.ext(&self.extensions);
        w.done()
    }
}

fn node_from_json(v: &Value, at: String) -> Result<Node, GltfError> {
    let n = Fields::new(v, at)?;
    Ok(Node {
        name: n.string("name")?,
        children: n.u32s("children", MAX_NODES, "child count")?,
        mesh: n.u32("mesh")?,
        skin: n.u32("skin")?,
        matrix: n.floats::<16>("matrix")?,
        translation: n.floats::<3>("translation")?,
        rotation: n.floats::<4>("rotation")?,
        scale: n.floats::<3>("scale")?,
        extensions: n.extensions()?,
    })
}

fn node_to_json(n: &Node) -> Value {
    let mut o = Writer::default();
    o.str_opt("name", n.name.as_deref());
    o.u32s("children", &n.children);
    o.u32_opt("mesh", n.mesh);
    o.u32_opt("skin", n.skin);
    o.floats("matrix", n.matrix.as_ref().map(|m| &m[..]));
    o.floats("translation", n.translation.as_ref().map(|m| &m[..]));
    o.floats("rotation", n.rotation.as_ref().map(|m| &m[..]));
    o.floats("scale", n.scale.as_ref().map(|m| &m[..]));
    o.ext(&n.extensions);
    o.done()
}

fn mesh_from_json(v: &Value, at: String) -> Result<Mesh, GltfError> {
    let m = Fields::new(v, at.clone())?;
    let prims = m.array("primitives", MAX_PRIMITIVES, "primitive count")?;
    let primitives = prims
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let pat = format!("{at}.primitives[{i}]");
            let p = Fields::new(p, pat.clone())?;
            let attrs = p.req_sub("attributes")?;
            if attrs.obj.len() > MAX_ATTRIBUTES {
                return Err(GltfError::Limit {
                    what: "attribute count",
                    value: attrs.obj.len() as u64,
                    max: MAX_ATTRIBUTES as u64,
                });
            }
            let mut attributes = BTreeMap::new();
            for k in attrs.obj.keys() {
                attributes.insert(k.clone(), attrs.req_u32(k)?);
            }
            Ok(Primitive {
                attributes,
                indices: p.u32("indices")?,
                material: p.u32("material")?,
                mode: p.u32("mode")?,
                extensions: p.extensions()?,
                has_targets: p.get("targets").is_some(),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Mesh {
        name: m.string("name")?,
        primitives,
        extensions: m.extensions()?,
    })
}

fn primitive_to_json(p: &Primitive) -> Value {
    let mut o = Writer::default();
    o.put(
        "attributes",
        Value::Object(
            p.attributes
                .iter()
                .map(|(k, v)| (k.clone(), Value::uint(u64::from(*v))))
                .collect(),
        ),
    );
    o.u32_opt("indices", p.indices);
    o.u32_opt("material", p.material);
    o.u32_opt("mode", p.mode);
    o.ext(&p.extensions);
    o.done()
}

fn animation_from_json(v: &Value, at: String) -> Result<Animation, GltfError> {
    let a = Fields::new(v, at)?;
    let channels = list(&a, "channels", MAX_CHANNELS, "channel count", |v, at| {
        let c = Fields::new(v, at)?;
        let t = c.req_sub("target")?;
        let path = match t.req_string("path")?.as_str() {
            "translation" => TargetPath::Translation,
            "rotation" => TargetPath::Rotation,
            "scale" => TargetPath::Scale,
            "weights" => TargetPath::Weights,
            other => {
                return Err(GltfError::invalid(
                    format!("{}.path", t.at),
                    format!("unsupported path `{other}`"),
                ));
            }
        };
        Ok(Channel {
            sampler: c.req_u32("sampler")?,
            target: ChannelTarget {
                node: t.u32("node")?,
                path,
                extensions: t.extensions()?,
            },
            extensions: c.extensions()?,
        })
    })?;
    let samplers = list(&a, "samplers", MAX_CHANNELS, "sampler count", |v, at| {
        let s = Fields::new(v, at)?;
        let interpolation = match s.string("interpolation")?.as_deref() {
            None | Some("LINEAR") => Interpolation::Linear,
            Some("STEP") => Interpolation::Step,
            Some("CUBICSPLINE") => Interpolation::CubicSpline,
            Some(other) => {
                return Err(GltfError::invalid(
                    format!("{}.interpolation", s.at),
                    format!("unknown interpolation `{other}`"),
                ));
            }
        };
        Ok(AnimationSampler {
            input: s.req_u32("input")?,
            interpolation,
            output: s.req_u32("output")?,
            extensions: s.extensions()?,
        })
    })?;
    Ok(Animation {
        name: a.string("name")?,
        channels,
        samplers,
        extensions: a.extensions()?,
    })
}

fn animation_to_json(a: &Animation) -> Value {
    let mut o = Writer::default();
    o.str_opt("name", a.name.as_deref());
    o.put(
        "channels",
        Value::Array(
            a.channels
                .iter()
                .map(|c| {
                    let mut t = Writer::default();
                    t.u32_opt("node", c.target.node);
                    t.put(
                        "path",
                        Value::string(match c.target.path {
                            TargetPath::Translation => "translation",
                            TargetPath::Rotation => "rotation",
                            TargetPath::Scale => "scale",
                            TargetPath::Weights => "weights",
                        }),
                    );
                    t.ext(&c.target.extensions);
                    let mut w = Writer::default();
                    w.put("sampler", Value::uint(u64::from(c.sampler)));
                    w.put("target", t.done());
                    w.ext(&c.extensions);
                    w.done()
                })
                .collect(),
        ),
    );
    o.put(
        "samplers",
        Value::Array(
            a.samplers
                .iter()
                .map(|s| {
                    let mut w = Writer::default();
                    w.put("input", Value::uint(u64::from(s.input)));
                    match s.interpolation {
                        Interpolation::Linear => {}
                        Interpolation::Step => w.put("interpolation", Value::string("STEP")),
                        Interpolation::CubicSpline => w.put("interpolation", Value::string("CUBICSPLINE")),
                    }
                    w.put("output", Value::uint(u64::from(s.output)));
                    w.ext(&s.extensions);
                    w.done()
                })
                .collect(),
        ),
    );
    o.ext(&a.extensions);
    o.done()
}

fn accessor_from_json(v: &Value, at: String) -> Result<Accessor, GltfError> {
    let a = Fields::new(v, at)?;
    let element_type = match a.req_string("type")?.as_str() {
        "SCALAR" => ElementType::Scalar,
        "VEC2" => ElementType::Vec2,
        "VEC3" => ElementType::Vec3,
        "VEC4" => ElementType::Vec4,
        "MAT2" => ElementType::Mat2,
        "MAT3" => ElementType::Mat3,
        "MAT4" => ElementType::Mat4,
        other => {
            return Err(GltfError::invalid(
                format!("{}.type", a.at),
                format!("unknown type `{other}`"),
            ));
        }
    };
    let sparse = match a.sub("sparse")? {
        None => None,
        Some(s) => {
            let i = s.req_sub("indices")?;
            let v = s.req_sub("values")?;
            Some(Sparse {
                count: s.req_u32("count")?,
                indices: SparseIndices {
                    buffer_view: i.req_u32("bufferView")?,
                    byte_offset: i.u64("byteOffset")?.unwrap_or(0),
                    component_type: component_type(&i, "componentType")?,
                },
                values: SparseValues {
                    buffer_view: v.req_u32("bufferView")?,
                    byte_offset: v.u64("byteOffset")?.unwrap_or(0),
                },
            })
        }
    };
    Ok(Accessor {
        name: a.string("name")?,
        buffer_view: a.u32("bufferView")?,
        byte_offset: a.u64("byteOffset")?.unwrap_or(0),
        component_type: component_type(&a, "componentType")?,
        normalized: a.bool("normalized")?.unwrap_or(false),
        count: a.req_u32("count")?,
        element_type,
        max: a.f64s("max")?,
        min: a.f64s("min")?,
        sparse,
        extensions: a.extensions()?,
    })
}

fn accessor_to_json(a: &Accessor) -> Value {
    let mut o = Writer::default();
    o.str_opt("name", a.name.as_deref());
    o.u32_opt("bufferView", a.buffer_view);
    o.u64_nonzero("byteOffset", a.byte_offset);
    o.put("componentType", Value::uint(u64::from(a.component_type.code())));
    if a.normalized {
        o.put("normalized", Value::Bool(true));
    }
    o.put("count", Value::uint(u64::from(a.count)));
    o.put("type", Value::string(a.element_type.name()));
    for (key, b) in [("max", &a.max), ("min", &a.min)] {
        if let Some(b) = b {
            o.put(key, Value::Array(b.iter().map(|x| Value::float(*x)).collect()));
        }
    }
    if let Some(s) = &a.sparse {
        let mut i = Writer::default();
        i.put("bufferView", Value::uint(u64::from(s.indices.buffer_view)));
        i.u64_nonzero("byteOffset", s.indices.byte_offset);
        i.put(
            "componentType",
            Value::uint(u64::from(s.indices.component_type.code())),
        );
        let mut v = Writer::default();
        v.put("bufferView", Value::uint(u64::from(s.values.buffer_view)));
        v.u64_nonzero("byteOffset", s.values.byte_offset);
        let mut w = Writer::default();
        w.put("count", Value::uint(u64::from(s.count)));
        w.put("indices", i.done());
        w.put("values", v.done());
        o.put("sparse", w.done());
    }
    o.ext(&a.extensions);
    o.done()
}

/// Builds one JSON object, leaving out absent and default values.
#[derive(Default)]
struct Writer(Object);

impl Writer {
    fn put(&mut self, key: &str, v: Value) {
        self.0.insert(key.to_owned(), v);
    }

    fn str_opt(&mut self, key: &str, v: Option<&str>) {
        if let Some(v) = v {
            self.put(key, Value::string(v));
        }
    }

    fn u32_opt(&mut self, key: &str, v: Option<u32>) {
        if let Some(v) = v {
            self.put(key, Value::uint(u64::from(v)));
        }
    }

    fn u64_nonzero(&mut self, key: &str, v: u64) {
        if v != 0 {
            self.put(key, Value::uint(v));
        }
    }

    fn u32s(&mut self, key: &str, v: &[u32]) {
        if !v.is_empty() {
            self.put(
                key,
                Value::Array(v.iter().map(|x| Value::uint(u64::from(*x))).collect()),
            );
        }
    }

    fn strings(&mut self, key: &str, v: &[String]) {
        if !v.is_empty() {
            self.put(key, Value::Array(v.iter().map(Value::string).collect()));
        }
    }

    fn floats(&mut self, key: &str, v: Option<&[f32]>) {
        if let Some(v) = v {
            self.put(
                key,
                Value::Array(v.iter().map(|x| Value::float(f64::from(*x))).collect()),
            );
        }
    }

    fn list<T>(&mut self, key: &str, items: &[T], f: impl Fn(&T) -> Value) {
        if !items.is_empty() {
            self.put(key, Value::Array(items.iter().map(f).collect()));
        }
    }

    fn ext(&mut self, e: &Extensions) {
        if !e.is_empty() {
            self.put("extensions", Value::Object(e.clone()));
        }
    }

    fn done(self) -> Value {
        Value::Object(self.0)
    }
}
