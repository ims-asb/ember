#!/bin/sh
# Remove the Stoke agent from macOS or Linux.
#
#   curl -fsSL https://raw.githubusercontent.com/ims-asb/stoke/main/scripts/uninstall.sh | sh
#   (add `-s -- --purge` after `sh` to also delete your local log in ~/.stoke)
#
# Settings (all optional):
#   STOKE_INSTALL_DIR   where `stoke` was installed (default: ~/.local/bin)
set -eu

dir="${STOKE_INSTALL_DIR:-$HOME/.local/bin}"
purge=0
[ "${1:-}" = "--purge" ] && purge=1

# Take Stoke's hooks out of your AI tools first (needs the stoke program, so it
# comes before deleting it). Your own hooks are kept, and each file is backed up.
if [ -x "$dir/stoke" ]; then
  "$dir/stoke" setup all --remove --write || echo "Could not remove the hooks automatically; see the list below."
fi

if [ -f "$dir/stoke" ]; then
  rm -f "$dir/stoke"
  echo "Removed $dir/stoke"
else
  echo "No stoke found in $dir"
fi

# Files that hold only Stoke's hooks can simply be deleted.
for f in "$HOME/.config/opencode/plugins/stoke.js" "${XDG_CONFIG_HOME:-$HOME/.config}/amp/plugins/stoke.js" "${COPILOT_HOME:-$HOME/.copilot}/hooks/stoke.json"; do
  if [ -f "$f" ]; then rm -f "$f"; echo "Removed $f"; fi
done

cat <<'LEFT'

If any hooks are left (the step above covers Claude Code, Cursor, Copilot, Gemini,
Qwen, Antigravity, opencode and Amp), open these files and delete the entries
whose command mentions stoke (a hook whose program is missing is harmless, but
your AI tool may print a warning):
  ~/.claude/settings.json
  ~/.cursor/hooks.json
  ~/.gemini/settings.json
  ~/.qwen/settings.json
  ~/.gemini/config/hooks.json   (Antigravity: delete the "stoke" entry)
  <your project>/.git/hooks/post-commit   (run `stoke setup git --remove --write` there before uninstalling, or delete the lines "Added by Stoke")
A copy of each file from before Stoke changed it is next to it, named *.stoke-backup.
LEFT

if [ "$purge" = 1 ]; then
  rm -rf "${STOKE_DIR:-$HOME/.stoke}"
  echo "Deleted your local Stoke log."
else
  echo "Your local log is kept in ~/.stoke. Run again with --purge to delete it."
fi
