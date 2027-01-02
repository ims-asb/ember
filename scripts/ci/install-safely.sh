#!/usr/bin/env bash
# Two ways install.sh must not go wrong, on Linux:
#   1. a disk that is too full for the new version: the ember you have keeps working
#   2. fish with its settings somewhere else: the PATH line goes where fish reads it
#
#   scripts/ci/install-safely.sh   (EMBER_DOWNLOAD_BASE serves the release files)
set -euo pipefail

here="$(cd "$(dirname "$0")/.." && pwd)"
top="$(mktemp -d)"
as_root() { if [ "$(id -u)" = 0 ]; then "$@"; else sudo -n "$@"; fi; }
trap 'as_root umount "$top/small" 2>/dev/null || true; rm -rf "$top"' EXIT
export EMBER_NO_SETUP=1 HOME="$top/home"
mkdir -p "$HOME" "$top/small"
fail=0
check() { if "${@:2}"; then echo "ok   $1"; else echo "FAIL $1"; fail=1; fi; }

echo "== the disk is too full for the new version"
EMBER_INSTALL_DIR="$top/first" sh "$here/install.sh" >/dev/null
size="$(stat -c %s "$top/first/ember")"
# Room for half of it, next to a small program that stands for the old version.
as_root mount -t tmpfs -o "size=$((size / 2)),mode=777" tmpfs "$top/small"
printf '#!/bin/sh\necho the old version\n' >"$top/small/ember"
chmod +x "$top/small/ember"
if EMBER_INSTALL_DIR="$top/small" sh "$here/install.sh" >/dev/null 2>&1; then echo "FAIL it says it installed"; fail=1; fi
check "the old version still runs" test "$("$top/small/ember" 2>&1)" = "the old version"
check "nothing else is left behind" test "$(ls -A "$top/small")" = ember

echo "== fish, with XDG_CONFIG_HOME set"
export XDG_CONFIG_HOME="$top/settings"
SHELL=/usr/bin/fish PATH=/usr/bin:/bin sh "$here/install.sh" >/dev/null
check "the PATH line is where fish reads it" grep -qs "added by Ember" "$XDG_CONFIG_HOME/fish/conf.d/ember.fish"
check "and not in ~/.config" test ! -e "$HOME/.config/fish"
if command -v fish >/dev/null; then
  check "a new fish finds ember" fish -l -c 'type -q ember'
fi

exit $fail
