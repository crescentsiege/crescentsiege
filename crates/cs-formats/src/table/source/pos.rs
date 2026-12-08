//! Byte offsets to 1-based line and column numbers.

use std::fmt;

/// A position in a source file: 1-based line, and 1-based column counted in characters (Unicode scalar
/// values) from the start of the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct SourceLoc {
    /// 1-based line.
    pub line: usize,
    /// 1-based column, in characters.
    pub column: usize,
}

impl SourceLoc {
    /// A position.
    #[must_use]
    pub fn new(line: usize, column: usize) -> Self {
        SourceLoc { line, column }
    }
}

impl fmt::Display for SourceLoc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.column)
    }
}

/// Line starts of a byte buffer. Lines end at `\n`; a `\r` before it belongs to the line it ends.
pub(crate) struct LineIndex<'a> {
    bytes: &'a [u8],
    starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        let mut starts = vec![0];
        starts.extend(
            bytes
                .iter()
                .enumerate()
                .filter(|(_, b)| **b == b'\n')
                .map(|(i, _)| i + 1),
        );
        LineIndex { bytes, starts }
    }

    /// The position of byte `offset` (clamped to the end of the buffer).
    pub(crate) fn loc(&self, offset: usize) -> SourceLoc {
        let offset = offset.min(self.bytes.len());
        // The last line start at or before `offset`.
        let line = self.starts.partition_point(|s| *s <= offset).max(1);
        let start = self.starts.get(line - 1).copied().unwrap_or(0);
        let column = self
            .bytes
            .get(start..offset)
            .unwrap_or_default()
            .iter()
            .filter(|b| (**b & 0xC0) != 0x80)
            .count();
        SourceLoc {
            line,
            column: column + 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_columns() {
        let text = "ab\n\u{e9}x\r\nz";
        let idx = LineIndex::new(text.as_bytes());
        assert_eq!(idx.loc(0), SourceLoc::new(1, 1));
        assert_eq!(idx.loc(1), SourceLoc::new(1, 2));
        assert_eq!(idx.loc(3), SourceLoc::new(2, 1));
        assert_eq!(
            idx.loc(5),
            SourceLoc::new(2, 2),
            "columns count characters, not bytes"
        );
        assert_eq!(idx.loc(8), SourceLoc::new(3, 1));
        assert_eq!(idx.loc(100), SourceLoc::new(3, 2));
        assert_eq!(LineIndex::new(b"").loc(0), SourceLoc::new(1, 1));
    }
}
