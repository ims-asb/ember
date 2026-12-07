// SPDX-License-Identifier: AGPL-3.0-only
// Ember localhost time. Every 30 seconds, if you turned it on, the focused tab
// is a localhost page and you were active in the last minute, send ONE tick to
// the local `ember` program. The tick has no URL, no title and no page text.
const api = typeof browser !== "undefined" ? browser : chrome;
const HOST = "dev.ember.host";
const LOCAL = new Set(["localhost", "127.0.0.1", "[::1]"]);

function isLocal(url) {
  try {
    const u = new URL(url);
    return (u.protocol === "http:" || u.protocol === "https:") &&
      (LOCAL.has(u.hostname) || u.hostname.endsWith(".localhost"));
  } catch (_) {
    return false;
  }
}

async function tick() {
  const { enabled, project } = await api.storage.local.get(["enabled", "project"]);
  if (!enabled) return;
  const win = await api.windows.getLastFocused().catch(() => null);
  if (!win || !win.focused) return;
  const [tab] = await api.tabs.query({ active: true, windowId: win.id });
  if (!tab || !isLocal(tab.url)) return;
  const state = await new Promise((r) => api.idle.queryState(60, r));
  if (state !== "active") return;
  const msg = { type: "ping" };
  if (project) msg.project = project;
  try {
    const reply = await api.runtime.sendNativeMessage(HOST, msg);
    await api.storage.local.set({ lastOk: Date.now(), lastError: "", lastLogged: !!(reply && reply.logged) });
  } catch (e) {
    await api.storage.local.set({ lastError: String((e && e.message) || e) });
  }
}

api.alarms.create("tick", { periodInMinutes: 0.5 });
api.alarms.onAlarm.addListener((a) => { if (a.name === "tick") tick(); });
