// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The `/staged` and `/active` resources, the `PATCH` bodies, and
//! activation.

use serde::{Deserialize, Serialize};

use super::rtp::{Leg, ReceiverLeg, SenderLeg};
use super::NmosError;
use crate::id::Uuid;
use crate::tai::TaiTime;

/// The media type of an SDP transport file.
pub const SDP: &str = "application/sdp";

/// How an activation is to happen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub enum ActivationMode {
    /// On receipt of the request.
    #[serde(rename = "activate_immediate")]
    Immediate,
    /// When the TAI time reaches `requested_time`.
    #[serde(rename = "activate_scheduled_absolute")]
    ScheduledAbsolute,
    /// `requested_time` after receipt of the request.
    #[serde(rename = "activate_scheduled_relative")]
    ScheduledRelative,
}
crate::serde_util::text_only!(ActivationMode { "activate_immediate" => Immediate, "activate_scheduled_absolute" => ScheduledAbsolute, "activate_scheduled_relative" => ScheduledRelative });

/// `activation` in a `PATCH` (`activation-schema.json`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(remote = "Self")]
pub struct Activation {
    /// The mode, or null: no activation, and a pending one is cancelled.
    /// Required.
    #[serde(deserialize_with = "crate::serde_util::required")]
    pub mode: Option<ActivationMode>,
    /// The absolute time, or the interval, for a scheduled mode. Absent
    /// is read as null; written as null when `None`.
    #[serde(default)]
    pub requested_time: Option<TaiTime>,
}
crate::serde_util::object_only!(Activation);

impl Activation {
    /// An immediate activation.
    pub const IMMEDIATE: Activation = Activation {
        mode: Some(ActivationMode::Immediate),
        requested_time: None,
    };
    /// The cancellation of a pending activation (`mode` null).
    pub const CANCEL: Activation = Activation {
        mode: None,
        requested_time: None,
    };
}

/// `activation` in a response (`activation-response-schema.json`): all
/// three keys, each possibly null.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivationResponse {
    /// The mode.
    #[serde(deserialize_with = "crate::serde_util::required")]
    pub mode: Option<ActivationMode>,
    /// The time or interval requested.
    #[serde(deserialize_with = "crate::serde_util::required")]
    pub requested_time: Option<TaiTime>,
    /// The absolute TAI time the activation took or will take effect.
    #[serde(deserialize_with = "crate::serde_util::required")]
    pub activation_time: Option<TaiTime>,
}

impl ActivationResponse {
    /// No activation: three nulls.
    pub const NONE: ActivationResponse = ActivationResponse {
        mode: None,
        requested_time: None,
        activation_time: None,
    };

    /// An immediate activation that took effect at `at`. In the `PATCH`
    /// response only: a later `GET /staged` shows [`Self::NONE`].
    pub const fn immediate(at: TaiTime) -> ActivationResponse {
        ActivationResponse {
            mode: Some(ActivationMode::Immediate),
            requested_time: None,
            activation_time: Some(at),
        }
    }
}

/// A transport file in a Receiver's `/staged`, or in a `PATCH`
/// (`receiver-transport-file.json`): both keys, both strings or both null.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(remote = "Self")]
pub struct TransportFile {
    /// The file's content.
    #[serde(deserialize_with = "crate::serde_util::required")]
    pub data: Option<String>,
    /// Its media type (`application/sdp`).
    #[serde(rename = "type", deserialize_with = "crate::serde_util::required")]
    pub kind: Option<String>,
}
crate::serde_util::object_only!(TransportFile);

impl TransportFile {
    /// An SDP file.
    pub fn sdp(data: impl Into<String>) -> TransportFile {
        TransportFile {
            data: Some(data.into()),
            kind: Some(SDP.into()),
        }
    }

    /// The schema's rule that `data` and `type` are both strings or both
    /// null.
    pub fn check(&self) -> Result<(), NmosError> {
        if self.data.is_some() != self.kind.is_some() {
            return Err(NmosError::bad_request(
                "transport_file: data and type must both be strings or both be null",
            ));
        }
        Ok(())
    }
}

/// A Sender's staged or active parameters, less `activation`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SenderStaged {
    /// The NMOS Receiver it sends to by unicast, or null.
    #[serde(deserialize_with = "crate::serde_util::required")]
    pub receiver_id: Option<Uuid>,
    /// Whether it sends at all.
    pub master_enable: bool,
    /// One leg, or two with SMPTE ST 2022-7.
    pub transport_params: Vec<SenderLeg>,
}

/// The body of a Sender's `PATCH /staged` (`sender-stage-schema.json`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(remote = "Self")]
pub struct SenderPatch {
    /// Absent, null or a Receiver.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::serde_util::absent_or_null"
    )]
    pub receiver_id: Option<Option<Uuid>>,
    /// Absent or the new value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_enable: Option<bool>,
    /// An activation, or a cancellation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation: Option<Activation>,
    /// Every leg, each with only the keys to change (`{}` for none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport_params: Option<Vec<SenderLeg>>,
}
crate::serde_util::object_only!(SenderPatch);

/// A Receiver's staged or active parameters, less `activation`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReceiverStaged {
    /// The NMOS Sender it receives, or null.
    #[serde(deserialize_with = "crate::serde_util::required")]
    pub sender_id: Option<Uuid>,
    /// Whether it receives at all.
    pub master_enable: bool,
    /// The transport file staged or in use.
    pub transport_file: TransportFile,
    /// One leg, or two with SMPTE ST 2022-7.
    pub transport_params: Vec<ReceiverLeg>,
}

/// The body of a Receiver's `PATCH /staged` (`receiver-stage-schema.json`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(remote = "Self")]
pub struct ReceiverPatch {
    /// Absent, null or a Sender.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::serde_util::absent_or_null"
    )]
    pub sender_id: Option<Option<Uuid>>,
    /// Absent or the new value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_enable: Option<bool>,
    /// An activation, or a cancellation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation: Option<Activation>,
    /// A transport file to stage (both keys null clears it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport_file: Option<TransportFile>,
    /// Every leg, each with only the keys to change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport_params: Option<Vec<ReceiverLeg>>,
}
crate::serde_util::object_only!(ReceiverPatch);

/// Reads a `PATCH /staged` body: an object only, with the error as a 400.
fn read_patch<T: for<'de> Deserialize<'de>>(v: serde_json::Value) -> Result<T, NmosError> {
    if !v.is_object() {
        return Err(NmosError::bad_request(
            "the staged parameters must be a JSON object",
        ));
    }
    serde_json::from_value(v).map_err(|e| {
        NmosError::bad_request("the request does not meet the staging schema")
            .with_debug(e.to_string())
    })
}

fn read_patch_bytes<T: for<'de> Deserialize<'de>>(body: &[u8]) -> Result<T, NmosError> {
    crate::json_memory::check_body(body)?;
    let v: serde_json::Value = serde_json::from_slice(body)
        .map_err(|e| NmosError::bad_request("the request is not JSON").with_debug(e.to_string()))?;
    read_patch(v)
}

impl SenderPatch {
    /// Reads a body (or a bulk element's `params`); 400 if it is not an
    /// object meeting `sender-stage-schema.json`.
    pub fn from_value(v: serde_json::Value) -> Result<SenderPatch, NmosError> {
        read_patch(v)
    }

    /// Reads a body from bytes; 413 if it would take more than 8 MiB of
    /// memory once read, 400 if it is not JSON, or as
    /// [`from_value`](Self::from_value).
    pub fn from_json(body: &[u8]) -> Result<SenderPatch, NmosError> {
        read_patch_bytes(body)
    }
}

impl ReceiverPatch {
    /// Reads a body (or a bulk element's `params`); 400 if it is not an
    /// object meeting `receiver-stage-schema.json`.
    pub fn from_value(v: serde_json::Value) -> Result<ReceiverPatch, NmosError> {
        read_patch(v)
    }

    /// Reads a body from bytes; 413 if it would take more than 8 MiB of
    /// memory once read, 400 if it is not JSON, or as
    /// [`from_value`](Self::from_value).
    pub fn from_json(body: &[u8]) -> Result<ReceiverPatch, NmosError> {
        read_patch_bytes(body)
    }
}

impl ReceiverPatch {
    /// Puts the parameters read from the patch's transport file in place
    /// of the staged ones, for a Receiver of `legs` legs, with the patch's
    /// own `transport_params` on top (IS-05 "Staged Requests Precedence":
    /// the file and the request's parameters are the whole new
    /// description, the request's keys winning).
    ///
    /// The caller reads the file (this crate has no SDP parser), one leg
    /// per media path it describes, and calls this before
    /// [`Connection::patch`](super::Connection::patch) on every `PATCH`
    /// whose transport file has data (IS-05 asks the parameters be
    /// refilled each time). Then:
    /// - In each leg the file covers, the keys the file determines are set
    ///   whether the file names them or not: `source_ip` and
    ///   `multicast_ip` absent from the file's leg become null (any-source,
    ///   or unicast), `rtp_enabled` absent becomes true. So a stale source
    ///   filter does not survive an any-source file.
    /// - Legs beyond the file's (a one-path file on a two-leg Receiver)
    ///   get `rtp_enabled` false (IS-05 "Behaviour - RTP Transport Type",
    ///   the ST 2022-7 section); their other keys are left as staged.
    /// - Legs of the file beyond `legs` are dropped; legs of the request
    ///   beyond `legs` are kept, so the leg count check refuses them.
    pub fn fill_from_transport_file(&mut self, legs: usize, from_file: Vec<ReceiverLeg>) {
        let explicit = self.transport_params.take().unwrap_or_default();
        let mut out: Vec<ReceiverLeg> = from_file.into_iter().take(legs).collect();
        for leg in &mut out {
            leg.source_ip.get_or_insert(None);
            leg.multicast_ip.get_or_insert(None);
            leg.rtp_enabled.get_or_insert(true);
        }
        out.resize_with(legs, || ReceiverLeg {
            rtp_enabled: Some(false),
            ..ReceiverLeg::default()
        });
        for (leg, ex) in out.iter_mut().zip(&explicit) {
            leg.merge(ex);
        }
        // A request with more legs than the Receiver keeps them, so the
        // leg count check refuses it rather than this dropping them.
        out.extend(explicit.into_iter().skip(legs));
        self.transport_params = Some(out);
    }
}

/// `/staged` or `/active` as served: the parameters and `activation`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Response<E> {
    /// The parameters.
    #[serde(flatten)]
    pub params: E,
    /// The activation.
    pub activation: ActivationResponse,
}

/// A Sender's or a Receiver's staged parameters: what the state machine
/// needs to know of each. Sealed: implemented by [`SenderStaged`] and
/// [`ReceiverStaged`] only.
pub trait Endpoint: super::sealed::Sealed + Clone + Serialize + for<'de> Deserialize<'de> {
    /// Its leg type.
    type Leg: Leg;
    /// Its `PATCH` body.
    type Patch: Clone + Serialize + for<'de> Deserialize<'de>;

    /// The legs.
    fn legs(&self) -> &[Self::Leg];
    /// The patch's legs, if it has `transport_params`.
    fn patch_legs(p: &Self::Patch) -> Option<&[Self::Leg]>;
    /// The patch's activation, if any.
    fn patch_activation(p: &Self::Patch) -> Option<&Activation>;
    /// Rules of the patch beyond its legs and activation.
    fn check_patch(p: &Self::Patch) -> Result<(), NmosError>;
    /// Applies the patch: sets each key present, merges each leg.
    fn apply(&mut self, p: &Self::Patch);
}

fn merge_legs<L: Leg>(legs: &mut [L], patch: Option<&Vec<L>>) {
    if let Some(p) = patch {
        for (leg, pl) in legs.iter_mut().zip(p) {
            leg.merge(pl);
        }
    }
}

impl super::sealed::Sealed for SenderStaged {}
impl super::sealed::Sealed for ReceiverStaged {}

impl Endpoint for SenderStaged {
    type Leg = SenderLeg;
    type Patch = SenderPatch;

    fn legs(&self) -> &[SenderLeg] {
        &self.transport_params
    }
    fn patch_legs(p: &SenderPatch) -> Option<&[SenderLeg]> {
        p.transport_params.as_deref()
    }
    fn patch_activation(p: &SenderPatch) -> Option<&Activation> {
        p.activation.as_ref()
    }
    fn check_patch(_: &SenderPatch) -> Result<(), NmosError> {
        Ok(())
    }
    fn apply(&mut self, p: &SenderPatch) {
        if let Some(r) = p.receiver_id {
            self.receiver_id = r;
        }
        if let Some(m) = p.master_enable {
            self.master_enable = m;
        }
        merge_legs(&mut self.transport_params, p.transport_params.as_ref());
    }
}

impl Endpoint for ReceiverStaged {
    type Leg = ReceiverLeg;
    type Patch = ReceiverPatch;

    fn legs(&self) -> &[ReceiverLeg] {
        &self.transport_params
    }
    fn patch_legs(p: &ReceiverPatch) -> Option<&[ReceiverLeg]> {
        p.transport_params.as_deref()
    }
    fn patch_activation(p: &ReceiverPatch) -> Option<&Activation> {
        p.activation.as_ref()
    }
    fn check_patch(p: &ReceiverPatch) -> Result<(), NmosError> {
        match &p.transport_file {
            Some(f) => f.check(),
            None => Ok(()),
        }
    }
    fn apply(&mut self, p: &ReceiverPatch) {
        if let Some(s) = p.sender_id {
            self.sender_id = s;
        }
        if let Some(m) = p.master_enable {
            self.master_enable = m;
        }
        if let Some(f) = &p.transport_file {
            self.transport_file = f.clone();
        }
        merge_legs(&mut self.transport_params, p.transport_params.as_ref());
    }
}
