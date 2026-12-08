use crate::csb::Writer;

use super::*;

impl WalkGrid {
    /// Validates and encodes this walk grid to CSB bytes with sections in spec order (`HEAD`, `CELL`).
    ///
    /// Output is deterministic for identical input (PKG-102).
    pub fn to_bytes(&self) -> Result<Vec<u8>, Error> {
        self.validate()?;
        let mut head = Writer::section();
        head.f32s(&self.header.origin)
            .f32(self.header.cell_size)
            .u32(self.header.columns)
            .u32(self.header.rows)
            .u32(self.header.flags.bits());
        let mut cell = Writer::section();
        cell.bytes(&self.cells);
        Ok(Writer::new(KIND, FORMAT_VERSION)
            .push(*b"HEAD", head.finish())
            .push(*b"CELL", cell.finish())
            .finish())
    }
}
