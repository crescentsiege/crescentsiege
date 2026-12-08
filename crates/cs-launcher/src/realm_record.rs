//! The local acceptance record is authoritative for both trust and refresh.
//! The client and older installations read a byte-for-byte copy of the accepted .csrealm.

use std::io;
use std::path::Path;

use cs_pack_core::MAX_REALM_FILE_BYTES;
use cs_platform::fs::atomic_write;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{read_bounded, realms::https_url};

const MAX_RECORD_BYTES: usize = 8 * MAX_REALM_FILE_BYTES;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RealmRecordFile {
    pub bytes: String,
    source: Option<String>,
}

impl RealmRecordFile {
    pub fn save(path: &Path, bytes: &[u8], source: Option<&Url>) -> io::Result<()> {
        let record = Self {
            bytes: std::str::from_utf8(bytes).map_err(io::Error::other)?.to_owned(),
            source: source.map(ToString::to_string),
        };
        let bytes = serde_json::to_vec(&record).map_err(io::Error::other)?;
        if bytes.len() > MAX_RECORD_BYTES {
            return Err(io::Error::other("accepted realm record is too large"));
        }
        atomic_write(path, &bytes)
    }

    pub fn read(path: &Path) -> io::Result<Option<Self>> {
        let bytes = match read_bounded(path, MAX_RECORD_BYTES) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        parse_record(&bytes).map(Some)
    }

    pub fn source(&self) -> io::Result<Option<Url>> {
        self.source
            .as_deref()
            .map(https_url)
            .transpose()
            .map_err(io::Error::other)
    }

    pub fn export(&self, path: &Path) -> io::Result<()> {
        let bytes = self.bytes.as_bytes();
        match read_bounded(path, MAX_REALM_FILE_BYTES) {
            Ok(existing) if existing == bytes => return Ok(()),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        atomic_write(path, bytes)
    }
}

/// Reads the bounded on-disk acceptance record.
pub(crate) fn parse_record(bytes: &[u8]) -> io::Result<RealmRecordFile> {
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(io::Error::other("accepted realm record is too large"));
    }
    let record: RealmRecordFile = serde_json::from_slice(bytes).map_err(io::Error::other)?;
    if record.bytes.len() > MAX_REALM_FILE_BYTES {
        return Err(io::Error::other("accepted realm file is too large"));
    }
    record.source()?;
    Ok(record)
}
