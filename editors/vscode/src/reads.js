// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// Which of the new lines you didn't type, and which of those were on your
// screen long enough to read. No VS Code imports, so it can be tested on its own.
//
// It knows what was on screen, not what you read or understood.

const { shifted } = require('./typing');

/**
 * A line needs this long, and time on screen is shared by the lines you see: a
 * screen of 40 takes 16 seconds. Flying through a file gives each line next to
 * nothing.
 */
const NEED_MS = 400;
/** With no scroll, click or key for this long, maybe nobody is there. */
const IDLE_MS = 60_000;
/** A tiny window doesn't make anyone read faster than this many lines at once. */
const MIN_SHARE = 5;
/** Bigger files are left out. */
const MAX_BYTES = 1024 * 1024;
/** Files a tool writes for another tool. Nobody reads these line by line. */
const GENERATED =
  /(^|\/)(package-lock\.json|npm-shrinkwrap\.json|pnpm-lock\.yaml|go\.sum|[^/]+\.(lock|map|min\.js|min\.css))$/i;

/** @typedef {{line: number, text: string}} Added a new line, numbered from 0 */

/** Nothing to read: blank, or only brackets. @param {string} text */
const empty = (text) => !/[\p{L}\p{N}]/u.test(text);

/** Indenting a line again doesn't make it a new one. @param {string} text */
const bare = (text) => text.replace(/\s+/g, '');

/** @param {string} text */
const splitLines = (text) => text.split(/\r?\n/);

/**
 * A short code for a text. With a random `seed` it says nothing about the text
 * to anyone who doesn't already have it. (cyrb53, public domain)
 * @param {string} text
 * @param {number} seed
 */
function code(text, seed) {
  let a = 0xdeadbeef ^ seed;
  let b = 0x41c6ce57 ^ seed;
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    a = Math.imul(a ^ c, 2654435761);
    b = Math.imul(b ^ c, 1597334677);
  }
  a = Math.imul(a ^ (a >>> 16), 2246822507) ^ Math.imul(b ^ (b >>> 13), 3266489909);
  b = Math.imul(b ^ (b >>> 16), 2246822507) ^ Math.imul(a ^ (a >>> 13), 3266489909);
  return (4294967296 * (2097151 & b) + (a >>> 0)).toString(36);
}

/** One file with new lines in it. */
class File {
  constructor() {
    /** @type {string[]} */
    this.lines = [];
    /** For each line, how many above it say the same. @type {number[]} */
    this.nth = [];
    /** The new lines, by number. @type {Set<number>} */
    this.fresh = new Set();
    /** Lines you typed in since the last save, by number. @type {Set<number>} */
    this.hand = new Set();
    /** @type {{all: number, unseen: number[]} | undefined} */
    this.result = undefined;
  }

  /** @param {string[]} lines */
  text(lines) {
    /** @type {Map<string, number>} */
    const n = new Map();
    this.lines = lines;
    this.nth = lines.map((l) => {
      const k = bare(l);
      const before = n.get(k) ?? 0;
      n.set(k, before + 1);
      return before;
    });
    this.result = undefined;
  }
}

class Reads {
  /** @param {{seed?: number, yours?: string[], seen?: string[]}} [kept] what `keep` gave before */
  constructor(kept = {}) {
    this.seed = kept.seed ?? Math.floor(Math.random() * 2 ** 32);
    /** Codes of new lines you typed. @type {Set<string>} */
    this.yours = new Set(kept.yours);
    /** Codes of new lines that were on screen long enough. @type {Set<string>} */
    this.seen = new Set(kept.seen);
    /** Time on screen of the others. @type {Map<string, number>} */
    this.ms = new Map();
    /** By path. @type {Map<string, File>} */
    this.files = new Map();
    this.lastSign = -Infinity;
  }

  /** You scrolled, clicked or typed. @param {number} now */
  sign(now) {
    this.lastSign = now;
  }

  /** @param {string} path */
  file(path) {
    let f = this.files.get(path);
    if (!f) this.files.set(path, (f = new File()));
    return f;
  }

  /** A line's own code: the same text twice in a file is two lines. @param {string} path @param {string} text @param {number} nth */
  #id(path, text, nth) {
    return code(`${path}\0${nth}\0${bare(text)}`, this.seed);
  }

  /** @param {string} path @param {string} text */
  #yoursId(path, text) {
    return code(`${path}\0${bare(text)}`, this.seed);
  }

  /**
   * The new lines of a file, as git has them. One whose text isn't what the
   * file says now is out of date and left out.
   * @param {string} path
   * @param {Added[]} added
   */
  fresh(path, added) {
    const f = this.file(path);
    f.fresh = new Set(added.filter((a) => f.lines[a.line] === a.text).map((a) => a.line));
    f.result = undefined;
  }

  /**
   * The file changed in an editor.
   * @param {string} path
   * @param {import('./typing').Change[]} changes
   * @param {boolean} keep an undo or a formatter: nobody's new text
   */
  changed(path, changes, keep) {
    const f = this.files.get(path);
    if (!f) return;
    for (const c of changes) {
      f.fresh = shifted(f.fresh, c);
      f.hand = shifted(f.hand, c);
      // A completion or a diff in a line you began makes it not only yours.
      if (keep || c.text.length <= 2) continue;
      c.text.split('\n').forEach((part, i) => {
        if (!empty(part)) f.hand.delete(c.line + i);
      });
    }
    f.result = undefined;
  }

  /** You typed in these lines. @param {string} path @param {number[]} lines */
  typed(path, lines) {
    const f = this.file(path);
    for (const l of lines) f.hand.add(l);
    f.result = undefined;
  }

  /** The file was saved or closed: what you typed in it is finished. @param {string} path @param {string[]} lines */
  saved(path, lines) {
    const f = this.files.get(path);
    if (!f) return;
    for (const l of f.hand) {
      if (l < lines.length && !empty(lines[l])) this.yours.add(this.#yoursId(path, lines[l]));
    }
    f.hand.clear();
    f.result = undefined;
  }

  /**
   * These lines were on screen for `ms`. True when that was enough for one more.
   * @param {string} path
   * @param {[number, number][]} ranges first and last line
   * @param {number} ms
   * @param {number} now
   */
  look(path, ranges, ms, now) {
    const f = this.files.get(path);
    if (!f || now - this.lastSign > IDLE_MS) return false;
    /** @type {Set<number>} */
    const on = new Set();
    for (const [from, to] of ranges) {
      for (let i = from; i <= to && i < f.lines.length; i++) if (!empty(f.lines[i])) on.add(i);
    }
    let more = false;
    const each = ms / Math.max(on.size, MIN_SHARE);
    for (const i of on) {
      if (!f.fresh.has(i)) continue;
      const id = this.#id(path, f.lines[i], f.nth[i]);
      if (this.seen.has(id)) continue;
      const sum = (this.ms.get(id) ?? 0) + each;
      if (sum < NEED_MS) this.ms.set(id, sum);
      else {
        this.ms.delete(id);
        this.seen.add(id);
        f.result = undefined;
        more = true;
      }
    }
    return more;
  }

  /** How many new lines you didn't type, and the ones not on screen yet. @param {string} path */
  check(path) {
    const f = this.files.get(path);
    if (!f) return { all: 0, unseen: [] };
    if (f.result) return f.result;
    let all = 0;
    const unseen = [];
    for (const i of f.fresh) {
      const text = f.lines[i];
      if (text === undefined || empty(text)) continue;
      if (f.hand.has(i) || this.yours.has(this.#yoursId(path, text))) continue;
      all++;
      if (!this.seen.has(this.#id(path, text, f.nth[i]))) unseen.push(i);
    }
    return (f.result = { all, unseen: unseen.sort((a, b) => a - b) });
  }

  /** The same for all files together. */
  total() {
    let [lines, seen] = [0, 0];
    for (const path of this.files.keys()) {
      const r = this.check(path);
      lines += r.all;
      seen += r.all - r.unseen.length;
    }
    return { lines, seen };
  }

  /**
   * The same for lines that were committed.
   * @param {string} path
   * @param {Added[]} added
   * @param {string[]} lines the whole file in that commit
   */
  committed(path, added, lines) {
    const f = new File();
    f.text(lines);
    let [all, seen] = [0, 0];
    for (const { line, text } of added) {
      if (empty(text) || this.yours.has(this.#yoursId(path, text))) continue;
      all++;
      if (this.seen.has(this.#id(path, text, f.nth[line] ?? 0))) seen++;
    }
    return { lines: all, seen };
  }

  /**
   * What to remember when the window closes: codes for the lines that are still
   * new, and nothing else. `forget`: also drop the rest now, after a commit.
   */
  keep(forget = false) {
    const yours = new Set();
    const seen = new Set();
    for (const [path, f] of this.files) {
      for (const i of f.fresh) {
        const text = f.lines[i];
        if (text === undefined || empty(text)) continue;
        const mine = this.#yoursId(path, text);
        const id = this.#id(path, text, f.nth[i]);
        if (this.yours.has(mine)) yours.add(mine);
        else if (this.seen.has(id)) seen.add(id);
      }
    }
    if (forget) {
      this.yours = new Set(yours);
      this.seen = new Set(seen);
      this.ms.clear();
      for (const f of this.files.values()) f.result = undefined;
    }
    return { seed: this.seed, yours: [...yours], seen: [...seen] };
  }
}

/**
 * The new lines in `git diff -U0`, by file.
 * @param {string} diff
 * @returns {Map<string, Added[]>}
 */
function added(diff) {
  /** @type {Map<string, Added[]>} */
  const out = new Map();
  /** @type {Added[] | undefined} */
  let file;
  let [next, minus, plus] = [0, 0, 0];
  for (const line of diff.split('\n')) {
    // Inside a hunk a line can look like anything, a file's heading too.
    if (minus > 0 && line[0] === '-') minus--;
    else if (plus > 0 && line[0] === '+') {
      plus--;
      file?.push({ line: next++, text: line.slice(1).replace(/\r$/, '') });
    } else if (line.startsWith('+++ ')) {
      // A name with a space in it ends in a tab. A name in quotes is left out.
      const name = /^\+\+\+ b\/(.*?)\t?$/.exec(line)?.[1];
      file = name && !GENERATED.test(name) ? [] : undefined;
      if (name && file) out.set(name, file);
    } else {
      const at = /^@@ -\d+(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(line);
      if (!at) continue;
      minus = Number(at[1] ?? 1);
      next = Number(at[2]) - 1;
      plus = Number(at[3] ?? 1);
    }
  }
  return out;
}

/**
 * The commits made here since `head`, oldest first, from git's own list of what
 * moved HEAD. What came with a pull, a merge, a rebase or another branch isn't
 * yours to have looked at.
 * @param {string} log lines of "HASH TIME what happened", newest first
 * @param {string} head empty before the first commit
 * @param {number} since seconds since 1970
 * @returns {{from: string | undefined, to: string}[]}
 */
function commitsSince(log, head, since) {
  const all = log
    .split('\n')
    .map((l) => /^([0-9a-f]+) (\d+) (.*)$/.exec(l))
    .filter((m) => m !== null);
  const end = head ? all.findIndex((m) => m[1] === head) : all.length;
  if (end < 0) return [];
  return all
    .slice(0, end)
    .map((m, i) => ({ from: all[i + 1]?.[1], to: m[1], at: Number(m[2]), what: m[3] }))
    .filter((s) => /^commit(?: \((?:amend|initial)\))?:/.test(s.what) && s.at >= since)
    .map(({ from, to }) => ({ from, to }))
    .reverse();
}

module.exports = { Reads, added, commitsSince, splitLines, GENERATED, MAX_BYTES, NEED_MS, IDLE_MS };
