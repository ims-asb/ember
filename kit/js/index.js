// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// Check an Ember receipt from your own server. No dependencies.
//
// Two rules keep a program key safe, whatever link a submitter pastes in:
//   1. Every request goes to the `server` you set. A link only supplies an id.
//   2. Redirects are never followed.

/** @typedef {import("./index.d.ts").Receipt} Receipt */
/** @typedef {import("./index.d.ts").ProgramView} ProgramView */
/** @typedef {import("./index.d.ts").EmberErrorCode} EmberErrorCode */

const DAY = 86_400;
/** Receipts are capped at 16 MB on the server; the reply adds a little to that. */
const MAX_BYTES = 24 * 1024 * 1024;
/** When a receipt doesn't say which week it is for, look back this many weeks. */
const WEEKS_BACK = 4;

export class EmberError extends Error {
  /**
   * @param {EmberErrorCode} code
   * @param {string} message
   * @param {number | null} [retryAfterSecs]
   */
  constructor(code, message, retryAfterSecs = null) {
    super(message);
    /** @type {"EmberError"} */
    this.name = "EmberError";
    this.code = code;
    this.retryAfterSecs = retryAfterSecs;
    this.temporary = code === "rate_limited" || code === "unreachable";
  }
}

/** @param {string} server */
function originOf(server) {
  let url;
  try {
    url = new URL(server);
  } catch {
    throw new EmberError("config", "server must be a full address, like https://ember.example.org");
  }
  const local = ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);
  if (url.protocol !== "https:" && !(url.protocol === "http:" && local)) {
    throw new EmberError("config", "server must start with https:// (http:// only works for localhost)");
  }
  if (url.pathname !== "/" || url.search || url.hash || url.username || url.password) {
    throw new EmberError("config", "server must be only the address, with nothing after the host");
  }
  return url.origin;
}

/**
 * @param {string} linkOrId
 * @param {string} server
 * @returns {string}
 */
export function parseReceiptLink(linkOrId, server) {
  const origin = originOf(server);
  const text = typeof linkOrId === "string" ? linkOrId.trim() : "";
  if (/^[0-9a-f]{32}$/i.test(text)) return text.toLowerCase();
  const bad = new EmberError("bad_link", `That isn't a receipt link. It should look like ${origin}/s/ and then 32 letters and digits.`);
  if (text.length > 2_000 || !/^https?:\/\/[^\s\\]+$/i.test(text)) throw bad;
  let url;
  try {
    url = new URL(text);
  } catch {
    throw bad;
  }
  if (url.username || url.password) throw bad;
  if (url.origin !== origin) {
    throw new EmberError("wrong_server", `That link is to another server. This program takes receipts from ${origin}.`);
  }
  const id = /^\/(?:s|api\/submissions)\/([0-9a-f]{32})\/?$/i.exec(url.pathname)?.[1];
  if (!id) throw bad;
  return id.toLowerCase();
}

export class Ember {
  /** @type {string | null} */
  #key;
  #fetch;
  #timeoutMs;

  /** @param {import("./index.d.ts").EmberOptions} options */
  constructor({ server, program, programKey, timeoutMs = 20_000, fetch = globalThis.fetch }) {
    this.server = originOf(server);
    /** @type {string | null} */
    this.program = program || null;
    this.#key = programKey || null;
    this.#timeoutMs = timeoutMs;
    this.#fetch = fetch;
    if (typeof fetch !== "function") {
      throw new EmberError("config", "this runtime has no fetch: use Node 18 or newer, or pass one in");
    }
    if (Boolean(this.program) !== Boolean(this.#key)) {
      throw new EmberError("config", "program and programKey go together: set both, or neither");
    }
    if (this.program && !/^[a-z0-9][a-z0-9-]{1,39}$/.test(this.program)) {
      throw new EmberError("config", "program must be the slug: 2 to 40 of a-z, 0-9 and -");
    }
    // Checked here because a bad header value can end up quoted in fetch's own error.
    if (this.#key && !/^[\x21-\x7e]{8,200}$/.test(this.#key)) {
      throw new EmberError("config", "programKey has a space or another character a key never has");
    }
    if (this.#key && "document" in globalThis) {
      throw new EmberError("config", "a program key must never reach a browser: check receipts on your server");
    }
  }

  /**
   * @param {string} linkOrId
   * @returns {Promise<Receipt>}
   */
  async check(linkOrId) {
    const id = parseReceiptLink(linkOrId, this.server);
    const body = await this.#get(`/api/submissions/${id}`, false);
    const receipt = readPublic(body, id, this.server);
    if (this.program && receipt.status !== "suspended") {
      await this.#addProgram(receipt, this.program);
    } else if (this.program) {
      receipt.program = notListed(this.program, "not_found");
    }
    return receipt;
  }

  /**
   * Find the receipt on the program's review list and use its numbers.
   *
   * @param {Receipt} receipt
   * @param {string} slug
   */
  async #addProgram(receipt, slug) {
    const base = `/api/programs/${slug}`;
    for (const week of weeksToSearch(receipt)) {
      const list = await this.#get(`${base}/submissions?week=${week}`, true);
      if (!Array.isArray(list?.submissions)) throw badResponse();
      const row = list.submissions.find((/** @type {any} */ s) => s?.id === receipt.id);
      if (row) return useRow(receipt, slug, row);
    }
    const roster = await this.#get(`${base}/crews`, true);
    if (!Array.isArray(roster?.crews)) throw badResponse();
    const member = roster.crews
      .flatMap((/** @type {any} */ c) => c?.members ?? [])
      .find((/** @type {any} */ m) => m?.username === receipt.username);
    receipt.program = notListed(
      slug,
      !member
        ? "not_on_roster"
        : !member.project || (!receipt.private && member.project !== receipt.project)
          ? "other_project"
          : "not_found",
    );
  }

  /**
   * GET one JSON document from the configured server.
   *
   * @param {string} path
   * @param {boolean} withKey
   * @returns {Promise<any>}
   */
  async #get(path, withKey) {
    /** @type {Record<string, string>} */
    const headers = { accept: "application/json", "user-agent": "accept-ember/0.1" };
    if (withKey) headers.authorization = `Bearer ${this.#key}`;
    const stop = new AbortController();
    const timer = setTimeout(() => stop.abort(), this.#timeoutMs);
    try {
      // Called without `this`, which some runtimes insist on.
      const send = this.#fetch;
      const res = await send(this.server + path, { headers, redirect: "manual", signal: stop.signal });
      if (res.status !== 200) {
        stop.abort();
        throw refusal(res, withKey);
      }
      const text = await readCapped(res, stop);
      try {
        return JSON.parse(text);
      } catch {
        throw badResponse();
      }
    } catch (e) {
      if (e instanceof EmberError) throw e;
      // The original error is left out on purpose: it can hold the request.
      throw new EmberError("unreachable", `Couldn't reach ${this.server}. Try again in a little while.`);
    } finally {
      clearTimeout(timer);
    }
  }
}

/**
 * @param {Response} res
 * @param {boolean} withKey
 */
function refusal(res, withKey) {
  if (res.status === 429) {
    const secs = Number(res.headers.get("retry-after"));
    return new EmberError("rate_limited", "Ember is getting too many requests. Try again in a minute.", secs > 0 ? secs : 60);
  }
  if (withKey && (res.status === 401 || res.status === 403)) {
    return new EmberError(
      "bad_key",
      res.status === 401
        ? "Ember doesn't know this program key, or it was revoked."
        : "This program key isn't for this program.",
    );
  }
  if (res.status === 404) {
    return withKey
      ? new EmberError("bad_response", "This Ember server doesn't have the program pages this kit needs.")
      : new EmberError("not_found", "Ember has no receipt with that id. Was it deleted, or cut short when pasted?");
  }
  if (res.status >= 500) return new EmberError("unreachable", "Ember had a problem of its own. Try again in a little while.");
  return badResponse();
}

function badResponse() {
  return new EmberError("bad_response", "The server's answer wasn't an Ember receipt. Is the server address right?");
}

/**
 * @param {Response} res
 * @param {AbortController} stop
 */
async function readCapped(res, stop) {
  const reader = res.body?.getReader();
  if (!reader) return res.text();
  const decoder = new TextDecoder();
  let text = "";
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) return text + decoder.decode();
    size += value.byteLength;
    if (size > MAX_BYTES) {
      stop.abort();
      throw badResponse();
    }
    text += decoder.decode(value, { stream: true });
  }
}

/**
 * @param {any} v
 * @param {string} id
 * @param {string} server
 * @returns {Receipt}
 */
function readPublic(v, id, server) {
  if (v?.id !== id || typeof v.username !== "string") throw badResponse();
  /** @type {Receipt} */
  const receipt = {
    id,
    url: `${server}/s/${id}`,
    status: "suspended",
    username: v.username,
    project: "",
    private: false,
    submittedAt: null,
    window: null,
    time: { claimedSecs: 0, personSecs: 0, aiAloneSecs: 0, verifiedSecs: 0 },
    holds: [],
    notes: [],
    program: null,
  };
  if (v.suspended === true) return receipt;
  const r = v.review;
  if (!r || typeof v.held !== "boolean" || typeof v.project !== "string") throw badResponse();
  receipt.project = v.project;
  receipt.private = v.private === true;
  receipt.submittedAt = date(v.created_at);
  // `receipt` is null when the project, or one its time was moved from, is private.
  const from = date(v.receipt?.from);
  const to = date(v.receipt?.to);
  if (from && to) receipt.window = { from, to };
  receipt.time = {
    claimedSecs: secs(r.claimed_secs),
    personSecs: secs(r.recomputed_secs),
    aiAloneSecs: secs(r.agent_alone_secs),
    verifiedSecs: secs(v.verified_secs),
  };
  receipt.holds = strings(r.flags);
  receipt.notes = strings(r.notes ?? []);
  receipt.status = v.held ? "held" : receipt.time.verifiedSecs > 0 ? "verified" : "unverified";
  return receipt;
}

/**
 * @param {Receipt} receipt
 * @param {string} slug
 * @param {any} row
 */
function useRow(receipt, slug, row) {
  if (typeof row.held !== "boolean" || !["pending", "approved", "rejected"].includes(row.state)) throw badResponse();
  const releasedAt = date(row.released_at);
  receipt.project = typeof row.project === "string" ? row.project : receipt.project;
  receipt.time.verifiedSecs = secs(row.verified_secs);
  receipt.holds = strings(row.flags);
  receipt.notes = strings(row.notes);
  receipt.status = row.held
    ? "held"
    : releasedAt
      ? "released"
      : receipt.time.verifiedSecs > 0
        ? "verified"
        : "unverified";
  receipt.program = {
    slug,
    listed: true,
    notListedBecause: null,
    state: row.state,
    approvedSecs: row.state === "approved" ? secs(row.decision?.approved_secs) : null,
    canRelease: row.can_release === true,
    releasedAt,
    crew: typeof row.crew === "string" ? row.crew : null,
    team: typeof row.team === "string" ? row.team : null,
  };
}

/**
 * @param {string} slug
 * @param {ProgramView["notListedBecause"]} why
 * @returns {ProgramView}
 */
function notListed(slug, why) {
  return {
    slug,
    listed: false,
    notListedBecause: why,
    state: null,
    approvedSecs: null,
    canRelease: false,
    releasedAt: null,
    crew: null,
    team: null,
  };
}

/**
 * Dates (YYYY-MM-DD) in each week to ask the review list for. The list goes by
 * the week a receipt's window ends in. When that isn't known, start from the
 * day it was sent and go back.
 *
 * @param {Receipt} receipt
 */
function weeksToSearch(receipt) {
  const day = (/** @type {number} */ ms) => new Date(ms).toISOString().slice(0, 10);
  if (receipt.window) return [day(receipt.window.to.getTime())];
  const sent = receipt.submittedAt?.getTime() ?? Date.now();
  return Array.from({ length: WEEKS_BACK + 1 }, (_, i) => day(sent - i * 7 * DAY * 1_000));
}

/** @param {unknown} v */
function secs(v) {
  if (typeof v !== "number" || !Number.isFinite(v)) throw badResponse();
  return v;
}

/** @param {unknown} v */
function strings(v) {
  if (!Array.isArray(v) || !v.every((s) => typeof s === "string")) throw badResponse();
  return /** @type {string[]} */ (v);
}

/** @param {unknown} v Unix seconds. */
function date(v) {
  const d = typeof v === "number" ? new Date(v * 1_000) : null;
  return d && !Number.isNaN(d.getTime()) ? d : null;
}

/** @param {number} secs */
export function duration(secs) {
  const mins = Math.floor(Math.max(0, secs) / 60);
  const h = Math.floor(mins / 60);
  const m = mins % 60;
  if (h === 0) return `${m}m`;
  return m === 0 ? `${h}h` : `${h}h ${m}m`;
}

/** @param {number} secs */
export function hours(secs) {
  return Math.round(secs / 36) / 100;
}

/** @param {Receipt} r */
export function statusText(r) {
  const verified = duration(r.time.verifiedSecs);
  const claimed = duration(r.time.claimedSecs);
  switch (r.status) {
    case "verified":
      return `${verified} verified of ${claimed} claimed.`;
    case "released":
      return `Hold released by your program: ${verified} verified of ${claimed} claimed.`;
    case "held":
      return `Held: a reviewer needs to look before any of the ${claimed} claimed can count.`;
    case "unverified":
      return `No holds, but none of the ${claimed} claimed is verified. The notes say why.`;
    case "suspended":
      return "This Ember account is suspended, so its receipts are hidden.";
  }
}
