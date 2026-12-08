//! NPC walk grid assets (`.cswalk`, SVD-020 to SVD-021).
//!
//! A walk grid is a CSB container (PKG-100) with kind letter `W`, format version 1, asset kind
//! `zone` and role `server`. It maps world-space `(x, z)` coordinates to a dense row-major grid
//! of blocked (`0`) and walkable (`1`) cells.

use crate::csb::{self, Tag, TagName};

mod read;
mod validate;
mod write;

/// File extension of compiled walk grid assets (SVD-020).
pub const SUFFIX: &str = ".cswalk";
/// CSB format version of walk grid assets (SVD-020).
pub const FORMAT_VERSION: u16 = 1;
/// CSB kind letter of walk grid assets (`CSBW`, SVD-020).
pub const KIND: u8 = b'W';

/// Minimum cell size in metres (SVD-020).
pub const MIN_CELL_SIZE: f32 = 0.25;
/// Maximum cell size in metres (SVD-020).
pub const MAX_CELL_SIZE: f32 = 64.0;
/// Minimum grid dimension along either axis (SVD-020).
pub const MIN_DIMENSION: u32 = 1;
/// Maximum grid dimension along either axis (SVD-020).
pub const MAX_DIMENSION: u32 = 8_192;
/// Maximum total cell count (`columns * rows`, SVD-020).
pub const MAX_CELLS: usize = 16_777_216;

/// Header flag bit 0: cells include their high-z edge and exclude their low-z edge (SVD-020, SVD-021).
pub const FLAG_Z_HIGH_CLOSED: u32 = 1 << 0;

/// Cell value marking a blocked cell (SVD-020).
pub const CELL_BLOCKED: u8 = 0;
/// Cell value marking a walkable cell (SVD-020).
pub const CELL_WALKABLE: u8 = 1;

/// Errors reading, validating or encoding a walk grid asset.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Container(#[from] csb::Error),
    #[error("unsupported walk grid format version {0}")]
    Version(u16),
}

fn invalid(tag: Tag, message: impl Into<String>) -> Error {
    csb::Error::Section {
        tag: TagName(tag),
        message: message.into(),
    }
    .into()
}

/// Header flags of a walk grid (SVD-020).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Flags {
    /// When set, `j = ceil((z - z0) / cell_size) - 1`, so each cell includes its high-z edge
    /// and excludes its low-z edge (SVD-021).
    pub z_high_closed: bool,
}

impl Flags {
    /// Encodes the flags to the `HEAD` section's `u32` bitfield.
    #[must_use]
    pub const fn bits(self) -> u32 {
        if self.z_high_closed { FLAG_Z_HIGH_CLOSED } else { 0 }
    }

    /// Decodes a `HEAD` section `u32` bitfield, rejecting any unknown bits.
    #[must_use]
    pub const fn from_bits(bits: u32) -> Option<Self> {
        if bits & !FLAG_Z_HIGH_CLOSED != 0 {
            None
        } else {
            Some(Self {
                z_high_closed: bits & FLAG_Z_HIGH_CLOSED != 0,
            })
        }
    }
}

/// Walk grid dimensions, world-space mapping and flags (`HEAD`, SVD-020).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Header {
    /// World-space origin `(x0, z0)` in metres.
    pub origin: [f32; 2],
    /// Side length of one square cell in metres (`0.25..=64.0`).
    pub cell_size: f32,
    /// Number of columns along `+x` (`1..=8_192`).
    pub columns: u32,
    /// Number of rows along `+z` (`1..=8_192`).
    pub rows: u32,
    /// Behaviour flags.
    pub flags: Flags,
}

impl Header {
    /// Total number of cells (`columns * rows`), or `None` on overflow.
    #[must_use]
    pub fn cell_count(&self) -> Option<usize> {
        let count = u64::from(self.columns).checked_mul(u64::from(self.rows))?;
        usize::try_from(count).ok()
    }

    /// Flat row-major cell index (`j * columns + i`) for in-bounds coordinates `[i, j]`.
    #[must_use]
    pub fn cell_index(&self, [i, j]: [u32; 2]) -> Option<usize> {
        if i < self.columns && j < self.rows {
            let index = u64::from(j) * u64::from(self.columns) + u64::from(i);
            usize::try_from(index).ok()
        } else {
            None
        }
    }

    /// Cell coordinates `[i, j]` of world point `[x, z]`, or `None` outside the grid (SVD-021).
    ///
    /// Uses `i = floor((x - x0) / cell_size)` and `j = floor((z - z0) / cell_size)` unless
    /// `flags.z_high_closed` is set, in which case `j = ceil((z - z0) / cell_size) - 1`.
    #[must_use]
    pub fn cell(&self, [x, z]: [f32; 2]) -> Option<[u32; 2]> {
        let [x0, z0] = self.origin;
        if !(self.cell_size > 0.0 && self.cell_size.is_finite()) || !x0.is_finite() || !z0.is_finite() {
            return None;
        }
        let i = axis_cell(x, x0, self.cell_size, self.columns, false)?;
        let j = axis_cell(z, z0, self.cell_size, self.rows, self.flags.z_high_closed)?;
        Some([i, j])
    }
}

fn axis_cell(point: f32, origin: f32, side: f32, count: u32, high_closed: bool) -> Option<u32> {
    let (point, origin, side) = (f64::from(point), f64::from(origin), f64::from(side));
    let edge = ((point - origin) / side).round();
    if !(0.0..=f64::from(count)).contains(&edge) {
        return None;
    }

    // Compare in world coordinates so normalizing the point cannot round it onto an edge.
    let offset = edge * side;
    let boundary = origin + offset;
    let below = if point == boundary {
        // Recover the rounding residual of the sum when it determines edge ownership.
        let (large, small) = if origin.abs() >= offset.abs() {
            (origin, offset)
        } else {
            (offset, origin)
        };
        let residual = small - (boundary - large);
        residual > 0.0 || (residual == 0.0 && high_closed)
    } else {
        point < boundary
    };
    let edge = edge as u32;
    if below {
        edge.checked_sub(1)
    } else {
        (edge < count).then_some(edge)
    }
}

/// A decoded NPC walk grid (`.cswalk`, SVD-020 and SVD-021).
#[derive(Debug, Clone, PartialEq)]
pub struct WalkGrid {
    pub header: Header,
    /// Row-major cell values (`j * columns + i`): [`CELL_BLOCKED`] (`0`) or [`CELL_WALKABLE`] (`1`).
    pub cells: Vec<u8>,
}

impl WalkGrid {
    /// Builds and validates a walk grid from its header fields and row-major cell values.
    pub fn new(
        origin: [f32; 2],
        cell_size: f32,
        columns: u32,
        rows: u32,
        flags: Flags,
        cells: Vec<u8>,
    ) -> Result<Self, Error> {
        let grid = Self {
            header: Header {
                origin,
                cell_size,
                columns,
                rows,
                flags,
            },
            cells,
        };
        grid.validate()?;
        Ok(grid)
    }

    /// Cell coordinates `[i, j]` of world point `[x, z]`, or `None` outside the grid (SVD-021).
    #[must_use]
    pub fn cell(&self, position: [f32; 2]) -> Option<[u32; 2]> {
        self.header.cell(position)
    }

    /// Stored value (`0` or `1`) at grid coordinates `[i, j]`, or `None` outside the grid.
    #[must_use]
    pub fn cell_value(&self, cell: [u32; 2]) -> Option<u8> {
        let index = self.header.cell_index(cell)?;
        self.cells.get(index).copied()
    }

    /// Whether grid cell `[i, j]` is in bounds and holds `1`.
    #[must_use]
    pub fn is_cell_walkable(&self, cell: [u32; 2]) -> bool {
        self.cell_value(cell) == Some(CELL_WALKABLE)
    }

    /// Whether world point `[x, z]` lies inside the grid on a walkable cell (SVD-021).
    ///
    /// Points outside the grid are blocked (`false`).
    #[must_use]
    pub fn is_walkable(&self, position: [f32; 2]) -> bool {
        self.cell(position)
            .is_some_and(|cell| self.is_cell_walkable(cell))
    }
}

/// Validates an encoded `.cswalk` asset without copying its cell buffer (SVD-020, PKG-101).
pub fn validate(bytes: &[u8]) -> Result<(), Error> {
    read::parse_sections(bytes).map(|_| ())
}
