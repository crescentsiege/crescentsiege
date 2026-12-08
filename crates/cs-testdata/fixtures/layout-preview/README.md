# Layout preview font

`squares.ttf` is a hand-generated TrueType fixture in the same style as the
square-glyph fixture in the `cs-ui` control tests. It contains only a 500×500
unit square mapped to `A` and a blank space. The ascender is 800 units, the
descender is 200 units and the em is 1000 units. The advances are 500 and 250
units. The empty missing-glyph outline makes the output distinguishable from
the resolved test strings.

`fallback.ttf` has the same metrics and maps the square to `B`. Its asset ID
sorts first, so the pixel comparison also checks the profile's font role.
