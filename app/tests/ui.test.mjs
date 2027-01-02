// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// The app's screens without a window: their scripts run against a stand-in for the page
// and for the commands in src/main.rs. Run it with: node --test app/tests/ui.test.mjs

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import vm from "node:vm";

const ui = new URL("../ui/", import.meta.url);
const html = readFileSync(new URL("index.html", ui), "utf8");
const scripts = ["common.js", "app.js"].map((f) => readFileSync(new URL(f, ui), "utf8"));

class El {
  constructor() {
    this.onclick = this.onchange = null;
    Object.assign(this, { text: "", hidden: false, disabled: false, value: "", checked: false, children: [], style: {} });
    const on = new Set();
    this.classList = {
      add: (c) => on.add(c), remove: (c) => on.delete(c), contains: (c) => on.has(c),
      toggle: (c, want = !on.has(c)) => (want ? on.add(c) : on.delete(c)),
    };
  }
  get textContent() { return this.text + this.children.map((c) => c.textContent).join(""); }
  set textContent(t) { this.text = String(t); this.children = []; }
  append(...c) { this.children.push(...c); }
  replaceChildren(...c) { this.text = ""; this.children = c; }
  setAttribute() {}
}

const SNAPSHOT = { you: 60, ai: 0, agents: [], today: [], week: [], tools: [], paused: false, now: 0, actions: 1 };
const SETTINGS = { tools: [], auto: [], server: "https://ember.example.com", excluded: [], update_notices: true, activity: true };

/** Start the app. `commands` answer or throw in place of the Rust ones. */
export async function open(commands = {}) {
  const ids = new Map([...html.matchAll(/id="([^"]+)"/g)].map(([, id]) => [id, new El()]));
  for (const [, id] of html.matchAll(/<[^>]*id="([^"]+)"[^>]* hidden/g)) ids.get(id).hidden = true;
  const all = {
    snapshot: () => SNAPSHOT, settings: () => SETTINGS, account: () => ({ signed_in: false }),
    reminders_on: () => true, art_apps: () => [], kindle_live: () => ({}), kindle_sessions: () => [],
    kindle_auto: () => ({}), server_offer: () => null, update_notice: () => null, ...commands,
  };
  const timers = [], calls = [];
  let late = 0;
  const page = {
    Date: class extends Date { static now() { return Date.now() + late; } },
    document: {
      getElementById: (id) => ids.get(id) ?? assert.fail(`no #${id} in index.html`),
      createElement: () => new El(),
      createTextNode: (t) => Object.assign(new El(), { text: String(t) }),
    },
    Intl, console, setTimeout: (f, ms) => { setTimeout(f, ms).unref(); },
    setInterval: (f) => { timers.push(f); },
    __TAURI__: { core: { invoke: async (cmd, args) => {
      calls.push(cmd);
      if (!all[cmd]) throw `no command ${cmd}`;
      return all[cmd](args);
    } } },
  };
  page.window = page;
  vm.createContext(page);
  for (const script of scripts) vm.runInContext(script, page);
  await sleep(5);
  return {
    calls,
    $: (id) => ids.get(id) ?? assert.fail(`no #${id}`),
    /** Every timer once: what a few seconds do. */
    async tick() { for (const f of timers) f(); await sleep(5); },
    /** The clock, not the timers. */
    later(ms) { late += ms; },
    async setBox(id, on) { ids.get(id).checked = on; ids.get(id).onchange(); await sleep(5); },
    async press(id) { ids.get(id).onclick(); await sleep(5); },
  };
}

const setup = async (commands) => {
  const app = await open(commands);
  await app.press("open-setup");
  return app;
};

test("a server that is down does not look like signed out", async () => {
  const { $ } = await setup({ account: () => ({ signed_in: true, username: null, problem: "Can't reach it right now." }) });
  assert.equal($("signed-out").hidden, true);
  assert.equal($("signed-in").hidden, false, "you can still sign out");
  assert.equal($("who-row").hidden, true, "nobody is called null");
  assert.equal($("profile").hidden, true);
  assert.match($("account-problem").textContent, /Can't reach/);
});

test("signed in and signed out", async () => {
  let who = { signed_in: true, username: "sam" };
  const app = await setup({ account: () => who, sign_out: () => { who = { signed_in: false }; } });
  assert.equal(app.$("who").textContent, "signed in as sam");
  assert.equal(app.$("profile").hidden, false);
  await app.press("sign-out");
  assert.equal(app.$("signed-in").hidden, true);
  assert.equal(app.$("signed-out").hidden, false);
});

test("a late answer from before you signed out is ignored", async () => {
  let late;
  let answer = new Promise((yes) => { late = yes; });
  const app = await setup({ account: () => answer, sign_out: () => { answer = { signed_in: false }; } });
  await app.press("sign-out");
  late({ signed_in: true, username: "sam" });
  await sleep(5);
  assert.equal(app.$("signed-in").hidden, true);
});

test("the tools show while a slow server is still being asked", async () => {
  const { $ } = await setup({
    settings: () => ({ ...SETTINGS, tools: [{ tool: "claude-code", found: true, state: "on" }] }),
    account: () => new Promise(() => {}),
  });
  assert.match($("tool-rows").textContent, /claude code/);
});

test("with the browser's tab closed, signing in can be started again", async () => {
  const waiting = [];
  const app = await setup({ sign_in: () => new Promise((yes, no) => waiting.push({ yes, no })) });
  await app.press("sign-in");
  assert.match(app.$("account-msg").textContent, /press the button again/);
  await sleep(3100);
  assert.equal(app.$("sign-in").disabled, false);
  await app.press("sign-in");
  assert.equal(waiting.length, 2);
  // The first one ending says nothing about the second.
  waiting[0].no("sign-in stopped");
  await sleep(5);
  assert.match(app.$("account-msg").textContent, /finish signing in/);
  waiting[1].no("sign-in failed: expired");
  await sleep(5);
  assert.equal(app.$("account-msg").textContent, "sign-in failed: expired");
  assert.equal(app.$("account-msg").classList.contains("bad"), true);
});

const FULL = "Can't save your settings: the disk is full";
const full = () => { throw FULL; };

test("a pause that can't be saved says so", async () => {
  const app = await open({ set_paused: full });
  await app.press("pause");
  assert.equal(app.$("err").hidden, false);
  assert.equal(app.$("err").textContent, FULL);
  assert.equal(app.$("pause").textContent, "pause");
});

test("a box that can't be saved says so and goes back", async () => {
  const app = await setup({ set_update_notices: full, set_reminders: full, set_activity: full });
  for (const [id, on] of [["notices", false], ["remind", false], ["activity", false]]) {
    app.$("err").hidden = true;
    await app.setBox(id, on);
    assert.equal(app.$(id).checked, true, id);
    assert.equal(app.$("err").hidden, false, id);
  }
});

test("a folder that can't be taken off the list says so", async () => {
  const { $ } = await setup({
    settings: () => ({ ...SETTINGS, excluded: [{ path: "/home/a/diary" }] }), include_folder: full,
  });
  $("excluded").children[0].children[1].onclick();
  await sleep(5);
  assert.equal($("exclude-msg").textContent, FULL);
});

test("an error goes away on every screen", async () => {
  const app = await setup({ set_reminders: full });
  await app.setBox("remind", false);
  await app.tick();
  assert.equal(app.$("err").hidden, false, "long enough to read");
  app.later(11_000);
  await app.tick();
  assert.equal(app.$("err").hidden, true);
});
