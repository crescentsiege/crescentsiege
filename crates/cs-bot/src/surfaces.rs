//! Walkable NPCs (ZON-105) as a bot walks on them: a spawn of the zone server file that names a `[[surface]]` puts
//! that surface's triangles, placed by each living copy's position, heading and its template's scale, into the
//! server's movement check as ground and as faces that block. A copy whose look leans when open (ENT-084) is upright
//! while its `open` bit is clear and leaned once the bit has been set for the lean's time; for that time after either
//! change the server accepts a height between the two poses within a circle around its feet, and its faces do not
//! block.
//!
//! The bot sees copies as entities (`EntitySpawn` with the `open` state bit), not as spawn rows, so a
//! [`SurfaceBook`] keys each zone's surfaces by NPC template: the first spawn row of a template that names a surface
//! gives that template's surface. [`Copies`] follows the copies a bot has in view on its own clock and hands their
//! [`Pose`]s to [`crate::ground::Ground::step_among`], which tests a step as the server does with them.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use cs_proto::EntityId;
use glam::{Mat3, Vec2, Vec3};

pub type Triangle = [Vec3; 3];

/// ENT-084: a look's lean when open, in degrees, and its speed in degrees per second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lean {
    pub degrees: f32,
    pub speed: f32,
}

impl Lean {
    /// The lean's time: |`open_lean`| ÷ `lean_speed`.
    pub fn time(self) -> Duration {
        Duration::try_from_secs_f32(self.degrees.abs() / self.speed.max(1.0)).unwrap_or_default()
    }
}

/// What the copies of one template stand on: the surface's triangles in the model's own space, the template's scale
/// and its look's lean (none: it never leans).
#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    pub triangles: Arc<[Triangle]>,
    pub scale: f32,
    pub lean: Option<Lean>,
}

impl Shape {
    /// A shape of the zone server file's nine-number triangles.
    pub fn new(triangles: &[[f32; 9]], scale: f32, lean: Option<Lean>) -> Self {
        Self {
            triangles: triangles
                .iter()
                .map(|t| {
                    [
                        Vec3::new(t[0], t[1], t[2]),
                        Vec3::new(t[3], t[4], t[5]),
                        Vec3::new(t[6], t[7], t[8]),
                    ]
                })
                .collect(),
            scale,
            lean,
        }
    }
}

/// The walkable surfaces of one zone, by NPC template.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SurfaceBook {
    by_template: BTreeMap<u32, Arc<Shape>>,
    /// The surface name each template's shape came from, for [`Self::add_named`]'s refusal.
    names: BTreeMap<u32, String>,
}

impl SurfaceBook {
    /// Adds `template`'s shape; a template that has one keeps it.
    pub fn add(&mut self, template: u32, shape: Shape) {
        self.by_template
            .entry(template)
            .or_insert_with(|| Arc::new(shape));
    }

    /// Adds `template`'s shape from the surface `name`. The bot tells copies apart by template only, so a template
    /// whose spawns name two different surfaces is refused, naming both (Q-2699): the load tool then stops.
    pub fn add_named(&mut self, template: u32, name: &str, shape: Shape) -> Result<(), String> {
        match self.by_template.get(&template) {
            Some(known) if **known == shape => Ok(()),
            Some(_) => Err(format!(
                "template {template} stands on two different surfaces, `{}` and `{name}`: the load bots tell walkable \
                 NPCs apart by template only",
                self.names.get(&template).map_or("?", String::as_str)
            )),
            None => {
                self.names.insert(template, name.to_owned());
                self.by_template.insert(template, Arc::new(shape));
                Ok(())
            }
        }
    }

    /// The book of a zone server file: the surface each spawn names, under its template, with the template's scale
    /// and its look's lean from `template` (ZON-105). Refused when a template's spawns name two different surfaces.
    pub fn of(
        server: &cs_formats::zone_server::ZoneServer,
        template: impl Fn(u32) -> (f32, Option<Lean>),
    ) -> Result<Self, String> {
        let mut book = Self::default();
        for spawn in &server.spawns {
            let Some(surface) = spawn
                .surface
                .as_deref()
                .and_then(|name| server.surfaces.iter().find(|surface| surface.name == name))
            else {
                continue;
            };
            let (scale, lean) = template(spawn.template);
            book.add_named(
                spawn.template,
                &surface.name,
                Shape::new(&surface.triangles, scale, lean),
            )?;
        }
        Ok(book)
    }

    pub fn shape(&self, template: u32) -> Option<&Arc<Shape>> {
        self.by_template.get(&template)
    }

    pub fn is_empty(&self) -> bool {
        self.by_template.is_empty()
    }
}

/// ENT-084: a model point leaned by `degrees` about the feet (a positive lean tips it forward), then scaled, turned by
/// the heading and moved to the position, as the server places it.
pub fn place(point: Vec3, degrees: f32, scale: f32, heading: f32, position: Vec3) -> Vec3 {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let leaned = Vec3::new(
        point.x,
        point.y * cos - point.z * sin,
        point.y * sin + point.z * cos,
    );
    position + Mat3::from_rotation_y(heading) * (leaned * scale)
}

/// A present copy's surface in the movement check.
#[derive(Debug, Clone, Copy)]
pub enum Pose<'a> {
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

/// One copy in view, placed.
#[derive(Debug, Clone)]
struct Placed {
    at: ([f32; 3], f32),
    upright: Vec<Triangle>,
    /// Empty when the copy never leans.
    leaned: Vec<Triangle>,
    centre: Vec2,
    radius: f32,
    lean_time: Duration,
    open: bool,
    /// The bot's time of the `open` bit's last change, or of the copy's appearance when it appeared open.
    changed: Option<Duration>,
}

impl Placed {
    fn new(shape: &Shape, position: [f32; 3], heading: f32, open: bool, now: Duration) -> Self {
        let origin = Vec3::from_array(position);
        let pose = |degrees: f32| -> Vec<Triangle> {
            shape
                .triangles
                .iter()
                .map(|triangle| triangle.map(|point| place(point, degrees, shape.scale, heading, origin)))
                .collect()
        };
        let upright = pose(0.0);
        let leaned = shape.lean.map_or_else(Vec::new, |lean| pose(lean.degrees));
        let radius = upright
            .iter()
            .chain(&leaned)
            .flatten()
            .map(|point| Vec2::new(point.x - origin.x, point.z - origin.z).length())
            .fold(0.0, f32::max);
        Self {
            at: (position, heading),
            upright,
            leaned,
            centre: Vec2::new(origin.x, origin.z),
            radius,
            lean_time: shape.lean.map_or(Duration::ZERO, Lean::time),
            open,
            changed: (open && shape.lean.is_some()).then_some(now),
        }
    }

    fn pose(&self, now: Duration) -> Pose<'_> {
        if self.leaned.is_empty() {
            return Pose::Solid(&self.upright);
        }
        if self
            .changed
            .is_some_and(|changed| now < changed.saturating_add(self.lean_time))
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

/// A bot's walkable copies in view: the living NPCs of the zone whose template has a surface, placed where the
/// server last showed them, with their `open` bit.
#[derive(Debug, Default, Clone)]
pub struct Copies {
    book: Option<Arc<SurfaceBook>>,
    /// The template of each NPC in view whose template has a surface.
    templates: BTreeMap<EntityId, u32>,
    copies: BTreeMap<EntityId, Placed>,
    /// The bot's time is behind the server's by up to this much: a lean is taken as done this much later
    /// ([`Self::MARGIN`]).
    margin: Duration,
}

impl Copies {
    /// How much later than the lean's time, on the bot's clock, a leaning copy is taken as solid: the bot hears the
    /// bit change a little after the server's tick set it, and its reports reach the server later again.
    pub const MARGIN: Duration = Duration::from_millis(500);

    /// The copies of a zone with `book`'s surfaces (none: no walkable NPCs there).
    pub fn new(book: Option<Arc<SurfaceBook>>) -> Self {
        Self {
            book: book.filter(|book| !book.is_empty()),
            templates: BTreeMap::new(),
            copies: BTreeMap::new(),
            margin: Self::MARGIN,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.copies.is_empty()
    }

    /// An NPC of `template` is in view at `position`, turned by `heading`, alive or not, open or not.
    pub fn seen(
        &mut self,
        id: EntityId,
        template: u32,
        (position, heading): ([f32; 3], f32),
        alive: bool,
        open: bool,
        now: Duration,
    ) {
        let Some(shape) = self.book.as_ref().and_then(|book| book.shape(template)).cloned() else {
            return;
        };
        self.templates.insert(id, template);
        if !alive {
            self.copies.remove(&id);
            return;
        }
        match self.copies.get_mut(&id) {
            Some(copy) if copy.at == (position, heading) => {
                if copy.open != open {
                    copy.open = open;
                    copy.changed = Some(now);
                }
            }
            Some(copy) => {
                // Moved: placed afresh, keeping the lean's clock.
                let changed = copy.changed;
                let was_open = copy.open;
                let mut placed = Placed::new(&shape, position, heading, open, now);
                placed.changed = if was_open == open { changed } else { Some(now) };
                self.copies.insert(id, placed);
            }
            None => {
                self.copies
                    .insert(id, Placed::new(&shape, position, heading, open, now));
            }
        }
    }

    /// An `EntityMove` of `id`.
    pub fn moved(&mut self, id: EntityId, position: [f32; 3], heading: f32, now: Duration) {
        if let (Some(&template), Some(copy)) = (self.templates.get(&id), self.copies.get(&id)) {
            let open = copy.open;
            self.seen(id, template, (position, heading), true, open, now);
        }
    }

    /// An `EntityState` of `id`: its `dead` and `open` bits.
    pub fn state(
        &mut self,
        id: EntityId,
        dead: bool,
        open: bool,
        at: Option<([f32; 3], f32)>,
        now: Duration,
    ) {
        let Some(&template) = self.templates.get(&id) else {
            return;
        };
        let at = self.copies.get(&id).map(|copy| copy.at).or(at);
        if let Some(at) = at {
            self.seen(id, template, at, !dead, open, now);
        }
    }

    /// `id` is gone from view, or dead.
    pub fn gone(&mut self, id: EntityId) {
        self.templates.remove(&id);
        self.copies.remove(&id);
    }

    /// Every copy's pose at `now` (with [`Self::MARGIN`] added to each lean).
    pub fn poses(&self, now: Duration) -> Vec<Pose<'_>> {
        let now = now.saturating_sub(self.margin);
        self.copies.values().map(|copy| copy.pose(now)).collect()
    }

    /// Whether `point` lies within the level circle around a copy's feet as wide as its farthest placed vertex: a
    /// correction there is a correction on a walkable NPC.
    pub fn near(&self, [x, _, z]: [f32; 3]) -> bool {
        let xz = Vec2::new(x, z);
        self.copies
            .values()
            .any(|copy| copy.centre.distance(xz) <= copy.radius)
    }

    /// Whether `point` stands on a solid copy's faces at `now`: within its circle and within `tolerance` of one of
    /// its faces' heights at that point.
    pub fn on(&self, point: [f32; 3], tolerance: f32, now: Duration) -> bool {
        let xz = Vec2::new(point[0], point[2]);
        self.poses(now).iter().any(|pose| match pose {
            Pose::Solid(faces) => faces
                .iter()
                .filter_map(|face| face_height(face, xz))
                .any(|height| (height - point[1]).abs() <= tolerance),
            Pose::Leaning { centre, radius, .. } => centre.distance(xz) <= *radius,
        })
    }
}

/// The height of `face`'s upward side at `xz`, when a vertical line there crosses it from above (the server's
/// [`cs_world::collision::segment_hit`] from the front).
pub fn face_height(face: &Triangle, xz: Vec2) -> Option<f32> {
    let (low, high) = face
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), point| {
            (low.min(point.y), high.max(point.y))
        });
    let top = Vec3::new(xz.x, high + 1.0, xz.y);
    let bottom = Vec3::new(xz.x, low - 1.0, xz.y);
    cs_world::collision::segment_hit(top, bottom, *face, cs_world::collision::FaceTest::Front, 0.0)
        .map(|hit| hit.point.y)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// An upright slab 4 m wide and 10 m tall in the plane z = 0, facing −z: leaned 90° it is a deck facing up.
    pub(crate) fn slab() -> Shape {
        Shape::new(
            &[
                [-2.0, 0.0, 0.0, 2.0, 10.0, 0.0, 2.0, 0.0, 0.0],
                [-2.0, 0.0, 0.0, -2.0, 10.0, 0.0, 2.0, 10.0, 0.0],
            ],
            1.0,
            Some(Lean {
                degrees: 90.0,
                speed: 45.0,
            }),
        )
    }

    fn book() -> Arc<SurfaceBook> {
        let mut book = SurfaceBook::default();
        book.add(7, slab());
        Arc::new(book)
    }

    /// ENT-084: a point is leaned about the feet before scale and heading, as the server places it.
    #[test]
    fn ent_084_zon_105_a_lean_tips_the_model_forward_about_its_feet() {
        let top = place(Vec3::new(0.0, 10.0, 0.0), 90.0, 1.0, 0.0, Vec3::ZERO);
        assert!(top.abs_diff_eq(Vec3::new(0.0, 0.0, 10.0), 1e-4), "{top}");
        let turned = place(
            Vec3::new(0.0, 10.0, 0.0),
            90.0,
            2.0,
            std::f32::consts::FRAC_PI_2,
            Vec3::new(1.0, 3.0, 1.0),
        );
        assert!(turned.abs_diff_eq(Vec3::new(21.0, 3.0, 1.0), 1e-3), "{turned}");
    }

    /// ZON-105: a copy is upright while its bit is clear, leaning for the lean's time (plus the margin) after the bit
    /// is set, then a deck; it is gone when its NPC dies or leaves view; a template without a surface is no copy.
    #[test]
    fn zon_105_copies_follow_the_open_bit_the_lean_time_and_the_npc() {
        let mut copies = Copies::new(Some(book()));
        let at = ([10.0, 0.0, 10.0], 0.0);
        copies.seen(1, 7, at, true, false, Duration::ZERO);
        copies.seen(2, 8, at, true, true, Duration::ZERO);
        assert_eq!(
            copies.poses(Duration::from_secs(1)).len(),
            1,
            "template 8 has no surface"
        );
        let deck = |copies: &Copies, now| {
            copies
                .poses(now)
                .first()
                .map(|pose| match pose {
                    Pose::Solid(faces) => {
                        Some(faces.iter().all(|face| face.iter().all(|p| p.y.abs() < 1e-3)))
                    }
                    Pose::Leaning { .. } => None,
                })
                .unwrap()
        };
        assert_eq!(deck(&copies, Duration::from_secs(1)), Some(false), "upright");
        // Opened at 2 s: 90° at 45°/s leans for 2 s, taken as done half a second later.
        copies.state(1, false, true, None, Duration::from_secs(2));
        assert_eq!(deck(&copies, Duration::from_secs(4)), None, "leaning");
        assert_eq!(deck(&copies, Duration::from_millis(4_600)), Some(true), "a deck");
        // On the deck: 4 m wide along x, 10 m ahead along +z.
        assert!(copies.on([10.5, 0.0, 15.0], 0.5, Duration::from_secs(5)));
        assert!(!copies.on([10.5, 0.0, 25.0], 0.5, Duration::from_secs(5)));
        assert!(copies.near([10.5, 0.0, 15.0]));
        // Its NPC dies: gone.
        copies.state(1, true, true, None, Duration::from_secs(6));
        assert!(copies.is_empty());
        copies.seen(1, 7, at, true, true, Duration::from_secs(7));
        copies.gone(1);
        assert!(copies.is_empty());
        // Without a book nothing is a copy.
        let mut none = Copies::new(None);
        none.seen(1, 7, at, true, true, Duration::ZERO);
        assert!(none.is_empty());
    }

    /// ZON-105, Q-2699: a zone server file's book has each spawn's surface under its template; two spawns of one
    /// template naming the same surface are one shape, naming two different surfaces are refused with both names.
    #[test]
    fn zon_105_q_2699_a_template_with_two_surfaces_is_refused() {
        let file = |second: &str| {
            format!(
                "format = 1\nstart = {{ position = [0, 1, 2], heading = 0 }}\n\
                 [[spawn]]\ntemplate = 4\nposition = [1, 0, 1]\nsurface = 'deck'\n\
                 [[spawn]]\ntemplate = 4\nposition = [5, 0, 5]\nsurface = '{second}'\n\
                 [[spawn]]\ntemplate = 9\nposition = [9, 0, 9]\n\
                 [[surface]]\nname = 'deck'\ntriangles = [[0, 0, 0, 1, 0, 0, 0, 0, 1]]\n\
                 [[surface]]\nname = 'ramp'\ntriangles = [[0, 0, 0, 1, 1, 0, 0, 0, 1]]\n"
            )
        };
        let read = |text: String| cs_formats::zone_server::ZoneServer::from_slice(text.as_bytes()).unwrap();
        let lean = |template: u32| (if template == 4 { 2.0 } else { 1.0 }, None);
        let book = SurfaceBook::of(&read(file("deck")), lean).unwrap();
        assert_eq!(book.shape(4).unwrap().scale, 2.0);
        assert_eq!(book.shape(4).unwrap().triangles.len(), 1);
        assert!(book.shape(9).is_none(), "a spawn naming no surface");
        let error = SurfaceBook::of(&read(file("ramp")), lean).unwrap_err();
        assert!(
            error.contains("template 4") && error.contains("`deck`") && error.contains("`ramp`"),
            "{error}"
        );
    }
}
