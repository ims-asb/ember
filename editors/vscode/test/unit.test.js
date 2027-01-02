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
const load = Module.prototype.require;
Module.prototype.require = function (id) {
  return id === 'vscode' ? {} : load.apply(this, [id]);
};

const { Typing, KEYBOARD } = require('../src/typing');
const { Sizes, placeOf, sumNumstat } = require('../src/edits');
const { startedByYou, stillThere, agentIn } = require('../src/runs');
const { duration, fromExport, goalLines } = require('../src/panel');
const cli = require('../src/cli');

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
