# cs-pack changelog

Format and public-interface changes (ARCH-012).

## Unreleased

- STR-005A kinds (Q-2628): a build warns when a text of one of the engine's own strings
  (`cs_profile::engine::string_catalogues`), in any language and from a source or compiled table, gives a placeholder
  a format one of its name's kinds can't fill, for example `{name:int}` where the client gives `{name}` as text. The
  warning names the file, key, language, placeholder and kind; the build still succeeds.

- Effect sources (`fx/*.effect.toml`) take optional `thin_near` and `thin_far` under `[part.particle]` (0 to 10,000
  metres, effect format 2, Q-1879), each side replacing the profile's when non-zero; a source setting both with
  `thin_near` not below `thin_far` is refused (Q-1881). A package records each effect bundle at its header's version, 2 only when a
  particle part sets either field, and all its effect assets at the highest (PKG-051); effect plugs and glows count
  as 1. A package without such a part records effect 1, as before effect format 2.

- A package records, per kind, the highest format version among its assets (PKG-051, Q-1868): each asset's own
  version is the lowest that expresses it (a plug's from its validator: 4 when skeletal, else 3; a table's from its
  header), and every asset of a kind gets the kind's highest. Tables keep each its own version, as before. A
  package without a skeletal plug records plug 3, so it builds as before plug format 4; one with a skeletal plug
  records plug 4 on all its plugs. Hot reload's one-file compile (`dev::compile_file`, ENG-085) records
  the file's own version.

- `build_package` and `compose_release` without a sink (`progress: None`) print their warnings to standard error,
  as `load_folder_with(.., None)` and the command line do, instead of dropping them (ENG-164). With a sink nothing
  changes.

- `compose_release` and `load_folder_with` with a sink send the profile's own load warnings (a quest without a step
  1, for one) to `ProgressSink::diagnostic` as `warning: <message>`, as their other warnings go, instead of standard
  error (ENG-164). Without a sink the profile still prints them to standard error. `cs-pack release` now shows such a
  line with the `warning: ` prefix of its other warnings.

- Add a public library API for packing in process (ENG-164): `build_package(&BuildOptions) -> Result<BuildReport,
  PackError>` builds a package from a folder package (PKG-080) and `compose_release(&ReleaseOptions) ->
  Result<ReleaseReport, PackError>` composes an unsigned release with its realm, channel, number, created time and
  packages, as `cs-pack build` and `cs-pack release` do. Options are `new` plus public fields; progress and warnings go
  to an optional `ProgressSink`, and the library prints nothing. Also public: `PackageSpec`, `Phase`, `PackError`
  and `API_VERSION`, the engine crate version. The `cs-pack` binary uses this API; its commands, output and exit
  codes are unchanged.
