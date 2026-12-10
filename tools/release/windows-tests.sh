#!/usr/bin/env bash
# Usage: tools/release/windows-tests.sh [--check-skips] [CARGO_TEST_ARGS...]
#
# The test run of the release workflow's windows-tests job (.github/workflows/release.yml). Without arguments, it
# runs the workspace's tests with default features, as `cargo test --workspace` does, except the tests that need a
# GPU. With arguments, it runs `cargo test CARGO_TEST_ARGS` with the same skip list instead, to check part of the
# selection (for example `-p cs-engine --lib`).
#
# No GPU tests run here. On a Windows runner, wgpu's DX12 backend offers the WARP software adapter, so a GPU test
# would run on it rather than fail or skip.
#   - cs-render and cs-viewer are left out whole: their tests render by design.
#   - cs-client's tests/smoke_session.rs builds only with the dev and dev-plaintext features, so the default build
#     compiles none of it. The script stops if that gate changes.
#   - Everything else follows one rule: a test that needs a GPU sits behind its crate's `gpu` feature, which this
#     run doesn't enable. That is a test that opens cs_render::GpuDevice::headless(), directly or through a helper
#     or a type built on a device (TextureCache, MeshCache, Assets, OffscreenTarget, a scene). A GPU test that
#     can't be gated goes in SKIP instead: each entry is the test's full path as the test harness prints it. The run
#     uses --exact, so an entry skips that one test and nothing else, and a full run stops before testing when an
#     entry names no test, so the list can't go stale.
#
# `windows-tests.sh --check-skips` does only that check, on any platform, without running tests: the local gate runs
# it so a stale entry fails there before a release run.
#
# To find ungated GPU tests, run the tests on Linux with WGPU_BACKEND=gl: cs-render then finds none of its allowed
# backends, so every test that opens a device fails with `Backend`.
set -euo pipefail

# Every test that needs a GPU sits behind its crate's `gpu` feature (T-TST-05, Q-1703, Q-1706), which this run never
# enables, so the default build compiles none of them and the list is empty. An entry is only for a GPU test that
# can't be gated that way.
SKIP=()

EXCLUDED=(cs-render cs-viewer)

cd "$(dirname "$0")/../.."

smoke=crates/cs-client/tests/smoke_session.rs
gate='#![cfg(all(feature = "dev", feature = "dev-plaintext"))]'
if ! grep -qxF "$gate" < <(tr -d '\r' < "$smoke"); then
  echo "windows-tests.sh: $smoke no longer has the crate-level gate $gate; skip its GPU tests by name" >&2
  exit 1
fi

check_only=false
if [[ ${1-} == --check-skips ]]; then
  check_only=true
  shift
fi

if (($#)); then
  selection=("$@")
  check_skips=false
else
  selection=(--workspace)
  for package in "${EXCLUDED[@]}"; do
    selection+=(--exclude "$package")
  done
  check_skips=true
fi

if $check_skips; then
  # Builds every test target, then lists the tests without running them.
  listed=$(cargo test "${selection[@]}" --locked -- --list)
  listed=${listed//$'\r'/}
  missing=()
  for test in "${SKIP[@]}"; do
    grep -qxF "$test: test" <<<"$listed" || missing+=("$test")
  done
  if ((${#missing[@]})); then
    printf 'windows-tests.sh: these SKIP entries name no test; update the list:\n' >&2
    printf '  %s\n' "${missing[@]}" >&2
    exit 1
  fi
fi
if $check_only; then
  echo "windows-tests.sh: the ${#SKIP[@]} SKIP entries all name a test"
  exit 0
fi

skips=()
for test in "${SKIP[@]}"; do
  skips+=(--skip "$test")
done
cargo test "${selection[@]}" --locked --no-fail-fast -- --exact "${skips[@]}"
