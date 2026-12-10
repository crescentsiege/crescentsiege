# cs-pack

`cs-pack` builds development folders into content-addressed packages and
composes, signs, verifies, inspects, extracts and compares releases. Commands
report failures on stderr and return a nonzero exit status. Run
`cargo run -p cs-pack -- --help` from the workspace to see all options.

## Build a package

`cs-pack build <folder> --out <dir> [--profile <folder>]` prints the package
manifest hash. It reads a strict TOML descriptor at `<folder>/package.toml`.
`name` and semver `version` are required. `depends` accepts either the array
shown below or a `[depends]` table mapping package names to semver requirements.
`overlays` lists packages expected below this package in stack order, and
`remove` lists the asset IDs to hide. All three default to empty. A manifest
for a package carrying a profile records the profile API major version.

```toml
name = "example.addon"
version = "1.0.0"
depends = [{ name = "example.base", requirement = "^1.0" }]
overlays = ["example.base"]
remove = ["tools/obsolete.bin"]

[kinds]
raw = ["tools/**"]

[roles]
server = ["tools/**"]
client = ["tools/client-*.bin"]
both = ["tools/shared.bin"]
```

A file's relative path supplies its asset ID. Paths use slash-separated,
lowercase ASCII segments up to 255 bytes in total. The tool checks IDs, file
sizes and asset counts before reading asset contents. Package inputs are
regular files and directories. Keep the output directory outside the
development folder so later builds see the same inputs.

The root `package.toml` and every `provenance.toml` are package metadata.
The folder walk skips them before kind and role classification and before
profile or table discovery. They need no `[kinds]` rule and are omitted from
the package manifest.

`cs-pack-core` supplies the built-in kinds and resolves `[kinds]` and
`[roles]` against the original source path. Use `[kinds]` to assign a kind
to paths without a built-in kind. Roles default to `both` and to `server`
under `profile/rules/`. The last matching `[roles]` glob in file order wins.
[Folder package kinds and roles](../formats/package-manifest.md#folder-package-kinds-and-roles)

This build validates meshes, shapes, textures and character assets, validates
`table` assets against their effective schema, and loads `profile` assets
against the engine profile schema.
Format-1 `script` assets must be UTF-8 and format-1 `raw` assets accept opaque bytes.
A kind without a validator fails with `no validator for kind <k> in this build`.

### Textures

A source at `<path>.png` or `<path>.tga` builds a `texture` asset at
`<path>.ktx2`. Use the KTX2 ID in references. A collision, such as
`ui/panel.png` alongside `ui/panel.ktx2`, fails the build and names both inputs.
Build also validates pre-encoded KTX2 files and `.cstexseq` descriptors and
packages their original bytes.

```toml
[textures]
"textures/world/**" = { encode = "basis-etc1s", mips = true, color_space = "srgb" }
"textures/world/normals/**" = { encode = "bc5", color_space = "linear" }
"ui/*.png" = { encode = "rgba8", mips = false }
"ui/logo.png" = { encode = "basis-uastc", mips = false }
```

Globs match the original package-relative source path, including its extension.
Matching is case-sensitive. `*` stays within a path segment and `**` can span
directories. The last matching rule in file order supplies the settings.
An unmatched source or an omitted field uses the corresponding default
of `basis-etc1s`, `mips = true`, or `color_space = "srgb"`. The other
`color_space` value is `"linear"`.

| Encoding | Channels and storage |
| --- | --- |
| `basis-etc1s` | ETC1S with BasisLZ, and a separate alpha slice when needed |
| `basis-uastc` | UASTC with zstd, including alpha when needed |
| `bc7`, `bc3` | Block-compressed RGBA |
| `bc1` | Block-compressed RGB, with one-bit alpha if any source alpha is below 128 |
| `bc4`, `bc5` | Unsigned normalized blocks storing R or RG, respectively |
| `rgba8` | Uncompressed RGBA8, preserving the decoded top-level samples exactly |

Build normalizes PNG and TGA inputs to top-left RGBA8 and interprets those
samples in the selected colour space. PNG inputs with 16-bit channels are
quantized to 8-bit samples. Mips halve each dimension with rounding down
and stop at 1×1. All texture encodings use a box filter that weights
texels by their coverage, including along odd-sized edges. For sRGB,
RGB is decoded to linear light before filtering and
encoded back to sRGB afterward. Alpha is filtered as linear data. BC4 and BC5
store the requested colour space in the KTX2 descriptor and use their UNORM
Vulkan formats. KTX2 blobs use the package store's low compression setting.

`cs.source` contains a JSON object recording the tool, package-relative
source path, and resolved settings. For example, a default build records
`{"tool":"cs-pack","source":"textures/wood.png","encode":"basis-etc1s","mips":true,"color_space":"srgb"}`.
To reproduce the asset with the same tool build, use the recorded source
path as the glob key and the recorded `encode`, `mips`, and `color_space`
values as that rule's fields. Basis Universal encoding runs on the calling
thread. ETC1S uses quality 255 and the bundled encoder's effort level 2.
UASTC uses quality level 2 with its rate-distortion post-processing disabled.
BC1, BC3, BC4 and BC5 use `texpresso` with iterative cluster fitting for
colour blocks. BC7 uses `intel_tex_2` with its slow alpha preset.

The synthetic 19×13 PNG acceptance test measures top-level PSNR after
preparing and decoding the upload data. Minimum PSNR is 25 dB for ETC1S,
32 dB for UASTC, 34 dB for BC7, 28 dB for BC1, 29 dB for BC3, and 38 dB
for BC4 and BC5. BC1 alpha is checked against the thresholded source and
transparent texels are excluded from RGB scoring. BC4 and BC5 are scored
on the channels they store. RGBA8 must match exactly.

### Audio

Audio files under `music/` default to kind `music`. Elsewhere they default
to `sound`. A matching `sound` or `music` rule in `[kinds]` can change that
choice. Kind and role globs match the original source path.

`.wav` (RIFF/WAVE PCM or IEEE float) and Vorbis `.ogg` sources build to
`<path>.opus`. Pre-encoded Ogg Opus (`.opus`) and native FLAC (`.flac`) are
validated and packaged with their original bytes. Set `encode_flac = true`
to build all FLAC in the package to `<path>.opus` as well. Two inputs that
produce the same asset ID fail the build.

```toml
[audio]
sound_bitrate = 32
music_bitrate = 64
encode_flac = false
```

The example shows all three accepted keys and their defaults. Unknown
keys fail the build. Bitrates are whole kbit/s per channel from 6 to 256,
inclusive. Each bitrate applies to every source of its kind. Stereo uses
twice the selected bitrate. The encoder
resamples to 48 kHz and writes 20 ms constant-bitrate packets with the
bundled libopus 1.6.1. The `cs.source` OpusTags comment contains a JSON
object recording `tool`, `source` (package-relative path), `encode` (`opus`),
`bitrate_kbps_per_channel` and `bitrate_bps` (total). Use the recorded
per-channel bitrate for the source's kind to reproduce the encoding.

`CS_LOOP_START` and `CS_LOOP_END` are a pair in sample frames at the
file's rate. The start is inclusive and the end is exclusive, with
`start < end ≤ length`. When encoding Opus, the build rounds the start
down and the end up to 48 kHz frames counted after the pre-skip.
Vorbis and FLAC supply the loop points and optional `CS_GAIN` (dB)
as comments. WAV supplies its first RIFF `smpl` loop, which must be
forward (type 0). The chunk's inclusive end is converted to an exclusive
end. A missing or empty sampler loop list produces no loop tags. To set
gain for a WAV source, adjust its samples.
[RIFF sampler chunk specification](https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/WAVE/Docs/RIFFNEW.pdf#page=17)

Before decoding a Vorbis source, the build checks the complete Ogg stream and
all three Vorbis headers against the Vorbis I specification. It also refuses
floor type 0 (obsolete since Vorbis 1.0; re-encode such files), codebooks with
more than 32 dimensions or 131,072 entries, and setups whose codebooks
total more than 2^20 entries or 2^22 lookup values. Real encoders stay far
below these limits. A WAV source must have one `fmt ` chunk before its
`data` chunk, describing PCM (8, 16, 24 or 32 bits) or IEEE float (32 or
64 bits), plain or `WAVE_FORMAT_EXTENSIBLE`, with a consistent block
alignment. The build checks the chunk bounds throughout the RIFF form.

Sound and music are limited to mono or stereo and 30 minutes. Packaged
audio and compressed sources are limited to 64 MiB. WAV sources are
limited by `pack.max_asset_size`. In the sound table, reference the
packaged asset ID, including the `.opus` extension for encoded sources.
The build checks the table schema and the kind of each local target.
Targets in another package can be referenced from a package that
declares dependencies or overlays.
[Audio asset formats](../formats/audio.md)

### Tables and profiles

Keep `tables/` flat. A source at `tables/<name>.toml` or `tables/<name>.csv`
compiles to `tables/<name>.cstbl`. Use an explicit `table` rule for a
precompiled asset at that path. `cs-profile` derives the effective schema
from the engine tables and the profile's declared
`profile/tables/<name>.schema.toml` files. Table sources are build inputs.
The compiled assets and the profile's schema files ship in their respective
packages. When the package has no profile, pass `--profile` with the
development folder of the profile package named in `depends`. Its
`package.toml` name and version must satisfy the dependency. A source with
no effective schema fails with its filename.

`build` checks references to tables in the same package and identifies a bad
source cell by file, line and column. The compiled table stores target and key
values for references to other packages. `release` checks references against
the final resolved tables, including the effects of replacement and removal.
It identifies a failure by table asset ID, row key and column.

`build` and `release` run profile rule chunks in the server-side Luau sandbox
(ARCH-055). Each chunk must return a table of rule functions. Unknown rule
names and duplicate bindings fail with the asset ID and rule name.
[Profile format](../formats/profile.md)
[Table sources](../formats/table-sources.md)

## Meshes

`cs-pack build` packs meshes, shapes, parts, skeletons and timelines from
`*.glb` sources and keeps their asset IDs. It runs the corresponding format
reader on the source and the packed GLB. A mesh with a `CS_shape` marker
uses the shape validator.

```toml
[meshes]
"imported/**" = { quantize = false }
"imported/exact/*.glb" = { quantize = false, compress = false }
"models/debug.glb" = { compress = false }
```

Globs match the case-sensitive package-relative source path and include the
extension. `*` stays within a path segment and `**` can span directories. The
last matching rule in file order supplies both settings. Both settings default
to `true` for an unmatched source or an omitted field.

`quantize` uses `KHR_mesh_quantization` to store positions as normalized 16-bit
values. A mesh uses one uniform scale and offset. For authored or animated
transforms the dequantization transform can live on a child node. Shape parts,
skinned meshes and other meshes with fixed transform semantics use an
identity grid where their positions fit within the tolerance of `[-1, 1]`.
Build keeps floating-point positions and logs the mesh when the
grid would exceed 0.5 mm of mesh-local distance error or the accessor is
shared by incompatible uses.

Normals and tangents use normalized signed 8-bit values when their ranges
and the mesh normal-length check permit it. UVs entirely within `[0, 1]` use
normalized unsigned 16-bit values. Other UVs, `_CS_NORMAL_SCALE`, joint
indices and skin weights keep their existing precision. Skeletons and timelines
use lossless packing for all data, including bind matrices and animation keys.
`quantize = false` keeps the source attribute encodings, including any existing
quantisation.

`compress` uses `EXT_meshopt_compression` and a placeholder fallback buffer.
It preserves the vertex and index order and compresses animation and skin
buffers losslessly. `compress = false` writes ordinary buffer views,
including when the source was already meshopt-compressed. When both
settings are disabled and the source has ordinary views, the validated
source bytes are packaged as-is.

[Shared glTF format](../formats/gltf.md) · [Mesh format](../formats/mesh.md)

## Characters

Skeletons (`.skel.glb`), parts (`.part.glb`), and timelines (`.timeline.glb`)
use the `[meshes]` packing settings. Timelines and clip tables (`.csclips`)
both ship as kind `animation`. Build validates clip tables, plugs (`.csplug`)
and character descriptors (`.cschr`) and packages their original TOML bytes.

A character descriptor links the assets for cross-checks within its package.
Build checks layer joints, plug attachments and part skins against the named
skeleton when the inputs for those checks are present. It also checks that a
local timeline matches the local skeleton's hierarchy and that local clips fit
the local timeline. Errors identify the files involved. A plug attached by an
out-of-range index is allowed and is hidden at runtime.

[Character formats](../formats/character.md)

## Publish and read a release

The output directory has this layout.

```text
blobs/<first two hash digits>/<hash>
packages/<name>/<version>.manifest
channels/<channel>.release
channels/<channel>.release.sig
server-only.txt
```

Assets and package manifests share the BLAKE3-addressed zstd blob store.
Each package index file contains one manifest hash followed by a newline.
Builds from the same inputs and compression settings are byte-identical
with a fresh store. A verified blob already present is reused at its
original stored size. [Package manifest format](../formats/package-manifest.md)

- `cs-pack keygen --out <secret.pem>` creates a PKCS#8 PEM secret with mode
  `0600` on Unix and refuses to replace an existing key. Stdout holds the key
  ID on the first line and an inline public-key table on the second. Add
  that table to `content_keys` in the realm file.
- `cs-pack release --out <dir> --realm <id> --channel <ch> --number <n> --created <rfc3339> --package <name>@<version> ...`
  checks the stack and writes an unsigned release. Supply packages from
  bottom to top. The release number must be positive. `--created` is converted
  to UTC and otherwise defaults to `SOURCE_DATE_EPOCH` in Unix seconds.
  Optional `--client-minimum` and `--client-recommended` each default to
  `0.0.0`. Composing a channel clears its existing detached signatures.
  It also writes `server-only.txt` at the output root beside `channels/`.
  The file lists sorted lowercase hashes, one per line, for blobs used
  exclusively by server-role assets across the selected package manifests.
  A package manifest hash or a hash used by any `client` or `both` asset
  stays public. Keep the file private and use it to exclude blobs from the
  public upload. Use a separate output directory for each release.
  When the release has strings, it warns about each string every published
  package set must define that the default language lacks, naming the
  source file that would hold it: `server.shutdown_countdown` (argument
  `{seconds}`), the text of the server's shutdown countdown notice, and
  `report.new` (arguments `{name}` and `{reporter}`), the notice GMs get
  when a player is reported (OPS-030A, GM-011). The warning does not stop
  the release.
- `cs-pack sign <release-file> --key <secret.pem> [--key <secret.pem> ...]`
  signs the exact release-file bytes. It adds signatures to the sibling
  `.sig` file and replaces the entries for keys supplied again.
- `cs-pack verify <dir> --realm-file <file.csrealm> [--channel <ch>] [--history-dir <dir>]`
  authenticates the release with the realm's content keys and hash-checks
  every resolved asset, including server-only assets. It prints
  `verified <count> assets`. If no trusted signature verifies, the error
  lists unknown signer IDs as comma-separated hexadecimal strings or `none`.
  The default channel comes from the realm file.
  A supplied history directory remembers the highest successfully verified
  release per realm and channel across invocations. The default history
  is temporary.
- `cs-pack extract <dir> --channel <ch> --realm-file <file.csrealm> --asset <id> --out <file>`
  authenticates the release, checks the resolved asset and writes its
  uncompressed bytes.

[Realm, release and signature formats](../formats/release-manifest.md)

## Inspect and compare

- `cs-pack inspect <dir> --package <name>@<version>` lists package entries.
  Use `--release <channel>` in place of `--package` for the resolved release.
  The default output is a tab-separated header and rows, sorted by asset
  ID, with ID, kind, format, role, size, stored size and hash. `--json`
  emits an array of asset objects.
- `cs-pack diff <dir-old> <dir-new> --channel <ch>` compares resolved
  assets. It emits tab-separated `added`, `removed` and `changed` records
  followed by `download_blobs` and `download_size` totals. A hash, kind,
  format or role change marks an ID as changed. Download size sums the
  stored sizes of distinct new resolved asset blobs absent from the old
  resolved assets. Package and release manifests are excluded from the
  estimate. Two sections follow these totals.

  - `update_objects` lists the channel's `.release` and `.release.sig` as
    `release_file` rows with their relative paths. The `package_manifest`
    and `asset_blob` rows give a hash and stored size in bytes. The blob
    rows compare the hashes needed by a client on the old release with
    those needed by the new release, including public assets hidden by
    overlays. Each hash appears once. A one-texture change typically
    produces four rows.
  - `unreferenced_blobs` lists sorted hashes, one per line, that the old
    release referenced and the new release no longer references. It checks
    every pinned manifest and all asset roles. Check the retention window
    and every published channel before deleting these blobs.

Inspect and diff accept unsigned releases for local review. Use verify or
extract for authenticated reads.

## Configuration

`cs-pack config schema` lists the keys, ranges and defaults. `cs-pack config dump`
prints effective values and their sources. Precedence is defaults, an optional
TOML file selected with `--config`, environment overrides, then repeatable
`--set section.key=value` flags. For example, `CS_PACK_MAX_ASSET_SIZE` sets
`pack.max_asset_size` and `--set pack.max_asset_size=1048576` overrides it.

| Key | Default |
| --- | ---: |
| `pack.compression_level` | 19 |
| `pack.max_asset_size` | 268435456 bytes |
| `pack.max_manifest_size` | 67108864 bytes |
| `pack.max_assets_per_package` | 1000000 |
| `pack.max_packages_per_release` | 64 |

The two byte limits are uncompressed and inclusive. The asset limit also
bounds texture and table source files and their compiled output. The manifest
limit also bounds `package.toml`. Compression level applies to new asset and
package manifest blobs. The release format uses its fixed level 19 encoder.
