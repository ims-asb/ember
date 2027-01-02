// SPDX-License-Identifier: AGPL-3.0-only
// Which of the AI's lines were on your screen long enough to read. No editor in here, so it can be tested alone.

/** A line needs this long, and the time on screen is shared by the lines you see: 40 lines take 16 s. */
const NEED_MS = 400;
/** With no scroll, click or key for this long, nobody is reading. */
const IDLE_MS = 60_000;
/** Lines with nothing to read: blank, or only brackets. */
const empty = (/** @type {string} */ text) => !/[\p{L}\p{N}]/u.test(text);

class Reads {
  constructor() {
    /** file -> line text -> ms on screen, for each time that text is in the file. By text, so it survives
     * lines moving. Only in memory. @type {Map<string, Map<string, number[]>>} */
    this.seen = new Map();
    this.lastSign = -Infinity;
  }

  /** You scrolled, clicked or typed. */
  sign(/** @type {number} */ now) {
    this.lastSign = now;
  }

  /** @param {string} file @param {string[]} lines the whole file @param {[number, number][]} ranges on screen, both ends included */
  look(file, lines, ranges, ms, now) {
    if (now - this.lastSign > IDLE_MS) return;
    const on = new Set(ranges.flatMap(([a, b]) => Array.from({ length: b - a + 1 }, (_, i) => a + i)));
    const real = [...on].filter((i) => i < lines.length && !empty(lines[i]));
    if (!real.length) return;
    // A tiny window doesn't make you read faster than this.
    const each = ms / Math.max(real.length, 5);
    const mine = this.seen.get(file) ?? new Map();
    this.seen.set(file, mine);
    const nth = nthOf(lines);
    for (const i of real) {
      const list = mine.get(lines[i]) ?? [];
      mine.set(lines[i], list);
      list[nth[i]] = (list[nth[i]] ?? 0) + each;
    }
  }

  /** The AI's lines you haven't read, and how many there are. @param {string} file @param {string[]} lines @param {Iterable<number>} ai */
  check(file, lines, ai) {
    const nth = nthOf(lines);
    const mine = this.seen.get(file);
    const real = [...ai].filter((i) => i < lines.length && !empty(lines[i]));
    const unread = real.filter((i) => (mine?.get(lines[i])?.[nth[i]] ?? 0) < NEED_MS);
    return { all: real.length, unread };
  }
}

/** For each line, how many lines above it say the same. */
function nthOf(/** @type {string[]} */ lines) {
  const n = new Map();
  return lines.map((l) => {
    const k = n.get(l) ?? 0;
    n.set(l, k + 1);
    return k;
  });
}

/** The new lines in `git diff -U0`, by file, counted from 0. @returns {Map<string, number[]>} */
function added(/** @type {string} */ diff) {
  const out = new Map();
  let file;
  for (const line of diff.split('\n')) {
    if (line.startsWith('+++ ')) {
      file = line.startsWith('+++ b/') ? line.slice(6) : undefined;
      if (file) out.set(file, []);
    }
    const at = file && /^@@ -\S+ \+(\d+)(?:,(\d+))? @@/.exec(line);
    if (at) for (let i = 0; i < Number(at[2] ?? 1); i++) out.get(file).push(Number(at[1]) - 1 + i);
  }
  return out;
}

module.exports = { Reads, added, NEED_MS, IDLE_MS };
