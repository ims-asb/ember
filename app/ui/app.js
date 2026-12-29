// Ember app main screen. All data comes from the snapshot command (ember::live).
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

// A tool's time as a bar: your part, then the AI's, against the busiest tool.
function toolRow(t, parts, max) {
  const wrap = el("div", "tool"), line = el("div", "row"), right = [];
  if (t.secs) right.push(dur(t.secs));
  if (t.commits) right.push(count(t.commits, "commit"));
  line.append(el("span", "cut", name(t.tool)), el("em", "", right.join(" · ")));
  wrap.append(line);
  if (t.secs) {
    const meter = el("div", "meter");
    for (const who of ["you", "ai"]) {
      if (!parts[who]) continue;
      const i = el("i", who);
      i.style.width = (parts[who] / max) * 100 + "%";
      i.title = `${who === "ai" ? "ai alone" : "you"} ${dur(parts[who])}`;
      meter.append(i);
    }
    wrap.append(meter);
  }
  return wrap;
}

// A failed action stays on screen for a while: the next refresh, at most
// 3 seconds later, would wipe it before it could be read.
let errUntil = 0;
function fail(e) {
  $("err").textContent = String(e);
  $("err").hidden = false;
  errUntil = Date.now() + 10000;
}
function clearFail() {
  if (Date.now() > errUntil) $("err").hidden = true;
}

function render(s) {
  const h = Math.floor(s.you / 3600), m = Math.floor((s.you % 3600) / 60);
  $("total").replaceChildren(
    ...(h ? [document.createTextNode(h), el("small", "", "h")] : []),
    document.createTextNode(m), el("small", "", "m"));
  $("ai").textContent = `ai alone${s.ai >= 60 ? " " + dur(s.ai) : ""}, not counted`;

  $("tell").hidden = !s.tell_activity;
  $("tell-ht").hidden = !s.tell_hackatime;
  if (s.first_run && !welcomed) { welcomed = first = true; show("setup"); }

  const running = s.agents.filter((a) => a.running).length;
  $("agents-sec").hidden = s.agents.length === 0;
  $("agents-n").textContent = running ? count(running, "agent") + " running" : "no agents running";
  $("agents-d").classList.toggle("live", running > 0);
  $("agents").replaceChildren(...s.agents.map((a) =>
    row(`${name(a.tool)} · ${a.project}`, a.running ? dur(s.now - a.since) : "idle", a.running ? "run" : "idle")));

  $("strip").setAttribute("aria-label", `today by hour: you ${dur(s.you)}, ai alone ${dur(s.ai)}`);
  $("strip").replaceChildren(...s.today.map((p) => {
    const i = el("i", p.who === "ai" ? "ai" : "you");
    i.style.left = (p.start / 864) + "%";
    i.style.width = Math.max(p.len / 864, 0.4) + "%";
    i.title = `${name(p.tool)} ${dur(p.len)}`;
    return i;
  }));

  const sum = (k) => s.week.reduce((a, d) => a + d[k], 0);
  const empty = sum("you") + sum("ai") === 0 && s.tools.length === 0;
  $("empty").hidden = !empty;
  if (empty) {
    // Say what happens next: a blank screen after setup looks broken.
    const on = s.connected || [];
    let msg = "Connect your AI tools to start.";
    if (s.actions) msg = "Got your first actions. Time counts between them, so it shows after your next prompt.";
    else if (on.length) msg = `Ready. Use ${listed(on)} like you normally do and your time shows here. Restart any that were already open.`;
    $("empty-msg").textContent = msg;
    $("empty-setup").hidden = s.actions > 0 || on.length > 0;
  }
  $("week-sec").hidden = empty;
  $("week-total").textContent = dur(sum("you"));
  const max = Math.max(1, ...s.week.map((d) => d.you + d.ai));
  $("week").replaceChildren(...s.week.map((d, i) => {
    const col = el("div", i === 6 ? "now" : ""), bars = el("span", "bars");
    for (const who of ["ai", "you"]) {
      if (!d[who]) continue;
      const bar = el("i", who);
      bar.style.height = Math.max(2, (d[who] / max) * 64) + "px";
      bars.append(bar);
    }
    const wd = new Date(d.date + "T12:00:00Z").toLocaleDateString("en", { weekday: "short", timeZone: "UTC" });
    col.title = `you ${dur(d.you)}, ai alone ${dur(d.ai)}`;
    col.append(el("span", "", d.you >= 60 ? dur(d.you) : ""), bars, el("span", "", wd));
    return col;
  }));

  const parts = {};
  for (const p of s.today) {
    const t = (parts[p.tool] = parts[p.tool] || { you: 0, ai: 0 });
    t[p.who] += p.len;
  }
  const most = Math.max(1, ...s.tools.map((t) => t.secs));
  $("tools-sec").hidden = s.tools.length === 0;
  $("tools").replaceChildren(...s.tools.map((t) => toolRow(t, parts[t.tool] || {}, most)));

  const p = $("pause");
  p.textContent = s.paused ? "resume" : "pause";
  p.classList.toggle("on", s.paused);
  p.onclick = async () => {
    try { await call("set_paused", { paused: !s.paused }); } catch (e) { fail(e); }
    refresh();
  };
  lastOk = true;
  $("app").hidden = view !== "main";
  clearFail();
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
  if (cmd === "kindle_auto") return (await fetch("kindle_auto.json")).json();
}

// ---- setup screen ----
const TOOL_STATE = { on: "on", stale: "update needed", off: "off" };
let view = "main";
// The welcome screen opens once; `first` stays on until you leave it or start.
let welcomed = false, first = false;

function welcome() {
  $("setup").classList.toggle("first", first);
  $("intro").hidden = !first;
  $("setup-name").textContent = first ? "welcome" : "setup";
  $("back").textContent = first ? "skip" : "back";
  // Ticked to begin with, and nothing is watched until "start counting".
  if (first) $("activity").checked = true;
}

function show(next) {
  view = next;
  if (view === "setup") welcome();
  $("app").hidden = view !== "main" || !lastOk;
  $("setup").hidden = view !== "setup";
  $("lapse").hidden = view !== "lapse";
  if (view === "setup") loadSettings();
  if (view === "lapse") { loadLapses(); checkAuto(); }
}
let lastOk = false;

async function loadSettings() {
  let s;
  try { s = await call("settings"); } catch (e) { $("account-msg").textContent = String(e); return; }
  const found = s.tools.filter((t) => t.found), missing = s.tools.filter((t) => !t.found);
  const auto = s.auto || [];
  $("tool-rows").replaceChildren(
    ...found.map((t) => row(t.label || name(t.tool), TOOL_STATE[t.state], t.state)),
    ...auto.map((t) => row(name(t), "on, nothing to set up", "on")));
  if (!found.length && !auto.length) {
    $("tool-rows").replaceChildren(el("p", "msg", "No AI tools found on this computer yet. Install one, then come back."));
  }
  $("missing-d").hidden = missing.length === 0;
  $("missing-n").textContent = missing.length + " not found on this computer";
  $("missing").textContent = missing.map((t) => name(t.tool)).join(", ");
  const off = found.filter((t) => t.state !== "on");
  $("setup-all").hidden = !first && !off.length;
  $("setup-all").textContent = first ? "start counting" : "set up all";
  $("setup-all").disabled = s.move_first;
  $("move").hidden = !s.move_first;

  try { $("remind").checked = await call("reminders_on"); $("remind").disabled = false; }
  catch (e) { $("remind").disabled = true; $("account-msg").textContent = String(e); }

  if (!$("server").value) $("server").value = s.server;
  serverName();
  loadAccount();

  $("notices").checked = s.update_notices;
  $("activity-sec").hidden = s.activity == null;
  if (!first) $("activity").checked = !!s.activity;

  await loadArtApps();

  $("excluded").replaceChildren(...s.excluded.map((x) => {
    const r = el("div", "row");
    const p = el("span", "cut", x.path);
    p.title = x.path;
    const b = el("button", "x", "remove");
    b.onclick = () => busy(b, $("exclude-msg"), "", async () => {
      await call("include_folder", { path: x.path });
      await loadSettings();
    });
    r.append(p, b);
    return r;
  }));
}

// On its own, because a slow server takes seconds to answer.
let asked = 0;
async function loadAccount() {
  const mine = ++asked;
  let a;
  try { a = await call("account"); } catch (e) { return; }
  // You may have signed in or out while this one was on its way.
  if (mine !== asked) return;
  $("signed-in").hidden = !a.signed_in;
  $("signed-out").hidden = a.signed_in;
  $("who-row").hidden = $("profile").hidden = !a.username;
  $("who").textContent = "signed in as " + (a.username || "");
  // While you are signing in, that line is about the sign-in.
  if (!signing) $("account-problem").textContent = a.problem || "";
}

async function setArtApp(id, on, project) {
  const msg = $("art-msg");
  msg.classList.remove("bad"); msg.textContent = "";
  try { await call("set_art_app", { id, on, project }); }
  catch (e) { msg.classList.add("bad"); msg.textContent = String(e); }
  await loadArtApps();
}

async function loadArtApps() {
  let apps;
  try { apps = await call("art_apps"); } catch (e) { $("art-msg").textContent = String(e); return; }
  $("art-rows").replaceChildren(...apps.filter((a) => a.on).map((a) => {
    const r = el("div", "row on");
    const project = el("input", "project");
    project.value = a.project;
    project.maxLength = 100;
    project.setAttribute("aria-label", "project for " + a.name);
    project.onchange = () => setArtApp(a.id, true, project.value);
    const b = el("button", "x", "remove");
    b.onclick = () => setArtApp(a.id, false);
    r.append(el("span", "bar"), el("span", "cut", a.name), project, b);
    return r;
  }));
  $("art-others").replaceChildren(...apps.filter((a) => !a.on).map((a) => {
    const b = el("button", "btn small", a.name);
    b.onclick = () => setArtApp(a.id, true);
    return b;
  }));
}

async function busy(btn, msgEl, working, f) {
  btn.disabled = true; msgEl.classList.remove("bad"); msgEl.textContent = working;
  try { msgEl.textContent = (await f()) || ""; }
  catch (e) { msgEl.classList.add("bad"); msgEl.textContent = String(e); }
  btn.disabled = false;
}

// A box whose change can't be saved goes back to what still holds.
async function tick(id, cmd) {
  const on = $(id).checked;
  try { await call(cmd, { on }); } catch (e) { $(id).checked = !on; fail(e); }
}
$("remind").onchange = () => tick("remind", "set_reminders");
async function setActivity(on) {
  try { await call("set_activity", { on }); } catch (e) { fail(e); }
}
// On the welcome screen the box is saved by "start counting", not on its own.
$("activity").onchange = () => { if (!first) tick("activity", "set_activity"); };
$("tell-ok").onclick = async () => { await setActivity(true); refresh(); };
const setHackatime = async (on) => { try { await call("set_hackatime", { on }); } catch (e) { fail(e); } refresh(); };
$("ht-ok").onclick = () => setHackatime(true);
$("ht-off").onclick = () => setHackatime(false);
$("tell-off").onclick = async () => { await setActivity(false); refresh(); };
$("open-setup").onclick = $("empty-setup").onclick = () => show("setup");
$("back").onclick = () => { first = false; show("main"); refresh(); };
$("setup-all").onclick = () => busy($("setup-all"), $("setup-msg"), "setting up", async () => {
  const starting = first;
  if (starting && !$("activity-sec").hidden) await call("set_activity", { on: $("activity").checked });
  let done;
  // A tool that fails doesn't stop the others, so show what did get set up.
  try { done = await call("setup_all"); }
  catch (e) { await loadSettings(); throw e; }
  if (starting) { first = false; welcome(); $("back").textContent = "done"; }
  await loadSettings();
  if (done.length) return `now restart ${listed(done)} to start tracking`;
  return starting ? "ready" : "nothing to do";
});
function serverName() {
  $("server-n").textContent = "server: " + $("server").value.replace(/^https?:\/\//, "");
}
$("server").oninput = serverName;
// Pressing it again, because you closed the browser's tab, starts over.
let signing = 0;
$("sign-in").onclick = async () => {
  const btn = $("sign-in"), msg = $("account-msg"), mine = signing = Date.now();
  msg.classList.remove("bad");
  $("account-problem").textContent = "";
  msg.textContent = "finish signing in in your browser. closed it? press the button again";
  btn.disabled = true;
  setTimeout(() => (btn.disabled = false), 3000);
  let bad = "";
  try { await call("sign_in", { server: $("server").value }); } catch (e) { bad = String(e); }
  if (signing !== mine) return;
  signing = 0;
  msg.classList.toggle("bad", !!bad);
  msg.textContent = bad;
  loadAccount();
};
$("sign-out").onclick = () => busy($("sign-out"), $("account-msg"), "", async () => {
  await call("sign_out");
  await loadAccount();
});
$("profile").onclick = () => busy($("profile"), $("account-msg"), "", async () => { await call("open_profile"); });
$("exclude").onclick = () => busy($("exclude"), $("exclude-msg"), "", async () => {
  const x = await call("exclude_folder");
  await loadSettings();
  return x && x.note;
});
$("why").onclick = async () => { try { await call("open_explain"); } catch (e) { fail(e); } };

async function refresh() {
  if (view !== "main") { clearFail(); return; }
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
// ---- a server you use over SSH ----
// `reading` is on from when you open the plan until you're done with it, so the
// host in it can't change under your finger.
let offered = null, reading = false;
function offerStep(id) {
  for (const x of ["offer-first", "offer-plan", "offer-done"]) $(x).hidden = x !== id;
  $("offer-why").hidden = id === "offer-done";
}
async function checkServer() {
  if (reading) return;
  let next = null;
  try { next = await call("server_offer"); } catch (e) { /* nothing to offer */ }
  if (reading) return;
  offered = next;
  $("server-offer").hidden = !offered;
  if (!offered) return;
  offerStep("offer-first");
  $("offer-msg").textContent = "";
  $("offer-n").textContent = `count AI tools on ${offered.host}?`;
  $("offer-steps").replaceChildren(...offered.steps.map((s) => el("li", "", s)));
  $("offer-more").textContent = `${offered.limits} ${offered.shared}`;
}
// What came of it stays on screen until you press ok.
async function answerServer(btn, working, f) {
  reading = true;
  $("offer-later").disabled = true;
  await busy(btn, $("offer-msg"), working, f);
  $("offer-later").disabled = false;
  offerStep("offer-done");
  $("offer-n").textContent = offered.host;
}
$("offer-see").onclick = () => { reading = true; offerStep("offer-plan"); };
$("offer-later").onclick = () => { reading = false; offerStep("offer-first"); };
$("offer-yes").onclick = () => answerServer($("offer-yes"), `connecting to ${offered.host}`, async () =>
  `${await call("set_up_server", { host: offered.host })} To undo it, run: ember remote remove ${offered.host} --uninstall`);
$("offer-no").onclick = () => answerServer($("offer-no"), "", async () => {
  await call("skip_server", { host: offered.host });
  return `Ember won't ask about ${offered.host} again.`;
});
$("offer-ok").onclick = () => { reading = false; checkServer(); };
$("update").onclick = () => call("open_releases");
$("notices").onchange = async () => { await tick("notices", "set_update_notices"); checkUpdate(); };

// ---- timelapses ----
const size = (b) => b >= 1e9 ? (b / 1e9).toFixed(1) + " GB" : Math.max(1, Math.round(b / 1e6)) + " MB";
let rec = null, recError = null;

// The bar is on every screen for as long as the screen is being recorded.
async function refreshRec() {
  let live;
  try { live = await call("kindle_live"); } catch (e) { return; }
  const was = rec && rec.name;
  rec = live.recording;
  $("rec").hidden = !rec;
  $("lapse-start").disabled = !!rec || starting;
  if (rec) {
    const held = rec.paused || rec.ember_paused;
    $("rec").classList.toggle("held", held);
    const own = rec.name.startsWith("auto-");
    $("rec-text").textContent =
      (rec.ember_paused ? "timelapse paused with ember" : rec.paused ? "timelapse paused"
        : own ? "recording your screen while a creative app is in front" : "recording your screen") +
      ` · ${count(rec.frames, "picture")}` + (rec.ours ? "" : " · started in a terminal, stop it there");
    $("rec-pause").textContent = rec.paused ? "resume" : "pause";
    $("rec-pause").hidden = rec.ember_paused && !rec.paused;
    $("rec-stop").hidden = !rec.ours;
  }
  // Once: repeating it would wipe what the buttons below say.
  if (live.error && live.error !== recError) say("the recording stopped: " + live.error, true);
  recError = live.error;
  if (was !== (rec && rec.name) && view === "lapse") loadLapses();
}

function say(text, bad) {
  $("lapse-msg").classList.toggle("bad", !!bad);
  $("lapse-msg").textContent = text;
}

async function loadLapses() {
  let all;
  try { all = await call("kindle_sessions"); } catch (e) { say(String(e), true); return; }
  $("lapse-list-sec").hidden = all.length === 0;
  $("lapses").replaceChildren(...all.map((s) => {
    const wrap = el("div", "lapse"), line = el("div", "row"), buttons = el("div", "actions");
    const when = new Date(s.started * 1000).toLocaleString("en", { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
    const label = s.name.startsWith("app-") ? when
      : s.name.startsWith("auto-") ? `${when} · on its own` : `${when} · ${s.name}`;
    line.append(el("span", "cut", label),
      el("em", "", s.recording ? "recording" : `${count(s.frames, "picture")} · ${size(s.bytes)}`));
    const act = (label, working, cmd) => {
      const b = el("button", "btn small", label);
      b.onclick = async () => {
        b.disabled = true; say(working);
        try { await call(cmd, { name: s.name }); say(""); } catch (e) { say(String(e), true); }
        b.disabled = false;
      };
      return b;
    };
    buttons.append(act("watch", "", "kindle_watch"));
    if (!s.recording) {
      const del = el("button", "x r", "delete");
      // Two clicks: the pictures can't be brought back.
      del.onclick = async () => {
        if (del.textContent === "delete") {
          del.textContent = "delete for good?";
          setTimeout(() => (del.textContent = "delete"), 4000);
          return;
        }
        try { await call("kindle_delete", { name: s.name }); say(""); } catch (e) { say(String(e), true); }
        loadLapses();
      };
      buttons.append(act("make video", "making the video", "kindle_video"), act("folder", "", "kindle_folder"), del);
    }
    wrap.append(line, buttons);
    return wrap;
  }));
}

let starting = false;
$("lapse-start").onclick = async () => {
  starting = true; $("lapse-start").disabled = true; say("taking the first picture");
  try { await call("kindle_start", { every: Number($("every").value) }); say(""); }
  catch (e) { say(String(e), true); }
  starting = false;
  await refreshRec();
  loadLapses();
};
$("rec-pause").onclick = async () => {
  try { await call("kindle_pause", { name: rec.name, on: !rec.paused }); } catch (e) { fail(e); }
  refreshRec();
};
$("rec-stop").onclick = async () => {
  try { await call("kindle_stop"); } catch (e) { fail(e); }
  await refreshRec();
  if (view === "lapse") loadLapses();
};
// Timelapses that start on their own: asked once, switched on the timelapse screen.
async function checkAuto() {
  let auto;
  try { auto = await call("kindle_auto"); } catch (e) { return; }
  $("tell-lapse").hidden = !auto.supported || auto.on != null;
  $("lapse-auto").hidden = !auto.supported && !auto.on;
  $("auto-lapse").checked = !!auto.on;
}
async function setAuto(on, msg) {
  msg.textContent = ""; msg.classList.remove("bad");
  try { await call("set_kindle_auto", { on }); }
  catch (e) { msg.classList.add("bad"); msg.textContent = String(e); }
  await checkAuto();
}
$("tl-ok").onclick = () => setAuto(true, $("tl-msg"));
$("tl-off").onclick = () => setAuto(false, $("tl-msg"));
$("auto-lapse").onchange = () => setAuto($("auto-lapse").checked, $("auto-msg"));

$("open-lapse").onclick = () => show("lapse");
$("lapse-back").onclick = () => { show("main"); refresh(); };

refresh();
setInterval(refresh, 3000);
refreshRec();
setInterval(refreshRec, 1000);
checkUpdate();
setInterval(checkUpdate, 3600 * 1000);
checkServer();
setInterval(checkServer, 60 * 1000);
checkAuto();
setInterval(checkAuto, 10 * 1000);
