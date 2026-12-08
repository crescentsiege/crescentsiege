//! Zone placement assets (`.cszone`, ZON-001 to ZON-003 and ZON-020 to ZON-021).

use crate::csb::{self, Tag, TagName};

mod read;
mod validate;
mod write;

pub const FORMAT_VERSION: u16 = 1;
pub const KIND: u8 = b'Z';

const MAX_OBJECTS: u32 = 65_535;
const MAX_FACES: u32 = 1_048_576;
const MAX_LIST: u32 = 65_535;
const MAX_INDICES: usize = 16_777_216;
const MAX_AREAS: u32 = 4_096;
const MAX_LIGHTS: u32 = 1_024;
const MAX_FLAGS: u32 = 1_024;
const MAX_BIRDS: u32 = 256;
const MAX_SOUND_SETS: u32 = 256;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Container(#[from] csb::Error),
    #[error("unsupported zone format version {0}")]
    Version(u16),
}

fn invalid(tag: Tag, message: impl Into<String>) -> Error {
    csb::Error::Section {
        tag: TagName(tag),
        message: message.into(),
    }
    .into()
}

/// A decoded zone. Positions and collision triangles are in world metres.
#[derive(Debug, Clone, PartialEq)]
pub struct Zone {
    pub header: Header,
    pub shapes: Vec<String>,
    pub objects: Vec<Object>,
    pub object_effects: Vec<ObjectEffect>,
    pub grid: Grid,
    pub faces: Vec<Face>,
    pub arrival: Option<Arrival>,
    pub areas: Vec<Area>,
    pub sound_sets: Vec<SoundSet>,
    pub sound_areas: Vec<SoundArea>,
    pub lights: Vec<Light>,
    pub flags: Vec<Flag>,
    pub birds: Vec<Bird>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    pub grid_origin: [f32; 2],
    pub sub_cell_size: f32,
    pub sub_cells_per_cell: u8,
    pub cells_x: u16,
    pub cells_z: u16,
    pub map_min: [f32; 2],
    pub map_max: [f32; 2],
    pub ray_top: f32,
    pub terrain: String,
}

impl Header {
    /// Flat main-cell index, in z-major order with x varying fastest.
    pub fn cell_index(&self, [x, z]: [u16; 2]) -> Option<usize> {
        (x < self.cells_x && z < self.cells_z)
            .then(|| usize::from(z) * usize::from(self.cells_x) + usize::from(x))
    }

    /// Main-cell coordinates of a point in the grid.
    pub fn main_cell(&self, position: [f32; 2]) -> Option<[u16; 2]> {
        self.cell_at(position, u16::from(self.sub_cells_per_cell), 1)
    }

    /// Sub-cell coordinates across the whole grid.
    pub fn sub_cell(&self, position: [f32; 2]) -> Option<[u16; 2]> {
        self.cell_at(position, 1, u16::from(self.sub_cells_per_cell))
    }

    fn cell_at(&self, [x, z]: [f32; 2], side_factor: u16, count_factor: u16) -> Option<[u16; 2]> {
        let [gx, gz] = self.grid_origin;
        let side = f64::from(self.sub_cell_size) * f64::from(side_factor);
        let coordinate = |value: f32, origin: f32, count: u16| {
            let index = ((f64::from(value) - f64::from(origin)) / side).floor();
            let limit = count.checked_mul(count_factor)?;
            (index >= 0.0 && index < f64::from(limit)).then_some(index as u16)
        };
        Some([coordinate(x, gx, self.cells_x)?, coordinate(z, gz, self.cells_z)?])
    }

    fn cell_count(&self) -> usize {
        usize::from(self.cells_x) * usize::from(self.cells_z)
    }

    fn lists_per_cell(&self) -> usize {
        usize::from(self.sub_cells_per_cell).pow(2)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CellType {
    Absent = 0,
    Normal = 1,
    NoCamera = 2,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grid {
    /// Indexed by `b * cells_x + a`.
    pub cell_types: Vec<CellType>,
    pub lists: GridLists,
}

/// Per-sub-cell face indices in file order. Each main cell has either no sub-cells or k²
/// consecutive lists. The lists share a single index buffer to keep empty lists inexpensive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GridLists {
    lists_per_cell: usize,
    cell_starts: Vec<u32>,
    ends: Vec<u32>,
    indices: Vec<u32>,
}

impl GridLists {
    /// Builds the lists, consuming one list per sub-cell of each non-absent main cell.
    pub fn from_lists(
        cell_types: &[CellType],
        sub_cells_per_cell: u8,
        lists: impl IntoIterator<Item = impl AsRef<[u32]>>,
    ) -> Result<Self, Error> {
        let tag = *b"GRID";
        if !(1..=16).contains(&sub_cells_per_cell) || cell_types.len() > 1024 * 1024 {
            return Err(invalid(tag, "invalid main-cell count or sub-cell divisions"));
        }
        let per_cell = usize::from(sub_cells_per_cell).pow(2);
        let mut grid = Self::new(cell_types, per_cell);
        let mut lists = lists.into_iter();
        for _ in 0..active_lists(cell_types, per_cell) {
            let list = lists
                .next()
                .ok_or_else(|| invalid(tag, "missing sub-cell list"))?;
            let list = list.as_ref();
            grid.check_list(list.len(), tag)?;
            grid.indices.extend_from_slice(list);
            grid.ends.push(grid.indices.len() as u32);
        }
        if lists.next().is_some() {
            return Err(invalid(tag, "too many sub-cell lists"));
        }
        Ok(grid)
    }

    /// Looks up a list by flat main-cell index and row-major local sub-cell index.
    pub fn list(&self, main_cell: usize, local_sub_cell: usize) -> Option<&[u32]> {
        if local_sub_cell >= self.lists_per_cell {
            return None;
        }
        let &start = self.cell_starts.get(main_cell)?;
        if start == u32::MAX {
            return None;
        }
        self.flat_list((start as usize).checked_add(local_sub_cell)?)
    }

    /// Looks up a list by sub-cell coordinates across the whole grid.
    pub fn at(&self, header: &Header, [i, j]: [u16; 2]) -> Option<&[u32]> {
        let k = u16::from(header.sub_cells_per_cell);
        if usize::from(k).pow(2) != self.lists_per_cell {
            return None;
        }
        let main = header.cell_index([i / k, j / k])?;
        let local = usize::from(j % k) * usize::from(k) + usize::from(i % k);
        self.list(main, local)
    }

    /// Iterates the lists of non-absent main cells in storage order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &[u32]> {
        let mut start = 0;
        self.ends.iter().map(move |&end| {
            let list = self.indices.get(start..end as usize).unwrap_or_default();
            start = end as usize;
            list
        })
    }

    fn new(cell_types: &[CellType], per_cell: usize) -> Self {
        let mut next = 0;
        let cell_starts = cell_types
            .iter()
            .map(|cell| {
                if *cell == CellType::Absent {
                    u32::MAX
                } else {
                    let start = next;
                    next += per_cell as u32;
                    start
                }
            })
            .collect();
        Self {
            lists_per_cell: per_cell,
            cell_starts,
            ends: Vec::new(),
            indices: Vec::new(),
        }
    }

    fn flat_list(&self, list: usize) -> Option<&[u32]> {
        let start = list
            .checked_sub(1)
            .and_then(|i| self.ends.get(i))
            .copied()
            .unwrap_or(0);
        self.indices.get(start as usize..*self.ends.get(list)? as usize)
    }

    fn check_list(&self, len: usize, tag: Tag) -> Result<(), Error> {
        if len > MAX_LIST as usize || self.indices.len() + len > MAX_INDICES {
            return Err(invalid(tag, "sub-cell face indices exceed the limit"));
        }
        Ok(())
    }
}

fn active_lists(cell_types: &[CellType], per_cell: usize) -> usize {
    cell_types
        .iter()
        .filter(|&&kind| kind != CellType::Absent)
        .count()
        * per_cell
}

#[derive(Debug, Clone, PartialEq)]
pub struct Arrival {
    pub faces: Vec<Face>,
    /// Uses the main cell types in `GRID`.
    pub lists: GridLists,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face {
    pub vertices: [[f32; 3]; 3],
    pub wall: bool,
    pub arrival: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ObjectFlags {
    pub movable: bool,
    pub server_owned: bool,
    pub never_culled: bool,
    pub part_collision: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Object {
    pub shape: u32,
    pub position: [f32; 3],
    /// Quaternion in x, y, z, w order.
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub home_cell: [u16; 2],
    pub flags: ObjectFlags,
    pub event_id: u32,
    pub event_kind: u16,
    pub nation: u8,
    pub link_id: u32,
    pub link_state: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ObjectEffect {
    pub object: u32,
    pub effect: String,
    pub offset: [f32; 3],
    pub scale: f32,
    pub rotation: [f32; 4],
}

/// An inclusive rectangle on the world x-z plane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub min: [f32; 2],
    pub max: [f32; 2],
}

impl Rect {
    pub fn contains(self, [x, z]: [f32; 2]) -> bool {
        let [min_x, min_z] = self.min;
        let [max_x, max_z] = self.max;
        x >= min_x && x <= max_x && z >= min_z && z <= max_z
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AreaShape {
    Rectangle(Rect),
    Circle { center: [f32; 2], radius: f32 },
}

impl AreaShape {
    pub fn contains(self, point: [f32; 2]) -> bool {
        match self {
            Self::Rectangle(rect) => rect.contains(point),
            Self::Circle {
                center: [cx, cz],
                radius,
            } => {
                let [x, z] = point;
                let dx = f64::from(x) - f64::from(cx);
                let dz = f64::from(z) - f64::from(cz);
                dx * dx + dz * dz <= f64::from(radius).powi(2)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AreaAction {
    None = 0,
    Notice = 1,
    Chat = 2,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Area {
    pub shape: AreaShape,
    pub action: AreaAction,
    pub code: u16,
    pub colour: u32,
    /// Fade-in, hold and fade-out, in seconds.
    pub timing: [f32; 3],
    pub keep_effect: bool,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SoundSlot {
    pub sound: Option<String>,
    pub interval: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SoundSet {
    pub loops: [SoundSlot; 4],
    pub points: [SoundSlot; 4],
    pub music: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoundArea {
    pub rect: Rect,
    pub set: u16,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Light {
    pub position: [f32; 3],
    pub diffuse: [f32; 4],
    pub specular: [f32; 4],
    pub ambient: [f32; 4],
    pub range: f32,
    pub attenuation: [f32; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Flag {
    pub position: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
    pub texture: Option<String>,
    pub divisions: u8,
    pub emblem_slot: u8,
    pub is_static: bool,
    pub speed: f32,
    pub amplitude: f32,
    pub width: f32,
    pub height: f32,
    pub last_column_inset: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bird {
    pub shape: String,
    pub pivot: [f32; 3],
    pub radius: f32,
    pub radius_y: f32,
    pub speed: f32,
    pub heading_offset: f32,
}

/// Validates an encoded zone asset.
pub fn validate(bytes: &[u8]) -> Result<(), Error> {
    Zone::from_slice(bytes).map(|_| ())
}
