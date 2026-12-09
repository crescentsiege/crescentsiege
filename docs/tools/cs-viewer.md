# cs-viewer

`cs-viewer` is the Crescent Siege asset and zone viewer for developers and
artists. It opens a built content release through `cs-pack-core`, lists
resolved assets grouped by kind with search, and provides orbit and free-fly
cameras in ARCH-111 coordinates (right-handed, Y-up, +Z forward) with TOML
camera state save/load for reference capture reproduction. It can also
compile and open a development folder package directly.

The viewport uses the classic renderer for static and progressive meshes,
animated shapes, skinned characters, and zones. Signed and unsigned releases use the
same asset resolver and render paths in the window and off screen.

## Usage

Open a signed release with realm verification:

```text
cs-viewer <store-dir> --realm-file <file.csrealm> [--channel <ch>] [OPTIONS]
```

Open an unsigned local development release (logs a warning):

```text
cs-viewer <store-dir> --unsigned [--channel <ch>] [OPTIONS]
cs-viewer <store-dir> --unsigned --zone <id>
```

Open a development folder package in the window or render it off screen.

```text
cs-viewer --content <dir> [OPTIONS]
cs-viewer --content <dir> --render-all --out-dir <directory>
```

`--content` compiles and validates one folder with the same pipeline as
`cs-pack build`, keeps the compiled assets in memory, and shows the folder
as development content. The folder must include any profile needed to
compile its tables. The viewer loads a snapshot on startup. Restart the
viewer after changing source files.
[Development package format](cs-pack.md#build-a-package)

Render release assets, fly through or benchmark a zone, reproduce a screenshot, or verify a capture directory without opening a window.

```text
cs-viewer <store-dir> --unsigned --render-all --out-dir <directory>
cs-viewer <store-dir> --unsigned --fly-through <id|all> [--frames N]
cs-viewer <store-dir> --unsigned --sound-log <id> [--frames N] [--out file.csv]
cs-viewer <store-dir> --unsigned --bench <id> [--resolution 1920x1080] [--frames N] \
  [--characters N --character <asset>] [--crowd representative|identical]
cs-viewer <store-dir> --unsigned --bench-scene <capture.toml> --stats-file <stats.csv>
cs-viewer <store-dir> --unsigned --capture <capture.toml> --out <image.png>
cs-viewer <store-dir> --unsigned --run-captures <directory> --report <out-dir> [--filter <id-prefix>]
cs-viewer --render-layouts <store-dir> --out <directory> [--viewport WxH]
```

Headless modes also accept signed releases via `--realm-file`. The [capture runner](capture-runner.md) describes manifests, reports, and fidelity tests.

Inspect configuration:

```text
cs-viewer config schema
cs-viewer config dump [--config <file>] [--set <section.key=value> ...]
```

### Options

- `--realm-file <file>`: realm configuration (`.csrealm`) used to authenticate
  the release via `cs_pack_core::verify_release`.
- `--channel <ch>`: release channel name. Defaults to the realm file's channel
  in verified mode, or `live` with `--unsigned`.
- `--unsigned`: bypass signature verification and open the release through
  `Resolver::resolve` (development only; logs a warning). Cannot be combined
  with `--realm-file`.
- `--content <dir>` opens a folder package in developer mode. It is mutually
  exclusive with `<store-dir>`, `--realm-file`, `--channel` and `--unsigned`.
- `--camera <file>`: load the initial camera state from a TOML file. Pressing
  `C` writes the current camera state back to this path (or `viewer-camera.toml`
  in the working directory when `--camera` is omitted).
- `--smoke-test <frames>` opens a window and exits after presenting the
  requested number of frames. It opens the requested `--zone`, or selects the
  first `mesh` asset if present. A load or rendering error produces a nonzero exit.
- `--zone <id>` opens a row from `tables/zones.cstbl` in the window.
- `--fly-through <id|all>` renders a scripted flight off screen. Use `--frames N`
  to select a positive frame count per zone. The default is 120.
- `--bench <id>` measures a zone fly-through off screen. It defaults to 1920×1080.
  The optional character flags add animated copies of one character asset.
  `--crowd identical` runs synchronized playback for comparison with the default representative crowd.
- `--render-all --out-dir <directory>` renders all M1 scene assets and reports
  failures per asset.
- `--capture <capture.toml> --out <image.png>` renders the requested shot as
  an RGBA8 PNG.
- `--run-captures <directory> --report <out-dir>` compares captures under the directory and writes JSON and Markdown reports. Add `--filter <id-prefix>` to select capture IDs.
- `--profile-set <key=value>` overrides a profile constant or switch in memory after loading the release. Repeat the flag for multiple values. The viewer validates each assignment against the schema and uses the last value for repeated keys.
- `--config <file>`: load configuration from `<file>` instead of
  `viewer.toml` in the platform settings directory.
- `--set <section.key=value>`: override a configuration key (repeatable).
- `-h`, `--help`: print usage text and exit `0`.

## UI and asset browser

The viewer uses `egui` (`0.37`) rendered through `egui-wgpu` over
`cs-platform`'s window and input layer. To stay within the repository's
dependency license allowlist, `egui` is built without `epaint_default_fonts`:
the viewer loads a system TrueType font when available and installs a built-in
5x7 ASCII bitmap `GlyphRasterizer` fallback.

The left panel displays:

- The release identity and trust state (`verified` or `UNSIGNED`), or the
  folder path marked `DEVELOPMENT`.
- Case-insensitive substring search by asset ID.
- Resolved assets grouped by kind in order: `mesh`, `character`, `skeleton`,
  `animation`, `part`, `plug`, `texture`, `others`.
- Details for the currently selected asset (ID, kind, format version, role,
  providing package, uncompressed/stored size).
- Camera mode, eye/target coordinates, and quick actions (`Mode`, `Frame`,
  `Save`).

Selecting a mesh, shape, or character opens it in the viewport. Shapes use
their authored root animation, camera-facing parts, sway and progressive detail.
The viewer shows asset and dependency errors in the browser. The View panel
toggles the ground grid, triangle edges, bounds, collision meshes and normals.
Standalone collision assets also open on their own. Shape collision overlays
follow the animated root, and character collision overlays follow the current
skinning pose and LOD.

### Character controls

The Animation panel selects the main clip, plays or pauses it, adjusts speed
and scrubs the timeline frame. Choose the clip's authored loop behavior or
**Once and hold**. When an upper-body range is available, a second clip can
play on that range. The View panel toggles cloak surfaces and weapon trails.

The Appearance panel shows the current part in each slot, permits replacement
with a `part` asset from the release and can empty a slot. The viewer checks a
replacement against the active skeleton and retains the previous part if the
replacement fails. Turn individual plugs on or off and select automatic
character LOD or a fixed index from 0 to 3. A part absent at that LOD is hidden.

Set `part_slots` and `plug_slots` in the release's `profile/looks.toml` and
declare `looks` in the profile manifest's `parts.values`. The lists give the
available slots and their draw order. Each defaults to an empty list, which
uses the slots in the character descriptor in name order. Part files carry no
slot tag, so each part picker offers all package parts.

## World mode

Select a row in the browser's **Zones** group or pass `--zone <id>`. Search
matches the zone ID, name, label and zone asset path. Releases without a zones
table can still open their individual assets.

Use the free-fly controls to explore. Drag with the left or right mouse button
to look, move with WASD, and use E or Space to rise and Q or Ctrl to descend.
Shift boosts travel speed and the mouse wheel changes it. **Frame (F)** returns
to the aerial starting view. **Save (C)** saves the current pose for
`--camera`. Zone projection uses the profile lens and the active view distance.

The **World** panel sets the game time, clock scale, weather preset, weather
intensity and view distance. A row clock lock disables time and scale edits.
A weather lock fixes the preset and still lets you change its intensity.
**Camera collision** is off initially. Turning it on applies the zone's
camera-face query and the terrain height floor. **Weapon effects** controls
weapon glows and gated effect plugs. Debug switches show collision faces,
the typed cell grid, event area outlines and the wireframe of visible scene
geometry.

A failed browser selection displays the error and keeps the current scene.
An explicit startup zone that fails to load exits with an error. Assembly and
row changes are described in [World assembly](../world/world-assembly.md).

## Headless rendering

### Layout previews (LAY-060)

```sh
cs-viewer --render-layouts store --out previews
cs-viewer --render-layouts store --out previews-wide --viewport 1920x1080 \
  --ui-scale 1.25 --highlight-ids='button_*'
```

The command opens the `live` release unsigned by default. Use `--channel`
to select another channel or `--realm-file` to verify the release. It draws
each selected registry layout at rest over a transparent background, with
authored text, profile font roles and the release's default language strings.

The viewport defaults to 1024×768 physical pixels. Each window uses its
registry placement, including relative anchors and the highest matching
`by_width` variant, with a preview for each authored nation variant. Scale
comes from the release's `ui.scale` default or lock. Use `--ui-scale` to
preview another factor from 1 to 3 in steps of 0.25. Headless `auto` uses 1.

PNG filenames follow the mounted layout asset path, for example
`previews/layouts/login.cslayout.png`. If an asset has multiple placements,
subsequent filenames add `@2`, `@3`, and so on before `.png`. The command
prints the window, nation and filename for each preview.

`--highlight-ids` draws yellow outlines and bitmap ID labels for named
controls, including hidden controls. Use `--highlight-ids='pattern'` to
match whole IDs case-insensitively. `*` matches any sequence and `?` matches
one character.

Each `missing control ID` line has the form
`missing control ID: <window> / <asset> / <path> (<mark>)`: the registry
window, the layout asset (`(no layout)` when the window has none, and then
every control it expects is listed) and the unresolved control path,
followed by the control's mark (HUD-007):

- `required`: the window cannot work without it. A numbered series' missing
  first element is listed as `required`.
- `run`: an element after the first of a numbered series, such as the world
  list's group names. The client tries the elements in order and stops at the
  first one the layout lacks without a report, so only a missing first
  element is an error.
- `optional`: the client leaves it out without a report.
- `required when <condition>`: required only while the condition holds.
  Front-end screens name a realm condition, such as `required when the realm
  has a website` or `required when registration is open` (otherwise
  optional). Other windows name the profile setting under which their rules
  use the control, such as `required when nqp.helper.page_view does not cover
  the help lists`.

A control the layout has, but with another kind than its binding needs
(HUD-008, HLP-001), is unresolved too. It is listed in the same way with
`wrong kind` in place of `missing`:
`wrong kind control ID: <window> / <asset> / <path> (<mark>)`, for example
`wrong kind control ID: helper / ui/helper / txt_back (required)` for a
journal `txt_back` authored as a button. A path that is missing for one
nation and of the wrong kind for another is listed in both forms. HUD
windows whose lookup passes over a control of another kind and keeps
searching list such a control as missing.

Every window the client binds controls in is checked: the front-end screens,
the HUD, and the skill, item, social, companion, world and helper windows.
The viewer uses the same binding tables, marks and `ids` mappings that the
client resolves, so both list the same controls. Front-end screens that no
binding table covers use their control roles, including
`profile/ui/screens.toml` overrides and the default paths used by the
client. Within each layout, `required` lines come first, then `required
when` lines, then `optional` ones. Controls the window only hides, bindings
mapped to an empty ID, and controls whose setting is off are not listed. The
check covers all declared nation and width variants, with each variant
checked for the nations that show it. Missing IDs are diagnostics and the
PNGs still render.

### Zone fly-through (M2 and REN-061)

The fly-through renders 1024×768 frames using the same world stages as the
window. A numeric ID selects that row. `all` uses the lowest ID for each
distinct zone asset and visits the selected rows in ID order. Both modes fail
if their selection is empty or unknown.

The first half of the frames, rounded up, sample an aerial lap about the
terrain centre. It has a radius of 38% of the terrain width and points inward.
The height above the sampled ground is 9% of the terrain width, limited to
10–80 m. The remaining frames sample a forward-facing lap at a radius of
25% and 1.5 m above ground. Each lap starts on the +X side. A one-frame run
takes the first aerial sample. Both passes use the TER-031 height query.

Simulation advances at 60 Hz using a fixed presentation seed. The viewer
requests the locked weather preset when available, otherwise the first preset
with particles, then the first non-base preset if there is one. It requests
the preset's maximum intensity. The zone still applies its time and weather holds.

Each frame completes a GPU readback. Results report mean, nearest-rank p95,
and maximum elapsed milliseconds per zone. Timing includes CPU preparation,
GPU rendering and readback. Any asset, camera, render, or GPU validation
failure is reported with its zone and causes a nonzero exit.

### Fixed-scene benchmark (ENG-110, ENG-114)

```sh
cs-viewer store --unsigned --bench-scene formation/capture.toml --stats-file formation.csv
cs-viewer --content ./formation-package --bench-scene formation/capture.toml --stats-file formation.csv
```

The benchmark loads a viewer [world capture](capture-runner.md#world-screenshots).
Characters stay at their recorded world positions and headings. The benchmark
plays the selected clips and uses the normal world culling, crowding, character
detail and draw cap. Use `pose = "bind"` to hold a bind pose or `play = "once"`
to hold the last frame of a clip. Face, hair and equipment use the capture
loader's [equipment fields](capture-runner.md#character-equipment).

Set the viewport to 1920×1080 for the reference hardware protocol. The
offscreen run is uncapped and has no vertical sync. It runs for 10 seconds
of warm-up and 60 timed seconds, then prints the nearest-rank 99th percentile
and maximum wall frame times through GPU completion. Animation and simulation
continue from the warmed-up scene. It runs the world's
audio mixer with null output. `--bench-seconds N` is a test override for 1–60
measured seconds with no warm-up.

Copy the example scene file and replace the zone and character asset IDs,
weather preset, clip names and positions with those in your package.
[Example formation capture](viewer-formation.capture.toml)

For a moving view, replace `[camera]` with one or more `[[camera_path]]`
entries. Each entry has the same pose fields and a time `t` in seconds. Start
at `t = 0.0` and use strictly increasing times. The camera holds the first pose
during warm-up, interpolates during the measured run, and holds the final pose
after the last key. The viewer screenshot command samples the same path at
zero. The capture runner samples it at each recording timestamp.

### Statistics CSV (ENG-120 to ENG-122)

Pass `--stats-file <path>` with a development folder or unsigned release.
It works in the viewer window, with `--bench-scene`, or with a timed `--bench`.
The CSV has one header row and one row per completed second. Benchmarks exclude
warm-up. The seconds start at 1. Each frame contributes to the window in which
it started. Render counts are from the last frame in that window. Durations
are in milliseconds and timing columns per step or pass are window means.

| Group | Columns |
| --- | --- |
| Frame | `second`, `frame_fps`, `frame_last_ms`, `frame_mean_ms`, `frame_p99_ms`, `frame_max_ms`. Timed benchmarks also report `frame_cpu_ms` and `frame_cpu_<step_or_pass>_ms` |
| Render | `render_draw_calls`, `render_triangles`, `render_characters_lod0` through `render_characters_lod3`, `render_sorted_primitives_dropped`, `render_upload_pending_bytes` (texture and mesh bytes waiting to upload). Timestamp-enabled timed benchmarks also report `render_gpu_ms` and supported `render_gpu_<pass>_ms` |
| Memory | `memory_process_resident_bytes` on Linux, `memory_gpu_allocated_bytes` on backends that report GPU allocations |
| Assets | `assets_mesh_loading`, `assets_mesh_ready`, `assets_mesh_failed`, `assets_texture_loading`, `assets_texture_ready`, `assets_texture_failed` |
| Entities | `entities_store_size` (characters in the formation or preview), `entities_drawn` |
| Effects | `effects_live_instances`, `effects_refused` |
| Audio | `audio_playing_voices`, `audio_stolen_voices` |

The header omits metrics unavailable in the selected mode or on the GPU.
Asset columns count live cache entries. Draw and triangle counts cover classic
scene geometry and environment passes, including characters. Each character
with admitted geometry contributes once to its selected LOD. Refused effect
requests and stolen audio voices are totals since the scene started.

Press **Ctrl+Shift+F** in the viewer window to cycle through the statistics
levels. In developer mode the full level includes the four character LOD
counts.

### Zone sound log (AUD-051, AUD-052, AUD-060 to AUD-062)

`--sound-log <id>` runs the same scripted path with the camera as the
listener. It advances the mixer through null output, using no audio device.
The default is 120 frames. Write to stdout or use `--out file.csv`.

The CSV contains `t,sound_id,voice_kind,x,y,z,gain,pan`. Time is in seconds
on the mixer clock. Coordinates are in metres and are empty for centred
voices. A zone sound asset without a sound-table row uses ID zero.

### Release validation (M1 and REN-061)

`--render-all` frames each asset at full detail. A mesh or shape produces
`<asset-id>.png` in the output directory. A character produces
`<asset-id>/clip-0000-start.png`, `clip-0000-middle.png` and
`clip-0000-end.png` for each zero-based clip index. Images use the configured
`window.width` and `window.height`. The command prints a summary with asset
successes, failures and PNG count, and exits nonzero if any asset fails.

### Screenshot capture (REF-010, REF-013, REF-020)

A viewer capture can place multiple assets in one scene. Supply the camera
position, target, up vector, vertical field of view in degrees, clip planes
and output viewport. Scene overrides supply the clear colour, ambient light
and directional, point or spot lights. A fog-enabled viewer shot uses linear
depth fog between the camera clip planes and the scene clear colour.

```toml
id = "viewer/synthetic-attack"
kind = "screenshot"

[camera]
position = [2.0, 1.5, 5.0]
look_at = [0.0, 0.7, 0.0]
up = [0.0, 1.0, 0.0]
vertical_fov_deg = 45.0
near = 0.05
far = 100.0

[viewport]
width = 800
height = 600

[settings]
"video.brightness" = 1.0
"video.msaa" = "off"
"video.texture_quality" = "high"

[scene]
clear_colour = "#223344"
global_ambient = [0.4, 0.4, 0.4]
fog = false

[[scene.lights]]
type = "directional"
direction = [0.3, -1.0, -1.0]
diffuse = [0.7, 0.7, 0.7]
ambient = [0.0, 0.0, 0.0]
specular = [0.45, 0.45, 0.45]

[[scene.objects]]
asset = "characters/hero/hero.cschr"
position = [0.0, 0.0, 0.0]
heading = 0.0
scale = 1.0
clip = "attack"
frame = 81.0
```

A clip can be a name or zero-based index. A character’s `frame` is an absolute timeline frame. A shape’s `frame` samples its root key track at `frame / 30` seconds. Use `pose = "bind"` for an authoritative bind pose. An object without
pose, clip, frame or time also uses bind pose if it is a character. Optional
`time` is in seconds. It advances shape and material animations, supplies
one deterministic cloak update for an animated pose and selects a character
frame at the clip rate when `frame` is omitted. Capture playback time clamps
to the end of the clip. For an object at the origin, the fields `asset`,
`clip`, `frame`, `time` and `pose` can also appear at the top level.

For viewer equipment, `scene.objects.equipment.parts` maps slot names to part
asset IDs and `scene.objects.equipment.plugs` maps attached slot names to
booleans. Point and spot lights accept `position`, `range` and `attenuation`
(`[a0, a1, a2]`). Spot lights also accept `direction`, `inner` and `outer`
(full cone angles in radians), and `falloff`. The optional
`settings.effects.weapon_effects` toggles weapon trails.
`settings.debug` accepts `grid`, `wireframe`, `bounds`, `collision` and
`normals`. All are off by default. Viewer captures render the scene at full
detail without the UI. The runner reports a skip for captures requiring zone state, looks dressing, or effect bundles.

### Verification

```sh
WGPU_BACKEND=vulkan cargo test -p cs-viewer -- --nocapture
```

The synthetic release tests check every preview PNG for rendered geometry and
compare screenshots and animation sequences with zero-error tolerance. Timing fixtures check walk, attack, and once-and-hold marker schedules. The window
smoke tests use Xvfb on headless Linux. To run on software Vulkan, set
`VK_ICD_FILENAMES` to the installed lavapipe ICD manifest.

## Camera controls

World coordinates follow ARCH-111: metres, right-handed, +Y up, +X east (red
axis), +Z south/forward (blue axis). Heading `0` faces `+Z`, and positive yaw
turns counter-clockwise seen from above.

| Input | Orbit mode | Free-fly mode |
| --- | --- | --- |
| Left/Right drag | Orbit yaw and pitch | Look around |
| Middle drag | Pan target | Pan position |
| Mouse wheel | Zoom distance (`0.1 m`..`1000 m`) | Adjust fly speed |
| `W` / `S` / `A` / `D` | — | Move forward/back/strafe |
| `E` / `Space` | — | Move up (`+Y`) |
| `Q` / `Left Ctrl` | — | Move down (`-Y`) |
| `Shift` | — | 3x movement speed |
| `Tab` | Toggle between Orbit and Free-Fly (preserves eye & view direction) | Toggle between Free-Fly and Orbit |
| `F` | Frame current asset bounds (or default origin bounds) | Frame current asset bounds |
| `C` | Save camera state to TOML | Save camera state to TOML |

### Camera TOML format

```toml
mode = "orbit"
position = [1.71, 2.28, -4.49]
target = [0.0, 0.8, 0.0]
up = [0.0, 1.0, 0.0]
distance = 5.0
yaw = 3.4915926
pitch = -0.3
fov_y_deg = 45.0
near = 0.05
far = 2000.0
```

## Configuration

Configuration follows ARCH-060 through ARCH-062: built-in defaults, optional
`viewer.toml` (or `--config <file>`), `CS_<SECTION>_<KEY>` environment
variables, then repeatable `--set section.key=value` flags.

| Key | Default |
| --- | --- |
| `log.level` | `"info"` |
| `log.filter` | `""` |
| `log.max_files` | `5` |
| `log.max_file_mib` | `10` |
| `window.width` | `1280` |
| `window.height` | `720` |
| `window.mode` | `"windowed"` |
| `engine.max_step` | `0.1` (seconds, 1/60 to 1; `0.016666667` is accepted) |
| `frame.vsync` | `true` |
| `frame.fps_cap` | `0` |
| `pack.max_asset_size` | `268435456` |
| `pack.max_manifest_size` | `67108864` |
| `pack.max_assets_per_package` | `1000000` |
| `pack.max_packages_per_release` | `64` |
| `viewer.grid_half_extent` | `20` |
| `viewer.fly_speed` | `5.0` |


## Frame-time benchmark

`--bench` follows the same aerial and low laps as `--fly-through`. It runs
a 10-second warm-up and collects samples over 60 seconds. With `--frames N`,
it warms up for one frame and takes exactly N samples. Use the fixed-count
mode for smoke tests. Character copies are positioned in a camera-facing
formation so the character draw workload follows the moving view. The
formation moves closer when the character's populated LODs require it.
The default `--crowd representative` distributes copies across the available
idle, walk, run and attack clips, using names or profile action bindings.
An attack can also be identified by its hit events. If none of those clips
are available, it uses the first moving clip. Each copy samples its own
seeded phase at a fixed time step and wraps at the clip boundary, preserving
phase separation through authored end holds and blends. `--crowd identical`
uses the original synchronized default-clip playback.

The report prints the crowd mode and the clips used by the representative
crowd. For the 100-character synthetic workload, the skinned-instance range
is `100–100` and the skinning-pass range is `1–1`. The pass dispatches work
for the independent poses together. Larger geometry can use more dispatches
within the same compute pass to fit the device's storage and dispatch limits.

The report names the adapter, graphics backend, driver and platform, then
prints the range of skinned instances per frame and the mean, p50, p95, p99
and maximum times in milliseconds. CPU render-pass rows measure command
recording. Additional CPU rows cover camera movement and crowd placement,
world preparation, character LOD selection, animation, cloak simulation,
skinning preparation and batch submission, attachment preparation, draw
submission to the classic renderer, scene preparation and final submission.
SkinPrepare packs palettes and describes the geometry. SkinSubmit measures
compute recording and queue submission. AttachmentPrep includes PlugPrep,
TrailSample and CloakGeometry, ScenePrepare includes Classic, and FrameSubmit
includes SceneCopy and Display. The skinned-instance count includes characters
that reuse a skinned range. The skinning-pass count records the compute
passes executed. Total CPU runs through final submission and Total Wall runs
through GPU completion. The benchmark does no framebuffer readback.

GPU rows measure the classic pass, skinning, scene copy and display using
timestamp queries on adapters that support them. Individual stages inside
the classic pass also have GPU rows when the adapter supports in-pass
timestamps. CPU rows are available on every adapter. The GPU total adds
skinning to the interval from the classic pass through display. Classic
stage rows overlap the aggregate Classic row.

Run the synthetic workload with zone 1 and the generated hero at 1920×1080.
The first viewer command establishes the zero-character baseline.

```sh
cargo build --release -p cs-testdata -p cs-pack -p cs-viewer
target/release/cs-testdata generate --out synthetic-folder
target/release/cs-pack build synthetic-folder --out synthetic-store
target/release/cs-pack release --out synthetic-store --realm benchmark --channel live \
  --number 1 --created 1970-01-01T00:00:00Z --package test.synthetic@1.0.0
target/release/cs-viewer synthetic-store --unsigned --bench 1 --resolution 1920x1080 --frames 600
target/release/cs-viewer synthetic-store --unsigned --bench 1 --resolution 1920x1080 --frames 600 \
  --characters 100 --character characters/hero/hero.cschr
```

### Packed-palette measurements

The before build (`476e881`) and the packed-palette build use the same crowd
schedule. The generated hero has idle, walk and attack clips. The runs used
a Ryzen 9 7950X3D and Vulkan llvmpipe (Mesa 26.2.5, LLVM 23.1.3, eight
llvmpipe worker threads) at 1920×1080. Each value is the median of the
reported statistics from three 400-frame runs per build and crowd size.

The runtime records separate skinning work for distinct poses while packing
their matrix palettes into aligned slices of shared upload buffers. Poses
with identical palettes can still reuse previously skinned geometry.

Per-stage means in milliseconds are shown as CPU / GPU. An em dash marks
stages measured on the CPU only.

| Stage | Before, 0 | Before, 100 | After, 0 | After, 100 |
|---|---:|---:|---:|---:|
| Sky | 0.001 / 6.428 | 0.001 / 6.632 | 0.001 / 6.492 | 0.001 / 6.721 |
| Terrain | 0.005 / 0.299 | 0.007 / 0.273 | 0.003 / 0.275 | 0.006 / 0.294 |
| Shapes | 0.001 / 0.196 | 0.001 / 0.843 | 0.001 / 0.181 | 0.001 / 0.859 |
| Characters | 0.000 / 0.229 | 0.031 / 0.265 | 0.000 / 0.224 | 0.027 / 0.249 |
| Water | 0.000 / 0.136 | 0.000 / 0.208 | 0.000 / 0.133 | 0.000 / 0.210 |
| Transparent | 0.000 / 0.161 | 0.003 / 0.155 | 0.000 / 0.137 | 0.003 / 0.169 |
| Effects | 0.000 / 0.149 | 0.000 / 0.144 | 0.000 / 0.150 | 0.000 / 0.170 |
| Weather | 0.000 / 0.146 | 0.000 / 0.142 | 0.000 / 0.096 | 0.000 / 0.149 |
| WorldUi | 0.000 / 0.101 | 0.000 / 0.109 | 0.000 / 0.111 | 0.000 / 0.115 |
| ScreenUi | 0.000 / 0.108 | 0.000 / 0.132 | 0.000 / 0.107 | 0.000 / 0.141 |
| Classic | 0.067 / 8.914 | 0.212 / 9.754 | 0.044 / 8.620 | 0.198 / 9.915 |
| SceneCopy | 0.017 / 2.613 | 0.969 / 2.818 | 0.013 / 2.415 | 0.841 / 2.868 |
| Display | 0.001 / 2.497 | 0.002 / 2.537 | 0.001 / 2.339 | 0.001 / 2.529 |
| Skinning | 0.000 / 0.000 | 1.000 / 2.167 | 0.000 / 0.000 | 0.719 / 2.160 |
| CameraCrowd | 0.002 / — | 0.004 / — | 0.001 / — | 0.003 / — |
| WorldPrepare | 0.379 / — | 0.443 / — | 0.302 / — | 0.389 / — |
| CharacterLod | 0.000 / — | 0.032 / — | 0.000 / — | 0.026 / — |
| Animation | 0.000 / — | 0.119 / — | 0.000 / — | 0.111 / — |
| CloakUpdate | 0.000 / — | 0.028 / — | 0.000 / — | 0.023 / — |
| SkinPrepare | 0.000 / — | 1.101 / — | 0.000 / — | 0.806 / — |
| SkinSubmit | 0.000 / — | 0.269 / — | 0.000 / — | 0.248 / — |
| AttachmentPrep | 0.000 / — | 0.418 / — | 0.000 / — | 0.385 / — |
| PlugPrep | 0.000 / — | 0.210 / — | 0.000 / — | 0.186 / — |
| TrailSample | 0.000 / — | 0.121 / — | 0.000 / — | 0.122 / — |
| CloakGeometry | 0.000 / — | 0.050 / — | 0.000 / — | 0.044 / — |
| DrawSubmit | 0.000 / — | 1.997 / — | 0.000 / — | 1.928 / — |
| ScenePrepare | 0.151 / — | 4.833 / — | 0.113 / — | 4.863 / — |
| FrameSubmit | 9.448 / — | 12.208 / — | 9.061 / — | 12.377 / — |
| Total | 9.913 / 14.256 | 21.301 / 17.496 | 9.471 / 13.549 | 21.072 / 17.653 |

| Frame statistic (ms) | Before, 0 | Before, 100 | After, 0 | After, 100 |
|---|---:|---:|---:|---:|
| CPU mean | 9.913 | 21.301 | 9.471 | 21.072 |
| CPU p50 | 9.816 | 21.395 | 9.490 | 21.171 |
| CPU p99 | 13.255 | 25.864 | 12.857 | 25.426 |
| CPU max | 15.210 | 26.344 | 13.634 | 26.592 |
| GPU mean | 14.256 | 17.496 | 13.549 | 17.653 |
| GPU p50 | 14.312 | 17.590 | 13.667 | 17.654 |
| GPU p99 | 17.781 | 21.171 | 17.261 | 21.066 |
| GPU max | 19.574 | 23.531 | 17.947 | 22.990 |
| Wall mean | 14.942 | 24.855 | 14.131 | 24.652 |
| Wall p50 | 15.106 | 24.735 | 14.244 | 24.551 |
| Wall p99 | 18.292 | 29.799 | 17.796 | 30.338 |
| Wall max | 20.099 | 31.377 | 18.531 | 32.031 |

Every representative run skinned 100 instances in 100 passes per frame. The
identical control skinned 100 instances in a single pass. At 100 characters,
mean CPU skinning preparation went from 1.101 ms to 0.806 ms. Mean frame CPU
time added over the empty scene was 11.388 ms before and 11.601 ms after,
above the task's 4 ms target on this software adapter. Scene preparation and
final submission accounted for most of the added CPU time. The 100-character
run means ranged from 21.174 to 40.341 ms before and 21.008 to 23.082 ms after.

### Batched world measurements

The REN-050 comparison uses baseline `434b59e` and the batched renderer on
the generated synthetic zone and hero above. Both builds ran at 1920×1080
on a Ryzen 9 7950X3D with Vulkan llvmpipe (Mesa 26.2.5, LLVM 23.1.3, eight
llvmpipe workers). Each result is the median of three runs of 400 measured
frames and one warm-up frame per build and crowd size.

The 100-character benchmark recorded 100 skinning passes per frame before
batching and one dispatch in one pass after batching. Its mean CPU time
fell from 20.906 ms to 11.870 ms, 1.32× the optimized 0-character mean of
9.020 ms. WorldPrepare fell from 0.313 ms to 0.076 ms with no characters.
With 100 characters, the largest reductions were in ScenePrepare, DrawSubmit
and FrameSubmit. The software adapter executes part of the rendering workload
during queue submission, so FrameSubmit includes that cost.

The stage means below are CPU / GPU milliseconds. A dash marks an unavailable
clock for that stage. After batching, SkinPrepare and SkinSubmit cover the
skinning CPU work, and Skinning measures the compute pass on the GPU.

| Stage | Before, 0 | Before, 100 | After, 0 | After, 100 |
|---|---:|---:|---:|---:|
| Sky | 0.001 / 6.315 | 0.001 / 6.681 | 0.001 / 6.410 | 0.001 / 6.443 |
| Terrain | 0.003 / 0.289 | 0.006 / 0.300 | 0.006 / 0.294 | 0.005 / 0.285 |
| Shapes | 0.001 / 0.172 | 0.001 / 0.851 | 0.001 / 0.203 | 0.001 / 0.804 |
| Characters | 0.000 / 0.229 | 0.029 / 0.232 | 0.000 / 0.223 | 0.020 / 0.228 |
| Water | 0.000 / 0.170 | 0.000 / 0.180 | 0.000 / 0.145 | 0.000 / 0.190 |
| Transparent | 0.000 / 0.114 | 0.003 / 0.161 | 0.001 / 0.135 | 0.002 / 0.133 |
| Effects | 0.000 / 0.134 | 0.000 / 0.163 | 0.000 / 0.153 | 0.000 / 0.145 |
| Weather | 0.000 / 0.116 | 0.000 / 0.135 | 0.000 / 0.132 | 0.000 / 0.121 |
| WorldUi | 0.000 / 0.093 | 0.000 / 0.108 | 0.000 / 0.110 | 0.000 / 0.131 |
| ScreenUi | 0.000 / 0.122 | 0.000 / 0.133 | 0.000 / 0.115 | 0.000 / 0.106 |
| Classic | 0.048 / 8.697 | 0.207 / 9.771 | 0.080 / 8.554 | 0.209 / 9.455 |
| SceneCopy | 0.016 / 2.506 | 0.849 / 2.768 | 0.015 / 2.465 | 0.071 / 2.734 |
| Display | 0.001 / 2.438 | 0.001 / 2.444 | 0.001 / 2.296 | 0.001 / 2.433 |
| Skinning | 0.000 / 0.000 | 0.726 / 2.125 | — / 0.000 | — / 0.073 |
| CameraCrowd | 0.001 / — | 0.003 / — | 0.002 / — | 0.002 / — |
| WorldPrepare | 0.313 / — | 0.405 / — | 0.076 / — | 0.061 / — |
| CharacterLod | 0.000 / — | 0.030 / — | 0.000 / — | 0.019 / — |
| Animation | 0.000 / — | 0.114 / — | 0.000 / — | 0.099 / — |
| CloakUpdate | 0.000 / — | 0.026 / — | 0.000 / — | 0.018 / — |
| SkinPrepare | 0.000 / — | 0.821 / — | 0.000 / — | 0.117 / — |
| SkinSubmit | 0.000 / — | 0.251 / — | 0.000 / — | 0.051 / — |
| AttachmentPrep | 0.000 / — | 0.403 / — | 0.000 / — | 0.357 / — |
| PlugPrep | 0.000 / — | 0.197 / — | 0.000 / — | 0.158 / — |
| TrailSample | 0.000 / — | 0.121 / — | 0.000 / — | 0.122 / — |
| CloakGeometry | 0.000 / — | 0.048 / — | 0.000 / — | 0.047 / — |
| DrawSubmit | 0.000 / — | 1.900 / — | 0.000 / — | 0.088 / — |
| ScenePrepare | 0.121 / — | 4.686 / — | 0.184 / — | 0.413 / — |
| FrameSubmit | 9.227 / — | 12.287 / — | 8.796 / — | 10.549 / — |

| Frame statistic (ms) | Before, 0 | Before, 100 | After, 0 | After, 100 |
|---|---:|---:|---:|---:|
| CPU mean | 9.663 | 20.906 | 9.020 | 11.870 |
| CPU p50 | 9.530 | 21.086 | 8.999 | 11.731 |
| CPU p99 | 12.867 | 24.757 | 12.283 | 15.276 |
| CPU max | 13.433 | 26.351 | 12.752 | 16.032 |
| GPU mean | 13.812 | 17.300 | 13.477 | 15.737 |
| GPU p50 | 13.726 | 17.546 | 13.599 | 15.824 |
| GPU p99 | 17.031 | 20.662 | 16.957 | 18.787 |
| GPU max | 18.006 | 21.905 | 18.927 | 20.183 |
| Wall mean | 14.590 | 24.369 | 14.002 | 17.479 |
| Wall p50 | 14.571 | 24.416 | 14.071 | 17.475 |
| Wall p99 | 17.613 | 29.356 | 17.330 | 20.769 |
| Wall max | 18.649 | 31.003 | 19.223 | 21.724 |

At 1920×1080, REN-050 and ENG-110 require a wall p99 of at most 16.67 ms
and a maximum of at most 50 ms for the busiest content zone with 100
characters. The CS starter-zone targets are 8.33 ms and 25 ms. ENG-111
sets GPU p99 budgets of 14 ms and 7 ms respectively. The operator confirms
the workload and reference hardware for sign-off. Results are provisional
on other machines (TST-021).

```sh
cargo test -p cs-viewer --test integration t_ren_05_synthetic_world_benchmark
```
