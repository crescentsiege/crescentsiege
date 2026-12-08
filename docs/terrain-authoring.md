# Terrain authoring

Put a `*.terrain.toml` recipe in a folder package. Run `cs-pack build <folder> --out <store>` to publish the compiled terrain at the same package-relative path with the suffix `.csterrain`. For example, `terrain/hill.terrain.toml` produces `terrain/hill.csterrain`.

Paths in the recipe are asset IDs relative to the package root. The recipe consumes its image inputs during the build. Place them outside `profile/`, `tables/` and `strings/`. To ship a source image separately as a texture, give that copy its own path. The terrain and its generated textures inherit the role selected for the recipe path by `[roles]` in `package.toml`.

```toml
samples_per_side = 33
cell_size = 1.0
origin = [0.0, 0.0]
layer_blend = "over"
tile_image = "source/hill-tiles.png"
tile_textures = ["textures/grass.ktx2", "textures/flowers.ktx2"]

[height]
image = "source/hill-height.png"
range = [-2.0, 10.0]

[colour_map]
image = "source/hill-colour.png"
patches_per_record = 2

[light_map]
image = "source/hill-light-map.png"
texels_per_cell = 2
used_texels = 2
darkness = 1.0
```

World coordinates are metres. `origin` is the minimum x and z and defaults to `[0, 0]`. Image columns increase along +x and image rows increase along +z. There are `N = samples_per_side` samples and `N - 1` cells along each axis. `N` is between 33 and 1025 and must have the form `8k + 1`. `cell_size` is positive and `layer_blend` selects `"add"` (saturating sum) or `"over"` (the second layer is blended over the first using its alpha) for the whole terrain.

## Height and tile images

`height.image` is an N × N grayscale 16-bit PNG, or a headerless `.f32` or `.raw` file containing N × N little-endian f32 values. For PNG, 0 encodes the bottom of `height.range` and 65535 encodes its top, with linear interpolation. Raw values are elevations in metres and must be finite and within the inclusive range. An equal pair of endpoints is valid for a flat height field.

`tile_image` is an (N − 1) × (N − 1) RGBA PNG with 8-bit or 16-bit channels. Write channel samples directly, including alpha, without premultiplication.

| Channel | Meaning |
|---|---|
| R | Zero-based first-layer index into `tile_textures` |
| G | Zero-based second-layer index into `tile_textures` |
| B | First-layer orientation (0–7). Add 8 to use the colour map for this cell at full detail. |
| A | Second-layer orientation (0–7) |

The maximum channel sample (255 or 65535) means the layer is absent. An index pointing to `""` in `tile_textures` also makes that layer absent. An absent or out-of-range first layer selects the colour map. An absent second layer leaves a single tile layer, and any second-layer index must be in range. List up to 4095 square tile textures using their compiled asset IDs, including the `.ktx2` suffix. Orientation codes 0–3 are quarter turns starting from columns along +x and rows along +z. Codes 4–7 are the mirrored or transposed forms. See [the terrain format](formats/terrain.md) for the corner UVs.

## Colour and light maps

Set `P = (N - 1) / 8` and `R = ceil(P / patches_per_record)`. `patches_per_record` defaults to 4. Give `colour_map.image` a square PNG whose side is divisible by R and provides at least three texels per record side. The build crops R × R equally sized squares without resampling. Supply the image for the entire record grid, including any extra area beyond the terrain in the last column or row. The renderer uses a one-texel inset per record, so include edge texels in each square. Records become single-level sRGB RGBA8 KTX2 textures named `<stem>.colour-<x>-<z>.ktx2` with zero-based x and z indices.

For the optional `[light_map]` table, supply an 8-bit RGBA PNG with `(N - 1) * texels_per_cell` texels on each axis. The texture becomes `<stem>.light-map.ktx2`, a single-level sRGB RGBA8 KTX2. Use RGB for baked light, or black for shadows. Write straight alpha from 0 for no coverage to 255 for full coverage at `darkness = 1`. `darkness` is a nonnegative alpha scale and defaults to 1. `used_texels` selects a centred square within each cell’s texel block and must be in `1..=texels_per_cell`.

## Water

Add one `[[water]]` table per body. Set `kind` to `"river"` or `"pond"`, `columns` and `rows` to at least 2, `texture` to the surface texture asset ID, and `centre` and `radius` to the culling sphere. Rivers require a `caustics` texture sequence ID. Ponds use `ceiling` (maximum elevation) and `ripple_limit` (maximum neighbour height difference transferred per step), which default to zero if omitted.

Supply exactly `columns * rows` entries in the `vertices` array in row-major order. Each vertex specifies `position = [x, y, z]`, `colour` as an ARGB integer, and `uv = [u, v]`. Optional river fields `bob_offset` and `bob_dir` (−1, 0 or +1) default to zero. Order vertices so the triangles defined in [the terrain format](formats/terrain.md) are counter-clockwise when seen from above.
