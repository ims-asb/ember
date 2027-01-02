// SPDX-License-Identifier: AGPL-3.0-only
// node --test experiments/hardware/check.test.js
"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const S = require("./signals.js");
const M = require("./madeup.js");
const W = require("./watch.js");
const { days, alone } = require("./numbers.js");

test("a board left plugged in looks like work to the first idea and not to the second", () => {
  const left = alone["board left plugged in"];
  assert.equal(S.total(S.pluggedIn(left, M.ALONE)), M.ALONE);
  assert.equal(S.total(S.handsOnBoard(left)), 0);
});

test("a board that reconnects by itself gets nearly all 8 hours from both", () => {
  const fake = alone["board that drops off USB and comes back by itself"];
  assert.ok(S.total(S.handsOnBoard(fake)) > 0.95 * M.ALONE);
});

test("gaps over 2 minutes and a lone touch earn nothing", () => {
  const at = (...t) => t.map((t) => ({ t, kind: "reset" }));
  assert.equal(S.total(S.handsOnBoard(at(0))), 0);
  assert.equal(S.total(S.handsOnBoard(at(0, 120, 241))), 120);
});

test("the board misses soldering, and a night plugged in is worth more than the day", () => {
  const day = days(false);
  const night = days(true);
  assert.ok(day.hands.missed > 0.8 * day.truth);
  assert.ok(day.plugged.missed > 0.4 * day.truth);
  assert.ok(night.plugged.wrong > 3 * night.truth);
});

test("the camera sees hands, and isn't moved by an empty bench or the light", () => {
  assert.ok(M.film("working", 120).counted > 110);
  assert.equal(M.film("empty", 120).counted, 0);
  assert.equal(M.film("lamp", 120).counted, 0);
});

test("a plain loop is noticed, and work isn't called a loop", () => {
  const loop = M.film("loop", 300);
  assert.ok(loop.counted < 40 && loop.repeat > 200);
  assert.equal(M.film("working", 600).repeat, 0);
});

test("the camera can't tell these from a person", () => {
  for (const name of ["printer", "reworked", "recording"]) {
    assert.equal(M.SCENES[name].person, false);
    assert.ok(M.film(name, 120).counted > 110, name);
  }
  assert.ok(M.film("photo", 120).counted > 60); // it swings, so part of it is noticed as a repeat
});

test("watch.js reads boards from Linux's USB folder and leaves other things alone", () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "usb-"));
  const put = (port, idVendor, idProduct, devnum) => {
    fs.mkdirSync(path.join(root, port), { recursive: true });
    for (const [k, v] of Object.entries({ idVendor, idProduct, devnum, serial: "SECRET" })) fs.writeFileSync(path.join(root, port, k), `${v}\n`);
  };
  put("1-1", "046d", "c52b", 2); // a mouse
  fs.mkdirSync(path.join(root, "1-0:1.0"));
  const nothing = W.linuxBoards(root);
  assert.deepEqual(nothing, {});
  put("1-2", "239a", "0029", 5);
  const plugged = W.linuxBoards(root);
  put("1-2", "239a", "0029", 6);
  const reset = W.linuxBoards(root);
  fs.rmSync(root, { recursive: true });
  const gone = W.linuxBoards(root);
  const looks = [nothing, plugged, reset, gone];
  const events = looks.slice(1).flatMap((b, i) => W.changes(looks[i], b, i * 60));
  assert.deepEqual(events.map((e) => e.kind), ["plug", "reset", "unplug"]);
  assert.deepEqual(W.totals(events, 500), { plugged: 120, hands: 120 });
  assert.ok(!JSON.stringify([plugged, events]).includes("SECRET"));
});

test("watch.js reads ioreg's text (written by hand, not from a Mac)", () => {
  const text = `+-o Root  <class IORegistryEntry>
  +-o AppleT8103USBXHCI@00000000  <class AppleT8103USBXHCI>
    +-o Nice Keyboard@00100000  <class IOUSBHostDevice>
        {
          "sessionID" = 1234567
          "idProduct" = 24926
          "idVendor" = 7504
          "locationID" = 1048576
          "USB Serial Number" = "SECRET"
        }
`;
  assert.deepEqual(W.macBoards(text), { 1048576: { maker: "OpenMoko (ZMK and others)", id: "615e", turn: "1234567" } });
});
