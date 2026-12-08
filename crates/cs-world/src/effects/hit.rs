//! Projectile queries and hit priority (FXR-094 to FXR-095).

use cs_formats::mesh::Bounds;
use cs_profile::Profile;
use glam::{DMat3, Vec2, Vec3, Vec3Swizzles};

use crate::terrain::Terrain;

use super::motion::Motion;
use super::request::{EffectRequest, HighestJoint};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityKind {
    Player,
    Monster,
    Npc,
    Object,
    Other,
}

impl EntityKind {
    fn is_npc(self) -> bool {
        matches!(self, Self::Monster | Self::Npc)
    }
}

/// The placement and collision data needed by effects. Character bounds are in model space
/// (CHR-004), object bounds are in world space. Height and radius are the effective CHR-004
/// values, including any looks overrides (ITM-054).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectEntity {
    pub id: u32,
    pub kind: EntityKind,
    pub position: Vec3,
    pub heading: f32,
    pub scale: Vec3,
    pub bounds: Bounds,
    pub radius: f32,
    pub height: f32,
}

impl EffectEntity {
    pub fn is_object(self) -> bool {
        self.kind == EntityKind::Object
    }

    pub fn facing(self) -> Vec3 {
        let (sin, cos) = self.heading.sin_cos();
        Vec3::new(sin, 0.0, cos)
    }

    pub fn bounds_centre(self) -> Vec3 {
        Vec3::from(self.bounds.center())
    }

    pub fn bottom_centre(self) -> Vec3 {
        let [x, _, z] = self.bounds.center();
        let [_, y, _] = self.bounds.min;
        self.position + glam::Mat3::from_rotation_y(self.heading) * (Vec3::new(x, y, z) * self.scale)
    }

    fn box_hit(self, start: Vec3, end: Vec3) -> Option<Vec3> {
        self.box_entry(start, end, false)
    }

    pub(super) fn strike_box_hit(self, start: Vec3, end: Vec3) -> Option<Vec3> {
        self.box_entry(start, end, true)
    }

    fn box_entry(self, start: Vec3, end: Vec3, outside_only: bool) -> Option<Vec3> {
        // In the entity's unrotated frame the segment can be clipped against axis-aligned slabs.
        let inverse = DMat3::from_rotation_y(-f64::from(self.heading));
        let origin = inverse * (start.as_dvec3() - self.position.as_dvec3());
        let delta = inverse * (end.as_dvec3() - start.as_dvec3());
        let scale = self.scale.as_dvec3();
        let a = Vec3::from(self.bounds.min).as_dvec3() * scale;
        let b = Vec3::from(self.bounds.max).as_dvec3() * scale;
        if !origin.is_finite() || !delta.is_finite() || !a.is_finite() || !b.is_finite() {
            return None;
        }
        if outside_only && origin.cmpge(a.min(b)).all() && origin.cmple(a.max(b)).all() {
            return None;
        }

        let mut entry = 0.0_f64;
        let mut exit = 1.0_f64;
        for (((p, d), a), b) in origin
            .to_array()
            .into_iter()
            .zip(delta.to_array())
            .zip(a.to_array())
            .zip(b.to_array())
        {
            let min = a.min(b);
            let max = a.max(b);
            if d == 0.0 {
                if p < min || p > max {
                    return None;
                }
                continue;
            }
            let a = (min - p) / d;
            let b = (max - p) / d;
            entry = entry.max(a.min(b));
            exit = exit.min(a.max(b));
            if entry > exit {
                return None;
            }
        }
        Some(start.as_dvec3().lerp(end.as_dvec3(), entry).as_vec3())
    }
}

/// Read-only world queries for request placement and projectile collision.
pub trait EffectWorld {
    fn entity(&self, id: u32) -> Option<EffectEntity>;

    fn joint_position(&self, _entity: u32, _joint: i16) -> Option<Vec3> {
        None
    }

    /// FXR-098: `Pending` while the entity's pose isn't loaded; requests at `highest` then wait.
    fn highest_joint(&self, _entity: u32) -> HighestJoint {
        HighestJoint::Pending
    }

    fn local_player(&self) -> Option<EffectEntity> {
        None
    }

    /// In stable hit-test order within each type. The local player and shooter are filtered out by the probe.
    fn characters(&self) -> &[EffectEntity] {
        &[]
    }

    fn hostile(&self, _shooter: u32, _candidate: u32) -> bool {
        false
    }

    /// Returns the first solid zone collision point on the segment.
    fn zone_hit(&self, _start: Vec3, _end: Vec3) -> Option<Vec3> {
        None
    }

    fn terrain(&self) -> Option<&Terrain> {
        None
    }

    fn inside_terrain(&self, xz: Vec2) -> bool {
        self.terrain().is_none_or(|terrain| terrain.is_inside(xz))
    }

    /// TER-037, with the projectile's frame step as the segment.
    fn terrain_hit(&self, start: Vec3, end: Vec3) -> Option<Vec3> {
        self.terrain()?.projectile_hit(start, end - start, 1.0)
    }
}

/// Profile controls for projectile hit tests (FXR-121).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProjectileSettings {
    pub local_range: f32,
    pub range: f32,
    pub object_steps: f32,
    pub far_range: f32,
    pub arc_range: f32,
}

impl Default for ProjectileSettings {
    fn default() -> Self {
        Self {
            local_range: 40.0,
            range: 16.0,
            object_steps: 1.7,
            far_range: 200.0,
            arc_range: 35.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Probe {
    Continue,
    Stop,
    Hit { target: Option<u32>, point: Vec3 },
}

impl ProjectileSettings {
    pub fn from_profile(profile: &Profile) -> Self {
        let defaults = Self::default();
        let get = |key, default| profile.float(key).map_or(default, |value| value as f32);
        Self {
            local_range: get("projectile.local_range", defaults.local_range),
            range: get("projectile.range", defaults.range),
            object_steps: get("projectile.object_steps", defaults.object_steps),
            far_range: get("projectile.far_range", defaults.far_range),
            arc_range: get("projectile.arc_range", defaults.arc_range),
        }
    }

    pub(super) fn probe(
        self,
        request: &EffectRequest,
        world: &dyn EffectWorld,
        start: Vec3,
        end: Vec3,
    ) -> Probe {
        let local = world.local_player();
        if matches!(request.motion, Motion::Arc { .. })
            && local.is_some_and(|local| {
                start.xz().as_dvec2().distance(local.position.xz().as_dvec2()) > f64::from(self.arc_range)
            })
        {
            return Probe::Stop;
        }

        let Some(source) = request.source else {
            return Probe::Continue;
        };
        let Some(shooter) = world.entity(source.entity) else {
            return Probe::Stop;
        };
        let npc_shot = shooter.kind.is_npc();
        if npc_shot {
            if local.is_some_and(|local| !within(start, local.position, f64::from(self.far_range)))
                || !world.inside_terrain(start.xz())
            {
                return Probe::Stop;
            }
            if let Some(local) =
                local.filter(|local| within(start, local.position, f64::from(self.local_range)))
                && let Some(point) = local.box_hit(start, end)
            {
                return Probe::Hit {
                    target: Some(local.id),
                    point,
                };
            }
        } else if local.is_none_or(|local| local.id != shooter.id) {
            return Probe::Continue;
        }

        let candidates = world.characters().iter().copied().filter(|entity| {
            entity.id != shooter.id
                && local.is_none_or(|local| local.id != entity.id)
                && within(start, entity.position, f64::from(self.range))
        });
        // Monsters and NPCs share one priority class, with the world's original order.
        for players in [true, false] {
            let hit = candidates.clone().find_map(|entity| {
                let eligible = if players {
                    entity.kind == EntityKind::Player && (npc_shot || world.hostile(shooter.id, entity.id))
                } else {
                    entity.kind.is_npc() && world.hostile(shooter.id, entity.id)
                };
                if eligible {
                    Some((entity.id, entity.box_hit(start, end)?))
                } else {
                    None
                }
            });
            if let Some((target, point)) = hit {
                return Probe::Hit {
                    target: Some(target),
                    point,
                };
            }
        }

        if let Some(object) = request
            .destination
            .entity()
            .and_then(|id| world.entity(id))
            .filter(|e| e.is_object())
        {
            let centre = object.bounds_centre();
            let length = start.as_dvec3().distance(end.as_dvec3());
            if within(start, centre, length * f64::from(self.object_steps)) {
                return Probe::Hit {
                    target: None,
                    point: centre,
                };
            }
        }
        let solid = if npc_shot {
            None
        } else {
            world.zone_hit(start, end)
        };
        solid
            .filter(|point| point.is_finite())
            .or_else(|| world.terrain_hit(start, end))
            .filter(|point| point.is_finite())
            .map_or(Probe::Continue, |point| Probe::Hit { target: None, point })
    }
}

fn within(a: Vec3, b: Vec3, range: f64) -> bool {
    a.as_dvec3().distance(b.as_dvec3()) <= range
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::request::{Destination, EntityJoint};

    fn entity(id: u32, kind: EntityKind, z: f32) -> EffectEntity {
        EffectEntity {
            id,
            kind,
            position: Vec3::Z * z,
            heading: 0.0,
            scale: Vec3::ONE,
            bounds: Bounds {
                min: [-0.5, 0.0, -0.5],
                max: [0.5, 2.0, 0.5],
            },
            radius: 1.0,
            height: 2.0,
        }
    }

    struct Scene {
        characters: Vec<EffectEntity>,
        local_id: u32,
        object: Option<EffectEntity>,
        wall: Option<Vec3>,
        ground: Option<Vec3>,
        inside: bool,
    }

    impl EffectWorld for Scene {
        fn entity(&self, id: u32) -> Option<EffectEntity> {
            self.characters
                .iter()
                .copied()
                .chain(self.object)
                .find(|e| e.id == id)
        }

        fn characters(&self) -> &[EffectEntity] {
            &self.characters
        }

        fn local_player(&self) -> Option<EffectEntity> {
            self.entity(self.local_id)
        }

        fn hostile(&self, _shooter: u32, candidate: u32) -> bool {
            candidate != 3
        }

        fn zone_hit(&self, _start: Vec3, _end: Vec3) -> Option<Vec3> {
            self.wall
        }

        fn terrain_hit(&self, _start: Vec3, _end: Vec3) -> Option<Vec3> {
            self.ground
        }

        fn inside_terrain(&self, _xz: Vec2) -> bool {
            self.inside
        }
    }

    fn shot(shooter: u32, motion: Motion) -> EffectRequest {
        EffectRequest {
            effect_id: 1,
            source: Some(EntityJoint {
                entity: shooter,
                joint: 2,
            }),
            destination: Destination::Entity(EntityJoint { entity: 9, joint: -1 }),
            motion,
            tag: None,
        }
    }

    #[test]
    fn t_fxr_10_hit_priority_and_hostility() {
        let object = EffectEntity {
            bounds: Bounds {
                min: [-1.0, 0.0, 4.0],
                max: [1.0, 2.0, 6.0],
            },
            ..entity(9, EntityKind::Object, 5.0)
        };
        let mut world = Scene {
            characters: vec![
                entity(1, EntityKind::Player, 0.0),
                entity(2, EntityKind::Npc, 2.0),
                entity(3, EntityKind::Player, 3.0),
                entity(4, EntityKind::Player, 4.0),
            ],
            local_id: 1,
            object: Some(object),
            wall: Some(Vec3::new(0.0, 1.0, 1.0)),
            ground: Some(Vec3::new(0.0, 0.1, 0.0)),
            inside: true,
        };
        let request = shot(1, Motion::Straight);
        let probe = |world: &Scene| {
            ProjectileSettings::default().probe(&request, world, Vec3::Y, Vec3::new(0.0, 1.0, 8.0))
        };
        let hit = |target, point| Probe::Hit { target, point };
        assert_eq!(probe(&world), hit(Some(4), Vec3::new(0.0, 1.0, 3.5)));
        world.characters.retain(|e| e.id != 4);
        assert_eq!(probe(&world), hit(Some(2), Vec3::new(0.0, 1.0, 1.5)));
        world.characters.retain(|e| e.id != 2);
        assert_eq!(probe(&world), hit(None, object.bounds_centre()));
        world.object = None;
        assert_eq!(probe(&world), hit(None, world.wall.unwrap()));
        world.wall = None;
        assert_eq!(probe(&world), hit(None, world.ground.unwrap()));
    }

    #[test]
    fn t_fxr_10_shooter_rules_and_ranges() {
        let mut world = Scene {
            characters: vec![
                entity(1, EntityKind::Player, 5.0),
                entity(2, EntityKind::Monster, 0.0),
                entity(3, EntityKind::Player, 2.0),
                entity(4, EntityKind::Npc, 1.0),
            ],
            local_id: 1,
            object: None,
            wall: Some(Vec3::Z),
            ground: None,
            inside: true,
        };
        let request = shot(2, Motion::Homing);
        let settings = ProjectileSettings::default();
        let probe = |world: &Scene, request: &EffectRequest, settings: ProjectileSettings| {
            settings.probe(request, world, Vec3::Y, Vec3::new(0.0, 1.0, 8.0))
        };
        assert!(matches!(
            probe(&world, &request, settings),
            Probe::Hit { target: Some(1), .. }
        ));
        let short = ProjectileSettings {
            local_range: 4.0,
            ..settings
        };
        assert!(matches!(
            probe(&world, &request, short),
            Probe::Hit { target: Some(3), .. }
        ));
        world.characters[2].kind = EntityKind::Npc; // This ID is neutral to the shooter.
        assert!(matches!(
            probe(&world, &request, short),
            Probe::Hit { target: Some(4), .. }
        ));
        world.characters.retain(|e| e.id != 4);
        assert_eq!(probe(&world, &request, short), Probe::Continue); // The wall is skipped.
        assert_eq!(
            probe(
                &world,
                &request,
                ProjectileSettings {
                    far_range: 4.0,
                    ..settings
                }
            ),
            Probe::Stop
        );
        world.characters[2].kind = EntityKind::Player;
        assert_eq!(
            probe(&world, &shot(3, Motion::Straight), settings),
            Probe::Continue
        );
        world.characters.pop();
        assert_eq!(probe(&world, &shot(99, Motion::Straight), settings), Probe::Stop);

        let arc = shot(2, Motion::Arc { speed: 4.0 });
        let arc_settings = ProjectileSettings {
            arc_range: 5.0,
            ..short
        };
        assert_eq!(probe(&world, &arc, arc_settings), Probe::Continue);
        assert_eq!(
            probe(
                &world,
                &arc,
                ProjectileSettings {
                    arc_range: 4.9,
                    ..arc_settings
                }
            ),
            Probe::Stop
        );
        world.inside = false;
        assert_eq!(probe(&world, &request, settings), Probe::Stop);
    }

    #[test]
    fn t_fxr_10_character_box_uses_heading_scale_and_segment_bounds() {
        let character = EffectEntity {
            heading: std::f32::consts::FRAC_PI_2,
            scale: Vec3::new(2.0, 0.5, 1.0),
            bounds: Bounds {
                min: [-1.0, 0.0, -0.25],
                max: [1.0, 2.0, 0.25],
            },
            ..entity(1, EntityKind::Player, 5.0)
        };
        let start = Vec3::new(0.0, 0.9, 0.0);
        let hit = character.box_hit(start, start + Vec3::Z * 10.0).unwrap();
        assert!(hit.abs_diff_eq(Vec3::new(0.0, 0.9, 3.0), 1e-6));
        assert!(character.box_hit(start, start + Vec3::Z * 2.9).is_none());
        let above = start + Vec3::Y;
        assert!(character.box_hit(above, above + Vec3::Z * 10.0).is_none());
    }
}
