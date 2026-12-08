use std::time::Duration;

use cs_formats::mesh::Pass;
use cs_formats::shape::{
    CullSettings, CullView, EvaluationError, Matrix, ShapeAsset, ShapePose, SwayState, Transform, VisiblePart,
};
use cs_profile::Profile;
use cs_world::zone::PlacedObject;
use glam::{DMat4, DQuat, Mat4, Vec3};

use crate::material::{Material, MaterialClock, MaterialTextures, MaterialViews};
use crate::mesh::{GpuPrimitive, MeshDraw, MeshHandle, MeshProfileSettings, ProgressiveInstance};
use crate::passes::{ClassicFrame, Draw, DrawKind, DrawRange, IndexDraw};
use crate::shading::{Camera, CameraSettings, VisibilitySettings, normal_matrix};
use crate::{GpuDevice, RenderError, TextureCache};

/// The decoded shape and its shared GPU geometry and material assets.
#[derive(Debug)]
pub struct ShapeResources {
    shape: ShapeAsset,
    mesh: MeshHandle,
    textures: Vec<MaterialTextures>,
    static_pose: bool,
}

impl ShapeResources {
    /// The decoded shape and mesh handle must come from the same glTF asset. The mesh can be loading.
    pub fn new(
        shape: ShapeAsset,
        mesh: MeshHandle,
        textures: &mut TextureCache,
    ) -> Result<Self, cs_pack_core::AssetIdError> {
        let textures = shape
            .mesh_asset()
            .materials()
            .iter()
            .map(|material| MaterialTextures::load(material, textures))
            .collect::<Result<_, _>>()?;
        let static_pose = shape.animation().is_none()
            && shape
                .parts()
                .iter()
                .all(|part| !part.behavior.face_camera_y && part.behavior.sway.is_none());
        Ok(Self {
            shape,
            mesh,
            textures,
            static_pose,
        })
    }

    pub fn shape(&self) -> &ShapeAsset {
        &self.shape
    }

    /// Geometry for an already posed shape part, independently of its base material.
    pub(crate) fn part_geometry(&self, part: usize) -> Option<(&MeshHandle, usize)> {
        Some((&self.mesh, self.shape.parts().get(part)?.mesh))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ShapeRenderSettings {
    pub vertical_fov: f32,
    pub visibility: VisibilitySettings,
    pub mesh: MeshProfileSettings,
}

impl Default for ShapeRenderSettings {
    fn default() -> Self {
        Self {
            vertical_fov: CameraSettings::default().fov_y,
            visibility: VisibilitySettings::default(),
            mesh: MeshProfileSettings::default(),
        }
    }
}

impl ShapeRenderSettings {
    pub fn from_profile(profile: &Profile) -> Self {
        Self {
            vertical_fov: CameraSettings::from_profile(profile).fov_y,
            visibility: VisibilitySettings::from_profile(profile),
            mesh: MeshProfileSettings::from_profile(profile),
        }
    }
}

pub(in crate::world) struct ShapeRenderView {
    camera: Camera,
    planes: [[f32; 4]; 6],
    lengths: [f64; 6],
    valid: bool,
}

impl ShapeRenderView {
    pub(in crate::world) fn new(camera: Camera) -> Self {
        let rows = (camera.projection * camera.view).transpose();
        let (x, y, z, w) = (rows.x_axis, rows.y_axis, rows.z_axis, rows.w_axis);
        let planes = [w + x, w - x, w + y, w - y, z, w - z].map(|plane| plane.to_array());
        let lengths = planes.map(|[a, b, c, _]| f64::from(a).hypot(f64::from(b)).hypot(f64::from(c)));
        let valid = camera.eye.is_finite()
            && camera.far.is_finite()
            && camera.far >= 0.0
            && planes
                .iter()
                .zip(lengths)
                .all(|(plane, length)| length != 0.0 && plane.iter().all(|value| value.is_finite()));
        Self {
            camera,
            planes,
            lengths,
            valid,
        }
    }

    fn outside(&self, [x, y, z]: [f64; 3], radius: f64) -> bool {
        self.planes.iter().zip(self.lengths).any(|(plane, length)| {
            let [a, b, c, d] = plane.map(f64::from);
            a * x + b * y + c * z + d < -radius * length
        })
    }
}

/// MESH-045 distance arithmetic, kept in the same order as ShapePose::visible_parts.
fn distance([x, y, z]: [f64; 3], [a, b, c]: [f64; 3]) -> f64 {
    (x - a).hypot(y - b).hypot(z - c)
}

#[derive(Debug)]
struct StaticPose {
    pose: ShapePose,
    models: Vec<(Mat4, Mat4)>,
    radius: f64,
    origin: [f64; 3],
}

impl StaticPose {
    fn new(shape: &ShapeAsset, placement: Transform, camera: Camera) -> Result<Self, EvaluationError> {
        let pose = shape.evaluate(0.0, placement, camera.eye.to_array(), |_| 0.0)?;
        let models = pose
            .parts()
            .iter()
            .map(|part| {
                let model = matrix(part.matrix).as_mat4();
                (model, normal_matrix(model))
            })
            .collect();
        let bounds = shape.bounds();
        let radius = distance(bounds.min.map(f64::from), bounds.max.map(f64::from)) * 0.5;
        let [_, _, _, [x, y, z, _]] = pose.root_matrix().columns();
        Ok(Self {
            pose,
            models,
            radius,
            origin: [x, y, z],
        })
    }

    fn visible_parts<'a>(
        &'a self,
        view: &'a ShapeRenderView,
        fov: f32,
        cull: CullSettings,
    ) -> Result<impl Iterator<Item = VisiblePart> + 'a, EvaluationError> {
        let fov = f64::from(fov);
        if !view.valid || !(0.0 < fov && fov < std::f64::consts::PI) {
            return Err(EvaluationError::Camera);
        }
        let far_factor = f64::from(cull.shape_far_factor);
        let sphere_factor = f64::from(cull.shape_sphere_factor);
        if ![far_factor, sphere_factor]
            .into_iter()
            .all(|value| value.is_finite() && value >= 0.0)
        {
            return Err(EvaluationError::Culling);
        }
        let eye = view.camera.eye.to_array().map(f64::from);
        let scale = self.pose.largest_scale();
        let far = f64::from(view.camera.far);
        let culled = distance(eye, self.origin) > far + self.radius * scale * far_factor
            || (!cull.never_culled
                && view.outside(self.pose.bounds_center(), self.pose.frustum_radius(cull)));
        Ok((!culled)
            .then_some(self.pose.parts())
            .into_iter()
            .flatten()
            .enumerate()
            .filter(|(_, part)| !view.outside(part.center, part.radius))
            .map(move |(part, pose)| VisiblePart {
                part,
                detail: if scale == 0.0 {
                    f32::INFINITY
                } else {
                    (distance(eye, pose.center) * fov / scale) as f32
                },
            }))
    }
}

#[derive(Debug, Default)]
struct Part {
    model: Option<(Mat4, Mat4)>,
    progressive: Vec<Option<ProgressiveInstance>>,
}

#[derive(Debug)]
pub(in crate::world) struct ShapeInstance<'a> {
    asset: &'a ShapeResources,
    seed: u64,
    // The evaluator needs the root phase for billboard scale and the swaying part pose.
    // ZoneObjects advances and resets it at the same boundaries as PlacedObjects.
    time: f64,
    sway: Vec<SwayState>,
    clocks: Vec<MaterialClock>,
    parts: Vec<Part>,
    mesh_settings: MeshProfileSettings,
    static_pose: Option<StaticPose>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::world) enum ShapeVisibility {
    Culled,
    Visible,
    Drawable,
}

impl<'a> ShapeInstance<'a> {
    pub(in crate::world) fn new(asset: &'a ShapeResources, seed: u64) -> Self {
        let mut instance = Self {
            asset,
            seed,
            time: 0.0,
            sway: Vec::new(),
            clocks: vec![MaterialClock::default(); asset.textures.len()],
            parts: Vec::new(),
            mesh_settings: MeshProfileSettings::default(),
            static_pose: None,
        };
        instance.reset();
        instance
    }

    pub(in crate::world) fn reset(&mut self) {
        self.time = 0.0;
        self.sway = (0..self.asset.shape.parts().len())
            .map(|index| SwayState::new(self.seed.rotate_left(32) ^ index as u64))
            .collect();
        self.clocks.fill(MaterialClock::default());
        for part in &mut self.parts {
            part.model = None;
        }
    }

    pub(in crate::world) fn prepare(
        &mut self,
        gpu: &GpuDevice,
        render: &ShapeRenderView,
        settings: ShapeRenderSettings,
        elapsed: Duration,
        transform: Transform,
        object: Option<&PlacedObject<'_>>,
    ) -> Result<ShapeVisibility, EvaluationError> {
        for part in &mut self.parts {
            part.model = None;
        }
        let shape = &self.asset.shape;
        let camera = render.camera;
        if let Some(animation) = shape.animation().filter(|animation| animation.duration() > 0.0) {
            self.time = (self.time + elapsed.as_secs_f64()).rem_euclid(animation.duration());
        }
        for (state, part) in self.sway.iter_mut().zip(shape.parts()) {
            if let Some(sway) = part.behavior.sway {
                *state = sway.advance(*state, elapsed.as_secs_f64())?;
            }
        }
        for (clock, textures) in self.clocks.iter_mut().zip(&self.asset.textures) {
            clock.advance(elapsed, textures);
        }
        let fixed = self.asset.static_pose && object.is_some_and(|object| !object.placement().flags.movable);
        let dynamic = if fixed {
            if self.static_pose.is_none() {
                self.static_pose = Some(StaticPose::new(shape, transform, camera)?);
            }
            None
        } else {
            let sway = |index| {
                self.sway
                    .get(index)
                    .map_or(0.0, |state: &SwayState| state.factor())
            };
            let eye = camera.eye.to_array();
            Some(if object.is_some() {
                shape.evaluate(self.time, transform, eye, sway)?
            } else {
                // A bird's flight replaces its shape root's translation and rotation.
                shape.evaluate_with_root_placement(self.time, transform, eye, sway)?
            })
        };
        let never_culled = object.is_some_and(|object| object.placement().flags.never_culled);
        let view = CullView {
            far_distance: camera.far,
            vertical_fov: settings.vertical_fov,
            frustum: &render.planes,
        };
        let cull = CullSettings {
            shape_far_factor: settings.visibility.shape_far_factor,
            shape_sphere_factor: settings.visibility.shape_sphere_factor,
            shape_sphere_scale: settings.visibility.shape_sphere_scale,
            never_culled,
        };

        // A turned part can move its mesh centre. Use shape culling alone first for a moving
        // placement, then test the posed part spheres below. Other shapes share the evaluator's
        // complete MESH-045 traversal with the viewer.
        let movable = object.filter(|object| object.placement().flags.movable);
        let view = if let Some(pose) = dynamic.as_ref().filter(|_| movable.is_some()) {
            if !pose.shape_visible(view, cull)? {
                return Ok(ShapeVisibility::Culled);
            }
            CullView { frustum: &[], ..view }
        } else {
            view
        };
        let static_pose = self.static_pose.as_ref().filter(|_| fixed);
        let static_parts = static_pose
            .map(|pose| pose.visible_parts(render, settings.vertical_fov, cull))
            .transpose()?;
        let dynamic_parts = dynamic
            .as_ref()
            .map(|pose| pose.visible_parts(view, cull))
            .transpose()?;
        let visible = static_parts
            .into_iter()
            .flatten()
            .chain(dynamic_parts.into_iter().flatten());
        let Some(asset) = self.asset.mesh.asset() else {
            return Ok(ShapeVisibility::Culled);
        };
        self.mesh_settings = settings.mesh;

        let mut visibility = ShapeVisibility::Culled;
        for visible in visible {
            let index = visible.part;
            let Some(part) = shape.parts().get(index) else {
                continue;
            };
            let Some((mesh, material)) = asset
                .meshes
                .get(part.mesh)
                .zip(asset.materials.get(part.material))
            else {
                continue;
            };
            let mut detail = visible.detail;
            let (model, normal) = if let Some(model) = static_pose.and_then(|pose| pose.models.get(index)) {
                *model
            } else if let Some((pose, part_pose)) = dynamic
                .as_ref()
                .and_then(|pose| Some((pose, pose.parts().get(index)?)))
            {
                let mut model = matrix(part_pose.matrix);
                if let Some(object) = movable {
                    if let Some(rotation) = object.part_rotation(index) {
                        model *= DMat4::from_quat(DQuat::from_axis_angle(
                            rotation.axis.as_dvec3(),
                            rotation.angle,
                        ));
                    }
                    let center = model.transform_point3(Vec3::from_array(mesh.bounds.center()).as_dvec3());
                    if !camera.sphere_visible(center.as_vec3(), part_pose.radius as f32) {
                        continue;
                    }
                    let scale = pose.largest_scale();
                    detail = if scale > 0.0 {
                        (camera.eye.as_dvec3().distance(center) * f64::from(settings.vertical_fov) / scale)
                            as f32
                    } else {
                        f32::INFINITY
                    };
                }
                let model = model.as_mat4();
                (model, normal_matrix(model))
            } else {
                continue;
            };
            if !model.is_finite() {
                return Err(EvaluationError::Transform);
            }
            if self.parts.len() <= index {
                self.parts.resize_with(index + 1, Part::default);
            }
            if let Some(state) = self.parts.get_mut(index) {
                state.model = Some((model, normal));
                if visibility == ShapeVisibility::Culled {
                    visibility = ShapeVisibility::Visible;
                }
                if state.progressive.is_empty() {
                    state
                        .progressive
                        .extend(mesh.primitives.iter().enumerate().map(|(primitive, _)| {
                            ProgressiveInstance::new(&self.asset.mesh, part.mesh, primitive)
                        }));
                }
                for (primitive, progressive) in mesh.primitives.iter().zip(&mut state.progressive) {
                    if let Some(progressive) = progressive.as_mut() {
                        progressive.set_distance(detail);
                        progressive.update(gpu.queue());
                    }
                    if bindings(primitive, progressive.as_ref(), material, settings.mesh).is_some() {
                        visibility = ShapeVisibility::Drawable;
                    }
                }
            }
        }
        Ok(visibility)
    }

    pub(in crate::world) fn for_each_triangle(&self, emit: &mut impl FnMut([Vec3; 3])) {
        self.for_each_pick_triangle(&mut |vertices, _| emit(vertices));
    }

    pub(super) fn for_each_pick_triangle(&self, emit: &mut impl FnMut([Vec3; 3], bool)) {
        let Some(gpu_mesh) = self.asset.mesh.asset() else {
            return;
        };
        let source = self.asset.shape.mesh_asset();
        for (part, state) in self.asset.shape.parts().iter().zip(&self.parts) {
            let Some((model, mesh, gpu, material)) = state
                .model
                .zip(source.meshes().get(part.mesh))
                .zip(gpu_mesh.meshes.get(part.mesh))
                .zip(gpu_mesh.materials.get(part.material))
                .map(|((((model, _), mesh), gpu), material)| (model, mesh, gpu, material))
            else {
                continue;
            };
            for ((primitive, gpu), progressive) in mesh
                .primitives
                .iter()
                .zip(&gpu.primitives)
                .zip(&state.progressive)
            {
                if bindings(gpu, progressive.as_ref(), material, self.mesh_settings).is_some() {
                    let active = progressive.as_ref().map(|p| p.state().active_indices());
                    crate::world::debug::mesh_triangles(
                        &primitive.positions,
                        &primitive.indices,
                        active,
                        model,
                        &mut |vertices| emit(vertices, material.two_sided),
                    );
                }
            }
        }
    }

    pub(in crate::world) fn submit<'frame>(
        &'frame self,
        frame: &mut ClassicFrame<'frame>,
    ) -> Result<(), RenderError> {
        let Some(gpu_mesh) = self.asset.mesh.asset() else {
            return Ok(());
        };
        for (part, state) in self.asset.shape.parts().iter().zip(&self.parts) {
            let Some((((model, normal), mesh), material)) = state
                .model
                .zip(gpu_mesh.meshes.get(part.mesh))
                .zip(gpu_mesh.materials.get(part.material))
            else {
                continue;
            };
            let textures = self
                .asset
                .textures
                .get(part.material)
                .zip(self.clocks.get(part.material))
                .map_or_else(MaterialViews::default, |(textures, clock)| textures.views(clock));
            for (primitive, progressive) in mesh.primitives.iter().zip(&state.progressive) {
                let Some(binding) = bindings(primitive, progressive.as_ref(), material, self.mesh_settings)
                else {
                    continue;
                };
                let range = binding
                    .indices
                    .map_or(DrawRange::Vertices(binding.vertices), |index| {
                        DrawRange::Indices(IndexDraw {
                            buffer: index.buffer.slice(..),
                            format: index.format,
                            range: index.range,
                            base_vertex: 0,
                        })
                    });
                frame.submit_with_normal(
                    Draw {
                        vertices: binding.vertex_buffer.slice(..),
                        range,
                        material,
                        textures: &textures,
                        model,
                        sort_position: model.transform_point3(Vec3::from_array(primitive.bounds.center())),
                        lights: &[],
                        kind: DrawKind::Shape,
                    },
                    normal,
                )?;
            }
        }
        Ok(())
    }
}

fn matrix(matrix: Matrix) -> DMat4 {
    DMat4::from_cols_array_2d(&matrix.columns())
}

pub(crate) fn bindings<'a>(
    primitive: &'a GpuPrimitive,
    progressive: Option<&'a ProgressiveInstance>,
    material: &Material,
    settings: MeshProfileSettings,
) -> Option<MeshDraw<'a>> {
    match progressive {
        Some(detail) if material.pass() == Pass::Opaque => detail.opaque_draw(settings),
        Some(detail) => detail.draw(),
        None => Some(primitive.draw()),
    }
}
