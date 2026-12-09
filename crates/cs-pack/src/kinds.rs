use std::path::Path;

use cs_formats::{
    audio::{self, AudioCodec, AudioError},
    character::{clips, descriptor, part, plug, skeleton, timeline},
    effect::{self, Asset, ReferenceScope},
    environment, events, font, layout, mesh, strings,
    table::{self, SourceFormat},
    terrain, texture, walk, zone,
};
use cs_pack_core::{AssetId, AssetKind, SupportedFormats, shown};

use crate::{
    files::{Context, Result},
    validate,
};

#[derive(Clone, Copy)]
pub(crate) enum Validator {
    Table,
    Texture,
    Glb,
    Animation,
    Plug,
    Character,
    Terrain,
    Zone,
    Environment,
    Events,
    Effect,
    Audio,
    Profile,
    Script,
    Standalone {
        build: fn(&AssetId, Vec<u8>) -> Result<Vec<u8>>,
    },
    Raw,
}

#[derive(Clone, Copy)]
pub(crate) struct Kind {
    pub(crate) asset_kind: AssetKind,
    pub(crate) format: u32,
    pub(crate) validator: Validator,
}

const KINDS: &[Kind] = &[
    Kind {
        asset_kind: AssetKind::Table,
        format: table::FORMAT_VERSION as u32,
        validator: Validator::Table,
    },
    Kind {
        asset_kind: AssetKind::Texture,
        format: texture::FORMAT_VERSION as u32,
        validator: Validator::Texture,
    },
    Kind {
        asset_kind: AssetKind::Mesh,
        format: mesh::FORMAT_VERSION,
        validator: Validator::Glb,
    },
    Kind {
        asset_kind: AssetKind::Skeleton,
        format: skeleton::FORMAT_VERSION,
        validator: Validator::Glb,
    },
    Kind {
        asset_kind: AssetKind::Animation,
        format: timeline::FORMAT_VERSION,
        validator: Validator::Animation,
    },
    Kind {
        asset_kind: AssetKind::Part,
        format: part::FORMAT_VERSION,
        validator: Validator::Glb,
    },
    Kind {
        asset_kind: AssetKind::Plug,
        format: plug::FORMAT_VERSION,
        validator: Validator::Plug,
    },
    Kind {
        asset_kind: AssetKind::Character,
        format: descriptor::FORMAT_VERSION,
        validator: Validator::Character,
    },
    Kind {
        asset_kind: AssetKind::Environment,
        format: environment::FORMAT_VERSION,
        validator: Validator::Environment,
    },
    Kind {
        asset_kind: AssetKind::Sound,
        format: 1,
        validator: Validator::Audio,
    },
    Kind {
        asset_kind: AssetKind::Music,
        format: 1,
        validator: Validator::Audio,
    },
    Kind {
        asset_kind: AssetKind::Terrain,
        format: terrain::FORMAT_VERSION as u32,
        validator: Validator::Terrain,
    },
    Kind {
        asset_kind: AssetKind::Zone,
        format: zone::FORMAT_VERSION as u32,
        validator: Validator::Zone,
    },
    Kind {
        asset_kind: AssetKind::Events,
        format: events::FORMAT_VERSION,
        validator: Validator::Events,
    },
    Kind {
        asset_kind: AssetKind::Script,
        format: 1,
        validator: Validator::Script,
    },
    Kind {
        asset_kind: AssetKind::Effect,
        format: effect::FORMAT_VERSION as u32,
        validator: Validator::Effect,
    },
    Kind {
        asset_kind: AssetKind::Profile,
        format: 1,
        validator: Validator::Profile,
    },
    Kind {
        asset_kind: AssetKind::Layout,
        format: layout::FORMAT_VERSION,
        validator: Validator::Standalone {
            build: validate::layout::validate,
        },
    },
    Kind {
        asset_kind: AssetKind::Strings,
        format: strings::FORMAT_VERSION,
        validator: Validator::Standalone {
            build: validate::strings::validate,
        },
    },
    Kind {
        asset_kind: AssetKind::Font,
        format: font::FORMAT_VERSION,
        validator: Validator::Standalone {
            build: validate::font::validate,
        },
    },
    Kind {
        asset_kind: AssetKind::Raw,
        format: 1,
        validator: Validator::Raw,
    },
];

// The manifest has one format version for both kinds of animation files and all zone formats (ZON-022).
const _: () = assert!(timeline::FORMAT_VERSION == clips::FORMAT_VERSION);
const _: () = assert!(zone::FORMAT_VERSION == walk::FORMAT_VERSION);

pub(crate) fn get(asset_kind: AssetKind) -> Option<Kind> {
    KINDS.iter().find(|kind| kind.asset_kind == asset_kind).copied()
}

pub(crate) fn supported() -> SupportedFormats {
    // spec#60: the packer admits exactly what every reader admits, from the one shared table. Both table
    // versions can appear in the same release (TBL-005, TBL-006).
    SupportedFormats::from_admitted(
        cs_formats::admitted::ADMITTED
            .iter()
            .map(|entry| (entry.kind, entry.oldest, entry.current)),
    )
    .unwrap_or_default()
}

pub(crate) fn validate_audio(id: &AssetId, bytes: &[u8]) -> Result<()> {
    let extension = id.as_str().rsplit_once('.').map(|(_, extension)| extension);
    if !matches!(extension, Some("opus" | "flac")) {
        return Err("expected an .opus or .flac audio asset".into());
    }
    let header = audio::validate(bytes)?;
    if !matches!(
        (extension, header.codec),
        (Some("opus"), AudioCodec::Opus(_)) | (Some("flac"), AudioCodec::Flac(_)),
    ) {
        return Err(AudioError::Invalid("audio asset codec for its extension").into());
    }
    Ok(())
}

/// Validate a compiled effect asset by ID using the package or release asset lookup.
/// How an effect reference sees another asset (FXF-013): textures by kind, meshes and bundles with their bytes.
pub(crate) fn effect_target<'a>(id: &str, kind: AssetKind, bytes: &'a [u8]) -> Asset<'a> {
    match kind {
        AssetKind::Texture => Asset::Texture,
        AssetKind::Mesh => Asset::Mesh(bytes),
        AssetKind::Effect if id.ends_with(effect::BUNDLE_SUFFIX) => Asset::Bundle(bytes),
        other => Asset::Other(other.as_str()),
    }
}

pub(crate) fn validate_effect<'a>(
    id: &str,
    path: &Path,
    bytes: &[u8],
    scope: ReferenceScope,
    resolve: impl FnMut(&str) -> Option<Asset<'a>>,
) -> Result<()> {
    if id.ends_with(effect::BUNDLE_SUFFIX) {
        effect::validate_with_refs(bytes, scope, resolve).at(path)
    } else if id.ends_with(effect::PLUG_SUFFIX) {
        Ok(effect::plug::validate_with_refs(
            &shown(path).to_string(),
            bytes,
            scope,
            resolve,
        )?)
    } else if id.ends_with(effect::GLOW_SUFFIX) {
        Ok(effect::glow::validate_with_refs(
            &shown(path).to_string(),
            bytes,
            scope,
            resolve,
        )?)
    } else {
        Err(format!(
            "{}: unsupported compiled effect asset extension for {id}",
            shown(path)
        )
        .into())
    }
}

pub(crate) fn table_source(id: &str) -> Option<(&str, SourceFormat)> {
    let file = id.strip_prefix(cs_profile::COMPILED_TABLE_PREFIX)?;
    let (name, extension) = file.rsplit_once('.')?;
    let format = match extension {
        "toml" => SourceFormat::Toml,
        "csv" => SourceFormat::Csv,
        _ => return None,
    };
    Some((name, format))
}

pub(crate) fn table_name(id: &str) -> Option<&str> {
    let name = id
        .strip_prefix(cs_profile::COMPILED_TABLE_PREFIX)?
        .strip_suffix(cs_profile::COMPILED_TABLE_SUFFIX)?;
    table::ids::is_valid_table_name(name).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test] // PKG-091 dispatch smoke test for invalid M4 asset inputs.
    fn m4_kind_validators_are_wired() {
        for (kind, id) in [
            (AssetKind::Layout, "ui/example.cslayout"),
            (AssetKind::Strings, "strings/en/ui.csstr"),
            (AssetKind::Strings, "strings/en/example.toml"),
            (AssetKind::Font, "fonts/example.ttf"),
        ] {
            let Validator::Standalone { build, .. } = get(kind).unwrap().validator else {
                panic!("missing M4 validator for {kind}");
            };
            assert!(build(&id.parse().unwrap(), vec![0xff]).is_err());
        }
    }

    #[test] // PKG-091: dispatch compiled effect forms to their validators.
    fn effect_validator_checks_each_compiled_form() {
        let bundle_id = "fx/sample.cseffect";
        let bundle = effect::write(&effect::Effect {
            life: 0.0,
            speed: 0.0,
            shake_delay: 0.0,
            forward: 1,
            flags: 0,
            parts: Vec::new(),
        })
        .unwrap();
        let plug_id = "fx/sample.csfxplug";
        let plug = b"[[entry]]\neffect = 'fx/sample.cseffect'\njoint = 0\n";
        let glow_id = "fx/sample.csglow";
        let glow = b"effect = 'fx/sample.cseffect'\n";
        let scope = ReferenceScope::Package;
        for (id, bytes) in [(bundle_id, bundle.as_slice()), (plug_id, plug), (glow_id, glow)] {
            validate_effect(id, Path::new(id), bytes, scope, |_| None).unwrap();
            assert!(validate_effect(id, Path::new(id), b"invalid", scope, |_| None).is_err());
        }
        let resolve = |_: &str| Some(Asset::Bundle(&bundle));
        validate_effect(plug_id, Path::new(plug_id), plug, scope, resolve).unwrap();
        let error = validate_effect(glow_id, Path::new(glow_id), glow, scope, resolve).unwrap_err();
        assert!(
            error.to_string().starts_with("\"fx/sample.csglow\": skin_part:"),
            "{error}"
        );
        let source_id = "fx/sample.effect.toml";
        assert!(validate_effect(source_id, Path::new(source_id), glow, scope, |_| None).is_err());
    }

    #[test] // spec#60: every kind the packer writes uses the shared table's current version.
    fn written_formats_match_the_admitted_table() {
        for kind in KINDS {
            let name = kind.asset_kind.as_str();
            if name == "table" {
                // TBL-005, TBL-006: plain schemas write version 1 and compound schemas version 2; both are admitted.
                assert_eq!(kind.format, u32::from(table::FORMAT_VERSION));
                assert_eq!(
                    cs_formats::admitted::current(name),
                    Some(u32::from(table::EXTENDED_FORMAT_VERSION))
                );
                assert!(supported().supports(kind.asset_kind, u32::from(table::EXTENDED_FORMAT_VERSION)));
            } else {
                assert_eq!(cs_formats::admitted::current(name), Some(kind.format), "{name}");
            }
            assert!(supported().supports(kind.asset_kind, kind.format));
        }
    }
}
