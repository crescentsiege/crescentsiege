# Contributing

Every change passes these gates on Linux before it merges. Run clippy and the library tests for each crate
you touch.

```sh
cargo fmt --all --check

cargo clippy -p <crate> --all-targets -- -D warnings
# cs-client also with each feature set in use:
cargo clippy -p cs-client --all-targets --features dev -- -D warnings
cargo clippy -p cs-client --all-targets --features dev,dev-plaintext -- -D warnings

cargo test -p <crate> --lib
cargo test -p cs-client --lib --features dev,dev-plaintext

# Integration tests you added or changed, by target and name:
cargo test -p <crate> --test <target> <test-name>

# The requirement trace and its rules:
cargo test -p cs-testdata --test trace --test trace_rules
```

The live trace check reads the pinned specification named by `docs/spec-pin`. It looks for a checkout in
`../spec` or `../../spec`, or in `CS_SPEC_DIR`, and skips without one. [docs/testing.md](docs/testing.md)
describes the trace file, the unit-test rule and the test doubles for fast in-process tests.

Fuzz targets live in `crates/<crate>/fuzz` and run with `cd crates/<crate> && cargo +nightly fuzz run <target>`.

## Commits

- Cite the requirement IDs a change implements (for example `ISV-083` or `T-ENG-01`) in the commit message
  and in the tests that cover them.
- Add or update the matching rows in `docs/trace.toml`: `implemented` and `tested` evidence for rows you
  implement.
- New dependencies and their licences must pass `cargo deny check` (see `deny.toml`).
