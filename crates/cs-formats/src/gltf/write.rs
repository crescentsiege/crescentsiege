//! The deterministic glb writer: [`write_glb`] serialises a [`Document`] and BIN data, and [`GlbBuilder`]
//! lays out accessor data (optionally meshopt-compressed) and fills in buffers and extension lists.
//!
//! Output depends only on the input: JSON fields come in declaration order, extension maps in key order,
//! numbers in their shortest round-trip form, and buffer data in the order accessors were added, each view
//! starting on a 4-byte boundary (ARCH-031).

use std::collections::BTreeSet;

use super::accessor::AccessorData;
use super::container;
use super::error::GltfError;
use super::json::{self, Object, Value};
use super::limits::MAX_ACCESSOR_COUNT;
use super::meshopt::{self, MeshoptFilter, MeshoptMode};
use super::model::{
    Accessor, Buffer, BufferView, ComponentType, Document, ElementType, TARGET_ARRAY_BUFFER,
    TARGET_ELEMENT_ARRAY_BUFFER,
};
use super::read::Gltf;
use super::validate::{AttrFormat, attribute_format, extension_maps};
use super::{EXT_MESHOPT_COMPRESSION, KHR_MESH_QUANTIZATION};

/// The `asset.generator` the builder writes.
pub const GENERATOR: &str = "cs-formats";

/// Writes `doc` and `bin` as a glb file. The document is written as given (no checks).
///
/// # Errors
/// The document cannot be serialised (a non-finite number in it) or the file would exceed 4 GiB.
pub fn write_glb(doc: &Document, bin: &[u8]) -> Result<Vec<u8>, GltfError> {
    let text = json::write(&doc.to_json()).map_err(|e| GltfError::Write(e.to_string()))?;
    container::assemble(text.as_bytes(), bin)
}

/// What a buffer view holds, which sets its `target` and stride.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ViewKind {
    /// Vertex attribute data: target 34962, `byteStride` set, elements padded to 4 bytes.
    Vertex,
    /// Indices: target 34963, no `byteStride`.
    Index,
    /// Other data (animation keys, inverse bind matrices, CS records): tightly packed, no target.
    #[default]
    Other,
}

/// How a buffer view is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Compression {
    /// Plain bytes in the BIN chunk.
    #[default]
    None,
    /// `EXT_meshopt_compression` with a fallback buffer (no uncompressed copy is stored). `TRIANGLES` and
    /// `INDICES` need [`ViewKind::Index`]; a filter needs `ATTRIBUTES` and data already in the filter's
    /// encoded form.
    Meshopt(MeshoptMode, MeshoptFilter),
}

/// One accessor to add with [`GlbBuilder::add_accessor`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct AccessorSpec {
    /// The values, flattened (`count × components`), in the component type to store.
    pub data: AccessorData,
    /// The element type.
    pub element_type: ElementType,
    /// Whether integer components are normalised.
    pub normalized: bool,
    /// What the view holds.
    pub kind: ViewKind,
    /// Storage.
    pub compression: Compression,
    /// Whether to write `min` and `max` (required for `POSITION` and animation inputs).
    pub bounds: bool,
}

impl AccessorSpec {
    /// Plain, uncompressed, other data.
    #[must_use]
    pub fn new(data: AccessorData, element_type: ElementType) -> Self {
        AccessorSpec {
            data,
            element_type,
            normalized: false,
            kind: ViewKind::Other,
            compression: Compression::None,
            bounds: false,
        }
    }

    /// Marks the data as a vertex attribute.
    #[must_use]
    pub fn vertex(mut self) -> Self {
        self.kind = ViewKind::Vertex;
        self
    }

    /// Marks the data as indices.
    #[must_use]
    pub fn index(mut self) -> Self {
        self.kind = ViewKind::Index;
        self
    }

    /// Marks integer components as normalised.
    #[must_use]
    pub fn normalized(mut self) -> Self {
        self.normalized = true;
        self
    }

    /// Writes `min` and `max`.
    #[must_use]
    pub fn bounds(mut self) -> Self {
        self.bounds = true;
        self
    }

    /// Compresses with `EXT_meshopt_compression`.
    #[must_use]
    pub fn meshopt(mut self, mode: MeshoptMode, filter: MeshoptFilter) -> Self {
        self.compression = Compression::Meshopt(mode, filter);
        self
    }
}

/// Builds a glb file: add accessors, then fill in nodes, meshes, materials and the rest through
/// [`GlbBuilder::document_mut`], then [`GlbBuilder::finish`]. The builder owns `buffers` and the extension
/// lists: `extensionsUsed` becomes every extension present on any object plus the required ones, and
/// `extensionsRequired` gets `EXT_meshopt_compression` when used, `KHR_mesh_quantization` when an attribute
/// needs it, and anything passed to [`GlbBuilder::require_extension`].
#[derive(Debug, Clone, Default)]
pub struct GlbBuilder {
    doc: Document,
    bin: Vec<u8>,
    fallback_len: u64,
    required: BTreeSet<String>,
}

/// Index of the meshopt fallback buffer (buffer 0 is the BIN chunk).
const FALLBACK_BUFFER: u32 = 1;

fn le_bytes(data: &AccessorData) -> Vec<u8> {
    match data {
        AccessorData::I8(v) => v.iter().map(|x| *x as u8).collect(),
        AccessorData::U8(v) => v.clone(),
        AccessorData::I16(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        AccessorData::U16(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        AccessorData::U32(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        AccessorData::F32(v) => v.iter().flat_map(|x| x.to_le_bytes()).collect(),
    }
}

fn component_type(data: &AccessorData) -> ComponentType {
    match data {
        AccessorData::I8(_) => ComponentType::I8,
        AccessorData::U8(_) => ComponentType::U8,
        AccessorData::I16(_) => ComponentType::I16,
        AccessorData::U16(_) => ComponentType::U16,
        AccessorData::U32(_) => ComponentType::U32,
        AccessorData::F32(_) => ComponentType::F32,
    }
}

fn bounds(data: &AccessorData, comps: usize) -> Result<(Vec<f64>, Vec<f64>), GltfError> {
    let values: Vec<f64> = match data {
        AccessorData::I8(v) => v.iter().map(|x| f64::from(*x)).collect(),
        AccessorData::U8(v) => v.iter().map(|x| f64::from(*x)).collect(),
        AccessorData::I16(v) => v.iter().map(|x| f64::from(*x)).collect(),
        AccessorData::U16(v) => v.iter().map(|x| f64::from(*x)).collect(),
        AccessorData::U32(v) => v.iter().map(|x| f64::from(*x)).collect(),
        AccessorData::F32(v) => v.iter().map(|x| f64::from(*x)).collect(),
    };
    if values.iter().any(|v| !v.is_finite()) {
        return Err(GltfError::Write("min/max of non-finite values".into()));
    }
    let mut min = vec![f64::INFINITY; comps];
    let mut max = vec![f64::NEG_INFINITY; comps];
    for e in values.chunks_exact(comps) {
        for ((lo, hi), v) in min.iter_mut().zip(max.iter_mut()).zip(e) {
            *lo = lo.min(*v);
            *hi = hi.max(*v);
        }
    }
    Ok((min, max))
}

fn pad4(v: &mut Vec<u8>) {
    v.resize(v.len().next_multiple_of(4), 0);
}

impl GlbBuilder {
    /// An empty document with `asset.generator` set to [`GENERATOR`].
    #[must_use]
    pub fn new() -> Self {
        let mut doc = Document::default();
        doc.asset.generator = Some(GENERATOR.to_owned());
        GlbBuilder {
            doc,
            bin: Vec::new(),
            fallback_len: 0,
            required: BTreeSet::new(),
        }
    }

    /// The document so far.
    #[must_use]
    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// The document, to add nodes, meshes, materials, skins, animations and extensions.
    pub fn document_mut(&mut self) -> &mut Document {
        &mut self.doc
    }

    /// Adds `name` to `extensionsRequired` (and `extensionsUsed`).
    pub fn require_extension(&mut self, name: &str) {
        self.required.insert(name.to_owned());
    }

    /// Adds an accessor with its own buffer view and returns its index.
    ///
    /// # Errors
    /// Empty data, data that is not a whole number of elements, too many elements, or a compression mode
    /// that does not suit the data.
    pub fn add_accessor(&mut self, spec: AccessorSpec) -> Result<u32, GltfError> {
        let ct = component_type(&spec.data);
        let comps = spec.element_type.components();
        let n = spec.data.len();
        if n == 0 || !n.is_multiple_of(comps) {
            return Err(GltfError::Write(format!(
                "{n} components is not a non-zero whole number of {} elements",
                spec.element_type.name()
            )));
        }
        let count = u32::try_from(n / comps)
            .ok()
            .filter(|c| *c <= MAX_ACCESSOR_COUNT)
            .ok_or_else(|| GltfError::Write("too many elements".into()))?;
        let elem = ct.size() * comps;
        let stride = if spec.kind == ViewKind::Vertex {
            elem.next_multiple_of(4)
        } else {
            elem
        };
        let raw = le_bytes(&spec.data);
        let bytes: Vec<u8> = if stride == elem {
            raw
        } else {
            raw.chunks_exact(elem)
                .flat_map(|e| e.iter().copied().chain(std::iter::repeat_n(0, stride - elem)))
                .collect()
        };
        let (byte_stride, target) = match spec.kind {
            ViewKind::Vertex => (Some(stride as u32), Some(TARGET_ARRAY_BUFFER)),
            ViewKind::Index => (None, Some(TARGET_ELEMENT_ARRAY_BUFFER)),
            ViewKind::Other => (None, None),
        };
        let view = BufferView {
            byte_stride,
            target,
            ..BufferView::default()
        };
        let encoded = match spec.compression {
            Compression::None => None,
            Compression::Meshopt(mode, filter) => Some((
                match mode {
                    MeshoptMode::Attributes => {
                        meshopt::check_filter(filter, stride).map_err(|e| GltfError::Write(e.to_string()))?;
                        meshopt::encode_vertex_buffer(&bytes, stride)
                    }
                    MeshoptMode::Triangles | MeshoptMode::Indices => {
                        if spec.kind != ViewKind::Index || filter != MeshoptFilter::None {
                            return Err(GltfError::Write(
                                "TRIANGLES and INDICES compress index views, without a filter".into(),
                            ));
                        }
                        let idx = spec
                            .data
                            .to_u32()
                            .filter(|_| comps == 1 && matches!(ct, ComponentType::U16 | ComponentType::U32))
                            .ok_or_else(|| GltfError::Write("indices must be SCALAR u16 or u32".into()))?;
                        if mode == MeshoptMode::Triangles {
                            meshopt::encode_index_buffer(&idx)
                        } else {
                            meshopt::encode_index_sequence(&idx)
                        }
                    }
                }
                .map_err(|e| GltfError::Write(e.to_string()))?,
                stride,
                mode,
                filter,
            )),
        };
        let view_index = self.store_view(view, &bytes, encoded)?;
        let mut acc = Accessor::new(Some(view_index), ct, spec.element_type, count);
        acc.normalized = spec.normalized;
        if spec.bounds {
            let (min, max) = bounds(&spec.data, comps)?;
            acc.min = Some(min);
            acc.max = Some(max);
        }
        let index = u32::try_from(self.doc.accessors.len())
            .map_err(|_| GltfError::Write("too many accessors".into()))?;
        self.doc.accessors.push(acc);
        Ok(index)
    }

    /// Adds a view of existing decoded bytes, keeping its metadata and layout.
    ///
    /// If supplied, the meshopt mode and stride encode the bytes losslessly.
    /// The returned view index can be used by multiple accessors or sparse data.
    ///
    /// # Errors
    /// Empty bytes, an incompatible mode or stride, or too many views.
    pub fn add_buffer_view(
        &mut self,
        view: BufferView,
        bytes: &[u8],
        meshopt: Option<(MeshoptMode, usize)>,
    ) -> Result<u32, GltfError> {
        if bytes.is_empty() {
            return Err(GltfError::Write("empty buffer view".into()));
        }
        let encoded = if let Some((mode, stride)) = meshopt {
            if stride == 0
                || !bytes.len().is_multiple_of(stride)
                || view
                    .byte_stride
                    .is_some_and(|s| mode != MeshoptMode::Attributes || s as usize != stride)
            {
                return Err(GltfError::Write("invalid meshopt view stride".into()));
            }
            let data = match mode {
                MeshoptMode::Attributes => meshopt::encode_vertex_buffer(bytes, stride),
                MeshoptMode::Triangles | MeshoptMode::Indices => {
                    let indices: Vec<u32> = match stride {
                        2 => bytes
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|v| u32::from(u16::from_le_bytes(*v)))
                            .collect(),
                        4 => bytes
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .map(|v| u32::from_le_bytes(*v))
                            .collect(),
                        _ => return Err(GltfError::Write("index stride must be 2 or 4".into())),
                    };
                    if mode == MeshoptMode::Triangles {
                        meshopt::encode_index_buffer(&indices)
                    } else {
                        meshopt::encode_index_sequence(&indices)
                    }
                }
            }
            .map_err(|e| GltfError::Write(e.to_string()))?;
            Some((data, stride, mode, MeshoptFilter::None))
        } else {
            None
        };
        self.store_view(view, bytes, encoded)
    }

    fn store_view(
        &mut self,
        mut view: BufferView,
        bytes: &[u8],
        encoded: Option<(Vec<u8>, usize, MeshoptMode, MeshoptFilter)>,
    ) -> Result<u32, GltfError> {
        let index = u32::try_from(self.doc.buffer_views.len())
            .map_err(|_| GltfError::Write("too many views".into()))?;
        pad4(&mut self.bin);
        let offset = self.bin.len() as u64;
        view.byte_length = bytes.len() as u64;
        view.extensions.remove(EXT_MESHOPT_COMPRESSION);
        if let Some((encoded, stride, mode, filter)) = encoded {
            view.buffer = FALLBACK_BUFFER;
            view.byte_offset = self.fallback_len;
            self.fallback_len = (self.fallback_len + view.byte_length).next_multiple_of(4);
            let mut ext = Object::new();
            ext.insert("buffer".into(), Value::uint(0));
            ext.insert("byteOffset".into(), Value::uint(offset));
            ext.insert("byteLength".into(), Value::uint(encoded.len() as u64));
            ext.insert("byteStride".into(), Value::uint(stride as u64));
            ext.insert("count".into(), Value::uint((bytes.len() / stride) as u64));
            ext.insert("mode".into(), Value::string(mode.as_str()));
            if filter != MeshoptFilter::None {
                ext.insert("filter".into(), Value::string(filter.as_str()));
            }
            view.extensions
                .insert(EXT_MESHOPT_COMPRESSION.into(), Value::Object(ext));
            self.required.insert(EXT_MESHOPT_COMPRESSION.to_owned());
            self.bin.extend_from_slice(&encoded);
        } else {
            view.buffer = 0;
            view.byte_offset = offset;
            self.bin.extend_from_slice(bytes);
        }
        self.doc.buffer_views.push(view);
        Ok(index)
    }

    /// The finished document and BIN data, without checking them (for tests that need invalid files).
    #[must_use]
    pub fn into_parts(mut self) -> (Document, Vec<u8>) {
        let mut buffers = Vec::new();
        if !self.bin.is_empty() {
            buffers.push(Buffer {
                byte_length: self.bin.len() as u64,
                ..Buffer::default()
            });
        }
        if self.fallback_len > 0 {
            let mut b = Buffer {
                byte_length: self.fallback_len,
                ..Buffer::default()
            };
            let mut ext = Object::new();
            ext.insert("fallback".into(), Value::Bool(true));
            b.extensions
                .insert(EXT_MESHOPT_COMPRESSION.into(), Value::Object(ext));
            buffers.push(b);
        }
        self.doc.buffers = buffers;
        let quantized = self.doc.meshes.iter().flat_map(|m| &m.primitives).any(|p| {
            p.attributes.iter().any(|(sem, a)| {
                self.doc.accessors.get(*a as usize).is_some_and(|acc| {
                    attribute_format(sem, acc.component_type, acc.element_type, acc.normalized)
                        == Ok(AttrFormat::Quantized)
                })
            })
        });
        if quantized {
            self.required.insert(KHR_MESH_QUANTIZATION.to_owned());
        }
        let mut used: BTreeSet<String> = self.doc.extensions_used.iter().cloned().collect();
        for (map, _) in extension_maps(&self.doc) {
            used.extend(map.keys().cloned());
        }
        let mut required: BTreeSet<String> = self.doc.extensions_required.iter().cloned().collect();
        required.extend(self.required.iter().cloned());
        used.extend(required.iter().cloned());
        self.doc.extensions_used = used.into_iter().collect();
        self.doc.extensions_required = required.into_iter().collect();
        (self.doc, self.bin)
    }

    /// Writes the glb file and checks it with the reader.
    ///
    /// # Errors
    /// The reader refuses the result (the document is inconsistent), or [`write_glb`] fails.
    pub fn finish(self) -> Result<Vec<u8>, GltfError> {
        let (doc, bin) = self.into_parts();
        let bytes = write_glb(&doc, &bin)?;
        Gltf::from_slice(&bytes)?;
        Ok(bytes)
    }
}
