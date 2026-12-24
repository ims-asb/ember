// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// The sample site's pages. Every value goes through `html`, which escapes it.

import { duration, statusText } from "../js/index.js";

/** @typedef {import("../js/index.js").Receipt} Receipt */
/** @typedef {{ token: string, name: string, project: string, link: string, receipt: Receipt | null, problem: string | null, checkedAt: number }} Submission */

class Safe {
  constructor(/** @type {string} */ text) {
    this.text = text;
  }
}

/** @returns {Safe} */
function html(/** @type {TemplateStringsArray} */ parts, /** @type {any[]} */ ...values) {
  const show = (/** @type {any} */ v) => {
    if (v instanceof Safe) return v.text;
    if (Array.isArray(v)) return v.map(show).join("");
    if (v === null || v === undefined || v === false) return "";
    return String(v).replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
  };
  return new Safe(parts.map((p, i) => p + (i < values.length ? show(values[i]) : "")).join(""));
}

const LABEL = {
  verified: "Verified",
  held: "Held for a reviewer",
  released: "Hold released",
  unverified: "Not verified",
  suspended: "Account suspended",
};

const NOT_LISTED = {
  not_on_roster: "This Ember account isn't on the program's roster yet. Ask an organizer to add it.",
  other_project: "The roster has a different project linked for this account. Ask an organizer to change it.",
  not_found: "It isn't on the program's review list yet.",
};

export const STYLE = `
:root { color-scheme: light dark; --line: light-dark(#d9d5cf, #47423c); --soft: light-dark(#6a635b, #aaa298); --accent: light-dark(#a8420c, #ff9a5c); --panel: light-dark(#f6f3ef, #26231f); }
* { box-sizing: border-box; }
body { margin: 0; font: 1rem/1.5 system-ui, sans-serif; background: light-dark(#fff, #1a1816); color: light-dark(#211e1b, #f0ebe5); }
main { max-width: 44rem; margin: 0 auto; padding: 2rem 1.25rem 4rem; }
main.wide { max-width: 68rem; }
.sample { margin: 0; padding: .5rem 1.25rem; background: light-dark(#ffe9b8, #4a3a10); text-align: center; }
h1 { font-size: 1.75rem; line-height: 1.2; margin: 0 0 .75rem; }
h2 { font-size: 1.1rem; margin: 2rem 0 .5rem; }
a { color: var(--accent); }
label { display: block; font-weight: 600; margin: 1.25rem 0 .25rem; }
input { width: 100%; padding: .6rem .7rem; font: inherit; color: inherit; background: transparent; border: 1px solid var(--soft); border-radius: .4rem; }
button { margin-top: 1.5rem; padding: .6rem 1.1rem; font: inherit; font-weight: 600; color: light-dark(#fff, #1a1816); background: var(--accent); border: 0; border-radius: .4rem; cursor: pointer; }
:focus-visible { outline: 3px solid var(--accent); outline-offset: 2px; }
.hint, .soft { color: var(--soft); }
.hint { margin: .25rem 0 0; font-size: .9rem; }
.error { margin: .35rem 0 0; font-weight: 600; color: light-dark(#a3170f, #ff9d94); }
dl { display: grid; grid-template-columns: repeat(auto-fit, minmax(9rem, 1fr)); gap: 1rem; margin: 1.5rem 0; padding: 1rem; background: var(--panel); border-radius: .5rem; }
dt { color: var(--soft); font-size: .9rem; }
dd { margin: 0; font-size: 1.35rem; font-variant-numeric: tabular-nums; }
li { overflow-wrap: anywhere; }
.scroll { overflow-x: auto; }
table { width: 100%; border-collapse: collapse; }
th, td { padding: .6rem .75rem .6rem 0; text-align: left; vertical-align: top; border-bottom: 1px solid var(--line); }
td.time { white-space: nowrap; font-variant-numeric: tabular-nums; }
`;

function page(/** @type {string} */ title, /** @type {Safe} */ body, /** @type {{ sample: boolean, wide?: boolean }} */ { sample, wide = false }) {
  return html`<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${title}</title>
<link rel="stylesheet" href="/style.css">
</head>
<body>
${sample && html`<p class="sample">Sample data. The people, projects and receipts here are made up.</p>`}
<main class="${wide ? "wide" : ""}">
${body}
</main>
</body>
</html>
`.text;
}

/**
 * @param {{ sample: boolean, server: string, links: { name: string, url: string }[] }} site
 * @param {Record<string, string>} [values]
 * @param {Record<string, string>} [errors]
 */
export function formPage(site, values = {}, errors = {}) {
  const field = (/** @type {string} */ name, /** @type {string} */ label, /** @type {string} */ hint = "") => html`
<label for="${name}">${label}</label>
<input id="${name}" name="${name}" value="${values[name]}" required maxlength="${name === "receipt" ? 300 : 100}"
  aria-describedby="${name}-more"${errors[name] && html` aria-invalid="true"`}>
<div id="${name}-more">${hint && html`<p class="hint">${hint}</p>`}${errors[name] && html`<p class="error">${errors[name]}</p>`}</div>`;
  return page(
    "Submit your project",
    html`<h1>Submit your project</h1>
<p>Your Ember receipt shows the time you put in. Organizers see its holds and notes too.</p>
<form method="post" action="/submit">
${field("name", "Your name")}
${field("project", "Project name")}
${field("receipt", "Ember receipt link", `It looks like ${site.server}/s/ and then 32 letters and digits.`)}
<button>Submit project</button>
</form>
${
  site.links.length > 0 &&
  html`<h2>Sample receipts to try</h2>
<ul>${site.links.map((l) => html`<li><a href="/?receipt=${encodeURIComponent(l.url)}">${l.name.replace(/([A-Z])/g, " $1").toLowerCase()}</a></li>`)}</ul>`
}`,
    site,
  );
}

/** What the submitter sees. */
export function statusPage(/** @type {{ sample: boolean }} */ site, /** @type {Submission} */ s) {
  const r = s.receipt;
  // With a program key the library can see a private project's name. This page
  // can't tell who is looking, so a private receipt's name, holds and notes stay out.
  const list = (/** @type {string} */ title, /** @type {string[]} */ items) =>
    items.length > 0 && html`<h2>${title}</h2><ul>${items.map((i) => html`<li>${i}</li>`)}</ul>`;
  const why = r?.program?.notListedBecause;
  return page(
    `${s.project}: ${r ? LABEL[r.status] : "Not checked yet"}`,
    html`<h1>${r ? LABEL[r.status] : "Not checked yet"}</h1>
<p>${s.project}, by ${s.name}</p>
${
  r
    ? html`<p>${statusText(r)}</p>
${s.problem && html`<p class="error">${s.problem} This is the last answer we got.</p>`}
${
  r.status !== "suspended" &&
  html`<dl>
<div><dt>Verified</dt><dd>${duration(r.time.verifiedSecs)}</dd></div>
<div><dt>Claimed</dt><dd>${duration(r.time.claimedSecs)}</dd></div>
<div><dt>Your own time</dt><dd>${duration(r.time.personSecs)}</dd></div>
<div><dt>AI working alone</dt><dd>${duration(r.time.aiAloneSecs)}</dd></div>
</dl>`
}
${r.private ? r.holds.length + r.notes.length > 0 && html`<p>This project is private on Ember. Open your receipt to read its holds and notes.</p>` : [list("Holds", r.holds), list("Notes", r.notes)]}
${r.program?.state === "approved" && html`<p>The program approved ${duration(r.program.approvedSecs ?? 0)}.</p>`}
${r.program?.state === "rejected" && html`<p>The program didn't approve this one. Ask an organizer why.</p>`}
${why && r.status !== "suspended" && html`<p>${NOT_LISTED[why]}</p>`}
<p><a href="${r.url}">Open the receipt</a></p>`
    : html`<p>${s.problem} Your submission is saved.</p>`
}
<form method="post" action="/submission/${s.token}/check"><button>Check again</button></form>
<p class="hint">Keep this page's address: it's the only way back here.</p>`,
    site,
  );
}

/** What the organizers see. */
export function organizersPage(/** @type {{ sample: boolean, server: string, program: string | null }} */ site, /** @type {Submission[]} */ all) {
  return page(
    "Submissions",
    html`<h1>Submissions</h1>
<p>Compare each Ember account with the person who submitted it: Ember can't do that for you.
${site.program && html`<a href="${site.server}/p/${site.program}">Review and release holds on Ember</a>`}</p>
${
  all.length === 0
    ? html`<p class="soft">Nothing submitted yet.</p>`
    : html`<div class="scroll"><table>
<thead><tr><th scope="col">Submitted by</th><th scope="col">Ember account and project</th><th scope="col">Receipt</th><th scope="col">Verified</th><th scope="col">Person</th><th scope="col">AI alone</th><th scope="col">Holds and notes</th></tr></thead>
<tbody>${all.map((s) => {
        const r = s.receipt;
        const why = r?.program?.notListedBecause;
        return html`<tr>
<td>${s.name}<br><span class="soft">${s.project}</span></td>
${
  r
    ? html`<td>${r.username}<br><span class="soft">${r.project}${r.private && " (private)"}</span></td>
<td><a href="${r.url}">${LABEL[r.status]}</a>${r.program?.listed && html`<br><span class="soft">${r.program.state}</span>`}</td>
<td class="time">${duration(r.time.verifiedSecs)}</td><td class="time">${duration(r.time.personSecs)}</td><td class="time">${duration(r.time.aiAloneSecs)}</td>
<td>${[...r.holds, ...r.notes, ...(why ? [NOT_LISTED[why]] : [])].map((n) => html`<div>${n}</div>`)}</td>`
    : html`<td colspan="6">${s.problem}</td>`
}
</tr>`;
      })}</tbody>
</table></div>`
}`,
    { ...site, wide: true },
  );
}

export function messagePage(/** @type {{ sample: boolean }} */ site, /** @type {string} */ title, /** @type {string} */ text) {
  return page(title, html`<h1>${title}</h1><p>${text}</p><p><a href="/">Submit a project</a></p>`, site);
}
