#!/usr/bin/env bash
# Builds the production stack and drives it end to end, with a local SFTP
# server standing in for the Storage Box. Touches no real service, and on exit
# removes only what its own compose project created.
#   deploy/smoke.sh          (needs docker compose, curl, python3, ssh-keygen)
set -euo pipefail

deploy=$(cd "$(dirname "$0")" && pwd)
project=music-smoke-$$
tmp=$(mktemp -d)
http_port=${SMOKE_HTTP_PORT:-18080}
https_port=${SMOKE_HTTPS_PORT:-18443}
url=https://localhost:$https_port

# The shell wins over any env file, and no deploy/.env is read.
export DOMAIN=localhost PUBLIC_URL=$url
export HTTP_PUBLISH=127.0.0.1:$http_port HTTPS_PUBLISH=127.0.0.1:$https_port
export POSTGRES_PASSWORD=smoke-only-password
export BOX_HOST=box BOX_PORT=23 BOX_USER=box BACKUP_TIME=03:30
export BACKUP_AGE_RECIPIENT=age1unset
export CONFIG_FILE=$tmp/config.toml SSH_KEY_FILE=$tmp/storage_key KNOWN_HOSTS_FILE=$tmp/known_hosts
APP_UID=$(id -u)
export APP_UID

dc() {
  docker compose --env-file /dev/null -p "$project" \
    -f "$deploy/compose.yml" -f "$tmp/box.yml" "$@"
}
psql() { dc exec -T postgres psql -v ON_ERROR_STOP=1 -U music -tAc "$2" -d "$1"; }
step() { echo "--- smoke: $*"; }
fail() { echo "smoke: FAIL: $*" >&2; exit 1; }

cleanup() {
  status=$?
  if [ -f "$tmp/box.yml" ] && [ -f "$deploy/compose.yml" ]; then
    [ $status -eq 0 ] || dc logs --tail 40 >&2 || true
    dc down --volumes --remove-orphans --rmi local >/dev/null 2>&1 || true
  fi
  rm -rf "$tmp"
}
trap cleanup EXIT

step "keys, config and the stand-in box"
ssh-keygen -q -t ed25519 -N '' -C smoke -f "$tmp/storage_key"
mkdir "$tmp/box"
ssh-keygen -q -t ed25519 -N '' -C box -f "$tmp/box/host_key"
echo "[box]:23 $(cut -d' ' -f1,2 "$tmp/box/host_key.pub")" >"$tmp/known_hosts"
cp "$tmp/storage_key.pub" "$tmp/box/authorized_keys"
cat >"$tmp/box/sshd_config" <<'CONF'
Port 23
HostKey /etc/ssh/box_key
AuthorizedKeysFile /etc/ssh/box_authorized_keys
PasswordAuthentication no
StrictModes no
Subsystem sftp internal-sftp
ForceCommand internal-sftp
CONF
cat >"$tmp/box.yml" <<CONF
services:
  box:
    build:
      context: $tmp/box
      dockerfile_inline: |
        FROM alpine:3.22
        RUN apk add --no-cache openssh-server && adduser -D box && sed -i 's/^box:!/box:*/' /etc/shadow
        COPY --chmod=600 host_key /etc/ssh/box_key
        COPY --chmod=644 authorized_keys /etc/ssh/box_authorized_keys
        COPY sshd_config /etc/ssh/sshd_config
        CMD ["/usr/sbin/sshd", "-D", "-e"]
CONF
# Settings that compose sets in the environment are left out, as in the README.
cat >"$tmp/config.toml" <<'CONF'
[email]
smtp_host = "smtp.invalid"
smtp_port = 587
tls = "starttls"
username = "smoke"
password = "smoke"
from = "Music Library <noreply@smoke.invalid>"

[auth]
invite_expiry_hours = 72
reset_expiry_minutes = 30
secret_key = "smoke-only-secret-key-not-used-anywhere-else"

[storage]
max_connections = 6
cache_max_gb = 1
max_upload_mb = 100

[catalogue]
contact = "smoke@smoke.invalid"
CONF
chmod 400 "$tmp/storage_key"

step "build"
dc build

step "the backup key pair (its private half stays outside the stack)"
dc run --rm --no-deps -T --entrypoint age-keygen backup >"$tmp/identity" 2>/dev/null
BACKUP_AGE_RECIPIENT=$(sed -n 's/^# public key: //p' "$tmp/identity")
export BACKUP_AGE_RECIPIENT
chmod 600 "$tmp/identity"

wait_healthy() {
  for _ in $(seq 60); do
    if dc exec -T caddy cat /data/caddy/pki/authorities/local/root.crt >"$tmp/ca.crt" 2>/dev/null &&
      [ "$(curl -s --cacert "$tmp/ca.crt" -o /dev/null -w '%{http_code}' "$url/api/health")" = 200 ]; then
      return
    fi
    sleep 1
  done
  fail "/api/health is not 200 over Caddy"
}

step "up"
dc up -d
wait_healthy
page=$(curl -sf --cacert "$tmp/ca.crt" "$url/")
[[ $page == */_app/* ]] || fail "the web app is not served"
[ "$(curl -s -o /dev/null -w '%{http_code}' "http://localhost:$http_port/")" = 308 ] ||
  fail "HTTP is not redirected to HTTPS"
# shellcheck disable=SC2016 # a Go template, not shell
[ -z "$(dc ps -q app | xargs docker inspect -f '{{range $p, $b := .NetworkSettings.Ports}}{{if $b}}{{$p}}{{end}}{{end}}')" ] ||
  fail "the app publishes a port"
[ "$(dc exec -T app id -u)" != 0 ] || [ "$APP_UID" = 0 ] || fail "the app runs as root"
if dc exec -T app sh -c 'command -v e2e-server'; then fail "the image ships the e2e server"; fi

step "create-admin, 2FA, upload, convert, stream"
password='correct horse battery staple'
echo "$password" | dc run --rm --no-deps -T app create-admin admin@smoke.invalid
# Through a file: into a pipe, ffmpeg cannot write a WAV's length.
dc exec -T app sh -c "ffmpeg -v error -f lavfi -i 'anoisesrc=d=100:r=44100' -ac 2 /tmp/noise.wav &&
  cat /tmp/noise.wav" </dev/null >"$tmp/noise.wav"
python3 -I "$deploy/smoke_client.py" "$url" "$tmp/ca.crt" "$tmp/noise.wav" "$password"
dc exec -T box sh -c 'ls /home/box/audio/*/original' >/dev/null || fail "no original on the box"
dc exec -T box sh -c 'ls /home/box/audio/*/mp3' >/dev/null || fail "no MP3 on the box"

step "tokens stay out of the logs"
token=SECRETTOKEN$$
probe() {
  for path in share invite reset api/share api/auth/invite api/auth/reset; do
    curl -s --cacert "$tmp/ca.crt" -o /dev/null -H "Referer: $url/invite/$token" "$url/$path/$token"
  done
  curl -s --cacert "$tmp/ca.crt" -o /dev/null -X POST "$url/api/share/$token/accept"
  curl -s --cacert "$tmp/ca.crt" -o /dev/null "$url/api/auth/google/start?invite=$token"
  curl -s --cacert "$tmp/ca.crt" -o /dev/null "$url/api/auth/google/callback?code=$token&state=$token"
}
probe
dc stop app >/dev/null
probe # now Caddy logs errors, which carry the request too
dc start app >/dev/null
sleep 2
dc logs --no-color >"$tmp/logs"
grep -q '/invite/REDACTED' "$tmp/logs" || fail "no redacted access log"
grep -q '"level":"error"' "$tmp/logs" || fail "the error path was not exercised"
if grep -F "$token" "$tmp/logs" | head -5 | grep .; then fail "a token reached the logs"; fi

step "backup"
psql music "INSERT INTO users (email, name) VALUES ('b@smoke.invalid', 'b'), ('c@smoke.invalid', 'c')" >/dev/null
# Fourteen older dumps and a broken upload: only the newest 14 dumps may stay.
dc exec -T box sh -c 'mkdir -p /home/box/backups && cd /home/box/backups &&
  for d in $(seq 10 23); do touch music-200001${d}T033000Z.dump.age; done &&
  touch music-20000101T000000Z.dump.age.part && chown -R box /home/box/backups'
dc exec -T backup backup.sh now
dc exec -T backup backup.sh list >"$tmp/list"
[ "$(wc -l <"$tmp/list")" = 14 ] || fail "expected 14 backups, got: $(cat "$tmp/list")"
if grep -q 20000110 "$tmp/list"; then fail "the oldest backup was kept"; fi
[ -z "$(dc exec -T box find /home/box/backups -name '*.part')" ] || fail "a partial upload was left"
newest=$(tail -n 1 "$tmp/list")

step "a failing dump uploads nothing"
if dc exec -T -e PGPASSWORD=wrong -e PGHOST=postgres backup backup.sh now 2>/dev/null; then
  fail "a backup with a wrong password succeeded"
fi
[ "$(dc exec -T backup backup.sh list | tail -n 1)" = "$newest" ] || fail "a broken dump was stored"

step "restore $newest over the database, with the commands of the README"
before=$(psql music 'SELECT count(*) FROM users')
psql music "INSERT INTO users (email, name) VALUES ('d@smoke.invalid', 'd')" >/dev/null
dc run --rm --no-deps -T backup fetch "$newest" >"$tmp/dump.age"
[[ $(head -n 1 "$tmp/dump.age") == age-encryption.org/* ]] || fail "the dump is not encrypted"
dc stop app backup
dc exec -T postgres dropdb -U music --force music
dc exec -T postgres createdb -U music music
dc run --rm --no-deps -T -v "$tmp/identity:/identity:ro" --entrypoint age backup -d -i /identity <"$tmp/dump.age" |
  dc exec -T postgres pg_restore -U music -d music --no-owner --single-transaction --exit-on-error
dc up -d
wait_healthy
after=$(psql music 'SELECT count(*) FROM users')
[ "$before" = 3 ] && [ "$after" = "$before" ] || fail "users: $before before, $after restored"

echo "smoke: PASS ($after users restored)"
