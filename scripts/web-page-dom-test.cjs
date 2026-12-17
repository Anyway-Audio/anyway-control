// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// Runs the control page's browser part under Node against a real device,
// in a stand-in DOM made here from the page's own index.html:
//   node scripts/web-page-dom-test.cjs <page dir (scripts/web-page.sh)> <host:port> <desktop|phone>
//   node scripts/web-page-dom-test.cjs <page dir> <host:port> restart <pid of virtual-amp> <virtual-amp executable>
// NOT a browser: there is no layout, no CSS, no Content-Security-Policy, no
// rendering, and the stand-in elements only hold what the page sets on
// them. What it shows: the page's script runs without an error, finds the
// two strips, shows the identity and the link state, moves the meters,
// writes a gain and a mute through its controls, shows a refused write and
// returns the control to the device's value, follows a lost socket to
// "Connection lost" and back to "Connected", and on a phone (a coarse
// pointer, a 390 x 844 screen) shows the view-only line and disables every
// control. The glue's wasm is fetched from the page directory by a stand-in
// fetch for file: URLs. Only 127.0.0.1 is used. Exits 0 when every check
// passes.
//
// The mode restart (gate M-B-19) is another run: the device's process is
// killed with SIGKILL (no goodbye on the wire) and a new one started on the
// same web address, its gain back at 0 dB. The page must say "Connection
// lost" with its controls disabled and its strips stale, then "Connected"
// with the new device's values (not the dead one's), its meters moving
// again (the subscriptions made again) and its controls writing.
"use strict";
const fs = require("node:fs");
const path = require("node:path");
const { pathToFileURL, fileURLToPath } = require("node:url");
const [pageDir, host, mode, ampPid, ampBin] = process.argv.slice(2);
const fail = (msg) => {
  console.error(`FAIL (${mode}): ${msg}`);
  process.exit(1);
};
if (!pageDir || !/^127\.0\.0\.1:[0-9]+$/.test(host || "") || !["desktop", "phone", "restart"].includes(mode) || (mode === "restart" && !(/^[0-9]+$/.test(ampPid || "") && ampBin))) {
  fail("usage: web-page-dom-test.cjs <page dir> 127.0.0.1:<port> <desktop|phone> | restart <amp pid> <virtual-amp>");
}
const deadline = setTimeout(() => fail("timed out"), mode === "restart" ? 90_000 : 30_000);

// --- a stand-in DOM, from index.html

const VOID = new Set(["meta", "link", "input", "br", "hr", "img"]);
class El {
  constructor(tag, attrs) {
    this.tagName = tag.toUpperCase();
    this.attrs = { ...attrs };
    this.children = [];
    this.parentElement = null;
    this.listeners = {};
    this.style = {};
    this.dataset = {};
    this.text = "";
    this.hidden = "hidden" in attrs;
    this.disabled = "disabled" in attrs;
    this.id = attrs.id || "";
    this.value = attrs.value || "";
    this.min = attrs.min || "";
    this.max = attrs.max || "";
    this.htmlFor = attrs.for || "";
    this.classes = new Set((attrs.class || "").split(/\s+/).filter(Boolean));
    for (const [k, v] of Object.entries(attrs)) {
      if (k.startsWith("data-")) this.dataset[k.slice(5)] = v;
    }
    const el = this;
    this.classList = {
      add: (c) => el.classes.add(c),
      remove: (c) => el.classes.delete(c),
      contains: (c) => el.classes.has(c),
      toggle: (c, force) => {
        const on = force === undefined ? !el.classes.has(c) : force;
        if (on) el.classes.add(c);
        else el.classes.delete(c);
        return on;
      },
    };
  }
  get textContent() {
    return this.text + this.children.map((c) => c.textContent).join("");
  }
  set textContent(v) {
    this.children = [];
    this.text = String(v);
  }
  get firstElementChild() {
    return this.children[0] || null;
  }
  setAttribute(k, v) {
    if (k === "style") fail("setAttribute(style)");
    this.attrs[k] = String(v);
  }
  removeAttribute(k) {
    delete this.attrs[k];
  }
  getAttribute(k) {
    return k in this.attrs ? this.attrs[k] : null;
  }
  addEventListener(type, f) {
    (this.listeners[type] ||= []).push(f);
  }
  dispatch(type) {
    for (const f of this.listeners[type] || []) f({ type, target: this });
  }
  append(...cs) {
    for (const c of cs) {
      c.parentElement = this;
      this.children.push(c);
    }
  }
  replaceChildren(...cs) {
    this.children = [];
    this.append(...cs);
  }
  *walk() {
    yield this;
    for (const c of this.children) yield* c.walk();
  }
  querySelector(sel) {
    if (!/^\.[a-z0-9-]+$/.test(sel)) fail(`querySelector("${sel}"): only .class here`);
    for (const e of this.walk()) if (e !== this && e.classes.has(sel.slice(1))) return e;
    return null;
  }
  cloneNode() {
    const copy = new El(this.tagName.toLowerCase(), this.attrs);
    copy.text = this.text;
    for (const c of this.children) copy.append(c.cloneNode(true));
    return copy;
  }
}

function parse(html) {
  const root = new El("root", {});
  let at = root;
  const re = /<!--[\s\S]*?-->|<!doctype[^>]*>|<\/([a-z0-9]+)\s*>|<([a-z0-9]+)((?:\s+[a-z-]+(?:="[^"]*")?)*)\s*>|([^<]+)/gi;
  for (const m of html.matchAll(re)) {
    if (m[1]) {
      if (at.tagName !== m[1].toUpperCase()) fail(`index.html: </${m[1]}> closes <${at.tagName.toLowerCase()}>`);
      at = at.parentElement;
    } else if (m[2]) {
      const attrs = {};
      for (const a of m[3].matchAll(/([a-z-]+)(?:="([^"]*)")?/gi)) attrs[a[1]] = a[2] ?? "";
      const el = new El(m[2], attrs);
      at.append(el);
      if (!VOID.has(m[2].toLowerCase())) at = el;
    } else if (m[4] && m[4].trim()) {
      at.text += m[4].trim();
    }
  }
  if (at !== root) fail("index.html: an element is not closed");
  for (const e of root.walk()) {
    if (e.tagName === "TEMPLATE") e.content = { firstElementChild: e.children[0] };
  }
  return root;
}

const tree = parse(fs.readFileSync(path.join(pageDir, "index.html"), "utf8"));
const byId = (id) => {
  for (const e of tree.walk()) if (e.id === id) return e;
  return null;
};
const docListeners = {};
globalThis.document = {
  hidden: false,
  title: "",
  getElementById: byId,
  addEventListener: (t, f) => (docListeners[t] ||= []).push(f),
};
const phone = mode === "phone";
globalThis.window = {
  matchMedia: (q) => {
    if (q !== "(pointer: coarse)") fail(`matchMedia(${q})`);
    return { matches: phone, addEventListener() {} };
  },
};
globalThis.screen = phone ? { width: 390, height: 844 } : { width: 1440, height: 900 };
globalThis.location = { host };
globalThis.requestAnimationFrame = (f) => setTimeout(() => f(performance.now()), 16);
// The sockets the page opens, so that one can be closed.
const sockets = [];
const RealWebSocket = WebSocket;
globalThis.WebSocket = class extends RealWebSocket {
  constructor(url, protocols) {
    if (url !== `ws://${host}/`) fail(`the page opened ${url}`);
    super(url, protocols);
    sockets.push(this);
  }
  // Each OCA message the page sends, by PDU type (the byte after the
  // sync byte, version and size: 0 Command, 1 Command with response
  // wanted, 4 keep-alive).
  send(data) {
    const b = new Uint8Array(data instanceof ArrayBuffer ? data : data.buffer || data);
    sent.push(b.length > 7 && b[0] === 0x3b ? b[7] : -1);
    super.send(data);
  }
};
const sent = [];
// The glue fetches its wasm next to it.
const pageReal = fs.realpathSync(pageDir);
const realFetch = globalThis.fetch;
globalThis.fetch = async (what) => {
  const url = String(what);
  if (!url.startsWith("file:")) return realFetch(what);
  const file = fileURLToPath(url);
  // Both sides resolved the same way: Node's module URLs follow symbolic
  // links (macOS: /var is /private/var), the directory given may not.
  if (fs.realpathSync(path.dirname(file)) !== pageReal) fail(`fetch of ${url}`);
  return new Response(fs.readFileSync(file), { headers: { "Content-Type": "application/wasm" } });
};
const errors = [];
process.on("uncaughtException", (e) => errors.push(e));

// --- checks

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(what, check, ms = 10_000) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (errors.length) fail(`${what}: ${errors[0] && errors[0].stack}`);
    if (check()) {
      console.log(`ok (${mode}): ${what}`);
      return;
    }
    await sleep(20);
  }
  fail(`${what}: not within ${ms} ms`);
}
const strips = () => byId("strips").children;
const part = (i, cls) => strips()[i].querySelector(cls);
const linkText = () => byId("link-text").textContent;

(async () => {
  await import(pathToFileURL(path.join(pageDir, "page.mjs")).href);
  await until("connected", () => linkText() === "Connected" && byId("link").dataset.state === "connected");
  await until("identity shown", () => byId("device-name").textContent === "Virtual Amp" && document.title === "Virtual Amp");
  if (!byId("device-version").textContent.startsWith("version ")) fail(`version ${byId("device-version").textContent}`);
  await until("two strips", () => strips().length === 2);
  if (strips().map((s) => s.querySelector(".strip-name").textContent).join() !== "Ch 1,Ch 2") fail("strip names");
  if (!byId("empty").hidden) fail("the empty line is shown");
  await until("gains read", () => [0, 1].every((i) => / dB$/.test(part(i, ".gain-readout").textContent)));
  const t0 = part(0, ".meter-dark").style.transform;
  await until("meters move", () => {
    const t = part(0, ".meter-dark").style.transform;
    return /^scaleX\(0\.[0-9]{4}\)$/.test(t || "") && t !== t0 && part(0, ".level-readout").textContent.endsWith(" dB");
  });
  await until("peak line shown", () => part(0, ".meter-peak").style.opacity === "0.8");
  if (part(0, ".gain").attrs["aria-valuetext"] !== part(0, ".gain-readout").textContent) fail("aria-valuetext");
  if (byId("strips").children[0].classes.has("stale")) fail("a live strip is stale");

  // Every control's accessible name (aria-label, else its label, else
  // its text) is there and unique, and a strip's carry its channel.
  const nameOf = (e) => {
    if (e.attrs["aria-label"]) return e.attrs["aria-label"];
    for (const l of tree.walk()) if (l.tagName === "LABEL" && e.id && l.htmlFor === e.id) return l.textContent;
    return e.textContent;
  };
  // The live page, not the template's unfilled copy.
  const live = (e) => {
    for (let p = e; p; p = p.parentElement) if (p.tagName === "TEMPLATE") return false;
    return true;
  };
  const controls = [...tree.walk()].filter(live).filter((e) => ["BUTTON", "INPUT"].includes(e.tagName) || e.attrs.role === "meter");
  const names = controls.map(nameOf);
  if (names.some((n) => !n)) fail(`a control without a name: ${names.join(" | ")}`);
  if (new Set(names).size !== names.length) fail(`accessible names repeat: ${names.join(" | ")}`);
  for (const i of [0, 1]) {
    for (const cls of [".gain", ".mute", ".nudge-up", ".nudge-down", ".meter"]) {
      if (!nameOf(part(i, cls)).includes(`Ch ${i + 1}`)) fail(`${cls} of Ch ${i + 1} is named "${nameOf(part(i, cls))}"`);
    }
  }
  if (nameOf(part(0, ".gain")) !== "Ch 1 gain") fail(`the slider is named "${nameOf(part(0, ".gain"))}"`);
  console.log(`ok (${mode}): ${names.length} controls, each named once, with its channel`);

  if (mode === "restart") {
    const gain = part(0, ".gain");
    gain.value = "-7";
    gain.dispatch("input");
    gain.dispatch("change");
    await until("gain -7 dB set", () => part(0, ".gain-readout").textContent === "−7.0 dB");
    // The device's process dies without a word.
    process.kill(Number(ampPid), "SIGKILL");
    await until("connection lost shown", () => linkText() === "Connection lost" && !byId("retry-now").hidden);
    if (!part(0, ".gain").disabled) fail("a control enabled while the connection is lost");
    if (!part(0, ".mute").disabled) fail("the mute enabled while the connection is lost");
    if (!strips()[0].classes.has("stale") || !strips()[1].classes.has("stale")) fail("a strip not stale while lost");
    // A new device process on the same address, its gain at 0 dB.
    const { spawn } = require("node:child_process");
    const child = spawn(ampBin, ["--bind", "127.0.0.1", "--port", "0", "--web", host], { stdio: "ignore" });
    let childGone = null;
    child.on("exit", (code, sig) => (childGone = `${code ?? sig}`));
    process.on("exit", () => child.kill("SIGKILL"));
    await until("connected again", () => childGone !== null || (linkText() === "Connected" && byId("retry-now").hidden), 45_000);
    if (childGone !== null) fail(`the new virtual-amp ended (${childGone}): its address was not free`);
    await until("the new device's gain (0 dB), not the dead one's (-7 dB)", () => part(0, ".gain-readout").textContent === "0.0 dB" && part(0, ".gain").value === "0");
    if (strips()[0].classes.has("stale")) fail("a strip stale after the reconnection");
    if (part(0, ".gain").disabled || part(0, ".mute").disabled) fail("a control still disabled after the reconnection");
    // The subscriptions are made again: the meter moves.
    const seen = new Set();
    await until("the meter moves again", () => {
      seen.add(part(0, ".level-readout").textContent);
      return seen.size >= 4;
    });
    // And a write reaches the new device and comes back.
    gain.value = "-3";
    gain.dispatch("input");
    gain.dispatch("change");
    await until("gain -3 dB set on the new device", () => part(0, ".gain-readout").textContent === "−3.0 dB");
    if (errors.length) fail(errors[0].stack);
    clearTimeout(deadline);
    console.log(`PASS (${mode})`);
    process.exit(0);
  }

  if (phone) {
    if (byId("view-only").hidden) fail("the view-only line is hidden on a phone");
    for (const i of [0, 1]) {
      for (const cls of [".gain", ".nudge-up", ".nudge-down", ".mute"]) {
        if (!part(i, cls).disabled) fail(`${cls} enabled on a phone`);
      }
    }
    console.log(`ok (${mode}): view-only line shown, every control disabled`);
    // Even enabled by mistake, no control writes: every event at every
    // control, and nothing but keep-alives goes to the device.
    const before = [0, 1].map((i) => [part(i, ".gain-readout").textContent, part(i, ".mute").attrs["aria-pressed"]]);
    await sleep(300);
    sent.length = 0;
    for (const i of [0, 1]) {
      for (const cls of [".gain", ".nudge-up", ".nudge-down", ".mute"]) part(i, cls).disabled = false;
      const g = part(i, ".gain");
      g.value = "-30";
      for (const type of ["input", "change", "blur"]) g.dispatch(type);
      for (const cls of [".nudge-up", ".nudge-down", ".mute"]) part(i, cls).dispatch("click");
    }
    await sleep(500);
    const commands = sent.filter((t) => t !== 4);
    if (commands.length) fail(`the phone sent ${commands.length} message(s) of types ${commands.join(",")} after the events`);
    const after = [0, 1].map((i) => [part(i, ".gain-readout").textContent, part(i, ".mute").attrs["aria-pressed"]]);
    if (JSON.stringify(after) !== JSON.stringify(before)) fail(`the controls moved: ${JSON.stringify(before)} -> ${JSON.stringify(after)}`);
    console.log(`ok (${mode}): events at every control (enabled by force) wrote nothing`);
  } else {
    if (!byId("view-only").hidden) fail("the view-only line is shown on a desktop");
    for (const cls of [".gain", ".nudge-up", ".nudge-down", ".mute"]) if (part(0, cls).disabled) fail(`${cls} disabled`);
    // Drag the gain, let go: the device's value comes back the same.
    const g = part(0, ".gain");
    g.value = "-10";
    g.dispatch("input");
    g.value = "-10.5";
    g.dispatch("input");
    if (part(0, ".gain-readout").textContent !== "−10.5 dB") fail("the readout does not follow the drag");
    g.dispatch("change");
    await until("gain -10.5 dB set", () => part(0, ".gain-readout").textContent === "−10.5 dB" && g.value === "-10.5");
    // Nudge up to the top, then past it: refused, back to +12 dB.
    g.value = "11";
    g.dispatch("input");
    g.dispatch("change");
    await until("gain +11 dB", () => part(0, ".gain-readout").textContent === "+11.0 dB");
    part(0, ".nudge-up").dispatch("click");
    await until("gain +12 dB by the nudge", () => part(0, ".gain-readout").textContent === "+12.0 dB");
    await sleep(200);
    part(0, ".nudge-up").dispatch("click");
    await until("the refusal shown, the control back at +12 dB", () =>
      part(0, ".strip-error").textContent === "Not set: outside the device's range." &&
      part(0, ".gain-readout").textContent === "+12.0 dB" &&
      g.value === "12");
    part(0, ".nudge-down").dispatch("click");
    await until("a new write clears the error", () =>
      part(0, ".strip-error").textContent === "" && part(0, ".gain-readout").textContent === "+11.0 dB");
    // Mute and unmute Ch 2.
    const m = part(1, ".mute");
    m.dispatch("click");
    await until("Ch 2 muted", () => m.attrs["aria-pressed"] === "true");
    await until("Ch 2's meter at the floor", () => part(1, ".level-readout").textContent === "−120.0 dB");
    m.dispatch("click");
    await until("Ch 2 unmuted", () => m.attrs["aria-pressed"] === "false");
    // A lost socket: lost, retrying, back.
    sockets[sockets.length - 1].close();
    await until("connection lost shown", () => linkText() === "Connection lost" && !byId("retry-now").hidden);
    if (!part(0, ".gain").disabled) fail("a control enabled while the connection is lost");
    if (!strips()[0].classes.has("stale")) fail("a strip not stale while lost");
    await until("connected again", () => linkText() === "Connected" && byId("retry-now").hidden, 15_000);
    await until("values back after the loss", () => part(0, ".gain-readout").textContent === "+11.0 dB" && !part(0, ".gain").disabled);
    // Hidden and shown again.
    document.hidden = true;
    for (const f of docListeners.visibilitychange || []) f();
    document.hidden = false;
    for (const f of docListeners.visibilitychange || []) f();
    await until("still connected after hidden and shown", () => linkText() === "Connected");
    // Back to 0 dB for whoever comes next.
    g.value = "0";
    g.dispatch("input");
    g.dispatch("change");
    await until("gain back to 0 dB", () => part(0, ".gain-readout").textContent === "0.0 dB");
  }
  if (errors.length) fail(errors[0].stack);
  clearTimeout(deadline);
  console.log(`PASS (${mode})`);
  process.exit(0);
})().catch((e) => fail((e && e.stack) || e));
