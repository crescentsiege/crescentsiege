//! Build, sign, verify and resolve content releases and their content-addressed packages.
//!
//! Specified by spec/specs/10-content-model.md (`PKG-*`) and 02-architecture §4. Must build without GPU,
//! windowing or audio dependencies (ARCH-010). Any change to the public interface or file output is a
//! format change (ARCH-012): bump the format version and record it in `CHANGELOG.md`.

pub mod asset_id;
pub mod blob;
pub mod folder;
pub mod history;
pub mod limits;
pub mod package;
pub mod realm;
pub mod release;
pub mod resolver;
pub mod signing;

mod files;
mod json;
mod shown;
mod text;

pub use asset_id::{AssetId, AssetIdError};
pub use blob::{BlobHash, BlobHashError, BlobInfo, BlobStore, DEFAULT_COMPRESSION_LEVEL};
pub use folder::{FolderRuleTable, FolderRules, FolderRulesError};
pub use history::{HistoryError, ReleaseHistory};
pub use limits::{Limit, Limits};
pub use package::{
    AssetEntry, AssetKind, MANIFEST_FORMAT_VERSION, PackageAsset, PackageBuilder, PackageDependency,
    PackageManifest, PackageName, PackageNameError, Role, UnknownValue,
};

pub use realm::{Channel, IdentifierError, Login, MAX_REALM_FILE_BYTES, Realm, RealmError, RealmId};
pub use release::{
    ClientVersions, RELEASE_FORMAT_VERSION, ReleaseError, ReleaseIdentity, ReleaseManifest, ReleasePackage,
};
pub use resolver::{
    ReadAssetError, ResolvedAsset, Resolver, SupportedFormats, VerifiedRelease, VerifyReleaseError,
    verify_release,
};
pub use shown::{Shown, shown};
pub use signing::{
    KeyId, MAX_SIGNATURE_FILE_BYTES, SIGNATURE_FORMAT, SecretKey, SignatureFile, SignatureReport,
    SigningError, TrustedKey, sign_release,
};

/// An error building, encoding or reading a package or blob.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("{limit} is {actual}, exceeding the configured limit of {maximum}")]
    LimitExceeded { limit: Limit, actual: u64, maximum: u64 },
    #[error("invalid zstd frame: {0}")]
    InvalidFrame(&'static str),
    #[error("uncompressed size mismatch: expected {expected}, found {actual}")]
    SizeMismatch { expected: u64, actual: u64 },
    #[error("stored size mismatch: expected {expected}, found {actual}")]
    StoredSizeMismatch { expected: u64, actual: u64 },
    #[error("blob hash mismatch: expected {expected}, found {actual}")]
    HashMismatch { expected: BlobHash, actual: BlobHash },
    #[error("unsupported package manifest format version {0}")]
    UnsupportedManifestVersion(u32),
    #[error("{0}: event sets require role server")]
    EventRole(AssetId),
    #[error("duplicate asset ID {0}")]
    DuplicateAssetId(AssetId),
    #[error("asset ID {0} is out of order")]
    UnsortedAssetId(AssetId),
    #[error("compression level {0} is outside the zstd encoder's supported range")]
    CompressionLevel(i32),
    #[error("invalid package manifest JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("blob I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not reserve memory for package data: {0}")]
    Allocation(#[from] std::collections::TryReserveError),
}
