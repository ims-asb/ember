// The summary picture, drawn on a canvas in this tab. Two sizes: a square
// (1080 x 1080) and a phone story (1080 x 1920).
(function (root) {
  "use strict";

  const C = {
    ink: "#17171d", cream: "#fff6eb", paper: "#fffdf9", orange: "#ff8c37",
    red: "#ec3750", yellow: "#f1c40f", blue: "#338eda", green: "#33d6a6", muted: "#55555c",
  };
  // Colours for the top five projects on a dark strip; the rest share "other".
  const STRIP = [C.orange, C.red, C.blue, C.yellow, C.green];
  const OTHER = "#8a8a92";
  const FONT = "Figtree, system-ui, sans-serif";

  // ---- Formatting shared with the slides ----
  function hours(secs) {
    const h = secs / 3600;
    if (h >= 9.95) {
      const n = Math.round(h);
      return { n: n.toLocaleString("en-US"), unit: n === 1 ? "hour" : "hours", value: n, dec: 0 };
    }
    if (h >= 1) {
      const n = Math.round(h * 10) / 10;
      return { n: String(n), unit: n === 1 ? "hour" : "hours", value: n, dec: n % 1 ? 1 : 0 };
    }
    const m = Math.round(secs / 60);
    return { n: String(m), unit: m === 1 ? "minute" : "minutes", value: m, dec: 0 };
  }
  const hoursText = (s) => { const h = hours(s); return h.n + " " + h.unit; };
  const short = (s) => { const h = hours(s); return h.n + (h.unit.startsWith("hour") ? "h" : "m"); };
  const dateFmt = (day, opts) =>
    new Intl.DateTimeFormat("en-US", Object.assign({ timeZone: "UTC" }, opts)).format(new Date(day * 864e5));
  const yearOf = (day) => new Date(day * 864e5).getUTCFullYear();

  // What kind of worker the hours say, from the biggest part of the day.
  function rhythm(s) {
    const p = s.parts;
    const best = Object.keys(p).reduce((a, b) => (p[b] > p[a] ? b : a));
    return {
      night: "Night owl", morning: "Early bird", afternoon: "Afternoon builder", evening: "Evening builder",
    }[best];
  }

  // The project each colour stands for: the top five, then "other".
  function projectColours(s) {
    const map = new Map();
    s.projects.slice(0, 5).forEach((p, i) => map.set(p[0], i));
    return (name) => (map.has(name) ? map.get(name) : -1);
  }

  // Headline for the whole story: "2026", or "3 days" for a short history.
  function title(s) {
    if (s.short) return s.span === 1 ? "first day" : s.span + " days";
    const a = yearOf(s.firstDay), b = yearOf(s.lastDay);
    return a === b ? String(b) : "year";
  }

  // ---- Drawing ----
  function rr(ctx, x, y, w, h, r) {
    r = Math.min(r, w / 2, h / 2);
    ctx.beginPath();
    ctx.moveTo(x + r, y);
    ctx.arcTo(x + w, y, x + w, y + h, r);
    ctx.arcTo(x + w, y + h, x, y + h, r);
    ctx.arcTo(x, y + h, x, y, r);
    ctx.arcTo(x, y, x + w, y, r);
    ctx.closePath();
  }
  function fill(ctx, colour, x, y, w, h, r) {
    ctx.fillStyle = colour;
    rr(ctx, x, y, w, h, r);
    ctx.fill();
  }
  function font(ctx, weight, size) {
    ctx.font = weight + " " + size + "px " + FONT;
  }
  // Text cut to fit a width, with an ellipsis.
  function fit(ctx, text, max) {
    if (ctx.measureText(text).width <= max) return text;
    let t = text;
    while (t.length > 1 && ctx.measureText(t + "…").width > max) t = t.slice(0, -1);
    return t + "…";
  }
  // The bars logo from Ember's favicon, at (x, y) and size z.
  function logo(ctx, x, y, z) {
    fill(ctx, C.ink, x, y, z, z, z * 0.2);
    const u = z / 100;
    const r = (rx, ry, w, h, c) => fill(ctx, c, x + rx * u, y + ry * u, w * u, h * u, 5 * u);
    r(10, 12, 20, 76, C.orange);
    r(10, 12, 56, 20, C.orange);
    r(72, 12, 18, 20, C.orange);
    r(10, 40, 62, 20, C.red);
    r(10, 68, 80, 20, C.orange);
  }

  function draw(s, opt) {
    const tall = opt.size === "story";
    const W = 1080, H = tall ? 1920 : 1080;
    const cv = document.createElement("canvas");
    cv.width = W; cv.height = H;
    const ctx = cv.getContext("2d");
    const P = tall ? 96 : 76;
    const inner = W - 2 * P;
    ctx.textBaseline = "alphabetic";

    fill(ctx, C.orange, 0, 0, W, H, 0);

    // Header: logo and name, and the sample stamp.
    let y = tall ? 120 : P;
    logo(ctx, P, y, 64);
    font(ctx, 800, 42);
    ctx.fillStyle = C.ink;
    ctx.fillText("ember", P + 84, y + 46);
    const ew = ctx.measureText("ember ").width;
    ctx.fillStyle = C.paper;
    ctx.fillText("wrapped", P + 84 + ew, y + 46);
    if (opt.sample) {
      font(ctx, 900, 30);
      const t = "SAMPLE DATA";
      const tw = ctx.measureText(t).width + 40;
      fill(ctx, C.ink, W - P - tw, y + 4, tw, 56, 12);
      ctx.fillStyle = C.yellow;
      ctx.fillText(t, W - P - tw + 20, y + 43);
    }
    y += tall ? 210 : 140;

    // Label and the big total.
    const t = title(s);
    font(ctx, 800, tall ? 54 : 44);
    ctx.fillStyle = C.ink;
    const label = s.short ? "My " + t + " in logged time" : t === "year" ? "My year in logged time" : "My " + t + " in logged time";
    ctx.fillText(fit(ctx, label, inner), P, y);
    const h = hours(s.credited);
    let big = tall ? 330 : 250;
    font(ctx, 900, big);
    const unitSize = () => Math.round(big * 0.3);
    const widthAt = () => {
      font(ctx, 900, big);
      const a = ctx.measureText(h.n).width;
      font(ctx, 800, unitSize());
      return a + 20 + ctx.measureText(h.unit).width;
    };
    while (widthAt() > inner && big > 80) big -= 6;
    y += Math.round(big * 0.86);
    font(ctx, 900, big);
    ctx.fillStyle = C.ink;
    ctx.fillText(h.n, P - big * 0.04, y);
    const nw = ctx.measureText(h.n).width;
    font(ctx, 800, unitSize());
    ctx.fillText(h.unit, P + nw + 14, y);
    y += tall ? 90 : 56;

    // Me vs AI on its own, as two bars on one scale.
    const max = Math.max(s.credited, s.agent, 1);
    const rows = [["Me", s.credited, C.ink, C.cream]];
    if (s.agent > 0) rows.push(["AI on its own", s.agent, C.paper, C.ink]);
    const bh = tall ? 64 : 50;
    for (const [name, v, bg, fg] of rows) {
      const w = Math.max(bh * 2.6, (inner * v) / max);
      fill(ctx, bg, P, y, w, bh, 12);
      font(ctx, 800, tall ? 30 : 25);
      ctx.fillStyle = fg;
      const txt = name + " · " + short(v);
      if (ctx.measureText(txt).width + 36 < w) ctx.fillText(txt, P + 18, y + bh * 0.66);
      else {
        ctx.fillText(short(v), P + 18, y + bh * 0.66);
        ctx.fillStyle = C.ink;
        ctx.fillText(name, P + w + 16, y + bh * 0.66);
      }
      y += bh + 12;
    }
    y += tall ? 50 : 26;

    // Facts, one per line.
    const facts = [];
    if (opt.showNames && s.projects.length) facts.push(["Top project", s.projects[0][0]]);
    else facts.push(["Projects", s.projects.length === 1 ? "1 project" : s.projects.length + " projects"]);
    if (s.tools.length) facts.push(["Favorite AI tool", s.tools[0].name]);
    if (s.streak.len >= 2) facts.push(["Longest streak", s.streak.len + " days"]);
    if (s.hasHours) facts.push(["Most active", rhythm(s)]);
    if (tall || facts.length < 4) facts.push(["Busiest day", dateFmt(s.busiest.day, { month: "short", day: "numeric" })]);
    const fh = tall ? 92 : 62;
    const fs = tall ? 44 : 34;
    for (const [k, v] of facts.slice(0, tall ? 5 : 4)) {
      font(ctx, 700, fs * 0.72);
      ctx.fillStyle = C.ink;
      ctx.globalAlpha = 0.78;
      ctx.fillText(k, P, y + fs * 0.75);
      ctx.globalAlpha = 1;
      const kw = Math.max(ctx.measureText(k).width + 30, tall ? 340 : 270);
      font(ctx, 900, fs);
      ctx.fillText(fit(ctx, v, inner - kw), P + kw, y + fs * 0.8);
      y += fh;
    }

    // The year strip on a dark panel, when there's more than one day.
    const foot = tall ? 190 : 70;
    const sh = Math.max(90, Math.min(tall ? 420 : 150, H - y - foot - 50));
    const sy = H - foot - sh - (tall ? 30 : 20);
    if (s.span > 1) fill(ctx, C.ink, P, sy, inner, sh, 20);
    const col = projectColours(s);
    const span = s.span;
    const pad = 18;
    const step = (inner - 2 * pad) / span;
    const gap = step > 6 ? Math.min(step * 0.25, 10) : 0;
    const peak = Math.max(...s.days.map((d) => d.credited), 1);
    for (const d of s.span > 1 ? s.days : []) {
      const i = d.day - s.firstDay;
      const bhh = Math.max(4, ((sh - 2 * pad) * d.credited) / peak);
      const c = col(d.top);
      fill(ctx, c < 0 ? OTHER : STRIP[c], P + pad + i * step, sy + sh - pad - bhh, Math.max(1, step - gap), bhh, step > 8 ? 6 : 0);
    }

    // Footer.
    font(ctx, 700, tall ? 34 : 27);
    ctx.fillStyle = C.ink;
    const range = s.span === 1
      ? dateFmt(s.firstDay, { month: "short", day: "numeric", year: "numeric" })
      : dateFmt(s.firstDay, { month: "short", day: "numeric", year: "numeric" }) + " to " + dateFmt(s.lastDay, { month: "short", day: "numeric", year: "numeric" });
    if (tall) {
      ctx.fillText("Logged time, counted by Ember", P, H - foot + 64);
      ctx.fillText(fit(ctx, range, inner), P, H - foot + 112);
    } else ctx.fillText(fit(ctx, "Logged time, counted by Ember · " + range, inner), P, H - foot + 40);
    return cv;
  }

  function blob(s, opt) {
    const cv = draw(s, opt);
    return new Promise((res, rej) => cv.toBlob((b) => (b ? res(b) : rej(new Error("no image"))), "image/png"));
  }

  root.EWCard = { draw, blob, hours, hoursText, short, dateFmt, yearOf, rhythm, projectColours, title, C };
})(this);
