# Terrain format version 1

A `.csterrain` asset is a CSB file of kind `T` (PKG-100, TER-010). Folder packages infer the
`terrain` kind from its extension (PKG-082). `cs_formats::terrain::read` loads the asset,
`validate` checks a byte slice, and `write` checks a terrain model and emits deterministic bytes.

The writer emits these sections in order. The reader skips unknown tags and checks bounds,
record counts, reserved fields, and finite floats.

| Tag | Required | Contents |
| --- | --- | --- |
| `HEAD` | Yes | Sample side, cell size, xz origin, layer blend, and colour-map inset flag |
| `HGHT` | Yes | One little-endian `f32` per sample |
| `NRML` | | Three little-endian signed-normalized `i16` components (x, y, z) per sample |
| `CELL` | Yes | One eight-byte two-layer tile record per cell |
| `TILE` | | Up to 4,095 texture asset references, including empty entries |
| `CMAP` | | Patch coverage and a square grid of texture asset IDs |
| `LMAP` | | A texture asset ID, texels per cell, used texels, and darkness |
| `WATR` | | Up to 1,024 water bodies with row-major vertex grids |

The sample side is 33 through 1025 and has the form 8k + 1. Samples and cells are row-major
with x varying fastest. `NO_TILE` is `0xffff`. A cell layer that indexes an empty `TILE` entry
counts as absent. An absent or out-of-range first layer selects the colour map. An absent second
layer leaves a single tile layer, and any second-layer index must be in range. `tile_uvs` implements the
eight orientations in TER-020. `ColourMap::sample_uv` takes the record explicitly so its far edge
uses that record. In TER-022 full-detail cells with `colour_map_double_inset`, `cell_uvs` uses
`inset(inset(u_min) + step)` at the larger-u corners and `inset(inset(v_max) − step)` at the
smaller-v corners. The values `u_min` and `v_max` are the cell's raw coordinates within its own
record. The step is `1 / (8 * patches_per_record)`, and for a texture of width `N`,
`inset(t) = ((N − 2) * t + 1) / N`.

Each normal component decodes as its stored value divided by 32767. This preserves the vector's
magnitude, including zero-length vectors. The model retains the exact words for a lossless file
round trip. The CPU terrain uses the decoded values at sample positions and generates sample
normals when the section is absent.

`LMAP` references a 2D colour texture with alpha (TEX-002), with `(N − 1) × texels_per_cell` texels
on each axis. Each cell samples the centred `used_texels` square of its block. RGB specifies the
colour of the baked light, with black for shadows. The renderer scales texture alpha by `darkness`
to determine coverage and samples the stored mip levels.
An A4R4G4B4 light map with four stored levels uses the same path.

Water grids have at least two rows and columns. Authors order vertices so the triangles generated
by `WaterBody::triangles` wind counter-clockwise from above (TER-041). Validation accepts folded
grids, and the codec preserves the supplied vertex order. Each grid
square starting at vertex n of a grid with width W produces (n + W, n, n + 1) and
(n + W, n + 1, n + W + 1). A river names a caustic sequence and a pond leaves that reference
empty. The reader validates asset ID syntax. Texture dimensions, pixel format, and resolved
asset kinds depend on the referenced assets.

The committed fuzz seed is synthetic and contains every section, a 33 × 33 ramp, a river and
a pond. The format tests compare the writer output byte for byte against that fixture.
