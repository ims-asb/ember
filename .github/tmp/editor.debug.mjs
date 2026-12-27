// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// Starts a real VS Code with this extension and a real `ember`, and presses its
// keys. Everything lives in one temporary folder, Ember's log included.
//
// Two kinds of VS Code work:
// - desktop VS Code, downloaded by @vscode/test-electron (the default);
// - code-server, which is VS Code in a browser tab: set CODE_SERVER to its
//   out/node/entry.js, CODE_SERVER_NODE to the Node it needs, and CHROMIUM to a
//   Chromium.

import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium, _electron } from 'playwright-core';

const here = path.dirname(fileURLToPath(import.meta.url));
const extension = path.dirname(here);
const exe = process.platform === 'win32' ? '.exe' : '';
const target = process.env.CARGO_TARGET_DIR ?? path.join(extension, '..', '..', 'target');
/** The real programs, built from this repository. */
export const EMBER = path.resolve(process.env.EMBER_BIN ?? path.join(target, 'debug', `ember${exe}`));

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** The keys as this system has them: a Mac uses Command, and has no Ctrl+Home or Ctrl+End. */
export function key(name, mac = process.platform === 'darwin') {
  if (!mac) return name;
  return name.replace(/Control\+((?:Shift\+)?)Home$/, 'Meta+$1ArrowUp')
    .replace(/Control\+((?:Shift\+)?)End$/, 'Meta+$1ArrowDown')
    .replace('Control+', 'Meta+');
}

/** Wait until `look` gives something, or fail with `what`. */
export async function until(what, look, ms = 15_000) {
  const end = Date.now() + ms;
  for (;;) {
    const got = await look();
    if (got) return got;
    if (Date.now() > end) throw new Error(`timed out: ${what}`);
    await sleep(100);
  }
}

export async function freePort() {
  const s = net.createServer().listen(0, '127.0.0.1');
  await new Promise((r) => s.once('listening', r));
  const { port } = s.address();
  await new Promise((r) => s.close(r));
  return port;
}

/** A temporary home: Ember's data folder and the projects. */
export class Home {
  constructor() {
    this.dir = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'ember-editor-')));
    this.data = path.join(this.dir, 'ember');
    this.work = path.join(this.dir, 'work');
    fs.mkdirSync(this.data);
    fs.mkdirSync(this.work);
    this.env = {
      ...process.env,
      HOME: this.dir,
      USERPROFILE: this.dir,
      EMBER_DIR: this.data,
      EMBER_AUTO_SYNC: '0',
      EMBER_VSCODE_TEST_WAIT_MS: '300',
      // Shells and tasks must not find another copy.
      PATH: [path.dirname(EMBER), process.env.PATH].join(path.delimiter),
    };
  }

  ember(...args) {
    return execFileSync(EMBER, args, { cwd: this.work, env: this.env, encoding: 'utf8' });
  }

  /** What an AI tool's own hook does. */
  hook(event, project, more = {}) {
    execFileSync(EMBER, ['hook', 'claude-code'], {
      env: this.env,
      input: JSON.stringify({ hook_event_name: event, session_id: 's1', cwd: path.join(this.work, project), ...more }),
    });
  }

  git(project, ...args) {
    const id = ['-c', 'user.name=Test', '-c', 'user.email=test@example.com'];
    return execFileSync('git', ['-C', path.join(this.work, project), ...id, ...args], { env: this.env, encoding: 'utf8' });
  }

  /** A project with files, in git unless told otherwise. */
  project(name, files, git = true) {
    for (const [file, text] of Object.entries(files)) this.write(`${name}/${file}`, text);
    if (!git) return;
    this.git(name, 'init', '-q');
    this.git(name, 'add', '.');
    this.git(name, 'commit', '-qm', 'first');
  }

  write(file, text) {
    const full = path.join(this.work, file);
    fs.mkdirSync(path.dirname(full), { recursive: true });
    fs.writeFileSync(full, text);
  }

  read(file) {
    return fs.readFileSync(path.join(this.work, file), 'utf8');
  }

  /** Every logged event, oldest first. */
  events() {
    const file = path.join(this.data, 'ledger.jsonl');
    if (!fs.existsSync(file)) return [];
    const lines = fs.readFileSync(file, 'utf8').split('\n').filter(Boolean);
    return lines.map((l) => JSON.parse(l)).map((e) => e.event ?? e);
  }

  edits() {
    return this.events().filter((e) => JSON.stringify(e.kind).includes('human_edit'));
  }

  remove() {
    try {
      fs.rmSync(this.dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    } catch (error) {
      // Windows keeps VS Code's own files locked for a while after it closes.
      if (process.platform !== 'win32') throw error;
    }
  }
}

/** The windows start side by side, and two downloads of VS Code at once spoil each other. */
let download;

/** One VS Code window. */
export class Editor {
  /**
   * @param {Home} home
   * @param {{settings?: object, env?: object, folder?: string}} [opt] `folder`: opened, instead of all projects
   */
  static async open(home, opt = {}) {
    const user = path.join(home.dir, 'vscode');
    const extensions = path.join(home.dir, 'extensions');
    const settings = {
      'security.workspace.trust.enabled': false,
      'workbench.startupEditor': 'none',
      'telemetry.telemetryLevel': 'off',
      'update.mode': 'none',
      'extensions.autoCheckUpdates': false,
      'extensions.autoUpdate': false,
      'chat.disableAIFeatures': true,
      'git.enabled': false,
      'files.autoSave': 'off', // On by default in a browser.
      'files.simpleDialog.enable': true,
      'window.dialogStyle': 'custom',
      // Draws the terminal as text that a test can read.
      'terminal.integrated.gpuAcceleration': 'off',
      ...opt.settings,
    };
    fs.mkdirSync(path.join(user, 'User'), { recursive: true });
    fs.writeFileSync(path.join(user, 'User', 'settings.json'), JSON.stringify(settings));
    const env = { ...home.env, ...opt.env };
    const e = new Editor();
    e.home = home;
    e.folder = path.join(home.work, opt.folder ?? '');
    if (process.env.CODE_SERVER) await e.#browser(user, extensions, env);
    else await e.#desktop(user, extensions, env);
    try {
      await e.page.waitForSelector('.monaco-workbench', { timeout: 60_000 });
      await e.page.waitForSelector('#ember-time\\.ember\\.status, [id*="ember.status"]', { timeout: 60_000 });
      await until('the extension to start', async () => !(await e.status()).includes('loading') && (await e.status()) !== 'Ember');
    } catch (error) {
      console.log('OPEN FAILED', String(error).slice(0, 1500));
      try {
        execFileSync('screencapture', ['-x', '/tmp/screen.png']);
        execFileSync('sips', ['-Z', '1100', '-s', 'format', 'jpeg', '-s', 'formatOptions', '45', '/tmp/screen.png', '--out', '/tmp/screen.jpg']);
        console.log('PICTURE screen', fs.readFileSync('/tmp/screen.jpg').toString('base64'));
      } catch (x) {
        console.log('no screen picture', String(x).slice(0, 200));
      }
      console.log('PAGE', (await e.page.locator('body').innerText().catch((x) => String(x))).slice(0, 3000));
      const shot = await e.page.screenshot({ type: 'jpeg', quality: 40, scale: 'css' }).catch(() => null);
      if (shot) console.log('PICTURE open-failed', shot.toString('base64'));
      throw error;
    }
    return e;
  }

  async #browser(user, extensions, env) {
    fs.mkdirSync(extensions, { recursive: true });
    for (const [from, name] of [[extension, 'ember.ember-time-0.1.0'], [path.join(here, 'fake-ai'), 'ember-test.fake-ai-0.0.1']]) {
      fs.cpSync(from, path.join(extensions, name), {
        recursive: true,
        filter: (f) => !path.relative(from, f).startsWith('node_modules'),
      });
    }
    const port = await freePort();
    const out = fs.openSync(path.join(this.home.dir, 'server.log'), 'w');
    this.server = spawn(
      process.env.CODE_SERVER_NODE ?? process.execPath,
      [process.env.CODE_SERVER, '--auth', 'none', '--bind-addr', `127.0.0.1:${port}`, '--user-data-dir', user,
        '--extensions-dir', extensions, '--disable-telemetry', '--disable-update-check', '--disable-workspace-trust'],
      { env, stdio: ['ignore', out, out], detached: true },
    );
    const url = `http://127.0.0.1:${port}`;
    await until('code-server to start', () => fetch(`${url}/healthz`).then((r) => r.ok, () => false), 30_000);
    this.app = await chromium.launch({ executablePath: process.env.CHROMIUM, args: ['--no-sandbox', '--no-proxy-server'] });
    this.page = await this.app.newPage({ viewport: { width: 1280, height: 800 } });
    await this.page.goto(`${url}/?folder=${encodeURIComponent(this.folder)}`);
  }

  async #desktop(user, extensions, env) {
    const { downloadAndUnzipVSCode } = await import('@vscode/test-electron');
    download ??= downloadAndUnzipVSCode(process.env.VSCODE_VERSION ?? 'stable');
    let executablePath = await download;
    // VS Code on a Mac renamed its program from Electron to Code, which this downloader doesn't know yet.
    if (process.platform === 'darwin' && !fs.existsSync(executablePath)) {
      executablePath = path.join(path.dirname(executablePath), 'Code');
    }
    this.app = await _electron.launch({
      executablePath,
      env,
      args: ['--use-mock-keychain', '--no-sandbox', '--disable-gpu-sandbox', '--skip-welcome', '--skip-release-notes', '--disable-workspace-trust',
        `--user-data-dir=${user}`, `--extensions-dir=${extensions}`, `--extensionDevelopmentPath=${extension}`,
        `--extensionDevelopmentPath=${path.join(here, 'fake-ai')}`, this.folder],
    });
    this.page = await this.app.firstWindow();
  }

  /** The status bar item's words. */
  async status() {
    const item = this.page.locator('[id*="ember.status"]').first();
    return (await item.innerText()).trim();
  }

  async command(title) {
    await this.page.keyboard.press('F1');
    const input = this.page.locator('.quick-input-widget input').first();
    await input.waitFor({ state: 'visible' });
    await input.fill(`>${title}`);
    await this.page.locator('.quick-input-list .monaco-list-row', { hasText: title }).first().waitFor();
    await this.page.keyboard.press('Enter');
    await sleep(400);
  }

  /** Open a file and put the cursor at its end. */
  async file(name) {
    await this.page.keyboard.press(key('Control+p'));
    const input = this.page.locator('.quick-input-widget input').first();
    await input.waitFor({ state: 'visible' });
    await input.fill(name);
    // The list still shows other files for a moment, so choose by name and folder.
    const base = path.posix.basename(name);
    const dir = path.posix.dirname(name).replaceAll('/', path.sep); // As the list shows it.
    const row = this.page.locator('.quick-input-list .monaco-list-row', { has: this.page.getByText(base, { exact: true }) });
    await (dir === '.' ? row : row.filter({ hasText: dir })).first().click();
    await input.waitFor({ state: 'hidden' });
    await this.page.locator('.tab.active', { hasText: base }).waitFor();
    await sleep(500);
    await this.end();
  }

  async end() {
    await this.page.keyboard.press(key('Control+End'));
    await sleep(100);
  }

  async type(text) {
    await this.page.keyboard.type(text, { delay: 30 });
    // Put away any suggestion, so the next Enter is only an Enter.
    await this.page.keyboard.press('Escape');
    await sleep(100);
  }

  async press(...keys) {
    for (const name of keys) {
      await this.page.keyboard.press(key(name));
      await sleep(80);
    }
  }

  async save() {
    await this.page.keyboard.press(key('Control+s'));
    await until('the save', async () => (await this.page.locator('.tab.active.dirty').count()) === 0);
  }

  async panel() {
    await this.command('Ember: Show Today');
    await sleep(500);
    return (await this.page.locator('.pane-body .monaco-list-row').allInnerTexts()).map((t) => t.replace(/\s+/g, ' ').trim());
  }

  async picture(name) {
    if (!process.env.PICTURES) return;
    fs.mkdirSync(process.env.PICTURES, { recursive: true });
    await this.page.screenshot({ path: path.join(process.env.PICTURES, `${name}.png`) });
  }

  async close() {
    await this.app?.close().catch(() => {});
    if (this.server) {
      const gone = new Promise((r) => this.server.once('exit', r));
      try {
        process.kill(-this.server.pid);
      } catch {}
      await Promise.race([gone, sleep(3000)]);
    }
  }
}
