# CPU text layout and drawing

`cs_ui::text::TextEngine` takes a `FontRoles` and an asset resolver that
returns shared OpenType bytes. It reads the face indices from the role file
and shares bytes among faces in the same collection. It uses the package's
fonts on every platform. [Font assets and roles](../formats/font.md)

Use `TextEngine::with_font_assets` with the resolved release's font asset
IDs. An unmapped role uses `ui`. When `ui` is absent, an unmapped role
uses face 0 of the first font asset by ID with the STR-026 defaults. If
the release contains no fonts, text draws no quads and logs once.

## Shaping and measurement

Each line uses the Unicode bidi algorithm to resolve visual runs, with the
first strong character determining the paragraph direction. The engine
itemises runs by Unicode script and tries the role's faces before the
faces of each named fallback role. Direct fallbacks are searched in order
before following their own fallbacks. The engine prefers one face for each
grapheme so the font can position its combining marks. It looks up
individual characters when no single face covers the grapheme. HarfRust
shapes adjacent text that shares direction, script and face, with
surrounding run context for joining across item boundaries. A glyph
carries its original UTF-8 cluster offset.

Sizes are in points, including the role's default size used by `draw_role`.
The engine multiplies by 96/72 and the UI scale, rounds halves away from
zero, and clamps the result to at least one pixel. The primary face defines
the line's baseline and height. Each face uses its Windows ascent and
descent, with the hhea ascender and negated descender when the Windows
metrics are unavailable or both zero.

- `em` uses the requested pixel size as the em height.
- `cell` divides the requested pixel size by the face's Windows ascent
  plus descent, multiplies by units per em and rounds to a whole-pixel em.

Both bases round the scaled ascent and descent separately. Their sum is
the measured cell height. With `cell` it can differ from the requested
pixel size by a pixel. Vertical alignment, the visible-line count and list
row placement use the measured height.

Both bases round each glyph advance to whole pixels. Player text rounds
the scaled advance once (STR-025). With the REF-003 capture raster's
`hinting = "truetype_v40"`, UI text first rounds the scaled advance to
26.6 fixed point, then rounds it again to whole pixels. The fixed-point
scale is the nearest integer to `ppem * 64 * 65536 / units_per_em`.
`raster.advance = "round"` selects single rounding for the capture.
Measurement and drawing use the same advance rule.

The `full` shaping mode enables kerning and optional features such as ligatures. The `plain`
mode keeps script-required behavior such as mark placement and joining.
Fallback faces use the asking role's size, basis, shaping and draw effects.

`TextMetrics::measure` and `TextEngine::shape_line` measure the first line.
The measurement includes the cell height before extra spacing and visual
caret stops with UTF-8 offsets.
Combining graphemes have no internal stop. Stops inside a ligature divide
its advance evenly among its graphemes. Bidi boundaries may have two
positions for the same offset. Use `shape_line` when font and size errors
need to be reported. The infallible `TextMetrics` trait returns an empty
measurement for those errors.

## Control wrapping

Single-line controls use the shaped width to cut at the last whole
character that fits. Multiline controls default to `ui.text.wrap = "plain"`
and use the shaped width to fit each line.

With `ui.text.wrap = "carry"`, measure each character on its own in its
own style. Record each space before testing its width. A total greater
than the control width ends the line unless the character is the last
one in the text. The new line starts with the overflowing advance in
the width count. Where the scan resumes depends on the break.

- For an overflowing space, break after it. If it is the second-last
  character in the text, break before it. In both cases, count the next
  character at its own advance.
- For an overflowing non-space with an earlier space, break after
  that space. Resume at the second character of the new line, so the
  first character counts at the overflowing character's advance.
- For an overflowing non-space with no earlier space, break before it
  and resume scanning after it.

A space at the very start of the text is ineligible as a break point.
A line feed resets the width to zero and clears the remembered space.
Shape each resulting line for drawing and clip to the control rectangle.

## Drawing

Call `TextEngine::begin_frame` once per fresh `UiDrawList` and append text
through its `TextFrame`. The frame implements `TextMetrics` and exposes
the list for interleaving other UI primitives. Draw origins and extra line
spacing are in physical pixels. The pen starts at the supplied left edge
for each line. Each LF moves it down by the renderer's line height plus
spacing, including for empty lines. The `em` renderer uses the measured
cell height and the `cell` renderer uses the requested pixel size. CRLF is
treated as one break. Each draw reads at most 2,048 UTF-8 bytes, ending on
a complete character. Controls handle bounds, alignment and wrapping. A
role with `clip_to_cell` clips each glyph to its pen position, advance and
measured cell height. For trusted templates, the shared `text::markup`
parser supplies plain styled spans to the controls.

Skrifa scales unhinted outlines for on-demand CPU rasterisation. Smooth text uses
grayscale masks with quarter-pixel position phases. Crisp text snaps the
glyph origin to the pixel grid and thresholds coverage at one half. Both
modes use point-sampled quads. When a styled face is unavailable,
synthetic italic shears the outline by 0.2126 about the baseline.
Synthetic bold expands coverage to the right and increases the advance
by the scaled em divided by 24, rounded to at least one pixel.

A profile shadow draws one copy at its configured physical offset before
the text. The `drop_shadow` option adds the UIS-033 black copies at
`[1, 1]` and `[2, 2]`. Both respect the text alpha. The outline layer
expands coverage with a square filter of the specified integer width.
The text fill is drawn last.

## Atlas lifetime

Use one text engine per renderer atlas namespace. The default cache
budget is four 1,024 by 1,024 single-channel pages.
`AtlasConfig` can override this budget. Pages are allocated on demand,
and glyphs used in earlier frames are evicted in least-recently-used
order when the pages fill. Each upload includes a transparent one-texel
gutter. Quads use the inner rectangle's texel coordinates.

Apply each frame's `GlyphAtlasUpdate` commands in order before drawing
its quads. Keep the textures across frames. Draw lists for one text engine
must reach the renderer in generation order because later frames can
reuse earlier uploads or overwrite freed rectangles. `clear_glyphs`
queues page removals for the next frame. Glyphs referenced by quads in the
current list remain resident. A draw that exceeds the page dimensions or
the frame's remaining capacity returns an error without appending quads.
Apply any atlas updates already emitted by that draw so the renderer
stays in sync with the cache.

## Verification

The T-STR-03, T-STR-05 and T-STR-07 CPU fixtures in `cs-testdata` generate
their OpenType tables and outlines in Rust. They cover fallback, ligatures,
kerning, mark attachment, joining, right-to-left visual order, binary crisp
coverage, cell metrics, clipping, collection faces and synthetic styles.
Additional CPU cases cover line feeds, the byte limit, shadow ordering and
atlas eviction. GPU and cross-platform capture comparison belong to the
renderer and integration suites.
