#!/bin/sh
# shellcheck shell=sh
#
# Scheduled backup of a Crescent Siege realm database (OPS-031), for a systemd timer or cron.
#
# Usage: backup-rotate.sh <backup-dir>
#
# 1. `cs-server backup` writes a consistent copy of the running (or stopped) realm to
#    <backup-dir>/realm-<UTC timestamp>.sqlite.
# 2. `sqlite3 <copy> 'PRAGMA integrity_check;'` must print exactly `ok`. If it doesn't, the copy
#    is renamed to <copy>.damaged, nothing is rotated, and the script exits 3.
# 3. The first good copy of each ISO week is also kept as <backup-dir>/weekly-<YYYY>-W<WW>.sqlite
#    (a hard link, or a copy where links are not possible).
# 4. The newest KEEP_DAILY realm-*.sqlite and the newest KEEP_WEEKLY weekly-*.sqlite are kept;
#    older ones are deleted.
#
# Environment (all optional):
#   CS_BACKUP_COMMAND  command that runs cs-server (default: cs-server). For the container:
#                      "docker exec cs-server cs-server". Split on spaces: no quoting inside.
#   CS_BACKUP_CONFIG   the server's configuration, as cs-server sees it
#                      (default: /etc/cs-server/server.toml)
#   CS_BACKUP_TARGET   <backup-dir> as cs-server sees it, when that differs (a container
#                      volume mounted elsewhere); default: <backup-dir>
#   KEEP_DAILY         copies kept, newest first (default: 7)
#   KEEP_WEEKLY        weekly copies kept, newest first (default: 4)
#   SQLITE3            the sqlite3 program (default: sqlite3)
# (Not CS_SERVER_*: cs-server reads those as configuration overrides.)
#
# Exit status: 0 done; 1 bad usage or setup; 2 cs-server backup failed (nothing written);
# 3 the copy failed its integrity check (left aside as <copy>.damaged).

set -eu
umask 077

fail() {
    status=$1
    shift
    printf 'backup-rotate: %s\n' "$*" >&2
    exit "$status"
}

[ "$#" -eq 1 ] || fail 1 "usage: backup-rotate.sh <backup-dir>"
dir=$1
server_dir=${CS_BACKUP_TARGET:-$dir}
config=${CS_BACKUP_CONFIG:-/etc/cs-server/server.toml}
keep_daily=${KEEP_DAILY:-7}
keep_weekly=${KEEP_WEEKLY:-4}
sqlite3=${SQLITE3:-sqlite3}

case $keep_daily in '' | *[!0-9]*) fail 1 "KEEP_DAILY must be a whole number: $keep_daily" ;; esac
case $keep_weekly in '' | *[!0-9]*) fail 1 "KEEP_WEEKLY must be a whole number: $keep_weekly" ;; esac
[ "$keep_daily" -ge 1 ] || fail 1 "KEEP_DAILY must be at least 1"
[ -d "$dir" ] || fail 1 "no backup directory: $dir"
command -v "$sqlite3" >/dev/null 2>&1 || fail 1 "sqlite3 not found (install it, or set SQLITE3)"

stamp=$(date -u +%Y%m%dT%H%M%SZ)
week=$(date -u +%G-W%V)
name=realm-$stamp.sqlite
copy=$dir/$name

# 1. The backup. CS_BACKUP_COMMAND is split into words on purpose.
# shellcheck disable=SC2086
if ! ${CS_BACKUP_COMMAND:-cs-server} backup --config "$config" "$server_dir/$name"; then
    fail 2 "cs-server backup failed; no copy was made"
fi
[ -f "$copy" ] || fail 2 "cs-server reported a backup, but $copy does not exist (check CS_BACKUP_TARGET)"

# 2. The check. Its output is `ok` and nothing else for a sound copy.
result=$("$sqlite3" "$copy" 'PRAGMA integrity_check;' 2>&1) || true
if [ "$result" != "ok" ]; then
    mv -f "$copy" "$copy.damaged"
    rm -f "$copy-wal" "$copy-shm"
    printf '%s\n' "$result" | head -n 5 >&2
    fail 3 "$copy failed PRAGMA integrity_check; left aside as $copy.damaged, nothing rotated"
fi
echo "backed up and checked $copy"

# 3. The week's first good copy.
weekly=$dir/weekly-$week.sqlite
if [ ! -e "$weekly" ]; then
    ln "$copy" "$weekly" 2>/dev/null || cp "$copy" "$weekly"
    echo "kept $weekly"
fi

# 4. Rotation, by name: the timestamps sort oldest first.
prune() {
    prefix=$1
    keep=$2
    total=0
    for file in "$dir/$prefix"-*.sqlite; do
        if [ -f "$file" ]; then total=$((total + 1)); fi
    done
    excess=$((total - keep))
    for file in "$dir/$prefix"-*.sqlite; do
        if [ "$excess" -le 0 ]; then break; fi
        if [ -f "$file" ]; then
            rm -f "$file"
            echo "removed $file"
            excess=$((excess - 1))
        fi
    done
}
prune realm "$keep_daily"
prune weekly "$keep_weekly"
