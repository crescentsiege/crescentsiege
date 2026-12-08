use std::collections::BTreeSet;

use cs_formats::gltf::{
    AccessorData, AccessorSpec, CS_PROGRESSIVE_MESH, CS_SHAPE, ComponentType, Document, Gltf, Node,
};
use cs_formats::mesh::NORMAL_TOLERANCE;
use cs_pack_core::{AssetId, AssetKind};

use super::Output;
use crate::{files::Result, progress::Progress};

const TOLERANCE: f64 = 0.0005;
const UNORM_MAX: f32 = u16::MAX as f32;
const SNORM_MAX: f32 = i16::MAX as f32;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    Unused,
    Position(usize),
    Direction,
    Uv,
    Keep,
}

fn accessor_uses(doc: &Document) -> Vec<Use> {
    let mut uses = vec![Use::Unused; doc.accessors.len()];
    let mut mark = |id: u32, usage| {
        if let Some(current) = uses.get_mut(id as usize)
            && *current != usage
        {
            *current = if *current == Use::Unused { usage } else { Use::Keep };
        }
    };

    for (mesh, geometry) in doc.meshes.iter().enumerate() {
        for primitive in &geometry.primitives {
            for (semantic, &accessor) in &primitive.attributes {
                let usage = match semantic.as_str() {
                    "POSITION" => Use::Position(mesh),
                    "NORMAL" | "TANGENT" => Use::Direction,
                    uv if uv.starts_with("TEXCOORD_") => Use::Uv,
                    _ => Use::Keep,
                };
                mark(accessor, usage);
            }
            if let Some(indices) = primitive.indices {
                mark(indices, Use::Keep);
            }
            if let Some(records) = primitive
                .extensions
                .get(CS_PROGRESSIVE_MESH)
                .and_then(|ext| ext.as_object())
            {
                for key in ["steps", "positions", "lod"] {
                    if let Some(id) = records
                        .get(key)
                        .and_then(|v| v.as_u64())
                        .and_then(|id| u32::try_from(id).ok())
                    {
                        mark(id, Use::Keep);
                    }
                }
            }
        }
    }
    for index in doc.skins.iter().filter_map(|skin| skin.inverse_bind_matrices) {
        mark(index, Use::Keep);
    }
    for sampler in doc.animations.iter().flat_map(|animation| &animation.samplers) {
        mark(sampler.input, Use::Keep);
        mark(sampler.output, Use::Keep);
    }
    uses
}

pub(super) fn apply(
    gltf: &Gltf,
    output: &mut Output,
    source: &AssetId,
    kind: AssetKind,
    progress: &Progress,
) -> Result<()> {
    let doc = gltf.document();
    let uses = accessor_uses(doc);
    let mut instances = vec![Vec::new(); doc.meshes.len()];
    for (index, node) in doc.nodes.iter().enumerate() {
        if let Some(mesh) = node.mesh.and_then(|mesh| instances.get_mut(mesh as usize)) {
            mesh.push(index);
        }
    }
    let animated: BTreeSet<_> = doc
        .animations
        .iter()
        .flat_map(|a| &a.channels)
        .filter_map(|c| c.target.node)
        .map(|index| index as usize)
        .collect();
    let joints: BTreeSet<_> = doc
        .skins
        .iter()
        .flat_map(|s| &s.joints)
        .map(|&index| index as usize)
        .collect();
    let shape = doc
        .nodes
        .iter()
        .any(|node| node.extensions.contains_key(CS_SHAPE));

    for (mesh_index, (mesh, nodes)) in doc.meshes.iter().zip(instances).enumerate() {
        let positions: BTreeSet<_> = mesh
            .primitives
            .iter()
            .filter_map(|p| p.attributes.get("POSITION"))
            .map(|&index| index as usize)
            .collect();
        let floats = positions
            .iter()
            .filter(|&&index| {
                doc.accessors
                    .get(index)
                    .is_some_and(|acc| acc.component_type == ComponentType::F32)
            })
            .count();
        if floats == 0 {
            continue;
        }
        if floats != positions.len()
            || positions
                .iter()
                .any(|&index| uses.get(index) != Some(&Use::Position(mesh_index)))
        {
            progress.diagnostic(format_args!(
                "{source}: meshes[{mesh_index}] keeps f32 POSITION (shared or already quantised position data)"
            ));
            continue;
        }

        // CS skeleton bind matrices are authoritative, and zero-weight vertices use the stored position.
        // Joint and timeline nodes carry meaning outside the file. Shape parts have translation-only pivots.
        let identity = kind != AssetKind::Mesh
            || shape
            || nodes.is_empty()
            || nodes.iter().any(|&index| {
                joints.contains(&index) || doc.nodes.get(index).is_some_and(|node| node.skin.is_some())
            });
        let fit = if identity { Fit::Identity } else { Fit::Offset };
        let grid = Grid::fit(gltf, &positions, fit)?;
        let Some(grid) = grid else {
            // An identity-only mesh (character and shape parts, skinned and joint nodes) quantises only when its
            // positions already sit on the identity grid. Most don't, and keeping f32 is the expected outcome, so
            // only an offset-grid failure is worth a diagnostic (engine #43).
            if !identity {
                progress.diagnostic(format_args!(
                    "{source}: meshes[{mesh_index}] keeps f32 POSITION (position extent exceeds the 0.5 mm quantisation tolerance)"
                ));
            }
            continue;
        };

        for index in positions {
            let points = gltf.read_vec::<3>(index)?;
            let data = if grid.signed {
                AccessorData::I16(
                    points
                        .into_iter()
                        .flat_map(|point| grid.encode(point).map(|v| v as i16))
                        .collect(),
                )
            } else {
                AccessorData::U16(
                    points
                        .into_iter()
                        .flat_map(|point| grid.encode(point).map(|v| v as u16))
                        .collect(),
                )
            };
            let accessor = doc.accessors.get(index).ok_or("missing position accessor")?;
            output.replace_accessor(
                index,
                AccessorSpec::new(data, accessor.element_type)
                    .vertex()
                    .normalized()
                    .bounds(),
            )?;
        }
        if !identity {
            for node in nodes {
                install_transform(&mut output.doc, node, grid, animated.contains(&node))?;
            }
        }
    }

    for (index, (accessor, usage)) in doc.accessors.iter().zip(uses).enumerate() {
        if accessor.component_type != ComponentType::F32 || !matches!(usage, Use::Direction | Use::Uv) {
            continue;
        }
        let AccessorData::F32(values) = gltf.accessor_data(index)? else {
            return Err("expected floating-point vertex data".into());
        };
        let data = match usage {
            Use::Direction if values.iter().all(|v| (-1.0..=1.0).contains(v)) => {
                let encoded: Vec<_> = values.into_iter().map(|v| (v * 127.0).round() as i8).collect();
                if accessor.element_type.components() == 3
                    && encoded.as_chunks::<3>().0.iter().any(|n| {
                        let [x, y, z] = n.map(|v| f32::from(v) / 127.0);
                        let length = (x * x + y * y + z * z).sqrt();
                        !((1.0 - NORMAL_TOLERANCE)..=(1.0 + NORMAL_TOLERANCE)).contains(&length)
                    })
                {
                    continue;
                }
                AccessorData::I8(encoded)
            }
            Use::Uv if values.iter().all(|v| (0.0..=1.0).contains(v)) => AccessorData::U16(
                values
                    .into_iter()
                    .map(|v| (v * UNORM_MAX).round() as u16)
                    .collect(),
            ),
            _ => continue,
        };
        let mut spec = AccessorSpec::new(data, accessor.element_type)
            .vertex()
            .normalized();
        spec.bounds = accessor.min.is_some() || accessor.max.is_some();
        output.replace_accessor(index, spec)?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Fit {
    /// For meshes whose instance transform cannot be changed.
    Identity,
    Offset,
}

#[derive(Clone, Copy)]
struct Grid {
    offset: [f32; 3],
    scale: f32,
    signed: bool,
}

impl Grid {
    fn fit(gltf: &Gltf, positions: &BTreeSet<usize>, fit: Fit) -> Result<Option<Self>> {
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for &index in positions {
            for point in gltf.read_vec::<3>(index)? {
                for ((lo, hi), value) in min.iter_mut().zip(&mut max).zip(point) {
                    *lo = lo.min(value);
                    *hi = hi.max(value);
                }
            }
        }
        let extent = match fit {
            Fit::Identity => 1.0,
            Fit::Offset => min
                .into_iter()
                .zip(max)
                .map(|(lo, hi)| hi - lo)
                .fold(0.0, f32::max),
        };
        let scale = if extent == 0.0 { 1.0 } else { extent };
        let grid = Self {
            scale,
            offset: if matches!(fit, Fit::Offset) { min } else { [0.0; 3] },
            signed: !matches!(fit, Fit::Offset),
        };
        let varying_axes = min.into_iter().zip(max).filter(|(lo, hi)| lo != hi).count();
        let radius = f64::from(scale) * (varying_axes as f64).sqrt() / (2.0 * f64::from(grid.levels()));
        if !scale.is_finite() || radius > TOLERANCE {
            return Ok(None);
        }
        for &index in positions {
            if gltf
                .read_vec::<3>(index)?
                .into_iter()
                .any(|point| !grid.within_tolerance(point))
            {
                return Ok(None);
            }
        }
        Ok(Some(grid))
    }

    fn levels(self) -> f32 {
        if self.signed { SNORM_MAX } else { UNORM_MAX }
    }

    fn encode(self, point: [f32; 3]) -> [i32; 3] {
        let mut encoded = [0; 3];
        for ((out, value), offset) in encoded.iter_mut().zip(point).zip(self.offset) {
            let lo = if self.signed { -1.0 } else { 0.0 };
            let normalized = (f64::from(value) - f64::from(offset)) / f64::from(self.scale);
            *out = (normalized.clamp(lo, 1.0) * f64::from(self.levels())).round() as i32;
        }
        encoded
    }

    fn within_tolerance(self, point: [f32; 3]) -> bool {
        let squared_distance: f64 = self
            .encode(point)
            .into_iter()
            .zip(point)
            .zip(self.offset)
            .map(|((encoded, value), offset)| {
                let normalized = encoded as f32 / self.levels();
                let decoded = normalized * self.scale + offset;
                let exact =
                    f64::from(encoded) / f64::from(self.levels()) * f64::from(self.scale) + f64::from(offset);
                (f64::from(decoded) - f64::from(value))
                    .abs()
                    .max((exact - f64::from(value)).abs())
                    .powi(2)
            })
            .sum();
        squared_distance <= TOLERANCE * TOLERANCE
    }
}

fn install_transform(doc: &mut Document, index: usize, grid: Grid, animated: bool) -> Result<()> {
    let new_index = u32::try_from(doc.nodes.len())?;
    let node = doc.nodes.get_mut(index).ok_or("missing mesh node")?;
    if !animated
        && node.children.is_empty()
        && node.matrix.is_none()
        && node.translation.is_none()
        && node.rotation.is_none()
        && node.scale.is_none()
    {
        node.translation = Some(grid.offset);
        node.scale = Some([grid.scale; 3]);
    } else {
        // Leave the authored node, its existing children and its animation channels in place.
        let mut leaf = Node::default();
        leaf.mesh = node.mesh.take();
        leaf.translation = Some(grid.offset);
        leaf.scale = Some([grid.scale; 3]);
        node.children.push(new_index);
        doc.nodes.push(leaf);
    }
    Ok(())
}
