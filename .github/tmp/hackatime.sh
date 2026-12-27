say() { printf '\n===== %s\n' "$*"; }
repo=$PWD; ember=$repo/target/debug/ember; server=$repo/target/debug/ember-server
sudo apt-get update -qq && sudo apt-get install -qq -y libpq-dev libyaml-dev libvips >/dev/null
cd ../hackatime
say "set up Hackatime"
bundle config set path "$RUNNER_TEMP/gems"; bundle install -j4 --quiet || exit 1
bin/rails db:schema:load db:seed > $RUNNER_TEMP/seed.log 2>&1 || { tail -40 $RUNNER_TEMP/seed.log; exit 1; }
bin/rails runner 'u=User.find_by(slack_uid: "TEST123456"); Heartbeat.unscoped.where(user_id: u.id).delete_all; u.update!(timezone: "UTC", trust_level: "blue")'
bin/rails server -b localhost -p 3000 > $RUNNER_TEMP/rails.log 2>&1 &
ht=http://localhost:3000
for i in $(seq 60); do curl -sf $ht/api/v1/users/TEST123456/trust_factor && break; sleep 2; done; echo
curl -s -o /dev/null -w 'trust_factor %{http_code}\n' $ht/api/v1/users/TEST123456/trust_factor || exit 1

say "heartbeats through Hackatime's own upload API"
cat > $RUNNER_TEMP/beats.py <<'PY'
import json, sys, time, urllib.request
def send(rows):
    for i in range(0, len(rows), 25):
        req = urllib.request.Request("http://localhost:3000/api/hackatime/v1/users/current/heartbeats.bulk",
            data=json.dumps(rows[i:i+25]).encode(),
            headers={"Authorization": "Bearer dev-api-key-12345", "Content-Type": "application/json",
                     "User-Agent": "wakatime/v1.1 (linux) go1.22 vscode/1.99 vscode-wakatime/25.0"})
        urllib.request.urlopen(req).read()
def beat(t, project, category="coding", kind="file"):
    return {"entity": f"/home/t/{project}/a.rs" if kind == "file" else "https://docs.rs", "type": kind,
            "category": category, "project": project, "language": "Rust", "time": t}
def run(start, minutes, project, **kw):
    return [beat(start + s, project, **kw) for s in range(0, minutes * 60 + 1, 60)]
if sys.argv[1] == "past":
    day = int(time.time()) // 86400 * 86400 - 86400
    h = lambda n: day + n * 3600
    send(run(h(2), 30, "hand") + run(h(3), 20, "robot", category="ai coding")
         + run(h(4), 10, "mixed") + run(h(4) + 660, 10, "mixed", category="ai coding")
         + run(h(5), 10, "web", category="browsing", kind="domain")
         + run(h(6), 10, "two-a") + run(h(6) + 30, 10, "two-b")
         + run(h(7), 10, "a, b") + run(h(8), 10, "kairos - x"))
    old = day - 40 * 86400
    send(run(old + 3600, 15, "old-project"))
elif sys.argv[1] == "live":
    name, secs = sys.argv[2], int(sys.argv[3])
    end = time.time() + secs
    while time.time() < end:
        send([beat(time.time(), name)]); time.sleep(20)
PY
python3 $RUNNER_TEMP/beats.py past

say "Ember server against it"
export T=$RUNNER_TEMP/e; mkdir -p $T/home/proj; export HOME=$T/home EMBER_DIR=$T/home/.ember
EMBER_DB=$T/s.db EMBER_ADDR=127.0.0.1:8787 EMBER_OPEN_SIGNUP=1 EMBER_HACKATIME=$ht $server > $T/srv.log 2>&1 &
sleep 2; s=http://127.0.0.1:8787
tok=$(curl -s -X POST $s/api/signup -H 'content-type: application/json' -d '{"username":"tess"}' | jq -r .token)
$ember login --server $s --token $tok
sql() { sqlite3 -cmd '.timeout 5000' $T/s.db "$@"; }
sql "update users set slack_id='TEST123456'"
cd $T/home/proj && git init -q .
$ember setup claude-code --write
again() { sql "update hackatime_links set next_at=0"; sleep ${1:-35}; }
show() {
  say "state: $1"
  sql "select status, partial, oldest is not null from hackatime_links"
  sql -header "select project, datetime(start_ts,'unixepoch') s, datetime(end_ts,'unixepoch') e, end_ts-start_ts secs from hackatime_spans order by start_ts"
  sql "select 'total', coalesce(sum(end_ts-start_ts),0) from hackatime_spans"
}
$ember auto on hackatime --yes
sleep 60; show "first read (want hand 1800, mixed about 600, two-a+two-b about 630, old-project after the walk back; no robot, web, 'a, b' or kairos)"
sleep 100; show "after walking back"

say "an Ember session and Hackatime at the same moment"
hook() { echo "{\"hook_event_name\":\"$1\",\"session_id\":\"s1\",\"cwd\":\"$PWD\",\"prompt\":\"hi\"}" | $ember hook claude-code; }
hook UserPromptSubmit
python3 $RUNNER_TEMP/beats.py live proj 200 &
live=$!; sleep 95; hook Stop; sleep 20; hook UserPromptSubmit; sleep 60; hook Stop; wait $live
$ember sync; $ember report --days 1; echo
say "paused"; $ember pause; sleep 5; python3 $RUNNER_TEMP/beats.py live secret 130; $ember resume
python3 $RUNNER_TEMP/beats.py live after 130
sleep 30; again 60; show "live: proj should be only what Ember did not count, secret nothing, after about 2 min"
say "ember_side"; sql -header "select * from hackatime_pauses"
say "what people see"
$ember auto
curl -s $s/api/u/tess | head -c 3000; echo
curl -s $s/api/v1/users/tess/stats\?hackatime=true | head -c 2000; echo
curl -s $s/u/tess | sed 's/<style.*<\/style>//; s/<[^>]*>/ /g' | tr -s ' \n' | grep -i -B3 -A6 hackatime | head -60

say "hackatime states"
h() { (cd $repo/../hackatime && env -u HOME HOME=/home/runner bin/rails runner "User.find_by(slack_uid: 'TEST123456').update!($1)"); }
h 'allow_public_stats_lookup: false'; again; show private; $ember auto | head -2
h 'allow_public_stats_lookup: true'; again 60; show "public again"
h 'trust_level: "yellow"'; again; show "yellow (should still count)"
h 'trust_level: "red"'; again; show banned; $ember auto | head -2
h 'trust_level: "blue"'; sql "update users set slack_id='UNOBODY999'"; again; show "no such Slack id"; $ember auto | head -2
sql "update users set slack_id='TEST123456'"; again 60; show back
say "off"; $ember auto off hackatime --yes; sleep 3; sql "select count(*) from hackatime_links"; sql "select count(*) from hackatime_spans"

say "wakatime relay with the real wakatime-cli"
curl -fsSL -o $T/w.zip https://github.com/wakatime/wakatime-cli/releases/latest/download/wakatime-cli-linux-amd64.zip && unzip -q -o $T/w.zip -d $T/w
w=$(ls $T/w/wakatime-cli*)
printf '[settings]\napi_url = %s/api/hackatime/v1\napi_key = dev-api-key-12345\n' $ht > $HOME/.wakatime.cfg
count() { (cd $repo/../hackatime && HOME=/home/runner bin/rails runner 'puts Heartbeat.where(project: "proj-relay").count'); }
mkdir -p $T/home/proj-relay; cd $T/home/proj-relay; git init -q .; echo 'fn main(){}' > a.rs
$ember wakatime on --yes; echo "[exit $?]"
grep -v api_key $HOME/.wakatime.cfg
$w --version
$w --entity $PWD/a.rs --write --plugin "vscode/1.99 vscode-wakatime/25.0"; echo "[cli exit $?]"
sleep 20; $ember wakatime status; echo "in Hackatime: $(count)"; sql "select name from sqlite_master where name like '%heartbeat%'"
for t in $(sql "select name from sqlite_master where type='table' and name like '%heartbeat%'"); do echo "$t $(sql "select count(*) from $t")"; done
tail -5 $HOME/.wakatime/wakatime.log
$ember wakatime off; cat $HOME/.wakatime.cfg | sed 's/dev-api-key-12345/KEY/'
say "server log"; grep -iv "^$" $T/srv.log | tail -20
say "rails errors"; grep -E "Completed (4|5)[0-9][0-9]|Error" $RUNNER_TEMP/rails.log | sort | uniq -c | head -30
pkill -f ember-server; pkill -f puma
true
