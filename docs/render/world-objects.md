# Zone objects, flags and birds

Create a classic renderer with `MeshVertexLayout::LAYOUT`. Zone shapes, flags,
birds and character draws can share that frame. Use the same `GpuDevice` for
the frame, the mesh cache and world geometry.

## Zone load

- Build one `ShapeResources` per distinct shape asset referenced by `SHAP` or
  `BIRD`. Supply the decoded `ShapeAsset`, the corresponding `MeshHandle` and
  the texture cache. Keep the resources alive while the zone draws use them.
  A placement can advance while its GPU mesh is loading.
- Construct `ZoneObjects` and `ZoneBirds` with a resolver for these resources.
  Give the birds their presentation random stream and rates from the profile.
- Resolve the zone's object effect bundles and their frame textures, mesh
  parts and emitter shapes as part of the zone load. Drain the initial starts
  in object file order into the zone's seeded effect runtime. Each start owns
  an instance whose direction, scale and position come from its placement.
- Create `ZoneFlags` from the validated zone. Keep texture handles for authored
  flag textures and active emblem overrides. `ZoneFlags::emblems_mut` updates
  or clears the shared emblem slots.
- Keep a `cs_world::zone::LightSlots` for this zone so that occupied slots survive
  camera movement and vacancies are filled by ZON-070.

## Frame preparation

1. Apply entity links and unlinks through `ZoneObjects`. Drain new starts
   after applying links so a server-owned object's effect starts on first
   show. The instance keeps its clock while its owner is hidden or culled.
2. Use the environment frame's visibility-adjusted far plane and the effective
   camera FOV. Supply the camera, elapsed time, `CellRange::from_profile` and
   `ShapeRenderSettings` to `ZoneObjects::prepare`. The object index visits
   occupied home cells in z/x order and preserves object file order within
   each cell. Hidden and out-of-range placements retain their animation state.
   A visible candidate advances before the shape culling tests. The placement
   flag `never_culled` skips its whole-shape frustum test. Its far test and
   per-part frustum tests still apply.
3. Prepare birds with the same camera and shape settings. Flight supplies world
   translation and heading for the same shape evaluation and drawing path.
   Each drawn part chooses its own progressive detail, and uses the classic
   material and texture stage state. For a moving placed part, the motion
   rotation is composed in the evaluated part's local coordinates, after the
   pivot, billboard and sway transforms in matrix order. Culling and detail
   use the resulting mesh centre.
4. Prepare flags with `FlagSettings::from_profile` and a resolver returning
   loaded 2D texture views. A missing texture passes the lit colour and opaque alpha through (REN-024, WRN-056).
   Culling or a hidden emblem freezes the cloth's phase. Static cloth has a
   fixed vertex buffer, and waving cloth updates its buffer on visible frames.
5. Construct `SceneLighting` with the same environment frame and camera eye.
   Its `begin_frame` supplies global ambient, fog and the classic light list
   to every submission in the frame. Slots 0–2 are sun, support and camera.
   Zone point lights follow in slot order, with dark entries for vacancies so
   the classic light limit still applies by slot. Sky lights have black
   specular, and zone points use their authored RGBA colours' RGB channels.
6. Advance the effects using the final camera and current character pose.
   Use `ZoneObjects::submit_with_effects` to submit each object's parts
   followed by its effect. Opaque shapes and their effects draw in REN-030
   step 4. Blended shape parts and sorted flags enter the transparent sort.
   Object effects retain their blend and depth state in the objects pass.
   `omit = ["object_effects"]` suppresses these draws while the instances
   continue to advance. With `flags.pass = "objects"`, the frame records the
   flags in file order after the objects and before characters. They still
   use their blended, depth-tested and depth-writing material. Record and
   present before preparing another frame for the same zone state.

## Debug views

Build `ZoneDebugGeometry` for the enabled views and a terrain height resolver.
Grid and event-area lines follow the sampled terrain height with a small lift.
Collision triangles distinguish both face sets and the wall and arrival bits.
Grid cell outlines identify absent, normal and no-camera cells. Record
`ZoneDebugRenderer` geometry in the classic `ScenePass::WorldUi` callback,
which keeps the scene depth test and leaves the depth buffer unchanged.

## Acceptance

`cargo test -p cs-render --test world_objects` exercises T-WRN-05 and T-WRN-06
and checks bird transforms, scene slots and debug draws. It compares the
off-screen flag and bird renders against CPU reference images.

`cargo test -p cs-viewer --bin cs-viewer world::effects::tests` checks
ZON-035 and WRN-052 with synthetic placements and effects, including the
first show, culling, draw order and pixel equality with object effects omitted.
