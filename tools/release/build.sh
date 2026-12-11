#!/usr/bin/env bash
# Usage: tools/release/build.sh <platform> [--out DIR]
#
# Builds the release files for one platform on a machine of that platform. <platform> is one of:
#   linux-x86-64   client.linux-x86-64/ and launcher.linux-x86-64/ (the OPS-013 folder packages) and a
#                  .tar.gz of each, CrescentSiege-<version>-linux-x86-64.AppImage (the launcher, when
#                  appimagetool is on PATH), and the realm downloads CrescentSiege-<version>-cs-pack-linux-x86-64,
#                  -cs-server-linux-x86-64, -client-linux-x86-64 and -cs-playtest-linux-x86-64 (.tar.gz).
#   linux-aarch64  the realm downloads CrescentSiege-<version>-cs-pack-linux-aarch64 and
#                  -cs-server-linux-aarch64 (.tar.gz).
# windows-x86-64 is built by tools/release/build.ps1.
#
# The realm downloads are for people who run their own realm from the release (docs/hosting.md, "Run your own
# realm from release binaries"). Each one has a folder of the archive's own name at its root, holding the program
# (or, for -client-, the client.<platform> folder package unchanged; for -cs-playtest-, cs-playtest with the
# cs-server, cs-pack, cs-client and cs-launcher it runs, docs/playtest.md), LICENSE-APACHE, LICENSE-MIT and a
# README.txt made from tools/release/README.<tool>.txt.
#
# The version is the programs' crate version (tools/release/version.sh). Before building anything, the script
# fails unless that version is newer than the last published one in tools/release/published-version
# (tools/release/check-version.sh), because installed launchers update only to a newer version. To rebuild the
# published version anyway, set CS_RELEASE_SAME_VERSION=1. DIR defaults to <cargo target dir>/dist/<platform>.
# The script replaces only the outputs it writes. Run tools/release/sums.sh DIR afterwards for SHA256SUMS.
#
# The launcher compiles in CS_BUILD_URL and CS_BUILD_KEYS when they are set (docs/hosting.md). Set both or
# neither. An empty value counts as unset.
set -euo pipefail

usage() {
  echo "usage: tools/release/build.sh <linux-x86-64|linux-aarch64> [--out DIR]" >&2
  exit 2
}

[[ $# -ge 1 ]] || usage
platform=$1
shift
out=""
while [[ $# -gt 0 ]]; do
  case $1 in
    --out)
      [[ $# -ge 2 && -n $2 ]] || usage
      out=$2
      shift 2
      ;;
    *) usage ;;
  esac
done

case $platform in
  linux-x86-64) machine=x86_64 ;;
  linux-aarch64) machine=aarch64 ;;
  windows-x86-64)
    echo "build.sh: build windows-x86-64 on Windows with tools/release/build.ps1" >&2
    exit 2
    ;;
  *) usage ;;
esac
if [[ $(uname -s) != Linux || $(uname -m) != "$machine" ]]; then
  echo "build.sh: $platform builds natively on Linux $machine; this machine is $(uname -s) $(uname -m)" >&2
  exit 1
fi

# An empty variable would still reach the launcher's option_env! as set.
for name in CS_BUILD_URL CS_BUILD_KEYS CS_DEFAULT_REALM; do
  if [[ -z ${!name-} ]]; then
    unset "$name"
  fi
done
if [[ -n ${CS_BUILD_URL-} && -z ${CS_BUILD_KEYS-} ]] || [[ -z ${CS_BUILD_URL-} && -n ${CS_BUILD_KEYS-} ]]; then
  echo "build.sh: set both CS_BUILD_URL and CS_BUILD_KEYS, or neither" >&2
  exit 1
fi

if [[ -n $out && $out != /* ]]; then
  out="$PWD/$out"
fi
for tool in python3 strip tar gzip; do
  command -v "$tool" > /dev/null || { echo "build.sh: $tool is not on PATH" >&2; exit 1; }
done
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
root=$(cd -- "$here/../.." && pwd -P)
cd "$root"

version=$("$here/version.sh")
"$here/check-version.sh" "$version"
target_dir=$(cargo metadata --no-deps --format-version 1 |
  python3 -I -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')
bin="$target_dir/release"
out=${out:-"$target_dir/dist/$platform"}
mkdir -p -- "$out" "$target_dir"
out=$(cd -- "$out" && pwd -P)
work=$(mktemp -d "$target_dir/release-work.XXXXXX")
trap 'rm -rf -- "$work"' EXIT

echo "build.sh: $platform $version -> $out"
if [[ -n ${CS_BUILD_URL-} ]]; then
  echo "build.sh: the launcher compiles in CS_BUILD_URL and CS_BUILD_KEYS"
else
  echo "build.sh: CS_BUILD_URL and CS_BUILD_KEYS are not set; the launcher has no built-in build host"
fi

# archive <parent> <name> <file.tar.gz>: <parent>/<name> as a gzip tarball with <name>/ at its root.
archive() {
  tar -C "$1" --sort=name --owner=0 --group=0 --numeric-owner -cf - -- "$2" | gzip -n -9 > "$3"
  echo "wrote $3"
}

# ship <program> <dest>: a player-facing copy without debug information. The release profile keeps line tables,
# which with the C libraries' debug sections put the client over the 256 MiB asset limit (PKG-073) that cs-pack
# and the launcher apply. Symbols stay, so backtraces still name functions.
ship() {
  install -m 0755 "$1" "$2"
  strip --strip-debug "$2"
}

# realm_download <tool> <files...>: CrescentSiege-<version>-<tool>-<platform>.tar.gz with the files, the
# licences and README.txt from README.<tool>.txt in a folder of the same name. Directories are copied whole.
realm_download() {
  local tool=$1 name="CrescentSiege-$version-$1-$platform"
  shift
  rm -rf -- "${work:?}/$name"
  mkdir -p -- "$work/$name"
  cp -R -- "$@" "$work/$name/"
  cp -- LICENSE-APACHE LICENSE-MIT "$work/$name/"
  sed -e "s/@VERSION@/$version/g" -e "s/@PLATFORM@/$platform/g" -e "s/@PACKAGE@/client.$platform/g" \
    "$here/README.$tool.txt" > "$work/$name/README.txt"
  archive "$work" "$name" "$out/$name.tar.gz"
}

# package_toml <folder> <name>: the OPS-013 descriptor, every file a raw client asset.
package_toml() {
  cat > "$1/package.toml" <<EOF
name = "$2"
version = "$version"

[kinds]
raw = ["**"]

[roles]
client = ["**"]
EOF
}

# A 256 px placeholder icon (a crescent on a dark disc), drawn here so that nothing is copied in.
placeholder_icon() {
  python3 -I - "$1" <<'EOF'
import struct, sys, zlib
size = 256
rows = []
for y in range(size):
    row = bytearray(b"\0")
    for x in range(size):
        dx, dy = x + 0.5 - size / 2, y + 0.5 - size / 2
        if dx * dx + dy * dy > (0.48 * size) ** 2:
            row += b"\0\0\0\0"
        elif dx * dx + dy * dy <= (0.34 * size) ** 2 and (dx - 0.13 * size) ** 2 + (dy + 0.06 * size) ** 2 > (0.28 * size) ** 2:
            row += bytes((0xE8, 0xC1, 0x6A, 0xFF))
        else:
            row += bytes((0x1B, 0x24, 0x3A, 0xFF))
    rows.append(bytes(row))
def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
png += chunk(b"IDAT", zlib.compress(b"".join(rows), 9)) + chunk(b"IEND", b"")
with open(sys.argv[1], "wb") as file:
    file.write(png)
EOF
}

build_linux_x86_64() {
  cargo build --release --locked -p cs-client -p cs-launcher -p cs-pack -p cs-server -p cs-playtest

  local client="client.$platform" launcher="launcher.$platform"
  local appimage="CrescentSiege-$version-$platform.AppImage"
  local tool
  rm -rf -- "${out:?}/$client" "${out:?}/$launcher" "$out/$client-$version.tar.gz" \
    "$out/$launcher-$version.tar.gz" "$out/$appimage" "$out/SHA256SUMS"
  for tool in cs-pack cs-server client cs-playtest; do
    rm -f -- "$out/CrescentSiege-$version-$tool-$platform.tar.gz"
  done

  # client.<platform>: bin/cs-client, the formats it prints, and package.toml (PKG-062, OPS-013). The client
  # loads nothing else beside its executable; portable.toml is the player's own choice.
  mkdir -p -- "$out/$client/bin"
  ship "$bin/cs-client" "$out/$client/bin/cs-client"
  (cd -- "$out/$client" && ./bin/cs-client --formats > formats.json)
  python3 -I -c 'import json, sys; json.load(open(sys.argv[1], encoding="utf-8"))' "$out/$client/formats.json"
  package_toml "$out/$client" "$client"
  archive "$out" "$client" "$out/$client-$version.tar.gz"

  # The player download: the launcher as an AppImage. The AppImage runtime sets APPIMAGE to the image file,
  # which the launcher's self-update replaces (LCH-024).
  local appdir="$work/AppDir"
  mkdir -p -- "$appdir/usr/bin"
  ship "$bin/cs-launcher" "$appdir/usr/bin/cs-launcher"
  cat > "$appdir/AppRun" <<'EOF'
#!/bin/sh
here=$(dirname "$(readlink -f "$0")")
exec "$here/usr/bin/cs-launcher" "$@"
EOF
  chmod 0755 "$appdir/AppRun"
  cat > "$appdir/crescentsiege-launcher.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Crescent Siege
Comment=Install, update and start Crescent Siege realms
Exec=cs-launcher %u
Icon=crescentsiege-launcher
Terminal=false
Categories=Game;
MimeType=x-scheme-handler/csrealm;application/x-csrealm;
EOF
  placeholder_icon "$appdir/crescentsiege-launcher.png"
  ln -s crescentsiege-launcher.png "$appdir/.DirIcon"

  # launcher.<platform>: cs-launcher, and cs-launcher.appimage when the AppImage is built (PKG-062).
  mkdir -p -- "$out/$launcher"
  ship "$bin/cs-launcher" "$out/$launcher/cs-launcher"
  if command -v appimagetool > /dev/null; then
    ARCH=x86_64 appimagetool --no-appstream "$appdir" "$out/$appimage"
    chmod 0755 "$out/$appimage"
    install -m 0755 "$out/$appimage" "$out/$launcher/cs-launcher.appimage"
    echo "wrote $out/$appimage"
  else
    echo "skipped: appimagetool not on PATH. No $appimage was built, and $launcher has no" \
      "cs-launcher.appimage, so launchers started from an AppImage cannot update from this package."
  fi
  package_toml "$out/$launcher" "$launcher"
  archive "$out" "$launcher" "$out/$launcher-$version.tar.gz"

  realm_download cs-pack "$bin/cs-pack"
  # The starter configuration, and the systemd units and backup rotation of the hosting guide.
  realm_download cs-server "$bin/cs-server" deploy/server.example.toml deploy/systemd deploy/backup-rotate.sh
  # The same client package as client.<platform>-<version>.tar.gz, for a realm's own build host.
  realm_download client "$out/$client"
  # The local playtest from a release (docs/playtest.md): cs-playtest uses the four programs beside it as they
  # are. The client and launcher are the packaged copies, without debug information. The tool reads nothing else
  # from the engine tree: its server configuration is built in.
  realm_download cs-playtest "$bin/cs-playtest" "$bin/cs-server" "$bin/cs-pack" "$out/$client/bin/cs-client" \
    "$out/$launcher/cs-launcher"
}

build_linux_aarch64() {
  cargo build --release --locked -p cs-server -p cs-pack

  local tool
  rm -f -- "$out/SHA256SUMS"
  for tool in cs-pack cs-server; do
    rm -f -- "$out/CrescentSiege-$version-$tool-$platform.tar.gz"
  done
  realm_download cs-pack "$bin/cs-pack"
  # The starter configuration, and the systemd units and backup rotation of the hosting guide.
  realm_download cs-server "$bin/cs-server" deploy/server.example.toml deploy/systemd deploy/backup-rotate.sh
}

case $platform in
  linux-x86-64) build_linux_x86_64 ;;
  linux-aarch64) build_linux_aarch64 ;;
esac
echo "build.sh: done"
