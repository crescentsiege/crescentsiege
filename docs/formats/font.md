# Font assets and roles

## OpenType assets

A `font` asset uses package asset format 1. The file contains original
OpenType bytes. `cs-pack build` accepts `.ttf` and `.otf` and recognizes
collections as `.ttc` and `.otc`. The validator walks every face in a collection
of up to 256 faces. It checks the table directory and ranges, design-unit and
glyph metrics, character map, and TrueType glyph offsets or CFF outline table.
Face indices start at zero. Standalone files have one face at index zero.
See the [OpenType file specification](https://learn.microsoft.com/en-us/typography/opentype/spec/otff).

## Package licence (PKG-084, STR-024)

`[licences]` in the source package descriptor maps an SPDX licence identifier to
an array of source-path globs. As in `[roles]`, the last matching glob in the
file wins. `cs-pack build` writes the identifier into the manifest entry of
**every** matching asset, whatever its kind, so a raw `ofl.txt` carries it too.
Identifiers are SPDX syntax (`[A-Za-z0-9.+-]`, 1 to 64 bytes, for example
`OFL-1.1`, `CC0-1.0` or `LicenseRef-<name>`); expressions such as `A OR B` are
refused.

```toml
[kinds]
raw = ["fonts/*/ofl.txt"]

[licences]
"OFL-1.1" = ["fonts/*/*.ttf", "fonts/*/*.otf", "fonts/*/ofl.txt"]
"CC0-1.0" = ["fonts/synthetic.ttf"]
```

STR-024 adds checks for fonts: every font needs a licence, and an `OFL-1.1`
font needs its licence text `ofl.txt` in the same folder. The writer uses
package manifest version 2 when at least one entry carries a licence. Packages
without licence metadata keep version 1, and version-1 manifests remain readable.

## Profile roles (STR-026, STR-027)

The optional `profile/ui/fonts.toml` defines roles used by UI layouts and other
text consumers. The profile loader recognizes it directly.

```toml
[roles.ui]
regular = "fonts/notosans/regular.ttf"
bold = "fonts/notosans/bold.ttf"
size = 11
size_basis = "em"
shaping = "full"
mode = "smooth"
fallback = ["cjk"]

[roles.cjk]
regular = "fonts/sourcehansanskr/regular.otf"

[roles.title]
regular = { asset = "fonts/title.otc", index = 1 }
size = 33
size_basis = "cell"
shaping = "plain"
clip_to_cell = true
mode = "crisp"
outline = { colour = 0xff101010, width = 1 }
shadow = { colour = 0x80000000, offset = [1, 1] }
```

- Role names match `[a-z][a-z0-9_]*`, at most 32 bytes; at most 64 roles.
- `regular` is required; `bold`, `italic` and `bold_italic` are optional and
  missing styles are synthesised (STR-027). A face is an asset ID or
  `{ asset, index }` for a face in a collection (index u16, default 0).
- `fallback` lists up to 8 **role names**, searched in order for characters
  this role's faces lack. Their faces draw with the asking role's size, basis,
  shaping, mode, outline and shadow. A fallback naming a missing role, or
  fallbacks forming a cycle, are refused.
- `size` is in points (1 to 96, default 10); pixels come from STR-025.
  `size_basis` is `em` (default) or `cell`; `shaping` is `full` (default) or
  `plain`; `clip_to_cell` defaults to false.
- Under `cell`, multiply the requested pixel size by the face's units per em,
  divide by its Windows ascent plus descent, and round to the nearest whole
  pixel. Outlines and advances use that em. Round the scaled ascent and descent
  separately and add them to get the measured cell height. The result can differ
  from the requested pixel size by a pixel. The renderer uses the requested
  pixel size for its line feed step before extra spacing.
- `mode` is `smooth` (default) or `crisp`. `outline` has a u32 ARGB `colour` and
  a `width` of 1 to 4 pixels; `shadow` has a u32 ARGB `colour` and an `offset`
  of two integers, each −8 to 8 pixels.
- A role the file does not name uses `ui`. With no `ui` either, text uses the
  release's first font asset with the defaults.
- Every refusal names the file and key (ARCH-040).
