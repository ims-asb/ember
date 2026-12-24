#!/usr/bin/env bash
# Puts a backup in place of the Ember database (run as root in your container).
#   bash /opt/ember/deploy/nest/restore.sh           # lists the backups
#   bash /opt/ember/deploy/nest/restore.sh FILE      # restores that one
#   ... FILE --exact   # the same, keeping nothing that happened since the backup
# The server is off for a few seconds. If anything fails, the database stays as
# it was and the server starts again. Details: docs/hosting.md.
set -euo pipefail
DB=/var/lib/ember/ember.db
FOLDER=/var/lib/ember/backups
if [ $# -lt 1 ]; then
  echo "usage: restore.sh FILE [--exact]. Backups, newest first:"
  ls -lht "$FOLDER"
  exit 2
fi
FILE="$1"
[ -f "$FILE" ] || FILE="$FOLDER/$1"
[ -f "$FILE" ] || { echo "no backup at $1" >&2; exit 1; }

# No backup may start half-way through, and the server must be off.
systemctl stop ember-backup.timer ember-backup.service ember.service
trap 'systemctl start ember.service ember-backup.timer' EXIT
runuser -u ember -- env EMBER_DB="$DB" /usr/local/bin/ember-server restore "$FILE" ${2:+"$2"}
trap - EXIT
systemctl start ember.service ember-backup.timer
for _ in $(seq 30); do
  if [ "$(curl -s -m 10 localhost:8787/healthz || true)" = ok ]; then echo "healthz: ok"; exit 0; fi
  sleep 1
done
echo "The server did not answer. Look at: journalctl -u ember -n 50" >&2
exit 1
