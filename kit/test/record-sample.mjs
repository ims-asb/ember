// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// Records the sample site's data: made-up receipts, checked by a real local
// ember-server, and its answers saved. Run it again when Ember's answers change:
//
//   node test/record-sample.mjs

import { writeFileSync } from "node:fs";
import { PROGRAM, seed, startEmber } from "./ember.mjs";

const ember = await startEmber();
try {
  const { ids, key } = await seed(ember);
  const receipts = {};
  for (const [name, id] of Object.entries(ids)) {
    const answer = await ember.call("GET", `/api/submissions/${id}`);
    if (answer.receipt) answer.receipt.entries = []; // Long, and the kit doesn't read them.
    receipts[name] = answer;
  }
  const program = {
    submissions: await ember.call("GET", `/api/programs/${PROGRAM}/submissions`, key),
    crews: await ember.call("GET", `/api/programs/${PROGRAM}/crews`, key),
  };
  const note = "Sample data: made-up people and projects. Recorded by test/record-sample.mjs.";
  const text = JSON.stringify({ note, slug: PROGRAM, receipts, program }, null, 2).replaceAll(ember.base, "{origin}");
  if (text.includes("ember_pk_") || Object.values(ids).some((id) => !text.includes(id))) throw new Error("bad recording");
  writeFileSync(new URL("../sample-site/sample-data.json", import.meta.url), `${text}\n`);
} finally {
  await ember.stop();
}
