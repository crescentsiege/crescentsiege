//! Folder package discovery, kind and role resolution (PKG-080, PKG-082 and PKG-083).
//!
//! Lookups take the original relative path as an [`AssetId`], including the authoring extension.
//! The caller compiles and validates assets before adding them to a package.

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    str::FromStr,
};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

use crate::{AssetId, AssetIdError, AssetKind, Role, UnknownValue, shown};

const RULES_PREFIX: &str = "profile/rules/";

/// Whether a file is reserved folder-package metadata (PKG-080).
pub fn is_metadata(prefix: &str, name: &OsStr) -> bool {
    name == "provenance.toml" || (prefix.is_empty() && name == "package.toml")
}

/// Walk regular assets beneath a folder. Use an empty prefix for the package root, or an asset
/// ID prefix ending in `/` for a subtree. Metadata files are skipped before asset ID validation.
pub fn walk<E: From<FolderWalkError>>(
    dir: &Path,
    prefix: &str,
    visit: &mut impl FnMut(PathBuf, AssetId) -> Result<(), E>,
) -> Result<(), E> {
    let io = |source| FolderWalkError::Io {
        path: dir.to_path_buf(),
        source,
    };
    for entry in fs::read_dir(dir).map_err(io)? {
        let entry = entry.map_err(io)?;
        let path = entry.path();
        let ty = entry.file_type().map_err(|source| FolderWalkError::Io {
            path: path.clone(),
            source,
        })?;
        let name = entry.file_name();
        if !ty.is_dir() && is_metadata(prefix, &name) {
            continue;
        }
        let name = name
            .to_str()
            .ok_or_else(|| FolderWalkError::NonAscii(path.clone()))?;
        let id = format!("{prefix}{name}");
        let asset = id.parse().map_err(|source| FolderWalkError::AssetId {
            path: path.clone(),
            source,
        })?;
        if ty.is_dir() {
            walk(&path, &format!("{id}/"), visit)?;
        } else if ty.is_file() {
            visit(path, asset)?;
        } else {
            return Err(FolderWalkError::EntryType(path).into());
        }
    }
    Ok(())
}

/// An invalid entry or filesystem error during a folder-package walk.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FolderWalkError {
    #[error("{}: {source}", shown(.path))]
    Io { path: PathBuf, source: io::Error },
    #[error("{}: asset ID must be ASCII", shown(.0))]
    NonAscii(PathBuf),
    #[error("{}: {source}", shown(.path))]
    AssetId { path: PathBuf, source: AssetIdError },
    #[error("{}: expected a regular file or directory", shown(.0))]
    EntryType(PathBuf),
}

/// A texture source that must be encoded when building a package (TEX-030).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextureSource {
    Png,
    Tga,
}

impl TextureSource {
    fn from_extension(extension: &str) -> Option<Self> {
        match extension {
            "png" => Some(Self::Png),
            "tga" => Some(Self::Tga),
            _ => None,
        }
    }

    /// Identify an authoring file and compute the asset ID of its encoded KTX2.
    /// Returns an error if the rewritten ID exceeds the asset ID length limit.
    pub fn resolve(source: &AssetId) -> Result<Option<(Self, AssetId)>, AssetIdError> {
        if let Some((stem, extension)) = source.as_str().rsplit_once('.')
            && let Some(format) = Self::from_extension(extension)
        {
            return Ok(Some((format, format!("{stem}.ktx2").parse()?)));
        }
        Ok(None)
    }
}

/// An audio source that can be encoded as Ogg Opus when building a package (AUF-002).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioSource {
    Wav,
    Vorbis,
    Flac,
}

impl AudioSource {
    /// Compute the encoded asset ID. Native FLAC is passed through unless explicitly selected.
    pub fn resolve(source: &AssetId, encode_flac: bool) -> Result<Option<(Self, AssetId)>, AssetIdError> {
        let Some((stem, extension)) = source.as_str().rsplit_once('.') else {
            return Ok(None);
        };
        let format = match extension {
            "wav" => Self::Wav,
            "ogg" => Self::Vorbis,
            "flac" if encode_flac => Self::Flac,
            _ => return Ok(None),
        };
        Ok(Some((format, format!("{stem}.opus").parse()?)))
    }
}

/// A `[kinds]` or `[roles]` table from `package.toml`.
///
/// Deserialize directly from TOML so the spans retain the declaration order of the entries.
pub type FolderRuleTable = BTreeMap<String, toml::Spanned<Vec<String>>>;

/// A folder package's built-in rules and configured globs.
#[derive(Clone, Debug, Default)]
pub struct FolderRules {
    kinds: Vec<(GlobSet, AssetKind)>,
    roles: Vec<(GlobSet, Role)>,
}

impl FolderRules {
    /// Compile the `[kinds]` and `[roles]` tables. Use an empty table for either omitted section.
    ///
    /// Globs are case-sensitive. `*` matches within a segment and `**` can span directories.
    /// Among matching globs in a table, the last declared glob wins.
    pub fn new(kinds: FolderRuleTable, roles: FolderRuleTable) -> Result<Self, FolderRulesError> {
        Ok(Self {
            kinds: compile_rules("kinds", kinds)?,
            roles: compile_rules("roles", roles)?,
        })
    }

    /// Infer the kind from a source path. `[kinds]` can switch between sound and music,
    /// or supply a kind for paths without a built-in rule.
    /// Returns `None` when neither a built-in rule nor a configured glob matches.
    pub fn kind_for(&self, asset_id: &AssetId) -> Option<AssetKind> {
        let inferred = infer_kind(asset_id.as_str());
        match inferred {
            Some(AssetKind::Sound | AssetKind::Music) => self
                .kinds
                .iter()
                .rev()
                .find(|(globs, kind)| {
                    matches!(kind, AssetKind::Sound | AssetKind::Music) && globs.is_match(asset_id.as_str())
                })
                .map(|(_, kind)| *kind)
                .or(inferred),
            Some(_) => inferred,
            None => matching(&self.kinds, asset_id),
        }
    }

    /// Resolve the role from `[roles]`. Effect paths default to `client`, server zones, walk grids
    /// event sets and rule paths to `server`, and other paths to `both`.
    pub fn role_for(&self, asset_id: &AssetId) -> Role {
        self.role_for_with_client_rule(asset_id, |_| false)
    }

    /// Resolve a role using a profile schema's client-side rule marking (ARCH-054).
    ///
    /// The callback supplies the marking once `cs-script` supports it. It is consulted for paths under
    /// `profile/rules/` with no matching `[roles]` glob. A marked rule ships to both sides.
    pub fn role_for_with_client_rule(
        &self,
        asset_id: &AssetId,
        is_client_rule: impl FnOnce(&AssetId) -> bool,
    ) -> Role {
        matching(&self.roles, asset_id).unwrap_or_else(|| {
            if is_effect_path(asset_id.as_str()) {
                Role::Client
            } else if asset_id.as_str().ends_with(".cszsrv")
                || asset_id.as_str().ends_with(".cswalk")
                || asset_id.as_str().ends_with(".csevt")
                || (asset_id.as_str().starts_with(RULES_PREFIX) && !is_client_rule(asset_id))
            {
                Role::Server
            } else {
                Role::Both
            }
        })
    }
}

/// An invalid kind, role, or glob in a folder package descriptor.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FolderRulesError {
    #[error("[{table}] rule {key:?}: {source}")]
    Key {
        table: &'static str,
        key: String,
        source: UnknownValue,
    },
    #[error("[{table}] rule {key:?}: {source}")]
    Glob {
        table: &'static str,
        key: String,
        source: globset::Error,
    },
}

fn compile_rules<T: FromStr<Err = UnknownValue>>(
    table: &'static str,
    entries: FolderRuleTable,
) -> Result<Vec<(GlobSet, T)>, FolderRulesError> {
    let mut entries = entries.into_iter().collect::<Vec<_>>();
    // A sorted TOML map loses file order. Recover it from the value spans.
    entries.sort_by_key(|(_, globs)| globs.span().start);
    entries
        .into_iter()
        .map(|(key, globs)| {
            let value = key.parse::<T>().map_err(|source| FolderRulesError::Key {
                table,
                key: key.clone(),
                source,
            })?;
            let matcher = compile_globs(globs.into_inner()).map_err(|source| FolderRulesError::Glob {
                table,
                key,
                source,
            })?;
            Ok((matcher, value))
        })
        .collect()
}

fn compile_globs(globs: Vec<String>) -> Result<GlobSet, globset::Error> {
    let mut builder = GlobSetBuilder::new();
    for glob in globs {
        builder.add(GlobBuilder::new(&glob).literal_separator(true).build()?);
    }
    builder.build()
}

fn matching<T: Copy>(rules: &[(GlobSet, T)], id: &AssetId) -> Option<T> {
    rules
        .iter()
        .rev()
        .find(|(globs, _)| globs.is_match(id.as_str()))
        .map(|(_, value)| *value)
}

fn infer_kind(id: &str) -> Option<AssetKind> {
    use AssetKind::*;

    if is_effect_path(id) {
        return Some(Effect);
    }
    let (_, extension) = id.rsplit_once('.')?;
    Some(match extension {
        "toml" | "csv" if id.starts_with("tables/") => Table,
        "toml" | "csstr" if id.starts_with("strings/") => Strings,
        "luau" if id.starts_with(RULES_PREFIX) => Script,
        "toml" if id.starts_with("profile/") => Profile,
        "ktx2" | "cstexseq" => Texture,
        extension if TextureSource::from_extension(extension).is_some() => Texture,
        "glb" if id.ends_with(".skel.glb") => Skeleton,
        "glb" if id.ends_with(".timeline.glb") => Animation,
        "glb" if id.ends_with(".part.glb") => Part,
        "glb" => Mesh,
        "csclips" => Animation,
        "csplug" => Plug,
        "cschr" => Character,
        "csterrain" => Terrain,
        "csenv" => Environment,
        "csevt" => Events,
        "cszone" | "cszsrv" | "cswalk" => Zone,
        "cslayout" => Layout,
        "ttf" | "otf" | "ttc" | "otc" => Font,
        "opus" | "flac" | "wav" | "ogg" if id.starts_with("music/") => Music,
        "opus" | "flac" | "wav" | "ogg" => Sound,
        _ => return None,
    })
}

fn is_effect_path(id: &str) -> bool {
    [".cseffect", ".csfxplug", ".csglow", ".effect.toml"]
        .iter()
        .any(|suffix| id.ends_with(suffix))
}

#[cfg(test)]
mod tests {
    use super::*;

    // PKG-082 dispatch smoke test for built-in folder kinds.
    #[test]
    fn layout_kind_is_inferred() {
        let id = "ui/example.cslayout".parse().unwrap();
        assert_eq!(FolderRules::default().kind_for(&id), Some(AssetKind::Layout));
    }

    #[test] // ENV-012: a `.csenv` file is an environment asset with the default role `both`.
    fn env_012_csenv_is_an_environment_asset_with_role_both() {
        let rules = FolderRules::default();
        for id in ["env/day.csenv", "zones/field/sky.csenv", "a.csenv"] {
            let id: AssetId = id.parse().unwrap();
            assert_eq!(rules.kind_for(&id), Some(AssetKind::Environment));
            assert_eq!(rules.role_for(&id), Role::Both);
        }
        let other: AssetId = "env/day.csenv.toml".parse().unwrap();
        assert_ne!(rules.kind_for(&other), Some(AssetKind::Environment));
    }

    #[test]
    fn events_kind_and_role_are_inferred_for_global_and_zone_sets() {
        for path in ["events/global.csevt", "zones/example.csevt"] {
            let id = path.parse().unwrap();
            let rules = FolderRules::default();
            assert_eq!(rules.kind_for(&id), Some(AssetKind::Events));
            assert_eq!(rules.role_for(&id), Role::Server);
        }
    }

    // T-FXF-05 covers the four kind and role rules and the precedence of explicit role globs.
    #[test]
    fn t_fxf_05_effect_kind_and_role() {
        #[derive(serde::Deserialize)]
        struct Config {
            kinds: FolderRuleTable,
            roles: FolderRuleTable,
        }
        let config: Config = toml::from_str(
            r#"
                [kinds]
                raw = ["fx/**"]
                [roles]
                server = ["fx/**"]
                both = ["fx/*.csglow"]
            "#,
        )
        .unwrap();
        let configured = FolderRules::new(config.kinds, config.roles).unwrap();
        let defaults = FolderRules::default();
        for (path, role) in [
            ("fx/spark.effect.toml", Role::Server),
            ("fx/spark.cseffect", Role::Server),
            ("fx/spark.csfxplug", Role::Server),
            ("fx/spark.csglow", Role::Both),
        ] {
            let id = path.parse().unwrap();
            assert_eq!(defaults.kind_for(&id), Some(AssetKind::Effect));
            assert_eq!(defaults.role_for(&id), Role::Client);
            assert_eq!(configured.kind_for(&id), Some(AssetKind::Effect));
            assert_eq!(configured.role_for(&id), role);
        }
        let profile_effect = "profile/rules/spark.effect.toml".parse().unwrap();
        assert_eq!(defaults.kind_for(&profile_effect), Some(AssetKind::Effect));
        assert_eq!(defaults.role_for(&profile_effect), Role::Client);
    }

    // T-SVD-01 & ZON-022: .cswalk infers kind zone and defaults to role server.
    #[test]
    fn t_svd_01_walk_grid_kind_and_role() {
        #[derive(serde::Deserialize)]
        struct Config {
            kinds: FolderRuleTable,
            roles: FolderRuleTable,
        }
        let config: Config = toml::from_str(
            r#"
                [kinds]
                raw = ["zones/**"]
                [roles]
                both = ["zones/*.cswalk"]
            "#,
        )
        .unwrap();
        let configured = FolderRules::new(config.kinds, config.roles).unwrap();
        let defaults = FolderRules::default();
        let id = "zones/arena.cswalk".parse().unwrap();
        assert_eq!(defaults.kind_for(&id), Some(AssetKind::Zone));
        assert_eq!(defaults.role_for(&id), Role::Server);
        assert_eq!(configured.kind_for(&id), Some(AssetKind::Zone));
        assert_eq!(configured.role_for(&id), Role::Both);
    }
}
