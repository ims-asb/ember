// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// Stands in for AI tools in the tests: the same VS Code calls, with fixed text.

const vscode = require('vscode');

exports.activate = () => {
  const editor = () => {
    const e = vscode.window.activeTextEditor;
    if (!e) throw new Error('no editor');
    return e;
  };
  /** @type {Record<string, () => Promise<unknown>>} */
  const commands = {
    // What chat panels do when they apply an agent's change.
    async applyDiff() {
      const { document } = editor();
      const edit = new vscode.WorkspaceEdit();
      edit.insert(document.uri, new vscode.Position(0, 0), '// AI: applied diff\nlet one = 1;\nlet two = 2;\n');
      await vscode.workspace.applyEdit(edit);
    },
    async editorEdit() {
      const e = editor();
      await e.edit((b) => b.insert(e.selection.active, 'let ai = 3;'));
    },
    // One character at a time at the cursor: as close to typing as an API edit gets.
    async stream() {
      const e = editor();
      for (const c of 'streamed();') {
        await e.edit((b) => b.insert(e.selection.active, c));
        await new Promise((r) => setTimeout(r, 40));
      }
    },
    snippet: () => Promise.resolve(editor().insertSnippet(new vscode.SnippetString('ai(${1:x});'))),
  };
  for (const [name, run] of Object.entries(commands)) {
    vscode.commands.registerCommand(`fakeAi.${name}`, run);
  }
  // Ghost text, offered after "zz".
  vscode.languages.registerInlineCompletionItemProvider({ pattern: '**' }, {
    provideInlineCompletionItems(document, at) {
      if (!document.lineAt(at.line).text.slice(0, at.character).endsWith('zz')) return [];
      return [{ insertText: 'Ghost(1, 2, 3);', range: new vscode.Range(at, at) }];
    },
  });
};
