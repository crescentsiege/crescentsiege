# Zone authoring

Put a `*.zone.toml` recipe in a folder package. Run `cs-pack build <folder> --out <store>` to publish the compiled zone at the same package-relative path with suffix `.cszone`. The default role is `both`. Role overrides match the original recipe path.

```toml
terrain = "terrain/hill.csterrain"
ray_top = 64.0

[grid]
no_camera = [[1, 0]]

[[objects]]
shape = "meshes/banner.glb"
position = [12.0, 0.0, 7.0]
rotation = [0.0, 0.0, 0.0, 1.0]
scale = [1.0, 1.0, 1.0]
flags = { never_culled = true }
event_id = 3

[[walls]]
points = [[1.0, 1.0], [12.0, 1.0], [12.0, 16.0]]
facing = "right"
arrival = true
```

`terrain` names a compiled terrain asset in the same folder package. A `.terrain.toml` recipe for that asset also works. Coordinates use the terrain’s world-space metres. Supply a positive `ray_top` for downward collision rays and the height of wall tops.

## Grid and collision

`[grid]` is optional. `origin` defaults to the terrain origin, `sub_cell_size` to 4 metres, and `sub_cells_per_cell` to 4. `cells = [count_x, count_z]` overrides the default main-cell counts, which are rounded up from the grid origin to the terrain’s far edges. Counts on each axis must be in 1–1024, sub-cell size in 0.5–64 metres, and divisions in 1–16. The minimap bounds match the terrain bounds.

`no_camera` lists zero-based main-cell coordinates `[x, z]` to mark as `no_camera`. Other main cells are `normal` if they contain an object’s home position or overlap a collision face, and `absent` otherwise. Object home cells are calculated from their positions. Keep object positions inside the grid, whose far edges are exclusive.

Each `[[objects]]` entry needs a local shape asset ID and `position = [x, y, z]`. Rotation is a unit quaternion in x, y, z, w order and defaults to identity. Scale is three positive values and defaults to `[1, 1, 1]`. The optional `flags` table has boolean fields `movable`, `server_owned`, `never_culled`, and `part_collision`, defaulting to false. Optional integer fields `event_id`, `event_kind`, `nation`, `link_id`, and `link_state` default to zero.

The compiler bakes solid and climb collision triangles from each placed shape in declaration order. It uses the placed object transform, the shape root’s bind transform and each collision node’s local transform. The baked grid represents a static snapshot, so use dedicated part collision for geometry that needs to move at runtime. Each face is listed once per in-grid sub-cell whose closed square it touches in x-z projection. Contact along a shared edge or corner counts for every adjacent square.

Each `[[walls]]` entry extrudes at least two `[x, z]` points into vertical quads from `-ray_top` to `ray_top`. Adjacent points must differ. Faces point to the specified `"left"` or `"right"` when following the polyline with +y up. A segment heading along +x faces −z for `"left"` and +z for `"right"`. Setting `arrival = true` additionally writes the wall to `XFAC` and indexes it in `XGRD`.

## Optional records

Use arrays of tables for the remaining sections. All indices refer to declaration order and start at zero. Optional fields default as described below.

| Table | Fields |
|---|---|
| `[[areas]]` | `geometry = { shape = "rectangle", min = [x, z], max = [x, z] }` or `geometry = { shape = "circle", center = [x, z], radius = r }`. Optional `action` is `"none"` (default), `"notice"`, or `"chat"`. Optional `text` is a string ID. `code`, `colour` (RGBA8 with red in the low byte), and `timing = [fade_in, hold, fade_out]` default to zero. `keep_effect` defaults to false. |
| `[[sound_sets]]` | Optional `loops` and `points` each hold four slots. A slot has optional `sound` (asset ID) and `interval` in seconds (default 0). Use `{}` for an empty slot. Optional `music` is an asset ID. |
| `[[sound_areas]]` | `min = [x, z]`, `max = [x, z]`, and `set` (sound-set index). |
| `[[lights]]` | `position`, `diffuse` (four RGBA floats from 0 to 1), `range` in metres, and `attenuation = [a0, a1, a2]`. `specular` and `ambient` are RGBA arrays and default to zero. |
| `[[flags]]` | `position`, optional `rotation` and `scale` (identity defaults), optional `texture` asset ID, `divisions` (1–64), `speed`, `amplitude`, `width`, and `height`. `emblem_slot` and `last_column_inset` default to zero, and `static` defaults to false. |
| `[[birds]]` | `shape` (asset ID), `pivot = [x, y, z]`, `radius`, and signed `speed` in metres per second. `radius_y` and `heading_offset` (radians) default to zero. |
| `[[object_effects]]` | `object` (placement index) and `effect` (asset ID), with at most one per object. `offset` defaults to zero, `scale` to 1, and `rotation` to identity. |
