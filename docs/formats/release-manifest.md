# Realm files and release manifest format 1

A realm publishes content releases at
`<content_url>/channels/<channel>.release` with detached signatures at
`<content_url>/channels/<channel>.release.sig`. Append these paths to the
base URL's path. The release pins each package by the BLAKE3 hash of its
uncompressed [package manifest](package-manifest.md).

## Realm file

A `<realm-id>.csrealm` file is UTF-8 TOML, up to 65,536 bytes. Readers
reject unknown and duplicate keys, including in login and public-key tables.
Each top-level field is required unless marked optional or given a default.

| Key | TOML type | Value |
| --- | --- | --- |
| `id` | string | Stable realm ID, 3–40 characters from `[a-z0-9-]`. |
| `name` | string | Display name containing at least one non-whitespace character. |
| `content_url` | string | Content host base URL. |
| `content_keys` | array of tables | Content signing public keys. |
| `build_url` | string | Optional client-build host base URL. Omit together with `build_keys` to use the launcher's compiled-in host (LCH-002). |
| `build_keys` | array of tables | Client-build signing public keys. Required with `build_url`. |
| `login` | table | `host` is a DNS name or IP address string. `port` is an integer from 1 through 65535. |
| `tls_pins` | array of strings | Optional TLS public-key hashes for the game servers (NET-002). Up to 16 entries. |
| `channel` | string | Nonempty name using `[a-z0-9-]`. Defaults to `live`. |
| `website`, `support` | string | Optional HTTP or HTTPS links. |
| `crash_url` | string | Optional endpoint for crash reports (LCH-032), checked as the other URLs are (PKG-002, Q-899). |

URLs use HTTPS. HTTP is allowed for the hostname `localhost` (including
`localhost.`) and IP loopback addresses, in any mode. The explicit `allow_insecure`
parameter (the launcher's developer flag) also enables HTTP for remote hosts. This
applies to the base URLs and to `crash_url` alike (PKG-002, Q-899). All URL fields
require an absolute web URL with a host and forbid credentials. Base URLs also
forbid query strings and fragments; `crash_url` may carry them.

Both key arrays use the shape `[{ id = "<key id>", key = "<base64>" }]`. The key
is the 32-byte compressed Ed25519 public key. The ID is the first 16 lowercase
hexadecimal digits of BLAKE3 of those 32 bytes. Each table's declared ID must
match the derived ID. IDs must be unique within an array. All base64 in realm
and signature files uses the standard alphabet with canonical padding.

Each `tls_pins` entry encodes the 32-byte SHA-256 digest of the DER-encoded
SubjectPublicKeyInfo (SPKI) of a server's leaf certificate. Use the standard
Base64 alphabet (`A–Z`, `a–z`, `0–9`, `+`, `/`) with canonical `=` padding,
matching the signing-key format and the TLS verifier. URL-safe, unpadded,
whitespace-containing and noncanonical encodings are rejected. Omit `tls_pins`
or set `tls_pins = []` to select platform root verification. A nonempty list
selects pinned-key verification for setups such as self-signed game servers.
Errors identify invalid entries using a zero-based index.

Content releases are verified using `content_keys`. Client-build signatures use
the keys paired with the effective build URL. When the realm omits both build
fields, the launcher uses its build-time `CS_BUILD_URL` and `CS_BUILD_KEYS`.
Without a compiled-in host, the launcher requires the realm to supply both
fields. An empty key list cannot authenticate a release. A secret key is
unencrypted Ed25519 PKCS#8 PEM with the
`PRIVATE KEY` label. The library writes secret keys with mode `0600` on Unix.

## Release JSON and compression

The uncompressed release is one UTF-8 JSON object. Writers emit the members
below in order, with no BOM, insignificant whitespace or final newline.

| Member | JSON type | Value |
| --- | --- | --- |
| `format_version` | integer | `1`. |
| `realm` | string | Realm ID. |
| `channel` | string | Release channel. |
| `release` | integer | Positive unsigned 64-bit release number. |
| `created` | string | Caller-supplied UTC RFC 3339 timestamp. Writers use `Z` and omit trailing fractional zeroes. |
| `packages` | array of objects | Packages in stack order, from bottom to top. |
| `client` | object | Client build version guidance. |

A package object has `name`, `version`, and `manifest_hash`, in that order.
Names, Semantic Versioning 2.0 versions, and lowercase hexadecimal BLAKE3
hashes use the package manifest format's string syntax. The `client` object
has `minimum` followed by `recommended`, both Semantic Versioning 2.0 version
strings. The three members `realm`, `channel`, and `release` together identify
the release to the client and server. The release and configured realm must
agree on both realm ID and channel.

Readers accept arbitrary member order and JSON whitespace. They reject unknown
and duplicate members, positional arrays in place of objects, malformed fields,
and unsupported versions. An empty package stack is valid. Store the JSON in
one standard zstd frame using the package blob encoder's default level 19,
with a content size, no frame checksum, and no dictionary or dictionary ID.
Identical inputs with the same zstd backend version produce identical bytes.
The decoder enforces the configured uncompressed manifest size (64 MiB by
default) before decompressing and the configured package count (64 by default)
before allocating package entries. Both limits are inclusive.

## Detached signatures

The signature file is a UTF-8 JSON object of up to 65,536 bytes. Writers emit
compact JSON in this member order.

```json
{"format":1,"signatures":[{"key_id":"<16 lowercase hex digits>","sig":"<padded base64>"}]}
```

Each `sig` decodes to exactly 64 bytes of an Ed25519 signature over the entire
compressed `.release` file as published. The file needs at least one entry.
Readers accept arbitrary object member order and JSON whitespace and reject
unknown and duplicate members. Every entry must be well formed. Verification
reports unknown signer IDs and succeeds when at least one signature verifies
with a trusted key. During rotation, the operator can sign the same release
with both keys, and realms configured with either key can verify the file.

## Rollback and resolution

The library records the highest accepted release number separately for each
realm and channel. It accepts equal numbers and refuses lower numbers until an
explicit reset clears the matching record. The local history is compact UTF-8
JSON with an integer `format` of `1` and an `entries` array. Each entry has
`realm`, `channel`, and `release` in that order. Entries are unique and sorted
by realm ID and then channel. History is limited to 4 MiB. Writers coordinate
through a sibling `<history-name>.lock`, write and sync a temporary file in the
same directory, and atomically rename it over the history file.

Verification authenticates the release bytes before decoding them, then
checks realm, channel, and rollback. The library verifies every package
manifest's hash and checks its name and version against the signed release
entry. A package name can appear only once. A dependency's named package
can appear anywhere in the stack and must match the dependency's
`semver::VersionReq`. An `overlays` list must be an ordered subsequence of
the packages below the declaring package. Every asset in every package must
have a kind and format version supported by the running build. The entire
stack can contain at most one profile-bearing package, as defined by the
`profile/` asset ID prefix.

Process packages from bottom to top. For each package, remove entries it names
in `remove` from the current view, then insert all of its own entries. Removing
an absent ID has no effect. A later package can reintroduce a removed ID. The
last entry for an ID wins, including its role. The resolver checks every
requested asset's frame, stored and uncompressed sizes, and BLAKE3 before
returning its uncompressed bytes. Role filtering selects winning entries.
Client consumers get `client` and `both`, server consumers get `server` and
`both`, and a consumer of both roles gets the union.

## Rust API

The public types are available from the `cs_pack_core` crate root and their
modules.

- Call `Realm::parse(bytes, allow_insecure)` or `Realm::read(path, allow_insecure)`
  to validate configuration. The realm exposes accessors for all TOML fields,
  with typed `RealmId`, `Channel`, `url::Url`, `Login`, and `TrustedKey` values.
  Parse identifiers through `str::parse`.
- Construct `ReleaseManifest::new(identity, created, packages, client)` with
  a `ReleaseIdentity` containing a `NonZeroU64` release number, a UTC
  `time::OffsetDateTime`, a vector of `ReleasePackage` values, and
  `ClientVersions`. Use `encode_zstd(&limits)` for publication or
  `encode_json(&limits)` for canonical uncompressed JSON. The corresponding
  `decode_zstd` and `decode_json` validate the wire format.
- `SecretKey::generate` uses operating-system randomness. `SecretKey::load`
  and `save` read and write PKCS#8 PEM. `public_key()` gives the derived
  `TrustedKey`, including access to its bytes and `KeyId`. Debug formatting
  for the secret key prints only the public ID. `sign_release(bytes, keys)`
  returns detached JSON. `SignatureFile::parse` validates the signature file,
  and `verify(bytes, trusted_keys)` returns a `SignatureReport` with sets of
  verified and unknown IDs.
- Open `ReleaseHistory` with the file path. Use `highest` to query a realm and
  channel and `reset` to clear its maximum. Standalone callers can use `check`
  for a snapshot rollback check and `accept` to persist an already verified
  identity. `accept` checks the current state under the writer lock.
- Start with an empty `SupportedFormats::new()` and call
  `support(kind, oldest..=newest)` for each supported kind. Call
  `verify_release(release_bytes, signature_bytes, &realm, &history, &store, &formats)`
  for content releases. It uses the store's `Limits` and persists the accepted
  number after the package manifests and overlay stack validate. It returns a
  `VerifiedRelease` with the manifest, identity, signature report, and resolver.
  Asset blob reads occur on demand.
- Use `Resolver::get(&id)` for a winning package and entry,
  `Resolver::read(&id)` for verified bytes, `assets_for(role)` for winning
  entries in asset-ID order, or `asset_blobs_for(role)` for deduplicated asset
  hashes and sizes in first asset-ID order. Get the required package manifest
  hashes from `ReleaseManifest::packages()`.
