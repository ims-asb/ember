// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// The status bar item and the panel. Both only show what `ember` prints.

const vscode = require('vscode');
const cli = require('./cli');

/** A day counts toward the streak with this much of your own time, as on your Ember profile. */
const DAY_MIN_SECS = 600;
const STREAK_DAYS = 90;

/**
 * @typedef {{
 *   state: 'starting' | 'missing' | 'error' | 'on' | 'paused',
 *   error?: string,
 *   live?: any,
 *   project?: string,
 *   projectSecs?: number,
 *   streak?: number,
 *   goals?: string[],
 * }} Shown
 */

/** @param {number} secs */
function duration(secs) {
  const min = Math.floor(Math.max(0, secs) / 60);
  return min < 60 ? `${min}m` : `${Math.floor(min / 60)}h ${min % 60}m`;
}

/** The date `days` before a `YYYY-MM-DD` date. @param {string} date @param {number} days */
function daysBefore(date, days) {
  return new Date(Date.parse(`${date}T00:00:00Z`) - days * 86_400_000).toISOString().slice(0, 10);
}

/**
 * Today's time in a project and the streak, from `ember export`.
 * @param {any} data
 * @param {string | undefined} project
 */
function fromExport(data, project) {
  const now = (data.generated_at + data.utc_offset_minutes * 60) * 1000;
  const today = new Date(now).toISOString().slice(0, 10);
  /** @type {Map<string, number>} */
  const days = new Map();
  let projectSecs = 0;
  for (const row of data.days) {
    days.set(row.date, (days.get(row.date) ?? 0) + row.credited_secs);
    if (row.date === today && row.project === project) projectSecs += row.credited_secs;
  }
  const counts = (/** @type {number} */ back) =>
    (days.get(daysBefore(today, back)) ?? 0) >= DAY_MIN_SECS;
  // Today only adds to a streak: until midnight there is still time.
  let streak = counts(0) ? 1 : 0;
  for (let back = 1; back < STREAK_DAYS && counts(back); back++) streak++;
  return { projectSecs, streak };
}

/** The lines `ember goal` prints, one per goal. @param {string} out */
function goalLines(out) {
  if (out.startsWith('No goals yet')) return [];
  return out
    .split('\n')
    .map((l) => l.trim().replace(/\s{2,}/g, ' '))
    .filter(Boolean);
}

/**
 * @param {string} ember
 * @param {string | undefined} project
 * @param {string | undefined} cwd
 */
async function details(ember, project, cwd) {
  const [data, goal] = await Promise.all([
    cli.run(ember, ['export', '--days', String(STREAK_DAYS)], { cwd }),
    cli.run(ember, ['goal'], { cwd }),
  ]);
  let own = {};
  try {
    own = fromExport(JSON.parse(data.out), project);
  } catch {
    // The panel leaves out what it couldn't read.
  }
  return { ...own, goals: goal.ok ? goalLines(goal.out) : undefined };
}

/** @param {Shown} s */
function statusText(s) {
  switch (s.state) {
    case 'starting':
      return '$(loading~spin) Ember';
    case 'missing':
      return "$(warning) Ember isn't installed";
    case 'error':
      return '$(warning) Ember';
    case 'paused':
      return '$(debug-pause) Ember is paused';
    default:
      return `$(flame) You ${duration(s.live.you)} · AI ${duration(s.live.ai)}`;
  }
}

/** @param {Shown} s */
function statusTooltip(s) {
  switch (s.state) {
    case 'starting':
      return 'Looking for the ember program';
    case 'missing':
      return 'Nothing is being counted. Click for the install steps.';
    case 'error':
      return `Ember reported a problem: ${s.error}`;
    case 'paused':
      return 'Nothing is recorded until you resume. Click to open the panel.';
    default:
      return 'Your time today, and time an AI worked without you. All projects. Click for more.';
  }
}

/** @param {Shown} s @returns {vscode.TreeItem[]} */
function rows(s) {
  /** @param {string} label @param {string} description @param {string} icon @param {string} [tip] */
  const row = (label, description, icon, tip) => {
    const item = new vscode.TreeItem(label);
    item.description = description;
    item.iconPath = new vscode.ThemeIcon(icon);
    item.tooltip = tip ?? `${label}: ${description}`;
    item.accessibilityInformation = { label: `${label}: ${description}` };
    return item;
  };
  if (s.state === 'error') return [row('Ember reported a problem', s.error ?? '', 'warning')];
  if (!s.live) return [];
  const out = [];
  if (s.state === 'paused') {
    const item = row('Paused', 'nothing is recorded', 'debug-pause', 'Click to resume');
    item.command = { command: 'ember.resume', title: 'Resume' };
    out.push(item);
  }
  out.push(
    row('You', duration(s.live.you), 'person', 'Your own time today, in all projects'),
    row('AI alone', duration(s.live.ai), 'hubot', 'Time an AI worked without you today. Never counted as yours'),
  );
  if (s.project) {
    out.push(
      row(
        s.project,
        s.projectSecs === undefined ? 'current project' : `${duration(s.projectSecs)} of yours today`,
        'folder',
        'The project of the file you are in',
      ),
    );
  }
  if (s.streak !== undefined) {
    const n = s.streak >= STREAK_DAYS ? `${STREAK_DAYS} days or more` : `${s.streak} ${s.streak === 1 ? 'day' : 'days'}`;
    out.push(row('Streak', n, 'flame', `Days in a row with at least ${DAY_MIN_SECS / 60} minutes of your own time`));
  }
  if (s.goals?.length === 0) {
    out.push(row('Goal', 'none yet', 'target', 'Set one in a terminal: ember goal set 2'));
  }
  for (const g of s.goals ?? []) out.push(row('Goal', g, 'target'));
  return out;
}

/** @implements {vscode.TreeDataProvider<vscode.TreeItem>} */
class Panel {
  constructor() {
    /** @type {vscode.EventEmitter<void>} */
    this.changed = new vscode.EventEmitter();
    this.onDidChangeTreeData = this.changed.event;
    /** @type {Shown} */
    this.shown = { state: 'starting' };
    this.status = vscode.window.createStatusBarItem('ember.status', vscode.StatusBarAlignment.Right, 100);
    this.status.name = 'Ember';
    this.show(this.shown);
    this.status.show();
  }

  /** @param {Shown} s */
  show(s) {
    this.shown = s;
    this.status.text = statusText(s);
    this.status.tooltip = statusTooltip(s);
    this.status.command = s.state === 'missing' ? 'ember.installHelp' : 'ember.showPanel';
    void vscode.commands.executeCommand('setContext', 'ember.state', s.state);
    this.changed.fire();
  }

  /** @param {vscode.TreeItem} item */
  getTreeItem(item) {
    return item;
  }

  /** @param {vscode.TreeItem} [item] */
  getChildren(item) {
    return item ? [] : rows(this.shown);
  }

  dispose() {
    this.status.dispose();
    this.changed.dispose();
  }
}

module.exports = { Panel, details, duration, fromExport, goalLines };
