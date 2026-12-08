use std::ops::Range;
use std::sync::Arc;

use cs_formats::mesh::{ProgressiveMesh, ProgressiveState, Target};

use super::{IndexDraw, MeshDraw, MeshHandle, MeshProfileSettings};

const WORD: usize = wgpu::COPY_BUFFER_ALIGNMENT as usize;

/// The working detail and GPU index buffer of one drawn instance (MESH-011 to MESH-015).
#[derive(Debug)]
pub struct ProgressiveInstance {
    mesh: Arc<ProgressiveMesh>,
    state: ProgressiveState,
    target: Target,
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    format: wgpu::IndexFormat,
    uploaded: Vec<u8>,
    dirty_words: Vec<usize>,
    next_word: usize,
    // Keep the shared asset ID live while any instance uses its vertex buffer.
    _asset: MeshHandle,
}

impl ProgressiveInstance {
    /// Starts at lowest detail, copying indices from the shared buffer on the GPU.
    /// Returns None if the asset is unavailable or the requested primitive is absent or static.
    pub fn new(asset: &MeshHandle, mesh: usize, primitive: usize) -> Option<Self> {
        let gpu = asset.gpu();
        let primitive = asset.asset()?.meshes.get(mesh)?.primitives.get(primitive)?;
        let mesh = primitive.progressive.clone()?;
        let source = primitive.indices.as_ref()?;
        let index_buffer = gpu.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("progressive instance indices"),
            size: source.buffer.size(),
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let mut encoder = gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("initialize progressive instance indices"),
            });
        encoder.copy_buffer_to_buffer(&source.buffer, 0, &index_buffer, 0, source.buffer.size());
        gpu.queue().submit([encoder.finish()]);

        let format = source.format;
        let uploaded = (0..(source.buffer.size() as usize / WORD))
            .flat_map(|word| index_word(mesh.indices(), word, format))
            .collect();
        Some(Self {
            state: mesh.lowest(),
            mesh,
            target: Target::Unchanged,
            vertex_buffer: primitive.vertex_buffer.clone(),
            index_buffer,
            format,
            uploaded,
            dirty_words: Vec::new(),
            next_word: 0,
            _asset: asset.clone(),
        })
    }

    /// Queues a target vertex count for the next update.
    pub fn set_target(&mut self, vertices: i64) {
        self.target = Target::Count(vertices);
    }

    /// Queues the LOD target for a camera distance or a caller-scaled detail value (MESH-014).
    /// Returns the target chosen by the format's pure function.
    pub fn set_distance(&mut self, distance: f32) -> Target {
        self.target = self.mesh.target(distance);
        self.target
    }

    /// CPU detail, including active counts and step cursor. During a budgeted transition the
    /// GPU can lag this state until the remaining changed ranges have been written.
    pub fn state(&self) -> &ProgressiveState {
        &self.state
    }

    /// The instance bindings once its index writes are queued in full.
    pub fn draw(&self) -> Option<MeshDraw<'_>> {
        self.dirty_words.is_empty().then(|| MeshDraw {
            vertex_buffer: &self.vertex_buffer,
            vertices: 0..self.state.vertex_count(),
            indices: Some(IndexDraw {
                buffer: &self.index_buffer,
                format: self.format,
                range: 0..self.state.index_count(),
            }),
        })
    }

    /// Applies the MESH-015 opaque cutoff to the active index count.
    pub fn opaque_draw(&self, settings: MeshProfileSettings) -> Option<MeshDraw<'_>> {
        if self.state.draws_opaque(settings.min_opaque_indices) {
            self.draw()
        } else {
            None
        }
    }

    /// Applies a queued target and writes only changed index ranges. Returns bytes written,
    /// including aligned neighbours. Call before submitting draws on this device's queue.
    pub fn update(&mut self, queue: &wgpu::Queue) -> usize {
        let written = self.update_budgeted(queue, usize::MAX);
        if self.target == Target::Unchanged {
            written
        } else {
            written + self.update_budgeted(queue, usize::MAX)
        }
    }

    /// As [Self::update], with a byte limit. A partial write suspends drawing until the
    /// remaining ranges are queued. The latest target set during that transition is applied
    /// on a subsequent update. Pass the remaining frame budget when sharing it with streaming.
    pub fn update_budgeted(&mut self, queue: &wgpu::Queue, budget: usize) -> usize {
        if budget < WORD {
            return 0;
        }
        if self.dirty_words.is_empty() {
            self.apply_target();
        }
        let count = (self.dirty_words.len() - self.next_word).min(budget / WORD);
        let end = self.next_word + count;
        if let Some(words) = self.dirty_words.get(self.next_word..end) {
            for run in words.chunk_by(|a, b| *a + 1 == *b) {
                if let Some((&first, &last)) = run.first().zip(run.last())
                    && let Some(bytes) = self.uploaded.get_mut(first * WORD..(last + 1) * WORD)
                {
                    for (&word, dest) in run.iter().zip(bytes.as_chunks_mut::<WORD>().0) {
                        *dest = index_word(self.state.indices(), word, self.format);
                    }
                    queue.write_buffer(&self.index_buffer, (first * WORD) as u64, bytes);
                }
            }
        }
        self.next_word = end;
        if self.next_word == self.dirty_words.len() {
            self.dirty_words.clear();
            self.next_word = 0;
        }
        count * WORD
    }

    fn apply_target(&mut self) {
        let target = std::mem::replace(&mut self.target, Target::Unchanged);
        let steps = self.move_state(target);
        let indices_per_word = match self.format {
            wgpu::IndexFormat::Uint16 => 2,
            wgpu::IndexFormat::Uint32 => 1,
        };
        for step in self.mesh.steps().get(steps).unwrap_or_default() {
            let start = step.positions_start as usize;
            let end = start + step.positions_count as usize;
            let positions = self.mesh.positions().get(start..end).unwrap_or_default();
            self.dirty_words
                .extend(positions.iter().map(|&p| p as usize / indices_per_word));
        }
        self.dirty_words.sort_unstable();
        self.dirty_words.dedup();
        self.dirty_words.retain(|&word| {
            let offset = word * WORD;
            let new = index_word(self.state.indices(), word, self.format);
            self.uploaded.get(offset..offset + WORD) != Some(new.as_slice())
        });
    }

    fn move_state(&mut self, target: Target) -> Range<usize> {
        let first = self.state.cursor();
        if let Target::Count(vertices) = target
            && vertices < i64::from(self.state.vertex_count())
        {
            // Track the lowest cursor visited before must_continue can refine again.
            while i64::from(self.state.vertex_count()) > vertices && self.state.coarsen(&self.mesh) {}
            let lowest = self.state.cursor();
            while self
                .mesh
                .steps()
                .get(self.state.cursor())
                .is_some_and(|step| step.must_continue)
            {
                self.state.refine(&self.mesh);
            }
            lowest..first.max(self.state.cursor())
        } else {
            self.state.apply(&self.mesh, target);
            first..self.state.cursor()
        }
    }
}

fn index_word(indices: &[u32], word: usize, format: wgpu::IndexFormat) -> [u8; WORD] {
    let index = |i| indices.get(i).copied().unwrap_or_default();
    match format {
        wgpu::IndexFormat::Uint16 => {
            let [a, b] = (index(word * 2) as u16).to_le_bytes();
            let [c, d] = (index(word * 2 + 1) as u16).to_le_bytes();
            [a, b, c, d]
        }
        wgpu::IndexFormat::Uint32 => index(word).to_le_bytes(),
    }
}
