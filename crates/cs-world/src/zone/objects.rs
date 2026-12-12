use std::collections::{BTreeMap, BTreeSet};

use cs_formats::{
    mesh::{Indices, Target},
    shape::{EvaluationError, ShapeAsset},
    zone::{Object, ObjectEffect, Zone},
};
use glam::{Mat4, Quat, Vec3};

use super::{FrameError, check_elapsed, world_matrix};

#[derive(Debug, thiserror::Error)]
pub enum ObjectError {
    #[error(transparent)]
    Zone(#[from] cs_formats::zone::Error),
    #[error(transparent)]
    Shape(#[from] EvaluationError),
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error("missing zone shape {0}")]
    MissingShape(String),
    #[error("zone object {0} is out of range")]
    ObjectIndex(usize),
    #[error("shape part mesh {0} is out of range")]
    MeshIndex(usize),
    #[error("zone object matrix must be finite")]
    Transform,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PartTarget {
    pub part: usize,
    pub axis: Vec3,
    pub angle: f32,
}

/// Motion data resolved by the caller for the object's event kind and linked entity state.
#[derive(Debug, Clone, Copy)]
pub struct ObjectMotion<'a> {
    pub visible: bool,
    pub rate: f32,
    pub parts: &'a [PartTarget],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PartRotation {
    pub axis: Vec3,
    pub angle: f64,
    pub target: f64,
    pub rate: f64,
}

impl Default for PartRotation {
    fn default() -> Self {
        Self {
            axis: Vec3::Y,
            angle: 0.0,
            target: 0.0,
            rate: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectLink {
    pub entity: u64,
    pub state: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObjectEffectStart<'a> {
    pub object: usize,
    pub effect: &'a str,
    pub position: Vec3,
    pub scale: f32,
    pub rotation: Quat,
}

impl ObjectEffectStart<'_> {
    pub fn direction(&self, direction: Vec3) -> Vec3 {
        self.rotation * direction
    }
}

#[derive(Debug, Default)]
struct PartState {
    rotation: PartRotation,
    collision_rotation: Quat,
}

/// One placement, with the shape asset shared across placements.
#[derive(Debug)]
pub struct PlacedObject<'a> {
    placement: &'a Object,
    effect: Option<&'a ObjectEffect>,
    effect_started: bool,
    matrix: Mat4,
    initial_root: Mat4,
    object_root: Mat4,
    animation_time: f64,
    visible: bool,
    link: Option<ObjectLink>,
    parts: Vec<PartState>,
    shape: &'a ShapeAsset,
}

impl<'a> PlacedObject<'a> {
    /// Whether the placement owns a zone-authored effect (ZON-035).
    pub fn has_effect(&self) -> bool {
        self.effect.is_some()
    }

    /// The object effect's current position, with its offset in world axes (ZON-035).
    pub fn effect_position(&self) -> Option<Vec3> {
        Some(self.object_root.w_axis.truncate() + Vec3::from_array(self.effect?.offset))
    }

    pub fn placement(&self) -> &'a Object {
        self.placement
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn link(&self) -> Option<ObjectLink> {
        self.link
    }

    pub fn link_state(&self) -> u32 {
        self.link.map_or(self.placement.link_state, |link| link.state)
    }

    pub fn world_matrix(&self) -> Mat4 {
        self.matrix
    }

    /// World matrix including the shape's own animated root.
    pub fn root_matrix(&self) -> Mat4 {
        self.object_root
    }

    pub fn part_matrix(&self, index: usize) -> Option<Mat4> {
        let part = self.shape.parts().get(index)?;
        let rotation = self
            .parts
            .get(index)
            .map_or(Quat::IDENTITY, |part| rotation(part.rotation));
        Some(part_matrix(self.object_root, part.pivot, rotation))
    }

    pub fn part_rotation(&self, index: usize) -> Option<PartRotation> {
        self.parts.get(index).map(|part| part.rotation)
    }

    pub fn bounding_radius(&self) -> f32 {
        self.shape.bounds().radius() * Vec3::from_array(self.placement.scale).max_element()
    }

    pub fn shape_bounds(&self) -> cs_formats::mesh::Bounds {
        self.shape.bounds()
    }

    fn reset(&mut self) {
        self.link = None;
        self.visible = !self.placement.flags.server_owned;
        self.animation_time = 0.0;
        self.object_root = self.initial_root;
        self.parts.fill_with(PartState::default);
    }

    fn advance(&mut self, elapsed: f64) -> Result<(), ObjectError> {
        if !self.visible {
            return Ok(());
        }
        if let Some(animation) = self.shape.animation() {
            let duration = animation.duration();
            let time = if duration > 0.0 {
                (self.animation_time + elapsed).rem_euclid(duration)
            } else {
                0.0
            };
            self.object_root = checked_root(self.shape, self.matrix, time)?;
            self.animation_time = time;
        }
        let mut reached_target = false;
        for part in &mut self.parts {
            let rotation = &mut part.rotation;
            let remaining = rotation.target - rotation.angle;
            if remaining == 0.0 {
                continue;
            }
            let step = rotation.rate * elapsed;
            if remaining.abs() <= step {
                rotation.angle = rotation.target;
                reached_target = true;
            } else {
                rotation.angle += remaining.signum() * step;
            }
        }
        if reached_target {
            self.snapshot_collision();
        }
        Ok(())
    }

    /// The listed parts this placement's shape does not have (ZON-033, NQP-013). One kind serves shapes with
    /// different part counts, so these are skipped at run time; a placement that is not movable has no part state
    /// and skips its motion's parts without a report.
    fn missing_parts(&self, motion: ObjectMotion<'_>) -> BTreeSet<usize> {
        if !self.placement.flags.movable {
            return BTreeSet::new();
        }
        motion
            .parts
            .iter()
            .map(|target| target.part)
            .filter(|&part| part >= self.parts.len())
            .collect()
    }

    /// Sets each listed part's target angle, axis and rate (ZON-033). A part that no applicable row sets keeps its
    /// rotation state as it is (Q-1744): every part when there is no row, a part the row does not list, and a part
    /// the shape does not have.
    fn apply_link(&mut self, link: ObjectLink, motion: Option<ObjectMotion<'_>>) {
        self.link = Some(link);
        self.visible = motion.is_none_or(|motion| motion.visible);
        let Some(motion) = motion else {
            return;
        };
        // A rate that is not finite and positive is rejected at load (NQP-013); a caller passing one anyway sets
        // no part rather than turning one at that rate.
        let rate = f64::from(motion.rate);
        if !(rate.is_finite() && rate > 0.0) {
            return;
        }
        let mut snapped = false;
        for target in motion.parts {
            let (Some(part), Some(axis)) = (self.parts.get_mut(target.part), target.axis.try_normalize())
            else {
                continue;
            };
            if !target.angle.is_finite() {
                continue;
            }
            let angle = f64::from(target.angle);
            snapped |= part.rotation.angle == angle && part.rotation.axis != axis;
            part.rotation.axis = axis;
            part.rotation.target = angle;
            part.rotation.rate = rate;
        }
        if snapped {
            self.snapshot_collision();
        }
    }

    fn snapshot_collision(&mut self) {
        for part in &mut self.parts {
            part.collision_rotation = rotation(part.rotation);
        }
    }

    fn start_effect(&mut self, index: usize) -> Option<ObjectEffectStart<'a>> {
        let effect = self.effect?;
        if !self.visible || self.effect_started {
            return None;
        }
        self.effect_started = true;
        Some(ObjectEffectStart {
            object: index,
            effect: &effect.effect,
            position: self.effect_position()?,
            scale: effect.scale,
            rotation: Quat::from_array(effect.rotation).normalize(),
        })
    }
}

/// Placed objects in file order. Hidden placements suppress collision and effect starts.
#[derive(Debug)]
pub struct PlacedObjects<'a> {
    objects: Vec<PlacedObject<'a>>,
    by_event: BTreeMap<u32, Vec<usize>>,
    collision: BTreeMap<u32, Vec<Vec<CollisionPrimitive<'a>>>>,
    effect_starts: Vec<ObjectEffectStart<'a>>,
    /// Missing motion parts already logged, by placement, link state and part.
    reported: BTreeSet<(usize, u32, usize)>,
}

impl<'a> PlacedObjects<'a> {
    /// Resolves each SHAP reference once before creating the placements.
    pub fn new(
        zone: &'a Zone,
        mut load_shape: impl FnMut(&str) -> Option<&'a ShapeAsset>,
    ) -> Result<Self, ObjectError> {
        zone.validate()?;
        let shapes = zone
            .shapes
            .iter()
            .map(|id| load_shape(id).ok_or_else(|| ObjectError::MissingShape(id.clone())))
            .collect::<Result<Vec<_>, _>>()?;
        let mut instances = Self {
            objects: Vec::with_capacity(zone.objects.len()),
            by_event: BTreeMap::new(),
            collision: BTreeMap::new(),
            effect_starts: Vec::new(),
            reported: BTreeSet::new(),
        };
        let mut effects = zone.object_effects.iter().peekable();
        for (index, placement) in zone.objects.iter().enumerate() {
            let Some(&shape) = shapes.get(placement.shape as usize) else {
                return Err(ObjectError::ObjectIndex(index));
            };
            if placement.flags.part_collision
                && let std::collections::btree_map::Entry::Vacant(entry) =
                    instances.collision.entry(placement.shape)
            {
                entry.insert(full_detail(shape)?);
            }
            let effect = effects.next_if(|effect| effect.object as usize == index);
            let matrix = world_matrix(placement.position, placement.rotation, placement.scale);
            let initial_root = checked_root(shape, matrix, 0.0)?;
            let mut object = PlacedObject {
                placement,
                effect,
                effect_started: false,
                matrix,
                initial_root,
                object_root: initial_root,
                animation_time: 0.0,
                visible: !placement.flags.server_owned,
                link: None,
                parts: Vec::new(),
                shape,
            };
            if placement.flags.movable {
                object.parts.resize_with(shape.parts().len(), PartState::default);
            }
            if placement.event_id != 0 {
                instances
                    .by_event
                    .entry(placement.event_id)
                    .or_default()
                    .push(index);
            }
            instances.effect_starts.extend(object.start_effect(index));
            instances.objects.push(object);
        }
        Ok(instances)
    }

    pub fn objects(&self) -> &[PlacedObject<'a>] {
        &self.objects
    }

    /// Links every placement with this event ID, or updates them when the entity changes state.
    /// A later entity linking to the same event ID takes ownership of the placements.
    /// A motion part the placement's shape does not have is skipped and logged once per placement, state and part
    /// (NQP-013); the motion's other parts, its visibility and the link still apply.
    pub fn link<'m>(
        &mut self,
        event_id: u32,
        entity: u64,
        state: u32,
        mut resolve_motion: impl FnMut(u16, u32) -> Option<ObjectMotion<'m>>,
    ) -> Result<usize, ObjectError> {
        let Some(indices) = self.by_event.get(&event_id) else {
            return Ok(0);
        };
        for &index in indices {
            let object = self
                .objects
                .get_mut(index)
                .ok_or(ObjectError::ObjectIndex(index))?;
            let motion = resolve_motion(object.placement.event_kind, state);
            let missing = motion.map_or_else(BTreeSet::new, |motion| object.missing_parts(motion));
            for part in missing {
                if self.reported.insert((index, state, part)) {
                    tracing::warn!(
                        event_id,
                        object = index,
                        event_kind = object.placement.event_kind,
                        state,
                        part,
                        "zone object motion part skipped: the shape has no such part"
                    );
                }
            }
            object.apply_link(ObjectLink { entity, state }, motion);
            self.effect_starts.extend(object.start_effect(index));
        }
        Ok(indices.len())
    }

    /// Releases the link if this entity still owns it and restores each matching object's initial state.
    pub fn unlink(&mut self, event_id: u32, entity: u64) {
        if let Some(indices) = self.by_event.get(&event_id) {
            for &index in indices {
                if let Some(object) = self.objects.get_mut(index)
                    && object.link.is_some_and(|link| link.entity == entity)
                {
                    object.reset();
                }
            }
        }
    }

    /// Advances a placement selected by the caller for this frame.
    pub fn advance(&mut self, index: usize, elapsed: f64) -> Result<(), ObjectError> {
        check_elapsed(elapsed)?;
        self.objects
            .get_mut(index)
            .ok_or(ObjectError::ObjectIndex(index))?
            .advance(elapsed)
    }

    /// Hands the caller the pending one-shot starts, including those scheduled on load.
    pub fn drain_effect_starts(&mut self) -> impl Iterator<Item = ObjectEffectStart<'a>> + '_ {
        self.effect_starts.drain(..)
    }

    /// Full-detail world-space triangles for a visible placement with part collision.
    /// Movable collision uses the part rotations at the last rebuild.
    pub fn collision_triangles(&self, index: usize) -> impl Iterator<Item = [Vec3; 3]> + '_ {
        self.objects
            .get(index)
            .into_iter()
            .filter_map(|object| {
                if !object.visible || !object.placement.flags.part_collision {
                    return None;
                }
                Some((object, self.collision.get(&object.placement.shape)?))
            })
            .flat_map(|(object, collision)| {
                object.shape.parts().iter().zip(collision).enumerate().flat_map(
                    move |(index, (part, meshes))| {
                        let rotation = object
                            .parts
                            .get(index)
                            .map_or(Quat::IDENTITY, |part| part.collision_rotation);
                        let matrix = part_matrix(object.object_root, part.pivot, rotation);
                        meshes.iter().flat_map(move |mesh| mesh.triangles(matrix))
                    },
                )
            })
    }
}

fn checked_root(shape: &ShapeAsset, world: Mat4, time: f64) -> Result<Mat4, ObjectError> {
    let columns = shape
        .root_at(time)?
        .matrix()?
        .columns()
        .map(|column| column.map(|v| v as f32));
    let result = world * Mat4::from_cols_array_2d(&columns);
    if !result.is_finite() {
        return Err(ObjectError::Transform);
    }
    Ok(result)
}

fn part_matrix(root: Mat4, pivot: [f32; 3], rotation: Quat) -> Mat4 {
    root * Mat4::from_rotation_translation(rotation, Vec3::from_array(pivot))
}

fn rotation(rotation: PartRotation) -> Quat {
    Quat::from_axis_angle(rotation.axis, rotation.angle as f32)
}

#[derive(Debug)]
struct CollisionPrimitive<'a> {
    positions: &'a [[f32; 3]],
    indices: Vec<u32>,
}

impl CollisionPrimitive<'_> {
    fn triangles(&self, matrix: Mat4) -> impl Iterator<Item = [Vec3; 3]> + '_ {
        self.indices
            .as_chunks::<3>()
            .0
            .iter()
            .filter_map(move |&[a, b, c]| {
                let point = |i| {
                    self.positions
                        .get(i as usize)
                        .map(|p| matrix.transform_point3(Vec3::from_array(*p)))
                };
                Some([point(a)?, point(b)?, point(c)?])
            })
    }
}

fn full_detail(shape: &ShapeAsset) -> Result<Vec<Vec<CollisionPrimitive<'_>>>, ObjectError> {
    shape
        .parts()
        .iter()
        .map(|part| {
            let mesh = shape
                .mesh_asset()
                .meshes()
                .get(part.mesh)
                .ok_or(ObjectError::MeshIndex(part.mesh))?;
            Ok(mesh
                .primitives
                .iter()
                .map(|primitive| {
                    let indices = if let Some(mesh) = &primitive.progressive {
                        let mut full = mesh.lowest();
                        full.apply(mesh, Target::Everything);
                        full.active_indices().to_vec()
                    } else if matches!(primitive.indices, Indices::None) {
                        (0..primitive.positions.len() as u32).collect()
                    } else {
                        primitive.indices.to_u32()
                    };
                    CollisionPrimitive {
                        positions: &primitive.positions,
                        indices,
                    }
                })
                .collect())
        })
        .collect()
}
