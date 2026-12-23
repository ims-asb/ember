// Ember Wrapped: reading an Ember export and adding it up.
//
// Everything here runs in the visitor's own browser. Nothing is sent
// anywhere: there is no fetch, no storage and no tracking in this file or any
// other file of the page.
//
// Two files are understood, both straight from Ember's code on main:
//
// 1. `ember export --days 366` (crates/ember/src/cli.rs, export_payload):
//    { generated_at, ledger_entries, ledger_head, utc_offset_minutes, device,
//      window_from, days: [...], blocks_from, blocks: [...] }
//    days:   { date, project, credited_secs, inferred_secs, agent_alone_secs,
//              prompts, generic_prompts }   (one row per project per own day)
//    blocks: { start, end, project, tool, kind }   (kind: human|inferred|agent,
//              at most 5000, the oldest dropped first)
//
// 2. `ember account export` (crates/ember-server/src/db.rs, export_account):
//    { account: {...}, days: [same row shape], blocks: [{ project, start_ts,
//      end_ts, kind, tool, device }], syncs, submissions, heartbeats, ... }
//    It has no UTC offset, so hours of the day use this browser's time zone.
//
// Ember's word for the numbers is logged time. This page never calls any of
// it verified.
(function (root) {
  "use strict";

  const DAY = 86400;
  const MAX_ROWS = 2000000;

  // Tools that log time but are not AI tools (crates/ember-core/src/event.rs,
  // KNOWN_TOOLS). Everything else on that list is an AI tool or AI chat site.
  const NOT_AI = new Set(["git", "vscode", "cli", "browser"]);
  const TOOL_NAMES = {
    "claude-code": "Claude Code", cursor: "Cursor", codex: "Codex",
    gemini: "Gemini CLI", copilot: "Copilot", opencode: "OpenCode",
    qwen: "Qwen Code", amp: "Amp", antigravity: "Antigravity", droid: "Droid",
    windsurf: "Windsurf", junie: "Junie", cline: "Cline", "roo-code": "Roo Code",
    "kilo-code": "Kilo Code", pi: "Pi", hermes: "Hermes", freebuff: "Freebuff",
    "chatgpt-web": "ChatGPT on the web", "claude-web": "Claude on the web",
  };

  // A tool's name without "@ssh" (ember-core base_tool).
  const baseTool = (t) => (t.endsWith("@ssh") ? t.slice(0, -4) : t);
  const isAiTool = (t) => !NOT_AI.has(baseTool(t));
  const toolName = (t) => {
    const b = baseTool(t);
    return TOOL_NAMES[b] || b;
  };

  // Day numbers: days since 1970-01-01, from a YYYY-MM-DD string.
  function dayNum(date) {
    const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(date);
    if (!m) return null;
    const t = Date.UTC(+m[1], +m[2] - 1, +m[3]);
    const d = new Date(t);
    if (d.getUTCFullYear() !== +m[1] || d.getUTCMonth() !== +m[2] - 1 || d.getUTCDate() !== +m[3]) return null;
    return Math.round(t / 864e5);
  }
  function dateOf(n) {
    return new Date(n * 864e5).toISOString().slice(0, 10);
  }

  class ReadError extends Error {
    constructor(title, detail) {
      super(title);
      this.title = title;
      this.detail = detail || "";
    }
  }

  const HOW =
    "Make one with `ember export --days 366 > ember-year.json` and drop that file here.";

  // A whole number of seconds, not negative.
  const secs = (v) => (Number.isFinite(v) && v >= 0 && v <= 1e9 ? Math.floor(v) : null);

  // Where JSON.parse gave up, as a line number, when the message says.
  // True when the JSON stops before its last } or ], or inside a string.
  function cutOff(text) {
    let depth = 0, str = false, esc = false;
    for (let i = 0; i < text.length; i++) {
      const c = text[i];
      if (str) {
        if (esc) esc = false;
        else if (c === "\\") esc = true;
        else if (c === '"') str = false;
      } else if (c === '"') str = true;
      else if (c === "{" || c === "[") depth++;
      else if (c === "}" || c === "]") depth--;
    }
    return str || depth > 0;
  }

  function whereBroken(err, text) {
    if (cutOff(text)) return "the end";
    const msg = String(err && err.message);
    let m = /line (\d+) column (\d+)/.exec(msg);
    if (m) return "line " + m[1];
    m = /position (\d+)/.exec(msg);
    if (m) return "line " + (text.slice(0, +m[1]).split("\n").length);
    if (/end of (JSON )?(data|input)|Unterminated|unexpected end/i.test(msg)) return "the end";
    return null;
  }

  // Turn the file's text into the page's own model, or throw a ReadError
  // that says what is wrong in plain words.
  function read(text, name) {
    name = name || "This file";
    if (typeof text !== "string" || !text.trim()) {
      throw new ReadError("This file is empty.", HOW);
    }
    if (text.indexOf("\u0000") !== -1 || (text.match(/\uFFFD/g) || []).length > 20) {
      throw new ReadError("This isn't a text file.", "Ember exports are JSON text. " + HOW);
    }
    let body = text.replace(/^\uFEFF/, "").trim();
    // Pasted from a terminal: a prompt line before the JSON.
    if (body[0] !== "{" && body[0] !== "[") {
      const at = body.indexOf("{");
      if (at > 0 && at < 2000) body = body.slice(at);
    }
    if (body[0] !== "{" && body[0] !== "[") {
      if (/^<(!doctype|html)/i.test(body)) {
        throw new ReadError("This is a web page, not an Ember export.", HOW);
      }
      throw new ReadError("This isn't an Ember export.", "Ember exports are JSON and start with {. " + HOW);
    }
    let data;
    try {
      data = JSON.parse(body);
    } catch (err) {
      // ~/.ember/ledger.jsonl: one JSON entry per line.
      const first = body.split("\n", 1)[0];
      let line = null;
      try { line = JSON.parse(first); } catch (_) { /* not JSONL */ }
      if (line && typeof line === "object" && "seq" in line && "hash" in line && "event" in line) {
        throw new ReadError(
          "This is your raw Ember log, not an export.",
          "Wrapped reads the totals that `ember export` adds up from it, so the numbers match Ember's own. " + HOW
        );
      }
      const where = whereBroken(err, body);
      throw new ReadError(
        where === "the end" ? "This file looks cut off." : "This file is broken" + (where ? " at " + where : "") + ".",
        (where === "the end" ? "It looks cut off before the end, which happens when a copy or download stops early. " : "Something in it isn't valid JSON. ") +
          "Make a fresh one with `ember export --days 366 > ember-year.json`."
      );
    }
    if (Array.isArray(data)) {
      throw new ReadError("This is a list, not an Ember export.", HOW);
    }
    if (!data || typeof data !== "object") {
      throw new ReadError("This isn't an Ember export.", HOW);
    }
    if ("seq" in data && "hash" in data && "event" in data) {
      throw new ReadError("This is one line of your raw Ember log, not an export.", HOW);
    }
    if (Array.isArray(data.entries) && "claimed_secs" in data) {
      throw new ReadError(
        "This is an Ember receipt, not an export.",
        "A receipt covers one project for a short stretch. " + HOW
      );
    }
    if ("total_credited_secs" in data || Array.isArray(data.daily)) {
      throw new ReadError(
        "This is a public profile page's JSON, not an export.",
        "It doesn't have your days and session blocks. " + HOW
      );
    }
    if (!Array.isArray(data.days)) {
      throw new ReadError("This JSON isn't an Ember export.", "It has no `days` list. " + HOW);
    }

    const account = !!(data.account && typeof data.account === "object");
    const local = !account && ("ledger_head" in data || "utc_offset_minutes" in data || "window_from" in data);
    if (!account && !local) {
      throw new ReadError("This JSON isn't an Ember export.", "It has a `days` list but none of an export's other parts. " + HOW);
    }
    if (data.days.length > MAX_ROWS) {
      throw new ReadError("This file has more rows than one browser tab can add up.", "Try a shorter window, like `ember export --days 366`.");
    }

    let skipped = 0;
    const days = [];
    for (const r of data.days) {
      const d = r && typeof r === "object" ? r : {};
      const n = typeof d.date === "string" ? dayNum(d.date) : null;
      const credited = secs(d.credited_secs);
      const inferred = secs(d.inferred_secs);
      const agent = secs(d.agent_alone_secs);
      const prompts = d.prompts == null ? 0 : secs(d.prompts);
      if (n === null || credited === null || inferred === null || agent === null || prompts === null || typeof d.project !== "string") {
        skipped++;
        continue;
      }
      days.push({ day: n, project: d.project || "(no name)", credited, inferred: Math.min(inferred, credited), agent, prompts });
    }
    if (!days.length && data.days.length) {
      throw new ReadError("None of this file's days could be read.", "The rows don't have the dates and seconds Ember writes. " + HOW);
    }

    const blocks = [];
    let badBlocks = 0;
    for (const r of Array.isArray(data.blocks) ? data.blocks : []) {
      const b = r && typeof r === "object" ? r : {};
      const start = account ? b.start_ts : b.start;
      const end = account ? b.end_ts : b.end;
      if (!Number.isFinite(start) || !Number.isFinite(end) || end <= start || end - start > DAY ||
          !["human", "inferred", "agent"].includes(b.kind) || typeof b.tool !== "string" || typeof b.project !== "string") {
        badBlocks++;
        continue;
      }
      blocks.push({ start, end, project: b.project, tool: b.tool, kind: b.kind });
    }
    blocks.sort((a, b) => a.start - b.start);

    const offset = local && Number.isFinite(data.utc_offset_minutes) && Math.abs(data.utc_offset_minutes) <= 900
      ? data.utc_offset_minutes : null;
    return {
      kind: account ? "account" : "local",
      offset, // minutes east of UTC, or null to use this browser's zone
      generatedAt: Number.isFinite(data.generated_at) ? data.generated_at : null,
      windowFrom: Number.isFinite(data.window_from) ? data.window_from : null,
      blocksFrom: Number.isFinite(data.blocks_from) ? data.blocks_from : null,
      blockCapHit: local && blocks.length >= 5000 && Number.isFinite(data.blocks_from) && Number.isFinite(data.window_from) && data.blocks_from > data.window_from,
      days,
      blocks,
      skipped: skipped + badBlocks,
    };
  }

  // Hour of the day (0-23) and the seconds left in that hour, for unix time t.
  function hourAt(t, offset) {
    if (offset !== null) {
      const local = t + offset * 60;
      const h = Math.floor((((local % DAY) + DAY) % DAY) / 3600);
      return [h, 3600 - (((local % 3600) + 3600) % 3600)];
    }
    const d = new Date(t * 1000);
    return [d.getHours(), 3600 - (d.getMinutes() * 60 + d.getSeconds())];
  }

  // Add everything up. The year is the last 366 days of the file that hold
  // logged time.
  function summarize(m) {
    const active = m.days.filter((r) => r.credited > 0 || r.agent > 0);
    if (!active.some((r) => r.credited > 0)) {
      throw new ReadError(
        "This export has no logged time in it yet.",
        m.kind === "local"
          ? "Ember adds time once your AI tools or editor send it events. Run `ember doctor` to check, or try the sample data."
          : "The server hasn't received any days for this account yet. Run `ember sync`, or try the sample data."
      );
    }
    const lastDay = Math.max(...active.map((r) => r.day));
    const fromDay = lastDay - 365;
    const rows = active.filter((r) => r.day >= fromDay);
    const firstDay = Math.min(...rows.filter((r) => r.credited > 0).map((r) => r.day));

    // Per day and per project.
    const byDay = new Map();
    const byProject = new Map();
    let credited = 0, inferred = 0, agent = 0, prompts = 0;
    for (const r of rows) {
      credited += r.credited; inferred += r.inferred; agent += r.agent; prompts += r.prompts;
      const d = byDay.get(r.day) || { day: r.day, credited: 0, agent: 0, top: null, topSecs: -1 };
      d.credited += r.credited; d.agent += r.agent;
      if (r.credited > d.topSecs) { d.top = r.project; d.topSecs = r.credited; }
      byDay.set(r.day, d);
      byProject.set(r.project, (byProject.get(r.project) || 0) + r.credited);
    }
    const days = [...byDay.values()].filter((d) => d.credited > 0).sort((a, b) => a.day - b.day);
    const projects = [...byProject.entries()].filter((p) => p[1] > 0).sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1));

    // Busiest day: the most logged time; the earlier day wins a tie.
    const busiest = days.reduce((a, b) => (b.credited > a.credited ? b : a));

    // Longest run of days in a row with logged time.
    let best = { len: 0, from: 0, to: 0 }, run = null;
    for (const d of days) {
      if (run && d.day === run.to + 1) run.to = d.day;
      else run = { from: d.day, to: d.day };
      const len = run.to - run.from + 1;
      if (len > best.len) best = { len, from: run.from, to: run.to };
    }

    // Weekdays (0 = Monday). 1970-01-01 was a Thursday.
    const weekdays = [0, 0, 0, 0, 0, 0, 0];
    for (const d of days) weekdays[(d.day + 3) % 7] += d.credited;

    // Hours of the day and AI tools, from session blocks in the same year.
    const fromTs = fromDay * DAY - 2 * DAY;
    const blocks = m.blocks.filter((b) => b.end > fromTs);
    const hours = new Array(24).fill(0);
    let blockYours = 0;
    const tools = new Map();
    for (const b of blocks) {
      const len = b.end - b.start;
      if (isAiTool(b.tool)) {
        const k = baseTool(b.tool);
        tools.set(k, (tools.get(k) || 0) + len);
      }
      if (b.kind === "agent") continue;
      blockYours += len;
      let t = b.start;
      while (t < b.end) {
        const [h, left] = hourAt(t, m.offset);
        const step = Math.min(left, b.end - t);
        hours[h] += step;
        t += step;
      }
    }
    const toolList = [...tools.entries()].sort((a, b) => b[1] - a[1]).map(([id, s]) => ({ id, name: toolName(id), secs: s }));

    // Morning 5:00-11:59, afternoon 12:00-16:59, evening 17:00-21:59,
    // late night 22:00-4:59.
    const sum = (a, b) => hours.slice(a, b).reduce((x, y) => x + y, 0);
    const parts = {
      morning: sum(5, 12),
      afternoon: sum(12, 17),
      evening: sum(17, 22),
      night: sum(22, 24) + sum(0, 5),
    };

    const span = lastDay - firstDay + 1;
    return {
      kind: m.kind,
      offset: m.offset,
      firstDay, lastDay, span,
      short: span < 14,
      credited, inferred, agent, prompts,
      days, projects, busiest, streak: best, weekdays,
      hours, parts, hasHours: blockYours >= 60,
      tools: toolList,
      blockDays: blocks.length ? Math.max(1, Math.ceil((blocks[blocks.length - 1].end - blocks[0].start) / DAY)) : 0,
      blockCapHit: m.blockCapHit,
      skipped: m.skipped,
    };
  }

  const api = { read, summarize, ReadError, dayNum, dateOf, toolName, isAiTool, DAY };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  else root.EW = api;
})(this);
