# Zone runtime

`cs_world::zone` uses decoded `cs_formats::zone` records. World, shape root and part matrices are available
to callers for animation and drawing. Part-collision triangles are available to callers independently
of the map faces stored in the zone asset.

## Zone table

The engine registers `zones` and uses the existing `sound` table for music references. Compile sources
with the effective profile schema. `sun_hour` accepts hours 1 through 23. `Zones::open` binds the engine
columns, checks `clock_lock` against the supplied game day length and requires the nullable
`clock_lock_date = [year, month, day]` whenever `clock_lock` is set. Both columns may be omitted together.
Added profile columns remain accessible through the underlying table.
`ZoneRow::shares_world_with` compares the world asset and environment IDs when changing rows.

## Placed objects

Construct `PlacedObjects` with a decoded zone and a resolver for its shapes. A server-owned object begins
hidden. Linking an entity affects every placement with the matching nonzero event ID. The caller resolves
motion data by event kind and entity state. An absent motion row restores the resting angles. When several
entities claim one event ID, the most recent link owns the placements. Unlinking that entity restores the
initial state. Advance the placements selected for the frame using elapsed time in seconds.

Collision triangles use drawable part meshes refined to full detail. Their placement includes the
animated shape root and the part rotations from the last collision rebuild. A part reaching its target
refreshes the sampled rotations for the object. Hidden objects contribute no triangles.
`drain_effect_starts` emits load-time and first-show effects with the world position, scale and quaternion
needed by the effect system.

## Areas and lights

`area_codes` returns all containing areas' codes in file order, including duplicates. `AreaState::update`
emits the chosen notice or system-chat action, then the effect stop when applicable. The caller resolves
text IDs and stops the configured player effect if it is playing. `areas.stop_effect` is an effect table ID
and zero disables it. `areas.notice_colour` is packed RGBA8.

`LightSlots` retains lights already in range and fills the remaining slots in file order. Use
`LightSlots::from_profile` for `lights.zone_slots` and `lights.zone_range`, then call `update` with the
camera position and read the slots in order.

## Flags and birds

`FlagCloth` provides local vertices and triangle indices. Pass the frame's culling result to
`FlagCloth::advance` so culled flags freeze their phase. Use `EmblemSlots` to set or clear a shared
texture or hidden override for a nonzero slot.

`BirdRates::from_profile` reads each `birds.rate_*` range as `[minimum, maximum, step]` in radians per
second. `BirdFlight` draws four rates once using the caller's seedable source of uniform u64 values.
Elapsed time advances the phases and yields the bird's world position, heading and matrix.

The profile also defines the flag culling factors and pass, per-axis object cell range, arrival notice
colour/timing/clock and view distance bounds. Arrival notice timing is `[fade_in, hold, fade_out]` in
seconds. The existing camera FOV, camera near plane and maximum view distance keys apply to zones.
