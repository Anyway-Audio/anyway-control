// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

// The virtual amplifier's control page: one module. Its pure part (the
// exports: no DOM, no engine) is what scripts/web-page-test.cjs imports
// under Node; the rest runs only in a browser (`start`, at the bottom,
// when there is a `document`). The aes70-web engine (aes70_web.js and its
// .wasm, built by scripts/web-page.sh) does every AES70 rule; this module
// opens its WebSocket, moves the bytes, keeps its one timer and draws.
//
// Device strings (names, roles, errors) are untrusted: they go into the
// page only as text (textContent), never as markup.

/** The meter's scale, in dB: page.css places its zones and ticks on it. */
export const METER_FLOOR = -60;
export const METER_TOP = 20;

/** Narrower than this short screen side (CSS px) and touch-first: a phone. */
export const PHONE_SHORT_SIDE = 600;

/** Meter frames a second, at most. */
export const METER_FPS = 30;

/** How long a peak is held before it falls, and how fast it falls. */
export const PEAK_HOLD_MS = 1500;
export const PEAK_FALL_DB_PER_S = 20;

/** Strips shown at most (a device with more shows the first ones). */
export const MAX_STRIPS = 32;

/** The gain nudge buttons' step, in dB. */
export const NUDGE_DB = 1;

/**
 * Whether this device only views (the owner's rule: phones are view-only).
 * A UI rule from screen and input heuristics, not security: `coarse` is
 * `matchMedia("(pointer: coarse)").matches` (the primary pointer is a
 * finger), `shortSide` is `Math.min(screen.width, screen.height)` in CSS
 * pixels. View-only when the primary pointer is coarse and the screen's
 * short side is under PHONE_SHORT_SIDE (600): phones (about 320 to 440)
 * are view-only; tablets (744 and up), laptops with touch screens (their
 * primary pointer is fine) and narrow desktop windows (the screen, not
 * the window, is measured) keep their controls.
 */
export function isViewOnly({ coarse, shortSide }) {
  return coarse === true && Number.isFinite(shortSide) && shortSide < PHONE_SHORT_SIDE;
}

/** A level or gain in dB as text: one decimal, a real minus sign, "dB". */
export function formatDb(db) {
  if (typeof db !== "number" || Number.isNaN(db)) return "\u2014";
  if (db === Infinity) return "+\u221e dB";
  if (db === -Infinity) return "\u2212\u221e dB";
  const text = Math.abs(db).toFixed(1);
  if (text === "0.0") return "0.0 dB";
  return `${db < 0 ? "\u2212" : "+"}${text} dB`;
}

/** Where `db` falls on the meter's scale, 0 to 1. */
export function meterFraction(db) {
  if (typeof db !== "number" || Number.isNaN(db)) return 0;
  const f = (db - METER_FLOOR) / (METER_TOP - METER_FLOOR);
  return Math.min(1, Math.max(0, f));
}

/**
 * The peak line: `peak` ({db, at}) or null, the new `level`, `now` in ms.
 * A higher level takes over; else the peak holds PEAK_HOLD_MS, then falls
 * PEAK_FALL_DB_PER_S, never below the level.
 */
export function nextPeak(peak, level, now) {
  if (typeof level !== "number" || Number.isNaN(level)) return peak;
  if (!peak || level >= peak.db) return { db: level, at: now };
  const held = now - peak.at;
  if (held <= PEAK_HOLD_MS) return peak;
  const fallen = peak.db - ((held - PEAK_HOLD_MS) / 1000) * PEAK_FALL_DB_PER_S;
  return fallen <= level ? { db: level, at: now } : { db: fallen, at: peak.at, falling: true };
}

/** The engine's state as the page's link line. */
export function linkView(state, now) {
  switch (state && state.state) {
    case "live":
      return { key: "connected", text: "Connected", retry: "" };
    case "syncing":
      return { key: "connecting", text: "Connected, reading the device", retry: "" };
    case "waiting": {
      const s = Math.max(0, Math.ceil(((state.retryAt ?? now) - now) / 1000));
      return { key: "lost", text: "Connection lost", retry: s > 0 ? `retrying in ${s} s` : "retrying" };
    }
    case "closed":
      return { key: "failed", text: "Disconnected", retry: "" };
    default:
      return { key: "connecting", text: "Connecting", retry: "" };
  }
}

const STATUS_WORDS = {
  ParameterOutOfRange: "outside the device's range",
  Locked: "locked by another controller",
  PermissionDenied: "permission denied",
  NotImplemented: "not supported by the device",
  BadMethod: "not supported by the device",
  DeviceError: "the device reported an error",
  Timeout: "the device did not answer in time",
  InvalidRequest: "the device found the request invalid",
  ProcessingFailed: "the device could not do it",
  BufferOverflow: "the device is busy",
};

/** A refused write's error text (from the engine) as one short line. */
export function refusalText(error) {
  const text = String(error ?? "").slice(0, 200);
  const m = /^the device answered ([A-Za-z]+)$/.exec(text);
  if (m && Object.hasOwn(STATUS_WORDS, m[1])) return `Not set: ${STATUS_WORDS[m[1]]}.`;
  return text ? `Not set: ${text}.` : "Not set.";
}

/** Class names whose objects make a strip's parts. */
const KINDS = {
  OcaGain: "gain",
  OcaMute: "mute",
  OcaLevelSensor: "level",
  OcaAudioLevelSensor: "level",
};

/**
 * The strips from the engine's `objects()`: one per block that holds a
 * gain, a mute or a level sensor (the first of each kind), in tree order,
 * named by the block's role path ("Main" for the root block), at most
 * MAX_STRIPS. `total` is how many there were.
 */
export function stripsFrom(objects) {
  const list = Array.isArray(objects) ? objects : [];
  const byOno = new Map(list.map((o) => [o.ono, o]));
  const strips = new Map();
  for (const o of list) {
    const kind = Object.hasOwn(KINDS, o.class) ? KINDS[o.class] : undefined;
    if (!kind) continue;
    let s = strips.get(o.owner);
    if (!s) {
      const owner = byOno.get(o.owner);
      const name = owner && owner.path ? owner.path : "Main";
      s = { owner: o.owner, name, gain: null, mute: null, level: null };
      strips.set(o.owner, s);
    }
    if (s[kind] === null) s[kind] = o.ono;
  }
  const all = [...strips.values()];
  return { strips: all.slice(0, MAX_STRIPS), total: all.length };
}

/** A control's state before anything is known. */
export const NO_CONTROL = Object.freeze({
  device: null,
  min: null,
  max: null,
  current: false,
  editing: null,
  local: null,
  error: "",
});

/**
 * One control's state: what the device says (`device`, `min`, `max`,
 * `current`), what the person is doing (`editing`: null, "drag" while a
 * slider is held, "settle" from a write until the device's next value;
 * `local`, the value asked for) and the last refusal (`error`). Actions:
 * - {type: "device", value, min, max, current}: a value from the device
 *   (it ends a "settle");
 * - {type: "edit", value, hold}: the person asks for `value` (sent to the
 *   device); `hold` while dragging;
 * - {type: "release"}: the person lets go of a slider ("drag" becomes
 *   "settle");
 * - {type: "failed", error}: the device (or the engine) refused the write:
 *   the edit ends, so the control shows the device's value again;
 * - {type: "reset"}: the connection is gone: edits end, the error stays.
 * `shown(state)` is what the control displays: the asked value while
 * editing, else the device's.
 */
export function control(state, action) {
  const s = state ?? NO_CONTROL;
  switch (action.type) {
    case "device":
      return {
        ...s,
        device: action.value,
        min: typeof action.min === "number" ? action.min : s.min,
        max: typeof action.max === "number" ? action.max : s.max,
        current: action.current !== false,
        editing: s.editing === "settle" ? null : s.editing,
        local: s.editing === "settle" ? null : s.local,
      };
    case "edit":
      return { ...s, editing: action.hold ? "drag" : "settle", local: action.value, error: "" };
    case "release":
      return s.editing === "drag" ? { ...s, editing: "settle" } : s;
    case "failed":
      return { ...s, editing: null, local: null, error: refusalText(action.error) };
    case "reset":
      return { ...s, editing: null, local: null, current: false };
    default:
      return s;
  }
}

/** What a control shows. */
export function shown(state) {
  if (!state) return null;
  return state.editing ? state.local : state.device;
}

/** The property each part reads and writes, by the model's names. */
export const PROPERTIES = Object.freeze({ gain: "Gain", mute: "State", level: "Reading" });

/** OcaMuteState: 1 is muted, 2 unmuted (the model's enum). */
export const MUTED = 1;
export const UNMUTED = 2;

// ---------------------------------------------------------------------
// The browser part.

// setTimeout fires at once for a delay past 2^31 - 1 ms.
const MAX_DELAY = 2147483647;
// The device closes a WebSocket that sends a message over 64 KiB.
const MAX_MESSAGE = 64 * 1024;

function start() {
  const $ = (id) => document.getElementById(id);
  const ui = {
    name: $("device-name"),
    model: $("device-model"),
    version: $("device-version"),
    link: $("link"),
    linkText: $("link-text"),
    linkRetry: $("link-retry"),
    retryNow: $("retry-now"),
    viewOnly: $("view-only"),
    strips: $("strips"),
    empty: $("empty"),
    template: $("strip-template"),
  };
  const now = () => performance.now();
  const coarse = window.matchMedia("(pointer: coarse)");
  let viewOnly = false;
  let engine = null;
  let sock = null;
  let timer = null;
  let strips = [];
  let generation = -1;
  let shownLink = "";
  const url = `ws://${location.host}/`;

  function decideViewOnly() {
    viewOnly = isViewOnly({ coarse: coarse.matches, shortSide: Math.min(screen.width, screen.height) });
    ui.viewOnly.hidden = !viewOnly;
    for (const s of strips) renderControls(s);
  }

  function setLink(state) {
    const v = linkView(state, now());
    ui.link.dataset.state = v.key;
    // Only a new state is announced (the region is aria-live).
    if (ui.linkText.textContent !== v.text) ui.linkText.textContent = v.text;
    ui.linkRetry.textContent = v.retry;
    ui.retryNow.hidden = v.key !== "lost";
    const live = v.key === "connected";
    if (shownLink !== v.key) {
      shownLink = v.key;
      for (const s of strips) {
        s.el.classList.toggle("stale", !live);
        if (!live) {
          s.gainState = control(s.gainState, { type: "reset" });
          s.muteState = control(s.muteState, { type: "reset" });
        }
        renderControls(s);
      }
    }
  }

  function setIdentity() {
    const id = engine.identity();
    const name = id.name || id.model || "AES70 device";
    ui.name.textContent = name;
    document.title = name;
    ui.model.textContent = [id.manufacturer, id.model].filter(Boolean).join(" ") || "\u00a0";
    ui.version.textContent = id.version ? `version ${id.version}` : "";
  }

  // --- strips

  function buildStrips() {
    const { strips: found, total } = stripsFrom(engine.objects());
    for (const s of strips) {
      for (const ono of [s.gain, s.mute, s.level]) if (ono !== null) engine.unwatch(ono, now());
    }
    ui.strips.replaceChildren();
    strips = found.map((spec, i) => makeStrip(spec, i));
    for (const s of strips) {
      for (const ono of [s.gain, s.mute, s.level]) if (ono !== null) engine.watch(ono, now());
      ui.strips.append(s.el);
      readAll(s);
    }
    ui.empty.hidden = strips.length > 0;
    ui.empty.textContent =
      total > strips.length ? `Showing ${strips.length} of ${total} channels.` : "The device has no gains, mutes or meters.";
    if (total > strips.length) ui.empty.hidden = false;
    generation = engine.treeGeneration();
  }

  function makeStrip(spec, i) {
    const el = ui.template.content.firstElementChild.cloneNode(true);
    const q = (sel) => el.querySelector(sel);
    const s = {
      ...spec,
      el,
      nameEl: q(".strip-name"),
      muteEl: q(".mute"),
      meterEl: q(".meter"),
      darkEl: q(".meter-dark"),
      peakEl: q(".meter-peak"),
      levelEl: q(".level-readout"),
      gainEl: q(".gain"),
      gainOut: q(".gain-readout"),
      downEl: q(".nudge-down"),
      upEl: q(".nudge-up"),
      labelEl: q(".gain-label"),
      errorEl: q(".strip-error"),
      gainState: NO_CONTROL,
      muteState: NO_CONTROL,
      reading: null,
      peak: null,
      drawn: { f: -1, p: -1, text: "", aria: 0 },
    };
    s.nameEl.textContent = spec.name;
    const id = `gain-${i}`;
    s.gainEl.id = id;
    s.labelEl.htmlFor = id;
    s.gainOut.htmlFor = id;
    s.meterEl.setAttribute("aria-label", `${spec.name} level`);
    s.muteEl.setAttribute("aria-label", `Mute ${spec.name}`);
    s.downEl.setAttribute("aria-label", `${spec.name} gain down ${NUDGE_DB} dB`);
    s.upEl.setAttribute("aria-label", `${spec.name} gain up ${NUDGE_DB} dB`);
    if (spec.gain === null) for (const e of [s.gainEl, s.downEl, s.upEl, s.labelEl, s.gainOut]) e.hidden = true;
    if (spec.mute === null) s.muteEl.hidden = true;
    if (spec.level === null) {
      s.meterEl.parentElement.hidden = true;
      q(".ticks").hidden = true;
    }

    s.gainEl.addEventListener("input", () => writeGain(s, Number(s.gainEl.value)));
    s.gainEl.addEventListener("change", () => release(s));
    s.gainEl.addEventListener("blur", () => release(s));
    s.downEl.addEventListener("click", () => nudge(s, -NUDGE_DB));
    s.upEl.addEventListener("click", () => nudge(s, NUDGE_DB));
    s.muteEl.addEventListener("click", () => {
      const muted = shown(s.muteState) === MUTED;
      write(s, "mute", s.mute, PROPERTIES.mute, muted ? UNMUTED : MUTED, false);
    });
    if (shownLink !== "connected") el.classList.add("stale");
    return s;
  }

  function readAll(s) {
    const read = (ono, property) => {
      try {
        return engine.value(ono, property);
      } catch {
        return null;
      }
    };
    for (const kind of ["gain", "mute", "level"]) {
      if (s[kind] !== null) fromDevice(s, kind, read(s[kind], PROPERTIES[kind]));
    }
  }

  // A value from the engine (a `property` change or `value()`).
  function fromDevice(s, kind, v) {
    if (!v || (v.state !== "current" && v.state !== "stale")) return;
    if (kind === "level") {
      s.reading = v.value;
      return;
    }
    const key = kind === "gain" ? "gainState" : "muteState";
    s[key] = control(s[key], { type: "device", value: v.value, min: v.min, max: v.max, current: v.state === "current" });
    renderControls(s);
  }

  function write(s, kind, ono, property, value, hold) {
    const key = kind === "gain" ? "gainState" : "muteState";
    s[key] = control(s[key], { type: "edit", value, hold });
    try {
      engine.set(ono, property, value, now());
    } catch (e) {
      s[key] = control(s[key], { type: "failed", error: e && e.message });
    }
    drive();
    renderControls(s);
  }

  function writeGain(s, value) {
    if (!Number.isFinite(value)) return;
    write(s, "gain", s.gain, PROPERTIES.gain, value, true);
  }

  function release(s) {
    s.gainState = control(s.gainState, { type: "release" });
    renderControls(s);
  }

  // Sent as asked, past the slider's ends too: the device decides.
  function nudge(s, step) {
    const base = shown(s.gainState);
    if (typeof base !== "number") return;
    write(s, "gain", s.gain, PROPERTIES.gain, Math.round((base + step) * 2) / 2, false);
  }

  function renderControls(s) {
    const usable = !viewOnly && shownLink === "connected";
    const g = s.gainState;
    const gv = shown(g);
    if (typeof g.min === "number" && s.gainEl.min !== String(g.min)) s.gainEl.min = String(g.min);
    if (typeof g.max === "number" && s.gainEl.max !== String(g.max)) s.gainEl.max = String(g.max);
    // Not while dragging: the slider is where the finger or mouse is.
    if (typeof gv === "number" && g.editing !== "drag") s.gainEl.value = String(gv);
    const gText = typeof gv === "number" ? formatDb(gv) : "\u2014";
    s.gainOut.textContent = gText;
    s.gainEl.setAttribute("aria-valuetext", gText);
    const haveGain = typeof g.device === "number";
    for (const e of [s.gainEl, s.downEl, s.upEl]) e.disabled = !usable || !haveGain;
    const muted = shown(s.muteState) === MUTED;
    s.muteEl.setAttribute("aria-pressed", muted ? "true" : "false");
    s.muteEl.disabled = !usable || s.muteState.device === null;
    const error = g.error || s.muteState.error;
    if (s.errorEl.textContent !== error) s.errorEl.textContent = error;
  }

  // --- meters: drawn at most METER_FPS a second, only when the tab is
  // shown (requestAnimationFrame does not run in a hidden tab).

  let lastFrame = 0;
  function frame(t) {
    requestAnimationFrame(frame);
    if (t - lastFrame < 1000 / METER_FPS - 1) return;
    lastFrame = t;
    for (const s of strips) {
      if (s.reading === null) continue;
      s.peak = nextPeak(s.peak, s.reading, t);
      const f = meterFraction(s.reading);
      const p = s.peak ? meterFraction(s.peak.db) : 0;
      const d = s.drawn;
      if (Math.abs(f - d.f) > 0.001) {
        s.darkEl.style.transform = `scaleX(${(1 - f).toFixed(4)})`;
        d.f = f;
      }
      if (Math.abs(p - d.p) > 0.001) {
        s.peakEl.style.left = `calc(${(p * 100).toFixed(2)}% - 2px)`;
        s.peakEl.style.opacity = p > 0 ? "0.8" : "0";
        d.p = p;
      }
      const text = formatDb(s.reading);
      if (text !== d.text) {
        s.levelEl.textContent = text;
        d.text = text;
      }
      // The meter's value for assistive technology, once a second.
      if (t - d.aria > 1000) {
        s.meterEl.setAttribute("aria-valuenow", String(Math.round(Math.max(METER_FLOOR, Math.min(METER_TOP, s.reading)))));
        s.meterEl.setAttribute("aria-valuetext", text);
        d.aria = t;
      }
    }
  }

  // --- the engine's loop (see aes70-web's README, "The host's loop")

  function drive() {
    const want = engine.transport();
    if (sock && sock.id !== want) {
      sock.socket.close();
      sock = null;
    }
    if (want !== undefined && !sock) openSocket(want);
    send();
    for (const c of engine.takeChanges()) change(c);
    if (engine.treeGeneration() !== generation && engine.state().state === "live") {
      buildStrips();
      // The new strips' watches, out now rather than with the next message.
      send();
    }
    clearTimeout(timer);
    const due = engine.nextDeadline();
    if (due !== undefined) {
      timer = setTimeout(() => {
        engine.handleTimeout(now());
        drive();
      }, Math.min(Math.max(0, due - now()), MAX_DELAY));
    }
  }

  function send() {
    const out = engine.transmit();
    if (out.length && sock && sock.socket.readyState === WebSocket.OPEN) {
      for (let at = 0; at < out.length; at += MAX_MESSAGE) sock.socket.send(out.subarray(at, at + MAX_MESSAGE));
    }
  }

  function openSocket(id) {
    let socket;
    try {
      socket = new WebSocket(url, "AES70-OCP.1");
    } catch {
      engine.closed(id, now());
      return;
    }
    socket.binaryType = "arraybuffer";
    sock = { id, socket };
    socket.onopen = () => {
      engine.opened(id, now());
      drive();
    };
    socket.onmessage = (ev) => {
      if (!(ev.data instanceof ArrayBuffer)) return;
      engine.receive(id, ev.data, now());
      drive();
    };
    socket.onclose = () => {
      if (sock && sock.socket === socket) sock = null;
      engine.closed(id, now());
      drive();
    };
    socket.onerror = () => {};
  }

  function stripOf(ono) {
    for (const s of strips) {
      if (s.gain === ono) return [s, "gain"];
      if (s.mute === ono) return [s, "mute"];
      if (s.level === ono) return [s, "level"];
    }
    return [null, ""];
  }

  function change(c) {
    switch (c.type) {
      case "state":
        setLink(engine.state());
        if (c.state === "live") {
          setIdentity();
          if (engine.treeGeneration() === generation) for (const s of strips) readAll(s);
        }
        break;
      case "identity":
        setIdentity();
        break;
      case "property": {
        const [s, kind] = stripOf(c.ono);
        // A watched object tells of all its properties: only the one shown.
        if (s && c.property === PROPERTIES[kind]) fromDevice(s, kind, c);
        break;
      }
      case "writeFailed": {
        const [s, kind] = stripOf(c.ono);
        if (s && kind !== "level" && c.property === PROPERTIES[kind]) {
          const key = kind === "gain" ? "gainState" : "muteState";
          s[key] = control(s[key], { type: "failed", error: c.error });
          renderControls(s);
        }
        break;
      }
      case "overflow":
        for (const s of strips) readAll(s);
        break;
      default:
        break;
    }
  }

  // --- hidden tabs: timers may have been held back. When shown again, run
  // what is due, retry at once if waiting, and redraw from the engine.

  document.addEventListener("visibilitychange", () => {
    if (document.hidden || !engine) return;
    engine.handleTimeout(now());
    if (engine.state().state === "waiting") engine.retryNow(now());
    drive();
    for (const s of strips) readAll(s);
  });

  ui.retryNow.addEventListener("click", () => {
    engine.retryNow(now());
    drive();
  });

  // The countdown of "retrying in N s".
  setInterval(() => {
    if (engine && !document.hidden) setLink(engine.state());
  }, 1000);

  if (coarse.addEventListener) coarse.addEventListener("change", decideViewOnly);
  decideViewOnly();

  import("./aes70_web.js")
    .then(async (glue) => {
      await glue.default();
      engine = new glue.Engine(now());
      setLink(engine.state());
      drive();
      requestAnimationFrame(frame);
    })
    .catch((e) => {
      ui.link.dataset.state = "failed";
      ui.linkText.textContent = "Cannot start";
      ui.linkRetry.textContent = `the control engine did not load (${String((e && e.message) || e).slice(0, 120)})`;
    });
}

if (typeof document !== "undefined") start();
