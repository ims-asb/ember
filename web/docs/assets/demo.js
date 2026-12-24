// The timeline demo on time.html. All counting is done by credit.js, a
// line-by-line port of Ember's own rules (crates/ember-core/src/credit.rs).
{
  const C = window.EmberCredit;
  const root = document.getElementById('demo');
  if (C && root) {
    const $ = (s) => root.querySelector(s);
    const track = $('.track'), axis = $('.axis'), editBox = $('#ed'), whyBody = $('#whys tbody'), live = $('#demo-live');
    const NAMES = { prompt: 'Prompt', stop: 'AI finishes', edit: 'Hand edit', test: 'Test run', commit: 'Commit' };
    let id = 0;
    const ev = (t, kind, extra = {}) => ({ id: ++id, t, kind, text: '', lines: 5, secs: 20, ...extra });
    const P = (t, text) => ev(t, 'prompt', { text });
    const S = (t) => ev(t, 'stop');
    const PRESETS = {
      session: { label: 'A normal session', events: [P(0, 'add a score counter to the top of the game screen'), S(240), ev(330, 'test'), ev(400, 'edit', { lines: 6 }), P(430, 'make the score flash yellow when it goes up by 10'), S(600), ev(690, 'test'), ev(760, 'commit', { lines: 14 })], breaks: [] },
      ex1: { label: 'AI runs 20 min', events: [P(0, 'build the level select screen with three locked levels'), S(1200), P(1320, 'unlock level two when the player beats level one with three coins')], breaks: [] },
      ex2: { label: 'Back after 30 min', events: [P(0, 'build the level select screen with three locked levels'), S(60)], breaks: [{ t: 61, len: 1800 }], tail: [P(61, 'add a back button to the level select screen')] },
      ex3: { label: 'Edits while AI works', events: [P(0, 'fix the jump so the player cannot double jump'), ev(60, 'edit', { lines: 5 }), ev(120, 'edit', { lines: 7 }), S(600)], breaks: [] },
      ex5: { label: '"continue"', events: [P(0, 'add sound effects to the jump and the coin pickup'), S(60), P(300, 'continue')], breaks: [] },
      ex6: { label: '10-word prompt', events: [P(0, 'add sound effects to the jump and the coin pickup'), S(60), P(300, 'the coin sound is too loud, make it much quieter')], breaks: [] },
      ex7: { label: 'Edit after AI', events: [P(0, 'add sound effects to the jump and the coin pickup'), S(60), ev(300, 'edit', { lines: 4 })], breaks: [] },
      streak: { label: 'Prompts only', events: [P(0, 'make a snake game'), S(60), P(90, 'make the snake green and the apples red'), S(150), P(180, 'make the snake faster every time it eats'), S(240), P(270, 'add a high score that is saved between games'), S(330), P(360, 'show the high score in the top corner of the screen')], breaks: [] },
    };
    let events = [], breaks = [], sel = null;

    function load(key) {
      const p = PRESETS[key];
      id = 0;
      events = p.events.map((e) => ({ ...e, id: ++id }));
      breaks = p.breaks.map((b) => ({ ...b }));
      if (p.tail) for (const e of p.tail) events.push({ ...e, id: ++id });
      sel = null;
      draw(`Loaded “${p.label}”.`);
    }

    // Breaks push everything after them later.
    const real = (e) => e.t + breaks.filter((b) => b.t <= e.t).reduce((a, b) => a + b.len, 0);
    const breakAt = (b) => b.t + breaks.filter((o) => o !== b && o.t < b.t).reduce((a, o) => a + o.len, 0);

    const fmt = (s) => { s = Math.round(s); const m = Math.floor(s / 60), r = s % 60; return m ? (r ? `${m} min ${r} s` : `${m} min`) : `${r} s`; };
    const clock = (s) => `${Math.floor(s / 60)}:${String(Math.round(s % 60)).padStart(2, '0')}`;

    function toCore() {
      return events.map((e) => {
        const ts = real(e);
        if (e.kind === 'prompt') { const st = C.promptStats(e.text); return { ts, project: 'demo', kind: 'prompt', chars: st.chars, words: st.words, generic: st.generic, _id: e.id }; }
        if (e.kind === 'stop') return { ts, project: 'demo', kind: 'stop', _id: e.id };
        if (e.kind === 'edit') return { ts, project: 'demo', kind: 'edit', diff: { added: +e.lines, removed: 0, bytes: 40 * e.lines, files: 1, secs: 0 }, _id: e.id };
        if (e.kind === 'test') return { ts, project: 'demo', kind: 'test', diff: +e.secs > 0 ? { added: 0, removed: 0, bytes: 0, files: 0, secs: +e.secs } : null, _id: e.id };
        return { ts, project: 'demo', kind: 'commit', diff: { added: +e.lines, removed: 0, bytes: 40 * e.lines, files: 1, secs: 0 }, _id: e.id };
      });
    }

    const WHY = {
      first: () => 'Your first action. There is nothing before it to measure from.',
      working: (w) => `${fmt(w.gap)} after your last action, inside 2 minutes, so the whole gap counts.`,
      reading: (w) => `${fmt(w.gap)} after the AI finished, inside 5 minutes. Counted as reading what it did (inferred).`,
      readcap: (w, e) => `${fmt(w.uncapped)} after the AI finished, but a prompt can only claim 60 s + 3 s per word. This one has ${e.words} words.`,
      break: (w, e, stopped) => stopped ? `${fmt(w.gap)} after the AI finished. That's over 5 minutes, so it's a break.` : `${fmt(w.gap)} since your last action. That's over 2 minutes, so it's a break.`,
      generic: () => 'A short, general prompt like "continue". It can claim 1 minute at most.',
      busy: (w) => `Sent while the AI was still busy, so it counts the time it takes to type: about ${fmt(w.earned)} for this one, 1 minute at most.`,
      typingspent: () => 'Sent while the AI was still busy, but the 10 minutes of typing time are used up. An edit, test or commit fills them up again, once an hour at most.',
      streak: () => 'The 4th prompt in a row with no edit, test or commit in between. 15 seconds at most.',
      empty: () => 'This edit changed 0 lines, so it is ignored.',
      blind: () => 'One of many edits in a row with no size. 15 seconds at most.',
      commitsoon: () => 'Another commit came less than 5 minutes ago. Only one counts.',
    };

    function draw(msg, keepEditor) {
      const core = toCore();
      const res = C.credit(core);
      const tot = res.totals.demo || { credited: 0, inferred: 0, agentAlone: 0 };
      const end = Math.max(600, ...core.map((e) => e.ts), ...breaks.map((b) => breakAt(b) + b.len)) + 90;
      const x = (s) => `${(s / end) * 100}%`;
      // Axis
      const step = end > 3600 ? 600 : end > 1500 ? 300 : 120;
      axis.innerHTML = '';
      for (let s = 0; s <= end; s += step) axis.insertAdjacentHTML('beforeend', `<span style="left:${x(s)}">${Math.round(s / 60)} min</span>`);
      // Track
      track.querySelectorAll('.chip,.span,.brk').forEach((n) => n.remove());
      for (const b of breaks) {
        const el = document.createElement('div');
        el.className = 'brk'; el.tabIndex = 0; el.setAttribute('role', 'slider');
        el.setAttribute('aria-label', `Break of ${fmt(b.len)}. Arrow keys move it, plus and minus change its length, Delete removes it.`);
        el.setAttribute('aria-valuetext', `starts at ${clock(breakAt(b))}`);
        el.style.left = x(breakAt(b)); el.style.width = x(b.len);
        el.textContent = 'break ' + fmt(b.len);
        el._b = b;
        track.append(el);
      }
      for (const sp of res.spans) {
        const el = document.createElement('div');
        el.className = 'span ' + sp.kind;
        el.style.left = x(sp.start); el.style.width = x(sp.end - sp.start);
        el.title = (sp.kind === 'agent' ? 'AI alone ' : sp.kind === 'inferred' ? 'Inferred ' : 'You ') + fmt(sp.end - sp.start);
        track.append(el);
      }
      const sorted = [...events].sort((a, b) => real(a) - real(b));
      let lastX = -1e9, lo = false;
      for (const e of sorted) {
        const el = document.createElement('button');
        el.type = 'button'; el.className = 'chip'; el.dataset.k = e.kind;
        const px = (real(e) / end) * track.clientWidth;
        lo = px - lastX < 52 ? !lo : false; lastX = px;
        if (lo) el.classList.add('lo');
        if (sel === e.id) el.classList.add('sel');
        el.style.left = x(real(e));
        const w = res.whys.find((w) => w.ts === real(e) && w.action === e.kind && !w._used);
        if (w) w._used = true;
        // The name is the visible time with hidden words around it, so what a
        // screen reader says starts from what sighted people see.
        el.innerHTML = `<span aria-hidden="true">${{ prompt: 'P', stop: 'AI', edit: 'E', test: 'T', commit: 'C' }[e.kind]}</span><span class="site-hide">${NAMES[e.kind]} at </span><small>${clock(real(e))}</small><span class="site-hide">${w ? ', earns ' + fmt(w.earned) : ''}. Arrow keys move it, Delete removes it.</span>`;
        el._e = e;
        track.append(el);
      }
      // Totals
      $('#t-you').textContent = fmt(tot.credited);
      $('#t-inf').textContent = fmt(tot.inferred);
      $('#t-ai').textContent = fmt(tot.agentAlone);
      // Table
      res.whys.forEach((w) => delete w._used);
      const byTs = core;
      whyBody.innerHTML = res.whys.map((w) => {
        const e = byTs.find((c) => c.ts === w.ts && c.kind === w.action);
        const stopped = w.reason === 'break' && w.gap > 0 && byTs.some((c) => c.kind === 'stop' && c.ts <= w.ts && c.ts >= w.ts - w.gap);
        return `<tr><td>${clock(w.ts)}</td><td>${NAMES[w.action]}</td><td>${fmt(w.earned)}</td><td>${(WHY[w.reason] || (() => w.reason))(w, e || {}, stopped)}</td></tr>`;
      }).join('') || '<tr><td colspan="4">Add a prompt or an edit to start.</td></tr>';
      for (const r of whyBody.rows) [...r.cells].forEach((c, i) => (c.dataset.l = ['Time', 'Action', 'Earns', 'Why'][i]));
      if (!keepEditor) editor();
      live.textContent = (msg ? msg + ' ' : '') + `Counted: ${fmt(tot.credited)}. AI alone: ${fmt(tot.agentAlone)}.`;
    }

    function editor() {
      const e = events.find((e) => e.id === sel);
      if (!e) { editBox.hidden = true; return; }
      editBox.hidden = false;
      let field = '';
      if (e.kind === 'prompt') {
        const st = C.promptStats(e.text);
        field = `<label>Prompt text<input type="text" id="f-text" value="${e.text.replace(/"/g, '&quot;')}"></label><span id="f-note">${st.words} words${st.generic ? ', counts as generic' : ''}</span>`;
      } else if (e.kind === 'edit' || e.kind === 'commit') {
        field = `<label>Lines changed<input type="number" min="0" max="999" id="f-lines" value="${e.lines}"></label>`;
      } else if (e.kind === 'test') {
        field = `<label>Run took (seconds)<input type="number" min="0" max="3600" id="f-secs" value="${e.secs}"></label>`;
      }
      editBox.innerHTML = `<b>${NAMES[e.kind]} at ${clock(real(e))}</b>${field}<button type="button" class="quiet" id="f-del">Remove</button>`;
      const t = editBox.querySelector('#f-text');
      if (t) t.addEventListener('input', () => { e.text = t.value; const st = C.promptStats(e.text); redrawKeep(() => { editBox.querySelector('#f-note').textContent = `${st.words} words${st.generic ? ', counts as generic' : ''}`; }); });
      const l = editBox.querySelector('#f-lines');
      if (l) l.addEventListener('input', () => { e.lines = Math.max(0, +l.value || 0); redrawKeep(); });
      const s = editBox.querySelector('#f-secs');
      if (s) s.addEventListener('input', () => { e.secs = Math.max(0, +s.value || 0); redrawKeep(); });
      editBox.querySelector('#f-del').addEventListener('click', () => removeSel());
    }
    // Redraw without rebuilding the editor, so typing keeps focus.
    function redrawKeep(after) { draw('', true); if (after) after(); }

    function removeSel() {
      events = events.filter((e) => e.id !== sel);
      sel = null; draw('Removed.');
      track.focus();
    }
    function add(kind) {
      const lastT = events.length ? Math.max(...events.map((e) => e.t)) : -60;
      const base = events.find((e) => e.id === sel);
      const t = base ? base.t + 60 : lastT + 60;
      const e = ev(Math.max(0, t), kind, kind === 'prompt' ? { text: 'make the player sprite bigger' } : {});
      events.push(e); sel = e.id;
      draw(`Added a ${NAMES[kind].toLowerCase()} at ${clock(real(e))}.`);
      focusChip(e.id);
    }
    function addBreak() {
      const base = events.find((e) => e.id === sel);
      const t = base ? base.t + 1 : (events.length ? Math.max(...events.map((e) => e.t)) : 0) - 1;
      breaks.push({ t: Math.max(0, t), len: 600 });
      draw('Added a 10 minute break.');
    }
    function focusChip(eid) {
      for (const c of track.querySelectorAll('.chip')) if (c._e.id === eid) c.focus();
    }
    function focusBreak(b) {
      for (const c of track.querySelectorAll('.brk')) if (c._b === b) c.focus();
    }

    // Moving things. Chips and breaks are placed in "base" time; we convert
    // a real time back by removing the breaks before it.
    const toBase = (realT, skip) => {
      let t = realT;
      for (const b of [...breaks].filter((b) => b !== skip).sort((a, c) => a.t - c.t)) { const at = breakAt(b); if (t >= at + b.len) t -= b.len; else if (t > at) t = b.t; }
      return Math.max(0, Math.round(t));
    };
    function moveEvent(e, dReal) { e.t = toBase(Math.max(0, real(e) + dReal)); }
    function moveBreak(b, dReal) { b.t = toBase(Math.max(0, breakAt(b) + dReal), b); }

    let drag = null;
    track.addEventListener('pointerdown', (ev0) => {
      const chip = ev0.target.closest('.chip'), brk = ev0.target.closest('.brk');
      if (!chip && !brk) return;
      drag = { chip, brk, x0: ev0.clientX, moved: false, w: track.clientWidth };
      (chip || brk).setPointerCapture(ev0.pointerId);
      if (chip) { sel = chip._e.id; drag.e = chip._e; drag.t0 = real(chip._e); }
      else { drag.b = brk._b; drag.t0 = breakAt(brk._b); }
      drag.end = currentEnd();
    });
    track.addEventListener('pointermove', (e) => {
      if (!drag) return;
      const dx = e.clientX - drag.x0;
      if (Math.abs(dx) < 3 && !drag.moved) return;
      drag.moved = true;
      const dT = Math.round((dx / drag.w) * drag.end / 15) * 15;
      if (drag.e) { drag.e.t = toBase(Math.max(0, drag.t0 + dT)); draw(); focusChip(drag.e.id); }
      else { drag.b.t = toBase(Math.max(0, drag.t0 + dT), drag.b); draw(); focusBreak(drag.b); }
    });
    const endDrag = () => {
      if (!drag) return;
      const d = drag; drag = null;
      if (d.e) { draw(d.moved ? `Moved to ${clock(real(d.e))}.` : `Selected ${NAMES[d.e.kind].toLowerCase()} at ${clock(real(d.e))}.`); focusChip(d.e.id); }
      else { draw(`Break now starts at ${clock(breakAt(d.b))}.`); focusBreak(d.b); }
    };
    track.addEventListener('pointerup', endDrag);
    track.addEventListener('pointercancel', endDrag);
    function currentEnd() {
      const core = toCore();
      return Math.max(600, ...core.map((e) => e.ts), ...breaks.map((b) => breakAt(b) + b.len)) + 90;
    }

    track.addEventListener('keydown', (k) => {
      const chip = k.target.closest('.chip'), brk = k.target.closest('.brk');
      if (!chip && !brk) return;
      const step = k.shiftKey ? 60 : 15;
      const d = k.key === 'ArrowRight' ? step : k.key === 'ArrowLeft' ? -step : 0;
      if (chip) {
        const e = chip._e;
        if (d) { k.preventDefault(); sel = e.id; moveEvent(e, d); draw(`Moved to ${clock(real(e))}.`); focusChip(e.id); }
        else if (k.key === 'Delete' || k.key === 'Backspace') { k.preventDefault(); sel = e.id; removeSel(); }
      } else {
        const b = brk._b;
        if (d) { k.preventDefault(); moveBreak(b, d); draw(`Break starts at ${clock(breakAt(b))}.`); focusBreak(b); }
        else if (k.key === '+' || k.key === '=' || k.key === '-') { k.preventDefault(); b.len = Math.max(60, Math.min(3600, b.len + (k.key === '-' ? -60 : 60))); draw(`Break is ${fmt(b.len)}.`); focusBreak(b); }
        else if (k.key === 'Delete' || k.key === 'Backspace') { k.preventDefault(); breaks = breaks.filter((o) => o !== b); draw('Break removed.'); track.focus(); }
      }
    });
    track.addEventListener('click', (c) => {
      const chip = c.target.closest('.chip');
      if (chip && !c.detail) { sel = chip._e.id; draw(`Selected ${NAMES[chip._e.kind].toLowerCase()}.`); focusChip(sel); }
    });

    for (const b of root.querySelectorAll('[data-add]')) b.addEventListener('click', () => (b.dataset.add === 'break' ? addBreak() : add(b.dataset.add)));
    for (const b of root.querySelectorAll('[data-preset]')) b.addEventListener('click', () => load(b.dataset.preset));
    $('#clear').addEventListener('click', () => { events = []; breaks = []; sel = null; draw('Cleared.'); });
    addEventListener('resize', () => draw());
    load('session');
  }
}
