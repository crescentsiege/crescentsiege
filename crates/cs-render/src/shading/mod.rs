//! Scene inputs and vertex layout for the classic shading model.

mod camera;

use cs_profile::Profile;
use cs_profile::engine::render::{DEFAULT_NORMALIZE_NORMALS, LIGHT_LIMIT, NORMALIZE_NORMALS};

pub use cs_profile::engine::render::{MAX_LIGHTS, register_shading as register_profile};

pub(crate) use camera::sphere_visible;
pub use camera::{Camera, CameraError, CameraSettings, VisibilitySettings};
pub use glam::{Mat4, Vec3};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightingSettings {
    pub normalize_normals: bool,
    light_limit: usize,
}

impl Default for LightingSettings {
    fn default() -> Self {
        Self {
            normalize_normals: DEFAULT_NORMALIZE_NORMALS,
            light_limit: MAX_LIGHTS,
        }
    }
}

impl LightingSettings {
    pub fn from_profile(profile: &Profile) -> Self {
        Self {
            normalize_normals: profile
                .bool(NORMALIZE_NORMALS)
                .unwrap_or(DEFAULT_NORMALIZE_NORMALS),
            light_limit: profile
                .int(LIGHT_LIMIT)
                .and_then(|value| usize::try_from(value).ok())
                .unwrap_or(MAX_LIGHTS)
                .min(MAX_LIGHTS),
        }
    }

    /// Uses the scene's light order and truncates at the profile limit.
    pub fn active_lights(self, lights: &[Light]) -> &[Light] {
        let count = lights.len().min(self.light_limit);
        lights.split_at(count).0
    }
}

#[derive(Debug, Clone, Copy)]
pub enum LightKind {
    /// Direction the light travels, in world space.
    Directional { direction: Vec3 },
    Point {
        position: Vec3,
        range: f32,
        attenuation: [f32; 3],
    },
    Spot {
        position: Vec3,
        direction: Vec3,
        range: f32,
        attenuation: [f32; 3],
        /// Full cone angles in radians, inner <= outer.
        inner: f32,
        outer: f32,
        falloff: f32,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct Light {
    pub kind: LightKind,
    pub diffuse: [f32; 3],
    pub specular: [f32; 3],
    pub ambient: [f32; 3],
}

#[derive(Debug, Clone, Copy)]
pub enum FogMode {
    Linear { start: f32, end: f32 },
    Exp { density: f32 },
    Exp2 { density: f32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FogMeasure {
    Depth,
    Range,
}

#[derive(Debug, Clone, Copy)]
pub struct Fog {
    pub mode: FogMode,
    pub measure: FogMeasure,
    pub colour: [f32; 3],
}

/// Uniform scene inputs. Light selection is per primitive.
#[derive(Debug, Clone, Copy)]
pub struct Scene {
    pub camera: Camera,
    pub ambient: [f32; 3],
    pub fog: Option<Fog>,
    pub lighting: LightingSettings,
}

/// Classic vertex attributes in shader location order 0 through 5. Populate absent normals with
/// zero, absent normal scales with 1, absent UVs with zero and absent colours with opaque white.
/// Mesh uploaders can also provide their own buffer layout at pipeline creation.
#[derive(Debug, Clone, Copy)]
pub struct Vertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub normal_scale: f32,
    pub uv0: [f32; 2],
    pub uv1: [f32; 2],
    pub colour: [f32; 4],
}

impl Default for Vertex {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            normal: [0.0; 3],
            normal_scale: 1.0,
            uv0: [0.0; 2],
            uv1: [0.0; 2],
            colour: [1.0; 4],
        }
    }
}

impl Vertex {
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: 60,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![
            0 => Float32x3, 1 => Float32x3, 2 => Float32,
            3 => Float32x2, 4 => Float32x2, 5 => Float32x4
        ],
    };

    pub fn to_bytes(self) -> [u8; 60] {
        let [px, py, pz] = self.position;
        let [nx, ny, nz] = self.normal;
        let [u0, v0] = self.uv0;
        let [u1, v1] = self.uv1;
        let [r, g, b, a] = self.colour;
        let mut bytes = [0; 60];
        for (out, value) in bytes.as_chunks_mut::<4>().0.iter_mut().zip([
            px,
            py,
            pz,
            nx,
            ny,
            nz,
            self.normal_scale,
            u0,
            v0,
            u1,
            v1,
            r,
            g,
            b,
            a,
        ]) {
            *out = value.to_le_bytes();
        }
        bytes
    }
}

pub(crate) fn normal_matrix(model: Mat4) -> Mat4 {
    let inverse_transpose = model.inverse().transpose();
    if inverse_transpose.is_finite() {
        inverse_transpose
    } else {
        Mat4::ZERO
    }
}
