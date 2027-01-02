// What the app's window and the tray panel share.
const NAMES = {
  "claude-code": "claude code", "kilo-code": "kilo code", "roo-code": "roo code",
  "clip-studio": "clip studio", gemini: "gemini cli", qwen: "qwen code", droid: "factory droid", hermes: "hermes agent",
  activity: "reading and hand coding", vscode: "vs code", jetbrains: "jetbrains",
};
const name = (t) => NAMES[t] || t;
const listed = (tools) => new Intl.ListFormat("en").format(tools.map(name));
const count = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;

const $ = (id) => document.getElementById(id);
const dur = (s) => {
  s = Math.max(0, Math.round(s));
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60);
  if (h) return m ? `${h}h ${m}m` : `${h}h`;
  if (m) return `${m}m`;
  return `${s}s`;
};
const el = (tag, cls, text) => {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text != null) e.textContent = text;
  return e;
};

function row(left, right, cls) {
  const r = el("div", "row " + (cls || ""));
  const text = el("span", "cut", left);
  text.title = left;
  r.append(el("span", "bar"), text, el("em", "", right));
  return r;
}

// The big number, and the line about the AI.
function drawTotal(s) {
  const h = Math.floor(s.you / 3600), m = Math.floor((s.you % 3600) / 60);
  $("total").replaceChildren(
    ...(h ? [document.createTextNode(h), el("small", "", "h")] : []),
    document.createTextNode(m), el("small", "", "m"));
  $("ai").textContent = `ai alone${s.ai >= 60 ? " " + dur(s.ai) : ""}, not counted`;
}

// Today by the hour, in the element with the id "strip".
function drawStrip(s) {
  $("strip").setAttribute("aria-label", `today by hour: you ${dur(s.you)}, ai alone ${dur(s.ai)}`);
  $("strip").replaceChildren(...s.today.map((p) => {
    const i = el("i", p.who === "ai" ? "ai" : "you");
    i.style.left = (p.start / 864) + "%";
    i.style.width = Math.max(p.len / 864, 0.4) + "%";
    i.title = `${name(p.tool)} ${dur(p.len)}`;
    return i;
  }));
}

const tauri = window.__TAURI__ && window.__TAURI__.core;
async function call(cmd, args) {
  if (tauri) return tauri.invoke(cmd, args);
  // Opened in a plain browser (design preview): read saved sample data.
  if (cmd === "snapshot") return (await fetch("snapshot.json")).json();
  if (cmd === "settings") return (await fetch("settings.json")).json();
  if (cmd === "account") return { signed_in: true, username: "sam" };
  if (cmd === "reminders_on") return true;
  if (cmd === "server_offer") return (await fetch("offer.json")).json();
  if (cmd === "kindle_live") return (await fetch("kindle_live.json")).json();
  if (cmd === "kindle_sessions") return (await fetch("kindle_sessions.json")).json();
  if (cmd === "missing_check") return (await fetch("missing.json")).json();
  if (cmd === "missing_sent") return (await fetch("missing_sent.json")).json();
  if (cmd === "kindle_auto") return (await fetch("kindle_auto.json")).json();
}

// "until 15:30", or "until tomorrow" for the next midnight.
function until(ts) {
  const at = new Date(ts * 1000);
  if (at.getHours() === 0 && at.getMinutes() === 0) return "until tomorrow";
  return "until " + at.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
}
