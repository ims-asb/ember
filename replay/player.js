// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.
//
// The controls around replay.js: play, pause, scrub, keys, sound, the picture.
"use strict";
(() => {
  const $ = (id) => document.getElementById(id);
  const R = Replay(JSON.parse($("data").textContent));
  const stage = $("stage"), track = $("track"), seek = $("seek"), player = $("player");
  const calmly = matchMedia("(prefers-reduced-motion: reduce)");
  let t = 0, playing = false, speed = 1, poster = true, before = 0, wait = 0, frame = 0;
  seek.max = R.length.toFixed(2);

  // ---- drawing -----------------------------------------------------------
  function size() {
    const w = player.clientWidth, phone = w < 620;
    if (!w) return; // hidden or not laid out yet
    const room = innerHeight - (phone ? 200 : 178);
    const h = Math.round(phone ? Math.max(470, Math.min(590, room)) : Math.max(400, Math.min(640, w * 0.5, room)));
    fitCanvas(stage, w, h);
    fitCanvas(track, track.parentElement.clientWidth, phone ? 78 : 92);
    paint();
  }
  function fitCanvas(c, w, h) {
    const d = Math.min(3, devicePixelRatio || 1);
    c.width = Math.round(w * d); c.height = Math.round(h * d);
    c.style.height = h + "px";
    c.w = w; c.h = h; c.d = d;
  }
  function on(c, fn) { const x = c.getContext("2d"); x.setTransform(c.d, 0, 0, c.d, 0, 0); fn(x, c.w, c.h); }
  const mmss = (v) => Math.floor(v / 60) + ":" + String(Math.floor(v % 60)).padStart(2, "0");
  function paint() {
    on(stage, (x, w, h) => R.draw(x, w, h, poster ? R.length : t));
    on(track, (x, w, h) => R.drawTrack(x, w, h, t));
    $("clock").textContent = mmss(t) + " / " + mmss(R.length);
    seek.value = t;
    const s = R.sessionAt(t), n = R.totals(t);
    seek.setAttribute("aria-valuetext", s.name + " " + s.date + ", " + R.time(n.counted) + " counted" + (s.held ? ", this day is held for review" : ""));
  }
  function label() {
    const done = t >= R.length - 0.01;
    $("play").textContent = playing ? "Pause" : done ? "Watch again" : "Play";
    $("start").hidden = !poster;
  }

  // ---- playing -----------------------------------------------------------
  function play() {
    if (t >= R.length - 0.01) t = 0;
    const box = player.getBoundingClientRect();
    if (box.top < 0 || box.bottom > innerHeight) player.scrollIntoView({ block: box.height < innerHeight ? "center" : "start", behavior: calmly.matches ? "auto" : "smooth" });
    poster = false; playing = true; before = 0; wait = 0;
    label(); paint(); cancelAnimationFrame(frame); frame = requestAnimationFrame(tick);
  }
  function pause() { playing = false; cancelAnimationFrame(frame); label(); }
  function tick(now) {
    if (!playing) return;
    const dt = before ? Math.min(0.1, (now - before) / 1000) : 0;
    before = now;
    if (calmly.matches) {
      // No movement: show one finished step, wait, show the next.
      wait -= dt * speed;
      if (wait <= 0) { move(R.stops.find((s) => s > t + 0.01) ?? R.length); wait = 1.6; }
    } else move(t + dt * speed);
    if (t >= R.length - 0.001) pause(); else frame = requestAnimationFrame(tick);
  }
  function move(to) { const from = t; t = Math.max(0, Math.min(R.length, to)); sing(from, t); paint(); }
  function jump(to) { poster = false; t = Math.max(0, Math.min(R.length, to)); wait = 1.6; label(); paint(); }
  const toggle = () => (playing ? pause() : play());

  $("play").onclick = toggle; stage.onclick = toggle;
  $("start").onclick = () => { play(); $("play").focus({ preventScroll: true }); };
  // The scrubber ends where the last day does; the closing picture is after it.
  const fromTrack = (e) => { const b = seek.getBoundingClientRect(); return Math.max(0, Math.min(1, (e.clientX - b.left) / b.width)) * R.trackEnd; };
  let dragging = false;
  seek.addEventListener("pointerdown", (e) => { dragging = true; seek.setPointerCapture(e.pointerId); jump(fromTrack(e)); });
  seek.addEventListener("pointermove", (e) => { if (dragging) jump(fromTrack(e)); });
  for (const kind of ["pointerup", "pointercancel"]) seek.addEventListener(kind, () => { dragging = false; });
  seek.addEventListener("input", () => { if (dragging) seek.value = t; else jump(+seek.value); });

  document.addEventListener("keydown", (e) => {
    if (e.ctrlKey || e.metaKey || e.altKey || $("picture").open) return;
    const here = player.contains(e.target), free = e.target === document.body;
    if (!here && !free) return;
    const b = player.getBoundingClientRect();
    if (free && (b.bottom < innerHeight * 0.4 || b.top > innerHeight * 0.6)) return;
    const button = e.target.tagName === "BUTTON";
    if (e.key === " " && !button) toggle();
    else if (e.key === "ArrowRight") jump(t + 2);
    else if (e.key === "ArrowLeft") jump(t - 2);
    else if (e.key === "Home" && here) jump(0);
    else if (e.key === "End" && here) jump(R.length);
    else if (e.key.toLowerCase() === "m") $("sound").click();
    else return;
    e.preventDefault();
  });
  document.querySelectorAll("[data-speed]").forEach((b) => {
    b.onclick = () => {
      speed = +b.dataset.speed;
      document.querySelectorAll("[data-speed]").forEach((o) => o.setAttribute("aria-pressed", o === b));
    };
  });

  // ---- sound: a soft note for each thing that happens ----------------------
  let audio = null, loud = false, lastNote = 0;
  const NOTES = [0, 3, 5, 7, 10, 12, 15, 17, 19, 22];
  function note(step, secs, volume, shape = "triangle", delay = 0) {
    const o = audio.createOscillator(), g = audio.createGain(), at = audio.currentTime + delay;
    o.type = shape; o.frequency.value = 220 * 2 ** (NOTES[step % 10] / 12 + Math.floor(step / 10));
    g.gain.setValueAtTime(0, at); g.gain.linearRampToValueAtTime(volume, at + 0.008);
    g.gain.exponentialRampToValueAtTime(0.0001, at + secs);
    o.connect(g).connect(audio.destination); o.start(at); o.stop(at + secs + 0.02);
  }
  function sing(from, to) {
    if (!loud || !audio || to - from > 0.6) return;
    for (const e of R.events) {
      if (e.t <= from || e.t > to) continue;
      if (e.kind === "commit") [0, 2, 4].forEach((n, i) => note(n + 3 + (e.index % 3), 0.55, 0.07, "triangle", 0.3 + i * 0.05));
      else if (audio.currentTime - lastNote < 0.05) continue;
      else if (e.kind === "prompt") note(1, 0.3, 0.09, "sine");
      else if (e.kind === "test") note(12, 0.2, 0.04, "sine");
      else if (e.kind !== "stop") note((e.kind === "ai" ? 0 : 5) + (e.n % 5), 0.12, e.held ? 0.015 : 0.05);
      lastNote = audio.currentTime;
    }
  }
  $("sound").onclick = () => {
    loud = !loud;
    if (loud) { audio = audio || new (window.AudioContext || webkitAudioContext)(); audio.resume(); note(5, 0.25, 0.06); }
    $("sound").setAttribute("aria-pressed", loud);
  };

  // ---- the picture ---------------------------------------------------------
  $("share").onclick = () => {
    pause();
    const c = document.createElement("canvas"); c.width = 1200; c.height = 630;
    R.drawShare(c.getContext("2d"));
    $("shot").src = c.toDataURL("image/png");
    $("shot").alt = "snail-mail, a sample project: " + R.time(R.final.counted) + " counted over " + R.sessions.length + " days, " + R.commits.length + " commits. Show you did it.";
    let framed = true; try { framed = window.top !== window; } catch { /* another site's frame */ }
    $("save").hidden = framed; if (!framed) $("save").href = $("shot").src;
    $("picture").showModal();
  };
  $("close").onclick = () => $("picture").close();
  $("picture").onclick = (e) => { if (e.target === $("picture")) $("picture").close(); };

  // ---- the same story in words ----------------------------------------------
  const el = (tag, cls, txt) => { const n = document.createElement(tag); if (cls) n.className = cls; if (txt != null) n.textContent = txt; return n; };
  R.sessions.forEach((s) => {
    const li = el("li"), go = el("button", "", s.short + " " + s.date), what = el("div");
    go.type = "button"; go.title = "Watch this day";
    go.onclick = () => { jump(s.t0); play(); $("play").focus({ preventScroll: true }); };
    what.append(s.commits.map((c) => c.title).join(", "), el("small", "", "AI alone " + R.time(s.alone) + (s.lapse ? ". Has a timelapse." : ".")));
    li.append(go, what, el("span", s.held ? "time held" : "time", s.held ? "held " + R.time(s.held) : R.time(s.counted)));
    if (s.held) {
      const d = el("details"); d.append(el("summary", "", "Why it's held"));
      R.data.receipts[s.receipt].holds.forEach((h) => d.append(el("p", "", h)));
      li.append(d);
    }
    $("days").append(li);
  });
  $("total").textContent = R.time(R.final.counted);
  [26, 14, 32, 9, 21, 30, 17].forEach((w) => { const u = el("u"); u.style.width = w + "px"; $("words").append(u); });

  const calm = () => { $("calm").hidden = !calmly.matches; };
  calmly.addEventListener("change", calm); calm();
  new ResizeObserver(size).observe(player); addEventListener("resize", size);
  size(); label();
  // Canvas text needs the font ready, then one more paint.
  Promise.all([500, 700, 800].map((w) => document.fonts.load(w + ' 20px "Figtree"'))).then(paint, paint);
})();
