#!/bin/sh
# Remove the Ember agent from macOS or Linux.
#
#   curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/scripts/uninstall.sh | sh
#   (add `-s -- --purge` after `sh` to also delete your local log in ~/.ember)
#
# Settings (all optional):
#   EMBER_INSTALL_DIR   where `ember` was installed (default: ~/.local/bin)
set -eu

dir="${EMBER_INSTALL_DIR:-$HOME/.local/bin}"
purge=0
[ "${1:-}" = "--purge" ] && purge=1

# Take Ember's hooks out of your AI tools first (needs the ember program, so it
# comes before deleting it). Your own hooks are kept, and each file is backed up.
if [ -x "$dir/ember" ]; then
  "$dir/ember" setup all --remove --write || echo "Could not remove the hooks automatically; see the list below."
fi

if [ -f "$dir/ember" ]; then
  rm -f "$dir/ember"
  echo "Removed $dir/ember"
else
  echo "No ember found in $dir"
fi

# Ember's own plugin files can simply be deleted, if the step above couldn't. A
# plugin of yours that has the same name doesn't start with Ember's first line.
for f in "$HOME/.config/opencode/plugins/ember.js" "$HOME/.config/kilo/plugins/ember.js" "${XDG_CONFIG_HOME:-$HOME/.config}/amp/plugins/ember.js"; do
  if [ -f "$f" ] && head -n 1 "$f" | grep -q '^// Added by Ember'; then rm -f "$f"; echo "Removed $f"; fi
done

cat <<'LEFT'

If any hooks are left (the step above covers Claude Code, Cursor, Copilot, Gemini,
Qwen, Antigravity, opencode and Amp), open these files and delete the entries
whose command mentions ember (a hook whose program is missing is harmless, but
your AI tool may print a warning):
  ~/.claude/settings.json
  ~/.cursor/hooks.json
  ~/.copilot/hooks/ember.json   (Copilot, or $COPILOT_HOME)
  ~/.gemini/settings.json
  ~/.qwen/settings.json
  ~/.gemini/config/hooks.json   (Antigravity: delete the "ember" entry)
  ~/.factory/settings.json      (Droid)
  ~/.codeium/windsurf/hooks.json   (Windsurf)
  ~/.junie/config.json             (Junie, or $JUNIE_HOME)
  <your project>/.git/hooks/post-commit, or the core.hooksPath folder (Husky)   (run `ember setup git --remove --write` there before uninstalling, or delete the lines "Added by Ember")
Next to each file is a copy from just before Ember's last change to it, named
*.ember-backup. Taking the hooks out was that change, so the copy still has them.
LEFT

if [ "$purge" = 1 ]; then
  rm -rf "${EMBER_DIR:-$HOME/.ember}"
  echo "Deleted your local Ember log."
else
  echo "Your local log is kept in ~/.ember. Run again with --purge to delete it."
fi
