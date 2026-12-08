# Zone collision

`cs_world::collision` runs ZON-040 through ZON-050 over world-space triangles in metres. The same
`ZoneCollision` can serve client queries and server arrival checks.

## Mapping a decoded zone

| Decoded data | Runtime field |
| --- | --- |
| `HEAD.grid_origin` `(gx, gz)` | `ZoneCollision.grid.origin` as `Vec2::new(gx, gz)` |
| `HEAD.sub_cell_size`, `sub_cells_per_cell`, `cells_x`, `cells_z` | The corresponding `Grid` fields |
| `HEAD.ray_top` | `ZoneCollision.ray_top` |
| `GRID` type bytes | One `MainCell` per main cell in `ZoneCollision.cells`, with kinds `Absent`, `Normal`, `NoCamera` for values 0, 1, 2 |
| `GRID` ordinary lists | `MainCell.face_lists`, `k * k` lists for each present cell |
| `FACE` | `ZoneCollision.faces` in section order, or an empty vector if the section is absent |
| `XFAC` | `ZoneCollision.arrival_faces`, with `None` for an absent section and `Some` for a present section |
| `XGRD` | `MainCell.arrival_face_lists`, `k * k` lists for each present cell when `XFAC` is present |

Keep the main-cell vector in `b * Mx + a` order. Walk the `GRID` and `XGRD` list streams in parallel with
the type stream, advancing only on a present main cell. An absent cell has empty list vectors. When
`XFAC` is absent, all arrival list vectors are empty. Within a present cell, sub-row increases in z and
sub-column increases in x. Preserve every face index in list order, including repeated entries. Copy
`v0`, `v1`, `v2` in counter-clockwise front order and preserve the raw flag byte. `Face::WALL` is bit 0 and
`Face::ARRIVAL` is bit 1. The zone reader validates section lengths, geometry and index ranges before
conversion.

`walk_sub_cells` returns whole-grid `(i, j)` coordinates. It intersects closed squares within the
floor-based candidate bounds, sorts by first entry, then z and x, and applies the cap after filtering
cell types. A segment with a single x/z location uses that location's sub-cell. Arrival face lists are
consumed in this order, including each list's original index order.

## Query inputs and results

- Construct a `Ray` with a unit world-space direction. For cursor queries, set its origin to the near-plane
  point under the cursor. A reversed hit's normal points toward the side that was tested.
- `ground_height`, `camera_eye` and `check_arrival` take a TER-031 height callback returning `None` outside
  the terrain. `GroundHeight::on_object` identifies a surface winning over the terrain and lets the movement
  caller bypass the terrain slope rule. The camera applies its terrain floor at the resulting eye location.
- `ground_pick` takes the caller's TER-036 pick result, including any box fallback, and compares it along the
  cursor ray. The result identifies the source. Equal distances select the zone face.
- Supply visible part-collision objects to `movement_probe` with their current world-space triangles, centres,
  and bounding radii after scaling by the largest scale. Pass `None` when object collision is disabled for the
  query. The result includes the hit and whether its distance refuses the step.
- Supply the current frame's drawn triangles and their material sidedness to `object_pick`. The returned index
  addresses the supplied objects. Equal distances follow increasing camera distance, then input order.
- Call `check_arrival` on the server with the original position and a horizontal unit facing before sending the
  position. The terrain callback runs after a wall adjustment. When there is no ground at the adjusted location,
  the adjusted position keeps its height.

## Profile

Register the engine schema through `cs_profile::engine::profile_schema` and resolve its values with
`CollisionSettings::from_profile`. The default step-up limit is 1 m. The current scalar schema represents
this field as text in `profile/collision.toml`. Use `step_up = "1.0"` for a metre limit or `step_up = "none"`
for an unlimited query. `CollisionSettings::from_profile` validates the decimal limit. A scalar profile type
that accepts a number or a named sentinel would allow bare numeric TOML for this key.
