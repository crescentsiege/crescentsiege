#!/usr/bin/env bash
set -euo pipefail
umask 077

usage() {
    cat <<'HELP'
Usage:
  tools/playtest.sh --crescent <assets-checkout> [--repack] [--trace-anim]
  tools/playtest.sh --package-store <release-dir-or-store> [--trace-anim]
  tools/playtest.sh --print-store-copy <release-dir-or-store>
  tools/playtest.sh --stop
  tools/playtest.sh --help

Start a fresh loopback realm and keep it running in this terminal. Use Ctrl-C
or --stop from another terminal with the same XDG_STATE_HOME to shut it down.
Use --repack to rebuild the Crescent package even when it is already cached.
Use --trace-anim to add the client's own-animation trace (cs_client::own_animation=debug,
developer mode only) to the printed direct client command.
HELP
}

die() {
    printf 'playtest: %s\n' "$*" >&2
    exit 1
}

print_copy() {
    local release store name destination
    # Resolve the spelling without needing access to the release's directories.
    release=$(realpath -ms -- "$1")
    if [[ ${release##*/} == store ]]; then
        store=$release
        release=${release%/*}
    else
        store=$release/store
    fi
    name=${release##*/}
    [[ $name =~ ^[a-zA-Z0-9][a-zA-Z0-9._-]*$ ]] || die "invalid release directory name"
    destination=/srv/cs/releases/$name
    printf '%s\n' 'sudo install -d -m 755 /srv/cs/releases' \
        'sudo chmod o+x /srv/cs  # traverse only; other folders keep their permissions'
    printf 'sudo install -d -m 755 %q\n' "$destination"
    printf 'sudo cp -aT -- %q %q\n' "$store" "$destination/store"
    printf 'sudo chmod -R a+rX %q\n' "$destination/store"
    printf '# Then run: tools/playtest.sh --package-store %q\n' "$destination/store"
}

stop() {
    python3 - "$state/ready" <<'PY'
import os
import select
import signal
import sys
from pathlib import Path

try:
    ready = Path(os.readlink(sys.argv[1]))
    pid = int(ready.read_text())
    with os.fdopen(os.pidfd_open(pid), "rb") as process:
        args = Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")
        # Only signal the server serving this run, even if a stale PID was reused.
        if args[-3:-1] != [b"--ready-file", os.fsencode(ready)]:
            sys.exit("playtest: the saved PID does not belong to this realm")
        signal.pidfd_send_signal(process.fileno(), signal.SIGTERM)
        poll = select.poll()
        poll.register(process, select.POLLIN)
        if not poll.poll(130_000):
            sys.exit("playtest: timed out waiting for the server to stop")
except (FileNotFoundError, ProcessLookupError):
    print("No running playtest realm.")
else:
    print("Playtest realm stopped.")
PY
}

# --trace-anim may follow the other arguments of --crescent and --package-store.
trace_anim=false
if [[ $# -ge 3 && ${!#} == --trace-anim ]]; then
    trace_anim=true
    set -- "${@:1:$#-1}"
fi
mode=${1:-}
repack=false
case $mode in
    -h|--help) [[ $# == 1 ]] || die "unexpected argument"; usage; exit 0 ;;
    --print-store-copy)
        [[ $# == 2 ]] || die "expected a release directory"
        print_copy "$2"
        exit 0
        ;;
    --stop) [[ $# == 1 ]] || die "unexpected argument" ;;
    --crescent)
        if [[ $# == 3 && $3 == --repack ]]; then
            repack=true
        else
            [[ $# == 2 ]] || die "expected an assets checkout and optional --repack"
        fi
        ;;
    --package-store) [[ $# == 2 ]] || die "expected a directory" ;;
    *) usage >&2; exit 2 ;;
esac

command -v python3 >/dev/null || die "Python 3.11 or newer is required"
state=$(realpath -m -- "${XDG_STATE_HOME:-$HOME/.local/state}/crescent-playtest")
if [[ $mode == --stop ]]; then
    stop
    exit
fi

command -v openssl >/dev/null || die "OpenSSL is required"
command -v flock >/dev/null || die "flock is required"
input=$(realpath -m -- "$2")
engine=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
launcher=false

if [[ $mode == --crescent ]]; then
    [[ -r $input/package/package.toml ]] || die "expected a readable assets checkout with package/package.toml"
    if [[ $(uname -m) == x86_64 ]]; then
        command -v strip >/dev/null || die "strip is required to package the local launcher build"
        launcher=true
    fi
else
    store=$input
    if [[ ! -r $store/channels/live.release ]]; then
        store=$input/store
    fi
    [[ -r $store/channels/live.release ]] ||
        die "cannot read channels/live.release; use --print-store-copy to prepare access"
    command -v zstd >/dev/null || die "zstd is required to read the composed release"
fi

mkdir -p -- "$state"
exec 9<"$state"
flock -n 9 || die "another playtest is running or starting in $state"
run=$(mktemp -d -- "$state/run.XXXXXXXX")
server_pid=
http_pid=
cache_tmp=

fingerprint_crescent() {
    python3 - "$input" "$engine" <<'PY'
import hashlib
import os
import shlex
import stat
import subprocess
import sys
import tomllib
from pathlib import Path

checkout, engine = map(Path, sys.argv[1:])
package = checkout / "package"
digest = hashlib.sha256()

def git(root, *args):
    return subprocess.check_output(["git", "--no-optional-locks", "-C", root, *args])

def fail(error):
    raise error

def file_state(root, path, check_lfs=False):
    digest.update(os.fsencode(path.relative_to(root)) + b"\0")
    try:
        info = path.lstat()
    except FileNotFoundError:
        digest.update(b"missing\0")
        return
    if stat.S_ISLNK(info.st_mode):
        digest.update(b"link\0" + os.fsencode(os.readlink(path)) + b"\0")
    elif stat.S_ISREG(info.st_mode):
        with path.open("rb") as source:
            if check_lfs and info.st_size < 1024:
                if source.readline(128).rstrip() == b"version https://git-lfs.github.com/spec/v1":
                    command = f"cd {shlex.quote(str(checkout))} && git lfs install --local && git lfs pull"
                    sys.exit(f"playtest: Git LFS pointer at {path.relative_to(checkout)}\nRun: {command}")
                source.seek(0)
            digest.update(b"file\0" + hashlib.file_digest(source, "sha256").digest())
    else:
        digest.update(b"other\0")

def tree(root, folder, check_lfs=False):
    file_state(root, folder)
    if not folder.is_dir():
        return
    for directory, folders, names in os.walk(folder, onerror=fail):
        folders.sort()
        for name in folders:
            path = Path(directory) / name
            if path.is_symlink():
                file_state(root, path)
        for name in sorted(names):
            file_state(root, Path(directory) / name, check_lfs)

digest.update(git(checkout, "rev-parse", "HEAD"))
digest.update(git(engine, "rev-parse", "HEAD"))
# Hash the package as seen by the packer, including smudged LFS files and files
# Git ignores. This avoids invoking the LFS clean filter on a read-only checkout.
tree(checkout, package, check_lfs=True)
tree(checkout, checkout / "src/events")
file_state(checkout, checkout / "src/tables/npc_menus.toml")
digest.update(b"\0engine\0")
dirty = git(engine, "status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all",
            "--", "crates/", "Cargo.toml", "Cargo.lock", ".cargo/")
for record in sorted(filter(None, dirty.split(b"\0"))):
    file_state(engine, engine / os.fsdecode(record[3:]))
file_state(engine, engine / "tools/playtest.sh")
# The pack registry reads overrides from CS_PACK_*.
for name in sorted(name for name in os.environ if name.startswith("CS_PACK_")):
    digest.update(os.fsencode(name) + b"=" + os.fsencode(os.environ[name]) + b"\0")
with (package / "package.toml").open("rb") as source:
    descriptor = tomllib.load(source)
print(digest.hexdigest(), f"{descriptor['name']}@{descriptor['version']}")
PY
}

prepare_crescent() {
    python3 - "$input" "$run/package" <<'PY'
import re
import shutil
import sys
import tomllib
from pathlib import Path

checkout = Path(sys.argv[1])
package = checkout / "package"
staged = Path(sys.argv[2])

# The M6 assets ship zone references to some M10 events that exist only as
# authoring drafts. Fill those references with empty sets for this playtest.
# Leave packaged events and all other content for normal cs-pack validation.
drafts = set()
for zone in (package / "zones").rglob("*.cszsrv"):
    if zone.is_symlink():
        continue
    with zone.open("rb") as source:
        event = tomllib.load(source).get("events")
    if (isinstance(event, str) and re.fullmatch(r"events/[a-z0-9_-]+\.csevt", event)
            and not (package / event).exists() and (checkout / "src" / event).is_file()):
        drafts.add(event)

combat = package / "tables/npc_combat.toml"
menus = package / "tables/npc_menus"
combat_without_menus = None
if (combat.is_file() and not combat.is_symlink() and not combat.parent.is_symlink()
        and (checkout / "src/tables/npc_menus.toml").is_file()
        and not any(menus.with_suffix(suffix).exists() for suffix in (".toml", ".csv", ".cstbl"))):
    source = combat.read_text()
    data = tomllib.loads(source)
    rows = data.get("row", [])
    if any("menu" in row for row in rows):
        for row in rows:
            row.pop("menu", None)
        combat_without_menus = re.sub(r"(?m)^[ \t]*menu[ \t]*=[^\n]*\n?", "", source)
        if tomllib.loads(combat_without_menus) != data:
            sys.exit("playtest: could not isolate the unpublished npc_menus references")

if drafts or combat_without_menus is not None:
    shutil.copytree(package, staged, symlinks=True)
    staged.chmod(0o700)
if drafts:
    events = staged / "events"
    if events.is_symlink():
        sys.exit("playtest: package/events must be a directory")
    events.mkdir(exist_ok=True)
    events.chmod(0o700)
    for event in sorted(drafts):
        with (staged / event).open("x") as output:
            output.write("format = 1\nevent = []\n")
        print(f"playtest: using an empty set for unpublished {event}", file=sys.stderr)
if combat_without_menus is not None:
    target = staged / combat.relative_to(package)
    target.chmod(0o600)
    target.write_text(combat_without_menus)
    print("playtest: omitting references to the unpublished npc_menus table", file=sys.stderr)
PY
}

cleanup() {
    if [[ -n $server_pid ]]; then
        kill -TERM "$server_pid" 2>/dev/null || true
        wait "$server_pid" || true
    fi
    if [[ -n $http_pid ]]; then
        kill -TERM "$http_pid" 2>/dev/null || true
        wait "$http_pid" 2>/dev/null || true
    fi
    if [[ -n $cache_tmp ]]; then
        rm -rf -- "$cache_tmp"
    fi
    rm -f -- "$state/ready"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

if [[ $mode == --crescent ]]; then
    fingerprint=$(fingerprint_crescent)
    read -r cache_key package <<< "$fingerprint"
fi

build() {
    # Cargo reports the real output path, including a target dir supplied by a
    # caller or wrapper. Reading it here also works with a configured target.
    cargo build --release --message-format=json-render-diagnostics "$@" |
        python3 -c '
import json
import sys
from pathlib import Path

output = None
for line in sys.stdin:
    event = json.loads(line)
    if event["reason"] == "compiler-artifact" and event["executable"]:
        output = Path(event["executable"]).parent
if output is None:
    sys.exit("playtest: Cargo reported no executable")
print(output)
'
}

start_step() {
    step=$1
    step_started=$SECONDS
    printf 'playtest: %s...\n' "$step" >&2
}

finish_step() {
    printf 'playtest: %s completed in %ss\n' "$step" "$((SECONDS - step_started))" >&2
}

cd -- "$engine"
printf 'Building release binaries. Run directory %s\n' "$run"
start_step "building client"
if $launcher; then
    bin=$(build -p cs-client -p cs-launcher -p cs-pack)
    mkdir -p -- "$run/build-package/bin" "$run/launcher"
    touch -- "$run/launcher/portable.toml"
    cp -- "$bin/cs-launcher" "$run/launcher/cs-launcher"
    strip --strip-debug -o "$run/build-package/bin/cs-client" "$bin/cs-client"
    # The client also reports its profile API. The launcher accepts only the
    # two PKG-062 fields in a build package's formats.json.
    "$bin/cs-client" --formats | python3 -c '
import json
import sys

formats = json.load(sys.stdin)
json.dump({key: formats[key] for key in ("format", "kinds")}, sys.stdout)
' > "$run/build-package/formats.json"
fi

set -- -p cs-client -p cs-launcher --features cs-client/dev
if [[ $mode == --crescent ]]; then
    set -- "$@" -p cs-pack
fi
bin=$(build "$@")
finish_step
start_step "building server"
server_bin=$(build -p cs-server)
finish_step
cd -- "$run"
public_key=
build_key=
content_url=http://127.0.0.1

openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -noenc -days 7 \
    -subj /CN=127.0.0.1 -addext subjectAltName=IP:127.0.0.1 \
    -keyout server.key -out server.crt > tls.log 2>&1 || die "OpenSSL failed; see $run/tls.log"
pin=$(openssl x509 -in server.crt -pubkey -noout | openssl pkey -pubin -outform DER |
    openssl dgst -sha256 -binary | openssl base64 -A)

write_realm() {
    local port=$1
    cat <<TOML
id = "$realm"
name = "Crescent Siege Playtest"
content_url = "$content_url"
content_keys = [$public_key]
channel = "live"
tls_pins = ["$pin"]
TOML
    if [[ -n $build_key ]]; then
        printf 'build_url = "http://127.0.0.1:%s/builds"\nbuild_keys = [%s]\n' "$http_port" "$build_key"
    fi
    printf '\n[login]\nhost = "127.0.0.1"\nport = %s\n' "$port"
}

attach_package() {
    ln -sfnT -- "$1/blobs" "$store/blobs" &&
        ln -sfnT -- "$1/packages" "$store/packages"
}

compose_crescent() {
    attach_package "$1" || return
    "$pack" release --out "$store" --realm "$realm" --channel live \
        --number "$number" --created "$created" --package "$package" || return
    "$pack" sign "$store/channels/live.release" --key content-signing.pem || return
    "$pack" verify "$store" --realm-file "$realm.csrealm"
}

prune_packs() {
    python3 - "$cache" "$cache_key" <<'PY'
import re
import shutil
import sys
from pathlib import Path

cache, current = Path(sys.argv[1]), sys.argv[2]
entries = []
for path in cache.iterdir():
    if path.is_symlink() or not path.is_dir():
        continue
    if re.fullmatch(r"[0-9a-f]{64}", path.name):
        entries.append(path)
    elif re.fullmatch(r"[0-9a-f]{64}\.tmp\.[0-9]+", path.name):
        shutil.rmtree(path)
entries.sort(key=lambda path: (path.name == current, path.stat().st_mtime_ns), reverse=True)
for entry in entries[3:]:
    shutil.rmtree(entry)
PY
}

start_step "packing"
if [[ $mode == --crescent ]]; then
    store=$run/store
    realm=playtest
    number=1
    created=$(date -u +%Y-%m-%dT%H:%M:%SZ)
    pack=$bin/cs-pack
    public_key=$("$pack" keygen --out content-signing.pem | tail -n 1)
    write_realm 1 > "$realm.csrealm"

    cache=$state/cache
    entry=$cache/$cache_key
    mkdir -p -- "$cache" "$store"
    if ! $repack && [[ -d $entry && ! -L $entry ]] && compose_crescent "$entry" > cache-verify.log 2>&1; then
        [[ $(fingerprint_crescent) == "$fingerprint" ]] || die "pack inputs changed during startup; run again"
        printf 'Reused Crescent pack %s.\n' "$cache_key"
    else
        if $repack; then
            printf 'Repacking Crescent pack %s (--repack).\n' "$cache_key"
        elif [[ -e $entry || -L $entry ]]; then
            printf 'Cached Crescent pack %s failed verification. Rebuilding (see %s/cache-verify.log).\n' \
                "$cache_key" "$run"
            rm -rf -- "$entry"
        else
            printf 'Building Crescent pack %s (cache miss).\n' "$cache_key"
        fi
        cache_tmp=$entry.tmp.$$
        rm -rf -- "$cache_tmp"
        mkdir -- "$cache_tmp"
        prepare_crescent
        package_dir=$input/package
        [[ ! -d $run/package ]] || package_dir=$run/package
        "$pack" build "$package_dir" --out "$cache_tmp" --set pack.compression_level=3
        compose_crescent "$cache_tmp"
        [[ $(fingerprint_crescent) == "$fingerprint" ]] || die "pack inputs changed during the build; run again"
        rm -rf -- "$entry"
        mv -T -- "$cache_tmp" "$entry"
        cache_tmp=
        attach_package "$entry"
        printf 'Rebuilt Crescent pack %s.\n' "$cache_key"
    fi
    touch -- "$entry"
    prune_packs
else
    # A composed release already has a realm and release number. Keep both
    # and mount the store in place. The server validates the manifest at start.
    identity=$(zstd -qdc -- "$store/channels/live.release" | python3 -c '
import json
import re
import sys

data = json.load(sys.stdin)
realm, channel, number = data["realm"], data["channel"], data["release"]
if channel != "live" or not re.fullmatch(r"[a-z0-9-]{3,40}", realm) or not 0 < number < 2**64:
    sys.exit("playtest: invalid live release identity")
print(realm, number)
')
    read -r realm number <<< "$identity"
    printf 'Using the composed release in place.\n'
fi

if $launcher; then
    version=$(python3 -c 'import sys,tomllib; print(tomllib.load(sys.stdin.buffer)["workspace"]["package"]["version"])' \
        < "$engine/Cargo.toml")
    cat > build-package/package.toml <<TOML
name = "client.linux-x86-64"
version = "$version"
[kinds]
raw = ["**"]
[roles]
client = ["**"]
TOML
    "$pack" build build-package --out http/builds --set pack.compression_level=3
    "$pack" release --out http/builds --realm builds --channel live --number 1 \
        --created "$created" --client-minimum "$version" --client-recommended "$version" \
        --package "client.linux-x86-64@$version"
    build_key=$("$pack" keygen --out build-signing.pem | tail -n 1)
    "$pack" sign http/builds/channels/live.release --key build-signing.pem
fi
finish_step

if $launcher; then
    # Publish only client-visible files. In particular, the static host's root
    # cannot reach the TLS keys, SQLite database or server-only content.
    python3 - "$store" <<'PY'
import sys
from pathlib import Path

store = Path(sys.argv[1])
public = Path("http/content")
private = set((store / "server-only.txt").read_text().splitlines())
(public / "channels").mkdir(parents=True)
for name in ("live.release", "live.release.sig"):
    (public / "channels" / name).symlink_to(store / "channels" / name)
for blob in (store / "blobs").glob("*/*"):
    if blob.name not in private:
        link = public / "blobs" / blob.parent.name / blob.name
        link.parent.mkdir(parents=True, exist_ok=True)
        link.symlink_to(blob)
PY
    python3 - 9<&- > http.log 2>&1 <<'PY' &
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

handler = partial(SimpleHTTPRequestHandler, directory="http")
with ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
    Path("http.port").write_text(f"{server.server_port}\n")
    server.serve_forever()
PY
    http_pid=$!
    for ((i = 0; i < 100; i++)); do
        [[ ! -s http.port ]] || break
        kill -0 "$http_pid" 2>/dev/null || die "content host failed; see $run/http.log"
        sleep 0.1
    done
    read -r http_port < http.port || die "content host failed; see $run/http.log"
    content_url=http://127.0.0.1:$http_port/content
fi

# Login and world share a single OS-assigned port (NET-003). A provisional
# realm file supplies only identity and signing trust to the Crescent server.
store_path=$(python3 -c 'import json,sys; print(json.dumps(sys.argv[1], ensure_ascii=False))' "$store")
if [[ $mode == --crescent ]]; then
    write_realm 1 > "$realm.csrealm"
    content=$(printf 'release_dir = %s\nrealm_file = "%s.csrealm"' "$store_path" "$realm")
else
    content=$(printf 'path = %s\nrealm = "%s"\nchannel = "live"' "$store_path" "$realm")
fi
# A package-store playtest turns LIM-013's chat rate limit and duplicate window off (Q-1402), so fast or
# repeated short lines are delivered, as that content's chat expects.
limits=""
if [[ $mode == --package-store ]]; then
    limits=$'[limits]\nchat_rate = 0\nchat_duplicate_window = "0s"'
fi
cat > server.toml <<TOML
[login]
address = "127.0.0.1"
port = 0
open_registration = false
[accounts]
# ACC-005A: logging in with a new name creates that account (loopback listeners only).
auto_register = true
[world]
id = 1
name = "Playtest"
address = "127.0.0.1"
port = 0
[tls]
cert = "server.crt"
key_file = "server.key"
[content]
$content
[storage]
path = "realm.sqlite"
[server]
shutdown_countdown = "0s"
[log]
level = "info"
# Q-1560: paused swings and their reach numbers while auto-attack waits.
filter = "cs_server::zone::npc::combat=debug"
console = true
$limits
TOML

start_step "starting the server"
server=$server_bin/cs-server
# The server's CS_* settings can override the config file. Use the local
# configuration for all invocations, including the ones that open SQLite.
admin() {
    env -i "$server" "$@" --config server.toml
}
admin migrate > admin.log 2>&1 || die "migration failed; see $run/admin.log"
player_password=$(openssl rand -hex 12)
gm_password=$(openssl rand -hex 12)
printf '%s\n' "$player_password" | admin account create Playtester >> admin.log 2>&1 ||
    die "account creation failed; see $run/admin.log"
printf '%s\n' "$gm_password" | admin account create PlaytestGM >> admin.log 2>&1 ||
    die "account creation failed; see $run/admin.log"
admin account set-gm PlaytestGM 2 >> admin.log 2>&1 || die "GM setup failed; see $run/admin.log"

env -i "$server" run --config server.toml --ready-file "$run/ready" 9<&- > server.log 2>&1 &
server_pid=$!
port=
deadline=$((SECONDS + 180))
while ((SECONDS < deadline)); do
    kill -0 "$server_pid" 2>/dev/null || die "server failed; see $run/server.log"
    if [[ -s ready ]]; then
        port=$(sed -n 's/.*cs-server ready .*login_address=Some(127\.0\.0\.1:\([0-9][0-9]*\)).*/\1/p' server.log)
        [[ -z $port ]] || break
    fi
    sleep 0.1
done
[[ -n $port ]] || die "server readiness timed out; see $run/server.log"
finish_step

mkdir -p -- "client/settings/$realm" "client/cache/$realm/releases"
touch -- client/portable.toml
write_realm "$port" > "client/settings/$realm/realm.csrealm"
ln -s -- "$store/blobs" "client/cache/$realm/blobs"
release="client/cache/$realm/releases/live-$number.release"
ln -s -- "$store/channels/live.release" "$release"
if [[ -r $store/channels/live.release.sig ]]; then
    ln -s -- "$store/channels/live.release.sig" "$release.sig"
fi
printf 'live %s\n' "$number" > "client/cache/$realm/current"
ln -sfn -- "$run/ready" "$state/ready"

printf '\nRealm %s at 127.0.0.1:%s (login and world), PID %s\n' "$realm" "$port" "$server_pid"
printf 'Server log %s\n' "$run/server.log"
printf 'Playtester password %s\nPlaytestGM (GM level 2) password %s\n' "$player_password" "$gm_password"
printf 'Or log in with any new account name and password: the playtest server creates it (ACC-005A).\n'
printf 'New accounts: names are 3 to 20 letters, digits or _; passwords are at least 8 characters.\n'
if $trace_anim; then
    printf '\nDirect client command (own-animation trace on):\n  %q --dev --realm %q --portable %q --set %q\n' \
        "$bin/cs-client" "$realm" "$run/client" "log.filter=cs_client::own_animation=debug"
else
    printf '\nDirect client command:\n  %q --dev --realm %q --portable %q\n' "$bin/cs-client" "$realm" "$run/client"
fi
if $launcher; then
    cp -- "client/settings/$realm/realm.csrealm" "http/content/$realm.csrealm"
    printf '\nLauncher command (accept the local realm, then choose Play):\n  %q %q\n' \
        "$run/launcher/cs-launcher" "$run/http/content/$realm.csrealm"
elif [[ $mode == --package-store ]]; then
    printf '\nLauncher unavailable for a store supplied as-is. Use the direct client.\n'
else
    printf '\nLauncher build packaging is available on Linux x86-64. Use the direct client.\n'
fi
printf '\nStop with Ctrl-C or run %q --stop from another terminal.\n' "$engine/tools/playtest.sh"
wait "$server_pid"
server_pid=
