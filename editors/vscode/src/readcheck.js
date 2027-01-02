// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// The read check: marks new lines you didn't type until they were on your
// screen long enough to read. It never adds time. What leaves the editor is two
// numbers for each commit, given to `ember read-check`.

const vscode = require('vscode');
const fs = require('node:fs/promises');
const path = require('node:path');
const cli = require('./cli');
const { Reads, added, commitsSince, splitLines, GENERATED, MAX_BYTES } = require('./reads');

const TICK_MS = 500;
/** git is asked this often, or more rarely where it is slow. */
const GIT_EVERY_MS = 5000;
const GIT_SHARE = 10;
const ASK_EVERY_MS = 60_000;
/** Older commits aren't counted when a window opens again. */
const COMMIT_SECS = 86_400;
const MAX_LOOSE = 300;
const MAX_MARKS = 5000;
const EMPTY_TREE = '4b825dc642cb6eb9a060e54bf8d69288fbee4904';
const DIFF = [
  '-c', 'core.quotePath=false', 'diff', '-U0', '-M', '--no-color', '--no-ext-diff', '--no-textconv',
  '--ignore-submodules', '--src-prefix=a/', '--dst-prefix=b/',
];
const KEPT = 'readCheck';

/**
 * @typedef {import('./edits').Place} Place
 * @typedef {{
 *   root: string,
 *   reads: Reads,
 *   head: string | undefined,
 *   on: boolean,
 *   askedAt: number,
 *   disk: Map<string, {stamp: string, lines: string[]}>,
 *   kept: string,
 * }} Repo
 */

class ReadCheck {
  /**
   * @param {{
   *   ember: () => string | undefined,
   *   say: (line: string) => void,
   *   here: () => Place | undefined,
   *   memory: vscode.Memento,
   * }} on
   */
  constructor(on) {
    this.on = on;
    /** @type {Map<string, Repo>} */
    this.repos = new Map();
    /** @type {Repo | undefined} */
    this.repo = undefined;
    this.bar = vscode.window.createStatusBarItem('ember.readCheck', vscode.StatusBarAlignment.Right, 99);
    this.bar.name = 'Ember read check';
    this.bar.command = 'ember.nextUnseen';
    const color = new vscode.ThemeColor('charts.blue');
    this.mark = vscode.window.createTextEditorDecorationType({
      isWholeLine: true,
      borderStyle: 'solid',
      borderColor: color,
      borderWidth: '0 0 0 3px',
      overviewRulerColor: color,
      overviewRulerLane: vscode.OverviewRulerLane.Left,
    });
    this.last = Date.now();
    this.busy = false;
    this.closed = false;
    /** The text already given to `Reads`. @type {WeakMap<vscode.TextDocument, number>} */
    this.versions = new WeakMap();
    /** @type {NodeJS.Timeout | undefined} */
    this.timer = undefined;
    this.ticking = setInterval(() => this.#tick(), TICK_MS);
    void this.refresh();
  }

  get enabled() {
    return vscode.workspace.getConfiguration('ember').get('readCheck', true);
  }

  // ---- what git says ----

  /** Look at the repository you are in again. */
  async refresh() {
    if (this.busy || this.closed) return;
    this.busy = true;
    clearTimeout(this.timer);
    const from = Date.now();
    try {
      this.repo = await this.#look();
    } catch (error) {
      this.repo = undefined;
      this.on.say(`The read check stopped for now: ${error instanceof Error ? error.message : error}`);
    } finally {
      this.busy = false;
    }
    if (this.closed) return;
    this.show();
    const wait = Math.max(GIT_EVERY_MS, (Date.now() - from) * GIT_SHARE);
    this.timer = setTimeout(() => {
      if (vscode.window.state.focused) void this.refresh();
    }, wait);
  }

  /** @returns {Promise<Repo | undefined>} */
  async #look() {
    const place = this.on.here();
    if (!place?.root) return undefined;
    const key = `${KEPT}:${place.root}`;
    const known = this.on.memory.get(key) !== undefined;
    if (!this.enabled && !known) return undefined;
    const repo = this.#repoAt(place.root, key);
    const head = (await cli.git(repo.root, ['rev-parse', '-q', '--verify', 'HEAD'])).out.trim();
    const on = this.enabled && !cli.control().paused && (await this.#allowed(repo));
    if (on) {
      // First what was committed: those lines stop being new.
      if (repo.head !== undefined && repo.head !== head) await this.#commits(repo, repo.head);
      await this.#uncommitted(repo, head || EMPTY_TREE);
    }
    // Also while this is off: a commit made then is never counted later.
    const moved = repo.head !== head;
    repo.head = head;
    const kept = { head, ...repo.reads.keep(moved && on) };
    const text = JSON.stringify(kept);
    if ((on || known) && text !== repo.kept) {
      repo.kept = text;
      await this.on.memory.update(key, kept);
    }
    return on ? repo : undefined;
  }

  /** @param {string} root @param {string} key */
  #repoAt(root, key) {
    let repo = this.repos.get(root);
    if (!repo) {
      /** @type {any} */
      const kept = this.on.memory.get(key);
      repo = {
        root,
        reads: new Reads(kept),
        head: kept?.head,
        on: false,
        askedAt: 0,
        disk: new Map(),
        kept: '',
      };
      this.repos.set(root, repo);
    }
    return repo;
  }

  /**
   * Whether Ember may look at this project, and knows of an AI used in it. An
   * older `ember` doesn't know the question: then nothing is marked.
   * @param {Repo} repo
   */
  async #allowed(repo) {
    const ember = this.on.ember();
    if (!ember) return false;
    if (Date.now() - repo.askedAt < ASK_EVERY_MS) return repo.on;
    const r = await cli.run(ember, ['read-check', '--check'], { cwd: repo.root });
    repo.on = r.ok && r.out.trim() === 'on';
    repo.askedAt = Date.now();
    return repo.on;
  }

  /** @param {Repo} repo @param {string} base */
  async #uncommitted(repo, base) {
    const { root, reads } = repo;
    const [diff, loose] = await Promise.all([
      cli.git(root, [...DIFF, base, '--']),
      cli.git(root, ['ls-files', '--others', '--exclude-standard', '-z']),
    ]);
    if (!diff.ok || !loose.ok) return;
    /** @type {Map<string, import('./reads').Added[] | undefined>} */
    const files = added(diff.out);
    for (const name of loose.out.split('\0').slice(0, MAX_LOOSE)) {
      if (name && !GENERATED.test(name)) files.set(name, undefined);
    }
    for (const [name, lines] of files) {
      const text = await this.#text(repo, name);
      if (!text) {
        files.delete(name);
        continue;
      }
      // Between two saves the editor is ahead of git. `changed` keeps up with it.
      if (text.ahead && reads.files.get(name)?.fresh.size) continue;
      const file = reads.file(name);
      // A new file that is as it was: nothing to do.
      if (!lines && file.lines === text.lines && file.fresh.size) continue;
      if (file.lines !== text.lines) file.text(text.lines);
      reads.fresh(name, lines ?? text.lines.map((t, line) => ({ line, text: t })));
    }
    for (const [name, file] of [...reads.files]) {
      if (files.has(name)) continue;
      // You are typing in it and haven't saved.
      if (file.hand.size) reads.fresh(name, []);
      else reads.files.delete(name);
    }
    for (const name of [...repo.disk.keys()]) {
      if (!files.has(name)) repo.disk.delete(name);
    }
  }

  /**
   * A file's lines, from the editor if it is open there.
   * @param {Repo} repo
   * @param {string} name
   */
  async #text(repo, name) {
    const file = path.join(repo.root, name);
    const doc = vscode.workspace.textDocuments.find((d) => d.uri.scheme === 'file' && d.uri.fsPath === file);
    if (doc) {
      const text = doc.getText();
      if (text.length > MAX_BYTES) return undefined;
      return { lines: splitLines(text), ahead: doc.isDirty };
    }
    try {
      const s = await fs.stat(file);
      if (!s.isFile() || s.size > MAX_BYTES) return undefined;
      const stamp = `${s.size} ${s.mtimeMs}`;
      let known = repo.disk.get(name);
      if (known?.stamp !== stamp) {
        const text = await fs.readFile(file, 'utf8');
        known = { stamp, lines: text.includes('\0') ? [] : splitLines(text) };
        repo.disk.set(name, known);
      }
      return { lines: known.lines, ahead: false };
    } catch {
      return undefined; // gone again
    }
  }

  /** Tell Ember about what was committed since `head`. @param {Repo} repo @param {string} head */
  async #commits(repo, head) {
    const { root, reads } = repo;
    const log = await cli.git(root, ['log', '-g', '-n', '50', '--format=%H %ct %gs', 'HEAD', '--']);
    const since = Date.now() / 1000 - COMMIT_SECS;
    let [lines, seen] = [0, 0];
    for (const { from, to } of commitsSince(log.out, head, since)) {
      const diff = await cli.git(root, [...DIFF, from ?? EMPTY_TREE, to, '--']);
      const files = added(diff.out);
      for (const [name, text] of await this.#textsIn(root, to, [...files.keys()])) {
        const got = reads.committed(name, files.get(name) ?? [], text);
        lines += got.lines;
        seen += got.seen;
      }
    }
    const ember = this.on.ember();
    if (lines === 0 || !ember) return;
    const args = ['read-check', '--lines', String(lines), '--seen', String(seen)];
    const r = await cli.run(ember, args, { cwd: root });
    this.on.say(
      r.ok
        ? `Read check: ${seen} of ${lines} AI lines were on your screen before a commit.`
        : `Ember could not keep a read check: ${r.err.trim()}`,
    );
  }

  /**
   * Files as they are in a commit. Big ones are left out.
   * @param {string} root
   * @param {string} commit
   * @param {string[]} names
   * @returns {Promise<[string, string[]][]>}
   */
  async #textsIn(root, commit, names) {
    const ok = names.filter((n) => !n.includes('\n'));
    const ask = (/** @type {string[]} */ list) => list.map((n) => `${commit}:${n}\n`).join('');
    const sizes = (await cli.git(root, ['cat-file', '--batch-check=%(objectsize)'], ask(ok))).out.split('\n');
    /** @type {[string, string[]][]} */
    const out = [];
    for (const name of ok.filter((_, i) => Number(sizes[i]) <= MAX_BYTES)) {
      const r = await cli.git(root, ['cat-file', 'blob', `${commit}:${name}`]);
      if (r.ok) out.push([name, splitLines(r.out)]);
    }
    return out;
  }

  // ---- what you do ----

  /** The repository and name of a file in it. @param {vscode.Uri} uri */
  #find(uri) {
    const { repo } = this;
    if (!repo || uri.scheme !== 'file') return undefined;
    const name = path.relative(repo.root, uri.fsPath);
    if (!name || name.startsWith('..') || path.isAbsolute(name)) return undefined;
    return { reads: repo.reads, name: name.split(path.sep).join('/') };
  }

  /** You are there: a scroll, a click or a key. */
  sign() {
    for (const { reads } of this.repos.values()) reads.sign(Date.now());
  }

  /** @param {vscode.TextDocument} document @param {import('./typing').Change[]} changes @param {boolean} keep */
  changed(document, changes, keep) {
    const at = this.#find(document.uri);
    if (at) at.reads.changed(at.name, changes, keep);
  }

  /** @param {vscode.TextDocument} document @param {number[]} lines */
  typed(document, lines) {
    const at = this.#find(document.uri);
    if (at) at.reads.typed(at.name, lines);
  }

  /** @param {vscode.TextDocument} document */
  saved(document) {
    const at = this.#find(document.uri);
    if (at) at.reads.saved(at.name, splitLines(document.getText()));
  }

  // ---- what you see ----

  #tick() {
    const now = Date.now();
    // A computer that slept wasn't showing anything.
    const ms = Math.min(now - this.last, 2 * TICK_MS);
    this.last = now;
    const editor = vscode.window.activeTextEditor;
    if (!editor || !vscode.window.state.focused) return;
    const at = this.#find(editor.document.uri);
    if (!at || !at.reads.files.get(at.name)?.fresh.size) return;
    this.#follow(editor.document, at);
    const ranges = editor.visibleRanges.map(
      (r) => /** @type {[number, number]} */ ([r.start.line, r.end.line]),
    );
    if (at.reads.look(at.name, ranges, ms, now)) this.show();
  }

  /** Give `Reads` the text as it is now. @param {vscode.TextDocument} document @param {{reads: Reads, name: string}} at */
  #follow(document, at) {
    if (this.versions.get(document) === document.version) return;
    this.versions.set(document, document.version);
    at.reads.file(at.name).text(splitLines(document.getText()));
  }

  show() {
    const total = this.repo?.reads.total() ?? { lines: 0, seen: 0 };
    if (total.lines > 0) {
      this.bar.text = `$(eye) ${total.seen} of ${total.lines} AI lines`;
      this.bar.tooltip =
        `${total.seen} of ${total.lines} new lines you didn't type were on your screen here long enough to read. ` +
        "Ember can't tell whether you read them, or what you read in an AI tool's own window. " +
        'This never changes your time. Click for the next lines.';
      this.bar.show();
    } else this.bar.hide();
    for (const editor of vscode.window.visibleTextEditors) {
      const at = this.#find(editor.document.uri);
      const lines = at ? at.reads.check(at.name).unseen.slice(0, MAX_MARKS) : [];
      editor.setDecorations(
        this.mark,
        lines.map((l) => new vscode.Range(l, 0, l, 0)),
      );
    }
  }

  /** Go to the next lines that weren't on screen yet. */
  async next() {
    if (!this.enabled) {
      void vscode.window.showInformationMessage('Ember: the read check is turned off in the settings.');
      return;
    }
    this.sign();
    await this.refresh();
    const { repo } = this;
    const editor = vscode.window.activeTextEditor;
    const now = editor && this.#find(editor.document.uri)?.name;
    const names = repo ? [...repo.reads.files.keys()].sort() : [];
    const from = names.indexOf(now ?? '');
    // The rest of this file, the files after it, then from the start.
    const order = from < 0 ? names : [...names.slice(from), ...names.slice(0, from + 1)];
    for (const [i, name] of order.entries()) {
      const { unseen } = /** @type {Repo} */ (repo).reads.check(name);
      const after = i === 0 && name === now ? (editor?.selection.active.line ?? -1) : -1;
      const line = unseen.find((l) => l > after);
      if (line === undefined) continue;
      const file = vscode.Uri.file(path.join(/** @type {Repo} */ (repo).root, name));
      const shown = await vscode.window.showTextDocument(file);
      const at = new vscode.Range(line, 0, line, 0);
      shown.selection = new vscode.Selection(at.start, at.start);
      shown.revealRange(at, vscode.TextEditorRevealType.InCenterIfOutsideViewport);
      return;
    }
    void vscode.window.showInformationMessage(
      repo ? 'Ember: every new AI line here was on your screen.' : 'Ember: nothing to look at here.',
    );
  }

  dispose() {
    this.closed = true;
    clearInterval(this.ticking);
    clearTimeout(this.timer);
    this.bar.dispose();
    this.mark.dispose();
  }
}

module.exports = { ReadCheck };
