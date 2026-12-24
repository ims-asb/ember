// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// The sample site: once with its sample data, once with a real Ember server.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { PROGRAM, seed, sendReceipt, startEmber } from "./ember.mjs";

const SITE = fileURLToPath(new URL("../sample-site/server.mjs", import.meta.url));

/** Every site a test started, so that a failed test can't leave one running. */
const sites = [];

/** Start the site and remember everything it says, to look for the key in. */
async function startSite(settings = {}) {
  const env = { PATH: process.env.PATH, PORT: "0", ORGANIZER_PASSWORD: "for-the-test", ...settings };
  const child = spawn(process.execPath, [SITE], { env });
  const gone = new Promise((r) => child.once("exit", r));
  sites.push(() => (child.kill(), gone));
  let seen = "";
  const url = await new Promise((resolve, reject) => {
    const listen = (d) => {
      seen += d;
      const at = /site[^:]*: (http:\S+)/.exec(seen)?.[1];
      if (at) resolve(at);
    };
    child.stdout.on("data", listen);
    child.stderr.on("data", listen);
    child.once("exit", () => reject(new Error(seen)));
  });
  const get = async (path, options = {}) => {
    const res = await fetch(url + path, { redirect: "manual", ...options });
    const text = await res.text();
    seen += JSON.stringify([...res.headers]) + text;
    return { status: res.status, text, location: res.headers.get("location"), headers: res.headers };
  };
  const post = (path, form = {}) => get(path, { method: "POST", body: new URLSearchParams(form) });
  return {
    get,
    post,
    submit: (receipt, name = "Sample Person", project = "Sample project") => post("/submit", { name, project, receipt }),
    organizers: (password = "for-the-test") =>
      get("/organizers", { headers: { authorization: `Basic ${Buffer.from(`x:${password}`).toString("base64")}` } }),
    everything: () => seen,
  };
}

let ember;
let data;
let site;
before(async () => {
  ember = await startEmber();
  data = await seed(ember);
  site = await startSite({ EMBER_SERVER: ember.base, EMBER_PROGRAM: PROGRAM, EMBER_PROGRAM_KEY: data.key });
});
after(async () => {
  await Promise.all(sites.map((stop) => stop()));
  await ember?.stop();
});

test("submit, see the result, and show up on the organizers' list", async () => {
  const sent = await site.submit(data.link("verified"), "Ada <b>", "Tide clock");
  assert.equal(sent.status, 303, sent.text);
  const status = await site.get(sent.location);
  assert.match(status.text, /<h1>Verified<\/h1>/);
  assert.match(status.text, /1h 30m verified of 1h 30m claimed/);
  assert.ok(status.text.includes("Ada &#60;b&#62;"));
  assert.ok(!status.text.includes("Sample data"), "real data isn't called sample data");

  const list = await site.organizers();
  assert.equal(list.status, 200);
  assert.match(list.text, /Ada &#60;b&#62;/);
  assert.match(list.text, /sample-ada/);
  assert.ok(list.text.includes(`${ember.base}/p/${PROGRAM}`));
  assert.equal((await site.get("/organizers")).status, 401);
  assert.equal((await site.organizers("wrong")).status, 401);
});

test("holds, releases and roster problems are explained", async () => {
  const held = await site.get((await site.submit(data.link("held"))).location);
  assert.match(held.text, /<h1>Held for a reviewer<\/h1>/);
  assert.match(held.text, /<li>Activity is unusually regular/);
  await site.submit(data.link("released"));
  await site.submit(data.link("offRoster"));
  const list = await site.organizers();
  assert.match(list.text, /Hold released<\/a>/);
  assert.match(list.text, /isn&#39;t on your program&#39;s roster/);
});

test("a stranger with someone's link sees only what a site with no key would show", async () => {
  // One of each decision, release and roster state the program can have.
  const review = (what, body) =>
    ember.call("POST", `/api/programs/${PROGRAM}/submissions/${data.ids[what]}/review`, data.key, { note: "Sample note", reviewer: "Sample Reviewer", ...body });
  await review("verified", { decision: "approve", approved_secs: 3_600 });
  await review("unverified", { decision: "reject" });
  const settings = { EMBER_SERVER: ember.base };
  const withKey = await startSite({ ...settings, EMBER_PROGRAM: PROGRAM, EMBER_PROGRAM_KEY: data.key });
  const noKey = await startSite(settings);
  for (const what of Object.keys(data.ids)) {
    const pages = [];
    for (const s of [withKey, noKey]) {
      const { location } = await s.submit(data.link(what), "A stranger");
      pages.push((await s.get(location)).text.replaceAll(location, ""));
    }
    assert.equal(pages[0], pages[1], what);
    assert.doesNotMatch(pages[0], /approved|rejected|released|roster|review list|Sample crew|Sample team|Sample note|secret-map/i, what);
  }
  // The same decisions do reach the organizers, so the pages above had something to hide.
  const list = (await withKey.organizers()).text;
  for (const seen of [/approved 1h/, /rejected/, /Hold released/, /on your program&#39;s roster/, /different project linked/, /secret-map/]) assert.match(list, seen);
});

test("a private project's name reaches the organizers only", async () => {
  const sent = await site.submit(data.link("private"));
  const status = await site.get(sent.location);
  assert.match(status.text, /<h1>Verified<\/h1>/);
  assert.ok(!status.text.includes("secret-map"));
  assert.match((await site.organizers()).text, /secret-map \(private\)/);
});

test("one receipt counts once, and bad links are sent back with the reason", async () => {
  await site.submit(data.link("verified"));
  const again = await site.submit(data.link("verified"));
  assert.equal(again.status, 409);
  assert.match(again.text, /already submitted/);
  const other = await site.submit(`https://evil.example/s/${data.ids.verified}`);
  assert.equal(other.status, 422);
  assert.match(other.text, /to another server/);
  assert.match(other.text, /value="Sample Person"/, "what they typed is kept");
  assert.equal((await site.submit("", "", "")).status, 422);
  assert.equal((await site.post("/submit", { name: "x".repeat(20_000) })).status, 413);
});

test("check again brings a new decision to the organizers' list, not to the submitter", async () => {
  const token = await ember.signup("sample-ivy");
  const { id: crew } = await ember.call("POST", `/api/programs/${PROGRAM}/crews`, data.key, { name: "Late crew", team: "Late" });
  await ember.call("PUT", `/api/programs/${PROGRAM}/crews/${crew}/members/sample-ivy`, data.key, { project: "late-entry" });
  const id = await sendReceipt(ember, token, "late-entry");
  const { location } = await site.submit(`${ember.base}/s/${id}`);
  await ember.call("POST", `/api/programs/${PROGRAM}/submissions/${id}/review`, data.key, {
    decision: "approve",
    approved_secs: 3_600,
    note: "Sample note for reviewers",
    reviewer: "Sample Reviewer",
  });
  await new Promise((r) => setTimeout(r, 3_100));
  assert.equal((await site.post(`${location}/check`)).status, 303);
  const status = await site.get(location);
  assert.doesNotMatch(status.text, /approved/);
  const row = (await site.organizers()).text.split("<tr>").find((r) => r.includes("sample-ivy"));
  assert.match(row, /approved 1h/);
});

test("every page forbids scripts and caching", async () => {
  for (const path of ["/", "/organizers", "/nope", "/style.css"]) {
    const { headers, text } = await site.get(path);
    assert.match(headers.get("content-security-policy"), /default-src 'none'/);
    assert.equal(headers.get("cache-control"), "no-store");
    assert.ok(!/<script/i.test(text));
  }
});

test("a key that doesn't work is the organizers' problem, not the visitor's", async () => {
  const wrong = await startSite({ EMBER_SERVER: ember.base, EMBER_PROGRAM: PROGRAM, EMBER_PROGRAM_KEY: data.otherKey });
  const { location } = await wrong.submit(data.link("verified"));
  const { text } = await wrong.get(location);
  assert.match(text, /<h1>Verified<\/h1>/);
  assert.ok(!/key/i.test(text));
  assert.match((await wrong.organizers()).text, /This program key isn&#39;t for this program/);
  assert.match(wrong.everything(), /failed: This program key isn't for this program/);
  assert.ok(!wrong.everything().includes(data.otherKey));
});

test("the program key never reached a page, a header or the site's own log", () => {
  assert.ok(site.everything().length > 10_000);
  assert.ok(!site.everything().includes(data.key));
  assert.ok(!site.everything().includes("ember_pk_"));
});

test("sample mode needs nothing set, and every page says it is sample data", async () => {
  const sample = await startSite();
  const home = await sample.get("/");
  const links = [...home.text.matchAll(/href="(\/\?receipt=[^"]+)"/g)].map((m) => decodeURIComponent(m[1].slice(10)));
  assert.equal(links.length, 8);
  const pages = [home];
  for (const link of links) {
    const { location, status, text } = await sample.submit(link);
    assert.equal(status, 303, text);
    pages.push(await sample.get(location));
  }
  pages.push(await sample.organizers(), await sample.get("/nope"), await sample.submit("no"));
  for (const p of pages) assert.match(p.text, /class="sample">Sample data\./);
  assert.ok(!sample.everything().includes("ember_pk_"));
});

test("the recorded sample data holds no key, and only made-up people", () => {
  const text = readFileSync(new URL("../sample-site/sample-data.json", import.meta.url), "utf8");
  assert.ok(!text.includes("ember_pk_"));
  const names = [...text.matchAll(/"username": "([^"]+)"/g)].map((m) => m[1]);
  assert.ok(names.length > 8 && names.every((n) => n.startsWith("sample-")));
});
