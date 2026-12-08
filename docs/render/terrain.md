# Terrain and water

`cs_render::world::terrain::view_distance` computes the far plane from the live
`video.view_distance` setting, profile bounds, the zone factor and weather
visibility. Pass its result as `zone_far` when building the world camera with
`CameraSettings::camera`. Construct a `WorldView` from the same camera used
for the classic scene, including its pixel-centre offset. Terrain and water
share the world view's radial and frustum sphere tests.

## Terrain

Create a `TerrainDraw` from a validated `cs_world::terrain::Terrain` and the
zone's texture cache. The terrain supplies sample positions, sample normals,
cells and texture references. At each frame boundary, upload pending textures,
and call `TerrainDraw::prepare` with the live terrain detail setting in
`TerrainRenderSettings::detail`. Then call `TerrainDraw::submit` with the
active lights while building the classic frame.

Patches are 8 × 8 cells. For WRN-011, use `u = (x - ox) / side` and
`v = (z - oz) / side` with terrain origin `(ox, oz)` and patch side length `side`.
With `P` patches per side, the column is `trunc(u)` and the row is `P - 1 - trunc(P - v)`,
with truncation toward zero. The centre may lie outside the terrain.
This patch selects a square window and the inner LOD radius. Refinement depends
on neighbours inside that window and the terrain bounds. It stays independent
of frustum culling. WRN-014 level 1 uses the CPU
terrain's TER-003 diagonals, (i, j+1)–(i+1, j) for odd i + j and
(i, j)–(i+1, j+1) for even i + j. At levels 2 and 3 the edge samples inserted into the
fans match the adjacent patch's edge samples.

The drawer precomputes bounds once. It uploads visible patches on demand,
retains one refinement variant per level within the window and batches each
patch by texture pair. Mesh buffers are immutable. A changed refinement mask
or the arrival of a colour map at a new logical extent can rebuild a level.
The colour-map UVs use the source extent and the patch's own record at record
boundaries. With the TER-022 double inset enabled at level 1, the right u and
smaller v add or subtract the cell span between the two inset operations.
Coarse patches with tile fallback sample each intersected cell
on the original coarse fans. The fragment shader clips each copy of a triangle
to its cell, preserving the patch edges when neighbouring records are populated.

The WRN-020 material uses classic per-vertex lighting, scene fog, back-face
culling, depth writes and the global alpha test. Lighting uses decoded sample
normals at their stored magnitude and normalizes them when
`render.normalize_normals` is enabled (REN-021). Its two-layer operations
combine the RGB textures before applying light, and the first texture supplies
alpha. An empty first tile reference selects the colour map. An empty second
reference leaves a single tile layer. If a referenced tile fails to load, the other
loaded layer supplies RGB. With both textures missing, the lit colour passes through.
The light-map pass reuses the level-1 mesh
and samples the stored mips with mirror addressing, bilinear filtering, linear
mip filtering and a bias of −1. It multiplies the light map's RGB by the lit
colour, applies scene fog and blends with source alpha and inverse source alpha.
The source alpha is the texture alpha scaled by `darkness`. The pass tests depth
with less-or-equal and leaves depth writes off. The camera patch determines the
light-map radius, and the original texture dimensions must match the TER-010 coverage.

## Water and pass order

Create a `WaterDraw` with the zone's water bodies and the initial `WorldView`.
It owns the `cs_world::water::Water` instance and uses the view when the
profile enables visibility-dependent warm-up. Call `WaterDraw::prepare` once
per frame to advance visible bodies and upload their current positions and
UVs. Grid indices are uploaded once. The texture cache's sequence clock
advances with simulation time across the zone, including when rivers are
hidden. A river uses its selected caustic frame as soon as that frame is ready.

`TerrainDraw::submit` queues each patch followed by its light map in the
existing terrain stage. `WaterDraw::submit` queues rivers in file order in
the water stage, and ponds in the classic transparent sort alongside other
transparent draws. Ponds sort by bounds centre distance and keep depth
testing enabled with depth writes off. Both water types cull back-facing triangles,
including those in folded grids. They use upward normals,
vertex RGB as diffuse reflectance and straight surface alpha multiplied by
vertex alpha. Rivers use the surface alpha independently of caustic opacity.

## Profile defaults

| Key | Default |
| --- | --- |
| `terrain.lod` | `classic` |
| `terrain.window` | `33` patches on each side of the camera patch |
| `terrain.fixed_detail` | `-1` for automatic LOD radius |
| `terrain.lightmap_radius` | `-1` for every level-1 patch |
| `terrain.cull_radius_scale` | `2.0` |
| `water.missing_caustics` | `skip` |

`terrain.lod = "full"` defaults the player setting to level 1 throughout the
window. The other terrain settings still apply. The alternate caustic policy
`surface_only` draws the river with its surface texture while the selected
caustic frame is unavailable.
