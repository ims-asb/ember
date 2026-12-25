// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.
//
// Ember Replay: draws one moment of a project as a function of time.
// `Replay(data)` works out the timeline, `draw` paints a stage of any size and
// `drawTrack` paints the scrubber. Nothing here keeps state between frames, so
// jumping to a moment gives the same picture as playing up to it.
"use strict";

function Replay(data) {
  const MIN = 60, DAY = 86400;
  const RATE = 6.7 * MIN; // real seconds shown in one second
  const LEAD = 0.5, GAP = 0.7, END = 4.2;
  const LONG_ALONE = 10 * MIN;

  const C = {
    ink: "#17171d", row: "#26262e", line: "#3a3a42", paper: "#fffdf9", cream: "#fff6eb",
    muted: "#c9c2b8", dim: "#8d8780", orange: "#ff8c37", red: "#ec3750", yellow: "#f1c40f", blue: "#338eda",
  };
  const DAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
  const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

  const clamp = (v, a = 0, b = 1) => Math.max(a, Math.min(b, v));
  const lerp = (a, b, k) => a + (b - a) * k;
  const out = (k) => 1 - Math.pow(1 - clamp(k), 3);
  const back = (k) => { k = clamp(k) - 1; return 1 + 2.4 * k * k * k + 1.4 * k * k; };
  // A fixed "random" number for a whole number, so every frame agrees.
  const rnd = (n) => { const x = Math.sin(n * 127.1 + 311.7) * 43758.5453; return x - Math.floor(x); };

  // ---- the timeline -------------------------------------------------------
  const events = [], commits = [], sessions = [];
  data.receipts.forEach((r, ri) => {
    r.held = r.holds.length > 0;
    let k = 0;
    r.events.forEach(([ts, kind, n]) => {
      const e = { ts, kind, n, held: r.held, receipt: ri };
      if (kind === "commit") {
        const [, title, added, removed, files] = r.commits[k++];
        Object.assign(e, { title, added, removed, files, lines: added + removed, index: commits.length });
        commits.push(e);
      }
      const last = sessions[sessions.length - 1];
      if (!last || ts - last.b > 45 * MIN) sessions.push({ a: ts, b: ts, held: r.held, receipt: ri });
      else last.b = ts;
      events.push(e);
    });
  });
  let cursor = LEAD;
  sessions.forEach((s, i) => {
    s.a -= 40; s.b += 40; s.index = i;
    s.t0 = cursor; s.t1 = cursor + (s.b - s.a) / RATE;
    cursor = s.t1 + GAP;
    const d = new Date(s.a * 1000);
    s.day = Math.floor(s.a / DAY);
    s.name = DAYS[d.getUTCDay()]; s.short = s.name.slice(0, 3);
    s.date = d.getUTCDate() + " " + MONTHS[d.getUTCMonth()];
  });
  const last = sessions[sessions.length - 1];
  const length = last.t1 + END;
  const trackEnd = last.t1 + 0.3; // the closing hold isn't on the scrubber

  const at = (ts) => {
    for (const s of sessions) if (ts <= s.b) return s.t0 + (Math.max(ts, s.a) - s.a) / RATE;
    return last.t1;
  };
  const sessionAt = (t) => {
    let s = sessions[0];
    for (const x of sessions) if (t >= x.t0 - GAP * 0.75) s = x;
    return s;
  };
  const real = (t) => { const s = sessionAt(t); return s.a + clamp((t - s.t0) * RATE, 0, s.b - s.a); };
  events.forEach((e) => { e.t = at(e.ts); });

  const spans = { counted: [], held: [], alone: [] };
  data.receipts.forEach((r) => {
    r.credited.forEach(([a, b]) => spans[r.held ? "held" : "counted"].push({ a, b, t0: at(a), t1: at(b) }));
    r.alone.forEach(([a, b]) => spans.alone.push({ a, b, t0: at(a), t1: at(b) }));
  });
  const sum = (list, ts, from = 0) =>
    list.reduce((n, x) => n + Math.max(0, Math.min(ts, x.b) - Math.max(from, x.a)), 0);
  const totals = (t) => {
    const ts = real(t);
    return { counted: sum(spans.counted, ts), held: sum(spans.held, ts), alone: sum(spans.alone, ts) };
  };
  sessions.forEach((s) => {
    for (const k in spans) s[k] = sum(spans[k], s.b, s.a);
    s.commits = commits.filter((c) => c.ts >= s.a && c.ts <= s.b);
    const lapse = data.receipts[s.receipt].timelapse;
    s.lapse = !!lapse && lapse[0] <= s.b && lapse[1] >= s.a;
  });
  const final = totals(length);

  // ---- bricks: one for about every 4 changed lines -------------------------
  const COLS = 16;
  const piles = commits.map((c) => ({ commit: c, bricks: [], mine: 0, ai: 0 }));
  let open = 0;
  events.forEach((e) => {
    if (e.kind === "commit") { open = e.index + 1; return; }
    if (e.kind !== "edit" && e.kind !== "ai") return;
    const pile = piles[open];
    if (!pile) return;
    pile[e.kind === "ai" ? "ai" : "mine"] += e.n;
    const n = clamp(Math.ceil(e.n / 4), 1, 34);
    for (let i = 0; i < n; i++) {
      const id = pile.bricks.length;
      const row = Math.floor(id / COLS);
      const step = [5, 7, 11, 3][row % 4];
      pile.bricks.push({
        ai: e.kind === "ai", t: e.t + i * 0.016, row, col: ((id % COLS) * step + row * 3) % COLS,
        seed: open * 997 + id,
      });
    }
  });
  const totalRoot = commits.reduce((n, c) => n + Math.pow(c.lines, 0.62), 0);
  const SQUASH = 0.42;

  // ---- the chat ------------------------------------------------------------
  const chat = [];
  events.forEach((e, i) => {
    if (e.kind === "prompt") chat.push({ t: e.t, words: e.n, id: i });
    if (e.kind === "prompt") {
      const stop = events.slice(i).find((x) => x.kind === "stop");
      chat.push({ t: e.t + 0.12, ai: true, a: e.ts, b: stop.ts, t1: stop.t, id: i });
    }
  });

  const time = (secs) => {
    const m = Math.round(secs / 60), h = Math.floor(m / 60);
    return h ? h + "h " + String(m % 60).padStart(2, "0") + "m" : m + "m";
  };

  // ---- drawing helpers -----------------------------------------------------
  const FONT = '"Figtree", system-ui, sans-serif';
  function text(x, str, px, py, size, color, weight = 500, align = "left", spacing = 0) {
    x.font = weight + " " + size + "px " + FONT;
    x.textAlign = align; x.textBaseline = "alphabetic"; x.fillStyle = color;
    if ("letterSpacing" in x) x.letterSpacing = spacing * size + "px";
    x.fillText(str, px, py);
    const w = x.measureText(str).width;
    if ("letterSpacing" in x) x.letterSpacing = "0px";
    return w;
  }
  function fit(x, str, width) {
    if (x.measureText(str).width <= width) return str;
    while (str.length > 1 && x.measureText(str + "…").width > width) str = str.slice(0, -1);
    return str.trimEnd() + "…";
  }
  function box(x, a, b, w, h, r, color) {
    x.beginPath(); x.roundRect(a, b, Math.max(0, w), Math.max(0, h), Math.max(0, Math.min(r, w / 2, h / 2)));
    if (color) { x.fillStyle = color; x.fill(); }
  }
  // Time held for review always looks like this: stripes, never a solid colour.
  function stripes(x, a, b, w, h, r, color = C.muted, gap = 7, thick = 2, under = C.row) {
    if (w <= 0 || h <= 0) return;
    x.save();
    box(x, a, b, w, h, r, under); x.clip();
    x.strokeStyle = color; x.lineWidth = thick; x.beginPath();
    for (let i = -h; i < w + h; i += gap) { x.moveTo(a + i, b + h + 1); x.lineTo(a + i + h + 2, b - 1); }
    x.stroke(); x.restore();
  }

  // ---- the stage -----------------------------------------------------------
  function draw(x, W, H, t, opts = {}) {
    const phone = W < 620;
    const u = phone ? 1 : clamp(H / 540, 0.8, 1.35);
    const pad = phone ? 16 : 30 * u;
    const s = sessionAt(t), now = real(t), sums = totals(t);
    const ended = clamp((t - last.t1 - 0.5) / 0.6);
    const leave = clamp(1 - ended * 2), arrive = clamp(ended * 2 - 1); // the chat goes before the slogan comes
    const running = t >= s.t0 && t <= s.t1 && !ended;
    const alone = running && spans.alone.find((z) => z.b - z.a >= LONG_ALONE && t >= z.t0 && t <= z.t1);
    const held = s.held && !ended && t < s.t1 + GAP * 0.3;

    x.fillStyle = C.ink; x.fillRect(0, 0, W, H);

    const tower = phone
      ? { x: pad, w: W - pad * 2, h: H * 0.42 }
      : { x: W * 0.355, w: W * 0.36, h: H * 0.72 };
    const base = H - (phone ? 14 : 26 * u);
    const sky = phone ? 176 : 0; // bricks fall from here, clear of the words on a phone
    if (held) {
      x.save(); x.globalAlpha = 0.16;
      stripes(x, phone ? 0 : tower.x, sky, phone ? W : tower.w, base - sky, 0, C.muted, 26, 9, C.ink);
      x.restore();
    }
    x.fillStyle = C.line; x.fillRect(phone ? 0 : tower.x - 14, base, phone ? W : tower.w + 28, 2);
    x.save(); x.beginPath(); x.rect(0, sky, W, H - sky); x.clip();
    drawTower(x, tower, base, t, phone, u, ended);
    x.restore();
    if (phone) phoneSide(); else laptopSide();
    return;

    function dayLine(px, py, size) {
      const slide = out((t - s.t0 + GAP * 0.75) / 0.35);
      x.save(); x.globalAlpha = slide;
      const w = text(x, s.name, px, py, size, C.paper, 750, "left", -0.02);
      const d = new Date(now * 1000);
      const clock = String(d.getUTCHours()).padStart(2, "0") + ":" + String(d.getUTCMinutes()).padStart(2, "0");
      text(x, s.date + ", " + clock, px + w + size * 0.45, py, size * 0.82, C.muted, 500);
      x.restore();
    }

    function bigClock(px, py, size) {
      const stopped = alone || held;
      x.save(); x.globalAlpha = stopped ? 0.34 : 1;
      text(x, time(sums.counted), px - size * 0.05, py, size, C.paper, 800, "left", -0.055);
      x.restore();
    }

    function stateLine(px, py, size) {
      const r = size * 0.36, cy = py - size * 0.34;
      if (held) {
        stripes(x, px, cy - r, r * 2, r * 2, 2, C.paper, 4, 1.6);
        text(x, "Held for review. Not added.", px + r * 2 + 8, py, size, C.paper, 650);
      } else if (alone) {
        box(x, px, cy - r, r * 2, r * 2, 2, C.blue);
        text(x, phone ? "AI alone. Clock stopped." : "AI working alone. Clock stopped.", px + r * 2 + 8, py, size, "#7dbcf0", 650);
      } else {
        box(x, px, cy - r, r * 2, r * 2, r, C.orange);
        text(x, ended ? "counted, start to finish" : "counted", px + r * 2 + 8, py, size, C.orange, 650);
      }
    }

    function smallClocks(px, py, size, gap) {
      const r = size * 0.36, cy = py - size * 0.34;
      box(x, px, cy - r, r * 2, r * 2, 2, C.blue);
      let w = text(x, "AI alone " + time(sums.alone), px + r * 2 + 6, py, size, C.muted, 550);
      if (sums.held < 30) return;
      px += w + r * 2 + 6 + gap;
      stripes(x, px, cy - r, r * 2, r * 2, 2, C.muted, 4, 1.6);
      text(x, "Held " + time(sums.held), px + r * 2 + 6, py, size, C.muted, 550);
    }

    function laptopSide() {
      const left = tower.x - pad * 2 - 6;
      sampleTag(x, pad, 22 * u, 13 * u);
      dayLine(pad, 84 * u, 21 * u);
      const size = Math.min(92 * u, left / 3.55);
      bigClock(pad, 84 * u + size * 0.98, size);
      const y = 84 * u + size * 0.98;
      stateLine(pad, y + 30 * u, 16 * u);
      smallClocks(pad, y + 56 * u, 14.5 * u, 16 * u);
      const top = y + 78 * u;
      if (leave) {
        x.save(); x.globalAlpha = leave;
        if (alone) sandwich(x, pad + left * 0.5, top + (base - top) * 0.5, Math.min(left * 0.62, (base - top) * 0.8), alone, t);
        else drawChat(x, pad, top, left, base - top, t, 1 * u);
        x.restore();
      }
      if (arrive) {
        x.save(); x.globalAlpha = arrive;
        const big = Math.min(54 * u, left / 5.6), yy = base - 6 * u + (1 - arrive) * 14;
        text(x, "Show you", pad - 2, yy - big * 0.94, big, C.orange, 800, "left", -0.055);
        text(x, "did it.", pad - 2, yy, big, C.orange, 800, "left", -0.055);
        x.restore();
      }
      const rx = tower.x + tower.w + pad * 1.35, rw = W - rx - pad;
      drawTicket(x, rx, 0, rw, u, t, ended);
      if (s.lapse && !(t > s.t1 + GAP * 0.6 && s !== last)) {
        const h = rw * 0.66, k = back((t - s.t0 + 0.3) / 0.45);
        lapse(x, rx, base + 2 - h + (1 - k) * (h + 60), rw, h, s, t, alone, 12 * u);
      }
    }

    function phoneSide() {
      sampleTag(x, pad, 14, 11.5);
      dayLine(pad, 62, 16);
      const size = Math.min(62, W * 0.16);
      bigClock(pad, 62 + size * 0.95, size);
      const y = 62 + size * 0.95;
      stateLine(pad, y + 23, 13.5);
      smallClocks(pad, y + 43, 12.5, 12);
      const cx = W * 0.62, cw = W - cx - pad;
      if (ended) {
        x.save(); x.globalAlpha = arrive;
        // A narrow phone has no room beside the sample tag, so it goes lower.
        const narrow = W < 340, big = narrow ? W * 0.075 : 27, top = narrow ? 86 : 44;
        text(x, "Show you", W - pad, top, big, C.orange, 800, "right", -0.05);
        text(x, "did it.", W - pad, top + big * 0.96, big, C.orange, 800, "right", -0.05);
        x.restore();
      } else if (alone) sandwich(x, cx + cw * 0.5, 74, cw * (W < 340 ? 0.68 : 0.86), alone, t);
      else drawChat(x, cx, 12, cw, 92, t, 0.62);
      if (s.lapse && !(t > s.t1 + GAP * 0.6 && s !== last)) {
        const k = back((t - s.t0 + 0.3) / 0.45), w = cw;
        lapse(x, W - pad - w + (1 - k) * (w + 40), sky + 6, w, w * 0.64, s, t, alone, 9.5);
      }
    }
  }

  function sampleTag(x, px, py, size) {
    x.font = "700 " + size + "px " + FONT;
    const label = "Sample project, all made up", w = x.measureText(label).width + size * 1.3;
    box(x, px, py, w, size * 1.85, 4, C.yellow);
    text(x, label, px + size * 0.65, py + size * 1.29, size, C.ink, 700);
  }

  // ---- the tower: edits fall as bricks, a commit presses them into one bar ---
  function drawTower(x, box_, base, t, phone, u, ended) {
    const { x: X, w } = box_;
    const cw = w / COLS, bh = phone ? 6 : 8 * u, gap = phone ? 1 : 1.5;
    const floor = phone ? 11 : 14 * u;
    const scale = Math.max(0, box_.h - commits.length * floor) / totalRoot;
    let y = base;
    for (const pile of piles) {
      const c = pile.commit, k = clamp((t - c.t - 0.06) / SQUASH);
      if (pile.bricks.length && t < pile.bricks[0].t && k <= 0) break;
      const barH = floor + Math.pow(c.lines, 0.62) * scale;
      const landed = pile.bricks.filter((b) => t >= b.t + 0.3).length;
      const loose = Math.ceil(landed / COLS) * bh;
      const press = k >= 1 ? 1 : k * k * (3 - 2 * k);
      const h = lerp(loose, barH, press);
      if (k < 1) {
        x.save();
        x.globalAlpha = 1 - press * 0.4;
        for (const b of pile.bricks) {
          const f = (t - b.t) / 0.42;
          if (f <= 0) continue;
          const squeeze = loose > 0 ? h / loose : 1;
          const row = bh * lerp(1, squeeze, press);
          const rest = y - (b.row + 1) * row;
          const from = Math.min(rest - 120, y - box_.h * 0.5 - 150 - rnd(b.seed) * 60);
          const by = f >= 1 ? rest : lerp(from, rest, f * f);
          const bx = X + b.col * cw + (f < 1 ? (rnd(b.seed + 5) - 0.5) * 60 * (1 - f) : 0);
          if (c.held) stripes(x, bx + gap / 2, by + gap / 2, cw - gap, row - gap, 1.5, C.muted, 5, 1.4);
          else box(x, bx + gap / 2, by + gap / 2, cw - gap, row - gap, 1.5, b.ai ? C.blue : C.orange);
        }
        x.restore();
      }
      if (k > 0) {
        const a = clamp(k * 1.6 - 0.4), top = y - h;
        const mine = pile.mine / Math.max(1, pile.mine + pile.ai);
        x.save(); x.globalAlpha = a;
        if (c.held) stripes(x, X, top + gap / 2, w, h - gap, 3, "#77727a", 9, 3);
        else {
          box(x, X, top + gap / 2, w, h - gap, 3, C.blue);
          x.save(); box(x, X, top + gap / 2, w, h - gap, 3); x.clip();
          x.fillStyle = C.orange; x.fillRect(X, top, Math.round(w * mine), h); x.restore();
        }
        const flash = clamp(1 - (t - c.t - 0.3) / 0.5);
        if (flash > 0 && k >= 0.9) { x.globalAlpha = flash * 0.75; box(x, X, top + gap / 2, w, h - gap, 3, C.paper); }
        // The title is typed in as the bar settles.
        const size = phone ? 11 : 13.5 * u, typed = clamp((t - c.t - 0.3) / 0.4);
        if (typed > 0) {
          x.globalAlpha = 1;
          x.font = "700 " + size + "px " + FONT;
          let title = fit(x, c.title, w - 18 - (phone ? 0 : 54 * u));
          title = title.slice(0, Math.ceil(title.length * typed));
          const ty = top + h / 2 + size * 0.35;
          if (c.held) box(x, X + 4, top + h / 2 - size * 0.66, x.measureText(title).width + 10, size * 1.32, 3, C.row);
          text(x, title, X + 9, ty, size, c.held ? C.cream : C.ink, 700);
          if (!phone && typed === 1) {
            if (c.held) {
              x.font = "600 " + size * 0.86 + "px " + FONT;
              const nw = x.measureText("+" + c.added + " −" + c.removed).width + 10;
              box(x, X + w - nw - 4, top + h / 2 - size * 0.66, nw, size * 1.32, 3, C.row);
            }
            text(x, "+" + c.added + " −" + c.removed, X + w - 9, ty, size * 0.86, c.held ? C.muted : C.ink, 600, "right");
          }
        }
        x.restore();
        sparks(x, X, w, top, t - c.t - 0.36, c);
      }
      y -= h;
    }
    // A test run: a yellow line sweeps across the top of the work.
    for (const e of events) {
      if (e.kind !== "test") continue;
      const k = (t - e.t) / 0.45;
      if (k <= 0 || k >= 1) continue;
      x.save(); x.globalAlpha = 1 - k * k;
      const sw = w * out(k);
      x.fillStyle = C.yellow; x.fillRect(X, y - 7, sw, 3);
      text(x, "test run", X + Math.min(sw, w - 48 * (phone ? 0.85 : u)), y - 13, phone ? 11 : 12.5 * u, C.yellow, 700);
      x.restore();
    }
  }

  function sparks(x, X, w, y, k, c) {
    if (k <= 0 || k >= 0.9 || c.held) return;
    for (let i = 0; i < 14; i++) {
      const a = rnd(c.index * 31 + i), b = rnd(c.index * 57 + i * 3);
      const px = X + w * a + (b - 0.5) * 60 * k;
      const py = y - (30 + 95 * b) * out(k) + 40 * k * k;
      x.save(); x.globalAlpha = 1 - k / 0.9;
      const size = 2 + 3 * b;
      x.fillStyle = i % 3 ? C.orange : C.yellow; x.fillRect(px, py, size, size); x.restore();
    }
  }

  // ---- the chat: how long each prompt was, never what it said ---------------
  function wordRows(item, width, z) {
    const rows = [[]];
    let px = 0;
    for (let i = 0; i < item.words; i++) {
      const w = (9 + 25 * rnd(item.id * 13 + i)) * z;
      if (px + w > width && px > 0) { rows.push([]); px = 0; }
      rows[rows.length - 1].push([px, w]);
      px += w + 5 * z;
    }
    return rows;
  }
  function drawChat(x, X, Y, w, h, t, z) {
    const line = 13 * z, padB = 10 * z, small = z < 0.8;
    x.save(); x.beginPath(); x.rect(X - 1, Y, w + 2, h); x.clip();
    let y = Y + h;
    for (let i = chat.length - 1; i >= 0 && y > Y - 40; i--) {
      const m = chat[i];
      if (t < m.t) continue;
      const k = back((t - m.t) / 0.3), grow = out((t - m.t) / 0.22);
      let mh;
      if (m.ai) {
        const done = clamp((t - m.t) / Math.max(0.05, m.t1 - m.t));
        const len = clamp(Math.sqrt((m.b - m.a) / 1600), 0.12, 1) * (w * 0.78);
        mh = 15 * z;
        const top = y - mh * grow;
        box(x, X, top, len * done, mh, 3, C.blue);
        if (!small) text(x, time(Math.max(60, (m.b - m.a) * done)), X + len * done + 8 * z, top + 12 * z, 12.5 * z, "#7dbcf0", 600);
      } else {
        const bw = Math.min(w, Math.max(70 * z, w * 0.86));
        const rows = wordRows(m, bw - padB * 2, z);
        const width = rows.length > 1 ? bw : rows[0].reduce((a, r) => Math.max(a, r[0] + r[1]), 0) + padB * 2;
        mh = rows.length * line + padB * 2 - 5 * z;
        const top = y - mh * grow;
        x.save();
        x.translate(X + w, top + mh); x.scale(k, k); x.translate(-X - w, -top - mh);
        box(x, X + w - width, top, width, mh, 9 * z, C.cream);
        x.fillStyle = "#cbbfae";
        rows.forEach((r, ri) => r.forEach(([a, b]) => {
          x.fillRect(X + w - width + padB + a, top + padB + ri * line, b, 8 * z);
        }));
        x.restore();
      }
      y -= mh * grow + 10 * z * grow;
    }
    const fade = x.createLinearGradient(0, Y, 0, Y + 34 * z);
    fade.addColorStop(0, C.ink); fade.addColorStop(1, "rgba(23,23,29,0)");
    x.fillStyle = fade; x.fillRect(X - 1, Y - 2, w + 2, 34 * z + 2);
    x.restore();
  }

  // ---- the receipt, printed a day at a time ---------------------------------
  function drawTicket(x, X, Y, w, u, t, ended) {
    const size = 14 * u, row = 23 * u, inset = 15 * u, head = 48 * u;
    const doneRows = sessions.reduce((n, s) => n + out((t - s.t1 - 0.02) / 0.3), 0);
    const foot = 42 * u * ended;
    const h = head + doneRows * row + foot + 12 * u;
    x.save();
    x.beginPath(); x.rect(X - 6, Y, w + 12, h + 12); x.clip();
    x.fillStyle = C.cream; x.fillRect(X, Y, w, h);
    // torn edge
    x.beginPath(); x.moveTo(X, Y + h);
    const teeth = Math.round(w / (9 * u));
    for (let i = 0; i <= teeth; i++) x.lineTo(X + (w * i) / teeth, Y + h + (i % 2 ? 5 * u : 0));
    x.lineTo(X + w, Y + h); x.fill();
    text(x, data.project, X + inset, Y + 31 * u, 19 * u, C.ink, 800, "left", -0.03);
    text(x, "hours", X + w - inset, Y + 31 * u, 13 * u, "#6e665c", 600, "right");
    dash(Y + 42 * u);
    let y = Y + head + 14 * u;
    for (const s of sessions) {
      if (t < s.t1) break;
      if (s.held) {
        text(x, s.short + " " + s.date, X + inset, y, size, "#6e665c", 600);
        x.font = "600 " + size + "px " + FONT;
        const label = "held " + time(s.held), lw = x.measureText(label).width + 12 * u;
        stripes(x, X + w - inset - lw, y - size, lw, size * 1.36, 3, "#d9cbb8", 6, 2, "#f1e5d5");
        text(x, label, X + w - inset - 6 * u, y, size, "#4a443d", 600, "right");
      } else {
        text(x, s.short + " " + s.date, X + inset, y, size, C.ink, 600);
        text(x, time(s.counted), X + w - inset, y, size, C.ink, 700, "right");
      }
      y += row;
    }
    if (ended) {
      dash(y - 10 * u);
      text(x, "Counted", X + inset, y + 15 * u, 17 * u, C.ink, 800, "left", -0.02);
      text(x, time(final.counted), X + w - inset, y + 15 * u, 17 * u, C.ink, 800, "right", -0.02);
    }
    x.restore();
    function dash(yy) {
      x.save(); x.strokeStyle = "#cdbfa9"; x.lineWidth = 1.5; x.setLineDash([4, 4]);
      x.beginPath(); x.moveTo(X + inset, yy); x.lineTo(X + w - inset, yy); x.stroke(); x.restore();
    }
  }

  // ---- the AI works alone: someone has a sandwich ----------------------------
  function sandwich(x, cx, cy, w, span, t) {
    const k = clamp((t - span.t0) / (span.t1 - span.t0)), in_ = back((t - span.t0) / 0.3);
    const h = w * 0.52;
    x.save(); x.translate(cx, cy); x.scale(in_, in_); x.translate(-w / 2, -h / 2);
    const layer = (y, hh, r, color) => box(x, 0, y * h, w, hh * h, r * h, color);
    x.fillStyle = "#c9b48f"; x.fillRect(w * 0.29, -h * 0.2, w * 0.016, h * 0.4);
    x.beginPath(); x.arc(w * 0.298, -h * 0.14, w * 0.05, 0, 7); x.fillStyle = "#8aa84a"; x.fill();
    layer(0.06, 0.3, 0.1, "#b9772f"); box(x, w * 0.018, h * 0.09, w * 0.964, h * 0.24, h * 0.08, "#f0cf9a");
    x.fillStyle = "#7fb84e"; x.beginPath(); x.moveTo(-w * 0.03, h * 0.4);
    for (let i = 0; i <= 8; i++) x.quadraticCurveTo(w * (i - 0.5) / 8, h * (i % 2 ? 0.56 : 0.44), w * i / 8 * 1.03, h * 0.42);
    x.lineTo(w * 1.03, h * 0.34); x.lineTo(-w * 0.03, h * 0.34); x.fill();
    layer(0.5, 0.1, 0.04, C.red); layer(0.6, 0.08, 0.02, C.yellow); layer(0.69, 0.27, 0.1, "#b9772f");
    box(x, w * 0.018, h * 0.72, w * 0.964, h * 0.21, h * 0.08, "#f0cf9a");
    // Bites come off the right side as the AI's time goes by.
    x.fillStyle = C.ink;
    const bites = Math.floor(k * 6.99);
    for (let i = 0; i < bites; i++) {
      const col = Math.floor(i / 2);
      for (let j = 0; j < 3; j++) {
        x.beginPath();
        x.arc(w * (1.02 - col * 0.2 - (i % 2) * 0.06), h * ((i % 2 ? 0.68 : 0.22) + (j - 1) * 0.26), w * 0.13, 0, 7);
        x.fill();
      }
    }
    x.restore();
  }

  // ---- the timelapse window: a made-up recording of the game -----------------
  function lapse(x, X, Y, w, h, s, t, alone, size) {
    const bar = size * 1.9, f = Math.floor(t * 9), ts = real(t);
    x.save();
    box(x, X - 2, Y - 2, w + 4, h + 4, 8, C.paper);
    text(x, "timelapse (made up)", X + 7, Y + size * 1.36, Math.min(size, (w - 12) / 10.4), C.ink, 700);
    x.beginPath(); x.roundRect(X + 2, Y + bar, w - 4, h - bar - 2, 5); x.clip();
    const gx = X + 2, gy = Y + bar, gw = w - 4, gh = h - bar - 2;
    const done = commits.filter((c) => c.t + 0.3 <= t).map((c) => c.title);
    const has = (name) => done.some((d) => d.includes(name));
    const fresh = events.filter((e) => e.t <= t && e.t > t - 0.9 && (e.kind === "ai" || e.kind === "edit")).length;
    if (alone || (!has("garden")) || (fresh > 6 && t < last.t1)) editor(); else game();
    x.restore();

    // The code window is blank bars: a real recording belongs to its owner, and
    // this one is drawn.
    function editor() {
      x.fillStyle = "#1f2430"; x.fillRect(gx, gy, gw, gh);
      const lh = gh / 9;
      for (let i = 0; i < 10; i++) {
        const n = i + Math.floor(f / 2);
        const ind = [0, 1, 2, 2, 3, 2, 1, 1, 2, 0][n % 10] * gw * 0.05;
        let px = gx + gw * 0.07 + ind;
        for (let j = 0; j < 1 + Math.floor(rnd(n) * 4); j++) {
          const ww = gw * (0.05 + 0.13 * rnd(n * 7 + j));
          box(x, px, gy + lh * (i + 0.3), ww, lh * 0.36, 2, ["#5a6b8c", "#4d8fc4", "#8b93a5", "#c98a4b"][Math.floor(rnd(n + j * 3) * 4)]);
          px += ww + gw * 0.02;
        }
      }
    }
    function game() {
      const night = has("night") && !(t > last.t1), P = gw / 200;
      x.fillStyle = night ? "#27355c" : "#bfe3ee"; x.fillRect(gx, gy, gw, gh);
      x.fillStyle = night ? "#f4ecd0" : "#ffd35c";
      x.beginPath(); x.arc(gx + gw * 0.92, gy + gh * 0.14, 9 * P, 0, 7); x.fill();
      const gyy = gy + gh * 0.76;
      x.fillStyle = night ? "#3f6b4d" : "#8cc665"; x.fillRect(gx, gyy, gw, gh);
      x.fillStyle = night ? "#335a40" : "#79b455";
      for (let i = 0; i < 16; i++) x.fillRect(gx + ((i * 47) % 200) * P, gyy + (4 + (i * 13) % 26) * P, 5 * P, 1.6 * P);
      if (has("mailboxes")) {
        const mx = gx + gw * 0.8;
        x.fillStyle = "#7a5a40"; x.fillRect(mx, gyy - 16 * P, 3 * P, 17 * P);
        box(x, mx - 7 * P, gyy - 26 * P, 18 * P, 11 * P, 5 * P, C.red);
        x.fillStyle = C.yellow; x.fillRect(mx + 9 * P, gyy - 31 * P, 2 * P, 8 * P);
      }
      const wall = has("climb");
      if (wall) { x.fillStyle = "#b08d74"; x.fillRect(gx + gw * 0.44, gyy - 34 * P, 26 * P, 34 * P); }
      if (has("a snail")) {
        const speed = has("slow down") ? 5 : 17;
        let p = ((f * speed) % 230) - 20, sy = gyy, rot = 0;
        if (wall) {
          // Along the ground, up the wall, over the top and down again.
          const a = 0.44 * 200, q = (f * 6) % 330;
          if (q < a) p = q; else if (q < a + 34) { p = a; sy = gyy - (q - a) * P; rot = -Math.PI / 2; }
          else if (q < a + 60) { p = a + (q - a - 34); sy = gyy - 34 * P; }
          else if (q < a + 94) { p = a + 26; sy = gyy - (34 - (q - a - 60)) * P; rot = Math.PI / 2; }
          else p = a + 26 + (q - a - 94);
        }
        if (has("slime")) { x.fillStyle = "rgba(255,255,255,.55)"; x.fillRect(gx, gyy + 0.5 * P, Math.max(0, p * P), 2.2 * P); }
        if (has("letters")) for (let i = 0; i < 3; i++) if (p < 40 + i * 55) letter(gx + (46 + i * 55) * P, gyy - 7 * P);
        snail(gx + p * P, sy, P * 1.25, rot);
      }
      if (has("beetle")) {
        const bx = gx + gw * 0.62 + Math.sin(f) * P;
        x.fillStyle = "#3b2f4a"; x.beginPath(); x.ellipse(bx, gyy - 4 * P, 8 * P, 5 * P, 0, 0, 7); x.fill();
        x.fillStyle = C.yellow; x.beginPath(); x.arc(bx + 1 * P, gyy - (16 + (f % 3)) * P, 3 * P, 0, 7); x.fill();
      }
      if (has("rain") && t < last.t1) {
        x.strokeStyle = "rgba(255,255,255,.6)"; x.lineWidth = P; x.beginPath();
        for (let i = 0; i < 26; i++) {
          const rx = gx + ((i * 61 + f * 9) % 210) * P, ry = gy + ((i * 37 + f * 23) % 100) * P;
          x.moveTo(rx, ry); x.lineTo(rx - 2 * P, ry + 7 * P);
        }
        x.stroke();
      }
      if (has("title") && t > last.t1 - 0.4) {
        text(x, "SNAIL MAIL", gx + gw / 2, gy + gh * 0.34, 25 * P, night ? C.paper : C.ink, 800, "center", -0.03);
        text(x, "slow, but it gets there", gx + gw / 2, gy + gh * 0.34 + 13 * P, 9.5 * P, night ? C.cream : C.ink, 600, "center");
      }
    }
    function letter(a, b) {
      const P = gw / 200;
      x.fillStyle = C.paper; x.fillRect(a, b, 11 * P, 7 * P);
      x.strokeStyle = C.red; x.lineWidth = 0.9 * P; x.beginPath();
      x.moveTo(a, b); x.lineTo(a + 5.5 * P, b + 4 * P); x.lineTo(a + 11 * P, b); x.stroke();
    }
    function snail(a, b, P, rot) {
      x.save(); x.translate(a, b); x.rotate(rot);
      box(x, -13 * P, -5 * P, 27 * P, 5 * P, 2.5 * P, "#e8c08a");
      box(x, 8 * P, -13 * P, 5.5 * P, 12 * P, 2.7 * P, "#e8c08a");
      x.strokeStyle = "#e8c08a"; x.lineWidth = 1.2 * P; x.beginPath();
      x.moveTo(9.5 * P, -12 * P); x.lineTo(8.5 * P, -18 * P); x.moveTo(12 * P, -12 * P); x.lineTo(13.5 * P, -18 * P); x.stroke();
      x.fillStyle = C.ink; for (const e of [8.5, 13.5]) { x.beginPath(); x.arc(e * P, -18.5 * P, 1.3 * P, 0, 7); x.fill(); }
      x.fillStyle = C.orange; x.beginPath(); x.arc(-1.5 * P, -11 * P, 9 * P, 0, 7); x.fill();
      x.strokeStyle = "#a94a10"; x.lineWidth = 1.6 * P; x.beginPath();
      for (let i = 0; i < 26; i++) { const r = 7.4 * (1 - i / 28), q = i * 0.42; x[i ? "lineTo" : "moveTo"]((-1.5 + r * Math.cos(q)) * P, (-11 + r * Math.sin(q)) * P); }
      x.stroke();
      if (has("tiny hats")) { x.fillStyle = C.ink; x.fillRect(6 * P, -15 * P, 9.5 * P, 1.6 * P); x.fillRect(8 * P, -20 * P, 5.5 * P, 5.5 * P); }
      x.restore();
    }
  }

  // ---- the track: every event, and what the time under it was ----------------
  function drawTrack(x, W, H, t, opts = {}) {
    const phone = W < 620, X = (v) => clamp(v / trackEnd) * W;
    const band = phone ? 9 : 11, bandY = H - (phone ? 27 : 30), mid = bandY - 7, tall = mid - 6;
    x.clearRect(0, 0, W, H);
    x.fillStyle = C.ink; x.fillRect(0, 0, W, H);
    for (const s of sessions) {
      if (s.held) { x.save(); x.globalAlpha = 0.3; stripes(x, X(s.t0), 0, X(s.t1) - X(s.t0), bandY - 4, 0, C.muted, 9, 2.5, C.ink); x.restore(); }
      x.fillStyle = C.line; x.fillRect(X(s.t0), bandY, X(s.t1) - X(s.t0), band);
    }
    for (const z of spans.alone) { x.fillStyle = C.blue; x.fillRect(X(z.t0), bandY, X(z.t1) - X(z.t0), band); }
    for (const z of spans.counted) { x.fillStyle = C.orange; x.fillRect(X(z.t0), bandY, X(z.t1) - X(z.t0), band); }
    for (const z of spans.held) stripes(x, X(z.t0), bandY, X(z.t1) - X(z.t0), band, 0, C.cream, 5, 1.8);
    for (const e of events) {
      const px = X(e.t), bw = phone ? 1.2 : 2;
      if (e.kind === "prompt") { const h = tall * (0.25 + 0.6 * clamp(Math.sqrt(e.n / 80))); x.fillStyle = C.cream; x.fillRect(px - bw, mid - h, bw * 1.8, h); }
      if (e.kind === "edit" || e.kind === "ai") {
        const h = tall * (0.08 + 0.5 * clamp(Math.sqrt(e.n / 120)));
        x.fillStyle = e.kind === "ai" ? C.blue : e.held ? C.muted : C.orange; x.fillRect(px - bw / 2, mid - h, bw, h);
      }
      if (e.kind === "test") { x.fillStyle = C.yellow; x.beginPath(); x.arc(px, mid - tall * 0.66, phone ? 1.7 : 2.6, 0, 7); x.fill(); }
      if (e.kind === "commit") {
        const size = phone ? 3.2 : 5;
        x.fillStyle = e.held ? C.dim : C.paper;
        x.fillRect(px - 0.5, mid - tall + size, 1, tall - size);
        x.save(); x.translate(px, mid - tall + size); x.rotate(Math.PI / 4); x.fillRect(-size * 0.7, -size * 0.7, size * 1.4, size * 1.4); x.restore();
      }
    }
    const px = X(t);
    if (!opts.whole) { x.fillStyle = "rgba(23,23,29,.62)"; x.fillRect(px, 0, W - px, bandY + band); }
    sessions.forEach((s) => {
      const on = opts.whole || t >= s.t0 - 0.2;
      text(x, phone ? s.short : s.short + " " + s.date, X(s.t0), H - 3, phone ? 11 : 12.5, on ? C.cream : C.dim, 600);
    });
    if (!opts.whole) {
      x.fillStyle = C.paper; x.fillRect(px - 1, 0, 2, bandY + band + 1);
      x.beginPath(); x.arc(clamp(px, 7, W - 7), bandY + band / 2, 7, 0, 7); x.fill();
      x.lineWidth = 2.5; x.strokeStyle = C.ink; x.stroke();
    }
  }

  // ---- the picture to share -------------------------------------------------
  function drawShare(x) {
    const W = 1200, H = 630;
    x.fillStyle = C.ink; x.fillRect(0, 0, W, H);
    draw(x, W, 520, length);
    x.save(); x.translate(30, 536); drawTrack(x, W - 60, 82, length, { whole: true }); x.restore();
  }

  // Where to stop for someone who has animations off: each commit, and the
  // middle of each stretch where the clock wasn't running.
  const stops = commits.map((c) => c.t + 0.85)
    .concat(spans.alone.filter((z) => z.b - z.a >= LONG_ALONE).map((z) => (z.t0 + z.t1) / 2))
    .concat(sessions.filter((s) => s.held).map((s) => lerp(s.t0, s.t1, 0.35)))
    .concat([length]).sort((a, b) => a - b);

  return { data, length, trackEnd, sessions, commits, events, spans, final, totals, sessionAt, real, stops, time, draw, drawTrack, drawShare, minutesPerSecond: RATE / MIN };
}

if (typeof module !== "undefined") module.exports = { Replay };
