# Effect asset format 1

Effect assets, effect plugs, and glows share the manifest kind `effect` (FXF-001). Folder rules recognize
`.cseffect`, `.csfxplug`, `.csglow`, and the `.effect.toml` authoring suffix. All four default to the
`client` role. A matching `[roles]` rule can override it (FXF-002).

Specs/19 §§2–4 define the fields and wire layout. Time is in seconds, distance in metres, angles in radians
except for particle `spread` in degrees, and frame rates in frames per second. Vectors in the effect frame are
stored in that frame. Colour keys and trail colours are straight-alpha RGBA8 (FXF-003).

## Bundles

A `.cseffect` is a CSB file with magic `CSBE` and version 1. The writer emits a 16-byte `HEAD` with the
bundle timings, forward sign, flags and part count, followed by `PART` with that many ordered, length-prefixed
records. The part codes are 1 particle, 2 billboard, 3 mesh and 4 ground. Readers skip unknown section tags.
Known sections appear in the order above and each part consumes exactly its declared record length.

The reader checks CSB section bounds, record lengths and counts before allocating records, frames and colour
keys. Bundles have at most 32 records of at most 65,536 bytes each. A part can have up to 256 frames, and a
particle can have up to 256 colour keys. An empty frame asset ID represents a textureless frame. Mesh parts
have zero frames and use their shape's textures. Reserved bytes and undefined flag bits are zero. A particle
with `emit_kind = 0` may have `burst = 0` (spec#34 item 3).

Bits 0 through 7 of the common render state represent blend, two-sided, lit, no depth test, no depth write,
fog, clamp and sort first. Blend factors use the same names as MESH-020. Codes 1 through 10 are `zero`,
`one`, `src_colour`, `inv_src_colour`, `src_alpha`, `inv_src_alpha`, `dst_colour`, `inv_dst_colour`,
`dst_alpha`, and `inv_dst_alpha`.

`cs_formats::effect::read` returns the typed model, and `write` validates the model and produces deterministic
bytes. `validate` performs the structural checks. Use `validate_with_refs` when checking references to frame
textures and to mesh assets holding MESH-040 shapes.

## Authoring bundles

`cs-pack build` compiles `fx/embers.effect.toml` into the manifest asset `fx/embers.cseffect`.
References in plugs, glows and tables use the compiled ID. The source appears only in the input
folder. Role rules match the source path, and a source and binary with the same output ID are an error.

`life`, `speed`, `forward` and `scale_by_target` describe the bundle. `forward` accepts `"+z"`
and `"-z"`. A `[shake]` table enables shake and takes a `delay` in seconds. Each `[[part]]`
declares its `kind` and any common fields. The fields specific to a kind go under
`[part.particle]`, `[part.billboard]`, `[part.mesh]` or `[part.ground]`.

```toml
life = 2

[[part]]
kind = "particle"
life = 1
frame_rate = 8
loop_frames = true
frames = { pattern = "fx/ember_##.ktx2", count = 3 }

[part.particle]
max_particles = 24
emit = "spread"
burst = 4
spread = 25
size_min = 0.05
size_max = 0.12
life_min = 0.5
life_max = 0.8
keys = { stops = [[0.25, "#ff4000ff"], [0.75, [0, 64, 255, 0]]], count = 5 }

[[part]]
kind = "billboard"
life = 1
frames = [""]
blend = "opaque"

[part.billboard]
board_count = 1
width = 0.5
height = 0.25
orientation_euler = [0.3, -0.2, 0.4]
```

The particle uses `fx/ember_00.ktx2` through `fx/ember_02.ktx2`. Each frame pattern has one
run of `#` characters and uses that many zero-padded digits, starting at index 0. An explicit
frame list can include empty strings for textureless frames. Mesh parts have zero frames.
Explicit particle `keys` are RGBA8 arrays or `"#rrggbbaa"` strings. A gradient uses one or more
stops with strictly increasing times from 0 to 1. It defaults to 100 samples, accepts 1–256,
and rounds each interpolated channel to the nearest byte with ties rounded up. The example
expands to `#ff4000ff` twice, `#80408080` once and `#0040ff00` twice.

Use `orientation_euler = [x, y, z]` for a right-handed rotation in radians about x, then y,
then z. The equivalent `orientation` field takes nine column-major matrix entries. Choose
one form. An omitted billboard orientation uses the identity matrix.

Common render state defaults to `blend = ["src_alpha", "one"]`, `two_sided = true`,
`depth_test = true`, `depth_write = false`, `lit = false`, `fog = false`, `address = "wrap"`
and `sort_group = "normal"`. The other choices for `address` and `sort_group` are `"clamp"`
and `"first"`. A part can use `blend = "opaque"` or a pair of the blend factors listed above.

Other numeric fields and vector components default to zero and flags default to false.
`forward` defaults to `"+z"`. Supply `max_particles` for particles, `burst` for
`"spread"` or `"gather"` emission, `board_count` for billboards and `shape` for mesh parts.

| Part kind | Named values (default first) | Flags |
| --- | --- | --- |
| Particle | `emit` accepts `"none"`, `"spread"`, `"gather"` | `no_thinning`, `upright` |
| Billboard | `mode` accepts `"facing"`, `"upright"`, `"screen"` | `on_ground` |
| Mesh | `face_camera` accepts `"none"`, `"front"`, `"back"` | `loop_shape`, `blink_fade` |
| Ground | | `on_objects` |

Use `loop_frames` to wrap a part's flip-book. Use the field names and limits in Specs/19 §2
for other values. The compiler derives counts, record lengths and bitfields. Source errors
report the file, line and key.

## Effect plugs

An effect plug is UTF-8 TOML with one to sixteen `[[entry]]` tables. Each entry requires an `effect`
naming a `.cseffect` bundle and a `joint` index from 0 to 1023.

```toml
[[entry]]
effect = "fx/spark.cseffect"
joint = 3
show = "periodic"
period = 2.0
```

Offsets default to `[0, 0, 0]` and directions to `[0, 0, 1]`. Each component is within ±1000, and each
direction has a nonzero component. Scale defaults to 1 and ranges from 0.001 to 100. The display mode
`show` defaults to `always` and also accepts `moving` and `periodic`. The period defaults to 6 seconds
and ranges from 0.1 to 3600 seconds.

## Glows

A glow is UTF-8 TOML with a required `effect` naming the skin bundle. Its `skin_part` is a zero-based
index from 0 to 31 and defaults to 0. The indexed part must exist and be a billboard (spec#34 item 4).

```toml
effect = "fx/glow-skin.cseffect"
skin_part = 1

[[layer]]
yaw = 0.4
push = -1
frame_offset = 2

[tail]
effect = "fx/glow-tail.cseffect"
```

By default there are 1000 jitter steps of 0.01 seconds each, one layer with zero yaw, push and frame offset,
and a pulse with amplitude 0.07, offset 0.035 and rate 1.2. An explicit `layer` array contains 1–8 entries.
The optional `tail.effect` names a `.cseffect` bundle. Tail defaults are a count of 2, scale of 0.7,
region start of 0.25, and 50 region steps of 0.01 each. The optional `trail_colour` contains four byte values.

## Descriptor and reference validation

Both descriptor parsers take a file name and bytes. The byte limit is 64 KiB, including whitespace and
comments. Unknown keys, missing required keys and invalid values report the file and the field path, such
as `entry[0].effect` or `layer[1].yaw`.

The three `validate_with_refs` functions use a caller-supplied lookup of the actual asset kind. A package
lookup checks every available local target and defers missing targets. A release lookup requires every
target after overlays and removals (FXF-013, TBL-002). Glow validation checks the resolved skin's indexed part.
Callers with an already decoded skin can use `effect::glow::check_skin`.
