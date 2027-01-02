# Running a program on Ember

This page is for the person who organises a program (a YSWS, for example) and
wants Ember to hold the roster, take reviewer decisions and add up hours.
Everything here is JSON over HTTP. Reviewers who prefer a browser can use the
pages at `/p/<slug>` (see the end of this page).

## The idea in one minute

- People in your program use Ember as usual (`ember setup`, `ember login`,
  `ember link`). Ember counts their hours.
- You tell Ember who is in which **crew** and **team**, and which project each
  person's hours count for (their **linked project**). Side projects don't count.
- Each week, reviewers look at the receipts people submitted and **approve** hours.
- Hours Ember can't see, like soldering or CAD, are added by a reviewer as
  **manual (hardware)** hours, with a link as evidence.
- One call gives you the week's totals per person, crew and team.

Weeks run **Monday 00:00 to Sunday 23:59 UTC**, because Ember stores time per UTC day.
Tell your members what that is in their own time zone.

## Four kinds of hours, kept apart

Time added from Hackatime is in none of these. A receipt's page shows it on its own
line ("Also on Hackatime"), for the reviewer to judge.

| Name in the JSON | What it is |
|---|---|
| `credited_secs` | What Ember counted by its rules: human time only, never the AI's time alone. Linked project only. |
| `verified_secs` | Credited time backed by a receipt that the server checked, with a clean chain and no holds (or holds your program released). |
| `approved_secs` | What a reviewer signed off on. |
| `manual_secs` | Manual (hardware) hours a reviewer entered. Always labelled "manual (hardware)". |

`approved_total_secs` is `approved_secs + manual_secs`. Manual hours are never added
to credited or verified time. All numbers are in seconds; divide by 3600 for hours.

## Getting a program key

If the server takes requests, you don't need whoever runs it to type anything:

1. Open `/programs` on the server and sign in with Hack Club. This makes no Ember account,
   and if you have one, it leaves your `ember login` token alone.
2. Give the program's name, a short name for its address (`/p/<short name>`), a link to a page
   about it, and what you'll use the key for. One request can wait at a time.
3. Send the people the page names a link to it on Slack. Ember doesn't message them. They see
   your request and your Slack id, and press **Approve** or **Decline**.
4. Back on `/programs`, press **Make your key**. It is shown once, to you only: the people who
   approved you never see it. You can have five working keys, and revoke any of them there.

Why someone has to say yes: a key reads the exact times of **anyone** on that server, not only
of your roster. The people who run the server can also turn a program off, which stops all its
keys and reviewer sessions at once. Turning it on again needs new keys.

### Taking requests (whoever runs the server)

Set `EMBER_PROGRAM_APPROVERS` to the Slack member ids of who may approve, separated by commas
(in Slack: a profile, the three dots, **Copy member ID**), and restart. Hack Club sign-in must
be on. With it unset, `/programs` takes no requests and only the commands below make keys.
Every approval, key and revoked key is in `ember-server users log`.

## Setting up on the server

These commands run on the machine that runs `ember-server`. They work with or without requests.
A weekly cap is only set here.

```
ember-server programs create afterglow "Afterglow"
ember-server programs key afterglow          # prints the key once; keep it safe
ember-server programs cap afterglow 10       # at most 10 h approved per person per week
ember-server programs cap afterglow none     # no cap (the default)
ember-server programs list
```

A program key only works for its own program. Revoke one with
`ember-server keys revoke <name>` (the name is printed when you make it).
Older keys made with `ember-server keys create` can still read hours but are not
tied to a program, so they cannot use anything on this page.

Every call sends the key as `Authorization: Bearer <key>`. Below, `$P` is
`/api/programs/afterglow`.

## Crews and members

```
POST   $P/members                                {"members": [...]}   (many people at once)
POST   $P/crews                                  {"name": "Night Owls", "team": "Moon"}
GET    $P/crews
PUT    $P/crews/<crew id>/members/<username>     {"project": "robot-arm"}
DELETE $P/crews/<crew id>/members/<username>
```

- `team` is free text (Sun, Moon, anything up to 30 characters).
- `PUT` adds the person, or changes their linked project if they are in the crew.
  Use their Ember username. A person can be in one crew per program.
- `GET $P/crews` lists every crew with its members, their linked project and a
  `suspended` flag.

### Adding everyone at once

`POST $P/members` takes up to 5,000 people in one call and makes the crews it needs:

```json
{"members": [
  {"who": "ada", "project": "robot-arm", "crew": "Night Owls", "team": "Moon"},
  {"who": "U0123ABCDEF", "project": "tui-todo"}
]}
```

- `who` is an Ember username or a Slack member id. People need an Ember account first.
- `project`, `crew` and `team` can be left out. With no crew, they go in one called
  `Everyone`. A new crew needs a `team`; a crew that exists keeps its own.
- It only adds. Someone who is in the program already is left exactly as they are, so
  you can send the same list again after fixing it. Use `PUT` to change a project.
- A wrong line doesn't stop the others. A misspelled field name does: then nobody is added.

The reply says what happened to each person: `counts`, then `added`, `already_in` (with a
`note` if your list says another crew or project), `not_added` (with the `error`) and
`crews_made`, where a misspelled crew shows up.

From a spreadsheet, save it as `crew.csv` with the column names `who,project,crew,team` in
the first row, then:

```
python3 -c 'import csv,json; print(json.dumps({"members": list(csv.DictReader(open("crew.csv", encoding="utf-8-sig")))}))' > crew.json
curl -H "Authorization: Bearer $KEY" -H "Content-Type: application/json" \
  --data-binary @crew.json https://<server>/api/programs/afterglow/members
```

**Privacy:** the roster is visible to the program key only. Public profiles and
receipt pages do not say who is in a crew.

## Reviewing

```
GET  $P/submissions?week=2026-12-02&crew=3&status=pending
POST $P/submissions/<submission id>/review
```

The list shows submissions (receipts) from roster members for their **linked
project**, for the week the receipt's window ends in. `week` is any date in the
week (default: this week). `status` is `pending`, `approved` or `rejected`.
Each entry has the receipt link (`/s/<id>`), claimed, supported and verified
seconds, its holds and notes (`flags`, `notes`, `held`, `can_release`, `released_at`), the reviewer `card`
(the same as on `/api/submissions/<id>`), and the latest decision.

Each entry also has `justification`: the text for the Airtable field named in
`justification_field`, ready to paste unchanged (the hours go in `hours_field`, as a
decimal). It is `null` for a rejected receipt and for a held one, unless you approved
it with an `override_reason`: then it says it was held, why, and what you approved.
The reply to a decision has the same `justification`, so a program's own system can
store it right away.

To decide:

```json
{"decision": "approve", "approved_secs": 3600, "note": "commits match the devlog",
 "reviewer": "Mara"}
```

- `decision` is `approve` or `reject`. `note` and `reviewer` are required.
- `approved_secs` defaults to the receipt's `verified_secs`. To approve **more**
  than verified, add `"override_reason": "..."`; without it the call is refused.
- If the program has a weekly cap, an approval that would take the person over it
  is refused, and the error says how much is left. Manual hours count toward the cap.
- Deciding again replaces the earlier decision for totals, but **every decision is
  kept** in an audit table (who, what, when, the override reason).
- Suspended accounts can't be approved.

## Releasing a hold

A held receipt has no verified time. When you have looked and the work is honest,
release the hold for your program:

```
POST $P/submissions/<submission id>/release
{"reason": "watched the recording, a long day but a real one", "reviewer": "Mara"}
```

- `reason` (up to 1,000 characters) and `reviewer` are required. The receipt's owner
  can't be the reviewer.
- It works for roster members' linked projects, like a decision. The reply has the
  receipt's new `verified_secs`. It does not approve anything: that is still your decision.
- **It counts only in your program**: in its list, approvals and totals. Other programs,
  the person's profile, the leaderboard and the public receipt page still show the receipt
  as held, and the Hackatime-style API doesn't count it, even with your key.
- `can_release` in the list says whether a held receipt can be released. A broken
  chain, a wrong clock or a log another account also has can't be (409). A receipt
  sent before releases existed must be submitted again first (409).
- If the person later sends another receipt for the same hours, your program counts them
  once, on the released one.

To undo it, `POST $P/submissions/<submission id>/release/undo` with the same body. The
receipt is held in your program again. Hours you already approved stay approved (the reply's
`approved_secs` shows them) until you decide again. Until you reject that receipt, the time
its release counted stays reserved in your program: another receipt for the same hours
doesn't verify it there. The same goes for a released receipt whose log turns out to be a
copy, and for a held receipt you approved with an `override_reason` and no release.

Your list's `release` has your program's last step (`action`, `reason`, `reviewer`, `at`).
The person's own data export has the program, your name and the date, but not the reason.
Every release and undo is also in the server's hash-chained audit log
([blue-team.md](blue-team.md)), with a hash of the reason.

## Hardware hours

```
POST   $P/manual-hours   {"username": "ada", "week": "2026-12-02", "hours": 2.5,
                          "evidence_url": "https://lapse.hackclub.com/...",
                          "note": "soldering, watched the video", "reviewer": "Mara"}
GET    $P/manual-hours?week=2026-12-02
DELETE $P/manual-hours/<id>
```

The link must be `https://`. A note and a reviewer are required. The entry is
labelled "manual (hardware)" everywhere. `DELETE` takes an entry out of the totals;
the row stays, marked as voided. The weekly cap applies.

## Totals

```
GET $P/totals?week=2026-12-02
```

Returns, for each person, crew and team: `credited_secs`, `verified_secs`,
`approved_secs`, `manual_secs` and `approved_total_secs`, plus:

- crews: `active_members` and `average_per_member`;
- teams: `active_crews`, `active_members`, `average_per_crew` and
  `average_per_member`.

A team's score can use `average_per_crew.approved_total_secs`, so a team with more
crews doesn't win just by size. A crew with nobody active doesn't count in the
average. `labels` in the reply names each field in plain words.

## The list of approved projects

Ember may need to show which projects were tracked with it. Whoever runs the server
can write every approved project to a CSV file:

```
curl -sSf https://ships.hackclub.com/api/v2/exports/ships.ndjson.gz | gunzip > ships.ndjson
EMBER_PUBLIC_URL=https://ember.example ember-server programs approved --db ships.ndjson > approved.csv
```

One row per person, project and program: Ember's verified hours, the hours approved,
what kind of receipts they were, the receipt links, the linked repo, and whether that
code link is in the copy of the Unified DB you gave it (with that entry's program,
hours and date). `--db` is optional, and takes the Ships export above unzipped, a
JSON array of objects with a `code_url`, or an Airtable export with "Code URL".

- A code link in the DB only shows the project is there. The receipts in the same row
  are what show Ember tracked it.
- Ember's hours never include Hackatime or hardware hours.
- Private projects and suspended accounts are left out, and so are approvals whose
  account was deleted (their receipts are gone). The counts are printed beside the CSV.
- There is no web page for this list: approvals are never public. It names usernames
  and projects, so send it only to who needs it, and tell your programs first.

## Suspended accounts

If whoever runs the server suspends an account (`ember-server users suspend`),
Ember leaves that person out of the totals, the review list, approvals and manual
hours. They still show in the crew list, marked `suspended`, so you know.
Unsuspending brings them back.

## Reviewer web pages

Reviewers who don't want curl can use the browser. Everything below runs the same
code as the JSON API, so the same rules apply: the override reason, the weekly
cap, suspended accounts, and the audit table.

- `/p/<slug>/login`: enter the program key and your name. The key is checked
  once. The browser gets a random session id in a cookie (`ember_review`:
  HttpOnly, Secure, SameSite=Strict). The server keeps only a hash of it, with
  your name and an 8-hour expiry. The key itself is never in the cookie. Revoking
  the key ends every session made with it. Sign-in is rate-limited like other
  sign-ins.
- `/p/<slug>`: every receipt waiting for a decision, from any week, oldest first.
  Show all, only those with no holds or notes, with notes, or held; search by
  name, project or crew; under "Crew, week and sort", narrow or reorder the list.
  Each row has the verified hours (and the claimed ones when they differ), the
  first hold or note, and the repo.
- `/p/<slug>/review/<id>`: one receipt. The verified time, holds and notes, then
  the decision, then the reviewer card, the commits and their other receipts.
  A receipt with no holds or notes is approved in one press. A note is needed to
  reject, to approve other hours, to change a decision, and for any receipt with a
  hold or note (your last notes are offered as you type). The Approve button names
  the hours it records: the verified time, or what is left of the weekly cap if
  that is less. "Approve different hours" takes another number; above the verified
  time it needs a reason, as in the API. Deciding opens the next receipt in the
  same list. If another reviewer decided it after you opened it, yours is not
  saved and the page shows theirs.
  A held receipt has a "Release hold" form with a reason, or says why it can't be released.
  A released one has an "Undo release" form, also after it was decided.
- "No holds or notes" also has tick boxes: tick receipts and approve them together
  at their verified hours. The note is optional there, and "No holds or notes." is
  saved if you write none. Each one still goes through the weekly cap and is saved
  as its own decision. One that was held, decided or changed since the page loaded
  is left out, and the page says which.
- `/p/<slug>/person/<username>`: one member. Their counted, verified, approved and
  hardware hours by week (the last 8 with anything in them), and every receipt for
  their linked project with what was decided. Names on the totals page link here.
- `/p/<slug>/decided`: a week's decisions (with no week picked, this week's, or the
  week of the latest decision if this week has none), and a CSV of the approved ones
  (`/p/<slug>/approved.csv?week=YYYY-MM-DD`) with the hours as a decimal and the
  text for "Optional - Override Hours Spent Justification". A receipt that is
  still held has no text, and a private project's name and repo are left out.
- `/p/<slug>/hardware`: add hardware hours: member, week, hours, evidence link, note.
- `/p/<slug>/totals`: the week by crew and team. `?week=YYYY-MM-DD` picks a week.
- `/p/<slug>/logout` ends the session.

Every form carries a per-session CSRF token and every POST checks it. The pages
use plain HTML forms and no JavaScript, so the site's content security policy is
unchanged. A key for another program doesn't sign in here.

## Weekly board

Each program can have a public board at `/leaderboard/<slug>` to share with
members. Nobody is on it until they join with `ember leaderboard join <slug>`,
and the page doesn't exist until the first person has. It shows usernames and
how many days that week each person worked at least 10 minutes on their linked
project. It shows no hours, crews, teams or project names, and it is not a
review: use the totals above for anything you pay out.

## What is not here yet

- Crews opting in to a public page.
- Time zones other than UTC for the week.
