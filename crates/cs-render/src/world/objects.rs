//! Candidate selection and drawing of placed zone shapes (WRN-050/051).

mod debug;
mod lights;
pub(super) mod shape;

pub use debug::{DebugViews, ZoneDebugGeometry, ZoneDebugRenderer};
pub use lights::{CachedLightSlots, SceneLighting};
pub(crate) use shape::bindings as shape_bindings;
pub use shape::{ShapeRenderSettings, ShapeResources};

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::time::Duration;

use cs_formats::shape::{EvaluationError, Transform};
use cs_formats::zone::{Header, Zone};
use cs_profile::{Profile, ProfileValue, engine::zone::OBJECT_CELL_RANGE};
use cs_world::zone::{ObjectEffectStart, ObjectError, ObjectMotion, PlacedObjects};
use glam::{Quat, Vec3};

use crate::passes::ClassicFrame;
use crate::shading::Camera;
use crate::{GpuDevice, RenderError};

use shape::{ShapeInstance, ShapeRenderView, ShapeVisibility};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CellRange {
    #[default]
    Inclusive,
    ExclusiveHigh,
    ExclusiveLow,
}

impl CellRange {
    /// The x and z boundary modes, respectively.
    pub fn from_profile(profile: &Profile) -> [Self; 2] {
        let Some([ProfileValue::Str(x), ProfileValue::Str(z)]) = profile.list(OBJECT_CELL_RANGE) else {
            return [Self::Inclusive; 2];
        };
        [x, z].map(|mode| match mode.as_str() {
            "exclusive_high" => Self::ExclusiveHigh,
            "exclusive_low" => Self::ExclusiveLow,
            _ => Self::Inclusive,
        })
    }

    fn axis(self, eye: f32, far: f32, origin: f32, side: f64, cells: u16) -> Range<u16> {
        let offset = f64::from(eye) - f64::from(origin);
        let far = f64::from(far);
        let lo = ((offset - far) / side).floor() + f64::from(self == Self::ExclusiveLow);
        let hi = ((offset + far) / side).floor() - f64::from(self == Self::ExclusiveHigh);
        // Intersect the ranges. The empty ranges beyond either edge must stay empty.
        let start = lo.clamp(0.0, f64::from(cells)) as u16;
        let end = (hi + 1.0).clamp(0.0, f64::from(cells)) as u16;
        start..end
    }
}

/// Sparse index of the occupied object home cells. Entries within a cell retain file order.
#[derive(Debug)]
pub struct ObjectCells<'a> {
    header: &'a Header,
    cells: BTreeMap<[u16; 2], Vec<usize>>,
}

impl<'a> ObjectCells<'a> {
    pub fn new(zone: &'a Zone) -> Self {
        let mut cells = BTreeMap::<_, Vec<_>>::new();
        for (index, placement) in zone.objects.iter().enumerate() {
            let [x, z] = placement.home_cell;
            cells.entry([z, x]).or_default().push(index);
        }
        Self {
            header: &zone.header,
            cells,
        }
    }

    pub fn candidates(
        &self,
        eye: Vec3,
        far: f32,
        [mode_x, mode_z]: [CellRange; 2],
    ) -> impl Iterator<Item = usize> + '_ {
        self.in_bounds(self.bounds(eye, far, mode_x, mode_z))
    }

    fn in_bounds(&self, bounds: Option<(Range<u16>, Range<u16>)>) -> impl Iterator<Item = usize> + '_ {
        bounds.into_iter().flat_map(move |(x, z)| {
            self.cells
                .range([z.start, 0]..[z.end, 0])
                .filter(move |([_, a], _)| x.contains(a))
                .flat_map(|(_, objects)| objects.iter().copied())
        })
    }

    fn bounds(
        &self,
        eye: Vec3,
        far: f32,
        mode_x: CellRange,
        mode_z: CellRange,
    ) -> Option<(Range<u16>, Range<u16>)> {
        if !eye.is_finite() || !far.is_finite() || far < 0.0 {
            return None;
        }
        let [gx, gz] = self.header.grid_origin;
        let side = f64::from(self.header.sub_cell_size) * f64::from(self.header.sub_cells_per_cell);
        let x = mode_x.axis(eye.x, far, gx, side, self.header.cells_x);
        let z = mode_z.axis(eye.z, far, gz, side, self.header.cells_z);
        (!x.is_empty() && !z.is_empty()).then_some((x, z))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ZoneObjectError {
    #[error(transparent)]
    Object(#[from] ObjectError),
    #[error(transparent)]
    Shape(#[from] EvaluationError),
}

/// Placed-object runtime and per-placement render state. Shape resources are shared by asset ID.
#[derive(Debug)]
pub struct ZoneObjects<'a> {
    placements: PlacedObjects<'a>,
    cells: ObjectCells<'a>,
    instances: Vec<(ShapeInstance<'a>, Transform)>,
    candidate_bounds: Option<(Range<u16>, Range<u16>)>,
    candidates: Vec<usize>,
    active: Vec<usize>,
    object_pass: Vec<(usize, ShapeVisibility)>,
}

impl<'a> ZoneObjects<'a> {
    pub fn new(
        zone: &'a Zone,
        mut resolve: impl FnMut(&str) -> Option<&'a ShapeResources>,
    ) -> Result<Self, ObjectError> {
        let mut assets = HashMap::new();
        for id in &zone.shapes {
            let asset = resolve(id).ok_or_else(|| ObjectError::MissingShape(id.clone()))?;
            assets.insert(id.as_str(), asset);
        }
        let placements = PlacedObjects::new(zone, |id| assets.get(id).map(|asset| asset.shape()))?;
        let instances = zone
            .objects
            .iter()
            .enumerate()
            .map(|(index, object)| {
                let asset = zone
                    .shapes
                    .get(object.shape as usize)
                    .and_then(|id| assets.get(id.as_str()))
                    .ok_or(ObjectError::ObjectIndex(index))?;
                let transform = Transform {
                    translation: object.position,
                    rotation: Quat::from_array(object.rotation).normalize().to_array(),
                    scale: object.scale,
                };
                Ok((ShapeInstance::new(asset), transform))
            })
            .collect::<Result<_, ObjectError>>()?;
        Ok(Self {
            placements,
            cells: ObjectCells::new(zone),
            instances,
            candidate_bounds: None,
            candidates: Vec::new(),
            active: Vec::new(),
            object_pass: Vec::new(),
        })
    }

    pub fn placements(&self) -> &PlacedObjects<'a> {
        &self.placements
    }

    pub fn link<'m>(
        &mut self,
        event_id: u32,
        entity: u64,
        state: u32,
        motion: impl FnMut(u16, u32) -> Option<ObjectMotion<'m>>,
    ) -> Result<usize, ObjectError> {
        self.placements.link(event_id, entity, state, motion)
    }

    pub fn unlink(&mut self, event_id: u32, entity: u64) {
        for (object, (instance, _)) in self.placements.objects().iter().zip(&mut self.instances) {
            if object.placement().event_id == event_id
                && object.link().is_some_and(|link| link.entity == entity)
            {
                instance.reset();
            }
        }
        self.placements.unlink(event_id, entity);
    }

    pub fn drain_effect_starts(&mut self) -> impl Iterator<Item = ObjectEffectStart<'a>> + '_ {
        self.placements.drain_effect_starts()
    }

    /// Advance visible candidates and prepare the shapes that pass culling. Sway (MESH-042) draws its words from
    /// `sway_random`, ENG-100's sway stream, in the candidates' order (WRN-050).
    pub fn prepare(
        &mut self,
        gpu: &GpuDevice,
        camera: Camera,
        elapsed: Duration,
        cell_range: [CellRange; 2],
        settings: ShapeRenderSettings,
        sway_random: &mut impl FnMut() -> u64,
    ) -> Result<(), ZoneObjectError> {
        self.active.clear();
        self.object_pass.clear();
        let [mode_x, mode_z] = cell_range;
        let bounds = self.cells.bounds(camera.eye, camera.far, mode_x, mode_z);
        if bounds != self.candidate_bounds {
            self.candidates.clear();
            self.candidates.extend(self.cells.in_bounds(bounds.clone()));
            self.candidate_bounds = bounds;
        }
        let view = ShapeRenderView::new(camera);
        for &index in &self.candidates {
            let Some(object) = self.placements.objects().get(index) else {
                continue;
            };
            if !object.is_visible() {
                continue;
            }
            self.placements.advance(index, elapsed.as_secs_f64())?;
            let Some((object, (instance, transform))) = self
                .placements
                .objects()
                .get(index)
                .zip(self.instances.get_mut(index))
            else {
                continue;
            };
            let visibility = instance.prepare(
                gpu,
                &view,
                settings,
                elapsed,
                (*transform, Some(object)),
                sway_random,
            )?;
            match visibility {
                ShapeVisibility::Drawable => {
                    self.active.push(index);
                    self.object_pass.push((index, visibility));
                }
                // A progressive part can pass culling but submit no triangles (MESH-015).
                ShapeVisibility::Visible if object.has_effect() => {
                    self.object_pass.push((index, visibility));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The prepared objects with drawable geometry, in candidate order.
    pub fn drawable_indices(&self) -> &[usize] {
        &self.active
    }

    /// Candidates for object-effect rendering, including visible placements without drawable geometry.
    pub fn effect_owner_indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.object_pass.iter().map(|&(index, _)| index)
    }

    /// Visits the prepared shape triangles at their active progressive detail.
    pub fn for_each_triangle(&self, mut emit: impl FnMut([Vec3; 3])) {
        for index in &self.active {
            if let Some((instance, _)) = self.instances.get(*index) {
                instance.for_each_triangle(&mut emit);
            }
        }
    }

    /// Visits the current parts and materials for a drawn object.
    pub fn for_each_object_triangle(&self, index: usize, mut emit: impl FnMut([Vec3; 3], bool)) {
        if let Some((instance, _)) = self.instances.get(index) {
            instance.for_each_pick_triangle(&mut emit);
        }
    }

    pub fn submit<'frame>(&'frame self, frame: &mut ClassicFrame<'frame>) -> Result<(), RenderError> {
        self.submit_with_effects(frame, |_, _| Ok(()))
    }

    /// Submit each visible object's parts and then its effect, in object traversal order.
    pub fn submit_with_effects<'frame>(
        &'frame self,
        frame: &mut ClassicFrame<'frame>,
        mut effect: impl FnMut(usize, &mut ClassicFrame<'frame>) -> Result<(), RenderError>,
    ) -> Result<(), RenderError> {
        for &(index, visibility) in &self.object_pass {
            if let Some(((instance, _), object)) = self
                .instances
                .get(index)
                .zip(self.placements.objects().get(index))
                && object.is_visible()
            {
                if visibility == ShapeVisibility::Drawable {
                    frame.submit_zone_object(|frame| instance.submit(frame), |frame| effect(index, frame))?;
                } else {
                    effect(index, frame)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::zone::{self, CellType, GridLists, Object, ObjectFlags};

    use super::*;

    fn zone(homes: &[[u16; 2]]) -> Zone {
        let cell_types = vec![CellType::Normal; 12];
        let lists = GridLists::from_lists(&cell_types, 2, (0..48).map(|_| [])).unwrap();
        let object = |&home_cell: &[u16; 2]| Object {
            shape: 0,
            position: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            home_cell,
            flags: ObjectFlags::default(),
            event_id: 0,
            event_kind: 0,
            nation: 0,
            link_id: 0,
            link_state: 0,
        };
        Zone {
            header: Header {
                grid_origin: [-16.0, -28.0],
                sub_cell_size: 8.0,
                sub_cells_per_cell: 2,
                cells_x: 4,
                cells_z: 3,
                map_min: [-16.0, -28.0],
                map_max: [48.0, 20.0],
                ray_top: 20.0,
                terrain: "world/terrain.csterrain".to_owned(),
            },
            shapes: vec!["mesh/shape.glb".to_owned()],
            objects: homes.iter().map(object).collect(),
            object_effects: vec![],
            grid: zone::Grid { cell_types, lists },
            faces: vec![],
            arrival: None,
            areas: vec![],
            sound_sets: vec![],
            sound_areas: vec![],
            lights: vec![],
            flags: vec![],
            birds: vec![],
        }
    }

    // WRN-050: per-axis lo/hi cells from eye ± far, the three range modes, clamping, and visit order.
    #[test]
    fn wrn_050_candidate_cells_follow_the_profile_range_modes() {
        use CellRange::*;
        // Main cells are 16 m; home cells are [x, z].
        let zone = zone(&[[2, 2], [1, 0], [0, 1], [3, 1], [0, 0], [1, 1], [1, 1]]);
        let cells = ObjectCells::new(&zone);
        let eye = Vec3::new(8.0, 5.0, -4.0);
        let candidates = |eye, far, modes| cells.candidates(eye, far, modes).collect::<Vec<_>>();
        // Cells 0..=2 on both axes: by home cell z, then x, then object index.
        assert_eq!(candidates(eye, 9.0, [Inclusive; 2]), [4, 1, 2, 5, 6, 0]);
        assert_eq!(candidates(eye, 9.0, [ExclusiveHigh, Inclusive]), [4, 1, 2, 5, 6]);
        assert_eq!(candidates(eye, 9.0, [Inclusive, ExclusiveLow]), [2, 5, 6, 0]);
        assert_eq!(candidates(eye, 9.0, [ExclusiveLow, ExclusiveHigh]), [1, 5, 6]);

        // Ranges reaching past the grid are clamped; a range wholly outside it is empty.
        let edge = Vec3::new(-20.0, 0.0, -4.0);
        assert_eq!(candidates(edge, 5.0, [Inclusive; 2]), [2]);
        assert_eq!(candidates(edge, 5.0, [ExclusiveLow, Inclusive]), [2]);
        assert!(candidates(edge, 5.0, [ExclusiveHigh, Inclusive]).is_empty());
        assert!(candidates(Vec3::new(100.0, 0.0, -4.0), 5.0, [Inclusive; 2]).is_empty());
        assert_eq!(candidates(eye, 1000.0, [Inclusive; 2]), [4, 1, 2, 5, 6, 3, 0]);
        assert!(candidates(eye, f32::NAN, [Inclusive; 2]).is_empty());
    }
}
