# Reference capture runner

Run `cs-viewer` against a content store and a directory containing REF-010 capture folders.
For client UI recordings and their comparison fields, see [UI reference captures](ui-captures.md).

```sh
cs-viewer <store> --unsigned --run-captures <dir> --report <out-dir>
cs-viewer <store> --unsigned --run-captures <dir> --report <out-dir> --filter anim/
```

The runner finds files named `capture.toml` recursively and visits them in path
order. Each manifest supplies a stable `id` and a `kind`. The optional filter
matches the start of an ID. A capture the runner cannot identify is reported
as a failure using its relative path.

The runner uses `cs_engine::capture::model::parse` to read manifests and
`cs_engine::capture::images` for PNG I/O and comparison. It prepares worlds
and characters through `cs_engine::scene`, which the interactive viewer also
uses. The viewer CLI manages capture playback, timing checks, and reports.

The store supplies the profile. Set development overrides on either the runner
or the single-screenshot command. Each assignment is validated against the
profile schema. To reproduce the supplied pixel-centre convention with a store
that still uses the renderer defaults, use these overrides.

```sh
cs-viewer <store> --unsigned --run-captures <dir> --report <out-dir> \
  --profile-set render.normalize_normals=false \
  --profile-set render.lod_bias=-1 \
  --profile-set render.pixel_center_offset=0.5
```

`render.pixel_center_offset` ranges from −1 to +1 physical pixels and defaults
to 0. Positive values move each 3D projection right and down. The viewer
window, headless batch rendering, and captures all use the same adjustment.

## Recordings

- For a **screenshot**, put the reference next to the manifest as
  `expected.png` or use any filename if the folder has exactly one PNG.
  Generate a synthetic reference with
  `cs-viewer <store> --unsigned --capture <capture.toml> --out <png>`.
- For an evenly spaced **sequence**, use `[sequence]` with `rate` (frames per
  second), `start` (seconds), `count`, and `files` (for example,
  `"frame-%02d.png"`). Frame numbering starts at zero and sampling is at
  `start + index / rate`.
- For an uneven **sequence**, supply `[[frames]]` in nondecreasing time order,
  each with a relative `file` and a time `t` in seconds. Each entry may include a
  `mask` list of `[x, y, width, height]` rectangles or tables containing `rect`
  and an optional `reason`.
- For animation **timing**, supply `[timing]` with a description of `start`,
  a relative CSV `file`, `tolerance` in seconds, and
  `columns = ["t", "event", "frame_before", "frame_after"]`. The CSV header
  must use those names in that order. The recognized markers are
  `sound_mark_0`, `sound_mark_1`, `strike_mark_0`, and `strike_mark_1`.
- For **character sound timing**, use
  `columns = ["t", "mark", "sound_column", "sound_id"]`.
- For **effect-trigger timing**, use
  `columns = ["t", "effect_capture", "effect_row", "sound_id", "sound_file"]`.

Character playback starts at the object’s `frame` without an initial blend.
A sequence shows the pose at the last completed 1/30-second update, including
the initial pose at time zero. Playback uses the authored wrap or pause-blend
mode by default. Set `play = "once"` to hold the last key after the clip ends.
The timing comparison checks marker order and seconds through the last
expected timestamp plus the tolerance. It includes frame numbers and trail
events in the JSON report for diagnosis. Trail events are outside the CSV
marker comparison. An empty timing CSV with a valid header checks the span
from zero through the tolerance.

A manifest can name other recordings in `notes`. The report preserves the
notes. The runner supports one MiB per manifest, 100,000 image entries per
sequence, and up to 1,000,000 animation updates per recording. Recording paths
are relative to the capture folder.

### UI capture face format

For UI comparisons, `fonts/fonts.toml` may supply a `[text_face]` with
`family`, `regular`, `bold`, `licence`, and optional `italic` and `bold_italic`
(REF-003). Font and licence names refer to files directly inside `fonts/`.
A capture manifest may supply a `text_face` table that replaces the
repository default or set `text_face = "stock"` to use the profile faces.

The selected face table may include `[text_face.raster]` or its inline-table
equivalent. All four keys are required when the table is present.

| Key | Accepted values |
| --- | --- |
| `hinting` | `"truetype_v40"` runs TrueType instructions at integer ppem with vertical grid fitting. `"none"` uses unhinted outlines. |
| `pen` | `"whole"` rounds glyph positions to whole pixels. `"quarter"` uses the profiled mode's normal placement. |
| `levels` | Integer from 2 to 256. |
| `table` | Exactly `levels` integer alpha values from 0 to 255. |

The comparing run maps each coverage byte `c` to
`table[round(c × (levels − 1) / 255)]`. When the resolved face table omits
`raster`, TST-012 uses the same rasterisation as the player client.

## Character equipment

Use `equipment = [{ slot = 0, item = 1001 }]` on a character object. Slot and
item numbers come from the mounted profile's equipment and item tables. The
viewer uses the lowest-ID looks row that names the descriptor and applies
optional `face` and `hair` values when assembling the outfit. Equipped
characters in sound timing captures also use the outfit's sound slots.

Set `"effects.weapon_effects" = false` in `[settings]` to hide weapon glows,
gated effect plugs and weapon trails. Ungated plugs stay visible when their
own show rules allow it. Standalone captures advance attached effects at
30 Hz from the first pose.

## Effect sequences

In a standalone scene, add an effect bundle and its start time to the object list.

```toml
[[scene.objects]]
asset = "fx/boards.cseffect"
position = [0.0, 0.0, 0.0]
heading = 1.57
trigger = 0.0
```

The bundle starts directly from its asset. The heading rotates its authored
forward axis about +Y. Ground queries use a flat plane at y = 0 and apply
the profile's `effects.ground_lift` for lifted samples. Use a scalar or
uniform scale if the effect needs scaling. An explicit effect object on a
zone capture is reported as skipped.

The runner advances the effect at 1/30-second updates. For a trigger between
updates, the first update advances it by the elapsed fraction since the
trigger. Every capture starts with fresh effect serials and the same
presentation seed. The renderer submits billboards, ground fans and mesh
parts through the classic scene's effect passes.

Each frame is compared when no particle part is live or dying. Both reports
mark skipped frames and give the reason. A sequence with skips is reported
as skipped if its compared frames pass. Any compared frame that differs
fails the sequence. Use `--capture` to render a single image even when it
contains particles.

## Sound timing

For character sound timing, supply one animated character with a looks row
and an ANI-040 `action` such as `walk`, `attack`, `idle` or `die`. The action
selects the sound slot, and `clip` and `frame` supply the marks. Captures
without `action` still infer it from the clip and expected rows.
Use `sound_mark_0` and `sound_mark_1` (or `0` and `1`) in the `mark`
column. A value such as `14|15` in the `sound_id` column accepts either ID.
The runner checks sound order, mark, ID and time. Extra sounds through the
last expected time plus the tolerance fail the capture. A timing CSV with
only the header uses the tolerance as its observation window.

For effect-trigger timing, each row starts a fixed request from
`tables/effects.cstbl` at the given time. Placement comes from a matching
effect object in the timing scene or from the capture named in
`effect_capture`. The timing scene camera takes precedence over the linked
camera. With no linked capture or matching object, the origin is the
default position. With no recorded camera, the camera is at the origin.
Run from the capture root to resolve referenced IDs anywhere in the suite.
A run rooted at `sound/` also looks in its sibling `fx/` folder.

Set `"audio.effect_distance"` in `[settings]` to the camera distance limit,
in metres. A sound can start only strictly inside that limit. The mixer
uses the profile's AUD-021 attenuation values. The sound probe records
actual triggers using the mixer's sample clock. An empty `sound_file` or
`sound_id` of 0 expects silence. Otherwise the sound ID and the table's
resolved file must match the CSV. These runs use null audio output.

## World screenshots

Set `zone` to the zone asset ID, with `time_of_day` in game seconds and
`weather = { preset = 3, percent = 65 }`. Supply the recorded `[camera]` and
`[viewport]`. The viewer loads the same world scene as `--zone`. It selects
the lowest-ID row in `tables/zones.cstbl` that names the asset. Add
`zone_row` to select a different row naming that asset.

The optional quoted `date` uses `YYYY-MM-DD` in the profile's game calendar
and defaults to `2026-01-15`. It sets the initial date for the moon phase.
The clock advances the calendar if settling crosses midnight. Each omitted
`[settle]` key uses its default.

```toml
[settle]
lead = 120
frames = 360
step = 0.03333333333333333
time_scale = 10
```

The viewer starts at `time_of_day - lead`, wrapping within the game day. It
applies the row's time and weather holds and processes the requested weather
with the server intensity rules. The camera stays fixed while the world
advances by `frames` steps of `step` real seconds at `time_scale` game
seconds per real second. The viewer then renders the next frame. Set
`frames = 0` to skip the settling steps. Each step advances up to one game
day. The recording time and update limits also apply to world captures.

During settling, `"video.view_distance"` in `[settings]` uses the profile's
view-distance range and defaults to its maximum. The row's view factor and
the immediate weather visibility determine the settling far plane. The
recorded `camera.far` controls the rendered projection, culling and linear
fog distance. The viewer applies `video.texture_quality` and the
`_characters`, `_objects`, and `_terrain` overrides to their respective
draws. An override of `same` inherits the global quality. A shared texture
may be loaded at different mip levels when its groups request different
qualities.

CS seeds its presentation effects for repeatable runs. Use a tolerance for
random content spread across the view, such as rain and snow, and masks for
localised content, such as object effects. Companion captures can also list
`omit = ["object_effects", "weather_particles"]`. The weather particle systems
still update and consume random draws when their drawing is omitted.
`object_effects` is accepted for M2 captures. The M3 object pass will use it
when submitting effects after each object's parts.

## Comparison and reports

A global `[[mask]]` entry has a viewport-bounded `rect = [x, y, width, height]`
and a `reason`. A frame’s mask is added to the global mask. Masked pixels are
excluded from the comparison. An image with no comparable pixels fails.

The TST-010 default requires at least 99% of compared pixels within 8/255 in
every channel and a mean absolute difference of at most 2/255 in each RGBA
channel. Override any of those limits with a top-level inline table such as
`tolerance = { channel = 10, within = 0.98, mean = 2.5, reason = "Rain covers parts of the view" }`.
`within` is a fraction from 0 to 1. Errors use units of 1/255, unspecified
thresholds use their defaults, and `reason` is required. Every comparable
frame in a sequence must pass. Timing captures still specify `timing.tolerance` in seconds.

The runner writes `report.json` and `report.md` and prints the totals for
passes, failures, and skips. Image results give the share within 8/255 and
mean absolute RGBA differences, both per frame in JSON and aggregated across
each capture. Both reports show any tolerance override and its reason.
A PNG mismatch writes `expected.png`, `actual.png`, and
`difference.png` beside the report under `failures/` (TST-011). The runner
exits nonzero if any capture fails.

A missing asset produces `prerequisite missing: <asset>`. The runner skips
equipment that requires an unavailable looks row, UI-only images, and
measurements with a reason. Unknown manifest fields are
reported as warnings. The runner applies the viewer’s supported settings,
including brightness, multisampling, texture quality, weapon trails, and
debug views. It lists ignored keys in the report. Standalone viewer scenes
always draw assets at full detail as required by REF-013.

## Tests

```sh
cargo test -p cs-viewer --test integration t_ref_01_runner_matches_synthetic_screenshots_sequences_and_timing
cargo test -p cs-viewer --test integration t_ref_01_runner_matches_synthetic_world
cargo test -p cs-viewer --test integration t_ref_01_effect_sequences_apply_masks_and_omit_particle_draws
cargo test -p cs-viewer --test integration sound_timing_exit_check
cargo test -p cs-engine
cargo test -p cs-viewer --test fidelity
```

The first test builds a synthetic release and checks the runner, including
lossless screenshot and sequence reproduction and independently calculated
animation event times. The world test checks explicit and default scene
inputs and requires zero pixel difference. On Linux a software Vulkan
adapter such as lavapipe can run the GPU tests.

The external fidelity test runs the `viewer`, `anim`, `fx` and `sound` subdirectories of
`CS_REFERENCE_DIR` against `CS_CAPTURE_STORE`. It prints `SKIPPED` when
either variable is unset and writes available reports under
`target/capture-fidelity/`. Keep external recordings and their generated
artifacts outside version control.
