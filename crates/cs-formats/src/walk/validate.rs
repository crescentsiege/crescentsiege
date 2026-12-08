use super::*;

impl Header {
    /// Validates an in-memory walk grid header (SVD-020).
    pub fn validate(&self) -> Result<(), Error> {
        let tag = *b"HEAD";
        if !self.origin.into_iter().all(f32::is_finite) {
            return Err(invalid(tag, "grid origin must be finite"));
        }
        if !self.cell_size.is_finite() || !(MIN_CELL_SIZE..=MAX_CELL_SIZE).contains(&self.cell_size) {
            return Err(invalid(
                tag,
                format!(
                    "cell_size {} outside {MIN_CELL_SIZE}..={MAX_CELL_SIZE}",
                    self.cell_size
                ),
            ));
        }
        if !(MIN_DIMENSION..=MAX_DIMENSION).contains(&self.columns)
            || !(MIN_DIMENSION..=MAX_DIMENSION).contains(&self.rows)
        {
            return Err(invalid(
                tag,
                format!(
                    "grid dimensions {}x{} outside {MIN_DIMENSION}..={MAX_DIMENSION}",
                    self.columns, self.rows
                ),
            ));
        }
        let total = u64::from(self.columns) * u64::from(self.rows);
        if total > MAX_CELLS as u64 {
            return Err(invalid(
                tag,
                format!("grid cell count {total} exceeds limit {MAX_CELLS}"),
            ));
        }
        Ok(())
    }
}

impl WalkGrid {
    /// Validates an in-memory walk grid before it is used or encoded (SVD-020).
    pub fn validate(&self) -> Result<(), Error> {
        self.header.validate()?;
        let expected = self
            .header
            .cell_count()
            .ok_or_else(|| invalid(*b"HEAD", "grid cell count overflows"))?;
        if self.cells.len() != expected {
            return Err(invalid(
                *b"CELL",
                format!("expected {expected} cells, found {}", self.cells.len()),
            ));
        }
        check_cells(&self.cells)
    }
}

pub(super) fn check_cells(cells: &[u8]) -> Result<(), Error> {
    if let Some((index, &value)) = cells
        .iter()
        .enumerate()
        .find(|&(_, &value)| value > CELL_WALKABLE)
    {
        return Err(invalid(
            *b"CELL",
            format!("invalid cell value {value} at index {index}; expected 0 or 1"),
        ));
    }
    Ok(())
}
