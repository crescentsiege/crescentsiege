use std::{borrow::Cow, collections::BTreeMap};

use cs_formats::{
    character::{Skeleton, Timeline, part},
    gltf::{
        Accessor, AccessorData, AccessorSpec, BufferView, CS_SHAPE, Document, EXT_MESHOPT_COMPRESSION,
        GlbBuilder, Gltf,
        meshopt::{MeshoptFilter, MeshoptMode},
        write_glb,
    },
    mesh::MeshAsset,
    shape::ShapeAsset,
};
use cs_pack_core::{AssetId, AssetKind};
use globset::{GlobBuilder, GlobMatcher};
use serde::Deserialize;

use crate::{
    files::{Context, Result},
    progress::Progress,
};

mod quantize;

#[derive(Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Settings {
    quantize: bool,
    compress: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            quantize: true,
            compress: true,
        }
    }
}

pub(crate) type RuleTable = BTreeMap<String, toml::Spanned<Settings>>;

pub(crate) struct Rules(Vec<(GlobMatcher, Settings)>);

impl Rules {
    pub(crate) fn new(entries: RuleTable) -> Result<Self> {
        let mut entries: Vec<_> = entries.into_iter().collect();
        entries.sort_by_key(|(_, settings)| settings.span().start);
        let mut rules = Vec::with_capacity(entries.len());
        for (pattern, settings) in entries {
            let glob = GlobBuilder::new(&pattern)
                .literal_separator(true)
                .build()
                .context(format_args!("[meshes] glob {pattern:?}"))?;
            rules.push((glob.compile_matcher(), settings.into_inner()));
        }
        Ok(Self(rules))
    }

    pub(crate) fn for_source(&self, source: &AssetId) -> Settings {
        self.0
            .iter()
            .rev()
            .find(|(glob, _)| glob.is_match(source.as_str()))
            .map_or_else(Settings::default, |(_, settings)| *settings)
    }
}

pub(crate) fn build(
    bytes: Vec<u8>,
    source: &AssetId,
    kind: AssetKind,
    settings: Settings,
    max_size: u64,
    progress: &Progress,
) -> Result<Vec<u8>> {
    let validated = validate(&bytes, kind)?;
    let gltf = validated.gltf();
    let has_meshopt = gltf
        .document()
        .extensions_used
        .iter()
        .any(|e| e == EXT_MESHOPT_COMPRESSION);
    if !settings.quantize && !settings.compress && !has_meshopt {
        return Ok(bytes);
    }

    let mut output = Output {
        doc: gltf.document().clone(),
        builder: GlbBuilder::new(),
        replaced: vec![false; gltf.document().accessors.len()],
        compress: settings.compress,
        decoded: 0,
        max_decoded: gltf.limits().max_decoded_bytes,
    };
    if settings.quantize && matches!(kind, AssetKind::Mesh | AssetKind::Part) {
        quantize::apply(gltf, &mut output, source, kind, progress)?;
    }
    if (!settings.compress || gltf.document().buffer_views.is_empty())
        && !has_meshopt
        && output.replaced.iter().all(|replaced| !replaced)
    {
        return Ok(bytes);
    }

    output.copy_views(gltf)?;
    for list in [
        &mut output.doc.extensions_used,
        &mut output.doc.extensions_required,
    ] {
        list.retain(|e| e != EXT_MESHOPT_COMPRESSION);
    }
    output.doc.buffer_views = std::mem::take(&mut output.builder.document_mut().buffer_views);
    *output.builder.document_mut() = output.doc;
    let (doc, bin) = output.builder.into_parts();
    drop(validated);
    drop(bytes);
    let packed = write_glb(&doc, &bin)?;
    if packed.len() as u64 > max_size {
        return Err(format!(
            "packed GLB is {} bytes, exceeding the configured limit of {max_size} bytes",
            packed.len()
        )
        .into());
    }
    if kind == AssetKind::Part {
        part::validate(&packed)?;
    } else {
        validate(&packed, kind)?;
    }
    Ok(packed)
}

enum Validated {
    Mesh(MeshAsset),
    Shape(Box<ShapeAsset>),
    Gltf(Gltf),
}

impl Validated {
    fn gltf(&self) -> &Gltf {
        match self {
            Self::Mesh(mesh) => mesh.gltf(),
            Self::Shape(shape) => shape.mesh_asset().gltf(),
            Self::Gltf(gltf) => gltf,
        }
    }
}

fn validate(bytes: &[u8], kind: AssetKind) -> Result<Validated> {
    if kind == AssetKind::Part {
        // The part validator owns its glTF parse. Release it before decoding for packing.
        part::validate(bytes)?;
    }
    let gltf = Gltf::from_slice(bytes)?;
    match kind {
        AssetKind::Mesh => {
            // A misplaced CS_shape marker still goes through the shape rules.
            if gltf
                .document()
                .nodes
                .iter()
                .any(|node| node.extensions.contains_key(CS_SHAPE))
            {
                Ok(Validated::Shape(Box::new(ShapeAsset::from_gltf(gltf)?)))
            } else {
                Ok(Validated::Mesh(MeshAsset::from_gltf(gltf)?))
            }
        }
        AssetKind::Skeleton => {
            Skeleton::from_gltf(&gltf)?;
            Ok(Validated::Gltf(gltf))
        }
        AssetKind::Animation => {
            Timeline::from_gltf(&gltf)?;
            Ok(Validated::Gltf(gltf))
        }
        AssetKind::Part => Ok(Validated::Gltf(gltf)),
        _ => Err(format!("no GLB validator for kind {kind}").into()),
    }
}

struct Output {
    doc: Document,
    builder: GlbBuilder,
    replaced: Vec<bool>,
    compress: bool,
    decoded: u64,
    max_decoded: u64,
}

impl Output {
    fn reserve(&mut self, bytes: u64) -> Result<()> {
        self.decoded = self.decoded.saturating_add(bytes);
        if self.decoded > self.max_decoded {
            return Err(format!(
                "repacked GLB data exceeds the {} byte decoded limit",
                self.max_decoded
            )
            .into());
        }
        Ok(())
    }

    fn replace_accessor(&mut self, index: usize, mut spec: AccessorSpec) -> Result<()> {
        let source = self.doc.accessors.get(index).ok_or("missing source accessor")?;
        let component_size = match spec.data {
            AccessorData::I8(_) => 1,
            _ => 2,
        };
        self.reserve(
            u64::from(source.count)
                * (component_size * spec.element_type.components()).next_multiple_of(4) as u64,
        )?;
        if self.compress {
            spec = spec.meshopt(MeshoptMode::Attributes, MeshoptFilter::None);
        }
        self.builder.add_accessor(spec)?;
        let mut accessor = self
            .builder
            .document_mut()
            .accessors
            .pop()
            .ok_or("missing packed accessor")?;
        let source = self
            .doc
            .accessors
            .get_mut(index)
            .ok_or("missing source accessor")?;
        accessor.name = source.name.take();
        accessor.extensions = std::mem::take(&mut source.extensions);
        *source = accessor;
        *self
            .replaced
            .get_mut(index)
            .ok_or("missing accessor replacement slot")? = true;
        Ok(())
    }

    fn copy_views(&mut self, source: &Gltf) -> Result<()> {
        let doc = source.document();
        let mut views: Vec<_> = doc.buffer_views.iter().map(ViewUse::new).collect();
        for (acc, replaced) in doc.accessors.iter().zip(&self.replaced) {
            for index in accessor_views(acc) {
                let view = views.get_mut(index as usize).ok_or("missing source view")?;
                view.referenced = true;
                view.keep |= !replaced;
            }
        }
        for primitive in doc.meshes.iter().flat_map(|mesh| &mesh.primitives) {
            if let Some(acc) = primitive.indices.and_then(|i| doc.accessors.get(i as usize))
                && let Some(view) = acc.buffer_view.and_then(|i| views.get_mut(i as usize))
            {
                let stride = acc.component_type.size();
                let complete = acc.byte_offset == 0 && u64::from(acc.count) * stride as u64 == view.length;
                view.index = match view.index {
                    None if complete => Some((MeshoptMode::Triangles, stride)),
                    Some((MeshoptMode::Triangles, old)) if complete && stride == old => view.index,
                    _ => Some((MeshoptMode::Indices, 2)),
                };
            }
        }

        let mut remap = vec![None; views.len()];
        for (i, ((view, usage), mapped)) in doc.buffer_views.iter().zip(views).zip(&mut remap).enumerate() {
            if !usage.keep && usage.referenced {
                continue;
            }
            let data = source.view_data(i).ok_or("missing decoded view bytes")?;
            let compression = self.compress.then(|| {
                view.byte_stride
                    .map(|s| (MeshoptMode::Attributes, s as usize))
                    .or(usage.index)
                    .unwrap_or((MeshoptMode::Attributes, 4))
            });
            let len = compression.map_or(data.len(), |(_, stride)| data.len().next_multiple_of(stride));
            self.reserve(len as u64)?;
            let data = if len == data.len() {
                Cow::Borrowed(data)
            } else {
                let mut padded = data.to_vec();
                padded.resize(len, 0);
                Cow::Owned(padded)
            };
            *mapped = Some(self.builder.add_buffer_view(view.clone(), &data, compression)?);
        }
        let remapped = |index: u32| {
            remap
                .get(index as usize)
                .copied()
                .flatten()
                .ok_or("missing repacked view")
        };
        for (acc, replaced) in self.doc.accessors.iter_mut().zip(&self.replaced) {
            if !replaced {
                acc.buffer_view = acc.buffer_view.map(remapped).transpose()?;
                if let Some(sparse) = &mut acc.sparse {
                    sparse.indices.buffer_view = remapped(sparse.indices.buffer_view)?;
                    sparse.values.buffer_view = remapped(sparse.values.buffer_view)?;
                }
            }
        }
        Ok(())
    }
}

struct ViewUse {
    length: u64,
    referenced: bool,
    keep: bool,
    index: Option<(MeshoptMode, usize)>,
}

impl ViewUse {
    fn new(view: &BufferView) -> Self {
        Self {
            length: view.byte_length,
            referenced: false,
            keep: view.extensions.keys().any(|e| e != EXT_MESHOPT_COMPRESSION),
            index: None,
        }
    }
}

fn accessor_views(acc: &Accessor) -> impl Iterator<Item = u32> {
    acc.buffer_view.into_iter().chain(
        acc.sparse
            .iter()
            .flat_map(|s| [s.indices.buffer_view, s.values.buffer_view]),
    )
}
