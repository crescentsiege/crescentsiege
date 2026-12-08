use glam::{DVec3, Vec3};

/// Determinant cutoff and the arrival probes' minimum distance (ZON-040, ZON-050).
pub const HIT_EPSILON: f64 = 1e-4_f32 as f64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaceTest {
    Front,
    TwoSided,
    Reversed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ray {
    pub origin: Vec3,
    /// Unit vector in world space.
    pub direction: Vec3,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    /// Distance from the ray or segment origin, in metres.
    pub t: f64,
    pub point: Vec3,
    /// Unit winding normal, flipped for a reversed test.
    pub normal: Vec3,
}

impl Ray {
    /// Intersects a counter-clockwise triangle (ZON-040).
    pub fn hit(self, vertices: [Vec3; 3], test: FaceTest, t_min: f64) -> Option<Hit> {
        ray_hit(
            self.origin.as_dvec3(),
            self.direction.as_dvec3(),
            vertices,
            test,
            t_min,
        )
    }
}

/// Intersects a nonzero segment with the ZON-041 end bound `t - length < t_min`.
pub fn segment_hit(a: Vec3, b: Vec3, vertices: [Vec3; 3], test: FaceTest, t_min: f64) -> Option<Hit> {
    Segment::new(a, b)?.hit(vertices, test, t_min)
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Segment {
    origin: DVec3,
    direction: DVec3,
    length: f64,
}

impl Segment {
    pub(super) fn new(a: Vec3, b: Vec3) -> Option<Self> {
        let origin = a.as_dvec3();
        let delta = b.as_dvec3() - origin;
        let length = delta.length();
        (length > 0.0 && length.is_finite()).then(|| Self {
            origin,
            direction: delta / length,
            length,
        })
    }

    pub(crate) fn hit(self, vertices: [Vec3; 3], test: FaceTest, t_min: f64) -> Option<Hit> {
        ray_hit(self.origin, self.direction, vertices, test, t_min).filter(|hit| hit.t - self.length < t_min)
    }

    pub(super) fn length(self) -> f64 {
        self.length
    }
}

pub(super) fn unit_normal([a, b, c]: [Vec3; 3]) -> DVec3 {
    let a = a.as_dvec3();
    (b.as_dvec3() - a).cross(c.as_dvec3() - a).normalize_or_zero()
}

fn ray_hit(
    origin: DVec3,
    direction: DVec3,
    [v0, v1, v2]: [Vec3; 3],
    test: FaceTest,
    t_min: f64,
) -> Option<Hit> {
    let v0 = v0.as_dvec3();
    let e1 = v1.as_dvec3() - v0;
    let e2 = v2.as_dvec3() - v0;
    let p = direction.cross(e2);
    let det = e1.dot(p);
    let accepted = match test {
        FaceTest::Front => det >= HIT_EPSILON,
        FaceTest::TwoSided => det.abs() >= HIT_EPSILON,
        FaceTest::Reversed => det <= -HIT_EPSILON,
    };
    if !accepted || !det.is_finite() {
        return None;
    }
    let q = origin - v0;
    let u = q.dot(p) / det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let r = q.cross(e1);
    let v = direction.dot(r) / det;
    let t = e2.dot(r) / det;
    if !(v >= 0.0 && u + v <= 1.0 && t >= t_min && t.is_finite()) {
        return None;
    }
    let normal = e1.cross(e2).normalize().as_vec3();
    let point = (origin + t * direction).as_vec3();
    point.is_finite().then_some(Hit {
        t: t + 0.0, // Signed zero represents the same distance from either side.
        point,
        normal: if test == FaceTest::Reversed {
            -normal
        } else {
            normal
        },
    })
}
