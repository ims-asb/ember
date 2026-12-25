// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// The Airtable script, with a stand-in for Airtable and a real Ember server.
// The stand-in has only the parts of Airtable's API the script uses, so this
// does not prove it runs in Airtable itself.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { after, before, test } from "node:test";
import { Ember, hours, statusText } from "../js/index.js";
import { PROGRAM, seed, startEmber } from "./ember.mjs";

const SOURCE = readFileSync(new URL("../airtable/check-receipts.js", import.meta.url), "utf8");
const SERVER = "https://ember.example.org";
const AsyncFunction = /** @type {any} */ (async () => {}).constructor;

let ember;
let data;
before(async () => {
  ember = await startEmber();
  data = await seed(ember);
});
after(() => ember?.stop());

const TYPES = {
  "Ember receipt": "url",
  "Ember status": "singleLineText",
  "Ember message": "multilineText",
  "Ember verified hours": "number",
  "Ember claimed hours": "number",
  "Ember person hours": "number",
  "Ember AI hours": "number",
  "Ember holds": "multilineText",
  "Ember notes": "multilineText",
  "Ember account": "singleLineText",
  "Ember project": "singleLineText",
  "Ember checked at": "dateTime",
};

/** Run the script over rows of `{id, link, ...cells}`. Changes the rows. */
async function run(rows, { program = "", key = null, recordId, types = TYPES, answer } = {}) {
  const requests = [];
  const logs = [];
  const base = {
    getTable: (name) => {
      assert.equal(name, "Submissions");
      return {
        fields: Object.entries(types).map(([n, type]) => ({ name: n, type })),
        selectRecordsAsync: async ({ fields }) => ({
          records: rows.map((row) => {
            const read = (f) => (assert.ok(fields.includes(f), `${f} wasn't asked for`), row.cells[f] ?? null);
            return { id: row.id, name: row.id, getCellValue: read, getCellValueAsString: (f) => String(read(f) ?? "") };
          }),
        }),
        updateRecordAsync: async (id, cells) => {
          for (const [field, value] of Object.entries(cells)) {
            assert.ok(field in types, field);
            const kind = types[field] === "number" ? "number" : "string";
            assert.ok(value === null || typeof value === kind, `${field}: ${value}`);
          }
          Object.assign(rows.find((r) => r.id === id).cells, cells);
        },
      };
    },
  };
  const input = {
    config: () => (recordId ? { recordId } : {}),
    secret: (name) => (assert.equal(name, "EMBER_PROGRAM_KEY"), key),
  };
  const fakeFetch = async (url, options) => {
    requests.push({ url, auth: options.headers.authorization ?? null });
    assert.equal(options.redirect, "manual");
    assert.ok(url.startsWith(`${SERVER}/`), url);
    return answer?.(url, requests.length) ?? fetch(url.replace(SERVER, ember.base), options);
  };
  const console = { log: (...a) => logs.push(a.join(" ")) };
  const source = SOURCE.replace('const PROGRAM = "";', `const PROGRAM = "${program}";`);
  let error = null;
  try {
    await new AsyncFunction("input", "base", "fetch", "console", source)(input, base, fakeFetch, console);
  } catch (e) {
    error = /** @type {Error} */ (e);
  }
  if (key) assert.ok(!JSON.stringify([rows, logs, error?.stack]).includes(key), "key left the script");
  return { requests, logs, error };
}
const row = (id, link, cells = {}) => ({ id, cells: { "Ember receipt": link, ...cells } });
const link = (what) => `${SERVER}/s/${data.ids[what]}`;

for (const program of ["", PROGRAM]) {
  test(`every submission gets the same answer as the library${program && ", with a program key"}`, async () => {
    const names = Object.keys(data.ids);
    const rows = names.map((n) => row(n, link(n)));
    const key = program ? data.key : null;
    const { error, requests } = await run(rows, { program, key });
    assert.equal(error, null);
    for (const r of requests) assert.equal(r.auth !== null, r.url.includes("/api/programs/"));

    const client = new Ember({ server: ember.base, program, programKey: key });
    for (const { id, cells } of rows) {
      const want = await client.check(data.ids[id]);
      const hidden = want.status === "suspended";
      assert.equal(cells["Ember status"], want.status, id);
      assert.ok(cells["Ember message"].startsWith(statusText(want)), cells["Ember message"]);
      assert.equal(cells["Ember verified hours"], hidden ? null : hours(want.time.verifiedSecs));
      assert.equal(cells["Ember claimed hours"], hidden ? null : hours(want.time.claimedSecs));
      assert.equal(cells["Ember person hours"], hidden ? null : hours(want.time.personSecs));
      assert.equal(cells["Ember AI hours"], hidden ? null : hours(want.time.aiAloneSecs));
      assert.equal(cells["Ember holds"] ?? "", want.holds.join("\n"));
      assert.equal(cells["Ember notes"] ?? "", want.notes.join("\n"));
      assert.equal(cells["Ember account"], want.username);
      assert.equal(cells["Ember project"] ?? "", want.project);
      assert.ok(cells["Ember checked at"]);
      const why = { not_on_roster: /isn't on your program's roster/, other_project: /a different project linked/ };
      const reason = why[want.program?.notListedBecause ?? ""];
      if (reason) assert.match(cells["Ember message"], reason);
    }
  });
}

test("a bad link is explained, and sends nothing", async () => {
  const rows = [
    row("words", "see my site"),
    row("other", `https://evil.example/s/${data.ids.verified}`),
    row("lookalike", `${SERVER}.evil.example/s/${data.ids.verified}`),
    row("user", `https://ember.example.org@evil.example/s/${data.ids.verified}`),
  ];
  const { error, requests } = await run(rows, { program: PROGRAM, key: data.key });
  assert.equal(error, null);
  assert.deepEqual(requests, []);
  for (const { cells } of rows) {
    assert.equal(cells["Ember status"], "problem");
    assert.match(cells["Ember message"], /isn't a receipt link/);
  }
});

test("the same receipt on two submissions is pointed out", async () => {
  const rows = [row("one", link("verified")), row("two", `${link("verified")}?x=1`, { "Ember checked at": "2026-01-01" })];
  await run(rows);
  assert.match(rows[0].cells["Ember message"], /on another submission too: two\./);
  assert.equal(rows[1].cells["Ember status"], undefined, "already checked, so left alone");
});

test("with a record ID, only that submission is checked, even again", async () => {
  const rows = [row("one", link("verified"), { "Ember checked at": "2026-01-01" }), row("two", link("held"))];
  await run(rows, { recordId: "one" });
  assert.equal(rows[0].cells["Ember status"], "verified");
  assert.equal(rows[1].cells["Ember status"], undefined);
});

test("a busy or broken server is tried again, and old answers don't linger", async () => {
  const busy = () => new Response("slow down", { status: 429 });
  const down = () => Promise.reject(new Error("socket closed"));
  const moved = () => new Response(null, { status: 302, headers: { location: "https://evil.example/" } });
  for (const answer of [busy, down, moved]) {
    const rows = [row("one", link("verified"), { "Ember verified hours": 9 })];
    const { error } = await run(rows, { answer });
    assert.equal(error, null);
    assert.equal(rows[0].cells["Ember status"], "try again");
    assert.equal(rows[0].cells["Ember verified hours"], null);
    assert.equal(rows[0].cells["Ember checked at"], null);
    await run(rows);
    assert.equal(rows[0].cells["Ember status"], "verified");
  }
});

test("a long queue stays under Airtable's 50 fetches, and later runs finish it", async () => {
  const rows = Array.from({ length: 60 }, (_, i) => row(`r${i}`, link("private")));
  let runs = 0;
  for (; rows.some((r) => !r.cells["Ember checked at"]); runs++) {
    const { requests, error } = await run(rows, { program: PROGRAM, key: data.key });
    assert.equal(error, null);
    assert.ok(requests.length <= 50, `${requests.length} fetches`);
    assert.ok(runs < 5);
  }
  assert.equal(runs, 2);
});

test("setup mistakes stop the run with what to fix", async () => {
  const rows = [row("one", link("verified"))];
  const { "Ember holds": _, ...missing } = TYPES;
  assert.match((await run(rows, { types: missing })).error.message, /"Ember holds" \(long text\)/);
  assert.match((await run(rows, { types: { ...TYPES, "Ember AI hours": "singleLineText" } })).error.message, /"Ember AI hours" \(number\)/);
  assert.match((await run(rows, { program: PROGRAM })).error.message, /secret named EMBER_PROGRAM_KEY/);
  assert.match((await run(rows, { program: PROGRAM, key: `ember_pk_${"0".repeat(64)}` })).error.message, /doesn't know this program key/);
  assert.match((await run(rows, { program: PROGRAM, key: data.otherKey })).error.message, /isn't for this program/);
  assert.equal(rows[0].cells["Ember status"], undefined);
});
