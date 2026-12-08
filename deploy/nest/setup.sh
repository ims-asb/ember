#!/usr/bin/env bash
# One-shot Ember server install for Hack Club Nest (run as root in your container).
#   curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/deploy/nest/setup.sh | bash -s -- PUBLIC_URL
#   e.g. ... bash -s -- https://myname.hackclub.app
# Safe to run again: it updates the code and restarts, and keeps /etc/ember/ember.env.
# Steps and background: docs/hosting.md.
set -euo pipefail
URL="${1:?usage: setup.sh https://YOUR-PUBLIC-ADDRESS}"

apt-get update -qq
apt-get install -y -qq build-essential git curl ca-certificates sqlite3 >/dev/null
[ -x "$HOME/.cargo/bin/cargo" ] || curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y >/dev/null
. "$HOME/.cargo/env"

SRC=/opt/ember
if [ -d "$SRC/.git" ]; then git -C "$SRC" pull -q --ff-only; else git clone -q https://github.com/ims-asb/ember "$SRC"; fi
cd "$SRC"
CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}" cargo build --release --locked -p ember-server

id ember >/dev/null 2>&1 || useradd --system --home-dir /var/lib/ember --shell /usr/sbin/nologin ember
install -d -o ember -g ember -m 750 /var/lib/ember /var/lib/ember/backups
install -m 755 target/release/ember-server /usr/local/bin/ember-server

install -d -m 755 /etc/ember
if [ ! -f /etc/ember/ember.env ]; then
  install -m 600 deploy/nest/ember.env.example /etc/ember/ember.env
  sed -i "s#^EMBER_PUBLIC_URL=.*#EMBER_PUBLIC_URL=$URL#" /etc/ember/ember.env
fi
cp deploy/nest/ember.service deploy/nest/ember-backup.service deploy/nest/ember-backup.timer /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now ember-backup.timer ember.service
systemctl restart ember.service
sleep 2
echo "healthz: $(curl -s localhost:8787/healthz)"
echo "Next: set EMBER_HC_CLIENT_ID / EMBER_HC_CLIENT_SECRET in /etc/ember/ember.env, then: systemctl restart ember"
