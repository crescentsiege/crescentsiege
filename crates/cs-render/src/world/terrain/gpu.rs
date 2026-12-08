use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use cs_formats::mesh::{Address, Blend, BlendFactor, Filter, MipFilter, Texture2Mode};
use cs_formats::terrain::{ColourMap, LayerBlend, PATCH_CELLS, tile_uvs};
use cs_formats::texture::PixelFormat;
use cs_world::terrain::Terrain;
use glam::DVec3;
use wgpu::util::DeviceExt as _;

use super::geometry::{Sample, Triangle, cell_mesh, fans};
use super::{DetailLevel, Patch, PatchDetail, PatchWindow, RefinedEdges, TerrainRenderSettings, WorldView};
use crate::material::{Material, MaterialViews};
use crate::passes::{ClassicFrame, Draw, DrawKind, DrawRange, IndexDraw, WorldDraw};
use crate::shading::{Light, Mat4, Vec3, Vertex};
use crate::{GpuDevice, RenderError, TextureCache, TextureHandle, wgpu};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TerrainDrawError {
    #[error(transparent)]
    AssetId(#[from] cs_pack_core::AssetIdError),
}

/// GPU patch geometry for a zone. Prepare with the same camera used to begin the classic frame.
#[derive(Debug)]
pub struct TerrainDraw {
    terrain: Terrain,
    tiles: Vec<Option<TextureHandle>>,
    colours: Vec<Option<TextureHandle>>,
    light_map: Option<TextureHandle>,
    bounds: Vec<Bounds>,
    resident: HashMap<Patch, [Option<PatchMesh>; 3]>,
    window: Option<PatchWindow>,
    candidates: Vec<PatchDetail>,
    visible: Vec<PatchDetail>,
    visible_view: Option<WorldView>,
    material: Material,
    light_map_material: Material,
}

#[derive(Debug)]
struct Bounds {
    centre: DVec3,
    radius: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Image {
    White,
    ColourMap,
    Tile(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct BatchKey {
    first: Image,
    second: Image,
}

impl BatchKey {
    fn single(first: Image) -> Self {
        Self {
            first,
            second: Image::White,
        }
    }
}

#[derive(Debug)]
struct PatchMesh {
    edges: RefinedEdges,
    colour_texels: u32,
    cell_mask: bool,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
    batches: Vec<(BatchKey, Range<u32>)>,
}

impl TerrainDraw {
    pub fn new(terrain: Terrain, textures: &mut TextureCache) -> Result<Self, TerrainDrawError> {
        let asset = terrain.asset();
        let mut load = |id: &str| -> Result<TextureHandle, cs_pack_core::AssetIdError> {
            Ok(textures.load(id.parse()?))
        };
        let tiles = asset
            .tiles
            .iter()
            .flatten()
            .map(|id| (!id.is_empty()).then(|| load(id)).transpose())
            .collect::<Result<_, _>>()?;
        let colours = asset
            .colour_map
            .iter()
            .flat_map(|map| &map.records)
            .map(|id| (!id.is_empty()).then(|| load(id)).transpose())
            .collect::<Result<_, _>>()?;
        let light_map = asset
            .light_map
            .as_ref()
            .map(|map| load(&map.texture))
            .transpose()?;
        let side = (asset.header.samples_per_side - 1) / PATCH_CELLS;
        let bounds = (0..side)
            .flat_map(|z| (0..side).map(move |x| Patch { x, z }))
            .map(|patch| patch_bounds(&terrain, patch))
            .collect();

        let mut material = Material::default();
        material.ambient = [0.5, 0.5, 0.5, 1.0];
        material.address = Some(Address::Mirror);
        material.filter = Some(Filter::Linear);
        material.mip_filter = Some(MipFilter::Linear);
        material.lod_bias = Some(-1.0);
        let mut light_map_material = material.clone();
        light_map_material.depth_write = false;
        light_map_material.blend = Blend::Factors {
            src: BlendFactor::SrcAlpha,
            dst: BlendFactor::InvSrcAlpha,
        };

        Ok(Self {
            terrain,
            tiles,
            colours,
            light_map,
            bounds,
            resident: HashMap::new(),
            window: None,
            candidates: Vec::new(),
            visible: Vec::new(),
            visible_view: None,
            material,
            light_map_material,
        })
    }

    pub fn terrain(&self) -> &Terrain {
        &self.terrain
    }

    /// Select and upload visible patch meshes. Each resident patch retains one refinement
    /// variant per level. Prepared frames can outlive subsequent changes to this cache.
    pub fn prepare(
        &mut self,
        gpu: &GpuDevice,
        view: WorldView,
        settings: TerrainRenderSettings,
    ) -> Result<(), RenderError> {
        let window = PatchWindow::new(self.terrain.asset(), view, settings);
        let window_changed = self.window != Some(window);
        if window_changed {
            self.resident
                .retain(|patch, _| window.contains(patch.x.into(), patch.z.into()));
            self.candidates.clear();
            self.candidates.extend(window.patches());
            self.window = Some(window);
        }
        if window_changed
            || self
                .visible_view
                .is_none_or(|previous| !previous.same_visibility(view))
        {
            let side = ((self.terrain.asset().header.samples_per_side - 1) / PATCH_CELLS) as usize;
            self.visible.clear();
            self.visible
                .extend(self.candidates.iter().copied().filter(|detail| {
                    let Patch { x, z } = detail.patch;
                    self.bounds
                        .get(z as usize * side + x as usize)
                        .is_some_and(|bounds| {
                            view.sphere_visible(
                                bounds.centre,
                                bounds.radius * f64::from(settings.cull_radius_scale),
                            )
                        })
                }));
            self.visible_view = Some(view);
        }

        // A newly streamed colour map can require a mesh variant even for an unchanged view.
        for &detail in &self.visible {
            let patch = detail.patch;
            let colour_texels = colour_record(self.terrain.asset().colour_map.as_ref(), patch)
                .and_then(|(_, index)| self.colours.get(index)?.as_ref())
                .map_or(0, |handle| {
                    handle.info().map_or(2, |info| {
                        if info.view_dimension == wgpu::TextureViewDimension::D2 {
                            info.source_width.max(2)
                        } else {
                            0
                        }
                    })
                });
            let levels = self.resident.entry(patch).or_default();
            let Some(slot) = levels.get_mut(detail.level.at()) else {
                continue;
            };
            if slot
                .as_ref()
                .is_none_or(|mesh| mesh.edges != detail.edges || mesh.colour_texels != colour_texels)
            {
                *slot = Some(build_mesh(gpu, &self.terrain, detail, colour_texels));
            }
        }
        gpu.check_health()
    }

    pub fn visible_patches(&self) -> &[PatchDetail] {
        &self.visible
    }

    /// Visits the visible terrain triangles at their active LOD for a wireframe overlay.
    pub fn for_each_triangle(&self, mut emit: impl FnMut([Vec3; 3])) {
        for detail in &self.visible {
            let patch = PatchBuilder {
                terrain: &self.terrain,
                origin: detail.patch.first_cell(),
                colour_texels: 0,
            };
            let mut triangle = |points: Triangle| {
                emit(points.map(|point| patch.vertex(point, [0.0; 2], [0.0; 2], [1.0; 4]).position.into()));
            };
            if detail.level == DetailLevel::One {
                for z in 0..PATCH_CELLS {
                    for x in 0..PATCH_CELLS {
                        for cell in cell_mesh([x, z]) {
                            triangle(cell);
                        }
                    }
                }
            } else {
                fans(detail.level, detail.edges).into_iter().for_each(triangle);
            }
        }
    }

    pub fn submit<'a>(&'a self, frame: &mut ClassicFrame<'a>, lights: &[Light]) -> Result<(), RenderError> {
        let asset = self.terrain.asset();
        let light_map = self.light_map.as_ref().and_then(|handle| {
            let info = handle.info()?;
            let map = asset.light_map.as_ref()?;
            let size = (asset.header.samples_per_side - 1) * u32::from(map.texels_per_cell);
            (info.source_width == size
                && info.source_height == size
                && matches!(
                    info.pixel_format,
                    PixelFormat::Rgba8
                        | PixelFormat::Bgra8
                        | PixelFormat::Bc1Rgba
                        | PixelFormat::Bc2
                        | PixelFormat::Bc3
                        | PixelFormat::Bc7
                ))
            .then(|| super::texture_view(handle))
            .flatten()
        });
        let blend = match asset.header.layer_blend {
            LayerBlend::Add => Texture2Mode::Add,
            LayerBlend::Over => Texture2Mode::BlendByAlpha,
        };
        for detail in &self.visible {
            let Some(mesh) = self
                .resident
                .get(&detail.patch)
                .and_then(|levels| levels.get(detail.level.at()))
                .and_then(Option::as_ref)
            else {
                continue;
            };
            let record = colour_record(asset.colour_map.as_ref(), detail.patch)
                .and_then(|(_, index)| self.colours.get(index)?.as_ref());
            let texture = |image| match image {
                Image::White => None,
                Image::ColourMap => record.and_then(super::texture_view),
                Image::Tile(index) => self
                    .tiles
                    .get(usize::from(index))
                    .and_then(Option::as_ref)
                    .and_then(super::texture_view),
            };
            for (key, range) in &mesh.batches {
                frame.submit_world(
                    mesh.draw(
                        range.clone(),
                        &self.material,
                        &MaterialViews {
                            first: texture(key.first),
                            second: texture(key.second),
                        },
                        lights,
                    ),
                    WorldDraw::Terrain {
                        blend,
                        cell_mask: mesh.cell_mask,
                    },
                )?;
            }
            if detail.light_map
                && let (Some(first), Some(map)) = (&light_map, &asset.light_map)
            {
                frame.submit_world(
                    mesh.draw(
                        0..mesh.count,
                        &self.light_map_material,
                        &MaterialViews {
                            first: Some(first.clone()),
                            second: None,
                        },
                        lights,
                    ),
                    WorldDraw::Shadow {
                        darkness: map.darkness,
                    },
                )?;
            }
        }
        Ok(())
    }
}

impl PatchMesh {
    fn draw<'a, 'b>(
        &'a self,
        range: Range<u32>,
        material: &'b Material,
        textures: &'b MaterialViews,
        lights: &'b [Light],
    ) -> Draw<'a, 'b> {
        Draw {
            vertices: self.vertices.slice(..),
            range: DrawRange::Indices(IndexDraw {
                buffer: self.indices.slice(..),
                format: wgpu::IndexFormat::Uint16,
                range,
                base_vertex: 0,
            }),
            material,
            textures,
            lights,
            model: Mat4::IDENTITY,
            sort_position: Vec3::ZERO,
            kind: DrawKind::Shape,
        }
    }
}

fn patch_bounds(terrain: &Terrain, patch: Patch) -> Bounds {
    let asset = terrain.asset();
    let [x, z] = patch.first_cell();
    let [ox, oz] = asset.header.origin.map(f64::from);
    let cell = f64::from(asset.header.cell_size);
    let half_side = f64::from(PATCH_CELLS / 2) * cell;
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for dz in 0..=PATCH_CELLS {
        for dx in 0..=PATCH_CELLS {
            let i = ((z + dz) * asset.header.samples_per_side + x + dx) as usize;
            if let Some(height) = asset.heights.get(i).copied().map(f64::from) {
                min = min.min(height);
                max = max.max(height);
            }
        }
    }
    Bounds {
        centre: DVec3::new(
            ox + f64::from(x) * cell + half_side,
            (min + max) * 0.5,
            oz + f64::from(z) * cell + half_side,
        ),
        radius: (2.0 * half_side * half_side + ((max - min) * 0.5).powi(2)).sqrt(),
    }
}

fn colour_record(map: Option<&ColourMap>, patch: Patch) -> Option<([u16; 2], usize)> {
    let map = map?;
    let span = u32::from(map.patches_per_record);
    let column = u16::try_from(patch.x.checked_div(span)?).ok()?;
    let row = u16::try_from(patch.z / span).ok()?;
    Some((
        [column, row],
        usize::from(row) * usize::from(map.records_per_side) + usize::from(column),
    ))
}

#[derive(Default)]
struct Geometry {
    vertices: Vec<Vertex>,
    batches: BTreeMap<BatchKey, Vec<u16>>,
}

impl Geometry {
    fn append<const N: usize>(
        &mut self,
        key: BatchKey,
        vertices: [Vertex; N],
        indices: impl IntoIterator<Item = u16>,
    ) {
        // A patch has at most 32 fan triangles and 64 cells. Even duplicating every
        // triangle in every cell stays below the 16-bit index limit.
        let start = self.vertices.len() as u16;
        self.vertices.extend(vertices);
        self.batches
            .entry(key)
            .or_default()
            .extend(indices.into_iter().map(|i| start + i));
    }
}

fn build_mesh(gpu: &GpuDevice, terrain: &Terrain, detail: PatchDetail, colour_texels: u32) -> PatchMesh {
    let mut geometry = Geometry::default();
    let mesh = PatchBuilder {
        terrain,
        origin: detail.patch.first_cell(),
        colour_texels,
    };
    let triangles = fans(detail.level, detail.edges);
    let asset = terrain.asset();
    let full = detail.level == DetailLevel::One;
    let cell_mask = !full && colour_texels == 0 && mesh.has_tiles();
    if !full && !cell_mask {
        let image = if colour_texels > 0 {
            Image::ColourMap
        } else {
            Image::White
        };
        let record = colour_record(asset.colour_map.as_ref(), detail.patch).map(|(record, _)| record);
        for triangle in triangles {
            let vertices = triangle.map(|p| {
                let uv = asset
                    .colour_map
                    .as_ref()
                    .zip(record)
                    .and_then(|(map, record)| map.sample_uv(record, mesh.global(p), colour_texels))
                    .unwrap_or_default();
                mesh.vertex(p, uv, [0.0; 2], [1.0; 4])
            });
            geometry.append(BatchKey::single(image), vertices, [0, 1, 2]);
        }
    } else {
        for z in 0..PATCH_CELLS {
            for x in 0..PATCH_CELLS {
                mesh.cell(&mut geometry, [x, z], detail.level, &triangles);
            }
        }
    }
    let mut indices = Vec::new();
    let mut batches = Vec::new();
    for (key, values) in geometry.batches {
        let start = indices.len() as u32;
        indices.extend(values.into_iter().flat_map(|i| i.to_le_bytes()));
        batches.push((key, start / 2..indices.len() as u32 / 2));
    }
    let vertex_bytes: Vec<u8> = geometry.vertices.into_iter().flat_map(Vertex::to_bytes).collect();
    let device = gpu.device();
    PatchMesh {
        edges: detail.edges,
        colour_texels,
        cell_mask,
        vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("terrain patch vertices"),
            contents: &vertex_bytes,
            usage: wgpu::BufferUsages::VERTEX,
        }),
        indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("terrain patch indices"),
            contents: &indices,
            usage: wgpu::BufferUsages::INDEX,
        }),
        count: indices.len() as u32 / 2,
        batches,
    }
}

struct PatchBuilder<'a> {
    terrain: &'a Terrain,
    origin: Sample,
    colour_texels: u32,
}

impl PatchBuilder<'_> {
    fn has_tiles(&self) -> bool {
        let asset = self.terrain.asset();
        let [x, z] = self.origin;
        let side = asset.header.samples_per_side - 1;
        (z..z + PATCH_CELLS).any(|row| {
            let start = (row * side + x) as usize;
            asset
                .cells
                .get(start..start + PATCH_CELLS as usize)
                .is_some_and(|cells| {
                    cells.iter().any(|cell| {
                        let [first, _] = cell.tiles;
                        asset.tile_texture(first).is_some()
                    })
                })
        })
    }

    fn global(&self, [x, z]: Sample) -> Sample {
        let [i, j] = self.origin;
        [i + x, j + z]
    }

    fn vertex(&self, point: Sample, uv0: [f32; 2], uv1: [f32; 2], colour: [f32; 4]) -> Vertex {
        let asset = self.terrain.asset();
        let [x, z] = self.global(point);
        let [ox, oz] = asset.header.origin.map(f64::from);
        let cell = f64::from(asset.header.cell_size);
        let index = (z * asset.header.samples_per_side + x) as usize;
        Vertex {
            position: [
                (ox + f64::from(x) * cell) as f32,
                asset.heights.get(index).copied().unwrap_or(0.0),
                (oz + f64::from(z) * cell) as f32,
            ],
            normal: self
                .terrain
                .sample_normals()
                .get(index)
                .copied()
                .unwrap_or([0.0, 1.0, 0.0]),
            uv0,
            uv1,
            colour,
            ..Vertex::default()
        }
    }

    fn cell(&self, geometry: &mut Geometry, cell: Sample, level: DetailLevel, triangles: &[Triangle]) {
        let asset = self.terrain.asset();
        let global = self.global(cell);
        let [i, j] = global;
        let Some(data) = asset
            .cells
            .get((j * (asset.header.samples_per_side - 1) + i) as usize)
            .copied()
        else {
            return;
        };
        let [t1, t2] = data.tiles;
        let [o1, o2] = data.orientations;
        let colour_cell = data.uses_colour_map(asset);
        let map_uvs = (colour_cell && self.colour_texels != 0)
            .then(|| {
                asset.colour_map.as_ref()?.cell_uvs(
                    global,
                    self.colour_texels,
                    asset.header.colour_map_double_inset,
                )
            })
            .flatten();
        let (key, uv0, uv1) = if let Some(uvs) = map_uvs {
            (BatchKey::single(Image::ColourMap), uvs, [[0.0; 2]; 4])
        } else if asset.tile_texture(t1).is_some() {
            let second = if asset.tile_texture(t2).is_some() {
                Image::Tile(t2)
            } else {
                Image::White
            };
            (
                BatchKey {
                    first: Image::Tile(t1),
                    second,
                },
                tile_uvs(o1).unwrap_or_default(),
                tile_uvs(o2).unwrap_or_default(),
            )
        } else {
            (BatchKey::single(Image::White), [[0.0; 2]; 4], [[0.0; 2]; 4])
        };
        let [x, z] = cell;
        if level == DetailLevel::One {
            let light_uv = light_uvs(asset, global);
            let points = [[x, z], [x + 1, z], [x, z + 1], [x + 1, z + 1]];
            let vertices = std::array::from_fn::<_, 4, _>(|corner| {
                let [u, v] = light_uv.get(corner).copied().unwrap_or_default();
                self.vertex(
                    points.get(corner).copied().unwrap_or_default(),
                    uv0.get(corner).copied().unwrap_or_default(),
                    uv1.get(corner).copied().unwrap_or_default(),
                    [u, v, 0.0, 0.0],
                )
            });
            let indices = cell_mesh(cell)
                .into_iter()
                .flatten()
                .map(|[px, pz]| ((pz - z) * 2 + px - x) as u16);
            geometry.append(key, vertices, indices);
        } else {
            // Texture an unmodified coarse surface. Submit a fan triangle once per cell
            // overlapped by its XZ bounding box, then mask that copy to the cell in WGSL.
            for triangle in triangles.iter().copied().filter(|tri| overlaps_cell(*tri, cell)) {
                geometry.append(
                    key,
                    triangle.map(|p| {
                        let [px, pz] = p;
                        self.vertex(
                            p,
                            tile_uv_at(uv0, cell, p),
                            tile_uv_at(uv1, cell, p),
                            [px as f32, pz as f32, x as f32, z as f32],
                        )
                    }),
                    [0, 1, 2],
                );
            }
        }
    }
}

fn overlaps_cell(triangle: Triangle, [x, z]: Sample) -> bool {
    let [a, b, c] = triangle;
    let [ax, az] = a;
    let [bx, bz] = b;
    let [cx, cz] = c;
    ax.min(bx).min(cx) <= x && ax.max(bx).max(cx) > x && az.min(bz).min(cz) <= z && az.max(bz).max(cz) > z
}

fn tile_uv_at([a, b, c, _]: [[f32; 2]; 4], [x, z]: Sample, [px, pz]: Sample) -> [f32; 2] {
    let [au, av] = a;
    let [bu, bv] = b;
    let [cu, cv] = c;
    let dx = px as f32 - x as f32;
    let dz = pz as f32 - z as f32;
    [
        au + (bu - au) * dx + (cu - au) * dz,
        av + (bv - av) * dx + (cv - av) * dz,
    ]
}

fn light_uvs(asset: &cs_formats::terrain::Terrain, [x, z]: Sample) -> [[f32; 2]; 4] {
    let Some(map) = &asset.light_map else {
        return [[0.0; 2]; 4];
    };
    let stride = f32::from(map.texels_per_cell);
    let used = f32::from(map.used_texels);
    let border = (stride - used) * 0.5;
    let size = (asset.header.samples_per_side - 1) as f32 * stride;
    let u = x as f32 * stride + border;
    let v = z as f32 * stride + border;
    [
        [u / size, v / size],
        [(u + used) / size, v / size],
        [u / size, (v + used) / size],
        [(u + used) / size, (v + used) / size],
    ]
}
