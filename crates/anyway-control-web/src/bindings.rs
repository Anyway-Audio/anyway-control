// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The wasm-bindgen exports: `Engine` in JavaScript, one call per method
//! of [`crate::engine::Engine`]. The JSON text it gives becomes JavaScript
//! values through `JSON.parse`; the values it takes go through
//! `JSON.stringify` (so a 64-bit integer past 2^53 is passed as a decimal
//! string, and bytes as a plain array, not a `Uint8Array`). An error is a
//! thrown `Error` with the message.
//!
//! Every number is taken as a `JsValue` that must be a JavaScript number
//! (`typeof` "number": not a string, boolean, `null`, array or object),
//! then checked
//! ([`crate::engine::whole`]): wasm-bindgen's own `u32` conversion would
//! wrap -1 to 4294967295 and 2^32 + 1000 to 1000 without a word. Bytes in
//! (`receive`, `callRaw`) are a `Uint8Array` or an `ArrayBuffer`; anything
//! else throws.

use crate::engine::Engine;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = JSON, js_name = parse)]
    fn json_parse(text: &str) -> JsValue;
    #[wasm_bindgen(catch, js_namespace = JSON, js_name = stringify)]
    fn json_stringify(value: &JsValue) -> Result<JsValue, JsValue>;

    /// `crypto.getRandomValues`, filling a view of the module's memory;
    /// throws where there is no `crypto` (caught).
    #[wasm_bindgen(catch, js_namespace = crypto, js_name = getRandomValues)]
    fn get_random_values(buf: &mut [u32]) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_namespace = Math, js_name = random)]
    fn math_random() -> f64;

    type Uint8Array;
    #[wasm_bindgen(constructor)]
    fn new(buffer: &JsValue) -> Uint8Array;
    /// A copy, into the module's memory.
    #[wasm_bindgen(method)]
    fn slice(this: &Uint8Array) -> Vec<u8>;

    type ArrayBuffer;
}

/// The seed of an engine whose options give none: 64 bits from
/// `crypto.getRandomValues`, or from `Math.random` where that is missing.
fn platform_seed() -> u64 {
    let mut words = [0u32; 2];
    if get_random_values(&mut words).is_err() || words == [0, 0] {
        words = [
            (math_random() * 4_294_967_296.0) as u32,
            (math_random() * 4_294_967_296.0) as u32,
        ];
    }
    (u64::from(words[0]) << 32) | u64::from(words[1])
}

/// A JavaScript number, and nothing else: wasm-bindgen's `f64` would make
/// `null` 0, `"5"` 5 and `true` 1.
fn number(value: &JsValue, what: &str) -> Result<f64, JsError> {
    value
        .as_f64()
        .ok_or_else(|| JsError::new(&format!("{what}: expected a number")))
}

/// The bytes of a `Uint8Array` or an `ArrayBuffer`.
fn bytes_of(value: &JsValue, what: &str) -> Result<Vec<u8>, JsError> {
    if let Some(view) = value.dyn_ref::<Uint8Array>() {
        Ok(view.slice())
    } else if value.is_instance_of::<ArrayBuffer>() {
        Ok(Uint8Array::new(value).slice())
    } else {
        Err(JsError::new(&format!(
            "{what}: expected a Uint8Array or an ArrayBuffer"
        )))
    }
}

/// JSON text of a JavaScript value, for the engine to read.
fn text_of(value: &JsValue, what: &str) -> Result<String, JsError> {
    if value.is_undefined() || value.is_null() {
        return Err(JsError::new(&format!("{what}: no value")));
    }
    json_stringify(value)
        .ok()
        .and_then(|t| t.as_string())
        .ok_or_else(|| JsError::new(&format!("{what}: not representable as JSON")))
}

fn thrown(message: String) -> JsError {
    JsError::new(&message)
}

/// One AES70 device. `now` is always `performance.now()`.
#[wasm_bindgen(js_name = Engine)]
pub struct WasmEngine(Engine);

#[wasm_bindgen(js_class = Engine)]
impl WasmEngine {
    /// `new Engine(now, options?)`: options `{keepAliveMs, commandTimeoutMs,
    /// firstRetryMs, maxRetryMs, connectTimeoutMs, reconnect, seed,
    /// maxObjects, maxTotalBytes, readLabels, recheckMs, quietRecheckMs, maxEvents,
    /// maxChanges}`, all optional;
    /// without `seed`, the jitter is seeded from `crypto.getRandomValues`.
    #[wasm_bindgen(constructor)]
    pub fn new(now: JsValue, options: JsValue) -> Result<WasmEngine, JsError> {
        let now = number(&now, "now")?;
        let text = if options.is_undefined() || options.is_null() {
            String::new()
        } else {
            text_of(&options, "options")?
        };
        Engine::new(&text, platform_seed(), now)
            .map(WasmEngine)
            .map_err(thrown)
    }

    /// The ID of the transport (WebSocket) to have open; `undefined`: none.
    pub fn transport(&self) -> Option<u32> {
        self.0.transport()
    }

    pub fn opened(&mut self, transport: JsValue, now: JsValue) -> Result<(), JsError> {
        let transport = number(&transport, "transport")?;
        let now = number(&now, "now")?;
        self.0.opened(transport, now).map_err(thrown)
    }

    /// `bytes`: a `Uint8Array` or an `ArrayBuffer` (a WebSocket's
    /// `binaryType = "arraybuffer"`).
    pub fn receive(
        &mut self,
        transport: JsValue,
        bytes: JsValue,
        now: JsValue,
    ) -> Result<(), JsError> {
        let transport = number(&transport, "transport")?;
        let now = number(&now, "now")?;
        let bytes = bytes_of(&bytes, "receive")?;
        self.0.receive(transport, &bytes, now).map_err(thrown)
    }

    pub fn closed(&mut self, transport: JsValue, now: JsValue) -> Result<(), JsError> {
        let transport = number(&transport, "transport")?;
        let now = number(&now, "now")?;
        self.0.closed(transport, now).map_err(thrown)
    }

    /// The bytes to send now (a `Uint8Array`, empty for none).
    pub fn transmit(&mut self) -> Vec<u8> {
        self.0.transmit()
    }

    #[wasm_bindgen(js_name = handleTimeout)]
    pub fn handle_timeout(&mut self, now: JsValue) -> Result<(), JsError> {
        let now = number(&now, "now")?;
        self.0.handle_timeout(now).map_err(thrown)
    }

    /// When to call `handleTimeout` next, in `performance.now()` time.
    #[wasm_bindgen(js_name = nextDeadline)]
    pub fn next_deadline(&self) -> Option<f64> {
        self.0.next_deadline()
    }

    /// The session's role as the device said it (`"viewer"`,
    /// `"operator"`, `"admin"`, or `""` for not known): carried by every
    /// refusal.
    #[wasm_bindgen(js_name = setRole)]
    pub fn set_role(&mut self, role: &str) -> Result<(), JsError> {
        self.0.set_role(role).map_err(thrown)
    }

    #[wasm_bindgen(js_name = retryNow)]
    pub fn retry_now(&mut self, now: JsValue) -> Result<(), JsError> {
        let now = number(&now, "now")?;
        self.0.retry_now(now).map_err(thrown)
    }

    #[wasm_bindgen(js_name = setKeepAlive)]
    pub fn set_keep_alive(&mut self, ms: JsValue, now: JsValue) -> Result<(), JsError> {
        let ms = number(&ms, "ms")?;
        let now = number(&now, "now")?;
        self.0.set_keep_alive(ms, now).map_err(thrown)
    }

    pub fn close(&mut self, now: JsValue) -> Result<(), JsError> {
        let now = number(&now, "now")?;
        self.0.close(now).map_err(thrown)
    }

    pub fn state(&self) -> JsValue {
        json_parse(&self.0.state())
    }

    pub fn identity(&self) -> JsValue {
        json_parse(&self.0.identity())
    }

    pub fn find(&self, path: &str) -> Result<u32, JsError> {
        self.0.find(path).map_err(thrown)
    }

    #[wasm_bindgen(js_name = treeGeneration)]
    pub fn tree_generation(&self) -> f64 {
        self.0.tree_generation()
    }

    pub fn objects(&self) -> JsValue {
        json_parse(&self.0.objects())
    }

    pub fn object(&self, ono: JsValue) -> Result<JsValue, JsError> {
        let ono = number(&ono, "ono")?;
        self.0.object(ono).map(|t| json_parse(&t)).map_err(thrown)
    }

    pub fn class(&self, ono: JsValue) -> Result<JsValue, JsError> {
        let ono = number(&ono, "ono")?;
        self.0.class(ono).map(|t| json_parse(&t)).map_err(thrown)
    }

    pub fn watch(&mut self, ono: JsValue, now: JsValue) -> Result<(), JsError> {
        let ono = number(&ono, "ono")?;
        let now = number(&now, "now")?;
        self.0.watch(ono, now).map_err(thrown)
    }

    pub fn unwatch(&mut self, ono: JsValue, now: JsValue) -> Result<(), JsError> {
        let ono = number(&ono, "ono")?;
        let now = number(&now, "now")?;
        self.0.unwatch(ono, now).map_err(thrown)
    }

    #[wasm_bindgen(js_name = watchAll)]
    pub fn watch_all(&mut self, now: JsValue) -> Result<(), JsError> {
        let now = number(&now, "now")?;
        self.0.watch_all(now).map_err(thrown)
    }

    pub fn value(&self, ono: JsValue, property: &str) -> Result<JsValue, JsError> {
        let ono = number(&ono, "ono")?;
        self.0
            .value(ono, property)
            .map(|t| json_parse(&t))
            .map_err(thrown)
    }

    pub fn set(
        &mut self,
        ono: JsValue,
        property: &str,
        value: JsValue,
        now: JsValue,
    ) -> Result<(), JsError> {
        let ono = number(&ono, "ono")?;
        let now = number(&now, "now")?;
        let text = text_of(&value, property)?;
        self.0.set(ono, property, &text, now).map_err(thrown)
    }

    /// The request's number; its answer comes in `takeChanges`.
    pub fn read(&mut self, ono: JsValue, property: &str, now: JsValue) -> Result<u32, JsError> {
        let ono = number(&ono, "ono")?;
        let now = number(&now, "now")?;
        self.0.read(ono, property, now).map_err(thrown)
    }

    /// `args`: an array, one value per input.
    pub fn call(
        &mut self,
        ono: JsValue,
        method: &str,
        args: JsValue,
        now: JsValue,
    ) -> Result<u32, JsError> {
        let ono = number(&ono, "ono")?;
        let now = number(&now, "now")?;
        let text = if args.is_undefined() || args.is_null() {
            String::new()
        } else {
            text_of(&args, method)?
        };
        self.0.call(ono, method, &text, now).map_err(thrown)
    }

    #[wasm_bindgen(js_name = callRaw)]
    pub fn call_raw(
        &mut self,
        ono: JsValue,
        level: JsValue,
        index: JsValue,
        param_count: JsValue,
        params: JsValue,
        now: JsValue,
    ) -> Result<u32, JsError> {
        let ono = number(&ono, "ono")?;
        let level = number(&level, "level")?;
        let index = number(&index, "index")?;
        let param_count = number(&param_count, "paramCount")?;
        let now = number(&now, "now")?;
        let params = bytes_of(&params, "callRaw")?;
        self.0
            .call_raw(ono, level, index, param_count, &params, now)
            .map_err(thrown)
    }

    pub fn subscribe(&mut self, ono: JsValue, event: &str, now: JsValue) -> Result<(), JsError> {
        let ono = number(&ono, "ono")?;
        let now = number(&now, "now")?;
        self.0.subscribe(ono, event, now).map_err(thrown)
    }

    pub fn unsubscribe(&mut self, ono: JsValue, event: &str, now: JsValue) -> Result<(), JsError> {
        let ono = number(&ono, "ono")?;
        let now = number(&now, "now")?;
        self.0.unsubscribe(ono, event, now).map_err(thrown)
    }

    /// Every change waiting, an array of objects each with a `type`.
    #[wasm_bindgen(js_name = takeChanges)]
    pub fn take_changes(&mut self) -> JsValue {
        json_parse(&self.0.take_changes())
    }
}
