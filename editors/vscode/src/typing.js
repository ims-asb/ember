// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// Tells typing from every other way text can change. No VS Code imports, so it
// can be tested on its own.
//
// VS Code never says who made a change. What it does say is how the cursor
// moved just after: a typed character moves it with the reason "keyboard". An
// AI's edit, an accepted suggestion, a paste, a snippet, an undo and a file
// changed on disk don't. So a change counts as typed only when all of this holds:
//
// - it is in the editor you are in, in the window you are in;
// - it put in one or two characters;
// - the cursor then moved to the end of those characters, by keyboard, at once.
//
// The second rule is there for pastes: with the keyboard they move the cursor
// just as typing does. An input method's word is longer than two characters, but
// it starts with one.
//
// Enter and Backspace give no such reason, so on their own they prove nothing.
// They only add to the line count of someone who is already typing.

/** `TextEditorSelectionChangeKind.Keyboard`. */
const KEYBOARD = 1;
/** The most one key press puts in: a bracket and the one that closes it, or an emoji. */
const MAX_CHARS = 2;
/** The cursor event follows the change within a few milliseconds. */
const MAX_WAIT_MS = 250;
/** Enter and Backspace count as part of typing this long after a typed character. */
const TYPING_MS = 30_000;

/**
 * @typedef {{line: number, char: number, endLine: number, removed: number, text: string}} Change
 * One replaced range: where it starts and ends (before the change), how many
 * characters it held, and what replaced it.
 * @typedef {{changes: Change[], at: number}} Pending
 */

/** @param {string} text */
const newlines = (text) => text.split('\n').length - 1;

class Typing {
  constructor() {
    /** @type {Pending | undefined} */
    this.pending = undefined;
    /** Lines typed in since `take`, by number. @type {Set<number>} */
    this.touched = new Set();
    /** Lines added plus lines removed by typing, the way git counts them. */
    this.lines = 0;
    /** Whether a typed character was seen since `take`. */
    this.typed = false;
    this.lastTyped = -Infinity;
  }

  /**
   * The document changed.
   * @param {Change[]} changes
   * @param {{here: boolean, undo: boolean, now: number}} how
   *   `here`: in the focused window's active editor.
   */
  change(changes, how) {
    // VS Code also sends empty changes, when only the "unsaved" mark changes.
    if (changes.length === 0) return;
    this.pending = undefined;
    for (const c of changes) this.touched = shifted(this.touched, c);
    if (!how.here || how.undo) return;
    this.pending = { changes, at: how.now };
  }

  /**
   * The cursor moved. Returns whether that shows the last change was typed.
   * @param {{line: number, char: number}[]} cursors
   * @param {number | undefined} kind
   * @param {number} now
   */
  cursor(cursors, kind, now) {
    const p = this.pending;
    this.pending = undefined;
    if (!p || now - p.at > MAX_WAIT_MS) return false;
    if (kind === KEYBOARD) {
      if (!p.changes.every(isKeyPress) || !lands(p.changes, cursors)) return false;
      this.typed = true;
      this.lastTyped = now;
      for (const c of p.changes) {
        this.lines += c.endLine - c.line;
        this.#touch(c.line);
      }
      return true;
    }
    // Enter or Backspace, but only straight after real typing.
    if (kind === undefined && now - this.lastTyped <= TYPING_MS) {
      for (const c of p.changes) this.#enterOrDelete(c, cursors);
    }
    return false;
  }

  /** What was typed since the last call. */
  take() {
    const got = { typed: this.typed, lines: this.lines };
    this.typed = false;
    this.lines = 0;
    this.touched.clear();
    return got;
  }

  /** @param {number} line */
  #touch(line) {
    if (this.touched.has(line)) return;
    this.touched.add(line);
    // git shows a changed line as one removed and one added.
    this.lines += 2;
  }

  /**
   * @param {Change} c
   * @param {{line: number, char: number}[]} cursors
   */
  #enterOrDelete(c, cursors) {
    if (/^\r?\n[ \t]*$/.test(c.text) && c.removed === 0) {
      const indent = c.text.length - c.text.indexOf('\n') - 1;
      if (cursors.some((p) => p.line === c.line + 1 && p.char === indent)) {
        this.touched.add(c.line + 1);
        this.lines += 1;
      }
    } else if (c.text === '' && c.endLine - c.line <= 1) {
      if (cursors.some((p) => p.line === c.line && p.char === c.char)) {
        this.lines += c.endLine - c.line;
        this.#touch(c.line);
      }
    }
  }
}

/**
 * Line numbers after a change: lines may have been added or removed above them.
 * @param {Set<number>} lines
 * @param {Change} c
 */
function shifted(lines, c) {
  const by = newlines(c.text) - (c.endLine - c.line);
  if (by === 0) return lines;
  // Whole lines put in above this one push it down too.
  const above = c.char === 0 && c.endLine === c.line && /\n$/.test(c.text);
  /** @type {Set<number>} */
  const moved = new Set();
  for (const line of lines) {
    if (line < c.line || (line === c.line && !above)) moved.add(line);
    else if (line === c.line) moved.add(line + by);
    else if (line > c.endLine) moved.add(line + by);
  }
  return moved;
}

/** @param {Change} c */
function isKeyPress(c) {
  return c.text.length > 0 && c.text.length <= MAX_CHARS && !/[\r\n]/.test(c.text);
}

/**
 * Whether the cursors sit inside or right after what was put in. (Between the
 * two characters when the editor closed a bracket for you.)
 * @param {Change[]} changes
 * @param {{line: number, char: number}[]} cursors
 */
function lands(changes, cursors) {
  if (changes.length === 1) {
    const [c] = changes;
    return cursors.some(
      (p) => p.line === c.line && p.char > c.char && p.char <= c.char + c.text.length,
    );
  }
  // Several cursors type the same thing in as many places.
  return (
    changes.length === cursors.length &&
    changes.every((c) => c.text === changes[0].text && c.line === c.endLine) &&
    changes.every((c) => cursors.some((p) => p.line === c.line && p.char > c.char))
  );
}

module.exports = { Typing, shifted, KEYBOARD, MAX_CHARS, MAX_WAIT_MS };
