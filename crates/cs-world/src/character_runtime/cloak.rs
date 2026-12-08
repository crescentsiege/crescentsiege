//! Deterministic cloak simulation over an authored grid (CHR-041 to CHR-043, ARCH-053).

use std::fmt;

use cs_formats::character::cloak::{Cloak, CloakModel, ClothState, LodGrid, MAX_GRID_SIDE, PerState};

type Vec3 = [f32; 3];

/// Movement state used to choose the cloak's authored forces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Movement {
    /// Standing.
    Stand,
    /// Walking forward.
    Walk,
    /// Running.
    Run,
    /// Walking backward.
    Back,
}

impl Movement {
    fn select<T: Copy>(self, values: &PerState<T>) -> T {
        match self {
            Self::Stand => values.stand,
            Self::Walk => values.walk,
            Self::Run => values.run,
            Self::Back => values.back,
        }
    }
}

/// Inputs to a single cloak update.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CloakFrame {
    /// Chosen character LOD, or `None` when culled.
    pub lod: Option<usize>,
    /// Elapsed frame time in seconds.
    pub seconds: f32,
    /// Character yaw about +Y in radians, used to express cloth wind in local space.
    pub facing: f32,
    /// The character's current movement state.
    pub movement: Movement,
}

/// An invalid grid, parameter, frame, or integration result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloakError {
    /// Grid size, anchor, or fixed row count is out of range.
    Grid,
    /// The position or normal count does not match the authored grid size.
    VertexCount,
    /// An authored vertex or rest length is non-finite.
    VertexValue,
    /// The model parameters are invalid.
    Model,
    /// Time or facing is non-finite, or time is negative.
    Frame,
    /// A step overflowed. Positions, velocities and wind state were kept.
    StepOverflow,
}

impl fmt::Display for CloakError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::Grid => "invalid cloak grid dimensions or fixed or anchor rows",
            Self::VertexCount => "cloak vertex count must match the authored grid",
            Self::VertexValue => "cloak vertices and rest lengths must be finite",
            Self::Model => "invalid cloak model parameters",
            Self::Frame => "cloak frame time must be finite and nonnegative and facing must be finite",
            Self::StepOverflow => "cloak step produced a non-finite position or velocity",
        };
        f.write_str(message)
    }
}

impl std::error::Error for CloakError {}

#[derive(Debug)]
struct Link {
    a: usize,
    b: usize,
    rest: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mobility {
    Free,
    Fixed,
    LockedX,
}

#[derive(Debug, Clone, Copy)]
struct WindState {
    movement: Movement,
    elapsed: f64,
    world_force: Vec3,
}

#[derive(Debug)]
struct Step {
    damping_before: f32,
    spring_factor: f32,
    acceleration: Vec3,
    move_factor: f32,
    damping_after: f32,
}

#[derive(Debug)]
struct Net {
    mobility: Vec<Mobility>,
    links: Vec<Link>,
}

/// State for one cloak instance. Positions and optional authored normals are in plug-local space,
/// in bottom-row-first grid order. The active model integrates over the full grid.
#[derive(Debug)]
pub struct CloakSimulation<'a> {
    descriptor: &'a Cloak,
    rest: Vec<Vec3>,
    positions: Vec<Vec3>,
    normals: Option<&'a [Vec3]>,
    velocities: Vec<Vec3>,
    next_positions: Vec<Vec3>,
    next_velocities: Vec<Vec3>,
    simple_net: Net,
    cloth_net: Option<Net>,
    using_cloth: bool,
    wind: Option<WindState>,
}

impl<'a> CloakSimulation<'a> {
    /// Builds a simulation at the authored positions with zero velocity and no sampled wind.
    ///
    /// # Errors
    /// Returns an error for invalid grid dimensions, vertices or model parameters.
    pub fn new(
        descriptor: &'a Cloak,
        positions: &[Vec3],
        normals: Option<&'a [Vec3]>,
    ) -> Result<Self, CloakError> {
        let Cloak {
            columns,
            rows,
            fixed_rows,
            anchor_row,
            ..
        } = *descriptor;
        if !(2..=MAX_GRID_SIDE).contains(&columns)
            || !(2..=MAX_GRID_SIDE).contains(&rows)
            || fixed_rows > rows
            || anchor_row >= rows
        {
            return Err(CloakError::Grid);
        }
        let count = (columns * rows) as usize;
        if positions.len() != count || normals.is_some_and(|normals| normals.len() != count) {
            return Err(CloakError::VertexCount);
        }
        if !positions
            .iter()
            .chain(normals.into_iter().flatten())
            .copied()
            .all(finite)
        {
            return Err(CloakError::VertexValue);
        }
        let simple = &descriptor.simple;
        if simple.mass <= 0.0
            || ![
                simple.mass,
                simple.damping,
                simple.spring_k,
                simple.angle_base,
                simple.angle_step,
            ]
            .into_iter()
            .all(f32::is_finite)
            || !simple.states.iter().all(|(_, state)| {
                finite(state.gravity) && state.force.is_finite() && state.angle_scale.is_finite()
            })
        {
            return Err(CloakError::Model);
        }
        let simple_net = Net::new(
            positions,
            columns as usize,
            fixed_rows.max(anchor_row + 1),
            1,
            &[],
        )?;
        let cloth_net = match &descriptor.model {
            CloakModel::Simple => None,
            CloakModel::Cloth(model) => {
                if model.max_dt <= 0.0
                    || model.damping_base < 0.0
                    || ![model.max_dt, model.damping_base, model.link_k]
                        .into_iter()
                        .all(f32::is_finite)
                    || !finite(model.gravity)
                    || !model.states.iter().all(|(_, state)| valid_cloth_state(*state))
                    || model.locked_x.len() > count
                {
                    return Err(CloakError::Model);
                }
                Some(Net::new(
                    positions,
                    columns as usize,
                    fixed_rows,
                    2,
                    &model.locked_x,
                )?)
            }
        };

        Ok(Self {
            descriptor,
            rest: positions.to_vec(),
            positions: positions.to_vec(),
            normals,
            velocities: vec![[0.0; 3]; count],
            next_positions: positions.to_vec(),
            next_velocities: vec![[0.0; 3]; count],
            simple_net,
            cloth_net,
            using_cloth: false,
            wind: None,
        })
    }

    /// Simulated positions in the original vertex order.
    #[must_use]
    pub fn positions(&self) -> &[Vec3] {
        &self.positions
    }

    /// The original normals, borrowed directly from the mesh.
    #[must_use]
    pub fn normals(&self) -> Option<&[Vec3]> {
        self.normals
    }

    /// The rows and columns to draw at the selected character LOD.
    #[must_use]
    pub fn lod_grid(&self, lod: usize) -> Option<&LodGrid> {
        self.descriptor.lod_grids.get(lod)?.as_ref()
    }

    /// Advances by one visible frame, using random words from the caller's seeded source.
    ///
    /// Simple uses one random word when the movement state adds force, regardless of time.
    /// Cloth takes one capped time step and uses two words on each wind re-roll. A culled cloak
    /// or an absent LOD consumes no time or random words. A model change starts at rest.
    ///
    /// # Errors
    /// Returns an error for an invalid frame or a non-finite result. A failed step leaves the
    /// simulation state intact. The caller's random source can already have advanced.
    pub fn advance(&mut self, frame: CloakFrame, random: &mut impl FnMut() -> u64) -> Result<(), CloakError> {
        if !frame.seconds.is_finite() || frame.seconds < 0.0 || !frame.facing.is_finite() {
            return Err(CloakError::Frame);
        }
        let Some(lod) = frame.lod.filter(|&lod| self.lod_grid(lod).is_some()) else {
            return Ok(());
        };
        let cloth = match &self.descriptor.model {
            CloakModel::Cloth(model) if model.cloth_lods.contains(&(lod as u32)) => Some(model),
            _ => None,
        };
        let using_cloth = cloth.is_some();
        let switched = using_cloth != self.using_cloth;
        let (step, wind) = match cloth {
            None => {
                let model = &self.descriptor.simple;
                let state = frame.movement.select(&model.states);
                let mut acceleration = state.gravity;
                if state.force != 0.0 {
                    // Map a whole random word to one of ten angular steps.
                    let k = ((u128::from(random()) * 10) >> 64) as f32;
                    let (sin, cos) =
                        ((model.angle_base + model.angle_step * k) * state.angle_scale).sin_cos();
                    let force = state.force / model.mass;
                    acceleration = add(acceleration, [0.0, force * cos, force * sin]);
                }
                (
                    Step {
                        damping_before: 1.0,
                        spring_factor: model.spring_k / model.mass,
                        acceleration,
                        move_factor: 1.0,
                        damping_after: model.damping,
                    },
                    None,
                )
            }
            Some(model) => {
                let dt = frame.seconds.min(model.max_dt);
                if dt == 0.0 {
                    if switched {
                        self.positions.copy_from_slice(&self.rest);
                        self.velocities.fill([0.0; 3]);
                        self.wind = None;
                        self.using_cloth = true;
                    }
                    return Ok(());
                }
                let wind = frame.movement.select(&model.states);
                let previous = if switched { None } else { self.wind };
                let state = sample_wind(previous, wind, frame.movement, dt, random);
                let (sin, cos) = frame.facing.sin_cos();
                let [x, _, z] = state.world_force;
                let [min_z, max_z] = wind.z_clamp;
                let local_z = (sin * x + cos * z + wind.z_offset).clamp(min_z, max_z);
                let acceleration = add(model.gravity, [cos * x - sin * z, 0.0, local_z]);
                (
                    Step {
                        damping_before: model.damping_base.powf(dt),
                        spring_factor: model.link_k * dt,
                        acceleration: scale(acceleration, dt),
                        move_factor: dt * wind.move_rate,
                        damping_after: 1.0,
                    },
                    Some(state),
                )
            }
        };

        self.integrate(&step, using_cloth, switched)?;
        self.using_cloth = using_cloth;
        self.wind = wind;
        Ok(())
    }

    fn integrate(&mut self, step: &Step, using_cloth: bool, switched: bool) -> Result<(), CloakError> {
        let net = if using_cloth {
            self.cloth_net.as_ref().ok_or(CloakError::Model)?
        } else {
            &self.simple_net
        };
        let positions = if switched {
            self.next_velocities.fill([0.0; 3]);
            &self.rest
        } else {
            for (next, &velocity) in self.next_velocities.iter_mut().zip(&self.velocities) {
                *next = scale(velocity, step.damping_before);
            }
            &self.positions
        };
        for link in &net.links {
            let (Some(&a), Some(&b)) = (positions.get(link.a), positions.get(link.b)) else {
                return Err(CloakError::Grid);
            };
            let delta = subtract(b, a);
            let distance = length(delta);
            if distance == 0.0 {
                continue;
            }
            let impulse = scale(delta, step.spring_factor * ((distance - link.rest) / distance));
            let [a, b] = self
                .next_velocities
                .get_disjoint_mut([link.a, link.b])
                .map_err(|_| CloakError::Grid)?;
            *a = add(*a, impulse);
            *b = subtract(*b, impulse);
        }

        for (((next_position, velocity), &position), &mobility) in self
            .next_positions
            .iter_mut()
            .zip(&mut self.next_velocities)
            .zip(positions)
            .zip(&net.mobility)
        {
            if mobility == Mobility::Fixed {
                *next_position = position;
                *velocity = [0.0; 3];
                continue;
            }
            let [x, y, z] = add(*velocity, step.acceleration);
            let locked_x = mobility == Mobility::LockedX;
            let updated = [if locked_x { 0.0 } else { x }, y, z];
            let [next_x, next_y, next_z] = add(position, scale(updated, step.move_factor));
            let [old_x, _, _] = position;
            *next_position = [if locked_x { old_x } else { next_x }, next_y, next_z];
            *velocity = scale(updated, step.damping_after);
            if !finite(*next_position) || !finite(*velocity) {
                return Err(CloakError::StepOverflow);
            }
        }

        std::mem::swap(&mut self.positions, &mut self.next_positions);
        std::mem::swap(&mut self.velocities, &mut self.next_velocities);
        Ok(())
    }
}

impl Net {
    fn new(
        positions: &[Vec3],
        columns: usize,
        pinned_rows: u32,
        reach: usize,
        locked_x: &[u32],
    ) -> Result<Self, CloakError> {
        let count = positions.len();
        let mut mobility = vec![Mobility::Free; count];
        for &index in locked_x {
            let vertex = mobility.get_mut(index as usize).ok_or(CloakError::Model)?;
            *vertex = Mobility::LockedX;
        }
        for vertex in mobility.iter_mut().rev().take(pinned_rows as usize * columns) {
            *vertex = Mobility::Fixed;
        }

        let mut links = Vec::new();
        for (a, &position) in positions.iter().enumerate() {
            for distance in 1..=reach {
                let right = (a % columns + distance < columns).then_some(a + distance);
                let above = a + distance * columns;
                for b in right.into_iter().chain([above]) {
                    if let Some(&other) = positions.get(b) {
                        let rest = length(subtract(other, position));
                        if !rest.is_finite() {
                            return Err(CloakError::VertexValue);
                        }
                        links.push(Link { a, b, rest });
                    }
                }
            }
        }

        Ok(Self { mobility, links })
    }
}

fn valid_cloth_state(wind: ClothState) -> bool {
    let ordered = |[min, max]: [f32; 2]| min.is_finite() && max.is_finite() && min <= max;
    wind.interval.is_finite()
        && wind.interval > 0.0
        && wind.z_offset.is_finite()
        && wind.move_rate.is_finite()
        && ordered(wind.angle)
        && ordered(wind.speed)
        && ordered(wind.z_clamp)
}

fn sample_wind(
    previous: Option<WindState>,
    wind: ClothState,
    movement: Movement,
    dt: f32,
    random: &mut impl FnMut() -> u64,
) -> WindState {
    let interval = f64::from(wind.interval);
    let previous = previous.filter(|state| state.movement == movement);
    let (elapsed, world_force) = match previous {
        Some(state) if state.elapsed < interval => (state.elapsed, state.world_force),
        state => {
            let elapsed = state.map_or(0.0, |state| state.elapsed % interval);
            let angle = random_range(wind.angle, random());
            let speed = random_range(wind.speed, random());
            let (sin, cos) = angle.sin_cos();
            (elapsed, [speed * cos, 0.0, speed * sin])
        }
    };
    WindState {
        movement,
        elapsed: elapsed + f64::from(dt),
        world_force,
    }
}

fn random_range([min, max]: [f32; 2], word: u64) -> f32 {
    let fraction = (word >> 11) as f64 / ((1_u64 << 53) as f64);
    let min = f64::from(min);
    (min + (f64::from(max) - min) * fraction) as f32
}

fn finite(vector: Vec3) -> bool {
    vector.into_iter().all(f32::is_finite)
}

fn length(vector: Vec3) -> f32 {
    let [x, y, z] = vector.map(f64::from);
    (x * x + y * y + z * z).sqrt() as f32
}

fn add([x, y, z]: Vec3, [a, b, c]: Vec3) -> Vec3 {
    [x + a, y + b, z + c]
}

fn subtract([x, y, z]: Vec3, [a, b, c]: Vec3) -> Vec3 {
    [x - a, y - b, z - c]
}

fn scale([x, y, z]: Vec3, factor: f32) -> Vec3 {
    [x * factor, y * factor, z * factor]
}
