# Add Ember to your program

For someone who runs a Hack Club program that reads Hackatime. Ember tracks
work done with AI tools: it counts the person's own time, never the time the AI
ran alone, so you don't have to guess how much of a total was the agent.

**Where it stands:** the Ember server is at <https://ember.luke1i.hackclub.app>,
with Hack Club sign-in. No program has used Ember yet.

**Keep Hackatime.** Ember earns time around prompts to an AI tool, commits and
(opt-in) edits. Someone who types all their code by hand belongs on Hackatime.

## Try it, smallest step first

**1. No code.** Ask someone to add an Ember receipt link to a ship. They run
`ember receipt --project NAME --hours N --submit`, and the link shows their
hours, the AI's time alone, and anything that looks faked.

**2. Show reviewers both numbers.** One request next to the one you already make
to Hackatime, with the same Slack id:

```js
// Seconds of the person's own work, or null if they don't use Ember.
async function emberSeconds(slackId, from, to, project) {
  const url = new URL(`https://ember.luke1i.hackclub.app/api/v1/users/${encodeURIComponent(slackId)}/stats`);
  url.search = new URLSearchParams({
    start_date: from, end_date: to, total_seconds: "true",
    ...(project && { filter_by_project: project }),
  });
  const res = await fetch(url, { headers: { authorization: `Bearer ${process.env.EMBER_KEY}` } });
  if (res.status === 404) return null;
  if (!res.ok) throw new Error(`Ember: ${res.status}`);
  return (await res.json()).total_seconds;
}
```

`from` and `to` are times such as `2026-12-14T00:00:00-05:00`, so a week that
ends on Sunday night in New York is exactly that week. `EMBER_KEY` is a program
key: ask for one at <https://ember.luke1i.hackclub.app/programs>
([how it works](programs.md#getting-a-program-key)).

**3. Count it.** For a project built with an AI tool, take Ember's number as it
is. Don't cut it for AI time: there is none in it.

## What your members do

Sign up **before** the week's work: hours count from the day of signing up.

```sh
curl -fsSL https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.sh | sh
ember setup all --write
ember login --server https://ember.luke1i.hackclub.app --browser
ember sync
```

Windows (PowerShell) installs with
`irm https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.ps1 | iex`.
After that it syncs by itself while they work.

## Good to know

- Project names are Ember's (usually the folder name), which can differ from the
  Hackatime project. A project the person made private counts in their total but
  can't be asked for by name.
- If you read Ember **and** Hackatime, skip Hackatime projects that start with
  `ember - `. Those are hours Ember sent there, so adding both counts them twice.
- `trust_factor` comes back as it does from Hackatime; `red` means the log was
  edited.
- A key may make 120 requests a minute. For a whole cohort, one call takes 200
  people: `/api/v1/programs/users/stats?usernames=U1,U2&start_date=…&end_date=…`.
- Ember does not catch someone retyping AI output by hand, and it can't prove
  work happened at a keyboard. [Known limits](known-limits.md) lists the rest.

More, if you want it: [a roster, approvals and reviewer pages](programs.md),
[libraries and an Airtable script](../kit/README.md), and
[every route](events.md#for-ysws-programs-reading-hours).
