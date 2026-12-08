//! The reader: [`Gltf`], a validated glb file with typed access to its document and data.

use super::accessor::{self, AccessorData, ViewData};
use super::container;
use super::error::GltfError;
use super::json::{self, Value};
use super::limits::Limits;
use super::model::{Document, Extensions, Primitive};
use super::validate;

/// A glb file that passed every check of the shared layer: container, limits, JSON schema, extension
/// support (MESH-001), no embedded images (MESH-002), every reference and accessor range, meshopt
/// decoding, primitive rules (triangle lists, MESH-007 indices) and the node hierarchy.
#[derive(Debug, Clone, PartialEq)]
pub struct Gltf {
    doc: Document,
    bin: Vec<u8>,
    views: Vec<ViewData>,
    limits: Limits,
}

impl Gltf {
    /// Reads and validates a glb file with the default [`Limits`].
    ///
    /// # Errors
    /// The first problem found.
    pub fn from_slice(bytes: &[u8]) -> Result<Gltf, GltfError> {
        Gltf::from_slice_with(bytes, &Limits::default())
    }

    /// Reads and validates a glb file.
    ///
    /// # Errors
    /// The first problem found.
    pub fn from_slice_with(bytes: &[u8], limits: &Limits) -> Result<Gltf, GltfError> {
        let chunks = container::split(bytes, limits)?;
        let value = json::parse(chunks.json).map_err(|e| GltfError::Json(e.to_string()))?;
        let mut doc = Document::from_json(&value)?;
        drop(value);
        let bin = chunks.bin.unwrap_or(&[]);
        let views = validate::validate(&doc, chunks.bin, limits)?;
        doc.images.clear();
        Ok(Gltf {
            doc,
            bin: bin.to_vec(),
            views,
            limits: *limits,
        })
    }

    /// The document.
    #[must_use]
    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// The BIN chunk, with its padding.
    #[must_use]
    pub fn bin(&self) -> &[u8] {
        &self.bin
    }

    /// The limits the file was read with.
    #[must_use]
    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The bytes of buffer view `index`, decoded if it is meshopt-compressed.
    #[must_use]
    pub fn view_data(&self, index: usize) -> Option<&[u8]> {
        accessor::view_bytes(&self.bin, &self.views, index)
    }

    /// The values of accessor `index` in its stored component type, flattened.
    ///
    /// # Errors
    /// No such accessor, or the output would exceed `max_decoded_bytes`.
    pub fn accessor_data(&self, index: usize) -> Result<AccessorData, GltfError> {
        accessor::read(&self.doc, &self.bin, &self.views, &self.limits, index)
    }

    /// The values of accessor `index` as floats, flattened (see [`AccessorData::to_f32`]).
    ///
    /// # Errors
    /// As [`Gltf::accessor_data`].
    pub fn read_f32(&self, index: usize) -> Result<Vec<f32>, GltfError> {
        let normalized = self.doc.accessors.get(index).is_some_and(|a| a.normalized);
        Ok(self.accessor_data(index)?.to_f32(normalized))
    }

    /// The values of accessor `index` as `N`-component float vectors.
    ///
    /// # Errors
    /// As [`Gltf::accessor_data`], or the accessor does not have `N` components.
    pub fn read_vec<const N: usize>(&self, index: usize) -> Result<Vec<[f32; N]>, GltfError> {
        let at = format!("accessors[{index}]");
        let comps = self
            .doc
            .accessors
            .get(index)
            .map(|a| a.element_type.components())
            .ok_or_else(|| GltfError::invalid(&at, "no such accessor"))?;
        if comps != N {
            return Err(GltfError::invalid(
                &at,
                format!("has {comps} components, {N} expected"),
            ));
        }
        let flat = self.read_f32(index)?;
        Ok(flat.as_chunks::<N>().0.to_vec())
    }

    /// The values of accessor `index` as `u32`, flattened; the accessor must be of an unsigned integer type
    /// and not normalised.
    ///
    /// # Errors
    /// As [`Gltf::accessor_data`], or another component type.
    pub fn read_u32(&self, index: usize) -> Result<Vec<u32>, GltfError> {
        let at = format!("accessors[{index}]");
        if self.doc.accessors.get(index).is_some_and(|a| a.normalized) {
            return Err(GltfError::invalid(
                &at,
                "is normalized; an integer accessor is expected",
            ));
        }
        self.accessor_data(index)?
            .to_u32()
            .ok_or_else(|| GltfError::invalid(&at, "is not of an unsigned integer component type"))
    }

    /// The vertex count of a primitive: the count of its attribute accessors (all equal once validated).
    #[must_use]
    pub fn vertex_count(&self, primitive: &Primitive) -> u32 {
        primitive
            .attributes
            .values()
            .next()
            .and_then(|a| self.doc.accessors.get(*a as usize))
            .map_or(0, |a| a.count)
    }

    /// The JSON value of extension `name` in `extensions`, if present.
    #[must_use]
    pub fn extension<'a>(extensions: &'a Extensions, name: &str) -> Option<&'a Value> {
        extensions.get(name)
    }
}
