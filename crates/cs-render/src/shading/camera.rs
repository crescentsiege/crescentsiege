use cs_formats::shape::ShapeSphereScale;
use cs_platform::window::PixelSize;
use cs_profile::Profile;
use cs_profile::engine::render::{
    CHARACTER_FAR, CHARACTER_HEIGHT, CHARACTER_MARGIN, CHARACTER_SPHERE, DEFAULT_CHARACTER_FAR_FACTOR,
    DEFAULT_CHARACTER_HEIGHT, DEFAULT_CHARACTER_MARGIN, DEFAULT_CHARACTER_SPHERE_FACTOR, DEFAULT_FAR,
    DEFAULT_FOV_Y, DEFAULT_NEAR, DEFAULT_SHAPE_FAR_FACTOR, DEFAULT_SHAPE_SPHERE_FACTOR, FAR, FOV, NEAR,
    SHAPE_FAR, SHAPE_SPHERE, SHAPE_SPHERE_SCALE,
};

use super::{Mat4, Vec3};

/// Translate a 3D projection in clip space for a view with a known physical size.
fn offset_projection(projection: Mat4, size: PixelSize, pixels: f32) -> Mat4 {
    if pixels == 0.0 || size.width == 0 || size.height == 0 {
        return projection;
    }
    let translation = Vec3::new(
        2.0 * pixels / size.width as f32,
        -2.0 * pixels / size.height as f32,
        0.0,
    );
    Mat4::from_translation(translation) * projection
}

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("invalid classic camera parameters")]
pub struct CameraError;

/// A right-handed camera with wgpu clip depth in 0..=1.
#[derive(Debug, Clone, Copy)]
pub struct Camera {
    pub eye: Vec3,
    pub view: Mat4,
    pub projection: Mat4,
    pub far: f32,
}

impl Camera {
    /// Apply a physical-pixel offset after perspective projection.
    pub fn with_pixel_center_offset(mut self, size: PixelSize, pixels: f32) -> Self {
        self.projection = offset_projection(self.projection, size, pixels);
        self
    }

    /// Construct a camera from an environment's field of view and near/far planes.
    pub fn perspective(
        eye: Vec3,
        target: Vec3,
        up: Vec3,
        fov_y: f32,
        aspect: f32,
        near: f32,
        far: f32,
    ) -> Result<Self, CameraError> {
        let forward = (target - eye).normalize_or_zero();
        let up = up.normalize_or_zero();
        if !eye.is_finite()
            || forward.cross(up).length_squared() <= f32::EPSILON
            || !fov_y.is_finite()
            || fov_y <= 0.0
            || fov_y >= std::f32::consts::PI
            || !aspect.is_finite()
            || aspect <= 0.0
            || !near.is_finite()
            || near <= 0.0
            || !far.is_finite()
            || far <= near
        {
            return Err(CameraError);
        }
        let view = glam::camera::rh::view::look_to_mat4(eye, forward, up);
        let projection = glam::camera::rh::proj::directx::perspective(fov_y, aspect, near, far);
        if !view.is_finite() || !projection.is_finite() {
            return Err(CameraError);
        }
        Ok(Self {
            eye,
            view,
            projection,
            far,
        })
    }
}

fn value(profile: &Profile, name: &str, default: f32) -> f32 {
    profile.float(name).map_or(default, |value| value as f32)
}

/// Projection settings before zone or visibility overrides.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraSettings {
    /// Vertical field of view in radians.
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for CameraSettings {
    fn default() -> Self {
        Self {
            fov_y: DEFAULT_FOV_Y,
            near: DEFAULT_NEAR,
            far: DEFAULT_FAR,
        }
    }
}

impl CameraSettings {
    pub fn from_profile(profile: &Profile) -> Self {
        let defaults = Self::default();
        Self {
            fov_y: value(profile, FOV, defaults.fov_y),
            near: value(profile, NEAR, defaults.near),
            far: value(profile, FAR, defaults.far),
        }
    }

    /// `zone_far` is the effective zone distance, including visibility, when supplied.
    pub fn camera(
        self,
        eye: Vec3,
        target: Vec3,
        up: Vec3,
        aspect: f32,
        zone_far: Option<f32>,
    ) -> Result<Camera, CameraError> {
        Camera::perspective(
            eye,
            target,
            up,
            self.fov_y,
            aspect,
            self.near,
            zone_far.unwrap_or(self.far),
        )
    }
}

/// Bounds tests used when traversing scene shapes, parts and characters (REN-032).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisibilitySettings {
    pub shape_far_factor: f32,
    pub shape_sphere_factor: f32,
    pub shape_sphere_scale: ShapeSphereScale,
    pub character_far_factor: f32,
    pub character_sphere_factor: f32,
    pub character_margin: f32,
    pub character_height: f32,
}

impl Default for VisibilitySettings {
    fn default() -> Self {
        Self {
            shape_far_factor: DEFAULT_SHAPE_FAR_FACTOR,
            shape_sphere_factor: DEFAULT_SHAPE_SPHERE_FACTOR,
            shape_sphere_scale: ShapeSphereScale::Max,
            character_far_factor: DEFAULT_CHARACTER_FAR_FACTOR,
            character_sphere_factor: DEFAULT_CHARACTER_SPHERE_FACTOR,
            character_margin: DEFAULT_CHARACTER_MARGIN,
            character_height: DEFAULT_CHARACTER_HEIGHT,
        }
    }
}

impl VisibilitySettings {
    pub fn from_profile(profile: &Profile) -> Self {
        let defaults = Self::default();
        Self {
            shape_far_factor: value(profile, SHAPE_FAR, defaults.shape_far_factor),
            shape_sphere_factor: value(profile, SHAPE_SPHERE, defaults.shape_sphere_factor),
            shape_sphere_scale: match profile.str(SHAPE_SPHERE_SCALE) {
                Some("y") => ShapeSphereScale::Y,
                _ => ShapeSphereScale::Max,
            },
            character_far_factor: value(profile, CHARACTER_FAR, defaults.character_far_factor),
            character_sphere_factor: value(profile, CHARACTER_SPHERE, defaults.character_sphere_factor),
            character_margin: value(profile, CHARACTER_MARGIN, defaults.character_margin),
            character_height: value(profile, CHARACTER_HEIGHT, defaults.character_height),
        }
    }

    /// Test a uniformly scaled shape's position and bounds centre for culling.
    pub fn shape_visible(
        self,
        camera: Camera,
        position: Vec3,
        centre: Vec3,
        radius: f32,
        max_scale: f32,
        never_culled: bool,
    ) -> bool {
        camera.eye.distance(position) <= camera.far + radius * max_scale * self.shape_far_factor
            && (never_culled || camera.sphere_visible(centre, radius * max_scale * self.shape_sphere_factor))
    }

    pub fn character_visible(self, camera: Camera, position: Vec3, radius: f32) -> bool {
        let sphere = radius * self.character_sphere_factor + self.character_margin;
        camera.eye.distance(position) <= camera.far + radius * self.character_far_factor
            && (camera.sphere_visible(position, sphere)
                || camera.sphere_visible(position + Vec3::Y * self.character_height, sphere))
    }
}

impl Camera {
    /// Checks a world-space sphere against the six clip planes. For a shape part, supply its
    /// transformed mesh centre and mesh radius times its largest scale component.
    pub fn sphere_visible(self, centre: Vec3, radius: f32) -> bool {
        sphere_visible(self.projection * self.view, centre, radius)
    }
}

pub(crate) fn sphere_visible(clip_from_world: Mat4, centre: Vec3, radius: f32) -> bool {
    let rows = clip_from_world.transpose();
    let (x, y, z, w) = (rows.x_axis, rows.y_axis, rows.z_axis, rows.w_axis);
    [w + x, w - x, w + y, w - y, z, w - z]
        .into_iter()
        .all(|plane| plane.dot(centre.extend(1.0)) >= -radius * plane.truncate().length())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ref_020_pixel_offset_uses_clip_w_and_moves_right_and_down() {
        let projection = Camera::perspective(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y, 1.0, 2.0, 0.1, 20.0).unwrap();
        let size = PixelSize::new(200, 100);
        assert_eq!(
            projection.with_pixel_center_offset(size, 0.0).projection,
            projection.projection
        );
        for depth in [-1.0, -7.0] {
            let p = Vec3::new(0.2, 0.3, depth).extend(1.0);
            let original = projection.projection * p;
            for offset in [-0.5, 0.5] {
                let shifted = projection.with_pixel_center_offset(size, offset).projection * p;
                let dx = (shifted.x / shifted.w - original.x / original.w) * size.width as f32 / 2.0;
                let dy = (original.y / original.w - shifted.y / shifted.w) * size.height as f32 / 2.0;
                assert!((dx - offset).abs() < 1e-5);
                assert!((dy - offset).abs() < 1e-5);
                assert_eq!((shifted.z, shifted.w), (original.z, original.w));
            }
        }
    }
}
