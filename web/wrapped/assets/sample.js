// Sample data for the "Try it with sample data" button. Every project name and
// every number here is made up. It is built in the same shape that
// `ember export --days 366` prints (see wrapped.js), so the sample goes
// through exactly the same reading and adding up as a real file.
(function (root) {
  "use strict";

  function makeSample(now) {
    now = Math.floor((now || Date.now()) / 1000);
    let seed = 20261223;
    const rnd = () => {
      seed = (seed * 1103515245 + 12345) % 2147483648;
      return seed / 2147483648;
    };
    const pick = (list) => list[Math.floor(rnd() * list.length)];
    const offset = -new Date().getTimezoneOffset();
    const DAY = 86400;
    const today = Math.floor((now + offset * 60) / DAY);
    const projects = ["pocket-synth", "tidepool", "moth-radio", "quiz-bot", "pixel-garden", "bus-times"];
    const ai = ["claude-code", "claude-code", "claude-code", "cursor", "cursor", "codex", "gemini"];
    const blocks = [];
    const rows = new Map();

    const add = (day, project, kind, len) => {
      const key = day + "|" + project;
      const r = rows.get(key) || { day, project, credited_secs: 0, inferred_secs: 0, agent_alone_secs: 0, prompts: 0, generic_prompts: 0 };
      if (kind === "agent") r.agent_alone_secs += len;
      else r.credited_secs += len;
      if (kind === "inferred") r.inferred_secs += len;
      rows.set(key, r);
    };

    for (let d = today - 365; d <= today; d++) {
      const month = new Date(d * DAY * 1000).getUTCMonth();
      const weekday = (d + 3) % 7;
      // Busier in summer and on weekends, quiet in some weeks.
      let chance = 0.48 + (month >= 5 && month <= 7 ? 0.25 : 0) + (weekday >= 5 ? 0.12 : 0);
      if (d > today - 40 && d < today - 22) chance = 0.97; // a long streak late in the year
      if (rnd() > chance) continue;
      const project = projects[Math.min(projects.length - 1, Math.floor(rnd() ** 1.7 * projects.length))];
      const sessions = 1 + Math.floor(rnd() * (weekday >= 5 ? 3 : 2));
      for (let s = 0; s < sessions; s++) {
        const hour = pick([8, 9, 10, 14, 16, 19, 20, 21, 22, 22, 23, 23, 0]);
        let t = d * DAY - offset * 60 + hour * 3600 + Math.floor(rnd() * 1800);
        if (t > now - 3600) continue;
        const tool = pick(ai);
        const turns = 2 + Math.floor(rnd() * 6);
        for (let k = 0; k < turns; k++) {
          const parts = [
            ["human", tool, 60 + Math.floor(rnd() * 400)],
            ["agent", tool, 40 + Math.floor(rnd() * 500)],
            ["inferred", "vscode", 30 + Math.floor(rnd() * 300)],
            ["human", "vscode", Math.floor(rnd() * 900)],
          ];
          for (const [kind, tl, len] of parts) {
            if (len < 20) continue;
            blocks.push({ start: t, end: t + len, project, tool: tl, kind });
            add(Math.floor((t + offset * 60) / DAY), project, kind, len);
            t += len;
          }
          const r = rows.get(Math.floor((t + offset * 60) / DAY) + "|" + project);
          if (r) r.prompts += 1 + Math.floor(rnd() * 3);
          t += Math.floor(rnd() * 300);
        }
      }
    }
    const days = [...rows.values()]
      .sort((a, b) => a.day - b.day || (a.project < b.project ? -1 : 1))
      .map((r) => {
        const out = Object.assign({ date: new Date(r.day * DAY * 1000).toISOString().slice(0, 10) }, r);
        delete out.day;
        return out;
      });
    const kept = blocks.slice(-5000);
    const from = (today - 365) * DAY - offset * 60;
    return {
      sample: true,
      generated_at: now,
      ledger_entries: blocks.length * 3,
      ledger_head: "sample",
      utc_offset_minutes: offset,
      device: "sample",
      window_from: from,
      days,
      blocks_from: kept.length < blocks.length ? kept[0].start : from,
      blocks: kept,
    };
  }

  if (typeof module !== "undefined" && module.exports) module.exports = { makeSample };
  else root.makeSample = makeSample;
})(this);
