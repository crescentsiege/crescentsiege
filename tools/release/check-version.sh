#!/usr/bin/env bash
# Usage: tools/release/check-version.sh [VERSION [RECORD]]
#
# Fails unless VERSION is newer than the last published version, the one line in RECORD that is neither blank nor
# a # comment. VERSION defaults to tools/release/version.sh's output, RECORD to tools/release/published-version.
# Both must be MAJOR.MINOR.PATCH, compared as numbers. The launcher updates itself only to a newer
# launcher.<platform> (LCH-024), so an installed launcher never takes a rebuilt package of the same version.
#
# CS_RELEASE_SAME_VERSION=1 allows VERSION equal to the published version, with a warning, for rebuilding a
# release. An empty value counts as unset; any other value is refused. An older version always fails.
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
[[ $# -le 2 ]] || { echo "usage: tools/release/check-version.sh [VERSION [RECORD]]" >&2; exit 2; }
if [[ $# -ge 1 ]]; then
  version=$1
else
  version=$("$here/version.sh")
fi
record=${2:-"$here/published-version"}

same=${CS_RELEASE_SAME_VERSION-}
if [[ -n $same && $same != 1 ]]; then
  echo "check-version.sh: CS_RELEASE_SAME_VERSION must be 1 or empty, not '$same'" >&2
  exit 2
fi

[[ -f $record ]] || { echo "check-version.sh: $record is missing" >&2; exit 1; }
lines=()
while IFS= read -r line || [[ -n $line ]]; do
  line=${line%$'\r'}
  [[ $line =~ ^[[:space:]]*(#|$) ]] && continue
  line=${line#"${line%%[![:space:]]*}"}
  line=${line%"${line##*[![:space:]]}"}
  lines+=("$line")
done < "$record"
if [[ ${#lines[@]} -ne 1 ]]; then
  echo "check-version.sh: $record must hold exactly one version line, found ${#lines[@]}" >&2
  exit 1
fi
published=${lines[0]}

semver='^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$'
for value in "$version" "$published"; do
  if ! [[ $value =~ $semver ]]; then
    echo "check-version.sh: '$value' is not a MAJOR.MINOR.PATCH version" >&2
    exit 1
  fi
done

# compare A B: prints -1, 0 or 1. Numbers without leading zeros compare by length, then digit by digit, so
# no part can overflow.
compare() {
  local -a a b
  IFS=. read -r -a a <<< "$1"
  IFS=. read -r -a b <<< "$2"
  local i
  for i in 0 1 2; do
    if [[ ${#a[i]} -ne ${#b[i]} ]]; then
      [[ ${#a[i]} -lt ${#b[i]} ]] && echo -1 || echo 1
      return
    fi
    if [[ ${a[i]} != "${b[i]}" ]]; then
      [[ ${a[i]} < ${b[i]} ]] && echo -1 || echo 1
      return
    fi
  done
  echo 0
}

case $(compare "$version" "$published") in
  1)
    echo "check-version.sh: release version $version is newer than the published $published"
    ;;
  0)
    if [[ $same == 1 ]]; then
      cat >&2 <<WARN
check-version.sh: WARNING: CS_RELEASE_SAME_VERSION=1: building $version, which is already published.
check-version.sh: WARNING: installed launchers will NOT update themselves to this build (LCH-024); only a
check-version.sh: WARNING: newer version reaches them. Bump the workspace version unless that is intended.
WARN
    else
      echo "check-version.sh: release version $version equals the published $published ($record)." \
        "Bump [workspace.package] version in Cargo.toml above $published, or set CS_RELEASE_SAME_VERSION=1" \
        "to rebuild $published (installed launchers will not update to it)." >&2
      exit 1
    fi
    ;;
  -1)
    echo "check-version.sh: release version $version is older than the published $published ($record)." \
      "Bump [workspace.package] version in Cargo.toml above $published." >&2
    exit 1
    ;;
esac
