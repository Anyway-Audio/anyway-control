// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! A controller's calls of the members a reader of the classes' versions
//! may meet or not: the method, its encoded inputs and how its answer
//! reads, for any session that sends a method by its number
//! (`anyway-control-client`'s `Session::call_raw`, a page's own). A
//! controller asks only an object whose class version has the member
//! ([`since`]) and takes NotImplemented for "this device does not do it".

use alloc::string::String;
use alloc::vec::Vec;
use core::marker::PhantomData;

use anyway_control_device::model::MethodId;
use anyway_control_device::ocp1::{DecodeError, Encode, EncodeError, Params};

use crate::numbers::{device as d, engine as g, routes as r};
use crate::wire::{
    CheckEntry, ClockHeardEntry, PlaceEntry, PlaceStateEntry, RefusalEntry, ReportEntry, SetEntry,
    SetHeadEntry, TakeAnswerEntry, TakeEntry, TextDetailsEntry,
};

/// A call: what to send, and `A`, the outputs its answer reads as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request<A> {
    pub method: MethodId,
    pub param_count: u8,
    pub params: Vec<u8>,
    answer: PhantomData<fn() -> A>,
}

impl<A: Params> Request<A> {
    fn new(method: MethodId) -> Request<A> {
        Request {
            method,
            param_count: 0,
            params: Vec::new(),
            answer: PhantomData,
        }
    }

    fn with(mut self, value: &impl Encode) -> Result<Request<A>, EncodeError> {
        value.encode(&mut self.params)?;
        self.param_count += 1;
        Ok(self)
    }

    /// The outputs of an answer with status OK.
    ///
    /// # Errors
    ///
    /// An answer that does not read.
    pub fn answer(&self, param_count: u8, params: &[u8]) -> Result<A, DecodeError> {
        A::decode_params(param_count, params)
    }
}

type Encoded<A> = Result<Request<A>, EncodeError>;

/// AnywayRoutes 3.2.
///
/// # Errors
///
/// A text or a list past what OCP.1 can count; so with the others.
pub fn take(take: &TakeEntry) -> Encoded<(TakeAnswerEntry,)> {
    Request::new(r::TAKE).with(take)
}

/// AnywayRoutes 3.3: the list's number and the list.
pub fn get_sets() -> Request<(u32, Vec<SetHeadEntry>)> {
    Request::new(r::GET_SETS)
}

/// AnywayRoutes 3.4.
pub fn get_set(id: &[u8; 16]) -> Encoded<(SetEntry,)> {
    Request::new(r::GET_SET).with(id)
}

/// AnywayRoutes 3.5.
pub fn put_set(set: &SetEntry) -> Encoded<()> {
    Request::new(r::PUT_SET).with(set)
}

/// AnywayRoutes 3.6.
pub fn get_place() -> Request<(PlaceEntry,)> {
    Request::new(r::GET_PLACE)
}

/// AnywayRoutes 3.7: `known` is the highest number of this place that the
/// controller has read anywhere, 0 for none.
pub fn take_place(place: &PlaceEntry, known: u64) -> Encoded<()> {
    Request::new(r::TAKE_PLACE).with(place)?.with(&known)
}

/// AnywayRoutes 3.8.
pub fn get_place_state() -> Request<(PlaceStateEntry,)> {
    Request::new(r::GET_PLACE_STATE)
}

/// AnywayRoutes 3.9: "Play here", or "Silence this one".
pub fn set_place_plays(plays: bool) -> Encoded<()> {
    Request::new(r::SET_PLACE_PLAYS).with(&plays)
}

/// AnywayDevice 3.17.
pub fn get_checks() -> Request<(Vec<CheckEntry>,)> {
    Request::new(d::GET_CHECKS)
}

/// AnywayDevice 3.18.
pub fn get_report() -> Request<(ReportEntry,)> {
    Request::new(d::GET_REPORT)
}

/// AnywayDevice 3.19: an answer with fewer entries than texts ends where it
/// was full, and the rest is asked again.
pub fn get_text_details(texts: &[String]) -> Encoded<(Vec<TextDetailsEntry>,)> {
    Request::new(d::GET_TEXT_DETAILS).with(&texts.to_vec())
}

/// AnywayDevice 3.20, on the connection whose command was refused.
pub fn get_refusal() -> Request<(RefusalEntry,)> {
    Request::new(d::GET_REFUSAL)
}

/// AnywayEngine 3.41: how many there are, 0, and those from `start` on. A
/// read at 0 has the engine ask the network anew.
pub fn get_clocks_heard(start: u32, count: u16) -> Encoded<(u32, u32, Vec<ClockHeardEntry>)> {
    Request::new(g::GET_CLOCKS_HEARD).with(&start)?.with(&count)
}

/// The class versions a controller needs before it asks: AnywayRoutes',
/// AnywayDevice's and AnywayEngine's.
pub mod since {
    /// The Take, the sets and the place.
    pub const ROUTES: u16 = 2;
    /// The checks and the report.
    pub const DEVICE: u16 = 3;
    /// What a text says by number, and why a command was refused.
    pub const DEVICE_DETAILS: u16 = 4;
    /// The clocks heard.
    pub const ENGINE: u16 = 7;
}
