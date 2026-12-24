// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// The GitHub Action, run the way a runner starts it, with a stand-in for
// GitHub's API and a real Ember server. This does not prove it runs on GitHub.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { seed, sendReceipt, startEmber } from "./ember.mjs";

const MAIN = fileURLToPath(new URL("../action/main.mjs", import.meta.url));
const TOKEN = "ghs_canary_token_for_the_test";
const SHA = "a".repeat(40);

let ember;
let data;
before(async () => {
  ember = await startEmber();
  data = await seed(ember);
});
after(() => ember?.stop());

/** Run the action on a made-up pull request. */
async function run({ body = "", patches = [], comments = [], inputs = {}, event = "workflow_run", sha = SHA, readOnly = false }) {
  const calls = [];
  const pull = { number: 7, body, head: { sha: SHA } };
  const gh = createServer(async (req, res) => {
    let text = "";
    for await (const chunk of req) text += chunk;
    const url = new URL(req.url ?? "", "http://x");
    const path = url.pathname.replace("/repos/sample/submissions", "");
    calls.push({ method: req.method, path, query: url.search, body: text && JSON.parse(text) });
    assert.equal(req.headers.authorization, `Bearer ${TOKEN}`);
    const reply = (v, status = 200) => res.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(v));
    if (req.method !== "GET") return readOnly ? reply({}, 403) : reply({}, 201);
    if (path === "/pulls") return reply([pull]);
    if (path === "/pulls/7") return reply(pull);
    if (path === "/pulls/7/files") return reply(patches.map((patch) => ({ patch })));
    if (path === "/issues/7/comments") return reply(comments);
    reply({}, 404);
  });
  await new Promise((r) => gh.listen(0, "127.0.0.1", () => r(null)));
  const dir = mkdtempSync(join(tmpdir(), "accept-ember-action-"));
  const file = (name, text = "") => (writeFileSync(join(dir, name), text), join(dir, name));
  const events = {
    workflow_run: { workflow_run: { head_sha: sha, head_branch: "my entry", head_repository: { owner: { login: "someone" } } } },
    pull_request: { pull_request: { number: 7 } },
    push: {},
  };
  const env = {
    PATH: process.env.PATH,
    GITHUB_API_URL: `http://127.0.0.1:${gh.address().port}`,
    GITHUB_REPOSITORY: "sample/submissions",
    GITHUB_EVENT_PATH: file("event.json", JSON.stringify(events[event])),
    GITHUB_OUTPUT: file("output"),
    GITHUB_STEP_SUMMARY: file("summary"),
    "INPUT_SERVER": ember.base,
    "INPUT_GITHUB-TOKEN": TOKEN,
    ...Object.fromEntries(Object.entries(inputs).map(([k, v]) => [`INPUT_${k.toUpperCase()}`, v])),
  };
  const child = spawn(process.execPath, [MAIN], { env });
  let log = "";
  child.stdout.on("data", (d) => (log += d));
  child.stderr.on("data", (d) => (log += d));
  const code = await new Promise((r) => child.on("close", r));
  gh.close();
  const outputs = {};
  for (const [, name, , value] of readFileSync(env.GITHUB_OUTPUT, "utf8").matchAll(/^(\w+)<<(\S+)\n([\s\S]*?)\n\2$/gm)) outputs[name] = value;
  const summary = readFileSync(env.GITHUB_STEP_SUMMARY, "utf8");
  rmSync(dir, { recursive: true });
  const writes = calls.filter((c) => c.method !== "GET");
  assert.ok(!(log + summary + JSON.stringify([outputs, writes])).includes(TOKEN), "token left the action");
  return { code, log, outputs, summary, calls, writes, comment: writes[0]?.body.body };
}

test("a submission from a fork gets a comment with the receipt's result", async () => {
  const r = await run({ body: `My clock!\n\nReceipt: ${data.link("verified")}` });
  assert.equal(r.code, 0, r.log);
  assert.equal(r.outputs.status, "verified");
  assert.equal(JSON.parse(r.outputs.receipts)[0].username, "sample-ada");
  assert.equal(r.calls[0].query, "?state=open&per_page=100&head=someone%3Amy%20entry");
  assert.equal(r.writes.length, 1);
  assert.equal(r.writes[0].path, "/issues/7/comments");
  assert.match(r.comment, /### Ember receipt: Verified/);
  assert.match(r.comment, /1h 30m verified of 1h 30m claimed\./);
  assert.match(r.comment, /\| 1h 30m \| 1h 30m \| \d+h( \d+m)? \| \d+m \|/);
  assert.match(r.comment, /account `sample-ada`, project `tide-clock`/);
  assert.ok(r.comment.includes(`[Open the receipt](${data.link("verified")})`));
  assert.equal(r.summary.trim(), r.comment);
});

test("holds are listed, and the worst of several receipts is the status", async () => {
  const r = await run({ body: `${data.link("verified")} and ${data.link("held")}` });
  assert.equal(r.outputs.status, "held");
  assert.match(r.comment, /\*\*Holds\*\*\n\n- `Activity is unusually regular/);
  assert.equal(JSON.parse(r.outputs.receipts).length, 2);
});

test("a link in an added line counts, and one in a removed line doesn't", async () => {
  const patches = [`@@ -1 +1 @@\n-${data.link("held")}\n+ember: "${data.link("verified")}"`];
  assert.equal((await run({ patches })).outputs.status, "verified");
  assert.equal((await run({ patches, inputs: { "look-in-files": "false" } })).outputs.status, "missing");
});

test("links to other servers are not opened or repeated", async () => {
  const asked = [];
  const other = createServer((req, res) => (asked.push(req.url), res.end("{}")));
  await new Promise((r) => other.listen(0, "127.0.0.1", () => r(null)));
  const id = data.ids.verified;
  const body = `http://127.0.0.1:${other.address().port}/s/${id} http://127.0.0.1.evil.example/s/${id} http://me@${new URL(ember.base).host}/s/${id}`;
  const r = await run({ body });
  other.close();
  assert.deepEqual(asked, []);
  assert.equal(r.outputs.status, "missing");
  assert.match(r.comment, /3 receipt links point to other servers and weren't opened/);
  assert.ok(!r.comment.includes(id) && !r.comment.includes("evil"));
});

test("a template's hidden example link is ignored", async () => {
  const r = await run({ body: `<!-- like ${data.link("held")} -->` });
  assert.equal(r.outputs.status, "missing");
  assert.match(r.comment, /none found/);
  const quiet = await run({ inputs: { "comment-when-missing": "false" } });
  assert.equal(quiet.writes.length, 0);
});

test("a huge description made to be slow is still read quickly", async () => {
  const size = 800_000;
  const fill = (part) => part.repeat(size / part.length);
  const slow = ["<!--", "<!-- --", "<!-->", "http://", "http://a/s/", `http://a/s/${"0".repeat(31)}`, "https://a.", " ", "\u200b\n"];
  const link = data.link("verified");
  await Promise.all(
    slow.map(async (part) => {
      const started = Date.now();
      const r = await run({ body: `${link} ${fill(part)}` });
      assert.equal(r.outputs.status, "verified", `${JSON.stringify(part)} ${r.log}`);
      // The regex this replaced took over 30 seconds.
      assert.ok(Date.now() - started < 10_000, JSON.stringify(part));
    }),
  );
  const mixed = await run({ body: `<!-- ${data.link("held")} --> ${link} <!-- never closed` });
  assert.equal(mixed.outputs.status, "verified");
});

test("a project name can't add links, mentions, HTML or workflow commands", async () => {
  const token = await ember.signup("sample-hal");
  const project = "x` @octocat ![a](http://evil.example/a.png) <img src=x> #1";
  const id = await sendReceipt(ember, token, project);
  const r = await run({ body: `${ember.base}/s/${id}` });
  assert.equal(r.code, 0, r.log);
  const line = r.comment.split("\n").find((l) => l.includes("octocat"));
  assert.ok(line.includes("project `x' @octocat ![a](http://evil.example/a.png) <img src=x> #1`."), line);
  assert.equal(line.split("`").length, 5, "the code spans stay closed");
  assert.ok(!r.log.includes("octocat"));
});

test("only the bot's own earlier comment is updated", async () => {
  const fakes = [
    { id: 1, user: { type: "User" }, body: "<!-- accept-ember --> mine" },
    { id: 2, user: { type: "Bot" }, body: "Something else" },
  ];
  const body = data.link("verified");
  const first = await run({ body, comments: fakes });
  assert.deepEqual(first.writes.map((w) => w.method), ["POST"]);
  const old = { id: 3, user: { type: "Bot" }, body: "<!-- accept-ember --> old" };
  const second = await run({ body, comments: [...fakes, old] });
  assert.deepEqual(second.writes.map((w) => [w.method, w.path]), [["PATCH", "/issues/comments/3"]]);
  const third = await run({ body, comments: [...fakes, { ...old, body: first.comment }] });
  assert.equal(third.writes.length, 0, "nothing changed, so nothing is written");
});

test("with a read-only token the result goes in the job summary", async () => {
  const r = await run({ body: data.link("verified"), event: "pull_request", readOnly: true });
  assert.equal(r.code, 0, r.log);
  assert.match(r.log, /::warning::This run isn't allowed to comment/);
  assert.match(r.summary, /Verified/);
});

test("fail-on decides when the check fails", async () => {
  const held = { body: data.link("held") };
  assert.equal((await run(held)).code, 0);
  assert.equal((await run({ ...held, inputs: { "fail-on": "problem" } })).code, 0);
  assert.equal((await run({ ...held, inputs: { "fail-on": "held" } })).code, 1);
  assert.equal((await run({ inputs: { "fail-on": "problem" } })).code, 1);
  assert.equal((await run({ inputs: { "fail-on": "sometimes" } })).code, 1);
});

test("a deleted receipt, a moved branch and a wrong event are said plainly", async () => {
  const gone = await run({ body: `${ember.base}/s/${"0".repeat(32)}` });
  assert.equal(gone.outputs.status, "problem");
  assert.match(gone.comment, /no receipt with that id/);
  const moved = await run({ body: data.link("verified"), sha: "b".repeat(40) });
  assert.equal(moved.code, 0);
  assert.equal(moved.writes.length, 0);
  const push = await run({ event: "push" });
  assert.equal(push.code, 1);
  assert.match(push.log, /^::error::Run this on pull_request/);
});
