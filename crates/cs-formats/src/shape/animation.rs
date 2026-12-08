use crate::gltf::{ComponentType, Gltf, Interpolation, TargetPath};
use crate::mesh::collision::DecodedBudget;

use super::transform::{is_unit, lerp, slerp, unit_rotation};
use super::{ShapeError, Transform, invalid};

#[derive(Debug, Clone, PartialEq)]
struct Track<const N: usize> {
    times: Vec<f32>,
    values: Vec<[f32; N]>,
}

impl<const N: usize> Track<N> {
    fn sample(
        &self,
        t: f64,
        extrapolate: bool,
        interpolate: impl Fn([f32; N], [f32; N], f64) -> [f32; N],
    ) -> Option<[f32; N]> {
        let right = self.times.partition_point(|&time| f64::from(time) <= t);
        let right = if extrapolate { right.max(1) } else { right };
        if right == 0 {
            return self.values.first().copied();
        }
        let left = right - 1;
        let a = *self.values.get(left)?;
        let Some(&b) = self.values.get(right) else {
            return Some(a);
        };
        let start = f64::from(*self.times.get(left)?);
        let end = f64::from(*self.times.get(right)?);
        Some(interpolate(a, b, (t - start) / (end - start)))
    }
}

/// One looping animation of a shape's root transform (MESH-043).
#[derive(Debug, Clone, PartialEq)]
pub struct RootAnimation {
    duration: f64,
    translation: Option<Track<3>>,
    rotation: Option<Track<4>>,
    scale: Option<Track<3>>,
}

impl RootAnimation {
    pub(super) fn read(
        gltf: &Gltf,
        root: u32,
        budget: &mut DecodedBudget<'_>,
    ) -> Result<Option<Self>, ShapeError> {
        let clip = match gltf.document().animations.as_slice() {
            [] => return Ok(None),
            [clip] => clip,
            _ => return Err(invalid("animations", "a shape supports one root animation")),
        };
        let mut out = Self {
            duration: 0.0,
            translation: None,
            rotation: None,
            scale: None,
        };

        for (i, channel) in clip.channels.iter().enumerate() {
            let at = format!("animations[0].channels[{i}]");
            if channel.target.node != Some(root) {
                return Err(invalid(at, "a shape animation must target the root"));
            }
            let sampler = clip
                .samplers
                .get(channel.sampler as usize)
                .ok_or_else(|| invalid(&at, "no such sampler"))?;
            if sampler.interpolation != Interpolation::Linear {
                return Err(invalid(at, "a shape animation requires LINEAR interpolation"));
            }

            budget.charge_accessor(sampler.input, 4)?;
            budget.charge_accessor(sampler.output, 4)?;
            let times = gltf.read_f32(sampler.input as usize)?;
            if times.iter().any(|&t| !t.is_finite() || t < 0.0)
                || times.windows(2).any(|pair| matches!(pair, [a, b] if a >= b))
            {
                return Err(invalid(
                    at,
                    "key times must be finite, non-negative and strictly increasing",
                ));
            }
            if let Some(&last) = times.last() {
                out.duration = out.duration.max(f64::from(last));
            }

            let output = sampler.output as usize;
            match channel.target.path {
                TargetPath::Translation => {
                    out.translation = Some(Track {
                        times,
                        values: read_vectors(gltf, output, &at)?,
                    });
                }
                TargetPath::Scale => {
                    out.scale = Some(Track {
                        times,
                        values: read_vectors(gltf, output, &at)?,
                    });
                }
                TargetPath::Rotation => {
                    let mut values = gltf.read_vec::<4>(output)?;
                    let tolerance = match gltf.document().accessors.get(output).map(|a| a.component_type) {
                        Some(ComponentType::I8 | ComponentType::U8) => 0.016,
                        _ => 1e-4,
                    };
                    for q in &mut values {
                        if !is_unit(*q, tolerance) {
                            return Err(invalid(&at, "rotation keys must be unit quaternions"));
                        }
                        *q = unit_rotation(*q);
                    }
                    out.rotation = Some(Track { times, values });
                }
                TargetPath::Weights => return Err(invalid(at, "a shape animation only targets TRS")),
            }
        }
        Ok(Some(out))
    }

    /// Length of the loop in seconds, measured from zero to the largest key time.
    #[must_use]
    pub fn duration(&self) -> f64 {
        self.duration
    }

    pub(super) fn sample(&self, bind: Transform, time: f64) -> Transform {
        let t = if self.duration > 0.0 {
            let phase = time.rem_euclid(self.duration);
            if phase < self.duration { phase } else { 0.0 }
        } else {
            0.0
        };
        self.sample_at(bind, t, false)
    }

    /// Animation length in whole 1/30-second effect frames (FXR-051).
    pub fn effect_frame_count(&self) -> f32 {
        (self.duration * 30.0).round() as f32
    }

    /// Samples an effect frame without the shape loop, extending the first interval backwards.
    /// Components without a track keep the corresponding value of `bind` (FXR-051).
    pub fn sample_effect_frame(&self, bind: Transform, frame: f32) -> Transform {
        self.sample_at(bind, f64::from(frame / 30.0), true)
    }

    fn sample_at(&self, bind: Transform, t: f64, extrapolate: bool) -> Transform {
        Transform {
            translation: self
                .translation
                .as_ref()
                .and_then(|track| track.sample(t, extrapolate, lerp))
                .unwrap_or(bind.translation),
            rotation: self
                .rotation
                .as_ref()
                .and_then(|track| track.sample(t, extrapolate, slerp))
                .unwrap_or(bind.rotation),
            scale: self
                .scale
                .as_ref()
                .and_then(|track| track.sample(t, extrapolate, lerp))
                .unwrap_or(bind.scale),
        }
    }
}

fn read_vectors(gltf: &Gltf, output: usize, at: &str) -> Result<Vec<[f32; 3]>, ShapeError> {
    let values = gltf.read_vec::<3>(output)?;
    if values.iter().flatten().any(|v| !v.is_finite()) {
        return Err(invalid(at, "key values must be finite"));
    }
    Ok(values)
}
