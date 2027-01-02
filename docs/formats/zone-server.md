# Server zone file

The `.cszsrv` file is UTF-8 TOML (ZON-022, ZON-101). A `zones` row names it in its nullable `server`
column. Folder packages infer kind `zone` and role `server`. Both `cs-pack build` and `cs-pack release`
require that role for the file and reject it in the client-facing `zones.preload` list. The asset entry uses zone format version 1, shared with `.cszone`.

Use `cs_formats::zone_server::ZoneServer::from_slice` to read validated, typed data. The module's
`validate` function checks bytes and `ZoneServer::check` checks an in-memory value. Errors from TOML
include the source location where available. Semantic errors identify the key and use zero-based
indices for entries. Unknown keys fail validation, including keys inside trigger and area tables.

```toml
format = 1
start = { position = [8.0, 0.5, 8.0], heading = 0.0 }

[[bind]]
id = 1
nation = 1
position = [8.0, 0.5, 9.0]
heading = 0.0
radius = 1.0

[[warp]]
id = 1
trigger = { rects = [[10.0, 9.0, 12.0, 11.0]] }
to_zone = 2
to_position = [16.0, 0.875, 16.0]

[[warp]]
id = 2
trigger = { circle = [18.0, 10.0, 1.0] }
to_zone = 2
to_position = [16.0, 0.875, 16.0]
```

## Records

Positions are `[x, y, z]` in metres. Headings are radians. Rectangle triggers, blocks and confinement
rectangles use inclusive `[min_x, min_z, max_x, max_z]` bounds. Circle shapes use `[x, z, radius]`.
Distances, radii and time spans are finite and nonnegative. Positions and angles are finite.

| Key | Fields |
| --- | --- |
| `format` | Required, integer 1 |
| `start` | Required, `position` and `heading` |
| `events` | Optional `.csevt` asset ID |
| `walk_grid` | Optional `.cswalk` asset ID (SVD-022) |
| `[[bind]]` | Up to 64. u16 `id` and u8 `nation`, unique as a pair (ZON-101); objects' `bind` names an `id`; `position`, `heading`, `radius` |
| `[[warp]]` | Up to 1,024. Unique u32 `id`, `to_zone` in 1–65,535, `to_position`. Optional `trigger`, `name` and `notice` string IDs, and `to_heading`. Defaults are 0 for u32 `group`, u32 `price`, `spread` and u16 `min_level`, and `[]` for `nations` (list of u8) |
| `[[spawn]]` | Up to 65,536, in file order. Fields below |
| `[[object]]` | Up to 1,024. Unique u32 `event_id`, `position`, u8 `nation` and `service` (`bind`, `warp`, `event`, `service`, or `none`). Optional `range`. Supply `bind`, `event`, or `item_service` for their corresponding services |
| `[[area_event]]` | Up to 256. u16 `code`, u32 `event`, `on = "enter"` or `"leave"` |
| `[[switch]]` | Up to 256. Unique u32 `object` disjoint from `[[object]]` IDs, `kind = "lever"` or `"flag"`, u8 `nation`. Optional u32 `gate` and `block`. Optional bool `open` defaults to false |
| `[[surface]]` | Up to 64. Unique `name` of 1–64 bytes and `triangles`: 1–4,096 lists of nine finite numbers (three corners of x, y, z) in the model's own space, as the collision part of a `walk_on` look (ZON-105) |
| `[weather]` | Optional. `presets` holds up to 32 entries of u8 preset `id` (1–255), `weight`, and `intensity = [min, max]` percent (0–100). At least one weight is positive. `interval = [min_s, max_s]` gives ordered bounds in seconds |

Switches that name the same gate must agree on `open`. `cs-pack build` checks this in format 1 (WAR-003, WAR-053).

A trigger contains exactly one of `rects` (1–256 rectangles), `circle` or `object` (u32 event ID).
Omit `trigger` for a group-only warp. An empty `nations` list allows any nation. An omitted
`to_heading` keeps the character's heading.

Every spawn requires a positive u32 `template` key and exactly one of `position` or `area`. The area
contains `rect` or `circle`. A spawn rectangle preserves its authored corner order so `placement = "first"`
can use the first corner. A `confine` rectangle must contain the fixed position or at least one area corner.

| Spawn field | Accepted values and defaults (SVD-010) |
| --- | --- |
| `count` | 1–1,000, default 1 |
| `heading` | Radians or `"random"`, default `"random"` |
| `respawn` | 0–86,400 seconds, default 60 |
| `move` | `stand`, `wander`, `path_loop`, `path_once`, default `stand` |
| `path` | Up to 64 positions `[x, z]`, default empty. Path movement needs at least one point |
| `respawn_mode` | `always`, `once`, `never`, default `always` |
| `placement` | `random` or `first`, default `random` |
| `confine`, `zone_object` | Optional rectangle and u32 event ID |
| `room`, `marks` | u16 defaulting to 0, and up to eight named i32 marks defaulting to an empty table |
| `objective`, `war` | Optional u32 objective link and u16 war ID |
| `id_index` | Optional u32: the running index of the spawn's first copy; its copies take the next `count` indexes |
| `talk_arg` | Optional u32: replaces the template's `talk_arg` (`npc_combat`) when these copies are talked to (NQS-002). 0 means their talk runs nothing; absent keeps the template's |
| `surface` | Optional name of a `[[surface]]` of the same file: players walk on it while a copy is present, placed by the copy's position, heading and scale (ZON-105). An unknown name fails validation |

## Package checks

The packer checks each warp destination against the `zones` table, each grid reference against a server-role
`.cswalk`, and each spawn template key against `npc_templates` (SVD-011). Terrain checks use
the terrain of each zone row naming the server file and the profile's edge margin (TER-033). A spawn point,
path point, or entire area outside the terrain fails validation. A partly outside area produces a warning.
Two spawns whose `id_index` ranges overlap fail validation, whichever server files they are in (SVD-012).
A spawn's own `talk_arg` is checked as its template's would be: for a template with `talk = event` or `quests` the
event must exist, and for `warp_list` the warp group must be one of the spawn's zone (SVD-004).

Folder builds with dependencies or overlays can defer checks for assets or tables supplied externally.
Release composition checks the winning assets and rows after overlays. [Walk grid assets](walk.md)
describes the `.cswalk` format and its checks.

| Acceptance | Coverage |
| --- | --- |
| T-ZON-12 | File structure, ranges, consistency and rejection of role `both`. Movement, warp execution and arrival correction are server runtime tests |
| T-ZON-13 | Format dispatch for `.cszone` and `.cszsrv`, role inference, and `zones.server` extension checks |
| T-SVD-03 | Typed spawn fields and defaults, path and confinement checks, and terrain bounds. Spawn creation order and entity IDs are server runtime tests |
