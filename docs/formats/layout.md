# UI layouts and the window registry

A `.cslayout` is a UTF-8 TOML asset of kind `layout`, package format 1 and default role `both`.
`cs_formats::layout::{read, write, validate}` is the format implementation. `cs-pack build`
validates the asset and ships its original bytes.

## Layout (LAY-001 to LAY-022)

```toml
format = 1
design_size = [1024, 768]

[root]
kind = "window"
id = "panel"
rect = [100, 80, 340, 160]
styles = ["always_on_top"]

[[root.children]]
kind = "image"
rect = [0, 0, 240, 80]
texture = "ui/panel.ktx2"
uv = [0, 0, 240, 80]

[[root.children]]
kind = "text"
id = "title"
rect = [12, 12, 228, 32]
font = { role = "ui", size = 12 }
text = "ui.panel.title"
single_line = true
align = "centre"
```

The document requires version 1, two positive unsigned design dimensions and one root node. Each
node requires a `kind` and a `rect`. The root counts toward the 4,096-node maximum and starts at
depth 1. The maximum depth is 16. Unknown fields and enum names are errors.

Rectangles are signed integer edges `[left, top, right, bottom]`. Every edge must be within
±16,384 pixels, and right and bottom must be at least left and top, respectively. A node's
coordinates are relative to its parent's top-left. The root uses the design origin. The same
rules apply to optional `drag` and button `hit` rectangles. The default button hit rectangle is
the button's `rect`. Children may extend outside the parent.

Common defaults are `id = ""`, `role = 0` (an unsigned 32-bit tag), `resident = "on_open"`,
`hidden = false` and empty `children`. Child order is back to front. Other residency policies are
`always` and `linger`. Optional `sounds` keys `open`, `close`, `hover`, `click` and `typing`
take asset IDs. Optional `tooltip` and `text` take STR-002 string IDs or explicit TOML literal
tables such as `{ literal = "Example" }`.

| Kind | Extra keys and defaults |
|---|---|
| `window` | `styles` defaults to an empty list. |
| `image` | Optional `texture` asset ID, `uv = [0, 0, 0, 0]` in texels, `animated = false`, `fps = 0`. UV edges can be reversed or outside the texture. A missing texture draws nothing. |
| `button` | `mode = "push"` or `"toggle"`, optional `hit`. |
| `area` | Required `area_kind`, a nonempty profile name or unsigned 16-bit number. |
| `text` | Required `font`. Optional `text`, `colour = 0xFFFFFFFF` (ARGB), `line_spacing = 0` (signed pixels), `single_line = false`, `align = "left"` (also `centre`, `right`), `valign = "top"` (also `middle`, `bottom`), `shadow = false`. |
| `entry` | Text properties plus `password`, `digits`, `multi_line`, `auto_scroll`, `replace_on_first_key` (all false) and `max_bytes = 65535` (unsigned 16-bit). |
| `list` | Required `font`, `row_colour = 0xFFFFFFFF` (ARGB). |
| `progress` | `direction = "right"` (also `left`, `down`, `up`). |
| `slider`, `scrollbar` | `vertical = false`. |
| `static`, `tree`, `tree_node`, `tooltip` | Common keys. |

An animated image uses the parent image node's `fps`. Its image children supply
the frames in layout order. An omitted or zero rate leaves the first frame displayed.

A font has a nonempty `role` and a finite positive `size` in points at 96 DPI. `bold` and `italic`
default to false. STR-025 converts points to whole pixels using the UI scale and interprets the
result as the em or cell height according to the font role. Multi-line text wraps from the top
left. Alignment fields apply to single-line text.

Window styles are `always_on_top`, `never_focus`, `hides_others`, `keep_on_hide_all`,
`hide_on_move`, `dock_left`, `dock_right` and `exclusive_mouse`. The role conventions for control
children are listed in spec 1A §2. The codec preserves roles and child order for all parents.

`LayoutNode::find_child` finds a direct child by case-insensitive ID. The last matching child in
draw order wins. `find_path` repeats the same lookup from each matched child (LAY-030).

## Window registry (LAY-040, LAY-041)

The optional `profile/ui/windows.toml` is a profile asset. The profile loader validates it whenever
it is present. The top-level table keys are window names. Put UI defaults and switches in
`profile/ui.toml` and list the `ui` value group in the profile manifest to override those defaults.

```toml
[panel]
layout = "ui/panel.cslayout"
place = "centre"
styles = ["keep_on_hide_all"]
save_position = true

[drawer]
layout = { 1 = "ui/drawer_a.cslayout", 2 = "ui/drawer_b.cslayout" }
place = { anchor = { edge = "right", offset = [-4, 0], after = "panel" } }
slide = { from = "right", speed = 600, speed_out = 500, min_step = 1 }

[map]
layout = "ui/map.cslayout"
place = { by_width = [{ min_width = 1600, layout = "ui/map_wide.cslayout" }] }
template = true
```

Each `layout` is an asset ID or a table keyed by unsigned decimal nation ID. Omitting `layout`
allows an empty window or width-selected layouts. `styles` add to the layout's styles.
`save_position` and `template` default to false. `form` is `"current"` (the default) or `"older"`: an older client's own
front-end window registered by the mapping, which `check-content` checks by the older way-in route
(TST-041, Q-2196). It has no effect on drawing or behaviour. Slides take `from` (`left`, `right`, `top` or
`bottom`), positive finite `speed` and `speed_out` in pixels per second, and nonnegative finite
`min_step` in pixels. Omit `speed_out` to use `speed`.

| `place` value | Meaning |
|---|---|
| `"file"` | Use the authored position. This is the default. |
| `"centre"`, `"centre_on_show"` | Centre on placement. `centre_on_show` also centres on every show. |
| `{ centre = { offset = [x, y] } }`, `{ centre_on_show = { offset = [x, y] } }` | Centre with an added pixel offset. |
| `{ anchor = { edge = "...", offset = [x, y], after = "panel" } }` | Anchor to the screen or an existing named window. Edges are `top-left`, `top`, `top-right`, `left`, `right`, `bottom-left`, `bottom` and `bottom-right`. Omitted `offset` defaults to zero. Omitted `after` uses the screen. With `after`, `to = "control/path"` places against that control's rectangle in the other window, as it is placed then; a control the layout lacks falls back to the window, with one warning. `to` needs `after`. Anchor dependencies must be acyclic. |
| `"full_viewport"` | Place at the origin and expand the root to cover the viewport. |
| `{ by_width = [{ min_width = 1600, layout = "ui/map_wide.cslayout" }] }` | Select a layout variant by viewport width, then centre and clamp it. The list must contain at least one variant and the minimum widths must be unique. |

Centring places the root's top-left at `((W − w) / 2, (H − h) / 2)`, rounding each division toward
zero. `W` and `H` are the viewport dimensions. By default `w` and `h` come from the root. An optional
`centre_on = "group/control"` alongside `place` uses the named control's size. The control's position
has no effect. The GST-012 path is relative to the layout root and is matched case-insensitively.
Every nation variant must resolve the path. A complete pack with a missing layout or control for
`centre_on` is rejected.

Layout, texture and sound references use package asset-ID syntax. Font roles and string IDs use the
profile's font and string data at runtime. See [Settings window format](settings-window.md) for
binding pages and settings to window controls.

| Key in `profile/ui.toml` | Default |
|---|---:|
| `double_click_px` | 5 px |
| `repeat_delay` | 0.5 s |
| `blink_period` | 0.5 s |
| `caret_period` | 0.4 s |
| `tooltip_delay` | 0.3 s |
| `tooltip_single_line_max` | 25 bytes |
| `message_box_modal` | false |
| `slider_classic_offset` | false |
| `copy_reverses_children` | false |
| `ime_inline` | true |
| `cursor` | `"system"` (also `"image"`) |
| `linger_seconds` | 30 s |

Run-time copies of controls and template windows normally preserve child
order. With `copy_reverses_children = true` they reverse it at every depth
(UIS-028). The source's last child draws first and its first child is
hit-tested first. Controls loaded from a layout keep their authored order.

Every control's tooltip uses one layout, the one registered as `tooltip` in
`profile/ui/windows.toml` (UIS-040, Q-2027). Its `tooltip` root holds a
background image, stretched over the box and drawn as authored, and a text
whose font, size and weight the tooltip text uses. If nothing is registered
under that name, the tooltip draws a translucent box with a grey border, and
`check-content` warns. The client loads the `tooltip` layout with the
session's windows, so it is there on front-end screens and in the world.

A registry with a `login` or `character_select` window has a front end, and
`check-content` then checks that every nation can get from login to the world
(TST-041, Q-2194). Each of these roles must resolve, through
`profile/ui/screens.toml` or its default path, in the layout that nation gets:
the login's `account` and `password`; the select bar's `start`, `create`,
`class` and `level`; and the create screen's `race_group`, `class_group` and
`name_group`. A role that doesn't resolve is an error naming the window, the
role and the nations, and so is a role mapped to an empty path (a role turned
off in the profile), a missing `login`, `character_select` or
`character_create` entry, or a nation with no layout. With
`front.select.select_or_create = true` the select bar needs no `start`
(GST-104A).

A window entry with `form = "older"` (an older client's own front-end window)
is checked by the older route instead (Q-2195, Q-2196). An older select window
needs `front.select.select_or_create = true`, and a `start_region` in the
nation's select scene where that nation has one; it needs none of the select
bar's roles. An older create window needs `name`, `create`, and at least one
`race_button.{race}` and one `class_button.{slot}` of the nation, in place of
the three groups. The form comes only from the entry: a current-form window
that lacks a role fails, whatever `select_or_create` says.

## Message box controls

The `[message_box]` section of `profile/ui/screens.toml` maps the roles
`message`, `title`, `entry`, `ok`, `yes`, `no` and `cancel` to layout-root
control paths. Each role defaults to the path of the same name. The first
two roles target text, `entry` targets a single-line entry, and the rest target
buttons. Every post replaces the text and title, shows the buttons for its
style, and clears and focuses the entry for a prompt (UIS-051).
