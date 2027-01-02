// The small window by the tray icon. It shows the same snapshot as the app.
const MOST_PROJECTS = 4;

function render(s) {
  drawTotal(s);
  drawStrip(s);

  $("held").hidden = !s.paused;
  $("held").textContent = "paused" + (s.resume_at ? " " + until(s.resume_at) : "");

  // The daily goal over all projects, or else the first one there is.
  const goal = s.goals.find((g) => g.period === "daily" && !g.project) || s.goals[0];
  $("goal").hidden = !goal;
  if (goal) {
    const left = goal.secs - goal.done, line = el("div", "row"), meter = el("div", "meter");
    const name = (goal.project ? goal.project + ", " : "") + (goal.period === "daily" ? "today" : "this week");
    line.append(el("span", "cut", `goal ${name}`),
      el("em", "", left > 0 ? `${dur(goal.done)} of ${dur(goal.secs)}` : `${dur(goal.secs)} reached`));
    const fill = el("i", "you");
    fill.style.width = Math.min(100, (goal.done / goal.secs) * 100) + "%";
    meter.append(fill);
    $("goal").replaceChildren(line, meter);
  }

  const mine = s.projects.filter((p) => p.you >= 60), rest = mine.slice(MOST_PROJECTS);
  $("projects").replaceChildren(
    ...mine.slice(0, MOST_PROJECTS).map((p) => row(p.project, dur(p.you), "on")),
    ...(rest.length ? [row(count(rest.length, "more project"), dur(rest.reduce((a, p) => a + p.you, 0)))] : []));

  const running = s.agents.filter((a) => a.running);
  $("running").hidden = !running.length;
  $("running").textContent = running.length === 1
    ? `${name(running[0].tool)} is running in ${running[0].project}`
    : `${count(running.length, "agent")} running`;

  $("pause").textContent = s.paused ? "resume" : "pause";
  $("pause").classList.toggle("on", s.paused);
  $("pause").setAttribute("aria-expanded", String(!$("how-long").hidden));
  $("pause").onclick = s.paused
    ? () => act("set_paused", { paused: false })
    : () => { $("how-long").hidden = !$("how-long").hidden; fit(); };
  $("err").hidden = true;
}

async function act(cmd, args) {
  $("how-long").hidden = true;
  let error;
  try { await call(cmd, args); } catch (e) { error = e; }
  await refresh();
  if (error) fail(error);
}

function fail(e) {
  $("err").textContent = String(e);
  $("err").hidden = false;
  fit();
}

// The window is as tall as what's in it.
function fit() { if (tauri) call("panel_fit", { height: $("panel").offsetHeight }); }

async function refresh() {
  try { render(await call("snapshot")); fit(); }
  catch (e) { fail(e); }
}

for (const b of document.querySelectorAll("[data-for]")) {
  const howLong = b.dataset.for;
  b.onclick = () => howLong ? act("pause_for", { howLong }) : act("set_paused", { paused: true });
}
$("open").onclick = () => call("open_main");
document.addEventListener("keydown", (e) => { if (e.key === "Escape") call("panel_close"); });
window.addEventListener("focus", () => { $("how-long").hidden = true; refresh(); });
document.fonts.ready.then(fit);

refresh();
setInterval(() => { if (!document.hidden) refresh(); }, 3000);
