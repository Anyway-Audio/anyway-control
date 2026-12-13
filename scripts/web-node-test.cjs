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
    socket.on("data", (b) => { engine.receive(id, b, now()); drive(); });
    socket.on("close", () => { engine.closed(id, now()); drive(); });
    socket.on("error", () => {});
  }
  const out = engine.transmit();
  if (out.length && sock && sock.socket.readyState === "open") sock.socket.write(out);
  for (const c of engine.takeChanges()) changes.push(c);
  clearTimeout(timer);
  const due = engine.nextDeadline();
  if (due !== undefined) {
    timer = setTimeout(() => { engine.handleTimeout(now()); drive(); }, Math.max(0, due - now()));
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

  // Many engines in one instance.
  const more = Array.from({ length: 8 }, () => new Engine(now(), {}));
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
