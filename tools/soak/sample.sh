#!/bin/sh
# Soak sampler: every INTERVAL seconds, one row of a server process's resources in samples.tsv and
# its `cs-server status --json` in status.jsonl, until the process exits or OUT/STOP appears.
#
# usage: sample.sh PID CONFIG DB LOGDIR OUT [INTERVAL] [CS-SERVER]
#
# Linux only (it reads /proc). POSIX sh and tools; see docs/hosting.md, "Soak".
set -u
pid=$1 config=$2 db=$3 logdir=$4 out=$5 every=${6:-30} bin=${7:-cs-server}
tsv=$out/samples.tsv
status=$out/status.jsonl

size() { # bytes of a file, 0 when it is missing
    if [ -e "$1" ]; then ls -ln "$1" | awk '{ print $5 }'; else echo 0; fi
}

if [ ! -s "$tsv" ]; then
    printf 'epoch\trss_kib\thwm_kib\tthreads\tfds\tfd_sockets\tfd_files\tfd_pipes\tfd_anon\tcpu_ticks\tdb_bytes\twal_bytes\tshm_bytes\tlog_bytes\tlog_files\tload1\n' > "$tsv"
fi
while kill -0 "$pid" 2>/dev/null && [ ! -e "$out/STOP" ]; do
    now=$(date +%s)
    mem=$(awk '/^VmRSS:/ { r = $2 } /^VmHWM:/ { h = $2 } /^Threads:/ { t = $2 } END { print r + 0, h + 0, t + 0 }' "/proc/$pid/status" 2>/dev/null) || break
    # shellcheck disable=SC2086 # split the three numbers
    set -- $mem
    rss=$1 hwm=$2 threads=$3
    sockets=0 files=0 pipes=0 anon=0 total=0
    for fd in "/proc/$pid/fd/"*; do
        target=$(readlink "$fd" 2>/dev/null) || continue
        total=$((total + 1))
        case $target in
            socket:*) sockets=$((sockets + 1)) ;;
            pipe:*) pipes=$((pipes + 1)) ;;
            anon_inode:*) anon=$((anon + 1)) ;;
            *) files=$((files + 1)) ;;
        esac
    done
    # utime + stime, the 14th and 15th fields; the command name in field 2 may hold spaces.
    cpu=$(sed 's/.*) //' "/proc/$pid/stat" 2>/dev/null | awk '{ print $12 + $13 }')
    logs=$(find "$logdir" -type f -exec ls -ln {} + 2>/dev/null | awk '{ s += $5; n += 1 } END { print s + 0, n + 0 }')
    # shellcheck disable=SC2086
    set -- $logs
    log_bytes=$1 log_files=$2
    load1=$(cut -d' ' -f1 /proc/loadavg)
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
        "$now" "$rss" "$hwm" "$threads" "$total" "$sockets" "$files" "$pipes" "$anon" "${cpu:-0}" \
        "$(size "$db")" "$(size "$db-wal")" "$(size "$db-shm")" "$log_bytes" "$log_files" "$load1" >> "$tsv"
    line=$(nice -n 19 "$bin" status --config "$config" --json 2>&1 | tr -d '\n')
    case $line in
        '{'*) ;;
        *) line=\"$(printf '%s' "$line" | sed 's/\\/\\\\/g; s/"/\\"/g' | tr -d '\t')\" ;;
    esac
    printf '{"epoch":%s,"status":%s}\n' "$now" "$line" >> "$status"
    # Sleep to the next interval in steps of a second, so a STOP is seen at once.
    until [ $(($(date +%s) - now)) -ge "$every" ] || [ -e "$out/STOP" ] || ! kill -0 "$pid" 2>/dev/null; do
        sleep 1
    done
done
echo "sampler stopped at $(date +%s)" >> "$out/sampler.log"
