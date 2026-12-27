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

say "app download"
base=https://github.com/ims-asb/ember/releases/download/v0.1.4
f=ember-app-macos-$arch.dmg
curl -fsSLO $base/$f; curl -fsSLO $base/SHA256SUMS; grep " [ *]*$f\$" SHA256SUMS | shasum -a 256 -c
hdiutil attach $f -nobrowse -mountpoint "$PWD/dmg"; ls -la dmg
cp -R dmg/Ember.app /Applications/; hdiutil detach "$PWD/dmg"
app=/Applications/Ember.app; bin=$app/Contents/MacOS/ember-app
xattr -dr com.apple.quarantine $app
hook() { echo "{\"hook_event_name\":\"$1\",\"session_id\":\"s1\",\"cwd\":\"$PWD/proj\",\"prompt\":\"hi\"}" | $bin hook claude-code; }
brew install -q cliclick >/dev/null 2>&1
width=$(osascript -e 'tell application "Finder" to get item 3 of (get bounds of window of desktop)'); echo "screen $width"
# x and y as measured on a 1100 wide picture
tap() { say "tap $1 $2 ($3)"; cliclick "c:$(($1 * width / 1100)),$(($2 * width / 1100))"; sleep ${4:-4}; }
open $app; sleep 12; shot first-open
while read -r x y name; do
  case "$x" in
    hooks) say hooks; hook UserPromptSubmit; sleep 45; hook Stop; hook UserPromptSubmit; sleep 8; shot after-prompts ;;
    wait) sleep $y; shot "$name" ;;
    *) tap $x $y "$name"; shot "$name" ;;
  esac
done < "$here/taps"
say settings; cat ~/.claude/settings.json ~/.cursor/hooks.json
say login; ls ~/Library/LaunchAgents; cat ~/Library/LaunchAgents/*[Ee]mber* 2>/dev/null; pgrep -fl ember
say doctor; (cd proj && $bin doctor 2>&1); (cd proj && $bin report 2>&1); $bin verify 2>&1; $bin status; $bin auto
find ~/.ember -maxdepth 4 | head -60; du -sh ~/.ember/kindle ~/.ember/lapse 2>/dev/null
true
