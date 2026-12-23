// Ember app main screen. All data comes from the snapshot command (ember::live).
const COLORS = {
  "claude-code": "#ff8c37", cursor: "#338eda", git: "#33d6a6", codex: "#f1c40f",
};
const FALLBACK = ["#ec3750", "#8e6bd6", "#17171d99", "#33d6a6"];
const color = (tool) =>
  COLORS[tool] || FALLBACK[[...tool].reduce((a, c) => a + c.charCodeAt(0), 0) % FALLBACK.length];
const NAMES = { "claude-code": "claude code", "kilo-code": "kilo code", "roo-code": "roo code" };
const name = (t) => NAMES[t] || t;

const $ = (id) => document.getElementById(id);
const dur = (s) => {
  s = Math.max(0, Math.round(s));
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60);
  if (h) return `${h}h ${m}m`;
  if (m) return `${m}m`;
  return `${s}s`;
};
const el = (tag, cls, text) => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text != null) e.textContent = text;
  return e;
};

function row(tool, right, cls) {
  const r = el("div", "row " + (cls || ""));
  const bar = el("span", "bar");
  bar.style.background = color(tool);
  r.append(bar, document.createTextNode(name(tool)), el("em", "", right));
  return r;
}

function render(s) {
  const h = Math.floor(s.you / 3600), m = Math.floor((s.you % 3600) / 60);
  $("total").replaceChildren(
    document.createTextNode(h), el("small", "", "h"), document.createTextNode(" " + m), el("small", "", "m"));
  $("you").textContent = "you " + dur(s.you);
  $("ai").textContent = "ai " + dur(s.ai);

  $("agents-sec").hidden = s.agents.length === 0;
  $("agents").replaceChildren(...s.agents.map((a) =>
    row(a.tool, `${a.project} · ${a.running ? dur(s.now - a.since) : "idle"}`, a.running ? "run" : "idle")));

  $("strip").replaceChildren(...s.today.map((p) => {
    const i = el("i");
    i.style.left = (p.start / 864) + "%";
    i.style.width = Math.max(p.len / 864, 0.4) + "%";
    i.style.background = p.who === "ai" ? "var(--blue)" : "var(--orange)";
    i.title = `${name(p.tool)} ${dur(p.len)}`;
    return i;
  }));

  const max = Math.max(1, ...s.week.map((d) => d.you + d.ai));
  $("week").replaceChildren(...s.week.map((d, i) => {
    const col = el("div", i === 6 ? "now" : "");
    const ai = el("span"), you = el("span");
    ai.style.height = (d.ai / max) * 100 + "%"; ai.style.background = "var(--blue)";
    you.style.height = (d.you / max) * 100 + "%"; you.style.background = "var(--orange)";
    const wd = new Date(d.date + "T12:00:00Z").toLocaleDateString("en", { weekday: "narrow", timeZone: "UTC" });
    col.append(ai, you, document.createTextNode(wd));
    return col;
  }));

  $("tools").replaceChildren(...s.tools.map((t) =>
    row(t.tool, t.secs ? dur(t.secs) + (t.commits ? ` · ${t.commits} commits` : "") : `${t.commits} commits`)));

  const p = $("pause");
  p.textContent = s.paused ? "resume" : "pause";
  p.classList.toggle("on", s.paused);
  p.onclick = async () => { await call("set_paused", { paused: !s.paused }); refresh(); };
  lastOk = true;
  $("app").hidden = inSetup;
  $("err").hidden = true;
}

const tauri = window.__TAURI__ && window.__TAURI__.core;
async function call(cmd, args) {
  if (tauri) return tauri.invoke(cmd, args);
  // Opened in a plain browser (design preview): read saved sample data.
  if (cmd === "snapshot") return (await fetch("snapshot.json")).json();
  if (cmd === "settings") return (await fetch("settings.json")).json();
  if (cmd === "reminders_on") return true;
}

// ---- setup screen ----
const TOOL_STATE = { on: "on", stale: "update needed", off: "off" };
let inSetup = false;

function show(view) {
  inSetup = view === "setup";
  $("app").hidden = inSetup || !lastOk;
  $("setup").hidden = !inSetup;
  if (inSetup) loadSettings();
}
let lastOk = false;

async function loadSettings() {
  let s;
  try { s = await call("settings"); } catch (e) { $("account-msg").textContent = String(e); return; }
  $("tool-rows").replaceChildren(...s.tools.map((t) =>
    row(t.tool, t.found ? TOOL_STATE[t.state] : "not found", t.found ? (t.state === "on" ? "" : "") : "idle")));
  const todo = s.tools.some((t) => t.found && t.state !== "on");
  $("setup-all").disabled = !todo;
  $("setup-all").textContent = todo ? "set up all" : "all set";

  try { $("remind").checked = await call("reminders_on"); $("remind").disabled = false; }
  catch (e) { $("remind").disabled = true; $("account-msg").textContent = String(e); }

  $("signed-in").hidden = !s.username;
  $("signed-out").hidden = !!s.username;
  if (s.username) $("who").textContent = "signed in as " + s.username;
  else if (s.server && !$("server").value) $("server").value = s.server;

  $("notices").checked = s.update_notices;

  $("excluded").replaceChildren(...(s.excluded.length ? s.excluded : []).map((x) => {
    const r = el("div", "row");
    const p = el("span", "path", x.path);
    p.title = x.path;
    const b = el("button", "x", "remove");
    b.onclick = async () => { await call("include_folder", { path: x.path }); loadSettings(); };
    r.append(p, b);
    return r;
  }));
}

async function busy(btn, msgEl, working, f) {
  btn.disabled = true; msgEl.textContent = working;
  try { msgEl.textContent = (await f()) || ""; }
  catch (e) { msgEl.textContent = String(e); }
  btn.disabled = false;
}

$("remind").onchange = async () => {
  try { await call("set_reminders", { on: $("remind").checked }); }
  catch (e) { $("err").textContent = String(e); $("err").hidden = false; }
};
$("open-setup").onclick = () => show("setup");
$("back").onclick = () => { show("main"); refresh(); };
$("setup-all").onclick = () => busy($("setup-all"), $("setup-msg"), "setting up...", async () => {
  const done = await call("setup_all");
  await loadSettings();
  return done.length ? "restart " + done.map(name).join(", ") : "nothing to do";
});
$("sign-in").onclick = () => busy($("sign-in"), $("account-msg"), "finish signing in in your browser...", async () => {
  await call("sign_in", { server: $("server").value });
  await loadSettings();
  return "";
});
$("sign-out").onclick = async () => { await call("sign_out"); loadSettings(); };
$("profile").onclick = () => busy($("profile"), $("account-msg"), "", () => call("open_profile").then(() => ""));
$("why").onclick = async () => { try { await call("open_explain"); } catch (e) { $("err").textContent = String(e); $("err").hidden = false; } };
$("exclude").onclick = async () => { try { await call("exclude_folder"); } catch (e) { $("err").textContent = String(e); $("err").hidden = false; } };

async function refresh() {
  if (inSetup) return;
  try { render(await call("snapshot")); }
  catch (e) { $("err").textContent = String(e); $("err").hidden = false; }
}
async function checkUpdate() {
  if (!tauri) return;
  let latest = null;
  try { latest = await call("update_notice"); } catch (e) { return; }
  $("update").hidden = !latest;
  if (latest) $("update").textContent = `ember ${latest} is out. get it`;
}
$("update").onclick = () => call("open_releases");
$("notices").onchange = async () => { await call("set_update_notices", { on: $("notices").checked }); checkUpdate(); };

refresh();
setInterval(refresh, 3000);
checkUpdate();
setInterval(checkUpdate, 3600 * 1000);
