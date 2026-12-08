use crate::csb::{Csb, Reader};

use super::*;

impl WalkGrid {
    /// Reads and validates a version-1 CSB walk grid (SVD-020, PKG-101).
    pub fn from_slice(bytes: &[u8]) -> Result<Self, Error> {
        let (header, cell_slice) = parse_sections(bytes)?;
        let mut cells = Vec::new();
        cells
            .try_reserve_exact(cell_slice.len())
            .map_err(|err| invalid(*b"CELL", format!("cannot allocate cell buffer: {err}")))?;
        cells.extend_from_slice(cell_slice);
        Ok(Self { header, cells })
    }
}

pub(super) fn parse_sections(bytes: &[u8]) -> Result<(Header, &[u8]), Error> {
    let file = Csb::parse(bytes, KIND)?;
    if file.version() != FORMAT_VERSION {
        return Err(Error::Version(file.version()));
    }
    let header = read_header(file.require(*b"HEAD")?)?;
    header.validate()?;
    let cells = read_cells(file.require(*b"CELL")?, &header)?;
    Ok((header, cells))
}

fn read_header(mut r: Reader<'_>) -> Result<Header, Error> {
    let origin = r.f32s()?;
    let cell_size = r.f32()?;
    let columns = r.u32()?;
    let rows = r.u32()?;
    let bits = r.u32()?;
    r.finish()?;
    let flags = Flags::from_bits(bits)
        .ok_or_else(|| invalid(*b"HEAD", format!("unknown walk grid flags {bits:#010x}")))?;
    Ok(Header {
        origin,
        cell_size,
        columns,
        rows,
        flags,
    })
}

fn read_cells<'a>(mut r: Reader<'a>, header: &Header) -> Result<&'a [u8], Error> {
    let expected = header
        .cell_count()
        .ok_or_else(|| invalid(*b"HEAD", "grid cell count overflows"))?;
    let cells = r.bytes(expected)?;
    r.finish()?;
    validate::check_cells(cells)?;
    Ok(cells)
}
