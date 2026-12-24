// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// Decides which test runs and debug sessions were yours. VS Code doesn't say
// who started one, and an agent can start both, so each has to pass every check
// below. When in doubt it is not logged.

/** Something you did by hand must be this recent when a run starts. */
const HAND_SECS = 5 * 60;
/** After a longer run than this, you must have done something since. */
const LONG_SECS = 2 * 60;
/** An agent seen this recently may have started it. */
const SETTLE_SECS = 10;

/**
 * @typedef {{
 *   now: number,
 *   focused: boolean,
 *   lastHand: number,
 *   lastOther: number,
 *   agent: boolean | undefined,
 * }} Moment
 * Times are seconds since 1970. `lastHand`: a key press or click in an editor.
 * `lastOther`: a change nobody typed. `agent`: whether Ember knows of an agent
 * at work in the project (undefined: couldn't ask).
 */

/** @param {Moment} m */
function startedByYou(m) {
  return (
    m.focused && m.agent === false && m.lastHand > m.lastOther && m.now - m.lastHand <= HAND_SECS
  );
}

/**
 * Whether you were still there when it ended: the event is logged at that time.
 * @param {Moment} m
 * @param {number} secs how long it ran
 */
function stillThere(m, secs) {
  return m.focused && m.agent === false && (secs <= LONG_SECS || m.now - m.lastHand <= LONG_SECS);
}

/**
 * Whether `ember live` shows an agent at work in a project.
 * @param {any} live
 * @param {string} project
 */
function agentIn(live, project) {
  if (!Array.isArray(live?.agents)) return undefined;
  return live.agents.some(
    (/** @type {any} */ a) =>
      a.project === project && (a.running || live.now - a.last_seen <= SETTLE_SECS),
  );
}

module.exports = { startedByYou, stillThere, agentIn };
