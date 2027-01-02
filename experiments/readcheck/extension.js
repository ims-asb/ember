// SPDX-License-Identifier: AGPL-3.0-only
// An experiment: marks the code the AI wrote that you haven't looked at yet. Nothing is sent or logged.

const vscode = require('vscode');
const path = require('node:path');
const { execFile } = require('node:child_process');
const { Reads, added } = require('./reads');

const TICK_MS = 500;

function activate(/** @type {import('vscode').ExtensionContext} */ context) {
  const reads = new Reads();
  const bar = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 1000);
  bar.command = 'emberRead.next';
  const mark = vscode.window.createTextEditorDecorationType({
    isWholeLine: true, borderStyle: 'solid', borderColor: '#338eda', borderWidth: '0 0 0 3px',
    overviewRulerColor: '#338eda', overviewRulerLane: vscode.OverviewRulerLane.Left,
  });
  const root = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;
  /** Lines added since the last commit, by file. @type {Map<string, number[]>} */
  let fresh = new Map();
  /** Lines you typed yourself, by file. @type {Map<string, Set<string>>} */
  const typed = new Map();
  /** @type {Map<string, string[]>} */
  const texts = new Map();

  const git = (/** @type {string[]} */ ...args) => new Promise((done) =>
    execFile('git', ['-C', root, '-c', 'core.quotePath=false', ...args], { maxBuffer: 1 << 26 }, (_, out) => done(out ?? '')));

  async function refresh() {
    if (!root) return;
    const next = added(await git('diff', '-U0', '--no-color', '--no-ext-diff', 'HEAD'));
    const loose = (await git('ls-files', '--others', '--exclude-standard')).split('\n').filter(Boolean);
    for (const f of [...next.keys(), ...loose]) {
      try {
        const doc = vscode.workspace.textDocuments.find((d) => d.uri.fsPath === path.join(root, f));
        const text = doc?.getText() ?? new TextDecoder('utf-8', { fatal: true }).decode(await vscode.workspace.fs.readFile(vscode.Uri.file(path.join(root, f))));
        texts.set(f, text.split(/\r?\n/));
        if (loose.includes(f)) next.set(f, texts.get(f).map((_, i) => i));
      } catch {
        next.delete(f);
      }
    }
    fresh = next;
  }

  const result = (/** @type {string} */ f) => {
    const lines = texts.get(f) ?? [];
    return reads.check(f, lines, fresh.get(f).filter((i) => !typed.get(f)?.has(lines[i])));
  };

  function show() {
    let all = 0, unread = 0;
    for (const f of fresh.keys()) {
      const r = result(f);
      all += r.all;
      unread += r.unread.length;
    }
    bar.text = `$(eye) ${all - unread} of ${all} AI lines looked at`;
    all ? bar.show() : bar.hide();
    for (const e of vscode.window.visibleTextEditors) {
      const f = root && path.relative(root, e.document.uri.fsPath);
      e.setDecorations(mark, f && fresh.has(f) ? result(f).unread.map((i) => new vscode.Range(i, 0, i, 0)) : []);
    }
  }

  let last = Date.now();
  const tick = setInterval(() => {
    const now = Date.now(), e = vscode.window.activeTextEditor;
    const ms = Math.min(now - last, 2 * TICK_MS);
    last = now;
    if (!root || !e || !vscode.window.state.focused) return;
    const f = path.relative(root, e.document.uri.fsPath);
    if (!fresh.has(f)) return;
    texts.set(f, e.document.getText().split(/\r?\n/));
    reads.look(f, texts.get(f), e.visibleRanges.map((r) => [r.start.line, r.end.line]), ms, now);
    show();
  }, TICK_MS);
  const slow = setInterval(() => void refresh().then(show), 5000);

  const sign = () => reads.sign(Date.now());
  context.subscriptions.push(bar, mark, { dispose: () => { clearInterval(tick); clearInterval(slow); } },
    vscode.window.onDidChangeTextEditorVisibleRanges(sign),
    vscode.window.onDidChangeTextEditorSelection((e) => { if (e.kind) sign(); }),
    vscode.window.onDidChangeActiveTextEditor(sign),
    vscode.workspace.onDidChangeTextDocument((e) => {
      // One short change at the cursor is you. The real plugin has a much better test (editors/vscode/src/typing.js).
      const f = root && path.relative(root, e.document.uri.fsPath);
      const [c] = e.contentChanges;
      if (!f || !c || e.contentChanges.length > 1 || c.text.length > 2 || vscode.window.activeTextEditor?.document !== e.document) return;
      if (!typed.has(f)) typed.set(f, new Set());
      typed.get(f).add(e.document.lineAt(c.range.start.line).text);
    }),
    vscode.commands.registerCommand('emberRead.next', async () => {
      for (const f of fresh.keys()) {
        const { unread } = result(f);
        if (!unread.length) continue;
        const e = await vscode.window.showTextDocument(vscode.Uri.file(path.join(root, f)));
        e.selection = new vscode.Selection(unread[0], 0, unread[0], 0);
        e.revealRange(new vscode.Range(unread[0], 0, unread[0], 0), vscode.TextEditorRevealType.AtTop);
        return;
      }
      void vscode.window.showInformationMessage("You've looked at all of it.");
    }));
  void refresh().then(show);
}

module.exports = { activate };
