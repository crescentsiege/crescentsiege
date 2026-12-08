use std::fmt;

use zstd::bulk::Decompressor;

use crate::Direction;

/// Length prefix, flags, and message ID on the wire, in bytes (NET-010).
pub const FRAME_HEADER_LEN: usize = 7;
/// Maximum length-prefix value before login, in bytes (NET-011).
pub const DEFAULT_PRE_LOGIN_FRAME_LIMIT: u32 = 4 * 1024;
/// Maximum length-prefix value after login, client to server, in bytes (NET-011).
pub const DEFAULT_CLIENT_FRAME_LIMIT: u32 = 64 * 1024;
/// Maximum length-prefix value after login, server to client, in bytes (NET-011).
pub const DEFAULT_SERVER_FRAME_LIMIT: u32 = 1024 * 1024;
/// Server bodies strictly larger than this many bytes are candidates for compression (NET-012).
pub const DEFAULT_COMPRESSION_THRESHOLD: usize = 1024;

const METADATA_LEN: usize = 3;
const LENGTH_LEN: usize = 4;
const COMPRESSED: u8 = 1;
const ZSTD_LEVEL: i32 = 3;
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

/// Configured ceiling for the length prefix, including flags and message ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameLimits {
    pub before_login: u32,
    pub client_to_server: u32,
    pub server_to_client: u32,
}

impl Default for FrameLimits {
    fn default() -> Self {
        Self {
            before_login: DEFAULT_PRE_LOGIN_FRAME_LIMIT,
            client_to_server: DEFAULT_CLIENT_FRAME_LIMIT,
            server_to_client: DEFAULT_SERVER_FRAME_LIMIT,
        }
    }
}

impl FrameLimits {
    /// Limit for the current login phase and direction.
    pub const fn limit(self, direction: Direction, logged_in: bool) -> u32 {
        match (logged_in, direction) {
            (false, _) => self.before_login,
            (true, Direction::ClientToServer) => self.client_to_server,
            (true, Direction::ServerToClient) => self.server_to_client,
        }
    }
}

/// A complete frame with its uncompressed message body.
#[derive(Clone, PartialEq, Eq)]
pub struct Frame {
    pub id: u16,
    pub body: Vec<u8>,
}

impl fmt::Debug for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Frame")
            .field("id", &self.id)
            .field("body_len", &self.body.len())
            .finish()
    }
}

/// Invalid frame framing, compression, or use of a frame codec after a framing error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FrameError {
    #[error("frame size {size} exceeds {limit}")]
    FrameTooLarge { size: usize, limit: u32 },
    #[error("frame length {0} cannot contain flags and a message ID")]
    FrameTooShort(u32),
    #[error("unknown frame flags {0:#04x}")]
    InvalidFlags(u8),
    #[error("client-to-server compression is forbidden")]
    ClientCompression,
    #[error("compressed body is missing its size prefix")]
    MissingDecompressedSize,
    #[error("advertised decompressed size {size} exceeds {limit}")]
    DecompressedTooLarge { size: usize, limit: u32 },
    #[error("advertised decompressed size {expected} differs from actual size {actual}")]
    DecompressedSizeMismatch { expected: usize, actual: u64 },
    #[error("invalid zstd body")]
    InvalidCompression,
    #[error("frame buffer needs {FRAME_HEADER_LEN} bytes reserved for the header")]
    MissingHeaderSpace,
    #[error("cannot change the limit in the middle of a frame")]
    FrameInProgress,
    #[error("frame reader has already reported a framing error")]
    ReaderFailed,
}

struct Prefix<const N: usize> {
    bytes: [u8; N],
    filled: usize,
}

impl<const N: usize> Default for Prefix<N> {
    fn default() -> Self {
        Self {
            bytes: [0; N],
            filled: 0,
        }
    }
}

impl<const N: usize> Prefix<N> {
    fn read(&mut self, input: &mut &[u8]) -> Option<[u8; N]> {
        let available = self.bytes.get_mut(self.filled..)?;
        let count = available.len().min(input.len());
        let (next, rest) = input.split_at_checked(count)?;
        available.get_mut(..count)?.copy_from_slice(next);
        *input = rest;
        self.filled += count;
        (self.filled == N).then_some(self.bytes)
    }
}

/// Incrementally extracts one frame at a time from arbitrary chunks.
///
/// A successful call leaves following frames in the input slice. This makes it possible to
/// change the limit after handling a login response, even when the next frame is already present.
pub struct FrameReader {
    direction: Direction,
    limit: u32,
    length: Prefix<LENGTH_LEN>,
    metadata: Prefix<METADATA_LEN>,
    decompressed: Prefix<LENGTH_LEN>,
    decompressor: Option<Decompressor<'static>>,
    body: Vec<u8>,
    failed: bool,
}

impl fmt::Debug for FrameReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameReader")
            .field("direction", &self.direction)
            .field("limit", &self.limit)
            .field("body_len", &self.body.len())
            .field("failed", &self.failed)
            .finish_non_exhaustive()
    }
}

impl FrameReader {
    /// Start an incremental reader with an explicit frame limit.
    pub fn new(direction: Direction, limit: u32) -> Self {
        Self {
            direction,
            limit,
            length: Prefix::default(),
            metadata: Prefix::default(),
            decompressed: Prefix::default(),
            decompressor: None,
            body: Vec::new(),
            failed: false,
        }
    }

    /// Replace the limit at a frame boundary.
    pub fn set_limit(&mut self, limit: u32) -> Result<(), FrameError> {
        if self.failed {
            return Err(FrameError::ReaderFailed);
        }
        if self.length.filled != 0 {
            return Err(FrameError::FrameInProgress);
        }
        self.limit = limit;
        Ok(())
    }

    /// Consume bytes through the end of the next frame, or return `None` if more bytes are needed.
    /// A framing error is terminal for this reader.
    pub fn read(&mut self, input: &mut &[u8]) -> Result<Option<Frame>, FrameError> {
        if self.failed {
            return Err(FrameError::ReaderFailed);
        }
        let result = self.read_frame(input);
        if result.is_err() {
            self.failed = true;
            self.body = Vec::new();
        }
        result
    }

    fn read_frame(&mut self, input: &mut &[u8]) -> Result<Option<Frame>, FrameError> {
        let Some(length) = self.length.read(input).map(u32::from_le_bytes) else {
            return Ok(None);
        };
        if length > self.limit {
            return Err(FrameError::FrameTooLarge {
                size: length as usize,
                limit: self.limit,
            });
        }
        let Some(mut remaining) = (length as usize).checked_sub(METADATA_LEN) else {
            return Err(FrameError::FrameTooShort(length));
        };
        let Some([flags, low, high]) = self.metadata.read(input) else {
            return Ok(None);
        };
        let id = u16::from_le_bytes([low, high]);
        let expected = match flags {
            0 => None,
            COMPRESSED => {
                if self.direction == Direction::ClientToServer {
                    return Err(FrameError::ClientCompression);
                }
                remaining = remaining
                    .checked_sub(LENGTH_LEN)
                    .ok_or(FrameError::MissingDecompressedSize)?;
                let Some(expected) = self.decompressed.read(input).map(u32::from_le_bytes) else {
                    return Ok(None);
                };
                check_decompressed_size(expected as usize, self.limit)?;
                Some(expected as usize)
            }
            _ => return Err(FrameError::InvalidFlags(flags)),
        };

        let needed = remaining - self.body.len();
        let count = needed.min(input.len());
        if let Some((next, rest)) = input.split_at_checked(count) {
            let buffered = self.body.len() + count;
            if buffered > self.body.capacity() {
                let capacity = buffered
                    .max(self.body.capacity().saturating_mul(2))
                    .min(remaining);
                self.body.reserve_exact(capacity - self.body.len());
            }
            self.body.extend_from_slice(next);
            *input = rest;
        }
        if count < needed {
            return Ok(None);
        }
        let body = std::mem::take(&mut self.body);
        let body = if let Some(expected) = expected {
            decompress(&mut self.decompressor, &body, expected)?
        } else {
            body
        };
        self.length = Prefix::default();
        self.metadata = Prefix::default();
        self.decompressed = Prefix::default();
        Ok(Some(Frame { id, body }))
    }
}

fn check_decompressed_size(size: usize, frame_limit: u32) -> Result<u32, FrameError> {
    let limit = frame_limit.saturating_sub(METADATA_LEN as u32);
    u32::try_from(size)
        .ok()
        .filter(|&size| size <= limit)
        .ok_or(FrameError::DecompressedTooLarge { size, limit })
}

fn decompress(
    decompressor: &mut Option<Decompressor<'static>>,
    bytes: &[u8],
    expected: usize,
) -> Result<Vec<u8>, FrameError> {
    use zstd::zstd_safe::{find_frame_compressed_size, get_frame_content_size};

    if !bytes.starts_with(&ZSTD_MAGIC) || find_frame_compressed_size(bytes) != Ok(bytes.len()) {
        return Err(FrameError::InvalidCompression);
    }
    if let Some(actual) = get_frame_content_size(bytes).map_err(|_| FrameError::InvalidCompression)?
        && actual != expected as u64
    {
        return Err(FrameError::DecompressedSizeMismatch { expected, actual });
    }
    let context = match decompressor {
        Some(context) => context,
        slot @ None => slot.insert(Decompressor::new().map_err(|_| FrameError::InvalidCompression)?),
    };
    let mut output = vec![0; expected];
    let actual = context
        .decompress_to_buffer(bytes, output.as_mut_slice())
        .map_err(|_| FrameError::InvalidCompression)?;
    if actual != expected {
        return Err(FrameError::DecompressedSizeMismatch {
            expected,
            actual: actual as u64,
        });
    }
    Ok(output)
}

/// Encodes frames for one direction, applying zstd only to server-to-client bodies.
#[derive(Debug, Clone, Copy)]
pub struct FrameWriter {
    direction: Direction,
    limit: u32,
    compression_threshold: usize,
}

impl FrameWriter {
    /// Create a writer with a configured limit and the default compression threshold.
    pub const fn new(direction: Direction, limit: u32) -> Self {
        Self {
            direction,
            limit,
            compression_threshold: DEFAULT_COMPRESSION_THRESHOLD,
        }
    }

    /// Set the threshold in bytes. Bodies exactly at the threshold are sent plain.
    pub const fn with_compression_threshold(mut self, threshold: usize) -> Self {
        self.compression_threshold = threshold;
        self
    }

    /// Change the limit after the login phase.
    pub fn set_limit(&mut self, limit: u32) {
        self.limit = limit;
    }

    /// Encode a complete frame, using compression only when it reduces the wire size.
    pub fn write(&self, id: u16, body: &[u8]) -> Result<Vec<u8>, FrameError> {
        let encoding = self.prepare(id, body)?;
        let wire_body_len = encoding
            .compressed
            .as_ref()
            .map_or(body.len(), CompressedBody::wire_len);
        let mut out = Vec::with_capacity(FRAME_HEADER_LEN.saturating_add(wire_body_len));
        out.extend_from_slice(&encoding.header);
        if let Some(compressed) = encoding.compressed {
            compressed.append_to(&mut out);
        } else {
            out.extend_from_slice(body);
        }
        Ok(out)
    }

    /// Frame the encoded body in `out`. Reserve the first `FRAME_HEADER_LEN` bytes
    /// before appending the body with `encode_into`. A plain body stays in place.
    /// A framing error preserves the buffer.
    pub fn finish(&self, id: u16, out: &mut Vec<u8>) -> Result<(), FrameError> {
        let (header, body) = out
            .split_at_mut_checked(FRAME_HEADER_LEN)
            .ok_or(FrameError::MissingHeaderSpace)?;
        let encoding = self.prepare(id, body)?;
        header.copy_from_slice(&encoding.header);
        if let Some(compressed) = encoding.compressed {
            out.truncate(FRAME_HEADER_LEN);
            compressed.append_to(out);
        }
        Ok(())
    }

    fn prepare(&self, id: u16, body: &[u8]) -> Result<FrameEncoding, FrameError> {
        if self.direction == Direction::ServerToClient && body.len() > self.compression_threshold {
            let original_len = check_decompressed_size(body.len(), self.limit)?;
            let bytes = zstd::bulk::compress(body, ZSTD_LEVEL).map_err(|_| FrameError::InvalidCompression)?;
            let compressed = CompressedBody { original_len, bytes };
            let compressed_len = compressed.wire_len();
            if compressed_len < body.len() {
                let header = header(compressed_len, self.limit, COMPRESSED, id)?;
                return Ok(FrameEncoding {
                    header,
                    compressed: Some(compressed),
                });
            }
        }
        let header = header(body.len(), self.limit, 0, id)?;
        Ok(FrameEncoding {
            header,
            compressed: None,
        })
    }
}

struct FrameEncoding {
    header: [u8; FRAME_HEADER_LEN],
    compressed: Option<CompressedBody>,
}

struct CompressedBody {
    original_len: u32,
    bytes: Vec<u8>,
}

impl CompressedBody {
    fn wire_len(&self) -> usize {
        LENGTH_LEN + self.bytes.len()
    }

    fn append_to(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.original_len.to_le_bytes());
        out.extend_from_slice(&self.bytes);
    }
}

fn header(body_len: usize, limit: u32, flags: u8, id: u16) -> Result<[u8; FRAME_HEADER_LEN], FrameError> {
    let size = METADATA_LEN.saturating_add(body_len);
    let length = u32::try_from(size)
        .ok()
        .filter(|&length| length <= limit)
        .ok_or(FrameError::FrameTooLarge { size, limit })?;
    let [a, b, c, d] = length.to_le_bytes();
    let [low, high] = id.to_le_bytes();
    Ok([a, b, c, d, flags, low, high])
}
