#!/usr/bin/env bash
# Updates the server to the commit named in deploy/nest/live on main, so an update
# needs no login to the server. ember-update.timer runs this every 10 minutes.
# Turn it on once: EMBER_AUTO_UPDATE=1 bash setup.sh PUBLIC_URL. Off:
# systemctl disable --now ember-update.timer. Steps: docs/hosting.md.
#
# It only moves forward, never back. A commit that fails is not tried again, and
# if the new server doesn't answer, the one before it is put back.
set -euo pipefail

SRC="${EMBER_SRC:-/opt/ember}"
STATE="${EMBER_DEPLOY_STATE:-/var/lib/ember-deploy}"
ETC="${EMBER_ETC:-/etc/ember}"
BIN="${EMBER_BIN:-/usr/local/bin/ember-server}"

main() {
  mkdir -p "$STATE"
  exec 9>"$STATE/lock"
  flock -n 9 || return 0

  git -C "$SRC" fetch -q origin main
  target="$(git -C "$SRC" show origin/main:deploy/nest/live | grep -v '^#' | tr -d '[:space:]')"
  [[ "$target" =~ ^[0-9a-f]{40}$ ]] || { echo "deploy/nest/live is not one full commit id" >&2; return 1; }
  git -C "$SRC" merge-base --is-ancestor "$target" origin/main ||
    { echo "$target is not on main" >&2; return 1; }
  now="$(sed -n 's/^EMBER_COMMIT=//p' "$ETC/commit.env" 2>/dev/null || true)"
  [ -n "$now" ] || now="$(git -C "$SRC" rev-parse HEAD)"
  # Already there, or newer.
  ! git -C "$SRC" merge-base --is-ancestor "$target" "$now" 2>/dev/null || return 0
  [ "$(cat "$STATE/failed" 2>/dev/null || true)" != "$target" ] || return 0

  url="$(sed -n 's/^EMBER_PUBLIC_URL=//p' "$ETC/ember.env")"
  old="$(mktemp)"
  [ ! -x "$BIN" ] || cp -p "$BIN" "$old"
  setup="$(mktemp)"
  git -C "$SRC" show "$target:deploy/nest/setup.sh" >"$setup"
  echo "updating $now -> $target"
  # Marked first, so a run that is cut off is not retried every 10 minutes.
  echo "$target" >"$STATE/failed"
  if EMBER_REF="$target" bash "$setup" "$url" </dev/null; then
    rm -f "$STATE/failed"
    echo "updated to $target"
  else
    echo "The update to $target failed." >&2
    if [ -s "$old" ] && ! cmp -s "$old" "$BIN"; then
      install -m 755 "$old" "$BIN"
      echo "EMBER_COMMIT=$now" >"$ETC/commit.env"
      systemctl restart ember.service
      echo "The server from before is back." >&2
    fi
    rm -f "$old" "$setup"
    return 1
  fi
  rm -f "$old" "$setup"
}

main "$@"
exit
