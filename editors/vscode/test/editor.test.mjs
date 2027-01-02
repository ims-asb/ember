// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// Runs in a real VS Code with real key presses and the real `ember`. See
// editor.mjs for how each window starts. The groups run side by side.

import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, test } from 'node:test';
import { Editor, EMBER, Home, freePort, sleep, until } from './editor.mjs';

/** Long enough for an edit that is going to be logged to show up. */
const QUIET = 2000;

/** A window and a home, put away at the end, with a picture if something failed. */
async function open(t, prepare, opt) {
  const home = new Home();
  t.after(() => home.remove());
  const more = await prepare(home, t);
  const editor = await Editor.open(home, { ...opt, ...more });
  t.after(() => editor.close());
  const step = (name, run) =>
    t.test(name, async () => {
      try {
        await run();
      } catch (error) {
        await editor.picture(`failed-${name.replace(/\W+/g, '-')}`);
        throw error;
      }
    });
  return { home, editor, step };
}

/**
 * Run `act`, then give the hand edits it caused. `wait`: one is expected, so
 * give a slow computer time for it.
 */
async function editsFrom(home, act, wait = false) {
  const before = home.edits().length;
  await act();
  if (wait) await until('a hand edit', () => home.edits().length > before).catch(() => {});
  await sleep(QUIET);
  return home.edits().slice(before);
}

const PROJECT = { 'a.js': 'let start = 0;\n', 'b.js': 'let other = 0;\n', '.gitignore': 'dist/\n', 'dist/out.js': 'x\n' };

// Each group keeps about one processor busy, and a starved window drops keys.
// On Windows only one window can be in front, and the extension counts nothing in the others.
const concurrency = process.platform === 'win32' ? 1 : Math.max(1, Math.min(3, os.availableParallelism() - 1));

describe('the extension in VS Code', { concurrency }, () => {
  test('typing', async (t) => {
    const { home, editor, step } = await open(t, (h) => {
      h.project('game', PROJECT);
      h.project('notes', { 'deep/n.txt': 'hi\n' }, false);
    });
    const one = async (act) => {
      const got = await editsFrom(home, act, true);
      assert.equal(got.length, 1, `one hand edit, got ${JSON.stringify(got)}`);
      return got[0];
    };

    await step('is logged once, after a save', async () => {
      await editor.file('game/a.js');
      await editor.type('let a = 1;');
      await sleep(QUIET);
      assert.equal(home.edits().length, 0, 'nothing before the save');
      const e = await one(() => editor.save());
      assert.equal(e.project, 'game');
      assert.equal(e.tool, 'vscode');
    });

    await step('carries the size that was typed', async () => {
      const e = await one(async () => {
        await editor.press('Enter');
        await editor.type('let b = 2;');
        await editor.press('Enter');
        await editor.type('let c = 3;');
        await editor.save();
      });
      assert.deepEqual([e.diff.added, e.diff.removed], [2, 0]);
    });

    await step('includes brackets the editor closes, corrections and typing over a selection', async () => {
      await one(async () => {
        await editor.press('Enter');
        await editor.type('go(1');
        await editor.press('Backspace');
        await editor.type('2');
        await editor.press('Shift+Home');
        await editor.type('k');
        await editor.save();
      });
    });

    await step('works with an input method, as for Chinese', async () => {
      const cdp = await editor.page.context().newCDPSession(editor.page);
      const e = await one(async () => {
        await editor.press('Enter');
        await cdp.send('Input.imeSetComposition', { text: 'ni', selectionStart: 2, selectionEnd: 2 });
        await sleep(100);
        await cdp.send('Input.imeSetComposition', { text: 'nihao', selectionStart: 5, selectionEnd: 5 });
        await sleep(100);
        await cdp.send('Input.insertText', { text: '你好' });
        await sleep(100);
        await editor.save();
      });
      assert.match(home.read('game/a.js'), /你好/);
      assert.equal(e.project, 'game');
    });

    await step('uses the workspace folder as the project outside git', async () => {
      await editor.file('notes/deep/n.txt');
      const e = await one(async () => {
        await editor.type('more');
        await editor.save();
      });
      assert.equal(e.project, 'work');
      assert.equal(e.diff, undefined);
      await editor.file('game/a.js');
    });

    await step('that was taken back is not logged', async () => {
      const got = await editsFrom(home, async () => {
        await editor.type('xy');
        await editor.press('Backspace', 'Backspace');
        await editor.save();
      });
      assert.deepEqual(got, []);
    });

    await step('in a file git ignores is not logged', async () => {
      const got = await editsFrom(home, async () => {
        await editor.press('Control+n');
        await editor.press('Control+w');
        await editor.file('game/dist/out.js');
        await editor.type('built');
        await editor.save();
      });
      assert.deepEqual(got, []);
    });

    await step('leaves no code, file name or path in the log', () => {
      const text = fs.readFileSync(path.join(home.data, 'ledger.jsonl'), 'utf8');
      for (const secret of ['a.js', 'n.txt', 'dist', 'let ', '你好', home.dir]) {
        assert.ok(!text.includes(secret), `${secret} is in the log`);
      }
      for (const e of home.edits()) {
        for (const key of Object.keys(e)) assert.ok(['ts', 'project', 'tool', 'kind', 'diff'].includes(key), key);
      }
    });
  });

  test('changes nobody typed', async (t) => {
    const { home, editor, step } = await open(t, (h) => h.project('game', PROJECT));
    await editor.file('game/a.js');
    /** Make a change, check it reached the disk, and check it was not logged. */
    const none = async (mark, act) => {
      const got = await editsFrom(home, async () => {
        const old = home.read('game/a.js');
        await act();
        await until(`${mark} on disk`, async () => {
          await editor.save();
          const now = home.read('game/a.js');
          return now !== old && now.includes(mark);
        });
      });
      assert.deepEqual(got, []);
    };

    await step('an AI diff applied by an extension', () =>
      none('// AI: applied diff', () => editor.command('Fake AI Apply Diff')));
    await step('an AI edit at the cursor', () =>
      none('let ai = 3;', () => editor.command('Fake AI Editor Edit')));
    await step('AI text streamed one character at a time', () =>
      none('streamed();', async () => {
        await editor.end();
        await editor.command('Fake AI Stream Text');
        await sleep(1200);
      }));
    await step('an AI snippet', () =>
      none('ai(x);', async () => {
        await editor.command('Fake AI Snippet');
        await editor.press('Escape');
      }));

    await step('an inline completion taken with Tab, after typing that was already logged', async () => {
      await editor.end();
      await editor.press('Enter');
      const typed = await editsFrom(home, async () => {
        await editor.page.keyboard.type('zz', { delay: 60 });
        await editor.page.locator('.ghost-text, .ghost-text-decoration').first().waitFor();
        await editor.save();
      }, true);
      assert.equal(typed.length, 1, 'the two typed letters');
      await editor.command('Trigger Inline Suggestion');
      await editor.page.locator('.ghost-text, .ghost-text-decoration').first().waitFor();
      await none('zzGhost(1, 2, 3);', () => editor.press('Tab'));
    });

    await step('a paste with the keyboard, however short', async () => {
      await editor.press('Control+Home', 'Shift+End', 'Control+c', 'Control+End');
      await none('zzGhost(1, 2, 3);// AI: applied diff', () => editor.press('Control+v'));
      await editor.press('Control+Home', 'Shift+ArrowRight', 'Shift+ArrowRight', 'Shift+ArrowRight', 'Control+c', 'Control+End');
      await none('// AI: applied diff// ', () => editor.press('Control+v'));
    });
    await step('undo and redo', async () => {
      await none('ai(x);', () => editor.press('Control+z'));
      await none('// AI: applied diff// ', () => editor.press('Control+Shift+z'));
    });

    await step('an agent that writes the file on disk', async () => {
      const got = await editsFrom(home, async () => {
        home.write('game/a.js', `${home.read('game/a.js')}\nfromDisk();\n`);
        await until('the new text', () => editor.page.locator('.view-line', { hasText: 'fromDisk' }).count());
        await editor.press('Control+End', 'ArrowUp', 'Control+s');
      });
      assert.deepEqual(got, []);
    });

    await step("an agent's lines are not in the size of the next typed edit", async () => {
      home.write('game/b.js', 'let agent = 0;\n'.repeat(200));
      const got = await editsFrom(home, async () => {
        await editor.end();
        await editor.type('mine');
        await editor.save();
      }, true);
      assert.equal(got.length, 1);
      assert.equal(got[0].diff, undefined, 'the size is unknown, not 200 lines');
    });
  });

  test('pause, excluded folders and auto-save', async (t) => {
    const { home, editor, step } = await open(
      t,
      (h) => {
        h.project('game', PROJECT);
        h.project('secret', PROJECT);
        h.ember('exclude', path.join(h.work, 'secret'));
      },
      { settings: { 'files.autoSave': 'afterDelay', 'files.autoSaveDelay': 200 } },
    );
    const type = (file, text, wait) =>
      editsFrom(home, async () => {
        await editor.type(text);
        await until('the auto-save', () => home.read(file).includes(text));
      }, wait);

    await step('auto-save counts as a save', async () => {
      await editor.file('game/a.js');
      assert.ok((await type('game/a.js', 'auto', true)).length >= 1);
    });
    await step('nothing is logged in an excluded folder', async () => {
      await editor.file('secret/a.js');
      assert.deepEqual(await type('secret/a.js', 'hidden'), []);
    });
    await step('the pause command stops everything, and resume starts it again', async () => {
      await editor.file('game/a.js');
      await editor.command('Ember: Pause Tracking');
      await until('the paused status', async () => (await editor.status()).includes('paused'));
      await editor.picture('paused');
      assert.deepEqual(await type('game/a.js', 'quiet'), []);
      await editor.command('Ember: Resume Tracking');
      await until('the usual status', async () => (await editor.status()).includes('You'));
      assert.ok((await type('game/a.js', 'loud', true)).length >= 1);
    });
    await step('a pause made outside the editor counts at once', async () => {
      home.ember('pause');
      assert.deepEqual(await type('game/a.js', 'outside'), []);
      home.ember('resume');
    });
  });

  test('with `ember auto on hand-edits`', async (t) => {
    const { home, editor, step } = await open(t, (h) => {
      h.project('game', PROJECT);
      h.ember('auto', 'on', 'hand-edits');
    });
    await step('typing before any AI use is logged here', async () => {
      await editor.file('game/a.js');
      const got = await editsFrom(home, async () => {
        await editor.type('before();');
        await editor.save();
      }, true);
      assert.deepEqual(got.map((e) => e.tool), ['vscode']);
    });
    await step('while the watcher looks, one edit is logged once, by the watcher', async () => {
      const before = home.edits().length;
      home.hook('UserPromptSubmit', 'game', { prompt: 'add a double jump to the player' });
      home.hook('Stop', 'game');
      // Its first look learns the files, and it skips the 10 s after an agent.
      await sleep(65_000);
      await editor.end();
      await editor.press('Enter');
      await editor.type('byHand(1);');
      await editor.press('Enter');
      await editor.type('byHand(2);');
      await editor.save();
      await until('the watcher to log it', () => home.edits().length > before, 60_000);
      await sleep(55_000); // Another look.
      const got = home.edits().slice(before);
      assert.deepEqual(got.map((e) => e.tool), ['hand-edits']);
    });
    await step("the edit isn't logged again when the watcher is switched off", async () => {
      const got = await editsFrom(home, async () => {
        home.ember('auto', 'off', 'hand-edits');
        await editor.save();
      });
      assert.deepEqual(got, []);
    });
  });

  test('tests and debugging', async (t) => {
    const { home, editor, step } = await open(t, (h) => {
      const task = (label, group) => ({ label, group, type: 'process', command: process.execPath, args: ['-e', 'setTimeout(() => {}, 1500)'], problemMatcher: [] });
      h.project('game', {
        ...PROJECT,
        '.vscode/tasks.json': JSON.stringify({ version: '2.0.0', tasks: [task('Unit tests', { kind: 'test', isDefault: true }), task('Chores', 'none')] }),
        '.vscode/launch.json': JSON.stringify({ version: '0.2.0', configurations: [{ type: 'node', request: 'launch', name: 'Run', program: '${workspaceFolder}/run.js', console: 'internalConsole' }] }),
        'run.js': 'setTimeout(() => {}, 1500);\n',
      });
      return { folder: 'game' };
    });
    const runs = async (act, wait = false) => {
      const count = () => home.events().filter((e) => e.kind === 'test_run');
      const before = count().length;
      await act();
      if (wait) await until('a test run', () => count().length > before, 30_000).catch(() => {});
      await sleep(wait ? QUIET : 6000);
      return count().slice(before);
    };
    const click = async () => {
      await editor.file('a.js');
      await editor.press('ArrowLeft', 'ArrowRight');
    };

    await step('a test task you start is a test run', async () => {
      await click();
      const [e, ...rest] = await runs(() => editor.command('Tasks: Run Test Task'), true);
      assert.deepEqual(rest, []);
      assert.equal(e.project, 'game');
      assert.equal(e.tool, 'vscode');
      assert.ok(e.diff.secs >= 1 && e.diff.secs <= 5, `took ${e.diff.secs} s`);
    });
    await step('debugging is a test run', async () => {
      await click();
      const got = await runs(() => editor.press('F5'), true);
      assert.equal(got.length, 1);
      assert.ok(got[0].diff.secs >= 1);
    });
    await step('a test task right after an AI edit is not', async () => {
      await click();
      await editor.command('Fake AI Apply Diff');
      await sleep(1100);
      assert.deepEqual(await runs(() => editor.command('Tasks: Run Test Task')), []);
      await editor.save();
    });
    await step('a test task while an agent works is not', async () => {
      await click();
      home.hook('UserPromptSubmit', 'game', { prompt: 'run the tests and fix what fails' });
      assert.deepEqual(await runs(() => editor.command('Tasks: Run Test Task')), []);
    });
  });

  test('the panel and receipts', async (t) => {
    let server;
    const { home, editor, step } = await open(t, async (h) => {
      h.project('game', PROJECT);
      h.ember('goal', 'set', '2');
      server = await startServer(h, t);
      // Two real edits a few seconds apart, so there is some time to show.
      const cwd = path.join(h.work, 'game');
      for (let i = 0; i < 3; i++) {
        h.write('game/a.js', `edit ${i}\n`.repeat(i + 1));
        execFileSync(EMBER, ['event', 'human_edit', '--tool', 'vscode'], { cwd, env: h.env });
        if (i < 2) await sleep(2200);
      }
      return { folder: 'game' };
    });
    // The words in each terminal. An old one can still be there.
    const terminals = async () =>
      (await editor.page.locator('.terminal-wrapper .xterm-rows').allInnerTexts()).map((t) => t.replace(/\u00a0/g, ' ').trim());
    const asks = () => until("Ember's own question", async () => (await terminals()).some((t) => t.endsWith('Submit? [y/N]')));
    const startSubmit = async () => {
      await editor.command('Ember: Submit a Receipt');
      await editor.page.locator('.quick-input-list .monaco-list-row', { hasText: 'Last 24 hours' }).waitFor();
      await editor.press('Enter');
      await editor.page.locator('.monaco-dialog-box').waitFor();
    };
    const submitted = () => server.submissions();

    await step('the panel shows today, the project, the streak and the goal', async () => {
      const rows = await editor.panel();
      await editor.picture('panel');
      const all = rows.join(' | ');
      for (const word of ['You', 'AI alone', 'game', 'Streak', '0 days', 'Goal', 'of 2h']) {
        assert.ok(all.includes(word), `${word} in ${all}`);
      }
      assert.match(await editor.status(), /You 0m · AI 0m/);
    });
    await step('making a receipt writes a file and sends nothing', async () => {
      await editor.command('Ember: Make a Receipt');
      await editor.press('Enter');
      const input = editor.page.locator('.quick-input-widget input').first();
      const file = path.join(home.dir, 'receipt.json');
      await until('the save box', async () => (await input.inputValue()).includes('ember-game-'));
      await input.fill(file);
      await editor.press('Enter');
      await until('the file', () => fs.existsSync(file));
      assert.equal(JSON.parse(fs.readFileSync(file, 'utf8')).project, 'game');
      assert.equal(submitted(), 0);
    });
    await step('saying no in the box sends nothing and starts nothing', async () => {
      await startSubmit();
      await editor.picture('submit-box');
      await editor.press('Escape');
      await sleep(1000);
      assert.equal(await editor.page.locator('.terminal-wrapper').count(), 0);
      assert.equal(submitted(), 0);
    });
    await step('saying yes in the box still asks in the terminal, and no there sends nothing', async () => {
      await startSubmit();
      await editor.page.locator('.monaco-dialog-box button, .monaco-dialog-box .monaco-button', { hasText: 'Show me first' }).first().click();
      await asks();
      await editor.picture('submit-question');
      assert.equal(submitted(), 0);
      await editor.page.keyboard.type('n');
      await editor.press('Enter');
      await until('the refusal', async () => (await terminals()).some((t) => t.includes('nothing was submitted')));
      assert.equal(submitted(), 0);
    });
    await step('only y in the terminal submits', async () => {
      await startSubmit();
      await editor.page.locator('.monaco-dialog-box button, .monaco-dialog-box .monaco-button', { hasText: 'Show me first' }).first().click();
      await asks();
      await editor.page.keyboard.type('y');
      await editor.press('Enter');
      await until('the receipt', () => submitted() === 1);
    });
  });

  test('the read check', async (t) => {
    const code = (n, from = 0) => Array.from({ length: n }, (_, i) => `let line${from + i} = ${i};\n`).join('');
    const { home, editor, step } = await open(t, (h) => {
      h.project('game', PROJECT);
      h.hook('UserPromptSubmit', 'game', { prompt: 'write a long list' });
      h.hook('Stop', 'game');
      h.write('game/long.js', code(600));
      return { folder: 'game' };
    });
    const bar = async () => {
      const text = await editor.page.locator('[id*="ember.readCheck"]').first().innerText({ timeout: 1000 }).catch(() => '');
      const [, seen, lines] = /(\d+) of (\d+)/.exec(text) ?? [];
      return lines && [Number(seen), Number(lines)];
    };
    const kept = () => {
      const file = path.join(home.data, 'read-check.json');
      return fs.existsSync(file) ? Object.values(JSON.parse(fs.readFileSync(file, 'utf8')).projects.game)[0] : undefined;
    };
    await step('lines an AI wrote are marked', async () => {
      await editor.file('long.js');
      await until('the count', async () => (await bar())?.[1] === 600, 30_000);
      await editor.picture('read-check');
    });
    await step('flying through the file counts as nothing', async () => {
      const [before] = await bar();
      for (let i = 0; i < 12; i++) await editor.press('PageDown');
      await editor.press('Control+Home');
      await editor.press('Control+End');
      await editor.press('Control+Home');
      const [after] = await bar();
      assert.ok(after - before < 60, `${before} then ${after} of 600, with no more than the first screen of it`);
    });
    let seen;
    await step('staying on a screen counts that screen', async () => {
      await editor.press('ArrowDown');
      await until('a screen of lines', async () => (await bar())[0] >= 20, 90_000);
      [seen] = await bar();
      assert.ok(seen < 120, `${seen} of 600`);
    });
    await step('a commit keeps two numbers, and no time', async () => {
      const before = home.events().length;
      home.git('game', 'add', '.');
      home.git('game', 'commit', '-qm', 'more');
      await until('the numbers', () => kept() !== undefined, 90_000);
      assert.equal(kept().lines, 600);
      assert.ok(kept().seen >= seen && kept().seen < 120, JSON.stringify(kept()));
      assert.equal(home.events().length, before);
    });
  });

  // The other program of the same name is a shell script here.
  test('without ember', { skip: process.platform === 'win32' && 'uses a shell script' }, async (t) => {
    const { home, editor, step } = await open(t, (h) => {
      h.project('game', PROJECT);
      // Ember.js's tool of the same name.
      const bin = path.join(h.dir, 'bin');
      fs.mkdirSync(bin);
      fs.writeFileSync(path.join(bin, 'ember'), '#!/bin/sh\necho "ember-cli: 6.1.0"\n', { mode: 0o755 });
      return { env: { PATH: [bin, process.env.PATH].join(path.delimiter) } };
    });
    await step('it says so, in the status bar and the panel, and links the install steps', async () => {
      assert.match(await editor.status(), /Ember isn't installed/);
      await editor.command('Ember: Show Today');
      const welcome = editor.page.locator('.welcome-view-content');
      await welcome.getByText('See the install steps').waitFor();
      assert.match(await welcome.innerText(), /nothing is being counted/);
      await editor.picture('missing');
      await editor.page.locator('[id*="ember.status"]').first().click();
      await editor.page.locator('.notification-toast', { hasText: "Ember isn't installed" }).waitFor();
      await editor.page.locator('.notification-toast', { hasText: 'See the install steps' }).waitFor();
    });
    await step('typing still works and nothing is written', async () => {
      await editor.file('game/a.js');
      await editor.type('fine');
      await editor.save();
      await sleep(QUIET);
      assert.deepEqual(home.events(), []);
    });
    await step('setting its path makes it work without a restart', async () => {
      const file = path.join(home.dir, 'vscode', 'User', 'settings.json');
      const settings = JSON.parse(fs.readFileSync(file, 'utf8'));
      fs.writeFileSync(file, JSON.stringify({ ...settings, 'ember.path': EMBER }));
      const machine = path.join(home.dir, 'vscode', 'Machine');
      if (process.env.CODE_SERVER) {
        fs.mkdirSync(machine, { recursive: true });
        fs.writeFileSync(path.join(machine, 'settings.json'), JSON.stringify({ 'ember.path': EMBER }));
      }
      await until('the usual status', async () => (await editor.status()).includes('You'));
    });
  });
});

/** A local ember-server with one made-up account, signed in. */
async function startServer(home, t) {
  const port = await freePort();
  const db = path.join(home.dir, 'server.db');
  const exe = path.join(path.dirname(EMBER), path.basename(EMBER).replace('ember', 'ember-server'));
  const env = { ...home.env, EMBER_DB: db, EMBER_ADDR: `127.0.0.1:${port}`, EMBER_OPEN_SIGNUP: '1' };
  const child = spawn(exe, { env, stdio: 'ignore' });
  t.after(() => child.kill());
  const base = `http://127.0.0.1:${port}`;
  const signup = () =>
    fetch(`${base}/api/signup`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ username: 'tester' }) })
      .then((r) => (r.ok ? r.json() : undefined), () => undefined);
  const { token } = await until('the server', signup);
  const direct = { ...home.env, EMBER_TOKEN: token, NO_PROXY: '127.0.0.1', no_proxy: '127.0.0.1' };
  execFileSync(EMBER, ['login', '--server', base], { cwd: home.work, env: direct });
  for (const name of ['HTTP_PROXY', 'HTTPS_PROXY', 'ALL_PROXY', 'http_proxy', 'https_proxy', 'all_proxy']) delete home.env[name];
  const sent = path.join(home.data);
  return {
    /** How many receipts this computer says it submitted. */
    submissions: () => {
      const file = fs.readdirSync(sent).find((f) => f.startsWith('submitted'));
      if (!file) return 0;
      return fs.readFileSync(path.join(sent, file), 'utf8').split('\n').filter(Boolean).length;
    },
  };
}
