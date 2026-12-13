// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Drives aes70-web's wasm Engine from Node against a real device over TCP:
//   node scripts/web-node-test.cjs <pkg dir (wasm-bindgen --target nodejs)> <port>
// Node is the page's script here: it opens a socket when the engine asks
// (TCP, as the device has no WebSocket listener yet; the engine sees bytes
// either way), moves bytes, keeps one timer, and reads the changes. Every
// AES70 rule runs in the wasm. Exits 0 when every check passes.
"use strict";
const net = require("node:net");
const path = require("node:path");
const { performance } = require("node:perf_hooks");
const [pkgDir, port] = process.argv.slice(2);
const { Engine } = require(path.resolve(pkgDir, "aes70_web.js"));

const now = () => performance.now();
const fail = (msg) => {
  console.error(`FAIL: ${msg}`);
  process.exit(1);
};
const deadline = setTimeout(() => fail("timed out after 20 s"), 20_000);

const engine = new Engine(now(), { seed: Math.floor(Math.random() * 2 ** 32) });
let sock = null; // { id, socket }
let timer = null;
const changes = [];
let waiters = [];
let received = 0;
// setTimeout fires at once for a delay past 2^31 - 1 ms: clamp it.
const MAX_DELAY = 2147483647;

// The page's loop, after every call into the engine.
function drive() {
  const want = engine.transport();
  if (sock && sock.id !== want) {
    sock.socket.destroy();
    sock = null;
  }
  if (want !== undefined && !sock) {
    const id = want;
    const socket = net.connect(Number(port), "127.0.0.1");
    sock = { id, socket };
    socket.on("connect", () => { engine.opened(id, now()); drive(); });
    // Every other message as an ArrayBuffer (what a WebSocket with
    // binaryType "arraybuffer" gives), the rest as a Buffer (a Uint8Array).
    socket.on("data", (b) => {
      const bytes = received++ % 2 ? b.buffer.slice(b.byteOffset, b.byteOffset + b.length) : b;
      engine.receive(id, bytes, now());
      drive();
    });
    socket.on("close", () => { engine.closed(id, now()); drive(); });
    socket.on("error", () => {});
  }
  const out = engine.transmit();
  if (out.length && sock && sock.socket.readyState === "open") sock.socket.write(out);
  for (const c of engine.takeChanges()) changes.push(c);
  clearTimeout(timer);
  const due = engine.nextDeadline();
  if (due !== undefined) {
    timer = setTimeout(() => { engine.handleTimeout(now()); drive(); }, Math.min(Math.max(0, due - now()), MAX_DELAY));
  }
  waiters = waiters.filter((w) => !w());
}

// Resolves when check() is true after some drive().
function until(what, check) {
  return new Promise((resolve) => {
    const w = () => { if (check()) { resolve(); return true; } return false; };
    if (!w()) waiters.push(w);
  }).then(() => console.log(`ok: ${what}`));
}

const changeOf = (pred) => changes.find(pred);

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
  const sid = sock.id;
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
  if (engine.state().state !== "live" || engine.state().keepAliveMs !== 1000) {
    fail(`a bad number changed something: ${JSON.stringify(engine.state())}`);
  }
  console.log("ok: bad numbers and bytes throw, and change nothing");
  if (received < 4) fail(`only ${received} messages`);
  console.log(`ok: ${received} messages received, every other one as an ArrayBuffer`);

  // A raw call, its parameters as a Uint8Array and as an ArrayBuffer.
  const raw1 = engine.callRaw(gain, 4, 1, 0, none, now());
  const raw2 = engine.callRaw(gain, 4, 1, 0, new ArrayBuffer(0), now()); drive();
  await until("raw calls answered", () =>
    [raw1, raw2].every((q) => changeOf((x) => x.type === "answer" && x.request === q && x.ok && x.paramCount === 3)));

  // A subscription: the meter moves ten times a second.
  engine.subscribe(level, "PropertyChanged", now()); drive();
  await until("five level notifications", () =>
    changes.filter((x) => x.type === "notification" && x.ono === level && x.property === "Reading").length >= 5);

  // The socket dies: waiting, then live again by itself, the watch kept.
  const before = changes.length;
  sock.socket.destroy();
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
  for (const e of more) e.close(now());
  if (more.some((e) => e.state().state !== "closed")) fail("close");
  console.log("ok: eight more engines made and closed");

  engine.close(now()); drive();
  if (engine.state().state !== "closed") fail("not closed");
  console.log("ok: closed");
  clearTimeout(deadline);
  clearTimeout(timer);
  console.log("PASS");
  process.exit(0);
})().catch((e) => fail(e && e.stack || e));
