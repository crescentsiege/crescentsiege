//! Progressive meshes (MESH-010 to MESH-016): the step data model, its validation, the per-instance
//! working state with refine/coarsen and target-count moves, and the choice of a target from a detail value.

use std::fmt;

/// One refinement step (MESH-010).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Step {
    /// Added to the active index count when refining.
    pub indices_added: i32,
    /// Added to the active vertex count when refining.
    pub vertices_added: i32,
    /// First entry of this step in the positions list.
    pub positions_start: u32,
    /// Number of positions this step rewrites.
    pub positions_count: u32,
    /// The vertex those index positions return to when coarsening.
    pub collapse_target: u32,
    /// Refinement must continue past this step (MESH-013).
    pub must_continue: bool,
}

/// One level-of-detail entry (MESH-010, MESH-014).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LodEntry {
    /// Detail value at which `vertex_count` applies.
    pub distance_value: f32,
    /// Target vertex count.
    pub vertex_count: i32,
}

/// Words per step record in the `steps` accessor.
pub const STEP_WORDS: usize = 6;
/// Words per LOD record in the `lod` accessor.
pub const LOD_WORDS: usize = 2;

/// Why progressive-mesh data was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressiveError(pub String);

impl fmt::Display for ProgressiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ProgressiveError {}

fn err(msg: impl Into<String>) -> ProgressiveError {
    ProgressiveError(msg.into())
}

/// Decodes step records from the `steps` accessor's 32-bit words: `indices_added`, `vertices_added`,
/// `positions_start`, `positions_count`, `collapse_target` (two's-complement `i32`), then `must_continue`
/// in the low byte of the sixth word, whose other three bytes must be zero.
///
/// # Errors
/// Not a whole number of records, a padding byte that is not zero, or a negative start, count or target.
pub fn steps_from_words(words: &[u32]) -> Result<Vec<Step>, ProgressiveError> {
    let (records, rest) = words.as_chunks::<STEP_WORDS>();
    if !rest.is_empty() {
        return Err(err(format!(
            "steps holds {} words, not a multiple of {STEP_WORDS}",
            words.len()
        )));
    }
    records
        .iter()
        .enumerate()
        .map(|(k, &[ia, va, ps, pc, ct, mc])| {
            if mc > 0xff {
                return Err(err(format!("step {k}: must_continue padding bytes are not zero")));
            }
            let nonneg = |w: u32, what: &str| {
                if (w as i32) < 0 {
                    Err(err(format!("step {k}: {what} is negative")))
                } else {
                    Ok(w)
                }
            };
            Ok(Step {
                indices_added: ia as i32,
                vertices_added: va as i32,
                positions_start: nonneg(ps, "positions_start")?,
                positions_count: nonneg(pc, "positions_count")?,
                collapse_target: nonneg(ct, "collapse_target")?,
                must_continue: mc != 0,
            })
        })
        .collect()
}

/// Encodes steps as the words [`steps_from_words`] reads (`must_continue` as 0 or 1).
#[must_use]
pub fn steps_to_words(steps: &[Step]) -> Vec<u32> {
    steps
        .iter()
        .flat_map(|s| {
            [
                s.indices_added as u32,
                s.vertices_added as u32,
                s.positions_start,
                s.positions_count,
                s.collapse_target,
                u32::from(s.must_continue),
            ]
        })
        .collect()
}

/// Decodes LOD records from the `lod` accessor's words: `distance_value` (IEEE `f32` bits) then
/// `vertex_count` (two's-complement `i32`).
///
/// # Errors
/// Not a whole number of records.
pub fn lod_from_words(words: &[u32]) -> Result<Vec<LodEntry>, ProgressiveError> {
    let (records, rest) = words.as_chunks::<LOD_WORDS>();
    if !rest.is_empty() {
        return Err(err(format!(
            "lod holds {} words, not a multiple of {LOD_WORDS}",
            words.len()
        )));
    }
    Ok(records
        .iter()
        .map(|&[d, c]| LodEntry {
            distance_value: f32::from_bits(d),
            vertex_count: c as i32,
        })
        .collect())
}

/// Encodes LOD entries as the words [`lod_from_words`] reads.
#[must_use]
pub fn lod_to_words(lod: &[LodEntry]) -> Vec<u32> {
    lod.iter()
        .flat_map(|e| [e.distance_value.to_bits(), e.vertex_count as u32])
        .collect()
}

/// A validated progressive mesh: its stored lowest-detail index array and refinement data.
#[derive(Debug, Clone, PartialEq)]
pub struct ProgressiveMesh {
    vertex_count: u32,
    indices: Vec<u32>,
    min_vertices: u32,
    min_indices: u32,
    steps: Vec<Step>,
    positions: Vec<u32>,
    lod: Vec<LodEntry>,
}

/// The target of a detail change (MESH-013, MESH-014).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Keep the current detail.
    Unchanged,
    /// Full detail: refine to the last step.
    Everything,
    /// Move to this vertex count by MESH-013.
    Count(i64),
}

/// The inputs of [`ProgressiveMesh::new`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProgressiveData {
    /// Vertices in the primitive's attribute accessors.
    pub vertex_count: u32,
    /// The stored index array, in its lowest-detail state.
    pub indices: Vec<u32>,
    /// Largest value an index may hold (65,535 for `u16` indices).
    pub index_max: u32,
    /// Active vertices at lowest detail.
    pub min_vertices: u32,
    /// Active indices at lowest detail.
    pub min_indices: u32,
    /// Refinement steps.
    pub steps: Vec<Step>,
    /// Index positions the steps rewrite.
    pub positions: Vec<u32>,
    /// LOD entries.
    pub lod: Vec<LodEntry>,
}

impl ProgressiveMesh {
    /// Validates progressive data (MESH-010): active counts within the arrays at every step, every step's
    /// positions within `positions`, every position within the index array, every collapse target below
    /// the vertex count, every index a step writes within `index_max`, and LOD entries sorted by
    /// `distance_value` (no NaN).
    ///
    /// # Errors
    /// The first rule broken.
    pub fn new(d: ProgressiveData) -> Result<ProgressiveMesh, ProgressiveError> {
        let index_len = d.indices.len() as u64;
        let vc = u64::from(d.vertex_count);
        if u64::from(d.min_vertices) > vc {
            return Err(err(format!(
                "min_vertices {} exceeds the vertex count {vc}",
                d.min_vertices
            )));
        }
        if u64::from(d.min_indices) > index_len {
            return Err(err(format!(
                "min_indices {} exceeds the index count {index_len}",
                d.min_indices
            )));
        }
        if let Some(p) = d.positions.iter().find(|p| u64::from(**p) >= index_len) {
            return Err(err(format!(
                "position {p} is outside the index array ({index_len} indices)"
            )));
        }
        let mut v = i64::from(d.min_vertices);
        let mut i = i64::from(d.min_indices);
        for (k, s) in d.steps.iter().enumerate() {
            let end = u64::from(s.positions_start) + u64::from(s.positions_count);
            if end > d.positions.len() as u64 {
                return Err(err(format!(
                    "step {k}: positions {}..{end} run past the {} positions",
                    s.positions_start,
                    d.positions.len()
                )));
            }
            if u64::from(s.collapse_target) >= vc {
                return Err(err(format!(
                    "step {k}: collapse_target {} is not below the vertex count {vc}",
                    s.collapse_target
                )));
            }
            if s.collapse_target > d.index_max {
                return Err(err(format!(
                    "step {k}: collapse_target {} does not fit the index type",
                    s.collapse_target
                )));
            }
            v += i64::from(s.vertices_added);
            i += i64::from(s.indices_added);
            if !(0..=vc as i64).contains(&v) {
                return Err(err(format!("step {k}: active vertex count {v} leaves 0..={vc}")));
            }
            if !(0..=index_len as i64).contains(&i) {
                return Err(err(format!(
                    "step {k}: active index count {i} leaves 0..={index_len}"
                )));
            }
            if s.positions_count > 0 && (v == 0 || v - 1 > i64::from(d.index_max)) {
                return Err(err(format!(
                    "step {k}: writes index {} which the index type cannot hold",
                    v - 1
                )));
            }
        }
        let mut prev = f32::NEG_INFINITY;
        for (k, e) in d.lod.iter().enumerate() {
            if e.distance_value.is_nan() {
                return Err(err(format!("lod {k}: distance_value is NaN")));
            }
            if e.distance_value < prev {
                return Err(err(format!("lod {k}: entries are not sorted by distance_value")));
            }
            prev = e.distance_value;
        }
        Ok(ProgressiveMesh {
            vertex_count: d.vertex_count,
            indices: d.indices,
            min_vertices: d.min_vertices,
            min_indices: d.min_indices,
            steps: d.steps,
            positions: d.positions,
            lod: d.lod,
        })
    }

    /// Vertices in the full vertex array.
    #[must_use]
    pub fn vertex_count(&self) -> u32 {
        self.vertex_count
    }

    /// The stored index array (lowest-detail state).
    #[must_use]
    pub fn indices(&self) -> &[u32] {
        &self.indices
    }

    /// Active vertices at lowest detail.
    #[must_use]
    pub fn min_vertices(&self) -> u32 {
        self.min_vertices
    }

    /// Active indices at lowest detail.
    #[must_use]
    pub fn min_indices(&self) -> u32 {
        self.min_indices
    }

    /// The steps.
    #[must_use]
    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    /// The index positions the steps rewrite.
    #[must_use]
    pub fn positions(&self) -> &[u32] {
        &self.positions
    }

    /// The LOD entries.
    #[must_use]
    pub fn lod(&self) -> &[LodEntry] {
        &self.lod
    }

    /// A working state at lowest detail (MESH-011).
    #[must_use]
    pub fn lowest(&self) -> ProgressiveState {
        ProgressiveState {
            indices: self.indices.clone(),
            vertices: i64::from(self.min_vertices),
            index_count: i64::from(self.min_indices),
            cursor: 0,
        }
    }

    /// The target for detail value `l` (MESH-014): with no LOD entries, everything; below the first entry's
    /// distance, its count; above the last, the last's count; at exactly the last distance, unchanged;
    /// otherwise entry i−1's count plus the count difference scaled (in `f32`) by where `l` lies between
    /// the two entries, with the SCALED DIFFERENCE truncated toward zero before it is added (the legacy rule
    /// of 51a §4.3). A NaN detail leaves the detail unchanged.
    #[must_use]
    pub fn target(&self, l: f32) -> Target {
        let (Some(first), Some(last)) = (self.lod.first(), self.lod.last()) else {
            return Target::Everything;
        };
        if l < first.distance_value {
            return Target::Count(i64::from(first.vertex_count));
        }
        if l > last.distance_value {
            return Target::Count(i64::from(last.vertex_count));
        }
        if l == last.distance_value {
            return Target::Unchanged;
        }
        for pair in self.lod.windows(2) {
            if let [a, b] = pair
                && l < b.distance_value
            {
                let frac = (l - a.distance_value) / (b.distance_value - a.distance_value);
                let diff = (i64::from(b.vertex_count) - i64::from(a.vertex_count)) as f32;
                // Truncate the scaled difference, not the sum: they differ when counts fall with distance.
                let delta = (diff * frac) as i64;
                return Target::Count(i64::from(a.vertex_count) + delta);
            }
        }
        Target::Unchanged
    }
}

/// The working state of one drawn instance (MESH-011): its own index array, active vertex count V, active
/// index count I and step cursor c. Use it only with the mesh that made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressiveState {
    indices: Vec<u32>,
    vertices: i64,
    index_count: i64,
    cursor: usize,
}

impl ProgressiveState {
    /// The working index array (all of it).
    #[must_use]
    pub fn indices(&self) -> &[u32] {
        &self.indices
    }

    /// The first I indices: the ones drawn.
    #[must_use]
    pub fn active_indices(&self) -> &[u32] {
        let n = usize::try_from(self.index_count)
            .unwrap_or(0)
            .min(self.indices.len());
        self.indices.get(..n).unwrap_or(&[])
    }

    /// Active vertex count V.
    #[must_use]
    pub fn vertex_count(&self) -> u32 {
        u32::try_from(self.vertices).unwrap_or(0)
    }

    /// Active index count I.
    #[must_use]
    pub fn index_count(&self) -> u32 {
        u32::try_from(self.index_count).unwrap_or(0)
    }

    /// Step cursor c.
    #[must_use]
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Whether the opaque pass draws this instance (MESH-015): I above `min_opaque_indices`.
    #[must_use]
    pub fn draws_opaque(&self, min_opaque_indices: u32) -> bool {
        self.index_count > i64::from(min_opaque_indices)
    }

    fn write_positions(&mut self, mesh: &ProgressiveMesh, step: &Step, value: u32) {
        let start = step.positions_start as usize;
        let end = start.saturating_add(step.positions_count as usize);
        for &p in mesh.positions.get(start..end).unwrap_or(&[]) {
            if let Some(slot) = self.indices.get_mut(p as usize) {
                *slot = value;
            }
        }
    }

    /// Refines one step (MESH-012). Returns false at c = N.
    pub fn refine(&mut self, mesh: &ProgressiveMesh) -> bool {
        let Some(step) = mesh.steps.get(self.cursor).copied() else {
            return false;
        };
        self.index_count += i64::from(step.indices_added);
        self.vertices += i64::from(step.vertices_added);
        let v = u32::try_from(self.vertices - 1).unwrap_or(0);
        self.write_positions(mesh, &step, v);
        self.cursor += 1;
        true
    }

    /// Coarsens one step (MESH-012). Returns false at c = 0.
    pub fn coarsen(&mut self, mesh: &ProgressiveMesh) -> bool {
        if self.cursor == 0 {
            return false;
        }
        let Some(step) = mesh.steps.get(self.cursor - 1).copied() else {
            return false;
        };
        self.cursor -= 1;
        self.index_count -= i64::from(step.indices_added);
        self.write_positions(mesh, &step, step.collapse_target);
        self.vertices -= i64::from(step.vertices_added);
        true
    }

    /// Moves toward vertex count `t` (MESH-013): refine while V < t without passing t, or coarsen while
    /// V > t, then refine while the step at c has `must_continue`. Nothing changes when t equals V.
    pub fn go_to(&mut self, mesh: &ProgressiveMesh, t: i64) {
        if t == self.vertices {
            return;
        }
        if t > self.vertices {
            while self.vertices < t {
                let Some(step) = mesh.steps.get(self.cursor) else {
                    break;
                };
                if self.vertices + i64::from(step.vertices_added) > t {
                    break;
                }
                self.refine(mesh);
            }
        } else {
            while self.vertices > t && self.coarsen(mesh) {}
        }
        self.continue_chain(mesh);
    }

    fn continue_chain(&mut self, mesh: &ProgressiveMesh) {
        while mesh.steps.get(self.cursor).is_some_and(|s| s.must_continue) {
            self.refine(mesh);
        }
    }

    /// Applies a [`Target`]: unchanged, refine to c = N, or [`ProgressiveState::go_to`].
    pub fn apply(&mut self, mesh: &ProgressiveMesh, target: Target) {
        match target {
            Target::Unchanged => {}
            Target::Everything => while self.refine(mesh) {},
            Target::Count(t) => self.go_to(mesh, t),
        }
    }

    /// Sets the detail from detail value `l` (MESH-014 then MESH-013).
    pub fn set_detail(&mut self, mesh: &ProgressiveMesh, l: f32) {
        self.apply(mesh, mesh.target(l));
    }
}
