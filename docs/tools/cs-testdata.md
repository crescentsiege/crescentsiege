# cs-testdata

`cs-testdata` deterministically generates the engine's synthetic test content package
(`test.synthetic` `1.0.0`, PKG-080) entirely in code using the `cs-formats` writers,
with no external files and no third-party game data.

## Usage

Generate the folder package from the workspace:

```text
cargo run -p cs-testdata -- generate --out <folder>
```

`smoke --out <folder>` writes the playable smoke fixture instead: the same package with two zones, a
monster, a character creation table, skills and a HUD. Scratch realms for load checks and soaks
start from it (see `tools/soak/` and [the hosting guide](../hosting.md#soak-on-another-host)).

From Rust tests in other crates, call the library entry point directly:

```rust
let inventory = cs_testdata::generate(out_dir)?;
```

Two invocations always produce byte-identical directory trees (ARCH-031).

## Contents of `test.synthetic` 1.0.0

| Kind | Coverage |
| --- | --- |
| `texture` | Every TEX-002 payload (`BC1` RGB and RGBA, `BC2`, `BC3`, `BC4` UNORM/SNORM, `BC5` UNORM/SNORM, `BC7`, Basis ETC1S RGB/RGBA, Basis UASTC RGB/RGBA, `RGBA8`, `BGRA8`, `R5G6B5`, `A1R5G5B5`, `A4R4G4B4`, `R8`), with and without mip chains, raw and zstd supercompression, sRGB and linear transfer functions, a 6-face cube map, a 3-layer 2D array, non-power-of-two 7×5 BC textures (padded on GPU), and three-frame `.cstexseq` sequences for `loop`, `once`, and `ping-pong`. |
| `mesh` | MESH-005 attribute combinations (`POSITION`-only unindexed, `POSITION`+`NORMAL`+`TEXCOORD_0`, `TEXCOORD_1`+`COLOR_0` RGB/RGBA, `_CS_NORMAL_SCALE`, and all attributes combined), `u16` and `u32` indices, `KHR_mesh_quantization` and `EXT_meshopt_compression` variants, a progressive mesh with `must_continue` steps and an LOD table, a 10-material scene covering every `CS_material` field and enum variant, standalone `solid` + `climb` collision meshes, a shape (`meshes/shape_banner.glb`) with a looping root animation, a progressive base part, a `face_camera_y` billboard part, a `sway` part, and attached solid/climb collision meshes, plus support meshes for the character's weapon plug and cloak grid. |
| `skeleton` | 8-joint depth-first pre-order hierarchy (`characters/hero/hero.skel.glb`) with a `CS_joint.scale_in_parent_space = true` joint (`spine`) whose authoritative inverse bind matrix carries a bind scale distinct from its rest pose. |
| `animation` | Matching 30 fps timeline (`characters/hero/hero.timeline.glb`) with evenly spaced 30 Hz and 15 Hz `keys_per_second` channels plus sparse key channels across translation, rotation, and scale; clip table (`characters/hero/hero.csclips`) with `idle`, `walk`, `attack` (`pause_blend` + `trail_start`/`hit0`/`hit1`/`trail_end`), `upper_wave`, `upper_salute`, and a 1-frame `pose_rest`. |
| `part` | Three skinned body parts (`upper`, `lower`, `head`) plus a `collision` part covering multi-set skin influences (`JOINTS_0`/`WEIGHTS_0` + `JOINTS_1`/`WEIGHTS_1`), non-renormalised weights (sum 0.9), a zero-weight vertex, missing LODs, `CS_part_skin.static_normals`, and `_CS_NORMAL_SCALE`. |
| `plug` | Weapon plug with an 8-step weapon trail and `effect_mesh` (`sword.csplug`), a `simple`-model cloak (`cloak_simple.csplug`), and a `cloth`-model cloak with custom `[cloak.render]` lights (`cloak_cloth.csplug`). |
| `character` | Character descriptor (`characters/hero/hero.cschr`) referencing the skeleton, timeline, clip table, collision part, all three part slots, all three plug slots (including a joint override), a 2-row `[lod]` threshold table, and `[layers]` lower/upper ranges. |
| `profile` | Minimal profile manifest (`profile/profile.toml`, `profile_api = "1.0"`) declaring the `slots` and `items` table schemas under `profile/tables/`. |
| `table` | `tables/slots.toml` declaring all part slots (`lower`, `upper`, `head`) and plug slots (`right_hand`, `back`, `mantle`) used by the character, and `tables/items.toml` cross-referencing `slots` and naming plug assets. |

## Packaging note

`package.toml` includes `[meshes]` rules that preserve the authored quantised,
meshopt-compressed, and uncompressed variants during `cs-pack build`. Once `cs-pack`
enables validators for the five character kinds (`skeleton`, `animation`, `part`, `plug`,
`character`), `cs-pack build` accepts the entire generated folder directly.
