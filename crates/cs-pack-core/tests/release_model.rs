use std::{fs, num::NonZeroU64, thread};

use base64::{Engine, engine::general_purpose::STANDARD};
use cs_pack_core::{
    AssetId, AssetKind, BlobStore, Channel, ClientVersions, Error, HistoryError, KeyId, Limit, Limits,
    PackageAsset, PackageBuilder, PackageDependency, PackageManifest, ReadAssetError, Realm, RealmError,
    ReleaseError, ReleaseHistory, ReleaseIdentity, ReleaseManifest, ReleasePackage, Role, SecretKey,
    SignatureFile, SigningError, SupportedFormats, VerifyReleaseError, sign_release, verify_release,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

const CREATED: &str = "2026-01-01T00:00:00Z";
const REALM_TOML: &str = r#"
id = "example"
name = "Example Realm"
content_url = "https://content.example.invalid/store"
build_url = "https://build.example.invalid/"
website = "https://example.invalid/"
support = "https://example.invalid/help?lang=en"
login = { host = "login.example.invalid", port = 1234 }
"#;

fn realm_toml(content: &SecretKey, build: &SecretKey) -> String {
    let key = |secret: &SecretKey| {
        let key = secret.public_key();
        format!(
            "{{ id = \"{}\", key = \"{}\" }}",
            key.id(),
            STANDARD.encode(key.as_bytes())
        )
    };
    format!(
        "{REALM_TOML}\ncontent_keys = [{}]\nbuild_keys = [{}]\n",
        key(content),
        key(build)
    )
}

#[allow(clippy::unwrap_used, reason = "test fixture identities must be valid")]
fn identity(number: u64) -> ReleaseIdentity {
    ReleaseIdentity {
        realm: "example".parse().unwrap(),
        channel: Channel::default(),
        release: NonZeroU64::new(number).unwrap(),
    }
}

#[allow(clippy::unwrap_used, reason = "test fixture releases must be valid")]
fn release(id: ReleaseIdentity, packages: Vec<ReleasePackage>) -> ReleaseManifest {
    ReleaseManifest::new(
        id,
        OffsetDateTime::parse(CREATED, &Rfc3339).unwrap(),
        packages,
        ClientVersions {
            minimum: "1.0.0".parse().unwrap(),
            recommended: "1.1.0".parse().unwrap(),
        },
    )
    .unwrap()
}

#[allow(
    clippy::unwrap_used,
    reason = "test fixture package names and versions must parse"
)]
fn builder<'a>(store: &'a BlobStore, name: &str) -> PackageBuilder<'a> {
    PackageBuilder::new(store, name.parse().unwrap(), "1.0.0".parse().unwrap())
}

#[allow(clippy::unwrap_used, reason = "test fixture packages must build")]
fn build(builder: PackageBuilder<'_>) -> ReleasePackage {
    let (manifest, manifest_hash) = builder.build().unwrap();
    ReleasePackage {
        name: manifest.name().clone(),
        version: manifest.version().clone(),
        manifest_hash,
    }
}

#[allow(clippy::unwrap_used, reason = "test fixture assets must build")]
fn add_asset(builder: &mut PackageBuilder<'_>, id: &str, bytes: &'static [u8], role: Role, format: u32) {
    builder
        .add_asset(PackageAsset {
            id: id.parse().unwrap(),
            kind: AssetKind::Raw,
            format,
            role,
            bytes,
            already_compressed: false,
        })
        .unwrap();
}

fn raw_formats() -> SupportedFormats {
    let mut supported = SupportedFormats::new();
    supported.support(AssetKind::Raw, 1..=2);
    supported
}

#[test]
fn t_pkg_03_signatures_rollback_rotation_and_identity() {
    let dir = tempfile::tempdir().unwrap();
    let history_path = dir.path().join("history.json");
    let history = ReleaseHistory::open(&history_path).unwrap();
    let store = BlobStore::new(dir.path(), Limits::default());
    let old = SecretKey::generate().unwrap();
    let new = SecretKey::generate().unwrap();
    let build_key = SecretKey::generate().unwrap();
    let old_realm = Realm::parse(realm_toml(&old, &build_key).as_bytes(), false).unwrap();
    let new_realm = Realm::parse(realm_toml(&new, &build_key).as_bytes(), false).unwrap();
    let formats = raw_formats();
    let frame = release(identity(8), Vec::new())
        .encode_zstd(store.limits())
        .unwrap();
    let verify = |frame: &[u8], sig: &[u8], realm: &Realm| {
        verify_release(frame, sig, realm, &history, &store, &formats)
    };

    for untrusted in [&new, &build_key] {
        let sig = sign_release(&frame, &[untrusted]).unwrap();
        let Err(VerifyReleaseError::Signature(SigningError::NoTrustedSignature { unknown_key_ids })) =
            verify(&frame, &sig, &old_realm)
        else {
            panic!("an untrusted signature was accepted");
        };
        assert_eq!(unknown_key_ids, [untrusted.public_key().id().clone()].into());
    }

    let build_sig = sign_release(&frame, &[&build_key]).unwrap();
    assert!(
        SignatureFile::parse(&build_sig)
            .unwrap()
            .verify(&frame, old_realm.build_keys().unwrap())
            .is_ok()
    );

    let mut changed = frame.clone();
    *changed.last_mut().unwrap() ^= 1;
    let both = sign_release(&frame, &[&old, &new]).unwrap();
    assert!(matches!(
        verify(&changed, &both, &old_realm),
        Err(VerifyReleaseError::Signature(
            SigningError::NoTrustedSignature { .. }
        ))
    ));
    assert_eq!(
        history.highest(old_realm.id(), old_realm.channel()).unwrap(),
        None
    );

    for (realm, trusted, unknown) in [(&old_realm, &old, &new), (&new_realm, &new, &old)] {
        let accepted = verify(&frame, &both, realm).unwrap();
        assert_eq!(accepted.identity(), identity(8));
        assert_eq!(
            accepted.signatures().verified_key_ids,
            [trusted.public_key().id().clone()].into()
        );
        assert_eq!(
            accepted.signatures().unknown_key_ids,
            [unknown.public_key().id().clone()].into()
        );
    }

    // Reopening the history preserves rollback protection. Equal numbers were accepted above.
    let reopened = ReleaseHistory::open(&history_path).unwrap();
    let lower = release(identity(7), Vec::new())
        .encode_zstd(store.limits())
        .unwrap();
    let lower_sig = sign_release(&lower, &[&new]).unwrap();
    assert!(matches!(
        verify_release(&lower, &lower_sig, &new_realm, &reopened, &store, &formats),
        Err(VerifyReleaseError::History(HistoryError::Rollback { highest, .. })) if highest.get() == 8
    ));

    let mut wrong_realm = identity(9);
    wrong_realm.realm = "different".parse().unwrap();
    let mut wrong_channel = identity(9);
    wrong_channel.channel = "beta".parse().unwrap();
    for id in [wrong_realm, wrong_channel] {
        let frame = release(id.clone(), Vec::new())
            .encode_zstd(store.limits())
            .unwrap();
        let sig = sign_release(&frame, &[&new]).unwrap();
        let result = verify(&frame, &sig, &new_realm);
        if id.realm == *new_realm.id() {
            assert!(matches!(result, Err(VerifyReleaseError::Channel { .. })));
        } else {
            assert!(matches!(result, Err(VerifyReleaseError::Realm { .. })));
        }
        assert_eq!(reopened.highest(&id.realm, &id.channel).unwrap(), None);
    }

    reopened.reset(new_realm.id(), new_realm.channel()).unwrap();
    assert_eq!(
        verify(&lower, &lower_sig, &new_realm).unwrap().identity(),
        identity(7)
    );
}

#[test]
fn t_pkg_03_history_keeps_per_channel_highs_with_concurrent_writers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.json");
    thread::scope(|scope| {
        for number in 1..=12 {
            let path = &path;
            scope.spawn(move || {
                let history = ReleaseHistory::open(path).unwrap();
                if let Err(error) = history.accept(&identity(number)) {
                    assert!(
                        matches!(error, HistoryError::Rollback { highest, .. } if highest.get() > number)
                    );
                }
            });
        }
    });
    let history = ReleaseHistory::open(path).unwrap();
    let live = identity(12);
    let beta = ReleaseIdentity {
        channel: "beta".parse().unwrap(),
        ..identity(1)
    };
    let other = ReleaseIdentity {
        realm: "other".parse().unwrap(),
        ..identity(2)
    };
    history.accept(&beta).unwrap();
    history.accept(&other).unwrap();
    assert_eq!(
        history.highest(&live.realm, &live.channel).unwrap(),
        Some(live.release)
    );
    history.reset(&live.realm, &live.channel).unwrap();
    assert_eq!(history.highest(&live.realm, &live.channel).unwrap(), None);
    assert_eq!(
        history.highest(&beta.realm, &beta.channel).unwrap(),
        Some(beta.release)
    );
    assert_eq!(
        history.highest(&other.realm, &other.channel).unwrap(),
        Some(other.release)
    );
}

#[test]
fn t_pkg_03_secret_pem_round_trip_and_malformed_signatures() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("secret.pem");
    let key = SecretKey::generate().unwrap();
    fs::write(&path, b"replaced by PEM").unwrap();
    key.save(&path).unwrap();
    let contents = fs::read_to_string(&path).unwrap();
    assert!(contents.starts_with("-----BEGIN PRIVATE KEY-----\n"));
    let loaded = SecretKey::load(&path).unwrap();
    assert_eq!(key.public_key(), loaded.public_key());
    assert_eq!(
        format!("{loaded:?}"),
        format!("SecretKey {{ id: {:?}, .. }}", key.public_key().id())
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600);
    }

    let release = b"exact release bytes";
    let good = sign_release(release, &[&loaded]).unwrap();
    assert_eq!(good, sign_release(release, &[&key]).unwrap());
    assert!(
        SignatureFile::parse(&good)
            .unwrap()
            .verify(release, &[key.public_key()])
            .is_ok()
    );
    assert!(matches!(sign_release(release, &[]), Err(SigningError::Empty)));
    for bytes in [
        br#"{"format":2,"signatures":[]}"#.as_slice(),
        br#"{"format":1,"signatures":[]}"#,
        br#"{"format":1,"signatures":[],"extra":0}"#,
        br#"{"format":1,"format":1,"signatures":[]}"#,
        br#"[1,[]]"#,
        b"\xff",
    ] {
        assert!(SignatureFile::parse(bytes).is_err());
    }
    let mut json: serde_json::Value = serde_json::from_slice(&good).unwrap();
    assert!(
        std::str::from_utf8(&good)
            .unwrap()
            .starts_with(r#"{"format":1,"signatures":[{"key_id":"#)
    );
    let signatures = json["signatures"].as_array_mut().unwrap();
    let entry = signatures[0].clone();
    let mut invalid = entry.clone();
    invalid["key_id"] = "0123456789abcdef".into();
    invalid["sig"] = "AA==".into();
    signatures.push(invalid);
    assert!(SignatureFile::parse(&serde_json::to_vec(&json).unwrap()).is_err());
    // A well-formed but invalid signature from one trusted key cannot veto another trusted signer.
    let other = SecretKey::generate().unwrap();
    let mixed = sign_release(release, &[&loaded, &other]).unwrap();
    let mut json: serde_json::Value = serde_json::from_slice(&mixed).unwrap();
    json["signatures"][0]["sig"] = STANDARD.encode([0; 64]).into();
    let report = SignatureFile::parse(&serde_json::to_vec(&json).unwrap())
        .unwrap()
        .verify(release, &[loaded.public_key(), other.public_key()])
        .unwrap();
    assert_eq!(report.verified_key_ids, [other.public_key().id().clone()].into());
    assert!(report.unknown_key_ids.is_empty());
}

#[test]
fn pkg_042_check_refuses_numbers_below_the_accepted_one_without_storing() {
    let dir = tempfile::tempdir().unwrap();
    let history = ReleaseHistory::open(dir.path().join("history.json")).unwrap();
    let live = identity(8);
    history.check(&identity(1)).unwrap();
    history.accept(&live).unwrap();
    assert!(matches!(
        history.check(&identity(7)),
        Err(HistoryError::Rollback { highest, .. }) if highest.get() == 8
    ));
    history.check(&identity(8)).unwrap();
    history.check(&identity(9)).unwrap();
    assert_eq!(
        history.highest(&live.realm, &live.channel).unwrap(),
        Some(live.release)
    );
}

#[cfg(unix)]
#[test]
fn pkg_042_an_unreadable_history_is_an_error_not_an_empty_history() {
    let dir = tempfile::tempdir().unwrap();
    let not_a_directory = dir.path().join("file");
    fs::write(&not_a_directory, b"").unwrap();
    assert!(matches!(
        ReleaseHistory::open(not_a_directory.join("history.json")),
        Err(HistoryError::Io(_))
    ));
}

#[test]
fn pkg_042_history_files_up_to_4_mib_load() {
    const MAX: usize = 4 * 1024 * 1024;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.json");
    let live = identity(1);
    // Trailing whitespace keeps the JSON valid at any size.
    let padded = |size: usize| {
        let mut bytes = br#"{"format":1,"entries":[]}"#.to_vec();
        bytes.resize(size, b' ');
        bytes
    };
    for size in [MAX / 2, MAX] {
        fs::write(&path, padded(size)).unwrap();
        let history = ReleaseHistory::open(&path).unwrap();
        assert_eq!(history.highest(&live.realm, &live.channel).unwrap(), None);
    }
    fs::write(&path, padded(MAX + 1)).unwrap();
    assert!(matches!(
        ReleaseHistory::open(&path),
        Err(HistoryError::TooLarge(size)) if size == MAX + 1
    ));
}

#[test]
fn pkg_042_history_entries_must_be_unique_and_sorted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.json");
    let entry =
        |realm: &str, channel: &str| format!(r#"{{"realm":"{realm}","channel":"{channel}","release":1}}"#);
    let file = |entries: &[String]| format!(r#"{{"format":1,"entries":[{}]}}"#, entries.join(","));
    fs::write(
        &path,
        file(&[
            entry("example", "beta"),
            entry("example", "live"),
            entry("other", "live"),
        ]),
    )
    .unwrap();
    let history = ReleaseHistory::open(&path).unwrap();
    let live = identity(1);
    assert_eq!(
        history.highest(&live.realm, &live.channel).unwrap(),
        Some(live.release)
    );
    for entries in [
        [entry("example", "live"), entry("example", "live")],
        [entry("other", "live"), entry("example", "live")],
    ] {
        fs::write(&path, file(&entries)).unwrap();
        assert!(matches!(
            ReleaseHistory::open(&path),
            Err(HistoryError::InvalidOrder)
        ));
    }
}

#[test]
fn pkg_041_signature_files_up_to_64_kib_parse() {
    const MAX: usize = 64 * 1024;
    let release = b"exact release bytes";
    let keys: Vec<SecretKey> = (0..10).map(|_| SecretKey::generate().unwrap()).collect();
    let signers: Vec<&SecretKey> = keys.iter().collect();
    let signed = sign_release(release, &signers).unwrap();
    assert!(signed.len() > 1024);
    // Trailing whitespace keeps the JSON valid at any size.
    let mut padded = signed;
    padded.resize(MAX, b' ');
    let report = SignatureFile::parse(&padded)
        .unwrap()
        .verify(release, &[keys[0].public_key()])
        .unwrap();
    assert_eq!(
        report.verified_key_ids,
        [keys[0].public_key().id().clone()].into()
    );
    padded.push(b' ');
    assert!(matches!(
        SignatureFile::parse(&padded),
        Err(SigningError::SignatureFileTooLarge(size)) if size == MAX + 1
    ));
}

#[test]
fn pkg_041_key_ids_are_exactly_16_lowercase_hex_digits() {
    let id: KeyId = "0123456789abcdef".parse().unwrap();
    assert_eq!(id.as_str(), "0123456789abcdef");
    for invalid in [
        "",
        "0123",
        "0123456789abcde",
        "0123456789abcdef0",
        "0123456789abcdeF",
        "0123456789abcdeg",
    ] {
        assert!(
            matches!(invalid.parse::<KeyId>(), Err(SigningError::InvalidKeyId)),
            "{invalid}"
        );
    }
}

#[test]
fn pkg_041_signer_count_is_bounded_by_the_signature_file_size() {
    // Every entry has a fixed length: {"format":1,"signatures":[...]} is 28 bytes, each entry 126 plus a comma.
    let release = b"exact release bytes";
    let keys: Vec<SecretKey> = (0..516).map(|_| SecretKey::generate().unwrap()).collect();
    let signers: Vec<&SecretKey> = keys.iter().collect();
    let largest = sign_release(release, &signers[..515]).unwrap();
    assert_eq!(largest.len(), 28 + 515 * 127 - 1);
    assert!(SignatureFile::parse(&largest).is_ok());
    assert!(matches!(
        sign_release(release, &signers),
        Err(SigningError::SignatureFileTooLarge(size)) if size == 28 + 516 * 127 - 1
    ));
}

#[test]
fn pkg_041_extending_signatures_keeps_other_signers_and_replaces_resigned_ones() {
    let release = b"exact release bytes";
    let [first, second, added] = [(); 3].map(|()| SecretKey::generate().unwrap());
    let existing = SignatureFile::parse(&sign_release(release, &[&first, &second]).unwrap()).unwrap();
    let extended = existing.extend_signatures(release, &[&added, &first]).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&extended).unwrap();
    let mut ids: Vec<_> = json["signatures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["key_id"].as_str().unwrap().to_owned())
        .collect();
    ids.sort();
    let mut expected: Vec<_> = [&first, &second, &added]
        .iter()
        .map(|key| key.public_key().id().to_string())
        .collect();
    expected.sort();
    assert_eq!(ids, expected);
    let file = SignatureFile::parse(&extended).unwrap();
    for key in [&first, &second, &added] {
        assert_eq!(
            file.verify(release, &[key.public_key()])
                .unwrap()
                .verified_key_ids,
            [key.public_key().id().clone()].into()
        );
    }
}

#[test]
fn pkg_041_untrusted_signature_errors_list_the_unknown_signers() {
    let release = b"exact release bytes";
    let [first, second] = [(); 2].map(|()| SecretKey::generate().unwrap());
    let file = SignatureFile::parse(&sign_release(release, &[&first, &second]).unwrap()).unwrap();
    let mut ids = [first.public_key().id().clone(), second.public_key().id().clone()];
    ids.sort();
    assert_eq!(
        file.verify(release, &[]).unwrap_err().to_string(),
        format!(
            "no trusted signature verifies; unknown signer IDs: {}, {}",
            ids[0], ids[1]
        )
    );
    // Both signers are known, but neither signature covers these bytes.
    assert_eq!(
        file.verify(b"other bytes", &[first.public_key(), second.public_key()])
            .unwrap_err()
            .to_string(),
        "no trusted signature verifies; unknown signer IDs: none"
    );
}

#[test]
fn pkg_041_secret_key_files_over_4096_bytes_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("secret.pem");
    // At the limit the file is read and parsed; above it, it is refused unread.
    fs::write(&path, vec![b'x'; 4096]).unwrap();
    assert!(matches!(SecretKey::load(&path), Err(SigningError::Pkcs8(_))));
    for size in [4097, 10_000] {
        fs::write(&path, vec![b'x'; size]).unwrap();
        assert!(matches!(
            SecretKey::load(&path),
            Err(SigningError::KeyFileTooLarge)
        ));
    }
}

#[test]
fn realm_fields_defaults_and_limits() {
    let content = SecretKey::generate().unwrap();
    let build = SecretKey::generate().unwrap();
    let toml = realm_toml(&content, &build);
    let realm = Realm::parse(toml.as_bytes(), false).unwrap();
    assert_eq!(realm.id().as_str(), "example");
    assert_eq!(realm.name(), "Example Realm");
    assert_eq!(
        realm.content_url().as_str(),
        "https://content.example.invalid/store"
    );
    assert_eq!(
        realm.build_url().unwrap().as_str(),
        "https://build.example.invalid/"
    );
    assert_eq!(realm.content_keys(), &[content.public_key()]);
    assert_eq!(realm.build_keys().unwrap(), &[build.public_key()]);
    assert_eq!(realm.login().host.to_string(), "login.example.invalid");
    assert_eq!(realm.login().port.get(), 1234);
    assert_eq!(realm.channel().as_str(), "live");
    assert_eq!(realm.website().unwrap().as_str(), "https://example.invalid/");
    assert_eq!(
        realm.support().unwrap().as_str(),
        "https://example.invalid/help?lang=en"
    );
    assert_eq!(
        content.public_key().id().as_str(),
        &blake3::hash(content.public_key().as_bytes()).to_hex().as_str()[..16],
    );

    let path = tempfile::NamedTempFile::new().unwrap();
    let explicit = toml
        .lines()
        .filter(|line| !line.starts_with("website") && !line.starts_with("support"))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(path.path(), format!("{explicit}\nchannel = \"beta-2\"\n")).unwrap();
    let realm = Realm::read(path.path(), false).unwrap();
    assert_eq!(realm.channel().as_str(), "beta-2");
    assert!(realm.website().is_none() && realm.support().is_none());

    fs::write(path.path(), vec![b' '; cs_pack_core::MAX_REALM_FILE_BYTES + 1]).unwrap();
    assert!(matches!(
        Realm::read(path.path(), false),
        Err(RealmError::TooLarge(_))
    ));
    assert!(matches!(Realm::parse(b"\xff", false), Err(RealmError::Utf8(_))));
}

#[test]
fn realm_files_of_exactly_64_kib_parse_and_one_byte_more_is_refused() {
    let key = SecretKey::generate().unwrap();
    let toml = format!("{}#", realm_toml(&key, &key));
    let at_limit = format!(
        "{toml}{}",
        "x".repeat(cs_pack_core::MAX_REALM_FILE_BYTES - toml.len())
    );
    assert_eq!(at_limit.len(), cs_pack_core::MAX_REALM_FILE_BYTES);
    assert_eq!(
        Realm::parse(at_limit.as_bytes(), false).unwrap().id().as_str(),
        "example"
    );
    let over = format!("{at_limit}x");
    assert!(matches!(
        Realm::parse(over.as_bytes(), false),
        Err(RealmError::TooLarge(length)) if length == cs_pack_core::MAX_REALM_FILE_BYTES + 1
    ));
}

#[test]
fn pkg_002_realm_urls_with_a_host_but_another_scheme_are_refused() {
    let key = SecretKey::generate().unwrap();
    let toml = realm_toml(&key, &key);
    for (field, original) in [
        ("content_url", "https://content.example.invalid/store"),
        ("build_url", "https://build.example.invalid/"),
        ("website", "https://example.invalid/\""),
    ] {
        let replacement = if field == "website" {
            "ftp://example.invalid/\""
        } else {
            "ftp://example.invalid/"
        };
        let changed = toml.replace(original, replacement);
        for developer in [false, true] {
            assert!(
                matches!(
                    Realm::parse(changed.as_bytes(), developer),
                    Err(RealmError::InvalidUrl { field: f, reason: "expected an absolute HTTP or HTTPS URL" }) if f == field
                ),
                "{field} developer={developer}"
            );
        }
    }
}

#[test]
fn realm_build_host_pair_is_optional_but_required_together() {
    let key = SecretKey::generate().unwrap();
    let full = realm_toml(&key, &key);
    let path = tempfile::tempdir().unwrap();
    let file = path.path().join("operator-file.csrealm");
    let without = |fields: &[&str]| {
        full.lines()
            .filter(|line| !fields.iter().any(|field| line.starts_with(field)))
            .collect::<Vec<_>>()
            .join("\n")
    };

    let toml = without(&["build_url", "build_keys"]);
    fs::write(&file, toml).unwrap();
    let realm = Realm::read(&file, false).unwrap();
    assert!(realm.build_url().is_none());
    assert!(realm.build_keys().is_none());

    for missing in ["build_url", "build_keys"] {
        let incomplete = without(&[missing]);
        fs::write(&file, &incomplete).unwrap();
        assert!(matches!(
            Realm::read(&file, false),
            Err(RealmError::MissingBuildField { file: reported, field }) if reported == file && field == missing
        ));
        let error = Realm::parse(incomplete.as_bytes(), false)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("example.csrealm") && error.contains(missing),
            "{error}"
        );
    }
}

#[test]
fn realm_crash_url_is_optional_and_follows_pkg_002() {
    let key = SecretKey::generate().unwrap();
    let toml = realm_toml(&key, &key);
    assert!(
        Realm::parse(toml.as_bytes(), false)
            .unwrap()
            .crash_url()
            .is_none()
    );
    let with_crash_url = |url: &str| format!("{toml}\ncrash_url = \"{url}\"\n");
    let https = "https://crash.example.invalid/report?realm=example";
    let input = with_crash_url(https);
    let realm = Realm::parse(input.as_bytes(), false).unwrap();
    assert_eq!(realm.crash_url().unwrap().as_str(), https);

    // Q-899: plain HTTP to a loopback host is allowed in any mode.
    for url in [
        "http://localhost:1234/report",
        "http://127.0.0.1/report",
        "http://[::1]/report",
    ] {
        for developer in [false, true] {
            let input = with_crash_url(url);
            assert_eq!(
                Realm::parse(input.as_bytes(), developer)
                    .unwrap()
                    .crash_url()
                    .unwrap()
                    .as_str(),
                url,
                "{url} developer={developer}"
            );
        }
    }
    // Plain HTTP to any other host only under the developer flag.
    for url in [
        "http://example.invalid/report",
        "http://localhost.example.invalid/report",
    ] {
        let input = with_crash_url(url);
        let error = Realm::parse(input.as_bytes(), false).unwrap_err();
        assert!(error.to_string().contains("crash_url"), "{error}");
        assert_eq!(
            Realm::parse(input.as_bytes(), true)
                .unwrap()
                .crash_url()
                .unwrap()
                .as_str(),
            url
        );
    }
    // Malformed URLs are refused in every mode.
    for url in ["https://user@example.invalid/report", "file:///report", "/report"] {
        for developer in [false, true] {
            let error = Realm::parse(with_crash_url(url).as_bytes(), developer).unwrap_err();
            assert!(error.to_string().contains("crash_url"), "{error}");
        }
    }
    let misspelled = input.replace("crash_url", "crashes_url");
    let error = Realm::parse(misspelled.as_bytes(), false).unwrap_err();
    assert!(matches!(error, RealmError::Toml(_)) && error.to_string().contains("crashes_url"));
}

#[test]
fn realm_tls_pins_parse_and_survive_channel_override() {
    let key = SecretKey::generate().unwrap();
    let pins = [[0xfb; 32], [0xff; 32]];
    let toml = format!(
        "{}\ntls_pins = [\"{}\", \"{}\"]\n",
        realm_toml(&key, &key),
        STANDARD.encode(pins[0]),
        STANDARD.encode(pins[1])
    );
    let path = tempfile::NamedTempFile::new().unwrap();
    fs::write(path.path(), toml).unwrap();
    let realm = Realm::read(path.path(), false).unwrap();
    assert_eq!(realm.tls_pins(), &pins);
    assert_eq!(realm.with_channel("beta".parse().unwrap()).tls_pins(), &pins);
}

#[test]
fn realm_tls_pins_absent_and_empty_are_equivalent() {
    let key = SecretKey::generate().unwrap();
    let toml = realm_toml(&key, &key);
    let absent = Realm::parse(toml.as_bytes(), false).unwrap();
    let empty = Realm::parse(format!("{toml}\ntls_pins = []").as_bytes(), false).unwrap();
    assert!(absent.tls_pins().is_empty());
    assert_eq!(empty, absent);
}

#[test]
fn realm_tls_pins_reject_malformed_entries_with_file_and_index() {
    let key = SecretKey::generate().unwrap();
    let toml = realm_toml(&key, &key);
    let pin = STANDARD.encode([0xff; 32]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("renamed.csrealm");
    for (entry, reason) in [
        ("\"?\"".to_owned(), "invalid padded standard base64"),
        (
            format!("\"{}\"", pin.trim_end_matches('=')),
            "invalid padded standard base64",
        ),
        (
            format!("\"{}\"", pin.replace('/', "_")),
            "invalid padded standard base64",
        ),
        (format!("\"{pin} \""), "invalid padded standard base64"),
        (
            format!("\"{}9=\"", pin.trim_end_matches("8=")),
            "invalid padded standard base64",
        ),
        ("42".to_owned(), "expected a base64 string"),
    ] {
        fs::write(&path, format!("{toml}\ntls_pins = [\"{pin}\", {entry}]\n")).unwrap();
        let error = Realm::read(&path, false).unwrap_err();
        assert!(matches!(error, RealmError::TlsPin { index: 1, .. }));
        let message = error.to_string();
        assert!(message.contains("renamed.csrealm"), "{message}");
        assert!(message.contains("tls_pins[1]"), "{message}");
        assert!(message.contains(reason), "{message}");
    }
}

#[test]
fn realm_tls_pins_reject_wrong_decoded_lengths() {
    let key = SecretKey::generate().unwrap();
    let toml = realm_toml(&key, &key);
    for length in [31, 33] {
        let pin = STANDARD.encode(vec![0; length]);
        let input = format!("{toml}\ntls_pins = [\"{pin}\"]\n");
        let error = Realm::parse(input.as_bytes(), false).unwrap_err();
        assert!(matches!(error, RealmError::TlsPin { index: 0, .. }));
        assert_eq!(
            error.to_string(),
            format!(
                "realm file \"example.csrealm\": invalid tls_pins[0]: expected 32 decoded bytes, got {length}"
            )
        );
    }
}

#[test]
fn realm_tls_pins_enforce_list_limit() {
    let key = SecretKey::generate().unwrap();
    let toml = realm_toml(&key, &key);
    let pin = format!("\"{}\"", STANDARD.encode([0; 32]));
    let with_pins = |count| format!("{toml}\ntls_pins = [{}]\n", vec![pin.as_str(); count].join(", "));
    let at_limit = Realm::parse(with_pins(16).as_bytes(), false).unwrap();
    assert_eq!(at_limit.tls_pins(), &[[0; 32]; 16]);
    let error = Realm::parse(with_pins(17).as_bytes(), false).unwrap_err();
    assert!(matches!(error, RealmError::TooManyTlsPins { count: 17, .. }));
    assert_eq!(
        error.to_string(),
        "realm file \"example.csrealm\": tls_pins has 17 entries, exceeding 16"
    );
}

#[test]
fn realm_rejects_invalid_fields_and_applies_https_policy_to_both_hosts() {
    let content = SecretKey::generate().unwrap();
    let build = SecretKey::generate().unwrap();
    let toml = realm_toml(&content, &build);
    for id in ["", "a1", "Example", "ex_ample", "exámple", &"a".repeat(41)] {
        let invalid = toml.replace("id = \"example\"", &format!("id = \"{id}\""));
        assert!(Realm::parse(invalid.as_bytes(), false).is_err(), "{id}");
    }
    assert!("a-0".parse::<cs_pack_core::RealmId>().is_ok());
    assert!("a".repeat(40).parse::<cs_pack_core::RealmId>().is_ok());
    for unknown in [
        format!("{toml}\nunknown_top = 1"),
        toml.replace("port = 1234", "port = 1234, unknown_login = 1"),
        toml.replace("{ id =", "{ unknown_key_entry = 1, id ="),
    ]
    .iter()
    .zip(["unknown_top", "unknown_login", "unknown_key_entry"])
    {
        let error = Realm::parse(unknown.0.as_bytes(), false).unwrap_err();
        assert!(error.to_string().contains(unknown.1), "{error}");
    }
    for (field, original) in [
        ("content_url", "https://content.example.invalid/store"),
        ("build_url", "https://build.example.invalid/"),
    ] {
        for loopback in [
            "http://localhost:1234/",
            "http://127.10.1.2/",
            "http://[::1]:1234/",
        ] {
            assert!(Realm::parse(toml.replace(original, loopback).as_bytes(), false).is_ok());
        }
        for remote in [
            "http://example.invalid/",
            "http://localhost.example.invalid/",
            "http://192.0.2.1/",
        ] {
            let changed = toml.replace(original, remote);
            assert!(
                matches!(Realm::parse(changed.as_bytes(), false), Err(RealmError::InsecureUrl(f)) if f == field)
            );
            assert!(Realm::parse(changed.as_bytes(), true).is_ok());
        }
        for invalid in [
            "https://alice@localhost/",
            "file:///path",
            "https://example.invalid/?x=y",
            "/relative",
        ] {
            assert!(Realm::parse(toml.replace(original, invalid).as_bytes(), true).is_err());
        }
    }
    for (field, key, other) in [
        ("content_keys", &content, &build),
        ("build_keys", &build, &content),
    ] {
        let public = key.public_key();
        let mismatched = toml.replace(public.id().as_str(), other.public_key().id().as_str());
        assert!(
            matches!(Realm::parse(mismatched.as_bytes(), false), Err(RealmError::KeyIdMismatch { field: f, .. }) if f == field)
        );
        let padded = STANDARD.encode(public.as_bytes());
        let unpadded = toml.replace(&padded, padded.trim_end_matches('='));
        assert!(
            matches!(Realm::parse(unpadded.as_bytes(), false), Err(RealmError::PublicKey { field: f, .. }) if f == field)
        );
    }
    for invalid in [
        toml.replace("port = 1234", "port = 0"),
        toml.replace("port = 1234", "port = 65536"),
        toml.replace("login.example.invalid", "https://example.invalid/"),
        format!("{toml}\nchannel = \"../live\""),
    ] {
        assert!(Realm::parse(invalid.as_bytes(), false).is_err());
    }
}

#[test]
fn release_json_schema_and_pkg_073_limits() {
    let limits = Limits::default();
    let dir = tempfile::tempdir().unwrap();
    let store = BlobStore::new(dir.path(), limits);
    let mut package = build(builder(&store, "base"));
    package.manifest_hash = "0".repeat(64).parse().unwrap();
    let release = release(identity(u64::MAX), vec![package]);
    let json = release.encode_json(&limits).unwrap();
    let golden = concat!(
        r#"{"format_version":1,"realm":"example","channel":"live","release":18446744073709551615,"created":"2026-01-01T00:00:00Z","packages":["#,
        r#"{"name":"base","version":"1.0.0","manifest_hash":"0000000000000000000000000000000000000000000000000000000000000000"}],"#,
        r#""client":{"minimum":"1.0.0","recommended":"1.1.0"}}"#,
    );
    assert_eq!(json, golden.as_bytes());
    let frame = release.encode_zstd(&limits).unwrap();
    assert_eq!(ReleaseManifest::decode_zstd(&frame, &limits).unwrap(), release);
    assert_eq!(ReleaseManifest::decode_json(&json, &limits).unwrap(), release);
    assert!(matches!(
        ReleaseManifest::decode_json(
            golden
                .replace("\"format_version\":1", "\"format_version\":2")
                .as_bytes(),
            &limits
        ),
        Err(ReleaseError::UnsupportedVersion(2))
    ));
    for changed in [
        golden.replace("18446744073709551615", "0"),
        golden.replace("18446744073709551615", "18446744073709551616"),
        golden.replace(CREATED, "2026-01-01T01:00:00+01:00"),
        golden.replace(CREATED, "2026-01-01 00:00:00"),
        golden.replace(
            r#"{"minimum":"1.0.0","recommended":"1.1.0"}"#,
            r#"["1.0.0","1.1.0"]"#,
        ),
        golden.replace(r#""realm":"example""#, r#""realm":"example","realm":"example""#),
    ] {
        assert!(ReleaseManifest::decode_json(changed.as_bytes(), &limits).is_err());
    }

    let zero_packages = Limits {
        max_packages_per_release: 0,
        ..limits
    };
    for result in [
        release.encode_json(&zero_packages).map(|_| ()),
        ReleaseManifest::decode_json(&json, &zero_packages).map(|_| ()),
        ReleaseManifest::decode_zstd(&frame, &zero_packages).map(|_| ()),
    ] {
        assert!(matches!(
            result,
            Err(ReleaseError::Data(Error::LimitExceeded {
                limit: Limit::PackagesPerRelease,
                actual: 1,
                maximum: 0
            }))
        ));
    }
    let small = Limits {
        max_manifest_size: (json.len() - 1) as u64,
        ..limits
    };
    for result in [
        release.encode_json(&small).map(|_| ()),
        ReleaseManifest::decode_json(&json, &small).map(|_| ()),
        ReleaseManifest::decode_zstd(&frame, &small).map(|_| ()),
    ] {
        assert!(matches!(
            result,
            Err(ReleaseError::Data(Error::LimitExceeded {
                limit: Limit::ManifestSize,
                ..
            }))
        ));
    }
    let mut trailing = frame;
    trailing.push(0);
    assert!(matches!(
        ReleaseManifest::decode_zstd(&trailing, &limits),
        Err(ReleaseError::Data(Error::InvalidFrame(_)))
    ));
}

struct Fixture {
    _dir: tempfile::TempDir,
    store: BlobStore,
    history: ReleaseHistory,
    realm: Realm,
    key: SecretKey,
}

#[allow(clippy::unwrap_used, reason = "test fixture setup and signing must succeed")]
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(dir.path(), Limits::default());
        let history = ReleaseHistory::open(dir.path().join("history.json")).unwrap();
        let key = SecretKey::generate().unwrap();
        let build_key = SecretKey::generate().unwrap();
        let realm = Realm::parse(realm_toml(&key, &build_key).as_bytes(), false).unwrap();
        Self {
            _dir: dir,
            store,
            history,
            realm,
            key,
        }
    }

    fn verify(
        &self,
        number: u64,
        stack: Vec<ReleasePackage>,
    ) -> Result<cs_pack_core::VerifiedRelease, VerifyReleaseError> {
        let frame = release(identity(number), stack)
            .encode_zstd(self.store.limits())
            .unwrap();
        let sig = sign_release(&frame, &[&self.key]).unwrap();
        verify_release(
            &frame,
            &sig,
            &self.realm,
            &self.history,
            &self.store,
            &raw_formats(),
        )
    }
}

#[test]
fn pkg_051_admitted_table_sets_each_kinds_inclusive_version_range() {
    let formats = SupportedFormats::from_admitted([("raw", 2, 3), ("texture", 1, 1)]).unwrap();
    for (kind, version, expected) in [
        (AssetKind::Raw, 1, false),
        (AssetKind::Raw, 2, true),
        (AssetKind::Raw, 3, true),
        (AssetKind::Raw, 4, false),
        (AssetKind::Texture, 1, true),
        (AssetKind::Texture, 2, false),
        (AssetKind::Sound, 1, false),
    ] {
        assert_eq!(formats.supports(kind, version), expected, "{kind} {version}");
    }
    assert!(SupportedFormats::from_admitted([("raw", 1, 1), ("not-a-kind", 1, 1)]).is_err());
}

#[test]
fn t_pkg_04_ordered_overlays_remove_replace_and_filter_resolved_assets() {
    let fixture = Fixture::new();
    let mut base = builder(&fixture.store, "base");
    add_asset(&mut base, "replaced", b"old", Role::Client, 1);
    add_asset(&mut base, "removed", b"removed", Role::Client, 1);
    add_asset(&mut base, "shared", b"shared", Role::Both, 1);
    add_asset(&mut base, "private", b"server only", Role::Server, 1);
    let base = build(base);
    let unrelated = build(builder(&fixture.store, "unrelated"));
    let assets = build(builder(&fixture.store, "assets"));

    let mut overlay = builder(&fixture.store, "overlay");
    overlay.add_overlay(base.name.clone());
    overlay.add_overlay(assets.name.clone());
    overlay.add_dependency(PackageDependency {
        name: assets.name.clone(),
        requirement: "^1.0.0".parse().unwrap(),
    });
    for id in ["removed", "absent"] {
        overlay.add_removal(id.parse().unwrap());
    }
    add_asset(&mut overlay, "replaced", b"new", Role::Client, 2);
    add_asset(&mut overlay, "also-shared", b"shared", Role::Client, 1);
    let overlay = build(overlay);
    let verified = fixture
        .verify(1, vec![base, unrelated, assets, overlay.clone()])
        .unwrap();
    let view = verified.resolver();
    let replaced: AssetId = "replaced".parse().unwrap();
    assert_eq!(view.get(&replaced).unwrap().package(), &overlay);
    assert_eq!(view.read(&replaced).unwrap(), b"new");
    assert!(matches!(
        view.read(&"removed".parse().unwrap()),
        Err(ReadAssetError::NotFound(_))
    ));

    let client_ids: Vec<_> = view
        .assets_for(Role::Client)
        .map(|asset| asset.entry().id.as_str())
        .collect();
    assert_eq!(client_ids, ["also-shared", "replaced", "shared"]);
    let server_ids: Vec<_> = view
        .assets_for(Role::Server)
        .map(|asset| asset.entry().id.as_str())
        .collect();
    assert_eq!(server_ids, ["private", "shared"]);
    let client_hashes: Vec<_> = view.asset_blobs_for(Role::Client).map(|blob| blob.hash).collect();
    assert_eq!(
        client_hashes,
        [
            cs_pack_core::BlobHash::digest(b"shared"),
            cs_pack_core::BlobHash::digest(b"new")
        ]
    );
}

#[test]
fn t_pkg_04_rejects_bad_dependencies_formats_profiles_and_overlay_order() {
    let fixture = Fixture::new();
    let store = &fixture.store;
    let a = build(builder(store, "a"));
    let b = build(builder(store, "b"));
    let mut overlay = builder(store, "overlay");
    overlay.add_overlay(a.name.clone());
    overlay.add_overlay(b.name.clone());
    let overlay = build(overlay);
    for stack in [
        vec![b.clone(), a.clone(), overlay.clone()],
        vec![a.clone(), overlay.clone(), b.clone()],
    ] {
        assert!(matches!(
            fixture.verify(5, stack),
            Err(VerifyReleaseError::OverlayOrder { .. })
        ));
    }
    assert!(matches!(
        fixture.verify(5, vec![a.clone(), overlay]),
        Err(VerifyReleaseError::MissingOverlay { .. })
    ));

    let mut dependent = builder(store, "dependent");
    dependent.add_dependency(PackageDependency {
        name: b.name.clone(),
        requirement: ">=2".parse().unwrap(),
    });
    let dependent = build(dependent);
    assert!(matches!(
        fixture.verify(5, vec![dependent.clone()]),
        Err(VerifyReleaseError::Dependency { found: None, .. })
    ));
    assert!(
        matches!(fixture.verify(5, vec![dependent, b]), Err(VerifyReleaseError::Dependency { found: Some(version), .. }) if version == "1.0.0")
    );

    let mut future_assets = builder(store, "assets");
    add_asset(&mut future_assets, "future", b"unknown", Role::Server, 3);
    let future_assets = build(future_assets);
    let mut mask = builder(store, "mask");
    mask.add_removal("future".parse().unwrap());
    let mask = build(mask);
    assert!(matches!(
        fixture.verify(5, vec![future_assets.clone(), mask]),
        Err(VerifyReleaseError::UnsupportedAssetFormat { format: 3, .. })
    ));

    let manifest = PackageManifest::read(store, future_assets.manifest_hash).unwrap();
    let manifest = String::from_utf8(manifest.encode_json(store.limits()).unwrap()).unwrap();
    let unknown_kind = manifest.replace(r#""kind":"raw""#, r#""kind":"future""#);
    let unknown_hash = store.write(unknown_kind.as_bytes(), false).unwrap().hash;
    let unknown_assets = ReleasePackage {
        manifest_hash: unknown_hash,
        ..future_assets
    };
    assert!(matches!(
        fixture.verify(5, vec![unknown_assets]),
        Err(VerifyReleaseError::PackageManifest { source, .. }) if matches!(*source, Error::Json(_))
    ));

    let mut one = builder(store, "one");
    add_asset(&mut one, "profile/config", b"one", Role::Both, 1);
    let mut two = builder(store, "two");
    two.add_removal("profile/config".parse().unwrap());
    add_asset(&mut two, "profile/other", b"two", Role::Both, 1);
    assert!(matches!(
        fixture.verify(5, vec![build(one), build(two)]),
        Err(VerifyReleaseError::MultipleProfiles { .. })
    ));

    assert!(matches!(
        fixture.verify(5, vec![a.clone(), a.clone()]),
        Err(VerifyReleaseError::DuplicatePackage(_))
    ));
    let wrong_name = ReleasePackage {
        name: "wrong".parse().unwrap(),
        ..a.clone()
    };
    let wrong_version = ReleasePackage {
        version: "2.0.0".parse().unwrap(),
        ..a
    };
    assert!(matches!(
        fixture.verify(5, vec![wrong_name]),
        Err(VerifyReleaseError::PackageName { .. })
    ));
    assert!(matches!(
        fixture.verify(5, vec![wrong_version]),
        Err(VerifyReleaseError::PackageVersion { .. })
    ));
    assert_eq!(
        fixture
            .history
            .highest(fixture.realm.id(), fixture.realm.channel())
            .unwrap(),
        None
    );
}

#[test]
fn t_pkg_04_an_overlay_listed_twice_is_out_of_order() {
    let fixture = Fixture::new();
    let a = build(builder(&fixture.store, "a"));
    let mut overlay = builder(&fixture.store, "overlay");
    overlay.add_overlay(a.name.clone());
    overlay.add_overlay(a.name.clone());
    let overlay = build(overlay);
    assert!(matches!(
        fixture.verify(1, vec![a, overlay]),
        Err(VerifyReleaseError::OverlayOrder { expected, .. }) if expected.as_str() == "a"
    ));
}

#[test]
fn t_arch_02_reproducible_package_release_and_verified_reads() {
    let fixture = Fixture::new();
    let second_dir = tempfile::tempdir().unwrap();
    let second_store = BlobStore::new(second_dir.path(), Limits::default());
    let built = [&fixture.store, &second_store].map(|store| {
        let mut package = builder(store, "base");
        add_asset(&mut package, "item", b"synthetic asset", Role::Client, 1);
        let package = build(package);
        let manifest_frame = fs::read(store.blob_path(package.manifest_hash)).unwrap();
        let frame = release(identity(1), vec![package.clone()])
            .encode_zstd(store.limits())
            .unwrap();
        let asset_hash = cs_pack_core::BlobHash::digest(b"synthetic asset");
        let asset_frame = fs::read(store.blob_path(asset_hash)).unwrap();
        let sig = sign_release(&frame, &[&fixture.key]).unwrap();
        (package, manifest_frame, asset_frame, frame, sig)
    });
    let [first, second] = built;
    assert_eq!(first, second);
    let (package, manifest_frame, mut asset_frame, release, sig) = first;
    let verify = || {
        verify_release(
            &release,
            &sig,
            &fixture.realm,
            &fixture.history,
            &fixture.store,
            &raw_formats(),
        )
    };
    let verified = verify().unwrap();
    let id = "item".parse().unwrap();
    assert_eq!(verified.resolver().read(&id).unwrap(), b"synthetic asset");
    *asset_frame.last_mut().unwrap() ^= 1;
    let entry = verified.resolver().get(&id).unwrap().entry();
    fs::write(fixture.store.blob_path(entry.hash), &asset_frame).unwrap();
    assert!(matches!(
        verified.resolver().read(&id),
        Err(ReadAssetError::Blob {
            source: Error::HashMismatch { .. },
            ..
        })
    ));

    let mut damaged = manifest_frame;
    *damaged.last_mut().unwrap() ^= 1;
    let manifest_path = fixture.store.blob_path(package.manifest_hash);
    fs::write(&manifest_path, damaged).unwrap();
    assert!(matches!(
        verify(),
        Err(VerifyReleaseError::PackageManifest { .. })
    ));

    let different = build(builder(&fixture.store, "unrelated"));
    fs::copy(fixture.store.blob_path(different.manifest_hash), manifest_path).unwrap();
    assert!(matches!(
        verify(),
        Err(VerifyReleaseError::PackageManifest { source, .. }) if matches!(*source, Error::HashMismatch { .. })
    ));
}
