//! Terrain detail, texturing and world visibility (WRN-001, WRN-010–030).

mod geometry;
mod gpu;

pub use cs_profile::engine::terrain_render::{TerrainDetail, TerrainRenderSettings};
pub use geometry::{DetailLevel, Patch, PatchDetail, PatchWindow, RefinedEdges};
pub use gpu::{TerrainDraw, TerrainDrawError};

use cs_formats::terrain::Sphere;
use cs_profile::Profile;
use cs_profile::engine::{render, zone};
use glam::{DVec3, DVec4};

use crate::shading::Camera;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewDistanceRange {
    pub min: f32,
    pub max: f32,
}

impl Default for ViewDistanceRange {
    fn default() -> Self {
        Self {
            min: 128.0,
            max: render::DEFAULT_FAR,
        }
    }
}

impl ViewDistanceRange {
    pub fn from_profile(profile: &Profile) -> Self {
        let defaults = Self::default();
        Self {
            min: profile
                .float(zone::VIEW_DISTANCE_MIN)
                .map_or(defaults.min, |v| v as f32),
            max: profile.float(render::FAR).map_or(defaults.max, |v| v as f32),
        }
    }
}

/// WRN-001. Pass the current setting and visibility each frame to obtain the camera's far plane.
/// With no setting the profile maximum is selected. For inverted ranges the maximum wins.
pub fn view_distance(
    setting: Option<f32>,
    range: ViewDistanceRange,
    zone_view_factor: f32,
    visibility_factor: f32,
) -> f32 {
    let minimum = range.min.min(range.max);
    let selected = setting.unwrap_or(range.max).max(minimum).min(range.max);
    (selected * zone_view_factor.clamp(0.2, 3.0)).trunc() * visibility_factor
}

/// WRN-030 culling, shared by terrain and water. Planes point into the wgpu clip volume.
#[derive(Debug, Clone, Copy)]
pub struct WorldView {
    camera: Camera,
    planes: [Option<DVec4>; 6],
}

impl WorldView {
    pub fn new(camera: Camera) -> Self {
        let rows = (camera.projection.as_dmat4() * camera.view.as_dmat4()).transpose();
        let (x, y, z, w) = (rows.x_axis, rows.y_axis, rows.z_axis, rows.w_axis);
        let planes = [w + x, w - x, w + y, w - y, z, w - z].map(|plane| {
            let length = plane.truncate().length();
            (length > 0.0).then(|| plane / length)
        });
        Self { camera, planes }
    }

    pub fn camera(&self) -> Camera {
        self.camera
    }

    fn same_visibility(self, other: Self) -> bool {
        self.camera.eye == other.camera.eye
            && self.camera.far == other.camera.far
            && self.planes == other.planes
    }

    pub fn visible(&self, sphere: &Sphere) -> bool {
        self.sphere_visible(
            DVec3::from_array(sphere.centre.map(f64::from)),
            f64::from(sphere.radius),
        )
    }

    fn sphere_visible(&self, centre: DVec3, radius: f64) -> bool {
        self.camera.eye.as_dvec3().distance(centre) <= f64::from(self.camera.far) + radius
            && self
                .planes
                .iter()
                .flatten()
                .all(|plane| plane.dot(centre.extend(1.0)) > -radius)
    }
}

pub(super) fn texture_view(handle: &crate::TextureHandle) -> Option<crate::material::MaterialTexture> {
    crate::material::MaterialTexture::from_handle(handle)
}

#[cfg(test)]
mod tests {
    use glam::Vec3;

    use super::*;

    fn sphere(centre: [f32; 3], radius: f32) -> Sphere {
        Sphere { centre, radius }
    }

    // WRN-030: outside when farther than far + radius from the eye, or at least radius behind a plane.
    #[test]
    fn wrn_030_spheres_beyond_far_plus_radius_or_behind_a_plane_are_culled() {
        let camera = Camera::perspective(Vec3::ZERO, Vec3::NEG_Z, Vec3::Y, 1.23, 1.0, 0.1, 100.0).unwrap();
        let view = WorldView::new(camera);
        assert!(view.visible(&sphere([0.0, 0.0, -50.0], 1.0)));
        // Inside every plane, but √(60² + 90²) ≈ 108.2 from the eye.
        assert!(!view.visible(&sphere([60.0, 0.0, -90.0], 5.0)));
        assert!(view.visible(&sphere([60.0, 0.0, -90.0], 9.0)));
        // Behind the camera: 3.1 behind the near plane.
        assert!(!view.visible(&sphere([0.0, 0.0, 3.0], 2.0)));
        assert!(view.visible(&sphere([0.0, 0.0, 3.0], 4.0)));
        // Beside the view: past the left plane by more or less than the radius.
        assert!(!view.visible(&sphere([-60.0, 0.0, -10.0], 5.0)));
        assert!(view.visible(&sphere([-60.0, 0.0, -10.0], 50.0)));
    }
}
