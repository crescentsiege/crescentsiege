//! Versioned package manifests and the in-memory package builder.

use std::{cmp::Ordering, fmt, str::FromStr};

use semver::{Version, VersionReq};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{
    AssetId, BlobHash, BlobInfo, BlobStore, Error, Limit, Limits,
    blob::decode_frame,
    json::{JsonObject, check_array_count, deserialize_objects, encode_manifest_json},
};

pub const MANIFEST_FORMAT_VERSION: u32 = 2;
const LEGACY_MANIFEST_FORMAT_VERSION: u32 = 1;

/// A nonempty lowercase ASCII package name, using only `[a-z0-9.-]`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PackageName(String);

impl PackageName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PackageName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum PackageNameError {
    #[error("package name is empty")]
    Empty,
    #[error("package name contains invalid character {0:?}")]
    InvalidCharacter(char),
}

impl FromStr for PackageName {
    type Err = PackageNameError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.is_empty() {
            return Err(PackageNameError::Empty);
        }
        if let Some(ch) = value
            .chars()
            .find(|ch| !matches!(ch, 'a'..='z' | '0'..='9' | '.' | '-'))
        {
            return Err(PackageNameError::InvalidCharacter(ch));
        }
        Ok(Self(value.to_owned()))
    }
}

impl Serialize for PackageName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for PackageName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::text::deserialize_parsed(deserializer, "a valid package name")
    }
}

/// An unrecognized asset kind or role.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum UnknownValue {
    #[error("unknown asset kind")]
    AssetKind,
    #[error("unknown asset role")]
    Role,
}

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $value:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $value),+
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = UnknownValue;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                match value {
                    $($value => Ok(Self::$variant)),+,
                    _ => Err(UnknownValue::$name),
                }
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                crate::text::deserialize_parsed(deserializer, stringify!($name))
            }
        }
    };
}

string_enum! {
    /// The content format family of an asset.
    AssetKind {
        Table => "table",
        Strings => "strings",
        Font => "font",
        Texture => "texture",
        Mesh => "mesh",
        Skeleton => "skeleton",
        Animation => "animation",
        Character => "character",
        Part => "part",
        Plug => "plug",
        Terrain => "terrain",
        Zone => "zone",
        Environment => "environment",
        Effect => "effect",
        Layout => "layout",
        Sound => "sound",
        Music => "music",
        Profile => "profile",
        Script => "script",
        Events => "events",
        Raw => "raw",
    }
}

string_enum! {
    /// Which side uses an asset.
    Role {
        Client => "client",
        Server => "server",
        Both => "both",
    }
}

/// A dependency on a semver range of another package.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageDependency {
    pub name: PackageName,
    pub requirement: VersionReq,
}

/// An SPDX licence identifier (PKG-084, STR-024): `[A-Za-z0-9.+-]`, 1 to 64 bytes, for example `OFL-1.1` or
/// `LicenseRef-<name>`. Expressions such as `A OR B` are not identifiers.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Licence(String);

impl Licence {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The maximum length of a licence identifier (PKG-084).
pub const MAX_LICENCE_BYTES: usize = 64;

#[derive(Debug, thiserror::Error)]
#[error("{0:?} is not an SPDX licence identifier ([A-Za-z0-9.+-], 1 to 64 bytes)")]
pub struct LicenceError(String);

impl FromStr for Licence {
    type Err = LicenceError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let valid = !value.is_empty()
            && value.len() <= MAX_LICENCE_BYTES
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'));
        if valid {
            Ok(Self(value.to_owned()))
        } else {
            Err(LicenceError(value.to_owned()))
        }
    }
}

impl<'de> Deserialize<'de> for Licence {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::text::deserialize_parsed(deserializer, "an SPDX licence expression")
    }
}

/// The metadata needed to identify, fetch and verify one asset.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetEntry {
    pub id: AssetId,
    pub hash: BlobHash,
    pub size: u64,
    pub stored_size: u64,
    pub kind: AssetKind,
    pub format: u32,
    pub role: Role,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub licence: Option<Licence>,
}

/// A validated package manifest with entries in asset-ID order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackageManifest(Manifest);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format_version: u32,
    name: PackageName,
    version: Version,
    #[serde(skip_serializing_if = "Option::is_none")]
    profile_api: Option<u32>,
    #[serde(deserialize_with = "deserialize_objects")]
    depends: Vec<PackageDependency>,
    overlays: Vec<PackageName>,
    remove: Vec<AssetId>,
    #[serde(deserialize_with = "deserialize_objects")]
    assets: Vec<AssetEntry>,
}

impl PackageManifest {
    pub const fn format_version(&self) -> u32 {
        self.0.format_version
    }

    pub fn name(&self) -> &PackageName {
        &self.0.name
    }

    pub fn version(&self) -> &Version {
        &self.0.version
    }

    pub const fn profile_api(&self) -> Option<u32> {
        self.0.profile_api
    }

    pub fn depends(&self) -> &[PackageDependency] {
        &self.0.depends
    }

    pub fn overlays(&self) -> &[PackageName] {
        &self.0.overlays
    }

    pub fn remove(&self) -> &[AssetId] {
        &self.0.remove
    }

    pub fn assets(&self) -> &[AssetEntry] {
        &self.0.assets
    }

    pub(crate) fn into_assets(self) -> Vec<AssetEntry> {
        self.0.assets
    }

    /// Whether any asset is under the logical `profile/` prefix.
    pub fn carries_profile(&self) -> bool {
        self.assets()
            .iter()
            .any(|entry| entry.id.as_str().starts_with("profile/"))
    }

    /// Encode compact, canonical manifest JSON. The encoded size is checked before allocation.
    pub fn encode_json(&self, limits: &Limits) -> Result<Vec<u8>, Error> {
        self.check_entry_limits(limits)?;
        encode_manifest_json(&self.0, limits)
    }

    /// Decode UTF-8 JSON, enforcing the versioned schema and configured limits.
    pub fn decode_json(bytes: &[u8], limits: &Limits) -> Result<Self, Error> {
        Limit::ManifestSize.check(bytes.len() as u64, limits.max_manifest_size)?;
        check_array_count(bytes, Limit::AssetsPerPackage, limits.max_assets_per_package)?;
        let mut decoder = serde_json::Deserializer::from_slice(bytes);
        let manifest = Self(JsonObject::deserialize(&mut decoder)?.0);
        decoder.end()?;
        manifest.check_entry_limits(limits)?;
        check_asset_order(manifest.assets().iter().map(|entry| &entry.id))?;
        Ok(manifest)
    }

    /// Decode the zstd frame containing a package manifest.
    pub fn decode_zstd(frame: &[u8], limits: &Limits) -> Result<Self, Error> {
        let mut bytes = Vec::new();
        decode_frame(
            frame,
            None,
            Limit::ManifestSize,
            limits.max_manifest_size,
            Some(&mut bytes),
        )?;
        Self::decode_json(&bytes, limits)
    }

    /// Verify the hash of a stored manifest blob and decode its JSON.
    pub fn read(store: &BlobStore, hash: BlobHash) -> Result<Self, Error> {
        let bytes = store.read_manifest_json(hash)?;
        Self::decode_json(&bytes, store.limits())
    }

    fn check_entry_limits(&self, limits: &Limits) -> Result<(), Error> {
        if !matches!(
            self.format_version(),
            LEGACY_MANIFEST_FORMAT_VERSION | MANIFEST_FORMAT_VERSION
        ) {
            return Err(Error::UnsupportedManifestVersion(self.format_version()));
        }
        Limit::AssetsPerPackage.check(self.assets().len() as u64, limits.max_assets_per_package as u64)?;
        for entry in self.assets() {
            Limit::AssetSize.check(entry.size, limits.max_asset_size)?;
            check_role(&entry.id, entry.kind, entry.role)?;
            if self.format_version() == LEGACY_MANIFEST_FORMAT_VERSION && entry.licence.is_some() {
                return Err(<serde_json::Error as serde::de::Error>::custom(
                    "asset licence metadata requires manifest version 2",
                )
                .into());
            }
        }
        Ok(())
    }
}

fn check_role(id: &AssetId, kind: AssetKind, role: Role) -> Result<(), Error> {
    if kind == AssetKind::Events && role != Role::Server {
        return Err(Error::EventRole(id.clone()));
    }
    Ok(())
}

fn check_asset_order<'a>(ids: impl IntoIterator<Item = &'a AssetId>) -> Result<(), Error> {
    let mut previous: Option<&AssetId> = None;
    for id in ids {
        if let Some(previous) = previous {
            match previous.cmp(id) {
                Ordering::Equal => return Err(Error::DuplicateAssetId(id.clone())),
                Ordering::Greater => return Err(Error::UnsortedAssetId(id.clone())),
                Ordering::Less => {}
            }
        }
        previous = Some(id);
    }
    Ok(())
}

/// An in-memory asset to give to a package builder. The builder borrows its bytes through build.
#[derive(Clone, Debug)]
pub struct PackageAsset<'a> {
    pub id: AssetId,
    pub kind: AssetKind,
    pub format: u32,
    pub role: Role,
    pub bytes: &'a [u8],
    pub already_compressed: bool,
}

/// Collects package metadata and assets, then writes their blobs and canonical manifest.
#[derive(Debug)]
pub struct PackageBuilder<'a, S = &'a BlobStore> {
    storage: S,
    limits: &'a Limits,
    manifest: PackageManifest,
    assets: Vec<(PackageAsset<'a>, Option<Licence>)>,
}

impl<'a> PackageBuilder<'a> {
    pub fn new(store: &'a BlobStore, name: PackageName, version: Version) -> Self {
        Self::with_storage(store, store.limits(), name, version)
    }

    /// Finish the package. Previously published blobs remain reusable if a later write fails.
    pub fn build(self) -> Result<(PackageManifest, BlobHash), Error> {
        let store = self.storage;
        let (manifest, bytes) = self.finish(|bytes, compressed| store.write(bytes, compressed))?;
        let hash = store.write_manifest_json(&bytes)?;
        Ok((manifest, hash))
    }
}

impl<'a> PackageBuilder<'a, ()> {
    /// Assemble and validate a package without writing blobs.
    pub fn in_memory(limits: &'a Limits, name: PackageName, version: Version) -> Self {
        Self::with_storage((), limits, name, version)
    }

    /// Build a manifest for in-memory assets, whose stored bytes are their uncompressed bytes.
    pub fn build_manifest(self) -> Result<(PackageManifest, BlobHash), Error> {
        let (manifest, bytes) = self.finish(|bytes, _| {
            let size = bytes.len() as u64;
            Ok(BlobInfo {
                hash: BlobHash::digest(bytes),
                size,
                stored_size: size,
            })
        })?;
        Ok((manifest, BlobHash::digest(&bytes)))
    }
}

impl<'a, S> PackageBuilder<'a, S> {
    fn with_storage(storage: S, limits: &'a Limits, name: PackageName, version: Version) -> Self {
        Self {
            storage,
            limits,
            manifest: PackageManifest(Manifest {
                format_version: LEGACY_MANIFEST_FORMAT_VERSION,
                name,
                version,
                profile_api: None,
                depends: Vec::new(),
                overlays: Vec::new(),
                remove: Vec::new(),
                assets: Vec::new(),
            }),
            assets: Vec::new(),
        }
    }

    pub fn set_profile_api(&mut self, profile_api: Option<u32>) {
        self.manifest.0.profile_api = profile_api;
    }

    pub fn add_dependency(&mut self, dependency: PackageDependency) {
        self.manifest.0.depends.push(dependency);
    }

    pub fn add_overlay(&mut self, name: PackageName) {
        self.manifest.0.overlays.push(name);
    }

    pub fn add_removal(&mut self, id: AssetId) {
        self.manifest.0.remove.push(id);
    }

    /// Add an asset after checking its byte size and the package asset count.
    pub fn add_asset(&mut self, asset: PackageAsset<'a>) -> Result<(), Error> {
        self.add_asset_with_licence(asset, None)
    }

    /// Add an asset with optional SPDX metadata. A licence makes the resulting manifest version 2.
    pub fn add_asset_with_licence(
        &mut self,
        asset: PackageAsset<'a>,
        licence: Option<Licence>,
    ) -> Result<(), Error> {
        let limits = self.limits;
        check_role(&asset.id, asset.kind, asset.role)?;
        Limit::AssetSize.check(asset.bytes.len() as u64, limits.max_asset_size)?;
        Limit::AssetsPerPackage.check(
            (self.assets.len() as u64).saturating_add(1),
            limits.max_assets_per_package as u64,
        )?;
        self.assets.try_reserve(1)?;
        if licence.is_some() {
            self.manifest.0.format_version = MANIFEST_FORMAT_VERSION;
        }
        self.assets.push((asset, licence));
        Ok(())
    }

    fn finish(
        mut self,
        mut record: impl FnMut(&[u8], bool) -> Result<BlobInfo, Error>,
    ) -> Result<(PackageManifest, Vec<u8>), Error> {
        self.assets
            .sort_unstable_by(|(left, _), (right, _)| left.id.cmp(&right.id));
        check_asset_order(self.assets.iter().map(|(asset, _)| &asset.id))?;
        let entries = &mut self.manifest.0.assets;
        entries.try_reserve_exact(self.assets.len())?;
        for (asset, licence) in self.assets {
            let blob = record(asset.bytes, asset.already_compressed)?;
            entries.push(AssetEntry {
                id: asset.id,
                hash: blob.hash,
                size: blob.size,
                stored_size: blob.stored_size,
                kind: asset.kind,
                format: asset.format,
                role: asset.role,
                licence,
            });
        }
        let bytes = self.manifest.encode_json(self.limits)?;
        Ok((self.manifest, bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_sets_require_a_server_role_in_the_builder_and_manifest() {
        let limits = Limits::default();
        let mut builder = PackageBuilder::in_memory(&limits, "test".parse().unwrap(), Version::new(1, 0, 0));
        let asset = |role| PackageAsset {
            id: "events/global.csevt".parse().unwrap(),
            kind: AssetKind::Events,
            format: 1,
            role,
            bytes: b"format = 1\nevent = []",
            already_compressed: false,
        };
        assert!(matches!(
            builder.add_asset(asset(Role::Both)),
            Err(Error::EventRole(_))
        ));
        builder.add_asset(asset(Role::Server)).unwrap();
        let (manifest, _) = builder.build_manifest().unwrap();
        let json = manifest.encode_json(&limits).unwrap();
        let invalid = String::from_utf8(json)
            .unwrap()
            .replace(r#""role":"server""#, r#""role":"client""#);
        assert!(matches!(
            PackageManifest::decode_json(invalid.as_bytes(), &limits),
            Err(Error::EventRole(_))
        ));
    }

    #[test] // STR-024 and ARCH-012.
    fn licence_round_trip_uses_manifest_v2() {
        let limits = Limits::default();
        let mut builder = PackageBuilder::in_memory(&limits, "test".parse().unwrap(), Version::new(1, 0, 0));
        builder
            .add_asset_with_licence(
                PackageAsset {
                    id: "fonts/test.ttf".parse().unwrap(),
                    kind: AssetKind::Font,
                    format: 1,
                    role: Role::Client,
                    bytes: b"metadata fixture",
                    already_compressed: false,
                },
                Some("OFL-1.1".parse().unwrap()),
            )
            .unwrap();
        let (manifest, _) = builder.build_manifest().unwrap();
        assert_eq!(manifest.format_version(), 2);
        let encoded = manifest.encode_json(&limits).unwrap();
        assert_eq!(PackageManifest::decode_json(&encoded, &limits).unwrap(), manifest);
        let json = String::from_utf8(encoded).unwrap();
        assert!(json.contains(r#""licence":"OFL-1.1""#));
        for invalid in [
            json.replace(r#""format_version":2"#, r#""format_version":1"#),
            json.replace("OFL-1.1", "OFL-1.1 OR MIT"),
        ] {
            assert!(PackageManifest::decode_json(invalid.as_bytes(), &limits).is_err());
        }
    }
}
