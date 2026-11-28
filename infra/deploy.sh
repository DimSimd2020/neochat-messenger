#!/usr/bin/env bash
# Builds the server for linux/amd64 and installs it on the host reachable as
# `ssh neochat`. Idempotent: re-running upgrades the binary and restarts the unit.
# First run also installs PostgreSQL, creates the neochat user/database and the
# nginx site on port 8443 (the existing nginx sites are not modified).
set -euo pipefail
cd "$(dirname "$0")/.."
HOST="${NEOCHAT_HOST:-neochat}"
OUT="$(mktemp -d)"
STAGE=""
cleanup() {
  rm -rf "$OUT"
  if [ -n "$STAGE" ]; then
    ssh "$HOST" "rm -rf -- $(printf '%q' "$STAGE")" >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT

(cd server && CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -trimpath -ldflags="-s -w" -o "$OUT/neochat" ./cmd/neochat)
STAGE="$(ssh "$HOST" 'umask 077 && d=$(mktemp -d) && chmod 700 "$d" && printf "%s" "$d"')"
case "$STAGE" in
  /*) ;;
  *) echo "unexpected remote temp dir: $STAGE" >&2; exit 1 ;;
esac
scp -q "$OUT/neochat" infra/neochat.service infra/nginx-neochat.conf infra/neochat-backup.service infra/neochat-backup.timer infra/postgresql-neochat.conf infra/turnserver.conf "$HOST:$STAGE/"

ssh "$HOST" "sudo bash -s -- $(printf '%q' "$STAGE")" <<'REMOTE'
set -euo pipefail
STAGE=$1
turn_tmp=""
trap 'rm -rf "$STAGE" "${turn_tmp:-}"' EXIT

if ! command -v psql >/dev/null; then
  apt-get update -q >/dev/null; DEBIAN_FRONTEND=noninteractive apt-get install -y -q postgresql >/dev/null
fi
PGCONF=$(ls -d /etc/postgresql/*/main | head -1)
if [ ! -f "$PGCONF/conf.d/neochat.conf" ] || ! cmp -s "$STAGE/postgresql-neochat.conf" "$PGCONF/conf.d/neochat.conf"; then
  install -m 644 "$STAGE/postgresql-neochat.conf" "$PGCONF/conf.d/neochat.conf"
  systemctl restart postgresql
fi
id neochat >/dev/null 2>&1 || useradd --system --home-dir /var/lib/neochat --shell /usr/sbin/nologin neochat
sudo -u postgres psql -tAc "SELECT 1 FROM pg_roles WHERE rolname='neochat'" | grep -q 1 || sudo -u postgres createuser neochat
sudo -u postgres psql -tAc "SELECT 1 FROM pg_database WHERE datname='neochat'" | grep -q 1 || sudo -u postgres createdb -O neochat neochat
# TURN relay for calls. The shared secret is generated here once and stays on the host.
command -v turnserver >/dev/null || DEBIAN_FRONTEND=noninteractive apt-get install -y -q coturn >/dev/null
install -d -m 755 /etc/neochat
if [ ! -s /etc/neochat/turn.env ]; then
  TURN_HOST=$(sed -n 's/^realm=//p' "$STAGE/turnserver.conf")
  (umask 077; printf 'NEOCHAT_TURN_SECRET=%s\nNEOCHAT_TURN_URIS="turn:%s:3478?transport=udp turn:%s:3478?transport=tcp"\n' \
    "$(head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n')" "$TURN_HOST" "$TURN_HOST" > /etc/neochat/turn.env)
fi
turn_tmp=$(mktemp)
chmod 600 "$turn_tmp"
{ cat "$STAGE/turnserver.conf"; sed -n 's/^NEOCHAT_TURN_SECRET=/static-auth-secret=/p' /etc/neochat/turn.env; } > "$turn_tmp"
install -m 640 -o root -g turnserver "$turn_tmp" /etc/turnserver.conf
rm -f "$turn_tmp"
turn_tmp=""
systemctl enable -q coturn
systemctl restart coturn
for rule in 3478/udp 3478/tcp 49160:49200/udp; do ufw status | grep -q "^$rule " || ufw allow "$rule" >/dev/null; done
install -d -m 755 /opt/neochat
has_prev=0
if [ -f /opt/neochat/neochat ]; then
  cp -a /opt/neochat/neochat /opt/neochat/neochat.prev
  has_prev=1
fi
install -m 755 "$STAGE/neochat" /opt/neochat/neochat.new
mv -f /opt/neochat/neochat.new /opt/neochat/neochat
install -m 644 "$STAGE/neochat.service" /etc/systemd/system/neochat.service
install -m 644 "$STAGE/neochat-backup.service" "$STAGE/neochat-backup.timer" /etc/systemd/system/
install -d -m 700 -o postgres -g postgres /var/backups/neochat
install -m 644 "$STAGE/nginx-neochat.conf" /etc/nginx/sites-available/neochat
ln -sf /etc/nginx/sites-available/neochat /etc/nginx/sites-enabled/neochat
nginx -t -q || { rm -f /etc/nginx/sites-enabled/neochat; exit 1; }
systemctl daemon-reload
systemctl enable -q --now neochat-backup.timer
systemctl enable -q neochat
systemctl restart neochat
healthy=0
for _ in $(seq 1 30); do
  if curl -fsS http://127.0.0.1:8090/health >/dev/null 2>&1; then
    healthy=1
    break
  fi
  sleep 0.5
done
if [ "$healthy" -ne 1 ]; then
  echo "neochat health check failed, rolling back" >&2
  if [ "$has_prev" -eq 1 ]; then
    mv -f /opt/neochat/neochat.prev /opt/neochat/neochat
    systemctl restart neochat || true
  fi
  exit 1
fi
systemctl reload nginx
ufw status | grep -q '8443/tcp' || ufw allow 8443/tcp >/dev/null
systemctl is-active neochat coturn
REMOTE
