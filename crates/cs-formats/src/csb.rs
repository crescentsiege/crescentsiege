//! The CSB container shared by CS binary formats (PKG-100 to PKG-102).
//!
//! A CSB file is a 12-byte header, a section table and 8-byte aligned sections. [`Csb::parse`] checks the
//! header and every section's bounds (PKG-101); [`Reader`] reads one section with every count checked against
//! the bytes left before anything is allocated (ARCH-070); [`Writer`] emits sections in the order given, with
//! zero padding, so identical input gives identical bytes (PKG-102).
//!
//! ```
//! use cs_formats::csb::{Csb, Writer};
//!
//! let mut head = Writer::section();
//! head.u32(33);
//! head.str("terrain/a.csterrain");
//! let bytes = Writer::new(b'T', 1).push(*b"HEAD", head.finish()).finish();
//!
//! let file = Csb::parse(&bytes, b'T').unwrap();
//! let mut head = file.require(*b"HEAD").unwrap();
//! assert_eq!(head.u32().unwrap(), 33);
//! assert_eq!(head.str().unwrap(), "terrain/a.csterrain");
//! head.finish().unwrap();
//! ```

use std::fmt;

/// Size of the fixed header before the section table.
pub const HEADER_LEN: usize = 12;
/// Size of one section table entry.
pub const ENTRY_LEN: usize = 12;
/// Most sections a CSB file may have (PKG-100).
pub const MAX_SECTIONS: u32 = 64;
/// Sections start on this boundary.
pub const ALIGN: usize = 8;

/// A four-byte ASCII section tag such as `*b"HEAD"`.
pub type Tag = [u8; 4];

/// Errors reading a CSB file or one of its sections.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("CSB file is truncated: {0}")]
    Truncated(&'static str),
    #[error("bad CSB magic: expected `CSB{expected}`")]
    Magic { expected: char },
    #[error("CSB flags must be 0, found {0:#06x}")]
    Flags(u16),
    #[error("CSB file has {0} sections; at most {MAX_SECTIONS} are allowed")]
    TooManySections(u32),
    #[error("section {tag} is not ASCII")]
    BadTag { tag: TagName },
    #[error("section {tag} lies outside the file (offset {offset}, length {length}, file {file})")]
    OutOfRange {
        tag: TagName,
        offset: u32,
        length: u32,
        file: usize,
    },
    #[error("section {tag} starts at {offset}, which is not 8-byte aligned")]
    Unaligned { tag: TagName, offset: u32 },
    #[error("section {tag} overlaps the header, the section table or section {other}")]
    Overlap { tag: TagName, other: TagName },
    #[error("section {tag} appears twice")]
    Duplicate { tag: TagName },
    #[error("required section {tag} is missing")]
    Missing { tag: TagName },
    #[error("section {tag}: {message}")]
    Section { tag: TagName, message: String },
}

/// A tag for error messages: printable when ASCII, hex otherwise.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct TagName(pub Tag);

impl fmt::Display for TagName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.iter().all(|b| b.is_ascii_graphic()) {
            self.0.iter().try_for_each(|&b| write!(f, "{}", char::from(b)))
        } else {
            let [a, b, c, d] = self.0;
            write!(f, "0x{a:02x}{b:02x}{c:02x}{d:02x}")
        }
    }
}

impl fmt::Debug for TagName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{self}`")
    }
}

/// A parsed CSB file: its version and the sections in file order.
#[derive(Debug, Clone)]
pub struct Csb<'a> {
    version: u16,
    sections: Vec<(Tag, &'a [u8])>,
}

impl<'a> Csb<'a> {
    /// Parses the header and section table of `bytes` for the format with kind letter `kind` (PKG-100, PKG-101).
    ///
    /// The version is returned unchecked; the format's reader decides which versions it reads (PKG-051).
    /// Sections may appear in any order; unknown tags are kept and simply never asked for.
    pub fn parse(bytes: &'a [u8], kind: u8) -> Result<Self, Error> {
        let header: [u8; HEADER_LEN] = bytes
            .get(..HEADER_LEN)
            .and_then(|h| h.try_into().ok())
            .ok_or(Error::Truncated("header"))?;
        let [m0, m1, m2, letter, v0, v1, f0, f1, n0, n1, n2, n3] = header;
        if [m0, m1, m2] != *b"CSB" || letter != kind {
            return Err(Error::Magic {
                expected: char::from(kind),
            });
        }
        let version = u16::from_le_bytes([v0, v1]);
        let flags = u16::from_le_bytes([f0, f1]);
        if flags != 0 {
            return Err(Error::Flags(flags));
        }
        let count = u32::from_le_bytes([n0, n1, n2, n3]);
        if count > MAX_SECTIONS {
            return Err(Error::TooManySections(count));
        }
        let table_end = HEADER_LEN + count as usize * ENTRY_LEN;
        let table = bytes
            .get(HEADER_LEN..table_end)
            .ok_or(Error::Truncated("section table"))?;
        let mut entries: Vec<(Tag, usize, usize)> = Vec::with_capacity(count as usize);
        for entry in table.as_chunks::<ENTRY_LEN>().0 {
            let [t0, t1, t2, t3, o0, o1, o2, o3, l0, l1, l2, l3] = *entry;
            let tag: Tag = [t0, t1, t2, t3];
            let offset = u32::from_le_bytes([o0, o1, o2, o3]);
            let length = u32::from_le_bytes([l0, l1, l2, l3]);
            let name = TagName(tag);
            if !tag.iter().all(|b| b.is_ascii_graphic()) {
                return Err(Error::BadTag { tag: name });
            }
            if entries.iter().any(|(t, _, _)| *t == tag) {
                return Err(Error::Duplicate { tag: name });
            }
            let start = offset as usize;
            let end = start
                .checked_add(length as usize)
                .filter(|&end| end <= bytes.len())
                .ok_or(Error::OutOfRange {
                    tag: name,
                    offset,
                    length,
                    file: bytes.len(),
                })?;
            if !start.is_multiple_of(ALIGN) {
                return Err(Error::Unaligned { tag: name, offset });
            }
            if start < table_end && length > 0 {
                return Err(Error::Overlap {
                    tag: name,
                    other: TagName(*b"CSB "),
                });
            }
            if let Some((other, _, _)) = entries
                .iter()
                .find(|(_, s, e)| length > 0 && *e > *s && start < *e && *s < end)
            {
                return Err(Error::Overlap {
                    tag: name,
                    other: TagName(*other),
                });
            }
            entries.push((tag, start, end));
        }
        let sections = entries
            .into_iter()
            .filter_map(|(tag, start, end)| Some((tag, bytes.get(start..end)?)))
            .collect();
        Ok(Self { version, sections })
    }

    /// The format version from the header.
    #[must_use]
    pub fn version(&self) -> u16 {
        self.version
    }

    /// Every section in file order, including unknown tags.
    pub fn sections(&self) -> impl Iterator<Item = (Tag, &'a [u8])> + '_ {
        self.sections.iter().copied()
    }

    /// The section with `tag`, if present.
    #[must_use]
    pub fn get(&self, tag: Tag) -> Option<Reader<'a>> {
        self.sections
            .iter()
            .find(|(t, _)| *t == tag)
            .map(|&(tag, bytes)| Reader::new(tag, bytes))
    }

    /// The section with `tag`, or [`Error::Missing`].
    pub fn require(&self, tag: Tag) -> Result<Reader<'a>, Error> {
        self.get(tag).ok_or(Error::Missing { tag: TagName(tag) })
    }
}

/// Reads little-endian values from one section with bounds checks.
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    tag: Tag,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    /// A reader over `bytes`, reporting errors against `tag`.
    #[must_use]
    pub fn new(tag: Tag, bytes: &'a [u8]) -> Self {
        Self { tag, bytes, pos: 0 }
    }

    /// The section's tag.
    #[must_use]
    pub fn tag(&self) -> Tag {
        self.tag
    }

    /// Bytes not yet read.
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.bytes.len() - self.pos
    }

    /// Current position from the start of the section.
    #[must_use]
    pub fn position(&self) -> usize {
        self.pos
    }

    /// An error for this section with `message`.
    #[must_use]
    pub fn error(&self, message: impl Into<String>) -> Error {
        Error::Section {
            tag: TagName(self.tag),
            message: message.into(),
        }
    }

    /// Takes `n` raw bytes.
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|&end| end <= self.bytes.len())
            .ok_or_else(|| self.error(format!("truncated at byte {} (needs {n} more)", self.pos)))?;
        let out = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| self.error("internal bounds error"))?;
        self.pos = end;
        Ok(out)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let bytes = self.bytes(N)?;
        bytes.try_into().map_err(|_| self.error("internal bounds error"))
    }

    pub fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.array::<1>()?[0])
    }

    pub fn i8(&mut self) -> Result<i8, Error> {
        Ok(i8::from_le_bytes(self.array()?))
    }

    pub fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    pub fn i16(&mut self) -> Result<i16, Error> {
        Ok(i16::from_le_bytes(self.array()?))
    }

    pub fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    pub fn i32(&mut self) -> Result<i32, Error> {
        Ok(i32::from_le_bytes(self.array()?))
    }

    /// An `f32` that must be finite (PKG-100).
    pub fn f32(&mut self) -> Result<f32, Error> {
        let at = self.pos;
        let value = f32::from_le_bytes(self.array()?);
        if value.is_finite() {
            Ok(value)
        } else {
            Err(self.error(format!("non-finite float at byte {at}")))
        }
    }

    /// An `f32` that may be infinite or NaN, for fields that say so.
    pub fn f32_any(&mut self) -> Result<f32, Error> {
        Ok(f32::from_le_bytes(self.array()?))
    }

    /// `N` finite floats, for `vec3`, `quat` and the like.
    pub fn f32s<const N: usize>(&mut self) -> Result<[f32; N], Error> {
        let mut out = [0.0; N];
        for value in &mut out {
            *value = self.f32()?;
        }
        Ok(out)
    }

    /// Bytes that must be zero (reserved fields and padding).
    pub fn zeros(&mut self, n: usize) -> Result<(), Error> {
        let at = self.pos;
        if self.bytes(n)?.iter().all(|&b| b == 0) {
            Ok(())
        } else {
            Err(self.error(format!("reserved bytes at {at} must be 0")))
        }
    }

    /// A string: u16 byte length, then UTF-8 (PKG-100).
    pub fn str(&mut self) -> Result<&'a str, Error> {
        let len = usize::from(self.u16()?);
        let at = self.pos;
        let bytes = self.bytes(len)?;
        std::str::from_utf8(bytes).map_err(|_| self.error(format!("string at byte {at} is not UTF-8")))
    }

    /// A count of records of `record_len` bytes each, checked against `max` and against the bytes left before any
    /// allocation (PKG-101, ARCH-070). Use [`Reader::count_min`] for variable-length records.
    pub fn count(&mut self, max: u32, record_len: usize) -> Result<usize, Error> {
        self.count_min(max, record_len)
    }

    /// A u32 count whose records take at least `min_record_len` bytes each.
    pub fn count_min(&mut self, max: u32, min_record_len: usize) -> Result<usize, Error> {
        let count = self.u32()?;
        if count > max {
            return Err(self.error(format!("count {count} exceeds the limit {max}")));
        }
        let count = count as usize;
        let needed = count.saturating_mul(min_record_len);
        if needed > self.remaining() {
            return Err(self.error(format!(
                "count {count} needs at least {needed} bytes but only {} remain",
                self.remaining()
            )));
        }
        Ok(count)
    }

    /// Fails unless every byte of the section was read.
    pub fn finish(self) -> Result<(), Error> {
        if self.remaining() == 0 {
            Ok(())
        } else {
            Err(self.error(format!("{} trailing bytes", self.remaining())))
        }
    }
}

/// Builds a CSB file. Sections are written in the order they are pushed (PKG-102).
#[derive(Debug, Clone)]
pub struct Writer {
    kind: u8,
    version: u16,
    sections: Vec<(Tag, Vec<u8>)>,
}

impl Writer {
    /// A file of the format with kind letter `kind` and `version`.
    #[must_use]
    pub fn new(kind: u8, version: u16) -> Self {
        Self {
            kind,
            version,
            sections: Vec::new(),
        }
    }

    /// A buffer for one section's content.
    #[must_use]
    pub fn section() -> SectionWriter {
        SectionWriter::default()
    }

    /// Appends a section. Tags must be ASCII and unique, and there may be at most [`MAX_SECTIONS`]; violating
    /// that is a writer bug, checked in debug builds and by [`Csb::parse`] on the result.
    #[must_use]
    pub fn push(mut self, tag: Tag, content: Vec<u8>) -> Self {
        debug_assert!(tag.iter().all(|b| b.is_ascii_graphic()), "CSB tag must be ASCII");
        debug_assert!(self.sections.iter().all(|(t, _)| *t != tag), "duplicate CSB tag");
        self.sections.push((tag, content));
        self
    }

    /// The file's bytes.
    #[must_use]
    pub fn finish(self) -> Vec<u8> {
        let count = self.sections.len();
        let mut offset = align(HEADER_LEN + count * ENTRY_LEN);
        let mut table = Vec::with_capacity(count * ENTRY_LEN);
        for (tag, content) in &self.sections {
            table.extend_from_slice(tag);
            table.extend_from_slice(&to_u32(offset).to_le_bytes());
            table.extend_from_slice(&to_u32(content.len()).to_le_bytes());
            offset = align(offset + content.len());
        }
        let mut out = Vec::with_capacity(offset);
        out.extend_from_slice(b"CSB");
        out.push(self.kind);
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&to_u32(count).to_le_bytes());
        out.extend_from_slice(&table);
        for (_, content) in &self.sections {
            out.resize(align(out.len()), 0);
            out.extend_from_slice(content);
        }
        out.resize(align(out.len()), 0);
        out
    }
}

fn align(n: usize) -> usize {
    n.div_ceil(ALIGN) * ALIGN
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Little-endian writer for one section's content.
#[derive(Debug, Clone, Default)]
pub struct SectionWriter {
    bytes: Vec<u8>,
}

impl SectionWriter {
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.bytes.push(v);
        self
    }

    pub fn i8(&mut self, v: i8) -> &mut Self {
        self.bytes.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.bytes.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn i16(&mut self, v: i16) -> &mut Self {
        self.bytes.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.bytes.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn i32(&mut self, v: i32) -> &mut Self {
        self.bytes.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn f32(&mut self, v: f32) -> &mut Self {
        self.bytes.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn f32s(&mut self, v: &[f32]) -> &mut Self {
        v.iter().for_each(|&x| {
            self.f32(x);
        });
        self
    }

    pub fn zeros(&mut self, n: usize) -> &mut Self {
        self.bytes.resize(self.bytes.len() + n, 0);
        self
    }

    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.bytes.extend_from_slice(v);
        self
    }

    /// A string: u16 byte length, then UTF-8. Longer strings are a writer bug and are cut at 65,535 bytes on a
    /// character boundary.
    pub fn str(&mut self, v: &str) -> &mut Self {
        let mut end = v.len().min(usize::from(u16::MAX));
        while !v.is_char_boundary(end) {
            end -= 1;
        }
        self.u16(u16::try_from(end).unwrap_or(u16::MAX));
        self.bytes
            .extend_from_slice(v.as_bytes().get(..end).unwrap_or_default());
        self
    }

    /// The content so far.
    #[must_use]
    pub fn finish(&self) -> Vec<u8> {
        self.bytes.clone()
    }

    /// Bytes written so far.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<u8> {
        let mut head = Writer::section();
        head.u32(7).f32(1.5).str("zones/a.cszone");
        let mut data = Writer::section();
        data.bytes(&[1, 2, 3]);
        Writer::new(b'Z', 1)
            .push(*b"HEAD", head.finish())
            .push(*b"DATA", data.finish())
            .push(*b"EMPT", Vec::new())
            .finish()
    }

    fn set_entry(bytes: &mut [u8], index: usize, offset: u32, length: u32) {
        let at = HEADER_LEN + index * ENTRY_LEN;
        bytes[at + 4..at + 8].copy_from_slice(&offset.to_le_bytes());
        bytes[at + 8..at + 12].copy_from_slice(&length.to_le_bytes());
    }

    fn entry(bytes: &[u8], index: usize) -> (u32, u32) {
        let at = HEADER_LEN + index * ENTRY_LEN;
        let n = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
        (n(at + 4), n(at + 8))
    }

    #[test]
    fn t_pkg_100_round_trip_is_aligned_and_deterministic() {
        let bytes = sample();
        assert_eq!(bytes, sample());
        assert_eq!(bytes.len() % ALIGN, 0);
        let file = Csb::parse(&bytes, b'Z').unwrap();
        assert_eq!(file.version(), 1);
        let tags: Vec<_> = file.sections().map(|(t, _)| t).collect();
        assert_eq!(tags, [*b"HEAD", *b"DATA", *b"EMPT"]);
        for i in 0..3 {
            assert_eq!(entry(&bytes, i).0 as usize % ALIGN, 0);
        }
        let mut head = file.require(*b"HEAD").unwrap();
        assert_eq!(head.u32().unwrap(), 7);
        assert_eq!(head.f32().unwrap(), 1.5);
        assert_eq!(head.str().unwrap(), "zones/a.cszone");
        head.finish().unwrap();
        assert_eq!(file.require(*b"EMPT").unwrap().remaining(), 0);
    }

    #[test]
    fn t_pkg_100_refuses_bad_headers_and_truncation() {
        let bytes = sample();
        assert_eq!(
            Csb::parse(&bytes, b'T').unwrap_err(),
            Error::Magic { expected: 'T' }
        );
        assert!(matches!(Csb::parse(&bytes[..10], b'Z'), Err(Error::Truncated(_))));
        assert!(matches!(Csb::parse(&bytes[..20], b'Z'), Err(Error::Truncated(_))));
        let (offset, _) = entry(&bytes, 1);
        assert!(matches!(
            Csb::parse(&bytes[..offset as usize + 1], b'Z'),
            Err(Error::OutOfRange { .. })
        ));
        let mut flags = bytes.clone();
        flags[6] = 1;
        assert_eq!(Csb::parse(&flags, b'Z').unwrap_err(), Error::Flags(1));
        let mut many = bytes.clone();
        many[8..12].copy_from_slice(&65u32.to_le_bytes());
        assert_eq!(Csb::parse(&many, b'Z').unwrap_err(), Error::TooManySections(65));
    }

    #[test]
    fn t_pkg_100_refuses_overlapping_unaligned_and_duplicate_sections() {
        let bytes = sample();
        let (head_offset, head_len) = entry(&bytes, 0);
        let mut overlap = bytes.clone();
        set_entry(&mut overlap, 1, head_offset, 3);
        assert!(matches!(Csb::parse(&overlap, b'Z'), Err(Error::Overlap { .. })));
        let mut into_table = bytes.clone();
        set_entry(&mut into_table, 1, 8, 3);
        assert!(matches!(
            Csb::parse(&into_table, b'Z'),
            Err(Error::Overlap { .. })
        ));
        let mut unaligned = bytes.clone();
        set_entry(&mut unaligned, 1, head_offset + head_len + 1, 1);
        assert!(matches!(
            Csb::parse(&unaligned, b'Z'),
            Err(Error::Unaligned { .. })
        ));
        let mut duplicate = bytes.clone();
        let at = HEADER_LEN + ENTRY_LEN;
        duplicate[at..at + 4].copy_from_slice(b"HEAD");
        assert!(matches!(
            Csb::parse(&duplicate, b'Z'),
            Err(Error::Duplicate { .. })
        ));
        let mut bad_tag = bytes;
        bad_tag[at] = 0;
        assert!(matches!(Csb::parse(&bad_tag, b'Z'), Err(Error::BadTag { .. })));
    }

    #[test]
    fn t_pkg_100_skips_unknown_sections_and_reports_missing_ones() {
        let bytes = sample();
        let file = Csb::parse(&bytes, b'Z').unwrap();
        // A reader that only knows HEAD ignores DATA and EMPT.
        assert!(file.get(*b"HEAD").is_some());
        assert!(matches!(file.require(*b"GRID"), Err(Error::Missing { .. })));
    }

    #[test]
    fn t_pkg_100_checks_counts_before_allocating() {
        let mut s = Writer::section();
        s.u32(1_000_000).bytes(&[0; 8]);
        let bytes = s.finish();
        let mut r = Reader::new(*b"OBJS", &bytes);
        assert!(
            r.clone()
                .count(10, 4)
                .unwrap_err()
                .to_string()
                .contains("exceeds the limit")
        );
        assert!(
            r.count(2_000_000, 4)
                .unwrap_err()
                .to_string()
                .contains("only 8 remain")
        );
        let mut r = Reader::new(*b"OBJS", &bytes);
        r.u32().unwrap();
        assert!(r.clone().finish().is_err());
        r.zeros(8).unwrap();
        r.finish().unwrap();
    }

    #[test]
    fn t_pkg_100_values_are_checked() {
        let mut s = Writer::section();
        s.f32(f32::NAN).u16(2).bytes(&[0xff, 0xfe]).u8(1);
        let bytes = s.finish();
        let mut r = Reader::new(*b"HEAD", &bytes);
        assert!(r.clone().f32().is_err());
        assert!(r.f32_any().unwrap().is_nan());
        assert!(r.clone().str().unwrap_err().to_string().contains("UTF-8"));
        r.bytes(4).unwrap();
        assert!(r.zeros(1).is_err());
        let empty: [u8; 0] = [];
        assert!(
            Reader::new(*b"HEAD", &empty)
                .u32()
                .unwrap_err()
                .to_string()
                .contains("truncated")
        );
    }

    #[test]
    fn t_pkg_100_empty_file_with_no_sections() {
        let bytes = Writer::new(b'T', 3).finish();
        assert_eq!(bytes.len(), 16);
        let file = Csb::parse(&bytes, b'T').unwrap();
        assert_eq!(file.version(), 3);
        assert_eq!(file.sections().count(), 0);
    }
}
