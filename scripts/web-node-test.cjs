// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

// Drives anyway-control-web's wasm Engine from Node against a real device over
// WebSocket, with Node's built-in WebSocket (global since Node 22.0.0):
//   node scripts/web-node-test.cjs <pkg dir (wasm-bindgen --target nodejs)> <ws url>
// Node is the page's script here: it opens a WebSocket when the engine asks
// (offering the subprotocol AES70-OCP.1, which the device echoes), moves
// bytes, keeps one timer per engine, and reads the changes. Every AES70 rule
// runs in the wasm. Node's WebSocket sends no Origin header (seen once by hand, on
// Node 22.23.4, with a raw TCP server printing the request; nothing here
// checks it, but the device accepts an upgrade without one, so this passes). Exits 0
// when every check passes. Only the device's address is used: 127.0.0.1.
"use strict";
const path = require("node:path");
const { performance } = require("node:perf_hooks");
const [pkgDir, url] = process.argv.slice(2);
const { Engine } = require(path.resolve(pkgDir, "anyway_control_web.js"));

const now = () => performance.now();
const fail = (msg) => {
  console.error(`FAIL: ${msg}`);
  process.exit(1);
};
if (typeof WebSocket !== "function") fail(`no global WebSocket in Node ${process.version}: Node 22 or newer is needed`);
const deadline = setTimeout(() => fail("timed out after 20 s"), 20_000);
// setTimeout fires at once for a delay past 2^31 - 1 ms: clamp it.
const MAX_DELAY = 2147483647;
// The device closes a WebSocket that sends a message over 64 KiB.
const MAX_MESSAGE = 64 * 1024;

// One engine and the page's loop around it: its WebSocket, its timer, the
// changes it has given, the waiters for a condition.
function makePage() {
  const engine = new Engine(now(), { seed: Math.floor(Math.random() * 2 ** 32) });
  const page = { engine, sock: null, received: 0, changes: [] };
  let timer = null;
  let waiters = [];

  // The page's loop, after every call into the engine.
  function drive() {
    const want = engine.transport();
    if (page.sock && page.sock.id !== want) {
      page.sock.socket.close();
      page.sock = null;
    }
    if (want !== undefined && !page.sock) {
      const id = want;
      const socket = new WebSocket(url, "AES70-OCP.1");
      socket.binaryType = "arraybuffer";
      page.sock = { id, socket };
      socket.onopen = () => { engine.opened(id, now()); drive(); };
      // Every other message as an ArrayBuffer (what a WebSocket with
      // binaryType "arraybuffer" gives), the rest as a Uint8Array.
      socket.onmessage = (ev) => {
        const bytes = page.received++ % 2 ? new Uint8Array(ev.data) : ev.data;
        engine.receive(id, bytes, now());
        drive();
      };
      socket.onclose = () => { engine.closed(id, now()); drive(); };
      socket.onerror = () => {};
    }
    const out = engine.transmit();
    if (out.length && page.sock && page.sock.socket.readyState === WebSocket.OPEN) {
      for (let at = 0; at < out.length; at += MAX_MESSAGE) page.sock.socket.send(out.subarray(at, at + MAX_MESSAGE));
    }
    for (const c of engine.takeChanges()) page.changes.push(c);
    clearTimeout(timer);
    const due = engine.nextDeadline();
    if (due !== undefined) {
      timer = setTimeout(() => { engine.handleTimeout(now()); drive(); }, Math.min(Math.max(0, due - now()), MAX_DELAY));
    }
    waiters = waiters.filter((w) => !w());
  }

  // Resolves when check() is true after some drive().
  page.until = (what, check) => new Promise((resolve) => {
    const w = () => { if (check()) { resolve(); return true; } return false; };
    if (!w()) waiters.push(w);
  }).then(() => console.log(`ok: ${what}`));
  page.drive = drive;
  page.changeOf = (pred) => page.changes.find(pred);
  page.stop = () => clearTimeout(timer);
  return page;
}

// f throws an Error whose message includes `part`.
function throws(what, f, part) {
  try {
    f();
  } catch (e) {
    if (part && !String(e.message).includes(part)) fail(`${what}: threw "${e.message}"`);
    return;
  }
  fail(`${what} did not throw`);
}

const page = makePage();
const { engine, changes, drive, until, changeOf } = page;

(async () => {
  drive();
  await until("live", () => engine.state().state === "live");
  const id = engine.identity();
  if (id.name !== "Virtual Amp") fail(`identity ${JSON.stringify(id)}`);
  console.log(`ok: identity ${JSON.stringify(id)}`);
  const gain = engine.find("Ch 1/Gain");
  const level = engine.find("Ch 1/Level");
  const objects = engine.objects();
  if (!objects.some((o) => o.ono === gain && o.path === "Ch 1/Gain" && o.class === "OcaGain")) {
    fail(`objects ${JSON.stringify(objects)}`);
  }
  console.log(`ok: ${objects.length} objects; Ch 1/Gain is ${gain}, Ch 1/Level ${level}`);

  // The mirror: watch, write, see the change.
  engine.watch(gain, now()); drive();
  await until("gain watched", () => engine.object(gain).watched && engine.value(gain, "Gain").state === "current");
  engine.set(gain, "Gain", -6, now()); drive();
  await until("gain -6 dB seen", () => changeOf((c) => c.type === "property" && c.ono === gain && c.value === -6));

  // The control page's assumptions about this device, with its own module
  // (crates/anyway-control-net/examples/virtual-amp-page/page.mjs): the strips it
  // finds, the values it reads, the text of a refused write.
  const pageModule = path.resolve(__dirname, "../crates/anyway-control-net/examples/virtual-amp-page/page.mjs");
  const ui = await import(require("node:url").pathToFileURL(pageModule).href);
  const found = ui.stripsFrom(engine.objects());
  const want = ["Ch 1", "Ch 2"].map((name) => ({
    owner: engine.object(engine.find(`${name}/Gain`)).owner,
    name,
    gain: engine.find(`${name}/Gain`),
    mute: engine.find(`${name}/Mute`),
    level: engine.find(`${name}/Level`),
  }));
  if (JSON.stringify(found) !== JSON.stringify({ strips: want, total: 2 })) fail(`page strips ${JSON.stringify(found)}`);
  const mute = engine.find("Ch 1/Mute");
  engine.watch(mute, now());
  engine.watch(level, now()); drive();
  await until("page: mute and level read", () =>
    engine.value(mute, ui.PROPERTIES.mute).state === "current" && engine.value(level, ui.PROPERTIES.level).state === "current");
  const m = engine.value(mute, ui.PROPERTIES.mute);
  if (m.value !== ui.UNMUTED) fail(`mute ${JSON.stringify(m)}`);
  const lv = engine.value(level, ui.PROPERTIES.level);
  if (typeof lv.value !== "number") fail(`level ${JSON.stringify(lv)}`);
  const g = engine.value(gain, ui.PROPERTIES.gain);
  if (g.min !== -80 || g.max !== 12) fail(`gain range ${JSON.stringify(g)}`);
  engine.set(gain, ui.PROPERTIES.gain, 13, now()); drive();
  await until("page: a gain past the device's range refused", () =>
    changeOf((c) => c.type === "writeFailed" && c.ono === gain && c.property === ui.PROPERTIES.gain));
  const refused = changeOf((c) => c.type === "writeFailed" && c.ono === gain);
  if (ui.refusalText(refused.error) !== "Not set: outside the device's range.") fail(`refusal ${JSON.stringify(refused)}`);
  if (refused.errorKind !== "status" || refused.status !== "ParameterOutOfRange") fail(`structured refusal ${JSON.stringify(refused)}`);
  if (ui.refusalText("", refused.status) !== "Not set: outside the device's range.") fail(`refusal by status ${JSON.stringify(refused)}`);
  if (engine.value(gain, "Gain").value !== -6) fail("a refused write changed the value");
  engine.set(mute, ui.PROPERTIES.mute, ui.MUTED, now()); drive();
  await until("page: muted", () =>
    changeOf((c) => c.type === "property" && c.ono === mute && c.property === ui.PROPERTIES.mute && c.value === ui.MUTED));
  engine.set(mute, ui.PROPERTIES.mute, ui.UNMUTED, now()); drive();
  await until("page: unmuted", () => engine.value(mute, ui.PROPERTIES.mute).value === ui.UNMUTED);
  engine.unwatch(mute, now()); drive();
  console.log("ok: the page's strips, values and refusal text match the device");

  // A read and a call, answered.
  const r = engine.read(gain, "Gain", now());
  const c = engine.call(gain, "SetGain", [0], now()); drive();
  await until("read and call answered", () =>
    changeOf((x) => x.type === "answer" && x.request === r) && changeOf((x) => x.type === "answer" && x.request === c));
  const ra = changeOf((x) => x.type === "answer" && x.request === r);
  if (!ra.ok || ra.value !== -6 || ra.min !== -80) fail(`read answer ${JSON.stringify(ra)}`);
  let threw = false;
  try { engine.set(gain, "Gain", "loud", now()); } catch (e) { threw = String(e.message).includes("expected a number"); }
  if (!threw) fail("a bad value did not throw");
  console.log("ok: a bad value throws");

  // Bad numbers throw, where JavaScript would wrap them into another.
  const sid = page.sock.id;
  const t = now();
  const none = new Uint8Array(0);
  for (const n of [-1, 1.9, NaN, Infinity, -Infinity, 2 ** 32 + 1000]) {
    throws(`setKeepAlive(${n})`, () => engine.setKeepAlive(n, t));
    throws(`opened(${n})`, () => engine.opened(n, t));
    throws(`receive(${n})`, () => engine.receive(n, none, t));
    throws(`closed(${n})`, () => engine.closed(n, t));
    throws(`object(${n})`, () => engine.object(n));
    throws(`class(${n})`, () => engine.class(n));
    throws(`watch(${n})`, () => engine.watch(n, t));
    throws(`unwatch(${n})`, () => engine.unwatch(n, t));
    throws(`value(${n})`, () => engine.value(n, "Gain"));
    throws(`set(${n})`, () => engine.set(n, "Gain", 0, t));
    throws(`read(${n})`, () => engine.read(n, "Gain", t));
    throws(`call(${n})`, () => engine.call(n, "GetGain", [], t));
    throws(`callRaw ono ${n}`, () => engine.callRaw(n, 4, 1, 0, none, t));
    throws(`callRaw level ${n}`, () => engine.callRaw(gain, n, 1, 0, none, t));
    throws(`callRaw index ${n}`, () => engine.callRaw(gain, 4, n, 0, none, t));
    throws(`callRaw count ${n}`, () => engine.callRaw(gain, 4, 1, n, none, t));
    throws(`subscribe(${n})`, () => engine.subscribe(n, "1.1", t));
    throws(`unsubscribe(${n})`, () => engine.unsubscribe(n, "1.1", t));
  }
  for (const n of [-1, NaN, Infinity]) {
    throws(`handleTimeout(${n})`, () => engine.handleTimeout(n), "now");
    throws(`retryNow(${n})`, () => engine.retryNow(n), "now");
    throws(`watchAll(${n})`, () => engine.watchAll(n), "now");
    throws(`close(${n})`, () => engine.close(n), "now");
    throws(`new Engine(${n})`, () => new Engine(n, {}), "now");
  }
  throws("setKeepAlive(-1)", () => engine.setKeepAlive(-1, t), "negative");
  throws("setKeepAlive(1.9)", () => engine.setKeepAlive(1.9, t), "not a whole number");
  throws("set(2**32+4097)", () => engine.set(2 ** 32 + 4097, "Gain", 0, t), "more than 4294967295");
  throws("callRaw level 65540", () => engine.callRaw(gain, 65540, 1, 0, none, t), "more than 65535");
  throws("callRaw count 256", () => engine.callRaw(gain, 4, 1, 256, none, t), "more than 255");
  throws("receive of an array", () => engine.receive(sid, [1, 2, 3], t), "Uint8Array or an ArrayBuffer");
  throws("receive of a string", () => engine.receive(sid, "x", t), "Uint8Array or an ArrayBuffer");
  throws("callRaw of an array", () => engine.callRaw(gain, 4, 1, 0, [1], t), "Uint8Array or an ArrayBuffer");
  throws("seed 1.5", () => new Engine(t, { seed: 1.5 }), "seed");
  // Not numbers at all: JavaScript would make them 0, 5, 0, 1, 0, NaN.
  const notNumbers = [null, undefined, "5", "", true, [], {}, new Number(5)];
  for (const v of notNumbers) {
    const n = JSON.stringify(v) ?? String(v);
    throws(`setKeepAlive(${n})`, () => engine.setKeepAlive(v, t), "ms");
    throws(`setKeepAlive now ${n}`, () => engine.setKeepAlive(1000, v), "now");
    throws(`opened(${n})`, () => engine.opened(v, t), "transport");
    throws(`opened now ${n}`, () => engine.opened(sid, v), "now");
    throws(`receive(${n})`, () => engine.receive(v, none, t), "transport");
    throws(`receive now ${n}`, () => engine.receive(sid, none, v), "now");
    throws(`closed(${n})`, () => engine.closed(v, t), "transport");
    throws(`closed now ${n}`, () => engine.closed(sid, v), "now");
    throws(`handleTimeout(${n})`, () => engine.handleTimeout(v), "now");
    throws(`retryNow(${n})`, () => engine.retryNow(v), "now");
    throws(`close(${n})`, () => engine.close(v), "now");
    throws(`object(${n})`, () => engine.object(v), "ono");
    throws(`class(${n})`, () => engine.class(v), "ono");
    throws(`watch(${n})`, () => engine.watch(v, t), "ono");
    throws(`watch now ${n}`, () => engine.watch(gain, v), "now");
    throws(`unwatch(${n})`, () => engine.unwatch(v, t), "ono");
    throws(`unwatch now ${n}`, () => engine.unwatch(gain, v), "now");
    throws(`watchAll(${n})`, () => engine.watchAll(v), "now");
    throws(`value(${n})`, () => engine.value(v, "Gain"), "ono");
    throws(`set(${n})`, () => engine.set(v, "Gain", 0, t), "ono");
    throws(`set now ${n}`, () => engine.set(gain, "Gain", 0, v), "now");
    throws(`read(${n})`, () => engine.read(v, "Gain", t), "ono");
    throws(`read now ${n}`, () => engine.read(gain, "Gain", v), "now");
    throws(`call(${n})`, () => engine.call(v, "GetGain", [], t), "ono");
    throws(`call now ${n}`, () => engine.call(gain, "GetGain", [], v), "now");
    throws(`callRaw ono ${n}`, () => engine.callRaw(v, 4, 1, 0, none, t), "ono");
    throws(`callRaw level ${n}`, () => engine.callRaw(gain, v, 1, 0, none, t), "level");
    throws(`callRaw index ${n}`, () => engine.callRaw(gain, 4, v, 0, none, t), "index");
    throws(`callRaw count ${n}`, () => engine.callRaw(gain, 4, 1, v, none, t), "paramCount");
    throws(`callRaw now ${n}`, () => engine.callRaw(gain, 4, 1, 0, none, v), "now");
    throws(`subscribe(${n})`, () => engine.subscribe(v, "1.1", t), "ono");
    throws(`subscribe now ${n}`, () => engine.subscribe(gain, "1.1", v), "now");
    throws(`unsubscribe(${n})`, () => engine.unsubscribe(v, "1.1", t), "ono");
    throws(`unsubscribe now ${n}`, () => engine.unsubscribe(gain, "1.1", v), "now");
    throws(`new Engine(${n})`, () => new Engine(v, {}), "now");
  }
  // Sizes past the module's usize (32 bits) are refused, not cut to 0.
  for (const key of ["maxEvents", "maxObjects", "maxTotalBytes", "maxChanges"]) {
    throws(`${key} 2^32`, () => new Engine(t, { [key]: 2 ** 32 }), key);
  }
  const small = new Engine(t, { maxEvents: 2 ** 32 - 1, maxChanges: 16 });
  small.close(t);
  if (engine.state().state !== "live" || engine.state().keepAliveMs !== 1000) {
    fail(`a bad number changed something: ${JSON.stringify(engine.state())}`);
  }
  console.log("ok: bad numbers and bytes throw, and change nothing");
  if (page.received < 4) fail(`only ${page.received} messages`);
  console.log(`ok: ${page.received} messages received, every other one as an ArrayBuffer`);

  // A raw call, its parameters as a Uint8Array and as an ArrayBuffer.
  const raw1 = engine.callRaw(gain, 4, 1, 0, none, now());
  const raw2 = engine.callRaw(gain, 4, 1, 0, new ArrayBuffer(0), now()); drive();
  await until("raw calls answered", () =>
    [raw1, raw2].every((q) => changeOf((x) => x.type === "answer" && x.request === q && x.ok && x.paramCount === 3)));

  // A subscription: the meter moves ten times a second.
  engine.subscribe(level, "PropertyChanged", now()); drive();
  await until("five level notifications", () =>
    changes.filter((x) => x.type === "notification" && x.ono === level && x.property === "Reading").length >= 5);

  // A second connection (its own engine over its own WebSocket) writes the
  // gain; the first, which watches it, is told.
  const other = makePage();
  other.drive();
  await other.until("second connection live", () => other.engine.state().state === "live");
  if (other.engine.identity().name !== "Virtual Amp") fail(`second identity ${JSON.stringify(other.engine.identity())}`);
  if (other.engine.find("Ch 1/Gain") !== gain) fail("second connection: another object number");
  other.engine.watch(gain, now()); other.drive();
  await other.until("second: gain watched", () => other.engine.value(gain, "Gain").state === "current");
  other.engine.set(gain, "Gain", -12, now()); other.drive();
  await until("the first connection is told of -12 dB, written by the second", () =>
    changeOf((c) => c.type === "property" && c.ono === gain && c.value === -12));
  if (engine.value(gain, "Gain").value !== -12) fail(`first connection's value ${JSON.stringify(engine.value(gain, "Gain"))}`);
  other.engine.close(now()); other.drive();
  if (other.engine.state().state !== "closed") fail("second connection not closed");
  other.stop();

  // The socket is closed: waiting, then live again by itself, the watch kept.
  const before = changes.length;
  page.sock.socket.close();
  await until("waiting after the loss", () => engine.state().state === "waiting");
  await until("live again", () => engine.state().state === "live");
  await until("notifications again", () =>
    changes.slice(before).some((x) => x.type === "notification" && x.ono === level));
  if (!engine.object(gain).watched) fail("the watch was lost");

  // Many engines in one instance, seeded by crypto.getRandomValues: made
  // and failed at the same moment, they retry at different moments.
  const t0 = Math.floor(now());
  const more = Array.from({ length: 8 }, () => new Engine(t0, { connectTimeoutMs: 1 }));
  for (const e of more) e.handleTimeout(t0 + 1);
  const retries = new Set(more.map((e) => e.state().retryAt));
  if (more.some((e) => e.state().state !== "waiting") || retries.size < 2) {
    fail(`default seeds: ${JSON.stringify(more.map((e) => e.state()))}`);
  }
  console.log(`ok: eight engines with default seeds retry at ${retries.size} different times`);
  // Without crypto.getRandomValues (throwing, then no crypto at all), the
  // seed comes from Math.random: still different.
  const realCrypto = Object.getOwnPropertyDescriptor(globalThis, "crypto");
  const fallbacks = [
    () => Object.defineProperty(globalThis, "crypto", {
      value: { getRandomValues() { throw new Error("no entropy"); } }, configurable: true,
    }),
    () => Object.defineProperty(globalThis, "crypto", { value: undefined, configurable: true }),
  ];
  for (const [i, without] of fallbacks.entries()) {
    without();
    const es = Array.from({ length: 8 }, () => new Engine(t0, { connectTimeoutMs: 1 }));
    Object.defineProperty(globalThis, "crypto", realCrypto);
    for (const e of es) e.handleTimeout(t0 + 1);
    const at = new Set(es.map((e) => e.state().retryAt));
    if (at.size < 2) fail(`Math.random fallback ${i}: ${[...at]}`);
    for (const e of es) e.close(now());
    console.log(`ok: fallback ${i}: eight engines retry at ${at.size} different times`);
  }
  for (const e of more) e.close(now());
  if (more.some((e) => e.state().state !== "closed")) fail("close");
  console.log("ok: eight more engines made and closed");

  engine.close(now()); drive();
  if (engine.state().state !== "closed") fail("not closed");
  console.log("ok: closed");
  clearTimeout(deadline);
  page.stop();
  console.log("PASS");
  process.exit(0);
})().catch((e) => fail(e && e.stack || e));
