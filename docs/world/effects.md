# Effects runtime

`cs-world::effects` advances effects independently of graphics and submits world-space primitives to a
`PrimitiveSink`. A numeric test can collect the same submissions into a `Vec<Primitive>`. An `EffectFrame`
borrows the camera after movement and the ground queries for that frame. Use the same frame for simulation and
drawing.

## Instances and parts

Create one `EffectRuntime<R>` per client run, with `R` the client's request data. Use `resolve_seed` at startup
to resolve a clock seed when the developer seed is zero. Request instances, attachments and glows take serials
from this runtime. Presentation choices outside instances use its stream 0. The shared PCG32 implementation is
available under `cs_world::effects::random`. Environment presentation retains its existing streams and draw math.

`spawn_request` stores the request data, places the instance and starts it. `update_requests` removes dead
requests, calls the caller's movement and hit callback, and advances each surviving request in creation order.
The cap counts live and dying requests. A refusal increments the runtime counter and leaves the next serial
available. Owners retain instances returned by `create_persistent` and start, update and draw those instances
with their own lifetime. `Instance::parts` exposes the clocks and states for numeric comparisons.

A start makes all parts ready and preserves their clocks. With FXR-009 and ENG-024, the instance and part
clocks accumulate each frame's `f32` step in `f32`. A ready part starts as soon as the instance clock reaches
its start time, and advances on that step. Bundle lifetime and the dying request timeout expire once the
instance clock exceeds the limit. A live part with a finite lifetime stops when its clock reaches
`life + fade_in` and its clock is set to that sum. Billboard, ground and mesh fade-outs end when their clocks
reach `fade_in + life + fade_out`. Both threshold sums use `f32` arithmetic. A dying part whose end test
passes resets and skips its kind's step. A dying particle part ends on the step after its last particle ends.
Billboard and ground flip-books use `floor(part_clock × frame_rate)`, also in `f32`. An immediate stop
resets the instance and parts. An instance that loses its last part ends on its next step. Dead requests
are removed at the start of the following step.

Use `Instance::update` with the caller's simulation step. REF-014 fixed sequences sample after
`round((start + N / rate) / step)` steps for frame N, using the manifest's `step` (default `0.033333333`)
rounded to `f32` for simulation. An effect triggered between steps starts its instance at the next step
boundary and advances on subsequent steps. With the default step, a part due at 0.2 seconds first starts on
step 7. The nearest `f32` to 1/30 instead reaches that threshold on step 6.

`PartFactories` supplies the typed particle, billboard and mesh handlers. Handlers use `PartBehavior` for
kind-specific reset, step, end and draw.

## Particle draw replay

Pass `EffectRandom::with_replay` through `create_persistent_with` to supply the exact bounded integer for
each draw, beginning with the creation reset (FXR-004, MAP-166). The callback receives the exclusive upper
bound, including `effects.random_steps` for a life, size or box coordinate pick. Creation and whole-instance
resets visit particle parts in asset order. Each pool reset appends the alive list to the free queue, then
draws life and size for every slot in free-queue order, even when the pick endpoints match. At creation
the free queue is in slot index order, so a part of N particles starts with 2N draws.

Each update visits parts in asset order. A dying part that enters a step with an empty alive list resets
its pool on that step. A live part can emit on its first step after reset. Emission takes each slot from
the front of the free queue and adds it to the alive list. A spread spawn draws the angle if the floored
spread is at least 1, then the roll with bound 360. A gather spawn has no direction draws. Both draw box
coordinates in z, y, x order. After emission the part steps the alive list in emission order. Each particle
that ends draws life, then size and returns to the back of the free queue (FXR-030 to FXR-035).

## Mesh parts

When a mesh shape's root has no translation keys, it uses the part's offset as the root translation. The part
frame rotates and scales that translation and applies the offset again in its own position. Keyed rotation and
scale replace their own components. Emitter shapes keep the root's own translation (FXR-051).

Mesh parts and emitter shapes measure the animation in 1/30-second frames. The rounded frame at the latest
root key time gives the animation length F, including the time of a held end key. Mesh loops wrap shape
frames between F − 1 and F to negative frames and extrapolate the first key interval backwards. Emitters
sample those frames before wrapping, so they read the held end value when the asset supplies one.

Each shape part with multiple textures accumulates its own `f32` flip-book index, adding
`dt × frame_rate` on shown steps that pass the mesh cull test. Supply the current camera's viewport aspect
and near and far distances in `EffectCamera` for frustum culling in numeric replays. Culling uses the
placed centre of the mesh's local box and the unscaled local radius multiplied by `effects.mesh_cull_factor`.
The visibility result also controls submission of the mesh. The index survives resets and restarts. Loops
take `floor(index) mod frame_count` at draw time. Non-looping flip-books stop drawing when that frame
reaches the frame count (FXR-050, FXR-052).

## Ground and camera

Ground parts integrate velocity before position, grow their size, and turn their fan about world +y. They
sample the terrain with profile lift, or the standing surface without profile lift, independently at each
vertex. The part's lift is added after sampling. When a sample is absent, the part uses its own world height
as the base. `TerrainGround` connects those queries to TER-031 terrain and a supplied standing-height function.
A ground part emits an empty-texture frame when an in-range texture slot is empty and leaves empty-frame
material policy to the renderer. An expired non-looping sequence emits no fan.
Captures without a zone use terrain and standing height zero. A ground part’s own lift is added (REF-013).
Zone effects use the profile’s ground lift, which defaults to 0.1 m.

`ShakeQueue` accepts qualifying hit or landing notifications and holds up to eight delayed triggers. A due
trigger starts the phase at zero if the camera is free and no shake is running. The zero-phase frame only
advances. Each later frame moves a freshly built camera by the difference between the curve at the current
phase and its previously sampled value. The look-at point moves by the configured multiple, and the eye
gets TER-035 ground clearance. The shake applies the difference on the first frame at or above the end phase
and then stops. Its last curve value carries into the next shake (FXR-111). Fixed mode clears the active
phase and consumes triggers that become due in that mode. Future triggers retain their delays.

## Capture draws

`omit = ["effect_particles"]` filters particle quads from capture draws. The simulation still advances
particles and consumes their random draws in normal order. Fixed sequences can name individual files in
`[[frames]]` to supply additional masks. The report counts the union of global and per-frame masks
(REF-010). The zone renderer submits an object’s effect after its parts while the object is visible
(WRN-052, ZON-035).

## Profiles and settings

The engine schema supplies FXR-121 defaults. `render.transparent_max` defaults to 16,384. Event bindings use
`[events.<event>]` in `profile/effects.toml`, with an `ids` array (at most 16 effect IDs), a `choice` of `first`,
`nation` or `random`, and a `joint` (an i16, default −1, or `highest`). An empty list leaves an event unbound.

The engine events are `level_up`, `respawn`, `hit`, `critical`, `move_marker`, `quest_available`, `quest_active`,
`quest_ready` and `familiar_level_up`; only the engine starts them. A profile may also bind events of its own
under any other name, with the same fields and value rules (FXR-098):

```toml
# profile/effects.toml
[events.parade]
ids = [901, 902]
choice = "nation"
joint = "highest"
# or, at the top level: events.parade.ids = [901, 902]
```

A profile event name is one lowercase key segment, `[a-z][a-z0-9_]*` of at most 64 bytes, that is not an
engine event's name; writing an engine event's name sets that engine event's binding. Omitted fields take the
defaults above. Only the server's `effect` event action starts a profile event, on its entity with the entity as
source and destination; the effect's motion comes from `effects.motion` (FXR-090). The engine never starts a
profile event, the action never starts an engine event, and a name with no binding starts nothing.
`cs_profile::engine::effects::profile_events` lists a loaded profile's own events, and
`EventTable::action_request` builds the request for one.

`EffectRuntime::from_profile` checks the shared-pass ordering, increasing thinning distances, and the ordered
shake bands with one rate per band plus a final rate. The common `Profile::load` can call the same
`cs_profile::engine::effects::validate_profile` when the cross-key validation is wired there.

Use `EffectSettings::for_profile` for player defaults. The sorted-pass budget is the smaller of the profile
limit and the player's primitive limit. The client settings layer owns persistence for these settings and the
developer-only `effects.seed` configuration key.


### Profile motion bindings

`profile/effects.toml` accepts a `motion` map of up to 256 effect IDs
as decimal strings. A request without a motion uses its effect ID's
binding, or fixed motion if the ID has no binding. The supported values are
`straight`, `homing`, `fixed` and `sweep`. A request with its own motion
keeps that motion and its parameters.
