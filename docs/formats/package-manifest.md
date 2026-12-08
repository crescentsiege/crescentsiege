# Package manifest formats 1 and 2

A package consists of a manifest and a set of asset blobs. Both are stored by the
BLAKE3 hash of their uncompressed bytes. Store a blob as
`blobs/<first two hash digits>/<full hash>` beneath the store root. A hash is
exactly 64 lowercase hexadecimal digits, with no prefix.

## JSON

A writer emits one UTF-8 JSON object, with no BOM, insignificant whitespace or
final newline. Members appear in this order.

| Member | JSON type | Value |
| --- | --- | --- |
| `format_version` | integer | `1` without licence metadata, `2` with licence metadata. |
| `name` | string | A nonempty package name using `[a-z0-9.-]`. |
| `version` | string | A Semantic Versioning 2.0 version, including any prerelease and build metadata. |
| `profile_api` | integer | Optional unsigned 32-bit profile API version. Writers omit the member when absent. Readers also accept `null` as absent. |
| `depends` | array of objects | Dependencies in supplied order. Each object has `name` (package name) followed by `requirement` (a Rust `semver::VersionReq` string). Writers use the requirement's `Display` form. |
| `overlays` | array of strings | Package names in supplied order. |
| `remove` | array of strings | Asset IDs in supplied order. |
| `assets` | array of objects | Asset entries in strictly increasing bytewise asset-ID order. Each ID appears once. |

Emit each array member even when the array is empty. An asset entry has these
members in order.

| Member | JSON type | Value |
| --- | --- | --- |
| `id` | string | The asset ID. |
| `hash` | string | The hash of the uncompressed asset bytes. |
| `size` | integer | The unsigned 64-bit byte length of the uncompressed asset. |
| `stored_size` | integer | The unsigned 64-bit byte length of the entire stored zstd frame. |
| `kind` | string | One of the asset kinds below. |
| `format` | integer | The unsigned 32-bit format version within this kind. |
| `role` | string | `client`, `server`, or `both`. |
| `licence` | string | Optional SPDX licence identifier (`[A-Za-z0-9.+-]`, 1 to 64 bytes; PKG-084) in version 2, on every asset a `[licences]` glob matches. Writers omit it when absent. |

Kinds are `table`, `strings`, `font`, `texture`, `mesh`, `skeleton`,
`animation`, `character`, `part`, `plug`, `terrain`, `zone`, `environment`,
`effect`, `layout`, `sound`, `music`, `profile`, `script`, and `raw`.

An asset ID is at most 255 bytes and consists of one or more `[a-z0-9_.-]+`
segments separated by `/`. Each segment must be other than `.` or `..`. Use
asset IDs for references between assets. An ID keeps its meaning over the life
of a package line, even as its bytes and hash change. A package carries a profile
if any of its asset IDs starts with the literal prefix `profile/`.

Writers use decimal integers and unescaped ASCII for the permitted names, IDs,
hashes, version strings, kind and role strings. Readers accept JSON whitespace
and arbitrary object member order. They reject duplicate and unknown members,
unsupported manifest versions, invalid field values, and repeated or out-of-order
asset IDs. The hash of a stored manifest is always computed from the exact
uncompressed bytes, prior to JSON decoding.

## zstd storage

Each file is one standard zstd frame with frame content size present and equal
to the source length. The encoder uses a fresh single-threaded context (zero
workers), with an empty dictionary, dictionary ID and frame checksum disabled,
and the source length pledged to zstd. It supplies the entire source at once
and finishes the frame without intermediate flushes. The default compression
level is 19 for assets and manifests. The store can use a different level.
New asset blobs flagged as already compressed use level 1. Other compression
parameters are the zstd defaults for the selected level and source size. For
byte-identical builds, use the same zstd backend version (1.6.0 at format
introduction), compression level and input.

A store publishes a complete frame from a temporary file in the destination
directory. Publication preserves a frame that another writer has already
published under the same hash. A build processes assets in asset-ID order. If
several assets have the same bytes, the first ID selects the compression flag
when the blob is new. A verified frame already in the store is reused at its
original stored size, including across packages and compression settings.
Reproducing a build against an existing store therefore also depends on the
representations of any reused blobs.

Readers check declared sizes and the frame content size before decompression,
bound decompressed output and the zstd working window, and reject truncated
frames and trailing data. Store reads verify BLAKE3, and asset-entry reads also
check both manifest sizes. The defaults are 256 MiB per uncompressed asset,
64 MiB per uncompressed manifest, 1,000,000 assets per package, and 64 packages
per release. All are configurable and inclusive.

## Folder package kinds and roles

For a folder package (PKG-082, PKG-083), `cs-pack-core` infers the kind from
the original relative path. Directory prefixes are relative to the package
root. A suffix on its own matches at any depth.

| Source path | Kind |
| --- | --- |
| `.toml` or `.csv` in `tables/` | `table` |
| `.toml` or `.csstr` under `strings/` | `strings` |
| `.luau` under `profile/rules/` | `script` |
| `.toml` under `profile/` | `profile` |
| `.ktx2` or `.cstexseq` | `texture` |
| `.skel.glb` | `skeleton` |
| `.timeline.glb` or `.csclips` | `animation` |
| `.part.glb` | `part` |
| Other `.glb` | `mesh` |
| `.csplug` | `plug` |
| `.cschr` | `character` |
| `.ttf`, `.otf`, `.ttc` or `.otc` | `font` |
| `.ogg` under `music/` | `music` |
| Other `.ogg` | `sound` |

In `package.toml`, `[kinds]` assigns kinds to paths without a built-in kind.
Use a kind as the key and an array of globs as the value, such as
`raw = ["tools/**"]`. A path with no kind assignment fails the build.
`[roles]` uses `client`, `server`, and `both` as keys. Roles default to
`both`, except under `profile/rules/`, where they default to `server`.
The last matching glob in declaration order wins within each table. Globs
are case-sensitive. `*` matches within a path segment and `**` can span
directories. Lookups use the source path, including a table's `.toml` or
`.csv` extension.

`cs-pack build` keeps `tables/` flat and compiles table sources to
`tables/<name>.cstbl`. [Build and validation with cs-pack](../tools/cs-pack.md#build-a-package)

[Strings compilation](strings.md) and [font licence rules](font.md) also apply at build time.

### Folder rules Rust API

Deserialize `[kinds]` and `[roles]` as `cs_pack_core::folder::FolderRuleTable`
fields in the TOML descriptor, defaulting omitted fields to empty. Construct
`FolderRules::new(kinds, roles)` and call `kind_for(&asset_id)` and
`role_for(&asset_id)` with the source path parsed as an `AssetId`.
`kind_for` returns `None` if no rule assigns a kind. When the profile schema
can mark client-side rules, call `role_for_with_client_rule` with a predicate
for that marking. A marked rule defaults to `both`, with any matching
`[roles]` entry taking precedence (ARCH-054).

## Rust API

- Parse text using `str::parse` and the `AssetId`, `PackageName`, `BlobHash`,
  `AssetKind`, and `Role` types. IDs and names expose `as_str`, and kinds and
  roles expose their exact JSON strings through `as_str`. `BlobHash::digest`
  hashes bytes and `Display` gives the canonical text.
- Construct a `BlobStore` with a directory root and `Limits`. Use
  `with_compression_level` to choose an encoder level. `write` accepts a byte
  slice and a flag for already-compressed content and returns `BlobInfo`
  containing the hash and lengths. Use `read` with a hash and expected
  uncompressed length, or `read_asset` with the complete `AssetEntry`.
- Construct a `PackageBuilder` with the store, a `PackageName`, and a
  `semver::Version`. Set optional metadata with `set_profile_api`,
  `add_dependency`, `add_overlay`, and `add_removal`. Call `add_asset` with each
  `PackageAsset` and call `build` to publish the blobs and return the validated
  `PackageManifest` and its `BlobHash`. Failed builds can leave complete,
  reusable asset blobs in the store.
- `PackageManifest::read` loads and verifies a stored manifest by hash.
  `decode_json` and `decode_zstd` validate standalone bytes using the given
  `Limits`. `encode_json` returns canonical JSON using the given limits. The
  manifest exposes read-only package metadata and a sorted slice of
  `AssetEntry` values. Use `carries_profile` for the prefix rule. The
  `max_packages_per_release` limit is available to release consumers.
