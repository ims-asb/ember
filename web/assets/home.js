// The playable hour on the home page. Counting is done by credit.js, a
// line-by-line port of Ember's own rules (crates/ember-core/src/credit.rs).
// Nothing here is saved or sent anywhere.
{
  const C = window.EmberCredit;
  const root = document.getElementById('strip');
  if (C && root) {
    const HOUR = 3600, START = 9 * 60; // 9:00, in minutes
    const $ = (s, r = root) => r.querySelector(s);
    const track = $('.strip-track'), lane = $('.strip-lane'), why = $('#s-why');
    const out = { counted: $('#s-counted'), inferred: $('#s-inferred'), agent: $('#s-agent') };
    const ticket = document.getElementById('t-rows'), ticketTotal = document.getElementById('t-total');

    const KIND = {
      prompt: { name: 'Prompt', mark: 'P', text: 'add a pause menu with resume and quit buttons' },
      short: { name: 'Prompt "continue"', mark: '…', text: 'continue' },
      stop: { name: 'AI finishes', mark: 'A' },
      edit: { name: 'Your edit', mark: 'E' },
      test: { name: 'Test run', mark: 'T' },
      commit: { name: 'Commit', mark: 'C' },
    };
    let id = 0;
    const E = (t, kind, text) => ({ id: ++id, t, kind, text: text || KIND[kind].text || '' });
    const PRESETS = {
      normal: () => [E(120, 'prompt', 'add a score counter to the top of the game screen'), E(330, 'stop'), E(420, 'test'), E(510, 'edit'),
        E(600, 'prompt', 'make the score flash yellow when it goes up by ten'), E(840, 'stop'), E(930, 'test'), E(1020, 'commit'),
        E(1980, 'prompt', 'add a pause menu with resume and quit buttons'), E(2280, 'stop'), E(2400, 'edit'), E(2490, 'test'), E(2580, 'commit')],
      alone: () => [E(120, 'prompt', 'build the level select screen with three locked levels'), E(1500, 'stop'),
        E(1620, 'prompt', 'unlock level two when the player beats level one with three coins'), E(3000, 'stop')],
      spam: () => [E(120, 'prompt', 'make a snake game'), E(180, 'stop'), E(210, 'prompt', 'make the snake green and the apples red'), E(270, 'stop'),
        E(300, 'prompt', 'make the snake faster every time it eats'), E(360, 'stop'), E(390, 'prompt', 'add a high score that is saved between games'), E(450, 'stop'),
        E(480, 'prompt', 'show the high score in the top corner of the screen'), E(540, 'stop'), E(570, 'short')],
      empty: () => [],
    };
    let events = PRESETS.normal();
    let dragging = false;

    const clock = (s) => { const m = START + Math.floor(s / 60); return `${Math.floor(m / 60)}:${String(m % 60).padStart(2, '0')}`; };
    const dur = (s) => { s = Math.round(s); const m = Math.floor(s / 60), r = s % 60; return m ? (r ? `${m} min ${r} s` : `${m} min`) : `${r} s`; };
    const mins = (s) => { const m = Math.round(s / 60); return m >= 60 ? `${Math.floor(m / 60)} h ${m % 60} min` : `${m} min`; };
    const pct = (s) => `${(s / HOUR) * 100}%`;

    function core() {
      return events.map((e) => {
        const base = { ts: e.t, project: 'demo', _id: e.id };
        if (e.kind === 'prompt' || e.kind === 'short') { const st = C.promptStats(e.text); return { ...base, kind: 'prompt', chars: st.chars, words: st.words, generic: st.generic }; }
        if (e.kind === 'stop') return { ...base, kind: 'stop' };
        if (e.kind === 'edit') return { ...base, kind: 'edit', diff: { added: 6, removed: 1, bytes: 240, files: 1, secs: 0 } };
        if (e.kind === 'test') return { ...base, kind: 'test', diff: { added: 0, removed: 0, bytes: 0, files: 0, secs: 20 } };
        return { ...base, kind: 'commit', diff: { added: 14, removed: 2, bytes: 600, files: 2, secs: 0 } };
      });
    }

    const WHY = {
      first: () => 'it is the first thing in the hour, so there is nothing before it to measure from',
      working: (w) => `it came ${dur(w.gap)} after your last action, inside 2 minutes, so the whole gap counts`,
      reading: (w) => `it came ${dur(w.gap)} after the AI finished, inside 5 minutes, so that counts as reading its work (inferred)`,
      readcap: (w) => `it came ${dur(w.uncapped)} after the AI finished, but a prompt can only claim 1 minute plus 3 seconds a word`,
      break: (w) => `${dur(w.gap)} had passed, which is a break, so it counts from here`,
      generic: () => 'a short, general prompt like "continue" can claim 1 minute at most',
      busy: () => 'it was sent while the AI was still busy, so it counts the time it takes to type, 1 minute at most',
      typingspent: () => 'it was sent while the AI was still busy, but typing time is used up for now, so 15 seconds at most (an edit, test or commit fills it up again)',
      streak: () => 'it is the 4th prompt in a row with no edit, test or commit between, so 15 seconds at most',
      commitsoon: () => 'another commit came less than 5 minutes before, so only one counts',
      empty: () => 'it changed nothing',
      blind: () => 'it is one of many edits in a row with no size',
    };

    function explain(e, res) {
      if (!e) return '';
      const w = res.whys.find((x) => x._id === e.id);
      if (e.kind === 'stop') return `${KIND.stop.name} at ${clock(e.t)}. Time the AI works alone is never counted; reading what it did, just after, can be.`;
      if (!w) return '';
      const earned = w.earned ? `earned ${dur(w.earned)}` : 'earned nothing';
      return `${KIND[e.kind].name} at ${clock(e.t)} ${earned}: ${(WHY[w.reason] || (() => ''))(w)}.`;
    }

    function result() {
      const c = core();
      const res = C.credit(c);
      // Tie each why back to its event (credit() keeps the order of sorted actions).
      const acts = c.filter((x) => x.kind !== 'stop' && x.kind !== 'tool').sort((a, b) => a.ts - b.ts);
      res.whys.forEach((w, i) => { w._id = acts[i] && acts[i]._id; });
      return res;
    }

    function draw(focusId, msg) {
      events.sort((a, b) => a.t - b.t || a.id - b.id);
      const res = result();
      const t = res.totals.demo || { credited: 0, inferred: 0, agentAlone: 0 };
      out.counted.textContent = mins(t.credited);
      out.inferred.textContent = mins(t.inferred);
      out.agent.textContent = mins(t.agentAlone);

      lane.innerHTML = '';
      for (const s of res.spans) {
        const a = Math.max(0, s.start), b = Math.min(HOUR, s.end);
        if (b <= a) continue;
        lane.insertAdjacentHTML('beforeend', `<i class="sp sp-${s.kind}" style="left:${pct(a)};width:${pct(b - a)}"></i>`);
      }

      const kept = new Map([...track.children].map((n) => [+n.dataset.id, n]));
      for (const e of events) {
        let n = kept.get(e.id);
        kept.delete(e.id);
        if (!n) { n = document.createElement('button'); n.type = 'button'; n.dataset.id = e.id; track.append(n); }
        const w = res.whys.find((x) => x._id === e.id);
        n.className = `mk mk-${e.kind}`;
        n.textContent = KIND[e.kind].mark;
        n.style.left = pct(e.t);
        const earned = e.kind === 'stop' ? '' : w && w.earned ? `, earned ${dur(w.earned)}` : ', earned nothing';
        n.setAttribute('aria-label', `${KIND[e.kind].name} at ${clock(e.t)}${earned}`);
      }
      for (const n of kept.values()) n.remove();
      // Markers closer than their own width go on a lower row, so none hides another.
      const w = track.clientWidth || 1, rows = [];
      for (const e of [...events].sort((a, b) => a.t - b.t)) {
        const n = track.querySelector(`[data-id="${e.id}"]`);
        const size = (n.offsetWidth || 44) + 4;
        const x = (pct(e.t).replace('%', '') / 100) * w;
        let r = rows.findIndex((last) => x - last >= size);
        if (r < 0) { r = rows.length; rows.push(x); } else rows[r] = x;
        n.style.setProperty('--r', r);
      }
      track.style.setProperty('--rows', Math.max(1, rows.length));
      // Keep tab order the same as time order.
      if (!dragging) for (const e of events) track.append(track.querySelector(`[data-id="${e.id}"]`));

      drawTicket(res.spans);
      if (msg !== undefined) why.textContent = msg;
      else if (focusId) why.textContent = explain(events.find((e) => e.id === focusId), res);
      if (focusId) track.querySelector(`[data-id="${focusId}"]`)?.focus();
      return res;
    }

    function drawTicket(spans) {
      if (!ticket) return;
      // Join you and inferred time into blocks, the way a receipt shows work.
      const mine = spans.filter((s) => s.kind !== 'agent').map((s) => [Math.max(0, s.start), Math.min(HOUR, s.end)]).filter(([a, b]) => b > a).sort((x, y) => x[0] - y[0]);
      const blocks = [];
      for (const [a, b] of mine) {
        const last = blocks[blocks.length - 1];
        if (last && a <= last[1] + 1) last[1] = Math.max(last[1], b); else blocks.push([a, b]);
      }
      let total = 0;
      ticket.innerHTML = blocks.length ? '' : '<p class="t-empty">Nothing counted yet. Add something to the hour.</p>';
      for (const [a, b] of blocks) {
        total += b - a;
        ticket.insertAdjacentHTML('beforeend', `<div class="t-r"><span>${clock(a)}</span><b><i style="width:${Math.max(4, ((b - a) / HOUR) * 100)}%"></i></b><span>${mins(b - a)}</span></div>`);
      }
      ticketTotal.textContent = mins(total);
    }

    function freeSpot() {
      if (!events.length) return 300;
      const last = events[events.length - 1].t;
      if (last + 120 <= HOUR - 60) return last + 120;
      // No room at the end: the middle of the widest gap.
      let best = [0, 0], prev = 0;
      for (const e of [...events, { t: HOUR }]) { if (e.t - prev > best[1] - best[0]) best = [prev, e.t]; prev = e.t; }
      return Math.round((best[0] + best[1]) / 2);
    }

    for (const b of root.querySelectorAll('[data-add]')) {
      b.addEventListener('click', () => {
        if (events.length >= 40) { why.textContent = 'That is plenty for one hour. Remove something first.'; return; }
        const e = E(freeSpot(), b.dataset.add);
        events.push(e);
        draw(e.id);
      });
    }
    for (const b of root.querySelectorAll('[data-preset]')) {
      b.addEventListener('click', () => {
        id = 0; events = PRESETS[b.dataset.preset]();
        track.innerHTML = '';
        draw(null, `Started from "${b.textContent}".`);
      });
    }

    track.addEventListener('keydown', (ev) => {
      const n = ev.target.closest('.mk'); if (!n) return;
      const e = events.find((x) => x.id === +n.dataset.id); if (!e) return;
      const step = ev.shiftKey ? 300 : 30;
      if (ev.key === 'ArrowLeft' || ev.key === 'ArrowRight') {
        ev.preventDefault();
        e.t = Math.min(HOUR, Math.max(0, e.t + (ev.key === 'ArrowRight' ? step : -step)));
        draw(e.id);
      } else if (ev.key === 'Delete' || ev.key === 'Backspace') {
        ev.preventDefault();
        const i = events.indexOf(e);
        events.splice(i, 1);
        const next = events[Math.min(i, events.length - 1)];
        draw(next ? next.id : null, `Removed the ${KIND[e.kind].name.toLowerCase()} at ${clock(e.t)}.`);
        if (!next) root.querySelector('[data-add]').focus();
      }
    });
    track.addEventListener('click', (ev) => {
      const n = ev.target.closest('.mk'); if (!n || n.dataset.dragged) { if (n) delete n.dataset.dragged; return; }
      const e = events.find((x) => x.id === +n.dataset.id);
      why.textContent = explain(e, result());
    });

    // Drag with a mouse, pen or finger.
    track.addEventListener('pointerdown', (ev) => {
      const n = ev.target.closest('.mk'); if (!n || ev.button > 0) return;
      const e = events.find((x) => x.id === +n.dataset.id);
      const box = track.getBoundingClientRect();
      const x0 = ev.clientX, t0 = e.t;
      let moved = false;
      n.setPointerCapture(ev.pointerId);
      dragging = true;
      const move = (m) => {
        const dt = ((m.clientX - x0) / box.width) * HOUR;
        if (!moved && Math.abs(m.clientX - x0) < 4) return;
        moved = true;
        e.t = Math.round(Math.min(HOUR, Math.max(0, t0 + dt)) / 15) * 15;
        draw();
      };
      const up = () => {
        dragging = false;
        n.removeEventListener('pointermove', move);
        n.removeEventListener('pointerup', up);
        n.removeEventListener('pointercancel', up);
        if (moved) { n.dataset.dragged = '1'; draw(e.id); }
      };
      n.addEventListener('pointermove', move);
      n.addEventListener('pointerup', up);
      n.addEventListener('pointercancel', up);
    });

    draw(null, 'This is a made-up hour of building a game. Change it and the totals follow.');
  }
}
