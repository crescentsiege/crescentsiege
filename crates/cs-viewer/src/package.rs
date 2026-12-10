//! Opening content releases or development folder packages.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cs_pack_core::{
    BlobStore, Channel, Limits, MAX_REALM_FILE_BYTES, MAX_SIGNATURE_FILE_BYTES, Realm, ReleaseHistory,
    ReleaseIdentity, ReleaseManifest, Resolver, SupportedFormats, verify_release,
};

/// Resolved content opened by `cs-viewer`.
#[derive(Debug)]
pub struct OpenedPackage {
    pub origin: PackageOrigin,
    pub resolver: Arc<Resolver>,
}

#[derive(Debug)]
pub enum PackageOrigin {
    Release {
        identity: ReleaseIdentity,
        verified: bool,
    },
    Folder(PathBuf),
}

impl PackageOrigin {
    pub fn trust_label(&self) -> &'static str {
        match self {
            Self::Release { verified: true, .. } => "verified",
            Self::Release { verified: false, .. } => "UNSIGNED",
            Self::Folder(_) => "DEVELOPMENT",
        }
    }
}

impl fmt::Display for PackageOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Release { identity, .. } => {
                write!(
                    f,
                    "{}/{} #{}",
                    identity.realm,
                    identity.channel,
                    identity.release.get()
                )
            }
            Self::Folder(path) => write!(f, "Folder {}", path.display()),
        }
    }
}

/// Errors that can occur when opening content.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("could not read {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("file {path:?} exceeds maximum size of {max_bytes} bytes")]
    FileTooLarge { path: PathBuf, max_bytes: u64 },
    #[error("could not load realm file {path:?}: {source}")]
    Realm {
        path: PathBuf,
        #[source]
        source: Box<cs_pack_core::RealmError>,
    },
    #[error("could not open release history {path:?}: {source}")]
    History {
        path: PathBuf,
        #[source]
        source: Box<cs_pack_core::HistoryError>,
    },
    #[error("could not decode release {path:?}: {source}")]
    ReleaseDecode {
        path: PathBuf,
        #[source]
        source: Box<cs_pack_core::ReleaseError>,
    },
    #[error("release {path:?} declares channel {actual}, expected {expected}")]
    ChannelMismatch {
        path: PathBuf,
        expected: Channel,
        actual: Channel,
    },
    #[error("release verification or resolution failed for {path:?}: {source}")]
    Verify {
        path: PathBuf,
        #[source]
        source: Box<cs_pack_core::VerifyReleaseError>,
    },
    #[error("could not open folder package {path:?}: {source}")]
    Folder {
        path: PathBuf,
        #[source]
        source: Box<dyn std::error::Error>,
    },
}

/// Returns the asset kinds and format versions accepted by the viewer: the shared table
/// `cs_formats::admitted::ADMITTED`, the same one the packer writes from (spec#60).
pub fn supported_formats() -> SupportedFormats {
    cs_engine::assets::supported_formats()
}

/// Opens a signed, verified release using `cs_pack_core::verify_release`.
pub fn open_verified(
    store_dir: &Path,
    realm_file: &Path,
    channel_override: Option<Channel>,
    history_path: &Path,
    limits: Limits,
) -> Result<OpenedPackage, OpenError> {
    let realm_bytes = read_bounded(realm_file, MAX_REALM_FILE_BYTES as u64)?;
    let realm = Realm::parse(&realm_bytes, false).map_err(|source| OpenError::Realm {
        path: realm_file.to_path_buf(),
        source: Box::new(source),
    })?;
    let realm = match channel_override {
        Some(ch) => realm.with_channel(ch),
        None => realm,
    };

    let release_path = release_file_path(store_dir, realm.channel());
    let sig_path = signature_file_path(&release_path);

    let release_bytes = read_bounded(&release_path, release_frame_limit(&limits))?;
    let sig_bytes = read_bounded(&sig_path, MAX_SIGNATURE_FILE_BYTES as u64)?;

    if let Some(parent) = history_path.parent() {
        fs::create_dir_all(parent).map_err(|source| OpenError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let history = ReleaseHistory::open(history_path).map_err(|source| OpenError::History {
        path: history_path.to_path_buf(),
        source: Box::new(source),
    })?;

    let store = BlobStore::new(store_dir, limits);
    let supported = supported_formats();
    let verified = verify_release(&release_bytes, &sig_bytes, &realm, &history, &store, &supported).map_err(
        |source| OpenError::Verify {
            path: release_path.clone(),
            source: Box::new(source),
        },
    )?;

    let identity = verified.identity();
    let manifest = verified.manifest().clone();
    // Re-resolve is unnecessary if we extract the resolver, or resolve from the verified manifest;
    // VerifiedRelease only exposes `&Resolver`, so resolve from the verified manifest cleanly.
    let resolver = Resolver::resolve(&manifest, &store, &supported).map_err(|source| OpenError::Verify {
        path: release_path,
        source: Box::new(source),
    })?;

    tracing::info!(
        realm = %identity.realm,
        channel = %identity.channel,
        release = identity.release.get(),
        "opened verified content release"
    );

    Ok(OpenedPackage {
        origin: PackageOrigin::Release {
            identity,
            verified: true,
        },
        resolver: Arc::new(resolver),
    })
}

/// Opens an unsigned release directly through `Resolver::resolve` for development use.
pub fn open_unsigned(store_dir: &Path, channel: Channel, limits: Limits) -> Result<OpenedPackage, OpenError> {
    tracing::warn!(
        store = %store_dir.display(),
        channel = %channel,
        "opening unsigned release without signature verification (--unsigned); development use only"
    );

    let release_path = release_file_path(store_dir, &channel);
    let release_bytes = read_bounded(&release_path, release_frame_limit(&limits))?;
    let manifest =
        ReleaseManifest::decode_zstd(&release_bytes, &limits).map_err(|source| OpenError::ReleaseDecode {
            path: release_path.clone(),
            source: Box::new(source),
        })?;
    let identity = manifest.identity();
    if identity.channel != channel {
        return Err(OpenError::ChannelMismatch {
            path: release_path,
            expected: channel,
            actual: identity.channel,
        });
    }

    let store = BlobStore::new(store_dir, limits);
    let resolver =
        Resolver::resolve(&manifest, &store, &supported_formats()).map_err(|source| OpenError::Verify {
            path: release_path,
            source: Box::new(source),
        })?;

    tracing::info!(
        realm = %identity.realm,
        channel = %identity.channel,
        release = identity.release.get(),
        "opened unsigned content release"
    );

    Ok(OpenedPackage {
        origin: PackageOrigin::Release {
            identity,
            verified: false,
        },
        resolver: Arc::new(resolver),
    })
}

/// Build the initial snapshot of a developer folder.
pub fn open_folder(path: &Path, limits: Limits) -> Result<OpenedPackage, OpenError> {
    tracing::warn!(folder = %path.display(), "opening folder package in developer mode (--content)");
    let resolver = cs_pack::load_folder(path, None, &limits, &supported_formats()).map_err(|source| {
        OpenError::Folder {
            path: path.to_path_buf(),
            source,
        }
    })?;
    Ok(OpenedPackage {
        origin: PackageOrigin::Folder(path.to_path_buf()),
        resolver: Arc::new(resolver),
    })
}

fn release_file_path(store_dir: &Path, channel: &Channel) -> PathBuf {
    store_dir.join("channels").join(format!("{channel}.release"))
}

fn signature_file_path(release_path: &Path) -> PathBuf {
    let mut path = release_path.as_os_str().to_owned();
    path.push(".sig");
    PathBuf::from(path)
}

fn release_frame_limit(limits: &Limits) -> u64 {
    let max = usize::try_from(limits.max_manifest_size).unwrap_or(isize::MAX as usize);
    zstd::compress_bound(max).min(isize::MAX as usize) as u64
}

fn read_bounded(path: &Path, max_bytes: u64) -> Result<Vec<u8>, OpenError> {
    let file = File::open(path).map_err(|source| OpenError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let meta = file.metadata().map_err(|source| OpenError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if meta.len() > max_bytes {
        return Err(OpenError::FileTooLarge {
            path: path.to_path_buf(),
            max_bytes,
        });
    }
    let mut bytes = Vec::new();
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited.read_to_end(&mut bytes).map_err(|source| OpenError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if bytes.len() as u64 > max_bytes {
        return Err(OpenError::FileTooLarge {
            path: path.to_path_buf(),
            max_bytes,
        });
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU64;

    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use cs_pack_core::AssetKind;
    use cs_pack_core::{
        ClientVersions, PackageAsset, PackageBuilder, ReleasePackage, Role, SecretKey, sign_release,
    };
    use semver::Version;
    use tempfile::TempDir;
    use time::OffsetDateTime;

    use super::*;

    fn build_test_store(signed: bool) -> (TempDir, Option<PathBuf>) {
        let dir = TempDir::new().unwrap();
        let store = BlobStore::new(dir.path(), Limits::default());
        let mut builder = PackageBuilder::new(&store, "viewer.test".parse().unwrap(), Version::new(0, 1, 0));
        builder
            .add_asset(PackageAsset {
                id: "tools/readme.bin".parse().unwrap(),
                kind: AssetKind::Raw,
                format: 1,
                role: Role::Both,
                bytes: b"hello viewer",
                already_compressed: false,
            })
            .unwrap();
        builder
            .add_asset(PackageAsset {
                id: "meshes/cube.glb".parse().unwrap(),
                kind: AssetKind::Mesh,
                format: 1,
                role: Role::Client,
                bytes: b"fake-glb",
                already_compressed: false,
            })
            .unwrap();
        let (manifest, manifest_hash) = builder.build().unwrap();

        let release = ReleaseManifest::new(
            ReleaseIdentity {
                realm: "test-realm".parse().unwrap(),
                channel: Channel::default(),
                release: NonZeroU64::new(1).unwrap(),
            },
            OffsetDateTime::UNIX_EPOCH,
            vec![ReleasePackage {
                name: manifest.name().clone(),
                version: manifest.version().clone(),
                manifest_hash,
            }],
            ClientVersions {
                minimum: Version::new(0, 0, 0),
                recommended: Version::new(0, 0, 0),
            },
        )
        .unwrap();
        let frame = release.encode_zstd(&Limits::default()).unwrap();
        let channels_dir = dir.path().join("channels");
        fs::create_dir_all(&channels_dir).unwrap();
        let release_path = channels_dir.join("live.release");
        fs::write(&release_path, &frame).unwrap();

        let realm_file = if signed {
            let secret = SecretKey::generate().unwrap();
            let sig = sign_release(&frame, &[&secret]).unwrap();
            fs::write(channels_dir.join("live.release.sig"), sig).unwrap();
            let pubkey = secret.public_key();
            let realm_toml = format!(
                concat!(
                    "id = \"test-realm\"\n",
                    "name = \"Test Realm\"\n",
                    "content_url = \"https://content.example.invalid\"\n",
                    "content_keys = [{{ id = \"{}\", key = \"{}\" }}]\n",
                    "build_url = \"https://builds.example.invalid\"\n",
                    "build_keys = []\n",
                    "channel = \"live\"\n",
                    "[login]\n",
                    "host = \"127.0.0.1\"\n",
                    "port = 15100\n",
                ),
                pubkey.id(),
                STANDARD.encode(pubkey.as_bytes()),
            );
            let realm_path = dir.path().join("test-realm.csrealm");
            fs::write(&realm_path, realm_toml).unwrap();
            Some(realm_path)
        } else {
            None
        };

        (dir, realm_file)
    }

    #[test]
    fn opens_unsigned_release() {
        let (dir, _) = build_test_store(false);
        let opened = open_unsigned(dir.path(), Channel::default(), Limits::default()).unwrap();
        assert!(
            matches!(opened.origin, PackageOrigin::Release { identity, verified: false } if identity.realm.as_str() == "test-realm")
        );
        assert_eq!(opened.resolver.assets_for(Role::Both).count(), 2);
    }

    #[test]
    fn opens_verified_release_and_rejects_tampered_bytes() {
        let (dir, realm_file) = build_test_store(true);
        let realm_file = realm_file.unwrap();
        let history = dir.path().join("history.json");

        let opened = open_verified(dir.path(), &realm_file, None, &history, Limits::default()).unwrap();
        assert!(matches!(
            opened.origin,
            PackageOrigin::Release { verified: true, .. }
        ));
        assert_eq!(opened.resolver.assets_for(Role::Both).count(), 2);

        // Flip a byte in the release file and verify rejection (ARCH-030).
        let release_path = dir.path().join("channels").join("live.release");
        let mut tampered = fs::read(&release_path).unwrap();
        tampered[0] ^= 0xff;
        fs::write(&release_path, tampered).unwrap();

        assert!(open_verified(dir.path(), &realm_file, None, &history, Limits::default()).is_err());
    }

    #[test]
    fn arch_030_open_errors_name_the_failing_file_and_origins_show_their_trust() {
        let (dir, realm_file) = build_test_store(true);
        let realm_file = realm_file.unwrap();
        let history = dir.path().join("state/history.json");
        let channels = dir.path().join("channels");

        let verified = open_verified(dir.path(), &realm_file, None, &history, Limits::default()).unwrap();
        assert_eq!(verified.origin.trust_label(), "verified");
        assert_eq!(verified.origin.to_string(), "test-realm/live #1");
        // The history folder is created on first use.
        assert!(dir.path().join("state").is_dir());
        let unsigned = open_unsigned(dir.path(), Channel::default(), Limits::default()).unwrap();
        assert_eq!(unsigned.origin.trust_label(), "UNSIGNED");
        let folder = PackageOrigin::Folder(PathBuf::from("source"));
        assert_eq!(folder.trust_label(), "DEVELOPMENT");
        assert_eq!(folder.to_string(), "Folder source");

        // A channel override reads that channel's release; a release of another channel is refused.
        let beta: Channel = "beta".parse().unwrap();
        let error = open_verified(
            dir.path(),
            &realm_file,
            Some(beta.clone()),
            &history,
            Limits::default(),
        )
        .unwrap_err();
        assert!(
            matches!(&error, OpenError::Io { path, .. } if path.ends_with("channels/beta.release")),
            "{error}"
        );
        fs::copy(channels.join("live.release"), channels.join("beta.release")).unwrap();
        let error = open_unsigned(dir.path(), beta, Limits::default()).unwrap_err();
        assert!(
            matches!(&error, OpenError::ChannelMismatch { actual, .. } if actual.as_str() == "live"),
            "{error}"
        );

        // A release larger than the manifest limit allows is not read.
        let tight = Limits {
            max_manifest_size: 1,
            ..Limits::default()
        };
        let error = open_unsigned(dir.path(), Channel::default(), tight).unwrap_err();
        assert!(matches!(error, OpenError::FileTooLarge { .. }), "{error}");

        let fake = dir.path().join("fake.csrealm");
        fs::write(&fake, "not a realm").unwrap();
        let error = open_verified(dir.path(), &fake, None, &history, Limits::default()).unwrap_err();
        assert!(matches!(error, OpenError::Realm { .. }), "{error}");

        fs::remove_file(channels.join("live.release.sig")).unwrap();
        let error = open_verified(dir.path(), &realm_file, None, &history, Limits::default()).unwrap_err();
        assert!(
            matches!(&error, OpenError::Io { path, .. } if path.ends_with("channels/live.release.sig")),
            "{error}"
        );

        fs::write(channels.join("live.release"), b"not a release").unwrap();
        let error = open_unsigned(dir.path(), Channel::default(), Limits::default()).unwrap_err();
        assert!(matches!(error, OpenError::ReleaseDecode { .. }), "{error}");

        let error = open_folder(&dir.path().join("missing"), Limits::default()).unwrap_err();
        assert!(matches!(error, OpenError::Folder { .. }), "{error}");
    }
}
