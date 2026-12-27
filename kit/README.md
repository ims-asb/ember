# Accept Ember in your program

This kit is for the person who runs a program, such as a YSWS, and wants to take
Ember receipts in its own submission flow. Pick the part that fits how you take
submissions:

| You take submissions with | Use |
|---|---|
| Airtable | [the Airtable script](#airtable) |
| Pull requests on GitHub | [the GitHub Action](#github-pull-requests) |
| Your own site or bot | [the JavaScript or Python library](#your-own-site-or-bot) |

To see it working first, run the [sample site](#sample-site). It needs only
Node 20 or newer.

**The Airtable script has never run on the real Airtable.** It was only tested
against stand-ins, so try it on a few submissions of your own first. The GitHub
Action has run on a real pull request, but its two-workflow setup for pull requests
from forks hasn't.

Nothing here is published to npm, PyPI or the GitHub Marketplace. You use it from
this folder.

## What you get for each receipt

| Status | What it means | What to do |
|---|---|---|
| verified | No holds, and Ember checked at least some of the time. | Look at the project, then decide. |
| held | Something needs a person to look. No time counts until then. | Read the holds. [Reviewing receipts](../docs/reviewing-receipts.md) helps. |
| released | It was held, and your program released it. Only shows with a program key. | Decide as usual. |
| unverified | No holds, but none of the time is verified. | Read the notes. Often the person hadn't synced. |
| suspended | The account is suspended. | Ask whoever runs your Ember server. |

You also get four times: **verified** (the one that counts), **claimed**, the
**person's** own time, and time the **AI** worked alone, which Ember shows but
never counts.

**Compare the Ember account name with the person who submitted.** Anyone can paste
someone else's link, and the kit can't tell. If you collect Slack IDs, a program key
can look the account up with `/api/v1/users/lookup_slack_uid/<id>`.

## What you need

1. The address of your Ember server, like `https://ember.example.org`. Links to any
   other server are refused, and nothing is sent to them.
2. Optional: a **program key**, from whoever runs that server. It adds your
   program's own view: releases, approvals, and whether the person is on your
   roster. [Running a program](../docs/programs.md) says how to set one up.

### Keep the program key safe

A program key can read your roster and approve hours. So:

- Keep it in a secret store: Airtable's Secrets panel, or an environment variable
  on your server. Never in a page, a repo, a log or a chat.
- The libraries send it only to the server you set, never to a pasted link's
  server, and never follow a redirect.
- The GitHub Action doesn't take one. It doesn't need it.
- If it gets out, have it revoked with `ember-server keys revoke <name>`.

**What a check with a program key returns is for your organizers only.** It has your
decisions, releases and roster in it, and the real names of projects people made
**private**. Anyone can paste anyone's link, so a page for the person who submitted
can't know whose receipt it is. Make that page from a second check with no key, which
returns only what is public. The sample site does it this way.

In Airtable the same goes for views, forms and interfaces you share: with a program
key, leave out Ember status, message, verified hours, holds, notes and project.

## Airtable

The script goes in an **automation**. Don't use the scripting extension: that runs in
your browser, where the key must not go.

1. Add these fields to your submissions table. You can rename them in the script.

   | Field | Type |
   |---|---|
   | Ember receipt (people fill this in) | URL |
   | Ember status, Ember account, Ember project | Single line text |
   | Ember message, Ember holds, Ember notes | Long text |
   | Ember verified hours, Ember claimed hours, Ember person hours, Ember AI hours | Number, 2 decimals |
   | Ember checked at | Date, with time |

2. Make an automation. For the trigger pick **At a scheduled time**, every 15 minutes
   or so. For the action pick **Run a script**.
3. Paste in [`airtable/check-receipts.js`](airtable/check-receipts.js). Set `SERVER`
   and `TABLE` at the top.
4. With a program key: set `PROGRAM` to your slug, and add the key in the script's
   **Secrets** panel as `EMBER_PROGRAM_KEY`. Don't use an input variable: people who
   can open the automation can read those.
5. Run the test, then turn the automation on.

Each run checks submissions whose **Ember checked at** is empty. Clear that field to
check one again, for example after you release a hold. A long queue takes a few runs,
because Airtable allows 50 requests a run.

To check a submission the moment it arrives, make a second automation that triggers
when a record is created, with the same script and an input variable named `recordId`
set to the record's ID.

Airtable can't read an answer over 4.5 MB, and a receipt for a very long stretch of
work can be bigger. Those keep saying "try again". Open the link yourself.

## GitHub pull requests

The Action finds a receipt link in a pull request's description, or in the lines it
adds, checks it, and writes one comment. It updates that comment when the pull
request changes.

It takes no program key, so a pull request from a stranger's fork has nothing to
steal. It shows only what the public receipt shows. A hold you released still reads
as held there: see `/p/<slug>` on your Ember server for that.

1. Copy both files in [`action/workflows/`](action/workflows) to `.github/workflows/`
   in your repo, on the default branch.
2. In `ember-receipt.yml`, set `server`, and replace `COMMIT_ID` with the full id of a
   commit of this repo that you've looked at.
3. Open a test pull request from another account's fork.

Why two files: GitHub gives a pull request from a fork a read-only token, so it can't
comment. The first file only signals that a pull request changed. The second runs from
your default branch, where the pull request can't change it, and comments. **Never add a
checkout of the pull request to the second file.**

Things to know:

- GitHub may hold the first workflow for people new to your repo, until you press
  **Approve workflows to run** on the pull request. The comment comes after that.
- `fail-on` turns a bad result into a failed run. With these two files that shows in
  the Actions tab, not as a check on the pull request.
- One file with `pull_request_target` works too, but since December 2026 GitHub
  [blocks that event in public repos](https://docs.github.com/en/actions/reference/security/securely-using-pull_request_target)
  unless you add a policy that allows it.
- If all your pull requests come from branches in your own repo, one file with
  `on: pull_request` is enough.

[`action/action.yml`](action/action.yml) lists every setting.

## Your own site or bot

Copy one folder into your project: [`js/`](js) (no dependencies, Node 18 or newer,
TypeScript types included) or [`python/accept_ember.py`](python/accept_ember.py)
(standard library only, Python 3.9 or newer). Both give the same answers.

```js
import { Ember, EmberError, statusText } from "./accept-ember/index.js";

// With the key, the answer is for organizers. Leave the key out for a submitter's page.
const ember = new Ember({
  server: "https://ember.example.org",
  program: process.env.EMBER_PROGRAM, // optional, with the key
  programKey: process.env.EMBER_PROGRAM_KEY,
});

try {
  const receipt = await ember.check(link);
  console.log(receipt.status, receipt.username, statusText(receipt));
  console.log(receipt.time.verifiedSecs, receipt.time.personSecs, receipt.time.aiAloneSecs);
  console.log(receipt.holds, receipt.notes, receipt.program?.state);
} catch (e) {
  if (!(e instanceof EmberError)) throw e;
  console.log(e.code, e.message); // plain enough to show to the submitter
  if (e.temporary) console.log("save it, and check again later");
}
```

```python
import os
from accept_ember import Ember, EmberError, status_text

# With the key, the answer is for organizers. Leave the key out for a submitter's page.
ember = Ember(
    "https://ember.example.org",
    program=os.environ.get("EMBER_PROGRAM"),  # optional, with the key
    program_key=os.environ.get("EMBER_PROGRAM_KEY"),
)

try:
    receipt = ember.check(link)
    print(receipt.status, receipt.username, status_text(receipt))
    print(receipt.time.verified_secs, receipt.time.person_secs, receipt.time.ai_alone_secs)
    print(receipt.holds, receipt.notes, receipt.program and receipt.program.state)
except EmberError as e:
    print(e.code, e)
    if e.temporary:
        print("save it, and check again later")
```

- Run it on your server, never in a page. The JavaScript one refuses a key in a browser.
- Escape names, holds and notes before you put them in a page. Some of that text comes
  from the submitter.
- Refuse a receipt that's already on another submission. The kit can't know your list.
- A receipt can change after it's sent, for example when a hold is released, so check
  again before you decide.
- Ember allows 120 requests a minute for each program key.

[`js/index.d.ts`](js/index.d.ts) describes every field and error.

## Sample site

```sh
node kit/sample-site/server.mjs
```

It shows the whole flow: a form, a page for the person who submitted with only what is
public, and a list for organizers with your program's own view. With nothing set it uses
made-up data, and every page says so. The people and projects aren't real, but the
answers were recorded from a real `ember-server`.

To try it with your own server, set `EMBER_SERVER`, and `EMBER_PROGRAM` with
`EMBER_PROGRAM_KEY` if you have a key. Set `ORGANIZER_PASSWORD` too, or it makes one up
at each start. Copy from it, but don't put it online as it is: it forgets every
submission when it stops.

## Licence

This kit is AGPL-3.0, like the rest of Ember. If you build it into a site that people use
over a network, the licence asks you to offer them that site's source code. Read
[LICENSE](../LICENSE) before you copy it into something closed.

## Working on the kit

```sh
cargo build -p ember-server
cd kit && npm test
```

The tests start a real `ember-server` on your computer, with a throwaway database and
made-up accounts. They need Node 20 and Python 3.9 or newer. Airtable and GitHub are
stand-ins in the tests, so try a change there for real before you trust it.
`node test/record-sample.mjs` records the sample site's data again.
