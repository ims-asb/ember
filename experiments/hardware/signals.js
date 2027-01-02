// SPDX-License-Identifier: AGPL-3.0-only
// What a plugged-in board and a bench camera can say about time. Used by the page, the made-up days and the tests.
// Plain script, so the page opens from a file with no server. Nothing here talks to Ember.
(function (root) {
  const MINUTE = 60;

  /** Joins moments at most `gap` seconds apart into stretches. One moment alone is worth nothing, as in Ember's rule 1. */
  function stretches(times, gap) {
    const out = [];
    for (const t of times) {
      const last = out[out.length - 1];
      if (last && t - last[1] <= gap) last[1] = t;
      else out.push([t, t]);
    }
    return out.filter(([a, b]) => b > a);
  }

  const total = (list) => list.reduce((sum, [a, b]) => sum + b - a, 0);

  /** Seconds in both lists. Each list is in order and doesn't overlap itself. */
  function both(x, y) {
    let sum = 0;
    for (let i = 0, j = 0; i < x.length && j < y.length; ) {
      sum += Math.max(0, Math.min(x[i][1], y[j][1]) - Math.max(x[i][0], y[j][0]));
      if (x[i][1] < y[j][1]) i++;
      else j++;
    }
    return sum;
  }

  // ---- board: events are {t, kind}, kind is plug, unplug or reset (it came back at once, or came back as its bootloader)

  /** The simple idea: a board is plugged in, so someone is working. */
  function pluggedIn(events, end) {
    const out = [];
    let since = null;
    for (const e of events) {
      if (e.kind === "unplug") {
        if (since !== null) out.push([since, e.t]);
        since = null;
      } else if (since === null) since = e.t;
    }
    if (since !== null) out.push([since, end]);
    return out;
  }

  /** The stricter idea: only plugging, unplugging and resetting count, and gaps up to 2 minutes, as in Ember's rule 2. */
  const handsOnBoard = (events) => stretches(events.map((e) => e.t), 2 * MINUTE);

  // ---- camera: a picture is shrunk to 32 x 24 gray cells at once. The picture itself is dropped.

  const W = 32;
  const H = 24;
  const PER_SECOND = 2;
  const CHANGED = 7; // of 255: how much a cell has to change. Camera noise averages out below this
  const CELLS = 3; // how many cells have to change
  const WINDOW = 10 * PER_SECOND; // a repeat has to match for 10 seconds
  const SAME = 1; // of 255: how close two pictures of 16 x 12 cells are when they are the same recording
  const MEMORY = 30 * MINUTE * PER_SECOND; // small pictures kept in memory to spot a repeat

  /** RGBA picture to small gray cells, with the overall brightness taken out so a cloud isn't movement. */
  function shrink(rgba, width, height) {
    const sum = new Float32Array(W * H);
    const count = new Float32Array(W * H);
    for (let y = 0; y < height; y++) {
      const row = Math.floor((y * H) / height) * W;
      for (let x = 0; x < width; x++) {
        const cell = row + Math.floor((x * W) / width);
        const i = (y * width + x) * 4;
        sum[cell] += 0.3 * rgba[i] + 0.59 * rgba[i + 1] + 0.11 * rgba[i + 2];
        count[cell]++;
      }
    }
    let mean = 0;
    for (let c = 0; c < sum.length; c++) mean += (sum[c] /= count[c]) / sum.length;
    for (let c = 0; c < sum.length; c++) sum[c] += 128 - mean;
    return sum;
  }

  /** 2 x 2 cells into one. Less camera noise, for spotting repeats. */
  function coarse(cells) {
    const out = new Float32Array((W * H) / 4);
    for (let c = 0; c < cells.length; c++) out[(Math.floor(c / W / 2) * W) / 2 + Math.floor((c % W) / 2)] += cells[c] / 4;
    return out;
  }

  function apart(a, b) {
    let d = 0;
    for (let c = 0; c < a.length; c++) d += Math.abs(a[c] - b[c]);
    return d / a.length;
  }

  /** Takes small pictures in order, PER_SECOND a second. Says if something moved and if this looks like a repeat. */
  function watcher() {
    const seen = []; // coarse pictures
    const moved = [];
    let before = null;
    let n = 0;
    const times = []; // seconds at which something moved and it wasn't a repeat
    let repeats = 0;
    return {
      next(cells) {
        let changed = 0;
        if (before) for (let c = 0; c < cells.length; c++) if (Math.abs(cells[c] - before[c]) > CHANGED) changed++;
        const moving = changed >= CELLS;
        before = cells;
        seen.push(coarse(cells));
        moved.push(moving);
        if (seen.length > MEMORY) {
          seen.shift();
          moved.shift();
        }
        const repeat = moving && repeated();
        if (repeat) repeats++;
        if (moving && !repeat) times.push(n / PER_SECOND);
        n++;
        return { moving, repeat };
      },
      /** Movements at most a minute apart are one stretch, as Ember does for the keyboard. */
      counted: () => total(stretches(times, MINUTE)),
      movingSeconds: () => times.length / PER_SECOND,
      repeatSeconds: () => repeats / PER_SECOND,
    };

    function repeated() {
      const end = seen.length - 1;
      // A still bench looks like itself. Only 10 seconds with movement in them can be a repeat.
      if (end < 2 * WINDOW || moved.slice(-WINDOW).filter(Boolean).length < WINDOW / 4) return false;
      for (let at = end - WINDOW; at >= WINDOW - 1; at--) {
        if (apart(seen[end], seen[at]) > SAME) continue;
        let k = 1;
        while (k < WINDOW && apart(seen[end - k], seen[at - k]) <= SAME) k++;
        if (k === WINDOW) return true;
      }
      return false;
    }
  }

  const api = { stretches, total, both, pluggedIn, handsOnBoard, shrink, watcher, W, H, PER_SECOND };
  if (typeof module !== "undefined") module.exports = api;
  else root.Signals = api;
})(this);
