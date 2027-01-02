// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// Finding and running the `ember` program, and reading the few files of its
// own that say how it is set up. This extension writes none of them.

const { execFile } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const WINDOWS = process.platform === 'win32';
// When Ember's own watcher looks at a repository: see `handedits.rs`.
/** This long after an AI was used in it. */
const AI_SECS = 30 * 60;
/** With no AI around: this long after your last commit or counted edit in it. */
const REMEMBER_SECS = 30 * 86_400;
/** And only for a file saved this shortly after you used a coding app. */
const AT_WORK_SECS = 60;
/** At most this many repositories with AI around, and as many without. */
const MAX_REPOS = 5;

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

/** Whether tracking is paused, and what Ember watches for by itself. */
function control() {
  const c = readJson(path.join(dataDir(), 'control.json'));
  // Not chosen: on once you were told about it.
  const handEdits = (c?.hand_edits ?? c?.hand_told) === true;
  const activity = (c?.activity ?? c?.activity_told) === true;
  const alone = handEdits && activity && (c?.hand_coding ?? c?.hand_told) === true;
  return { paused: c?.paused === true, handEdits, alone };
}

/** Whether you used a coding app just now, as Ember's activity watcher notes it. @param {number} now */
function atWork(now) {
  try {
    const at = Number(fs.readFileSync(path.join(dataDir(), 'activity_at_work'), 'utf8').trim());
    return at > 0 && now - at <= AT_WORK_SECS;
  } catch {
    return false;
  }
}

/**
 * Whether Ember's own watcher is looking at this repository now. It logs your
 * edits there itself, so this extension must not.
 * @param {string} root
 * @param {number} now seconds since 1970
 */
function watched(root, now) {
  const { handEdits, alone } = control();
  if (!handEdits) return false;
  const dir = path.join(dataDir(), 'hand-edits');
  let names;
  try {
    names = fs.readdirSync(dir);
  } catch {
    return false;
  }
  const notes = names
    .map((name) => readJson(path.join(dir, name)))
    .filter((note) => typeof note?.root === 'string')
    .map((note) => {
      const ai = Number(note.last_ai) || 0;
      return { root: note.root, ai, used: Math.max(ai, Number(note.last_you) || 0) };
    });
  const aroundAi = notes
    .filter((n) => now - n.ai < AI_SECS)
    .sort((a, b) => b.ai - a.ai)
    .slice(0, MAX_REPOS);
  const others =
    alone && atWork(now)
      ? notes
          .filter((n) => !aroundAi.includes(n) && now - n.used < REMEMBER_SECS)
          .sort((a, b) => b.used - a.used)
          .slice(0, MAX_REPOS)
      : [];
  const real = realpath(root);
  return [...aroundAi, ...others].some((n) => realpath(n.root) === real);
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
 * The name Ember gives the repository at `root`. A linked worktree has the name
 * of the repository it was made from, so work in
 * `game/.claude/worktrees/fix-jump` is work on `game`.
 * @param {string} root
 */
function projectName(root) {
  let text;
  try {
    text = fs.readFileSync(path.join(root, '.git'), 'utf8');
  } catch {
    return path.basename(root); // a normal repository: `.git` is a folder
  }
  const gitdir = /^gitdir:(.*)/.exec(text)?.[1].trim();
  const worktrees = gitdir ? path.dirname(gitdir) : '';
  // A submodule's points into `modules` instead, and keeps its own name.
  if (path.basename(worktrees) !== 'worktrees') return path.basename(root);
  // The path can be relative.
  const repo = realpath(path.resolve(root, path.dirname(worktrees)));
  const name = path.basename(repo);
  // `game/.git`, or a bare repository: `game/.bare` or `game.git`.
  return name.startsWith('.') ? path.basename(path.dirname(repo)) : name.replace(/\.git$/, '');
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

module.exports = { run, find, candidates, dataDir, readJson, control, watched, gitRoot, projectName, git };
