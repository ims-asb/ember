#!/usr/bin/env node
// SPDX-License-Identifier: AGPL-3.0-only
// Prints the numbers in README.md.   node experiments/hardware/numbers.js
"use strict";
const S = require("./signals.js");
const M = require("./madeup.js");

const DAYS = 300;
const IDEAS = { plugged: "board plugged in", hands: "hands on the board", camera: "camera sees movement" };

function days(night) {
  const sum = { truth: 0 };
  for (const idea in IDEAS) sum[idea] = { missed: 0, wrong: 0 };
  for (let seed = 1; seed <= DAYS; seed++) {
    const d = M.day(seed, { night });
    sum.truth += S.total(d.truth);
    for (const idea in IDEAS) {
      const c = M.compare(d[idea], d.truth);
      sum[idea].missed += c.missed;
      sum[idea].wrong += c.wrong;
    }
  }
  return sum;
}

const alone = {
  "board left plugged in": M.leftPluggedIn(),
  "board that drops off USB and comes back by itself": M.boardThatReconnects(1),
};

module.exports = { days, alone, IDEAS };
if (require.main === module) {
  for (const night of [false, true]) {
    const sum = days(night);
    console.log(`\n${DAYS} made-up days, ${night ? "and the night after" : "until the person stops"} (share of the true bench time)`);
    for (const idea in IDEAS) {
      const share = (s) => `${Math.round((100 * s) / sum.truth)}%`.padStart(5);
      console.log(`  ${IDEAS[idea].padEnd(22)} missed ${share(sum[idea].missed)}   counted for nothing ${share(sum[idea].wrong)}`);
    }
  }
  console.log("\n8 hours with nobody there");
  for (const [name, events] of Object.entries(alone)) {
    const h = (list) => `${(S.total(list) / 3600).toFixed(1)} h`;
    console.log(`  ${name.padEnd(50)} plugged in ${h(S.pluggedIn(events, M.ALONE))}   hands on the board ${h(S.handsOnBoard(events))}`);
  }
  console.log("\n10 minutes in front of the camera");
  for (const [name, scene] of Object.entries(M.SCENES)) {
    const f = M.film(name, 600);
    console.log(`  ${scene.label.padEnd(44)} ${scene.person ? "person" : "nobody"}   counted ${(f.counted / 60).toFixed(1).padStart(4)} min${f.repeat > 1 ? "   seen before" : ""}`);
  }
}
