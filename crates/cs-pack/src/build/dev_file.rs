//! One file of a folder package compiled and validated alone, for hot reload (ENG-085).
//!
//! The file is found among the folder's inputs as the build finds it (PKG-080 to PKG-083: its asset ID, kind and
//! role, and the compiled ID a source becomes, such as a PNG's `.ktx2`), then compiled and validated with the build's
//! own steps. Kinds whose build is local to the file (textures, glTF meshes and their kinds, clips, plugs, characters,
//! compiled terrain and zones, audio, layouts, strings, fonts, scripts and raw files) give the bytes a compiled view of
//! the folder holds. The others need the whole package (tables against the profile's schemas, the profile itself,
//! terrain and zone recipes, effects, environments, events): they are checked as far as the file alone allows and
//! give no bytes.

use std::path::Path;

use cs_pack_core::{AssetEntry, AssetId, AssetKind, BlobHash, FolderRules, Limits};

use super::{
    Context, Input, PackageToml, Result, Validator, inputs, kinds, meshes, strings, terrain, textures,
    walk_grid, zone,
};
use crate::{audio, files, progress::Progress};

/// A changed file of a folder package, compiled and validated alone.
#[derive(Debug)]
pub struct CompiledFile {
    /// The file's own asset ID: its path in the folder.
    pub source: AssetId,
    /// The asset it becomes: its manifest entry as the build makes it, and its compiled bytes when its build is local
    /// to the file. `None` bytes for a kind that needs the whole package: only checked.
    pub entry: AssetEntry,
    pub bytes: Option<Vec<u8>>,
}

/// The asset ID and kind the file at `source` in `folder` becomes, by the folder's `package.toml` rules (PKG-082),
/// without reading the file: for a deleted file. `None` when no rule gives it a kind or the descriptor cannot be read.
pub fn file_kind(folder: &Path, source: &AssetId, limits: &Limits) -> Option<(AssetId, AssetKind)> {
    let descriptor = folder.join("package.toml");
    let toml = PackageToml::read(&descriptor, limits).ok()?;
    let rules = FolderRules::new(toml.kinds, toml.roles).ok()?;
    let kind = rules.kind_for(source)?;
    let id = compiled_id(source, kind, &toml.audio).unwrap_or_else(|| source.clone());
    Some((id, kind))
}

fn compiled_id(source: &AssetId, kind: AssetKind, audio: &crate::config::AudioSettings) -> Option<AssetId> {
    if let Some(stem) = source.as_str().strip_suffix(terrain::SOURCE_SUFFIX) {
        return format!("{stem}.csterrain").parse().ok();
    }
    if let Some(stem) = source.as_str().strip_suffix(zone::SOURCE_SUFFIX) {
        return format!("{stem}.cszone").parse().ok();
    }
    if let Some(id) = super::effect::compiled_id(source).ok().flatten() {
        return Some(id);
    }
    if let Some(id) = strings::compiled_id(kind, source).ok().flatten() {
        return Some(id);
    }
    if let Some((name, _)) = kinds::table_source(source.as_str()) {
        return cs_profile::compiled_table_id(name).parse().ok();
    }
    if let Ok(Some((_, encoded))) = cs_pack_core::folder::TextureSource::resolve(source) {
        return Some(encoded);
    }
    if (kind == AssetKind::Sound || kind == AssetKind::Music)
        && let Ok(Some((_, encoded))) = cs_pack_core::folder::AudioSource::resolve(source, audio.encode_flac)
    {
        return Some(encoded);
    }
    None
}

/// Compiles and validates the file at `source` in `folder` alone (ENG-085). The error names the file and what is
/// wrong in it, as the build's does.
pub fn compile_file(folder: &Path, source: &AssetId, limits: &Limits) -> Result<CompiledFile> {
    let descriptor = folder.join("package.toml");
    let toml = PackageToml::read(&descriptor, limits)?;
    let declared_both = FolderRules::new(
        cs_pack_core::FolderRuleTable::default(),
        toml.roles
            .get("both")
            .map(|globs| cs_pack_core::FolderRuleTable::from([("client".to_owned(), globs.clone())]))
            .unwrap_or_default(),
    )
    .at(&descriptor)?;
    let rules = FolderRules::new(toml.kinds, toml.roles).at(&descriptor)?;
    let texture_rules = textures::Rules::new(toml.textures).at(&descriptor)?;
    let mesh_rules = meshes::Rules::new(toml.meshes).at(&descriptor)?;
    let terrain_sources = terrain::Sources::discover(folder, limits)?;
    let walk_sources = walk_grid::Sources::discover(folder, limits)?;
    let inputs = inputs(
        folder,
        limits,
        (&rules, &declared_both),
        &terrain_sources,
        &walk_sources,
        &toml.audio,
    )?;
    let (id, input) = inputs
        .iter()
        .find(|(_, input)| input.source == *source)
        .ok_or_else(|| format!("{source}: not an asset of the folder package"))?;
    let bytes = compile_input(id, input, &texture_rules, &mesh_rules, &toml.audio, limits)?;
    let entry_bytes = match &bytes {
        Some(bytes) => bytes.as_slice(),
        None => &[],
    };
    let size = entry_bytes.len() as u64;
    Ok(CompiledFile {
        source: source.clone(),
        entry: AssetEntry {
            id: id.clone(),
            hash: BlobHash::digest(entry_bytes),
            size,
            stored_size: size,
            kind: input.kind.asset_kind,
            format: input.kind.format,
            role: input.role,
            licence: None,
        },
        bytes,
    })
}

/// The build's step for `input` where it is local to the file; `None` for a kind that needs the whole package, after
/// the checks the file alone allows.
fn compile_input(
    id: &AssetId,
    input: &Input,
    texture_rules: &textures::Rules,
    mesh_rules: &meshes::Rules,
    audio_settings: &crate::config::AudioSettings,
    limits: &Limits,
) -> Result<Option<Vec<u8>>> {
    let read = |max| files::read(&input.path, max);
    let source = input.source.as_str();
    let data = match input.kind.validator {
        Validator::Texture => {
            let data = read(limits.max_asset_size)?;
            if let Some(format) = input.texture_source {
                let settings = texture_rules.for_source(&input.source);
                textures::encode(&data, &input.source, format, settings).at(&input.path)?
            } else {
                if source.ends_with(".cstexseq") {
                    cs_formats::texture::sequence::validate(&data).at(&input.path)?;
                } else {
                    cs_formats::texture::validate(&data).at(&input.path)?;
                }
                data
            }
        }
        Validator::Glb => meshes::build(
            read(limits.max_asset_size)?,
            &input.source,
            input.kind.asset_kind,
            mesh_rules.for_source(&input.source),
            limits.max_asset_size,
            &Progress::default(),
        )
        .at(&input.path)?,
        Validator::Animation => {
            let data = read(limits.max_asset_size)?;
            if source.ends_with(".timeline.glb")
                || (data.starts_with(b"glTF") && !source.ends_with(".csclips"))
            {
                meshes::build(
                    data,
                    &input.source,
                    input.kind.asset_kind,
                    mesh_rules.for_source(&input.source),
                    limits.max_asset_size,
                    &Progress::default(),
                )
                .at(&input.path)?
            } else {
                if matches!(
                    cs_formats::character::validate_animation(&data).at(&input.path)?,
                    cs_formats::character::AnimationInfo::Timeline(_)
                ) {
                    return Err(format!(
                        "{}: expected a clip table in .csclips",
                        cs_pack_core::shown(&input.path)
                    )
                    .into());
                }
                data
            }
        }
        Validator::Plug => {
            let data = read(limits.max_asset_size)?;
            cs_formats::character::plug::validate(&data).at(&input.path)?;
            data
        }
        Validator::Character => {
            let data = read(limits.max_asset_size)?;
            cs_formats::character::descriptor::validate(&data).at(&input.path)?;
            data
        }
        Validator::Terrain if !source.ends_with(terrain::SOURCE_SUFFIX) => {
            let data = read(limits.max_asset_size)?;
            cs_formats::terrain::validate(&data).at(&input.path)?;
            data
        }
        Validator::Zone if id.as_str().ends_with(".cszone") && source.ends_with(".cszone") => {
            let data = read(limits.max_asset_size)?;
            cs_formats::zone::validate(&data).at(&input.path)?;
            data
        }
        Validator::Audio => {
            let max = super::audio_input_size(input.audio_source, limits.max_asset_size);
            let data = read(max)?;
            if let Some(format) = input.audio_source {
                let bitrate = audio_settings.bitrate(input.kind.asset_kind);
                audio::encode_opus(&data, &input.source, format, bitrate).at(&input.path)?
            } else {
                kinds::validate_audio(id, &data).at(&input.path)?;
                data
            }
        }
        Validator::Standalone { .. } if strings::is_source(input) => {
            strings::compile(input, &read(limits.max_asset_size)?, limits.max_asset_size).at(&input.path)?
        }
        // A font's licence (PKG-084) is the whole package's to check; the file's own checks are done here.
        Validator::Standalone { build } => build(id, read(limits.max_asset_size)?).at(&input.path)?,
        Validator::Script => {
            let data = read(limits.max_asset_size)?;
            std::str::from_utf8(&data).at(&input.path)?;
            data
        }
        Validator::Raw if !source.starts_with(cs_profile::PROFILE_PREFIX) => read(limits.max_asset_size)?,
        // A profile value file is checked as TOML here; the profile loader checks it with the others at the next
        // start.
        Validator::Profile | Validator::Raw => {
            let data = read(limits.max_asset_size.min(cs_profile::MAX_FILE_BYTES as u64))?;
            if source.ends_with(".toml") {
                let text = std::str::from_utf8(&data).at(&input.path)?;
                toml::from_str::<toml::Table>(text).at(&input.path)?;
            }
            return Ok(None);
        }
        // A table's source is read as its format here; its schema is the profile's, checked at the next start.
        Validator::Table => {
            let data = read(limits.max_asset_size)?;
            if source.ends_with(".toml") {
                let text = std::str::from_utf8(&data).at(&input.path)?;
                toml::from_str::<toml::Table>(text).at(&input.path)?;
            } else {
                std::str::from_utf8(&data).at(&input.path)?;
            }
            return Ok(None);
        }
        Validator::Terrain
        | Validator::Zone
        | Validator::Environment
        | Validator::Events
        | Validator::Effect => {
            read(limits.max_asset_size)?;
            return Ok(None);
        }
    };
    Ok(Some(data))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn id(text: &str) -> AssetId {
        text.parse().unwrap()
    }

    /// ENG-085: a changed strings source compiles alone into the asset the build makes of it; one whose key is not in
    /// its namespace is refused with an error naming the file and the key. A deleted file's ID and kind come from the
    /// package's rules alone.
    #[test]
    fn eng_085_one_file_compiles_alone_or_names_the_file_and_key_it_refuses() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(
            folder.path().join("package.toml"),
            "name = 'test.folder'\nversion = '1.0.0'\n",
        )
        .unwrap();
        fs::create_dir_all(folder.path().join("strings/en")).unwrap();
        let limits = Limits::default();
        let source = id("strings/en/ui.toml");
        fs::write(folder.path().join("strings/en/ui.toml"), "[ui]\nok = \"OK\"\n").unwrap();
        let compiled = compile_file(folder.path(), &source, &limits).unwrap();
        assert_eq!(compiled.source, source);
        assert_eq!(compiled.entry.id, id("strings/en/ui.csstr"));
        assert_eq!(compiled.entry.kind, AssetKind::Strings);
        let bytes = compiled.bytes.expect("strings compile alone");
        assert_eq!(compiled.entry.hash, BlobHash::digest(&bytes));

        fs::write(folder.path().join("strings/en/ui.toml"), "[other]\nok = \"OK\"\n").unwrap();
        let error = compile_file(folder.path(), &source, &limits)
            .unwrap_err()
            .to_string();
        assert!(error.contains("ui.toml"), "{error}");
        assert!(error.contains("other.ok"), "{error}");

        assert_eq!(
            file_kind(folder.path(), &id("textures/gone.png"), &limits),
            Some((id("textures/gone.ktx2"), AssetKind::Texture))
        );
    }
}
