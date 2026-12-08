# CPU terrain and water

`cs_world::terrain::Terrain` takes a terrain asset and `TerrainSettings`. World coordinates are
metres, with +Y up, +X east and +Z south. For TER-003, `cell_triangles` uses the diagonal
from (i, j+1) to (i+1, j) when i + j is odd, and from (i, j) to (i+1, j+1) when even.
Height, normal, slope and pick queries all use those triangles, as do the TER-030 generated
sample normals. Height queries interpolate the containing triangle and exclude the maximum x
and z edges. Normal queries return up within the configured edge distance. At an interior
sample they return the decoded normal with its stored magnitude or the generated unit normal.
Between samples they return the unnormalised upward cross product in square metres.

`allows_move` first checks the destination margin, then applies the uphill slope test at the
start. The caller supplies whether the destination is terrain and whether the mover is a GM.
`constrain_camera` clears the terrain height by the caller's near-plane distance.
`pick` starts at the camera and checks the cell and its neighbours at cell-size march intervals
while inside the terrain margin. It returns the nearest forward hit in the first successful
neighbourhood. A miss returns the camera-centred box surface. The projectile query checks both
endpoint heights and returns the starting xz with y set to its terrain height plus 0.1 m.

## Water

`cs_world::water::Water::new` warms ponds once at zone load. Both construction and frame
advance accept a predicate taking a body index and its culling sphere. Each body accrues
animation time during visible frames. Rivers scroll V and take at most one bob update per
frame, resetting the elapsed time to zero on that update. The zone clock advances shared
caustic playback using each texture sequence's specified rate and loop mode.

Each pond keeps its fractional step remainder between frames and skips updates while
hidden. All neighbour transfers use the heights at the start of the step. The solver sums
forces before updating velocities and heights. The ceiling clamps height and preserves
velocity.

## Profile defaults

| Key | Default |
| --- | --- |
| `terrain.edge_flat` | 10 m |
| `terrain.edge_margin` | One cell of the active terrain |
| `terrain.pick_box` | 4000 m |
| `move.max_slope` | 0.6430 |
| `water.river_scroll` | 0.01 per second |
| `water.bob_interval` | 0.1 s |
| `water.bob_step` | 0.001 m |
| `water.bob_limit` | 0.02 m |
| `water.pond_diagonal` | 4.94974747 |
| `water.pond_force` | 0.001 |
| `water.pond_rate` | 36 steps per second |
| `water.pond_warmup` | 2000 steps |
| `water.pond_warmup_visible_only` | false |

`TerrainSettings::from_profile` resolves an omitted edge margin to the active terrain's cell
size. The profile schema shows 4 m for the default TER-001 cell size. An explicit override is
always a distance in metres.
