//! Canonical release manifests and their signed realm/channel/release identity.

use std::num::NonZeroU64;

use semver::Version;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{
    BlobHash, DEFAULT_COMPRESSION_LEVEL, Error, Limit, Limits, PackageName,
    blob::{decode_frame, encode_frame},
    json::{JsonObject, check_array_count, deserialize_objects, encode_manifest_json},
    realm::{Channel, RealmId},
};

pub const RELEASE_FORMAT_VERSION: u32 = 1;

/// The identity the client and server compare for a realm's content release.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseIdentity {
    pub realm: RealmId,
    pub channel: Channel,
    pub release: NonZeroU64,
}

/// A package pinned by name, semver and the hash of its uncompressed manifest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleasePackage {
    pub name: PackageName,
    pub version: Version,
    pub manifest_hash: BlobHash,
}

/// The minimum and recommended client build versions, as semver.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientVersions {
    pub minimum: Version,
    pub recommended: Version,
}

/// A release manifest with packages in bottom-to-top overlay order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleaseManifest(ReleaseV1);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseV1 {
    format_version: u32,
    realm: RealmId,
    channel: Channel,
    release: NonZeroU64,
    #[serde(
        serialize_with = "serialize_created",
        deserialize_with = "deserialize_created"
    )]
    created: OffsetDateTime,
    #[serde(deserialize_with = "deserialize_objects")]
    packages: Vec<ReleasePackage>,
    #[serde(deserialize_with = "deserialize_client")]
    client: ClientVersions,
}

fn serialize_created<S: Serializer>(created: &OffsetDateTime, serializer: S) -> Result<S::Ok, S::Error> {
    let timestamp = created.format(&Rfc3339).map_err(serde::ser::Error::custom)?;
    serializer.serialize_str(&timestamp)
}

fn deserialize_created<'de, D: Deserializer<'de>>(deserializer: D) -> Result<OffsetDateTime, D::Error> {
    let timestamp = String::deserialize(deserializer)?;
    let created = OffsetDateTime::parse(&timestamp, &Rfc3339).map_err(serde::de::Error::custom)?;
    if !created.offset().is_utc() {
        return Err(serde::de::Error::custom("created timestamp must be UTC"));
    }
    Ok(created)
}

fn deserialize_client<'de, D: Deserializer<'de>>(deserializer: D) -> Result<ClientVersions, D::Error> {
    JsonObject::deserialize(deserializer).map(|JsonObject(client)| client)
}

impl ReleaseManifest {
    /// Construct a release with a caller-supplied UTC timestamp representable in RFC 3339.
    pub fn new(
        identity: ReleaseIdentity,
        created: OffsetDateTime,
        packages: Vec<ReleasePackage>,
        client: ClientVersions,
    ) -> Result<Self, ReleaseError> {
        if !created.offset().is_utc() || !(0..=9999).contains(&created.year()) {
            return Err(ReleaseError::InvalidCreated);
        }
        Ok(Self(ReleaseV1 {
            format_version: RELEASE_FORMAT_VERSION,
            realm: identity.realm,
            channel: identity.channel,
            release: identity.release,
            created,
            packages,
            client,
        }))
    }

    pub const fn format_version(&self) -> u32 {
        self.0.format_version
    }

    pub fn identity(&self) -> ReleaseIdentity {
        ReleaseIdentity {
            realm: self.0.realm.clone(),
            channel: self.0.channel.clone(),
            release: self.0.release,
        }
    }

    pub const fn created(&self) -> OffsetDateTime {
        self.0.created
    }

    pub fn packages(&self) -> &[ReleasePackage] {
        &self.0.packages
    }

    pub fn client(&self) -> &ClientVersions {
        &self.0.client
    }

    /// Encode compact UTF-8 JSON in the version-1 member order.
    pub fn encode_json(&self, limits: &Limits) -> Result<Vec<u8>, ReleaseError> {
        self.check_limits(limits)?;
        Ok(encode_manifest_json(&self.0, limits)?)
    }

    /// Decode a release JSON object, enforcing manifest size and package count limits.
    pub fn decode_json(bytes: &[u8], limits: &Limits) -> Result<Self, ReleaseError> {
        Limit::ManifestSize.check(bytes.len() as u64, limits.max_manifest_size)?;
        check_array_count(bytes, Limit::PackagesPerRelease, limits.max_packages_per_release)?;
        let JsonObject(manifest) = serde_json::from_slice(bytes)?;
        let manifest = Self(manifest);
        if manifest.format_version() != RELEASE_FORMAT_VERSION {
            return Err(ReleaseError::UnsupportedVersion(manifest.format_version()));
        }
        Ok(manifest)
    }

    /// Encode the bytes to publish as `<channel>.release`, using the default blob encoder.
    pub fn encode_zstd(&self, limits: &Limits) -> Result<Vec<u8>, ReleaseError> {
        let json = self.encode_json(limits)?;
        let mut frame = Vec::new();
        encode_frame(&json, DEFAULT_COMPRESSION_LEVEL, &mut frame)?;
        Ok(frame)
    }

    /// Decode a single zstd frame containing release JSON. This step does not authenticate it.
    pub fn decode_zstd(frame: &[u8], limits: &Limits) -> Result<Self, ReleaseError> {
        let mut json = Vec::new();
        decode_frame(
            frame,
            None,
            Limit::ManifestSize,
            limits.max_manifest_size,
            Some(&mut json),
        )?;
        Self::decode_json(&json, limits)
    }

    fn check_limits(&self, limits: &Limits) -> Result<(), Error> {
        Limit::PackagesPerRelease.check(
            self.packages().len() as u64,
            limits.max_packages_per_release as u64,
        )
    }
}

/// A release manifest failed to encode or decode.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ReleaseError {
    #[error("created timestamp must be UTC and have a four-digit RFC 3339 year")]
    InvalidCreated,
    #[error("unsupported release manifest format version {0}")]
    UnsupportedVersion(u32),
    #[error("invalid release manifest JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid release manifest data: {0}")]
    Data(#[source] Error),
}

impl From<Error> for ReleaseError {
    fn from(error: Error) -> Self {
        match error {
            Error::Json(error) => Self::Json(error),
            other => Self::Data(other),
        }
    }
}
