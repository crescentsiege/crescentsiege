# Sky and weather

Retain one `world::sky::EnvironmentRenderer` per scene camera. Give it the classic renderer's
GPU device and render options and read `SkySettings` from the loaded profile. Build the scene
camera with the effective near and visibility-scaled far planes. Pass the same frame from
`cs_world::environment` to `ClassicTarget::prepare_environment`, with a resolver for its asset
IDs. Resolve filterable 2D `MaterialTexture` views from the texture cache in the current colour
pipeline, including the logical UV scales of padded images. The resolver can supply a loading
placeholder. An absent view samples opaque white.

`prepare_environment` clears to the frame's sky colour, records the sky at REN-030 step 2 and
records weather at the existing weather stage, including when `render.pass_order` moves it.
The usual stage callback is still available. A caller that owns its attachments can call
`EnvironmentRenderer::prepare`, use the returned clear colour, then record the two stages in
its depth-backed classic pass.

The sky removes view translation and keeps the scene projection, including its clipping planes
and pixel-centre offset. Draw order is the horizon and lower panel, stars, moon, disc, glow, flare,
both outgoing cloud layers and any incoming cloud layer. Point sizes use physical pixels and each
visible point expands to a screen quad. Sun parts use additive blending. Other sky draws use
source-alpha blending. Depth writes and fog are disabled throughout the sky.

The weather uploads each system once and instances it across the camera's XZ cell and its eight
neighbours. Rain is a line list. Snow and petals are two-sided triangle lists. All weather draws
can be occluded by scene depth and leave depth unchanged. The environment frame carries the
existing `weather.fog` switch and per-vertex fog settings. Snow's arbitrary border RGBA is
emulated per texel tap, including partial bilinear coverage at the logical edge. Cloud textures
wrap. Celestial sheets and petal images clamp at the texture boundary. All textured draws use the
classic filter, mip filter and LOD bias defaults.

| Profile key | Default | Effect |
| --- | --- | --- |
| `sky.panel_axis_quirk` | false | Use −Z whenever the view's X direction is exactly zero. Otherwise the panels keep the last usable horizontal heading during a vertical view. The initial heading is −Z. |
| `sky.sun_cull_square` | false | Use viewport width for the vertical rejection bound of the sun and moon squares. |
| `sky.star_size` | 1 | Star point size in physical pixels. Zero hides stars. |
| `weather.fog` | false | Apply environment fog to weather. |

T-WRN-07 through T-WRN-09 use synthetic textures and CPU references through the normal classic
scene preparation and presentation path. The 16:9 square-culling test also observes texture
resolution for offscreen squares, where rejected and clipped draws look identical in readback.
