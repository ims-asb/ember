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
  $("app").hidden = false;
  $("err").hidden = true;
}

const tauri = window.__TAURI__ && window.__TAURI__.core;
async function call(cmd, args) {
  if (tauri) return tauri.invoke(cmd, args);
  // Opened in a plain browser (design preview): read a saved snapshot.
  if (cmd === "snapshot") return (await fetch("snapshot.json")).json();
}

async function refresh() {
  try { render(await call("snapshot")); }
  catch (e) { $("err").textContent = String(e); $("err").hidden = false; }
}
refresh();
setInterval(refresh, 3000);
