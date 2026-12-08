# Renderer foundations

## Device and frames

The renderer uses wgpu 30 with Vulkan, Metal, or DX12. Startup requires the
adapter's BC1–BC7 texture compression feature. The client reports the preferred
headless adapter and its capabilities in `--diagnostics` and records the actual
startup adapter in crash reports.

The window renderer uses the platform's physical pixel size for its attachments
and passes the scale factor to the draw callback. It requests frames only while
the platform marks the window renderable. FIFO supplies vsync and
`AutoNoVsync` selects the backend's available unsynchronised mode or FIFO
fallback. The platform clock applies `frame.fps_cap` to frame requests. The
render thread acquires, configures and presents the surface while the event
thread polls for completion. One outstanding request and a check for pending
GPU work bound the frames in flight.

The renderer masks wgpu's instance backends to the three above, including when
`WGPU_BACKEND` is set. The workspace's wgpu dependency and the platform
diagnostics feature still compile wgpu's defaults. The client uses the
renderer backend selection for its own diagnostic probe.

## Colour and settings

| Profile `render.color_pipeline` | Stored sRGB artwork sampled as | Scene attachment | Off-screen output |
| --- | --- | --- | --- |
| `gamma` (default) | UNORM, using stored values | RGBA8 UNORM | RGBA8 UNORM |
| `linear` | sRGB, decoded by sampling | RGBA16 float | RGBA8 sRGB |

Use `ColourPipeline::color_texture_format` on colour artwork formats, including
BC formats. Data textures use their data format. Draw colours and clears in
the selected working space. Window targets prefer the corresponding native
RGBA8 or BGRA8 variant. The display shader compensates for the attachment's
transfer function when only the other variant is available.

`render.brightness` raises each displayed RGB channel in `[0, 1]` to the
configured exponent, with `1.0` as identity. It applies after resolving the
scene and converting to display sRGB in the linear pipeline. Alpha passes
through the display pass. Exponents below `1.0` brighten the image.

Include `cs_render::settings::register_profile` in the profile schema registrars.
The renderer supplies a gamma pipeline, normalisation on, and multisampling
off by default. The normalisation switch is available to later lighting code.
The player config can use the profile's sample count or override it with
`off`, `2x`, or `4x`. The target validates multisample resolve support on the
adapter and reports unsupported settings at startup.

`cs_render::settings::config_keys` adds the platform resolution, window mode
and frame pacing keys and the renderer quality, distance, effect detail, MSAA,
brightness and upload budget keys. `cs-client config schema` lists the accepted
values and defaults.

## Asset resources

Use a `ResourceCache<T>` per resource type and device. A cache lookup returns
the shared `Arc<T>` for an asset ID. Dropping the last handle drops the
resource, and `prune` removes expired keys. Use
`UploadQueue::new(settings.upload_budget)` for upload jobs and call
`upload_frame` once before recording each frame. The default is 32 MiB per
frame. Jobs larger than the budget must be split into individually charged
uploads before enqueueing.

## Off-screen tests

`OffscreenTarget::new(size)` opens a headless device with neutral defaults.
`OffscreenTarget::with_device` reuses a device and accepts render options. Call
`render` with a clear colour and draw callback, then `read_back` for a tightly
packed RGBA8 image with rows in top-to-bottom order. Copies use a padded GPU
buffer and remove padding on readback.

`testing::assert_matches` checks equal-sized images. At least 99% of pixels
must be within 8/255 in every channel, and each channel's mean absolute
difference must be at most 2/255. Both checks include alpha. A mismatch writes
`expected.png`, `actual.png`, `difference.png`, and `report.txt` under
`target/render-tests/<test_name>/`. Difference pixels show absolute channel
errors with alpha differences made visible in RGB. Tests may tighten the
thresholds, or supply a named crop with different tolerances and document the
reason in the test.

Run T-REN-01 on the default adapter from a shell without a display, then
repeat on lavapipe by selecting its Vulkan ICD manifest:

```sh
env -u DISPLAY -u WAYLAND_DISPLAY cargo test -p cs-render --test offscreen -- --nocapture
env -u DISPLAY -u WAYLAND_DISPLAY VK_DRIVER_FILES="$LAVAPIPE_ICD" \
  WGPU_BACKEND=vulkan cargo test -p cs-render --test offscreen -- --nocapture
```

Set `LAVAPIPE_ICD` to the installed lavapipe Vulkan ICD JSON file. To exercise
presentation with that same adapter, run:

```sh
VK_DRIVER_FILES="$LAVAPIPE_ICD" WGPU_BACKEND=vulkan \
  timeout 180 xvfb-run -a cargo run --release -p cs-client -- --smoke-test 120
```
