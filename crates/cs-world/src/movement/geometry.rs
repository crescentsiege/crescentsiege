use super::settings::BlockPlayers;
use super::{Blocked, MovementSettings, Refusal, Step, Vec2, Vec3, steep};
use crate::{
    collision::{
        CollisionSettings, FaceTest, GroundPick, Hit, MovementObject, MovementObjects, Ray, SightSource,
        ZoneCollision, camera_order, nearest_hit, segment_hit,
    },
    terrain::Terrain,
    zone::PlacedObjects,
};

#[derive(Debug, Clone, Copy)]
pub struct Body {
    pub height: f32,
    pub radius: f32,
    pub nation: u8,
    pub turns: bool,
}

/// Collision metadata and world-space parts supplied by the entity simulation.
#[derive(Debug, Clone, Copy)]
pub struct CharacterContact<'a> {
    pub position: Vec3,
    pub height: f32,
    pub nation: u8,
    pub look: u32,
    pub player: bool,
    pub gm: bool,
    pub alive: bool,
    pub hostile: bool,
    pub linked_to_object: bool,
    pub walk_on: bool,
    pub platform: bool,
    pub triangles: &'a [[Vec3; 3]],
}

pub trait MovementWorld {
    fn inside(&self, point: Vec2) -> bool;
    fn terrain_height(&self, point: Vec2) -> Option<f32>;
    fn terrain_allows(&self, from: Vec2, to: Vec2) -> bool;
    fn surface(&self, point: Vec2, reference_y: f32) -> Option<Hit>;
    /// Nearest surface strictly between the given heights. Single-surface worlds can use the default.
    fn surface_between(&self, point: Vec2, reference_y: f32, lower: f32, upper: f32) -> Option<Hit> {
        self.surface(point, reference_y)
            .filter(|hit| hit.point.y > lower && hit.point.y < upper)
    }
    fn probe(&self, from: Vec3, direction: Vec3, metres: f32, height: Option<f32>) -> Option<Hit>;

    /// ZON-049 (Q-2646): what blocks the line of sight from `from` to `to`, or `None` when it is free: the zone's
    /// collision faces along it, then, with `objects`, the part collision of the placed objects whose bounding
    /// sphere holds `from`; never a drawn triangle, never by a camera. A [`SightSource::Object`] names the object by
    /// its index among the zone's placed objects. Worlds without a zone's geometry use the default: their movement
    /// probe along the line with no probe height, a hit nearer than `to`, with no source.
    fn line_of_sight(&self, from: Vec3, to: Vec3, _objects: bool) -> Option<(Hit, Option<SightSource>)> {
        let delta = to - from;
        let length = delta.length();
        let direction = delta.try_normalize()?;
        self.probe(from, direction, length, Some(0.0))
            .filter(|hit| hit.point.distance(from) < length)
            .map(|hit| (hit, None))
    }

    /// The height of the first collision face a test straight down at `point`, from `upper` to `lower` (both
    /// excluded), meets with the front-face test the walk's surfaces use (a face whose front looks up), or none. The
    /// zone's own geometry counts placed objects' collision too. Single-surface worlds can use the default.
    fn cover(&self, point: Vec2, lower: f32, upper: f32) -> Option<f32> {
        self.surface_between(point, upper, lower, upper)
            .map(|hit| hit.point.y)
    }

    /// ZON-044 ground at a remote sample or its displayed position.
    fn entity_ground(&self, position: Vec3) -> Option<f32> {
        let xz = Vec2::new(position.x, position.z);
        let height = self.terrain_height(xz)?;
        Some(
            self.surface(xz, position.y)
                .map_or(height, |hit| height.max(hit.point.y)),
        )
    }

    /// ENT-070/121 ground for a death slide or ground bundle.
    fn corpse_ground(&self, position: Vec3) -> Option<f32> {
        let point = Vec2::new(position.x, position.z);
        let terrain = self.terrain_height(point)?;
        let ceiling = terrain + 1.0;
        Some(
            self.surface_between(point, ceiling, terrain, ceiling.next_up())
                .map_or(terrain, |hit| hit.point.y),
        )
    }

    fn probe_height(&self) -> f32 {
        0.6
    }

    fn characters(&self) -> &[CharacterContact<'_>] {
        &[]
    }

    fn npc_other_nation_only(&self) -> bool {
        false
    }

    fn ground_pick(&self, ray: Ray) -> Option<Vec3> {
        let height = self.terrain_height(Vec2::new(ray.origin.x, ray.origin.z))?;
        let t = (height - ray.origin.y) / ray.direction.y;
        (t.is_finite() && t >= 0.0).then_some(ray.origin + ray.direction * t)
    }

    fn camera_eye(&self, _anchor: Vec3, eye: Vec3, near: f32) -> Vec3 {
        let height = self.terrain_height(Vec2::new(eye.x, eye.z));
        eye.with_y(height.map_or(eye.y, |height| eye.y.max(height + near)))
    }
}

#[derive(Debug)]
pub struct ZoneGeometry<'a> {
    pub terrain: &'a Terrain,
    pub collision: &'a ZoneCollision,
    pub settings: &'a CollisionSettings,
    pub objects: &'a PlacedObjects<'a>,
    pub camera: Vec3,
    pub characters: &'a [CharacterContact<'a>],
    pub npc_other_nation_only: bool,
}

impl MovementWorld for ZoneGeometry<'_> {
    fn inside(&self, point: Vec2) -> bool {
        self.terrain.is_inside(point)
    }

    fn terrain_height(&self, point: Vec2) -> Option<f32> {
        self.terrain.height_at(point)
    }

    fn terrain_allows(&self, from: Vec2, to: Vec2) -> bool {
        self.terrain.allows_move(from, to, true, false)
    }

    fn surface(&self, point: Vec2, reference_y: f32) -> Option<Hit> {
        self.collision.nearest_surface(point, reference_y)
    }

    fn surface_between(&self, point: Vec2, reference_y: f32, lower: f32, upper: f32) -> Option<Hit> {
        self.collision
            .nearest_surface_where(point, reference_y, |y| y > lower && y < upper)
    }

    fn cover(&self, point: Vec2, lower: f32, upper: f32) -> Option<f32> {
        let zone = self
            .collision
            .nearest_surface_where(point, upper, |y| y > lower && y < upper)
            .map(|hit| hit.point.y);
        let (top, bottom) = (
            Vec3::new(point.x, upper, point.y),
            Vec3::new(point.x, lower, point.y),
        );
        let objects = self
            .objects
            .objects()
            .iter()
            .enumerate()
            .filter(|(_, object)| {
                let [x, _, z] = object.placement().position;
                object.is_visible()
                    && object.placement().flags.part_collision
                    && Vec2::new(x, z).distance(point) <= object.bounding_radius()
            })
            .flat_map(|(index, _)| self.objects.collision_triangles(index))
            .filter_map(|triangle| segment_hit(top, bottom, triangle, FaceTest::Front, 0.0))
            .map(|hit| hit.point.y)
            .filter(|&y| y > lower && y < upper);
        zone.into_iter().chain(objects).reduce(f32::max)
    }

    fn entity_ground(&self, position: Vec3) -> Option<f32> {
        let xz = Vec2::new(position.x, position.z);
        let terrain = self.terrain.height_at(xz)?;
        self.collision
            .ground_height(xz, position.y, self.settings, |_| Some(terrain))
            .map(|ground| ground.height)
    }

    fn probe_height(&self) -> f32 {
        self.settings.probe_height
    }

    fn line_of_sight(&self, from: Vec3, to: Vec3, objects: bool) -> Option<(Hit, Option<SightSource>)> {
        // ZON-045's candidates with c = `from`: shown objects with part collision whose bounding sphere holds it.
        let candidates: Vec<_> = if objects {
            self.objects
                .objects()
                .iter()
                .enumerate()
                .filter_map(|(index, object)| {
                    let position = Vec3::from_array(object.placement().position);
                    let radius = object.bounding_radius();
                    (object.is_visible()
                        && object.placement().flags.part_collision
                        && from.distance_squared(position) <= radius * radius)
                        .then(|| {
                            (
                                index,
                                position,
                                radius,
                                self.objects.collision_triangles(index).collect::<Vec<_>>(),
                            )
                        })
                })
                .collect()
        } else {
            Vec::new()
        };
        let tested: Vec<_> = candidates
            .iter()
            .map(|(_, position, radius, triangles)| MovementObject {
                position: *position,
                world_radius: *radius,
                triangles,
            })
            .collect();
        self.collision
            .line_of_sight(from, to, self.settings, &tested)
            .map(|(hit, source)| {
                let source = match source {
                    SightSource::Object { object, triangle } => SightSource::Object {
                        object: candidates.get(object).map_or(object, |(index, ..)| *index),
                        triangle,
                    },
                    face => face,
                };
                (hit, Some(source))
            })
    }

    fn probe(&self, from: Vec3, direction: Vec3, metres: f32, height: Option<f32>) -> Option<Hit> {
        let settings = CollisionSettings {
            probe_height: height.unwrap_or(self.settings.probe_height),
            ..*self.settings
        };
        let hit = self
            .collision
            .movement_probe(from, direction, metres, &settings, None)
            .hit;
        if hit.is_some() {
            return hit;
        }

        let nearby: Vec<_> = self
            .objects
            .objects()
            .iter()
            .enumerate()
            .filter_map(|(index, object)| {
                let position = Vec3::from_array(object.placement().position);
                let radius = object.bounding_radius();
                (object.is_visible()
                    && object.placement().flags.part_collision
                    && from.distance_squared(position) <= radius * radius)
                    .then(|| {
                        (
                            position,
                            radius,
                            self.objects.collision_triangles(index).collect::<Vec<_>>(),
                        )
                    })
            })
            .collect();
        if nearby.is_empty() {
            return None;
        }
        let objects: Vec<_> = nearby
            .iter()
            .map(|(position, radius, triangles)| MovementObject {
                position: *position,
                world_radius: *radius,
                triangles,
            })
            .collect();
        self.collision
            .movement_probe(
                from,
                direction,
                metres,
                &settings,
                Some(MovementObjects {
                    camera: self.camera,
                    objects: &objects,
                }),
            )
            .hit
    }

    fn ground_pick(&self, ray: Ray) -> Option<Vec3> {
        self.collision
            .ground_pick(ray, self.settings, || {
                self.terrain
                    .pick(ray.origin, ray.direction)
                    .map(|point| point.as_vec3())
            })
            .map(|hit| match hit {
                GroundPick::Zone(hit) => hit.point,
                GroundPick::Terrain(point) => point,
            })
    }

    fn camera_eye(&self, anchor: Vec3, eye: Vec3, near: f32) -> Vec3 {
        self.collision.camera_eye_with_fallback(
            anchor,
            eye,
            near,
            self.settings,
            |point| self.terrain.height_at(point),
            |segment, eye| {
                let candidates = self
                    .objects
                    .objects()
                    .iter()
                    .enumerate()
                    .filter_map(|(index, object)| {
                        let position = Vec3::from_array(object.placement().position);
                        let radius = f64::from(object.bounding_radius());
                        (object.is_visible()
                            && object.placement().flags.part_collision
                            && position.as_dvec3().distance_squared(anchor.as_dvec3()) <= radius * radius)
                            .then_some((index, position))
                    });
                camera_order(candidates, eye, |&(_, position)| position).find_map(|(index, _)| {
                    nearest_hit(
                        self.objects
                            .collision_triangles(index)
                            .filter_map(|triangle| segment.hit(triangle, FaceTest::Front, 0.0)),
                    )
                })
            },
        )
    }

    fn characters(&self) -> &[CharacterContact<'_>] {
        self.characters
    }

    fn npc_other_nation_only(&self) -> bool {
        self.npc_other_nation_only
    }
}

pub(super) fn check_characters(
    world: &impl MovementWorld,
    settings: &MovementSettings,
    step: Step,
    from: Vec3,
    to: Vec3,
    along: Vec3,
) -> Result<Option<f32>, Blocked> {
    let distance = from.distance(to);
    for character in world.characters() {
        if !character.alive || character.linked_to_object {
            continue;
        }
        let range = from.distance(character.position);
        let platform =
            character.player && character.platform && settings.platform_zones.contains(&u32::from(step.zone));
        let walk_on = character.walk_on && range <= settings.block_range;
        if (walk_on || platform && range <= settings.platform_range) && !character.triangles.is_empty() {
            let height = settings
                .probe_height(step.zone)
                .unwrap_or_else(|| world.probe_height());
            let origin = from + Vec3::Y * height;
            let horizontal = first_hit(character.triangles, origin, origin + distance * along);
            let foot = to.with_y(if platform { to.y - distance } else { 0.0 });
            if let Some(hit) = horizontal.or_else(|| first_hit(character.triangles, to, foot)) {
                let limit = if platform {
                    settings.platform_steep
                } else {
                    settings.max_slope
                };
                if steep(hit.normal, along, limit) {
                    return Err(Blocked::Other(Refusal::Character));
                }
                return Ok(Some(hit.point.y));
            }
            continue;
        }
        let blocks = if character.player {
            !character.gm
                && match settings.block_players {
                    BlockPlayers::All => true,
                    BlockPlayers::Hostile => character.hostile,
                    BlockPlayers::None => false,
                }
        } else {
            !settings.npc_never.contains(&character.look)
                && (settings.npc_always.contains(&character.look)
                    || character.hostile
                        && (!world.npc_other_nation_only()
                            || character.nation != 0 && character.nation != step.body.nation))
        };
        if blocks
            && range <= settings.block_range
            && range < settings.block_factor * (step.body.height + character.height)
            && to.distance(character.position) < range
        {
            return Err(Blocked::Other(Refusal::Character));
        }
    }
    Ok(None)
}

fn first_hit(triangles: &[[Vec3; 3]], a: Vec3, b: Vec3) -> Option<Hit> {
    triangles
        .iter()
        .filter_map(|triangle| segment_hit(a, b, *triangle, FaceTest::Front, 0.0))
        .min_by(|a, b| a.t.total_cmp(&b.t))
}
