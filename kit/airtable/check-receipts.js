// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// Fills in the Ember fields for each submission in an Airtable base.
//
// Paste this into an automation's "Run a script" action, not into the
// scripting extension: an extension runs in your browser, where a program key
// must never go. The setup steps are in README.md, next to this file.

// ---- Your settings ----

/** Your Ember server: only the address, starting with https:// */
const SERVER = "https://ember.example.org";

/** The table your submissions are in. */
const TABLE = "Submissions";

/**
 * Optional: your program's slug on Ember. Leave it empty to use only what is
 * public. With it, add your program key as a secret named EMBER_PROGRAM_KEY in
 * the script's Secrets panel. Never paste the key into this script or into an
 * input variable.
 */
const PROGRAM = "";

/** Your field names. The link is read; everything else is written. */
const LINK = "Ember receipt";
const FIELDS = {
  status: "Ember status",
  message: "Ember message",
  verifiedHours: "Ember verified hours",
  claimedHours: "Ember claimed hours",
  personHours: "Ember person hours",
  aiHours: "Ember AI hours",
  holds: "Ember holds",
  notes: "Ember notes",
  account: "Ember account",
  project: "Ember project",
  checkedAt: "Ember checked at",
};

// ---- Nothing to change below here ----

// Airtable stops a script at 50 fetches or 180 seconds. Leave room for the
// last submission to finish; the next run picks up the rest.
const LAST_START_FETCHES = 40;
const LAST_START_MS = 90_000;
const WEEKS_BACK = 4;

const TEXT = ["singleLineText", "multilineText"];
const TYPES = {
  verifiedHours: ["number"],
  claimedHours: ["number"],
  personHours: ["number"],
  aiHours: ["number"],
  checkedAt: ["dateTime"],
};

/** A check that couldn't be done. `later` means a new try may work. */
class Problem extends Error {
  constructor(message, later = false) {
    super(message);
    this.later = later;
  }
}

const started = Date.now();
let fetches = 0;
const cache = new Map();

const server = SERVER.trim().replace(/\/$/, "").toLowerCase();
if (!/^https:\/\/[a-z0-9.-]+(:\d+)?$/.test(server)) {
  throw new Error("SERVER must be only your Ember address, like https://ember.example.org");
}
if (PROGRAM && !/^[a-z0-9][a-z0-9-]{1,39}$/.test(PROGRAM)) {
  throw new Error("PROGRAM must be your program's slug, like my-jam, or empty");
}
const key = PROGRAM ? input.secret("EMBER_PROGRAM_KEY") : null;
if (PROGRAM && !/^[\x21-\x7e]{8,200}$/.test(key ?? "")) {
  throw new Error("Add your program key as a secret named EMBER_PROGRAM_KEY, with no spaces around it");
}

const table = base.getTable(TABLE);
checkFields();

const all = (await table.selectRecordsAsync({ fields: [LINK, FIELDS.status, FIELDS.checkedAt] })).records;
const sentBy = new Map();
for (const record of all) {
  const id = receiptId(record.getCellValueAsString(LINK));
  if (id) sentBy.set(id, [...(sentBy.get(id) ?? []), record]);
}

// One submission if the automation passes its record ID in. Otherwise every
// submission that hasn't been checked, the ones never tried first.
const { recordId } = input.config();
const todo = recordId
  ? all.filter((r) => r.id === recordId)
  : all
      .filter((r) => r.getCellValueAsString(LINK).trim() && !r.getCellValue(FIELDS.checkedAt))
      .sort((a, b) => Number(Boolean(a.getCellValue(FIELDS.status))) - Number(Boolean(b.getCellValue(FIELDS.status))));

let done = 0;
for (const record of todo) {
  if (done > 0 && (fetches >= LAST_START_FETCHES || Date.now() - started > LAST_START_MS)) break;
  // Saved one at a time, so a run that is cut short keeps what it finished.
  await table.updateRecordAsync(record.id, await fieldsFor(record));
  done += 1;
}
console.log(`Checked ${done} of ${todo.length} submissions. ${todo.length - done} left for the next run.`);

// ---- One submission ----

async function fieldsFor(record) {
  const out = Object.fromEntries(Object.keys(FIELDS).map((name) => [name, null]));
  try {
    const receipt = await check(record.getCellValueAsString(LINK));
    Object.assign(out, receipt);
    const others = sentBy.get(receipt.id).filter((r) => r.id !== record.id);
    if (others.length) out.message += ` The same receipt is on another submission too: ${others.map((r) => r.name || r.id).join(", ")}.`;
    out.checkedAt = new Date().toISOString();
  } catch (e) {
    if (!(e instanceof Problem)) throw e;
    out.status = e.later ? "try again" : "problem";
    out.message = e.message;
    // With no date, the next run tries this one again.
    out.checkedAt = e.later ? null : new Date().toISOString();
  }
  return Object.fromEntries(Object.entries(FIELDS).map(([name, field]) => [field, out[name]]));
}

async function check(link) {
  if (!link.trim()) throw new Problem("There is no receipt link here yet.");
  const id = receiptId(link);
  if (!id) {
    throw new Problem(`That isn't a receipt link from ${server}. It should look like ${server}/s/ and then 32 letters and digits.`);
  }
  const v = await get(`/api/submissions/${id}`, false);
  if (v?.id !== id || typeof v.username !== "string") throw odd();
  if (v.suspended === true) {
    return { id, status: "suspended", message: "This Ember account is suspended, so its receipts are hidden.", account: v.username };
  }
  if (!v.review || typeof v.held !== "boolean") throw odd();

  let { held, verified_secs: verified, project } = v;
  let { flags: holds, notes } = v.review;
  let released = false;
  let extra = "";
  if (PROGRAM) {
    const row = await programRow(v);
    if (row.id) {
      ({ held, verified_secs: verified, flags: holds, notes, project } = row);
      released = Boolean(row.released_at) && !held;
      if (row.state === "approved") extra = ` Your program approved ${duration(row.decision.approved_secs)}.`;
      if (row.state === "rejected") extra = " Your program rejected it.";
    } else {
      extra = ` ${row.why}`;
    }
  }
  const status = held ? "held" : released ? "released" : verified > 0 ? "verified" : "unverified";
  const claimed = duration(v.review.claimed_secs);
  const message = {
    held: `Held: a reviewer needs to look before any of the ${claimed} claimed can count.`,
    released: `Hold released by your program: ${duration(verified)} verified of ${claimed} claimed.`,
    verified: `${duration(verified)} verified of ${claimed} claimed.`,
    unverified: `No holds, but none of the ${claimed} claimed is verified. The notes say why.`,
  }[status];
  return {
    id,
    status,
    message: message + extra,
    verifiedHours: hours(verified),
    claimedHours: hours(v.review.claimed_secs),
    personHours: hours(v.review.recomputed_secs),
    aiHours: hours(v.review.agent_alone_secs),
    holds: holds.join("\n"),
    notes: (notes ?? []).join("\n"),
    account: v.username,
    project,
  };
}

/** The receipt on the program's review list, or `{why}` it isn't there. */
async function programRow(v) {
  const path = `/api/programs/${PROGRAM}`;
  for (const week of weeks(v)) {
    const list = await cached(`${path}/submissions?week=${week}`);
    if (!Array.isArray(list?.submissions)) throw odd();
    const row = list.submissions.find((s) => s.id === v.id);
    if (row) return row;
  }
  const roster = await cached(`${path}/crews`);
  if (!Array.isArray(roster?.crews)) throw odd();
  const member = roster.crews.flatMap((c) => c.members).find((m) => m.username === v.username);
  if (!member) return { why: `${v.username} isn't on your program's roster on Ember.` };
  if (!member.project || (!v.private && member.project !== v.project)) {
    return { why: `Your roster has a different project linked for ${v.username}.` };
  }
  return { why: "It isn't on your program's review list." };
}

/**
 * A date in each week to look in. The review list goes by the week a receipt's
 * window ends in. A private project hides its window, so go back from the day
 * it was sent.
 */
function weeks(v) {
  const day = (secs) => new Date(secs * 1_000).toISOString().slice(0, 10);
  if (v.receipt?.to) return [day(v.receipt.to)];
  return Array.from({ length: WEEKS_BACK + 1 }, (_, i) => day(v.created_at - i * 7 * 86_400));
}

// ---- Talking to Ember ----

/** Only a link to your own server has an id. Nothing is sent anywhere else. */
function receiptId(link) {
  const text = link.trim();
  if (/^[0-9a-f]{32}$/i.test(text)) return text.toLowerCase();
  const [, host, id] = /^(https:\/\/[^/?#\s\\]+)\/s\/([0-9a-f]{32})\/?(?:[?#]\S*)?$/i.exec(text) ?? [];
  return host?.toLowerCase() === server ? id.toLowerCase() : null;
}

async function cached(path) {
  if (!cache.has(path)) cache.set(path, await get(path, true));
  return cache.get(path);
}

async function get(path, withKey) {
  fetches += 1;
  let res;
  try {
    res = await fetch(server + path, {
      redirect: "manual", // Never follow one: it could take the key elsewhere.
      headers: { accept: "application/json", ...(withKey && { authorization: `Bearer ${key}` }) },
    });
  } catch {
    // The original error is left out on purpose: it can hold the request.
    throw new Problem(`Couldn't read this from ${server}. If it keeps happening, the receipt may be over Airtable's 4.5 MB limit: open the link instead.`, true);
  }
  if (res.status === 429) throw new Problem("Ember is getting too many requests. The next run will try again.", true);
  if (res.status >= 500) throw new Problem("Ember had a problem of its own. The next run will try again.", true);
  // These two are the setup, not one submission, so stop and say so.
  if (withKey && res.status === 401) throw new Error("Ember doesn't know this program key, or it was revoked.");
  if (withKey && res.status === 403) throw new Error("This program key isn't for this program.");
  if (!withKey && res.status === 404) throw new Problem("Ember has no receipt with that id. Was it deleted, or cut short when pasted?");
  if (res.status !== 200) throw odd();
  try {
    return await res.json();
  } catch {
    throw odd();
  }
}

function odd() {
  return new Problem(`The answer from ${server} wasn't an Ember receipt. Is SERVER right?`, true);
}

// ---- Small things ----

function checkFields() {
  const wrong = [];
  const byName = new Map(table.fields.map((f) => [f.name, f]));
  if (!byName.has(LINK)) wrong.push(`"${LINK}" (URL or single line text)`);
  for (const [name, field] of Object.entries(FIELDS)) {
    const types = TYPES[name] ?? TEXT;
    if (!types.includes(byName.get(field)?.type)) {
      const kind = types === TEXT ? "long text" : name === "checkedAt" ? "date with time" : "number";
      wrong.push(`"${field}" (${kind})`);
    }
  }
  if (wrong.length) throw new Error(`Add these fields to "${TABLE}", or fix their type: ${wrong.join(", ")}`);
}

function duration(secs) {
  const mins = Math.floor(Math.max(0, secs) / 60);
  const h = Math.floor(mins / 60);
  const m = mins % 60;
  if (h === 0) return `${m}m`;
  return m === 0 ? `${h}h` : `${h}h ${m}m`;
}

function hours(secs) {
  return Math.round(secs / 36) / 100;
}
