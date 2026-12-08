use core::iter::Peekable;

use glam::{Vec2, Vec3};

use super::ZoneCollision;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellKind {
    Absent,
    Normal,
    NoCamera,
}

/// Whole-grid sub-cell coordinates in x and z.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubCell {
    pub i: u32,
    pub j: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grid {
    /// World x and z, in metres.
    pub origin: Vec2,
    pub sub_cell_size: f32,
    pub sub_cells_per_cell: u8,
    pub cells_x: u16,
    pub cells_z: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MainCell {
    pub kind: CellKind,
    /// `FACE` indices, one ordered list for each sub-cell in z-major, x-minor order.
    pub face_lists: Vec<Vec<u32>>,
    /// `XFAC` indices in the same layout. Empty when `XFAC` is absent.
    pub arrival_face_lists: Vec<Vec<u32>>,
}

impl Grid {
    fn counts(self) -> Option<(i32, i32)> {
        let k = i32::from(self.sub_cells_per_cell);
        let nx = i32::from(self.cells_x) * k;
        let nz = i32::from(self.cells_z) * k;
        (nx > 0 && nz > 0 && self.sub_cell_size > 0.0 && self.sub_cell_size.is_finite()).then_some((nx, nz))
    }

    pub(super) fn sub_cell(self, xz: Vec2) -> Option<SubCell> {
        let (nx, nz) = self.counts()?;
        let local = xz.as_dvec2() - self.origin.as_dvec2();
        let size = f64::from(self.sub_cell_size);
        let i = (local.x / size).floor();
        let j = (local.y / size).floor();
        (i >= 0.0 && i < f64::from(nx) && j >= 0.0 && j < f64::from(nz)).then_some(SubCell {
            i: i as u32,
            j: j as u32,
        })
    }
}

impl ZoneCollision {
    pub(super) fn cell_and_list(&self, cell: SubCell) -> Option<(&MainCell, usize)> {
        let k = u32::from(self.grid.sub_cells_per_cell);
        if k == 0 {
            return None;
        }
        let a = cell.i / k;
        let b = cell.j / k;
        let mx = u32::from(self.grid.cells_x);
        if a >= mx || b >= u32::from(self.grid.cells_z) {
            return None;
        }
        let main = self.cells.get((b * mx + a) as usize)?;
        let list = ((cell.j % k) * k + cell.i % k) as usize;
        Some((main, list))
    }

    fn keeps(&self, cell: SubCell, skip_no_camera: bool) -> bool {
        match self.cell_and_list(cell).map(|(main, _)| main.kind) {
            Some(CellKind::Normal) => true,
            Some(CellKind::NoCamera) => !skip_no_camera,
            _ => false,
        }
    }

    /// Returns the ZON-042 sub-cells in entry order, including closed-square corner contacts.
    pub fn walk_sub_cells(&self, a: Vec3, b: Vec3, skip_no_camera: bool, max_cells: usize) -> Vec<SubCell> {
        let Some((nx, nz)) = self.grid.counts().filter(|_| max_cells > 0) else {
            return Vec::new();
        };
        let a = Vec2::new(a.x, a.z);
        let b = Vec2::new(b.x, b.z);
        if a == b {
            return self
                .grid
                .sub_cell(a)
                .filter(|&cell| self.keeps(cell, skip_no_camera))
                .into_iter()
                .collect();
        }
        let origin = self.grid.origin.as_dvec2();
        let start = a.as_dvec2() - origin;
        let end = b.as_dvec2() - origin;
        let delta = b.as_dvec2() - a.as_dvec2();
        let size = f64::from(self.grid.sub_cell_size);
        let Some(x) = Axis::new(start.x, end.x, delta.x, size, nx) else {
            return Vec::new();
        };
        let Some(z) = Axis::new(start.y, end.y, delta.y, size, nz) else {
            return Vec::new();
        };

        let mut columns = AxisSweep::new(x.intervals());
        let mut rows = AxisSweep::new(z.intervals());
        let mut visits = Vec::new();
        loop {
            let entry = columns.next_entry().min(rows.next_entry());
            if !entry.is_finite() {
                return visits;
            }
            // A square first meets the segment when either axis enters its slab
            // while the other axis is inside its slab, including closed endpoints.
            let columns_at_entry = columns.at(entry);
            for row in rows.at(entry) {
                for col in columns_at_entry {
                    if row.entry != entry && col.entry != entry {
                        continue;
                    }
                    let cell = SubCell {
                        i: col.index as u32,
                        j: row.index as u32,
                    };
                    if self.keeps(cell, skip_no_camera) {
                        visits.push(cell);
                        if visits.len() == max_cells {
                            return visits;
                        }
                    }
                }
            }
        }
    }
}

struct Axis {
    start: f64,
    delta: f64,
    size: f64,
    first: i32,
    last: i32,
}

impl Axis {
    fn new(start: f64, end: f64, delta: f64, size: f64, count: i32) -> Option<Self> {
        if !start.is_finite() || !end.is_finite() {
            return None;
        }
        let first = ((start.min(end) / size).floor() as i32).max(0);
        let last = ((start.max(end) / size).floor() as i32).min(count - 1);
        (first <= last).then_some(Self {
            start,
            delta,
            size,
            first,
            last,
        })
    }

    fn interval(&self, index: i32) -> (f64, f64) {
        if self.delta == 0.0 {
            // The sole candidate contains the fixed coordinate.
            return (0.0, 1.0);
        }
        let low = (f64::from(index) * self.size - self.start) / self.delta;
        let high = (f64::from(index + 1) * self.size - self.start) / self.delta;
        (low.min(high).max(0.0), low.max(high).min(1.0))
    }

    fn intervals(&self) -> impl Iterator<Item = Interval> {
        let (first, last, reverse) = (self.first, self.last, self.delta < 0.0);
        (0..=last - first).filter_map(move |offset| {
            let index = if reverse { last - offset } else { first + offset };
            let (entry, exit) = self.interval(index);
            (entry <= exit).then_some(Interval { index, entry, exit })
        })
    }
}

#[derive(Clone, Copy)]
struct Interval {
    index: i32,
    entry: f64,
    exit: f64,
}

struct AxisSweep<I: Iterator<Item = Interval>> {
    pending: Peekable<I>,
    last: Option<Interval>,
    at_entry: Vec<Interval>,
}

impl<I: Iterator<Item = Interval>> AxisSweep<I> {
    fn new(intervals: I) -> Self {
        Self {
            pending: intervals.peekable(),
            last: None,
            at_entry: Vec::new(),
        }
    }

    fn next_entry(&mut self) -> f64 {
        self.pending
            .peek()
            .map_or(f64::INFINITY, |interval| interval.entry)
    }

    fn at(&mut self, entry: f64) -> &[Interval] {
        self.at_entry.clear();
        // Adjacent slabs share only a boundary, so one slab can carry over from
        // a strictly earlier entry. Any others enter at this parameter.
        self.at_entry
            .extend(self.last.filter(|interval| interval.exit >= entry));
        while let Some(interval) = self.pending.next_if(|interval| interval.entry == entry) {
            self.at_entry.push(interval);
            self.last = Some(interval);
        }
        self.at_entry.sort_unstable_by_key(|interval| interval.index);
        &self.at_entry
    }
}
