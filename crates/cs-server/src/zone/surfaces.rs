//! ZON-105 (Q-2655, Q-2672, Q-2678): walkable NPCs on the server. A spawn naming a `[[surface]]` of its zone's server
//! file puts that surface's triangles, placed by each living copy's position, heading and scale, into the movement
//! check (ZON-102) as ground and as faces that block, for as long as the copy is present. A copy whose look leans when
//! open (ENT-084) is upright while its `open` bit is not set and leaned once the bit has been set for the lean's time;
//! for that time after either change, a height between the two poses' ground is accepted within a level circle around
//! its feet, and its faces do not block.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use cs_formats::table::Value;
use cs_formats::zone_server::ZoneServer;
use cs_pack_core::{AssetId, AssetKind, Role};
use cs_profile::{compiled_table_id, engine::looks::LOOKS};
use glam::{Mat3, Vec2, Vec3};

use super::Zone;
use crate::content::ContentBundle;
use cs_proto::EntityId;

pub(crate) type Triangle = [Vec3; 3];

/// ENT-084: a look's lean when open, in degrees, and its speed in degrees per second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Lean {
    pub(crate) degrees: f32,
    pub(crate) speed: f32,
}

impl Lean {
    /// The lean's time: |`open_lean`| ÷ `lean_speed`, in ticks (rounded up).
    fn ticks(self, hz: u16) -> u64 {
        let seconds = f64::from(self.degrees.abs()) / f64::from(self.speed.max(1.0));
        (seconds * f64::from(hz.max(1))).ceil() as u64
    }
}

/// What a spawn's copies stand on: its surface's triangles in the model's own space, its template's scale and its
/// look's lean (none: it never leans).
#[derive(Debug)]
pub(crate) struct SpawnSurface {
    triangles: Arc<[Triangle]>,
    scale: f32,
    lean: Option<Lean>,
}

/// The surfaces of one zone's spawns, by spawn index in its server file, read when the zone is loaded.
#[derive(Debug, Default)]
pub(crate) struct Surfaces {
    by_spawn: BTreeMap<usize, SpawnSurface>,
}

impl Surfaces {
    /// Reads the server file's surfaces for the spawns that name one, with their templates' scale and, from the looks
    /// table, their looks' lean. A missing looks table or row means no lean, and is logged.
    pub(crate) fn load(content: &ContentBundle, server: &ZoneServer) -> Self {
        let shapes: BTreeMap<&str, Arc<[Triangle]>> = server
            .surfaces
            .iter()
            .map(|surface| {
                let triangles = surface
                    .triangles
                    .iter()
                    .map(|t| {
                        [
                            Vec3::new(t[0], t[1], t[2]),
                            Vec3::new(t[3], t[4], t[5]),
                            Vec3::new(t[6], t[7], t[8]),
                        ]
                    })
                    .collect();
                (surface.name.as_str(), triangles)
            })
            .collect();
        let templates = content.server_data.templates();
        let mut looks = BTreeSet::new();
        let mut rows = Vec::new();
        for (index, spawn) in server.spawns.iter().enumerate() {
            let Some(triangles) = spawn.surface.as_deref().and_then(|name| shapes.get(name)) else {
                continue;
            };
            let template = templates.and_then(|templates| templates.get(spawn.template));
            let scale = template.as_ref().map_or(1.0, |template| template.scale);
            let look = template.and_then(|template| template.look);
            looks.extend(look);
            rows.push((index, Arc::clone(triangles), scale, look));
        }
        let leans = leans(content, &looks);
        Self {
            by_spawn: rows
                .into_iter()
                .map(|(index, triangles, scale, look)| {
                    let lean = look.and_then(|look| leans.get(&look).copied());
                    (
                        index,
                        SpawnSurface {
                            triangles,
                            scale,
                            lean,
                        },
                    )
                })
                .collect(),
        }
    }

    pub(crate) fn spawn(&self, index: usize) -> Option<&SpawnSurface> {
        self.by_spawn.get(&index)
    }
}

/// ZON-105 (Q-2678): the one place the server reads the looks table: `open_lean` and `lean_speed` of `looks`, the
/// looks of templates whose spawns name a surface. A look that does not lean (`open_lean` 0) is left out; a missing
/// table or row is logged and means no lean.
fn leans(content: &ContentBundle, looks: &BTreeSet<u32>) -> BTreeMap<u32, Lean> {
    if looks.is_empty() {
        return BTreeMap::new();
    }
    let id = compiled_table_id(LOOKS);
    let table = id
        .parse::<AssetId>()
        .map_err(|error| error.to_string())
        .and_then(|id| {
            content
                .resolver
                .get(&id)
                .filter(|asset| asset.entry().kind == AssetKind::Table && asset.entry().role != Role::Server)
                .ok_or_else(|| format!("missing client table {id}"))?;
            content.resolver.read(&id).map_err(|error| error.to_string())
        })
        .and_then(|bytes| {
            content
                .profile
                .tables()
                .open(LOOKS, &bytes)
                .map_err(|error| error.to_string())
        });
    let table = match table {
        Ok(table) => table,
        Err(error) => {
            tracing::warn!(%error, "ZON-105: no looks table; walkable surfaces do not lean");
            return BTreeMap::new();
        }
    };
    let number = |value: Option<Value<'_>>, default: f32| match value {
        Some(Value::F32(value)) => value,
        Some(Value::F64(value)) => value as f32,
        _ => default,
    };
    let mut leans = BTreeMap::new();
    for &look in looks {
        let Some(row) = table.get(look) else {
            tracing::warn!(
                look,
                "ZON-105: a walkable surface's look has no looks row; it does not lean"
            );
            continue;
        };
        let lean = Lean {
            degrees: number(row.get("open_lean"), 0.0),
            speed: number(row.get("lean_speed"), 45.0),
        };
        if lean.degrees != 0.0 && lean.degrees.is_finite() && lean.speed.is_finite() {
            leans.insert(look, lean);
        }
    }
    leans
}

/// ENT-084: a model point leaned by `degrees` about the feet (a positive lean tips it forward), then scaled, turned by
/// the heading and moved to the position.
fn place(point: Vec3, degrees: f32, scale: f32, heading: f32, position: Vec3) -> Vec3 {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let leaned = Vec3::new(
        point.x,
        point.y * cos - point.z * sin,
        point.y * sin + point.z * cos,
    );
    position + Mat3::from_rotation_y(heading) * (leaned * scale)
}

/// One living copy's surface in the zone.
#[derive(Debug)]
pub(crate) struct SurfaceCopy {
    at: ([f32; 3], f32),
    upright: Vec<Triangle>,
    /// Empty when the copy never leans.
    leaned: Vec<Triangle>,
    centre: Vec2,
    radius: f32,
    lean_ticks: u64,
    open: bool,
    /// The tick of the `open` bit's last change, or of the copy's appearance when it appeared open.
    changed: Option<u64>,
}

impl SurfaceCopy {
    fn new(surface: &SpawnSurface, position: [f32; 3], heading: f32, open: bool, tick: u64, hz: u16) -> Self {
        let origin = Vec3::from_array(position);
        let pose = |degrees: f32| -> Vec<Triangle> {
            surface
                .triangles
                .iter()
                .map(|triangle| triangle.map(|point| place(point, degrees, surface.scale, heading, origin)))
                .collect()
        };
        let upright = pose(0.0);
        let leaned = surface.lean.map_or_else(Vec::new, |lean| pose(lean.degrees));
        // The circle around the feet as wide as the farthest placed vertex, in either pose (Q-2678).
        let radius = upright
            .iter()
            .chain(&leaned)
            .flatten()
            .map(|point| Vec2::new(point.x - origin.x, point.z - origin.z).length())
            .fold(0.0, f32::max);
        // A copy that appears open starts upright and leans (ENT-084).
        let leans = surface.lean.is_some();
        Self {
            at: (position, heading),
            upright,
            leaned,
            centre: Vec2::new(origin.x, origin.z),
            radius,
            lean_ticks: surface.lean.map_or(0, |lean| lean.ticks(hz)),
            open,
            changed: (open && leans).then_some(tick),
        }
    }

    /// The copy's pose at `tick`.
    pub(crate) fn pose(&self, tick: u64) -> Pose<'_> {
        if self.leaned.is_empty() {
            return Pose::Solid(&self.upright);
        }
        if self
            .changed
            .is_some_and(|changed| tick < changed.saturating_add(self.lean_ticks))
        {
            return Pose::Leaning {
                upright: &self.upright,
                leaned: &self.leaned,
                centre: self.centre,
                radius: self.radius,
            };
        }
        Pose::Solid(if self.open { &self.leaned } else { &self.upright })
    }
}

/// A present copy's surface in the movement check.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Pose<'a> {
    /// Ground to stand on, and faces that block.
    Solid(&'a [Triangle]),
    /// While the lean moves: a height between the poses' ground is accepted within the circle; no face blocks.
    Leaning {
        upright: &'a [Triangle],
        leaned: &'a [Triangle],
        centre: Vec2,
        radius: f32,
    },
}

/// The zone's walkable copies: the NPCs whose spawn names a surface, and the surfaces of those that live.
#[derive(Debug, Default)]
pub(crate) struct SurfaceCopies {
    npcs: BTreeSet<EntityId>,
    copies: BTreeMap<EntityId, SurfaceCopy>,
}

impl SurfaceCopies {
    pub(crate) fn poses(&self, tick: u64) -> Vec<Pose<'_>> {
        self.copies.values().map(|copy| copy.pose(tick)).collect()
    }
}

impl Zone {
    /// ZON-105: notes an NPC whose spawn names a surface, so that its copy counts in the movement check while it
    /// lives.
    pub(super) fn note_surface_npc(&mut self, id: EntityId, spawn_index: Option<usize>) {
        if spawn_index.is_some_and(|index| self.map.surfaces.spawn(index).is_some()) {
            self.surface_copies.npcs.insert(id);
            self.sync_surface(id);
        }
    }

    /// ZON-105: brings the walkable copies up to date each tick: a copy is placed where its NPC stands while it lives
    /// and is gone when it dies or leaves; an `open` bit change starts the lean's time.
    pub(super) fn tick_surfaces(&mut self) {
        if self.surface_copies.npcs.is_empty() {
            return;
        }
        let ids: Vec<EntityId> = self.surface_copies.npcs.iter().copied().collect();
        for id in ids {
            self.sync_surface(id);
        }
    }

    fn sync_surface(&mut self, id: EntityId) {
        let Some(npc) = self.npcs.entities.get(&id) else {
            self.surface_copies.npcs.remove(&id);
            self.surface_copies.copies.remove(&id);
            return;
        };
        let surface = npc.spawn_index.and_then(|index| self.map.surfaces.spawn(index));
        let (Some(surface), true) = (surface, npc.alive()) else {
            self.surface_copies.copies.remove(&id);
            return;
        };
        let at = (npc.position, npc.heading);
        let open = npc.open;
        match self.surface_copies.copies.get_mut(&id) {
            Some(copy) if copy.at == at => {
                if copy.open != open {
                    copy.open = open;
                    copy.changed = Some(self.tick);
                }
            }
            _ => {
                let copy = SurfaceCopy::new(surface, npc.position, npc.heading, open, self.tick, self.hz);
                self.surface_copies.copies.insert(id, copy);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slab() -> SpawnSurface {
        // An upright slab 4 m wide and 10 m tall in the plane z = 0, facing −z: leaned 90° it is a deck facing up.
        SpawnSurface {
            triangles: Arc::from(vec![
                [
                    Vec3::new(-2.0, 0.0, 0.0),
                    Vec3::new(2.0, 10.0, 0.0),
                    Vec3::new(2.0, 0.0, 0.0),
                ],
                [
                    Vec3::new(-2.0, 0.0, 0.0),
                    Vec3::new(-2.0, 10.0, 0.0),
                    Vec3::new(2.0, 10.0, 0.0),
                ],
            ]),
            scale: 1.0,
            lean: Some(Lean {
                degrees: 90.0,
                speed: 45.0,
            }),
        }
    }

    /// ENT-084: a point is leaned about the feet before scale and heading: at 90° the top of an upright slab lies
    /// ahead along the heading, at the feet's height.
    #[test]
    fn ent_084_zon_105_a_lean_tips_the_model_forward_about_its_feet() {
        let top = place(Vec3::new(0.0, 10.0, 0.0), 90.0, 1.0, 0.0, Vec3::ZERO);
        assert!(top.abs_diff_eq(Vec3::new(0.0, 0.0, 10.0), 1e-4), "{top}");
        // Heading π/2 faces +x; scale 2 doubles the reach; the position moves it.
        let turned = place(
            Vec3::new(0.0, 10.0, 0.0),
            90.0,
            2.0,
            std::f32::consts::FRAC_PI_2,
            Vec3::new(1.0, 3.0, 1.0),
        );
        assert!(turned.abs_diff_eq(Vec3::new(21.0, 3.0, 1.0), 1e-3), "{turned}");
        // Upright: unchanged but for scale, heading and position.
        let upright = place(Vec3::new(0.0, 10.0, 0.0), 0.0, 1.0, 0.0, Vec3::ZERO);
        assert!(upright.abs_diff_eq(Vec3::new(0.0, 10.0, 0.0), 1e-6));
    }

    /// ZON-105 (Q-2678): upright while not open; leaning for the lean's time after the bit is set, then leaned; upright at
    /// once when it clears, with the same window on the way back; a look that does not lean is always solid.
    #[test]
    fn zon_105_the_pose_follows_the_open_bit_and_the_lean_time() {
        let hz = 10;
        let mut copy = SurfaceCopy::new(&slab(), [0.0; 3], 0.0, false, 0, hz);
        // 90° at 45°/s: 2 s, 20 ticks.
        assert_eq!(copy.lean_ticks, 20);
        assert!(matches!(copy.pose(5), Pose::Solid(faces) if std::ptr::eq(faces, copy.upright.as_slice())));
        copy.open = true;
        copy.changed = Some(10);
        assert!(matches!(copy.pose(10), Pose::Leaning { .. }));
        assert!(matches!(copy.pose(29), Pose::Leaning { .. }));
        assert!(matches!(copy.pose(30), Pose::Solid(faces) if std::ptr::eq(faces, copy.leaned.as_slice())));
        copy.open = false;
        copy.changed = Some(40);
        assert!(matches!(copy.pose(45), Pose::Leaning { .. }));
        assert!(matches!(copy.pose(60), Pose::Solid(faces) if std::ptr::eq(faces, copy.upright.as_slice())));
        // The circle reaches the farthest placed vertex of either pose: the deck's far corner.
        assert!((copy.radius - 104.0f32.sqrt()).abs() < 1e-4, "{}", copy.radius);
        // A copy that appears open starts its lean then.
        let appeared = SurfaceCopy::new(&slab(), [0.0; 3], 0.0, true, 7, hz);
        assert!(matches!(appeared.pose(7), Pose::Leaning { .. }));
        assert!(
            matches!(appeared.pose(27), Pose::Solid(faces) if std::ptr::eq(faces, appeared.leaned.as_slice()))
        );
        let still = SurfaceCopy::new(&SpawnSurface { lean: None, ..slab() }, [0.0; 3], 0.0, true, 0, hz);
        assert!(matches!(still.pose(0), Pose::Solid(_)));
    }
}
