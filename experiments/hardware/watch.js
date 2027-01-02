#!/usr/bin/env node
// SPDX-License-Identifier: AGPL-3.0-only
// Says when a dev board is plugged in, unplugged or reset, and what each board idea would count. For a real board.
//   node experiments/hardware/watch.js        (Ctrl+C stops it and prints the totals)
// It only looks at makers of dev boards, never opens a board, keeps no serial numbers and saves nothing.
"use strict";
const fs = require("node:fs");
const path = require("node:path");
const { execFileSync } = require("node:child_process");
const S = require("./signals.js");

// Makers of dev boards and of the USB chips on them. Any of these can also be in something that isn't a board.
const MAKERS = {
  "0403": "FTDI", "0483": "ST", "10c4": "Silicon Labs", "16c0": "Teensy and others", "1a86": "WCH", "1d50": "OpenMoko (ZMK and others)",
  "1fc9": "NXP", 2341: "Arduino", "239a": "Adafruit, nice!nano", "2886": "Seeed", "2e8a": "Raspberry Pi", "303a": "Espressif",
};

/** Boards on Linux: {port: {maker, id, turn}}. `turn` changes when the board drops off and comes back. */
function linuxBoards(root = "/sys/bus/usb/devices") {
  const out = {};
  for (const port of fs.existsSync(root) ? fs.readdirSync(root) : []) {
    const read = (name) => {
      try {
        return fs.readFileSync(path.join(root, port, name), "utf8").trim();
      } catch {
        return ""; // not a device, or it was unplugged just now
      }
    };
    const maker = MAKERS[read("idVendor")];
    if (maker) out[port] = { maker, id: read("idProduct"), turn: read("devnum") };
  }
  return out;
}

/** The same from macOS's `ioreg -p IOUSB -l -w0`. Written from its documented format, never run on a Mac. */
function macBoards(text) {
  const out = {};
  for (const part of text.split(/\+-o /).slice(1)) {
    const number = (key) => part.match(new RegExp(`"${key}" = (\\d+)`))?.[1];
    const maker = MAKERS[Number(number("idVendor")).toString(16).padStart(4, "0")];
    if (maker) out[number("locationID")] = { maker, id: Number(number("idProduct")).toString(16).padStart(4, "0"), turn: number("sessionID") };
  }
  return out;
}

/** What happened between two looks. */
function changes(before, after, t) {
  const out = [];
  for (const port of new Set([...Object.keys(before), ...Object.keys(after)])) {
    const [a, b] = [before[port], after[port]];
    if (!a) out.push({ t, port, kind: "plug", maker: b.maker });
    else if (!b) out.push({ t, port, kind: "unplug", maker: a.maker });
    else if (a.turn !== b.turn || a.id !== b.id) out.push({ t, port, kind: "reset", maker: b.maker });
  }
  return out;
}

/** Seconds each idea would count. A board in any port counts as plugged in, and no second counts twice. */
function totals(events, end) {
  const marks = [...new Set(events.map((e) => e.port))]
    .flatMap((port) => S.pluggedIn(events.filter((e) => e.port === port), end))
    .sort((a, b) => a[0] - b[0]);
  const plugged = [];
  for (const [from, to] of marks) {
    const last = plugged[plugged.length - 1];
    if (last && from <= last[1]) last[1] = Math.max(last[1], to);
    else plugged.push([from, to]);
  }
  return { plugged: S.total(plugged), hands: S.total(S.handsOnBoard(events)) };
}

function main() {
  const look = {
    linux: () => linuxBoards(process.argv[2]),
    darwin: () => macBoards(execFileSync("ioreg", ["-p", "IOUSB", "-l", "-w0"], { encoding: "utf8", maxBuffer: 1 << 26 })),
  }[process.platform];
  if (!look) {
    console.error("This demo only reads USB on Linux and macOS. The made-up days in demo.html work anywhere.");
    process.exit(1);
  }
  const start = Date.now();
  const now = () => Math.round((Date.now() - start) / 1000);
  const words = { plug: "plugged in", unplug: "unplugged", reset: "reset, or dropped off and came back" };
  let before = look();
  // Plugged in since before the start: that shows for the first idea, but it isn't a touch.
  const already = Object.keys(before).map((port) => ({ t: 0, port, kind: "plug" }));
  const events = [];
  console.log(`Watching. Boards now: ${Object.values(before).map((b) => b.maker).join(", ") || "none"}. Ctrl+C stops.`);
  setInterval(() => {
    const after = look();
    for (const e of changes(before, after, now())) {
      events.push(e);
      console.log(`${String(e.t).padStart(6)} s  ${e.maker}: ${words[e.kind]}`);
    }
    before = after;
  }, 500);
  process.on("SIGINT", () => {
    const end = now();
    console.log(`\nWatched for ${end} s. Plugged in: ${totals([...already, ...events], end).plugged} s. Hands on the board: ${totals(events, end).hands} s.`);
    console.log("This is a demo. Nothing was saved and no time was added.");
    process.exit(0);
  });
}

module.exports = { linuxBoards, macBoards, changes, totals };
if (require.main === module) main();
