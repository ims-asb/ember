// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// Finding and running the `ember` program, and reading the few files of its
// own that say how it is set up. This extension writes none of them.

const { execFile } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const WINDOWS = process.platform === 'win32';
/** The hand-edits watcher follows a repository this long after an AI was used in it. */
const WATCH_SECS = 30 * 60;

/**
 * Run a program without a shell. Never rejects.
 * @param {string} file
 * @param {string[]} args
 * @param {{cwd?: string, env?: NodeJS.ProcessEnv, input?: string, timeout?: number}} [opt]
 * @returns {Promise<{ok: boolean, code: number | undefined, out: string, err: string}>}
 */
function run(file, args, opt = {}) {
  return new Promise((resolve) => {
    const child = execFile(
      file,
      args,
      {
        cwd: opt.cwd,
        env: { ...process.env, ...opt.env },
        timeout: opt.timeout ?? 30_000,
        maxBuffer: 64 * 1024 * 1024,
        windowsHide: true,
      },
      (error, out, err) => {
        const code = typeof error?.code === 'number' ? error.code : error ? undefined : 0;
        resolve({ ok: !error, code, out, err: err || error?.message || '' });
      },
    );
    child.stdin?.on('error', () => {}); // it may end before reading everything
    child.stdin?.end(opt.input ?? '');
  });
}

/**
 * Every place `ember` may be, best first. An editor started from a dock or menu
 * often has a shorter PATH than your terminal, so the installer's folders are
 * looked in too.
 * @param {string} setting
 * @param {NodeJS.ProcessEnv} env
 * @returns {string[]}
 */
function candidates(setting, env = process.env) {
  if (setting) return [setting.replace(/^~(?=[/\\])/, os.homedir())];
  const exe = WINDOWS ? 'ember.exe' : 'ember';
  const dirs = (env.PATH ?? '').split(path.delimiter).filter((d) => path.isAbsolute(d));
  if (env.EMBER_INSTALL_DIR) dirs.push(env.EMBER_INSTALL_DIR);
  if (WINDOWS && env.LOCALAPPDATA) dirs.push(path.join(env.LOCALAPPDATA, 'Ember', 'bin'));
  dirs.push(path.join(os.homedir(), '.local', 'bin'), path.join(os.homedir(), '.cargo', 'bin'));
  const files = [...new Set(dirs)].map((d) => path.join(d, exe));
  // `ember setup` notes where it is, for the desktop app or a folder of your own.
  const noted = note(env);
  if (noted) files.push(noted);
  return files.filter((f) => fs.existsSync(f));
}

/** The program named in Ember's data folder, or undefined. @param {NodeJS.ProcessEnv} env */
function note(env) {
  const dir = env.EMBER_DIR || path.join(os.homedir(), '.ember');
  try {
    const file = fs.readFileSync(path.join(dir, 'program'), 'utf8').trim();
    return path.isAbsolute(file) ? file : undefined;
  } catch {
    return undefined;
  }
}

/**
 * The path of a working `ember`, or undefined. Ember.js has a command line tool
 * with the same name, so each one is asked who it is.
 * @param {string} setting
 */
async function find(setting) {
  for (const file of candidates(setting)) {
    const { ok, out } = await run(file, ['--version'], { timeout: 10_000 });
    if (ok && /^ember \d+\.\d+/.test(out)) return file;
  }
  return undefined;
}

/** Ember's data folder. */
function dataDir() {
  return process.env.EMBER_DIR || path.join(os.homedir(), '.ember');
}

/** @param {string} file @returns {any} */
function readJson(file) {
  try {
    return JSON.parse(fs.readFileSync(file, 'utf8'));
  } catch {
    return undefined;
  }
}

/** Whether tracking is paused, and whether `ember auto on hand-edits` is on. */
function control() {
  const c = readJson(path.join(dataDir(), 'control.json'));
  // Not chosen: on once you were told about it.
  return { paused: c?.paused === true, handEdits: (c?.hand_edits ?? c?.hand_told) === true };
}

/**
 * Whether Ember's own watcher is looking at this repository now. It logs your
 * edits there itself, so this extension must not.
 * @param {string} root
 * @param {number} now seconds since 1970
 */
function watched(root, now) {
  if (!control().handEdits) return false;
  const dir = path.join(dataDir(), 'hand-edits');
  let names;
  try {
    names = fs.readdirSync(dir);
  } catch {
    return false;
  }
  const real = realpath(root);
  return names.some((name) => {
    const note = readJson(path.join(dir, name));
    return (
      typeof note?.root === 'string' &&
      realpath(note.root) === real &&
      now - Number(note.last_ai) < WATCH_SECS
    );
  });
}

/** @param {string} p */
function realpath(p) {
  try {
    return fs.realpathSync.native(p);
  } catch {
    return p;
  }
}

/**
 * The nearest folder with `.git`, as Ember finds a project's name.
 * @param {string} dir
 */
function gitRoot(dir) {
  for (let d = dir; ; d = path.dirname(d)) {
    if (fs.existsSync(path.join(d, '.git'))) return d;
    if (path.dirname(d) === d) return undefined;
  }
}

/**
 * Run git without letting the repository's settings start a program.
 * @param {string} root
 * @param {string[]} args
 * @param {string} [input]
 */
function git(root, args, input) {
  return run('git', ['--no-optional-locks', '-c', 'core.fsmonitor=false', '-C', root, ...args], {
    input,
  });
}

module.exports = { run, find, candidates, dataDir, readJson, control, watched, gitRoot, git };
