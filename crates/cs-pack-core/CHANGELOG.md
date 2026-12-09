# cs-pack-core changelog

Format and public-interface changes (ARCH-012).

## Unreleased

- Add `shown`, which shows a file path in error and warning messages quoted, with `/` as the separator on
  Windows. Folder-walk and realm file errors use it, so realm file errors now quote the file name.
- Realm readers accept the optional build host and key pair and the optional
  crash report URL (PKG-001, LCH-002, Q-899). `Realm::build_url` and `Realm::build_keys`
  return options.
- Recognize the server-only events asset kind and infer it from .csevt (NQS-020, ARCH-021).

- `SupportedFormats::from_admitted` builds the admitted versions from `cs_formats::admitted::ADMITTED`, the one table the packer and every reader share (spec#60).

- Apply lowercase asset-ID rules to strings language directories. Package strings assets are STR-005 CSB files per namespace at format version 1 (STR-003, STR-005, Q-290; spec#60).

- `Licence` accepts only an SPDX licence identifier (`[A-Za-z0-9.+-]`, 1 to 64 bytes; PKG-084), not an expression; `FromStr` now returns `LicenceError`. Drops the `spdx` dependency (spec#54).

- Add package manifest v2 for optional SPDX asset licences (STR-024, Q7). Manifests without licences retain version 1. Recognize compiled strings and OpenType collections in folder packages (PKG-082).

- Recognize `.cslayout` folder assets as kind `layout` (LAY-001, PKG-082).

- Skip the root package descriptor and provenance sidecars in the folder walker
  (PKG-080). The package builder and resolver also support in-memory folder
  assets (PKG-081). The serialized manifest and blob formats stay at version 1.
- Recognize `.cseffect`, `.csfxplug`, `.csglow` and `.effect.toml` as folder assets of
  kind `effect` with a default `client` role (FXF-002).
- Add the `folder` API for built-in path kinds, `[kinds]` fallback globs and
  `[roles]` precedence in folder packages (PKG-082, PKG-083). See the
  [folder package rules](../../docs/formats/package-manifest.md#folder-package-kinds-and-roles).
- Print unknown signer IDs in verification errors as hexadecimal IDs, with
  `none` for an empty set.
- Introduce package manifest format 1, including the canonical JSON and zstd blob layout, validated
  asset IDs and package names, the asset kind and role enumerations, bounded manifest and blob readers,
  and the deterministic in-memory package builder. See the
  [package manifest format and Rust API](../../docs/formats/package-manifest.md).
- Introduce strict realm files, release manifest and detached signature format 1, Ed25519 key
  management and rotation, atomic rollback history, and verified overlay resolution and role-filtered
  blob reads. See the [release formats and Rust API](../../docs/formats/release-manifest.md).
