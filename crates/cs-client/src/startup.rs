//! Offline launch checks, format reporting and the start-up order (LCH-030, LCH-033, PKG-062, ENG-130).

mod inputs;
mod order;

use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Write},
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime},
};

use cs_engine::assets::{Result, supported_formats};
use cs_formats::admitted::ADMITTED;
use cs_pack_core::{
    BlobHash, BlobStore, Limits, MAX_SIGNATURE_FILE_BYTES, PackageManifest, Realm, ReleaseManifest, Resolver,
    Role, SignatureFile, SupportedFormats,
};
use cs_platform::paths::{RealmId, RealmPaths};
use cs_profile::PROFILE_API;
use semver::Version;

use crate::capture::Content;

pub use inputs::LaunchToken;
use inputs::{MAX_CURRENT_BYTES, MAX_TOKEN_BYTES, parse_current};
pub use order::{StartupStep, StartupTrace};

const TOKEN_LIFETIME: Duration = Duration::from_secs(60);

pub(crate) fn valid_token(cache: &Path, token: Option<&LaunchToken>, now: SystemTime) -> bool {
    token.is_some_and(|token| read_token(cache, now).is_some_and(|stored| token.matches(&stored)))
}

fn read_token(cache: &Path, now: SystemTime) -> Option<LaunchToken> {
    let file = File::open(cache.join("launch-token")).ok()?;
    let metadata = file.metadata().ok()?;
    let age = now.duration_since(metadata.modified().ok()?).ok()?;
    if !metadata.is_file() || age >= TOKEN_LIFETIME {
        return None;
    }
    let bytes = read_bounded(file, MAX_TOKEN_BYTES).ok()?;
    LaunchToken::parse(&bytes)
}

/// The installed realm file, `<settings>/<id>/realm.csrealm` (LCH-030), beside the realm's settings file. ENG-130
/// reads it with the settings file, before the window, for PLAT-013's title.
pub(crate) fn read_realm_file(paths: &RealmPaths, id: &RealmId) -> Result<Realm> {
    let realm = Realm::read(paths.settings().join("realm.csrealm"), false)?;
    if realm.id().as_str() != id.as_str() {
        return Err("installed realm file names a different realm".into());
    }
    Ok(realm)
}

pub(crate) fn open_installed(
    paths: &RealmPaths,
    id: &RealmId,
    verify: bool,
) -> Result<(Realm, Arc<Content>)> {
    let realm = read_realm_file(paths, id)?;

    let cache = paths.cache();
    let marker = read_bounded(File::open(cache.join("current"))?, MAX_CURRENT_BYTES)?;
    let (channel, number) = parse_current(&marker).ok_or("invalid current release marker")?;
    let release_path = cache.join("releases").join(format!("{channel}-{number}.release"));
    let limits = Limits::default();
    let bytes = read_bounded(File::open(&release_path)?, limits.max_manifest_size)?;
    if verify {
        // The pack-core convenience verifier accepts into history. This offline reader
        // uses the same verification and resolution primitives without writing launcher files.
        let sig = read_bounded(
            File::open(release_path.with_extension("release.sig"))?,
            MAX_SIGNATURE_FILE_BYTES as u64,
        )?;
        SignatureFile::parse(&sig)?.verify(&bytes, realm.content_keys())?;
    }
    let release = ReleaseManifest::decode_zstd(&bytes, &limits)?;
    let identity = release.identity();
    if &identity.realm != realm.id() || identity.channel != channel || identity.release != number {
        return Err("signed release identity differs from the realm or current marker".into());
    }
    if verify {
        let build = Version::parse(env!("CARGO_PKG_VERSION"))?;
        if build.cmp_precedence(&release.client().minimum).is_lt() {
            return Err(format!(
                "client {build} is below release minimum {}",
                release.client().minimum
            )
            .into());
        }
    }

    let store = BlobStore::new(cache, limits);
    let formats = installed_formats(&release, &store, verify)?;
    let resolver = Resolver::resolve(&release, &store, &formats)?;
    Ok((
        realm,
        Arc::new(Content::Release {
            resolver: Arc::new(resolver),
            number: number.get(),
            hash: BlobHash::digest(&bytes),
            realm: identity.realm.to_string(),
        }),
    ))
}

fn installed_formats(release: &ReleaseManifest, store: &BlobStore, verify: bool) -> Result<SupportedFormats> {
    let admitted = supported_formats();
    let mut formats = SupportedFormats::new();
    for package in release.packages() {
        let manifest = PackageManifest::read(store, package.manifest_hash)?;
        for entry in manifest.assets() {
            if verify && entry.role != Role::Server && !admitted.supports(entry.kind, entry.format) {
                return Err(format!(
                    "unsupported {} format {} for {}",
                    entry.kind, entry.format, entry.id
                )
                .into());
            }
            // Resolver checks all roles. LCH-033 only requires client and both formats.
            formats.support(entry.kind, 0..=u32::MAX);
        }
    }
    Ok(formats)
}

fn read_bounded(file: File, max: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "launcher file exceeds its size limit",
        ));
    }
    Ok(bytes)
}

/// Emit PKG-062's formats document with the client owner's profile API field.
pub fn write_formats(mut output: impl Write) -> io::Result<()> {
    let kinds: BTreeMap<_, _> = ADMITTED
        .iter()
        .map(|entry| (entry.kind, [entry.oldest, entry.current]))
        .collect();
    serde_json::to_writer(
        &mut output,
        &serde_json::json!({ "format": 1, "kinds": kinds, "profile_api": PROFILE_API.to_string() }),
    )?;
    writeln!(output)
}

/// Exercise the production parsers from the cargo-fuzz package.
#[doc(hidden)]
pub fn fuzz_launcher_inputs(bytes: &[u8]) {
    std::hint::black_box(LaunchToken::parse(bytes).is_some_and(|token| token.matches(&token)));
    std::hint::black_box(parse_current(bytes));
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::fs;

    #[test]
    fn t_lch_05_uses_token_file_mtime_at_the_sixty_second_boundary() {
        let cache = tempfile::tempdir().unwrap();
        let digits = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let token = LaunchToken::parse(digits).unwrap();
        let path = cache.path().join("launch-token");
        fs::write(&path, digits).unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();

        for (age, valid) in [
            (Duration::ZERO, true),
            (TOKEN_LIFETIME - Duration::from_nanos(1), true),
            (TOKEN_LIFETIME, false),
            (TOKEN_LIFETIME + Duration::from_secs(1), false),
        ] {
            assert_eq!(valid_token(cache.path(), Some(&token), modified + age), valid);
        }
        assert!(!valid_token(
            cache.path(),
            Some(&token),
            modified - Duration::from_secs(1)
        ));
        assert_eq!(fs::read(&path).unwrap(), digits);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
    }

    #[test]
    fn lch_030_and_lch_033_reject_malformed_or_unbounded_inputs() {
        for bytes in [
            vec![b'a'; 63],
            vec![b'a'; 65],
            vec![b'A'; 64],
            vec![0xff; 64],
            b"abcd\n".to_vec(),
        ] {
            assert!(LaunchToken::parse(&bytes).is_none());
        }
        for bytes in [
            b"live 1".as_slice(),
            b"live 0\n",
            b"live +1\n",
            b"live 1 extra\n",
            b"live 1\n\n",
            b"../live 1\n",
            b"live 18446744073709551616\n",
            b"abcdefghijklmnopqrstuvwxyz0123456 1\n",
            b"live \xff\n",
            &[b'a'; MAX_CURRENT_BYTES as usize + 1],
        ] {
            assert!(parse_current(bytes).is_none());
        }
        let largest = b"abcdefghijklmnopqrstuvwxyz012345 18446744073709551615\n";
        assert_eq!(parse_current(largest).unwrap().1.get(), u64::MAX);
    }
}
