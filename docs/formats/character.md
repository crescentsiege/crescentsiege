# Character formats (`cs_formats::character`)

Normative for `cs-formats` (ARCH-012). Implements spec 15 (characters and animation). The glb-based kinds
read their files through the shared glTF layer (`docs/formats/gltf.md`) and then check the rules below. Any
change to these rules, to the public API of `cs_formats::character` or to the bytes the writers produce is a
format change: it bumps the version of the format concerned and is recorded in
`crates/cs-formats/CHANGELOG.md`.

Matrices are column-major `[f32; 16]` like glTF and act on column vectors.

## Skeletons

Kind `skeleton` (`*.skel.glb`, PKG-082), format version 1 (`skeleton::FORMAT_VERSION`). Read with
`Skeleton::from_slice`, validated for `cs-pack build` with `skeleton::validate`, written with
`Skeleton::to_glb`. Implements CHR-001 to CHR-004.

### File rules

| Rule | Detail |
|---|---|
| one skin | `skins` has exactly one entry; its `joints` list every node of the file (every node is a joint) |
| joint order | joint `i` is `skins[0].joints[i]`; the list is the depth-first pre-order of the scene (each root of `scenes[scene]` in order, a joint, then each child subtree in `children` order) (CHR-001) |
| scene | `scene` names it, or the file has exactly one scene |
| joint count | 1 to 1024 (`skeleton::MAX_JOINTS`), checked before anything sized by it is allocated |
| joints | `translation`, `rotation`, `scale` (glTF defaults when absent), all finite; no `matrix`, `mesh` or `skin` |
| inverse bind matrices | `inverseBindMatrices` required, `MAT4` `FLOAT`; the first one per joint is used; each finite and invertible (CHR-002) |
| other content | no meshes and no animations (a timeline is a separate asset) |

The inverse bind matrices are authoritative: skinning uses them as stored and never recomputes them from the
rest pose, so a bind pose may differ from the rest pose, for example by a scale the rest pose lacks (CHR-002).

### `CS_joint`

Optional, on a joint node: `{ "scale_in_parent_space": true }` (a boolean, default false; other members
except `extensions` and `extras` are refused). The writer emits it only when true, and then also lists
`CS_joint` in `extensionsRequired`.

### Joint matrices (CHR-003)

- The local matrix is translation × rotation × scale; with `scale_in_parent_space` it is translation × scale ×
  rotation (`skeleton::local_matrix`).
- A rotation is normalised before use; an all-zero quaternion (or one that cannot be normalised) means no
  rotation (`skeleton::normalize_rotation`). Stored values are kept as written; normalisation happens when
  matrices are built and when keys are sampled.
- `Skeleton::pose_matrices(pose)` gives each joint's character-space matrix, parent × local, parents first
  (joint order guarantees it). `Skeleton::skin_matrices` gives joint matrix × inverse bind matrix, which maps a
  bind-space vertex to character space (the spec's row-vector "position × inverse bind matrix × current joint
  matrix").

### Bounds (CHR-004)

The box around the joints' bind-pose positions, which are the translations of the inverses of the inverse
bind matrices (inverted in `f64`). An axis thinner than 0.5 m is widened by 0.25 m on each side
(`THIN_AXIS`, `THIN_AXIS_MARGIN`). `Skeleton::radius()` is half the box diagonal;
`Skeleton::height(vertical_scale)` is the box's top (max y) times the character's vertical scale.

### Writer

Node `i` is joint `i`; `children` are the joints whose parent is `i`, in joint order; the scene lists the
root joints in order and `scene` is 0; one skin lists joints `0..n` with one inverse bind matrix accessor
(`MAT4` `FLOAT`, tightly packed). `translation`, `rotation` and `scale` are written only when they differ from
the glTF default. Output is deterministic, and reading it gives an equal `Skeleton`.

## Timelines

Kind `animation` (`*.timeline.glb`, PKG-082), format version 1 (`timeline::FORMAT_VERSION`). Read with
`Timeline::from_slice`, validated with `timeline::validate`, written with `Timeline::to_glb`. Implements
CHR-010 and CHR-011.

### File rules

| Rule | Detail |
|---|---|
| one animation | `animations` has exactly one entry, the timeline (CHR-010) |
| nodes | 1 to 1024 (`timeline::MAX_NODES`), forming the skeleton's hierarchy; no `matrix`; their TRS is ignored (the rest pose comes from the skeleton) |
| other content | no meshes and no skins |
| channels | 1 to 3 per node, at most one per node and path (`translation`, `rotation`, `scale`); `target.node` is the skeleton's node index |
| samplers | `interpolation` `LINEAR` (the default); `STEP` and `CUBICSPLINE` are refused because the engine always interpolates as CHR-011 states |
| keys | 1 to 262,144 per channel (`MAX_KEYS`), at most 4,194,304 in the file (`MAX_TOTAL_KEYS`), counted from the accessors before any is read |
| key times | finite, from 0 to 1,000,000 s, strictly increasing |
| key values | finite; translation and scale `VEC3` `FLOAT`; rotation `VEC4` `FLOAT` or normalised integers (glTF core) |

### `CS_timeline`

- On the animation: `{ "frame_rate": 30 }`, frames per second of the timeline (CHR-010). Optional; default 30
  (`DEFAULT_FRAME_RATE`). Above 0 and at most 1000.
- On a sampler: `{ "keys_per_second": 15 }`, declaring the keys evenly spaced at that rate from time 0
  (CHR-010). Above 0 and at most 1000. Key `i`'s stored time must be `i / keys_per_second` within
  1e-4 s plus a millionth of that time.

Other members (except `extensions` and `extras`) are refused. The extension is listed in `extensionsUsed`
only; a reader that ignores it still gets the same keys, at the default frame rate.

### Structure

A timeline targets "a skeleton of the same structure": `Timeline::check_skeleton` checks the same node count
and the same `children` lists. `Timeline::for_skeleton` builds a timeline with a skeleton's hierarchy and
node names. Joint `j` reads the channels of node `Skeleton::joint_node(j)`.

### Sampling (CHR-011)

Sampling takes a **frame** on the timeline (seconds × `frame_rate`), as clip tables and the runtime count.

- `timeline::sample_channel(channel, frame_rate, frame)`: before the first key, no value; at or after the
  last key, the last key's value; otherwise the two keys around the frame and the fraction between them.
  With `keys_per_second` the key position is `frame × keys_per_second ÷ frame_rate`, computed in `f64` (a
  position within a millionth of a whole number is that key). Otherwise the keys are searched in `f32` (so a
  frame whose time is a stored key time hits that key exactly) and the fraction is computed in `f64`.
- Translation and scale: `a + (b − a) × u`. Rotation: both keys normalised (CHR-003), `b` negated when the
  dot product is negative (the shortest arc), then spherical linear interpolation (straight interpolation
  when the dot product is above 0.9995), and the result normalised. A key itself is returned exactly
  (normalised, for rotations). `NaN` gives no value; `+∞` the last key.
- `timeline::sample(timeline, node, frame)` gives a `JointSample` with an `Option` per component.
- `timeline::sample_pose_into(timeline, skeleton, frame, pose)` overwrites only the components that have a
  value, so a joint keeps its previous value; `timeline::sample_pose` starts from the rest pose.
- `Timeline::length_frames()` is the last key time of any channel × the frame rate.

### Writer

Nodes are written with `name` and `children` only, and a scene of the parentless nodes in index order. The
animation has `CS_timeline.frame_rate`; channel `i` uses sampler `i` (`LINEAR`, `CS_timeline.keys_per_second`
when set); key times are a `SCALAR` `FLOAT` accessor with `min`/`max`, shared between channels whose times are
bit-identical; values are `VEC3`/`VEC4` `FLOAT`. Output is deterministic, and reading it gives an equal
`Timeline`.

## Clip tables

Kind `animation` (`*.csclips`, PKG-082), format version 1 (`clips::FORMAT_VERSION`). Parsed with
`clips::parse`, validated with `clips::validate`, and written with `ClipTable::to_toml`. Implements
CHR-012, CHR-013 and the MAP-063 label. `character::validate_animation` validates either kind of
`animation` asset (a file starting with `glTF` is a timeline).

### Layout

UTF-8 TOML, at most 1 MiB (checked before parsing). The only permitted top-level key is `clip`, an array
of up to 4096 tables (`[[clip]]`). An empty document or `clip = []` gives an empty table. The character
then has no active clip and uses the skeleton's rest pose. Clips are looked up by `name` or by their
position in the array (CHR-012).

```toml
[[clip]]
name = "walk"
label = "Walk forward"
start = 0
end = 24
rate = 30.0
blend_time = 0.2
loop = "wrap"
events = [{ kind = "sound0", frame = 6 }, { kind = "sound1", frame = 18 }]
```

| Field | Type | Default | Rule |
|---|---|---|---|
| `name` | string | required | 1 to 64 bytes, no control characters, unique in the table |
| `label` | string | absent | display text, 0 to 128 bytes, no control characters (MAP-063) |
| `start` | number | required | first frame, 0 to 16,777,216 |
| `end` | number | required | last frame, 0 to 16,777,216; may equal `start` (a one-frame pose) or precede it |
| `rate` | number | 30 | frames advanced per second at speed factor 1, 0 to 100,000 (0: never advances) |
| `blend_time` | number | 0 | seconds to blend into the clip, 0 to 3600 |
| `loop` | string | `"wrap"` | `"wrap"` or `"pause_blend"` |
| `events` | array of tables | `[]` | at most 64; each `{ kind, frame }` |
| `events[].kind` | string | required | `sound0`, `sound1`, `hit0`, `hit1`, `trail_start`, `trail_end` |
| `events[].frame` | number | required | 0 to 16,777,216; may lie outside the clip (then it never fires) |

Numbers may be TOML integers or floats and are stored as `f32`; they must be finite. Unknown keys anywhere
are refused. Every error names the clip and field, for example `clip[2].events[0].kind: unknown kind
`boom``.

### Timeline cross-check

A clip may extend past `Timeline::length_frames()`. Sampling past a channel's last key holds that key's
value (T-CHR-02), and playback and events still use the stored clip range. `ClipTable::check_timeline`
reports the index and clip for every range whose `start` or `end` exceeds the timeline length by more than
1e-3 frames, in table order. `ClipTable::check_length` takes a length in frames directly.
`clips::validate_with_timeline` applies the same validation as `clips::validate`.

### Events (CHR-013)

`Clip::fired_events(previous, current)` gives the events that fire on an update that moved the clip's frame
from `previous` to `current`: those with `previous < frame <= current` whose frame lies between `start` and
`end` (inclusive, in either order). A backwards move (a wrap) fires nothing; event frames outside the clip
never fire.

### Writer

An empty table is written as `clip = []`. Otherwise the writer emits one `[[clip]]` per clip, separated
by a blank line, with defaults included and fields in the order above. The name and any present label
are TOML basic strings. Numbers use the shortest form that reads back as the same `f32` (for example
`24.0`, `0.25`), and events use one inline array. Output is deterministic, and parsing it gives an equal
`ClipTable`.

## Parts

Module `cs_formats::character::part`. Asset kind `part` (`*.part.glb`, PKG-082), format version **3**.
Version 3 adds optional shadow corner counts (CHR-020). Version 2 adds the classic material colour
operations (MESH-020). Both earlier versions remain readable.
Implements CHR-020 to CHR-023. Validator for `cs-pack build`: `part::validate(bytes)`; reader:
`part::read` / `part::read_with(bytes, limits)` → `PartData`.

A part is a glb read by the shared glTF layer (`docs/formats/gltf.md`) and then by the mesh rules
(`docs/formats/mesh.md` §2 and §4: attributes, unit normals, `_CS_NORMAL_SCALE`, and `CS_material` on every
material). On top of those:

| Rule | Detail |
|---|---|
| LOD meshes (CHR-020) | Up to four nodes named `lod0` to `lod3`, each at most once, each with a mesh and a skin. Every mesh in the file is used by a LOD node; a node with a mesh and any other name is refused. A missing LOD means the part is not drawn at that LOD (no fallback). |
| Skin | At most one skin; every LOD node uses it. Its `joints` are the part's joint indices (CHR-001). Inverse bind matrices are finite; without the accessor they are identity. |
| Influences (CHR-021) | Every primitive has `JOINTS_0` and `WEIGHTS_0`. Sets `JOINTS_n`/`WEIGHTS_n` come in pairs, numbered from 0 without gaps, at most 16 sets (64 influences per vertex). |
| Joint indices | Every stored index, in every set and whatever its weight, is below the skin's joint count; otherwise the file is refused. |
| Weights | Finite and not negative. Kept exactly as stored: sums other than 1 (for example 0.9) are not renormalised; all-zero weights are valid (the vertex stays at its stored position). `PartPrimitive::influences` skips weight-0 influences. |
| Material (CHR-022) | Every primitive names a material, which carries `CS_material` (MESH-020). |
| Progressive data | Refused on part primitives (detail comes from the LOD meshes). |

**`CS_part_skin`** (root `extensions` of the file, CHR-020 and CHR-021):

```json
"extensions": { "CS_part_skin": { "static_normals": true, "shadow_corners": [24, 18, 12, 0] } }
```

`shadow_corners` is an optional array of four unsigned 32-bit counts in LOD order. Each count is at most
the number of triangle corners in that LOD, with zero for a missing LOD. Point-splat shadows read that
many leading corners in stored primitive and triangle order. When the array is absent they read all corners.

| Member | Type | Meaning [default] |
|---|---|---|
| `static_normals` | bool | normals are not skinned, they stay as stored [false] |
| `extensions`, `extras` | | allowed, ignored |

Other members are refused.

**Joints by name or index.** Vertex data names joints by index (CHR-001). `PartData::check_skeleton` checks the
skin against a skeleton through the `JointNames` trait: a named skin joint must exist in the skeleton with the
same index (`JointProblem::UnknownName`, `Mismatch`), and every index must be below the skeleton's joint count
(`OutOfRange`).

**Slots (CHR-023).** Part slot names are profile data (`looks.part_slots`); the descriptor's slots are
checked against the list the caller passes (`Character::check_part_slots`).

**Writer.** `PartData::to_glb` writes: the skin's joints as nodes 0.. in order (named, without transforms:
the skeleton holds the rest pose), joint parents as `children` (a parent must be an earlier joint), one skin
with an inverse bind matrix accessor, one mesh per present LOD on a node `lodN`, plain `FLOAT` attributes,
`JOINTS_n` as `UNSIGNED_BYTE` when every index of the set fits and `UNSIGNED_SHORT` otherwise, `u16`/`u32`
indices as given, each material's `CS_material`, and `CS_part_skin` only when `static_normals` is set. The
output depends only on the value and is checked by reading it back; reading it gives an equal `PartData`.

Errors: `PartError::Mesh` (the shared layer or the mesh rules) or `PartError::Rule` (JSON path and reason).

## Plugs

Module `cs_formats::character::plug`. Asset kind `plug` (`*.csplug`, PKG-082), format version **3**
(`plug::FORMAT_VERSION` and validator metadata). Version 3 adds the classic material colour operations
(MESH-020). Version 2 is still readable. The TOML root has no version key. Regular plugs retain
their syntax. Version 1 cloak tables must migrate to the model and movement-state tables below.
Implements CHR-030, and the data of CHR-031 and CHR-032. Validator: `plug::validate(bytes)`; parser:
`plug::parse(bytes)` → `Plug`; writer: `Plug::to_toml`.

Strict TOML (UTF-8, at most 1 MiB, checked before parsing). Unknown keys, wrong types and invalid values are
refused with `DescError::Field { key, reason }`, `key` being the dotted path (`trail.steps`,
`cloak.lod_grids[1].rows[0]`). Every asset reference is an asset ID (PKG-010, PKG-012). Number fields accept
TOML integers or floats and must be finite 32-bit values.

```toml
mesh = "items/sword.glb"
joint = 12                       # or a joint name: joint = "hand_r"
offset = [0.0, 0.1, -0.05]
rotation = [0.0, 0.7071068, 0.0, 0.7071068]
scale = [1.5, 2.0, 1.0]
effect_mesh = "items/sword_glow.glb"

[material]                       # CS_material members (MESH-020), same names and rules
texture = "items/sword.ktx2"
blend = { src = "src_alpha", dst = "one" }

[trail]
steps = 8
point_a = 0.25
point_b = 1.1
colour = [255, 128, 64, 200]
```

| Key | Type | Rule [default] |
|---|---|---|
| `mesh` | asset ID | the mesh drawn (usually progressive). Required, except with a `cloak` table, where it is refused (the cloak's mesh is `cloak.grid`) |
| `material` | table | a classic material: exactly the members of `CS_material` (`docs/formats/mesh.md` §4), errors named `material.<member>` [all defaults] |
| `joint` | integer or string | required. An integer is a joint index (0 to 65,535; CHR-001); a string (1 to 255 bytes, no control characters) is a joint name resolved against the skeleton. The profile may override it per slot |
| `offset` | 3 numbers | [0, 0, 0] |
| `rotation` | 4 numbers | quaternion `[x, y, z, w]` [0, 0, 0, 1]; used normalised, all zero meaning no rotation (CHR-003) |
| `scale` | 3 numbers | [1, 1, 1] |
| `effect_mesh` | asset ID | optional mesh for attached glow effects (specs/24) |
| `trail` | table | optional weapon trail, below |
| `cloak` | table | optional; makes the plug a cloak (`## Cloaks`) |

`trail` (CHR-032), all required:

| Key | Type | Rule |
|---|---|---|
| `steps` | integer | N, 1 to 256 (with N = 1 nothing is drawn) |
| `point_a`, `point_b` | number | heights along the plug's y axis |
| `colour` | 4 integers | RGBA8, each 0 to 255 |

`trail.step_frames` (default 1/3) and `trail.inner_divisor` (default 4) are profile constants, not plug
fields (`DEFAULT_TRAIL_STEP_FRAMES`, `DEFAULT_TRAIL_INNER_DIVISOR`). `Trail::edge_colours(j, inner_divisor)`
gives sample j's colours: B = the trail colour with RGB × (N − j) / N in integer arithmetic, A = B with RGB ÷
`inner_divisor`; alpha unchanged.

**Plug matrix (CHR-030, CHR-031).** `Plug::matrix` returns the column-major matrix (column vectors, as glTF)
that scales, then rotates, then translates by `offset × scale` component-wise. The run time draws the plug at
plug matrix × joint matrix × placement; a plug whose joint index is out of range is not drawn.

**Writer.** `Plug::to_toml` writes `mesh`, `joint`, `offset`, `rotation`, `scale` and `effect_mesh`, leaving out
defaults, then
`[material]` (only members that differ from their defaults, in key order), `[trail]` and the cloak tables.
Floats are written in their shortest round-trip form as `f32`, always with a `.` or an exponent. Parsing
the output gives an equal `Plug`; the same value always gives the same text.

## Cloaks

Module `cs_formats::character::cloak`. A cloak plug uses `[cloak]` and `cloak.grid` for its mesh.
The regular plug fields still supply the attachment transform and material. An item cloak uses the plug
material's texture as its base and starts with black diffuse colour and no blend or emblem.

```toml
joint = "spine"

[material]
texture = "chr/cloak_base.ktx2"

[cloak]
grid = "chr/cloak_grid.glb"
columns = 5
rows = 4
lod_grids = [
    { columns = [0, 1, 2, 3, 4], rows = [0, 1, 2, 3] },
    { columns = [0, 2, 4], rows = [0, 3] },
    "none",
]
fixed_rows = 1
anchor_row = 1
model = "cloth"
emblem_cells = [[1, 1], [2, 1]]

[cloak.simple]
mass = 1.0
damping = 0.9
spring_k = 0.05
angle_base = 0.5
angle_step = 0.1
stand = { gravity = [0, -0.002, 0], force = 0.0, angle_scale = 1.0 }
walk = { gravity = [0, -0.002, 0], force = 0.001, angle_scale = 1.0 }
run = { gravity = [0, -0.001, 0.002], force = 0.003, angle_scale = 1.2 }
back = { gravity = [0, -0.002, 0], force = 0.001, angle_scale = -1.0 }

[cloak.cloth]
cloth_lods = [0]
max_dt = 0.05
damping_base = 0.25
link_k = 280.0
gravity = [0.0, -9.8, 0.0]
locked_x = [15, 19]
stand = { interval = 2.0, angle = [-0.5, 0.5], speed = [0.0, 0.0], z_offset = 0.0, z_clamp = [-1.0, 1.0], move_rate = 0.5 }
walk = { interval = 2.0, angle = [-0.5, 0.5], speed = [0.0, 1.5], z_offset = 0.1, z_clamp = [-1.0, 1.0], move_rate = 1.0 }
run = { interval = 1.0, angle = [-0.25, 0.25], speed = [1.0, 3.0], z_offset = 0.5, z_clamp = [0.0, 2.0], move_rate = 1.0 }
back = { interval = 2.0, angle = [-0.5, 0.5], speed = [0.0, 1.5], z_offset = -0.1, z_clamp = [-1.0, 1.0], move_rate = 0.8 }
```

| Key | Type | Rule |
|---|---|---|
| `grid` | asset ID | required, a mesh with `columns × rows` vertices in a regular grid, bottom row first |
| `columns`, `rows` | integer | required, 2 to 256 each |
| `lod_grids` | array, 1 to 4 entries | required. Entry i is character LOD i. Use `"none"` for no cloak or `{ columns = [...], rows = [...] }` for a subset. Each subset axis has at least 2 indices, strictly increasing and in range. LODs past the end have no cloak |
| `fixed_rows` | integer | required, 0 to `rows`, the number of top rows that never move |
| `anchor_row` | integer | required, 0 to `rows − 1`, the anchor counted from the top (0 = top row) |
| `model` | string | required, `simple` or `cloth` |
| `simple` | table | required for both model choices |
| `cloth` | table | required with `model = "cloth"`, forbidden with `model = "simple"` |
| `emblem_cells` | array of `[column, row]` | optional, unique cells given by their bottom-left vertex. Values must be below `columns − 1` and `rows − 1` respectively [empty] |
| `render` | table | optional, CHR-043 settings below |

`[cloak.simple]` (CHR-041) requires `mass` (above 0), `damping`, `spring_k`, `angle_base` and `angle_step`.
It also requires four tables, `stand`, `walk`, `run` and `back` (walking backward). Each requires
`gravity` (three numbers), `force` (magnitude, zero disables movement force) and `angle_scale`.
The angle in radians is `(angle_base + angle_step × k) × angle_scale`, with k chosen from 0 through 9.

`[cloak.cloth]` (CHR-042) has these fields in addition to its four movement tables.

| Key | Type | Rule |
|---|---|---|
| `cloth_lods` | array of integers | required. Unique zero-based indices into `lod_grids`, each selecting a grid. An empty list selects the simple model at every drawable LOD |
| `max_dt` | number | required, above 0. Time step in seconds capped to this value |
| `damping_base` | number | required, nonnegative. The velocity multiplier is `damping_base` raised to the time step |
| `link_k` | number | required, the link spring constant |
| `gravity` | 3 numbers | required, the constant part of gravity |
| `locked_x` | array of integers | optional, unique vertex indices below `columns × rows` [empty] |

The cloth tables `stand`, `walk`, `run` and `back` each require `interval` (seconds between wind
samples, above 0), `angle` (range in radians), `speed` (range), `z_offset`, `z_clamp` (range), and
`move_rate` (position change per unit of velocity and time). Each range is `[min, max]` with min ≤ max.
All simulation numbers must be finite. The writer emits all four tables in each authored model.

`[cloak.render]` (CHR-043) accepts these optional keys.

| Key | Type | Rule [default] |
|---|---|---|
| `two_sided` | bool | [true] |
| `address` | string | `wrap`, `clamp`, `mirror` [clamp] |
| `base_op` | string | `modulate`, `modulate2x`, `add`, `blend_by_alpha` [add] |
| `blend_op` | string | same operators, also used for the emblem [blend_by_alpha] |
| `lights` | 2 tables `{ direction, colour }` | `direction` is a nonzero three-component vector and `colour` is RGBA in 0..1 [engine lights] |

Drawing uses the original grid normals. The writer emits render settings that differ from the defaults.

## Character descriptors

Module `cs_formats::character::descriptor`. Asset kind `character` (`*.cschr`, PKG-082), format version
**1**. Implements CHR-050, and the data of CHR-051 and CHR-052. Validator: `descriptor::validate(bytes)`;
parser: `descriptor::parse(bytes)` → `Character`; writer: `Character::to_toml`. Same TOML rules and errors as
plugs (at most 1 MiB).

```toml
skeleton = "chr/orc/orc.skel.glb"
timeline = "chr/orc/orc.timeline.glb"
clips = "chr/orc/orc.csclips"
collision = "chr/orc/collision.part.glb"
scale = [1.2, 1.5, 1.2]

[parts]
upper = "chr/orc/upper.part.glb"
lower = "chr/orc/lower.part.glb"

[plugs]
right_hand = "items/axe.csplug"
left_hand = { plug = "items/shield.csplug", joint = "hand_l" }

[lod]
thresholds = [[1.0, 2.5, 5.0, 10.0], [0.8, 2.0, 4.0]]

[layers]
lower = { first = 1, last = 3 }
upper = { first = "spine", last = "hand_l" }
```

| Key | Type | Rule [default] |
|---|---|---|
| `skeleton`, `timeline`, `clips` | asset ID | required: the skeleton, the animation timeline and its clip table |
| `collision` | asset ID | optional collision part (ray tests against large walkable characters) |
| `scale` | 3 numbers | the default scale, each above 0 [1, 1, 1] |
| `parts` | table slot → asset ID | the parts by slot, at most 64 [none] |
| `plugs` | table slot → asset ID, or slot → `{ plug, joint }` | the plugs by slot, at most 64; `joint` (index or name) overrides the plug descriptor's [none] |
| `lod.thresholds` | array of arrays | CHR-051: one row per crowding level (1 to 16 rows), each 1 to 4 thresholds, finite and not negative. Without `[lod]` the profile's table applies |
| `layers.lower`, `layers.upper` | `{ first, last }` | CHR-052: an inclusive joint range, by index or name; with two indices, `first` ≤ `last` [none] |

Slot names are 1 to 64 bytes without control characters. They are profile data (CHR-023): the caller checks
them with `Character::check_part_slots(&profile_part_slots)` and `check_plug_slots`, which name the first
unknown slot's key (`parts.<slot>`).

`LodThresholds::lod(row, v)` gives the LOD for a value v at crowding level `row`: the first i with v below
`thresholds[row][i]`, or none (not drawn); a row past the last uses the last row. Choosing the row (crowding
levels, `video.character_detail`) is the run time's.

**`CharacterSet`.** `CharacterSet::new(&character, &skeleton)` checks a descriptor against its skeleton through
the trait

```rust
pub trait JointNames {
    fn joint_index(&self, name: &str) -> Option<usize>;
    fn joint_count(&self) -> usize;
}
```

optionally with the parsed plugs (`with_plug(slot, &plug)`) and read parts (`with_part(slot, &part)`, slot
`collision` for the collision part). `check()` returns a `SetReport`: the layer ranges as joint indices, each
plug slot's resolved joint (the descriptor's override, else the plug descriptor's `joint`), and every issue,
sorted by key: an unknown joint name, an index not below the joint count (for a plug that is legal and means
it is not drawn, CHR-031; tools may treat it as a warning), a reversed range, overlapping lower and upper
ranges, and part skin joints whose names have another index in the skeleton.

**Writer.** `Character::to_toml` writes `skeleton`, `timeline`, `clips`, `collision`, `scale` (when not
[1, 1, 1]), then `[parts]` and `[plugs]` in slot order, `[lod]` and `[layers]`; a plug without a joint
override is written as a plain asset ID. Parsing the output gives an equal `Character`; the same value always
gives the same text.
