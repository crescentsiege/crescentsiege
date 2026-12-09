#!/usr/bin/env bash
# Prints the release version: the crate version shared by cs-client, cs-launcher, cs-pack and cs-server, read
# with `cargo metadata`. Fails when they differ. Run from anywhere in the checkout. tools/release/check-version.sh
# compares it with the last published version.
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd -P)
cd "$root"
cargo metadata --no-deps --format-version 1 | python3 -I -c '
import json, sys
programs = ("cs-client", "cs-launcher", "cs-pack", "cs-server")
versions = {p["name"]: p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] in programs}
missing = [name for name in programs if name not in versions]
if missing:
    sys.exit("version.sh: missing packages: " + ", ".join(missing))
if len(set(versions.values())) != 1:
    sys.exit("version.sh: the programs have different versions: " + ", ".join(f"{k} {v}" for k, v in sorted(versions.items())))
print(versions["cs-launcher"])
'
