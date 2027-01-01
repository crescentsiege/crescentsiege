//! World-space collision and arrival queries (ZON-040 to ZON-050).

mod grid;
mod profile;
mod ray;

pub use grid::{CellKind, Grid, MainCell, SubCell};
pub use profile::{ArrivalSettings, CollisionSettings, ProfileSettingError};
pub use ray::{FaceTest, HIT_EPSILON, Hit, Ray, segment_hit};

use glam::{Vec2, Vec3};

pub(crate) use ray::Segment;
use ray::unit_normal;

/// `FACE` or `XFAC` triangle with counter-clockwise front winding.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Face {
    pub vertices: [Vec3; 3],
    pub flags: u8,
}

impl Face {
    pub const WALL: u8 = 1;
    pub const ARRIVAL: u8 = 2;
}

/// Collision sections mapped from a zone asset, with cells in z-major, x-minor order.
#[derive(Debug, Clone, PartialEq)]
pub struct ZoneCollision {
    pub grid: Grid,
    pub ray_top: f32,
    pub cells: Vec<MainCell>,
    pub faces: Vec<Face>,
    /// Present when the zone has an `XFAC` section.
    pub arrival_faces: Option<Vec<Face>>,
}

#[derive(Clone, Copy)]
enum FaceLayer {
    Ordinary,
    Arrival,
}

/// Surface heights from the point's sub-cell (ZON-043).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Surfaces {
    pub highest: Option<f32>,
    pub nearest: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroundHeight {
    pub height: f32,
    /// The terrain slope rule is skipped when the ground comes from a face.
    pub on_object: bool,
}

/// A visible object with part collision. The triangles and bounds are in world space.
#[derive(Debug, Clone, Copy)]
pub struct MovementObject<'a> {
    pub position: Vec3,
    pub world_radius: f32,
    pub triangles: &'a [[Vec3; 3]],
}

/// Visible part-collision objects to test when the zone grid produces no movement hit.
#[derive(Debug, Clone, Copy)]
pub struct MovementObjects<'a> {
    pub camera: Vec3,
    pub objects: &'a [MovementObject<'a>],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovementProbe {
    pub hit: Option<Hit>,
    pub blocked: bool,
}

/// What blocked a line of sight (ZON-049): a zone collision face, or a part-collision object's triangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SightSource {
    /// A face of the zone's collision mesh: its index in [`ZoneCollision::faces`] and its [`Face`] flags.
    ZoneFace { index: usize, flags: u8 },
    /// A triangle of the caller's part-collision object: the object's index in the caller's list (a zone's
    /// [`crate::movement::ZoneGeometry`] gives its index among the zone's placed objects) and the triangle's
    /// index in its `triangles`.
    Object { object: usize, triangle: usize },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GroundPick {
    Zone(Hit),
    Terrain(Vec3),
}

#[derive(Debug, Clone, Copy)]
pub struct DrawnTriangle {
    pub vertices: [Vec3; 3],
    pub two_sided: bool,
}

/// An object drawn this frame and its currently drawn triangles, in world space.
#[derive(Debug, Clone, Copy)]
pub struct DrawnObject<'a> {
    pub position: Vec3,
    /// Zero denotes an object without an event ID.
    pub event_id: u32,
    pub triangles: &'a [DrawnTriangle],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObjectPick {
    /// Index into the caller's drawn-object list.
    pub object_index: usize,
    pub hit: Hit,
}

impl ZoneCollision {
    fn faces_in(&self, cell: SubCell, layer: FaceLayer) -> impl Iterator<Item = &Face> {
        self.indexed_faces_in(cell, layer).map(|(_, face)| face)
    }

    /// [`Self::faces_in`], each face with its index in its layer's face list.
    fn indexed_faces_in(&self, cell: SubCell, layer: FaceLayer) -> impl Iterator<Item = (usize, &Face)> {
        let list = self.cell_and_list(cell).and_then(|(cell, slot)| {
            if cell.kind == CellKind::Absent {
                return None;
            }
            match layer {
                FaceLayer::Ordinary => Some((cell.face_lists.get(slot)?, self.faces.as_slice())),
                FaceLayer::Arrival => {
                    Some((cell.arrival_face_lists.get(slot)?, self.arrival_faces.as_deref()?))
                }
            }
        });
        list.into_iter().flat_map(|(indices, faces)| {
            indices
                .iter()
                .filter_map(|&index| faces.get(index as usize).map(|face| (index as usize, face)))
        })
    }

    fn faces_along(
        &self,
        a: Vec3,
        b: Vec3,
        skip_no_camera: bool,
        max_cells: usize,
        layer: FaceLayer,
    ) -> impl Iterator<Item = &Face> {
        self.walk_sub_cells(a, b, skip_no_camera, max_cells)
            .into_iter()
            .flat_map(move |cell| self.faces_in(cell, layer))
    }

    /// [`Self::faces_along`], each face with its index in its layer's face list.
    fn indexed_faces_along(
        &self,
        a: Vec3,
        b: Vec3,
        skip_no_camera: bool,
        max_cells: usize,
        layer: FaceLayer,
    ) -> impl Iterator<Item = (usize, &Face)> {
        self.walk_sub_cells(a, b, skip_no_camera, max_cells)
            .into_iter()
            .flat_map(move |cell| self.indexed_faces_in(cell, layer))
    }

    /// Finds the highest and nearest eligible upward-facing surfaces (ZON-043).
    pub fn surfaces(&self, xz: Vec2, reference_y: f32, step_up: Option<f32>) -> Surfaces {
        let reference = f64::from(reference_y);
        let height_limit = step_up.map_or(f64::INFINITY, |up| reference + f64::from(up));
        let mut highest: Option<f64> = None;
        let mut nearest: Option<(f64, f64)> = None;
        for hit in self.surface_hits(xz) {
            let height = f64::from(self.ray_top) - hit.t;
            let distance = (height - reference).abs();
            highest = Some(highest.map_or(height, |previous| previous.max(height)));
            if height <= height_limit
                && distance.is_finite()
                && nearest.is_none_or(|(d, h)| distance < d || (distance == d && height > h))
            {
                nearest = Some((distance, height));
            }
        }
        Surfaces {
            highest: highest.map(|h| h as f32),
            nearest: nearest.map(|(_, h)| h as f32),
        }
    }

    /// FXR-061A (Q-2348): of the upward-facing surfaces at `xz` above the terrain height `terrain`, the one nearest
    /// it, if it is at most `limit` high. The nearest one above the terrain is the lowest, and when it is beyond the
    /// limit every other one is too, so the choice is made among the surfaces within the limit.
    pub fn board_surface(&self, xz: Vec2, terrain: f32, limit: f32) -> Option<f32> {
        let eligible = self
            .surface_hits(xz)
            .map(|hit| hit.point.y)
            .filter(|&y| y > terrain && y <= limit);
        // The one choice among them: the surface nearest the terrain, also for a character on an upper floor
        // (crescentsiege#159, 15865).
        eligible.reduce(f32::min)
    }

    /// Nearest upward-facing surface and its normal for the movement step (INP-092).
    pub fn nearest_surface(&self, xz: Vec2, reference_y: f32) -> Option<Hit> {
        self.nearest_surface_where(xz, reference_y, |_| true)
    }

    pub(crate) fn nearest_surface_where(
        &self,
        xz: Vec2,
        reference_y: f32,
        eligible: impl Fn(f32) -> bool,
    ) -> Option<Hit> {
        let key = |hit: &Hit| {
            (
                (f64::from(self.ray_top) - hit.t - f64::from(reference_y)).abs(),
                hit.t,
            )
        };
        self.surface_hits(xz)
            .filter(|hit| eligible(hit.point.y))
            .min_by(|a, b| {
                let (da, ta) = key(a);
                let (db, tb) = key(b);
                da.total_cmp(&db).then_with(|| ta.total_cmp(&tb))
            })
    }

    fn surface_hits(&self, xz: Vec2) -> impl Iterator<Item = Hit> {
        let ray = Ray {
            origin: Vec3::new(xz.x, self.ray_top, xz.y),
            direction: Vec3::NEG_Y,
        };
        self.grid
            .sub_cell(xz)
            .into_iter()
            .flat_map(move |cell| self.faces_in(cell, FaceLayer::Ordinary))
            .filter_map(move |face| ray.hit(face.vertices, FaceTest::Front, 0.0))
    }

    /// Combines TER-031 terrain height with the nearest eligible surface (ZON-044).
    pub fn ground_height(
        &self,
        xz: Vec2,
        reference_y: f32,
        settings: &CollisionSettings,
        terrain_height: impl FnOnce(Vec2) -> Option<f32>,
    ) -> Option<GroundHeight> {
        let terrain = terrain_height(xz);
        let surface = self.surfaces(xz, reference_y, settings.step_up).nearest;
        if let Some(height) = surface.filter(|&h| terrain.is_none_or(|y| h > y)) {
            Some(GroundHeight {
                height,
                on_object: true,
            })
        } else {
            terrain.map(|height| GroundHeight {
                height,
                on_object: false,
            })
        }
    }

    /// Probes a horizontal step in a unit direction and reports its refusal (ZON-045).
    pub fn movement_probe(
        &self,
        position: Vec3,
        direction: Vec3,
        metres: f32,
        settings: &CollisionSettings,
        objects: Option<MovementObjects<'_>>,
    ) -> MovementProbe {
        let origin = position + Vec3::Y * settings.probe_height;
        let length = metres.max(settings.move_min_search);
        let ray = Ray { origin, direction };
        let hit_triangle = |vertices| {
            ray.hit(vertices, FaceTest::Front, 0.0)
                .filter(|hit| hit.t < f64::from(length))
        };
        let hit = nearest_hit(
            self.faces_along(
                origin,
                origin + direction * length,
                false,
                settings.max_cells,
                FaceLayer::Ordinary,
            )
            .filter_map(|face| hit_triangle(face.vertices)),
        )
        .or_else(|| {
            let objects = objects?;
            let candidates = objects.objects.iter().filter(|object| {
                distance_squared(object.position, position).sqrt() <= f64::from(object.world_radius)
            });
            camera_order(candidates, objects.camera, |object| object.position)
                .find_map(|object| nearest_hit(object.triangles.iter().copied().filter_map(hit_triangle)))
        });
        MovementProbe {
            blocked: hit.is_some_and(|hit| hit.t < f64::from(metres) + f64::from(settings.move_margin)),
            hit,
        }
    }

    /// Applies the TER-035 terrain floor, then pulls the eye to a zone face when needed (ZON-046).
    pub fn camera_eye(
        &self,
        look_at: Vec3,
        eye: Vec3,
        near: f32,
        settings: &CollisionSettings,
        terrain_height: impl FnOnce(Vec2) -> Option<f32>,
    ) -> Vec3 {
        self.camera_eye_with_fallback(look_at, eye, near, settings, terrain_height, |_, _| None)
    }

    pub(crate) fn camera_eye_with_fallback(
        &self,
        look_at: Vec3,
        mut eye: Vec3,
        near: f32,
        settings: &CollisionSettings,
        terrain_height: impl FnOnce(Vec2) -> Option<f32>,
        fallback: impl FnOnce(&Segment, Vec3) -> Option<Hit>,
    ) -> Vec3 {
        if let Some(floor) = terrain_height(Vec2::new(eye.x, eye.z)) {
            eye.y = eye.y.max(floor + near);
        }
        let Some(segment) = Segment::new(look_at, eye) else {
            return eye;
        };
        nearest_hit(
            self.faces_along(look_at, eye, true, settings.max_cells, FaceLayer::Ordinary)
                .filter_map(|face| segment.hit(face.vertices, FaceTest::Front, 0.0)),
        )
        .or_else(|| fallback(&segment, eye))
        .filter(|hit| segment.length() - hit.t > f64::from(settings.camera_gap) * f64::from(near))
        .map_or(eye, |hit| hit.point)
    }

    /// Picks the nearer of the zone face and the caller's TER-036 result on the cursor ray (ZON-047).
    ///
    /// Every face gets a front test. A hit counts when the face is gentle (horizontal normal length at most
    /// `pick_steep`) or when its horizontal normal points along the ray's horizontal direction, so a steep
    /// face toward the camera never hides the ground behind it.
    pub fn ground_pick(
        &self,
        ray: Ray,
        settings: &CollisionSettings,
        terrain_pick: impl FnOnce() -> Option<Vec3>,
    ) -> Option<GroundPick> {
        let end = ray.origin + ray.direction * settings.pick_length;
        let zone = nearest_hit(
            self.faces_along(ray.origin, end, false, settings.max_cells, FaceLayer::Ordinary)
                .filter(|face| {
                    let normal = unit_normal(face.vertices);
                    let direction = ray.direction.as_dvec3();
                    normal.x.hypot(normal.z) <= f64::from(settings.pick_steep)
                        || normal.x * direction.x + normal.z * direction.z > 0.0
                })
                .filter_map(|face| {
                    ray.hit(face.vertices, FaceTest::Front, 0.0)
                        .filter(|hit| hit.t <= f64::from(settings.pick_length))
                }),
        );
        let terrain = terrain_pick();
        if let Some(hit) = zone.filter(|hit| {
            terrain.is_none_or(|point| {
                let offset = point.as_dvec3() - ray.origin.as_dvec3();
                hit.t <= offset.dot(ray.direction.as_dvec3())
            })
        }) {
            Some(GroundPick::Zone(hit))
        } else {
            terrain.map(GroundPick::Terrain)
        }
    }

    /// ZON-049 without objects: whether the segment from `a` to `b` meets a face of the zone grid.
    pub fn line_of_sight_blocked(&self, a: Vec3, b: Vec3, settings: &CollisionSettings) -> bool {
        self.line_of_sight(a, b, settings, &[]).is_some()
    }

    /// ZON-049 (Q-2646): what blocks the line of sight from `a` to `b`, or `None` when it is free. First the faces of
    /// the sub-cells along the segment, `no_camera` cells included, with a front test: the nearest hit. If no face is
    /// hit, each of `objects` whose distance from `a` is at most its world bounding radius (ZON-045's fallback with
    /// c = `a`) is tested along the same segment against its triangles (its part collision), with a front test: the
    /// nearest hit of all of them, so the answer never depends on a camera. The caller passes only objects with part
    /// collision, and none when it leaves objects out; nothing drawn is tested.
    pub fn line_of_sight(
        &self,
        a: Vec3,
        b: Vec3,
        settings: &CollisionSettings,
        objects: &[MovementObject<'_>],
    ) -> Option<(Hit, SightSource)> {
        let segment = Segment::new(a, b)?;
        let nearest = |hits: &mut dyn Iterator<Item = (Hit, SightSource)>| {
            hits.min_by(|(x, _), (y, _)| x.t.total_cmp(&y.t))
        };
        nearest(
            &mut self
                .indexed_faces_along(a, b, false, settings.max_cells, FaceLayer::Ordinary)
                .filter_map(|(index, face)| {
                    segment.hit(face.vertices, FaceTest::Front, 0.0).map(|hit| {
                        (
                            hit,
                            SightSource::ZoneFace {
                                index,
                                flags: face.flags,
                            },
                        )
                    })
                }),
        )
        .or_else(|| {
            nearest(
                &mut objects
                    .iter()
                    .enumerate()
                    .filter(|(_, object)| {
                        distance_squared(object.position, a).sqrt() <= f64::from(object.world_radius)
                    })
                    .flat_map(|(index, object)| {
                        object
                            .triangles
                            .iter()
                            .enumerate()
                            .filter_map(move |(triangle, &vertices)| {
                                segment.hit(vertices, FaceTest::Front, 0.0).map(|hit| {
                                    (
                                        hit,
                                        SightSource::Object {
                                            object: index,
                                            triangle,
                                        },
                                    )
                                })
                            })
                    }),
            )
        })
    }

    /// Corrects a server arrival using XFAC walls and flagged ordinary faces (ZON-050).
    pub fn check_arrival(
        &self,
        position: Vec3,
        facing: Vec3,
        settings: &CollisionSettings,
        terrain_height: impl FnOnce(Vec2) -> Option<f32>,
    ) -> Vec3 {
        let arrival = settings.arrival;
        if !arrival.check {
            return position;
        }
        let lift = Vec3::Y * arrival.lift;
        let mut lifted = position + lift;
        let mut best = f64::INFINITY;
        let mut corrected = None;
        for i in 0..arrival.directions {
            let (sin, cos) = (f64::from(i) * arrival.angle_step).sin_cos();
            let direction = Vec3::new(
                (cos * f64::from(facing.x) + sin * f64::from(facing.z)) as f32,
                0.0,
                (cos * f64::from(facing.z) - sin * f64::from(facing.x)) as f32,
            );
            if self.arrival_faces.is_some() {
                let length = if i == 0 {
                    arrival.first_length
                } else {
                    arrival.length
                };
                let end = position + direction * length;
                if let Some(segment) = Segment::new(position, end) {
                    let hit = nearest_hit(
                        self.faces_along(position, end, false, settings.max_cells, FaceLayer::Arrival)
                            .filter_map(|face| segment.hit(face.vertices, FaceTest::Reversed, HIT_EPSILON)),
                    );
                    if let Some(hit) = hit {
                        corrected = Some(position + Vec3::new(hit.normal.x, 0.0, hit.normal.z));
                        break;
                    }
                }
            }

            // The segment stays fixed for this direction while eligible lists update the lifted point.
            let start = lifted - direction * arrival.back;
            let end = lifted + direction * (arrival.length - arrival.back);
            let Some(segment) = Segment::new(start, end) else {
                continue;
            };
            for cell in self.walk_sub_cells(start, end, false, settings.max_cells) {
                for face in self
                    .faces_in(cell, FaceLayer::Ordinary)
                    .filter(|face| face.flags & Face::ARRIVAL != 0)
                {
                    let Some(hit) = segment.hit(face.vertices, FaceTest::Reversed, HIT_EPSILON) else {
                        continue;
                    };
                    let [v0, ..] = face.vertices;
                    let normal = hit.normal.as_dvec3();
                    let distance = (position.as_dvec3() - v0.as_dvec3()).dot(normal);
                    if distance < best {
                        best = distance;
                        let horizontal = Vec3::new(hit.normal.x, 0.0, hit.normal.z).as_dvec3();
                        lifted += arrival.push * horizontal.normalize_or_zero().as_vec3();
                        corrected = Some(lifted - lift);
                        break;
                    }
                }
            }
        }
        let Some(mut result) = corrected else {
            return position;
        };
        if let Some(ground) =
            self.ground_height(Vec2::new(result.x, result.z), result.y, settings, terrain_height)
        {
            result.y = ground.height;
        }
        result
    }
}

/// Finds the nearest hit beyond the near plane among the supplied drawn objects (ZON-048).
pub fn object_pick(
    ray: Ray,
    camera: Vec3,
    objects: &[DrawnObject<'_>],
    events_only: bool,
) -> Option<ObjectPick> {
    let candidates = objects
        .iter()
        .enumerate()
        .filter(|(_, object)| !events_only || object.event_id != 0);
    camera_order(candidates, camera, |(_, object)| object.position)
        .filter_map(|(object_index, object)| {
            let hit = nearest_hit(object.triangles.iter().filter_map(|triangle| {
                let test = if triangle.two_sided {
                    FaceTest::TwoSided
                } else {
                    FaceTest::Front
                };
                ray.hit(triangle.vertices, test, 0.0).filter(|hit| hit.t > 0.0)
            }))?;
            Some(ObjectPick { object_index, hit })
        })
        .min_by(|a, b| a.hit.t.total_cmp(&b.hit.t))
}

pub(crate) fn nearest_hit(hits: impl Iterator<Item = Hit>) -> Option<Hit> {
    hits.min_by(|a, b| a.t.total_cmp(&b.t))
}

fn distance_squared(a: Vec3, b: Vec3) -> f64 {
    a.as_dvec3().distance_squared(b.as_dvec3())
}

pub(crate) fn camera_order<T>(
    objects: impl Iterator<Item = T>,
    camera: Vec3,
    position: impl Fn(&T) -> Vec3,
) -> impl Iterator<Item = T> {
    let mut candidates: Vec<_> = objects
        .map(|object| (distance_squared(position(&object), camera), object))
        .collect();
    candidates.sort_by(|(a, _), (b, _)| a.total_cmp(b));
    candidates.into_iter().map(|(_, object)| object)
}
