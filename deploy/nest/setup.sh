#!/usr/bin/env bash
# One-shot Ember server install for Hack Club Nest (run as root in your container).
#   curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/deploy/nest/setup.sh | bash -s -- PUBLIC_URL
#   e.g. ... bash -s -- https://myname.hackclub.app
# Safe to run again: it updates the code and restarts, and keeps /etc/ember/ember.env.
# On an update it first backs up the database and keeps the server it replaces.
# Steps and background: docs/hosting.md.
set -euo pipefail
URL="${1:?usage: setup.sh https://YOUR-PUBLIC-ADDRESS}"

apt-get update -qq
apt-get install -y -qq build-essential git curl ca-certificates sqlite3 >/dev/null
[ -x "$HOME/.cargo/bin/cargo" ] || curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y >/dev/null
. "$HOME/.cargo/env"

SRC=/opt/ember
[ -d "$SRC/.git" ] || git clone -q https://github.com/ims-asb/ember "$SRC"
cd "$SRC"
# EMBER_REF is the commit auto-update.sh asks for. By hand, it is the newest main.
if [ -n "${EMBER_REF:-}" ]; then git fetch -q origin; git checkout -q --detach "$EMBER_REF"
else git checkout -q main; git pull -q --ff-only; fi
CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}" cargo build --profile server --locked -p ember-server

id ember >/dev/null 2>&1 || useradd --system --home-dir /var/lib/ember --shell /usr/sbin/nologin ember
install -d -o ember -g ember -m 750 /var/lib/ember /var/lib/ember/backups

# Before anything changes: a copy of the database, and the server we are replacing.
# Made with SQLite itself because an older ember-server has no `backup` command.
DB=/var/lib/ember/ember.db
if [ -f "$DB" ]; then
  SAVED="/var/lib/ember/backups/ember-predeploy-$(date -u +%Y%m%d-%H%M%S).db"
  runuser -u ember -- sh -c 'umask 077; exec sqlite3 "$1" ".timeout 10000" ".backup $2"' sh "$DB" "$SAVED" </dev/null
  [ "$(runuser -u ember -- sqlite3 "$SAVED" 'PRAGMA integrity_check' </dev/null)" = ok ] ||
    { echo "The backup failed its check, so nothing was changed: $SAVED" >&2; exit 1; }
  echo "backup: $SAVED"
fi
BIN=/usr/local/bin/ember-server
# Not when the build is the same, so running this twice keeps the older one.
if [ -x "$BIN" ] && ! cmp -s target/server/ember-server "$BIN"; then cp -p "$BIN" "$BIN.previous"; fi
install -m 755 target/server/ember-server "$BIN"

install -d -m 755 /etc/ember
if [ ! -f /etc/ember/ember.env ]; then
  install -m 600 deploy/nest/ember.env.example /etc/ember/ember.env
  sed -i "s#^EMBER_PUBLIC_URL=.*#EMBER_PUBLIC_URL=$URL#" /etc/ember/ember.env
fi
echo "EMBER_COMMIT=$(git rev-parse HEAD)" >/etc/ember/commit.env
cp deploy/nest/ember.service deploy/nest/ember-backup.service deploy/nest/ember-backup.timer \
  deploy/nest/ember-update.service deploy/nest/ember-update.timer /etc/systemd/system/
install -m 755 deploy/nest/auto-update.sh /usr/local/bin/ember-update
systemctl daemon-reload
systemctl enable --now ember-backup.timer ember.service
systemctl restart ember.service
systemctl restart ember-backup.timer
health=""
for _ in $(seq 30); do
  health="$(curl -s localhost:8787/healthz || true)"
  [ "$health" = ok ] && break
  sleep 1
done
if [ "$health" != ok ]; then
  echo "The server did not answer. Look at: journalctl -u ember -n 50" >&2
  [ ! -x "$BIN.previous" ] || echo "Go back: install -m 755 $BIN.previous $BIN && systemctl restart ember" >&2
  exit 1
fi
echo "healthz: ok"
if [ "${EMBER_AUTO_UPDATE:-}" = 1 ]; then systemctl enable -q --now ember-update.timer; echo "updates: on"; fi
# Make one backup the way the timer does, so a broken one shows up now.
if systemctl start ember-backup.service; then echo "backups: ok, every 6 hours"
else echo "The backup failed. Look at: journalctl -u ember-backup -n 20" >&2; fi
echo "running: $(git -C "$SRC" log -1 --format='%h %s')"
grep -q '^EMBER_TRUSTED_PROXY=.' /etc/ember/ember.env ||
  echo "IMPORTANT: EMBER_TRUSTED_PROXY is empty, so everyone shares one rate limit and a busy day gets 'Too many requests'. Set it: docs/hosting.md, step 9."
grep -q '^EMBER_HC_CLIENT_ID=.' /etc/ember/ember.env ||
  echo "Next: set EMBER_HC_CLIENT_ID / EMBER_HC_CLIENT_SECRET in /etc/ember/ember.env, then: systemctl restart ember"
