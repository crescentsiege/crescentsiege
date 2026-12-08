# Cursor map

The optional `profile/ui/cursors.toml` is a client-role profile asset
(UIS-071). With `interface.cursor = "system"`, the map selects the OS
cursor. Omitting the file uses the default OS shape in every state.

```toml
[shared]
normal = "default"
click = { image = "cursors/pressed.ktx2", hotspot = [3, 6], shape = "pointer" }
skill_picked = { frames = [
  { image = "cursors/pick-a.ktx2", time = 0.05 },
  { image = "cursors/pick-b.ktx2", time = 0.05 },
], shape = "wait" }

[nations.2]
normal = { image = "cursors/arrow.ktx2" }
```

Each entry is a standard shape name, an image, or an animation. A
shape-only table such as `{ shape = "default" }` is also accepted.
Standard shapes are `default`, `pointer`, `text`, `crosshair`, `move`,
`wait`, `progress`, `help`, `not_allowed`, `grab`, `grabbing`,
`resize_horizontal`, `resize_vertical`, `resize_diagonal_ne_sw`,
`resize_diagonal_nw_se`, `zoom_in` and `zoom_out`.

An image references a 2D [KTX2 texture](texture.md) with an RGBA8, BGRA8,
R5G6B5, A1R5G5B5 or A4R4G4B4 payload. Each side is 1 to 128 pixels. The
client uses the top mip at its authored pixel size and passes it to the OS
(PLAT-023). Alpha zero is transparent. The integer hot spot is measured
from the top-left inside the image and defaults to `[0, 0]`. The entry's
`shape` defaults to `default` and is used when the OS refuses the image.
Animations have 1 to 16 frames, each with an image, an optional hot spot
and a time of 0.01 to 10 seconds.

The supported states are `normal`, `click`, `attack`, `repair`,
`repairing`, `skill_target` and `skill_picked`. Lookup checks the
nation's state, shared state, nation's `normal`, shared `normal`, then
the default OS shape. Before the nation is known, only shared entries apply.
There may be up to 16 nation tables, keyed by IDs from `nations`.

Repair and target waits retain their cursor through button and auto-attack
changes. Leaving a hold restores the prior state. Animations loop, except
`skill_picked`, which plays once and returns to `normal`. A missing or
nonanimated `skill_picked` entry returns to `normal` immediately.
Hiding the cursor leaves its state intact.

The `image` mode is offered when the window registry contains a `cursor`
layout (UIS-070). It hides the OS cursor and draws the corresponding direct
child image control after message boxes with its top-left at the pointer.
The layout is selected by nation, using the front-end default nation until
the player's nation is known. State lookup uses the same order with layout
controls in place of map entries. `skill_picked` has no image-mode animation.

`cs-pack build` checks the map against the compiled package. References supplied
by dependencies are checked when the release is composed. Errors name the
map file and key.
