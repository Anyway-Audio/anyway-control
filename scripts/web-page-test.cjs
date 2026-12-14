// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// The pure part of the virtual amplifier's control page, under Node:
//   node scripts/web-page-test.cjs
// It imports the page's own module (crates/aes70-net/examples/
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

const dir = path.resolve(__dirname, "../crates/aes70-net/examples/virtual-amp-page");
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

  // The control reducer.
  const C = p.control;
  const S = p.shown;
  let c = p.NO_CONTROL;
  eq("nothing yet", S(c), null);
  c = C(c, { type: "device", value: 0, min: -80, max: 12, current: true });
  eq("device value", [S(c), c.min, c.max, c.current], [0, -80, 12, true]);
  // Dragging: the device's echoes do not move the control.
  c = C(c, { type: "edit", value: -3, hold: true });
  eq("drag shows the asked value", [S(c), c.editing], [-3, "drag"]);
  c = C(c, { type: "device", value: -1.5 });
  eq("an echo while dragging", [S(c), c.device, c.min], [-3, -1.5, -80]);
  c = C(c, { type: "release" });
  eq("released: settling", [S(c), c.editing], [-3, "settle"]);
  c = C(c, { type: "device", value: -3 });
  eq("settled on the device's value", [S(c), c.editing], [-3, null]);
  // A one-shot write (a nudge, the mute) refused: back to the device's value.
  c = C(c, { type: "edit", value: 13, hold: false });
  eq("nudge past the end", [S(c), c.editing], [13, "settle"]);
  c = C(c, { type: "failed", error: "the device answered ParameterOutOfRange" });
  eq("refused", [S(c), c.editing, c.error], [-3, null, "Not set: outside the device's range."]);
  c = C(c, { type: "device", value: -2 });
  eq("the error stays over device values", [S(c), c.error], [-2, "Not set: outside the device's range."]);
  c = C(c, { type: "edit", value: -4, hold: true });
  eq("a new edit clears it", c.error, "");
  c = C(c, { type: "reset" });
  eq("connection lost", [S(c), c.editing, c.current], [-2, null, false]);
  c = C(c, { type: "release" });
  eq("release without a drag", c.editing, null);
  c = C(c, { type: "device", value: 1, min: undefined, max: null, current: false });
  eq("min and max kept; stale value", [c.min, c.max, c.current], [-80, 12, false]);
  eq("unknown action", C(c, { type: "nonsense" }), c);
  eq("NO_CONTROL frozen", Object.isFrozen(p.NO_CONTROL), true);
  eq("mute states", [p.MUTED, p.UNMUTED], [1, 2]);
  console.log("ok: control reducer");

  console.log(`PASS (${checks} checks)`);
})().catch((e) => fail((e && e.stack) || e));
