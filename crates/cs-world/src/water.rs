//! CPU animation of rivers and ponds (TER-042 and TER-043).

use cs_formats::{
    terrain::{self, Sphere, WaterBody, WaterKind, WaterVertex},
    texture::sequence::{self, Sequence},
};
pub use cs_profile::terrain::WaterSettings;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Terrain(#[from] terrain::Error),
    #[error("water simulation settings are out of range")]
    Settings,
    #[error("water frame time or step budget is out of range")]
    FrameTime,
}

/// Water assets with mutable animation state. Bounds remain those supplied by the asset.
#[derive(Debug)]
pub struct Water {
    bodies: Vec<AnimatedBody>,
    settings: WaterSettings,
    caustic_seconds: f64,
}

#[derive(Debug)]
struct AnimatedBody {
    body: WaterBody,
    animation: Animation,
}

#[derive(Debug)]
enum Animation {
    River { seconds: f64 },
    Pond(Pond),
}

impl Water {
    /// Starts a zone's water animation, including the one-time pond warm-up.
    /// The predicate receives the body's index and culling sphere.
    pub fn new(
        bodies: Vec<WaterBody>,
        settings: WaterSettings,
        mut visible: impl FnMut(usize, &Sphere) -> bool,
    ) -> Result<Self, Error> {
        if !settings.river_scroll.is_finite()
            || !settings.bob_interval.is_finite()
            || settings.bob_interval <= 0.0
            || [
                settings.bob_step,
                settings.bob_limit,
                settings.pond_diagonal,
                settings.pond_force,
                settings.pond_rate,
            ]
            .into_iter()
            .any(|value| !(0.0..=f64::from(f32::MAX)).contains(&value))
        {
            return Err(Error::Settings);
        }
        for body in &bodies {
            body.check()?;
        }
        let bodies = bodies
            .into_iter()
            .enumerate()
            .map(|(index, mut body)| {
                let animation = match body.kind {
                    WaterKind::River => Animation::River { seconds: 0.0 },
                    WaterKind::Pond => {
                        let mut pond = Pond::new(body.vertices.len());
                        if !settings.pond_warmup_visible_only || visible(index, &body.bounds) {
                            for _ in 0..settings.pond_warmup {
                                pond.step(&mut body, &settings);
                            }
                        }
                        Animation::Pond(pond)
                    }
                };
                AnimatedBody { body, animation }
            })
            .collect();
        Ok(Self {
            bodies,
            settings,
            caustic_seconds: 0.0,
        })
    }

    pub fn bodies(&self) -> impl ExactSizeIterator<Item = &WaterBody> {
        self.bodies.iter().map(|animated| &animated.body)
    }

    /// The frame selected by the zone clock, using the supplied sequence's own rate and loop mode.
    pub fn caustic_frame(&self, sequence: &Sequence) -> usize {
        sequence::frame_at(sequence, self.caustic_seconds)
    }

    /// Advances visible bodies and the shared caustic clock by a frame.
    pub fn advance(
        &mut self,
        elapsed: f64,
        mut visible: impl FnMut(usize, &Sphere) -> bool,
    ) -> Result<(), Error> {
        let caustic_seconds = self.caustic_seconds + elapsed;
        let pond_gain = (self.settings.pond_rate * elapsed) as f32;
        if elapsed < 0.0 || !caustic_seconds.is_finite() || !(0.0..u64::MAX as f32).contains(&pond_gain) {
            return Err(Error::FrameTime);
        }
        self.caustic_seconds = caustic_seconds;

        for (index, AnimatedBody { body, animation }) in self.bodies.iter_mut().enumerate() {
            if !visible(index, &body.bounds) {
                continue;
            }
            match animation {
                Animation::River { seconds } => advance_river(body, seconds, elapsed, &self.settings),
                Animation::Pond(pond) => {
                    pond.accumulator += pond_gain;
                    let steps = pond.accumulator as u64;
                    // Keep the remainder after subtracting one for each whole step.
                    pond.accumulator -= steps as f32;
                    for _ in 0..steps {
                        pond.step(body, &self.settings);
                    }
                }
            }
        }
        Ok(())
    }
}

fn advance_river(body: &mut WaterBody, seconds: &mut f64, elapsed: f64, settings: &WaterSettings) {
    *seconds += elapsed;
    let bob = *seconds >= settings.bob_interval;
    if bob {
        *seconds = 0.0;
    }
    let scroll = elapsed * settings.river_scroll;
    for vertex in &mut body.vertices {
        let [u, v] = vertex.uv;
        vertex.uv = [u, (f64::from(v) + scroll) as f32];
        if bob && vertex.bob_dir != 0 {
            vertex.bob_offset += settings.bob_step as f32 * f32::from(vertex.bob_dir);
            if vertex.bob_offset > settings.bob_limit as f32 {
                vertex.bob_dir = -1;
            } else if vertex.bob_offset < -(settings.bob_limit as f32) {
                vertex.bob_dir = 1;
            }
            vertex.position[1] += vertex.bob_offset;
        }
    }
}

#[derive(Debug)]
struct Pond {
    accumulator: f32,
    velocities: Vec<f64>,
    forces: Vec<f64>,
}

impl Pond {
    fn new(vertices: usize) -> Self {
        Self {
            accumulator: 0.0,
            velocities: vec![0.0; vertices],
            forces: vec![0.0; vertices],
        }
    }

    fn step(&mut self, body: &mut WaterBody, settings: &WaterSettings) {
        self.forces.fill(0.0);
        let width = usize::from(body.columns);
        let height = usize::from(body.rows);
        let limit = f64::from(body.ripple_limit);
        let diagonal = limit * settings.pond_diagonal;
        for row in 1..height - 1 {
            for column in 1..width - 1 {
                let centre = row * width + column;
                let Some(vertex) = body.vertices.get(centre) else {
                    continue;
                };
                let mut force = 0.0;
                for neighbour_row in row - 1..=row + 1 {
                    for neighbour_column in column - 1..=column + 1 {
                        let neighbour = neighbour_row * width + neighbour_column;
                        if neighbour == centre {
                            continue;
                        }
                        let (Some(vertex_n), Some(force_n)) =
                            (body.vertices.get(neighbour), self.forces.get_mut(neighbour))
                        else {
                            continue;
                        };
                        let delta = f64::from(y(vertex)) - f64::from(y(vertex_n));
                        let transfer = if neighbour_row == row || neighbour_column == column {
                            delta.clamp(-limit, limit)
                        } else {
                            (delta * settings.pond_diagonal).clamp(-diagonal, diagonal)
                        };
                        force -= transfer;
                        *force_n += transfer;
                    }
                }
                if let Some(force_c) = self.forces.get_mut(centre) {
                    *force_c += force;
                }
            }
        }
        let ceiling = f64::from(body.ceiling);
        for ((vertex, velocity), force) in body
            .vertices
            .iter_mut()
            .zip(&mut self.velocities)
            .zip(&self.forces)
        {
            *velocity += force * settings.pond_force;
            vertex.position[1] = (f64::from(y(vertex)) + *velocity).min(ceiling) as f32;
        }
    }
}

fn y(vertex: &WaterVertex) -> f32 {
    let [_, y, _] = vertex.position;
    y
}
