#!/bin/sh
# Makes the soak bundle: a scratch realm and run-soak.sh, packed as a tar.gz that runs a soak on
# another Linux host with one command. See docs/hosting.md, "Soak on another host".
#
# usage: tools/soak/make-bundle.sh [--arch aarch64|x86_64] [--source | --prebuilt] [--out DIR]
#
# --arch      the soak host's architecture (default aarch64)
# --source    ship the engine source; run-soak.sh builds cs-server and the load tool on the soak host
#             with its own cargo (needs Rust and a C/C++ compiler there)
# --prebuilt  build the binaries here and ship them; for another architecture this needs a cross
#             linker and C/C++ compilers for it (aarch64-linux-gnu-gcc and -g++)
#             The default is --prebuilt when --arch is this machine's, otherwise --source.
# --out DIR   where the bundle folder, its tar.gz and .sha256 go (default target/soak)
#
# Run it from the engine checkout on a Linux build machine with cargo, git, openssl and base64. The
# content release is the synthetic smoke fixture with the overlay in tools/soak/realm/, unsigned:
# the scratch server loads it with a warning, as for local testing. The TLS certificate is a new
# self-signed one for 127.0.0.1, made for this bundle only.
set -eu

arch=aarch64 mode= out=
while [ $# -gt 0 ]; do
    case $1 in
        --arch) arch=${2:-}; shift ;;
        --source) mode=source ;;
        --prebuilt) mode=prebuilt ;;
        --out) out=${2:-}; shift ;;
        -h | --help) sed -n '2,/^set -eu/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
        *) echo "make-bundle: unknown option $1 (see --help)" >&2; exit 2 ;;
    esac
    shift
done
case $arch in
    aarch64 | arm64) arch=aarch64 ;;
    x86_64 | amd64) arch=x86_64 ;;
    *) echo "make-bundle: --arch must be aarch64 or x86_64" >&2; exit 2 ;;
esac
host=$(uname -m)
case $host in arm64) host=aarch64 ;; amd64) host=x86_64 ;; esac
if [ -z "$mode" ]; then
    if [ "$arch" = "$host" ]; then mode=prebuilt; else mode=source; fi
fi

say() { printf 'make-bundle: %s\n' "$*"; }
fail() { printf 'make-bundle: %s\n' "$*" >&2; exit 1; }

root=$(git rev-parse --show-toplevel 2> /dev/null) || fail "run me from the engine checkout"
cd "$root"
for tool in cargo git openssl base64 tar; do
    command -v "$tool" > /dev/null 2>&1 || fail "$tool is needed on this machine"
done
commit=$(git rev-parse --short=12 HEAD)
if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
    say "warning: the checkout has uncommitted changes; a --source bundle ships commit $commit without them"
fi

# Cross builds for another architecture need its linker and C/C++ compilers (SQLite, ring, zstd
# and the Luau runtime are C and C++).
target_args= target_sub=
if [ "$mode" = prebuilt ] && [ "$arch" != "$host" ]; then
    triple=$arch-unknown-linux-gnu
    missing=
    for tool in "$arch-linux-gnu-gcc" "$arch-linux-gnu-g++"; do
        command -v "$tool" > /dev/null 2>&1 || missing="$missing $tool"
    done
    rustup target list --installed 2> /dev/null | grep -qx "$triple" || missing="$missing (rustup target $triple)"
    [ -z "$missing" ] || fail "a prebuilt $arch bundle needs a cross toolchain here; missing:$missing. Use --source to build on the soak host instead"
    target_triple_env=$(printf '%s' "$triple" | tr 'a-z-' 'A-Z_')
    export "CARGO_TARGET_${target_triple_env}_LINKER=$arch-linux-gnu-gcc"
    export "CC_$(printf '%s' "$triple" | tr '-' '_')=$arch-linux-gnu-gcc"
    export "CXX_$(printf '%s' "$triple" | tr '-' '_')=$arch-linux-gnu-g++"
    target_args="--target $triple"
    target_sub=$triple/
fi

name=cs-soak-$arch
[ -n "$out" ] || out=$root/target/soak
mkdir -p "$out"
out=$(cd "$out" && pwd -P)
bundle=$out/$name
rm -rf "$bundle" "$out/$name.tar.gz" "$out/$name.tar.gz.sha256"
mkdir -p "$bundle/realm" "$bundle/soak"
work=$(mktemp -d "${TMPDIR:-/tmp}/cs-soak.XXXXXX")
trap 'rm -rf "$work"' EXIT

# The host tools that make the realm, from this checkout.
target_dir=${CARGO_TARGET_DIR:-$root/target}
say "building cs-testdata and cs-pack for this machine"
cargo build --locked --release -q -p cs-testdata -p cs-pack
tools=$target_dir/release

# The scratch realm: the smoke fixture plus the soak overlay, packed as an unsigned release.
realm=soakcheck
say "making the scratch realm '$realm'"
"$tools/cs-testdata" smoke --out "$work/package" > /dev/null
overlay=$root/tools/soak/realm
for file in zones/synthetic.cszsrv zones/synthetic-second.cszsrv tables/npc_combat.toml; do
    cp "$overlay/$file" "$work/package/$file"
done
for table in skills skill_effects; do
    printf '\n' >> "$work/package/tables/$table.toml"
    cat "$overlay/tables/$table.append.toml" >> "$work/package/tables/$table.toml"
done
"$tools/cs-pack" --quiet build "$work/package" --out "$bundle/realm/store" > "$work/pack.log" 2>&1 \
    || { cat "$work/pack.log" >&2; fail "cs-pack build failed"; }
"$tools/cs-pack" --quiet release --out "$bundle/realm/store" --realm "$realm" --channel live --number 1 \
    --created 2026-12-09T00:00:00Z --package test.synthetic@1.0.0 > "$work/release.log" 2>&1 \
    || { cat "$work/release.log" >&2; fail "cs-pack release failed"; }
printf '%s\n' "$realm" > "$bundle/realm/realm-id"
cp "$overlay/load.args" "$bundle/realm/load.args"

# A fresh self-signed certificate for 127.0.0.1, its SPKI pin, and the bots' password.
say "making a scratch TLS certificate and password"
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 365 \
    -keyout "$bundle/realm/server.key" -out "$bundle/realm/server.crt" \
    -subj "/CN=localhost" -addext "subjectAltName=DNS:localhost,IP:127.0.0.1" > "$work/openssl.log" 2>&1 \
    || { cat "$work/openssl.log" >&2; fail "openssl could not make the certificate"; }
chmod 600 "$bundle/realm/server.key"
openssl x509 -in "$bundle/realm/server.crt" -pubkey -noout | openssl pkey -pubin -outform der \
    | openssl dgst -sha256 -binary | base64 > "$bundle/realm/pin.txt"
head -c 24 /dev/urandom | base64 | tr -d '/+=\n' > "$bundle/realm/password.txt"
printf '\n' >> "$bundle/realm/password.txt"
chmod 600 "$bundle/realm/password.txt"

# The binaries, or the source to build them from.
if [ "$mode" = prebuilt ]; then
    say "building cs-server and the load tool (release) for $arch"
    # shellcheck disable=SC2086 # $target_args is empty or two words
    cargo build --locked --release -q $target_args -p cs-server
    # shellcheck disable=SC2086
    cargo build --locked --release -q $target_args -p cs-bot --example load
    mkdir -p "$bundle/bin"
    cp "$target_dir/${target_sub}release/cs-server" "$bundle/bin/cs-server"
    cp "$target_dir/${target_sub}release/examples/load" "$bundle/bin/load"
else
    say "adding the source of commit $commit"
    mkdir -p "$bundle/src"
    git archive --format=tar HEAD | tar -x -C "$bundle/src"
fi

cp "$root/tools/soak/run-soak.sh" "$bundle/run-soak.sh"
cp "$root/tools/soak/sample.sh" "$root/tools/soak/analyse.py" "$bundle/soak/"
cp "$root/tools/soak/README.txt" "$bundle/README.txt"
chmod 755 "$bundle/run-soak.sh" "$bundle/soak/sample.sh"
{
    echo "name=$name"
    echo "arch=$arch"
    echo "mode=$mode"
    echo "commit=$commit"
    echo "made=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
} > "$bundle/BUNDLE-INFO"

tar -C "$out" -czf "$out/$name.tar.gz" "$name"
(cd "$out" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
say "bundle: $out/$name.tar.gz ($mode, commit $commit)"
say "sha256: $(cut -d' ' -f1 "$out/$name.tar.gz.sha256")"
