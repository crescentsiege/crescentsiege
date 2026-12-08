# Texture format 1

Both KTX2 textures and `.cstexseq` texture sequences are package assets of kind `texture` and use
`FORMAT_VERSION = 1`. The package records this version. KTX2 uses its own identifier and texture sequences
use the TOML schema below.

## KTX2 files

The container follows the [Khronos KTX2 specification](https://registry.khronos.org/KTX/specs/2.0/ktxspec.v2.html).
CS supports 2D images, square cubemaps and 2D arrays, including non-power-of-two sizes and rectangular 2D extents.
A file can store just the base image or a partial or complete chain. Each successive mip halves each side, rounding
down and stopping at 1. A KTX2 level count of zero for uncompressed pixel formats is read as a single base image.
The writer uses a level count of one for a base-only image.

| Payload | Storage | Upload format |
|---|---|---|
| BC1 RGB or RGBA, BC2, BC3, BC4 UNORM or SNORM, BC5 UNORM or SNORM, BC7 | Raw or zstd | Original format and block bytes |
| RGBA8, BGRA8, R8 | Raw or zstd | Original format and pixel bytes |
| Vulkan R5G6B5, A1R5G5B5, A4R4G4B4 UNORM_PACK16 | Raw or zstd | Original packed format when supported, otherwise RGBA8 |
| Basis ETC1S | BasisLZ | BC1 RGB with one slice, BC3 with two slices |
| Basis UASTC LDR 4×4 | Raw or zstd | BC7 |

BC, UASTC and ETC1S block grids round up to 4×4 blocks, including at sub-block mip sizes. For a level with
multiple images, the data order is layer, then face. Cube face order is +X, −X, +Y, −Y, +Z, −Z. Pixels and
block rows are tight. Packed 16-bit words are little-endian. In the packed fallback each channel repeats its most
significant bits to fill eight bits. A missing alpha channel expands to 255.

The Basic Data Format Descriptor (DFD) supplies the transfer function, either linear (1) or sRGB (2). The upload
data carries the same color space. The renderer chooses whether to apply an sRGB sampling decode based on the
profile. CS preserves the DFD primaries and premultiplication flag in `TextureInfo`. The writer uses Vulkan
sRGB enum variants where available. The reader accepts a linear-format enum with an sRGB DFD and requires an
sRGB DFD for an sRGB enum. For supercompressed textures, it also accepts legacy DFD plane sizes of zero.

A zstd level is a single complete zstd frame without a dictionary. BasisLZ levels use shared global codebooks and
level/layer/face slice descriptors. CS supports still images and uses separate texture sequences for animation.
When stored in a package, supercompressed KTX2 can use low package zstd compression under PKG-021.

### Metadata

KTX2 key/value entries are unique and sorted by key. All keys below are optional. The reader accepts one trailing
NUL for text values and the writer includes it. The reader skips unrecognized keys.

| Key | Value |
|---|---|
| `cs.alpha` | UTF-8 text `opaque`, `mask` or `blend`. A tool hint. |
| `cs.lowq_skip` | Unsigned 32-bit decimal integer in ASCII. Low quality defaults to one skipped level and treats zero as one. |
| `cs.source` | UTF-8 provenance text for tools. |
| `cs.average_rgba` | Exactly four binary RGBA8 bytes in the texture's color space. The placeholder uses this texel, or `[128, 128, 128, 255]` when absent. |
| `KTXorientation` | `rd`, `ru`, `ld` or `lu` for 2D images or arrays. Cubes permit `rd`. |
| `KTXswizzle` | Four characters from `rgba01`. |

The API exposes orientation and swizzle for the renderer. It preserves image bytes in storage order. For ETC1S
RRR+GGG or UASTC RRRG, the second component is carried in the upload format's alpha channel. The `Payload`
channel variants identify the layout for consumers.

### Limits and Rust API

| Limit | Maximum |
|---|---:|
| Input KTX2 file bytes, including all sections | 256 MiB |
| Aggregate inflated source bytes and aggregate upload bytes, checked separately | 256 MiB each |
| Width or height | 16,384 texels |
| Stored mip levels | 15, also bounded by the extent |
| Array layers | 2,048 |
| Faces | 1 or 6 |
| KTX2 key/value data | 1 MiB |

The package layer can apply a stricter configured asset limit. The format checks geometry, decoded totals, and
bounded nonoverlapping ranges before allocating image buffers. KTX2 sections and mip data have standard file order,
alignment and zero padding. Trailing bytes are rejected.

- `texture::read(&[u8])` returns a borrowed `Texture` after container, metadata, shape, layout, size and
  BasisLZ slice-range checks. `info()` describes the source and `levels()` yields the stored level bytes
  in base-first order. For a zstd container, the reader checks each frame boundary and any recorded content size.
- `texture::validate(&[u8])` also checks all compressed payloads, including zstd inflation and Basis transcoding.
  Packaging can use this entry point directly.
- `texture::write(&WriteTexture)` accepts a `TextureInfo`, supercompression scheme, base-first level slices
  and BasisLZ global data when applicable. Native and UASTC inputs are raw texels or blocks. ETC1S input consists
  of already-encoded per-level BasisLZ bytes and the complete global section, including the slice descriptors.
  The writer emits deterministic KTX2 with minimum zero padding and, if requested, zstd level 3 with a checksum.
- `texture::target_format(payload, caps)` requires a BC-capable device. RGBA8, BGRA8 and R8 are baseline
  formats. The three packed 16-bit formats have independent capability flags, disabled by default.
- `texture::first_mip(level_count, quality, lowq_skip)` returns the base index of the chosen chain.
  High skips zero levels, medium skips one and low skips at least one. An oversized skip clamps to the
  smallest available mip. A base-only texture stays at level 0.
- `texture::prepare(&texture, caps, quality)` returns the selected `UploadLevel` values, each with its
  original mip index, dimensions, shape, color space, upload format, row stride and image stride.
  The first returned level becomes GPU mip 0. Raw native bytes use borrowed `Cow` values. Inflated and
  converted bytes use owned values. Only the selected levels are prepared.
- `texture::expand_packed_pixel(format, word)` is the per-pixel packed expansion.
  `Metadata::placeholder_rgba()` returns the one RGBA8 texel for the placeholder.

## Texture sequences

A UTF-8 TOML file with the `.cstexseq` extension contains exactly three top-level fields.

```toml
frames = ["water/a.ktx2", "water/b.ktx2", "water/c.ktx2"]
frame_rate = 2
loop_mode = "ping-pong"
```

The frame rate is a finite positive number in frames per second. The list must contain 1 to 16,384 asset IDs in
playback order. Repeated IDs are allowed. IDs follow PKG-010. Each is at most 255 bytes and consists of lowercase
ASCII letters, digits, underscores, periods and hyphens in slash-separated segments. Empty segments, `.` and
`..` are invalid. The descriptor limit is 1 MiB. Duplicate or unknown keys are rejected.

`texture::sequence::parse(&[u8])` returns a `Sequence` with the frame IDs, rate and loop mode.
`texture::sequence::validate(&[u8])` checks the same syntax and field rules. Package tooling resolves asset IDs.
`texture::sequence::frame_at(&seq, time_seconds)` returns the zero-based index at the supplied elapsed
time. A frame begins at each interval of `1 / frame_rate` seconds.

| Loop mode | Frame order with three frames |
|---|---|
| `loop` | 0, 1, 2, 0, 1, 2, … |
| `once` | 0, 1, 2, then hold 2 |
| `ping-pong` | 0, 1, 2, 1, 0, 1, 2, … |

A one-frame sequence always returns 0. Negative and non-finite clock values also select frame 0.

## Verification assets

The Basis fixtures in `crates/cs-formats/fuzz/fuzz_targets/texture_fixtures` were encoded with Khronos
KTX-Software 4.4.2 from synthetic raw pixels. The 7×5 color samples use RGB channels `12 + 3*x`,
`100 + 2*y` and `210`, with alpha either 255 or `30 + 17*(x+y)`. The array and cubemap use offsets
per layer or face so the tests can detect image-order errors. Files named `-transcoded.ktx2` contain the
reference output from `ktx transcode`. The acceptance tests rebuild KTX2 from the encoded levels through
the public writer and compare prepared blocks against those references. The fuzz harnesses embed synthetic
seeds from the same directory.
