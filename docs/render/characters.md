# Character rendering

Upload validated `cs_formats::character::part::PartData` with `GpuCharacterPart::new`.
Match each part's joint indices to its skeleton with `PartData::check_skeleton`.
A GPU part shares its source vertices, influences and indices between instances.
Keep a `PlugMesh` per attachment instance. It takes a shared `MeshHandle` and
the mesh index in that asset. The drawer updates the progressive indices using
the character's continuous LOD value.

## Draw a frame

1. Advance the animation controllers and update trails through `cs-world`.
   Select draw LOD using the draw crowding row and detail setting. Pass it to
   the cloak simulation and the drawer. Pass `None` if the runtime culled the
   character.
2. Sample `Animation::pose` after updating the controllers. Pass the resulting
   pose, placement, parts and plugs in their profile slot order to
   `CharacterDrawer::prepare`. Pass resolved plug joint indices and the active
   trail strips from `character_runtime::plug::trail_vertices`. For a cloak,
   pass its simulation, authored grid primitive and resolved plug joint.
3. Select a `MaterialViews` for each material through the instance's material
   clock. A part can also supply a runtime overlay, which uses UV0 and modulates
   the first texture stage. Pass a `CloakDressing` for the cloak instance.
4. Call `CharacterDraw::submit` on the classic frame. Construct the
   `ClassicRenderer` with `CharacterDrawer::VERTEX_LAYOUT`, which matches shared
   GPU meshes. All draws in that frame use this layout. Continue with
   [classic scene preparation and presentation](shading.md).

Preparation uploads one CPU skinning palette per visible instance with drawable
parts. The compute shader writes weighted positions using every nonzero
influence in set order, up to 64 per vertex. A weight sum of 0.9 scales the full
weighted sum accordingly. All-zero weights keep the authored position. For
static normals the shader copies the authored normal and normal scale. For
animated normals it applies the weighted linear portions of the same matrices,
with the classic normalisation setting applied during shading.

The prepared draw owns its output buffers. Preparing another pose or changing
progressive plug detail leaves earlier prepared draws usable. Skinning and index
copies are submitted on the same queue as the classic scene, with no per-frame
GPU wait. A missing part LOD draws no geometry for that slot. A plug with an
out-of-range attachment joint draws neither its mesh nor its trail. The classic
pass sorter places trails alongside transparent materials. Trail vertices use
the runtime's colour and position, with source-colour additive blending and
depth writes disabled.

## Cloak surface

Both simulation models use the same draw path. The drawer triangulates
the selected grid subset and applies the plug's attachment matrix. It uses
simulated positions, the authored normals and the first UV set. The
`[cloak.render]` table defaults to two-sided faces and clamped addressing.

`CloakDressing` takes loaded base, blend and emblem views and diffuse RGB in
the scene's working colour space. Use `CloakDressing::item` with the resolved
plug base view for an item cloak. That supplies black diffuse colour and
omits the blend and emblem. A clan dresser can supply all four values per
instance. Use `CloakDressing::loaded_view` to skip the placeholder of a
streamed texture while its real view is pending.

The cloak's lit RGB is its diffuse colour under the fixed lights. With the
default operators, the base texel adds to that result, so a black diffuse
colour leaves the base texel unchanged. The blend texel then replaces the
sum by its alpha. A missing base adds zero and a missing blend skips its
stage. These stages use the first UV set. An emblem substitutes for the
blend stage when its view is loaded. The renderer draws the emblem cells a
second time with UV1 stretched across the bounds of all authored emblem
cells. U increases with column and V starts at the top. Only cells present
in the selected grid subset draw in the second pass.

The cloak draw supplies the table's two fixed directional lights in order.
If directions and colours are omitted, the engine uses two half-intensity
white lights pointing diagonally down from either side. The scene's
`render.light_limit` applies per draw. A cap of zero disables both fixed
lights, a cap of one keeps the first light at its original intensity, and a
cap of two or more uses both.

## Verification

Run the off-screen character tests with Vulkan. Set `VK_ICD_FILENAMES` to the
software Vulkan ICD manifest when using lavapipe.

```sh
WGPU_BACKEND=vulkan cargo test -p cs-render --test character_gpu -- --nocapture
```

T-CHR-03 copies the compute output back for comparison with a CPU reference.
The synthetic animation test reads skinned vertices and checks classic scene
pixels across several frames, including progressive plug detail, trail
placement, cloak deformation, the upper-body layer and a part absent at the
chosen LOD.
T-CHR-07 compares GPU images against the classic CPU reference for unlit base
colour, lit addition, missing textures, opaque blend, emblem coverage and
loading, and an item cloak's plug texture. An additional test checks the
default two-texture cloak from its back face with out-of-range UVs and light
caps of zero, one and eight.
