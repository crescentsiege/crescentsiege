//! Typed accessor reading: strided, sparse and meshopt-decoded data all come out as plain arrays.

use super::error::GltfError;
use super::limits::Limits;
use super::model::{ComponentType, Document};

/// The data of a buffer view as the reader holds it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ViewData {
    /// A byte range of the BIN chunk.
    Bin(usize, usize),
    /// Bytes decoded from `EXT_meshopt_compression`.
    Decoded(Vec<u8>),
}

/// The values of an accessor, flattened (`count × components`), in the stored component type.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum AccessorData {
    /// `BYTE`.
    I8(Vec<i8>),
    /// `UNSIGNED_BYTE`.
    U8(Vec<u8>),
    /// `SHORT`.
    I16(Vec<i16>),
    /// `UNSIGNED_SHORT`.
    U16(Vec<u16>),
    /// `UNSIGNED_INT`.
    U32(Vec<u32>),
    /// `FLOAT`.
    F32(Vec<f32>),
}

impl AccessorData {
    /// Number of components (elements × components per element).
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            AccessorData::I8(v) => v.len(),
            AccessorData::U8(v) => v.len(),
            AccessorData::I16(v) => v.len(),
            AccessorData::U16(v) => v.len(),
            AccessorData::U32(v) => v.len(),
            AccessorData::F32(v) => v.len(),
        }
    }

    /// Whether there are no components.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The values as floats: `FLOAT` as stored, normalised integers by glTF's rules (`c / 127` clamped to
    /// −1 for `BYTE`, `c / 255`, `c / 32767` clamped to −1, `c / 65535`), other integers by value.
    #[must_use]
    pub fn to_f32(&self, normalized: bool) -> Vec<f32> {
        match self {
            AccessorData::F32(v) => v.clone(),
            AccessorData::I8(v) if normalized => {
                v.iter().map(|c| (f32::from(*c) / 127.0).max(-1.0)).collect()
            }
            AccessorData::U8(v) if normalized => v.iter().map(|c| f32::from(*c) / 255.0).collect(),
            AccessorData::I16(v) if normalized => {
                v.iter().map(|c| (f32::from(*c) / 32767.0).max(-1.0)).collect()
            }
            AccessorData::U16(v) if normalized => v.iter().map(|c| f32::from(*c) / 65535.0).collect(),
            AccessorData::I8(v) => v.iter().map(|c| f32::from(*c)).collect(),
            AccessorData::U8(v) => v.iter().map(|c| f32::from(*c)).collect(),
            AccessorData::I16(v) => v.iter().map(|c| f32::from(*c)).collect(),
            AccessorData::U16(v) => v.iter().map(|c| f32::from(*c)).collect(),
            AccessorData::U32(v) => v.iter().map(|c| *c as f32).collect(),
        }
    }

    /// The values as `u32` if the type is an unsigned integer type.
    #[must_use]
    pub fn to_u32(&self) -> Option<Vec<u32>> {
        match self {
            AccessorData::U8(v) => Some(v.iter().map(|c| u32::from(*c)).collect()),
            AccessorData::U16(v) => Some(v.iter().map(|c| u32::from(*c)).collect()),
            AccessorData::U32(v) => Some(v.clone()),
            _ => None,
        }
    }
}

trait Component: Copy + Default {
    const SIZE: usize;
    fn from_le(b: &[u8]) -> Self;
}

macro_rules! component {
    ($t:ty, $n:literal) => {
        impl Component for $t {
            const SIZE: usize = $n;
            fn from_le(b: &[u8]) -> Self {
                let mut a = [0u8; $n];
                for (d, s) in a.iter_mut().zip(b) {
                    *d = *s;
                }
                <$t>::from_le_bytes(a)
            }
        }
    };
}

component!(i8, 1);
component!(u8, 1);
component!(i16, 2);
component!(u16, 2);
component!(u32, 4);
component!(f32, 4);

pub(crate) fn view_bytes<'a>(bin: &'a [u8], views: &'a [ViewData], view: usize) -> Option<&'a [u8]> {
    match views.get(view)? {
        ViewData::Bin(start, end) => bin.get(*start..*end),
        ViewData::Decoded(v) => Some(v),
    }
}

fn gather<T: Component>(
    src: Option<(&[u8], usize, usize)>,
    count: usize,
    comps: usize,
    at: &str,
) -> Result<Vec<T>, GltfError> {
    let n = count.saturating_mul(comps);
    let Some((bytes, offset, stride)) = src else {
        return Ok(vec![T::default(); n]);
    };
    let mut out = Vec::with_capacity(n);
    for i in 0..count {
        let base = offset.saturating_add(i.saturating_mul(stride));
        for c in 0..comps {
            let start = base.saturating_add(c * T::SIZE);
            let b = bytes
                .get(start..start.saturating_add(T::SIZE))
                .ok_or_else(|| GltfError::invalid(at, "data runs past the end of its buffer view"))?;
            out.push(T::from_le(b));
        }
    }
    Ok(out)
}

/// Reads accessor `index` (strided view, zeros without a view, then sparse substitution).
pub(crate) fn read(
    doc: &Document,
    bin: &[u8],
    views: &[ViewData],
    limits: &Limits,
    index: usize,
) -> Result<AccessorData, GltfError> {
    let at = format!("accessors[{index}]");
    let acc = doc
        .accessors
        .get(index)
        .ok_or_else(|| GltfError::invalid(&at, "no such accessor"))?;
    let comps = acc.element_type.components();
    let count = acc.count as usize;
    let out_bytes = (count as u64).saturating_mul(comps as u64).saturating_mul(4);
    if out_bytes > limits.max_decoded_bytes {
        return Err(GltfError::Limit {
            what: "accessor read size",
            value: out_bytes,
            max: limits.max_decoded_bytes,
        });
    }
    let elem = acc.component_type.size() * comps;
    let src = match acc.buffer_view {
        None => None,
        Some(v) => {
            let v = v as usize;
            let bytes = view_bytes(bin, views, v).ok_or_else(|| GltfError::invalid(&at, "bad bufferView"))?;
            let stride = doc
                .buffer_views
                .get(v)
                .and_then(|bv| bv.byte_stride)
                .map_or(elem, |s| s as usize);
            let offset =
                usize::try_from(acc.byte_offset).map_err(|_| GltfError::invalid(&at, "bad byteOffset"))?;
            Some((bytes, offset, stride))
        }
    };
    let mut data = match acc.component_type {
        ComponentType::I8 => AccessorData::I8(gather(src, count, comps, &at)?),
        ComponentType::U8 => AccessorData::U8(gather(src, count, comps, &at)?),
        ComponentType::I16 => AccessorData::I16(gather(src, count, comps, &at)?),
        ComponentType::U16 => AccessorData::U16(gather(src, count, comps, &at)?),
        ComponentType::U32 => AccessorData::U32(gather(src, count, comps, &at)?),
        ComponentType::F32 => AccessorData::F32(gather(src, count, comps, &at)?),
    };
    if let Some(sparse) = &acc.sparse {
        let at = format!("{at}.sparse");
        let n = sparse.count as usize;
        if n == 0 || n > count {
            return Err(GltfError::invalid(&at, "count must be 1 to the accessor's count"));
        }
        let iv = sparse.indices.buffer_view as usize;
        let ibytes =
            view_bytes(bin, views, iv).ok_or_else(|| GltfError::invalid(&at, "bad indices.bufferView"))?;
        let ioff = usize::try_from(sparse.indices.byte_offset)
            .map_err(|_| GltfError::invalid(&at, "bad byteOffset"))?;
        let isize = sparse.indices.component_type.size();
        let indices: Vec<u32> = match sparse.indices.component_type {
            ComponentType::U8 => gather::<u8>(Some((ibytes, ioff, isize)), n, 1, &at)?
                .into_iter()
                .map(u32::from)
                .collect(),
            ComponentType::U16 => gather::<u16>(Some((ibytes, ioff, isize)), n, 1, &at)?
                .into_iter()
                .map(u32::from)
                .collect(),
            ComponentType::U32 => gather::<u32>(Some((ibytes, ioff, isize)), n, 1, &at)?,
            _ => {
                return Err(GltfError::invalid(
                    &at,
                    "indices.componentType must be an unsigned integer type",
                ));
            }
        };
        let mut prev: Option<u32> = None;
        for i in &indices {
            if *i as usize >= count || prev.is_some_and(|p| p >= *i) {
                return Err(GltfError::invalid(
                    &at,
                    "indices must be strictly increasing and below the accessor's count",
                ));
            }
            prev = Some(*i);
        }
        let vv = sparse.values.buffer_view as usize;
        let vbytes =
            view_bytes(bin, views, vv).ok_or_else(|| GltfError::invalid(&at, "bad values.bufferView"))?;
        let voff = usize::try_from(sparse.values.byte_offset)
            .map_err(|_| GltfError::invalid(&at, "bad byteOffset"))?;
        let vsrc = Some((vbytes, voff, elem));
        match &mut data {
            AccessorData::I8(d) => substitute(d, &indices, &gather(vsrc, n, comps, &at)?, comps),
            AccessorData::U8(d) => substitute(d, &indices, &gather(vsrc, n, comps, &at)?, comps),
            AccessorData::I16(d) => substitute(d, &indices, &gather(vsrc, n, comps, &at)?, comps),
            AccessorData::U16(d) => substitute(d, &indices, &gather(vsrc, n, comps, &at)?, comps),
            AccessorData::U32(d) => substitute(d, &indices, &gather(vsrc, n, comps, &at)?, comps),
            AccessorData::F32(d) => substitute(d, &indices, &gather(vsrc, n, comps, &at)?, comps),
        }
    }
    Ok(data)
}

fn substitute<T: Copy>(data: &mut [T], indices: &[u32], values: &[T], comps: usize) {
    for (i, chunk) in indices.iter().zip(values.chunks_exact(comps)) {
        let start = *i as usize * comps;
        if let Some(dst) = data.get_mut(start..start + comps) {
            dst.copy_from_slice(chunk);
        }
    }
}
