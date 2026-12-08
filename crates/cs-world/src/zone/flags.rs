use std::{collections::BTreeMap, f64::consts::TAU, num::NonZeroU8};

use cs_formats::zone::Flag;
use glam::Mat4;

use super::{FrameError, check_elapsed, world_matrix};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlagVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
}

/// Local cloth geometry and wave state for one flag.
#[derive(Debug)]
pub struct FlagCloth<'a> {
    flag: &'a Flag,
    phase: f64,
    vertices: Vec<FlagVertex>,
    indices: Vec<u16>,
}

impl<'a> FlagCloth<'a> {
    /// Builds a cloth for a flag from a validated zone.
    pub fn new(flag: &'a Flag) -> Self {
        let d = u16::from(flag.divisions.clamp(1, 64));
        let stride = d + 1;
        let mut vertices = Vec::with_capacity(usize::from(stride).pow(2));
        let mut indices = Vec::with_capacity(usize::from(d).pow(2) * 6);
        for r in 0..=d {
            let v = f32::from(r) / f32::from(d);
            for c in 0..=d {
                let mut u = f32::from(c) / f32::from(d);
                if c == d {
                    u -= flag.last_column_inset;
                }
                vertices.push(FlagVertex {
                    position: [u * flag.width, v * flag.height, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    uv: [u, 1.0 - v],
                });
                if r < d && c < d {
                    let a = r * stride + c;
                    let b = a + 1;
                    let c = a + stride;
                    indices.extend([a, b, c, b, c + 1, c]);
                }
            }
        }
        let mut cloth = Self {
            flag,
            phase: 0.0,
            vertices,
            indices,
        };
        cloth.wave();
        cloth
    }

    pub fn world_matrix(&self) -> Mat4 {
        world_matrix(self.flag.position, self.flag.rotation, self.flag.scale)
    }

    pub fn vertices(&self) -> &[FlagVertex] {
        &self.vertices
    }

    pub fn indices(&self) -> &[u16] {
        &self.indices
    }

    /// Advances the phase on visible frames. The caller supplies the frame's culling result.
    pub fn advance(&mut self, elapsed: f64, culled: bool) -> Result<(), FrameError> {
        check_elapsed(elapsed)?;
        if !culled && !self.flag.is_static {
            self.phase += 30.0 * elapsed * f64::from(self.flag.speed);
            if self.phase > 2.0 * TAU {
                self.phase -= 2.0 * TAU;
            }
            self.wave();
        }
        Ok(())
    }

    fn wave(&mut self) {
        if self.flag.is_static {
            return;
        }
        let stride = usize::from(self.flag.divisions.clamp(1, 64)) + 1;
        let amplitude = f64::from(self.flag.amplitude) / stride as f64;
        let offsets = (0..stride).map(|c| {
            let c = c as f64;
            ((c - 6.0 * self.phase).sin() * c * amplitude) as f32
        });
        let mut heights = [0.0; 65];
        for (height, offset) in heights.iter_mut().zip(offsets) {
            *height = offset;
        }
        for row in self.vertices.chunks_exact_mut(stride) {
            for (vertex, height) in row.iter_mut().zip(heights) {
                let [x, y, _] = vertex.position;
                vertex.position = [x, y, height];
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Emblem {
    Texture(String),
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagTexture<'a> {
    Texture(&'a str),
    Untextured,
    Hidden,
}

/// Shared overrides for all flags that use a given emblem slot.
#[derive(Debug, Default)]
pub struct EmblemSlots(BTreeMap<NonZeroU8, Emblem>);

impl EmblemSlots {
    pub fn set(&mut self, slot: NonZeroU8, emblem: Emblem) {
        self.0.insert(slot, emblem);
    }

    pub fn clear(&mut self, slot: NonZeroU8) {
        self.0.remove(&slot);
    }

    pub fn texture<'a>(&'a self, flag: &'a Flag) -> FlagTexture<'a> {
        match NonZeroU8::new(flag.emblem_slot).and_then(|slot| self.0.get(&slot)) {
            Some(Emblem::Texture(texture)) => FlagTexture::Texture(texture),
            Some(Emblem::Hidden) => FlagTexture::Hidden,
            None => flag
                .texture
                .as_deref()
                .map_or(FlagTexture::Untextured, FlagTexture::Texture),
        }
    }
}
