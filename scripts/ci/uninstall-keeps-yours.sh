#!/usr/bin/env bash
# Uninstalling must take out what Ember added and nothing else. Someone can have
# a plugin or a hook file of their own under the same name as Ember's.
#
#   scripts/ci/uninstall-keeps-yours.sh path/to/ember
#
# On Windows this runs uninstall.ps1, in Windows PowerShell; elsewhere uninstall.sh.
set -euo pipefail

ember="$(realpath "$1")"
here="$(cd "$(dirname "$0")/.." && pwd)"
top="$(mktemp -d)"
trap 'rm -rf "$top"' EXIT
unset XDG_CONFIG_HOME COPILOT_HOME EMBER_DIR
fail=0
check() { if "${@:2}"; then echo "ok   $1"; else echo "FAIL $1"; fail=1; fi; }
absent() { [ ! -e "$1" ]; }

plugins=(.config/opencode/plugins/ember.js .config/kilo/plugins/ember.js .config/amp/plugins/ember.js)
copilot=.copilot/hooks/ember.json

uninstall() {
  case "$(uname -s)" in
    MINGW* | MSYS* | CYGWIN*)
      USERPROFILE="$(cygpath -w "$HOME")" EMBER_INSTALL_DIR="$(cygpath -w "$HOME/bin")" \
        powershell -NoProfile -ExecutionPolicy Bypass -File "$(cygpath -w "$here/uninstall.ps1")"
      ;;
    *) EMBER_INSTALL_DIR="$HOME/bin" sh "$here/uninstall.sh" ;;
  esac
}

new_home() {
  export HOME="$top/$1"
  mkdir -p "$HOME/bin" "$HOME/.copilot/hooks"
  for f in "${plugins[@]}"; do mkdir -p "$HOME/$(dirname "$f")"; done
  cp "$ember" "$HOME/bin/$(basename "$ember")"
}

echo "== files of your own"
new_home yours
for f in "${plugins[@]}"; do echo "// my own plugin" >"$HOME/$f"; done
echo '{"version":1,"hooks":{"Stop":[{"type":"command","command":"say done"}]}}' >"$HOME/$copilot"
"$HOME/bin/$(basename "$ember")" setup copilot --write
uninstall
for f in "${plugins[@]}"; do check "$f is kept" grep -qsF "// my own plugin" "$HOME/$f"; done
check "your hook in $copilot is kept" grep -qsF "say done" "$HOME/$copilot"
check "Ember's hook in $copilot is gone" bash -c '! grep -qsF "hook copilot" "$1"' _ "$HOME/$copilot"

echo "== Ember's files, and the program is already gone"
new_home embers
for t in opencode kilo amp; do "$HOME/bin/$(basename "$ember")" setup "$t" --write; done
rm "$HOME/bin/$(basename "$ember")"
uninstall
for f in "${plugins[@]}"; do check "$f is gone" absent "$HOME/$f"; done

exit $fail
