// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The wasm-bindgen export of [`crate::secure`]: `SecureLink` in JavaScript,
//! one call per method of [`Link`]. Keys of devices are 64 hexadecimal
//! digits, bytes are `Uint8Array`s, times are `performance.now()`. An error
//! is a thrown `Error` with the message.

use crate::secure::{new_key, Link, LinkError, Standing};
use wasm_bindgen::prelude::*;

fn js(e: LinkError) -> JsError {
    JsError::new(&e.to_string())
}

/// A time of `performance.now()`; anything that is none is far in the
/// future, where digits have run out and none are begun.
fn time(now: f64) -> u64 {
    match now >= 0.0 {
        true => now as u64,
        false => u64::MAX,
    }
}

/// See [`Link`].
#[wasm_bindgen]
#[derive(Debug)]
pub struct SecureLink(Link);

#[wasm_bindgen]
impl SecureLink {
    /// To a device whose key the page has: `known`. What is no key, `null`
    /// for one that storage did not hold too, throws, and never makes a link
    /// to a stranger.
    #[wasm_bindgen(constructor)]
    pub fn new(key: &[u8], known: &str) -> Result<SecureLink, JsError> {
        let known = known.parse().map_err(|_| js(LinkError::BadKey))?;
        Link::new(key, Some(known)).map(SecureLink).map_err(js)
    }

    /// To a device that the page never had a key for: to look, and to ask.
    pub fn stranger(key: &[u8]) -> Result<SecureLink, JsError> {
        Link::new(key, None).map(SecureLink).map_err(js)
    }

    /// A new key for this page.
    #[wasm_bindgen(js_name = newKey)]
    pub fn new_key() -> Result<Vec<u8>, JsError> {
        new_key().map_err(js)
    }

    /// `"opening"`, `"stranger"`, `"known"`, `"changed"` or `"closed"`.
    pub fn standing(&self) -> String {
        let is = match self.0.standing() {
            Standing::Opening => "opening",
            Standing::Stranger => "stranger",
            Standing::Known => "known",
            Standing::Changed => "changed",
            Standing::Closed => "closed",
        };
        is.into()
    }

    /// This page's own key.
    pub fn own(&self) -> String {
        self.0.own().to_string()
    }

    /// The key the device proved.
    pub fn device(&self) -> Option<String> {
        self.0.device().map(|k| k.to_string())
    }

    /// The device's newer key, to keep in the known one's place.
    #[wasm_bindgen(js_name = movedTo)]
    pub fn moved_to(&self) -> Option<String> {
        self.0.moved_to().map(|k| k.to_string())
    }

    /// The next message to send; ask until there is none.
    pub fn message(&mut self) -> Option<Vec<u8>> {
        self.0.message()
    }

    /// Takes a message; gives what was in it for the engine.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<Vec<u8>, JsError> {
        self.0.receive(bytes).map_err(js)
    }

    /// Sends the engine's bytes.
    pub fn send(&mut self, bytes: &[u8]) -> Result<(), JsError> {
        self.0.send(bytes).map_err(js)
    }

    /// Ends it; `message` gives the goodbye.
    pub fn close(&mut self) {
        self.0.close();
    }

    /// The bytes for `RequestPairing`.
    pub fn ask(&mut self, name: &str) -> Result<Vec<u8>, JsError> {
        self.0.ask(name).map_err(js)
    }

    /// Takes the answer to that; the bytes for `RevealPairing`.
    pub fn challenge(&mut self, now: f64, answer: &[u8]) -> Result<Vec<u8>, JsError> {
        self.0.challenge(time(now), answer).map_err(js)
    }

    /// The digits to show, while they are good.
    pub fn digits(&self, now: f64) -> Option<String> {
        self.0.digits(time(now))
    }

    /// Takes the answer to `GetPairingDecision`; the device's name once it
    /// approved.
    pub fn decision(&mut self, now: f64, answer: &[u8]) -> Result<Option<String>, JsError> {
        self.0.decision(time(now), answer).map_err(js)
    }

    /// The person says that the other screen said yes: the device's key.
    pub fn confirm(&mut self) -> Result<String, JsError> {
        self.0.confirm().map(|k| k.to_string()).map_err(js)
    }

    /// The person does not, or gives up.
    #[wasm_bindgen(js_name = giveUp)]
    pub fn give_up(&mut self) {
        self.0.give_up();
    }
}
