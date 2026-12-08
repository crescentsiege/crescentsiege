# Character runtime

`cs_world::character_runtime` evaluates character attachments, weapon trails, cloaks, LOD and pose
layers on the CPU. Use the types in [Character formats](../formats/character.md) to load the assets.
`CharacterSet::check` resolves the layer ranges and plug joint indices, including any slot overrides.

## Frame order

1. Select the update LOD with `lod::select_lod` and `LodPass::Update`. Advance the animation
   controllers and apply the visibility test with `Culling::is_visible`. The profile provides the
   crowding thresholds and can override the far-plane and sphere constants.
2. Evaluate attachments with `plug::world_matrix`. Pass current character-space joint matrices
   before inverse binding. With column vectors the result is placement × joint × plug, so a vertex
   is transformed by the plug first. A joint absent from the pose suppresses its plug.
3. Sample trails and select the LOD with `LodPass::Draw`. Advance each visible cloak once with
   the draw LOD. Use the selected index for parts and cloak grids, and the continuous LOD value for
   progressive plug detail.

The character's threshold table takes precedence over the profile table. Each crowding threshold is
a minimum count for advancing one row, starting with row zero. Reduced detail advances one more row.
Row selection saturates at the last row. The first threshold strictly above the LOD value wins.
For each part in profile slot order, use `part_primitives` to get drawable primitives at the
selected index. A missing or empty LOD omits the part.

`layers::apply_layers` takes the current pose and two already evaluated character-space poses.
With an upper clip, joint zero and the inclusive lower range take the main pose. The inclusive
upper range takes the upper pose. Other joints keep their previous matrices. The main pose has
precedence at joint zero and on overlaps, which `CharacterSet::check` reports. Without an upper
clip the entire pose follows the main clip. Parts use their original weights against the selected
joint matrices. A part can draw on both layers through its vertex influences.

## Trails

Pass the main controller's frame and the active clip to `plug::trail_vertices`. The active clip
is the upper clip when it is playing. The callback samples the whole skeleton without blending
and supplies the requested joint matrix. Each complete trail window opens at its start marker and
closes at its end marker. The runtime ignores markers outside the clip and clamps older samples
to the clip start.

The returned vertices are in character space, with the A and B edges alternating from newest to
oldest. Apply placement and draw them as a triangle strip in the transparent pass. Use two-sided
unlit, untextured shading, depth writes disabled and `src_colour, one` blending.

## Cloaks

Construct a `CloakSimulation` with the parsed descriptor and the plug-local grid positions and
authored normals. Vertex order is bottom row first. Both models integrate over the full grid.
`lod_grid` supplies the row and column subset to draw with the simulated positions and original
normals. A cloth cloak uses its cloth model at LODs in `cloth_lods` and its simple model at other
LODs with grids. A simple cloak always uses its simple model. On a model switch the simulation
starts that frame's step again at the authored positions with zero velocities and no sampled
wind. A LOD change within the same model keeps the particles.

Pass the movement state `Stand`, `Walk`, `Run` or `Back` in `CloakFrame`.

- The simple model pins the fixed rows and the rows at or above the anchor. It takes one step
  per visible frame and damps velocity after moving. The state's gravity acts as acceleration.
  The state's movement force and the four-neighbour spring forces are divided by mass. A
  nonzero movement force samples one random angle step from 0 through 9. The force angle
  runs from local +Y toward local +Z.
- The cloth model pins the fixed rows and keeps the listed x coordinates at their authored
  values. It links vertices one or two steps apart in the same row or column. It caps the time
  step at `max_dt` and uses the current state's move rate. At the start of a positive step, it
  samples wind on first use, when the interval is due or when the movement state changed.
  The clock uses capped simulation time and keeps the remainder on an interval re-roll.
  The wind angle runs from world +X toward +Z. Facing rotates the wind into plug-local
  horizontal axes before applying the state's z offset and clamp.

Springs in both models read the positions at the start of the step and use the authored
distances as rest lengths. A culled cloak or a LOD without a grid pauses the simulation. The
caller supplies a seeded stream of random words to `advance`. Cloth uses one word for wind
angle and one for speed on each re-roll. The same seed and frame sequence reproduce the
same results.
