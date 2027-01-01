# cs-formats changelog

Format and public-interface changes (ARCH-012).

## Unreleased

- STR-005A kinds (Q-2628): new `strings::kinds` module with `ArgKind` (`Text`, `Int`, `Number`, `Time`, also
  `strings::ArgKind`): `ArgKind::takes(format)` says whether every value of the kind fills a slot with that STR-010
  format, `ArgKind::holds(value)` whether a `format::Value` is of the kind, and `kinds::unfilled_formats` lists a
  template's placeholders whose format a declared kind can't fill. New `format::placeholder_formats`, each
  well-formed placeholder with its format. A `Value::Time` now fills the `int`, `float` and `plural` formats as whole
  seconds, so a `time` value takes what `int` takes; before, it showed the placeholder as text there.
- Strings: `Formatter::format_text` and `Formatter::format_markup_text` format the text of a named string as
  `format` and `format_markup` do (STR-013). The `unusable string format argument` warning for a placeholder that
  cannot be filled now also carries `text`, the template, and `string_id`, the string's id when the caller gave one,
  so a run that fails on the warning can name the text (TST-057). A text with malformed placeholders (a `{` or `}`
  that is neither part of a slot nor doubled) now logs one `malformed string format placeholder` warning per
  formatting, with `placeholder` (the first), `malformed` (how many), `text` and `string_id`; the output is
  unchanged. Additive: the existing methods and fields are unchanged.

- Window registry entries take `close_button` (LAY-040, Q-2471), an optional control path on the new
  `Window::close_button` (default none): a click on it does what Escape does with that window in front, also where
  the window ignores Escape. `read` refuses a value that is not a string. Breaking: `Window` has the new field
  `close_button`, so code that builds it with a struct literal must set it.

- Layouts: a `progress` node's image of role 2 is its trail (LAY §2, UIS-036, Q-2514), drawn over the background
  and under the fill. Roles were already free `u32` values, so `read`, `validate` and `write` accept the same bytes as
  before and the layout format version stays 1; only the documented meaning of role 2 under `progress` is new.

- A window registry `anchor` with `after` takes `to` (LAY-040, Q-2400), a control path in the other window, read
  into the new `Anchor::to` (default none): the window is then placed against that control's rectangle. `read` and
  `validate` refuse an invalid path and `to` without `after`. Breaking: `Anchor` has the new field `to`, so code
  that builds it with a struct literal must set it.

- Event sets: new action `clan_tier { tier: u8, leave_alliance: bool = false, clear_cloak: bool = false }`
  (NQS-022, Q-2213).

- Window registry entries take `centre_halves` (LAY-041, Q-2205), a bool on the new `Window::centre_halves`
  (default false): a `centre` or `centre_on_show` window is then centred as W ÷ 2 − w ÷ 2 instead of
  (W − w) ÷ 2. `read` and `validate` refuse it set on any other placement ("centre_halves requires centre or
  centre_on_show placement"). Breaking: `Window` has the new field `centre_halves`, so code that builds it with a
  struct literal must set it.

- Window registry entries take `form` (LAY-040, Q-2196): `"current"` (the default) or `"older"`, read into the new
  `layout::registry::WindowForm` on `Window::form`. It only picks the way-in route `check-content` checks a window
  by. Breaking: `Window` has the new field `form`, so code that builds it with a struct literal must set it.

- Event sets: new action `national_points { amount: i32 }`; `take_item` accepts `whole_place` and `for`; `teleport`
  accepts `for` and, with `for = 'clan'`, a non-empty `for_zones` (NQS-022, Q-2193).

- Effect format version 2 (FXF-010, Q-1879): the particle block gains `thin_near` and `thin_far` (f32 metres,
  0 to 10,000 each, finite) after `emitter_rate`, a part's own thinning range (FXR-032), per side: a 0 side means
  the profile's value for that side (Q-1881). When both are non-zero, `thin_near` < `thin_far`; `read`,
  `validate` and `write` refuse an equal or reversed pair. `effect::FORMAT_VERSION` is now 2 and the new `effect::BASE_FORMAT_VERSION` is 1. `write` writes
  `Effect::format_version`, the lowest version that holds the bundle (PKG-051): 2 only when a particle part sets
  either field, so bundles without them keep their version 1 bytes. `read` takes versions 1 (both fields 0) and 2.
  New `ParticlePart::thinning_range` (the part's pair as written when either is set, which picks version 2),
  `ParticlePart::thinning_range_or` (the range a part thins by, each 0 side from the given profile range) and
  `effect::bundle_version` (the version in a bundle's CSB header). The
  admitted effect versions are 1 to 2. Breaking: `ParticlePart` has the new fields `thin_near` and `thin_far`, so
  code that builds it with a struct literal must set them.

- Plug versions per asset (PKG-051, Q-1868): new `plug::BASE_FORMAT_VERSION` (3) and `Plug::format_version`, the
  lowest version that expresses a plug: 4 for a skeletal plug, 3 for any other. `plug::validate` now reports it in
  `PlugInfo::format_version` instead of `FORMAT_VERSION`, which stays 4 (the newest).

- Skeletal plugs (CHR-035): plug format version 4. A plug names exactly one of `mesh`, `character` or `cloak`; a
  `character` plug needs a `clip_map` of 1 to 64 rows `{ from, to, slot, once }` (`from <= to`, both 0 to 4095;
  `slot` a clip index or name of the plug character; `once` optional), which other plugs may not have. Breaking:
  `Plug` has new fields `character` (`Option<String>`) and `clip_map` (`Vec<ClipMapRow>`) and `PlugInfo` a new field
  `skeletal`, so code that builds them with a struct literal must set them. New `ClipMapRow`, `PlugClip`,
  `Plug::skeletal`, `Plug::is_skeletal` and `MAX_CLIP_MAP_ROWS`.

- Strings (STR-005A): sources may declare a key's arguments as `{ text = "…", args = ["name", …] }` (1 to 8
  distinct placeholder names). `StringTable` gains `args`; compiled strings gain an optional trailing `ARGS`
  section, written only when a key declares, so tables without declarations keep their bytes and format
  version 1. New `CompiledTable::args`, `Catalog::args` (a key's declaration, which is the default language's
  in every language, Q-1723), `format::is_placeholder_name` and `format::placeholders`; new `TableError::Args` and `ArgsError`.

- Accept the viewport-scaled placement rule in window registries (LAY-041, Q-1537).

- `zone_server::Weather::interval` is now `Option<[f32; 2]>`: `parse_world_weather` accepts a world weather
  file without `interval` (NQS-112, Q-1530) and still checks it when present (min ≥ 0, finite, min ≤ max). A
  zone server file's `[weather]` still requires it (ZON-101), now refused as `weather.interval: required in a
  zone server file` instead of serde's missing-field error.
- Event sets: `say` and `menu` accept the optional `sound` (u32) of specs/48 NQS-022.
- Read optional `line_feed` on font roles with profile API 1.23 (STR-025, STR-026).
- Expose the profile's unknown-tag policy to the inline markup parser and formatter (STR-014, UIS-063).
- Part format 3 adds optional `CS_part_skin.shadow_corners` for point-splat masks (CHR-020, ENT-114).
- Mesh format 3 adds a shape frustum sphere scale selector to the evaluation API (MESH-045). Mesh bytes are unchanged.
  The engine continues to admit mesh and part formats 1 and 2.

- Admit server-only version 1 event sets (.csevt) with a TOML reader, writer and validator (NQS-020–022).

- Add compound keys, multi-column references, records and lists of records (TBL-005, TBL-006, TBL-014).
  Only schemas using these features move to schema encoding 3 and compiled table version 2. Legacy table
  bytes and schema hashes are unchanged.
- `admitted`: readers and the packer admit table versions 1 and 2; `current("table")` is 2, the newest admitted, while plain schemas still write 1.
- Add the version 1 server zone file reader and validator (ZON-022, ZON-101, SVD-010 to SVD-012, SVD-022).

- Add table unique sets (TBL-007, TBL-014, TBL-022) and admit reference keys (TBL-004). Schema encoding
  version 2 records unique sets in the column directory. Schemas without unique sets keep version 1 and
  their existing hashes.

- Add `admitted::ADMITTED`: the format versions the packer writes and every reader admits, per asset kind (spec#60).

- Package strings assets are STR-005's format version 1, the same as the CSB header (spec#60; the provisional per-language format was never released). Compile and validate one language and namespace per asset, and binary-search the compiled bytes for runtime lookup (STR-003 to STR-005, Q-290).

- Define CSSTR v1 and its TOML compiler, add CLDR formatting, markup, player-text rules and OpenType/collection validation (STR-002 to STR-031).

- Add the shared layout node and localized string table models and the font module (LAY-001, LAY-002, STR-002, STR-003, STR-020).
- Implement the version 1 layout codec, control lookup and window registry schema (LAY-001 to LAY-041).

### Classic material colour operations (MESH-020, ARCH-012)

Added `modulate2x`, `add`, `add_signed`, `modulate_add` and `texture_squared` to the shared material
parser and writer. `diffuse` remains available. Package asset formats advance to mesh (including
shapes) version 2, part version 2 and plug version 3. Mesh and part version 1 and plug version 2
remain readable. The glTF 2.0 container and plug TOML layout are unchanged.

### Environment format version 1

First version of the `.csenv` format (ENV-010 to ENV-012). `environment::parse` and `validate` check the
asset against a game day length, and `Environment::to_toml` writes resolved, deterministic TOML.
See `docs/formats/environment.md`.

### Zone placement format version 1 (`zone` assets)

First version (ZON-020 to ZON-021), documented in `docs/formats/zone.md`. The `cs_formats::zone`
module reads and validates CSBZ placement assets, exposes both grids and their faces, and writes sections
in deterministic order.

### Shared glTF layer (`cs_formats::gltf`)

New: the strict glb reader and deterministic writer every glb-based format uses (spec 14 §1, MESH-001 to
MESH-004), documented in `docs/formats/gltf.md`.

- `Gltf` reads a glb: container checks, documented maxima before allocation (`limits`, `Limits`), the typed
  `Document` model (scenes, nodes, meshes, primitives, materials, skins, animations, accessors, buffer views,
  buffers; extension objects as raw `json::Value`), required extensions limited to `SUPPORTED_EXTENSIONS`,
  embedded images refused, every reference, range, primitive and hierarchy rule checked.
- `KHR_mesh_quantization` and `EXT_meshopt_compression` decoded transparently: `accessor_data`, `read_f32`,
  `read_vec`, `read_u32` return plain typed arrays (sparse accessors supported).
- `meshopt`: a pure-Rust codec for the `EXT_meshopt_compression` bitstream (attribute codec v0, triangle and
  index-sequence codecs v1, the four filters) with encoders.
- `json`: a strict, bounded JSON parser and deterministic writer (no new dependency).
- `write_glb`, `GlbBuilder`, `AccessorSpec`, `ViewKind`, `Compression`: deterministic writer.
- `GltfError` for every refusal, with JSON paths.

### Mesh format version 1 (`mesh` assets)

First version (spec 14 §2 to §4), documented in `docs/formats/mesh.md`.

- `MeshAsset` and `validate` (PKG-091): MESH-005 attributes including `_CS_NORMAL_SCALE`, `u16`/`u32`/no
  indices (MESH-007), bounds (MESH-016).
- `CS_progressive_mesh` (MESH-010): record accessors as `SCALAR` `UNSIGNED_INT` words; `ProgressiveMesh`
  validation, `ProgressiveState` refine/coarsen/`go_to` (MESH-011 to MESH-013), `ProgressiveMesh::target`
  (MESH-014), `draws_opaque` (MESH-015).
- `CS_material` (MESH-020 to MESH-023): typed `Material` with strict parsing and a writer, `Pass`,
  `MaterialDefaults`, `Sampling`, `FrameClock`.

### Character formats: `part`, `plug` and `character` version 1

First versions (spec 15 §3 to §6), documented in `docs/formats/character.md`; new module
`cs_formats::character`.

- `part` (`*.part.glb`, CHR-020 to CHR-023): `part::read`, `read_with`, `validate` → `PartData`. LOD meshes on
  nodes `lod0` to `lod3` sharing one skin, `JOINTS_n`/`WEIGHTS_n` sets (up to 16), joint indices in range,
  weights finite, not negative and kept as stored, `CS_material` required, `CS_part_skin.static_normals`.
  `PartData::to_glb` deterministic writer; `PartData::check_skeleton`.
- `plug` (`*.csplug`, CHR-030 to CHR-032, CHR-040 to CHR-043): strict TOML `plug::parse`, `validate` → `Plug`
  with inline classic material, joint by index or name, transform (`Plug::matrix`), `Trail`
  (`Trail::edge_colours`), optional `cloak::Cloak` (grid, LOD grids, fixed and anchor rows, `simple` or
  `cloth` model parameters, emblem cells, render parameters). `Plug::to_toml` deterministic writer.
  `DescError` names the key of every refusal.
- `character` (`*.cschr`, CHR-050 to CHR-052): strict TOML `descriptor::parse`, `validate` → `Character`
  (skeleton, timeline, clips, parts and plugs by slot, collision part, scale, `LodThresholds`, `Layers`),
  `check_part_slots` / `check_plug_slots` against profile slot lists, `Character::to_toml` deterministic
  writer. `CharacterSet` checks a descriptor, its plugs and parts against a skeleton through the
  `JointNames` trait and reports dangling joint references.

### Character formats (`cs_formats::character`)

First versions (spec 15 §1 and §2), documented in `docs/formats/character.md`.

- Skeleton format version 1 (`skeleton` assets, `*.skel.glb`): `Skeleton` reader, `skeleton::validate`,
  `Skeleton::new` and the deterministic `Skeleton::to_glb`; one skin listing every node in depth-first
  pre-order (CHR-001), explicit inverse bind matrices used as stored (CHR-002), `CS_joint`
  `scale_in_parent_space` and quaternion normalisation (CHR-003, `local_matrix`, `normalize_rotation`),
  `pose_matrices` and `skin_matrices`, bounds, radius and height (CHR-004); at most 1024 joints.
- Timeline format version 1 (`animation` assets, `*.timeline.glb`): `Timeline` reader, `timeline::validate`,
  `Timeline::new`/`for_skeleton` and the deterministic `Timeline::to_glb`; `CS_timeline.frame_rate` on the
  animation (default 30) and `CS_timeline.keys_per_second` on samplers (CHR-010); `LINEAR` samplers only;
  `sample_channel`, `sample`, `sample_pose` and `sample_pose_into` with linear and shortest-arc spherical
  interpolation, no value before the first key and the last value after the last (CHR-011); key counts
  bounded before reading.
- Clip table format version 1 (`animation` assets, `*.csclips`): strict TOML `clips::parse`,
  `clips::validate`, `validate_with_timeline`, and the deterministic `ClipTable::to_toml`.
  Defaults are `rate = 30`, `blend_time = 0`, `loop = "wrap"` and no events (CHR-012).
  `Clip::fired_events` (CHR-013).
- Compatible widening of clip table format version 1 (ARCH-012): accepts optional `label` display text
  (MAP-063), empty tables (CHR-012), and clip ranges past the last timeline key (T-CHR-02). The writer
  preserves labels and writes an empty table as `clip = []`. `ClipTable::check_timeline` and
  `ClipTable::check_length` report overrunning clips without failing validation.
- Evenly spaced timeline channels hold the final value from the stored last key time (T-CHR-02).
- `character::validate_animation` validates either kind of `animation` asset.

### Collision mesh and shape format versions 1 (`mesh` assets)

- Added `mesh::collision` for validating and writing indexed solid and climb collision meshes (MESH-030).
- Added `shape` for detecting, validating and writing `CS_shape` scenes, `CS_part` behaviours and collision
  attachments (MESH-040 to MESH-042).
- Added pure root animation, billboard and sway transforms, shape bounds, and culling and detail inputs
  (MESH-043 to MESH-045). The format and evaluator are documented in `docs/formats/mesh.md`.

### Texture format version 1 (`texture` assets)

- Added the KTX2 reader, validator and deterministic writer for native, zstd and BasisLZ payloads.
- Added CPU upload preparation, including native BC pass-through, Basis transcoding, exact 16-bit expansion,
  mip selection and a one-texel placeholder color.
- Added the `.cstexseq` TOML validator and clock-driven frame selection.
- Documented the files and public API in `docs/formats/texture.md`.

### Table sources (`cs_formats::table::source`)

Added, without changing the compiled table format (still version 1) or the builder:

- TOML (`[[row]]`, TBL-020) and CSV (RFC 4180, TBL-021) table sources, compiled through `TableBuilder` to
  identical bytes; documented in `docs/formats/table-sources.md`.
- `compile`, `compile_with_schema`, `compile_format`, `read_schema`, `SourceOptions`, `SourceFormat`,
  `SourceError` (file, line, column, column name, message), `SourceLoc`, `CompiledSource` and
  `UncheckedSourceRef`; every error is reported with its position (TBL-022).
- CSV item syntax: `;` between `array`/`list` items with `\;` and `\\` escapes, `|` between `flags` names,
  `""` for an explicit empty value.
- New dependency: `csv`.

### Table format version 1 (`table` assets)

First version of the data-table format (spec 11), documented in `docs/formats/table.md`.

- Schema model `cs_formats::table::Schema`: every column type of TBL-002 (`bool`, integers, finite floats,
  `string` with `max_len`, `text`, `asset` with `kinds`, `ref` with `table` and `key_type`, `enum`,
  `flags`, `array<T, N>`, `list<T>`), the attributes of TBL-003 and the key types of TBL-004.
- Schema files `tables/<name>.schema.toml` (`Schema::from_toml`); unknown keys are rejected by name.
- Schema encoding version 1 (magic `CSSCHEMA`) and the schema hash: BLAKE3 of that encoding (TBL-012).
- Compiled table format version 1 (magic `CSTABLE\0`): 80-byte header, column directory (the schema
  encoding), column table, one sorted and deduplicated string pool, column-major data, rows sorted by key.
- `TableBuilder` with structured row errors, source locations and a `RefResolver` hook; deterministic output.
- `Table` reader with up-front validation, lookup by key, by-name `Value` access, typed column binding
  (`Table::column`, `typed_table!`), and `table::validate` for `cs-pack build` (PKG-091).

### Terrain format version 1

Added the CSB terrain reader, validator and deterministic writer with optional signed-normalized
i16 XYZ normals that preserve magnitude, tile and map metadata, and water grids. Tile lists accept
empty references. `Terrain::tile_texture` and `Cell::uses_colour_map` account for those entries.
Light maps reference colour textures with alpha. Validation accepts folded water grids.
See `docs/formats/terrain.md` (TER-010, TER §§2.2–2.5, TER-040 and TER-041).
