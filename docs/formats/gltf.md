# Shared glTF layer (`cs_formats::gltf`)

Normative for `cs-formats` (ARCH-012). Implements spec 14 §1 (MESH-001 to MESH-004) for every glb-based
kind: `mesh` (meshes and shapes), `skeleton`, `animation` timelines and `part` (specs/15). Each of those
formats reads its glb through this layer and then checks its own CS extensions; `docs/formats/mesh.md`
describes the `mesh` kind.

Any change to the rules below, to the public API of `cs_formats::gltf` or to the bytes the writer produces is
a format change: it bumps the version of every glb-based format and is recorded in
`crates/cs-formats/CHANGELOG.md`.

## 1. Container

A file is a glTF 2.0 binary (`.glb`, glTF 2.0 §4.4):

| Offset | Size | Value |
|---|---|---|
| 0 | 4 | magic `glTF` |
| 4 | 4 | container version, `u32` 2 |
| 8 | 4 | total length, `u32`, equal to the file size |
| 12 | | chunks: `u32` length, `u32` type, data |

- The first chunk is JSON (type `JSON`), at most 16 MiB, padded with spaces. The optional second chunk is
  BIN (type `BIN\0`), padded with zeros. Chunks of other types after them are ignored; a second JSON or BIN
  chunk is refused.
- Every chunk length is a multiple of 4 and lies inside the file. The file is at most `max_glb_bytes`
  (default 256 MiB, PKG-073); the size is checked before anything else.

## 2. JSON

The JSON chunk is parsed by the crate's own strict RFC 8259 parser (`cs_formats::gltf::json`): UTF-8 only,
no trailing content, no duplicate object keys, no unpaired surrogates or raw control characters in strings,
finite numbers only, nesting at most 64 deep and at most 500,000 values (each counted before it is
allocated). Integers keep their exact value; other numbers are `f64`.

The document is then converted to the typed model (`Document` and its parts) by hand, so that every array is
checked against its maximum before it is converted and every error names its JSON path, for example
`meshes[0].primitives[1].indices: index 9 is not below the vertex count 4`.

### Properties read

| Object | Properties | Notes |
|---|---|---|
| root | `asset`, `extensionsUsed`, `extensionsRequired`, `scene`, `scenes`, `nodes`, `meshes`, `materials`, `skins`, `animations`, `accessors`, `bufferViews`, `buffers`, `extensions`; `images` (only to refuse embedded data) | |
| `asset` | `version`, `minVersion`, `generator`, `copyright` | `version` `2.x`; `minVersion`, if present, `2.0` |
| scene | `name`, `nodes`, `extensions` | every node a root, no repeats |
| node | `name`, `children`, `mesh`, `skin`, `matrix`, `translation`, `rotation`, `scale`, `extensions` | `matrix` excludes TRS; all finite; a skin needs a mesh |
| mesh | `name`, `primitives` (at least one), `extensions` | |
| primitive | `attributes` (at least one), `indices`, `material`, `mode`, `extensions` | `mode` absent or 4; morph `targets` refused |
| material | `name`, `extensions` | PBR fields ignored (MESH-020) |
| skin | `name`, `inverseBindMatrices`, `skeleton`, `joints` (at least one, no repeats), `extensions` | matrices `MAT4` `FLOAT`, at least one per joint |
| animation | `name`, `channels`, `samplers` (at least one each), `extensions` | |
| channel | `sampler`, `target` (`node` required, `path`), `extensions` | one channel per node and path; `weights` refused |
| sampler | `input`, `interpolation` (`LINEAR`, `STEP`, `CUBICSPLINE`), `output`, `extensions` | input `SCALAR` `FLOAT` with `min`/`max`; output count = input count (× 3 for cubic) |
| accessor | `name`, `bufferView`, `byteOffset`, `componentType`, `normalized`, `count`, `type`, `min`, `max`, `sparse`, `extensions` | see §4 |
| buffer view | `name`, `buffer`, `byteOffset`, `byteLength`, `byteStride`, `target`, `extensions` | see §3 |
| buffer | `name`, `byteLength`, `uri`, `extensions` | see §3 |

Other properties (`extras`, cameras, textures, samplers, image fields other than `uri` and `bufferView`,
unknown properties) are ignored. `extensions` members must be objects; they are kept as raw JSON
(`Extensions`, a map of `json::Value`) and each format reads its own.

Rotation output for animations may be `FLOAT` or normalised 8/16-bit integers (glTF core); translation and
scale outputs are `VEC3` `FLOAT`.

### Extensions (MESH-001)

`extensionsRequired` may only name: `KHR_mesh_quantization`, `EXT_meshopt_compression`,
`KHR_lights_punctual`, and the CS extensions `CS_progressive_mesh`, `CS_material`, `CS_collision`,
`CS_shape`, `CS_part` (specs/14), `CS_joint`, `CS_timeline`, `CS_part_skin` (specs/15)
(`SUPPORTED_EXTENSIONS`). Anything else required is refused. An extension that is only used is accepted and
ignored. Every name in `extensionsRequired` is also in `extensionsUsed`, neither list repeats a name, and
every extension present on any object is listed in `extensionsUsed`.

### Images (MESH-002)

CS files name textures by asset ID (`CS_material`). An image with a `bufferView` or a `data:` URI is refused
(`GltfError::EmbeddedImage`); other `images`, and all `textures` and `samplers`, are ignored.

## 3. Buffers and buffer views

- A buffer never has a `uri`: CS files are self-contained. Buffer 0 without a URI is the BIN chunk; its
  `byteLength` is the chunk length less up to 3 padding bytes.
- Any other buffer must be an `EXT_meshopt_compression` fallback buffer (`"fallback": true`, which needs
  the extension in `extensionsRequired`). It holds no data; views on it must be compressed.
- A view has `byteLength` ≥ 1 and lies inside its buffer; `byteStride`, if present, is a multiple of 4 from
  4 to 252; `target`, if present, is 34962 or 34963.

### `EXT_meshopt_compression`

A view with the extension is decoded at load time by the crate's pure-Rust codec
(`cs_formats::gltf::meshopt`). Its object has `buffer`, `byteOffset` (default 0), `byteLength`, `byteStride`,
`count`, `mode` and `filter` (default `NONE`); unknown members are refused. The compressed range lies in the
BIN chunk; `count × byteStride` equals the view's `byteLength`; an `ATTRIBUTES` view's `byteStride` equals
the view's own, if set; index views have no view `byteStride`.

| Mode | Header byte | Stride | Codec |
|---|---|---|---|
| `ATTRIBUTES` | `0xa0` (version 0) | multiple of 4, 4 to 256 | byte-wise delta, 16-value groups of 0/2/4/8 bits, tail of `max(stride, 32)` bytes |
| `TRIANGLES` | `0xe1` (version 1) | 2 or 4; `count` a multiple of 3 | edge and vertex FIFOs, 16-byte code-auxiliary table |
| `INDICES` | `0xd1` (version 1) | 2 or 4 | two-baseline zigzag deltas, 4-byte tail |

Filters (`ATTRIBUTES` only): `OCTAHEDRAL` (stride 4 or 8), `QUATERNION` (stride 8), `EXPONENTIAL` (any
stride). They are computed in IEEE single precision exactly as the extension's reference code; SIMD decoders
of other libraries may differ from that by one unit in the last place, which the engine accepts.

The decoder refuses a stream shorter than the smallest valid encoding of `count` elements before
allocating its output (so the output is at most a fixed multiple of the input: 64× for attributes), refuses a
stream that does not end exactly where its format says, and keeps the total of decoded views within
`max_decoded_bytes` (default 256 MiB). Decoding is checked to match the reference meshoptimizer library on
streams it produced (`tests/gltf_meshopt.rs`).

## 4. Accessors

- `count` 1 to 2^24 (`MAX_ACCESSOR_COUNT`); `count × element size` at most `max_decoded_bytes`.
- Matrix types are `FLOAT` only. `normalized` only on 8- and 16-bit integer types. `min`/`max`, if present,
  have one value per component.
- `byteOffset` and `bufferView.byteOffset + byteOffset` are multiples of the component size; the last
  element ends inside the view, using the view's `byteStride` (at least one element, a multiple of the
  component size) or tight packing. Without a `bufferView`, `byteOffset` is 0 and the data is zeros.
- `sparse`: `count` 1 to the accessor's count; indices `UNSIGNED_BYTE`/`SHORT`/`INT`, strictly increasing and
  below the accessor's count; index and value views have no `byteStride` and hold the data.

Reading (`Gltf::accessor_data`, `read_f32`, `read_vec::<N>`, `read_u32`) returns plain arrays with strides,
sparse substitution and meshopt already applied. `read_f32` converts normalised integers by glTF's rules
(`max(c / 127, −1)`, `c / 255`, `max(c / 32767, −1)`, `c / 65535`) and other integers by value
(`KHR_mesh_quantization`). One read returns at most `max_decoded_bytes`.

### Primitives

- Triangle lists only (MESH-001); no morph targets.
- All attribute accessors have the same count (at most 2^24 vertices, `MAX_VERTICES`).
- Attribute storage follows glTF 2.0 and, when `KHR_mesh_quantization` is required, its extra types:

| Semantic | Type | Core | With `KHR_mesh_quantization` |
|---|---|---|---|
| `POSITION` | `VEC3` | `FLOAT` | `BYTE`, `UNSIGNED_BYTE`, `SHORT`, `UNSIGNED_SHORT`, normalised or not |
| `NORMAL` | `VEC3` | `FLOAT` | normalised `BYTE`, `SHORT` |
| `TANGENT` | `VEC4` | `FLOAT` | normalised `BYTE`, `SHORT` |
| `TEXCOORD_n` | `VEC2` | `FLOAT`, normalised `UNSIGNED_BYTE`/`SHORT` | `BYTE`, `SHORT` (either), `UNSIGNED_BYTE`/`SHORT` not normalised |
| `COLOR_n` | `VEC3`/`VEC4` | `FLOAT`, normalised `UNSIGNED_BYTE`/`SHORT` | |
| `JOINTS_n` | `VEC4` | `UNSIGNED_BYTE`, `UNSIGNED_SHORT` | |
| `WEIGHTS_n` | `VEC4` | `FLOAT`, normalised `UNSIGNED_BYTE`/`SHORT` | |
| `_NAME` | any | any | |

  Other semantics are refused. `POSITION` has `min` and `max`. Vertex attribute elements are 4-byte
  aligned (`byteOffset` and stride multiples of 4).
- Indices (MESH-007): `SCALAR` `UNSIGNED_SHORT` or `UNSIGNED_INT`, not normalised, in a view without
  `byteStride`, a multiple of 3 of them, each below the vertex count. Without indices the vertex count is a
  multiple of 3.

### Node hierarchy

Every child index exists, no node is its own child or has two parents, and every node is reachable from a
root (no cycles). `scene` names an existing scene.

## 5. Limits

| Limit | Value | Where |
|---|---|---|
| file size | 256 MiB (configurable `max_glb_bytes`) | before parsing |
| decoded data | 256 MiB (configurable `max_decoded_bytes`) | meshopt total, each accessor, each read |
| JSON chunk | 16 MiB | container |
| JSON values / depth | 500,000 / 64 | while parsing |
| nodes, meshes, primitives (total), materials, skins, animations, scenes, images | 65,536 each | before conversion |
| accessors, buffer views | 262,144 each | before conversion |
| buffers | 16 | before conversion |
| attributes per primitive | 64 | before conversion |
| joints per skin, channels and samplers per animation, children per node | 65,536 | before conversion |
| `extensionsUsed`, `extensionsRequired` | 64 names | before conversion |
| elements per accessor (so vertices and indices per primitive) | 2^24 | validation |

## 6. Writer

`write_glb(doc, bin)` writes the document as compact JSON, object keys in byte order, integers as integers
and floats in their shortest round-trip form with a `.` or an exponent (`f32` fields are written as the
exact `f64` value), padded with spaces, then the BIN chunk (omitted when empty) padded with zeros. The same
input always gives the same bytes; reading a written file and writing it again gives the same bytes.

`GlbBuilder` lays out accessor data in the order added, each view on a 4-byte boundary: vertex data
(`ViewKind::Vertex`) with target 34962 and `byteStride` (elements padded to 4 bytes), indices with target
34963, other data tightly packed without a target. With `Compression::Meshopt` it stores only the compressed
stream in the BIN chunk and points the view at a fallback buffer (buffer 1, `"fallback": true`). The
triangle encoder never rotates triangles, so decoded index order equals the input. At `finish` it sets
`buffers`, puts every extension present on any object into `extensionsUsed`, requires
`EXT_meshopt_compression` when used and `KHR_mesh_quantization` when an attribute needs it (plus any
`require_extension` names), writes the file and checks it with the reader. `asset.generator` is
`cs-formats`.

## 7. Errors

`GltfError` variants: `Container`, `Limit` (what, value, maximum), `Json`, `UnsupportedExtension`,
`EmbeddedImage`, `Invalid` (JSON path and reason), `Meshopt` (view and decoder reason), `Write`. No input
makes the reader panic (ARCH-121); the fuzz targets `glb_read` and `meshopt_decode` check this.
