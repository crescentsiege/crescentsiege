#!/bin/sh
# shellcheck shell=sh
#
# Scheduled backup of a Crescent Siege realm database (OPS-031), for a systemd timer or cron.
#
# Usage: backup-rotate.sh <backup-dir>
#
# 1. `cs-server backup` writes a consistent copy of the running (or stopped) realm to
#    <backup-dir>/realm-<UTC timestamp>.sqlite. It checks the copy with PRAGMA integrity_check
#    before it publishes it; a copy that fails is deleted, cs-server exits 4, nothing is
#    rotated, and the script exits 3.
# 2. `cs-server check-database <copy>` checks the published copy again, read-only, as it lies
#    in the backup directory, and must print exactly `ok`. If it finds problems (status 4), the
#    copy is renamed to <copy>.damaged, nothing is rotated, and the script exits 3.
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
# (Not CS_SERVER_*: cs-server reads those as configuration overrides.)
#
# The host needs no sqlite3: cs-server does both checks.
#
# Exit status: 0 done; 1 bad usage or setup; 2 cs-server backup failed (nothing written), or
# check-database could not read the copy (left aside as <copy>.unchecked); 3 the realm's
# database or the copy failed its integrity check (no copy, or the copy left aside as
# <copy>.damaged).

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

case $keep_daily in '' | *[!0-9]*) fail 1 "KEEP_DAILY must be a whole number: $keep_daily" ;; esac
case $keep_weekly in '' | *[!0-9]*) fail 1 "KEEP_WEEKLY must be a whole number: $keep_weekly" ;; esac
[ "$keep_daily" -ge 1 ] || fail 1 "KEEP_DAILY must be at least 1"
[ -d "$dir" ] || fail 1 "no backup directory: $dir"

stamp=$(date -u +%Y%m%dT%H%M%SZ)
week=$(date -u +%G-W%V)
name=realm-$stamp.sqlite
copy=$dir/$name

# CS_BACKUP_COMMAND is split into words on purpose.
cs_server() {
    # shellcheck disable=SC2086
    ${CS_BACKUP_COMMAND:-cs-server} "$@"
}

# 1. The backup, which checks its copy before publishing it.
status=0
cs_server backup --config "$config" "$server_dir/$name" || status=$?
case $status in
    0) ;;
    4) fail 3 "the copy of the realm's database failed PRAGMA integrity_check and was deleted; \
nothing rotated. Check the realm's database (cs-server check-database) and restore from backup" ;;
    *) fail 2 "cs-server backup failed; no copy was made" ;;
esac
[ -f "$copy" ] || fail 2 "cs-server reported a backup, but $copy does not exist (check CS_BACKUP_TARGET)"

# 2. The copy as it lies in the directory. The output is `ok` and nothing else for a sound copy.
status=0
result=$(cs_server check-database "$server_dir/$name" 2>&1) || status=$?
if [ "$status" -ne 0 ] || [ "$result" != "ok" ]; then
    printf '%s\n' "$result" | head -n 6 >&2
    if [ "$status" -eq 4 ]; then
        mv -f "$copy" "$copy.damaged"
        fail 3 "$copy failed PRAGMA integrity_check; left aside as $copy.damaged, nothing rotated"
    fi
    mv -f "$copy" "$copy.unchecked"
    fail 2 "cs-server check-database could not check $copy; left aside as $copy.unchecked, nothing rotated"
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
