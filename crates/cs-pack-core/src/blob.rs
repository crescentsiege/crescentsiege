//! BLAKE3-addressed storage for single-frame zstd blobs.

use std::{
    fmt,
    fs::{self, File},
    io::{self, BufRead, BufReader, Cursor, Read, Write},
    path::{Path, PathBuf},
    str::FromStr,
};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use tempfile::NamedTempFile;
use zstd::stream::{read::Decoder, write::Encoder};

use crate::{AssetEntry, Error, Limit, Limits};

pub const DEFAULT_COMPRESSION_LEVEL: i32 = 19;
const ALREADY_COMPRESSED_LEVEL: i32 = 1;
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
const MAX_FRAME_HEADER_SIZE: u64 = 18;

/// BLAKE3 of the uncompressed bytes. The text form is 64 lowercase hex digits.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct BlobHash(blake3::Hash);

impl BlobHash {
    pub fn digest(bytes: &[u8]) -> Self {
        Self(blake3::hash(bytes))
    }

    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(blake3::Hash::from_bytes(bytes))
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        self.0.as_bytes()
    }
}

impl fmt::Display for BlobHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum BlobHashError {
    #[error("expected 64 hex digits for a blob hash, found {0} bytes")]
    Length(usize),
    #[error("a blob hash must consist of lowercase hexadecimal digits")]
    InvalidDigit,
}

impl FromStr for BlobHash {
    type Err = BlobHashError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() != 64 {
            return Err(BlobHashError::Length(value.len()));
        }
        if !value.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(BlobHashError::InvalidDigit);
        }
        blake3::Hash::from_hex(value)
            .map(Self)
            .map_err(|_| BlobHashError::InvalidDigit)
    }
}

impl Serialize for BlobHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.0.to_hex().as_str())
    }
}

impl<'de> Deserialize<'de> for BlobHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::text::deserialize_parsed(deserializer, "a lowercase BLAKE3 hash")
    }
}

/// The identity and both sizes of a blob accepted by the store.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlobInfo {
    pub hash: BlobHash,
    pub size: u64,
    pub stored_size: u64,
}

/// A directory containing a `blobs/` tree. Published blobs are immutable.
#[derive(Clone, Debug)]
pub struct BlobStore {
    root: PathBuf,
    limits: Limits,
    compression_level: i32,
}

impl BlobStore {
    pub fn new(root: impl Into<PathBuf>, limits: Limits) -> Self {
        Self {
            root: root.into(),
            limits,
            compression_level: DEFAULT_COMPRESSION_LEVEL,
        }
    }

    pub fn with_compression_level(mut self, level: i32) -> Result<Self, Error> {
        if !zstd::compression_level_range().contains(&level) {
            return Err(Error::CompressionLevel(level));
        }
        self.compression_level = level;
        Ok(self)
    }

    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    pub fn blob_path(&self, hash: BlobHash) -> PathBuf {
        let hex = hash.0.to_hex();
        let prefix: String = hex.as_str().chars().take(2).collect();
        self.root.join("blobs").join(prefix).join(hex.as_str())
    }

    /// Store asset bytes, reusing a verified frame if the hash is already present.
    pub fn write(&self, bytes: &[u8], already_compressed: bool) -> Result<BlobInfo, Error> {
        let level = if already_compressed {
            ALREADY_COMPRESSED_LEVEL
        } else {
            self.compression_level
        };
        self.write_blob(bytes, level, Limit::AssetSize, self.limits.max_asset_size)
    }

    /// Read and verify an asset using its expected uncompressed size.
    pub fn read(&self, hash: BlobHash, expected_size: u64) -> Result<Vec<u8>, Error> {
        self.read_blob(
            hash,
            Some(expected_size),
            None,
            Limit::AssetSize,
            self.limits.max_asset_size,
        )
    }

    /// Read and verify an asset against its full manifest entry.
    pub fn read_asset(&self, entry: &AssetEntry) -> Result<Vec<u8>, Error> {
        self.read_blob(
            entry.hash,
            Some(entry.size),
            Some(entry.stored_size),
            Limit::AssetSize,
            self.limits.max_asset_size,
        )
    }

    pub(crate) fn write_manifest_json(&self, bytes: &[u8]) -> Result<BlobHash, Error> {
        self.write_blob(
            bytes,
            self.compression_level,
            Limit::ManifestSize,
            self.limits.max_manifest_size,
        )
        .map(|info| info.hash)
    }

    pub(crate) fn read_manifest_json(&self, hash: BlobHash) -> Result<Vec<u8>, Error> {
        self.read_blob(
            hash,
            None,
            None,
            Limit::ManifestSize,
            self.limits.max_manifest_size,
        )
    }

    fn write_blob(&self, bytes: &[u8], level: i32, limit: Limit, maximum: u64) -> Result<BlobInfo, Error> {
        let size = bytes.len() as u64;
        limit.check(size, maximum)?;
        let hash = BlobHash::digest(bytes);
        let path = self.blob_path(hash);

        match File::open(&path) {
            Ok(file) => return verify_existing(file, hash, size, limit, maximum),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }

        let directory = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(directory)?;
        let mut temp = NamedTempFile::new_in(directory)?;
        encode_frame(bytes, level, temp.as_file_mut())?;
        match temp.persist_noclobber(&path) {
            Ok(file) => Ok(BlobInfo {
                hash,
                size,
                stored_size: file.metadata()?.len(),
            }),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                verify_existing(File::open(&path)?, hash, size, limit, maximum)
            }
            Err(error) => Err(error.error.into()),
        }
    }

    fn read_blob(
        &self,
        hash: BlobHash,
        expected_size: Option<u64>,
        expected_stored_size: Option<u64>,
        limit: Limit,
        maximum: u64,
    ) -> Result<Vec<u8>, Error> {
        if let Some(expected) = expected_size {
            limit.check(expected, maximum)?;
        }
        let file = File::open(self.blob_path(hash))?;
        if let Some(expected) = expected_stored_size {
            let actual = file.metadata()?.len();
            if expected != actual {
                return Err(Error::StoredSizeMismatch { expected, actual });
            }
        }
        let mut bytes = Vec::new();
        let actual = decode_frame(file, expected_size, limit, maximum, Some(&mut bytes))?;
        verify_hash(hash, actual)?;
        Ok(bytes)
    }
}

fn verify_existing(
    file: File,
    hash: BlobHash,
    size: u64,
    limit: Limit,
    maximum: u64,
) -> Result<BlobInfo, Error> {
    let stored_size = file.metadata()?.len();
    let actual = decode_frame(file, Some(size), limit, maximum, None)?;
    verify_hash(hash, actual)?;
    Ok(BlobInfo {
        hash,
        size,
        stored_size,
    })
}

fn verify_hash(expected: BlobHash, actual: BlobHash) -> Result<(), Error> {
    if actual != expected {
        return Err(Error::HashMismatch { expected, actual });
    }
    Ok(())
}

pub(crate) fn encode_frame(bytes: &[u8], level: i32, output: impl Write) -> Result<(), Error> {
    let mut encoder = Encoder::new(output, level)?;
    encoder.include_checksum(false)?;
    encoder.include_dictid(false)?;
    encoder.include_contentsize(true)?;
    encoder.set_pledged_src_size(Some(bytes.len() as u64))?;
    encoder.write_all(bytes)?;
    encoder.finish()?;
    Ok(())
}

pub(crate) fn decode_frame(
    mut input: impl Read,
    expected_size: Option<u64>,
    limit: Limit,
    maximum: u64,
    mut output: Option<&mut Vec<u8>>,
) -> Result<BlobHash, Error> {
    let mut header = Vec::new();
    (&mut input)
        .take(MAX_FRAME_HEADER_SIZE)
        .read_to_end(&mut header)?;
    if !header.starts_with(&ZSTD_MAGIC) {
        return Err(Error::InvalidFrame("expected standard zstd frame magic"));
    }
    let size = zstd::zstd_safe::get_frame_content_size(&header)
        .map_err(|_| Error::InvalidFrame("invalid or truncated frame header"))?
        .ok_or(Error::InvalidFrame("missing frame content size"))?;
    limit.check(size, maximum)?;
    if let Some(expected) = expected_size
        && expected != size
    {
        return Err(Error::SizeMismatch {
            expected,
            actual: size,
        });
    }

    let reader = BufReader::new(Cursor::new(header).chain(input));
    let mut decoder = Decoder::with_buffer(reader)?.single_frame();
    // Bound zstd's working window even if a small frame announces a huge window.
    let max_window_log = if usize::BITS == 32 { 30 } else { 31 };
    decoder.window_log_max((64 - size.saturating_sub(1).leading_zeros()).clamp(10, max_window_log))?;

    let mut hasher = blake3::Hasher::new();
    let mut remaining = size;
    let mut buffer = [0; 8192];
    let mut bounded = (&mut decoder).take(size);
    loop {
        let count = bounded.read(&mut buffer)?;
        let Some(chunk) = buffer.get(..count).filter(|chunk| !chunk.is_empty()) else {
            break;
        };
        remaining -= count as u64;
        hasher.update(chunk);
        if let Some(bytes) = output.as_deref_mut() {
            let needed = bytes.len() + count;
            if needed > bytes.capacity() {
                let capacity = (bytes.capacity().saturating_mul(2) as u64)
                    .min(size)
                    .max(needed as u64);
                bytes.try_reserve_exact(capacity as usize - bytes.len())?;
            }
            bytes.extend_from_slice(chunk);
        }
    }
    if remaining != 0 {
        return Err(Error::SizeMismatch {
            expected: size,
            actual: size - remaining,
        });
    }
    if decoder.read(&mut [0])? != 0 {
        return Err(Error::InvalidFrame("output exceeded the frame content size"));
    }
    if !decoder.finish().fill_buf()?.is_empty() {
        return Err(Error::InvalidFrame("trailing data after the zstd frame"));
    }
    Ok(BlobHash(hasher.finalize()))
}
