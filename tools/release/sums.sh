#!/usr/bin/env bash
# Usage: tools/release/sums.sh DIR
# Writes DIR/SHA256SUMS in `sha256sum` format: one line per file under DIR (paths relative to DIR, sorted
# bytewise), leaving out SHA256SUMS itself. Check it with `cd DIR && sha256sum -c SHA256SUMS`.
set -euo pipefail
if [[ $# -ne 1 || ! -d $1 ]]; then
  echo "usage: tools/release/sums.sh DIR" >&2
  exit 2
fi
cd -- "$1"
files=()
while IFS= read -r -d '' file; do
  files+=("${file#./}")
done < <(find . -type f ! -path ./SHA256SUMS ! -path ./SHA256SUMS.tmp -print0 | LC_ALL=C sort -z)
if [[ ${#files[@]} -eq 0 ]]; then
  echo "sums.sh: no files in $1" >&2
  exit 1
fi
sha256sum -- "${files[@]}" > SHA256SUMS.tmp
mv -f SHA256SUMS.tmp SHA256SUMS
echo "wrote $1/SHA256SUMS (${#files[@]} files)"
