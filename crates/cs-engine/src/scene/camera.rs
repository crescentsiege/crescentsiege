//! Viewer camera: orbit and free-fly modes in right-handed, Y-up, +Z forward space (ARCH-111),
//! with TOML serialization for reference capture reproduction (61-reference-captures §3).

use std::f32::consts::{FRAC_PI_2, PI};
use std::fs;
use std::io;
use std::path::Path;

use glam::{Mat4, Vec3};
use serde::{Deserialize, Serialize};

/// Minimum allowed orbit distance in metres.
pub const MIN_DISTANCE: f32 = 0.1;
/// Maximum allowed orbit distance in metres.
pub const MAX_DISTANCE: f32 = 1000.0;
/// Maximum absolute pitch in radians (just shy of ±90° to avoid gimbal lock).
pub const MAX_PITCH: f32 = FRAC_PI_2 - 0.02;
/// Maximum TOML camera file size accepted from disk (ARCH-121).
const MAX_CAMERA_FILE_BYTES: u64 = 64 * 1024;

/// Axis-aligned bounding box in world coordinates (metres, ARCH-111).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    /// Creates an AABB, normalizing `min` and `max` component-wise.
    pub fn new(a: Vec3, b: Vec3) -> Self {
        Self {
            min: a.min(b),
            max: a.max(b),
        }
    }

    /// Center point of the bounding box.
    pub fn center(self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    /// Half-extents along X, Y, Z.
    pub fn half_extents(self) -> Vec3 {
        (self.max - self.min) * 0.5
    }

    /// Bounding sphere radius around [`Self::center`].
    pub fn radius(self) -> f32 {
        self.half_extents().length()
    }
}

/// Active camera control mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraMode {
    Orbit,
    FreeFly,
}

/// Viewer camera state in ARCH-111 coordinates (right-handed, Y-up, +Z forward).
///
/// `yaw = 0, pitch = 0` looks along `+Z` (ARCH-111). Positive `yaw` rotates
/// counter-clockwise about `+Y` seen from above (from `+Z` toward `+X`).
/// Positive `pitch` tilts the view upward toward `+Y`.
#[derive(Debug, Clone, PartialEq)]
pub struct Camera {
    pub mode: CameraMode,
    /// Orbit pivot (look-at target in orbit mode).
    pub target: Vec3,
    /// The player anchor shared by the follow camera and the environment light.
    pub player_anchor: Option<Vec3>,
    /// Distance from `target` in orbit mode (clamped to `[MIN_DISTANCE, MAX_DISTANCE]`).
    pub distance: f32,
    /// Eye position in free-fly mode (also kept in sync on mode toggles).
    pub position: Vec3,
    /// Heading in radians about +Y; 0 faces +Z, positive turns CCW from above.
    pub yaw: f32,
    /// Elevation look angle in radians, clamped to `[-MAX_PITCH, MAX_PITCH]`.
    pub pitch: f32,
    /// Vertical field of view in degrees.
    pub fov_y_deg: f32,
    /// Vertical span in metres when using orthographic projection.
    pub orthographic_height: Option<f32>,
    /// Near clip plane in metres (> 0).
    pub near: f32,
    /// Far clip plane in metres (> near).
    pub far: f32,
}

impl Default for Camera {
    fn default() -> Self {
        // Sit on the +Z side looking back toward the origin so an asset facing +Z (MESH-003)
        // is seen from the front at a slight three-quarter angle.
        let mut cam = Self {
            mode: CameraMode::Orbit,
            target: Vec3::new(0.0, 0.8, 0.0),
            player_anchor: None,
            distance: 5.0,
            position: Vec3::ZERO,
            yaw: PI + 0.35,
            pitch: -0.30,
            fov_y_deg: 45.0,
            orthographic_height: None,
            near: 0.05,
            far: 2000.0,
        };
        cam.sync_orbit_position();
        cam
    }
}

impl Camera {
    /// Unit forward vector of the camera look direction in ARCH-111 space.
    ///
    /// At `yaw = 0, pitch = 0`, returns `(0, 0, +1)` (+Z).
    /// At `yaw = +PI/2, pitch = 0`, returns `(+1, 0, 0)` (+X, CCW seen from above).
    pub fn forward(&self) -> Vec3 {
        let cos_pitch = self.pitch.cos();
        Vec3::new(
            self.yaw.sin() * cos_pitch,
            self.pitch.sin(),
            self.yaw.cos() * cos_pitch,
        )
        .normalize()
    }

    /// Unit right vector in right-handed Y-up space (`forward × +Y`).
    pub fn right(&self) -> Vec3 {
        self.forward().cross(Vec3::Y).normalize_or(Vec3::NEG_X)
    }

    /// Unit camera-local up vector (`right × forward`).
    pub fn up(&self) -> Vec3 {
        self.right().cross(self.forward()).normalize_or(Vec3::Y)
    }

    pub fn effect_camera(&self) -> cs_world::effects::EffectCamera {
        cs_world::effects::EffectCamera {
            eye: self.eye(),
            look_at: self.look_target(),
            direction: self.forward(),
            rotation: glam::Mat3::from_cols(self.right(), self.up(), -self.forward()),
            near: self.near,
            vertical_fov: self.fov_y_deg.to_radians(),
            far: self.far,
            aspect: None,
        }
    }

    pub fn apply_effect_camera(&mut self, effect: cs_world::effects::EffectCamera) {
        let delta = effect.look_at - effect.eye;
        if let Some(direction) = delta.try_normalize() {
            self.yaw = direction.x.atan2(direction.z);
            self.pitch = direction.y.asin();
            self.distance = delta.length();
        }
        self.position = effect.eye;
        self.target = effect.look_at;
    }

    /// Current camera eye position in world space.
    pub fn eye(&self) -> Vec3 {
        match self.mode {
            CameraMode::Orbit => self.target - self.forward() * self.distance,
            CameraMode::FreeFly => self.position,
        }
    }

    /// Current look-at point in world space.
    pub fn look_target(&self) -> Vec3 {
        match self.mode {
            CameraMode::Orbit => self.target,
            CameraMode::FreeFly => self.position + self.forward() * self.distance,
        }
    }

    /// Right-handed view matrix (`glam::camera::rh::view::look_to_mat4`).
    pub fn view_matrix(&self) -> Mat4 {
        glam::camera::rh::view::look_to_mat4(self.eye(), self.forward(), Vec3::Y)
    }

    /// Right-handed projection matrix for `wgpu` clip space (`z in [0, 1]`, Y-up).
    pub fn projection_matrix(&self, aspect: f32) -> Mat4 {
        if let Some(height) = self.orthographic_height {
            let half_height = height * 0.5;
            let half_width = half_height * aspect;
            return glam::camera::rh::proj::directx::orthographic(
                -half_width,
                half_width,
                -half_height,
                half_height,
                self.near,
                self.far,
            );
        }
        let safe_aspect = if aspect.is_finite() && aspect > 1e-4 {
            aspect
        } else {
            1.0
        };
        glam::camera::rh::proj::directx::perspective(
            self.fov_y_deg.to_radians(),
            safe_aspect,
            self.near,
            self.far,
        )
    }

    /// Combined `projection * view` matrix.
    #[cfg(test)]
    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        self.projection_matrix(aspect) * self.view_matrix()
    }

    /// Toggles between [`CameraMode::Orbit`] and [`CameraMode::FreeFly`] without jumping.
    pub fn toggle_mode(&mut self) {
        match self.mode {
            CameraMode::Orbit => {
                self.position = self.eye();
                self.mode = CameraMode::FreeFly;
            }
            CameraMode::FreeFly => {
                self.target = self.position + self.forward() * self.distance;
                self.mode = CameraMode::Orbit;
                self.sync_orbit_position();
            }
        }
    }

    /// Rotates camera yaw and pitch from pointer drag deltas (in radians).
    ///
    /// Positive `delta_yaw` turns counter-clockwise seen from above; positive `delta_pitch`
    /// looks upward. Pitch is clamped to `[-MAX_PITCH, MAX_PITCH]`.
    pub fn rotate(&mut self, delta_yaw: f32, delta_pitch: f32) {
        self.yaw = wrap_angle(self.yaw + delta_yaw);
        self.pitch = (self.pitch + delta_pitch).clamp(-MAX_PITCH, MAX_PITCH);
        if self.mode == CameraMode::Orbit {
            self.sync_orbit_position();
        }
    }

    /// Zooms the orbit camera exponentially by wheel scroll steps (positive zooms in).
    /// Distance is clamped to `[MIN_DISTANCE, MAX_DISTANCE]`.
    pub fn zoom(&mut self, wheel_steps: f32) {
        let factor = 0.88_f32.powf(wheel_steps);
        self.distance = (self.distance * factor).clamp(MIN_DISTANCE, MAX_DISTANCE);
        if self.mode == CameraMode::Orbit {
            self.sync_orbit_position();
        }
    }

    /// Pans the camera target (or position in free-fly) along screen-plane right/up vectors,
    /// scaled by current orbit distance.
    pub fn pan(&mut self, dx_pixels: f32, dy_pixels: f32) {
        let scale = self.distance * 0.002;
        let offset = (-self.right() * dx_pixels + self.up() * dy_pixels) * scale;
        match self.mode {
            CameraMode::Orbit => {
                self.target += offset;
                self.sync_orbit_position();
            }
            CameraMode::FreeFly => {
                self.position += offset;
                self.target += offset;
            }
        }
    }

    /// Translates the free-fly camera along its local forward/right and world +Y axes.
    pub fn fly_move(&mut self, forward: f32, right: f32, world_up: f32, speed: f32, dt_secs: f32) {
        let dir = self.forward() * forward + self.right() * right + Vec3::Y * world_up;
        let step = if dir.length_squared() > 1e-8 {
            dir.normalize() * speed * dt_secs
        } else {
            Vec3::ZERO
        };
        self.position += step;
        self.target = self.position + self.forward() * self.distance;
    }

    /// Frames `bounds` comfortably inside the vertical field of view.
    pub fn frame_bounds(&mut self, bounds: Aabb) {
        let center = bounds.center();
        let radius = bounds.radius().max(0.25);
        let half_fov = (self.fov_y_deg.to_radians() * 0.5).max(0.05);
        // Add a small margin so the bounding sphere does not touch the viewport edges.
        let required = (radius / half_fov.sin()) * 1.2;
        self.target = center;
        self.distance = required.clamp(MIN_DISTANCE, MAX_DISTANCE);
        self.sync_orbit_position();
    }

    fn sync_orbit_position(&mut self) {
        self.position = self.target - self.forward() * self.distance;
    }

    /// Serializes the camera state to TOML.
    pub fn to_toml_string(&self) -> Result<String, CameraError> {
        let dto = CameraToml {
            mode: self.mode,
            position: self.eye().to_array(),
            target: self.look_target().to_array(),
            up: Vec3::Y.to_array(),
            distance: self.distance,
            yaw: self.yaw,
            pitch: self.pitch,
            fov_y_deg: self.fov_y_deg,
            orthographic_height: self.orthographic_height,
            near: self.near,
            far: self.far,
        };
        toml::to_string_pretty(&dto).map_err(CameraError::Serialize)
    }

    /// Parses and validates camera state from TOML text.
    pub fn from_toml_str(text: &str) -> Result<Self, CameraError> {
        let dto: CameraToml = toml::from_str(text).map_err(CameraError::Parse)?;
        dto.into_camera()
    }

    /// Loads camera state from a bounded TOML file (ARCH-121).
    pub fn load_file(path: &Path) -> Result<Self, CameraError> {
        let meta = fs::metadata(path).map_err(|source| CameraError::Io {
            path: path.display().to_string(),
            source,
        })?;
        if meta.len() > MAX_CAMERA_FILE_BYTES {
            return Err(CameraError::Validation(format!(
                "camera file exceeds {MAX_CAMERA_FILE_BYTES} bytes"
            )));
        }
        let text = fs::read_to_string(path).map_err(|source| CameraError::Io {
            path: path.display().to_string(),
            source,
        })?;
        Self::from_toml_str(&text)
    }

    /// Saves camera state to a TOML file.
    pub fn save_file(&self, path: &Path) -> Result<(), CameraError> {
        let text = self.to_toml_string()?;
        fs::write(path, text).map_err(|source| CameraError::Io {
            path: path.display().to_string(),
            source,
        })
    }
}

/// Errors loading, validating or writing camera TOML state.
#[derive(Debug, thiserror::Error)]
pub enum CameraError {
    #[error("camera I/O error for {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: io::Error,
    },
    #[error("invalid camera TOML: {0}")]
    Parse(#[source] toml::de::Error),
    #[error("could not serialize camera TOML: {0}")]
    Serialize(#[source] toml::ser::Error),
    #[error("invalid camera state: {0}")]
    Validation(String),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CameraToml {
    mode: CameraMode,
    position: [f32; 3],
    target: [f32; 3],
    #[serde(default = "default_up")]
    up: [f32; 3],
    distance: f32,
    yaw: f32,
    pitch: f32,
    fov_y_deg: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    orthographic_height: Option<f32>,
    near: f32,
    far: f32,
}

const fn default_up() -> [f32; 3] {
    [0.0, 1.0, 0.0]
}

impl CameraToml {
    fn into_camera(self) -> Result<Camera, CameraError> {
        let position = Vec3::from_array(self.position);
        let target = Vec3::from_array(self.target);
        let up = Vec3::from_array(self.up);
        if !position.is_finite() || !target.is_finite() || !up.is_finite() {
            return Err(CameraError::Validation(
                "position, target, and up must be finite vectors".to_owned(),
            ));
        }
        if up.length_squared() < 1e-6 {
            return Err(CameraError::Validation("up vector must be non-zero".to_owned()));
        }
        if !self.distance.is_finite() || !(MIN_DISTANCE..=MAX_DISTANCE).contains(&self.distance) {
            return Err(CameraError::Validation(format!(
                "distance must be in {MIN_DISTANCE}..={MAX_DISTANCE}"
            )));
        }
        if !self.yaw.is_finite() || !self.pitch.is_finite() {
            return Err(CameraError::Validation("yaw and pitch must be finite".to_owned()));
        }
        if !self.fov_y_deg.is_finite() || !(1.0..=175.0).contains(&self.fov_y_deg) {
            return Err(CameraError::Validation(
                "fov_y_deg must be in 1.0..=175.0".to_owned(),
            ));
        }
        if self
            .orthographic_height
            .is_some_and(|height| !height.is_finite() || height <= 0.0)
        {
            return Err(CameraError::Validation(
                "orthographic_height must be finite and positive".to_owned(),
            ));
        }
        if !self.near.is_finite() || self.near <= 0.0 {
            return Err(CameraError::Validation("near must be positive".to_owned()));
        }
        if !self.far.is_finite() || self.far <= self.near {
            return Err(CameraError::Validation(
                "far must be greater than near".to_owned(),
            ));
        }

        let mut cam = Camera {
            mode: self.mode,
            target,
            player_anchor: None,
            distance: self.distance,
            position,
            yaw: wrap_angle(self.yaw),
            pitch: self.pitch.clamp(-MAX_PITCH, MAX_PITCH),
            fov_y_deg: self.fov_y_deg,
            orthographic_height: self.orthographic_height,
            near: self.near,
            far: self.far,
        };
        if cam.mode == CameraMode::Orbit {
            cam.sync_orbit_position();
        }
        Ok(cam)
    }
}

fn wrap_angle(angle: f32) -> f32 {
    let two_pi = 2.0 * PI;
    let mut a = (angle + PI).rem_euclid(two_pi) - PI;
    if a <= -PI {
        a += two_pi;
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arch_111_heading_zero_faces_pos_z_and_positive_yaw_turns_ccw_from_above() {
        let mut cam = Camera {
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        };
        assert!((cam.forward() - Vec3::Z).length() < 1e-5);
        // Right-handed Y-up facing +Z has right = -X (left is +X).
        assert!((cam.right() - Vec3::NEG_X).length() < 1e-5);

        // Positive heading turns CCW seen from above (+Y): from +Z toward +X.
        cam.yaw = FRAC_PI_2;
        assert!((cam.forward() - Vec3::X).length() < 1e-5);
        assert!((cam.right() - Vec3::Z).length() < 1e-5);
    }

    #[test]
    fn orbit_pitch_and_zoom_respect_limits() {
        let mut cam = Camera::default();
        cam.rotate(0.0, 10.0);
        assert!((cam.pitch - MAX_PITCH).abs() < 1e-6);

        cam.rotate(0.0, -20.0);
        assert!((cam.pitch + MAX_PITCH).abs() < 1e-6);

        cam.zoom(1000.0);
        assert!((cam.distance - MIN_DISTANCE).abs() < 1e-6);

        cam.zoom(-1000.0);
        assert!((cam.distance - MAX_DISTANCE).abs() < 1e-6);
    }

    #[test]
    fn pan_moves_target_and_eye_together_in_orbit_mode() {
        let mut cam = Camera::default();
        let initial_eye = cam.eye();
        let initial_target = cam.target;
        let initial_offset = initial_eye - initial_target;

        cam.pan(100.0, -50.0);

        assert!((cam.target - initial_target).length() > 0.01);
        assert!(((cam.eye() - cam.target) - initial_offset).length() < 1e-5);
    }

    #[test]
    fn toggle_between_orbit_and_free_fly_preserves_eye_and_forward() {
        let mut cam = Camera::default();
        let eye_before = cam.eye();
        let fwd_before = cam.forward();

        cam.toggle_mode();
        assert_eq!(cam.mode, CameraMode::FreeFly);
        assert!((cam.eye() - eye_before).length() < 1e-5);
        assert!((cam.forward() - fwd_before).length() < 1e-5);

        cam.fly_move(1.0, 0.0, 0.0, 2.0, 0.5);
        let moved_eye = cam.eye();
        assert!(((moved_eye - eye_before) - fwd_before).length() < 1e-5);

        cam.toggle_mode();
        assert_eq!(cam.mode, CameraMode::Orbit);
        assert!((cam.eye() - moved_eye).length() < 1e-5);
        assert!((cam.forward() - fwd_before).length() < 1e-5);
    }

    #[test]
    fn frames_given_bounds_inside_view_frustum() {
        let mut cam = Camera::default();
        let bounds = Aabb::new(Vec3::new(10.0, 2.0, -4.0), Vec3::new(14.0, 8.0, 0.0));
        cam.frame_bounds(bounds);

        assert!((cam.target - bounds.center()).length() < 1e-5);
        assert!(cam.distance >= bounds.radius());

        let vp = cam.view_proj(16.0 / 9.0);
        let center_clip = vp.project_point3(bounds.center());
        assert!(center_clip.x.abs() < 1e-4);
        assert!(center_clip.y.abs() < 1e-4);
        assert!((0.0..=1.0).contains(&center_clip.z));
    }

    #[test]
    fn orthographic_projection_preserves_scale_at_any_depth() {
        let camera = Camera {
            orthographic_height: Some(4.0),
            near: 1.0,
            far: 9.0,
            ..Default::default()
        };
        let projection = camera.projection_matrix(2.0);
        for (point, expected) in [
            (Vec3::new(-4.0, -2.0, -1.0), Vec3::new(-1.0, -1.0, 0.0)),
            (Vec3::new(-4.0, -2.0, -9.0), Vec3::new(-1.0, -1.0, 1.0)),
            (Vec3::new(4.0, 2.0, -5.0), Vec3::new(1.0, 1.0, 0.5)),
        ] {
            assert!((projection.project_point3(point) - expected).length() < 1e-6);
        }
        let text = camera.to_toml_string().unwrap();
        assert_eq!(
            Camera::from_toml_str(&text).unwrap().orthographic_height,
            camera.orthographic_height
        );
        assert!(
            Camera::from_toml_str(&text.replace("orthographic_height = 4.0", "orthographic_height = 0.0"))
                .is_err()
        );
    }

    #[test]
    fn toml_round_trip_and_validation() {
        let mut cam = Camera {
            target: Vec3::new(1.5, 2.5, -3.25),
            distance: 12.0,
            yaw: 0.75,
            pitch: -0.25,
            ..Default::default()
        };
        cam.toggle_mode();
        cam.fly_move(0.5, -0.25, 0.1, 4.0, 1.0);

        let text = cam.to_toml_string().unwrap();
        let loaded = Camera::from_toml_str(&text).unwrap();

        assert_eq!(loaded.mode, CameraMode::FreeFly);
        assert!((loaded.eye() - cam.eye()).length() < 1e-4);
        assert!((loaded.yaw - cam.yaw).abs() < 1e-5);
        assert!((loaded.pitch - cam.pitch).abs() < 1e-5);
        assert!((loaded.fov_y_deg - cam.fov_y_deg).abs() < 1e-5);

        // Reject unknown fields and out-of-range parameters.
        assert!(Camera::from_toml_str(&format!("{text}\nextra_field = 1\n")).is_err());
        let bad_distance = text.replace("distance = 12.0", "distance = -5.0");
        assert!(Camera::from_toml_str(&bad_distance).is_err());
        let bad_near = text.replace("near = 0.05", "near = 0.0");
        assert!(Camera::from_toml_str(&bad_near).is_err());
    }

    /// ARCH-121: a camera file round-trips through `save_file` and `load_file`; a file over the size bound, a
    /// missing file and each invalid field are refused with their own error, and a loaded heading is wrapped into
    /// (-π, π].
    #[test]
    fn arch_121_camera_files_round_trip_and_bad_files_are_refused() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("camera.toml");
        let camera = Camera {
            target: Vec3::new(2.0, 1.0, -3.0),
            distance: 7.5,
            yaw: 0.5,
            pitch: 0.25,
            fov_y_deg: 60.0,
            ..Default::default()
        };
        camera.save_file(&path).unwrap();
        let loaded = Camera::load_file(&path).unwrap();
        assert_eq!(loaded.mode, CameraMode::Orbit);
        assert!((loaded.eye() - camera.eye()).length() < 1e-4);
        assert!((loaded.target - camera.target).length() < 1e-6);
        assert_eq!(loaded.distance, camera.distance);
        assert_eq!(loaded.fov_y_deg, camera.fov_y_deg);

        let missing = folder.path().join("missing.toml");
        assert!(matches!(Camera::load_file(&missing), Err(CameraError::Io { .. })));
        assert!(matches!(
            camera.save_file(&folder.path().join("no-folder").join("camera.toml")),
            Err(CameraError::Io { .. })
        ));

        // One byte over the bound is refused before it is read; the bound itself is not.
        let text = camera.to_toml_string().unwrap();
        let padded = |bytes: u64| format!("{text}{}", "#".repeat(bytes as usize - text.len() - 1) + "\n");
        fs::write(&path, padded(MAX_CAMERA_FILE_BYTES)).unwrap();
        assert!(Camera::load_file(&path).is_ok());
        fs::write(&path, padded(MAX_CAMERA_FILE_BYTES + 1)).unwrap();
        match Camera::load_file(&path) {
            Err(CameraError::Validation(message)) => assert!(message.contains("exceeds"), "{message}"),
            other => panic!("an oversized file was not refused: {other:?}"),
        }

        let valid = "mode = \"orbit\"\nposition = [0.0, 1.0, -5.0]\ntarget = [0.0, 1.0, 0.0]\nup = [0.0, 1.0, 0.0]\n\
                     distance = 5.0\nyaw = 0.0\npitch = 0.0\nfov_y_deg = 45.0\nnear = 0.05\nfar = 100.0\n";
        assert!(Camera::from_toml_str(valid).is_ok());
        let with = |key: &str, value: &str| {
            let mut found = false;
            let edited: Vec<_> = valid
                .lines()
                .map(|line| {
                    if line.starts_with(&format!("{key} = ")) {
                        found = true;
                        format!("{key} = {value}")
                    } else {
                        line.to_owned()
                    }
                })
                .collect();
            assert!(found, "{key} is in the file");
            Camera::from_toml_str(&edited.join("\n"))
        };
        for (key, value, message) in [
            ("position", "[nan, 0.0, 0.0]", "must be finite vectors"),
            ("target", "[0.0, inf, 0.0]", "must be finite vectors"),
            ("up", "[0.0, 0.0, 0.0]", "up vector must be non-zero"),
            ("distance", "1001.0", "distance must be in"),
            ("yaw", "nan", "yaw and pitch must be finite"),
            ("pitch", "inf", "yaw and pitch must be finite"),
            ("fov_y_deg", "0.5", "fov_y_deg must be in"),
            ("fov_y_deg", "176.0", "fov_y_deg must be in"),
            ("near", "-1.0", "near must be positive"),
            ("far", "0.01", "far must be greater than near"),
        ] {
            match with(key, value) {
                Err(CameraError::Validation(error)) => {
                    assert!(error.contains(message), "{key} = {value}: {error}")
                }
                other => panic!("{key} = {value} was not refused: {other:?}"),
            }
        }
        // The bounds themselves are valid.
        assert!(with("fov_y_deg", "175.0").is_ok());
        assert!(with("distance", "1000.0").is_ok());

        // A heading of -π wraps to π; one past a full turn wraps back into range.
        let wrapped = with("yaw", &format!("{}", -PI)).unwrap();
        assert_eq!(wrapped.yaw, PI);
        let wrapped = with("yaw", &format!("{}", 0.5 + 2.0 * PI)).unwrap();
        assert!((wrapped.yaw - 0.5).abs() < 1e-5, "{}", wrapped.yaw);
        // A pitch past the limit is clamped.
        assert_eq!(with("pitch", "3.0").unwrap().pitch, MAX_PITCH);
    }

    /// The effect runtime's camera is the viewer camera's eye, look-at point and orthonormal camera basis, with the
    /// view direction as camera -z; applying it to another camera restores the same view.
    #[test]
    fn effect_camera_round_trips_the_view() {
        let camera = Camera {
            target: Vec3::new(4.0, 1.5, -2.0),
            distance: 9.0,
            yaw: -2.2,
            pitch: 0.4,
            ..Default::default()
        };
        let effect = camera.effect_camera();
        assert!((effect.eye - camera.eye()).length() < 1e-5);
        assert!((effect.look_at - camera.target).length() < 1e-5);
        assert!((effect.direction - camera.forward()).length() < 1e-6);
        assert!((effect.rotation.z_axis + camera.forward()).length() < 1e-5);
        assert!((effect.rotation.x_axis - camera.right()).length() < 1e-5);
        assert!((effect.rotation.y_axis - camera.up()).length() < 1e-5);
        assert!((effect.rotation.determinant() - 1.0).abs() < 1e-5);
        assert_eq!(effect.near, camera.near);
        assert_eq!(effect.far, camera.far);
        assert!((effect.vertical_fov - camera.fov_y_deg.to_radians()).abs() < 1e-6);

        let mut applied = Camera::default();
        applied.apply_effect_camera(effect);
        assert!((applied.yaw - camera.yaw).abs() < 1e-5, "{}", applied.yaw);
        assert!((applied.pitch - camera.pitch).abs() < 1e-5, "{}", applied.pitch);
        assert!((applied.distance - camera.distance).abs() < 1e-4);
        assert!((applied.target - camera.target).length() < 1e-5);
        assert!((applied.eye() - camera.eye()).length() < 1e-4);

        // An effect camera whose eye is its look-at point keeps the heading and moves the camera there.
        let mut still = camera.clone();
        let point = Vec3::new(1.0, 2.0, 3.0);
        still.apply_effect_camera(cs_world::effects::EffectCamera {
            eye: point,
            look_at: point,
            ..effect
        });
        assert_eq!(
            (still.yaw, still.pitch, still.distance),
            (camera.yaw, camera.pitch, camera.distance)
        );
        assert_eq!((still.position, still.target), (point, point));
    }
}
