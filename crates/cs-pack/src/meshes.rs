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

#[cfg(test)]
mod tests {
    //! MESH-004 in process: GLB packing without the cs-pack binary (`tests/cli/meshes.rs` runs the same
    //! rules through the CLI).

    use cs_formats::{
        gltf::{
            Animation, AnimationSampler, CS_MATERIAL, Channel, ComponentType, ElementType, Material, Mesh,
            Node, Primitive, Scene, json::Value,
        },
        mesh::CS_NORMAL_SCALE,
    };

    use super::*;

    const ON: Settings = Settings {
        quantize: true,
        compress: true,
    };

    fn vertex(writer: &mut GlbBuilder, values: Vec<f32>, ty: ElementType) -> u32 {
        writer
            .add_accessor(AccessorSpec::new(AccessorData::F32(values), ty).vertex())
            .unwrap()
    }

    /// A 5 x 5 vertex sheet `extent` wide, offset from the origin, with in-range and out-of-range UVs.
    fn geometry(writer: &mut GlbBuilder, extent: f32) -> u32 {
        let side = 5u16;
        let uv: Vec<[f32; 2]> = (0..side)
            .flat_map(|y| (0..side).map(move |x| [f32::from(x) / 4.0, f32::from(y) / 4.0]))
            .collect();
        let positions = uv
            .iter()
            .flat_map(|&[x, y]| {
                [
                    (x - 0.47) * extent,
                    (y - 0.2) * extent,
                    (x * y - 0.24) * extent * 0.05,
                ]
            })
            .collect();
        let position = writer
            .add_accessor(
                AccessorSpec::new(AccessorData::F32(positions), ElementType::Vec3)
                    .vertex()
                    .bounds(),
            )
            .unwrap();
        let normals = uv
            .iter()
            .flat_map(|&[x, _]| [x * 0.3, -0.3, (0.91 - x * x * 0.09).sqrt()])
            .collect();
        let normals = vertex(writer, normals, ElementType::Vec3);
        let uv0 = vertex(writer, uv.as_flattened().to_vec(), ElementType::Vec2);
        let uv1 = vertex(
            writer,
            uv.iter().flat_map(|&[x, y]| [x + 1.0, y - 1.0]).collect(),
            ElementType::Vec2,
        );
        let scales = vertex(writer, vec![0.57; uv.len()], ElementType::Scalar);
        let indices: Vec<u16> = (0..side - 1)
            .flat_map(|y| {
                (0..side - 1).flat_map(move |x| {
                    let n = y * side + x;
                    [n, n + 1, n + side, n + 1, n + side + 1, n + side]
                })
            })
            .collect();
        let indices = writer
            .add_accessor(AccessorSpec::new(AccessorData::U16(indices), ElementType::Scalar).index())
            .unwrap();
        let mut primitive = Primitive::default();
        primitive.attributes.extend([
            ("POSITION".into(), position),
            ("NORMAL".into(), normals),
            ("TEXCOORD_0".into(), uv0),
            ("TEXCOORD_1".into(), uv1),
            (CS_NORMAL_SCALE.into(), scales),
        ]);
        primitive.indices = Some(indices);
        primitive.material = Some(0);
        let doc = writer.document_mut();
        if doc.materials.is_empty() {
            let mut material = Material::default();
            material
                .extensions
                .insert(CS_MATERIAL.into(), Value::Object(Default::default()));
            doc.materials.push(material);
        }
        let mut mesh = Mesh::default();
        mesh.primitives.push(primitive);
        doc.meshes.push(mesh);
        position
    }

    fn finish(mut writer: GlbBuilder, nodes: Vec<Node>) -> Vec<u8> {
        let doc = writer.document_mut();
        doc.nodes = nodes;
        let mut scene = Scene::default();
        scene.nodes = vec![0];
        doc.scenes.push(scene);
        doc.scene = Some(0);
        writer.finish().unwrap()
    }

    fn mesh_node(mesh: u32) -> Node {
        let mut node = Node::default();
        node.mesh = Some(mesh);
        node
    }

    fn model(extent: f32) -> Vec<u8> {
        let mut writer = GlbBuilder::new();
        geometry(&mut writer, extent);
        finish(writer, vec![mesh_node(0)])
    }

    fn pack(bytes: &[u8], settings: Settings) -> Result<Vec<u8>> {
        build(
            bytes.to_vec(),
            &"models/sample.glb".parse().unwrap(),
            AssetKind::Mesh,
            settings,
            1 << 20,
            &Progress::default(),
        )
    }

    fn component(gltf: &Gltf, semantic: &str) -> ComponentType {
        let index = gltf.document().meshes[0].primitives[0].attributes[semantic];
        gltf.document().accessors[index as usize].component_type
    }

    fn has_meshopt(gltf: &Gltf) -> bool {
        gltf.document()
            .extensions_used
            .iter()
            .any(|e| e == EXT_MESHOPT_COMPRESSION)
    }

    /// Every packed vertex, placed by `node`, lies within the 0.5 mm tolerance of its source vertex.
    fn assert_same_positions(source: &Gltf, packed: &Gltf, node: usize) {
        let accessor = packed.document().meshes[0].primitives[0].attributes["POSITION"] as usize;
        let node = &packed.document().nodes[node];
        let [translation, scale] = [
            node.translation.unwrap_or_default(),
            node.scale.unwrap_or([1.0; 3]),
        ];
        let before = source.read_vec::<3>(0).unwrap();
        let after = packed.read_vec::<3>(accessor).unwrap();
        assert_eq!(before.len(), after.len());
        for (before, after) in before.into_iter().zip(after) {
            let distance: f32 = (0..3)
                .map(|i| (after[i] * scale[i] + translation[i] - before[i]).powi(2))
                .sum::<f32>()
                .sqrt();
            assert!(distance <= 0.0005, "{before:?} vs {after:?}");
        }
    }

    // MESH-004: positions move onto a unorm16 grid whose offset and extent go into the node; unit normals become
    // snorm8, UVs in 0..=1 unorm16, and other attributes keep f32. Compression wraps the result in meshopt.
    #[test]
    fn t_mesh_004_quantises_a_static_mesh_onto_an_offset_grid() {
        let source = model(3.0);
        let original = Gltf::from_slice(&source).unwrap();
        for compress in [true, false] {
            let packed = pack(
                &source,
                Settings {
                    quantize: true,
                    compress,
                },
            )
            .unwrap();
            let packed = Gltf::from_slice(&packed).unwrap();
            assert_eq!(has_meshopt(&packed), compress);
            assert_eq!(component(&packed, "POSITION"), ComponentType::U16);
            assert_eq!(component(&packed, "NORMAL"), ComponentType::I8);
            assert_eq!(component(&packed, "TEXCOORD_0"), ComponentType::U16);
            assert_eq!(component(&packed, "TEXCOORD_1"), ComponentType::F32);
            assert_eq!(component(&packed, CS_NORMAL_SCALE), ComponentType::F32);
            let node = &packed.document().nodes[0];
            assert_eq!(
                node.translation,
                Some([-0.47 * 3.0, -0.2 * 3.0, -0.24 * 3.0 * 0.05])
            );
            assert_eq!(node.scale, Some([3.0; 3]));
            assert_eq!(packed.document().nodes.len(), 1);
            assert_same_positions(&original, &packed, 0);
            let primitive = &packed.document().meshes[0].primitives[0];
            assert_eq!(
                packed.read_u32(primitive.indices.unwrap() as usize).unwrap(),
                original.read_u32(5).unwrap()
            );
            let normals = packed.read_f32(primitive.attributes["NORMAL"] as usize).unwrap();
            for (before, after) in original.read_f32(1).unwrap().into_iter().zip(normals) {
                assert!((before - after).abs() <= 1.0 / 127.0, "{before} vs {after}");
            }
        }
        // Compression alone keeps f32 data; with neither step the source bytes pass through unchanged.
        let packed = Gltf::from_slice(
            &pack(
                &source,
                Settings {
                    quantize: false,
                    compress: true,
                },
            )
            .unwrap(),
        )
        .unwrap();
        assert!(has_meshopt(&packed));
        assert_eq!(component(&packed, "POSITION"), ComponentType::F32);
        assert_eq!(
            packed.read_vec::<3>(0).unwrap(),
            original.read_vec::<3>(0).unwrap()
        );
        assert_eq!(
            pack(
                &source,
                Settings {
                    quantize: false,
                    compress: false
                }
            )
            .unwrap(),
            source
        );
        // A packed file over the configured asset size is refused.
        let error = build(
            source.clone(),
            &"models/sample.glb".parse().unwrap(),
            AssetKind::Mesh,
            ON,
            64,
            &Progress::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("exceeding the configured limit of 64 bytes"),
            "{error}"
        );
    }

    // MESH-004: a node with children or animation keeps its authored transform; the mesh moves to a new leaf
    // child that carries the grid transform. Meshes too large for the tolerance, or sharing positions, keep f32.
    #[test]
    fn t_mesh_004_quantisation_keeps_authored_nodes_and_unsafe_positions() {
        let mut writer = GlbBuilder::new();
        geometry(&mut writer, 3.0);
        let times = writer
            .add_accessor(AccessorSpec::new(AccessorData::F32(vec![0.0, 1.0]), ElementType::Scalar).bounds())
            .unwrap();
        let moves = vertex(&mut writer, vec![0.0, 0.0, 0.0, 1.0, 0.0, 1.0], ElementType::Vec3);
        let mut sampler = AnimationSampler::default();
        sampler.input = times;
        sampler.output = moves;
        let mut channel = Channel::default();
        channel.target.node = Some(0);
        let mut animation = Animation::default();
        animation.samplers.push(sampler);
        animation.channels.push(channel);
        writer.document_mut().animations.push(animation);
        let source = finish(writer, vec![mesh_node(0)]);
        let original = Gltf::from_slice(&source).unwrap();
        let packed = Gltf::from_slice(&pack(&source, ON).unwrap()).unwrap();
        let nodes = &packed.document().nodes;
        assert_eq!(nodes.len(), 2);
        assert_eq!((nodes[0].mesh, nodes[0].children.as_slice()), (None, &[1][..]));
        assert_eq!(nodes[0].translation, None);
        assert_eq!(nodes[1].mesh, Some(0));
        assert_eq!(nodes[1].scale, Some([3.0; 3]));
        assert_eq!(packed.document().animations, original.document().animations);
        assert_same_positions(&original, &packed, 1);

        // 1 km does not fit the 0.5 mm grid: positions stay f32 and so does the node, but normals still pack.
        let large = model(1000.0);
        let packed = Gltf::from_slice(&pack(&large, ON).unwrap()).unwrap();
        assert_eq!(component(&packed, "POSITION"), ComponentType::F32);
        assert_eq!(component(&packed, "NORMAL"), ComponentType::I8);
        assert_eq!(packed.document().nodes[0].scale, None);
        assert_eq!(
            packed.read_vec::<3>(0).unwrap(),
            Gltf::from_slice(&large).unwrap().read_vec::<3>(0).unwrap()
        );

        // Two meshes reading one position accessor keep it f32 and both nodes unscaled.
        let mut writer = GlbBuilder::new();
        let position = geometry(&mut writer, 3.0);
        geometry(&mut writer, 3.0);
        writer.document_mut().meshes[1].primitives[0]
            .attributes
            .insert("POSITION".into(), position);
        let mut root = mesh_node(0);
        root.children.push(1);
        let shared = finish(writer, vec![root, mesh_node(1)]);
        let packed = Gltf::from_slice(&pack(&shared, ON).unwrap()).unwrap();
        assert_eq!(component(&packed, "POSITION"), ComponentType::F32);
        assert!(packed.document().nodes.iter().all(|node| node.scale.is_none()));
    }

    // MESH-004: [meshes] rules match source paths, the last declared matching rule wins, and an invalid glob
    // or a kind without a GLB validator is refused.
    #[test]
    fn t_mesh_004_rules_pick_the_last_declared_match() {
        let table: RuleTable = toml::from_str(
            "\"zz/**\" = { compress = false }\n\"**\" = { quantize = false }\n\"models/*.glb\" = { compress = false }\n",
        )
        .unwrap();
        let rules = Rules::new(table).unwrap();
        let settings = |path: &str| {
            let settings = rules.for_source(&path.parse().unwrap());
            (settings.quantize, settings.compress)
        };
        assert_eq!(settings("models/a.glb"), (true, false));
        assert_eq!(settings("models/deep/a.glb"), (false, true));
        assert_eq!(settings("zz/a.glb"), (false, true));
        assert_eq!(settings("other.glb"), (false, true));
        let default = Rules::new(BTreeMap::new())
            .unwrap()
            .for_source(&"a.glb".parse().unwrap());
        assert!(default.quantize && default.compress);
        let invalid: RuleTable = toml::from_str("\"models/[\" = {}\n").unwrap();
        let error = Rules::new(invalid).err().unwrap().to_string();
        assert!(error.contains("[meshes] glob \"models/[\""), "{error}");
        assert!(toml::from_str::<RuleTable>("\"a\" = { quantise = false }\n").is_err());

        let error = build(
            model(1.0),
            &"textures/a.glb".parse().unwrap(),
            AssetKind::Texture,
            ON,
            1 << 20,
            &Progress::default(),
        )
        .unwrap_err()
        .to_string();
        assert_eq!(error, "no GLB validator for kind texture");
    }
}
