// SPDX-License-Identifier: AGPL-3.0-only
const api = typeof browser !== "undefined" ? browser : chrome;
const $ = (id) => document.getElementById(id);
async function load() {
  const s = await api.storage.local.get(["enabled", "project", "lastOk", "lastError"]);
  $("enabled").checked = !!s.enabled;
  $("project").value = s.project || "";
  $("status").textContent = s.lastError
    ? "Problem: " + s.lastError + " (run `stoke setup browser --write`)"
    : s.lastOk ? "Last tick: " + new Date(s.lastOk).toLocaleTimeString() : "";
}
$("enabled").addEventListener("change", () => api.storage.local.set({ enabled: $("enabled").checked }));
$("project").addEventListener("change", () => api.storage.local.set({ project: $("project").value.trim() }));
load();
