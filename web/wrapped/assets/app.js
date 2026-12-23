// Ember Wrapped: the page. Reads the file in this tab, builds the slides and
// saves the summary picture. Nothing here sends anything anywhere: the page's
// Content-Security-Policy blocks every network connection.
(function () {
  "use strict";
  const $ = (id) => document.getElementById(id);
  const F = window.EWCard;
  const reduce = window.matchMedia("(prefers-reduced-motion: reduce)");

  // Ask for the save-a-file helper early, when the page runs inside Claude.
  let downloads = null;
  try {
    const p = window.claude && window.claude.use && window.claude.use("downloads");
    if (p && p.then) p.then((d) => { downloads = d || null; }, () => {});
  } catch (e) { /* not inside Claude */ }

  // ---------- Small DOM helpers ----------
  function el(tag, cls, text) {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text != null) n.textContent = text;
    return n;
  }
  function add(parent, ...kids) {
    for (const k of kids) if (k) parent.appendChild(k);
    return parent;
  }
  // Text with `code` spans, from our own error messages.
  function withCode(node, text) {
    node.textContent = "";
    String(text).split("`").forEach((part, i) => {
      if (!part) return;
      node.appendChild(i % 2 ? el("code", null, part) : document.createTextNode(part));
    });
  }
  const pct = (a, b) => (b > 0 ? Math.round((100 * a) / b) : 0);
  const plural = (n, one, many) => n.toLocaleString("en-US") + " " + (n === 1 ? one : many);

  // A big number that counts up when its slide comes into view.
  function bigNumber(secs, cls) {
    const h = F.hours(secs);
    const p = el("p", "big" + (cls ? " " + cls : ""));
    const n = el("span", null, h.n);
    n.dataset.to = String(h.value);
    n.dataset.dec = String(h.dec);
    add(p, n, el("small", null, h.unit));
    return p;
  }

  // Labelled bars on one scale.
  function bars(items, cls) {
    const max = Math.max(...items.map((i) => i.v), 1);
    const box = el("div", "bars" + (cls ? " " + cls : ""));
    items.forEach((it, i) => {
      const row = el("div", "bar in d" + Math.min(i, 3));
      const lbl = add(el("div", "lbl"), el("span", null, it.label), el("span", null, it.value));
      const rail = el("div", "rail");
      const f = el("div", "fill grow d" + Math.min(i + 1, 3));
      f.style.setProperty("--w", Math.max(1.5, (100 * it.v) / max) + "%");
      if (it.c) f.style.setProperty("--c", it.c);
      add(box, add(row, lbl, add(rail, f)));
    });
    return box;
  }

  // ---------- The slides ----------
  function slides(s, sample) {
    const out = [];
    const slide = (name, field) => {
      const n = el("section", "slide " + field);
      n.dataset.name = name;
      out.push(n);
      return n;
    };
    const t = F.title(s);
    const C = F.C;
    const many = !s.short;

    // 1. Intro
    {
      const n = slide("Intro", "f-ink");
      const lg = el("div", "logo-big");
      for (let i = 0; i < 3; i++) lg.appendChild(el("i", "grow d" + i));
      add(n,
        lg,
        el("p", "kick in", sample ? "Ember Wrapped · sample data" : "Ember Wrapped"),
        el("h1", "big in d1", t === "year" ? "Your year" : s.short ? "Your " + t : "Your " + t),
        el("p", "line in d2", s.short
          ? "in logged time, from " + F.dateFmt(s.firstDay, { month: "long", day: "numeric" }) + (s.span > 1 ? " to " + F.dateFmt(s.lastDay, { month: "long", day: "numeric" }) : "") + "."
          : "in logged time, from " + F.dateFmt(s.firstDay, { month: "long", day: "numeric", year: "numeric" }) + " to " + F.dateFmt(s.lastDay, { month: "long", day: "numeric", year: "numeric" }) + "."),
        el("p", "note in d3", "Swipe, tap the right side, or use the arrow keys.")
      );
    }

    // 2. Total logged time
    {
      const n = slide("Logged time", "f-orange");
      add(n,
        el("p", "kick in", s.short ? "In " + plural(s.span, "day", "days") + " you logged" : "This year you logged"),
        add(bigNumber(s.credited), null),
        el("p", "line in d2", "across " + plural(s.days.length, "day", "days") + " and " + plural(s.projects.length, "project", "projects") +
          (s.prompts > 0 ? ", with " + plural(s.prompts, "prompt", "prompts") + " along the way." : ".")),
        el("p", "note in d3", s.inferred > 0
          ? "Logged time is what Ember counted while you worked. " + F.hoursText(s.inferred) + " of it is inferred: time you spent reading after the AI stopped."
          : "Logged time is what Ember counted while you worked.")
      );
    }

    // 3. You vs AI
    {
      const n = slide("You and AI", "f-cream");
      const items = [{ label: "You, logged", value: F.hoursText(s.credited), v: s.credited, c: C.orange }];
      if (s.agent > 0) items.push({ label: "AI working on its own", value: F.hoursText(s.agent), v: s.agent, c: C.blue });
      add(n,
        el("p", "kick in", "Your time and AI time"),
        el("h2", "big long in d1", s.agent > 0 ? "You + AI" : "All you"),
        bars(items, "duo"),
        el("p", "line in d3", s.agent > 0
          ? "When an AI tool kept working without you, Ember logged that time on its own. It sits beside yours and is never added to it."
          : "No AI tool ran on its own in this file, so every hour here is your own logged time.")
      );
    }

    // 4. Top project
    {
      const n = slide("Top project", "f-red");
      const [name, secs] = s.projects[0];
      const top = s.projects.slice(0, 5);
      add(n,
        el("p", "kick in", "Your top project"),
        el("h2", "big name in d1" + (name.length > 14 ? " long" : ""), name),
        el("p", "line in d2", s.projects.length === 1
          ? F.hoursText(secs) + ". Every logged minute went here."
          : F.hoursText(secs) + ", " + pct(secs, s.credited) + "% of your logged time."),
        s.projects.length > 1 ? bars(top.map(([p, v]) => ({ label: p, value: F.short(v), v, c: "#fff" }))) : null
      );
    }

    // 5. Favorite AI tool
    if (s.tools.length) {
      const n = slide("AI tool", "f-yellow");
      const tool = s.tools[0];
      const total = s.tools.reduce((a, b) => a + b.secs, 0);
      add(n,
        el("p", "kick in", "Your favorite AI tool"),
        el("h2", "big name in d1" + (tool.name.length > 12 ? " long" : ""), tool.name),
        el("p", "line in d2", s.tools.length === 1
          ? "The only AI tool in your sessions: " + F.hoursText(tool.secs) + "."
          : F.hoursText(tool.secs) + " of sessions, " + pct(tool.secs, total) + "% of your AI tool time."),
        s.tools.length > 1 ? bars(s.tools.slice(0, 5).map((x) => ({ label: x.name, value: F.short(x.secs), v: x.secs, c: C.ink }))) : null,
        coverage(s) ? el("p", "note in d3", coverage(s)) : null
      );
    }

    // 6. Busiest day
    if (s.days.length >= 2) {
      const n = slide("Busiest day", "f-blue");
      const b = s.busiest;
      add(n,
        el("p", "kick in", "Your busiest day"),
        el("h2", "big long in d1", F.dateFmt(b.day, { weekday: "long", month: "short", day: "numeric" })),
        el("p", "line in d2", F.hoursText(b.credited) + " logged" + (b.top ? ", mostly on " + b.top : "") + ".")
      );
      const w = el("div", "week");
      if (s.short) {
        const list = [];
        for (let d = s.firstDay; d <= s.lastDay; d++) list.push(d);
        const by = new Map(s.days.map((d) => [d.day, d.credited]));
        const max = Math.max(...s.days.map((d) => d.credited));
        w.style.gridTemplateColumns = "repeat(" + list.length + ", minmax(0, 1fr))";
        list.forEach((d, i) => {
          const v = by.get(d) || 0;
          const i_ = el("i", "rise d" + Math.min(i, 3));
          i_.style.setProperty("--h", (100 * v) / max + "%");
          if (d === b.day) i_.style.setProperty("--c", C.ink);
          else i_.style.setProperty("--c", "rgba(23,23,29,.35)");
          add(w, add(el("div"), i_, el("span", null, F.dateFmt(d, { weekday: "narrow" }))));
        });
      } else {
        const names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
        const max = Math.max(...s.weekdays, 1);
        const best = s.weekdays.indexOf(max);
        s.weekdays.forEach((v, i) => {
          const i_ = el("i", "rise d" + Math.min(i, 3));
          i_.style.setProperty("--h", (100 * v) / max + "%");
          i_.style.setProperty("--c", i === best ? C.ink : "rgba(23,23,29,.35)");
          add(w, add(el("div"), i_, el("span", null, names[i])));
        });
        n.appendChild(w);
        n.appendChild(el("p", "note in d3", names[best] + "s were your busiest weekday overall."));
        return finish();
      }
      n.appendChild(w);
    }
    return finish();

    function finish() {
      // 7. Longest streak
      if (s.streak.len >= 2) {
        const n = slide("Streak", "f-orange");
        const run = el("div", "run" + (s.streak.len > 30 ? " thin" : ""));
        for (let i = 0; i < Math.min(s.streak.len, 366); i++) run.appendChild(el("i", "pop", null));
        if (!reduce.matches) [...run.children].forEach((c, i) => { c.style.animationDelay = Math.min(i * 25, 900) + "ms"; });
        add(n,
          el("p", "kick in", "Your longest streak"),
          add(el("p", "big in d1"), el("span", null, String(s.streak.len)), el("small", null, "days in a row")),
          el("p", "line in d2", "From " + F.dateFmt(s.streak.from, { month: "long", day: "numeric" }) + " to " + F.dateFmt(s.streak.to, { month: "long", day: "numeric" }) + ", with logged time every day."),
          run
        );
        n.querySelector(".big span").dataset.to = String(s.streak.len);
        n.querySelector(".big span").dataset.dec = "0";
      }

      // 8. Late night vs morning
      if (s.hasHours) {
        const n = slide("Time of day", "f-ink");
        const tot = s.hours.reduce((a, b) => a + b, 0);
        const max = Math.max(...s.hours, 1);
        const box = el("div", "hours");
        const colour = (h) => (h >= 22 || h < 5 ? C.blue : h < 12 ? C.yellow : h < 17 ? C.orange : C.red);
        s.hours.forEach((v, h) => {
          const i = el("i", "rise");
          i.style.setProperty("--h", (100 * v) / max + "%");
          i.style.setProperty("--c", colour(h));
          if (!reduce.matches) i.style.animationDelay = h * 30 + "ms";
          box.appendChild(i);
        });
        const ticks = el("div", "ticks");
        ["12 AM", "6 AM", "12 PM", "6 PM", "11 PM"].forEach((x) => ticks.appendChild(el("span", null, x)));
        const night = pct(s.parts.night, tot), morning = pct(s.parts.morning, tot);
        add(n,
          el("p", "kick in", "Late night or early morning?"),
          el("h2", "big long in d1", F.rhythm(s)),
          el("p", "line in d2", "Late night (10 PM to 5 AM): " + night + "%. Morning (5 AM to noon): " + morning + "%."),
          box, ticks,
          el("p", "note in d3", (s.offset !== null
            ? "Hours in the time zone your file was made in (UTC" + (s.offset >= 0 ? "+" : "−") + Math.floor(Math.abs(s.offset) / 60) + (Math.abs(s.offset) % 60 ? ":" + String(Math.abs(s.offset) % 60).padStart(2, "0") : "") + ")."
            : "Hours in this browser's time zone.") + (coverage(s) ? " " + coverage(s) : ""))
        );
      }

      // 9. The year strip
      if (s.days.length >= 2) {
        const n = slide("Year strip", "f-cream");
        const col = F.projectColours(s);
        const PAL = ["var(--orange)", "var(--red)", "var(--blue)", "var(--yellow)", "light-dark(#17171d, #fff6eb)"];
        const OTHER = "light-dark(#b5aea4, #6b6b73)";
        const strip = el("div", "year" + (s.short ? " few" : ""));
        if (s.span > 120) strip.style.gap = "0";
        const by = new Map(s.days.map((d) => [d.day, d]));
        const peak = Math.max(...s.days.map((d) => d.credited));
        for (let d = s.firstDay; d <= s.lastDay; d++) {
          const x = by.get(d);
          const i = el("i", x ? "rise" : "gap");
          if (x) {
            const c = col(x.top);
            i.style.setProperty("--h", Math.max(2, (100 * x.credited) / peak) + "%");
            i.style.setProperty("--c", c < 0 ? OTHER : PAL[c]);
            if (!reduce.matches) i.style.animationDelay = Math.round((600 * (d - s.firstDay)) / s.span) + "ms";
          }
          strip.appendChild(i);
        }
        const months = el("div", "months" + (s.short ? " few" : ""));
        if (s.short) {
          for (let d = s.firstDay; d <= s.lastDay; d++) months.appendChild(el("span", null, F.dateFmt(d, { month: "short", day: "numeric" }).replace(" ", "\u00a0")));
          if (s.span > 7) months.querySelectorAll("span").forEach((m, i) => { if (i % 2) m.style.visibility = "hidden"; });
        } else {
          for (let d = s.firstDay; d <= s.lastDay; d++) {
            const dt = new Date(d * 864e5);
            if (dt.getUTCDate() !== 1 || s.lastDay - d < 14) continue;
            const m = el("span", null, F.dateFmt(d, { month: "short" }));
            m.style.left = (100 * (d - s.firstDay)) / s.span + "%";
            months.appendChild(m);
          }
        }
        const key = el("ul", "key in d3");
        s.projects.slice(0, 5).forEach(([p], i) => {
          const li = el("li", null, p);
          li.style.setProperty("--c", PAL[i]);
          key.appendChild(li);
        });
        if (s.projects.length > 5) {
          const li = el("li", null, "Other projects");
          li.style.setProperty("--c", OTHER);
          key.appendChild(li);
        }
        add(n,
          el("p", "kick in", s.short ? "Your days, as bars" : "Your year, as bars"),
          el("h2", "big long in d1", plural(s.days.length, "day", "days") + " with logged time"),
          strip, months,
          el("p", "note in d2", "Each bar is one day, coloured by that day's top project."),
          key
        );
      }

      // 10. Summary
      out.push(summary(s, sample));
      return out;
    }
  }

  // Where tool and hour slides come from, when that's less than the whole span.
  function coverage(s) {
    if (s.blockCapHit) return "Tools and hours come from session blocks for your last " + plural(s.blockDays, "day", "days") + ". Ember's export keeps up to 5,000 of them.";
    if (s.blockDays && s.blockDays < s.span - 3) return "Tools and hours come from session blocks covering " + plural(s.blockDays, "day", "days") + ".";
    return "";
  }

  // What this file doesn't have, listed on the last slide.
  function notes(s) {
    const list = [];
    if (!s.tools.length) list.push("Favorite AI tool: this file has no session blocks from AI tools.");
    if (!s.hasHours) list.push("Late night vs morning: this file has no session blocks, so there are no hours of the day.");
    if (coverage(s)) list.push(coverage(s));
    if (s.kind === "account") list.push("Account exports have no time zone, so hours use this browser's.");
    if (s.skipped) list.push(plural(s.skipped, "row", "rows") + " in the file couldn't be read and were left out.");
    return list;
  }

  let state = null;

  function summary(s, sample) {
    const n = el("section", "slide f-orange");
    n.dataset.name = "Summary";
    const wrap = el("div", "sum");
    const preview = el("div", "preview in");
    const img = el("img");
    img.alt = "Preview of your summary picture";
    preview.appendChild(img);

    const sw = el("label", "switch");
    const box = el("input");
    box.type = "checkbox";
    box.id = "names";
    add(sw, box, el("span", null, "Show project names in the picture"));

    const sizes = el("div", "sizes");
    sizes.setAttribute("role", "group");
    sizes.setAttribute("aria-label", "Save the picture");
    const sq = el("button", null, "Save square");
    const st = el("button", "alt", "Save phone story");
    sq.type = st.type = "button";
    add(sizes, sq, st);
    const status = el("p", "saved");
    status.setAttribute("role", "status");

    const ctrl = add(el("div", "ctrl"), sw, sizes, status);
    const miss = notes(s);
    let missing = null;
    if (miss.length) {
      missing = el("div", "missing");
      missing.appendChild(el("b", null, "About this file"));
      const ul = el("ul");
      miss.forEach((m) => ul.appendChild(el("li", null, m)));
      missing.appendChild(ul);
    }
    const head = add(el("div", "head"),
      el("p", "kick in", sample ? "Sample summary" : "Your summary"),
      el("h2", "in d1", "That's your " + F.title(s) + " in Ember."),
      el("p", "line in d2", "Project names stay off the picture unless you switch them on. Pictures are made right here in your browser.")
    );
    add(wrap, head, preview, add(el("div", "ctrlbox"), ctrl, missing));
    n.appendChild(wrap);

    let url = null;
    const render = () => {
      const cv = F.draw(s, { size: "square", showNames: box.checked, sample });
      cv.toBlob((b) => {
        if (!b) return;
        if (url) URL.revokeObjectURL(url);
        url = URL.createObjectURL(b);
        img.src = url;
      });
    };
    box.addEventListener("change", () => { status.textContent = ""; render(); });
    sq.addEventListener("click", () => save(s, "square", box.checked, sample, status));
    st.addEventListener("click", () => save(s, "story", box.checked, sample, status));
    n._render = render;
    n._cleanup = () => { if (url) URL.revokeObjectURL(url); };
    return n;
  }

  async function save(s, size, showNames, sample, status) {
    status.textContent = "Making your picture…";
    const name = (sample ? "ember-wrapped-sample-" : "ember-wrapped-") + (size === "story" ? "story" : "square") + ".png";
    let b;
    try {
      b = await F.blob(s, { size, showNames, sample });
    } catch (e) {
      status.textContent = "This browser couldn't make the picture. Try another browser.";
      return;
    }
    if (downloads && downloads.save) {
      try {
        await downloads.save({ filename: name, data: b });
        status.textContent = "Saved " + name + ".";
        return;
      } catch (e) {
        if (e && e.code === "declined") { status.textContent = "Not saved."; return; }
      }
    }
    const url = URL.createObjectURL(b);
    if (window.top === window) {
      const a = el("a");
      a.href = url;
      a.download = name;
      document.body.appendChild(a);
      a.click();
      a.remove();
      setTimeout(() => URL.revokeObjectURL(url), 4000);
      status.textContent = "Saved " + name + ".";
      return;
    }
    // Inside a frame that won't download: show the picture to save by hand.
    status.textContent = "";
    openViewer(url, size);
  }

  // ---------- Viewer ----------
  let viewerUrl = null, viewerBack = null;
  function openViewer(url, size) {
    viewerUrl = url;
    viewerBack = document.activeElement;
    $("viewerImg").src = url;
    $("viewerImg").alt = "Your Ember Wrapped " + (size === "story" ? "phone story" : "square") + " picture";
    $("viewer").hidden = false;
    $("viewerClose").focus();
  }
  function closeViewer() {
    $("viewer").hidden = true;
    $("viewerImg").removeAttribute("src");
    if (viewerUrl) URL.revokeObjectURL(viewerUrl);
    viewerUrl = null;
    if (viewerBack) viewerBack.focus();
  }
  $("viewerClose").addEventListener("click", closeViewer);
  $("viewer").addEventListener("click", (e) => { if (e.target === $("viewer")) closeViewer(); });

  // ---------- Story navigation ----------
  const track = $("track");
  let list = [], cur = -1;

  function show(s, sample) {
    state = { s, sample };
    list = slides(s, sample);
    track.textContent = "";
    const dots = $("dots");
    dots.textContent = "";
    list.forEach((n, i) => {
      n.setAttribute("role", "group");
      n.setAttribute("aria-roledescription", "slide");
      n.setAttribute("aria-label", (i + 1) + " of " + list.length + ": " + n.dataset.name);
      track.appendChild(n);
      dots.appendChild(el("li"));
    });
    dots.setAttribute("aria-hidden", "true");
    $("sampleTag").hidden = !sample;
    $("start").hidden = true;
    $("story").hidden = false;
    document.body.style.overflow = "hidden";
    track.scrollLeft = 0;
    cur = -1;
    setCurrent(0);
    track.focus({ preventScroll: true });
  }

  function setCurrent(i) {
    if (i === cur || i < 0 || i >= list.length) return;
    cur = i;
    list.forEach((n, j) => {
      n.classList.toggle("on", j === i);
      n.inert = j !== i;
    });
    [...$("dots").children].forEach((d, j) => {
      d.classList.toggle("on", j === i);
      d.classList.toggle("done", j < i);
    });
    $("count").textContent = (i + 1) + " of " + list.length;
    $("prev").disabled = i === 0;
    $("next").disabled = i === list.length - 1;
    const n = list[i];
    if (n._render && !n._done) { n._done = true; n._render(); }
    countUp(n);
  }

  function countUp(n) {
    const nums = n.querySelectorAll("[data-to]");
    nums.forEach((x) => {
      const to = parseFloat(x.dataset.to), dec = +x.dataset.dec;
      const text = (v) => (dec ? v.toFixed(1) : Math.round(v).toLocaleString("en-US"));
      if (reduce.matches || to < 2) { x.textContent = text(to); return; }
      const t0 = performance.now(), dur = 900;
      const tick = (t) => {
        if (!n.classList.contains("on")) { x.textContent = text(to); return; }
        const k = Math.min(1, (t - t0) / dur);
        x.textContent = text(to * (1 - Math.pow(1 - k, 3)));
        if (k < 1) requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
    });
  }

  // While a button or key moves the story, the slides it passes don't count.
  let aim = null, aimT = null;
  function go(i) {
    i = Math.max(0, Math.min(list.length - 1, i));
    aim = i;
    clearTimeout(aimT);
    aimT = setTimeout(() => { aim = null; }, 1200);
    const far = Math.abs(i - cur) > 1;
    track.scrollTo({ left: i * track.clientWidth, behavior: reduce.matches || far ? "auto" : "smooth" });
    setCurrent(i);
  }

  const settle = () => {
    const i = Math.round(track.scrollLeft / track.clientWidth);
    if (aim !== null) { if (i === aim) aim = null; return; }
    setCurrent(i);
  };
  let scrollT = null;
  track.addEventListener("scroll", () => {
    clearTimeout(scrollT);
    scrollT = setTimeout(settle, 90);
  }, { passive: true });
  track.addEventListener("scrollend", () => { clearTimeout(scrollT); settle(); });
  window.addEventListener("resize", () => { if (cur >= 0) track.scrollLeft = cur * track.clientWidth; });

  // A sideways trackpad swipe or Shift + wheel moves one slide per gesture.
  let wheelSum = 0, wheelLock = false, wheelT = null;
  track.addEventListener("wheel", (e) => {
    const dx = e.shiftKey && !e.deltaX ? e.deltaY : e.deltaX;
    if (Math.abs(dx) <= Math.abs(e.shiftKey ? 0 : e.deltaY)) return;
    e.preventDefault();
    clearTimeout(wheelT);
    wheelT = setTimeout(() => { wheelSum = 0; wheelLock = false; }, 220);
    if (wheelLock) return;
    wheelSum += dx;
    if (Math.abs(wheelSum) > 40) {
      wheelLock = true;
      go(cur + (wheelSum > 0 ? 1 : -1));
    }
  }, { passive: false });

  $("prev").addEventListener("click", () => go(cur - 1));
  $("next").addEventListener("click", () => go(cur + 1));
  // Tap the left third to go back, anywhere else to go on.
  track.addEventListener("click", (e) => {
    if (e.target.closest("button, a, input, label, .preview, .missing")) return;
    if (window.getSelection && String(window.getSelection())) return;
    const r = track.getBoundingClientRect();
    if (e.clientX - r.left < r.width * 0.3) go(cur - 1);
    else go(cur + 1);
  });
  document.addEventListener("keydown", (e) => {
    if (!$("viewer").hidden) { if (e.key === "Escape") closeViewer(); return; }
    if ($("story").hidden || e.altKey || e.ctrlKey || e.metaKey) return;
    const field = e.target.closest && e.target.closest("button, input, a");
    if (e.key === "ArrowRight" || e.key === "PageDown") { e.preventDefault(); go(cur + 1); }
    else if (e.key === "ArrowLeft" || e.key === "PageUp") { e.preventDefault(); go(cur - 1); }
    else if (e.key === " " && !field) { e.preventDefault(); go(cur + (e.shiftKey ? -1 : 1)); }
    else if (e.key === "Home") { e.preventDefault(); go(0); }
    else if (e.key === "End") { e.preventDefault(); go(list.length - 1); }
  });

  $("restart").addEventListener("click", () => {
    list.forEach((n) => n._cleanup && n._cleanup());
    list = []; cur = -1; state = null;
    track.textContent = "";
    $("story").hidden = true;
    $("start").hidden = false;
    document.body.style.overflow = "";
    $("file").value = "";
    $("file").focus();
  });

  // ---------- Reading a file ----------
  const MAX = 300 * 1024 * 1024;
  function fail(title, detail) {
    $("errTitle").textContent = title;
    withCode($("errText"), detail || "");
    $("err").hidden = false;
    $("drop").classList.remove("busy");
  }
  function clearErr() { $("err").hidden = true; }

  function run(text, name, sample) {
    let s;
    try {
      s = EW.summarize(EW.read(text, name));
    } catch (e) {
      if (e instanceof EW.ReadError) fail(e.title, e.detail);
      else fail("Something went wrong reading this file.", "Nothing was sent anywhere. Try making a fresh export with `ember export --days 366 > ember-year.json`.");
      return;
    }
    clearErr();
    $("drop").classList.remove("busy");
    show(s, sample);
  }

  async function take(file) {
    if (!file) return;
    clearErr();
    if (file.size === 0) return fail("That file is empty.", "Make a fresh export with `ember export --days 366 > ember-year.json` and drop that file here.");
    if (file.size > MAX) return fail("That file is too big to be an Ember export.", "Ember exports are usually well under 10 MB. Check that you picked the right file.");
    $("drop").classList.add("busy");
    let text;
    try {
      text = await file.text();
    } catch (e) {
      return fail("This browser couldn't open that file.", "Try choosing it again, or make a fresh export.");
    }
    run(text, file.name, false);
  }

  $("file").addEventListener("change", (e) => take(e.target.files[0]));
  // Dropping anywhere on the start screen works; the browser must never open the file itself.
  ["dragenter", "dragover"].forEach((t) => window.addEventListener(t, (e) => {
    e.preventDefault();
    if (!$("start").hidden) $("drop").classList.add("over");
  }));
  window.addEventListener("dragleave", (e) => { if (!e.relatedTarget) $("drop").classList.remove("over"); });
  window.addEventListener("drop", (e) => {
    e.preventDefault();
    $("drop").classList.remove("over");
    if ($("start").hidden) return;
    const files = e.dataTransfer && e.dataTransfer.files;
    if (files && files.length) take(files[0]);
  });
  $("sample").addEventListener("click", () => {
    run(JSON.stringify(makeSample(Date.now())), "sample", true);
  });
  $("copy").addEventListener("click", async () => {
    const b = $("copy");
    try {
      await navigator.clipboard.writeText($("cmd").textContent);
      b.textContent = "Copied";
    } catch (e) {
      const r = document.createRange();
      r.selectNodeContents($("cmd"));
      const sel = window.getSelection();
      sel.removeAllRanges();
      sel.addRange(r);
      b.textContent = "Selected";
    }
    setTimeout(() => { b.textContent = "Copy"; }, 1800);
  });
})();
