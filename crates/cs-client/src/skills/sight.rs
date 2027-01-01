//! SKC-043's line of sight, by ZON-049 (Q-2646), as a test that also tells what it found: the line it tested and,
//! when blocked, what the line met. The skill checks ([`super::checks`]) and the developer sight check
//! (`--sight-check`) both run it, so the two give the same answer for the same line and zone.
//!
//! The line runs from `from` (the caster's mid-height) toward `to` (the target's mid-height, or a ground cast's aim
//! point), stopping `short` metres before it (`skills.sight_short`, 0.2 m). Only collision blocks it
//! ([`MovementWorld::line_of_sight`]):
//! 1. the faces of the zone's collision mesh along it, `no_camera` cells included, with a front test;
//! 2. if none is hit, and objects are not left out (`skills.sight_ignore_zones`), the part collision of the shown
//!    placed objects with `part_collision` whose bounding sphere holds `from` (ZON-045's fallback).
//!
//! Never an object without collision, never a drawn triangle, and never anything that depends on the camera. The
//! terrain and the characters are not tested.

use cs_world::{
    collision::SightSource,
    movement::{MovementWorld, Vec3},
};

use crate::world::pick::PickScene;

/// A tested line of sight and what blocked it, if anything.
#[derive(Debug, Clone)]
pub(crate) struct SightTest {
    /// Where the line starts.
    pub from: Vec3,
    /// The point it was aimed at.
    pub to: Vec3,
    /// Its tested length: the distance to `to` less the shortening.
    pub length: f32,
    /// Whether the placed objects were tested (not in a `skills.sight_ignore_zones` zone).
    pub objects: bool,
    /// What it met; `None` when the way is free.
    pub hit: Option<SightHit>,
}

/// What blocked a line of sight.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SightHit {
    pub point: Vec3,
    pub distance: f32,
    pub normal: Vec3,
    /// A zone collision face or a placed object's part collision; `None` where the world cannot tell.
    pub source: Option<SightSource>,
}

impl SightTest {
    pub(crate) fn blocked(&self) -> bool {
        self.hit.is_some()
    }

    /// The test in one line, with what blocked it described by `scene` (a placed object's shape resource,
    /// placement and flags) where the scene can tell.
    pub(crate) fn describe(&self, scene: &dyn PickScene) -> String {
        let line = format!(
            "from {:.2?} to {:.2?} (tested {:.2} m of {:.2} m{})",
            self.from.to_array(),
            self.to.to_array(),
            self.length,
            self.from.distance(self.to),
            if self.objects {
                ""
            } else {
                ", objects left out in this zone"
            }
        );
        let Some(hit) = &self.hit else {
            return format!("free: {line}");
        };
        let source = match hit.source {
            Some(SightSource::ZoneFace { index, flags }) => {
                let around = scene.objects_around(hit.point);
                format!(
                    "zone collision face #{index} (flags {flags:#04x}{}{}); placed objects around the point: {}",
                    if flags & cs_world::collision::Face::WALL != 0 {
                        " wall"
                    } else {
                        ""
                    },
                    if flags & cs_world::collision::Face::ARRIVAL != 0 {
                        " arrival"
                    } else {
                        ""
                    },
                    if around.is_empty() {
                        "none".to_owned()
                    } else {
                        around.join("; ")
                    }
                )
            }
            Some(SightSource::Object { object, triangle }) => format!(
                "part collision triangle #{triangle} of {}",
                scene
                    .describe_object(object)
                    .unwrap_or_else(|| format!("placed object #{object}"))
            ),
            None => "a collision face the world cannot name".to_owned(),
        };
        format!(
            "blocked: {line}: {source} at {:.2?}, {:.2} m, normal {:.2?}",
            hit.point.to_array(),
            hit.distance,
            hit.normal.to_array()
        )
    }
}

/// SKC-043's test of the line from `from` toward `to`, `short` metres short of it, against `geometry`'s collision,
/// with the placed objects' part collision unless `objects` is false; `None` when the line is no longer than
/// `short` (nothing to test: the way is free).
pub(crate) fn test_sight(
    from: Vec3,
    to: Vec3,
    short: f32,
    objects: bool,
    geometry: &dyn MovementWorld,
) -> Option<SightTest> {
    let delta = to - from;
    let length = delta.length() - short;
    let direction = delta.try_normalize().filter(|_| length > 0.0)?;
    let hit = geometry
        .line_of_sight(from, from + direction * length, objects)
        .map(|(hit, source)| SightHit {
            point: hit.point,
            distance: hit.point.distance(from),
            normal: hit.normal,
            source,
        });
    Some(SightTest {
        from,
        to,
        length,
        objects,
        hit,
    })
}

#[cfg(test)]
mod tests {
    use cs_world::{collision::Hit, movement::Vec2};

    use super::*;
    use crate::world::pick::{EventObject, EventObjectHit, PickHits};

    /// A world with a wall face across the line at x = `wall` (the zone's face #7), and a part-collision post at
    /// x = `post` (placed object #3) that counts only when objects are tested and the line starts within 2 m of it.
    struct Zone {
        wall: Option<f32>,
        post: Option<f32>,
    }

    impl Zone {
        fn hit(from: Vec3, direction: Vec3, at: f32, source: SightSource) -> (Hit, Option<SightSource>) {
            let t = (at - from.x) / direction.x;
            (
                Hit {
                    t: f64::from(t),
                    point: from + direction * t,
                    normal: Vec3::NEG_X,
                },
                Some(source),
            )
        }
    }

    impl MovementWorld for Zone {
        fn inside(&self, _: Vec2) -> bool {
            true
        }
        fn terrain_height(&self, _: Vec2) -> Option<f32> {
            Some(0.0)
        }
        fn terrain_allows(&self, _: Vec2, _: Vec2) -> bool {
            true
        }
        fn surface(&self, _: Vec2, _: f32) -> Option<Hit> {
            None
        }
        fn probe(&self, _: Vec3, _: Vec3, _: f32, _: Option<f32>) -> Option<Hit> {
            panic!("the sight test uses the line of sight, not the movement probe")
        }
        fn line_of_sight(&self, from: Vec3, to: Vec3, objects: bool) -> Option<(Hit, Option<SightSource>)> {
            let direction = (to - from).normalize();
            let on_line = |at: f32| at > from.x && at < to.x;
            if let Some(wall) = self.wall.filter(|&at| on_line(at)) {
                return Some(Self::hit(
                    from,
                    direction,
                    wall,
                    SightSource::ZoneFace {
                        index: 7,
                        flags: cs_world::collision::Face::WALL,
                    },
                ));
            }
            let post = self
                .post
                .filter(|&at| objects && on_line(at) && (at - from.x).abs() <= 2.0)?;
            Some(Self::hit(
                from,
                direction,
                post,
                SightSource::Object {
                    object: 3,
                    triangle: 1,
                },
            ))
        }
    }

    /// A scene whose drawn bush (placed object #9, no collision) lies on every line, as the object pick would find
    /// it, and that names placed objects.
    struct Drawn;

    impl PickScene for Drawn {
        fn character(
            &mut self,
            _: &cs_world::entities::Entity,
            _: cs_world::collision::Ray,
            _: bool,
        ) -> Option<PickHits> {
            None
        }
        fn object(&self, ray: cs_world::collision::Ray, _: Option<u32>, _: bool) -> Option<EventObjectHit> {
            Some(EventObjectHit {
                point: ray.origin + ray.direction,
                object: EventObject {
                    id: 0,
                    kind: 0,
                    nation: 0,
                    position: ray.origin + ray.direction,
                    size: Vec3::ONE,
                    radius: 1.0,
                },
            })
        }
        fn describe_object(&self, index: usize) -> Option<String> {
            Some(format!("placed object #{index} shape \"meshes/post.glb\""))
        }
        fn objects_around(&self, _: Vec3) -> Vec<String> {
            vec!["placed object #5 shape \"meshes/gate.glb\"".into()]
        }
    }

    const FROM: Vec3 = Vec3::new(0.0, 1.0, 0.0);
    const TO: Vec3 = Vec3::new(10.0, 1.0, 0.0);

    /// SKC-043, ZON-049 (Q-2646): a wall face between blocks the shot, in a zone that leaves objects out too; the
    /// test names the face, its flags, the point, the distance and the placed objects around it.
    #[test]
    fn skc_043_q2646_a_wall_between_blocks_also_where_objects_are_left_out() {
        let zone = Zone {
            wall: Some(4.0),
            post: None,
        };
        for objects in [true, false] {
            let test = test_sight(FROM, TO, 0.2, objects, &zone).unwrap();
            assert!((test.length - 9.8).abs() < 1e-5, "{}", test.length);
            assert!(
                matches!(
                    test.hit,
                    Some(SightHit {
                        point,
                        distance,
                        source: Some(SightSource::ZoneFace { index: 7, flags }),
                        ..
                    }) if point == Vec3::new(4.0, 1.0, 0.0)
                        && distance == 4.0
                        && flags == cs_world::collision::Face::WALL
                ),
                "{:?}",
                test.hit
            );
        }
        assert_eq!(
            test_sight(FROM, TO, 0.2, true, &zone).unwrap().describe(&Drawn),
            "blocked: from [0.00, 1.00, 0.00] to [10.00, 1.00, 0.00] (tested 9.80 m of 10.00 m): zone collision face #7 \
             (flags 0x01 wall); placed objects around the point: placed object #5 shape \"meshes/gate.glb\" at [4.00, \
             1.00, 0.00], 4.00 m, normal [-1.00, 0.00, 0.00]"
        );
        // A face within the shortening leaves the way free.
        let short = Zone {
            wall: Some(9.9),
            post: None,
        };
        assert!(!test_sight(FROM, TO, 0.2, true, &short).unwrap().blocked());
    }

    /// SKC-043, ZON-049 (Q-2646): with no collision on the line the shot is free, whatever is drawn on it (the
    /// scene's bush is never asked); a part-collision object beside the caster blocks only where objects are
    /// tested, and the test names it.
    #[test]
    fn skc_043_q2646_a_drawn_object_never_blocks_and_part_collision_counts_only_with_objects() {
        let open = Zone {
            wall: None,
            post: None,
        };
        let free = test_sight(FROM, TO, 0.2, true, &open).unwrap();
        assert!(!free.blocked());
        assert_eq!(
            free.describe(&Drawn),
            "free: from [0.00, 1.00, 0.00] to [10.00, 1.00, 0.00] (tested 9.80 m of 10.00 m)"
        );
        let beside = Zone {
            wall: None,
            post: Some(1.5),
        };
        let test = test_sight(FROM, TO, 0.2, true, &beside).unwrap();
        assert!(
            matches!(
                test.hit,
                Some(SightHit { distance, source: Some(SightSource::Object { object: 3, triangle: 1 }), .. })
                    if distance == 1.5
            ),
            "{:?}",
            test.hit
        );
        assert!(
            test.describe(&Drawn)
                .contains("part collision triangle #1 of placed object #3 shape \"meshes/post.glb\" at"),
            "{}",
            test.describe(&Drawn)
        );
        let left_out = test_sight(FROM, TO, 0.2, false, &beside).unwrap();
        assert!(!left_out.blocked());
        assert!(
            left_out
                .describe(&Drawn)
                .ends_with(", objects left out in this zone)")
        );
        // A line no longer than the shortening is not tested.
        assert!(test_sight(FROM, FROM + Vec3::X * 0.1, 0.2, true, &beside).is_none());
    }
}
