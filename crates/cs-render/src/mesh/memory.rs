//! The CPU memory a ready mesh keeps (ENG-060, Q-1657): its glTF document, its materials and its progressive
//! records, counted as the sizes of their values plus what their strings, lists and maps hold. Staging data the
//! upload frees (packed vertices, encoded indices) is not counted. The figures are what the values hold, not what
//! the allocator reserved for them.

use std::mem::size_of;

use cs_formats::gltf::json::{Number, Value};
use cs_formats::gltf::{Document, Extensions};
use cs_formats::mesh::{LodEntry, Material, ProgressiveMesh, Step, TextureSource};

fn bytes(count: usize, each: usize) -> u64 {
    (count as u64).saturating_mul(each as u64)
}

fn text(value: &str) -> u64 {
    value.len() as u64
}

fn optional_text(value: Option<&String>) -> u64 {
    value.map_or(0, |value| text(value))
}

fn list<T>(values: &[T], heap: impl Fn(&T) -> u64) -> u64 {
    bytes(values.len(), size_of::<T>()).saturating_add(values.iter().map(heap).sum())
}

fn json(value: &Value) -> u64 {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(Number::UInt(_) | Number::Int(_) | Number::Float(_)) => {
            0
        }
        Value::String(value) => text(value),
        Value::Array(values) => list(values, json),
        Value::Object(object) => extensions(object),
    }
}

fn extensions(object: &Extensions) -> u64 {
    object
        .iter()
        .map(|(key, value)| {
            bytes(1, size_of::<String>() + size_of::<Value>())
                .saturating_add(text(key))
                .saturating_add(json(value))
        })
        .sum()
}

/// What a glTF document holds beyond its own size: its names, lists, attribute maps and extension objects.
pub fn document_bytes(document: &Document) -> u64 {
    let asset = &document.asset;
    let strings = |values: &[String]| list(values, |value| text(value));
    [
        text(&asset.version),
        optional_text(asset.min_version.as_ref()),
        optional_text(asset.generator.as_ref()),
        optional_text(asset.copyright.as_ref()),
        strings(&document.extensions_used),
        strings(&document.extensions_required),
        list(&document.scenes, |scene| {
            optional_text(scene.name.as_ref()) + list(&scene.nodes, |_| 0) + extensions(&scene.extensions)
        }),
        list(&document.nodes, |node| {
            optional_text(node.name.as_ref()) + list(&node.children, |_| 0) + extensions(&node.extensions)
        }),
        list(&document.meshes, |mesh| {
            optional_text(mesh.name.as_ref())
                + extensions(&mesh.extensions)
                + list(&mesh.primitives, |primitive| {
                    primitive
                        .attributes
                        .keys()
                        .map(|key| bytes(1, size_of::<String>() + size_of::<u32>()) + text(key))
                        .sum::<u64>()
                        + extensions(&primitive.extensions)
                })
        }),
        list(&document.materials, |material| {
            optional_text(material.name.as_ref()) + extensions(&material.extensions)
        }),
        list(&document.skins, |skin| {
            optional_text(skin.name.as_ref()) + list(&skin.joints, |_| 0) + extensions(&skin.extensions)
        }),
        list(&document.animations, |animation| {
            optional_text(animation.name.as_ref())
                + list(&animation.channels, |channel| {
                    extensions(&channel.extensions) + extensions(&channel.target.extensions)
                })
                + list(&animation.samplers, |sampler| extensions(&sampler.extensions))
                + extensions(&animation.extensions)
        }),
        list(&document.accessors, |accessor| {
            optional_text(accessor.name.as_ref())
                + accessor.max.as_deref().map_or(0, |max| list(max, |_| 0))
                + accessor.min.as_deref().map_or(0, |min| list(min, |_| 0))
                + extensions(&accessor.extensions)
        }),
        list(&document.buffer_views, |view| {
            optional_text(view.name.as_ref()) + extensions(&view.extensions)
        }),
        list(&document.buffers, |buffer| {
            optional_text(buffer.name.as_ref())
                + optional_text(buffer.uri.as_ref())
                + extensions(&buffer.extensions)
        }),
        extensions(&document.extensions),
    ]
    .into_iter()
    .fold(0, u64::saturating_add)
}

/// What a classic material holds beyond its own size: the asset IDs of its texture stages.
pub fn material_bytes(material: &Material) -> u64 {
    let first = match &material.texture {
        TextureSource::None => 0,
        TextureSource::Single(id) => text(id),
        TextureSource::Frames { frames, .. } => list(frames, |frame| optional_text(frame.as_ref())),
    };
    first.saturating_add(material.texture2.as_ref().map_or(0, |stage| text(&stage.texture)))
}

/// A progressive mesh's records (MESH-010): its own size plus its stored index array, refinement steps, rewritten
/// positions and LOD entries.
pub fn progressive_bytes(mesh: &ProgressiveMesh) -> u64 {
    [
        bytes(1, size_of::<ProgressiveMesh>()),
        bytes(mesh.indices().len(), size_of::<u32>()),
        bytes(mesh.steps().len(), size_of::<Step>()),
        bytes(mesh.positions().len(), size_of::<u32>()),
        bytes(mesh.lod().len(), size_of::<LodEntry>()),
    ]
    .into_iter()
    .fold(0, u64::saturating_add)
}

/// The materials' values and what they hold.
pub fn materials_bytes(materials: &[Material]) -> u64 {
    list(materials, material_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ENG-060, Q-1657: a document's figure grows with what its names and extension objects hold; a material's with
    /// its texture IDs.
    #[test]
    fn eng_060_cpu_figures_count_what_the_values_hold() {
        let empty = document_bytes(&Document::default());
        let mut named = Document::default();
        named.extensions_used.push("CS_material".into());
        named
            .extensions
            .insert("CS_test".into(), Value::String("x".repeat(100)));
        assert!(document_bytes(&named) >= empty + 100 + 11);

        let mut material = Material::default();
        assert_eq!(material_bytes(&material), 0);
        material.texture = TextureSource::Single("textures/a.ktx2".into());
        assert_eq!(material_bytes(&material), 15);
        assert_eq!(
            materials_bytes(std::slice::from_ref(&material)),
            size_of::<Material>() as u64 + 15
        );
    }
}
