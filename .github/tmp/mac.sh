arch=$1
here="$PWD/.github/tmp"
cd "$RUNNER_TEMP"
exec 2>&1
say() { printf '\n===== %s\n' "$*"; }
n=0
shot() { n=$((n+1)); screencapture -x f.png && sips -Z 1100 -s format jpeg -s formatOptions 45 f.png --out s.jpg >/dev/null && echo "PICTURE $n-$1 $(base64 -i s.jpg)"; }
ui() { say "ui $1"; perl -e 'alarm 40; exec @ARGV' osascript "$here/ui.applescript" "$1" 2>&1; sleep 3; }
sw_vers; uname -m
mkdir -p ~/.claude ~/.codex ~/.cursor proj && git -C proj init -q

say "one-liner install"
curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.sh | SHELL=/bin/zsh sh
say "new zsh terminal finds it"; zsh -ic 'command -v ember; ember --version' 
e="$HOME/.local/bin/ember"
( cd proj
  for c in "setup all" "setup all --write" "setup git --write" "doctor" "status" "report" "pause" "status" "resume" "update --check" "auto" "verify"; do say "ember $c"; $e $c </dev/null 2>&1; echo "[exit $?]"; done )

say "uninstall"; curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/scripts/uninstall.sh | sh 2>&1; echo "[exit $?]"
ls ~/.local/bin; grep -c ember ~/.claude/settings.json ~/.cursor/hooks.json; cat ~/.zshrc
ps aux | grep -i '[e]mber '
rm -rf ~/.ember ~/.claude/settings.json* ~/.cursor/hooks.json*

say "app download"
base=https://github.com/ims-asb/ember/releases/download/v0.1.4
f=ember-app-macos-$arch.dmg
curl -fsSLO $base/$f; curl -fsSLO $base/SHA256SUMS; grep " [ *]*$f\$" SHA256SUMS | shasum -a 256 -c
hdiutil attach $f -nobrowse -mountpoint "$PWD/dmg"; ls -la dmg
cp -R dmg/Ember.app /Applications/; hdiutil detach "$PWD/dmg"
app=/Applications/Ember.app; bin=$app/Contents/MacOS/ember-app
xattr -r -w com.apple.quarantine "0083;$(printf %x "$(date +%s)");Safari;$(uuidgen)" $app
say "gatekeeper"; spctl -a -vv $app 2>&1; codesign -dv $app 2>&1; lipo -archs $bin
plutil -p $app/Contents/Info.plist
open $app 2>&1 & sleep 10; shot quarantined-open; pgrep -fl ember
pkill -x open; pkill -9 -f ember-app; killall CoreServicesUIAgent 2>/dev/null; sleep 3
xattr -dr com.apple.quarantine $app
say "open anyway"
open $app 2>&1 & sleep 15; pgrep -fl ember; shot first-open
ui dump
ui "start counting"; shot after-start; ui dump
say "hooks"; cat ~/.claude/settings.json; cat ~/.cursor/hooks.json
ui "back"; ui dump; shot main
hook() { echo "{\"hook_event_name\":\"$1\",\"session_id\":\"s1\",\"cwd\":\"$PWD/proj\",\"prompt\":\"hi\"}" | $bin hook claude-code; echo "[hook exit $?]"; }
hook UserPromptSubmit; sleep 45; hook Stop; hook UserPromptSubmit; sleep 6; shot after-prompts; ui dump
ui "pause"; ui dump; shot paused
ui "resume"
ui "timelapse"; ui dump; shot timelapse
ui "start recording"; sleep 25; shot recording; ui dump
ui "stop"; sleep 8; ui dump; shot after-stop
find ~/.ember -maxdepth 3 | head -40
ui "back"
ui "setup"; ui dump; shot setup
ui "why did this count?"; 
say doctor; (cd proj && $bin doctor 2>&1); (cd proj && $bin report 2>&1); $bin verify 2>&1
say "login item"; ls ~/Library/LaunchAgents; cat ~/Library/LaunchAgents/*ember* 2>/dev/null
say "crash reports"; ls ~/Library/Logs/DiagnosticReports | grep -i ember
true
