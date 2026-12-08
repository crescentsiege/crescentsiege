//! Constants of the compiled table layout (TBL-030). See `docs/formats/table.md`.

/// Magic number at offset 0 of every compiled table.
pub const MAGIC: [u8; 8] = *b"CSTABLE\0";
/// The legacy compiled format, still emitted for schemas using only legacy features.
pub const FORMAT_VERSION: u16 = 1;
/// The compiled table format version for compound keys, multi-column references and records.
pub const EXTENDED_FORMAT_VERSION: u16 = 2;
/// Size of the fixed header in bytes.
pub const HEADER_SIZE: usize = 80;
/// Size of one column-table entry in bytes.
pub const COLUMN_ENTRY_SIZE: usize = 24;
/// Default largest compiled table the reader accepts: 256 MiB, the default asset limit of PKG-073.
pub const DEFAULT_MAX_TABLE_BYTES: usize = 256 * 1024 * 1024;
