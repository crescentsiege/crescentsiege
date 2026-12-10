//! Static mesh instances and evaluated shape parts.

use std::time::Duration;

use cs_formats::gltf::{CS_COLLISION, Gltf, Node};
use cs_formats::mesh::collision::{CollisionAsset, CollisionKind};
use cs_formats::mesh::{Blend, BlendFactor, Bounds, ColourOp, Material, MeshAsset};
use cs_formats::shape::{CullSettings, CullView, ShapeAsset, SwayState, Transform};
use cs_pack_core::{AssetId, AssetKind};
use cs_render::material::MaterialViews;
use cs_render::mesh::{MeshDraw, MeshHandle, ProgressiveInstance};
use cs_render::passes::{ClassicFrame, Draw, DrawKind, DrawRange, IndexDraw};
use cs_world::effects::random::{Pcg32, streams};
use glam::{Mat4, Quat, Vec3, Vec4};

use crate::assets::{Assets, Result, Textures};
use crate::scene::camera::Aabb;
use crate::scene::debug_draw::{CLIMB, Lines, SOLID};
use crate::scene::draw::{Placement, View};

#[derive(Debug)]
enum MeshSource {
    Mesh(Box<MeshAsset>),
    Shape(Box<ShapeAsset>),
}

impl MeshSource {
    fn mesh(&self) -> &MeshAsset {
        match self {
            Self::Mesh(mesh) => mesh,
            Self::Shape(shape) => shape.mesh_asset(),
        }
    }
}

#[derive(Debug)]
struct Instance {
    mesh: usize,
    model: Mat4,
    progressive: Vec<Option<ProgressiveInstance>>,
}

#[derive(Debug)]
pub struct Geometry {
    source: MeshSource,
    handle: MeshHandle,
    instances: Vec<Instance>,
    textures: Vec<Textures>,
    collision_colours: Vec<[f32; 3]>,
    bounds: Aabb,
    sway: Vec<SwayState>,
    /// The sway draws (MESH-042): ENG-100's sway stream, seeded with the assets' presentation seed.
    sway_random: Pcg32,
    time: Duration,
    opacity: f32,
}

impl Geometry {
    pub fn load(assets: &mut Assets, id: &AssetId) -> Result<Self> {
        Self::load_mesh(assets, id, false)
    }

    pub(super) fn load_bundle(assets: &mut Assets, id: &AssetId) -> Result<Self> {
        Self::load_mesh(assets, id, true)
    }

    fn load_mesh(assets: &mut Assets, id: &AssetId, asynchronous: bool) -> Result<Self> {
        let bytes = assets.read(id.as_str(), AssetKind::Mesh)?;
        let gltf = Gltf::from_slice(&bytes)?;
        let mut collision_colours = Vec::new();
        let source = if cs_formats::shape::is_shape(gltf.document()) {
            MeshSource::Shape(Box::new(ShapeAsset::from_gltf(gltf)?))
        } else {
            if gltf
                .document()
                .meshes
                .iter()
                .flat_map(|mesh| &mesh.primitives)
                .any(|p| p.extensions.contains_key(CS_COLLISION))
            {
                let collision = CollisionAsset::from_gltf(gltf.clone())?;
                collision_colours.extend(collision.meshes().map(|mesh| collision_colour(mesh.kind)));
            }
            MeshSource::Mesh(Box::new(MeshAsset::from_gltf(gltf)?))
        };
        let handle = if asynchronous {
            assets.request_mesh(id.clone())?
        } else {
            assets.mesh(id.clone())?
        };
        let mut textures = Vec::new();
        let mut sway = Vec::new();
        let nodes = match &source {
            MeshSource::Mesh(mesh) => mesh_nodes(mesh)?,
            MeshSource::Shape(shape) => {
                sway.resize(shape.parts().len(), SwayState::new());
                shape
                    .parts()
                    .iter()
                    .map(|part| (part.mesh, Mat4::from_translation(part.pivot.into())))
                    .collect()
            }
        };
        for material in source.mesh().materials() {
            textures.push(Textures::load(material, assets)?);
        }
        let mut instances = Vec::new();
        let mut bounds = None;
        for (mesh, model) in nodes {
            let geometry = source
                .mesh()
                .meshes()
                .get(mesh)
                .ok_or("mesh node index is out of range")?;
            merge_bounds(&mut bounds, transformed_bounds(geometry.bounds, model)?);
            instances.push(Instance {
                mesh,
                model,
                progressive: geometry
                    .primitives
                    .iter()
                    .enumerate()
                    .map(|(i, _)| ProgressiveInstance::new(&handle, mesh, i))
                    .collect(),
            });
        }
        if let MeshSource::Shape(shape) = &source {
            bounds = Some(transformed_bounds(
                shape.bounds(),
                shape_matrix(shape.bind_transform().matrix()?),
            )?);
        }
        let bounds = bounds.ok_or("mesh asset has no drawable instances")?;
        Ok(Self {
            source,
            handle,
            instances,
            textures,
            collision_colours,
            bounds,
            sway,
            sway_random: Pcg32::new(assets.presentation_seed, streams::SWAY),
            time: Duration::ZERO,
            opacity: 1.0,
        })
    }

    pub(super) fn set_bundle_opacity(&mut self, opacity: f32) {
        self.opacity = opacity;
    }

    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(super) fn opacity(&self) -> f32 {
        self.opacity
    }

    pub(super) fn bundle_ready(&self) -> bool {
        self.handle.asset().is_some()
    }

    pub fn check(&self) -> Result<()> {
        self.textures.iter().try_for_each(Textures::check)
    }

    pub fn is_shape(&self) -> bool {
        matches!(self.source, MeshSource::Shape(_))
    }

    pub(super) fn bundle_hit(
        &self,
        placement: Placement,
        ray: cs_world::collision::Ray,
    ) -> Option<cs_world::collision::Hit> {
        let MeshSource::Shape(shape) = &self.source else {
            return None;
        };
        let collision = shape.collision(CollisionKind::Solid)?;
        let mesh = shape.collision_mesh(collision.mesh)?;
        let pose = shape
            .evaluate(
                self.time.as_secs_f64(),
                Transform {
                    translation: placement.position.into(),
                    rotation: placement.rotation().into(),
                    scale: placement.scale.into(),
                },
                ray.origin.into(),
                |_| 0.0,
            )
            .ok()?;
        let matrix = shape_matrix(collision.world_matrix(&pose));
        mesh.geometry
            .primitives
            .iter()
            .flat_map(|part| {
                let indices = if matches!(part.indices, cs_formats::mesh::Indices::None) {
                    (0..part.positions.len() as u32).collect()
                } else {
                    part.indices.to_u32()
                };
                let triangles = indices.as_chunks::<3>().0.to_vec();
                triangles.into_iter().filter_map(move |[a, b, c]| {
                    let point = |i| {
                        part.positions
                            .get(i as usize)
                            .map(|point| matrix.transform_point3((*point).into()))
                    };
                    ray.hit(
                        [point(a)?, point(b)?, point(c)?],
                        cs_world::collision::FaceTest::TwoSided,
                        0.0,
                    )
                })
            })
            .min_by(|a, b| a.t.total_cmp(&b.t))
    }

    pub fn bounds(&self) -> Aabb {
        self.bounds
    }

    /// The sway generator (ENG-100's sway stream) as it stands.
    #[cfg(test)]
    #[cfg(feature = "gpu")]
    pub(crate) fn sway_random(&self) -> &Pcg32 {
        &self.sway_random
    }

    pub fn prepare(
        &mut self,
        assets: &Assets,
        view: &View,
        placement: Placement,
        shape_time: Option<f64>,
        lines: &mut Lines,
    ) -> Result<MeshFrame> {
        let dt = view.elapsed;
        self.time = if view.fixed {
            dt
        } else {
            self.time.saturating_add(dt)
        };
        let asset = self.handle.asset().ok_or("GPU mesh did not finish loading")?;
        let default = Material::default();
        let mut draws = Vec::new();
        let mut bounds = None;
        let views = self
            .textures
            .iter_mut()
            .map(|t| t.views(dt, view.fixed))
            .collect::<Vec<_>>();
        let placement_matrix = placement.matrix();
        let mut shape_parts = Vec::new();
        if let MeshSource::Shape(shape) = &self.source {
            // A fixed view draws every frame from the start: the sway at rest and the stream unadvanced.
            let mut fixed_random = view.fixed.then(|| self.sway_random.clone());
            let random = fixed_random.as_mut().unwrap_or(&mut self.sway_random);
            for (state, part) in self.sway.iter_mut().zip(shape.parts()) {
                if let Some(sway) = part.behavior.sway {
                    if view.fixed {
                        *state = SwayState::new();
                    }
                    *state = sway.advance(*state, dt.as_secs_f64(), &mut || random.word64())?;
                }
            }
            let pose = shape.evaluate(
                shape_time.unwrap_or(self.time.as_secs_f64()),
                Transform {
                    translation: placement.position.into(),
                    rotation: placement.rotation().into(),
                    scale: placement.scale.into(),
                },
                view.camera.eye.into(),
                |i| self.sway.get(i).map_or(0.0, |s| s.factor()),
            )?;
            shape_parts = pose
                .parts()
                .iter()
                .map(|part| (shape_matrix(part.matrix), view.full_detail.then_some(0.0)))
                .collect();
            if !view.full_detail {
                let frustum = frustum_planes(view.clip());
                let visible = pose.visible_parts(
                    CullView {
                        far_distance: view.camera.far,
                        vertical_fov: view.fov,
                        frustum: &frustum,
                    },
                    CullSettings {
                        shape_far_factor: assets.profile.visibility.shape_far_factor,
                        shape_sphere_factor: assets.profile.visibility.shape_sphere_factor,
                        shape_sphere_scale: assets.profile.visibility.shape_sphere_scale,
                        never_culled: false,
                    },
                )?;
                for part in visible {
                    if let Some((_, detail)) = shape_parts.get_mut(part.part) {
                        *detail = Some(part.detail);
                    }
                }
            }
            if view.debug.collision {
                for kind in [CollisionKind::Solid, CollisionKind::Climb] {
                    if let Some(collision) = shape.collision(kind)
                        && let Some(mesh) = shape.collision_mesh(collision.mesh)
                    {
                        for primitive in &mesh.geometry.primitives {
                            lines.wire(
                                &primitive.positions,
                                &primitive.indices,
                                None,
                                shape_matrix(collision.world_matrix(&pose)),
                                Some(collision_colour(kind)),
                            );
                        }
                    }
                }
            }
        }
        let mesh_data = self.source.mesh().meshes();
        for (i, instance) in self.instances.iter_mut().enumerate() {
            let gpu_mesh = asset
                .meshes
                .get(instance.mesh)
                .ok_or("GPU mesh index is out of range")?;
            let cpu_mesh = mesh_data.get(instance.mesh).ok_or("mesh index is out of range")?;
            let (model, detail) = shape_parts.get(i).copied().unwrap_or_else(|| {
                let model = placement_matrix * instance.model;
                let centre = model.transform_point3(cpu_mesh.bounds.center().into());
                // The detail distance is measured in the mesh's model space (MESH-004): the node transforms,
                // dequantising scale included, must not change it.
                let scale = placement_matrix
                    .x_axis
                    .truncate()
                    .length()
                    .max(placement_matrix.y_axis.truncate().length())
                    .max(placement_matrix.z_axis.truncate().length());
                let distance = view.camera.eye.distance(centre);
                (model, Some(distance / scale.max(f32::MIN_POSITIVE)))
            });
            if view.debug.bounds {
                merge_bounds(&mut bounds, transformed_bounds(cpu_mesh.bounds, model)?);
            }
            let Some(detail) = detail.or_else(|| view.full_detail.then_some(0.0)) else {
                continue;
            };
            for ((primitive, cpu), progressive) in gpu_mesh
                .primitives
                .iter()
                .zip(&cpu_mesh.primitives)
                .zip(&mut instance.progressive)
            {
                let collision = self.collision_colours.get(instance.mesh).copied();
                let mut material = primitive
                    .material
                    .and_then(|i| asset.materials.get(i))
                    .unwrap_or(&default)
                    .clone();
                if let Some(colour) = collision {
                    let [r, g, b] = colour;
                    material.diffuse = [r, g, b, 1.0];
                    material.lit = false;
                    material.two_sided = true;
                    material.colour_op = ColourOp::Diffuse;
                }
                if self.opacity < 1.0 {
                    material.blend = Blend::Factors {
                        src: BlendFactor::SrcAlpha,
                        dst: BlendFactor::InvSrcAlpha,
                    };
                    material.depth_test = true;
                    material.depth_write = false;
                }
                if let Some(progressive) = progressive.as_mut() {
                    if view.full_detail {
                        progressive.set_target(i64::MAX);
                    } else {
                        progressive.set_distance(detail);
                    }
                    progressive.update(assets.gpu.queue());
                }
                let binding = if let Some(progressive) = progressive.as_ref() {
                    if material.pass() == cs_formats::mesh::Pass::Opaque && !view.full_detail {
                        progressive.opaque_draw(assets.profile.mesh)
                    } else {
                        progressive.draw()
                    }
                } else {
                    Some(primitive.draw())
                };
                let Some(binding) = binding else { continue };
                let state = progressive.as_ref().map(ProgressiveInstance::state);
                if view.debug.wireframe || (view.debug.collision && collision.is_some()) {
                    lines.wire(
                        &cpu.positions,
                        &cpu.indices,
                        state.map(|s| s.active_indices()),
                        model,
                        collision,
                    );
                }
                if view.debug.normals
                    && let Some(normals) = &cpu.normals
                {
                    lines.normals(
                        &cpu.positions,
                        normals,
                        model,
                        binding.vertices.end as usize,
                        view.normal_length,
                    );
                }
                draws.push(MeshPrimitive::new(
                    binding,
                    material,
                    primitive
                        .material
                        .and_then(|m| views.get(m))
                        .cloned()
                        .unwrap_or_default(),
                    model,
                    model.transform_point3(primitive.bounds.center().into()),
                ));
            }
        }
        if view.debug.bounds
            && let Some(bounds) = bounds
        {
            lines.bounds(bounds);
        }
        Ok(MeshFrame(draws, self.opacity))
    }
}

#[derive(Debug)]
struct MeshPrimitive {
    vertices: wgpu::Buffer,
    range: std::ops::Range<u32>,
    indices: Option<(wgpu::Buffer, wgpu::IndexFormat, std::ops::Range<u32>)>,
    material: Material,
    textures: MaterialViews,
    model: Mat4,
    centre: Vec3,
}

impl MeshPrimitive {
    fn new(
        binding: MeshDraw<'_>,
        material: Material,
        textures: MaterialViews,
        model: Mat4,
        centre: Vec3,
    ) -> Self {
        Self {
            vertices: binding.vertex_buffer.clone(),
            range: binding.vertices,
            indices: binding
                .indices
                .map(|index| (index.buffer.clone(), index.format, index.range)),
            material,
            textures,
            model,
            centre,
        }
    }
}

#[derive(Debug)]
pub struct MeshFrame(Vec<MeshPrimitive>, f32);

impl MeshFrame {
    pub fn submit<'a>(&'a self, frame: &mut ClassicFrame<'a>, view: &View, kind: DrawKind) -> Result<()> {
        for draw in &self.0 {
            let range = draw.indices.as_ref().map_or_else(
                || DrawRange::Vertices(draw.range.clone()),
                |(buffer, format, range)| {
                    DrawRange::Indices(IndexDraw {
                        buffer: buffer.slice(..),
                        format: *format,
                        range: range.clone(),
                        base_vertex: 0,
                    })
                },
            );
            frame.submit_with_opacity(
                Draw {
                    vertices: draw.vertices.slice(..),
                    range,
                    material: &draw.material,
                    textures: &draw.textures,
                    model: draw.model,
                    sort_position: draw.centre,
                    lights: &view.lights,
                    kind,
                },
                self.1,
            )?;
        }
        Ok(())
    }
}

/// Full geometry for a plug in a fixed-detail shot. The character drawer's plug path
/// follows the authored distance table, which can omit vertices even at its nearest entry.
#[derive(Debug)]
pub struct FullPlugMesh {
    handle: MeshHandle,
    progressive: Vec<Option<ProgressiveInstance>>,
    /// The mesh's node transforms (MESH-004), applied before the plug placement.
    node: Mat4,
}

impl FullPlugMesh {
    pub fn new(handle: MeshHandle) -> Self {
        Self {
            handle,
            progressive: Vec::new(),
            node: Mat4::IDENTITY,
        }
    }

    /// Sets the mesh's node matrix (MESH-004, [`mesh_node_matrix`]).
    pub fn with_node(mut self, node: Mat4) -> Self {
        self.node = node;
        self
    }

    pub fn prepare(
        &mut self,
        gpu: &cs_render::GpuDevice,
        model: Mat4,
        material: &Material,
        textures: &MaterialViews,
    ) -> Result<MeshFrame> {
        let model = model * self.node;
        let mesh = self
            .handle
            .asset()
            .and_then(|asset| asset.meshes.first())
            .ok_or("GPU plug mesh did not finish loading")?;
        if self.progressive.is_empty() {
            self.progressive = mesh
                .primitives
                .iter()
                .enumerate()
                .map(|(i, _)| ProgressiveInstance::new(&self.handle, 0, i))
                .collect();
        }
        let mut draws = Vec::new();
        for (primitive, progressive) in mesh.primitives.iter().zip(&mut self.progressive) {
            let binding = if let Some(progressive) = progressive {
                progressive.set_target(i64::MAX);
                progressive.update(gpu.queue());
                progressive
                    .draw()
                    .ok_or("full-detail plug binding is unavailable")?
            } else {
                primitive.draw()
            };
            draws.push(MeshPrimitive::new(
                binding,
                material.clone(),
                textures.clone(),
                model,
                model.transform_point3(primitive.bounds.center().into()),
            ));
        }
        Ok(MeshFrame(draws, 1.0))
    }
}

/// MESH-004: the model matrix of mesh `index` from the scene root to its first node (the dequantising offset and
/// scale `cs-pack` writes included), or identity when no node instances it. Every draw path applies it to the
/// accessor positions before its own placement (CHR-031 for plugs).
pub fn mesh_node_matrix(mesh: &MeshAsset, index: usize) -> Result<Mat4> {
    Ok(mesh_nodes(mesh)?
        .into_iter()
        .find(|(mesh, _)| *mesh == index)
        .map_or(Mat4::IDENTITY, |(_, model)| model))
}

/// MESH-004 and MESH-006: a normal carried into model space by the mesh's node matrix, keeping its length.
pub fn model_normal(node: Mat4, normal: Vec3) -> Vec3 {
    let moved = glam::Mat3::from_mat4(node).inverse().transpose() * normal;
    moved.normalize_or_zero() * normal.length()
}

fn mesh_nodes(mesh: &MeshAsset) -> Result<Vec<(usize, Mat4)>> {
    let doc = mesh.gltf().document();
    if doc.nodes.is_empty() {
        return Ok((0..doc.meshes.len()).map(|mesh| (mesh, Mat4::IDENTITY)).collect());
    }
    let roots = if let Some(scene) = doc.scene.or_else(|| (!doc.scenes.is_empty()).then_some(0)) {
        doc.scenes
            .get(scene as usize)
            .ok_or("scene index is out of range")?
            .nodes
            .clone()
    } else {
        let children: std::collections::HashSet<_> =
            doc.nodes.iter().flat_map(|node| &node.children).collect();
        (0..doc.nodes.len() as u32)
            .filter(|id| !children.contains(id))
            .collect()
    };
    let mut work: Vec<_> = roots
        .into_iter()
        .rev()
        .map(|node| (node, Mat4::IDENTITY))
        .collect();
    let mut instances = Vec::new();
    while let Some((index, parent)) = work.pop() {
        let node = doc
            .nodes
            .get(index as usize)
            .ok_or("mesh node index is out of range")?;
        let model = parent * node_matrix(node);
        if let Some(mesh) = node.mesh {
            instances.push((mesh as usize, model));
        }
        work.extend(node.children.iter().rev().map(|&child| (child, model)));
    }
    // Mesh collections can use nodes for metadata while leaving geometry uninstanced.
    if instances.is_empty() {
        instances.extend((0..doc.meshes.len()).map(|mesh| (mesh, Mat4::IDENTITY)));
    }
    Ok(instances)
}

fn node_matrix(node: &Node) -> Mat4 {
    node.matrix.map_or_else(
        || {
            Mat4::from_scale_rotation_translation(
                node.scale.unwrap_or([1.0; 3]).into(),
                Quat::from_array(node.rotation.unwrap_or([0.0, 0.0, 0.0, 1.0])).normalize(),
                node.translation.unwrap_or([0.0; 3]).into(),
            )
        },
        |matrix| Mat4::from_cols_array(&matrix),
    )
}

pub fn transformed_bounds(bounds: Bounds, model: Mat4) -> Result<Aabb> {
    let [x, y, z] = bounds.min;
    let [a, b, c] = bounds.max;
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for x in [x, a] {
        for y in [y, b] {
            for z in [z, c] {
                let point = model.transform_point3(Vec3::new(x, y, z));
                if !point.is_finite() {
                    return Err("transformed asset bounds are non-finite".into());
                }
                min = min.min(point);
                max = max.max(point);
            }
        }
    }
    Ok(Aabb::new(min, max))
}

pub fn merge_bounds(bounds: &mut Option<Aabb>, next: Aabb) {
    *bounds = Some(bounds.map_or(next, |old| {
        Aabb::new(old.min.min(next.min), old.max.max(next.max))
    }));
}

fn shape_matrix(matrix: cs_formats::shape::Matrix) -> Mat4 {
    let [a, b, c, d] = matrix
        .columns()
        .map(|column| Vec4::from_array(column.map(|v| v as f32)));
    Mat4::from_cols(a, b, c, d)
}

fn collision_colour(kind: CollisionKind) -> [f32; 3] {
    match kind {
        CollisionKind::Solid => SOLID,
        CollisionKind::Climb => CLIMB,
    }
}

fn frustum_planes(clip: Mat4) -> [[f32; 4]; 6] {
    let Mat4 {
        x_axis: x,
        y_axis: y,
        z_axis: z,
        w_axis: w,
    } = clip.transpose();
    [w + x, w - x, w + y, w - y, z, w - z].map(|plane| plane.to_array())
}
