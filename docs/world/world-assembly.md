# World assembly

`cs_world::assembly` handles the CPU side of package-backed world loading.
It opens the effective `zones` schema through a `ProfileSource`. The package
adapter provides verified bytes and checks asset kinds. `ZoneAssets::load`
decodes the zone and its terrain, resolves each distinct placed or bird shape,
checks object-effect references in the package, and builds `ZoneCollision`
from `GRID`, `FACE`, `XGRD` and `XFAC`. The lists retain their original sub-cell
and face order. Collision uses the profile settings and the same terrain
height query as the renderer. See [Zone collision](collision.md) for the mapping.

`EnvironmentAsset` parses the environment using the effective game-day
length. `WorldEnvironment` applies ENV-004/005 for offline entry and evaluates
weather requests through ENV-070. A fresh environment starts at the profile
time and authored initial values, then applies row holds. In a row with
a weather lock, the viewer requests base intensity on entry and lets the
locked preset clamp it. With an unchanged environment asset, a row change
keeps the clock, visual, and weather runtime and reapplies the new holds.
The viewer reinstates the underlying requested preset when a weather lock
is removed.

`cs-viewer` owns the scene orchestrator so the window and headless tools
can share one frame path and reuse their package resolver and GPU caches.
It resolves textures for the terrain, water, shapes, flags, sky and weather
before switching scenes. Every authored dependency required for drawing
must load as its expected type. Empty optional references retain the
renderer defaults. The row's preload list is processed before selection.
Preloaded meshes and textures stay in the viewer cache for the lifetime
of the row. Other preload assets are read and checked where a format
reader is available.

A row change with both asset IDs unchanged retains the complete scene
including placement animation, water, flags, birds and light slots. It
applies the new row settings and preload list. A change to either asset
rebuilds the zone stages. An unchanged environment asset keeps its live
state even when the zone asset changes. The next selection is committed
only after the loads succeed. Zone loading has no session or network step.

## Frame stages

1. Derive the WRN-001 far distance by multiplying the view setting by the
   row factor, truncating to metres, and multiplying by ENV-061 visibility.
   Preview the visibility for the elapsed step so terrain, water and placed
   objects can cull with the same far plane used later for fog and drawing.
2. Select terrain patches and update visible water, then advance candidate
   placed objects. Advance the environment using the resulting camera.
3. Advance birds and visible flags. Update zone-light slots and combine
   them with the three environment lights.
4. Evaluate event-area transitions and sound-set membership at the
   camera's x/z position. The viewer has no player, HUD or audio consumer
   for these events.
5. Submit the prepared draws to the classic renderer. It applies REN-030
   and the profile's pass order, including the shared transparent sort.
   Collision, grid, area and active triangle edge overlays use scene depth.

Object-effect references are resolved at load. Effect playback, audio, and
player-specific area and arrival actions are outside this world viewer.
See [cs-viewer](../tools/cs-viewer.md) for world controls and the fly-through
exit test.
