// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { execFileSync } = require('node:child_process');
const Module = require('node:module');

// `panel.js` needs VS Code only to draw. These tests use its other functions.
// `readcheck.js` gets a stand-in with what it asks for.
const load = Module.prototype.require;
const fake = { workspace: {}, window: {} };
Module.prototype.require = function (id) {
  return id === 'vscode' ? fake : load.apply(this, [id]);
};

const { Typing, KEYBOARD } = require('../src/typing');
const { Sizes, placeOf, sumNumstat } = require('../src/edits');
const { startedByYou, stillThere, agentIn } = require('../src/runs');
const { duration, fromExport, goalLines } = require('../src/panel');
const cli = require('../src/cli');
const { Reads, added, commitsSince } = require('../src/reads');
const { ReadCheck } = require('../src/readcheck');

const HERE = { here: true, undo: false, now: 0 };
const insert = (line, char, text) => ({ line, char, endLine: line, removed: 0, text });

function temp(t) {
  const dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'ember-vscode-')));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function useDataDir(t) {
  const dir = temp(t);
  const before = process.env.EMBER_DIR;
  process.env.EMBER_DIR = dir;
  t.after(() => {
    if (before === undefined) delete process.env.EMBER_DIR;
    else process.env.EMBER_DIR = before;
  });
  return dir;
}

test('a character followed by the cursor moving by keyboard is typing', () => {
  const t = new Typing();
  t.change([insert(2, 4, 'a')], HERE);
  assert.equal(t.cursor([{ line: 2, char: 5 }], KEYBOARD, 5), true);
  assert.deepEqual(t.take(), { typed: true, lines: 2 });
  assert.deepEqual(t.take(), { typed: false, lines: 0 });
});

test('the same change is not typing when anything about it differs', () => {
  const cases = {
    'no cursor reason, as an API edit gives': [insert(0, 0, 'a'), HERE, 1, undefined, 5],
    'cursor somewhere else': [insert(0, 0, 'a'), HERE, 9, KEYBOARD, 5],
    'cursor moved much later': [insert(0, 0, 'a'), HERE, 1, KEYBOARD, 5000],
    'another file or window': [insert(0, 0, 'a'), { ...HERE, here: false }, 1, KEYBOARD, 5],
    undo: [insert(0, 0, 'a'), { ...HERE, undo: true }, 1, KEYBOARD, 5],
    'a paste, which moves the cursor the same way': [insert(0, 0, 'abc'), HERE, 3, KEYBOARD, 5],
    'more than one line': [insert(0, 0, 'a\nb'), HERE, 1, KEYBOARD, 5],
    'only a deletion': [{ line: 0, char: 1, endLine: 0, removed: 1, text: '' }, HERE, 1, KEYBOARD, 5],
  };
  for (const [name, [change, how, char, kind, at]] of Object.entries(cases)) {
    const t = new Typing();
    t.change([change], how);
    assert.equal(t.cursor([{ line: 0, char }], kind, at), false, name);
    assert.equal(t.take().typed, false, name);
  }
});

test('a key press after an AI edit does not claim that edit', () => {
  const t = new Typing();
  t.change([insert(0, 0, 'x')], HERE);
  assert.equal(t.cursor([{ line: 0, char: 1 }], undefined, 3), false);
  // The arrow key moves the cursor by keyboard.
  assert.equal(t.cursor([{ line: 0, char: 1 }], KEYBOARD, 100), false);
});

test('Enter and Backspace count only after typing', () => {
  const enter = insert(0, 1, '\n  ');
  const t = new Typing();
  t.change([enter], HERE);
  t.cursor([{ line: 1, char: 2 }], undefined, 1);
  assert.deepEqual(t.take(), { typed: false, lines: 0 });

  t.change([insert(0, 0, 'a')], HERE);
  t.cursor([{ line: 0, char: 1 }], KEYBOARD, 1);
  t.change([enter], HERE);
  t.cursor([{ line: 1, char: 2 }], undefined, 2);
  t.change([insert(1, 2, 'b')], HERE);
  t.cursor([{ line: 1, char: 3 }], KEYBOARD, 3);
  // One line changed (2, as git counts) and one added.
  assert.deepEqual(t.take(), { typed: true, lines: 3 });
});

test('several cursors and closed brackets are typing', () => {
  const t = new Typing();
  t.change([insert(3, 0, 'a'), insert(1, 0, 'a')], HERE);
  assert.equal(t.cursor([{ line: 1, char: 1 }, { line: 3, char: 1 }], KEYBOARD, 1), true);
  t.change([insert(5, 2, '()')], HERE);
  assert.equal(t.cursor([{ line: 5, char: 3 }], KEYBOARD, 1), true);
});

test('a size is used only when it is no more than what was typed', async (t) => {
  const data = useDataDir(t);
  const repo = temp(t);
  const git = (...args) =>
    execFileSync('git', ['-C', repo, '-c', 'user.name=T', '-c', 'user.email=t@example.com', ...args]);
  const lines = (n) => fs.writeFileSync(path.join(repo, 'a.txt'), 'x\n'.repeat(n));
  git('init', '-q');
  // Ember files its last look under the path git gives, which on Windows isn't
  // spelled as Node spells it.
  const top = git('rev-parse', '--show-toplevel').toString().trim();
  const measuredAt = (added) =>
    fs.writeFileSync(
      path.join(data, 'worktree.json'),
      JSON.stringify({ [top]: { added, removed: 0, bytes: 0, fingerprint: '' } }),
    );
  lines(0);
  git('add', '.');
  git('commit', '-qm', 'first');

  const s = new Sizes();
  lines(5);
  assert.equal(await s.fits(repo), true, 'Ember has no earlier look, so it logs no size');
  measuredAt(0);
  s.typed(5);
  assert.equal(await s.fits(repo), true, 'five typed, five new');
  lines(105);
  assert.equal(await s.fits(repo), false, 'a hundred more came from somewhere else');
  s.typed(100);
  assert.equal(await s.fits(repo), true, 'typing catches up');
  s.measured();
  measuredAt(105);
  git('commit', '-qam', 'second');
  s.typed(2);
  assert.equal(await s.fits(repo), true, 'the lines a commit took away were typed');
});

test('numstat adds up as Ember does it', () => {
  assert.deepEqual(sumNumstat('3\t1\ta.rs\n10\t0\tb.txt\n-\t-\timage.png\n'), { added: 13, removed: 1 });
  assert.deepEqual(sumNumstat(''), { added: 0, removed: 0 });
});

test('projects are named as Ember names them', (t) => {
  const dir = temp(t);
  fs.mkdirSync(path.join(dir, 'game', '.git'), { recursive: true });
  fs.mkdirSync(path.join(dir, 'game', 'src'));
  const game = placeOf(path.join(dir, 'game', 'src'), path.join(dir, 'game', 'src'));
  assert.equal(game.project, 'game');
  assert.deepEqual(game.flags, []);
  const plain = placeOf(path.join(dir, 'notes', 'deep'), path.join(dir, 'notes'));
  assert.deepEqual(plain.flags, ['--project', 'notes']);
});

test('the hand-edits watcher has the project only while it is on and looking', (t) => {
  const data = useDataDir(t);
  const root = temp(t);
  const now = 1_700_000_000;
  const write = (hand_edits, last_ai) => {
    fs.writeFileSync(path.join(data, 'control.json'), JSON.stringify({ paused: false, excluded: [], hand_edits }));
    fs.mkdirSync(path.join(data, 'hand-edits'), { recursive: true });
    fs.writeFileSync(path.join(data, 'hand-edits', 'a.json'), JSON.stringify({ root, project: 'x', last_ai, running: {} }));
  };
  assert.equal(cli.watched(root, now), false);
  write(true, now - 60);
  assert.equal(cli.watched(root, now), true);
  assert.equal(cli.watched(data, now), false, 'another folder');
  write(true, now - 1800);
  assert.equal(cli.watched(root, now), false, 'half an hour after the last AI use');
  write(false, now - 60);
  assert.equal(cli.watched(root, now), false, 'switched off');
  // Not chosen: on once you were told about it.
  write(undefined, now - 60);
  assert.equal(cli.watched(root, now), false, 'not told yet');
  fs.writeFileSync(path.join(data, 'control.json'), JSON.stringify({ hand_edits: null, hand_told: true }));
  assert.equal(cli.watched(root, now), true, 'on by default');
});

test('with no AI around, the watcher has the projects you used lately while you code', (t) => {
  const data = useDataDir(t);
  const root = temp(t);
  const now = 1_700_000_000;
  const json = (name, value) => fs.writeFileSync(path.join(data, name), JSON.stringify(value));
  const told = { hand_told: true, activity_told: true };
  fs.mkdirSync(path.join(data, 'hand-edits'), { recursive: true });
  json('control.json', told);
  json('hand-edits/a.json', { root, project: 'x', last_ai: 0, last_you: now - 86_400, running: {} });
  assert.equal(cli.watched(root, now), false, 'nothing says that you use a coding app');
  fs.writeFileSync(path.join(data, 'activity_at_work'), String(now - 10));
  assert.equal(cli.watched(root, now), true);
  assert.equal(cli.watched(root, now + 51), false, 'the watcher takes only what is saved within a minute');
  for (const off of ['hand_edits', 'hand_coding', 'activity']) {
    json('control.json', { ...told, [off]: false });
    assert.equal(cli.watched(root, now), false, `${off} switched off`);
  }
  json('control.json', told);
  // It looks at five, the ones used last.
  for (let i = 0; i < 5; i++) {
    const file = `hand-edits/b${i}.json`;
    json(file, { root: path.join(data, `other${i}`), project: 'y', last_ai: 0, last_you: now - 60 });
  }
  assert.equal(cli.watched(root, now), false, 'the sixth is not looked at');
  json('hand-edits/a.json', { root, project: 'x', last_ai: 0, last_you: now - 31 * 86_400 });
  assert.equal(cli.watched(root, now), false, 'forgotten after a month');
});

test('a linked worktree has the name of its repository', (t) => {
  const dir = temp(t);
  const git = (cwd, ...args) =>
    execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@example.com', ...args], { cwd });
  const game = path.join(dir, 'game');
  fs.mkdirSync(game);
  git(game, 'init', '-q');
  git(game, 'commit', '-q', '--allow-empty', '-m', 'first');
  git(game, 'worktree', 'add', '-q', 'trees/fix-jump');
  const tree = path.join(game, 'trees', 'fix-jump');
  assert.equal(placeOf(tree, tree).project, 'game');
  assert.equal(placeOf(game, game).project, 'game');
  git(dir, 'clone', '-q', '--bare', game, 'shop.git');
  git(path.join(dir, 'shop.git'), 'worktree', 'add', '-q', path.join(dir, 'fix'));
  assert.equal(placeOf(path.join(dir, 'fix'), dir).project, 'shop');
});

test("Ember.js's own `ember` is not mistaken for Ember", async (t) => {
  if (process.platform === 'win32') return t.skip('uses a shell script');
  const dir = temp(t);
  const fake = (name, says) => {
    fs.mkdirSync(path.join(dir, name));
    const file = path.join(dir, name, 'ember');
    fs.writeFileSync(file, `#!/bin/sh\necho "${says}"\n`, { mode: 0o755 });
    return file;
  };
  const js = fake('js', 'ember-cli: 6.1.0');
  const ours = fake('ours', 'ember 0.1.1');
  assert.equal(await cli.find(js), undefined);
  assert.equal(await cli.find(ours), ours);
  const found = cli.candidates('', { PATH: [path.dirname(js), path.dirname(ours)].join(path.delimiter) });
  assert.deepEqual(found.slice(0, 2), [js, ours]);
});

test('a run is yours only when everything says so', () => {
  const m = { now: 1000, focused: true, lastHand: 990, lastOther: 0, agent: false };
  assert.equal(startedByYou(m), true);
  assert.equal(startedByYou({ ...m, focused: false }), false);
  assert.equal(startedByYou({ ...m, agent: true }), false);
  assert.equal(startedByYou({ ...m, agent: undefined }), false);
  assert.equal(startedByYou({ ...m, lastOther: 995 }), false, 'an AI edited last');
  assert.equal(startedByYou({ ...m, lastHand: 600 }), false, 'nobody touched the editor lately');
  assert.equal(stillThere(m, 5), true);
  assert.equal(stillThere({ ...m, lastHand: 700 }, 600), false, 'a long run you left alone');
});

test('an agent is seen by project', () => {
  const live = { now: 100, agents: [{ project: 'a', running: true, last_seen: 50 }, { project: 'b', running: false, last_seen: 95 }, { project: 'c', running: false, last_seen: 20 }] };
  assert.equal(agentIn(live, 'a'), true);
  assert.equal(agentIn(live, 'b'), true, 'just stopped');
  assert.equal(agentIn(live, 'c'), false);
  assert.equal(agentIn('error', 'a'), undefined);
});

test('the streak counts days with ten minutes, and today only adds', () => {
  const row = (date, credited_secs, project = 'game') => ({ date, project, credited_secs });
  const data = (days) => ({ generated_at: Date.UTC(2026, 11, 24, 20) / 1000, utc_offset_minutes: 480, days });
  // 20:00 UTC is already the 25th at UTC+8.
  const past = [row('2026-12-24', 400), row('2026-12-24', 300, 'site'), row('2026-12-23', 600), row('2026-12-21', 9000)];
  assert.deepEqual(fromExport(data(past), 'game'), { projectSecs: 0, streak: 2 });
  assert.deepEqual(fromExport(data([...past, row('2026-12-25', 660)]), 'game'), { projectSecs: 660, streak: 3 });
  assert.deepEqual(fromExport(data([]), 'game'), { projectSecs: 0, streak: 0 });
});

test('goals and times read well', () => {
  assert.deepEqual(goalLines('No goals yet. Try `ember goal set 2`\n'), []);
  assert.deepEqual(goalLines('daily   all projects             1h 0m of 2h 0m (50%)\n'), ['daily all projects 1h 0m of 2h 0m (50%)']);
  assert.equal(duration(59), '0m');
  assert.equal(duration(3_725), '1h 2m');
});

// ---- the read check ----

const numbered = (n, from = 0) => Array.from({ length: n }, (_, i) => `let line${from + i} = ${i};`);
const all = (lines) => lines.map((text, line) => ({ line, text }));

/** A file where every line is new. */
function newFile(lines, path = 'a.js') {
  const reads = new Reads();
  reads.file(path).text(lines);
  reads.fresh(path, all(lines));
  reads.sign(0);
  return reads;
}

test('lines count as on screen only after long enough, and only while someone is there', () => {
  const lines = numbered(400);
  const flown = newFile(lines);
  // Flying through 400 lines in 5 seconds, 40 at a time.
  for (let i = 0; i < 10; i++) flown.look('a.js', [[i * 40, i * 40 + 39]], 500, i * 500);
  assert.deepEqual(flown.total(), { lines: 400, seen: 0 });

  const read = newFile(lines);
  for (let i = 0; i < 31; i++) read.look('a.js', [[0, 39]], 500, i * 500);
  assert.equal(read.total().seen, 0, 'not yet');
  for (let i = 31; i < 33; i++) read.look('a.js', [[0, 39]], 500, i * 500);
  assert.equal(read.total().seen, 40);
  assert.deepEqual(read.check('a.js').unseen.slice(0, 2), [40, 41]);

  const away = newFile(lines);
  for (let i = 0; i < 1000; i++) away.look('a.js', [[0, 39]], 500, 61_000 + i * 500);
  assert.equal(away.total().seen, 0, 'no sign of anyone for over a minute');

  const tiny = newFile(numbered(2));
  tiny.look('a.js', [[0, 0]], 500, 0);
  assert.equal(tiny.total().seen, 0, 'a one line window is no shortcut');
});

test('blank lines and brackets are not counted, and a line keeps its state when it moves', () => {
  const lines = ['a();', '', '}', 'b();', 'a();'];
  const reads = newFile(lines);
  assert.equal(reads.total().lines, 3);
  for (let i = 0; i < 4; i++) reads.look('a.js', [[0, 3]], 1000, 0);
  assert.deepEqual(reads.check('a.js'), { all: 3, unseen: [4] }, 'the same text twice is two lines');
  const moved = ['new();', '  a();', '', '}', '\tb();', 'a();'];
  reads.file('a.js').text(moved);
  reads.fresh('a.js', all(moved));
  assert.deepEqual(reads.check('a.js'), { all: 4, unseen: [0, 5] });
});

test('lines you typed are yours, also after more are put in above them', () => {
  const reads = newFile(['ai();', 'mine();', 'more();']);
  reads.typed('a.js', [1]);
  assert.deepEqual(reads.check('a.js'), { all: 2, unseen: [0, 2] });
  reads.changed('a.js', [{ line: 0, char: 0, endLine: 0, removed: 0, text: 'top();\n' }], false);
  const now = ['top();', 'ai();', 'mine();', 'more();'];
  reads.saved('a.js', now);
  reads.file('a.js').text(now);
  reads.fresh('a.js', all(now));
  assert.deepEqual(reads.check('a.js').unseen, [0, 1, 3]);
  assert.deepEqual(reads.committed('a.js', all(now), now), { lines: 3, seen: 0 });
});

test('a completion taken in a line you began is not yours, an undo changes nothing', () => {
  const taken = { line: 0, char: 2, endLine: 0, removed: 0, text: 'nction go() {\n  return 1;' };
  for (const [keep, lines] of [[false, 2], [true, 1]]) {
    const reads = newFile(['fu']);
    reads.typed('a.js', [0]);
    reads.changed('a.js', [taken], keep);
    const now = ['function go() {', '  return 1;'];
    reads.file('a.js').text(now);
    reads.fresh('a.js', all(now));
    assert.equal(reads.total().lines, lines);
  }
});

test('what is kept between windows holds no code and no file names', () => {
  const lines = ['secret();', 'other();', 'typed();'];
  const reads = newFile(lines, 'hidden/name.js');
  reads.typed('hidden/name.js', [2]);
  reads.saved('hidden/name.js', lines);
  for (let i = 0; i < 4; i++) reads.look('hidden/name.js', [[0, 0]], 1000, 0);
  const kept = reads.keep();
  const text = JSON.stringify(kept);
  for (const part of ['secret', 'other', 'typed()', 'hidden', 'name']) assert.ok(!text.includes(part), part);
  const again = new Reads(JSON.parse(text));
  again.file('hidden/name.js').text(lines);
  again.fresh('hidden/name.js', all(lines));
  assert.deepEqual(again.total(), { lines: 2, seen: 1 });
  assert.notEqual(new Reads().seed, new Reads().seed);
});

test('the new lines in a diff', () => {
  const diff = [
    'diff --git a/a b.js b/a b.js', '--- a/a b.js\t', '+++ b/a b.js\t',
    '@@ -1 +1,2 @@ f()', '-old', '+one\r', '+++ b/fake.js',
    '@@ -9,2 +11 @@', '--- a/gone', '-x', '+three', '\\ No newline at end of file',
    'diff --git a/gone.js b/gone.js', '--- a/gone.js', '+++ /dev/null', '@@ -1 +0,0 @@', '-x',
    'diff --git a/package-lock.json b/package-lock.json', '--- a/package-lock.json', '+++ b/package-lock.json',
    '@@ -0,0 +1 @@', '+{}',
  ].join('\n');
  assert.deepEqual([...added(diff)], [
    ['a b.js', [{ line: 0, text: 'one' }, { line: 1, text: '++ b/fake.js' }, { line: 10, text: 'three' }]],
  ]);
});

test('only commits made here are looked at, not what was pulled or merged', () => {
  const log = [
    'ffff 600 commit (amend): better', 'eeee 500 commit: two', 'dddd 400 pull: Fast-forward',
    'cccc 300 checkout: moving from a to b', 'bbbb 200 commit: one', 'aaaa 100 commit (initial): start', '',
  ].join('\n');
  assert.deepEqual(commitsSince(log, 'aaaa', 0), [
    { from: 'aaaa', to: 'bbbb' }, { from: 'dddd', to: 'eeee' }, { from: 'eeee', to: 'ffff' },
  ]);
  assert.deepEqual(commitsSince(log, 'aaaa', 450).map((s) => s.to), ['eeee', 'ffff']);
  assert.deepEqual(commitsSince(log, 'ffff', 0), []);
  assert.deepEqual(commitsSince(log, '9999', 0), [], 'somewhere this list does not go');
  assert.deepEqual(commitsSince(log, '', 0)[0], { from: undefined, to: 'aaaa' }, 'no commit before');
});

/** The read check with a real repository, a stand-in for VS Code and one for `ember`. */
function readCheck(t, says = 'on') {
  const data = useDataDir(t);
  const root = path.join(temp(t), 'game');
  fs.mkdirSync(root);
  const git = (...args) =>
    execFileSync('git', ['-c', 'user.name=x', '-c', 'user.email=x@example.com', ...args], { cwd: root, encoding: 'utf8' });
  git('init', '-q');
  const calls = path.join(data, 'calls');
  const ember = path.join(data, 'ember');
  fs.writeFileSync(ember, `#!/bin/sh\necho "$@" >> '${calls}'\n[ "$2" = --check ] && echo ${says}\nexit 0\n`, { mode: 0o755 });
  const bar = { show() { this.shown = true; }, hide() { this.shown = false; }, dispose() {} };
  const settings = { readCheck: true };
  const memory = new Map();
  Object.assign(fake, {
    ThemeColor: class {}, OverviewRulerLane: {}, StatusBarAlignment: {},
    Range: class { constructor(line) { this.line = line; } },
    window: {
      state: { focused: true }, visibleTextEditors: [],
      createStatusBarItem: () => bar, createTextEditorDecorationType: () => ({ dispose() {} }),
    },
    workspace: { textDocuments: [], getConfiguration: () => ({ get: (k) => settings[k] }) },
  });
  const start = () => {
    const check = new ReadCheck({
      ember: () => ember, say: () => {},
      here: () => ({ cwd: root, root, project: 'game', flags: [] }),
      memory: { get: (k) => memory.get(k), update: async (k, v) => void memory.set(k, JSON.parse(JSON.stringify(v))) },
    });
    t.after(() => check.dispose());
    return check;
  };
  /** Ask git now, after any look that is going on. */
  const look = async (check) => {
    while (check.busy) await new Promise((r) => setTimeout(r, 5));
    await check.refresh();
  };
  const watch = (check, name, from, to) => {
    const { reads } = check.repos.get(root);
    reads.sign(0);
    for (let i = 0; i < 100; i++) reads.look(name, [[from, to]], 500, 0);
  };
  const told = () => {
    const text = fs.existsSync(calls) ? fs.readFileSync(calls, 'utf8') : '';
    return text.split('\n').filter((l) => l.includes('--lines'));
  };
  const write = (name, lines) => {
    fs.mkdirSync(path.dirname(path.join(root, name)), { recursive: true });
    fs.writeFileSync(path.join(root, name), lines.join('\n') + '\n');
  };
  return { root, git, bar, settings, start, look, watch, told, write, data, memory };
}
const POSIX = { skip: process.platform === 'win32' && 'uses a shell script' };

test('the read check counts a commit once, and never what was pulled in', POSIX, async (t) => {
  const r = readCheck(t);
  r.write('old.js', numbered(5));
  r.git('add', '.');
  r.git('commit', '-qm', 'start');
  let check = r.start();
  await r.look(check);
  assert.equal(r.bar.shown, false, 'nothing new');

  r.write('old.js', [...numbered(5), ...numbered(3, 50)]);
  r.write('sub dir/new ü.js', numbered(20, 100));
  r.write('yarn.lock', numbered(900));
  await r.look(check);
  assert.match(r.bar.text, /0 of 23 AI lines/);
  r.watch(check, 'sub dir/new ü.js', 0, 9);
  check.show();
  assert.match(r.bar.text, /10 of 23 AI lines/);
  await r.look(check);
  check.dispose();

  // A new window still knows, and the commit was made while none was open.
  r.git('add', '.');
  r.git('commit', '-qm', 'more');
  check = r.start();
  await r.look(check);
  assert.deepEqual(r.told(), ['read-check --lines 23 --seen 10']);
  assert.equal(r.bar.shown, false);
  await r.look(check);
  assert.equal(r.told().length, 1, 'once');

  // Someone else's work arrives by a merge.
  r.git('checkout', '-qb', 'side', 'HEAD~1');
  r.write('theirs.js', numbered(30, 200));
  r.git('add', '.');
  r.git('commit', '-qm', 'theirs');
  r.git('checkout', '-q', '-');
  await r.look(check);
  const before = r.told().length;
  r.git('merge', '-q', '--no-edit', 'side');
  await r.look(check);
  assert.equal(r.told().length, before);
  const kept = JSON.stringify([...r.memory]);
  for (const part of ['old.js', 'new', 'line1']) assert.ok(!kept.includes(part), part);
});

test('the first commit of a repository is counted too', POSIX, async (t) => {
  const r = readCheck(t);
  const check = r.start();
  r.write('a.js', numbered(4));
  await r.look(check);
  assert.match(r.bar.text, /0 of 4/);
  r.git('add', '.');
  r.git('commit', '-qm', 'start');
  await r.look(check);
  assert.deepEqual(r.told(), ['read-check --lines 4 --seen 0']);
});

test('a commit made while it was off is not counted when it is on again', POSIX, async (t) => {
  const r = readCheck(t);
  r.write('a.js', numbered(4));
  const check = r.start();
  await r.look(check);
  r.watch(check, 'a.js', 0, 1);
  const control = path.join(r.data, 'control.json');
  fs.writeFileSync(control, '{"paused":true}');
  await r.look(check);
  assert.equal(r.bar.shown, false);
  fs.rmSync(control);
  await r.look(check);
  assert.match(r.bar.text, /2 of 4/, 'a pause forgets nothing');
  for (const off of [() => fs.writeFileSync(control, '{"paused":true}'), () => (r.settings.readCheck = false)]) {
    off();
    r.write(`${r.git('ls-files').length}.js`, numbered(9));
    r.git('add', '.');
    r.git('commit', '-qm', 'quiet');
    await r.look(check);
    fs.rmSync(control, { force: true });
    r.settings.readCheck = true;
    await r.look(check);
    assert.deepEqual(r.told(), []);
  }
});

test('nothing is marked or counted when turned off, paused or not allowed', POSIX, async (t) => {
  for (const how of ['setting', 'paused', 'off', '']) {
    await t.test(how || 'an older ember', async (t) => {
      const r = readCheck(t, how === 'off' || how === '' ? how : 'on');
      if (how === 'setting') r.settings.readCheck = false;
      if (how === 'paused') fs.writeFileSync(path.join(r.data, 'control.json'), '{"paused":true}');
      const check = r.start();
      r.write('a.js', numbered(4));
      await r.look(check);
      r.git('add', '.');
      r.git('commit', '-qm', 'start');
      await r.look(check);
      assert.notEqual(r.bar.shown, true);
      assert.deepEqual(r.told(), []);
      assert.equal(r.memory.size, 0);
    });
  }
});
