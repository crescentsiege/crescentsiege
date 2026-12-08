//! Validation of a parsed document against glTF 2.0, `KHR_mesh_quantization`,
//! `EXT_meshopt_compression` and the CS rules of MESH-001, MESH-002 and MESH-007. Builds the buffer-view
//! data (decoding meshopt) on the way.

use std::collections::HashSet;

use super::accessor::{self, ViewData};
use super::error::GltfError;
use super::json::{Object, Value};
use super::limits::{Limits, MAX_ACCESSOR_COUNT, MAX_PRIMITIVES};
use super::meshopt::{self, MeshoptFilter, MeshoptMode};
use super::model::{
    Accessor, ComponentType, Document, ElementType, Extensions, Interpolation, MODE_TRIANGLES,
    TARGET_ARRAY_BUFFER, TARGET_ELEMENT_ARRAY_BUFFER, TargetPath,
};
use super::{EXT_MESHOPT_COMPRESSION, KHR_MESH_QUANTIZATION, SUPPORTED_EXTENSIONS};

/// How an attribute's storage relates to `KHR_mesh_quantization`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AttrFormat {
    /// Allowed by core glTF.
    Core,
    /// Allowed only with `KHR_mesh_quantization` required.
    Quantized,
}

fn semantic_set(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix).is_some_and(|n| {
        !n.is_empty()
            && n.len() <= 3
            && n.bytes().all(|b| b.is_ascii_digit())
            && (n == "0" || !n.starts_with('0'))
    })
}

/// The storage rules for vertex attribute semantics (glTF 2.0 §3.7.2.1 and `KHR_mesh_quantization`).
/// Semantics starting with `_` are application-specific and accept any storage.
pub(crate) fn attribute_format(
    semantic: &str,
    ct: ComponentType,
    et: ElementType,
    normalized: bool,
) -> Result<AttrFormat, String> {
    use ComponentType::{F32, I8, I16, U8, U16};
    if semantic.starts_with('_') {
        return Ok(AttrFormat::Core);
    }
    let want = |ok: bool, ty: &str| {
        if ok {
            Ok(())
        } else {
            Err(format!("{semantic} must be {ty}, not {}", et.name()))
        }
    };
    let bad = || {
        Err(format!(
            "{semantic} cannot be stored as {}{}",
            ct.name(),
            if normalized { " normalized" } else { "" }
        ))
    };
    match semantic {
        "POSITION" => {
            want(et == ElementType::Vec3, "VEC3")?;
            match ct {
                F32 => Ok(AttrFormat::Core),
                I8 | U8 | I16 | U16 => Ok(AttrFormat::Quantized),
                ComponentType::U32 => bad(),
            }
        }
        "NORMAL" | "TANGENT" => {
            want(
                et == if semantic == "NORMAL" {
                    ElementType::Vec3
                } else {
                    ElementType::Vec4
                },
                if semantic == "NORMAL" { "VEC3" } else { "VEC4" },
            )?;
            match (ct, normalized) {
                (F32, _) => Ok(AttrFormat::Core),
                (I8 | I16, true) => Ok(AttrFormat::Quantized),
                _ => bad(),
            }
        }
        s if semantic_set(s, "TEXCOORD_") => {
            want(et == ElementType::Vec2, "VEC2")?;
            match (ct, normalized) {
                (F32, _) | (U8 | U16, true) => Ok(AttrFormat::Core),
                (I8 | I16, _) | (U8 | U16, false) => Ok(AttrFormat::Quantized),
                _ => bad(),
            }
        }
        s if semantic_set(s, "COLOR_") => {
            want(
                matches!(et, ElementType::Vec3 | ElementType::Vec4),
                "VEC3 or VEC4",
            )?;
            match (ct, normalized) {
                (F32, _) | (U8 | U16, true) => Ok(AttrFormat::Core),
                _ => bad(),
            }
        }
        s if semantic_set(s, "JOINTS_") => {
            want(et == ElementType::Vec4, "VEC4")?;
            match (ct, normalized) {
                (U8 | U16, false) => Ok(AttrFormat::Core),
                _ => bad(),
            }
        }
        s if semantic_set(s, "WEIGHTS_") => {
            want(et == ElementType::Vec4, "VEC4")?;
            match (ct, normalized) {
                (F32, _) | (U8 | U16, true) => Ok(AttrFormat::Core),
                _ => bad(),
            }
        }
        _ => Err(format!(
            "unknown attribute semantic `{semantic}` (application-specific names start with `_`)"
        )),
    }
}

fn index(at: &str, field: &str, i: u32, len: usize) -> Result<usize, GltfError> {
    let i = i as usize;
    if i < len {
        Ok(i)
    } else {
        Err(GltfError::invalid(
            at,
            format!("{field} {i} does not exist ({len} present)"),
        ))
    }
}

fn finite(at: &str, field: &str, v: &[f32]) -> Result<(), GltfError> {
    if v.iter().all(|x| x.is_finite()) {
        Ok(())
    } else {
        Err(GltfError::invalid(at, format!("{field} must be finite numbers")))
    }
}

fn parse_version(v: &str) -> Option<(u32, u32)> {
    let (a, b) = v.split_once('.')?;
    let ok = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) && s.len() <= 9;
    if !ok(a) || !ok(b) {
        return None;
    }
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// The `EXT_meshopt_compression` object of a buffer view.
struct MeshoptView {
    buffer: u32,
    byte_offset: u64,
    byte_length: u64,
    byte_stride: u64,
    count: u64,
    mode: MeshoptMode,
    filter: MeshoptFilter,
}

fn json_u64(obj: &Object, key: &str, at: &str, required: bool) -> Result<u64, GltfError> {
    match obj.get(key) {
        None if !required => Ok(0),
        None => Err(GltfError::invalid(at, format!("missing `{key}`"))),
        Some(v) => v
            .as_u64()
            .ok_or_else(|| GltfError::invalid(at, format!("`{key}` must be a non-negative integer"))),
    }
}

fn parse_meshopt_view(v: &Value, at: &str) -> Result<MeshoptView, GltfError> {
    let obj = v
        .as_object()
        .ok_or_else(|| GltfError::invalid(at, "must be an object"))?;
    for k in obj.keys() {
        if !matches!(
            k.as_str(),
            "buffer"
                | "byteOffset"
                | "byteLength"
                | "byteStride"
                | "count"
                | "mode"
                | "filter"
                | "extensions"
                | "extras"
        ) {
            return Err(GltfError::invalid(at, format!("unknown property `{k}`")));
        }
    }
    let buffer = u32::try_from(json_u64(obj, "buffer", at, true)?)
        .map_err(|_| GltfError::invalid(at, "`buffer` out of range"))?;
    let mode = obj
        .get("mode")
        .and_then(Value::as_str)
        .and_then(MeshoptMode::from_name)
        .ok_or_else(|| GltfError::invalid(at, "`mode` must be ATTRIBUTES, TRIANGLES or INDICES"))?;
    let filter = match obj.get("filter") {
        None => MeshoptFilter::None,
        Some(f) => f.as_str().and_then(MeshoptFilter::from_name).ok_or_else(|| {
            GltfError::invalid(at, "`filter` must be NONE, OCTAHEDRAL, QUATERNION or EXPONENTIAL")
        })?,
    };
    Ok(MeshoptView {
        buffer,
        byte_offset: json_u64(obj, "byteOffset", at, false)?,
        byte_length: json_u64(obj, "byteLength", at, true)?,
        byte_stride: json_u64(obj, "byteStride", at, true)?,
        count: json_u64(obj, "count", at, true)?,
        mode,
        filter,
    })
}

fn is_fallback(ext: &Extensions, at: &str) -> Result<bool, GltfError> {
    let Some(v) = ext.get(EXT_MESHOPT_COMPRESSION) else {
        return Ok(false);
    };
    let at = format!("{at}.extensions.{EXT_MESHOPT_COMPRESSION}");
    let obj = v
        .as_object()
        .ok_or_else(|| GltfError::invalid(&at, "must be an object"))?;
    let mut fallback = false;
    for (k, v) in obj {
        match k.as_str() {
            "fallback" => {
                fallback = v
                    .as_bool()
                    .ok_or_else(|| GltfError::invalid(&at, "`fallback` must be a boolean"))?;
            }
            "extensions" | "extras" => {}
            _ => return Err(GltfError::invalid(&at, format!("unknown property `{k}`"))),
        }
    }
    Ok(fallback)
}

/// Checks the document and returns the data of every buffer view.
pub(crate) fn validate(
    doc: &Document,
    bin: Option<&[u8]>,
    limits: &Limits,
) -> Result<Vec<ViewData>, GltfError> {
    check_asset(doc)?;
    check_extension_lists(doc)?;
    for (i, img) in doc.images.iter().enumerate() {
        if img.uri_is_data || img.buffer_view.is_some() {
            return Err(GltfError::EmbeddedImage(i));
        }
    }
    check_declared_extensions(doc)?;
    let views = build_views(doc, bin, limits)?;
    let bin = bin.unwrap_or(&[]);
    for (i, acc) in doc.accessors.iter().enumerate() {
        check_accessor(doc, i, acc, limits)?;
        if acc.sparse.is_some() {
            // Reads and checks the sparse indices and values.
            accessor::read(doc, bin, &views, limits, i)?;
        }
    }
    check_meshes(doc, bin, &views, limits)?;
    check_nodes(doc)?;
    check_skins(doc)?;
    check_animations(doc)?;
    Ok(views)
}

fn check_asset(doc: &Document) -> Result<(), GltfError> {
    let v = parse_version(&doc.asset.version)
        .ok_or_else(|| GltfError::invalid("asset.version", "must be `major.minor`"))?;
    if v.0 != 2 {
        return Err(GltfError::invalid(
            "asset.version",
            format!("glTF {}; only 2.x is supported", doc.asset.version),
        ));
    }
    if let Some(min) = &doc.asset.min_version {
        let m = parse_version(min)
            .ok_or_else(|| GltfError::invalid("asset.minVersion", "must be `major.minor`"))?;
        if m != (2, 0) {
            return Err(GltfError::invalid(
                "asset.minVersion",
                format!("{min}; only 2.0 is supported"),
            ));
        }
    }
    Ok(())
}

fn check_extension_lists(doc: &Document) -> Result<(), GltfError> {
    for (list, name) in [
        (&doc.extensions_used, "extensionsUsed"),
        (&doc.extensions_required, "extensionsRequired"),
    ] {
        let mut seen = HashSet::new();
        for e in list {
            if !seen.insert(e.as_str()) {
                return Err(GltfError::invalid(name, format!("`{e}` listed twice")));
            }
        }
    }
    for e in &doc.extensions_required {
        if !SUPPORTED_EXTENSIONS.contains(&e.as_str()) {
            return Err(GltfError::UnsupportedExtension(e.clone()));
        }
        if !doc.extensions_used.contains(e) {
            return Err(GltfError::invalid(
                "extensionsRequired",
                format!("`{e}` is not also in extensionsUsed"),
            ));
        }
    }
    Ok(())
}

/// Every extension map of the document, with its JSON path.
pub(crate) fn extension_maps(doc: &Document) -> Vec<(&Extensions, String)> {
    let mut maps: Vec<(&Extensions, String)> = vec![(&doc.extensions, "extensions".to_owned())];
    for (i, s) in doc.scenes.iter().enumerate() {
        maps.push((&s.extensions, format!("scenes[{i}]")));
    }
    for (i, n) in doc.nodes.iter().enumerate() {
        maps.push((&n.extensions, format!("nodes[{i}]")));
    }
    for (i, m) in doc.meshes.iter().enumerate() {
        maps.push((&m.extensions, format!("meshes[{i}]")));
        for (j, p) in m.primitives.iter().enumerate() {
            maps.push((&p.extensions, format!("meshes[{i}].primitives[{j}]")));
        }
    }
    for (i, m) in doc.materials.iter().enumerate() {
        maps.push((&m.extensions, format!("materials[{i}]")));
    }
    for (i, s) in doc.skins.iter().enumerate() {
        maps.push((&s.extensions, format!("skins[{i}]")));
    }
    for (i, a) in doc.animations.iter().enumerate() {
        maps.push((&a.extensions, format!("animations[{i}]")));
        for (j, c) in a.channels.iter().enumerate() {
            maps.push((&c.extensions, format!("animations[{i}].channels[{j}]")));
            maps.push((
                &c.target.extensions,
                format!("animations[{i}].channels[{j}].target"),
            ));
        }
        for (j, s) in a.samplers.iter().enumerate() {
            maps.push((&s.extensions, format!("animations[{i}].samplers[{j}]")));
        }
    }
    for (i, a) in doc.accessors.iter().enumerate() {
        maps.push((&a.extensions, format!("accessors[{i}]")));
    }
    for (i, v) in doc.buffer_views.iter().enumerate() {
        maps.push((&v.extensions, format!("bufferViews[{i}]")));
    }
    for (i, b) in doc.buffers.iter().enumerate() {
        maps.push((&b.extensions, format!("buffers[{i}]")));
    }
    maps
}

/// Every extension present on an object must be declared in `extensionsUsed`.
fn check_declared_extensions(doc: &Document) -> Result<(), GltfError> {
    for (map, at) in extension_maps(doc) {
        for name in map.keys() {
            if !doc.extensions_used.contains(name) {
                return Err(GltfError::invalid(
                    at,
                    format!("extension `{name}` is used but not listed in extensionsUsed"),
                ));
            }
        }
    }
    Ok(())
}

/// Buffers and buffer views; decodes meshopt views.
fn build_views(doc: &Document, bin: Option<&[u8]>, limits: &Limits) -> Result<Vec<ViewData>, GltfError> {
    // Per buffer: Some(len) for real data (the BIN chunk), None for a meshopt fallback buffer.
    let mut buffers: Vec<Option<usize>> = Vec::with_capacity(doc.buffers.len());
    for (i, b) in doc.buffers.iter().enumerate() {
        let at = format!("buffers[{i}]");
        if b.uri.is_some() {
            return Err(GltfError::invalid(
                at,
                "external and data URIs are not allowed; a CS glb is self-contained",
            ));
        }
        if b.byte_length == 0 {
            return Err(GltfError::invalid(at, "byteLength must be at least 1"));
        }
        if is_fallback(&b.extensions, &at)? {
            if !doc
                .extensions_required
                .iter()
                .any(|e| e == EXT_MESHOPT_COMPRESSION)
            {
                return Err(GltfError::invalid(
                    at,
                    "a fallback buffer needs EXT_meshopt_compression in extensionsRequired",
                ));
            }
            buffers.push(None);
            continue;
        }
        if i != 0 {
            return Err(GltfError::invalid(at, "only buffer 0 may refer to the BIN chunk"));
        }
        let data =
            bin.ok_or_else(|| GltfError::invalid(&at, "refers to the BIN chunk, but there is none"))?;
        let len = data.len() as u64;
        if b.byte_length > len || len - b.byte_length > 3 {
            return Err(GltfError::invalid(
                at,
                format!(
                    "byteLength {} does not match the BIN chunk ({len} bytes)",
                    b.byte_length
                ),
            ));
        }
        buffers.push(Some(b.byte_length as usize));
    }

    let has_meshopt = doc.extensions_used.iter().any(|e| e == EXT_MESHOPT_COMPRESSION);
    let mut decoded_total = 0u64;
    let mut views = Vec::with_capacity(doc.buffer_views.len());
    for (i, v) in doc.buffer_views.iter().enumerate() {
        let at = format!("bufferViews[{i}]");
        let b = index(&at, "buffer", v.buffer, buffers.len())?;
        let buffer_len = doc.buffers.get(b).map_or(0, |b| b.byte_length);
        if v.byte_length == 0 {
            return Err(GltfError::invalid(&at, "byteLength must be at least 1"));
        }
        let end = v
            .byte_offset
            .checked_add(v.byte_length)
            .filter(|e| *e <= buffer_len)
            .ok_or_else(|| {
                GltfError::invalid(
                    &at,
                    format!("range runs past the end of buffer {b} ({buffer_len} bytes)"),
                )
            })?;
        if let Some(s) = v.byte_stride
            && (!(4..=252).contains(&s) || !s.is_multiple_of(4))
        {
            return Err(GltfError::invalid(
                &at,
                "byteStride must be a multiple of 4 from 4 to 252",
            ));
        }
        if let Some(t) = v.target
            && t != TARGET_ARRAY_BUFFER
            && t != TARGET_ELEMENT_ARRAY_BUFFER
        {
            return Err(GltfError::invalid(
                &at,
                format!("target {t} is not 34962 or 34963"),
            ));
        }
        match v.extensions.get(EXT_MESHOPT_COMPRESSION) {
            Some(ext) => {
                let eat = format!("{at}.extensions.{EXT_MESHOPT_COMPRESSION}");
                if !has_meshopt {
                    return Err(GltfError::invalid(
                        &eat,
                        "EXT_meshopt_compression is not in extensionsUsed",
                    ));
                }
                let m = parse_meshopt_view(ext, &eat)?;
                let src_buffer = index(&eat, "buffer", m.buffer, buffers.len())?;
                let src_len = buffers.get(src_buffer).copied().flatten().ok_or_else(|| {
                    GltfError::invalid(&eat, "the compressed data must be in the BIN chunk buffer")
                })?;
                let src_end = m
                    .byte_offset
                    .checked_add(m.byte_length)
                    .filter(|e| *e <= src_len as u64)
                    .ok_or_else(|| {
                        GltfError::invalid(&eat, "compressed range runs past the end of its buffer")
                    })?;
                let decoded = m.count.saturating_mul(m.byte_stride);
                if decoded != v.byte_length {
                    return Err(GltfError::invalid(
                        &eat,
                        format!(
                            "count × byteStride = {decoded} but the view's byteLength is {}",
                            v.byte_length
                        ),
                    ));
                }
                if m.mode == MeshoptMode::Attributes
                    && let Some(s) = v.byte_stride
                    && u64::from(s) != m.byte_stride
                {
                    return Err(GltfError::invalid(
                        &eat,
                        "byteStride differs from the view's byteStride",
                    ));
                }
                if m.mode != MeshoptMode::Attributes && v.byte_stride.is_some() {
                    return Err(GltfError::invalid(&at, "an index view must not have byteStride"));
                }
                decoded_total = decoded_total.saturating_add(decoded);
                if decoded_total > limits.max_decoded_bytes {
                    return Err(GltfError::Limit {
                        what: "decoded meshopt data",
                        value: decoded_total,
                        max: limits.max_decoded_bytes,
                    });
                }
                let src = bin
                    .and_then(|d| d.get(m.byte_offset as usize..src_end as usize))
                    .ok_or_else(|| GltfError::invalid(&eat, "compressed range out of the BIN chunk"))?;
                let count =
                    usize::try_from(m.count).map_err(|_| GltfError::invalid(&eat, "count too large"))?;
                let stride = usize::try_from(m.byte_stride)
                    .map_err(|_| GltfError::invalid(&eat, "byteStride too large"))?;
                let data = meshopt::decode(m.mode, m.filter, count, stride, src, limits.max_decoded_bytes)
                    .map_err(|error| GltfError::Meshopt { view: i, error })?;
                views.push(ViewData::Decoded(data));
            }
            None => {
                if buffers.get(b).copied().flatten().is_none() {
                    return Err(GltfError::invalid(
                        &at,
                        "refers to a fallback buffer but is not meshopt-compressed",
                    ));
                }
                views.push(ViewData::Bin(v.byte_offset as usize, end as usize));
            }
        }
    }
    Ok(views)
}

fn check_accessor(doc: &Document, i: usize, acc: &Accessor, limits: &Limits) -> Result<(), GltfError> {
    let at = format!("accessors[{i}]");
    let ct = acc.component_type;
    let comps = acc.element_type.components();
    if acc.count == 0 {
        return Err(GltfError::invalid(&at, "count must be at least 1"));
    }
    if acc.count > MAX_ACCESSOR_COUNT {
        return Err(GltfError::Limit {
            what: "accessor count",
            value: u64::from(acc.count),
            max: u64::from(MAX_ACCESSOR_COUNT),
        });
    }
    if acc.element_type.is_matrix() && ct != ComponentType::F32 {
        return Err(GltfError::invalid(&at, "matrix accessors must be FLOAT"));
    }
    if acc.normalized && matches!(ct, ComponentType::F32 | ComponentType::U32) {
        return Err(GltfError::invalid(
            &at,
            "normalized is only allowed for 8- and 16-bit integers",
        ));
    }
    for (b, name) in [(&acc.min, "min"), (&acc.max, "max")] {
        if let Some(b) = b
            && b.len() != comps
        {
            return Err(GltfError::invalid(
                &at,
                format!("{name} must have {comps} values"),
            ));
        }
    }
    let elem = (ct.size() * comps) as u64;
    let stored = u64::from(acc.count).saturating_mul(elem);
    if stored > limits.max_decoded_bytes {
        return Err(GltfError::Limit {
            what: "accessor data size",
            value: stored,
            max: limits.max_decoded_bytes,
        });
    }
    let size = ct.size() as u64;
    if !acc.byte_offset.is_multiple_of(size) {
        return Err(GltfError::invalid(
            &at,
            "byteOffset must be a multiple of the component size",
        ));
    }
    if let Some(v) = acc.buffer_view {
        let vi = index(&at, "bufferView", v, doc.buffer_views.len())?;
        let view = doc
            .buffer_views
            .get(vi)
            .ok_or_else(|| GltfError::invalid(&at, "bad bufferView"))?;
        if !(view.byte_offset + acc.byte_offset).is_multiple_of(size) {
            return Err(GltfError::invalid(
                &at,
                "data is not aligned to its component size",
            ));
        }
        let stride = match view.byte_stride {
            Some(s) => {
                let s = u64::from(s);
                if s < elem {
                    return Err(GltfError::invalid(
                        &at,
                        "its view's byteStride is smaller than one element",
                    ));
                }
                if !s.is_multiple_of(size) {
                    return Err(GltfError::invalid(
                        &at,
                        "its view's byteStride is not a multiple of the component size",
                    ));
                }
                s
            }
            None => elem,
        };
        let need = acc
            .byte_offset
            .saturating_add(stride.saturating_mul(u64::from(acc.count) - 1))
            .saturating_add(elem);
        if need > view.byte_length {
            return Err(GltfError::invalid(
                &at,
                format!("needs {need} bytes but bufferView {vi} has {}", view.byte_length),
            ));
        }
    } else if acc.byte_offset != 0 {
        return Err(GltfError::invalid(&at, "byteOffset without a bufferView"));
    }
    if let Some(sp) = &acc.sparse {
        let sat = format!("{at}.sparse");
        if sp.count == 0 || sp.count > acc.count {
            return Err(GltfError::invalid(
                &sat,
                "count must be 1 to the accessor's count",
            ));
        }
        if !matches!(
            sp.indices.component_type,
            ComponentType::U8 | ComponentType::U16 | ComponentType::U32
        ) {
            return Err(GltfError::invalid(
                &sat,
                "indices.componentType must be an unsigned integer type",
            ));
        }
        for (view, offset, elem, what) in [
            (
                sp.indices.buffer_view,
                sp.indices.byte_offset,
                sp.indices.component_type.size() as u64,
                "indices",
            ),
            (sp.values.buffer_view, sp.values.byte_offset, elem, "values"),
        ] {
            let vi = index(&sat, &format!("{what}.bufferView"), view, doc.buffer_views.len())?;
            let bv = doc
                .buffer_views
                .get(vi)
                .ok_or_else(|| GltfError::invalid(&sat, "bad bufferView"))?;
            if bv.byte_stride.is_some() {
                return Err(GltfError::invalid(
                    &sat,
                    format!("{what}.bufferView must not have byteStride"),
                ));
            }
            let need = offset.saturating_add(elem.saturating_mul(u64::from(sp.count)));
            if need > bv.byte_length {
                return Err(GltfError::invalid(
                    &sat,
                    format!("{what} run past the end of their buffer view"),
                ));
            }
        }
    }
    Ok(())
}

fn check_meshes(doc: &Document, bin: &[u8], views: &[ViewData], limits: &Limits) -> Result<(), GltfError> {
    let quantization = doc.extensions_required.iter().any(|e| e == KHR_MESH_QUANTIZATION);
    let total: usize = doc.meshes.iter().map(|m| m.primitives.len()).sum();
    if total > MAX_PRIMITIVES {
        return Err(GltfError::Limit {
            what: "primitive count",
            value: total as u64,
            max: MAX_PRIMITIVES as u64,
        });
    }
    for (mi, mesh) in doc.meshes.iter().enumerate() {
        if mesh.primitives.is_empty() {
            return Err(GltfError::invalid(
                format!("meshes[{mi}]"),
                "needs at least one primitive",
            ));
        }
        for (pi, p) in mesh.primitives.iter().enumerate() {
            let at = format!("meshes[{mi}].primitives[{pi}]");
            if p.mode.is_some_and(|m| m != MODE_TRIANGLES) {
                return Err(GltfError::invalid(
                    &at,
                    "only triangle lists (mode 4) are supported (MESH-001)",
                ));
            }
            if p.has_targets {
                return Err(GltfError::invalid(&at, "morph targets are not supported"));
            }
            if p.attributes.is_empty() {
                return Err(GltfError::invalid(&at, "needs at least one attribute"));
            }
            let mut count = None;
            for (sem, &a) in &p.attributes {
                let aat = format!("{at}.attributes.{sem}");
                let ai = index(&aat, "accessor", a, doc.accessors.len())?;
                let acc = doc
                    .accessors
                    .get(ai)
                    .ok_or_else(|| GltfError::invalid(&aat, "bad accessor"))?;
                let fmt = attribute_format(sem, acc.component_type, acc.element_type, acc.normalized)
                    .map_err(|r| GltfError::invalid(&aat, r))?;
                if fmt == AttrFormat::Quantized && !quantization {
                    return Err(GltfError::invalid(
                        &aat,
                        format!(
                            "{} storage needs KHR_mesh_quantization in extensionsRequired",
                            acc.component_type.name()
                        ),
                    ));
                }
                if let Some(v) = acc.buffer_view {
                    let stride = doc
                        .buffer_views
                        .get(v as usize)
                        .and_then(|bv| bv.byte_stride)
                        .map_or(
                            (acc.component_type.size() * acc.element_type.components()) as u64,
                            u64::from,
                        );
                    if !acc.byte_offset.is_multiple_of(4) || !stride.is_multiple_of(4) {
                        return Err(GltfError::invalid(
                            &aat,
                            "vertex attribute elements must be aligned to 4 bytes (set the view's byteStride)",
                        ));
                    }
                }
                if sem == "POSITION" && (acc.min.is_none() || acc.max.is_none()) {
                    return Err(GltfError::invalid(&aat, "POSITION needs min and max"));
                }
                match count {
                    None => count = Some(acc.count),
                    Some(c) if c != acc.count => {
                        return Err(GltfError::invalid(&at, "attributes have different counts"));
                    }
                    Some(_) => {}
                }
            }
            let vertices = count.unwrap_or(0);
            if let Some(m) = p.material {
                index(&at, "material", m, doc.materials.len())?;
            }
            match p.indices {
                Some(ia) => {
                    let iat = format!("{at}.indices");
                    let ii = index(&iat, "accessor", ia, doc.accessors.len())?;
                    let acc = doc
                        .accessors
                        .get(ii)
                        .ok_or_else(|| GltfError::invalid(&iat, "bad accessor"))?;
                    if acc.element_type != ElementType::Scalar
                        || !matches!(acc.component_type, ComponentType::U16 | ComponentType::U32)
                        || acc.normalized
                    {
                        return Err(GltfError::invalid(
                            &iat,
                            "indices must be SCALAR UNSIGNED_SHORT or UNSIGNED_INT (MESH-007)",
                        ));
                    }
                    if let Some(v) = acc.buffer_view
                        && doc
                            .buffer_views
                            .get(v as usize)
                            .is_some_and(|bv| bv.byte_stride.is_some())
                    {
                        return Err(GltfError::invalid(&iat, "an index view must not have byteStride"));
                    }
                    if !acc.count.is_multiple_of(3) {
                        return Err(GltfError::invalid(
                            &iat,
                            "a triangle list needs a multiple of 3 indices",
                        ));
                    }
                    let values = accessor::read(doc, bin, views, limits, ii)?
                        .to_u32()
                        .unwrap_or_default();
                    if let Some(bad) = values.iter().find(|v| **v >= vertices) {
                        return Err(GltfError::invalid(
                            &iat,
                            format!("index {bad} is not below the vertex count {vertices}"),
                        ));
                    }
                }
                None => {
                    if !vertices.is_multiple_of(3) {
                        return Err(GltfError::invalid(
                            &at,
                            "a non-indexed triangle list needs a multiple of 3 vertices",
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

fn check_nodes(doc: &Document) -> Result<(), GltfError> {
    let n = doc.nodes.len();
    let mut parent: Vec<Option<usize>> = vec![None; n];
    for (i, node) in doc.nodes.iter().enumerate() {
        let at = format!("nodes[{i}]");
        if node.matrix.is_some()
            && (node.translation.is_some() || node.rotation.is_some() || node.scale.is_some())
        {
            return Err(GltfError::invalid(
                &at,
                "matrix and translation/rotation/scale are exclusive",
            ));
        }
        if let Some(m) = &node.matrix {
            finite(&at, "matrix", m)?;
        }
        if let Some(t) = &node.translation {
            finite(&at, "translation", t)?;
        }
        if let Some(r) = &node.rotation {
            finite(&at, "rotation", r)?;
        }
        if let Some(s) = &node.scale {
            finite(&at, "scale", s)?;
        }
        if let Some(m) = node.mesh {
            index(&at, "mesh", m, doc.meshes.len())?;
        }
        if let Some(s) = node.skin {
            index(&at, "skin", s, doc.skins.len())?;
            if node.mesh.is_none() {
                return Err(GltfError::invalid(&at, "a node with a skin needs a mesh"));
            }
        }
        for &c in &node.children {
            let c = index(&at, "child", c, n)?;
            if c == i {
                return Err(GltfError::invalid(&at, "is its own child"));
            }
            let slot = parent
                .get_mut(c)
                .ok_or_else(|| GltfError::invalid(&at, "bad child"))?;
            if slot.is_some() {
                return Err(GltfError::invalid(
                    &at,
                    format!("node {c} has more than one parent"),
                ));
            }
            *slot = Some(i);
        }
    }
    // Every node must be reachable from a root; with at most one parent each, the rest lie on cycles.
    let mut reached = vec![false; n];
    let mut stack: Vec<usize> = (0..n)
        .filter(|i| parent.get(*i).is_some_and(Option::is_none))
        .collect();
    while let Some(i) = stack.pop() {
        if let Some(r) = reached.get_mut(i) {
            *r = true;
        }
        if let Some(node) = doc.nodes.get(i) {
            stack.extend(node.children.iter().map(|c| *c as usize));
        }
    }
    if let Some(i) = reached.iter().position(|r| !r) {
        return Err(GltfError::invalid(
            format!("nodes[{i}]"),
            "is part of a cycle in the node hierarchy",
        ));
    }
    for (si, scene) in doc.scenes.iter().enumerate() {
        let at = format!("scenes[{si}]");
        let mut seen = HashSet::new();
        for &r in &scene.nodes {
            let r = index(&at, "node", r, n)?;
            if parent.get(r).is_some_and(Option::is_some) {
                return Err(GltfError::invalid(&at, format!("node {r} is not a root node")));
            }
            if !seen.insert(r) {
                return Err(GltfError::invalid(&at, format!("node {r} listed twice")));
            }
        }
    }
    if let Some(s) = doc.scene {
        index("scene", "scene", s, doc.scenes.len())?;
    }
    Ok(())
}

fn check_skins(doc: &Document) -> Result<(), GltfError> {
    for (i, skin) in doc.skins.iter().enumerate() {
        let at = format!("skins[{i}]");
        if skin.joints.is_empty() {
            return Err(GltfError::invalid(&at, "needs at least one joint"));
        }
        let mut seen = HashSet::new();
        for &j in &skin.joints {
            let j = index(&at, "joint", j, doc.nodes.len())?;
            if !seen.insert(j) {
                return Err(GltfError::invalid(&at, format!("joint node {j} listed twice")));
            }
        }
        if let Some(s) = skin.skeleton {
            index(&at, "skeleton", s, doc.nodes.len())?;
        }
        if let Some(m) = skin.inverse_bind_matrices {
            let mi = index(&at, "inverseBindMatrices", m, doc.accessors.len())?;
            let acc = doc
                .accessors
                .get(mi)
                .ok_or_else(|| GltfError::invalid(&at, "bad accessor"))?;
            if acc.element_type != ElementType::Mat4 || acc.component_type != ComponentType::F32 {
                return Err(GltfError::invalid(&at, "inverseBindMatrices must be MAT4 FLOAT"));
            }
            if (acc.count as usize) < skin.joints.len() {
                return Err(GltfError::invalid(&at, "fewer inverse bind matrices than joints"));
            }
        }
    }
    Ok(())
}

fn check_animations(doc: &Document) -> Result<(), GltfError> {
    for (ai, anim) in doc.animations.iter().enumerate() {
        let at = format!("animations[{ai}]");
        if anim.channels.is_empty() || anim.samplers.is_empty() {
            return Err(GltfError::invalid(
                &at,
                "needs at least one channel and one sampler",
            ));
        }
        for (si, s) in anim.samplers.iter().enumerate() {
            let sat = format!("{at}.samplers[{si}]");
            let ii = index(&sat, "input", s.input, doc.accessors.len())?;
            let input = doc
                .accessors
                .get(ii)
                .ok_or_else(|| GltfError::invalid(&sat, "bad input"))?;
            if input.element_type != ElementType::Scalar || input.component_type != ComponentType::F32 {
                return Err(GltfError::invalid(&sat, "input must be SCALAR FLOAT"));
            }
            if input.min.is_none() || input.max.is_none() {
                return Err(GltfError::invalid(&sat, "input needs min and max"));
            }
            let oi = index(&sat, "output", s.output, doc.accessors.len())?;
            let output = doc
                .accessors
                .get(oi)
                .ok_or_else(|| GltfError::invalid(&sat, "bad output"))?;
            let per_key: u64 = if s.interpolation == Interpolation::CubicSpline {
                3
            } else {
                1
            };
            if u64::from(output.count) != u64::from(input.count) * per_key {
                return Err(GltfError::invalid(
                    &sat,
                    "output count does not match the input count",
                ));
            }
        }
        let mut seen = HashSet::new();
        for (ci, c) in anim.channels.iter().enumerate() {
            let cat = format!("{at}.channels[{ci}]");
            let si = index(&cat, "sampler", c.sampler, anim.samplers.len())?;
            let node = c
                .target
                .node
                .ok_or_else(|| GltfError::invalid(&cat, "target.node is required"))?;
            let node = index(&cat, "target.node", node, doc.nodes.len())?;
            if !seen.insert((node, c.target.path)) {
                return Err(GltfError::invalid(
                    &cat,
                    "another channel already targets this node and path",
                ));
            }
            let s = anim
                .samplers
                .get(si)
                .ok_or_else(|| GltfError::invalid(&cat, "bad sampler"))?;
            let out = doc
                .accessors
                .get(s.output as usize)
                .ok_or_else(|| GltfError::invalid(&cat, "bad output"))?;
            let ok = match c.target.path {
                TargetPath::Translation | TargetPath::Scale => {
                    out.element_type == ElementType::Vec3 && out.component_type == ComponentType::F32
                }
                TargetPath::Rotation => {
                    out.element_type == ElementType::Vec4
                        && match out.component_type {
                            ComponentType::F32 => true,
                            ComponentType::I8
                            | ComponentType::U8
                            | ComponentType::I16
                            | ComponentType::U16 => out.normalized,
                            ComponentType::U32 => false,
                        }
                }
                TargetPath::Weights => {
                    return Err(GltfError::invalid(
                        &cat,
                        "morph weight animation is not supported",
                    ));
                }
            };
            if !ok {
                return Err(GltfError::invalid(
                    &cat,
                    "output type does not suit the path (VEC3 FLOAT, or VEC4 FLOAT/normalized for rotation)",
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attribute_rules() {
        use ComponentType as C;
        use ElementType as E;
        assert_eq!(
            attribute_format("POSITION", C::F32, E::Vec3, false),
            Ok(AttrFormat::Core)
        );
        assert_eq!(
            attribute_format("POSITION", C::I16, E::Vec3, true),
            Ok(AttrFormat::Quantized)
        );
        assert!(attribute_format("POSITION", C::U32, E::Vec3, false).is_err());
        assert!(attribute_format("POSITION", C::F32, E::Vec4, false).is_err());
        assert_eq!(
            attribute_format("NORMAL", C::I8, E::Vec3, true),
            Ok(AttrFormat::Quantized)
        );
        assert!(attribute_format("NORMAL", C::I8, E::Vec3, false).is_err());
        assert_eq!(
            attribute_format("TEXCOORD_0", C::U16, E::Vec2, true),
            Ok(AttrFormat::Core)
        );
        assert_eq!(
            attribute_format("TEXCOORD_1", C::U16, E::Vec2, false),
            Ok(AttrFormat::Quantized)
        );
        assert!(attribute_format("TEXCOORD_01", C::F32, E::Vec2, false).is_err());
        assert_eq!(
            attribute_format("COLOR_0", C::U8, E::Vec4, true),
            Ok(AttrFormat::Core)
        );
        assert!(attribute_format("COLOR_0", C::I8, E::Vec4, true).is_err());
        assert_eq!(
            attribute_format("JOINTS_0", C::U16, E::Vec4, false),
            Ok(AttrFormat::Core)
        );
        assert!(attribute_format("JOINTS_0", C::F32, E::Vec4, false).is_err());
        assert_eq!(
            attribute_format("WEIGHTS_3", C::U8, E::Vec4, true),
            Ok(AttrFormat::Core)
        );
        assert_eq!(
            attribute_format("_CS_NORMAL_SCALE", C::F32, E::Scalar, false),
            Ok(AttrFormat::Core)
        );
        assert!(attribute_format("FOO", C::F32, E::Scalar, false).is_err());
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("2.0"), Some((2, 0)));
        assert_eq!(parse_version("2.1"), Some((2, 1)));
        assert_eq!(parse_version("2"), None);
        assert_eq!(parse_version("2.x"), None);
    }
}
