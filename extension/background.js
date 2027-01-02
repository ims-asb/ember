// SPDX-License-Identifier: AGPL-3.0-only
// Ember browser time. Every 30 seconds, if the focused tab is a page you turned
// on (localhost, ChatGPT or Claude) and you were active in the last minute, send
// ONE tick to the local `ember` program. The tick has no URL, no title and no
// page text. No script runs on any page.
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

const CHATS = { "chatgpt.com": "chatgpt", "claude.ai": "claude" };

// Which counted site a tab is on, or null. The browser only tells us a tab's
// address for localhost and the chat sites you allowed.
function siteOf(url) {
  if (isLocal(url)) return "localhost";
  try {
    const u = new URL(url);
    return u.protocol === "https:" && Object.hasOwn(CHATS, u.hostname) ? CHATS[u.hostname] : null;
  } catch (_) {
    return null;
  }
}

// The icon says "on" while a chat is being counted, so it isn't forgotten.
const badge = (text) => api.action.setBadgeText({ text });

async function tick() {
  const s = await api.storage.local.get(["enabled", "chatgpt", "claude", "project"]);
  if (!s.enabled && !s.chatgpt && !s.claude) return badge("");
  const win = await api.windows.getLastFocused().catch(() => null);
  if (!win || !win.focused) return badge("");
  const [tab] = await api.tabs.query({ active: true, windowId: win.id });
  const site = tab && !tab.incognito ? siteOf(tab.url) : null;
  if (!site || !(site === "localhost" ? s.enabled : s[site])) return badge("");
  const state = await new Promise((r) => api.idle.queryState(60, r));
  if (state !== "active") return badge("");
  const msg = { type: "ping" };
  if (site !== "localhost") {
    if (!s.project) {
      await api.storage.local.set({ lastError: "pick a project for AI chats" });
      return badge("!");
    }
    msg.site = site;
  }
  if (s.project) msg.project = s.project;
  try {
    const reply = await api.runtime.sendNativeMessage(HOST, msg);
    if (!reply || !reply.ok) throw new Error((reply && reply.error) || "no reply from ember");
    if (reply.off) {
      await api.storage.local.set({ lastError: "not counting: Ember is paused, or this project is excluded" });
      return badge("");
    }
    await api.storage.local.set({ lastOk: Date.now(), lastError: "" });
    await badge(site === "localhost" ? "" : "on");
  } catch (e) {
    await api.storage.local.set({ lastError: String((e && e.message) || e) });
    await badge("!");
  }
}

api.alarms.create("tick", { periodInMinutes: 0.5 });
api.alarms.onAlarm.addListener((a) => { if (a.name === "tick") tick(); });
