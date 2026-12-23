// SPDX-License-Identifier: AGPL-3.0-only
const api = typeof browser !== "undefined" ? browser : chrome;
const HOST = "dev.ember.host";
const $ = (id) => document.getElementById(id);
const ORIGINS = {
  // Granted at install in Chrome; Firefox may need the ask.
  enabled: ["localhost", "127.0.0.1", "[::1]", "*.localhost"].flatMap((h) => [`http://${h}/*`, `https://${h}/*`]),
  chatgpt: ["https://chatgpt.com/*"],
  claude: ["https://claude.ai/*"],
};

async function load() {
  const s = await api.storage.local.get(["enabled", "chatgpt", "claude", "project", "lastOk", "lastError"]);
  for (const [id, origins] of Object.entries(ORIGINS)) {
    // Unticked if the permission was taken away in the browser's settings.
    $(id).checked = !!s[id] && (await api.permissions.contains({ origins }));
  }
  $("project").value = s.project || "";
  $("status").textContent = s.lastError
    ? "Problem: " + s.lastError
    : s.lastOk ? "Last tick: " + new Date(s.lastOk).toLocaleTimeString() : "";
  try {
    const reply = await api.runtime.sendNativeMessage(HOST, { type: "projects" });
    for (const name of (reply && reply.projects) || []) {
      $("projects").append(new Option(name));
    }
  } catch (_) {
    $("status").textContent = "Can't reach ember. Run `ember setup browser --write`.";
  }
}

for (const [id, origins] of Object.entries(ORIGINS)) {
  $(id).addEventListener("change", async () => {
    const on = $(id).checked;
    // Ask first, while this is still your click. Save without waiting:
    // Firefox can close the popup while it asks.
    const asked = on ? api.permissions.request({ origins }) : null;
    await api.storage.local.set({ [id]: on });
    if (on && !(await asked)) {
      $(id).checked = false;
      await api.storage.local.set({ [id]: false });
    } else if (!on && id !== "enabled") {
      await api.permissions.remove({ origins });
    }
  });
}
$("project").addEventListener("change", () => api.storage.local.set({ project: $("project").value.trim(), lastError: "" }));
load();
