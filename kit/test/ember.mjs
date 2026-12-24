// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// Starts the real ember-server on a free port with a throwaway database, and
// fills it with made-up accounts and receipts, one for each status.

import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const REPO = fileURLToPath(new URL("../../", import.meta.url));
const HOUR = 3_600;

function serverBinary() {
  if (process.env.EMBER_SERVER_BIN) return process.env.EMBER_SERVER_BIN;
  const built = join(REPO, "target/debug/ember-server");
  if (!existsSync(built)) execFileSync("cargo", ["build", "-p", "ember-server"], { cwd: REPO, stdio: "inherit" });
  return built;
}

export function freePort() {
  return new Promise((resolve, reject) => {
    const probe = createServer();
    probe.once("error", reject);
    probe.listen(0, "127.0.0.1", () => {
      const { port } = /** @type {import("node:net").AddressInfo} */ (probe.address());
      probe.close(() => resolve(port));
    });
  });
}

export async function startEmber() {
  const bin = serverBinary();
  const dir = mkdtempSync(join(tmpdir(), "accept-ember-"));
  const port = await freePort();
  const base = `http://127.0.0.1:${port}`;
  const env = { ...process.env, EMBER_DB: join(dir, "ember.db"), EMBER_ADDR: `127.0.0.1:${port}`, EMBER_OPEN_SIGNUP: "1" };
  delete env.EMBER_PUBLIC_URL;
  delete env.FLY_APP_NAME;
  const child = spawn(bin, [], { env, stdio: "ignore" });
  const stop = async () => {
    if (child.exitCode === null) {
      const gone = new Promise((r) => child.once("exit", r));
      child.kill();
      await gone;
    }
    rmSync(dir, { recursive: true, force: true });
  };
  for (let i = 0; ; i++) {
    const up = await fetch(`${base}/healthz`).then((r) => r.ok, () => false);
    if (up) break;
    if (i > 200 || child.exitCode !== null) {
      await stop();
      throw new Error("ember-server did not start");
    }
    await new Promise((r) => setTimeout(r, 50));
  }

  const call = async (method, path, token, body) => {
    const res = await fetch(base + path, {
      method,
      headers: { ...(token && { authorization: `Bearer ${token}` }), ...(body && { "content-type": "application/json" }) },
      body: body && JSON.stringify(body),
    });
    const text = await res.text();
    if (!res.ok) throw new Error(`${method} ${path}: ${res.status} ${text}`);
    return text.startsWith("{") ? JSON.parse(text) : text;
  };
  return {
    base,
    stop,
    call,
    cli: (...args) => execFileSync(bin, args, { env, encoding: "utf8" }),
    signup: async (username) => (await call("POST", "/api/signup", null, { username })).token,
  };
}

const sha256 = (...parts) => {
  const h = createHash("sha256");
  for (const p of parts) h.update(p);
  return h.digest("hex");
};

/** Chain events the way ember-core's ledger does. */
function chain(events) {
  const entries = [];
  let prev = "0".repeat(64);
  events.forEach((event, seq) => {
    const count = Buffer.alloc(8);
    count.writeBigUInt64LE(BigInt(seq));
    const hash = sha256(count, prev, sha256(JSON.stringify(event)));
    entries.push({ seq, prev, hash, event });
    prev = hash;
  });
  return entries;
}

/**
 * A made-up log. `steady` puts an edit every 100 seconds, which Ember holds as
 * scripted. Otherwise the edits are uneven, with a prompt and an agent run
 * every so often so there is some AI time too.
 */
function log(project, from, secs, steady) {
  const event = (ts, kind, more) => ({ ts, project, tool: "claude-code", kind, ...more });
  const events = [];
  const start = parseInt(sha256(project).slice(0, 4), 16) % 9_973;
  let ts = from;
  for (let i = 0; ts < from + secs; i++) {
    if (steady) {
      events.push(event(ts, "human_edit"));
      ts += 100;
      continue;
    }
    // Counts from the project's name, so each log differs but never by the clock.
    const k = start + i * 37;
    if (i % 40 === 20) {
      events.push(event(ts, "prompt", { chars: 80 + (k % 90), words: 14 + (k % 17), generic: false }));
      ts += 600 + (k % 240);
      if (ts < from + secs) events.push(event(ts, "agent_stop"));
    } else {
      const diff = { added: 3 + ((k * 7) % 41), removed: (k * 3) % 17, bytes: 100 + ((k * 13) % 1_999) };
      events.push(event(ts, "human_edit", { diff }));
    }
    ts += 15 + ((k * k * 7 + 31 * k) % 100);
  }
  return chain(events);
}

/** Send a two-hour receipt that ends a few minutes ago. Returns its id. */
export async function sendReceipt(ember, token, project, { steady = false, synced = true, secs = 2 * HOUR } = {}) {
  const to = Math.floor(Date.now() / 1_000) - 300;
  const from = to - secs;
  const entries = log(project, from, secs, steady);
  if (synced) {
    await ember.call("POST", "/api/sync", token, {
      ledger_entries: entries.length,
      ledger_head: entries.at(-1).hash,
      days: [],
    });
  }
  const commits = [0, 1, 2].map((i) => ({
    hash: sha256(project, String(from + i)).slice(0, 40),
    time: from + Math.floor(((i + 1) * secs) / 4),
    subject: ["Sketch the page", "Save scores", "Fix the timer"][i],
  }));
  const sent = await ember.call("POST", "/api/submissions", token, {
    version: 3,
    project,
    from,
    to,
    entries,
    commits,
    // A little under what the log supports, so the claim itself isn't a hold.
    claimed_secs: steady ? 1_800 : 5_400,
    seals: [],
    device: "",
  });
  return sent.id;
}

export const PROGRAM = "sample-jam";

/** One receipt for each status, and a program whose roster has most of them. */
export async function seed(ember) {
  ember.cli("programs", "create", PROGRAM, "Sample Jam");
  ember.cli("programs", "create", "other-jam", "Other Jam");
  const keyOf = (slug) => /ember_pk_[0-9a-f]{64}/.exec(ember.cli("programs", "key", slug))[0];
  const key = keyOf(PROGRAM);
  const otherKey = keyOf("other-jam");

  const people = {
    verified: ["sample-ada", "tide-clock", {}],
    held: ["sample-bo", "pixel-garden", { steady: true }],
    released: ["sample-cy", "bus-times", { steady: true }],
    unverified: ["sample-dee", "recipe-box", { synced: false }],
    suspended: ["sample-eli", "quiz-night", {}],
    private: ["sample-fay", "secret-map", {}],
    offRoster: ["sample-gus", "moon-phase", {}],
  };
  const ids = {};
  const tokens = {};
  const crew = (await ember.call("POST", `/api/programs/${PROGRAM}/crews`, key, { name: "Sample crew", team: "Sample team" })).id;
  for (const [what, [username, project, options]] of Object.entries(people)) {
    tokens[what] = await ember.signup(username);
    if (what !== "offRoster") {
      await ember.call("PUT", `/api/programs/${PROGRAM}/crews/${crew}/members/${username}`, key, { project });
    }
    ids[what] = await sendReceipt(ember, tokens[what], project, options);
  }
  // Someone on the roster, with a receipt for a project the program didn't link.
  ids.otherProject = await sendReceipt(ember, tokens.unverified, "side-quest", { synced: false });

  await ember.call("PUT", "/api/projects/secret-map/visibility", tokens.private, { private: true });
  await ember.call("POST", `/api/programs/${PROGRAM}/submissions/${ids.released}/release`, key, {
    reason: "Watched the build video, the pace is real",
    reviewer: "Sample Reviewer",
  });
  ember.cli("users", "suspend", "sample-eli");
  return { ids, tokens, key, otherKey, link: (what) => `${ember.base}/s/${ids[what]}` };
}
