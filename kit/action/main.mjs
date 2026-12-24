// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// Checks the Ember receipt linked in a submission pull request and comments
// the result.
//
// Everything in a pull request is written by a stranger, so this:
//   - takes no program key. It only shows what the public receipt shows.
//   - never checks out or runs the pull request's code.
//   - opens links to your own Ember server only.
//   - puts every name and note in the comment as inline code, and in the log not at all.

import { randomUUID } from "node:crypto";
import { appendFileSync, readFileSync } from "node:fs";
import { Ember, EmberError, duration, statusText } from "../js/index.js";

const MARKER = "<!-- accept-ember -->";
const MAX_RECEIPTS = 5;
/** Most attention needed first. */
const ORDER = ["problem", "missing", "suspended", "held", "unverified", "verified"];

const env = process.env;
const input = (/** @type {string} */ name) => (env[`INPUT_${name.toUpperCase()}`] ?? "").trim();

class GitHubError extends Error {
  /** @param {number} status @param {string} what */
  constructor(status, what) {
    super(`GitHub answered ${status} to ${what}`);
    this.status = status;
  }
}

/** @returns {Promise<any>} */
async function github(/** @type {string} */ method, /** @type {string} */ path, /** @type {unknown} */ body = undefined) {
  const res = await fetch(`${env.GITHUB_API_URL}/repos/${env.GITHUB_REPOSITORY}${path}`, {
    method,
    redirect: "error",
    headers: {
      accept: "application/vnd.github+json",
      authorization: `Bearer ${input("github-token")}`,
      "user-agent": "accept-ember-action",
      "x-github-api-version": "2022-11-28",
    },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!res.ok) throw new GitHubError(res.status, `${method} ${path.split("?")[0]}`);
  return res.json();
}

/** Which pull request this run is for, or null if there isn't one. */
async function findPull(/** @type {any} */ event) {
  if (event.pull_request) return github("GET", `/pulls/${Number(event.pull_request.number)}`);
  const run = event.workflow_run;
  if (!run) throw new Error("Run this on pull_request, pull_request_target or workflow_run. See the setup guide.");
  // GitHub leaves run.pull_requests empty for a fork, so look the branch up.
  // The name and the commit come from GitHub's own event, not from the fork.
  const head = encodeURIComponent(`${run.head_repository?.owner?.login}:${run.head_branch}`);
  const pulls = await github("GET", `/pulls?state=open&per_page=100&head=${head}`);
  const pull = pulls.find((/** @type {any} */ p) => p.head.sha === run.head_sha);
  return pull ? github("GET", `/pulls/${Number(pull.number)}`) : null;
}

/** The pull request's description and, if asked, the lines it adds. */
async function textOf(/** @type {any} */ pull) {
  const parts = [pull.body ?? ""];
  if (input("look-in-files") !== "false") {
    const files = await github("GET", `/pulls/${pull.number}/files?per_page=100`);
    for (const file of files) {
      const lines = (file.patch ?? "").split("\n");
      parts.push(...lines.filter((/** @type {string} */ l) => l.startsWith("+")).map((/** @type {string} */ l) => l.slice(1)));
    }
  }
  return parts.join("\n");
}

/** The text without its HTML comments. An unclosed one is left in. */
function withoutComments(/** @type {string} */ text) {
  // Not a regex: many unclosed comments make one take time that grows with the square of the text.
  let out = "";
  let from = 0;
  for (;;) {
    const start = text.indexOf("<!--", from);
    const end = start === -1 ? -1 : text.indexOf("-->", start + 4);
    if (end === -1) return out + text.slice(from);
    out += text.slice(from, start);
    from = end + 3;
  }
}

/** Receipt ids for this server, and how many receipt links point elsewhere. */
function findLinks(/** @type {string} */ text, /** @type {string} */ server) {
  // Comments are often a template's own example link.
  const visible = withoutComments(text);
  const ids = new Set();
  const elsewhere = new Set();
  for (const [link] of visible.matchAll(/https?:\/\/[^\s<>"'`()[\]{}|\\^]{1,300}?\/s\/[0-9a-f]{32}(?![0-9a-z])/gi)) {
    let url;
    try {
      url = new URL(link);
    } catch {
      continue;
    }
    const id = /^\/s\/([0-9a-f]{32})$/i.exec(url.pathname)?.[1];
    if (id && url.origin === server && !url.username && !url.password) ids.add(id.toLowerCase());
    else elsewhere.add(link);
  }
  return { ids: [...ids], elsewhere: elsewhere.size };
}

/**
 * Text from a stranger, as inline code. In code GitHub makes no links, images,
 * mentions or issue references, and only a backtick could end it.
 */
function plain(/** @type {string} */ text, max = 300) {
  const clean = [...text.replace(/[\p{Cc}\p{Cf}\s]+/gu, " ").replace(/`/g, "'").trim()];
  const short = clean.length > max ? `${clean.slice(0, max).join("")}…` : clean.join("");
  return `\`${short || "(empty)"}\``;
}

const HEADLINE = {
  verified: "Verified",
  held: "Held for a reviewer",
  unverified: "Not verified",
  suspended: "Account suspended",
};

/** One receipt as Markdown. */
function section(/** @type {import("../js/index.js").Receipt} */ r) {
  const title = `### Ember receipt: ${HEADLINE[/** @type {keyof typeof HEADLINE} */ (r.status)]}`;
  if (r.status === "suspended") return `${title}\n\n${statusText(r)}`;
  const list = (/** @type {string} */ name, /** @type {string[]} */ items) =>
    items.length === 0
      ? []
      : ["", `**${name}**`, "", ...items.slice(0, 10).map((i) => `- ${plain(i)}`), ...(items.length > 10 ? [`- and ${items.length - 10} more on the receipt`] : [])];
  return [
    title,
    "",
    statusText(r),
    "",
    "| Verified | Claimed | Person's own time | AI working alone |",
    "| --- | --- | --- | --- |",
    `| ${[r.time.verifiedSecs, r.time.claimedSecs, r.time.personSecs, r.time.aiAloneSecs].map(duration).join(" | ")} |`,
    ...list("Holds", r.holds),
    ...list("Notes", r.notes),
    "",
    `Ember account ${plain(r.username, 60)}, project ${plain(r.project, 100)}. [Open the receipt](${r.url})`,
  ].join("\n");
}

const FOOTER =
  "<sub>This check can't tell whether this account belongs to the person who opened the pull request, so check the name. " +
  "A program that releases a hold does it on Ember, so it doesn't show here.</sub>";

/** Post the comment, or update the one from an earlier run. */
async function post(/** @type {number} */ number, /** @type {string} */ body, create = true) {
  let old = null;
  for (let page = 1; page <= 10 && !old; page++) {
    const batch = await github("GET", `/issues/${number}/comments?per_page=100&page=${page}`);
    // Anyone can copy the marker, so only ever change a bot's comment.
    old = batch.find((/** @type {any} */ c) => c.user?.type === "Bot" && c.body?.startsWith(MARKER));
    if (batch.length < 100) break;
  }
  if (old) {
    if (old.body !== body) await github("PATCH", `/issues/comments/${old.id}`, { body });
  } else if (create) {
    await github("POST", `/issues/${number}/comments`, { body });
  }
}

function output(/** @type {string} */ name, /** @type {string} */ value) {
  const end = `end_${randomUUID()}`;
  if (env.GITHUB_OUTPUT) appendFileSync(env.GITHUB_OUTPUT, `${name}<<${end}\n${value}\n${end}\n`);
}

async function main() {
  const failOn = input("fail-on") || "never";
  if (!["never", "problem", "held"].includes(failOn)) throw new Error('fail-on must be "never", "problem" or "held"');
  const ember = new Ember({ server: input("server") });

  const pull = await findPull(JSON.parse(readFileSync(env.GITHUB_EVENT_PATH ?? "", "utf8")));
  if (!pull) {
    console.log("No open pull request is at this commit any more, so there is nothing to check.");
    return;
  }
  const { ids, elsewhere } = findLinks(await textOf(pull), ember.server);

  const receipts = [];
  const sections = [];
  const statuses = [];
  for (const id of ids.slice(0, MAX_RECEIPTS)) {
    try {
      const receipt = await ember.check(id);
      receipts.push(receipt);
      statuses.push(receipt.status);
      sections.push(section(receipt));
    } catch (e) {
      if (!(e instanceof EmberError)) throw e;
      statuses.push("problem");
      sections.push(`### Ember receipt: couldn't be checked\n\n${e.message} [Open the receipt](${ember.server}/s/${id})`);
    }
  }
  const asides = [];
  if (ids.length > MAX_RECEIPTS) asides.push(`There are ${ids.length - MAX_RECEIPTS} more receipt links that weren't checked.`);
  if (elsewhere) asides.push(`${elsewhere === 1 ? "One receipt link points to another server and wasn't" : `${elsewhere} receipt links point to other servers and weren't`} opened. This program takes receipts from ${ember.server}.`);
  if (ids.length === 0) {
    statuses.push("missing");
    sections.push(`### Ember receipt: none found\n\nAdd a link to the pull request's description. It looks like \`${ember.server}/s/\` and then 32 letters and digits.`);
  }

  const status = ORDER.find((s) => statuses.includes(s)) ?? "problem";
  output("status", status);
  output("receipts", JSON.stringify(receipts));
  if (receipts.length) asides.push(FOOTER);
  const body = [MARKER, ...sections, ...asides].join("\n\n");
  if (env.GITHUB_STEP_SUMMARY) appendFileSync(env.GITHUB_STEP_SUMMARY, `${body}\n`);
  console.log(`Pull request ${pull.number}: ${status}`);

  try {
    await post(pull.number, body, status !== "missing" || input("comment-when-missing") !== "false");
  } catch (e) {
    if (!(e instanceof GitHubError) || e.status !== 403) throw e;
    // A pull request from a fork gets a read-only token under `pull_request`.
    console.log("::warning::This run isn't allowed to comment, so the result is in the job summary. The setup guide has the workflow that can comment on forks.");
  }

  const failing = failOn === "held" ? ["problem", "missing", "suspended", "held"] : ["problem", "missing", "suspended"];
  if (failOn !== "never" && failing.includes(status)) {
    console.log(`::error::The Ember receipt is ${status}`);
    process.exitCode = 1;
  }
}

main().catch((e) => {
  // Kept to one line, so a message can't start another workflow command.
  console.log(`::error::${String(e?.message ?? e).replace(/%/g, "%25").replace(/\s+/g, " ")}`);
  process.exitCode = 1;
});
