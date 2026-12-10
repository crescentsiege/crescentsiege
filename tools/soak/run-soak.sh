#!/bin/sh
# One-command soak of a scratch realm, from a bundle made by tools/soak/make-bundle.sh.
#
# Starts its own cs-server (niced) on loopback scratch ports with its own data directory inside the
# bundle, drives it with the load tool's soak bots, samples the server every INTERVAL seconds, stops
# everything and writes results/summary.md. It never touches another server, port or database.
# A bundle with src/ instead of bin/ builds the binaries first, with the host's own cargo.
#
# usage: ./run-soak.sh [--minutes N] [--bots N] [--port N] [--interval S] [--data DIR] [--jobs N]
#                      [--build-only]
#        ./run-soak.sh --stop
#
# --minutes N   measured span of the soak (default 60)
# --bots N      soak bots (default 50)
# --port N      login port on 127.0.0.1; the world listens on N+1 (default 47100)
# --interval S  seconds between samples (default 30)
# --data DIR    the scratch realm's data directory, which must lie inside the bundle (default data);
#               it is emptied at the start of every run
# --jobs N      parallel compile jobs when building from source (default 2)
# --build-only  build the binaries from src/ and stop
# --stop        stop a running soak of this bundle early (it still writes its summary)
#
# POSIX sh; Linux (reads /proc). See README.txt and docs/hosting.md, "Soak on another host".
set -u

minutes=60 bots=50 port=47100 interval=30 data= jobs=2 build_only= stop=
while [ $# -gt 0 ]; do
    case $1 in
        --minutes) minutes=${2:-}; shift ;;
        --bots) bots=${2:-}; shift ;;
        --port) port=${2:-}; shift ;;
        --interval) interval=${2:-}; shift ;;
        --data) data=${2:-}; shift ;;
        --jobs) jobs=${2:-}; shift ;;
        --build-only) build_only=1 ;;
        --stop) stop=1 ;;
        -h | --help) sed -n '2,/^set -u/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
        *) echo "run-soak: unknown option $1 (see --help)" >&2; exit 2 ;;
    esac
    shift
done
for value in "$minutes" "$bots" "$port" "$interval" "$jobs"; do
    case $value in
        '' | *[!0-9]*) echo "run-soak: '$value' is not a whole number" >&2; exit 2 ;;
    esac
done
if [ "$minutes" -lt 1 ] || [ "$bots" -lt 1 ] || [ "$interval" -lt 1 ] || [ "$jobs" -lt 1 ] \
    || [ "$port" -lt 1024 ] || [ "$port" -gt 65534 ]; then
    echo "run-soak: --minutes, --bots, --interval and --jobs must be at least 1, --port 1024..65534" >&2
    exit 2
fi
world_port=$((port + 1))

bundle=$(cd "$(dirname "$0")" && pwd -P) || exit 1
lock=$bundle/.soak.lock
say() { printf 'run-soak: %s\n' "$*"; }
fail() { printf 'run-soak: %s\n' "$*" >&2; exit 1; }
info() { sed -n "s/^$1=//p" "$bundle/BUNDLE-INFO" 2>/dev/null; }

# --stop: signal the soak that holds this bundle's lock. Only a run-soak.sh process is signalled.
if [ -n "$stop" ]; then
    pid=$(cat "$lock/pid" 2>/dev/null) || fail "no soak of this bundle is running"
    if kill -0 "$pid" 2>/dev/null && tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null | grep -q 'run-soak'; then
        kill -TERM "$pid" && say "asked the soak (process $pid) to stop; it is shutting down and writing its summary"
        exit 0
    fi
    fail "no soak of this bundle is running"
fi

# 1. The host must be the bundle's architecture.
want_arch=$(info arch)
have_arch=$(uname -m)
case $have_arch in arm64) have_arch=aarch64 ;; amd64) have_arch=x86_64 ;; esac
[ -n "$want_arch" ] || fail "BUNDLE-INFO is missing; is this a bundle made by make-bundle.sh?"
[ "$have_arch" = "$want_arch" ] || fail "this bundle is for $want_arch, but this host is $have_arch"
[ "$(uname -s)" = Linux ] || fail "Linux only (the sampler reads /proc)"

# 2. The scratch ports must be free (listening sockets of any program, IPv4 or IPv6).
listening() {
    hex=$(printf '%04X' "$1")
    cat /proc/net/tcp /proc/net/tcp6 2>/dev/null \
        | awk -v port="$hex" 'NR > 1 && $4 == "0A" { split($2, a, ":"); if (a[2] == port) found = 1 } END { exit !found }'
}
for p in "$port" "$world_port"; do
    if listening "$p"; then
        fail "port $p is already in use; is another soak running? Pick other ports with --port N (N and N+1)"
    fi
done

# 3. The data directory must lie inside the bundle, below it, and not be one of its own parts.
[ -n "$data" ] || data=$bundle/data
case $data in /*) ;; *) data=$PWD/$data ;; esac
parent=$(cd "$(dirname "$data")" 2>/dev/null && pwd -P) || fail "the data directory's parent $(dirname "$data") does not exist"
data=$parent/$(basename "$data")
[ -L "$data" ] && fail "the data directory $data is a symbolic link; use a plain directory inside the bundle"
case $data in
    "$bundle"/*) ;;
    *) fail "the data directory $data is outside the bundle ($bundle); refusing to run" ;;
esac
case ${data#"$bundle"/} in
    . | .. | bin | bin/* | src | src/* | realm | realm/* | results | results/* | build | build/* | .soak.lock*)
        fail "the data directory $data is part of the bundle itself; pick another, such as $bundle/data" ;;
esac
# A Unix socket path holds at most 107 bytes.
socket=$data/run/cs-server.sock
[ "${#socket}" -le 100 ] || fail "the path $socket is too long for a Unix socket; unpack the bundle in a shorter path"

# 4. One soak per bundle at a time.
if ! mkdir "$lock" 2>/dev/null; then
    other=$(cat "$lock/pid" 2>/dev/null)
    if [ -n "$other" ] && kill -0 "$other" 2>/dev/null; then
        fail "another soak of this bundle is running (process $other); stop it with ./run-soak.sh --stop"
    fi
    rm -rf "$lock" && mkdir "$lock" || fail "cannot take the lock $lock"
fi
echo $$ > "$lock/pid"

# Everything started from here is recorded and stopped on every exit path.
server_pid= load_pid= sampler_pid= results= stopped_early= finished= load_status=
config=$data/server.toml
server=$bundle/bin/cs-server
# A server we start must not see the caller's CS_* settings (they override its configuration), so
# children run with a minimal environment.
clean_env() {
    env -i PATH="${PATH:-/usr/bin:/bin}" HOME="${HOME:-/}" LANG=C.UTF-8 "$@"
}
# The same for a background program: called as `start ... &`, the forked shell becomes the program,
# so $! is the program's own process ID (what the sampler reads and what the cleanup signals).
start() {
    exec env -i PATH="${PATH:-/usr/bin:/bin}" HOME="${HOME:-/}" LANG=C.UTF-8 "$@"
}
alive() { [ -n "$1" ] && kill -0 "$1" 2>/dev/null; }
wait_gone() { # PID SECONDS
    n=0
    while alive "$1" && [ "$n" -lt "$2" ]; do sleep 1; n=$((n + 1)); done
    ! alive "$1"
}
stop_server() {
    alive "$server_pid" || return 0
    say "shutting the server down (process $server_pid)"
    clean_env "$server" shutdown --config "$config" --countdown 0 > /dev/null 2>&1 || kill -TERM "$server_pid" 2>/dev/null
    # The default save timeout is 120 s.
    if ! wait_gone "$server_pid" 150; then
        say "the server did not stop in 150 s; terminating it"
        kill -TERM "$server_pid" 2>/dev/null
        wait_gone "$server_pid" 30 || kill -KILL "$server_pid" 2>/dev/null
    fi
    wait "$server_pid" 2>/dev/null
}
record_final() {
    sleep 5
    clean_env "$server" status --config "$config" > "$results/final-status.txt" 2>&1
    clean_env "$server" status --config "$config" --json > "$results/final-status.json" 2>&1
}
summarise() {
    {
        echo "loadavg_after=$(cut -d' ' -f1-3 /proc/loadavg)"
        if [ -n "$stopped_early" ]; then
            echo "stopped_early=$stopped_early"
            echo "result=incomplete"
        elif [ -z "$load_status" ]; then
            echo "result=did not finish"
        elif [ "$load_status" -eq 0 ]; then
            echo "result=load tool passed"
        else
            echo "result=load tool FAILED (exit $load_status)"
        fi
    } >> "$runenv"
    cp "$config" "$results/server.toml"
    if command -v python3 > /dev/null 2>&1 && python3 "$bundle/soak/analyse.py" "$results"; then
        say "summary: $results/summary.md"
    else
        say "could not write the summary; the raw results are in $results"
    fi
    finished=1
    say "results are in $results (send summary.md back; the other files there are the raw data)"
}
cleanup() {
    trap '' INT TERM HUP
    if alive "$load_pid"; then
        kill -TERM "$load_pid" 2>/dev/null
        wait_gone "$load_pid" 10 || kill -KILL "$load_pid" 2>/dev/null
    fi
    if [ -n "$results" ] && [ -d "$results" ] && [ -z "$finished" ] && alive "$server_pid"; then
        record_final
    fi
    if alive "$sampler_pid"; then
        [ -n "$results" ] && : > "$results/STOP"
        wait_gone "$sampler_pid" 15 || kill -TERM "$sampler_pid" 2>/dev/null
    fi
    stop_server
    if [ -n "$results" ] && [ -d "$results" ] && [ -z "$finished" ]; then
        summarise
    fi
    rm -rf "$lock"
}
on_signal() {
    stopped_early=${1:-signal}
    say "stopping early ($stopped_early)"
    exit 130
}
trap cleanup EXIT
trap 'on_signal interrupted' INT
trap 'on_signal terminated' TERM
trap 'on_signal hangup' HUP

# 5. Binaries: shipped in bin/, or built here from src/ with the host's cargo.
if [ ! -x "$server" ] || [ ! -x "$bundle/bin/load" ]; then
    [ -d "$bundle/src" ] || fail "the bundle has neither bin/cs-server and bin/load nor src/ to build them from"
    missing=
    command -v cargo > /dev/null 2>&1 || missing="$missing cargo (install Rust with rustup; the pinned toolchain then installs itself)"
    command -v cc > /dev/null 2>&1 || missing="$missing cc (a C compiler, such as gcc or clang)"
    command -v c++ > /dev/null 2>&1 || missing="$missing c++ (a C++ compiler, such as g++ or clang++)"
    [ -z "$missing" ] || fail "building from source needs:$missing"
    say "building cs-server and the load tool from source (niced, $jobs jobs); this takes a while"
    mkdir -p "$bundle/build"
    niced=nice
    command -v ionice > /dev/null 2>&1 && niced="ionice -c3 nice"
    (
        cd "$bundle/src" || exit 1
        # The bundle's own target directory, whatever the caller's cargo settings say.
        unset CARGO_BUILD_TARGET CARGO_TARGET_DIR RUSTFLAGS
        # shellcheck disable=SC2086
        $niced -n 19 cargo build --locked --release -j "$jobs" --target-dir "$bundle/build/target" -p cs-server \
            && $niced -n 19 cargo build --locked --release -j "$jobs" --target-dir "$bundle/build/target" \
                -p cs-bot --example load
    ) > "$bundle/build/build.log" 2>&1 || {
        tail -n 20 "$bundle/build/build.log" >&2
        fail "the build failed; the full log is $bundle/build/build.log"
    }
    mkdir -p "$bundle/bin"
    cp "$bundle/build/target/release/cs-server" "$bundle/bin/cs-server" \
        && cp "$bundle/build/target/release/examples/load" "$bundle/bin/load" || fail "cannot copy the built binaries"
    say "built bin/cs-server and bin/load"
fi
if [ -n "$build_only" ]; then
    say "built; run ./run-soak.sh to soak"
    exit 0
fi
command -v python3 > /dev/null 2>&1 || say "python3 is missing: the run goes ahead, but results/summary.md will not be written"

# 6. A fresh scratch realm: empty data directory, and this run's configuration.
# Owner-only: the server requires it of the status socket's directory, and the database holds the
# bots' password hashes.
rm -rf "$data" && (umask 077 && mkdir -p "$data/db" "$data/logs" "$data/run") || fail "cannot create $data"
cat > "$config" << EOF
# Scratch soak realm, written by run-soak.sh. Loopback only, its own ports and data.
[login]
address = "127.0.0.1"
port = $port
open_registration = true

[world]
id = 1
name = "Soak World"
address = "127.0.0.1"
port = $world_port

[tls]
cert = "$bundle/realm/server.crt"
key_file = "$bundle/realm/server.key"

[content]
path = "$bundle/realm/store"
realm = "$(cat "$bundle/realm/realm-id")"
channel = "live"

[storage]
path = "$data/db/soak.sqlite"

[server]
status_socket = "$socket"

[log]
level = "info"
filter = "cs_server::zone::tick=debug"
console = true
dir = "$data/logs"
max_file_mib = 1
max_files = 4
EOF

stamp=$(date -u +%Y%m%dT%H%M%SZ)
[ -d "$bundle/results" ] && mv "$bundle/results" "$bundle/results-before-$stamp"
results=$bundle/results
mkdir -p "$results"
runenv=$results/run.env
cpus=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo '?')
mem=$(awk '/^MemTotal:/ { printf "%.1f GiB RAM", $2 / 1048576 }' /proc/meminfo)
model=$(awk -F': *' '/^model name/ { print $2; exit } /^CPU part/ && !p { p = $2 } END { if (p) print "CPU part " p }' /proc/cpuinfo | head -n 1)
{
    echo "bundle=$(info name) ($(info mode))"
    echo "commit=$(info commit)"
    echo "machine=$(uname -sr) $have_arch, $model"
    echo "cpus=$cpus"
    echo "mem=$mem"
    echo "bots=$bots"
    echo "minutes=$minutes"
    echo "interval=$interval"
    echo "started=$stamp"
    echo "clk_tck=$(getconf CLK_TCK 2>/dev/null || echo 100)"
    echo "loadavg_before=$(cut -d' ' -f1-3 /proc/loadavg)"
} > "$runenv"

# 7. The server, niced (and on idle I/O when ionice exists), until it says it is ready.
niced="nice -n 19"
command -v ionice > /dev/null 2>&1 && niced="ionice -c3 nice -n 19"
say "starting the scratch server on 127.0.0.1:$port and :$world_port (data in $data)"
# shellcheck disable=SC2086 # $niced is a command and its options
start $niced "$server" run --config "$config" --ready-file "$data/ready" \
    > "$results/server.out" 2>&1 < /dev/null &
server_pid=$!
n=0
until [ -e "$data/ready" ]; do
    alive "$server_pid" || { tail -n 20 "$results/server.out" >&2; fail "the server exited at start-up; see $results/server.out"; }
    [ "$n" -ge 240 ] && fail "the server was not ready after 120 s; see $results/server.out"
    sleep 0.5 2> /dev/null || sleep 1
    n=$((n + 1))
done

# 8. The sampler, then the bots.
# shellcheck disable=SC2086
start $niced sh "$bundle/soak/sample.sh" "$server_pid" "$config" "$data/db/soak.sqlite" "$data/logs" \
    "$results" "$interval" "$server" > "$results/sampler.out" 2>&1 < /dev/null &
sampler_pid=$!
# shellcheck disable=SC2046 # the realm's load arguments are words without spaces
set -- $(grep -v '^#' "$bundle/realm/load.args")
echo "load_start=$(date +%s)" >> "$runenv"
say "soaking: $bots bots for $minutes min after a 60 s idle baseline and the ramp (Ctrl-C or ./run-soak.sh --stop ends it early)"
# shellcheck disable=SC2086
start $niced "$bundle/bin/load" --addr "127.0.0.1:$port" --realm "$(cat "$bundle/realm/realm-id")" \
    --pin "$(cat "$bundle/realm/pin.txt")" --password-file "$bundle/realm/password.txt" \
    --bots "$bots" --duration "${minutes}m" "$@" \
    --server-pid "$server_pid" --server-log "$results/server.out" > "$results/load.out" 2>&1 < /dev/null &
load_pid=$!
wait "$load_pid"
load_status=$?
load_pid=
echo "load_end=$(date +%s)" >> "$runenv"
echo "load_exit=$load_status" >> "$runenv"

# 9. Final state with every bot gone, then stop everything.
record_final
: > "$results/STOP"
wait_gone "$sampler_pid" 15 || kill -TERM "$sampler_pid" 2>/dev/null
wait "$sampler_pid" 2>/dev/null
sampler_pid=
stop_server
server_pid=
summarise
exit 0
