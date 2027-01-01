# UI reference captures

Build the client with the `dev` feature. Capture mode runs off-screen using the renderer's headless GPU path. On a Linux machine with Mesa's lavapipe driver, point `VK_DRIVER_FILES` at its Vulkan ICD manifest to select the software device.

```sh
cargo run -p cs-client --features dev -- \
  --dev --run-captures ./references/ui --content ./content --report ./ui-report
```

`--content` accepts a loose content folder or a release manifest from a development blob store. A loose folder with 3D scenes needs a `package.toml` so the runner can mount its scene assets. A release under `channels/` uses the parent store. The developer runner mounts the release without authenticating its signature. Use a release or folder from a trusted source.

The runner discovers `capture.toml` recursively and reads replay data from `[front]`. Each replay starts with a fresh front runtime, offline stub, UI state, fixed clock, audio mixer and render caches. The batch shares immutable content and a headless GPU device. It runs without a platform window, user settings files or server connection. It uses pointer and keyboard hit testing for scripts at 1024 × 768 and named actions at other viewport sizes. A script's `input` is a `;`-separated list of `click x,y`, `move x,y`, `N x click x,y`, `type TEXT` and `key NAME`. `key NAME` takes a logical key name (`q`, `Enter`, `Escape`) or a W3C physical `code` name (`KeyQ`, `Digit1`, `ArrowUp`, `Space`, `ShiftLeft`, `F1`); a physical name sends both the physical key and the logical key it gives on the default US layout, as a keyboard would, so `KeyQ` sends the `KeyQ` key with `q` (REF-018). `key NAME` presses and releases in one frame; `key NAME hold N` presses, then releases N frames later (N ≥ 1), so bindings sampled once per frame see the press (Q-1710). For viewports larger than 1024 × 768, the report records the placed window rectangles and skips the pixel comparison under REF-017. The placement acceptance tests check those layouts against their expected rectangles.

`[front.stub]` accepts both the offline client fixture format and the REF-018 form. Character zone asset paths resolve through the mounted zones table. A bare equipment number is a full item number: it resolves through `items.variant_divisor` and `items.missing_variant` (ITM-001, ITM-002) and is worn in the first free slot of its base row's `slots`. If appearance is omitted, the runner compares every combination from the race's face and hair counts and reports the selected values. For a single render it writes the first combination in that order.

`[align]`, frame-local `align` and screenshot `[front].at` select simulation ticks relative to launch, the last scripted action, the first frame of a screen, or the first visible frame of a window. `start` is accepted as an alias for `launch`. Action alignment uses the completed tick that handles the last input gesture or named action. A push button's action runs on mouse release. An input-only pointer move uses the tick when it ran. For an interval, the report records the best candidate and its run timestamp. A screenshot uses `image.png`, `expected.png` or the only PNG in its folder. A screenshot without `at` uses the last action, or the first login frame for an empty script. A frame with `state` uses the first frame of its applicable screen or window with the recorded state applied to the draw. Splash states use the supplied group and measured opacity, including partial fades. On those recordings the per-frame state carries the opacity measurements used for comparison.

`milestone = "M6"` on a capture or `[[frames]]` entry gives the first milestone that can draw it (REF-010, REF-021). For an evenly spaced `[sequence]`, identify the frame by its generated `file` and supply its `milestone`. The runner is at M4 and uses the coverage folder's milestone when the capture omits it. It reports a later capture as `skipped` and a later frame as `not_compared`, with the milestone as the reason. A frame that reaches `state = { intro = { chars = 172 } }` at M4 is reported as `not_compared` with the reason `state not supported`. The character count includes line breaks.

### Comparison fonts

The reference repository can supply its capture machine's substitute family in `fonts/fonts.toml` (REF-003).

```toml
[text_face]
family = "Example Sans"
regular = "ExampleSans-Regular.ttf"
bold = "ExampleSans-Bold.ttf"
italic = "ExampleSans-Italic.ttf"
bold_italic = "ExampleSans-BoldItalic.ttf"
licence = "LICENCE.txt"
```

Put the listed files directly in the repository's `fonts/` directory. The `italic` and `bold_italic` keys are optional. Use a capture-local `[text_face]` table of the same form to select another family, or `text_face = "stock"` at the top of the manifest to use the profiled faces. If both tables are absent, the runner uses the profiled faces. A missing listed file skips the capture with `capture font missing`.

The comparing run replaces the faces in every font role with the selected family, synthesises missing styles and keeps the role settings. For characters outside the family's coverage, shaping searches the profiled fallback chain using the original faces for those scripts. TST-012 compares each drawn text region pixel by pixel and reports its scores with `text in a substitute font (STR-020, REF-003)`. Pixels outside those regions use TST-010.

Add an optional `[text_face.raster]` to either face table to reproduce the capture machine's glyph rasterisation.

```toml
[text_face.raster]
hinting = "truetype_v40"
pen = "whole"
levels = 5
table = [0, 64, 128, 192, 255]
```

`truetype_v40` runs the face's TrueType instructions at the integer pixels per em with v40 vertical grid fitting. `none` uses unhinted outlines. `whole` rounds each glyph's pen to the nearest pixel on both axes. `quarter` keeps the usual quarter-pixel placement for smooth text and the whole-pixel placement for crisp text. Coverage `c` from 0 to 255 selects `table[round(c × (levels − 1) / 255)]` before the mask is uploaded. The table must contain exactly `levels` integers from 0 to 255, with `levels` from 2 to 256. A face table without `raster` uses player rasterisation. Standalone renders and player sessions use the profile's text settings.

### UI over the world

When a manifest omits `camera`, the runner draws the same UI alone over black and white (TST-013). It masks pixels where the UI leaves the world fully visible and reports their count as `world behind the UI`. Each remaining channel is scored by the distance from the reference value to the interval between the two renders. Add `[[opaque]]` regions with a viewport-bounded `rect = [x, y, width, height]` and a nonempty `reason` where the reference shows fully opaque UI. Those pixels use the normal rendered frame. `opaque` requires a capture with no `camera`.

For create slide frames, supply
`state = { create_slide = { lead_x = 24, counter = 265 } }` (REF-014).
`counter` is the whole part of the held slide counter, recorded on the frame
the lead group stops. Other groups can stop short of their margins. When
`counter` is omitted, the comparing run derives the position from `lead_x`.

Nothing else is masked: every pixel outside the TST-013 world band is compared (REF-032). The run uses effect seed 0 (or the capture's `effects.seed` setting) and starts every loop at phase 0. `[[mask]]`, a frame's `mask`, `vary`, `log_text` and `compare` are unknown keys, and a capture that has them fails to load with an error naming the key. A frame whose every pixel is in the world band has status `not_compared`. A capture with no compared frames fails.

The report directory holds `report.json` and, for failed image comparisons, `expected.png`, `actual.png` and `difference.png`. Failures on frames without a camera also write `ui-black.png` and `ui-white.png`. Entries missing their replay script or content prerequisites are marked `skipped` with a reason. The command exits with code 1 for a failed comparison or runtime error, and code 2 for invalid arguments.

A text that keeps a placeholder the formatter cannot fill (STR-013: a missing argument, or a value its format cannot use), or holds a malformed one (a `{` or `}` that is neither part of a placeholder nor doubled), fails the run it shows in, whether or not `CS_CAPTURE_LOG` is set (TST-057). Under `--run-captures` and `--capture` the capture fails, passed or replayed; a skipped capture stays skipped unless it logged one. Under `--run-sequences` each row of the sequence whose play showed it fails, under `--run-session` the session, and in the smoke sessions (`--smoke` and the two-player part) the step in which it was logged. The reason starts with `raw placeholder (STR-013):` and names each placeholder, its argument (or `malformed`), the string's id where the code knows it (otherwise the start of the text), the replay's run time when it was first seen, and how many times it was formatted. `report.json` lists the same in the capture's or row's `raw_placeholders`, and a smoke step's measured values hold them (`argument`, `placeholder`, `kind`, `string_id`, `text`, `run_time`, `count`). The run's own failure reason, if any, follows. A malformed placeholder is logged once per formatting of its text, naming the first.

To render a manifest without comparing to reference PNGs, use the single-capture mode. It writes the rendered frame files and a report.

```sh
cargo run -p cs-client --features dev -- \
  --dev --capture ./references/ui/example/capture.toml --content ./content --report ./actual
```

The `fidelity_ui` acceptance tests build their own synthetic content. When `CS_REFERENCE_DIR` is set, they also validate the front manifests in its `ui` directory. Set `CS_CAPTURE_STORE` to the content folder or release to enable real comparisons. The external checks print `SKIPPED` when their prerequisites are absent.

```sh
cargo test -p cs-client --features dev --test fidelity_ui -- --nocapture
```
