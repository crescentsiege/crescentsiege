//! Projectile queries and hit priority (FXR-094 to FXR-095).

use cs_formats::mesh::Bounds;
use cs_profile::Profile;
use glam::{DMat3, Vec2, Vec3, Vec3Swizzles};

use crate::{movement::MovementWorld, terrain::Terrain};

use super::motion::Motion;
use super::request::{EffectRequest, HighestJoint, ProjectileAim};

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

    /// The character box's corners as the hit test places it (CHR-004): model-space bounds times the scale, before the
    /// heading turns them about the position.
    pub fn scaled_box(self) -> (Vec3, Vec3) {
        let a = Vec3::from(self.bounds.min) * self.scale;
        let b = Vec3::from(self.bounds.max) * self.scale;
        (a.min(b), a.max(b))
    }

    /// The character box's centre in the world, placed by position, heading and scale.
    pub fn box_centre(self) -> Vec3 {
        let (min, max) = self.scaled_box();
        self.position + glam::Mat3::from_rotation_y(self.heading) * ((min + max) * 0.5)
    }

    /// `point` relative to the character box's centre, in the box's frame: z along the heading, x across it, y up.
    pub fn box_offset(self, point: Vec3) -> Vec3 {
        glam::Mat3::from_rotation_y(-self.heading) * (point - self.box_centre())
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

    /// Returns the first solid zone collision point on the segment (FXR-094 step 4; a zone's worlds use
    /// [`solid_hit`]).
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

    /// TER-037 on the way from a frame segment's `start` to a character's hit at `end` (FXR-094, Q-2701): the ground
    /// lies before that hit when this gives a point. Not the frame's terrain test, which is [`Self::terrain_hit`]'s.
    fn terrain_before(&self, start: Vec3, end: Vec3) -> Option<Vec3> {
        self.terrain()?.projectile_hit(start, end - start, 1.0)
    }

    /// Called once a frame for each tested shot of the local player, before its tests, with the point it aimed at when
    /// it started and the `projectile_aim` value that chose it (Q-2698), the frame's segment from `start` to `end` and
    /// the longer one to `lead_end` that monsters and NPCs are tested against (FXR-094 step 3, Q-2673). For a
    /// diagnostic trace; does nothing by default.
    fn own_shot_probed(
        &self,
        _request: &EffectRequest,
        _aim: ShotAim,
        _start: Vec3,
        _end: Vec3,
        _lead_end: Vec3,
    ) {
    }
}

/// Where a projectile aimed when it started, and the skill's `projectile_aim` value that chose that point (FXR-105,
/// FXR-106, Q-2698).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct ShotAim {
    pub point: Vec3,
    pub aim: ProjectileAim,
}

/// FXR-094 step 4 (Q-2646, Q-2666): the first point at which a projectile's frame segment from `start` to `end` meets
/// solid zone collision, or `None`. These are the faces that stop a character: the zone's collision faces of the
/// sub-cells along the segment, `no_camera` cells included, with the front test (ZON-045); without a face hit, the part
/// collision of the objects whose bounding sphere holds `start` (ZON-049). Only a hit within the segment counts, so a
/// face farther on stops the projectile in the frame that reaches it, not earlier.
pub fn solid_hit(zone: &(impl MovementWorld + ?Sized), start: Vec3, end: Vec3) -> Option<Vec3> {
    zone.line_of_sight(start, end, true).map(|(hit, _)| hit.point)
}

/// Profile controls for projectile hit tests (FXR-121).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProjectileSettings {
    pub local_range: f32,
    pub range: f32,
    pub object_steps: f32,
    /// FXR-094 step 3 (Q-2673): monsters and NPCs are tested against the frame segment made this many times as long.
    pub npc_lead: f32,
    pub far_range: f32,
    pub arc_range: f32,
}

impl Default for ProjectileSettings {
    fn default() -> Self {
        Self {
            local_range: 40.0,
            range: 16.0,
            object_steps: 1.7,
            npc_lead: 1.2,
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
            npc_lead: get("projectile.npc_lead", defaults.npc_lead),
            far_range: get("projectile.far_range", defaults.far_range),
            arc_range: get("projectile.arc_range", defaults.arc_range),
        }
    }

    pub(super) fn probe(
        self,
        request: &EffectRequest,
        aim: ShotAim,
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
        // Q-2701: a character's hit counts only when nothing of steps 4 and 5 lies before it: the way from the
        // segment's start to the hit (in the lead part of step 3 too) meets no face (not for monster or NPC shots) and
        // no terrain. The nearer contact wins. A contact found so within the plain segment stops the shot below even
        // where the frame's own tests miss it (the segment's end back above the terrain).
        let plain = start.as_dvec3().distance(end.as_dvec3());
        let way_contact = std::cell::Cell::new(None);
        let counts = |hit: Vec3| {
            let contact = if npc_shot {
                None
            } else {
                world.zone_hit(start, hit)
            }
            .filter(|point| point.is_finite())
            .or_else(|| world.terrain_before(start, hit).filter(|point| point.is_finite()));
            if let Some(contact) = contact
                && way_contact.get().is_none()
                && start.as_dvec3().distance(hit.as_dvec3()) <= plain
            {
                way_contact.set(Some(contact));
            }
            contact.is_none()
        };
        if npc_shot {
            if local.is_some_and(|local| !within(start, local.position, f64::from(self.far_range)))
                || !world.inside_terrain(start.xz())
            {
                return Probe::Stop;
            }
            if let Some(local) =
                local.filter(|local| within(start, local.position, f64::from(self.local_range)))
                && let Some(point) = local.box_hit(start, end).filter(|&point| counts(point))
            {
                return Probe::Hit {
                    target: Some(local.id),
                    point,
                };
            }
        } else if local.is_none_or(|local| local.id != shooter.id) {
            return Probe::Continue;
        }
        // FXR-094 step 3 (Q-2673): monsters and NPCs meet a segment `npc_lead` times as long from the same start.
        let lead_end = start + (end - start) * self.npc_lead;
        if !npc_shot {
            world.own_shot_probed(request, aim, start, end, lead_end);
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
                    Some((
                        entity.id,
                        entity
                            .box_hit(start, if players { end } else { lead_end })
                            .filter(|&point| counts(point))?,
                    ))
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
            .or(way_contact.get())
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

        /// The wall stops a segment that reaches it (Q-2701: the way to a character's hit is tested against it too).
        fn zone_hit(&self, start: Vec3, end: Vec3) -> Option<Vec3> {
            self.wall.filter(|&wall| {
                (start.distance(wall) + wall.distance(end) - start.distance(end)).abs() < 1e-4
            })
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
            wall: Some(Vec3::new(0.0, 1.0, 7.0)),
            ground: Some(Vec3::new(0.0, 0.1, 0.0)),
            inside: true,
        };
        let request = shot(1, Motion::Straight);
        let probe = |world: &Scene| {
            ProjectileSettings::default().probe(
                &request,
                ShotAim::default(),
                world,
                Vec3::Y,
                Vec3::new(0.0, 1.0, 8.0),
            )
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
            wall: Some(Vec3::new(0.0, 1.0, 7.0)),
            ground: None,
            inside: true,
        };
        let request = shot(2, Motion::Homing);
        let settings = ProjectileSettings::default();
        let probe = |world: &Scene, request: &EffectRequest, settings: ProjectileSettings| {
            settings.probe(
                request,
                ShotAim::default(),
                world,
                Vec3::Y,
                Vec3::new(0.0, 1.0, 8.0),
            )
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

    /// FXR-094 (Q-2673): the box the hit test places has its centre by position, heading and scale, and a point is
    /// measured from that centre along the heading and across it.
    #[test]
    fn fxr_094_q_2673_box_centre_and_offset_follow_heading_and_scale() {
        let character = EffectEntity {
            heading: std::f32::consts::FRAC_PI_2,
            scale: Vec3::new(2.0, 0.5, 1.0),
            bounds: Bounds {
                min: [-1.0, 0.0, -0.25],
                max: [1.0, 2.0, 0.75],
            },
            ..entity(1, EntityKind::Monster, 5.0)
        };
        let (min, max) = character.scaled_box();
        assert_eq!(
            (min, max),
            (Vec3::new(-2.0, 0.0, -0.25), Vec3::new(2.0, 1.0, 0.75))
        );
        let centre = character.box_centre();
        assert!(centre.abs_diff_eq(Vec3::new(0.25, 0.5, 5.0), 1e-6), "{centre}");
        // Facing +x: a point 0.3 m short of the centre in x is behind it, 0.1 m further in z is across it.
        let offset = character.box_offset(centre + Vec3::new(-0.3, 0.2, 0.1));
        assert!(offset.abs_diff_eq(Vec3::new(-0.1, 0.2, -0.3), 1e-6), "{offset}");
    }

    /// A scene for FXR-094 step 3 (Q-2673): every character is an enemy of the shooter, and the segments given to the
    /// terrain test and the own shot hook are kept.
    struct Lead {
        characters: Vec<EffectEntity>,
        object: Option<EffectEntity>,
        terrain: std::cell::RefCell<Vec<(Vec3, Vec3)>>,
        probed: std::cell::RefCell<Vec<(Vec3, Vec3, Vec3)>>,
    }

    impl EffectWorld for Lead {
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
            self.entity(1)
        }

        fn hostile(&self, _shooter: u32, _candidate: u32) -> bool {
            true
        }

        fn terrain_hit(&self, start: Vec3, end: Vec3) -> Option<Vec3> {
            self.terrain.borrow_mut().push((start, end));
            None
        }

        fn own_shot_probed(
            &self,
            _request: &EffectRequest,
            _aim: ShotAim,
            start: Vec3,
            end: Vec3,
            lead_end: Vec3,
        ) {
            self.probed.borrow_mut().push((start, end, lead_end));
        }
    }

    /// FXR-094 step 3 (Q-2673): the local player's shot, with a frame segment 2 m long, meets a monster or an NPC whose
    /// box starts 0.3 m past the segment's end, as the segment made `npc_lead` (1.2) times as long reaches it; a player
    /// there is missed, the object target is tested against the plain length, and the terrain gets the plain segment.
    /// With `npc_lead` 1 the monster is missed too.
    #[test]
    fn fxr_094_q_2673_monsters_and_npcs_meet_a_segment_npc_lead_times_as_long() {
        let (start, end) = (Vec3::Y, Vec3::new(0.0, 1.0, 2.0));
        let lead_end = Vec3::new(0.0, 1.0, 2.4);
        // Box from z = 2.3 to 3.3: past the plain end, within the lead end.
        let ahead = |id, kind| entity(id, kind, 2.8);
        // Centre 3.6 m away: beyond 1.7 × 2 m, within 1.7 × 2.4 m.
        let object = EffectEntity {
            bounds: Bounds {
                min: [-0.5, 0.0, 3.1],
                max: [0.5, 2.0, 4.1],
            },
            ..entity(9, EntityKind::Object, 0.0)
        };
        let world = |kind| Lead {
            characters: vec![entity(1, EntityKind::Player, 0.0), ahead(2, kind)],
            object: Some(object),
            terrain: std::cell::RefCell::default(),
            probed: std::cell::RefCell::default(),
        };
        let request = shot(1, Motion::Straight);
        let settings = ProjectileSettings::default();
        assert_eq!(settings.npc_lead, 1.2);
        for kind in [EntityKind::Monster, EntityKind::Npc] {
            let scene = world(kind);
            match settings.probe(&request, ShotAim::default(), &scene, start, end) {
                Probe::Hit {
                    target: Some(2),
                    point,
                } => assert!(point.abs_diff_eq(Vec3::new(0.0, 1.0, 2.3), 1e-5), "{point}"),
                other => panic!("{kind:?}: {other:?}"),
            }
            let probed = scene.probed.borrow();
            assert_eq!(probed.len(), 1);
            let (from, to, lead) = probed[0];
            assert_eq!((from, to), (start, end));
            assert!(lead.abs_diff_eq(lead_end, 1e-5), "{lead}");
            let plain = ProjectileSettings {
                npc_lead: 1.0,
                ..settings
            };
            assert_eq!(
                plain.probe(&request, ShotAim::default(), &world(kind), start, end),
                Probe::Continue
            );
        }
        let players = world(EntityKind::Player);
        assert_eq!(
            settings.probe(&request, ShotAim::default(), &players, start, end),
            Probe::Continue
        );
        assert_eq!(players.terrain.borrow().as_slice(), [(start, end)]);
    }

    /// FXR-121 (Q-2673): the settings take `projectile.npc_lead` from the profile, 1.2 without it.
    #[test]
    fn fxr_121_q_2673_settings_read_npc_lead_from_the_profile() {
        let load = |values: &str| {
            Profile::load(
                &cs_profile::MemorySource::new()
                    .with(
                        cs_profile::MANIFEST_ID,
                        "name='test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['projectile']",
                    )
                    .with("profile/projectile.toml", values),
                &cs_profile::engine::profile_schema().unwrap(),
                &cs_profile::engine::engine_tables().unwrap(),
            )
            .unwrap()
        };
        assert_eq!(ProjectileSettings::from_profile(&load("")).npc_lead, 1.2);
        assert_eq!(
            ProjectileSettings::from_profile(&load("npc_lead = 1.5")).npc_lead,
            1.5
        );
    }
}

/// FXR-094 steps 4 and 5 (Q-2666) through the request runtime, on a synthetic terrain and zone collision: a shot of the
/// local player stops where its frame's segment meets the terrain or a collision face, and reports no target.
#[cfg(test)]
mod obstacle_tests {
    use std::sync::Arc;

    use cs_formats::{terrain as terrain_asset, zone as zone_asset};
    use cs_profile::{
        Profile,
        engine::{engine_tables, profile_schema},
    };

    use super::*;
    use crate::{
        collision::{CellKind, CollisionSettings, Face, Grid, MainCell, ZoneCollision},
        effects::{
            instance::{EffectRuntime, InstanceLife},
            motion::MotionSettings,
            request::{
                CastTag, Destination, EffectRequest, EntityJoint, ProjectileHit, RequestTuning,
                tests::{bundle, camera, frame},
            },
        },
        movement::ZoneGeometry,
        terrain::TerrainSettings,
        zone::PlacedObjects,
    };

    const SIDE: usize = 33;
    const CELL: f32 = 4.0;
    /// The shot flies along +z at this x, from the shooter's z to the target's, 33 m.
    const X: f32 = 64.0;
    const SHOOTER_Z: f32 = 15.0;
    const TARGET_Z: f32 = 48.0;
    /// Joint 1 of every character is this high above its feet.
    const JOINT: f32 = 1.5;
    const SPEED: f32 = 30.0;
    const DT: f32 = 0.05;
    /// A wall face across the flight at this z, facing the shooter.
    const WALL_Z: f32 = 30.0;

    /// The shooter stands at 4.8 m and the target 33 m on, 6.6 m higher, on an even slope.
    fn slope(z: f32) -> f32 {
        4.8 + (z.clamp(16.0, TARGET_Z) - 16.0) * 6.6 / 32.0
    }

    /// The slope with a hump in the hillside 4 m short of the target, higher than the line between the two joints.
    fn hill(z: f32) -> f32 {
        if (z - 44.0).abs() < 1.0 { 12.6 } else { slope(z) }
    }

    /// The slope with a ridge at z 36 higher than an arc's top.
    fn ridge(z: f32) -> f32 {
        if (z - 36.0).abs() < 1.0 { 25.0 } else { slope(z) }
    }

    /// A terrain 128 m square from the origin whose samples take `height` of their z.
    fn terrain(height: fn(f32) -> f32) -> Terrain {
        let asset = terrain_asset::Terrain {
            header: terrain_asset::Header {
                samples_per_side: SIDE as u32,
                cell_size: CELL,
                origin: [0.0; 2],
                layer_blend: terrain_asset::LayerBlend::Add,
                colour_map_double_inset: false,
            },
            heights: (0..SIDE)
                .flat_map(|j| (0..SIDE).map(move |_| height(j as f32 * CELL)))
                .collect(),
            normals: None,
            cells: vec![
                terrain_asset::Cell {
                    tiles: [terrain_asset::NO_TILE; 2],
                    orientations: [0; 2],
                    colour_map_cell: false,
                };
                (SIDE - 1).pow(2)
            ],
            tiles: None,
            colour_map: None,
            light_map: None,
            water: None,
        };
        Terrain::new(asset, TerrainSettings::default()).unwrap()
    }

    /// One sub-cell over the terrain holding, with `wall`, a face across the flight at [`WALL_Z`] whose front looks at
    /// the shooter (−z), reaching from far below the terrain to 50 m at x = [`X`].
    fn collision(wall: bool) -> ZoneCollision {
        ZoneCollision {
            grid: Grid {
                origin: Vec2::ZERO,
                sub_cell_size: 128.0,
                sub_cells_per_cell: 1,
                cells_x: 1,
                cells_z: 1,
            },
            ray_top: 100.0,
            cells: vec![MainCell {
                kind: CellKind::Normal,
                face_lists: vec![if wall { vec![0] } else { vec![] }],
                arrival_face_lists: vec![],
            }],
            faces: vec![Face {
                vertices: [
                    Vec3::new(0.0, -50.0, WALL_Z),
                    Vec3::new(0.0, 150.0, WALL_Z),
                    Vec3::new(128.0, -50.0, WALL_Z),
                ],
                flags: 0,
            }],
            arrival_faces: None,
        }
    }

    /// A zone with no objects, only for the geometry's placed objects (its collision is [`collision`]'s).
    fn zone() -> zone_asset::Zone {
        let cell_types = vec![zone_asset::CellType::Normal];
        let lists = zone_asset::GridLists::from_lists(&cell_types, 1, [[]]).unwrap();
        zone_asset::Zone {
            header: zone_asset::Header {
                grid_origin: [0.0; 2],
                sub_cell_size: 64.0,
                sub_cells_per_cell: 1,
                cells_x: 1,
                cells_z: 1,
                map_min: [0.0; 2],
                map_max: [64.0; 2],
                ray_top: 100.0,
                terrain: "terrain/slope.csterrain".into(),
            },
            grid: zone_asset::Grid { cell_types, lists },
            shapes: vec![],
            objects: vec![],
            object_effects: vec![],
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

    fn character(id: u32, kind: EntityKind, position: Vec3) -> EffectEntity {
        EffectEntity {
            id,
            kind,
            position,
            heading: 0.0,
            scale: Vec3::ONE,
            bounds: Bounds {
                min: [-0.5, 0.0, -0.5],
                max: [0.5, 2.0, 0.5],
            },
            radius: 0.5,
            height: 2.0,
        }
    }

    /// The local player (1) shooting at a monster (2), in a zone's geometry.
    struct Scene<'a> {
        geometry: ZoneGeometry<'a>,
        characters: Vec<EffectEntity>,
    }

    impl EffectWorld for Scene<'_> {
        fn entity(&self, id: u32) -> Option<EffectEntity> {
            self.characters.iter().copied().find(|entity| entity.id == id)
        }

        fn joint_position(&self, entity: u32, joint: i16) -> Option<Vec3> {
            (joint == 1)
                .then(|| {
                    self.entity(entity)
                        .map(|entity| entity.position + Vec3::Y * JOINT)
                })
                .flatten()
        }

        fn local_player(&self) -> Option<EffectEntity> {
            self.entity(1)
        }

        fn characters(&self) -> &[EffectEntity] {
            &self.characters
        }

        fn hostile(&self, shooter: u32, candidate: u32) -> bool {
            shooter != candidate
        }

        fn zone_hit(&self, start: Vec3, end: Vec3) -> Option<Vec3> {
            solid_hit(&self.geometry, start, end)
        }

        fn terrain(&self) -> Option<&Terrain> {
            Some(self.geometry.terrain)
        }
    }

    #[derive(Debug)]
    struct Flight {
        reports: Vec<ProjectileHit>,
        life: InstanceLife,
        /// The projectile's position at the start and after each frame.
        path: Vec<Vec3>,
        /// The last position's height above the terrain.
        above: f32,
    }

    /// Flies one shot of `motion` from the shooter's joint at the target's over the terrain of `height`, with or
    /// without the wall, until it stops (at most 200 frames of [`DT`]). `shooter_y` places the shooter's feet, by
    /// default on the terrain.
    fn fly(motion: Motion, height: fn(f32) -> f32, wall: bool, shooter_y: Option<f32>) -> Flight {
        fly_shot(Shot {
            motion,
            height,
            wall,
            shooter_y: shooter_y.unwrap_or(height(SHOOTER_Z)),
            dt: DT,
            destination: Destination::Entity(EntityJoint { entity: 2, joint: 1 }),
            monster: character(2, EntityKind::Monster, Vec3::new(X, height(TARGET_Z), TARGET_Z)),
        })
    }

    /// One shot of the local player (1) from its joint 1 with a monster (2) in the scene.
    struct Shot {
        motion: Motion,
        height: fn(f32) -> f32,
        wall: bool,
        /// The shooter's feet, at [`X`] and [`SHOOTER_Z`].
        shooter_y: f32,
        /// The frame step.
        dt: f32,
        destination: Destination,
        monster: EffectEntity,
    }

    /// Flies `shot` until it stops (at most 10 s of frames).
    fn fly_shot(shot: Shot) -> Flight {
        let Shot {
            motion,
            height,
            wall,
            shooter_y,
            dt,
            destination,
            monster,
        } = shot;
        let shooter = character(1, EntityKind::Player, Vec3::new(X, shooter_y, SHOOTER_Z));
        in_scene(height, wall, vec![shooter, monster], |scene| {
            fly_in(scene, motion, dt, destination)
        })
    }

    /// Runs `test` in a scene of the terrain of `height`, with or without the wall, holding `characters`.
    fn in_scene<R>(
        height: fn(f32) -> f32,
        wall: bool,
        characters: Vec<EffectEntity>,
        test: impl FnOnce(&Scene<'_>) -> R,
    ) -> R {
        let terrain = terrain(height);
        let collision = collision(wall);
        let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
        let settings = CollisionSettings::from_profile(&profile).unwrap();
        let zone = zone();
        let objects = PlacedObjects::new(&zone, |_| None).unwrap();
        test(&Scene {
            geometry: ZoneGeometry {
                terrain: &terrain,
                collision: &collision,
                settings: &settings,
                objects: &objects,
                camera: Vec3::ZERO,
                characters: &[],
                npc_other_nation_only: false,
            },
            characters,
        })
    }

    /// Flies one shot of `motion` from the local player's joint 1 at `destination` in `scene`, with frames of `dt`,
    /// until it stops (at most 10 s of frames).
    fn fly_in(scene: &Scene<'_>, motion: Motion, dt: f32, destination: Destination) -> Flight {
        let camera = camera();
        let motion_settings = MotionSettings::default();
        let mut runtime = EffectRuntime::new(1);
        let request = EffectRequest {
            effect_id: 1,
            source: Some(EntityJoint { entity: 1, joint: 1 }),
            destination,
            motion,
            tag: Some(CastTag::new(7).own_report(0)),
        };
        let tuning = RequestTuning {
            predicted_speed: Some(SPEED),
            collide: Some(true),
            ..Default::default()
        };
        let handle = runtime
            .start_tuned_bundle(
                Arc::new(bundle()),
                request,
                scene,
                &camera,
                motion_settings,
                tuning,
            )
            .unwrap();
        let mut reports = Vec::new();
        let mut path = vec![runtime.request_mut(handle.serial()).unwrap().placement.position];
        let mut life = InstanceLife::Live;
        for _ in 0..(10.0 / dt).round() as usize {
            runtime.update_effects(
                dt,
                frame(&camera),
                scene,
                motion_settings,
                ProjectileSettings::default(),
                |hit| reports.push(hit),
            );
            let instance = runtime.request_mut(handle.serial()).unwrap();
            path.push(instance.placement.position);
            life = instance.life();
            if life != InstanceLife::Live {
                break;
            }
        }
        let end = *path.last().unwrap();
        let above = end.y - scene.geometry.terrain.height_at(end.xz()).unwrap();
        Flight {
            reports,
            life,
            path,
            above,
        }
    }

    const MOTIONS: [Motion; 3] = [Motion::Straight, Motion::Homing, Motion::Arc { speed: 0.0 }];

    /// The one report of a stopped flight, without a target, at the projectile's last position.
    fn stopped_without_target(flight: &Flight) -> Vec3 {
        let end = *flight.path.last().unwrap();
        assert_eq!(
            flight.reports,
            [ProjectileHit {
                cast: 7,
                target: None,
                point: end,
                projectile: 0,
            }],
            "{flight:?}"
        );
        assert_eq!(flight.life, InstanceLife::Dying, "{flight:?}");
        end
    }

    /// A shot over a hump in the hillside short of the target (straight and homing), or over a ridge higher than its
    /// top (arc), stops on the hill 0.1 m above the terrain (TER-037) and reports no target.
    #[test]
    fn fxr_094_q_2666_a_shot_over_a_hill_stops_on_the_hillside_without_a_target() {
        for motion in MOTIONS {
            let (height, hillside) = if matches!(motion, Motion::Arc { .. }) {
                (ridge as fn(f32) -> f32, 32.0..=36.0)
            } else {
                (hill as fn(f32) -> f32, 40.0..=44.0)
            };
            let flight = fly(motion, height, false, None);
            let end = stopped_without_target(&flight);
            assert!(hillside.contains(&end.z), "{motion:?} stopped at z {}", end.z);
            assert!((flight.above - 0.1).abs() < 1e-4, "{motion:?}: {flight:?}");
        }
    }

    /// The same shots over the even slope meet nothing before the target and hit it.
    #[test]
    fn fxr_094_q_2666_the_same_shot_over_even_ground_reaches_the_target() {
        for motion in MOTIONS {
            let flight = fly(motion, slope, false, None);
            assert_eq!(flight.reports.len(), 1, "{motion:?}: {flight:?}");
            assert_eq!(flight.reports[0].target, Some(2), "{motion:?}: {flight:?}");
            assert!(
                (TARGET_Z - 0.5 - flight.reports[0].point.z).abs() < 1e-3,
                "{motion:?}: {flight:?}"
            );
            assert!(flight.above > 0.5, "{motion:?}: {flight:?}");
        }
    }

    /// A projectile that starts under the terrain (its shooter stands 3 m under the slope) stops in its first frame, at
    /// its start 0.1 m above the terrain.
    #[test]
    fn fxr_094_q_2666_a_projectile_under_the_ground_stops_at_once() {
        for motion in MOTIONS {
            let flight = fly(motion, slope, false, Some(slope(SHOOTER_Z) - 3.0));
            let end = stopped_without_target(&flight);
            assert_eq!(flight.path.len(), 2, "{motion:?}: {flight:?}");
            let start = flight.path[0];
            assert_eq!(
                end,
                Vec3::new(start.x, slope(SHOOTER_Z) + 0.1, start.z),
                "{motion:?}"
            );
        }
    }

    /// A collision face across the flight stops every motion at the face, in the frame whose segment reaches it (not
    /// a frame earlier), and reports no target.
    #[test]
    fn fxr_094_q_2666_a_wall_face_stops_the_shot_in_the_frame_that_reaches_it() {
        for motion in MOTIONS {
            let flight = fly(motion, slope, true, None);
            let end = stopped_without_target(&flight);
            assert!((end.z - WALL_Z).abs() < 1e-3, "{motion:?}: {flight:?}");
            assert!(flight.above > 1.0, "{motion:?}: {flight:?}");
            let before = flight.path[flight.path.len() - 2];
            assert!(
                WALL_Z - before.z <= SPEED * DT + 1e-3,
                "{motion:?} stopped {} m short of the wall: {flight:?}",
                WALL_Z - before.z
            );
        }
    }

    /// Q-2701: level ground to z 40, then a slope rising 0.5 m a metre (to 20 m high).
    fn rise(z: f32) -> f32 {
        ((z - 40.0) * 0.5).clamp(0.0, 20.0)
    }

    /// Q-2701: the height of a level shot's line over [`rise`], from a shooter standing 0.25 m above the level ground.
    const LINE_Y: f32 = 1.75;
    /// Where that line enters the slope: [`rise`] reaches [`LINE_Y`] here.
    const ENTRY: f32 = 43.5;

    /// A monster on [`rise`] whose box (1 m deep, reaching 1 m under its feet into the ground, as a box's uphill part
    /// is under a slope) starts at `front` along the flight.
    fn monster_on_the_slope(front: f32) -> EffectEntity {
        let z = front + 0.5;
        EffectEntity {
            bounds: Bounds {
                min: [-0.5, -1.0, -0.5],
                max: [0.5, 2.0, 0.5],
            },
            ..character(2, EntityKind::Monster, Vec3::new(X, rise(z), z))
        }
    }

    /// A level shot of the local player along +z at [`LINE_Y`] over [`rise`], at `rate` frames a second, with the
    /// monster's box starting at `front`.
    fn level_shot(rate: f32, front: f32) -> Flight {
        fly_shot(Shot {
            motion: Motion::Straight,
            height: rise,
            wall: false,
            shooter_y: LINE_Y - JOINT,
            dt: 1.0 / rate,
            destination: Destination::Point(Vec3::new(X, LINE_Y, 120.0)),
            monster: monster_on_the_slope(front),
        })
    }

    const RATES: [f32; 3] = [10.0, 30.0, 144.0];

    /// T-FXR-10 (FXR-094, Q-2701): the shot's line enters the slope at z 43.5 and a monster's box 0.35 m farther on.
    /// At 10 and 30 frames a second one frame's segment meets both; at 144 the segment that enters the slope reaches
    /// no box, not even by its `npc_lead` part. At every rate the ground is the nearer contact: the arrow stops on the
    /// slope, 0.1 m above the terrain at the start of the frame that enters it, and hits nobody.
    #[test]
    fn t_fxr_10_q_2701_a_shot_into_a_slope_before_a_monster_lands_on_the_slope_at_every_rate() {
        for rate in RATES {
            let flight = level_shot(rate, ENTRY + 0.35);
            let end = stopped_without_target(&flight);
            assert!(
                end.z <= ENTRY && ENTRY - end.z < SPEED / rate,
                "{rate}: {flight:?}"
            );
            assert!((flight.above - 0.1).abs() < 1e-4, "{rate}: {flight:?}");
        }
    }

    /// T-FXR-10 (FXR-094, Q-2701): with the monster's box 0.35 m before the slope's entry, the same shots hit the
    /// monster at its box's front at every rate.
    #[test]
    fn t_fxr_10_q_2701_a_monster_before_the_slope_is_hit_at_every_rate() {
        for rate in RATES {
            let flight = level_shot(rate, ENTRY - 0.35);
            assert_eq!(flight.life, InstanceLife::Dying, "{rate}: {flight:?}");
            assert_eq!(flight.reports.len(), 1, "{rate}: {flight:?}");
            let report = flight.reports[0];
            assert_eq!(report.target, Some(2), "{rate}: {flight:?}");
            assert!(
                report.point.abs_diff_eq(Vec3::new(X, LINE_Y, ENTRY - 0.35), 1e-3),
                "{rate}: {flight:?}"
            );
        }
    }

    /// One probe of a `straight` shot of the local player from `start` to `end` in a scene of the terrain of `height`,
    /// with or without the wall, and `monster`.
    fn probe_once(
        height: fn(f32) -> f32,
        wall: bool,
        monster: EffectEntity,
        start: Vec3,
        end: Vec3,
    ) -> Probe {
        let shooter = character(1, EntityKind::Player, Vec3::new(X, height(SHOOTER_Z), SHOOTER_Z));
        let request = EffectRequest {
            effect_id: 1,
            source: Some(EntityJoint { entity: 1, joint: 1 }),
            destination: Destination::Point(end),
            motion: Motion::Straight,
            tag: None,
        };
        in_scene(height, wall, vec![shooter, monster], |scene| {
            ProjectileSettings::default().probe(&request, ShotAim::default(), scene, start, end)
        })
    }

    /// FXR-094 step 3 (Q-2701): the way to a hit in the `npc_lead` part is tested too. A frame segment from z 42 to
    /// 43.4 ends short of the slope's entry (43.5), its lead part (to 43.68) goes into it: a monster's box starting at
    /// 43.6, in the lead part past the entry, is not hit, and the frame goes on without a stop; the next frame stops
    /// on the ground. A box starting at 43.45, in the lead part before the entry, is hit.
    #[test]
    fn fxr_094_q_2701_ground_in_the_lead_part_before_a_monster_gives_no_hit() {
        let at = |z| Vec3::new(X, LINE_Y, z);
        let (start, end, next) = (at(42.0), at(43.4), at(44.8));
        let behind = monster_on_the_slope(43.6);
        assert_eq!(probe_once(rise, false, behind, start, end), Probe::Continue);
        match probe_once(rise, false, behind, end, next) {
            Probe::Hit { target: None, point } => {
                assert!(
                    point.abs_diff_eq(Vec3::new(X, rise(43.4) + 0.1, 43.4), 1e-4),
                    "{point}"
                );
            }
            other => panic!("{other:?}"),
        }
        match probe_once(rise, false, monster_on_the_slope(43.45), start, end) {
            Probe::Hit {
                target: Some(2),
                point,
            } => assert!(point.abs_diff_eq(at(43.45), 1e-4), "{point}"),
            other => panic!("{other:?}"),
        }
    }

    /// Q-2701: level ground with a crest 3 m high at z 44, its sides reaching the level ground 4 m either side.
    fn crest(z: f32) -> f32 {
        (3.0 * (1.0 - (z - 44.0).abs() / 4.0)).max(0.0)
    }

    /// FXR-094 step 5 (Q-2701): a frame segment from z 41 to 47.5 at [`LINE_Y`] goes through [`crest`] and ends above
    /// the ground again, so the frame's terrain test (TER-037, by the segment's ends) misses the crest. The way to a
    /// monster's box starting at 44.5, inside the crest, goes into it: the ground is the nearer contact, and the shot
    /// stops on it, 0.1 m above the terrain at the segment's start, without a target.
    #[test]
    fn fxr_094_q_2701_a_crest_before_a_monster_within_one_segment_stops_the_shot() {
        let at = |z| Vec3::new(X, LINE_Y, z);
        let z = 45.0;
        let monster = EffectEntity {
            bounds: Bounds {
                min: [-0.5, -1.0, -0.5],
                max: [0.5, 2.0, 0.5],
            },
            ..character(2, EntityKind::Monster, Vec3::new(X, crest(z), z))
        };
        match probe_once(crest, false, monster, at(41.0), at(47.5)) {
            Probe::Hit { target: None, point } => assert!(
                point.abs_diff_eq(Vec3::new(X, crest(41.0) + 0.1, 41.0), 1e-4),
                "{point}"
            ),
            other => panic!("{other:?}"),
        }
    }

    /// FXR-094 step 4 (Q-2701): a collision face at z 30 before a monster's box starting at 30.3, both within one frame
    /// segment from 28.5 to 30.5, stops the shot at the face without a target; a box starting at 29.7, before the face,
    /// is hit.
    #[test]
    fn fxr_094_q_2701_a_face_before_a_monster_in_the_same_segment_stops_the_shot() {
        let y = 9.0;
        let at = |z| Vec3::new(X, y, z);
        let monster = |front: f32| {
            character(
                2,
                EntityKind::Monster,
                Vec3::new(X, slope(front + 0.5), front + 0.5),
            )
        };
        match probe_once(slope, true, monster(WALL_Z + 0.3), at(28.5), at(30.5)) {
            Probe::Hit { target: None, point } => assert!(point.abs_diff_eq(at(WALL_Z), 1e-3), "{point}"),
            other => panic!("{other:?}"),
        }
        match probe_once(slope, true, monster(WALL_Z - 0.3), at(28.5), at(30.5)) {
            Probe::Hit {
                target: Some(2),
                point,
            } => assert!(point.abs_diff_eq(at(WALL_Z - 0.3), 1e-4), "{point}"),
            other => panic!("{other:?}"),
        }
    }
}
