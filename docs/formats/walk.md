# Walk grid assets

A `.cswalk` asset is a CSB file (PKG-100) with kind letter `W` (`CSBW`), format version 1, asset kind
`zone` and role `server` (SVD-020, ZON-022). Folder packages infer kind `zone` and role `server` from
the `.cswalk` extension. Both `cs-pack build` and `cs-pack release` require role `server` for `.cswalk`
assets and refuse `client` or `both`. A server zone file's optional `walk_grid` key names a
`.cswalk` asset of kind `zone` and role `server` (SVD-022). The packer checks the reference during
build and resolves external package references during release composition. Without a grid, every
point inside the terrain is walkable for NPCs. The manifest entry uses the `zone` kind's shared
format version 1. See the [server zone format](zone-server.md).

Use `cs_formats::walk::WalkGrid::from_slice` to decode, `walk::validate` to check bytes without copying
the cell buffer, `WalkGrid::new` to construct a validated grid in memory, and `WalkGrid::to_bytes` to
encode deterministically (PKG-102). The reader skips unknown section tags (PKG-101).

## Sections

| Tag | Required | Version 1 payload |
| --- | --- | --- |
| `HEAD` | Yes | Origin `(x0, z0)` (`2 × f32`), `cell_size` (`f32`, `0.25..=64.0` m), `columns` (`u32`, `1..=8,192`), `rows` (`u32`, `1..=8,192`, `columns × rows ≤ 16,777,216`), `flags` (`u32`, bit 0 `z_high_closed`, other bits 0) |
| `CELL` | Yes | `columns × rows` bytes in row-major order (`j · columns + i`); `0` blocked, `1` walkable; any other value is invalid |

All integers and IEEE 754 floats are little-endian. Origin and cell size must be finite. Every count is
checked against the format limits and the section length before allocating.

## Cell lookup (SVD-021)

For a world-space point `(x, z)` in metres:

- `i = floor((x - x0) / cell_size)`
- `j = floor((z - z0) / cell_size)` when `z_high_closed` is off
- `j = ceil((z - z0) / cell_size) - 1` when `z_high_closed` is on (each cell includes its high-`z` edge and excludes its low-`z` edge)

Points whose `i` or `j` lies outside `0..columns` or `0..rows` (including non-finite coordinates) have no
cell and are blocked. A point is walkable when its cell holds `1`.

`WalkGrid::cell` and `Header::cell` return `Option<[u32; 2]>`, and `WalkGrid::is_walkable` returns `bool`.
`WalkGrid::cell_value` and `WalkGrid::is_cell_walkable` query cells directly by `[i, j]`.

## Authoring

`cs-pack build` compiles `zones/<name>.walk.toml` to `zones/<name>.cswalk` (SVD-023). The compiled
asset ID is what the server file's `walk_grid` names and what package role rules match.

```toml
origin = [0, 0]
cell = 1
z_high_closed = false
image = "source/arena-mask.png"
```

Specify exactly one of `image` and `generate = true`. The PNG path is relative to the package root.
An image must be 8-bit greyscale without transparency. Its columns and rows become the grid's
`i` and `j` coordinates. Zero blocks a cell, and every nonzero value is walkable. The build consumes
the image as a source file.

Generation uses the same-stem local `.cszone` (which can come from a `.zone.toml` recipe) and the
terrain it references. The grid extends from `origin` through the terrain's far edge on each axis,
rounding up to whole cells. Each centre uses the profile's terrain and ground rules, with the terrain
height as the initial reference. A `FACE` triangle touching the cell square above ground and up to
2 m above it blocks the cell.

## Acceptance

| Acceptance | Coverage |
| --- | --- |
| T-SVD-01 | Valid round-trip, out-of-range sizes, invalid cell values, unknown flags, truncation, `walk_read` fuzzing, synthetic 4 × 4 cell lookups (`z_high_closed` off and on), and `cs-pack build` / `release` role enforcement |
| T-SVD-04 | Byte-identical builds from PNG and from a synthetic zone with a wall and a 45° slope, recipe diagnostics, and strict PNG format checks |
