// Try Ember as a reviewer: everything runs here, in the browser. Nothing is
// sent anywhere. The card rows, paste text and approval rules follow Ember's
// own code on main (crates/ember-server/src/card.rs, programs.rs,
// program_ui.rs and graphics.rs at 4002e16, rechecked at 0a63811).
{
  const DATA = window.EMBER_SAMPLE;
  const SUBS = DATA.submissions;
  const $ = (id) => document.getElementById(id);
  const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));

  // ---- Ember's own number formats -------------------------------------------
  // `hours` in api.rs: "3h 40m", or "45m" under an hour.
  const hours = (secs) => {
    const m = Math.floor(secs / 60);
    return m >= 60 ? `${Math.floor(m / 60)}h ${String(m % 60).padStart(2, "0")}m` : `${m}m`;
  };
  // `both` in card.rs: "3h 40m (3.67 h)".
  const both = (secs) => `${hours(secs)} (${(secs / 3600).toFixed(2)} h)`;
  const dec = (secs) => `${(secs / 3600).toFixed(2)} h`;
  // `hours_field` in program_ui.rs: up to 4 decimals, no trailing zeros.
  const hoursField = (secs) => (secs / 3600).toFixed(4).replace(/0+$/, "").replace(/\.$/, "");
  const isHeld = (s) => s.holds.length > 0;

  // ---- The reviewer card (card.rs `rows`) -----------------------------------
  const RHYTHM_NEEDS = 21;
  function rows(s) {
    const c = s.card;
    const out = [];
    const row = (k, v) => out.push([k, v]);
    row("Claimed", both(s.claimed));
    row("Verified", isHeld(s) ? `${both(s.verified)}, held` : both(s.verified));
    row("Log supports", both(s.supports));
    row("AI ran alone", `${both(s.alone)} (not counted)`);
    row("Log chain", s.chain ? "intact" : "broken");
    row("Matches earlier syncs (same computer)", s.matches ? String(s.matches) : "none");
    row("Sealed checkpoints", String(s.sealed));
    row("Seen by the server within 6 h", both(s.witnessed));
    const rhythm = c.rhythm_found ? "found (held)"
      : c.rhythm_checked ? `none found (${c.human_events} actions)`
      : `not checked (${c.human_events} actions, needs ${RHYTHM_NEEDS})`;
    row("Scripted rhythm", rhythm);
    row("Non-interactive prompts (marked by the submitter's computer)", `${c.headless_prompts} of ${c.prompts}`);
    row("Prompts", `${c.prompts} (${s.generic} generic)`);
    row("Days with activity (UTC)", String(c.days));
    row("Actions logged", `${c.human_events} (${c.prompts} prompts, ${c.hand_edits} hand edits, ${c.test_runs} test runs, ${c.commit_events} commit events)`);
    row("Test runs with a duration or changed files (from the submitter's computer)", `${c.test_runs_with_evidence} of ${c.test_runs}`);
    row("Commits (reported by the submitter, not checked)", String(s.commits));
    if (s.commits > 0) row("Log-supported time per commit", hours(Math.floor(s.supports / s.commits)));
    const z = c.commit_sizes;
    row("Commit sizes (from the submitter's git)", z ? `${z.commits} of ${s.commits} commits, +${z.added} / -${z.removed} lines, ${z.files} files` : "none reported");
    row("Edit vs commit size check", c.commit_check === "hold" ? "held" : c.commit_check === "note" ? "note: many hours, few committed lines" : c.commit_check ? "no hold" : "not checked (no commit sizes)");
    row("Repo", s.repo);
    if (isHeld(s)) row("Paste text", "none (held)");
    return out;
  }

  // ---- Paste text (card.rs `paste_text`) --------------------------------------
  function pasteText(s) {
    if (isHeld(s)) return null;
    let checks = "no holds; no notes.";
    if (s.notes.length) {
      checks = `no holds; ${s.notes.length} ${s.notes.length === 1 ? "note" : "notes"}:` + s.notes.map((n) => `\n- ${n}`).join("");
    }
    return [
      "Alternate tracking method: Ember, an open-source tracker (github.com/ims-asb/ember).",
      `Project: ${s.project}. Window (UTC): ${s.from} to ${s.to}.`,
      `Verified: ${dec(s.verified)}. Log supports: ${dec(s.supports)}. AI alone (not counted): ${dec(s.alone)}.`,
      `Prompts: ${s.card.prompts} (${s.generic} generic). Commits reported by the submitter: ${s.commits}.`,
      `Server checks: log chain ${s.chain ? "intact" : "broken"}; matches earlier syncs (same computer): ${s.matches || "none"}; ${checks}`,
      `Receipt: ${DATA.server}/s/${s.id}`
    ].join("\n");
  }

  // ---- Day strip (graphics.rs `day_strip`) -------------------------------------
  const TOOL = {
    "claude-code": ["var(--orange)", "claude-code"],
    cursor: ["var(--red)", "cursor"],
    codex: ["var(--yellow)", "codex"],
    git: ["var(--blue)", "git"]
  };
  const toolStyle = (t) => TOOL[t] || ["var(--slate)", "other"];
  const mins = (hhmm) => { const [h, m] = hhmm.split(":").map(Number); return h * 60 + m; };
  function strip(s) {
    if (!s.strip) {
      return `<p class="nostrip">No day strip on this receipt. The real page leaves it out when the account synced no session blocks for this project on that day.</p>`;
    }
    const W = 1440;
    let body = `<rect x="0" y="0" width="${W}" height="56" rx="2" fill="currentColor" fill-opacity=".07"/>`;
    for (let i = 0; i <= 8; i++) body += `<rect x="${Math.min(W * i / 8, W - 2)}" y="0" width="2" height="56" fill="currentColor" fill-opacity=".12"/>`;
    let total = 0;
    const legend = [];
    for (const [a, z, tool] of s.strip.bars) {
      const [fill, name] = toolStyle(tool);
      const x = mins(a), w = Math.max(mins(z) - mins(a), 4);
      total += (mins(z) - mins(a)) * 60;
      body += `<rect x="${x}" y="0" width="${w}" height="56" style="fill:${fill}"><title>${esc(name)} ${a}-${z} (${esc(s.project)})</title></rect>`;
      if (!legend.some((l) => l[1] === name)) legend.push([fill, name]);
    }
    const label = `${s.strip.label}: ${hours(total)} of credited work on this project, on their own clock, to the nearest quarter hour.`;
    return `<figure class="strip">
      <svg viewBox="0 0 ${W} 56" preserveAspectRatio="none" role="img" aria-label="Credited work on ${esc(s.strip.label)}, by tool: ${s.strip.bars.map((b) => `${toolStyle(b[2])[1]} ${b[0]} to ${b[1]}`).join(", ")}">${body}</svg>
      <div class="ax" aria-hidden="true"><span>00</span><span>06</span><span>12</span><span>18</span><span>24</span></div>
      <div class="legend">${legend.map(([c, n]) => `<span><i style="background:${c}"></i>${esc(n)}</span>`).join("")}</div>
      <figcaption>${esc(label)}</figcaption>
    </figure>`;
  }

  // ---- Their time vs the AI's time ----------------------------------------------
  function versus(s) {
    const max = Math.max(s.supports, s.alone, 1);
    const pct = (v) => `${Math.max(v / max * 100, v ? 1.5 : 0).toFixed(1)}%`;
    return `<div class="vs" role="group" aria-label="Their time compared with the time the AI ran alone">
      <div class="row"><span class="lab">Their time</span><span class="track"><span class="fill you" style="display:block;width:${pct(s.supports)}"></span></span><span class="n">${hours(s.supports)}</span></div>
      <div class="row"><span class="lab">AI ran alone</span><span class="track"><span class="fill ai" style="display:block;width:${pct(s.alone)}"></span></span><span class="n">${hours(s.alone)}</span></div>
      <p class="small">From the card's "Log supports" and "AI ran alone" rows. Ember shows the AI's own time and never counts it. The bars are this demo's drawing; the real card lists the numbers.</p>
    </div>`;
  }

  // ---- State -----------------------------------------------------------------
  // decisions[id] = {d: "approve" | "ask" | "reject", hours, reason, note}
  let state = { decisions: {}, open: null, calc: { subs: "40", mins: "12", save: "0" }, msg: { prog: "", server: "" } };
  const hot = window.claude && window.claude.hot;
  const snap = () => JSON.parse(JSON.stringify(state));
  if (hot && hot.snapshot) hot.snapshot(snap);

  // ---- Queue -----------------------------------------------------------------
  const ORDER = ["maya-r", "sam-o", "ines-w", "jules-p", "theo-k", "rin-a"];
  const queueSubs = ORDER.map((u) => SUBS.find((s) => s.user === u));
  const LABEL = { approve: "Approved", ask: "Asked", reject: "Rejected" };

  function renderQueue() {
    $("queue").innerHTML = queueSubs.map((s) => {
      const d = state.decisions[s.id];
      const tag = d ? `<span class="tag ${d.d}">${LABEL[d.d]}</span>`
        : isHeld(s) ? `<span class="tag held">${s.holds.length} held</span>`
        : s.notes.length ? `<span class="tag note">${s.notes.length} ${s.notes.length === 1 ? "note" : "notes"}</span>` : "";
      return `<li><button type="button" class="qi" data-id="${s.id}" aria-current="${state.open === s.id}">
        <span class="who"><b>${esc(s.user)} <span class="muted" style="font-weight:600">on ${esc(s.project)}</span></b>${tag}</span>
        <span class="line">Claimed ${hours(s.claimed)} · log supports ${hours(s.supports)} · verified ${hours(s.verified)} · ${s.holds.length} held · ${s.notes.length} notes</span>
      </button></li>`;
    }).join("");
    const n = Object.keys(state.decisions).length;
    $("progress").textContent = `${n} of ${SUBS.length} decided.`;
  }

  // ---- Receipt ---------------------------------------------------------------
  function receiptHTML(s) {
    const held = isHeld(s);
    const flags = held ? `<p class="lbl">Held</p><ul class="flagl holds">${s.holds.map((f) => `<li>${esc(f)}</li>`).join("")}</ul>` : "";
    const okl = !held && !s.notes.length ? `<p class="okline">No holds. No notes.</p>` : !held ? `<p class="okline">No holds.</p>` : "";
    const notes = s.notes.length ? `<p class="lbl">Notes</p><ul class="flagl">${s.notes.map((n) => n.startsWith("Many hours, few committed lines:") ? `<li><strong>${esc(n)}</strong></li>` : `<li>${esc(n)}</li>`).join("")}</ul>` : "";
    const rs = rows(s);
    const paste = pasteText(s);
    const tools = s.tools.map(([t, secs]) => `<tr><td><code>${esc(t)}</code></td><td>${hours(secs)}</td></tr>`).join("");
    const commits = s.commitList.length ? `<ul class="commits">${s.commitList.map(([h, sub]) => `<li><code>${esc(h)}</code> ${esc(sub)}</li>`).join("")}</ul>` : `<p>None in this window.</p>`;
    return `
      <div class="rhead">
        <div>
          <h3 id="r-title" tabindex="-1">${esc(s.project)}</h3>
          <p class="muted" style="margin:.3rem 0 0">Submitted by ${esc(s.user)}. The server re-ran the credit rules on this log. Window (UTC) ${s.from} to ${s.to}.</p>
          <p class="sample">Sample receipt, shortened from Ember's receipt page.</p>
        </div>
        <button type="button" class="back" data-back>Back to the queue</button>
      </div>
      <div class="figs">
        <div class="fig"><b>${hours(s.claimed)}</b><span>Claimed</span></div>
        <div class="fig ${held ? "held" : ""}"><b>${hours(s.verified)}</b><span>Verified${held ? ", held" : ""}</span></div>
        <div class="fig"><b>${hours(s.alone)}</b><span>AI ran alone, not counted</span></div>
      </div>
      ${versus(s)}
      ${strip(s)}
      <div class="forrev">
        <h4>For the reviewer</h4>
        ${flags}${okl}${notes}
        <details><summary>Every row of the reviewer card (${rs.length})</summary><dl class="card">${rs.map(([k, v]) => `<dt>${esc(k)}</dt><dd>${esc(v)}</dd>`).join("")}</dl></details>
        ${paste ? `<details class="paste"><summary>Text to paste into Airtable</summary>
          <p><label for="paste-${s.id}">Optional - Override Hours Spent Justification</label></p>
          <textarea id="paste-${s.id}" readonly rows="8">${esc(paste)}</textarea>
          <p><button type="button" class="btn" data-copy="paste-${s.id}">Copy text</button> <span class="muted" aria-live="polite" data-copied="paste-${s.id}"></span></p>
          <p class="small">The receipt link uses a sample server URL.</p></details>`
        : `<p class="small">No text to paste: a held receipt has none.</p>`}
        <details><summary>Credited time by tool, and commits</summary>
          <table><thead><tr><th>Tool</th><th>Credited</th></tr></thead><tbody>${tools}</tbody></table>
          <p class="lbl">Commits (reported by the submitter, not checked)</p>
          <p class="small">The server can't see the repo, so it can't tell whether these commits exist.</p>
          ${commits}
        </details>
      </div>
      <div class="decide" id="decide"></div>`;
  }

  function openReceipt(id, focus) {
    const s = SUBS.find((x) => x.id === id);
    if (!s) return;
    state.open = id;
    $("receipt").innerHTML = receiptHTML(s);
    renderDecide(s);
    renderQueue();
    if (focus) {
      // Bring the top of the receipt into view when it is off screen (always
      // on a phone, where the queue sits above it), then move focus there.
      const narrow = window.matchMedia("(max-width:860px)").matches;
      const top = $("receipt").getBoundingClientRect().top;
      if (narrow || top < 0 || top > window.innerHeight * 0.6) $("receipt").scrollIntoView({ block: "start" });
      $("r-title").focus({ preventScroll: true });
    }
  }

  // ---- Deciding --------------------------------------------------------------
  const NOTES = {
    honest: "Commits and the receipt line up.",
    note: "Checked the repo: the time went into sprite files.",
    clock: "Clock was set to the wrong time zone; commits match the receipt.",
    scripted: "Checked the commits; the work matches the receipt.",
    ai: "Program allows mostly-AI work; approving their own time."
  };
  const REJECT = {
    honest: "Doesn't meet the program's rules.",
    note: "Couldn't find the art in the repo.",
    clock: "Couldn't confirm the work.",
    scripted: "Activity looks scripted: even beat overnight, edits repeat to the byte, no commits.",
    ai: "Program needs hand-written code."
  };

  function renderDecide(s, mode, err) {
    const d = state.decisions[s.id];
    const box = $("decide");
    const pressed = (k) => (mode === k || (!mode && d && d.d === k)) ? "true" : "false";
    let html = `<h4>Your decision</h4>
      <div class="choices" role="group" aria-label="Decision for ${esc(s.user)}">
        <button type="button" class="c-approve" data-mode="approve" aria-pressed="${pressed("approve")}">Approve</button>
        <button type="button" class="c-ask" data-mode="ask" aria-pressed="${pressed("ask")}">Ask a question</button>
        <button type="button" class="c-reject" data-mode="reject" aria-pressed="${pressed("reject")}">Reject</button>
      </div>`;
    if (mode === "approve") {
      const h = hoursField(s.verified);
      html += `<form class="form" data-form="approve" novalidate>
        ${err ? `<p class="err" role="alert">${esc(err)}</p>` : ""}
        <label for="f-hours">Approved hours</label>
        <input id="f-hours" type="number" inputmode="decimal" step="any" min="0" value="${esc(d && d.d === "approve" ? d.hours : h)}">
        <p class="hint">Starts at the verified time${isHeld(s) ? ": 0, because this receipt is held. Ember refuses to approve 0 hours, so type the hours you accept." : "."}</p>
        <label for="f-reason">Reason, only if more than verified</label>
        <input id="f-reason" type="text" maxlength="500" value="${esc(d && d.d === "approve" ? d.reason : "")}">
        <label for="f-note">Note</label>
        <textarea id="f-note" rows="2" maxlength="1000">${esc(d && d.d === "approve" ? d.note : NOTES[s.kind])}</textarea>
        <p class="hint">A note is required, as on Ember's reviewer page.</p>
        <div class="row"><button type="submit" class="btn ink">Approve</button><button type="button" class="cancel" data-cancel>Cancel</button></div>
      </form>`;
    } else if (mode === "reject") {
      html += `<form class="form" data-form="reject" novalidate>
        ${err ? `<p class="err" role="alert">${esc(err)}</p>` : ""}
        <label for="f-why">Why reject</label>
        <textarea id="f-why" rows="2" maxlength="1000">${esc(d && d.d === "reject" ? d.note : REJECT[s.kind])}</textarea>
        <div class="row"><button type="submit" class="btn ink">Reject</button><button type="button" class="cancel" data-cancel>Cancel</button></div>
      </form>`;
    } else if (mode === "ask") {
      html += `<div class="form">
        <p><strong>Ember has no way to send a question.</strong> Its reviewer page only approves or rejects. You ask in Slack or by email, leave the receipt waiting, and come back to it.</p>
        <label for="f-ask">A question you could send</label>
        <textarea id="f-ask" rows="3" readonly>${esc(s.ask)}</textarea>
        <div class="row"><button type="button" class="btn" data-copy="f-ask">Copy question</button><button type="button" class="btn ink" data-asked>Mark as asked</button><button type="button" class="cancel" data-cancel>Cancel</button></div>
        <p class="muted" aria-live="polite" data-copied="f-ask"></p>
      </div>`;
    }
    if (d && !mode) html += revealHTML(s, d);
    box.innerHTML = html;
  }

  function revealHTML(s, d) {
    const what = d.d === "approve" ? `You approved ${hours(Math.round(d.hours * 3600))}${d.reason ? `, with the reason "${esc(d.reason)}"` : ""}.`
      : d.d === "reject" ? "You rejected it."
      : "You asked a question. In Ember it stays waiting for a decision.";
    const nextS = queueSubs.find((x) => !state.decisions[x.id] && x.id !== s.id);
    return `<div class="reveal" id="reveal" tabindex="-1">
      <h4>What Ember flagged: ${esc(s.flagged)}</h4>
      <p class="you">${what}</p>
      <p>${esc(s.why)}</p>
      <p><strong>A reviewer would usually:</strong> ${esc(s.look)}</p>
      <p class="small">Ember never decides. Holds stop verified time and notes point at what to read; the call is yours.</p>
      <p class="next">${nextS ? `<button type="button" class="btn" data-open="${nextS.id}">Next: ${esc(nextS.user)} on ${esc(nextS.project)}</button>` : `<button type="button" class="btn" data-summary>See what Ember flagged across the queue</button>`}</p>
    </div>`;
  }

  function decide(s, d) {
    state.decisions[s.id] = d;
    renderDecide(s);
    renderQueue();
    renderSummary();
    const r = $("reveal");
    if (r) { r.focus({ preventScroll: true }); r.scrollIntoView({ block: "nearest" }); }
  }

  function submitApprove(s) {
    const raw = $("f-hours").value.trim();
    const h = Number(raw);
    const reason = $("f-reason").value.trim();
    const note = $("f-note").value.trim();
    const secs = Math.round(h * 3600);
    // The same checks, in the same order, as `review` in programs.rs.
    let err = "";
    if (raw === "" || !Number.isFinite(h) || h < 0) err = "Type the hours as a number.";
    else if (secs <= 0) err = "approved_secs must be more than 0 (use reject to approve nothing). Ember refuses 0 hours, and a held receipt starts at 0.";
    else if (secs > s.verified && !reason) err = `approved_secs is more than verified_secs (${s.verified}); give an override_reason to approve more. In other words: type a reason to approve more than the verified ${hours(s.verified)}.`;
    else if (!note) err = "note: 1-1000 characters. Ember needs a note on every decision.";
    if (err) {
      const keep = { hours: raw, reason, note };
      renderDecide(s, "approve", err);
      $("f-hours").value = keep.hours; $("f-reason").value = keep.reason; $("f-note").value = keep.note;
      const bad = secs <= 0 || raw === "" ? "f-hours" : secs > s.verified && !reason ? "f-reason" : "f-note";
      $(bad).setAttribute("aria-invalid", "true");
      $(bad).focus();
      return;
    }
    decide(s, { d: "approve", hours: h, reason: secs > s.verified ? reason : "", note });
  }

  function submitReject(s) {
    const note = $("f-why").value.trim();
    if (!note) {
      renderDecide(s, "reject", "note: 1-1000 characters. Ember needs a reason to reject.");
      $("f-why").setAttribute("aria-invalid", "true");
      $("f-why").focus();
      return;
    }
    decide(s, { d: "reject", note });
  }

  // ---- Summary ---------------------------------------------------------------
  function renderSummary() {
    const done = Object.keys(state.decisions).length;
    const el = $("summary");
    if (done < SUBS.length) { el.hidden = true; return; }
    const heldN = SUBS.filter(isHeld).length;
    const noteN = SUBS.filter((s) => !isHeld(s) && s.notes.length).length;
    const clean = SUBS.length - heldN - noteN;
    el.hidden = false;
    el.innerHTML = `<h3>What Ember flagged across the queue</h3>
      <p class="intro">${clean} clean, ${noteN} with notes, ${heldN} held. Every receipt came with the server's own recount, so the reading you did went to the ones it pointed at.</p>
      <div class="sumrows" role="table" aria-label="Ember's flags and your decisions">
        <div class="sumrow h" role="row"><span role="columnheader">Submission</span><span role="columnheader" class="what">What Ember flagged</span><span role="columnheader">You</span></div>
        ${queueSubs.map((s) => {
          const d = state.decisions[s.id];
          return `<div class="sumrow" role="row"><span role="cell"><b>${esc(s.user)}</b> on ${esc(s.project)}</span><span role="cell" class="what">${esc(s.flagged)}</span><span role="cell"><span class="tag ${d.d}">${LABEL[d.d]}</span></span></div>`;
        }).join("")}
      </div>
      <p><button type="button" class="chip" data-reset>Start the queue again</button> <a class="btn" href="#calc">Work out your reviewer hours</a></p>`;
  }

  // ---- Events ------------------------------------------------------------------
  document.addEventListener("click", (e) => {
    const t = e.target.closest("button,a");
    if (!t) return;
    const cur = SUBS.find((x) => x.id === state.open);
    if (t.id === "start") {
      // On a phone the receipt sits under the queue, so go to the receipt.
      // Beside each other, show both from the top.
      const narrow = window.matchMedia("(max-width:860px)").matches;
      openReceipt(queueSubs[0].id, narrow);
      if (!narrow) {
        $("demo").scrollIntoView({ block: "start" });
        $("r-title").focus({ preventScroll: true });
      }
      return;
    }
    if (t.classList.contains("qi")) { openReceipt(t.dataset.id, true); return; }
    if (t.dataset.open) { openReceipt(t.dataset.open, true); return; }
    if (t.hasAttribute("data-back")) {
      const q = document.querySelector(`.qi[data-id="${state.open}"]`);
      $("queue").scrollIntoView({ block: "start" });
      if (q) q.focus({ preventScroll: true });
      return;
    }
    if (t.dataset.mode && cur) {
      renderDecide(cur, t.dataset.mode);
      const first = $("decide").querySelector("input,textarea");
      if (first) first.focus();
      return;
    }
    if (t.hasAttribute("data-cancel") && cur) {
      renderDecide(cur);
      const b = $("decide").querySelector(".choices button");
      if (b) b.focus();
      return;
    }
    if (t.hasAttribute("data-asked") && cur) { decide(cur, { d: "ask" }); return; }
    if (t.dataset.copy) { copy(t.dataset.copy); return; }
    if (t.hasAttribute("data-summary")) {
      const s = $("summary");
      s.scrollIntoView({ block: "start" });
      s.focus({ preventScroll: true });
      return;
    }
    if (t.hasAttribute("data-reset")) {
      state.decisions = {};
      state.open = null;
      renderQueue();
      renderSummary();
      $("receipt").innerHTML = `<div class="empty"><p><strong>Pick a submission to open its receipt.</strong></p></div>`;
      $("demo").scrollIntoView({ block: "start" });
      const q = document.querySelector(".qi");
      if (q) q.focus({ preventScroll: true });
      return;
    }
    if (t.classList.contains("chip") && t.dataset.g != null) {
      $("c-save").value = t.dataset.g;
      calc();
    }
  });

  document.addEventListener("submit", (e) => {
    const f = e.target.closest("form[data-form]");
    if (!f) return;
    e.preventDefault();
    const s = SUBS.find((x) => x.id === state.open);
    if (!s) return;
    if (f.dataset.form === "approve") submitApprove(s);
    else submitReject(s);
  });

  async function copy(id) {
    const el = $(id);
    const out = document.querySelector(`[data-copied="${id}"]`);
    try {
      await navigator.clipboard.writeText(el.value);
      if (out) out.textContent = "Copied.";
    } catch (_) {
      el.focus();
      el.select();
      if (out) out.textContent = "Selected. Press Ctrl+C or Cmd+C to copy.";
    }
  }

  // ---- Calculator --------------------------------------------------------------
  const num = (id, max) => { const v = Number($(id).value); return Number.isFinite(v) ? Math.min(Math.max(v, 0), max) : 0; };
  const fmtH = (h) => h >= 100 ? `${Math.round(h)} h` : `${(Math.round(h * 10) / 10).toFixed(1)} h`;
  function calc(fromRange) {
    if (fromRange) $("c-save").value = $("c-range").value;
    const subs = num("c-subs", 100000), m = num("c-mins", 600), g = num("c-save", 100);
    $("c-range").value = String(g);
    document.querySelectorAll(".chip[data-g]").forEach((b) => b.setAttribute("aria-pressed", String(Number(b.dataset.g) === g)));
    state.calc = { subs: $("c-subs").value, mins: $("c-mins").value, save: $("c-save").value };
    const now = subs * m / 60;
    const after = now * (1 - g / 100);
    const back = now - after;
    const w = (h) => now > 0 ? `${(h / now * 100).toFixed(1)}%` : "0%";
    $("calcout").innerHTML = `
      <p class="big">${fmtH(now)} of reviewing a week</p>
      <div class="bars">
        <div class="brow"><span class="lab">Today</span><span class="t"><span class="f" style="display:block;width:${w(now)}"></span></span><span class="v">${fmtH(now)}</span></div>
        <div class="brow"><span class="lab">With your ${g}% guess</span><span class="t"><span class="f g" style="display:block;width:${w(after)}"></span></span><span class="v">${fmtH(after)}</span></div>
      </div>
      <p>${g === 0 ? "Set your own guess to see the difference. Ember hasn't been measured on a real program, so this page doesn't pick one for you." : `Your guess gives back <strong>${fmtH(back)} a week</strong>, or ${fmtH(back * 10)} over a 10-week program. That's your estimate, not a measured result.`}</p>`;
  }
  ["c-subs", "c-mins", "c-save"].forEach((id) => $(id).addEventListener("input", () => calc(false)));
  $("c-range").addEventListener("input", () => calc(true));
  $("calcform").addEventListener("submit", (e) => e.preventDefault());

  // ---- Message -----------------------------------------------------------------
  function message() {
    const prog = $("m-prog").value.trim() || "[program name]";
    const server = $("m-server").value.trim().replace(/\/+$/, "") || "https://YOUR-SERVER";
    state.msg = { prog: $("m-prog").value, server: $("m-server").value };
    $("m-text").value = `Ember is now accepted for tracking hours in ${prog}.

Ember counts the time you spend steering, reading, testing and fixing. Time an AI agent runs on its own is shown but never counted. Each submission gets a receipt that we can check.

To set it up (one time):
1. Install Ember: https://github.com/ims-asb/ember#install
2. Run: ember setup all --write
3. Sign in: ember login --server ${server} --browser
4. In your project folder: ember setup git --write
5. Link your repo: ember link https://github.com/you/your-project

When you ship:
Run ember receipt --submit inside your project. It shows what will be public and asks first. Paste the link it prints into the submission form.

Your prompt text, code and window titles are never sent, and the receipt page hides your other projects.

Ember is new. If your receipt is held, it doesn't mean we think you cheated. It means we'll look more closely and may ask you a question.`;
  }
  ["m-prog", "m-server"].forEach((id) => $(id).addEventListener("input", message));
  $("m-copy").addEventListener("click", async () => {
    try { await navigator.clipboard.writeText($("m-text").value); $("m-copied").textContent = "Copied."; }
    catch (_) { $("m-text").focus(); $("m-text").select(); $("m-copied").textContent = "Selected. Press Ctrl+C or Cmd+C to copy."; }
  });

  // ---- Start -------------------------------------------------------------------
  function start(saved) {
    if (saved && typeof saved === "object") {
      if (saved.decisions && typeof saved.decisions === "object") {
        for (const [k, v] of Object.entries(saved.decisions)) if (SUBS.some((s) => s.id === k) && v && LABEL[v.d]) state.decisions[k] = v;
      }
      if (saved.calc) {
        $("c-subs").value = saved.calc.subs ?? "40"; $("c-mins").value = saved.calc.mins ?? "12"; $("c-save").value = saved.calc.save ?? "0";
      }
      if (saved.msg) { $("m-prog").value = saved.msg.prog || ""; $("m-server").value = saved.msg.server || ""; }
    }
    renderQueue();
    renderSummary();
    calc(false);
    message();
    if (saved && saved.open && SUBS.some((s) => s.id === saved.open)) openReceipt(saved.open, false);
  }
  if (hot && hot.ready) hot.ready(start); else start(hot && hot.data ? hot.data : {});
}
