use crate::mesh::Bounds;

use super::{FaceAxis, Matrix, ShapeAsset, Transform};

/// Invalid input to a shape evaluation function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EvaluationError {
    /// A TRS component is non-finite or its rotation is not a unit quaternion.
    #[error("expected finite TRS components and a unit rotation quaternion")]
    Transform,
    /// The animation time is not finite.
    #[error("animation time must be finite")]
    Time,
    /// Camera parameters or frustum planes are invalid.
    #[error("invalid camera position, far distance, vertical FOV or frustum plane")]
    Camera,
    /// The culling settings contain a negative or non-finite factor.
    #[error("culling factors must be finite and non-negative")]
    Culling,
    /// Invalid sway settings, elapsed time or factor.
    #[error("sway angles must be finite, times finite and non-negative, and the factor in [0, 1]")]
    Sway,
    /// Too many sway retargets in a single evaluation.
    #[error("too many sway retargets in one update")]
    SwayIntervals,
}

/// The current world-space transform of one drawable shape part.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PartPose {
    /// Transform from the part's mesh space to world space.
    pub matrix: Matrix,
    /// Mesh bounds centre in world space.
    pub center: [f64; 3],
    /// Mesh radius multiplied by the largest shape scale component.
    pub radius: f64,
}

/// Evaluated root and part transforms for one shape instance and camera position.
#[derive(Debug, Clone, PartialEq)]
pub struct ShapePose {
    root: Matrix,
    center: [f64; 3],
    radius: f64,
    scale: f64,
    y_scale: f64,
    parts: Vec<PartPose>,
    camera: [f64; 3],
}

impl ShapeAsset {
    /// Samples the root's own transform at `time` seconds. The time wraps at the animation duration.
    ///
    /// # Errors
    /// The time is not finite.
    pub fn root_at(&self, time: f64) -> Result<Transform, EvaluationError> {
        if !time.is_finite() {
            return Err(EvaluationError::Time);
        }
        let bind = self.bind_transform();
        Ok(self
            .animation()
            .map_or(bind, |animation| animation.sample(bind, time)))
    }

    /// Evaluates the root and each drawable part. `placement` places the shape in the world and the
    /// camera position supplies billboard yaw. `sway_factor` supplies a factor for each swaying part,
    /// by its index in [`ShapeAsset::parts`] (for example, from [`super::SwayState::factor`]).
    ///
    /// # Errors
    /// Non-finite time or camera coordinates, invalid placement TRS, or sway factor outside [0, 1].
    pub fn evaluate(
        &self,
        time: f64,
        placement: Transform,
        camera_position: [f32; 3],
        sway_factor: impl FnMut(usize) -> f64,
    ) -> Result<ShapePose, EvaluationError> {
        self.evaluate_parts(placement, self.root_at(time)?, camera_position, sway_factor)
    }

    /// Evaluates a shape using the world placement's translation and rotation and the sampled root scale.
    pub fn evaluate_with_root_placement(
        &self,
        time: f64,
        placement: Transform,
        camera_position: [f32; 3],
        sway_factor: impl FnMut(usize) -> f64,
    ) -> Result<ShapePose, EvaluationError> {
        let scale = self.root_at(time)?.scale;
        let local = Transform {
            scale,
            ..Transform::default()
        };
        self.evaluate_parts(placement, local, camera_position, sway_factor)
    }

    fn evaluate_parts(
        &self,
        placement: Transform,
        local: Transform,
        camera_position: [f32; 3],
        mut sway_factor: impl FnMut(usize) -> f64,
    ) -> Result<ShapePose, EvaluationError> {
        if !camera_position.into_iter().all(f32::is_finite) {
            return Err(EvaluationError::Camera);
        }
        let camera = camera_position.map(f64::from);
        let root = placement.matrix()?.mul(local.matrix()?);
        let axis_scales = root.axis_scales();
        let scale = axis_scales.into_iter().fold(0.0, f64::max);
        let mut billboard_scale = axis_scales;
        for ((world, placed), local) in billboard_scale.iter_mut().zip(placement.scale).zip(local.scale) {
            *world = world.copysign(f64::from(placed) * f64::from(local));
        }

        let (center, radius) = sphere(self.bounds());
        let mut parts = Vec::with_capacity(self.parts().len());
        for (i, part) in self.parts().iter().enumerate() {
            let at_pivot = root.translated(part.pivot.map(f64::from));
            let mut matrix = if part.behavior.face_camera_y {
                let [px, _, pz] = at_pivot.origin();
                let [cx, _, cz] = camera;
                let [_, _, sz] = billboard_scale;
                let (dx, dz) = (cx - px, cz - pz);
                let sign = match part.face_axis {
                    FaceAxis::PlusZ => sz.signum(),
                    FaceAxis::MinusZ => -sz.signum(),
                };
                let yaw = if dx == 0.0 && dz == 0.0 {
                    0.0
                } else {
                    (dx * sign).atan2(dz * sign)
                };
                Matrix::yaw(yaw).with_scale_and_translation(billboard_scale, at_pivot.origin())
            } else {
                at_pivot
            };
            if let Some(sway) = part.behavior.sway {
                let factor = sway_factor(i);
                if !(0.0..=1.0).contains(&factor) {
                    return Err(EvaluationError::Sway);
                }
                let angles = sway.angles.map(|angle| f64::from(angle) * factor);
                matrix = matrix.mul(Matrix::euler_xyz(angles));
            }
            if let Some(mesh) = self.mesh_asset().meshes().get(part.mesh) {
                let (part_center, part_radius) = sphere(mesh.bounds);
                parts.push(PartPose {
                    matrix,
                    center: matrix.transform_point(part_center),
                    radius: part_radius * scale,
                });
            }
        }
        Ok(ShapePose {
            root,
            center: root.transform_point(center),
            radius,
            scale,
            y_scale: axis_scales[1],
            parts,
            camera,
        })
    }
}

impl ShapePose {
    /// The animated root in world space.
    #[must_use]
    pub fn root_matrix(&self) -> Matrix {
        self.root
    }

    /// World transform, bounds centre and culling radius for every drawable part in order.
    #[must_use]
    pub fn parts(&self) -> &[PartPose] {
        &self.parts
    }

    /// World position of the centre of the shape bounds.
    #[must_use]
    pub fn bounds_center(&self) -> [f64; 3] {
        self.center
    }

    /// Largest axis scale of the evaluated root.
    #[must_use]
    pub fn largest_scale(&self) -> f64 {
        self.scale
    }

    /// The scaled shape sphere radius used by the frustum test.
    pub fn frustum_radius(&self, settings: CullSettings) -> f64 {
        let scale = match settings.shape_sphere_scale {
            ShapeSphereScale::Max => self.scale,
            ShapeSphereScale::Y => self.y_scale,
        };
        self.radius * scale * f64::from(settings.shape_sphere_factor)
    }

    /// Runs the MESH-045 culling tests in order and supplies the detail value for visible parts.
    /// Pass this value to [`crate::mesh::ProgressiveMesh::target`] for each progressive primitive.
    ///
    /// # Errors
    /// Negative or non-finite factors or invalid camera parameters or plane coefficients.
    pub fn visible_parts(
        &self,
        view: CullView<'_>,
        settings: CullSettings,
    ) -> Result<Vec<VisiblePart>, EvaluationError> {
        if !self.shape_visible(view, settings)? {
            return Ok(Vec::new());
        }
        let fov = f64::from(view.vertical_fov);
        Ok(self
            .parts
            .iter()
            .enumerate()
            .filter(|(_, pose)| !outside(pose.center, pose.radius, view.frustum))
            .map(|(part, pose)| VisiblePart {
                part,
                detail: if self.scale == 0.0 {
                    f32::INFINITY
                } else {
                    (distance(self.camera, pose.center) * fov / self.scale) as f32
                },
            })
            .collect())
    }

    /// Runs the first two MESH-045 tests before separately positioned parts are tested.
    pub fn shape_visible(&self, view: CullView<'_>, settings: CullSettings) -> Result<bool, EvaluationError> {
        let far = f64::from(view.far_distance);
        let fov = f64::from(view.vertical_fov);
        if !far.is_finite()
            || far < 0.0
            || !(0.0 < fov && fov < std::f64::consts::PI)
            || view
                .frustum
                .iter()
                .any(|&[x, y, z, d]| ![x, y, z, d].into_iter().all(f32::is_finite) || [x, y, z] == [0.0; 3])
        {
            return Err(EvaluationError::Camera);
        }
        let far_factor = f64::from(settings.shape_far_factor);
        let sphere_factor = f64::from(settings.shape_sphere_factor);
        if ![far_factor, sphere_factor]
            .into_iter()
            .all(|v| v.is_finite() && v >= 0.0)
        {
            return Err(EvaluationError::Culling);
        }

        Ok(
            distance(self.camera, self.root.origin()) <= far + self.radius * self.scale * far_factor
                && (settings.never_culled
                    || !outside(self.center, self.frustum_radius(settings), view.frustum)),
        )
    }
}

/// Camera data for shape culling and progressive detail (MESH-045).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CullView<'a> {
    /// Far distance in metres.
    pub far_distance: f32,
    /// Vertical field of view in radians.
    pub vertical_fov: f32,
    /// World-space inward planes [nx, ny, nz, d]; points inside satisfy n · p + d ≥ 0.
    /// Normals need not be normalised.
    pub frustum: &'a [[f32; 4]],
}

/// Profile culling factors and the instance's placement flag (MESH-045).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CullSettings {
    /// Multiplier on scaled radius in the far distance test, default 3.
    pub shape_far_factor: f32,
    /// Multiplier on scaled radius in the shape frustum test, default 2.
    pub shape_sphere_factor: f32,
    pub shape_sphere_scale: ShapeSphereScale,
    /// Bypass the shape frustum test.
    pub never_culled: bool,
}

impl Default for CullSettings {
    fn default() -> Self {
        Self {
            shape_far_factor: 3.0,
            shape_sphere_factor: 2.0,
            shape_sphere_scale: ShapeSphereScale::Max,
            never_culled: false,
        }
    }
}

/// Axis scale applied to the shape sphere in the frustum test (MESH-045).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum ShapeSphereScale {
    #[default]
    Max,
    Y,
}

/// A drawable part that passed the shape and part culling tests.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisiblePart {
    /// Index into the shape's parts and evaluated poses.
    pub part: usize,
    /// Progressive mesh detail input L (MESH-014).
    pub detail: f32,
}

fn sphere(bounds: Bounds) -> ([f64; 3], f64) {
    let [x, y, z] = bounds.min.map(f64::from);
    let [a, b, c] = bounds.max.map(f64::from);
    (
        [(x + a) * 0.5, (y + b) * 0.5, (z + c) * 0.5],
        distance([x, y, z], [a, b, c]) * 0.5,
    )
}

fn distance([x, y, z]: [f64; 3], [a, b, c]: [f64; 3]) -> f64 {
    (x - a).hypot(y - b).hypot(z - c)
}

fn outside([x, y, z]: [f64; 3], radius: f64, frustum: &[[f32; 4]]) -> bool {
    frustum.iter().any(|plane| {
        let [a, b, c, d] = plane.map(f64::from);
        a * x + b * y + c * z + d < -radius * a.hypot(b).hypot(c)
    })
}
