say() { printf '\n===== %s\n' "$*"; }
exec 2>&1
repo=$GITHUB_WORKSPACE; ember=$repo/target/debug/ember; server=$repo/target/debug/ember-server
T=$RUNNER_TEMP/e; s=http://127.0.0.1:8787
export EMBER_DIR=$T/home/.ember EMBER_DB=$T/s.db EMBER_PUBLIC_URL=$s
if [ "$1" = before ]; then
  mkdir -p $T/home/proj
  say "real Ships export"
  curl -sSf https://ships.hackclub.com/api/v2/exports/ships.ndjson.gz | gunzip > $T/ships.ndjson || exit 1
  wc -lc $T/ships.ndjson
  head -1 $T/ships.ndjson | jq -c 'keys, .program, .hours, .approved_at'
  url=$(jq -r 'select(.code_url != null and .program != null) | .code_url' $T/ships.ndjson | grep -m1 -i '^https://github.com/hackclub/[a-z0-9._-]*$')
  [ -n "$url" ] || url=$(jq -r 'select(.code_url != null and .program != null) | .code_url' $T/ships.ndjson | grep -m1 '^https://github.com/[^/]*/[^/]*$')
  echo "test project points at $url"; echo "$url" > $T/url
  EMBER_ADDR=127.0.0.1:8787 EMBER_OPEN_SIGNUP=1 nohup $server > $T/srv.log 2>&1 &
  sleep 2
  export HOME=$T/home
  tok=$(curl -s -X POST $s/api/signup -H 'content-type: application/json' -d '{"username":"tess"}' | jq -r .token)
  $ember login --server $s --token $tok
  cd $T/home/proj && git init -q . && git remote add origin "$url.git"
  git config user.email t@example.com; git config user.name tess
  $ember setup claude-code --write; $ember setup git --write
  hook() { echo "{\"hook_event_name\":\"$1\",\"session_id\":\"s1\",\"cwd\":\"$PWD\",\"prompt\":\"hi\"}" | $ember hook claude-code; }
  hook UserPromptSubmit
  for i in 1 2 3 4; do sleep $((20 + i * 7)); seq $i 40 >> a.txt; git add a.txt; git commit -qm "step $i"; hook Stop; sleep 9; hook UserPromptSubmit; done
  hook Stop
  $ember sync; $ember link "$url"; $ember sync
  say "receipt"; $ember receipt --submit --yes | tee $T/receipt.txt
  link=$(grep -o "$s/s/[0-9a-f]\{32\}" $T/receipt.txt | head -1); echo "link: $link"; echo "$link" > $T/link
  say "put the link in the pull request"
  body=$(gh api repos/$GITHUB_REPOSITORY/pulls/$PR --jq .body | grep -v '/s/[0-9a-f]\{32\}')
  gh api -X PATCH repos/$GITHUB_REPOSITORY/pulls/$PR -f body="$body
Test receipt for the kit: $link" --jq .number
else
  say "the action's comment"
  gh api repos/$GITHUB_REPOSITORY/issues/$PR/comments --jq '.[] | select(.body|startswith("<!-- accept-ember -->")) | .body'
  say "clean up the pull request"
  body=$(gh api repos/$GITHUB_REPOSITORY/pulls/$PR --jq .body | grep -v 'Test receipt for the kit')
  gh api -X PATCH repos/$GITHUB_REPOSITORY/pulls/$PR -f body="$body" --jq .number
  for id in $(gh api repos/$GITHUB_REPOSITORY/issues/$PR/comments --jq '.[] | select(.body|startswith("<!-- accept-ember -->")) | .id'); do gh api -X DELETE repos/$GITHUB_REPOSITORY/issues/comments/$id; done
  say "approve it in a program"
  $server programs create terra Terra
  key=$($server programs key terra | tee /dev/stderr | grep -o '[A-Za-z0-9_-]\{24,\}' | tail -1)
  api() { curl -s -H "Authorization: Bearer $key" -H 'content-type: application/json' "$@"; echo; }
  crew=$(api -X POST $s/api/programs/terra/crews -d '{"name":"A","team":"Sun"}'); echo "$crew"
  cid=$(echo "$crew" | jq -r '.id // .crew.id // .crew_id')
  api -X PUT $s/api/programs/terra/crews/$cid/members/tess -d '{"project":"proj"}'
  list=$(api $s/api/programs/terra/submissions); echo "$list" | head -c 2000; echo
  sid=$(cat $T/link | sed 's#.*/s/##')
  api -X POST $s/api/programs/terra/submissions/$sid/review -d '{"decision":"approve","approved_secs":60,"note":"ok","reviewer":"Tess","override_reason":"test"}'
  say "approved list against the real export"
  $server programs approved --db $T/ships.ndjson
  say "server log"; tail -20 $T/srv.log
  pkill -f ember-server
fi
true
