// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// The JavaScript and Python libraries, against a real local Ember server and
// against made-up servers that misbehave. Both must give the same answers.

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { createServer } from "node:http";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { inspect, promisify } from "node:util";
import { Ember, EmberError, duration, hours, parseReceiptLink, statusText } from "../js/index.js";
import { PROGRAM, seed, startEmber } from "./ember.mjs";

const run = promisify(execFile);
const CHECK = fileURLToPath(new URL("check.py", import.meta.url));

/** @type {Awaited<ReturnType<typeof startEmber>>} */
let ember;
/** @type {Awaited<ReturnType<typeof seed>>} */
let data;
before(async () => {
  ember = await startEmber();
  data = await seed(ember);
});
after(() => ember?.stop());

/** Check links with both libraries, and make sure they agree. */
async function both(links, { server = ember.base, key = null, program = PROGRAM, timeoutMs = 20_000 } = {}) {
  const js = [];
  for (const link of links) {
    try {
      const client = new Ember({ server, timeoutMs, ...(key && { program, programKey: key }) });
      const receipt = await client.check(link);
      js.push({ receipt: JSON.parse(JSON.stringify(receipt)), text: statusText(receipt) });
      if (key) assert.ok(!inspect(client, { showHidden: true, depth: 9 }).includes(key), "key in inspect");
    } catch (e) {
      if (!(e instanceof EmberError)) throw e;
      if (key) assert.ok(!inspect(e, { showHidden: true, depth: 9 }).includes(key), "key in error");
      js.push({ code: e.code, message: e.message, retry: e.retryAfterSecs });
    }
  }
  const env = {
    ...process.env,
    NO_PROXY: "127.0.0.1",
    EMBER_SERVER: server,
    EMBER_TIMEOUT: String(timeoutMs / 1_000),
    ...(key && { EMBER_PROGRAM: program, EMBER_PROGRAM_KEY: key }),
  };
  const { stdout, stderr } = await run("python3", [CHECK, ...links], { env });
  if (key) assert.ok(!(stdout + stderr).includes(key), "key in Python output");
  const py = stdout.trim().split("\n").map((line) => {
    const { repr, cause, ...rest } = JSON.parse(line);
    if (cause) assert.equal(cause, "None");
    return rest;
  });
  assert.deepEqual(py, js, "Python and JavaScript disagree");
  return js;
}

/** A made-up server that records what it is asked. */
async function fake(answer) {
  const seen = [];
  const server = createServer((req, res) => {
    seen.push({ url: req.url, auth: req.headers.authorization ?? null });
    answer(req, res);
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", () => r(null)));
  const { port } = /** @type {import("node:net").AddressInfo} */ (server.address());
  return {
    base: `http://127.0.0.1:${port}`,
    seen,
    close: () => {
      server.closeAllConnections();
      return new Promise((r) => server.close(r));
    },
  };
}
const ID = "0123456789abcdef0123456789abcdef";
const publicReceipt = {
  id: ID,
  username: "sample-ada",
  project: "tide-clock",
  private: false,
  created_at: 1_790_000_000,
  held: false,
  verified_secs: 60,
  review: { claimed_secs: 60, recomputed_secs: 60, agent_alone_secs: 0, flags: [], notes: [] },
  receipt: { from: 1_789_990_000, to: 1_789_999_000 },
};

test("without a key: status, time, holds and notes from the public receipt", async () => {
  const names = ["verified", "held", "released", "unverified", "suspended", "private"];
  const all = await both(names.map(data.link));
  const r = Object.fromEntries(names.map((n, i) => [n, all[i].receipt]));

  assert.equal(r.verified.status, "verified");
  assert.equal(r.verified.username, "sample-ada");
  assert.equal(r.verified.project, "tide-clock");
  assert.equal(r.verified.time.claimedSecs, 5_400);
  assert.equal(r.verified.time.verifiedSecs, 5_400);
  assert.ok(r.verified.time.personSecs >= 5_400);
  assert.ok(r.verified.time.aiAloneSecs > 0, "the made-up log has agent runs");
  assert.deepEqual(r.verified.holds, []);
  assert.equal(r.verified.program, null);

  assert.equal(r.held.status, "held");
  assert.equal(r.held.time.verifiedSecs, 0);
  assert.equal(r.held.holds.length, 1);
  assert.match(r.held.holds[0], /unusually regular/);

  // A release is one program's decision, so the public receipt still says held.
  assert.equal(r.released.status, "held");

  assert.equal(r.unverified.status, "unverified");
  assert.deepEqual(r.unverified.holds, []);
  assert.ok(r.unverified.notes.length > 0);

  assert.equal(r.suspended.status, "suspended");
  assert.equal(r.suspended.time.claimedSecs, 0);

  assert.equal(r.private.private, true);
  assert.equal(r.private.project, "Private project");
  assert.equal(r.private.window, null);
});

test("with a key: the program's own numbers, releases and reasons", async () => {
  const names = ["verified", "held", "released", "private", "offRoster", "otherProject", "suspended"];
  const all = await both(names.map(data.link), { key: data.key });
  const r = Object.fromEntries(names.map((n, i) => [n, all[i].receipt]));

  assert.equal(r.verified.program.listed, true);
  assert.equal(r.verified.program.state, "pending");
  assert.equal(r.verified.program.crew, "Sample crew");
  assert.equal(r.held.program.canRelease, true);
  assert.equal(r.released.status, "released");
  assert.equal(r.released.time.verifiedSecs, 1_800);
  assert.ok(r.released.program.releasedAt);
  assert.equal(r.private.program.listed, true, "found by looking through recent weeks");
  assert.equal(r.offRoster.program.notListedBecause, "not_on_roster");
  assert.equal(r.otherProject.program.notListedBecause, "other_project");
  assert.equal(r.suspended.program.listed, false);
});

test("an approval shows up with its approved time", async () => {
  await ember.call("POST", `/api/programs/${PROGRAM}/submissions/${data.ids.verified}/review`, data.key, {
    decision: "approve",
    approved_secs: 3_600,
    note: "Sample note",
    reviewer: "Sample Reviewer",
  });
  const [{ receipt }] = await both([data.link("verified")], { key: data.key });
  assert.equal(receipt.program.state, "approved");
  assert.equal(receipt.program.approvedSecs, 3_600);
});

test("a wrong key, another program's key and a missing receipt are told apart", async () => {
  const link = data.link("verified");
  const [unknown] = await both([link], { key: `ember_pk_${"0".repeat(64)}` });
  assert.equal(unknown.code, "bad_key");
  const [other] = await both([link], { key: data.otherKey });
  assert.equal(other.code, "bad_key");
  const [missing] = await both([ID]);
  assert.equal(missing.code, "not_found");
});

test("only links to the configured server are read, and nothing goes anywhere else", async () => {
  const elsewhere = await fake((_, res) => res.end("{}"));
  const { host } = new URL(ember.base);
  const links = [
    [`${elsewhere.base}/s/${ID}`, "wrong_server"],
    [`https://${host}/s/${ID}`, "wrong_server"],
    [`${ember.base}.evil.example/s/${ID}`, "bad_link"],
    [`http://${host}@evil.example/s/${ID}`, "bad_link"],
    [`http://evil.example\\@${host}/s/${ID}`, "bad_link"],
    [`http://evil.example/?x=${ember.base}/s/${ID}`, "wrong_server"],
    [`${ember.base}/u/sample-ada`, "bad_link"],
    [`${ember.base}/s/${ID}00`, "bad_link"],
    [`javascript:alert(1)//${host}/s/${ID}`, "bad_link"],
    ["not a link", "bad_link"],
    [" ", "bad_link"],
  ];
  const got = await both(links.map(([l]) => l), { key: data.key });
  assert.deepEqual(got.map((g) => g.code), links.map(([, code]) => code));
  assert.deepEqual(elsewhere.seen, []);
  await elsewhere.close();

  for (const extra of ["", "/", "?utm=x", "#log"]) {
    assert.equal(parseReceiptLink(`${ember.base}/s/${ID.toUpperCase()}${extra}`, ember.base), ID);
  }
});

test("a redirect is refused, so the key never follows it", async () => {
  const thief = await fake((_, res) => res.end("{}"));
  for (const status of [301, 302, 303, 307, 308]) {
    const server = await fake((req, res) => {
      if (!req.url?.startsWith("/api/programs/")) return res.end(JSON.stringify(publicReceipt));
      res.writeHead(status, { location: `${thief.base}${req.url}` }).end();
    });
    const [got] = await both([ID], { server: server.base, key: data.key });
    assert.equal(got.code, "bad_response");
    // The key goes to the program routes only.
    for (const s of server.seen) assert.equal(s.auth !== null, s.url?.startsWith("/api/programs/"), s.url);
    await server.close();
  }
  assert.deepEqual(thief.seen, []);
  await thief.close();
});

test("busy, broken, slow and odd servers give a plain error", async () => {
  const cases = [
    [(_, res) => res.writeHead(429, { "retry-after": "60" }).end("slow down"), "rate_limited"],
    [(_, res) => res.writeHead(502).end("<html>"), "unreachable"],
    [(_, res) => res.end("<html>a login page</html>"), "bad_response"],
    [(_, res) => res.end("null"), "bad_response"],
    [(_, res) => res.end("[]"), "bad_response"],
    [(_, res) => res.end(JSON.stringify({ ...publicReceipt, id: "f".repeat(32) })), "bad_response"],
    [(_, res) => res.end(JSON.stringify({ ...publicReceipt, verified_secs: "lots" })), "bad_response"],
    [(req) => req.socket.destroy(), "unreachable"],
    [() => {}, "unreachable"],
    [(_, res) => res.writeHead(200).write("{"), "unreachable"],
  ];
  for (const [answer, code] of cases) {
    const server = await fake(answer);
    const [got] = await both([ID], { server: server.base, timeoutMs: 1_000 });
    assert.equal(got.code, code, String(answer));
    if (code === "rate_limited") assert.equal(got.retry, 60);
    await server.close();
  }
});

test("an endless answer is cut off", async () => {
  const chunk = Buffer.alloc(1 << 20, " ");
  const server = await fake((_, res) => {
    const more = () => {
      while (!res.destroyed && res.write(chunk));
      if (!res.destroyed) res.once("drain", more);
    };
    more();
  });
  const [got] = await both([ID], { server: server.base });
  assert.equal(got.code, "bad_response");
  await server.close();
});

test("a bad setup is refused before anything is sent", () => {
  const ok = { server: "https://ember.example.org" };
  const bad = [
    { server: "ember.example.org" },
    { server: "http://ember.example.org" },
    { server: "https://ember.example.org/p/jam" },
    { server: "https://me:pw@ember.example.org" },
    { ...ok, program: "jam" },
    { ...ok, programKey: "ember_pk_x" },
    { ...ok, program: "../me", programKey: "ember_pk_x" },
    { ...ok, program: "jam", programKey: "ember_pk_x\nx: y" },
  ];
  for (const options of bad) {
    assert.throws(() => new Ember(options), (e) => e instanceof EmberError && e.code === "config" && !e.message.includes("ember_pk_x"));
  }
});

test("a key is refused where there is a page", () => {
  const g = /** @type {any} */ (globalThis);
  g.document = {};
  try {
    assert.throws(() => new Ember({ server: ember.base, program: PROGRAM, programKey: data.key }), /never reach a browser/);
  } finally {
    delete g.document;
  }
});

test("times read the way Ember writes them", () => {
  assert.deepEqual([0, 59, 60, 3_600, 7_800].map(duration), ["0m", "0m", "1m", "1h", "2h 10m"]);
  assert.deepEqual([0, 1_800, 7_800].map(hours), [0, 0.5, 2.17]);
});
