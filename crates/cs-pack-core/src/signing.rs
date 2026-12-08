//! Ed25519 key management and detached release signatures.

use std::{
    collections::BTreeSet,
    fmt,
    fs::File,
    io,
    path::Path,
    str::{self, FromStr},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{
    Signature, Signer, SigningKey, VerifyingKey,
    pkcs8::{DecodePrivateKey, EncodePrivateKey, spki::der::pem::LineEnding},
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zeroize::Zeroizing;

use crate::{
    files::{atomic_write, read_limited},
    json::{JsonObject, deserialize_objects},
    text::deserialize_parsed,
};

pub const SIGNATURE_FORMAT: u32 = 1;
pub const MAX_SIGNATURE_FILE_BYTES: usize = 64 * 1024;
const MAX_KEY_FILE_BYTES: u64 = 4096;

/// The first 16 lowercase hexadecimal digits of BLAKE3 of a public key.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct KeyId(String);

impl KeyId {
    pub fn for_public_key(bytes: &[u8; 32]) -> Self {
        Self(blake3::hash(bytes).to_hex().chars().take(16).collect())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for KeyId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for KeyId {
    type Err = SigningError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() == 16
            && value
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Ok(Self(value.to_owned()));
        }
        Err(SigningError::InvalidKeyId)
    }
}

impl<'de> Deserialize<'de> for KeyId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserialize_parsed(deserializer, "a 16-digit lowercase hexadecimal key ID")
    }
}

/// An Ed25519 public key and its derived ID.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrustedKey {
    id: KeyId,
    key: VerifyingKey,
}

impl TrustedKey {
    pub fn from_bytes(bytes: [u8; 32]) -> Result<Self, SigningError> {
        let key = VerifyingKey::from_bytes(&bytes).map_err(SigningError::PublicKey)?;
        if key.is_weak() {
            return Err(SigningError::WeakPublicKey);
        }
        Ok(Self {
            id: KeyId::for_public_key(&bytes),
            key,
        })
    }

    pub fn id(&self) -> &KeyId {
        &self.id
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        self.key.as_bytes()
    }
}

/// An Ed25519 private signing key. Its Debug representation contains only the public key ID.
pub struct SecretKey(SigningKey);

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretKey")
            .field("id", self.public_key().id())
            .finish_non_exhaustive()
    }
}

impl SecretKey {
    /// Generate a signing key with operating-system randomness.
    pub fn generate() -> Result<Self, SigningError> {
        let mut seed = Zeroizing::new([0; 32]);
        getrandom::fill(seed.as_mut()).map_err(SigningError::Random)?;
        Ok(Self(SigningKey::from_bytes(&seed)))
    }

    /// Read an unencrypted PKCS#8 PEM file.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, SigningError> {
        let mut pem = Zeroizing::new(Vec::with_capacity(MAX_KEY_FILE_BYTES as usize + 1));
        read_limited(File::open(path)?, MAX_KEY_FILE_BYTES, &mut pem)?;
        if pem.len() as u64 > MAX_KEY_FILE_BYTES {
            return Err(SigningError::KeyFileTooLarge);
        }
        let pem = str::from_utf8(&pem).map_err(SigningError::KeyFileUtf8)?;
        SigningKey::from_pkcs8_pem(pem)
            .map(Self)
            .map_err(SigningError::Pkcs8)
    }

    /// Atomically write an unencrypted PKCS#8 PEM file, replacing any existing file.
    /// The new file has mode 0600 on Unix.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), SigningError> {
        let pem = self.0.to_pkcs8_pem(LineEnding::LF).map_err(SigningError::Pkcs8)?;
        atomic_write(path.as_ref(), pem.as_bytes())?;
        Ok(())
    }

    pub fn public_key(&self) -> TrustedKey {
        let key = self.0.verifying_key();
        TrustedKey {
            id: KeyId::for_public_key(key.as_bytes()),
            key,
        }
    }
}

/// A parsed version-1 detached signature file.
#[derive(Clone, Debug)]
pub struct SignatureFile(SignaturesV1);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SignaturesV1 {
    format: u32,
    #[serde(deserialize_with = "deserialize_objects")]
    signatures: Vec<SignatureEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SignatureEntry {
    key_id: KeyId,
    #[serde(
        serialize_with = "serialize_signature",
        deserialize_with = "deserialize_signature"
    )]
    sig: [u8; 64],
}

fn serialize_signature<S: Serializer>(bytes: &[u8; 64], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&STANDARD.encode(bytes))
}

fn deserialize_signature<'de, D: Deserializer<'de>>(deserializer: D) -> Result<[u8; 64], D::Error> {
    let value = String::deserialize(deserializer)?;
    decode_base64(&value).map_err(serde::de::Error::custom)
}

pub(crate) fn decode_base64<const N: usize>(value: &str) -> Result<[u8; N], SigningError> {
    let decoded = STANDARD.decode(value).map_err(SigningError::Base64)?;
    decoded
        .try_into()
        .map_err(|bytes: Vec<u8>| SigningError::DecodedLength {
            expected: N,
            actual: bytes.len(),
        })
}

impl SignatureFile {
    /// Parse a nonempty signature file, validating every entry, including unknown signers.
    pub fn parse(bytes: &[u8]) -> Result<Self, SigningError> {
        check_signature_size(bytes.len())?;
        // serde_json can accept byte sequences in ignored members, so check the file as UTF-8.
        str::from_utf8(bytes).map_err(SigningError::SignatureUtf8)?;
        let JsonObject(file): JsonObject<SignaturesV1> = serde_json::from_slice(bytes)?;
        if file.format != SIGNATURE_FORMAT {
            return Err(SigningError::UnsupportedFormat(file.format));
        }
        if file.signatures.is_empty() {
            return Err(SigningError::Empty);
        }
        Ok(Self(file))
    }

    /// Verify the exact release bytes. At least one of the supplied keys must verify.
    pub fn verify(&self, release: &[u8], keys: &[TrustedKey]) -> Result<SignatureReport, SigningError> {
        let mut report = SignatureReport::default();
        for entry in &self.0.signatures {
            if report.verified_key_ids.contains(&entry.key_id)
                || report.unknown_key_ids.contains(&entry.key_id)
            {
                continue;
            }
            let mut candidates = keys.iter().filter(|key| key.id() == &entry.key_id).peekable();
            if candidates.peek().is_none() {
                report.unknown_key_ids.insert(entry.key_id.clone());
            } else {
                let signature = Signature::from_bytes(&entry.sig);
                if candidates.any(|key| key.key.verify_strict(release, &signature).is_ok()) {
                    report.verified_key_ids.insert(entry.key_id.clone());
                }
            }
        }
        if report.verified_key_ids.is_empty() {
            return Err(SigningError::NoTrustedSignature {
                unknown_key_ids: report.unknown_key_ids,
            });
        }
        Ok(report)
    }

    /// Preserve existing entries for other keys and add signatures over the supplied release.
    /// The caller must supply the same release bytes as the existing signers used.
    pub fn extend_signatures(mut self, release: &[u8], keys: &[&SecretKey]) -> Result<Vec<u8>, SigningError> {
        let new = sign_entries(release, keys)?;
        let replacing: BTreeSet<_> = new.iter().map(|entry| &entry.key_id).collect();
        self.0
            .signatures
            .retain(|entry| !replacing.contains(&entry.key_id));
        self.0.signatures.extend(new);
        encode_signatures(&self.0)
    }
}

fn check_signature_size(size: usize) -> Result<(), SigningError> {
    if size > MAX_SIGNATURE_FILE_BYTES {
        return Err(SigningError::SignatureFileTooLarge(size));
    }
    Ok(())
}

/// Sign the exact supplied bytes with every provided key and return compact version-1 JSON.
pub fn sign_release(release: &[u8], keys: &[&SecretKey]) -> Result<Vec<u8>, SigningError> {
    encode_signatures(&SignaturesV1 {
        format: SIGNATURE_FORMAT,
        signatures: sign_entries(release, keys)?,
    })
}

fn sign_entries(release: &[u8], keys: &[&SecretKey]) -> Result<Vec<SignatureEntry>, SigningError> {
    if keys.is_empty() {
        return Err(SigningError::Empty);
    }
    check_entry_count(keys.len())?;
    Ok(keys
        .iter()
        .map(|key| SignatureEntry {
            key_id: key.public_key().id,
            sig: key.0.sign(release).to_bytes(),
        })
        .collect())
}

fn encode_signatures(file: &SignaturesV1) -> Result<Vec<u8>, SigningError> {
    check_entry_count(file.signatures.len())?;
    Ok(serde_json::to_vec(file)?)
}

fn check_entry_count(count: usize) -> Result<(), SigningError> {
    // A key ID and a padded 64-byte signature have fixed JSON lengths.
    const EMPTY_FILE_BYTES: usize = br#"{"format":1,"signatures":[]}"#.len();
    const ENTRY_BYTES: usize = br#"{"key_id":"","sig":""}"#.len() + 16 + 88;
    check_signature_size(
        EMPTY_FILE_BYTES.saturating_add(count.saturating_mul(ENTRY_BYTES + 1).saturating_sub(1)),
    )
}

/// Distinct signer IDs, in lexicographic order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SignatureReport {
    pub verified_key_ids: BTreeSet<KeyId>,
    pub unknown_key_ids: BTreeSet<KeyId>,
}

fn display_key_ids(ids: &BTreeSet<KeyId>) -> String {
    if ids.is_empty() {
        "none".to_owned()
    } else {
        ids.iter().map(KeyId::as_str).collect::<Vec<_>>().join(", ")
    }
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SigningError {
    #[error("key ID must be 16 lowercase hexadecimal digits")]
    InvalidKeyId,
    #[error("invalid Ed25519 public key: {0}")]
    PublicKey(#[source] ed25519_dalek::SignatureError),
    #[error("weak Ed25519 public key")]
    WeakPublicKey,
    #[error("invalid padded standard base64: {0}")]
    Base64(#[source] base64::DecodeError),
    #[error("expected {expected} decoded bytes, got {actual}")]
    DecodedLength { expected: usize, actual: usize },
    #[error("could not generate an Ed25519 key: {0}")]
    Random(#[source] getrandom::Error),
    #[error("key file I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("secret key file exceeds 4096 bytes")]
    KeyFileTooLarge,
    #[error("secret key file is not UTF-8: {0}")]
    KeyFileUtf8(#[source] str::Utf8Error),
    #[error("invalid Ed25519 PKCS#8 key: {0}")]
    Pkcs8(#[source] ed25519_dalek::pkcs8::Error),
    #[error("signature file is {0} bytes, exceeding 65536 bytes")]
    SignatureFileTooLarge(usize),
    #[error("signature file is not UTF-8: {0}")]
    SignatureUtf8(#[source] str::Utf8Error),
    #[error("invalid signature JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported signature file format {0}")]
    UnsupportedFormat(u32),
    #[error("at least one release signature is required")]
    Empty,
    #[error("no trusted signature verifies; unknown signer IDs: {}", display_key_ids(.unknown_key_ids))]
    NoTrustedSignature { unknown_key_ids: BTreeSet<KeyId> },
}
