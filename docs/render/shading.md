# Classic shading and passes

The classic renderer draws triangle lists using the typed `cs_formats::mesh::Material` model.
Lighting, fog visibility and reflection coordinates are evaluated per vertex and interpolated
with perspective correction. The inverse transpose transforms `NORMAL * _CS_NORMAL_SCALE`.
`render.normalize_normals` controls whether the shader then normalises that vector. Each light's
diffuse dot product N·L is clamped to [0, 1] before attenuation. Directions are
in world space and point in the direction the light travels. Spot angles are full angles in radians.

## Submit a scene

1. Construct `passes::ClassicRenderer` with the receiving window or off-screen target's
   `GpuDevice` and `RenderOptions`. Reuse it across frames to retain pipelines and samplers.
2. Provide vertex and index buffer slices. `shading::Vertex::LAYOUT` describes the default
   interleaved layout. `ClassicRenderer::with_vertex_layout` accepts compatible locations with
   caller-defined offsets and stride. Use CCW triangles and supply a white colour, zero UVs, zero
   normal, or a normal scale of 1 for the corresponding missing attributes. Index draws support
   16-bit and 32-bit indices and can select the active range of a progressive mesh.
3. Load each material's asset handles with `MaterialTextures::load`. Use a `TextureCache` configured
   with the scene's colour pipeline and run `upload_frame` before preparing draws. Keep one
   `MaterialClock` per instance, advance it by elapsed time, and select the current
   `MaterialViews` at submission. Each inline frame can be empty. Sequences use the same instance's
   elapsed seconds in either stage and use the descriptor's frame rate and loop mode.
4. Assemble a `Scene` with camera, global ambient, lighting settings and optional fog. Apply
   `VisibilitySettings` when traversing whole shapes and characters, then use
   `Camera::sphere_visible` for shape parts. Use `begin_frame` and `submit` with the current
   model matrix, world-space sort position, material, texture views and light list of each primitive.
5. Create a `ClassicTarget` at the receiving target's physical pixel size. Call
   `ClassicTarget::prepare` with the frame and environment clear colour. Move the resulting
   `PreparedScene` into the window's `request_frame` or off-screen target's `render` callback and
   invoke `present` there. This submits the depth-backed scene and copies its working colour into
   the receiving frame, which applies the standard display transform. Recreate the classic target
   when the receiving size changes and use a separate target per window or off-screen stream.

Callers that own their attachments can use `ClassicFrame::record` directly in a render pass with the
scene colour format, sample count and a writable `passes::DEPTH_FORMAT` depth attachment. Clear
depth to 1. Both entry points take a callback for scene stages populated by other renderers.
Pipelines recorded in that callback must match the active colour and depth attachments. Restore
the viewport and scissor before returning if the callback changes them.

Opaque shapes precede opaque characters. Transparent primitives, trails and shared effect
primitives draw farthest first within each sort group, with `first` before `normal`. Equal
distances keep submission order. Each material retains its own render state in the sorted pass.

## Profile and sampling

Register both `cs_render::settings::register_profile` and
`cs_render::shading::register_profile` with the engine schema. Use `LightingSettings::from_profile`,
`material::defaults_from_profile`, `PassSettings::from_profile`, `CameraSettings::from_profile` and
`VisibilitySettings::from_profile` to get the classic scene settings. Supply any effective zone
far-plane override to `CameraSettings::camera`. The neutral material defaults are no alpha test,
linear texture and mip filtering, zero LOD bias and wrap addressing. `render.light_limit` defaults
to eight. `render.pass_order` can permute `opaque`, `water`, `transparent`, `effects` and `weather`.
`effects.shared_transparent_pass` defaults to false.

Both stages sample 2D textures. Reflection projects the XY components of the camera-space
reflection vector into UVs with V down. Stage 0 clamps the material's colour operation to [0, 1]
and `alpha_source` selects alpha from the texture, the interpolated vertex colour or their product.
Without a stage-0 texture, the interpolated colour and alpha pass through. Without a stage-1 texture,
the stage-0 result passes through. Stage 1 combines RGB and
`blend_by_alpha` uses its texture alpha as the blend weight. Fog only affects RGB.

`ClassicFrame::submit_with_base_op` lets runtime materials override `colour_op` with the
same combine modes available to stage 1. `add` adds the base texture's RGB to the lit
colour. A second stage using `blend_by_alpha` then blends that sum toward its own RGB
by its texture alpha. For this override, the result is clamped after both stages and specular.

The sampler computes LOD from the unaddressed derivatives in logical texels and applies the
material bias. Padded BC sampling folds UVs in logical space and addresses texel taps at each
logical mip, including bilinear wrap seams. Colour-encoded assets decode through their sRGB
view in the linear pipeline. Data textures and gamma-pipeline assets use stored values.

## Verification

`testing::cpu_reference` evaluates the vertex and fragment equations on the CPU and includes
a single-sample rasteriser for synthetic triangles inside the view volume. The off-screen grid
checks 2/255 at vertex samples and 4/255 elsewhere in both colour pipelines. The other scene
tests cover normal scaling, transparency and depth, all material fields, and padded BC addressing.
The grid includes the base-stage overrides followed by `blend_by_alpha`, with both textures,
either texture alone, and neither texture.

Run the tests on software Vulkan with its installed ICD manifest:

```sh
VK_ICD_FILENAMES="$LAVAPIPE_ICD" WGPU_BACKEND=vulkan \
  cargo test -p cs-render --test shading_classic --test material_profile -- --nocapture
```

On a hardware GPU, run the same command without `VK_ICD_FILENAMES`.

### Padded BC sampling against GPU filtering

The padded BC test renders each address, filter and mip mode twice. The first render uses
an unpadded RGBA texture, which the GPU's texture units filter. The second uses the padded
BC texture, which the shader filters by hand with exact float weights. The two images
cannot be expected to match exactly.

- **Why they differ.** GPUs round bilinear weights and the trilinear LOD fraction to a few
  fractional bits. Vulkan's `subTexelPrecisionBits` and `mipmapPrecisionBits` only
  guarantee 4; 8 is typical. On an RTX 4090, sampling between a 0 texel and a 255 texel
  returns only 257 distinct values, at most 1/512 from the exact blend. lavapipe filters
  in full float and matches exactly.
- **The bound.** Each rounded weight moves a blend of values in `[0, 1]` by at most
  1/512. The two bilinear axes and the mip blend together give
  `testing::GPU_FILTER_LINEAR_ERROR = 3/512`, about 1.5/255, in linear light.
- **Gamma pipeline.** The output codes are the working values, so the rounding stays below
  2/255. The test keeps its 4/255 per-channel check.
- **Linear pipeline.** The output is sRGB-encoded, and sRGB is steep near black (slope
  12.92). A 0.002 difference in linear light moves a dark code by 6/255 or more. On the
  RTX 4090, 8 dark pixels in the mirror/trilinear quad were off by 5 to 8 codes, so a
  4/255 code check fails on correct output. `testing::compare_linear` and
  `assert_matches_linear` decode each code to the interval of linear values that round
  to it. A pixel matches when the expected and actual intervals are within the bound in
  every channel, and every pixel must match. On the RTX 4090 the largest distance is
  0.0050.
- **Padding bleed is still caught.** The same test samples the padded texture the naive
  way: with scaled UVs and the GPU clamping at the physical edge. Taps at or past the
  logical edge then read padding texels, which hold the inverted colour. The linear
  comparison must reject that render with an error of at least 0.2; the RTX 4090 measures
  0.995. The 4/255 code check must reject it too. The correct padded path must match the
  same clamp reference.
