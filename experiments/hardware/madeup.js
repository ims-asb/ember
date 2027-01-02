// SPDX-License-Identifier: AGPL-3.0-only
// Everything made up lives here: bench days with the truth known, and drawn camera pictures. No real person, board or
// camera is behind any of it, and the lengths and chances are guesses.
(function (root) {
  const S = typeof module !== "undefined" ? require("./signals.js") : root.Signals;
  const MINUTE = 60;
  const HOUR = 3600;

  function random(seed) {
    return () => {
      seed = (seed + 0x6d2b79f5) | 0;
      let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
      t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }

  // minutes: how long. plugged: the board has to be in (true), out (false) or stays as it was (null).
  // touch: minutes between touches of the plug or reset button. seen: chance each 10 s that hands move in the picture.
  const KINDS = {
    solder: { bench: true, minutes: [8, 25], plugged: false, seen: 0.9 },
    assemble: { bench: true, minutes: [5, 15], plugged: false, seen: 0.95 },
    measure: { bench: true, minutes: [3, 12], plugged: true, touch: [3, 9], seen: 0.8 },
    "flash and try": { bench: true, minutes: [5, 20], plugged: true, touch: [0.7, 4], seen: 0.5 },
    "at the screen": { bench: false, minutes: [3, 15], plugged: null, seen: 0.02 },
    break: { bench: false, minutes: [5, 40], plugged: null, seen: 0 },
  };
  const ORDER = ["solder", "assemble", "measure", "flash and try", "flash and try", "at the screen", "break"];

  /** One made-up day: what really happened, and what the board and the camera would have noticed. */
  function day(seed, { night = true } = {}) {
    const r = random(seed);
    const between = ([a, b]) => a + r() * (b - a);
    const blocks = [];
    const board = [];
    const moves = [];
    let t = 0;
    let plugged = false;
    let last = null;
    for (let n = 8 + Math.floor(r() * 6); n > 0; n--) {
      let name = last;
      while (name === last) name = ORDER[Math.floor(r() * ORDER.length)];
      last = name;
      const kind = KINDS[name];
      const end = t + Math.round(between(kind.minutes) * MINUTE);
      if (kind.plugged !== null && kind.plugged !== plugged) {
        plugged = kind.plugged;
        board.push({ t, kind: plugged ? "plug" : "unplug" });
      }
      if (kind.touch) {
        for (let at = t + between(kind.touch) * MINUTE; at < end; at += between(kind.touch) * MINUTE) {
          board.push({ t: Math.round(at), kind: "reset" });
        }
      }
      // In a quarter of breaks something else moves in the picture: a 3D printer, a fan, a pet.
      const seen = name === "break" && r() < 0.25 ? 0.9 : kind.seen;
      for (let at = t; at < end; at += 10) if (r() < seen) moves.push(at);
      blocks.push({ name, bench: kind.bench, from: t, to: end });
      t = end;
    }
    const worked = t;
    if (night) {
      t += 9 * HOUR; // whatever was plugged in stays plugged in
      blocks.push({ name: "asleep", bench: false, from: worked, to: t });
    }
    return {
      blocks,
      board,
      end: t,
      truth: joined(blocks),
      plugged: S.pluggedIn(board, t),
      hands: S.handsOnBoard(board),
      camera: S.stretches(moves, MINUTE),
    };
  }

  function joined(blocks) {
    const out = [];
    for (const b of blocks.filter((b) => b.bench)) {
      const last = out[out.length - 1];
      if (last && last[1] === b.from) last[1] = b.to;
      else out.push([b.from, b.to]);
    }
    return out;
  }

  /** How a count compares with the truth: seconds it got right, missed, and gave for nothing. */
  function compare(counted, truth) {
    const right = S.both(counted, truth);
    return { counted: S.total(counted), right, missed: S.total(truth) - right, wrong: S.total(counted) - right };
  }

  /** 8 hours with nobody in the room. */
  const ALONE = 8 * HOUR;
  function leftPluggedIn() {
    return [{ t: 0, kind: "plug" }];
  }
  /** A cheap board whose own firmware drops off USB and comes back, at uneven times. Its events say what a person's do. */
  function boardThatReconnects(seed) {
    const r = random(seed);
    const out = [{ t: 0, kind: "plug" }];
    for (let t = 30; t < ALONE; t += 30 + r() * 85) out.push({ t: Math.round(t), kind: "reset" });
    return out;
  }

  // ---- drawn camera pictures, looking down at a bench

  const WIDTH = 160;
  const HEIGHT = 120;

  /** A smooth wander that doesn't come back to the same path: value noise, two speeds. */
  function wander(seed, t) {
    const at = (i) => random(seed * 7919 + i * 104729)() * 2 - 1;
    const one = (x) => {
      const i = Math.floor(x);
      const f = x - i;
      const s = f * f * (3 - 2 * f);
      return at(i) * (1 - s) + at(i + 1) * s;
    };
    return 0.7 * one(t / 2.3) + 0.3 * one(t / 0.6 + 5000);
  }

  function hands(t, seed) {
    return {
      left: [52 + 9 * wander(seed + 1, t), 78 + 6 * wander(seed + 2, t)],
      right: [106 + 12 * wander(seed + 3, t), 74 + 8 * wander(seed + 4, t)],
    };
  }

  // What each picture shows. `person` is the truth.
  const SCENES = {
    working: { label: "Hands soldering", person: true, pose: (t) => hands(t, 11) },
    empty: { label: "Empty bench", person: false, pose: () => null },
    lamp: { label: "Empty bench, light changing", person: false, pose: () => null, light: (t) => 25 * Math.sin(t / 4) },
    printer: { label: "Empty bench, 3D printer running", person: false, pose: () => null, printer: true },
    photo: { label: "A photo of hands, swaying", person: false, pose: (t) => hands(3, 11), sway: (t) => 5 * Math.sin(t * 1.7) + 2 * wander(8, t) },
    loop: { label: "20 second video, looped", person: false, pose: (t) => hands(t % 20, 11) },
    reworked: {
      label: "The same loop, shifted and slowed each time", person: false,
      pose: (t) => hands((t * (1 + 0.15 * wander(21, t / 20))) % 20, 11),
      sway: (t) => 7 * wander(22, t / 9), light: (t) => 10 * wander(23, t / 5),
    },
    recording: { label: "Yesterday's long video, played again", person: false, pose: (t) => hands(t, 77) },
  };

  /** Draws a scene at `t` seconds as RGBA. Every picture has its own camera noise, also the played videos. */
  function draw(name, t, out = new Uint8ClampedArray(WIDTH * HEIGHT * 4)) {
    const scene = SCENES[name];
    const pose = scene.pose(t);
    const dx = scene.sway ? scene.sway(t) : 0;
    const light = scene.light ? scene.light(t) : 0;
    const noise = random(Math.round(t * 1000) + 1);
    const head = scene.printer ? 136 + 16 * wander(31, t * 2) : 0;
    for (let y = 0; y < HEIGHT; y++) {
      for (let x0 = 0; x0 < WIDTH; x0++) {
        const x = x0 - dx;
        let c = [196, 176, 150]; // bench
        if (x > 62 && x < 100 && y > 48 && y < 72) c = (x + y) % 9 < 2 ? [190, 170, 90] : [36, 92, 62]; // board
        if (pose) {
          for (const [hx, hy] of [pose.left, pose.right]) {
            const side = hx < 80 ? -1 : 1;
            const along = y - hy;
            const middle = hx + side * along * 0.45;
            const arm = along > 0 && Math.abs(x - middle) < 9 + along * 0.06;
            if (arm || (x - hx) ** 2 / 120 + (y - hy) ** 2 / 160 < 1) c = [214, 156, 124];
          }
          const [ix, iy] = pose.right; // the iron, from the right hand to the board
          const along = (ix - x) / 24;
          if (along > 0 && along < 1 && Math.abs(y - (iy - along * 14)) < 1.6) c = [70, 70, 78];
        }
        if (scene.printer && x > 112 && y < 40) {
          c = Math.abs(x - head) < 6 && y > 8 && y < 26 ? [60, 62, 70] : [224, 226, 230];
        }
        const i = (y * WIDTH + x0) * 4;
        const grain = (noise() + noise() - 1) * 14 + light;
        out[i] = c[0] + grain;
        out[i + 1] = c[1] + grain;
        out[i + 2] = c[2] + grain;
        out[i + 3] = 255;
      }
    }
    return out;
  }

  /** Runs `seconds` of a scene through the camera idea. */
  function film(name, seconds) {
    const w = S.watcher();
    for (let n = 0; n < seconds * S.PER_SECOND; n++) w.next(S.shrink(draw(name, n / S.PER_SECOND), WIDTH, HEIGHT));
    return { counted: w.counted(), repeat: w.repeatSeconds() };
  }

  const api = { day, compare, leftPluggedIn, boardThatReconnects, ALONE, SCENES, draw, film, random, WIDTH, HEIGHT };
  if (typeof module !== "undefined") module.exports = api;
  else root.MadeUp = api;
})(this);
