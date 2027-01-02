// The home page's day strip. It plays one day of the example week that the
// page carries in #week-data (build/example_week.py).
(() => {
  "use strict";
  const $ = (id) => document.getElementById(id);
  const canvas = $("strip"), x = canvas.getContext("2d");
  const week = JSON.parse($("week-data").textContent);
  const rows = document.querySelectorAll(".h-days button");
  const calm = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const SECONDS = 9; // to play a day
  let day = week[week.length - 1], t = 1440, playing = false, last = 0, sparks = [], W = 0, H = 0, speed = 0;

  // The canvas can't read light-dark() from the stylesheet, so it has its own two.
  const prefersDark = matchMedia("(prefers-color-scheme: dark)");
  const LOOKS = {
    light: { track: "#f4e6d8", label: "#80503a", aiBack: "#fff", aiLine: "#ffd9b3", head: "#3a1606" },
    dark: { track: "#2b180c", label: "#cda58a", aiBack: "#3a2112", aiLine: "#7a441c", head: "#fbeadb" },
  };
  const look = () => {
    const set = document.documentElement.dataset.theme;
    return LOOKS[set === "dark" || (set !== "light" && prefersDark.matches) ? "dark" : "light"];
  };
  const dur = (m) => m >= 60 ? Math.floor(m / 60) + " h " + (m % 60) + " m" : m + " m";
  const hm = (m) => m >= 1440 ? "24:00" : String(Math.floor(m / 60)).padStart(2, "0") + ":" + String(Math.floor(m % 60)).padStart(2, "0");
  const X = (m) => m / 1440 * W;
  // The same numbers every time, so the burnt ends don't flicker.
  const noise = (n) => { const v = Math.sin(n * 12.9898) * 43758.5453; return v - Math.floor(v); };

  function burn(at, top, h, seed) {
    for (let y = 0, row = 0; y < h; y += 6, row++) {
      const r = noise(seed + row);
      x.fillStyle = "#f9761f";
      if (r > 0.45) x.fillRect(at, top + y, 6, 6);
      if (r > 0.8) { x.globalAlpha = 0.7; x.fillRect(at + 6, top + y, 6, 6); }
      if (r > 0.94) { x.globalAlpha = 0.4; x.fillRect(at + 18, top + y - 6, 6, 6); }
      x.globalAlpha = 1;
    }
  }
  // Squares rising off the end of a stretch, fading as they go.
  function rise(at, top, seed) {
    x.fillStyle = "#f9761f";
    for (let i = 0; i < 16; i++) {
      const up = 6 + noise(seed + i * 7) ** 1.6 * 48, over = noise(seed + i * 13) * 30 - 12;
      x.globalAlpha = Math.max(0.15, 1 - up / 56);
      x.fillRect(Math.round((at + over) / 6) * 6, Math.round((top - up) / 6) * 6, 6, 6);
    }
    x.globalAlpha = 1;
  }
  function draw() {
    x.clearRect(0, 0, W, H);
    const c = look();
    const top = H * 0.3, h = H - top - 24;
    x.font = "700 13px " + getComputedStyle(document.body).fontFamily;
    x.fillStyle = c.track; x.fillRect(0, top, W, h);
    x.fillStyle = c.label;
    for (let m = 0; m <= 1440; m += W < 500 ? 360 : 180) {
      x.fillRect(Math.min(X(m), W - 2), H - 24, 2, 6);
      x.textAlign = m === 0 ? "left" : m === 1440 ? "right" : "center";
      x.fillText(hm(m), X(m), H - 4);
    }
    for (const [a, b] of day.ai) if (t > a) {
      const l = X(a), w = X(Math.min(b, t)) - l;
      x.save(); x.beginPath(); x.rect(l, top, w, h); x.clip();
      x.fillStyle = c.aiBack; x.fillRect(l, top, w, h); x.strokeStyle = c.aiLine; x.lineWidth = 6;
      for (let k = l - h; k < l + w + h; k += 12) { x.beginPath(); x.moveTo(k, top + h); x.lineTo(k + h, top); x.stroke(); }
      x.restore();
    }
    day.you.forEach(([a, b]) => {
      if (t <= a) return;
      const end = X(Math.min(b, t));
      x.fillStyle = "#f9761f"; x.fillRect(X(a), top, Math.max(2, end - X(a)), h);
      // Only a finished stretch burns. Its side stays clean where the AI took over.
      if (t >= b) {
        rise(end, top, b);
        if (!day.ai.some(([p]) => p === b)) burn(end, top, h, b);
      }
    });
    for (const s of sparks) { x.globalAlpha = Math.max(0, s.life); x.fillStyle = s.col; x.fillRect(Math.round(s.x / 6) * 6, Math.round(s.y / 6) * 6, 6, 6); }
    x.globalAlpha = 1;
    if (playing) { x.fillStyle = c.head; x.fillRect(Math.min(X(t), W - 3), top - 8, 3, h + 8); }
  }
  function words() {
    const so_far = day.you.reduce((n, [a, b]) => n + Math.max(0, Math.min(t, b) - a), 0);
    $("big").textContent = dur(Math.floor(so_far));
    $("sub").textContent = "counted on " + day.name + ". " + dur(day.alone) + " of the AI running alone is not.";
    $("clock").textContent = hm(t);
    $("seek").value = Math.round(t);
    $("play").textContent = playing ? "Pause" : t >= 1440 ? "Play the day" : "Play";
  }
  function frame(now) {
    const dt = last ? Math.min(0.05, (now - last) / 1000) : 0; last = now;
    if (playing) {
      // The empty parts of a day go by six times faster.
      const busy = day.you.concat(day.ai).some(([a, b]) => t > a - 15 && t < b);
      t = Math.min(1440, t + dt * speed * (busy ? 1 : 6));
      if (day.you.some(([a, b]) => t > a && t < b) && Math.random() < 0.55)
        sparks.push({ x: X(t), y: H * 0.3 + Math.random() * 30, vx: 8 + Math.random() * 30, vy: -(30 + Math.random() * 50), life: 1, col: ["#f9761f", "#ff9b4a", "#c4480a"][Math.floor(Math.random() * 3)] });
      if (t >= 1440) playing = false;
      words();
    }
    for (const s of sparks) { s.x += s.vx * dt; s.y += s.vy * dt; s.life -= dt * 1.1; }
    sparks = sparks.filter((s) => s.life > 0);
    draw();
    if (playing || sparks.length) requestAnimationFrame(frame); else last = 0;
  }
  function play(from) {
    const busy = day.you.concat(day.ai).reduce((n, [a, b]) => n + b - a, 0);
    speed = (busy + (1440 - busy) / 6) / SECONDS;
    t = from; playing = true; last = 0; requestAnimationFrame(frame);
  }
  function stop(at) { playing = false; t = at; words(); draw(); }
  function pick(i) {
    day = week[i]; sparks = []; playing = false; t = 1440;
    rows.forEach((b, j) => b.setAttribute("aria-pressed", j === i));
    if (!calm) play(0);
    words(); draw();
  }
  function fit() {
    const r = Math.min(3, devicePixelRatio || 1);
    W = canvas.clientWidth; H = canvas.clientHeight;
    canvas.width = W * r; canvas.height = H * r; x.setTransform(r, 0, 0, r, 0, 0);
    draw();
  }

  rows.forEach((b, i) => b.addEventListener("click", () => { pick(i); canvas.scrollIntoView({ block: "center", behavior: calm ? "auto" : "smooth" }); }));
  $("play").addEventListener("click", () => { if (playing) stop(t); else { play(t >= 1440 ? 0 : t); words(); } });
  $("seek").addEventListener("input", (e) => stop(Number(e.target.value)));
  canvas.addEventListener("click", (e) => stop(e.offsetX / W * 1440));
  addEventListener("resize", fit);
  prefersDark.addEventListener("change", draw);
  new MutationObserver(draw).observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
  document.fonts.ready.then(draw);
  fit();
  if (!calm) play(0);
})();
