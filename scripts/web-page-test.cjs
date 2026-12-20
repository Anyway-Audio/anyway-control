// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

// The pure part of the virtual amplifier's control page, under Node:
//   node scripts/web-page-test.cjs
// It imports the page's own module (crates/anyway-control-net/examples/
// virtual-amp-page/page.mjs), whose browser part runs only where there is
// a `document`, and checks its exports: the view-only rule, the number
// formats, the meter's scale (against page.css's zone stops and ticks),
// the peak line, the link line, refusal texts, the strips found in a
// device's objects, and the control state reducer. No DOM, no browser, no
// device. Exits 0 when every check passes.
"use strict";
const fs = require("node:fs");
const path = require("node:path");
const { pathToFileURL } = require("node:url");

const dir = path.resolve(__dirname, "../crates/anyway-control-net/examples/virtual-amp-page");
let checks = 0;
const fail = (msg) => {
  console.error(`FAIL: ${msg}`);
  process.exit(1);
};
const eq = (what, got, want) => {
  checks++;
  if (!Object.is(got, want) && JSON.stringify(got) !== JSON.stringify(want)) {
    fail(`${what}: got ${JSON.stringify(got)}, want ${JSON.stringify(want)}`);
  }
};
const near = (what, got, want) => {
  checks++;
  if (Math.abs(got - want) > 1e-9) fail(`${what}: got ${got}, want ${want}`);
};

(async () => {
  if (typeof globalThis.document !== "undefined") fail("a document exists under Node");
  const p = await import(pathToFileURL(path.join(dir, "page.mjs")).href);

  // The view-only rule: a coarse primary pointer and a short screen side
  // under 600 CSS px.
  const V = p.isViewOnly;
  eq("phone 320", V({ coarse: true, shortSide: 320 }), true);
  eq("phone 390", V({ coarse: true, shortSide: 390 }), true);
  eq("phone 440", V({ coarse: true, shortSide: 440 }), true);
  eq("just under", V({ coarse: true, shortSide: 599 }), true);
  eq("the threshold", V({ coarse: true, shortSide: 600 }), false);
  eq("tablet 744", V({ coarse: true, shortSide: 744 }), false);
  eq("tablet 1024", V({ coarse: true, shortSide: 1024 }), false);
  eq("laptop", V({ coarse: false, shortSide: 900 }), false);
  eq("fine pointer, small screen", V({ coarse: false, shortSide: 320 }), false);
  eq("unknown pointer", V({ shortSide: 320 }), false);
  eq("unknown screen", V({ coarse: true, shortSide: NaN }), false);
  eq("threshold constant", p.PHONE_SHORT_SIDE, 600);
  console.log("ok: view-only rule");

  // dB as text.
  const F = p.formatDb;
  eq("0", F(0), "0.0 dB");
  eq("-0", F(-0), "0.0 dB");
  eq("-0.04 rounds to 0", F(-0.04), "0.0 dB");
  eq("-6", F(-6), "\u22126.0 dB");
  eq("-6.25", F(-6.25), "\u22126.3 dB");
  eq("+12", F(12), "+12.0 dB");
  eq("0.5", F(0.5), "+0.5 dB");
  eq("-120", F(-120), "\u2212120.0 dB");
  eq("NaN", F(NaN), "\u2014");
  eq("a string", F("-6"), "\u2014");
  eq("null", F(null), "\u2014");
  eq("inf", F(Infinity), "+\u221e dB");
  eq("-inf", F(-Infinity), "\u2212\u221e dB");
  // The widest text is 9 characters (page.css --readout holds it).
  eq("widest", F(-120).length, 9);
  console.log("ok: dB text");

  // The meter's scale, and page.css placing its zones and ticks on it.
  const M = p.meterFraction;
  eq("floor", M(p.METER_FLOOR), 0);
  eq("top", M(p.METER_TOP), 1);
  near("0 dB", M(0), 0.75);
  near("-18 dB", M(-18), 0.525);
  eq("below", M(-120), 0);
  eq("above", M(40), 1);
  eq("NaN", M(NaN), 0);
  eq("not a number", M(undefined), 0);
  const css = fs.readFileSync(path.join(dir, "page.css"), "utf8");
  for (const [cls, db] of [["t48", -48], ["t36", -36], ["t24", -24], ["t12", -12], ["t0", 0], ["tp12", 12]]) {
    const m = new RegExp(`\\.ticks \\.${cls} \\{\\s*left: ([0-9.]+)%;`).exec(css);
    if (!m) fail(`page.css has no left for .${cls}`);
    near(`tick ${cls}`, Number(m[1]) / 100, M(db));
  }
  for (const [stop, db] of [["52.5%", -18], ["75%", 0]]) {
    checks++;
    if (!css.includes(`var(--good) ${stop}`) && !css.includes(`var(--warn) ${stop}`)) fail(`page.css lacks the zone stop ${stop}`);
    near(`zone ${stop}`, Number(stop.slice(0, -1)) / 100, M(db));
  }
  checks++;
  if (!/\.meter-zero \{[^}]*left: 75%;/.test(css)) fail("page.css: the 0 dB mark is not at 75%");
  const html = fs.readFileSync(path.join(dir, "index.html"), "utf8");
  checks++;
  if (!html.includes(`aria-valuemin="${p.METER_FLOOR}" aria-valuemax="${p.METER_TOP}"`)) fail("index.html: the meter's aria range");
  console.log("ok: meter scale, and page.css's zones and ticks on it");

  // The peak line: held, then falling, never below the level.
  const P = p.nextPeak;
  let pk = P(null, -20, 0);
  eq("first", pk, { db: -20, at: 0 });
  pk = P(pk, -30, 1000);
  eq("held", pk, { db: -20, at: 0 });
  pk = P(pk, -30, p.PEAK_HOLD_MS);
  eq("held to the end", pk.db, -20);
  pk = P(pk, -40, p.PEAK_HOLD_MS + 250);
  near("falling", pk.db, -20 - 0.25 * p.PEAK_FALL_DB_PER_S);
  eq("falling flag", pk.falling, true);
  pk = P(pk, -10, 3000);
  eq("a higher level takes over", pk, { db: -10, at: 3000 });
  pk = P(pk, -11, 3000 + p.PEAK_HOLD_MS + 10000);
  eq("falls no lower than the level", pk, { db: -11, at: 3000 + p.PEAK_HOLD_MS + 10000 });
  eq("NaN keeps it", P(pk, NaN, 99999), pk);
  console.log("ok: peak line");

  // The link line from the engine's state.
  const L = p.linkView;
  eq("live", L({ state: "live" }, 0), { key: "connected", text: "Connected", retry: "" });
  eq("connecting", L({ state: "connecting" }, 0).key, "connecting");
  eq("syncing", L({ state: "syncing" }, 0), { key: "connecting", text: "Connected, reading the device", retry: "" });
  eq("waiting", L({ state: "waiting", retryAt: 5200 }, 1000), { key: "lost", text: "Connection lost", retry: "retrying in 5 s" });
  eq("waiting, due", L({ state: "waiting", retryAt: 900 }, 1000).retry, "retrying");
  eq("closed", L({ state: "closed" }, 0).key, "failed");
  eq("nothing", L(undefined, 0).key, "connecting");
  console.log("ok: link line");

  // Refusals as one line.
  const R = p.refusalText;
  eq("out of range", R("the device answered ParameterOutOfRange"), "Not set: outside the device's range.");
  eq("locked", R("the device answered Locked"), "Not set: locked by another controller.");
  eq("other status", R("the device answered SomethingNew"), "Not set: the device answered SomethingNew.");
  eq("engine error", R("the mirror is not live"), "Not set: the mirror is not live.");
  eq("no text", R(undefined), "Not set.");
  eq("a prototype name is not a status", R("the device answered constructor"), "Not set: the device answered constructor.");
  eq("long text cut", R("x".repeat(500)).length, "Not set: ".length + 200 + 1);
  eq("by status", R("any text", "Locked"), "Not set: locked by another controller.");
  eq("an unknown status falls back to the text", R("the device answered Locked", "SomethingNew"), "Not set: locked by another controller.");
  eq("a prototype name is not a status either", R("x", "constructor"), "Not set: x.");
  console.log("ok: refusal text");

  // Strips from a device's objects (the shape of the engine's objects()).
  const amp = [
    { ono: 100, path: "", role: "Root", class: "OcaBlock", owner: 0 },
    { ono: 4096, path: "Ch 1", role: "Ch 1", class: "OcaBlock", owner: 100 },
    { ono: 4097, path: "Ch 1/Gain", role: "Gain", class: "OcaGain", owner: 4096 },
    { ono: 4098, path: "Ch 1/Mute", role: "Mute", class: "OcaMute", owner: 4096 },
    { ono: 4099, path: "Ch 1/Level", role: "Level", class: "OcaLevelSensor", owner: 4096 },
    { ono: 4100, path: "Ch 2", role: "Ch 2", class: "OcaBlock", owner: 100 },
    { ono: 4101, path: "Ch 2/Gain", role: "Gain", class: "OcaGain", owner: 4100 },
    { ono: 4102, path: "Ch 2/Mute", role: "Mute", class: "OcaMute", owner: 4100 },
    { ono: 4103, path: "Ch 2/Level", role: "Level", class: "OcaLevelSensor", owner: 4100 },
    { ono: 4104, path: "Ch 2/Trim", role: "Trim", class: "OcaGain", owner: 4100 },
    { ono: 4105, path: "Master", role: "Master", class: "OcaAudioLevelSensor", owner: 100 },
    { ono: 4106, path: "Name", role: "Name", class: "OcaStringActuator", owner: 100 },
    { ono: 1, path: "", role: "DeviceManager", class: "OcaDeviceManager", owner: 0 },
  ];
  eq("strips", p.stripsFrom(amp), {
    strips: [
      { owner: 4096, name: "Ch 1", gain: 4097, mute: 4098, level: 4099 },
      { owner: 4100, name: "Ch 2", gain: 4101, mute: 4102, level: 4103 },
      { owner: 100, name: "Main", gain: null, mute: null, level: 4105 },
    ],
    total: 3,
  });
  eq("none", p.stripsFrom([]), { strips: [], total: 0 });
  eq("not a list", p.stripsFrom(undefined), { strips: [], total: 0 });
  eq("a class named like a prototype member", p.stripsFrom([{ ono: 5, class: "toString", owner: 100 }]).total, 0);
  const many = [];
  for (let i = 0; i < 40; i++) {
    many.push({ ono: 5000 + 2 * i, path: `B${i}`, class: "OcaBlock", owner: 100 });
    many.push({ ono: 5001 + 2 * i, path: `B${i}/G`, class: "OcaGain", owner: 5000 + 2 * i });
  }
  const capped = p.stripsFrom(many);
  eq("capped", [capped.strips.length, capped.total], [p.MAX_STRIPS, 40]);
  console.log("ok: strips");

  // The control reducer: each write is tied to its answer.
  const C = p.control;
  const S = p.shown;
  const start = () => C(p.NO_CONTROL, { type: "device", value: 0, min: -80, max: 12, current: true });
  let c = p.NO_CONTROL;
  eq("nothing yet", S(c), null);
  c = start();
  eq("device value", [S(c), c.min, c.max, c.current, c.editing], [0, -80, 12, true, null]);

  // Dragging: echoes do not move the control; let go, settle on the
  // device's answer to the last write.
  c = C(c, { type: "edit", value: -3, hold: true, now: 0 });
  c = C(c, { type: "edit", value: -4, hold: true, now: 10 });
  eq("drag", [S(c), c.editing, c.inFlight.value, c.waiting.value], [-4, "drag", -3, -4]);
  c = C(c, { type: "device", value: -3, now: 20 });
  eq("first write accepted, second sent", [S(c), c.inFlight.value, c.waiting, c.device], [-4, -4, null, -3]);
  c = C(c, { type: "release" });
  eq("released, still waiting for -4", [S(c), c.editing], [-4, "settle"]);
  c = C(c, { type: "device", value: -4, now: 30 });
  eq("settled", [S(c), c.editing, c.inFlight], [-4, null, null]);

  // M2: a re-read of the old value does not end a pending write.
  c = C(c, { type: "edit", value: -10, hold: false, now: 100 });
  c = C(c, { type: "device", value: -4, current: true, now: 110 });
  eq("a re-read of the old value", [S(c), c.editing, c.device], [-10, "settle", -4]);
  c = C(c, { type: "device", value: -10, now: 120 });
  eq("its own value ends it", [S(c), c.editing], [-10, null]);

  // M1: a refusal of an older write while a newer one waits is dropped.
  c = C(c, { type: "edit", value: 13, hold: false, now: 200 });
  c = C(c, { type: "edit", value: 11, hold: false, now: 210 });
  eq("two writes", [c.inFlight.value, c.waiting.value], [13, 11]);
  c = C(c, { type: "failed", error: "the device answered ParameterOutOfRange", now: 220 });
  eq("older refusal dropped", [S(c), c.editing, c.error, c.inFlight.value], [11, "settle", "", 11]);
  c = C(c, { type: "device", value: 11, now: 230 });
  eq("the newer accepted", [S(c), c.editing, c.error], [11, null, ""]);
  // While dragging, a refusal of an earlier step is dropped too.
  c = C(c, { type: "edit", value: 5, hold: true, now: 300 });
  c = C(c, { type: "failed", error: "the device answered ParameterOutOfRange", now: 310 });
  eq("drag survives an older refusal", [S(c), c.editing, c.error], [5, "drag", ""]);
  c = C(c, { type: "release" });
  eq("released with nothing pending", [S(c), c.editing], [11, null]);

  // The latest write refused: the error, the device's value again.
  c = C(c, { type: "edit", value: 13, hold: false, now: 400 });
  c = C(c, { type: "failed", error: "the device answered ParameterOutOfRange", now: 410 });
  eq("refused", [S(c), c.editing, c.error], [11, null, "Not set: outside the device's range."]);
  c = C(c, { type: "device", value: 2, now: 420 });
  eq("the error stays over other controllers' values", [S(c), c.error], [2, "Not set: outside the device's range."]);
  // A later write accepted clears it (an edit clears it at once).
  c = C(c, { type: "edit", value: 3, hold: false, now: 430 });
  eq("a new edit clears it", c.error, "");
  c = C(c, { type: "device", value: 3, now: 440 });
  eq("accepted", [S(c), c.error, c.editing], [3, "", null]);

  // A refusal that comes after a newer write was accepted shows nothing.
  c = C(c, { type: "edit", value: 20, hold: false, now: 500 });
  c = C(c, { type: "edit", value: 4, hold: false, now: 510 });
  c = C(c, { type: "device", value: 4, now: 520 });
  eq("newer value seen first", [S(c), c.editing, c.inFlight, c.waiting], [4, null, null, null]);
  c = C(c, { type: "failed", error: "the device answered ParameterOutOfRange", now: 530 });
  eq("late refusal of the older write dropped", [S(c), c.error], [4, ""]);

  // A write equal to the one in flight replaces nothing.
  c = C(c, { type: "edit", value: 6, hold: false, now: 600 });
  c = C(c, { type: "edit", value: 7, hold: false, now: 601 });
  c = C(c, { type: "edit", value: 6, hold: false, now: 602 });
  eq("back to the value in flight", [c.inFlight.value, c.waiting], [6, null]);
  c = C(c, { type: "device", value: 6, now: 610 });
  eq("done", [S(c), c.editing], [6, null]);

  // Refused before it was sent (the engine threw): only that write.
  c = C(c, { type: "edit", value: 8, hold: false, now: 700 });
  c = C(c, { type: "edit", value: 9, hold: false, now: 701 });
  c = C(c, { type: "rejected", error: "the mirror is not live" });
  eq("rejected: the earlier write still pending", [S(c), c.error, c.inFlight.value, c.waiting], [8, "Not set: the mirror is not live.", 8, null]);
  c = C(c, { type: "device", value: 8, now: 710 });
  eq("the earlier write still lands", [S(c), c.editing, c.inFlight], [8, null, null]);
  c = C(c, { type: "edit", value: 10, hold: false, now: 720 });
  c = C(c, { type: "rejected", error: "the mirror is not live" });
  eq("rejected alone: the device's value", [S(c), c.editing, c.inFlight, c.seq], [8, null, null, c.seq]);

  // A device that never reports the asked value (it clamps): the write
  // expires after SETTLE_MS.
  c = C(c, { type: "edit", value: 5.3, hold: false, now: 1000 });
  c = C(c, { type: "device", value: 5, now: 1010 });
  c = C(c, { type: "expire", now: 1000 + p.SETTLE_MS });
  eq("not yet expired", [S(c), c.editing], [5.3, "settle"]);
  c = C(c, { type: "expire", now: 1001 + p.SETTLE_MS });
  eq("expired", [S(c), c.editing, c.inFlight], [5, null, null]);

  // The connection lost: edits end.
  c = C(c, { type: "edit", value: -1, hold: true, now: 2000 });
  c = C(c, { type: "reset" });
  eq("reset", [S(c), c.editing, c.inFlight, c.waiting, c.current], [5, null, null, null, false]);
  c = C(c, { type: "device", value: 1, min: undefined, max: null, current: false });
  eq("min and max kept; stale value", [c.min, c.max, c.current], [-80, 12, false]);
  eq("unknown action", C(c, { type: "nonsense" }), c);
  eq("NO_CONTROL frozen", Object.isFrozen(p.NO_CONTROL), true);
  eq("mute states", [p.MUTED, p.UNMUTED], [1, 2]);
  // Enum values compare exactly.
  let m = C(p.NO_CONTROL, { type: "device", value: 2 });
  m = C(m, { type: "edit", value: 1, hold: false, now: 0 });
  m = C(m, { type: "device", value: 2, now: 1 });
  eq("mute pending over a re-read", S(m), 1);
  m = C(m, { type: "device", value: 1, now: 2 });
  eq("mute done", [S(m), m.editing], [1, null]);
  console.log("ok: control reducer");

  // Device names shown: at most 120 characters, the rest in a title.
  const D = p.displayName;
  eq("short", D("Virtual Amp"), { text: "Virtual Amp", title: "" });
  eq("exactly the bound", D("x".repeat(120)), { text: "x".repeat(120), title: "" });
  eq("long", D("y".repeat(121)), { text: `${"y".repeat(119)}…`, title: "y".repeat(121) });
  const astral = "\u{1f50a}".repeat(130);
  eq("counted by characters, not halves", Array.from(D(astral).text).length, p.MAX_NAME);
  eq("no broken surrogate", D(astral).text.endsWith("\u{1f50a}…"), true);
  eq("not a string", D(undefined), { text: "", title: "" });
  eq("a number", D(42), { text: "42", title: "" });
  console.log("ok: display names");

  console.log(`PASS (${checks} checks)`);
})().catch((e) => fail((e && e.stack) || e));
