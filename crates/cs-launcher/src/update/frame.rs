//! Verify staged zstd files without buffering an entire asset per worker.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;

use cs_pack_core::BlobHash;
use zstd::stream::read::Decoder;

pub(super) fn verify_frame(
    path: &Path,
    hash: BlobHash,
    exact: Option<(u64, u64)>,
    limit: u64,
    output: impl Write,
) -> io::Result<()> {
    let file = File::open(path)?;
    let stored = file.metadata()?.len();
    verify_reader(BufReader::new(file), stored, hash, exact, limit, output)
}

pub(super) fn verify_reader(
    mut input: impl BufRead,
    stored: u64,
    hash: BlobHash,
    exact: Option<(u64, u64)>,
    limit: u64,
    mut output: impl Write,
) -> io::Result<()> {
    if exact.map_or(stored > limit, |(_, expected)| stored != expected) {
        return Err(invalid("stored size does not match the declared size or limit"));
    }

    let header = input.fill_buf()?;
    if !header.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        return Err(invalid("expected a standard zstd frame"));
    }
    let size = zstd::zstd_safe::get_frame_content_size(header)
        .map_err(|_| invalid("invalid zstd frame header"))?
        .ok_or_else(|| invalid("missing zstd frame content size"))?;
    if size > limit || exact.is_some_and(|(expected, _)| size != expected) {
        return Err(invalid(
            "uncompressed size does not match the declared size or limit",
        ));
    }

    let mut decoder = Decoder::with_buffer(input)?.single_frame();
    let window_limit = if usize::BITS == 32 { 30 } else { 31 };
    decoder.window_log_max((64 - size.saturating_sub(1).leading_zeros()).clamp(10, window_limit))?;
    let mut hasher = blake3::Hasher::new();
    let mut buffer = [0; 8192];
    let mut remaining = size;
    while remaining > 0 {
        let read = remaining.min(buffer.len() as u64) as usize;
        let chunk = buffer
            .get_mut(..read)
            .ok_or_else(|| invalid("invalid frame read length"))?;
        let count = decoder.read(chunk)?;
        if count == 0 {
            return Err(invalid("truncated zstd frame"));
        }
        let chunk = chunk
            .get(..count)
            .ok_or_else(|| invalid("invalid decoder byte count"))?;
        remaining -= count as u64;
        hasher.update(chunk);
        output.write_all(chunk)?;
    }
    if decoder.read(&mut [0])? != 0 || !decoder.finish().fill_buf()?.is_empty() {
        return Err(invalid("expected exactly one zstd frame"));
    }
    if BlobHash::from_bytes(*hasher.finalize().as_bytes()) != hash {
        return Err(invalid("blob hash mismatch"));
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
