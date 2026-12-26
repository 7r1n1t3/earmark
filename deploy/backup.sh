#!/bin/sh
# Encrypted database dumps on the Storage Box. Runs in the `backup` container.
#   backup.sh now          dump, encrypt, upload, keep the newest 14
#   backup.sh schedule     do that every night at BACKUP_TIME (UTC)
#   backup.sh list         the dumps on the box, oldest first
#   backup.sh fetch NAME   write one, still encrypted, to stdout
# The box only ever sees encrypted data, and this machine cannot decrypt it.
set -eu
set -o pipefail

KEEP=14
DIR=${BACKUP_DIR:-backups}
KEY=${SSH_KEY_FILE:-/etc/music/storage_key}
NAMES='music-[0-9]\{8\}T[0-9]\{6\}Z\.dump\.age'

# Runs the sftp commands on stdin. A failing one aborts, unless it starts with -.
box() {
  sftp -q -b - -P "${BOX_PORT:-23}" -i "$KEY" \
    -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes \
    -o UserKnownHostsFile=/etc/ssh/ssh_known_hosts \
    -o ConnectTimeout=30 -o ServerAliveInterval=30 \
    "${BOX_USER:?}@${BOX_HOST:?}"
}

# The finished dumps, oldest first. Their names sort by date.
list() {
  listing=$(echo "ls -1 $DIR" | box)
  printf '%s\n' "$listing" | grep -v '^sftp>' | grep -o "$NAMES\$" | sort || true
}

now() {
  : "${BACKUP_AGE_RECIPIENT:?}"
  name=music-$(date -u +%Y%m%dT%H%M%SZ).dump.age
  tmp=$(mktemp)
  trap 'rm -f "$tmp"' EXIT
  pg_dump --format=custom | age -r "$BACKUP_AGE_RECIPIENT" >"$tmp"
  # Under its final name only once it is complete.
  box >/dev/null <<BATCH
-mkdir $DIR
-rm $DIR/*.part
put $tmp $DIR/$name.part
rename $DIR/$name.part $DIR/$name
BATCH
  echo "stored $DIR/$name ($(wc -c <"$tmp") bytes)"
  dumps=$(list)
  printf '%s\n' "$dumps" | sort -r | tail -n +$((KEEP + 1)) | while read -r old; do
    echo "rm $DIR/$old" | box >/dev/null
    echo "removed $DIR/$old"
  done
}

fetch() {
  [ "$(printf '%s' "$1" | grep -o "$NAMES")" = "$1" ] ||
    { echo "not a backup name: $1" >&2; exit 2; }
  tmp=$(mktemp)
  trap 'rm -f "$tmp"' EXIT
  echo "get $DIR/$1 $tmp" | box >&2
  cat "$tmp"
}

schedule() {
  at=${BACKUP_TIME:-03:30}
  [ "$(printf '%s' "$at" | grep -o '\([01][0-9]\|2[0-3]\):[0-5][0-9]')" = "$at" ] ||
    { echo "BACKUP_TIME must be HH:MM, not $at" >&2; exit 2; }
  hour=${at%:*} minute=${at#*:}
  while :; do
    wait=$(((${hour#0} * 3600 + ${minute#0} * 60 - $(date -u +%s) % 86400 + 86400) % 86400))
    [ "$wait" -gt 0 ] || wait=86400
    echo "next backup in $wait seconds, at $at UTC"
    sleep "$wait"
    # A process of its own, so that one bad night does not end the schedule.
    "$0" now || echo "BACKUP FAILED" >&2
  done
}

case "${1:-}" in
  now) now ;;
  schedule) schedule ;;
  list) list ;;
  fetch) fetch "${2:?usage: backup.sh fetch NAME}" ;;
  *)
    echo "usage: backup.sh now|schedule|list|fetch NAME" >&2
    exit 2
    ;;
esac
