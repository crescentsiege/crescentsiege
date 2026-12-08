# Client launcher interface

```sh
cs-client --realm <id> --launch-token <hex> --lang <tag>
cs-client --formats
```

The launcher supplies the realm ID, a 64-digit lowercase hexadecimal token and a BCP 47 language tag.
For a portable installation, it also passes `--portable <dir>` with the folder containing
`portable.toml`. The client reads `<settings>/<id>/realm.csrealm` and opens the signed release named by
`<cache>/<id>/current`. The startup checks run offline. The launcher owns cleanup of the token file
under the realm's cache.

`cs-client --formats` writes one JSON object to standard output and exits before opening a window or
loading the installed cache. The object has `format: 1`, a `kinds` object mapping each asset kind to
`[oldest, current]` inclusive, and a `profile_api` string in `major.minor` form. The client reads both
the ranges it reports and the ranges it checks at startup from the shared admitted formats table.
