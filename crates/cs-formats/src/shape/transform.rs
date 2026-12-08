use crate::gltf::Node;

use super::EvaluationError;

/// A glTF translation, rotation and scale, applied as T × R × S.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    /// Translation in metres.
    pub translation: [f32; 3],
    /// Unit quaternion in glTF order [x, y, z, w].
    pub rotation: [f32; 4],
    /// Scale along each local axis.
    pub scale: [f32; 3],
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        }
    }
}

impl Transform {
    pub(super) fn from_node(node: &Node) -> Self {
        let defaults = Self::default();
        Self {
            translation: node.translation.unwrap_or(defaults.translation),
            rotation: node.rotation.unwrap_or(defaults.rotation),
            scale: node.scale.unwrap_or(defaults.scale),
        }
    }

    /// Builds the affine matrix for this TRS.
    ///
    /// # Errors
    /// A component is non-finite or the rotation is not a unit quaternion.
    pub fn matrix(self) -> Result<Matrix, EvaluationError> {
        if !self.translation.into_iter().chain(self.scale).all(f32::is_finite)
            || !is_unit(self.rotation, 1e-4)
        {
            return Err(EvaluationError::Transform);
        }
        Ok(Matrix::rotation(self.rotation)
            .with_scale_and_translation(self.scale.map(f64::from), self.translation.map(f64::from)))
    }
}

/// Column-major affine matrix. Evaluation uses `f64` for products and world positions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Matrix([[f64; 4]; 4]);

impl Matrix {
    pub(super) fn from_gltf(raw: [f32; 16]) -> Option<Self> {
        let [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p] = raw.map(f64::from);
        (d == 0.0 && h == 0.0 && l == 0.0 && p == 1.0).then_some(Self([
            [a, b, c, d],
            [e, f, g, h],
            [i, j, k, l],
            [m, n, o, p],
        ]))
    }

    /// Columns of the matrix, including the affine bottom row.
    #[must_use]
    pub fn columns(self) -> [[f64; 4]; 4] {
        self.0
    }

    /// Transforms a point, including translation.
    #[must_use]
    pub fn transform_point(self, point: [f64; 3]) -> [f64; 3] {
        self.transform_vector(point, 1.0)
    }

    pub(super) fn origin(self) -> [f64; 3] {
        let [_, _, _, [x, y, z, _]] = self.0;
        [x, y, z]
    }

    pub(super) fn axis_scales(self) -> [f64; 3] {
        let [x, y, z, _] = self.0;
        [x, y, z].map(|[x, y, z, _]| x.hypot(y).hypot(z))
    }

    pub(super) fn mul(self, rhs: Self) -> Self {
        Self(rhs.0.map(|[x, y, z, w]| {
            let [a, b, c] = self.transform_vector([x, y, z], w);
            [a, b, c, w]
        }))
    }

    fn transform_vector(self, [x, y, z]: [f64; 3], w: f64) -> [f64; 3] {
        let [[a, b, c, _], [d, e, f, _], [g, h, i, _], [j, k, l, _]] = self.0;
        [
            a * x + d * y + g * z + j * w,
            b * x + e * y + h * z + k * w,
            c * x + f * y + i * z + l * w,
        ]
    }

    pub(super) fn translated(self, pivot: [f64; 3]) -> Self {
        let [x, y, z] = self.transform_point(pivot);
        let [a, b, c, _] = self.0;
        Self([a, b, c, [x, y, z, 1.0]])
    }

    pub(super) fn with_scale_and_translation(self, scale: [f64; 3], point: [f64; 3]) -> Self {
        let [a, b, c, _] = self.0;
        let [sx, sy, sz] = scale;
        let [x, y, z] = point;
        Self([
            a.map(|v| v * sx),
            b.map(|v| v * sy),
            c.map(|v| v * sz),
            [x, y, z, 1.0],
        ])
    }

    pub(super) fn yaw(angle: f64) -> Self {
        let (s, c) = angle.sin_cos();
        Self([
            [c, 0.0, -s, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [s, 0.0, c, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    pub(super) fn euler_xyz([x, y, z]: [f64; 3]) -> Self {
        let (sx, cx) = x.sin_cos();
        let (sz, cz) = z.sin_cos();
        let rx = Self([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, cx, sx, 0.0],
            [0.0, -sx, cx, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        let rz = Self([
            [cz, sz, 0.0, 0.0],
            [-sz, cz, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        rz.mul(Self::yaw(y)).mul(rx)
    }

    fn rotation(rotation: [f32; 4]) -> Self {
        let [x, y, z, w] = normalized(rotation);
        Self([
            [
                1.0 - 2.0 * (y * y + z * z),
                2.0 * (x * y + z * w),
                2.0 * (x * z - y * w),
                0.0,
            ],
            [
                2.0 * (x * y - z * w),
                1.0 - 2.0 * (x * x + z * z),
                2.0 * (y * z + x * w),
                0.0,
            ],
            [
                2.0 * (x * z + y * w),
                2.0 * (y * z - x * w),
                1.0 - 2.0 * (x * x + y * y),
                0.0,
            ],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }
}

fn norm(q: [f64; 4]) -> f64 {
    q.into_iter().map(|v| v * v).sum::<f64>().sqrt()
}

pub(super) fn is_unit(q: [f32; 4], tolerance: f64) -> bool {
    (norm(q.map(f64::from)) - 1.0).abs() <= tolerance
}

fn normalized(q: [f32; 4]) -> [f64; 4] {
    let q = q.map(f64::from);
    let length = norm(q);
    q.map(|v| v / length)
}

pub(super) fn unit_rotation(q: [f32; 4]) -> [f32; 4] {
    normalized(q).map(|v| v as f32)
}

pub(super) fn lerp<const N: usize>(a: [f32; N], b: [f32; N], t: f64) -> [f32; N] {
    let mut result = a;
    for ((out, a), b) in result.iter_mut().zip(a).zip(b) {
        let (a, b) = (f64::from(a), f64::from(b));
        *out = (a + (b - a) * t) as f32;
    }
    result
}

pub(super) fn slerp(a: [f32; 4], b: [f32; 4], t: f64) -> [f32; 4] {
    let a = normalized(a);
    let mut b = normalized(b);
    let mut dot = a.into_iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
    if dot < 0.0 {
        b = b.map(|v| -v);
        dot = -dot;
    }
    let (left, right) = if dot < 0.9995 {
        let angle = dot.acos();
        (
            ((1.0 - t) * angle).sin() / angle.sin(),
            (t * angle).sin() / angle.sin(),
        )
    } else {
        (1.0 - t, t)
    };
    let mut rotation = [0.0; 4];
    for ((out, a), b) in rotation.iter_mut().zip(a).zip(b) {
        *out = (left * a + right * b) as f32;
    }
    unit_rotation(rotation)
}
