// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (C) Ember contributors. See LICENSE.

// A stand-in for an Ember server, for sample mode only. It answers with the
// recording in sample-data.json, so the site runs with nothing else installed.

import { randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";

const text = readFileSync(new URL("sample-data.json", import.meta.url), "utf8");

export async function startStandIn() {
  // Made up at each start, so no key, not even a sample one, is in the repo.
  const key = `ember_pk_${randomBytes(32).toString("hex")}`;
  /** @type {any} */
  let data;
  const server = createServer((req, res) => {
    const path = new URL(req.url ?? "/", "http://stand-in").pathname;
    const json = (/** @type {unknown} */ v, status = 200) =>
      res.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(v));
    const receipts = Object.values(data.receipts);
    const receipt = receipts.find((r) => path === `/api/submissions/${r.id}`);
    if (receipt) return json(receipt);
    if (receipts.some((r) => path === `/s/${r.id}`) || path === `/p/${data.slug}`) {
      res.writeHead(200, { "content-type": "text/plain; charset=utf-8" });
      return res.end("Sample data. On a real Ember server, this is the page where the receipt is read and reviewed.\n");
    }
    if (path.startsWith(`/api/programs/${data.slug}/`)) {
      if (req.headers.authorization !== `Bearer ${key}`) return json({ error: "unknown or revoked program key" }, 401);
      const part = data.program[path.slice(`/api/programs/${data.slug}/`.length)];
      if (part) return json(part);
    }
    res.writeHead(404, { "content-type": "text/plain" }).end("no such submission");
  });
  await new Promise((r) => server.listen(0, "127.0.0.1", () => r(null)));
  const { port } = /** @type {import("node:net").AddressInfo} */ (server.address());
  const origin = `http://127.0.0.1:${port}`;
  data = JSON.parse(text.replaceAll("{origin}", origin));
  return {
    origin,
    key,
    slug: /** @type {string} */ (data.slug),
    links: Object.entries(data.receipts).map(([name, r]) => ({ name, url: `${origin}/s/${r.id}` })),
    close: () => server.close(),
  };
}
