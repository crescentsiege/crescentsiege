# Mesh format (`mesh` assets)

Normative for `cs-formats` (ARCH-012). Implements spec 14 §2 to §4: MESH-005 to MESH-007, MESH-010 to
MESH-016 and MESH-020 to MESH-023. Mesh format version **3** adds the shape frustum sphere scale selector
to the evaluation API (MESH-045). Version 2 adds colour operations. Both earlier versions remain readable.
Asset kind `mesh`: a `*.glb` that is not
`*.skel.glb`, `*.timeline.glb` or `*.part.glb` (PKG-082). Validator for `cs-pack build` (PKG-091):
`cs_formats::mesh::validate(bytes)`.

A mesh asset is a glb read by the shared glTF layer (`docs/formats/gltf.md`), which already enforces the
container, limits, supported extensions, no embedded images, triangle lists and index rules. This document
adds the rules of the `mesh` kind. Any change to them, to the `cs_formats::mesh` API or to what the writer
helpers produce is a format change: bump the version and record it in `crates/cs-formats/CHANGELOG.md`.

Shapes and collision meshes also use the `mesh` asset kind. Their format-specific entry points are
`cs_formats::shape::validate` and `cs_formats::mesh::collision::validate`.

## 1. Coordinates (MESH-003, ARCH-111)

glTF conventions: right-handed, Y up, metres, a model's front facing +Z, counter-clockwise front faces;
texture coordinates with (0, 0) at the top-left texel and v growing downward. World X is east and Z south.
The reader does not transform anything.

## 2. Vertex data (MESH-005 to MESH-007)

Every primitive has `POSITION`. The attributes the engine reads, as `cs_formats::mesh::PrimitiveData`:

| Attribute | Read as | Rule |
|---|---|---|
| `POSITION` | `[f32; 3]` | required; finite |
| `NORMAL` | `[f32; 3]` | unit length within 0.01 (MESH-006) |
| `_CS_NORMAL_SCALE` | `f32` | `SCALAR` `FLOAT`; finite, not negative |
| `TEXCOORD_0`, `TEXCOORD_1` | `[f32; 2]` | |
| `COLOR_0` | `[f32; 4]` | a `VEC3` colour gets alpha 1 |
| `JOINTS_0` | `[u16; 4]` | |
| `WEIGHTS_0` | `[f32; 4]` | used as stored |

Quantised (`KHR_mesh_quantization`) and meshopt-compressed data is decoded first: normalised integers by
glTF's rules, other integers by value (the node transform then places them, as glTF specifies). Other
attributes are validated by the shared layer and ignored here.

`_CS_NORMAL_SCALE` is the length the normal has for lighting: the renderer multiplies the unit normal by it
(MESH-006, specs/21). Content whose lighting depends on non-unit normals stores the unit normal in `NORMAL`
and the length here.

Indices are `u16` or `u32` (`Indices::U16`, `Indices::U32`) or absent (`Indices::None`: a plain triangle
list).

Bounds (MESH-016): each primitive's box is over all its vertices (full detail); a mesh's box is the union of
its primitives'; the radius is half the box diagonal (`Bounds::radius`).

## 3. Progressive meshes (MESH-010 to MESH-016)

A primitive with the extension `CS_progressive_mesh` is progressive. Its accessors hold the full vertex
array in activation order and the index array in its **lowest-detail** state (the full index count; only
the first I are drawn). The primitive must have indices.

```json
"extensions": { "CS_progressive_mesh": {
  "min_vertices": 3, "min_indices": 3, "steps": 7, "positions": 8, "lod": 9
} }
```

| Member | Type | Meaning |
|---|---|---|
| `min_vertices`, `min_indices` | integer, required | active counts at lowest detail |
| `steps` | accessor index, optional (absent: no steps) | step records |
| `positions` | accessor index, optional (absent: none) | `i32` positions in the index array |
| `lod` | accessor index, optional (absent: no entries) | LOD records |
| `extensions`, `extras` | | allowed, ignored |

Other members are refused.

**Record accessors.** glTF has no signed 32-bit component type, so the three record arrays are `SCALAR`
`UNSIGNED_INT` accessors (not normalised) whose 32-bit words are the records' fields in order:

| Accessor | Words per record | Words |
|---|---|---|
| `steps` | 6 | `indices_added` (i32), `vertices_added` (i32), `positions_start` (i32), `positions_count` (i32), `collapse_target` (i32), `must_continue` (u8 in the low byte; the other three bytes must be 0; non-zero means set) |
| `positions` | 1 | position (i32) |
| `lod` | 2 | `distance_value` (f32 bits), `vertex_count` (i32) |

`i32` words are two's complement. The accessor count is records × words per record. Record accessors may be
meshopt-compressed like any other data (`ATTRIBUTES`, stride 4). Index accessors of progressive primitives
should use `INDICES` or `ATTRIBUTES` mode, or an encoder that keeps triangle order; this crate's writer
never reorders.

**Validation** (`ProgressiveMesh::new`), refusing the asset on the first failure:

- `min_vertices` ≤ vertex count, `min_indices` ≤ index count;
- `positions_start`, `positions_count`, `collapse_target` not negative, and every
  `positions_start + positions_count` within `positions`;
- every position below the index count;
- every `collapse_target` below the vertex count;
- the active counts after each step, V = `min_vertices` + Σ `vertices_added` and
  I = `min_indices` + Σ `indices_added`, within 0..=vertex count and 0..=index count;
- every index a step writes (V − 1 for a step with positions, and `collapse_target`) fits the index type
  (65,535 for `u16`);
- LOD entries sorted by `distance_value` (non-decreasing), none NaN.

**Run time** (`ProgressiveState`, one per drawn instance, MESH-011): a working copy of the index array, V,
I and the step cursor c, starting at lowest detail (stored indices, `min_vertices`, `min_indices`, 0).

- Refine (c < N), with R = steps[c]: I += R.indices_added; V += R.vertices_added; the working indices at
  `positions[R.positions_start ..][.. R.positions_count]` become V − 1; c += 1.
- Coarsen (c > 0): c −= 1; with R = steps[c]: I −= R.indices_added; those indices become R.collapse_target;
  V −= R.vertices_added.
- Go to T (`go_to`, MESH-013): nothing if T = V. If T > V, refine while V < T, stopping before a step whose
  `vertices_added` would take V past T, and at c = N. If T < V, coarsen while V > T, stopping at c = 0. After
  either, refine while the step at c has `must_continue` (the step at c = N counts as all zeros).
- Choosing T (`ProgressiveMesh::target`, MESH-014) from a detail value L: no LOD entries → everything (refine
  to c = N); L below the first entry's distance → its count; above the last → the last's count; equal to the
  last distance → unchanged; otherwise, for the first entry i ≥ 1 with L below its distance,
  `T = c[i−1] + trunc((c[i] − c[i−1]) × (L − d[i−1]) / (d[i] − d[i−1]))`: the scaled difference is computed
  in `f32` and truncated toward zero BEFORE it is added (the legacy rule, 51a §4.3). A NaN L leaves the detail unchanged.
- MESH-015: `draws_opaque(min_opaque_indices)` is true when I is above the profile constant
  `render.min_opaque_indices`.

## 4. The classic material (MESH-020 to MESH-023)

Every material of a mesh asset carries `CS_material`; a material without it is refused. glTF's PBR fields
are ignored. The extension object has these members (all optional; defaults in brackets); unknown members
are refused, as is every invalid value, with a message naming the field (`MaterialError`).

| Member | JSON | Rule [default] |
|---|---|---|
| `diffuse`, `ambient` | `[r, g, b, a]` | numbers 0..1 [white `[1, 1, 1, 1]`] |
| `specular`, `emissive` | `[r, g, b, a]` | numbers 0..1 [opaque black `[0, 0, 0, 1]`] |
| `specular_power` | number | finite `f32`, ≥ 0 [0: no specular] |
| `lit` | bool | [true] |
| `texture` | string | asset ID (PKG-010) of a texture or texture sequence [none] |
| `texture_frames` | array of strings | 1 to 1,024 asset IDs; `""` = no texture on that frame; not with `texture` |
| `texture_fps` | number | finite, ≥ 0; only with `texture_frames` [10] |
| `texture2` | string | asset ID of the second stage [none] |
| `texture2_mode` | string | `modulate`, `modulate2x`, `add`, `blend_by_alpha`; only with `texture2` [modulate] |
| `texture2_uv` | string | `uv0`, `uv1`, `reflection`; only with `texture2` [uv0] |
| `colour_op` | string | `modulate`, `modulate2x`, `add`, `add_signed`, `modulate_add`, `texture`, `texture_squared`, `diffuse` [modulate] |
| `alpha_source` | string | `texture`, `vertex`, `vertex_x_texture` [texture] |
| `blend` | `"opaque"` or `{"src": f, "dst": f}` | f one of `zero`, `one`, `src_colour`, `inv_src_colour`, `src_alpha`, `inv_src_alpha`, `dst_colour`, `inv_dst_colour`, `dst_alpha`, `inv_dst_alpha` [opaque] |
| `alpha_test` | string | `"none"` or `"<comparison> <reference>"`: comparison `never`, `less`, `equal`, `less_equal`, `greater`, `not_equal`, `greater_equal`, `always`; reference a plain decimal 0..1 compared with alpha in 0..1, e.g. `"greater 0"` [profile default] |
| `depth_test`, `depth_write` | bool | [true, true] |
| `two_sided` | bool | [false] |
| `fog` | bool | [true] |
| `filter` | string | `linear`, `point` [profile default] |
| `mip_filter` | string | `linear`, `point`, `none` [profile default] |
| `lod_bias` | number | finite `f32` [profile default] |
| `address` | string | `wrap`, `clamp`, `mirror` (both axes) [profile default] |
| `sort_group` | string | `first`, `normal` [normal] |
| `extensions`, `extras` | | allowed, ignored |

- MESH-021: a material whose `blend` is not `opaque` is drawn in the sorted transparent pass
  (`Material::pass`); everything else in the opaque pass.
- MESH-022: frame textures (`FrameClock`) advance by elapsed seconds × `texture_fps`; when the index reaches
  the frame count it restarts at 0, dropping any fraction; the frame drawn is the integer part.
- MESH-023: `alpha_test`, `filter`, `mip_filter`, `lod_bias` and `address` left unset take the profile's
  defaults (`MaterialDefaults`; `Material::alpha_test_or`, `Material::sampling`). Without a profile value the
  engine uses: no alpha test, linear, linear, 0, wrap.

`Material::to_json` writes only fields that differ from their defaults; `from_json(to_json(m)) == m`.

## 5. Errors

`MeshError`: `Gltf` (the shared layer's error), `Material` (material index and `MaterialError`),
`Primitive` (mesh, primitive and reason). No input makes the reader panic (ARCH-121); the fuzz target
`mesh_read` checks this, and drives accepted progressive meshes through arbitrary targets.

## Collision meshes

Collision format version **1** (MESH-030). A collision mesh has `CS_collision` on every primitive.
The extension has one required field, `kind`. Use `solid` for movement and picking blockers, or
`climb` for walkable climb surfaces. Every primitive of a mesh has the same kind, `POSITION` as
its only attribute, and a triangle-list index accessor. The positions are finite. Both `u16` and
`u32` indices are supported, with the usual glTF index validation. A collision primitive has no
material or progressive records. Only debug views draw collision geometry.

`mesh::collision::CollisionAsset` loads GLBs containing collision meshes alone. A shape may also
include collision meshes alongside drawable ones. Both readers use the shared glTF compression,
quantisation and accessor rules. `CollisionKind::to_json` produces the primitive extension for
`GlbBuilder`. `mesh::collision::finish_glb` declares the extension as required and validates the
output. `CollisionAsset::write_glb` rewrites the validated document and preserves its BIN data.

## Shapes

Shape format version **2** includes the same colour operations as meshes (MESH-020). Version 1 is still
readable. A shape is identified by `CS_shape` on a scene root (MESH-040 to MESH-045).
Its `*.glb` belongs to the `mesh` asset kind (PKG-082). `shape::is_shape` checks this
marker on a shared glTF document. `ShapeAsset` then validates the shape and exposes its geometry,
materials, animation, bounds and collision attachments.

- A file has one shape root. The default scene contains that root. If no default is specified, the
  first scene containing it is used. The selected scene can also list the referenced collision
  nodes. The shape root uses glTF TRS and has no mesh. Its drawable children are unskinned leaf
  nodes with translation-only transforms. Their translations are pivots, with zero as the default.
  A shape has at least one drawable part, and every primitive of a part's mesh shares one
  `CS_material` material.
- `CS_shape` optionally gives `collision` and `climb` as node indices for `solid` and `climb`
  collision meshes, respectively. These nodes are unskinned leaves and can be children of the
  shape root or detached nodes. Both use the shape root as their coordinate frame. Their local
  transform can be TRS or an affine glTF matrix. They do not contribute to drawing parts or shape
  bounds.
- `CS_part` on a drawable part optionally gives `face_camera_y` (boolean, default false) and
  `sway` (object). `sway.angles` is a required array of three finite angles in radians.
  `sway.retarget_max` is a finite non-negative number of seconds, default 3.
- These three CS extensions accept `extensions` and `extras` and ignore their contents. Unknown
  fields are refused. `shape::finish_glb` validates writer output and declares `CS_shape` and any
  used `CS_part` and `CS_collision` as required. `ShapeRoot::to_json` and `PartBehavior::to_json`
  supply the extension objects. `ShapeAsset::write_glb` rewrites the validated document and BIN
  data deterministically. Shape and collision readers cap the combined size of decoded geometry
  and animation arrays at `Limits::max_decoded_bytes`, counting repeated copies.

### Animation and part transforms

At most one glTF animation plays automatically and loops from zero to the largest key time.
Its channels target only the shape root and use `LINEAR` samplers. Key times are finite,
non-negative and strictly increasing. Translation and scale interpolate linearly and rotations
use shortest-arc SLERP between unit quaternions. Before or after a channel's key range it uses
the nearest key. A channel with one key stays constant, and a missing channel uses the root's
stored TRS component.

`ShapeAsset::evaluate` composes the placement with the sampled root. It returns world matrices
with column-major storage. A plain part uses `Root × Translation(pivot)`. A billboard keeps
the world pivot and scale and replaces the root orientation with a world-Y rotation that points
the part's +Z at the camera in the horizontal plane. When the camera is directly above, below
or at the pivot, the yaw is zero. A swaying part post-multiplies its transform by its sway
rotation, applying X, then Y, then Z. A part with both behaviours sways relative to its
camera-facing transform.

Call `Sway::advance` per instance and part with its prior `SwayState` and frame elapsed time,
then supply the resulting factor to `ShapeAsset::evaluate`. The seeded state starts at rest.
It draws intervals uniformly in `[0, retarget_max]` and targets in `[0, 1)`. Each elapsed segment
moves the factor by elapsed seconds times the remaining difference, snapping if that step
reaches the target. Advances split at retarget boundaries. A zero maximum draws a new target
once per positive-elapsed update. An advance needing more than 65,536 retargets returns an error.

### Bounds, visibility and detail

The shape-local box is the union of the full-detail part mesh boxes translated by their pivots
in the rest pose. The radius is half its diagonal. The evaluator transforms the shape centre
by the world root, and each mesh centre by its evaluated part matrix. Scale `s` is the largest
length of the root's three transformed axes.

`ShapePose::visible_parts` applies MESH-045 in order.

1. Cull if the distance to the root origin exceeds the far plane distance plus the shape
   radius times `s` times `shape_far_factor` (default 3).
2. Test the sphere at the world shape centre with radius scaled by `shape_sphere_factor`
   (default 2). The `never_culled` placement flag bypasses this test.
3. Test the sphere at each evaluated mesh centre with its mesh radius times `s`. Visible
   parts get a detail input of distance to that centre times vertical FOV in radians divided
   by `s`. Zero scale uses positive infinity.

The visible part indices resolve to the part meshes and materials. Use the detail input with
`mesh::ProgressiveMesh::target`, and advance frame textures with `mesh::FrameClock`.
The `shape_read` fuzz target exercises parsing, evaluation and round-trip writing.
