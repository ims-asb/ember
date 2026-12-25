// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// A small submission site that takes Ember receipts, from form to organizer
// list. It is an example to copy from, not something to put online as it is:
// submissions live in memory and are gone when it stops.
//
//   node sample-site/server.mjs
//
// With nothing set it uses made-up data. To use a real Ember server, set
// EMBER_SERVER, and for your program's own view EMBER_PROGRAM and
// EMBER_PROGRAM_KEY, in the environment.

import { createHash, randomBytes, timingSafeEqual } from "node:crypto";
import { createServer } from "node:http";
import { Ember, EmberError } from "../js/index.js";
import { STYLE, formPage, messagePage, organizersPage, statusPage } from "./pages.mjs";
import { startStandIn } from "./stand-in.mjs";

/** @typedef {import("./pages.mjs").Submission} Submission */

const env = process.env;
const standIn = env.EMBER_SERVER ? null : await startStandIn();
const server = standIn?.origin ?? env.EMBER_SERVER ?? "";
/** What anyone can see. The submitter's page is made from this alone. */
const everyone = new Ember({ server });
/** The program's own view, for the organizers' list only. */
const organizers = standIn
  ? new Ember({ server, program: standIn.slug, programKey: standIn.key })
  : new Ember({ server, program: env.EMBER_PROGRAM, programKey: env.EMBER_PROGRAM_KEY });
const site = { sample: standIn !== null, server: everyone.server, program: organizers.program, links: standIn?.links ?? [] };
const password = env.ORGANIZER_PASSWORD || randomBytes(9).toString("base64url");

/** @type {Map<string, Submission>} */
const submissions = new Map();

/** At most this many checks a minute, so visitors can't use up the program's limit on Ember. */
const CHECKS_PER_MINUTE = 30;
/** @type {number[]} */
let recentChecks = [];

/** Check a link on this server, the public way. The browser only ever sees the finished page. */
async function check(/** @type {string} */ link) {
  const now = Date.now();
  recentChecks = recentChecks.filter((t) => now - t < 60_000);
  if (recentChecks.length >= CHECKS_PER_MINUTE) {
    throw new EmberError("rate_limited", "Lots of people are submitting right now. Try again in a minute.");
  }
  recentChecks.push(now);
  return everyone.check(link);
}

/** Add the program's own view, for the organizers. The submitter isn't told if it fails. */
async function addProgramView(/** @type {Submission} */ s) {
  if (!organizers.program || !s.receipt) return;
  try {
    s.forOrganizers = await organizers.check(s.receipt.id);
    s.organizerProblem = null;
  } catch (e) {
    if (!(e instanceof EmberError)) throw e;
    console.error(`Ember check for the organizers failed: ${e.message}`);
    s.forOrganizers = null; // an old answer would look like today's
    s.organizerProblem = `Your program's own view couldn't be read: ${e.message}`;
  }
}

/** What to tell a visitor. A setup mistake is for the organizers, not for them. */
function explain(/** @type {unknown} */ e) {
  if (!(e instanceof EmberError)) throw e;
  if (e.code === "bad_response") {
    console.error(`Ember check failed: ${e.message}`);
    return { save: true, text: "We couldn't check the receipt because of a problem on our side." };
  }
  return { save: e.temporary, text: e.message };
}

async function submit(/** @type {URLSearchParams} */ form) {
  const values = Object.fromEntries(["name", "project", "receipt"].map((k) => [k, (form.get(k) ?? "").trim().slice(0, 300)]));
  /** @type {Record<string, string>} */
  const errors = {};
  if (!values.name) errors.name = "Enter your name.";
  if (!values.project) errors.project = "Enter your project's name.";
  if (!values.receipt) errors.receipt = "Paste your receipt link.";
  if (Object.keys(errors).length) return { status: 422, body: formPage(site, values, errors) };

  let receipt = null;
  let problem = null;
  try {
    receipt = await check(values.receipt);
  } catch (e) {
    const { save, text } = explain(e);
    if (!save) return { status: 422, body: formPage(site, values, { receipt: text }) };
    problem = text;
  }
  if (receipt && [...submissions.values()].some((s) => s.receipt?.id === receipt.id)) {
    return { status: 409, body: formPage(site, values, { receipt: "This receipt was already submitted. Each one counts once." }) };
  }
  const token = randomBytes(16).toString("hex");
  /** @type {Submission} */
  const s = {
    token,
    name: values.name,
    project: values.project,
    link: values.receipt,
    receipt,
    problem,
    forOrganizers: null,
    organizerProblem: null,
    checkedAt: Date.now(),
  };
  submissions.set(token, s);
  await addProgramView(s);
  return { status: 303, location: `/submission/${token}` };
}

async function checkAgain(/** @type {Submission} */ s) {
  // A few seconds apart is enough. A faster press just shows the page again.
  if (Date.now() - s.checkedAt < 3_000) return;
  s.checkedAt = Date.now();
  try {
    const receipt = await check(s.link);
    if ([...submissions.values()].some((o) => o !== s && o.receipt?.id === receipt.id)) {
      s.problem = "This receipt is already on another submission.";
      return;
    }
    s.receipt = receipt;
    s.problem = null;
    await addProgramView(s);
  } catch (e) {
    s.problem = explain(e).text;
  }
}

function isOrganizer(/** @type {string | undefined} */ header) {
  const given = Buffer.from((header ?? "").replace(/^Basic /, ""), "base64").toString().replace(/^[^:]*:/, "");
  const digest = (/** @type {string} */ s) => createHash("sha256").update(s).digest();
  return timingSafeEqual(digest(given), digest(password));
}

async function readForm(/** @type {import("node:http").IncomingMessage} */ req) {
  let text = "";
  for await (const chunk of req) {
    text += chunk;
    if (text.length > 10_000) return null;
  }
  return new URLSearchParams(text);
}

/** @returns {Promise<{ status: number, body?: string, location?: string, headers?: Record<string, string> }>} */
async function answer(/** @type {import("node:http").IncomingMessage} */ req) {
  const url = new URL(req.url ?? "/", "http://site");
  const route = `${req.method} ${url.pathname}`;
  if (route === "GET /") return { status: 200, body: formPage(site, { receipt: url.searchParams.get("receipt") ?? "" }) };
  if (route === "GET /style.css") return { status: 200, body: STYLE, headers: { "content-type": "text/css" } };
  if (route === "POST /submit") {
    const form = await readForm(req);
    return form ? submit(form) : { status: 413, body: messagePage(site, "That's too long", "Shorten it and try again.") };
  }
  if (route === "GET /organizers") {
    if (isOrganizer(req.headers.authorization)) return { status: 200, body: organizersPage(site, [...submissions.values()]) };
    return {
      status: 401,
      body: messagePage(site, "Organizers only", "Sign in with the organizer password. Any user name works."),
      headers: { "www-authenticate": 'Basic realm="Organizers", charset="UTF-8"' },
    };
  }
  const [, token, again] = /^\/submission\/([0-9a-f]{32})(\/check)?$/.exec(url.pathname) ?? [];
  const s = submissions.get(token);
  if (s && !again && req.method === "GET") return { status: 200, body: statusPage(site, s) };
  if (s && again && req.method === "POST") {
    await checkAgain(s);
    return { status: 303, location: `/submission/${token}` };
  }
  return { status: 404, body: messagePage(site, "Page not found", "Check the address, or start again.") };
}

const web = createServer(async (req, res) => {
  let out;
  try {
    out = await answer(req);
  } catch (e) {
    console.error(e instanceof Error ? e.stack : "unknown error");
    out = { status: 500, body: messagePage(site, "Something went wrong", "Try again in a little while.") };
  }
  res.writeHead(out.status, {
    "content-type": "text/html; charset=utf-8",
    "cache-control": "no-store",
    "content-security-policy": "default-src 'none'; style-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
    "referrer-policy": "no-referrer",
    "x-content-type-options": "nosniff",
    ...(out.location && { location: out.location }),
    ...out.headers,
  });
  res.end(out.body ?? "");
});

web.listen(Number(env.PORT || 8788), "127.0.0.1", () => {
  const { port } = /** @type {import("node:net").AddressInfo} */ (web.address());
  console.log(`Submission site${site.sample ? " with sample data" : ""}: http://127.0.0.1:${port}`);
  console.log(`Organizer list: http://127.0.0.1:${port}/organizers`);
  if (!env.ORGANIZER_PASSWORD) console.log(`Organizer password for this run: ${password}`);
});
