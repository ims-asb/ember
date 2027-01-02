// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

const vscode = require('vscode');
const os = require('node:os');
const path = require('node:path');
const cli = require('./cli');
const { Typing, KEYBOARD, MAX_WAIT_MS } = require('./typing');
const { Edits, placeOf } = require('./edits');
const { startedByYou, stillThere, agentIn } = require('./runs');
const { Panel, details } = require('./panel');
const { ReadCheck } = require('./readcheck');

const INSTALL_URL = 'https://github.com/ims-asb/ember/blob/main/docs/install.md';
const LIVE_EVERY_MS = 60_000;
const DETAILS_EVERY_MS = 5 * 60_000;
/** A scroll this soon after an edit may be the edit's own doing. */
const MOVED_BY_EDIT_MS = 500;
const MOUSE = vscode.TextEditorSelectionChangeKind.Mouse;

const seconds = () => Math.floor(Date.now() / 1000);

/** @type {Edits | undefined} */
let edits;

/** @param {vscode.ExtensionContext} context */
async function activate(context) {
  const log = vscode.window.createOutputChannel('Ember');
  const say = (/** @type {string} */ line) =>
    log.appendLine(`${new Date().toLocaleTimeString()}  ${line}`);
  const panel = new Panel();
  /** @type {string | undefined} */
  let ember;
  /** Why the last event wasn't logged. */
  let problem = '';

  context.subscriptions.push(
    log,
    panel,
    vscode.window.createTreeView('ember.panel', { treeDataProvider: panel }),
  );

  // ---- what to show ----

  /** The folder and project you are in, by the active file or the first folder. */
  function here() {
    const uri = vscode.window.activeTextEditor?.document.uri;
    const mine = uri && place(uri);
    if (mine) return mine;
    const first = vscode.workspace.workspaceFolders?.find((f) => f.uri.scheme === 'file');
    return first && placeOf(first.uri.fsPath, first.uri.fsPath);
  }

  let refreshing = false;
  let detailsAt = 0;
  /** @type {Awaited<ReturnType<typeof details>>} */
  let more = { goals: undefined };
  let moreFor = '';

  async function refresh(all = false) {
    if (refreshing) return;
    refreshing = true;
    try {
      if (!ember || all) {
        ember = await cli.find(vscode.workspace.getConfiguration('ember').get('path', ''));
        if (!ember) return panel.show({ state: 'missing' });
      }
      const live = await readLive();
      if (typeof live === 'string') return panel.show({ state: 'error', error: live });
      const at = here();
      const project = at?.project;
      if (all || Date.now() - detailsAt > DETAILS_EVERY_MS || moreFor !== project) {
        more = await details(ember, project, at?.cwd);
        moreFor = project ?? '';
        detailsAt = Date.now();
      }
      if (problem) return panel.show({ state: 'error', error: problem });
      panel.show({ state: live.paused ? 'paused' : 'on', live, project, ...more });
    } finally {
      refreshing = false;
    }
  }

  /** `ember live`, or what went wrong. @returns {Promise<any>} */
  async function readLive() {
    if (!ember) return 'not installed';
    const r = await cli.run(ember, ['live']);
    // Removed or replaced since: look for it again next time.
    if (r.code === undefined) ember = undefined;
    if (!r.ok) return r.err.trim();
    try {
      return JSON.parse(r.out);
    } catch {
      return 'this version of ember is too old: run `ember update`';
    }
  }

  // ---- typing ----

  /** Where a file belongs, if it is one Ember may count. @param {vscode.Uri} uri */
  function place(uri) {
    if (uri.scheme !== 'file') return undefined;
    const folder = vscode.workspace.getWorkspaceFolder(uri);
    if (!folder) return undefined;
    const dir = path.dirname(uri.fsPath);
    if (dir.split(path.sep).includes('.git')) return undefined;
    return placeOf(dir, folder.uri.fsPath);
  }

  /** @type {Map<string, Typing>} */
  const typing = new Map();
  const saving = new Set();
  let lastHand = 0;
  let lastOther = 0;

  const wait = Number(process.env.EMBER_VSCODE_TEST_WAIT_MS);
  edits = new Edits({
    ember: () => ember,
    say,
    logged(result) {
      problem = result.ok ? '' : result.err.trim();
      void refresh();
    },
    wait: wait > 0 ? () => wait : undefined,
  });

  const readCheck = new ReadCheck({ ember: () => ember, say, here, memory: context.workspaceState });
  /** When a file last changed by something else than your keys. */
  let changedAt = 0;

  context.subscriptions.push(
    readCheck,
    vscode.workspace.onDidChangeTextDocument((e) => {
      const { document, contentChanges } = e;
      if (document.uri.scheme !== 'file' || contentChanges.length === 0) return;
      const key = document.uri.toString();
      let t = typing.get(key);
      if (!t) typing.set(key, (t = new Typing()));
      const isHere =
        vscode.window.state.focused && vscode.window.activeTextEditor?.document === document;
      const changes = contentChanges.map((c) => ({
        line: c.range.start.line,
        char: c.range.start.character,
        endLine: c.range.end.line,
        removed: c.rangeLength,
        text: c.text,
      }));
      readCheck.changed(document, changes, saving.has(key) || e.reason !== undefined);
      if (changes.some((c) => c.text.length > 2)) changedAt = Date.now();
      t.change(changes, { here: isHere, undo: e.reason !== undefined, now: Date.now() });
      // A formatter that runs on save is not someone else at work.
      if (saving.has(key) || e.reason !== undefined) return;
      const { pending } = t;
      const at = seconds();
      if (!pending) lastOther = at;
      else {
        const seen = t;
        setTimeout(() => {
          if (seen.pending === pending) lastOther = at;
        }, MAX_WAIT_MS + 50);
      }
    }),

    vscode.window.onDidChangeTextEditorSelection((e) => {
      if (!vscode.window.state.focused) return;
      const { document } = e.textEditor;
      const t = typing.get(document.uri.toString());
      const pending = t?.pending;
      const cursors = e.selections.map((s) => ({ line: s.active.line, char: s.active.character }));
      const typed = t?.cursor(cursors, e.kind, Date.now()) ?? false;
      if (typed) {
        edits?.started(document.uri.fsPath);
        readCheck.typed(document, cursors.map((c) => c.line));
      }
      if (typed || (!pending && e.kind !== undefined)) readCheck.sign();
      if (typed || (!pending && (e.kind === KEYBOARD || e.kind === MOUSE))) lastHand = seconds();
      else if (pending?.changes.some((c) => c.text.trim() !== '')) lastOther = seconds();
    }),

    vscode.window.onDidChangeTextEditorVisibleRanges(() => {
      if (vscode.window.state.focused && Date.now() - changedAt > MOVED_BY_EDIT_MS) readCheck.sign();
    }),
    vscode.window.onDidChangeVisibleTextEditors(() => readCheck.show()),

    vscode.workspace.onWillSaveTextDocument((e) => saving.add(e.document.uri.toString())),
    vscode.workspace.onDidSaveTextDocument((document) => {
      const key = document.uri.toString();
      saving.delete(key);
      const got = typing.get(key)?.take();
      const at = got && place(document.uri);
      if (at) void edits?.saved(document.uri.fsPath, document.getText(), at, got);
      readCheck.saved(document);
      void readCheck.refresh();
    }),
    vscode.workspace.onDidCloseTextDocument((document) => {
      const key = document.uri.toString();
      typing.delete(key);
      saving.delete(key);
    }),
  );

  // ---- tests and debugging ----

  /** @returns {Promise<import('./runs').Moment>} */
  async function moment(/** @type {string} */ project) {
    const now = seconds();
    const { focused } = vscode.window.state;
    const [hand, other] = [lastHand, lastOther];
    const agent = agentIn(await readLive(), project);
    return { now, focused, lastHand: hand, lastOther: other, agent };
  }

  /** Runs going on, by project. Two debuggers started together are one run. */
  /** @type {Map<string, {open: number, from: number, yours: Promise<boolean>}>} */
  const runs = new Map();

  /** @param {string} folder */
  function begin(folder) {
    const { project } = placeOf(folder, folder);
    const run = runs.get(folder);
    if (run) run.open++;
    else {
      const yours = moment(project).then(startedByYou);
      runs.set(folder, { open: 1, from: seconds(), yours });
    }
  }

  /** @param {string} folder */
  async function end(folder) {
    const run = runs.get(folder);
    if (!run || --run.open > 0) return;
    runs.delete(folder);
    const secs = Math.max(1, seconds() - run.from);
    const at = placeOf(folder, folder);
    const there = stillThere(await moment(at.project), secs);
    if (!(await run.yours) || !there || !ember) {
      say("Did not count a run: could not tell that it was yours, or you weren't there at the end.");
      return;
    }
    const args = ['event', 'test_run', '--tool', 'vscode', '--secs', String(secs), ...at.flags];
    const result = await cli.run(ember, args, { cwd: at.cwd });
    problem = result.ok ? '' : result.err.trim();
    say(result.ok ? 'Told Ember about a run.' : `Ember could not log a run: ${problem}`);
    void refresh();
  }

  /** @param {vscode.WorkspaceFolder | undefined} folder */
  const folderPath = (folder) => {
    const f = folder ?? vscode.workspace.workspaceFolders?.[0];
    return f?.uri.scheme === 'file' ? f.uri.fsPath : undefined;
  };
  /** @param {vscode.Task} task */
  const testFolder = (task) =>
    task.group?.id === vscode.TaskGroup.Test.id && !task.isBackground
      ? folderPath(typeof task.scope === 'object' ? task.scope : undefined)
      : undefined;
  /** @param {vscode.DebugSession} session */
  const debugFolder = (session) =>
    session.parentSession ? undefined : folderPath(session.workspaceFolder);

  context.subscriptions.push(
    vscode.tasks.onDidStartTask((e) => {
      const f = testFolder(e.execution.task);
      if (f) begin(f);
    }),
    vscode.tasks.onDidEndTask((e) => {
      const f = testFolder(e.execution.task);
      if (f) void end(f);
    }),
    vscode.debug.onDidStartDebugSession((s) => {
      const f = debugFolder(s);
      if (f) begin(f);
    }),
    vscode.debug.onDidTerminateDebugSession((s) => {
      const f = debugFolder(s);
      if (f) void end(f);
    }),
  );

  // ---- commands ----

  /** The program, or a message with the install steps. */
  async function need() {
    if (!ember) await refresh(true);
    if (!ember) await installHelp();
    return ember;
  }

  async function installHelp() {
    const steps = 'See the install steps';
    const answer = await vscode.window.showWarningMessage(
      "Ember isn't installed on this computer, or this editor can't find it. Nothing is counted until it is.",
      steps,
      'Set its path',
    );
    if (answer === steps) await vscode.env.openExternal(vscode.Uri.parse(INSTALL_URL));
    else if (answer) await vscode.commands.executeCommand('workbench.action.openSettings', 'ember.path');
  }

  /** @param {'pause' | 'resume'} word */
  async function setPaused(word) {
    const bin = await need();
    if (!bin) return;
    const r = await cli.run(bin, [word]);
    if (!r.ok) void vscode.window.showErrorMessage(`Ember: ${r.err.trim()}`);
    await refresh();
  }

  /** Ask which stretch of time a receipt is for. */
  async function askHours() {
    const pick = await vscode.window.showQuickPick(
      [
        { label: 'Last 24 hours', hours: 24 },
        { label: 'Last 7 days', hours: 24 * 7 },
        { label: 'Last 30 days', hours: 24 * 30 },
      ],
      { title: 'Ember receipt', placeHolder: 'Which time should it cover?' },
    );
    return pick?.hours;
  }

  async function makeReceipt() {
    const bin = await need();
    const at = here();
    if (!bin) return;
    if (!at) return void vscode.window.showWarningMessage('Ember: open a project folder first.');
    const hours = await askHours();
    if (!hours) return;
    const day = new Date().toISOString().slice(0, 10);
    const file = await vscode.window.showSaveDialog({
      title: `Save the receipt for ${at.project}`,
      defaultUri: vscode.Uri.file(path.join(os.homedir(), `ember-${at.project}-${day}.json`)),
      filters: { Receipt: ['json'] },
    });
    if (!file) return;
    const args = ['receipt', '--project', at.project, '--hours', String(hours), '--out', file.fsPath];
    const r = await cli.run(bin, args, { cwd: at.cwd });
    if (!r.ok) return void vscode.window.showErrorMessage(`Ember: ${r.err.trim()}`);
    const open = 'Open it';
    const answer = await vscode.window.showInformationMessage(
      `Receipt for ${at.project} saved on this computer. It was not submitted.`,
      open,
    );
    if (answer === open) await vscode.window.showTextDocument(file);
  }

  /**
   * Submitting makes a receipt public. You are asked here, and then by Ember
   * itself in a terminal, which first shows what would become public. The flag
   * that skips Ember's question is never used.
   */
  async function submitReceipt() {
    const bin = await need();
    const at = here();
    if (!bin) return;
    if (!at) return void vscode.window.showWarningMessage('Ember: open a project folder first.');
    const hours = await askHours();
    if (!hours) return;
    const go = 'Show me first';
    const answer = await vscode.window.showWarningMessage(
      `Submit a receipt for ${at.project}?`,
      {
        modal: true,
        detail:
          'Ember syncs with your Ember server, then shows in a terminal what would become public. ' +
          'The receipt is sent only if you answer y there.',
      },
      go,
    );
    if (answer !== go) return;
    const args = ['receipt', '--project', at.project, '--hours', String(hours), '--submit'];
    const task = new vscode.Task(
      { type: 'ember' },
      vscode.TaskScope.Workspace,
      'Submit a receipt',
      'Ember',
      new vscode.ProcessExecution(bin, args, { cwd: at.cwd }),
    );
    task.presentationOptions = {
      reveal: vscode.TaskRevealKind.Always,
      panel: vscode.TaskPanelKind.Dedicated,
      focus: true,
      clear: true,
    };
    await vscode.tasks.executeTask(task);
  }

  /** @type {[string, () => unknown][]} */
  const commands = [
    ['ember.pause', () => setPaused('pause')],
    ['ember.resume', () => setPaused('resume')],
    ['ember.makeReceipt', makeReceipt],
    ['ember.submitReceipt', submitReceipt],
    ['ember.refresh', () => refresh(true)],
    ['ember.showPanel', () => vscode.commands.executeCommand('ember.panel.focus')],
    ['ember.installHelp', installHelp],
    ['ember.nextUnseen', () => readCheck.next()],
  ];
  for (const [name, run] of commands) {
    context.subscriptions.push(vscode.commands.registerCommand(name, run));
  }

  // ---- keeping it fresh ----

  const timer = setInterval(() => {
    if (vscode.window.state.focused) void refresh();
  }, LIVE_EVERY_MS);
  context.subscriptions.push(
    { dispose: () => clearInterval(timer) },
    vscode.window.onDidChangeWindowState((s) => {
      if (!s.focused) return;
      void refresh();
      void readCheck.refresh();
    }),
    vscode.window.onDidChangeActiveTextEditor(() => {
      if (ember && here()?.project !== (moreFor || undefined)) void refresh();
      void readCheck.refresh();
    }),
    vscode.workspace.onDidChangeConfiguration((e) => {
      if (e.affectsConfiguration('ember.path')) void refresh(true);
      if (e.affectsConfiguration('ember.readCheck')) void readCheck.refresh();
    }),
  );
  await refresh(true);
  await readCheck.refresh();
}

/** Log what was saved but not logged yet. */
function deactivate() {
  return edits?.flush();
}

module.exports = { activate, deactivate };
