//! CS terrain format version 1 (spec 16). See `docs/formats/terrain.md`.

mod binary;

pub use binary::{read, validate, write};

use crate::csb::{self, Reader, Tag, TagName};
use crate::table::ids::is_valid_asset_id;

pub const KIND_LETTER: u8 = b'T';
pub const ASSET_KIND: &str = "terrain";
pub const FORMAT_VERSION: u16 = 1;
pub const MIN_SAMPLES: u32 = 33;
pub const MAX_SAMPLES: u32 = 1025;
pub const PATCH_CELLS: u32 = 8;
pub const MAX_TILES: u32 = 4095;
pub const MAX_WATER_BODIES: u32 = 1024;
pub const NO_TILE: u16 = u16::MAX;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Csb(#[from] csb::Error),
    #[error("unsupported terrain format version {0}, expected {FORMAT_VERSION}")]
    Version(u16),
    #[error("terrain exceeds the CSB file size limit")]
    FileSize,
    #[error("cannot allocate terrain section {tag}: {source}")]
    Allocation {
        tag: TagName,
        source: std::collections::TryReserveError,
    },
}

fn invalid(tag: Tag, message: impl Into<String>) -> Error {
    Reader::new(tag, &[]).error(message).into()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Terrain {
    pub header: Header,
    pub heights: Vec<f32>,
    /// Signed-normalized XYZ components retained as their original words.
    pub normals: Option<Vec<[i16; 3]>>,
    pub cells: Vec<Cell>,
    /// Tile texture IDs in index order. An empty ID denotes an absent texture.
    pub tiles: Option<Vec<String>>,
    pub colour_map: Option<ColourMap>,
    pub light_map: Option<LightMap>,
    pub water: Option<Vec<WaterBody>>,
}

impl Terrain {
    /// Resolves a tile index, treating empty entries and missing indices as absent.
    pub fn tile_texture(&self, index: u16) -> Option<&str> {
        self.tiles
            .as_ref()?
            .get(usize::from(index))
            .map(String::as_str)
            .filter(|id| !id.is_empty())
    }

    /// Checks a terrain assembled in memory against the same rules as the file reader.
    pub fn check(&self) -> Result<(), Error> {
        self.header.check()?;
        let side = self.header.samples_per_side as usize;
        let count = side * side;
        if self.heights.len() != count || !self.heights.iter().all(|value| value.is_finite()) {
            return Err(invalid(*b"HGHT", "expected one finite height per sample"));
        }
        if self
            .normals
            .as_ref()
            .is_some_and(|normals| normals.len() != count)
        {
            return Err(invalid(*b"NRML", "expected one XYZ normal per sample"));
        }
        if self.cells.len() != (side - 1) * (side - 1) {
            return Err(invalid(*b"CELL", "expected one record per cell"));
        }
        let tiles = self.tiles.as_deref().unwrap_or_default();
        if tiles.len() > MAX_TILES as usize {
            return Err(invalid(*b"TILE", "tile count exceeds 4095"));
        }
        for id in tiles {
            check_asset(*b"TILE", id, true)?;
        }
        for cell in &self.cells {
            cell.check(tiles.len())?;
        }
        if let Some(map) = &self.colour_map {
            let count = colour_records(self.header, map.patches_per_record, map.records_per_side)?;
            if map.records.len() != count {
                return Err(invalid(*b"CMAP", "incorrect colour-map record count"));
            }
            for id in &map.records {
                check_asset(*b"CMAP", id, true)?;
            }
        }
        if let Some(map) = &self.light_map {
            map.check()?;
        }
        if let Some(water) = &self.water {
            if water.len() > MAX_WATER_BODIES as usize {
                return Err(invalid(*b"WATR", "water body count exceeds 1024"));
            }
            for body in water {
                body.check()?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Header {
    pub samples_per_side: u32,
    pub cell_size: f32,
    pub origin: [f32; 2],
    pub layer_blend: LayerBlend,
    pub colour_map_double_inset: bool,
}

impl Header {
    fn check(self) -> Result<(), Error> {
        let n = self.samples_per_side;
        if !(MIN_SAMPLES..=MAX_SAMPLES).contains(&n) || !(n - 1).is_multiple_of(PATCH_CELLS) {
            return Err(invalid(*b"HEAD", "sample side must be 8k + 1 in 33..=1025"));
        }
        if !self.cell_size.is_finite() || self.cell_size <= 0.0 || !finite(self.origin) {
            return Err(invalid(
                *b"HEAD",
                "expected finite origin and positive finite cell size",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LayerBlend {
    Add = 0,
    Over = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    /// Tile indices for layers 1 and 2. `NO_TILE` means the layer is absent.
    pub tiles: [u16; 2],
    pub orientations: [u8; 2],
    pub colour_map_cell: bool,
}

impl Cell {
    fn check(self, tile_count: usize) -> Result<(), Error> {
        if self.orientations.iter().any(|&code| code > 7) {
            return Err(invalid(*b"CELL", "orientation must be in 0..=7"));
        }
        let [_, second] = self.tiles;
        if second != NO_TILE && usize::from(second) >= tile_count {
            return Err(invalid(*b"CELL", "layer 2 tile index is out of range"));
        }
        Ok(())
    }

    /// The full-detail colour-map selection, including the layer 1 fallback.
    pub fn uses_colour_map(self, terrain: &Terrain) -> bool {
        let [first, _] = self.tiles;
        self.colour_map_cell || terrain.tile_texture(first).is_none()
    }
}

/// TER-020 UVs in corner order A, B, C, D.
pub fn tile_uvs(code: u8) -> Option<[[f32; 2]; 4]> {
    const A: [f32; 2] = [0.0, 0.0];
    const B: [f32; 2] = [1.0, 0.0];
    const C: [f32; 2] = [0.0, 1.0];
    const D: [f32; 2] = [1.0, 1.0];
    const UVS: [[[f32; 2]; 4]; 8] = [
        [A, B, C, D],
        [B, D, A, C],
        [D, C, B, A],
        [C, A, D, B],
        [B, A, D, C],
        [A, C, B, D],
        [C, D, A, B],
        [D, B, C, A],
    ];
    UVS.get(usize::from(code)).copied()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColourMap {
    pub patches_per_record: u16,
    pub records_per_side: u16,
    /// Row-major texture IDs. An empty ID denotes a record without a texture.
    pub records: Vec<String>,
}

impl ColourMap {
    /// TER-021 UV for a sample and an explicitly selected record, including its far edge.
    pub fn sample_uv(&self, record: [u16; 2], sample: [u32; 2], texels: u32) -> Option<[f32; 2]> {
        let [column, row] = record;
        let [i, j] = sample;
        let side = u32::from(self.patches_per_record) * PATCH_CELLS;
        if side == 0 || column >= self.records_per_side || row >= self.records_per_side || texels < 2 {
            return None;
        }
        let u = i.checked_sub(u32::from(column).checked_mul(side)?)?;
        let v = j.checked_sub(u32::from(row).checked_mul(side)?)?;
        (u <= side && v <= side).then(|| {
            [
                inset(u as f32 / side as f32, texels),
                inset(v as f32 / side as f32, texels),
            ]
        })
    }

    /// TER-021 and TER-022 for a full-detail cell, in corner order A, B, C, D.
    pub fn cell_uvs(&self, cell: [u32; 2], texels: u32, double_inset: bool) -> Option<[[f32; 2]; 4]> {
        let [i, j] = cell;
        let side = u32::from(self.patches_per_record) * PATCH_CELLS;
        let record = [
            u16::try_from(i.checked_div(side)?).ok()?,
            u16::try_from(j / side).ok()?,
        ];
        let right = i.checked_add(1)?;
        let far = j.checked_add(1)?;
        let [mut a, mut b, c, mut d] = [
            self.sample_uv(record, [i, j], texels)?,
            self.sample_uv(record, [right, j], texels)?,
            self.sample_uv(record, [i, far], texels)?,
            self.sample_uv(record, [right, far], texels)?,
        ];
        if double_inset {
            let step = 1.0 / side as f32;
            let u = inset(a[0] + step, texels);
            let v = inset(c[1] - step, texels);
            a[1] = v;
            b = [u, v];
            d[0] = u;
        }
        Some([a, b, c, d])
    }
}

fn inset(t: f32, texels: u32) -> f32 {
    let size = texels as f32;
    (t * (size - 2.0) + 1.0) / size
}

fn colour_records(header: Header, patches_per_record: u16, records_per_side: u16) -> Result<usize, Error> {
    let patches = (header.samples_per_side - 1) / PATCH_CELLS;
    if patches_per_record == 0
        || patches.div_ceil(u32::from(patches_per_record)) != u32::from(records_per_side)
    {
        return Err(invalid(
            *b"CMAP",
            "invalid patches per record or records per side",
        ));
    }
    let side = usize::from(records_per_side);
    Ok(side * side)
}

#[derive(Clone, Debug, PartialEq)]
pub struct LightMap {
    /// Colour texture with alpha, spanning the entire terrain.
    pub texture: String,
    pub texels_per_cell: u8,
    pub used_texels: u8,
    /// Scale applied to the texture's alpha.
    pub darkness: f32,
}

impl LightMap {
    fn check(&self) -> Result<(), Error> {
        check_asset(*b"LMAP", &self.texture, false)?;
        if self.used_texels == 0 || self.used_texels > self.texels_per_cell {
            return Err(invalid(*b"LMAP", "used texels must be in 1..=texels per cell"));
        }
        if !self.darkness.is_finite() || self.darkness < 0.0 {
            return Err(invalid(*b"LMAP", "darkness must be finite and non-negative"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum WaterKind {
    River = 0,
    Pond = 1,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sphere {
    pub centre: [f32; 3],
    pub radius: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WaterBody {
    pub kind: WaterKind,
    pub columns: u16,
    pub rows: u16,
    pub texture: String,
    pub caustics: String,
    pub bounds: Sphere,
    pub ceiling: f32,
    pub ripple_limit: f32,
    pub vertices: Vec<WaterVertex>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaterVertex {
    pub position: [f32; 3],
    pub colour: u32,
    pub uv: [f32; 2],
    pub bob_offset: f32,
    pub bob_dir: i8,
}

impl WaterVertex {
    fn check(self) -> Result<(), Error> {
        if !finite(self.position) || !finite(self.uv) || !self.bob_offset.is_finite() {
            return Err(invalid(
                *b"WATR",
                "vertex coordinates and bob offset must be finite",
            ));
        }
        if !(-1..=1).contains(&self.bob_dir) {
            return Err(invalid(*b"WATR", "vertex bob direction must be -1, 0 or 1"));
        }
        Ok(())
    }
}

impl WaterBody {
    fn vertex_count(&self) -> Result<usize, Error> {
        if self.columns < 2 || self.rows < 2 {
            return Err(invalid(
                *b"WATR",
                "water grid needs at least two columns and two rows",
            ));
        }
        Ok(usize::from(self.columns) * usize::from(self.rows))
    }

    fn check_header(&self) -> Result<(), Error> {
        check_asset(*b"WATR", &self.texture, false)?;
        match self.kind {
            WaterKind::River => check_asset(*b"WATR", &self.caustics, false)?,
            WaterKind::Pond if !self.caustics.is_empty() => {
                return Err(invalid(*b"WATR", "pond caustics reference must be empty"));
            }
            WaterKind::Pond => {}
        }
        if !finite(self.bounds.centre) || !self.bounds.radius.is_finite() || self.bounds.radius < 0.0 {
            return Err(invalid(
                *b"WATR",
                "culling sphere needs finite coordinates and a non-negative radius",
            ));
        }
        if !self.ceiling.is_finite()
            || !self.ripple_limit.is_finite()
            || (self.kind == WaterKind::Pond && self.ripple_limit < 0.0)
        {
            return Err(invalid(
                *b"WATR",
                "expected finite ripple fields and a non-negative pond ripple limit",
            ));
        }
        Ok(())
    }

    /// Validates the fields and vertex count of a water grid.
    pub fn check(&self) -> Result<(), Error> {
        self.check_header()?;
        if self.vertices.len() != self.vertex_count()? {
            return Err(invalid(*b"WATR", "incorrect water vertex count"));
        }
        for vertex in &self.vertices {
            vertex.check()?;
        }
        Ok(())
    }

    /// TER-041 triangle indices in grid order.
    pub fn triangles(&self) -> impl Iterator<Item = [u32; 3]> {
        let width = u32::from(self.columns);
        let height = u32::from(self.rows);
        (0..height.saturating_sub(1)).flat_map(move |row| {
            (0..width.saturating_sub(1)).flat_map(move |column| {
                let n = row * width + column;
                [[n + width, n, n + 1], [n + width, n + 1, n + width + 1]]
            })
        })
    }
}

fn check_asset(tag: Tag, id: &str, allow_empty: bool) -> Result<(), Error> {
    if (allow_empty && id.is_empty()) || is_valid_asset_id(id) {
        Ok(())
    } else {
        Err(invalid(tag, "invalid asset reference"))
    }
}

fn finite<const N: usize>(values: [f32; N]) -> bool {
    values.into_iter().all(f32::is_finite)
}

/// Decodes XYZ components independently, preserving the stored magnitude.
pub fn decode_normal(packed: [i16; 3]) -> [f32; 3] {
    packed.map(|component| f32::from(component) / f32::from(i16::MAX))
}

/// Quantizes a finite XYZ vector by rounding and saturating each component to an i16.
pub fn encode_normal(normal: [f32; 3]) -> Option<[i16; 3]> {
    if !finite(normal) {
        return None;
    }
    Some(normal.map(|component| (f64::from(component) * f64::from(i16::MAX)).round() as i16))
}
