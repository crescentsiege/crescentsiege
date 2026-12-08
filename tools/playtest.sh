#!/usr/bin/env bash
# The local playtest tool is crates/cs-playtest (TST-046); it runs the same way on Windows with
# `cargo run --release -p cs-playtest -- <options>`. See docs/playtest.md.
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
exec cargo run -q --manifest-path "$root/Cargo.toml" -p cs-playtest --release -- "$@"
