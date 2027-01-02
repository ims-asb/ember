// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// Turns typing into `ember event human_edit`, after a save.

const fs = require('node:fs/promises');
const path = require('node:path');
const { createHash } = require('node:crypto');
const cli = require('./cli');

/**
 * Edits are logged at most this often. The wait is random, because auto-save
 * would otherwise make a person look as regular as a script.
 */
const MIN_WAIT_MS = 15_000;
const MAX_WAIT_MS = 35_000;
/** Bigger files aren't compared with their last saved text. */
const MAX_COMPARE = 2 * 1024 * 1024;

/**
 * @typedef {{cwd: string, root: string | undefined, project: string, flags: string[]}} Place
 * Where a file belongs: the folder to run `ember` in, its git repository, and
 * the project's name as Ember will write it.
 */

/**
 * @param {string} dir the folder the work happened in
 * @param {string} top the workspace folder around it
 * @returns {Place}
 */
function placeOf(dir, top) {
  const root = cli.gitRoot(dir);
  if (root) return { cwd: dir, root, project: cli.projectName(root), flags: [] };
  // Outside git, Ember would name the project after the innermost folder.
  const project = path.basename(top);
  return { cwd: dir, root, project, flags: ['--project', project] };
}

/** What this extension knows about one repository's size. */
class Sizes {
  constructor() {
    /** Lines typed and saved since Ember last measured this repository. */
    this.sinceMeasured = 0;
    /** The same since the last commit. */
    this.sinceCommit = 0;
    /** Lines typed before that commit, until Ember measures again. */
    this.committed = 0;
    /** @type {string | undefined} */
    this.head = undefined;
  }

  /** @param {number} lines */
  typed(lines) {
    this.sinceMeasured += lines;
    this.sinceCommit += lines;
  }

  measured() {
    this.sinceMeasured = 0;
    this.committed = 0;
  }

  /**
   * Whether the size Ember would log for this repository is no more than what
   * was typed here. `ember event` measures everything that changed since the
   * last edit it logged, an AI's lines too. When that is more than you typed,
   * the edit is logged with no size: some of those lines are not yours.
   * @param {string} root
   */
  async fits(root) {
    const [top, head, stat] = await Promise.all([
      cli.git(root, ['rev-parse', '--show-toplevel']),
      cli.git(root, ['rev-parse', '-q', '--verify', 'HEAD']),
      cli.git(root, ['diff', 'HEAD', '--numstat']),
    ]);
    const now = head.out.trim();
    if (this.head !== undefined && this.head !== now) {
      this.committed += this.sinceCommit;
      this.sinceCommit = 0;
    }
    this.head = now;
    if (!top.ok || !stat.ok) return true; // Ember can't measure it either.
    const before = cli.readJson(path.join(cli.dataDir(), 'worktree.json'))?.[top.out.trim()];
    if (!before) return true; // The first time, Ember logs no size.
    const { added, removed } = sumNumstat(stat.out);
    const lines = Math.abs(added - before.added) + Math.abs(removed - before.removed);
    return Math.max(lines, 1) <= this.sinceMeasured + this.committed;
  }
}

/** Add up `git diff --numstat`, as Ember does. @param {string} text */
function sumNumstat(text) {
  let added = 0;
  let removed = 0;
  for (const line of text.split('\n')) {
    const [a, r] = line.split('\t');
    added += /^\d+$/.test(a) ? Number(a) : 0;
    removed += /^\d+$/.test(r ?? '') ? Number(r) : 0;
  }
  return { added, removed };
}

/** @param {string} text */
const hash = (text) => createHash('sha256').update(text).digest('hex');

class Edits {
  /**
   * @param {{
   *   ember: () => string | undefined,
   *   say: (line: string) => void,
   *   logged: (result: {ok: boolean, err: string}) => void,
   *   wait?: () => number,
   * }} on
   */
  constructor(on) {
    this.on = on;
    this.wait = on.wait ?? (() => MIN_WAIT_MS + Math.random() * (MAX_WAIT_MS - MIN_WAIT_MS));
    /** Saved edits not logged yet, by repository or folder. @type {Map<string, {place: Place, files: Set<string>}>} */
    this.due = new Map();
    /** @type {Map<string, Sizes>} */
    this.sizes = new Map();
    /** A file's text before the typing now going on in it. @type {Map<string, Promise<string | undefined>>} */
    this.before = new Map();
    /** @type {NodeJS.Timeout | undefined} */
    this.timer = undefined;
    this.nextAt = 0;
    /** @type {Promise<void>} */
    this.busy = Promise.resolve();
  }

  /** The first typed character since the last save. @param {string} file */
  started(file) {
    if (this.before.has(file)) return;
    this.before.set(
      file,
      fs.stat(file)
        .then((s) => (s.size > MAX_COMPARE ? undefined : fs.readFile(file, 'utf8').then(hash)))
        .catch(() => undefined),
    );
  }

  /**
   * A file was saved.
   * @param {string} file
   * @param {string} text
   * @param {Place} place
   * @param {{typed: boolean, lines: number}} got what was typed in it since the last save
   */
  async saved(file, text, place, got) {
    const before = this.before.get(file);
    this.before.delete(file);
    // Asked now, not when the edit is logged: this is when the watcher sees it.
    const { paused } = cli.control();
    const watched =
      place.root !== undefined && cli.watched(place.root, Math.floor(Date.now() / 1000));
    if (place.root) this.#size(place.root).typed(got.lines);
    if (!got.typed || paused) return;
    if (watched) {
      this.on.say('Left an edit to `ember auto on hand-edits`, which is watching this project.');
      return;
    }
    if ((await before) === hash(text)) return; // Typed and taken back.
    const key = place.root ?? place.cwd;
    const due = this.due.get(key) ?? { place, files: new Set() };
    due.place = place;
    due.files.add(file);
    this.due.set(key, due);
    this.#schedule();
  }

  #schedule() {
    if (this.timer) return;
    this.timer = setTimeout(() => void this.flush(), Math.max(0, this.nextAt - Date.now()));
  }

  /** Log everything saved so far. */
  flush() {
    clearTimeout(this.timer);
    this.timer = undefined;
    const due = [...this.due.values()];
    this.due.clear();
    this.nextAt = Date.now() + this.wait();
    this.busy = this.busy.then(async () => {
      for (const d of due) await this.#log(d.place, [...d.files]);
    });
    return this.busy;
  }

  /**
   * @param {Place} place
   * @param {string[]} files
   */
  async #log(place, files) {
    const ember = this.on.ember();
    if (!ember) return;
    let measured = true;
    if (place.root) {
      // Ember doesn't see changes in files git ignores, so they count for nothing.
      const asked = files.map((f) => `${f}\0`).join('');
      const ignored = await cli.git(place.root, ['check-ignore', '-z', '--stdin'], asked);
      const skip = ignored.out.split('\0').filter(Boolean).length;
      if (skip >= files.length) return;
      measured = await this.#size(place.root).fits(place.root);
    }
    const args = ['event', 'human_edit', '--tool', 'vscode', ...place.flags];
    // With no repository to look at, Ember logs "size unknown" instead of
    // counting an AI's lines as yours.
    const env = measured ? {} : { GIT_DIR: path.join(cli.dataDir(), 'no-such-repository') };
    const result = await cli.run(ember, args, { cwd: place.cwd, env });
    if (result.ok && measured && place.root) this.#size(place.root).measured();
    this.on.say(
      result.ok
        ? `Told Ember about a hand edit${measured ? '' : ' (size left out: other changes are mixed in)'}.`
        : `Ember could not log a hand edit: ${result.err.trim()}`,
    );
    this.on.logged(result);
  }

  /** @param {string} root */
  #size(root) {
    let s = this.sizes.get(root);
    if (!s) this.sizes.set(root, (s = new Sizes()));
    return s;
  }
}

module.exports = { Edits, Sizes, placeOf, sumNumstat };
