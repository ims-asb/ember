// A line-by-line port of Ember's credit rules, from
// crates/ember-core/src/credit.rs (credit_spans) and event.rs
// (PromptStats::from_text, is_generic) on main. Used by the playable hour
// on the home page (home.js) and the demo on docs/time.html. Times are whole seconds.
(function (root) {
  const RULES = {
    heartbeatGap: 120,   // rule 2
    replyWindow: 300,    // rule 3
    genericCap: 60,      // rule 5
    readBase: 60,        // rule 3 prompt cap
    secsPerWord: 3,
    busyCap: 60,         // rule 6
    busyFloor: 15,
    typingBase: 10,
    typingWindow: 1800,
    typingAllowance: 600,
    typingRefillGap: 3600,
    typingBreak: 14400,
    typingStartMs: 300,
    typingFastestMs: 120,
    typingSlowestMs: 480,
    pasteMs: 80,
    maxCharsPerWord: 12,
    minCharsForPace: 40,
    commitGap: 300,      // rule 7
    streakLen: 3,        // rule 8
    streakCap: 15,
    streakResetLines: 2,
    blindLimit: 10,      // rule 10
    blindCap: 15,
    maxBlock: 86400,
  };

  // PromptStats::from_text: chars, words and generic, from the prompt text.
  function promptStats(text) {
    const t = text.trim();
    let words = t ? t.split(/\s+/).length : 0;
    const chars = [...t].length;
    if (chars < words * 2) words = Math.floor(chars / 5);
    return { chars, words, generic: isGeneric(t, words) };
  }

  function isGeneric(text, words) {
    const distinct = new Set(
      text.toLowerCase().split(/[^\p{L}\p{N}]+/u).filter((w) => [...w].length >= 2)
    );
    const n = Math.min(words, distinct.size);
    const toks = text ? text.split(/\s+/) : [];
    return n <= 4 && !toks.some(identifierLike);
  }

  function identifierLike(tok) {
    if (/[\/\\`_]/.test(tok) || /[0-9]/.test(tok)) return true;
    const c = [...tok];
    const an = (x) => /[\p{L}\p{N}]/u.test(x);
    for (let i = 0; i + 2 < c.length; i++) {
      if (c[i + 1] === '.' && an(c[i]) && an(c[i + 2])) return true;
    }
    for (let i = 0; i + 1 < c.length; i++) {
      if (/\p{Ll}/u.test(c[i]) && /\p{Lu}/u.test(c[i + 1])) return true;
    }
    return false;
  }

  // events: [{ts, project, kind: 'prompt'|'stop'|'tool'|'edit'|'test'|'commit',
  //   chars, words, generic, headless (prompts), diff: null | {added, removed, bytes, files, secs}}]
  // Returns {totals: {project: {credited, inferred, agentAlone, prompts, generic}},
  //   whys: [{ts, project, action, earned, uncapped, reason, gap}],
  //   spans: [{start, end, project, kind: 'human'|'inferred'|'agent'}]}
  function credit(events, R = RULES) {
    const sorted = events.map((e, i) => ({ e, i })).sort((a, b) => a.e.ts - b.e.ts || a.i - b.i).map((x) => x.e);
    const states = {}, totals = {}, whys = [], spans = [];
    let anywhere = null;
    const clampFrom = (anchor) => (anywhere !== null && anywhere > anchor ? anywhere : anchor);
    const lines = (d) => d.added + d.removed;
    const sameDiff = (a, b) => a && b && a.added === b.added && a.removed === b.removed && a.bytes === b.bytes && (a.files || 0) === (b.files || 0) && (a.secs || 0) === (b.secs || 0);

    for (const e of sorted) {
      const s = (states[e.project] ||= { lastHuman: null, agentStarted: null, lastStop: null, lastWasPrompt: false, lastCommit: null, streak: 0, lastEditDiff: null, blind: 0, typingMs: R.typingStartMs, typingUsed: 0, typingSince: null, worked: false });
      const t = (totals[e.project] ||= { credited: 0, inferred: 0, agentAlone: 0, prompts: 0, generic: 0 });

      if (e.kind === 'stop') {
        if (s.agentStarted !== null) {
          const start = s.agentStarted;
          s.agentStarted = null;
          const from = Math.max(start, s.lastHuman ?? start, e.ts - R.maxBlock);
          t.agentAlone += Math.max(e.ts - from, 0);
          if (e.ts > from) spans.push({ start: from, end: e.ts, project: e.project, kind: 'agent' });
          s.lastStop = e.ts;
        } else if (s.lastStop !== null && (s.lastHuman === null || s.lastStop >= s.lastHuman)) {
          s.lastStop = e.ts;
        }
        continue;
      }
      if (e.kind === 'tool') continue;

      if (e.kind === 'edit' && e.diff && lines(e.diff) === 0) {
        whys.push({ ts: e.ts, project: e.project, action: 'edit', earned: 0, uncapped: 0, reason: 'empty' });
        continue;
      }

      let earned = 0, inferred = false, reason = 'first', gap = 0;
      const stopped = s.lastStop !== null && (s.lastHuman === null || s.lastStop >= s.lastHuman);

      if (stopped && s.agentStarted === null) {
        const from = clampFrom(s.lastStop ?? e.ts);
        gap = e.ts - from;
        if (s.lastHuman === null) {
          // nothing of yours before it in this project
        } else if (gap >= 0 && gap <= R.replyWindow) {
          earned = gap; inferred = true; reason = 'reading';
          if (e.kind === 'prompt') {
            const cap = R.readBase + R.secsPerWord * e.words;
            if (cap < earned) { earned = cap; reason = 'readcap'; }
          }
        } else {
          reason = 'break';
        }
      } else if (s.lastHuman !== null) {
        const from = clampFrom(s.lastHuman);
        gap = e.ts - from;
        if (gap >= 0 && gap <= R.heartbeatGap) { earned = gap; reason = 'working'; }
        else reason = 'break';
      }

      // Rule 6: how long this prompt took to type, and what it says about your pace.
      let typing = null, plain = 0, waited = false, spent = false;
      if (e.kind === 'prompt' && s.lastHuman !== null) {
        const since = e.ts - clampFrom(s.lastHuman);
        if ((s.worked && s.typingSince !== null && e.ts - s.typingSince >= R.typingRefillGap) || e.ts - s.lastHuman >= R.typingBreak) {
          s.typingUsed = 0; s.typingSince = null;
        }
        waited = since > R.heartbeatGap;
        if (!waited) plain = Math.min(Math.max(since, 0), R.busyFloor);
        const most = plain + Math.max(R.typingAllowance - s.typingUsed, 0);
        const chars = Math.min(e.chars, e.words * R.maxCharsPerWord);
        if (!e.generic && !e.headless && e.chars * R.pasteMs <= since * 1000) {
          typing = Math.min(R.typingBase + Math.floor((chars * s.typingMs) / 1000), R.busyCap);
          spent = Math.min(typing, since) > most;
          typing = Math.min(typing, most);
          if (chars >= R.minCharsForPace && since <= R.heartbeatGap) {
            const seen = Math.floor((Math.max(since - R.typingBase, 0) * 1000) / chars);
            if (seen <= R.typingSlowestMs) {
              const to = Math.max(seen, R.typingFastestMs);
              s.typingMs += Math.trunc((to - s.typingMs) / (to < s.typingMs ? 4 : 8));
            }
          }
        }
        if (s.agentStarted !== null && waited && since <= R.typingWindow && typing > 0) {
          earned = typing; reason = 'busy';
        }
      }

      const uncapped = reason === 'readcap' ? e.ts - clampFrom(s.lastStop ?? e.ts) : earned;
      const capAt = (cap, why) => { if (cap < earned) { earned = cap; reason = why; } };

      if (e.kind === 'prompt') {
        t.prompts += 1;
        let streakCap = R.streakCap;
        const inStreak = s.streak >= R.streakLen, busy = s.agentStarted !== null;
        if (busy) {
          const most = Math.max(typing ?? 0, R.busyFloor);
          if (s.lastWasPrompt) capAt(most, 'busy');
          streakCap = Math.max(streakCap, most);
        }
        if (inStreak) capAt(streakCap, 'streak');
        s.streak += 1;
        if (e.generic) { t.generic += 1; capAt(R.genericCap, 'generic'); }
        if (busy && (inStreak || waited || s.lastWasPrompt)) {
          const extra = Math.max(earned - plain, 0);
          if (extra > 0 && s.typingSince === null) { s.typingSince = e.ts; s.worked = false; }
          s.typingUsed += extra;
          if (spent && reason === 'busy') reason = 'typingspent';
        }
        s.agentStarted = e.ts;
      } else {
        let token = false;
        if (e.kind === 'edit') token = !e.diff || lines(e.diff) < R.streakResetLines || sameDiff(s.lastEditDiff, e.diff);
        else if (e.kind === 'test') token = !(e.diff && ((e.diff.secs || 0) > 0 || (e.diff.files || 0) > 0));
        else if (e.kind === 'commit') token = !!(e.diff && lines(e.diff) === 0 && (e.diff.files || 0) === 0);
        if (!token) { s.streak = 0; s.worked = true; }
      }
      if (e.kind === 'edit' && e.diff) s.lastEditDiff = e.diff;

      if (e.kind === 'edit' && !e.diff) {
        if (s.blind > R.blindLimit) capAt(R.blindCap, 'blind');
        s.blind += 1;
      } else s.blind = 0;

      if (e.kind === 'commit') {
        if (s.lastCommit !== null && e.ts - s.lastCommit < R.commitGap) { capAt(0, 'commitsoon'); inferred = false; }
        else s.lastCommit = e.ts;
      }

      t.credited += earned;
      if (earned > 0) spans.push({ start: e.ts - earned, end: e.ts, project: e.project, kind: inferred ? 'inferred' : 'human' });
      if (inferred) t.inferred += earned;
      whys.push({ ts: e.ts, project: e.project, action: e.kind, earned, uncapped, reason, gap });
      s.lastHuman = e.ts;
      s.lastWasPrompt = e.kind === 'prompt';
      anywhere = e.ts;
    }
    return { totals, whys, spans };
  }

  const api = { RULES, credit, promptStats, isGeneric };
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
  else root.EmberCredit = api;
})(typeof window !== 'undefined' ? window : globalThis);
