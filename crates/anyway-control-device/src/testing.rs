// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Test helpers: [`Peer`], a scripted controller that reaches the device
//! through bytes only, as a network peer would, using `anyway-control-ocp1` to encode
//! and decode; and [`Echo`], an object of any class that answers every method
//! with sampled values and records what it was sent.

use crate::{Context, Device, Object, SessionId};
use alloc::vec::Vec;
use anyway_control_model::{ClassInfo, MethodId, MethodInfo, OcaStatus};
use anyway_control_ocp1::{
    decode_pdu, encode_pdu, from_bytes, sample, Command, Decode, Encode, Framer, KeepAlive, Params,
    Pdu, Rng,
};

/// One controller session on a [`Device`]. Its helpers panic when the
/// device misbehaves (no answer, bytes that do not decode), which fails the
/// test.
#[derive(Debug)]
pub struct Peer {
    session: SessionId,
    next_handle: u32,
    framer: Framer,
    notifications: Vec<Vec<u8>>,
    /// The time given to the device with every call, in milliseconds.
    pub now: u64,
}

impl Peer {
    /// Opens a session on `dev`.
    ///
    /// # Panics
    ///
    /// When the device refuses the session.
    pub fn connect(dev: &mut Device) -> Peer {
        Peer::connect_with(dev, crate::Access::Full)
    }

    /// Opens a session on `dev` with `access`.
    ///
    /// # Panics
    ///
    /// When the device refuses the session.
    pub fn connect_with(dev: &mut Device, access: crate::Access) -> Peer {
        Peer::connect_as(dev, crate::Grant::from(access))
    }

    /// Opens a session on `dev` holding `grant`.
    ///
    /// # Panics
    ///
    /// When the device refuses the session.
    pub fn connect_as(dev: &mut Device, grant: crate::Grant) -> Peer {
        let session = dev
            .connect_as(0, grant)
            .expect("the device refused the session")
            .session;
        Peer {
            session,
            next_handle: 1,
            framer: Framer::default(),
            notifications: Vec::new(),
            now: 0,
        }
    }

    /// A peer for `session`, which the caller opened itself (with
    /// [`Device::connect_as`], to see whether it is admitted).
    pub fn adopt(session: SessionId) -> Peer {
        Peer {
            session,
            next_handle: 1,
            framer: Framer::default(),
            notifications: Vec::new(),
            now: 0,
        }
    }

    /// The session's id on the device.
    pub fn session(&self) -> SessionId {
        self.session
    }

    /// Calls `method` on object `ono` with `params`, response required:
    /// the outputs when the status is `OK`, else the status.
    ///
    /// # Panics
    ///
    /// When no response with the command's handle comes back, or its status
    /// or outputs do not decode as `R`.
    pub fn call<P: Params, R: Params>(
        &mut self,
        dev: &mut Device,
        ono: u32,
        method: MethodId,
        params: &P,
    ) -> Result<R, OcaStatus> {
        let handle = self.next_handle;
        self.next_handle = self.next_handle.wrapping_add(1);
        let mut buf = Vec::new();
        let command =
            Command::with_params(handle, ono, method, params, &mut buf).expect("params encode");
        let mut pdu = Vec::new();
        encode_pdu(
            &Pdu::Commands {
                response_required: true,
                messages: alloc::vec![command],
            },
            &mut pdu,
        )
        .expect("command encodes");
        for back in self.send_raw(dev, &pdu) {
            let decoded = decode_pdu(&back).expect("the device sent a PDU that does not decode");
            let Pdu::Responses(responses) = decoded.pdu else {
                continue;
            };
            if let Some(r) = responses.iter().find(|r| r.handle == handle) {
                let status = r.oca_status().expect("a known status");
                if status != OcaStatus::OK {
                    return Err(status);
                }
                return Ok(r.params::<R>().expect("outputs decode"));
            }
        }
        panic!("no response to handle {handle}");
    }

    /// Sends a keep-alive PDU of interval `k` (which must not be zero; see
    /// [`Peer::send_raw`] for that), then returns what [`Peer::send_raw`]
    /// does.
    ///
    /// # Panics
    ///
    /// When `k` is zero, or the device's output does not frame.
    pub fn keep_alive(&mut self, dev: &mut Device, k: KeepAlive) -> Vec<Vec<u8>> {
        let mut pdu = Vec::new();
        encode_pdu(&Pdu::KeepAlive(k), &mut pdu).expect("keep-alive interval must not be zero");
        self.send_raw(dev, &pdu)
    }

    /// Sends `bytes` as received on this session, then returns every whole
    /// PDU the device queued in reply except notifications, which are kept
    /// for [`Peer::take_notifications`].
    ///
    /// # Panics
    ///
    /// When the device's output does not frame.
    pub fn send_raw(&mut self, dev: &mut Device, bytes: &[u8]) -> Vec<Vec<u8>> {
        dev.receive(self.session, bytes, self.now);
        self.poll(dev)
    }

    /// Takes what the device queued for this session without sending
    /// anything: every whole PDU except notifications, which are kept for
    /// [`Peer::take_notifications`].
    ///
    /// # Panics
    ///
    /// When the device's output does not frame.
    pub fn poll(&mut self, dev: &mut Device) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        dev.transmit(self.session, &mut out);
        self.framer.push(&out);
        let mut pdus = Vec::new();
        while let Some(pdu) = self.framer.next_pdu().expect("the device's output frames") {
            match pdu.get(7) {
                Some(2 | 5) => self.notifications.push(pdu),
                _ => pdus.push(pdu),
            }
        }
        pdus
    }

    /// The notification PDUs received so far, whole, oldest first; they are
    /// forgotten here.
    pub fn take_notifications(&mut self) -> Vec<Vec<u8>> {
        core::mem::take(&mut self.notifications)
    }
}

/// An object of class `class` that implements every method of every class
/// trait. Each call appends (method ID, the inputs re-encoded to bytes, an
/// opaque last input as its raw bytes) to `calls`, then answers with values
/// decoded from [`sample`] bytes drawn from `rng`, appending (method ID,
/// the outputs encoded as the response carries them) to `answers`. A method
/// with an output that `sample` cannot draw (those [`Echo::unsampled`]
/// lists) is recorded in `calls` and answers `NotImplemented`, with no entry
/// in `answers`. Calls go through the dispatch function of `class`, so an
/// `Echo` can sit in a [`Device`] at any object number.
#[derive(Debug)]
pub struct Echo {
    pub class: &'static ClassInfo,
    pub rng: Rng,
    pub calls: Vec<(MethodId, Vec<u8>)>,
    pub answers: Vec<(MethodId, Vec<u8>)>,
}

impl Echo {
    /// An `Echo` of class `class`, drawing its answers from `Rng::new(seed)`.
    pub fn new(class: &'static ClassInfo, seed: u64) -> Echo {
        Echo {
            class,
            rng: Rng::new(seed),
            calls: Vec::new(),
            answers: Vec::new(),
        }
    }

    /// The method `id` of `self.class` or an ancestor (not an old name).
    fn method(&self, id: MethodId) -> Option<&'static MethodInfo> {
        let mut level = Some(self.class);
        while let Some(k) = level {
            if let Some(m) = k
                .methods
                .iter()
                .find(|m| m.id == id && m.alias_of.is_none())
            {
                return Some(m);
            }
            level = k.parent;
        }
        None
    }

    /// Called by the generated trait functions: records a call of `id` with
    /// `inputs` (and an opaque `rest`), then samples every output. An
    /// output `sample` cannot draw is `NotImplemented`; inputs that do not
    /// encode, or a method the class does not have, `DeviceError`.
    pub(crate) fn answer(
        &mut self,
        id: MethodId,
        inputs: &[&dyn Encode],
        rest: Option<&[u8]>,
    ) -> Result<EchoAnswer<'_>, OcaStatus> {
        let mut bytes = Vec::new();
        for i in inputs {
            i.encode(&mut bytes).map_err(|_| OcaStatus::DeviceError)?;
        }
        bytes.extend_from_slice(rest.unwrap_or_default());
        self.calls.push((id, bytes));
        let method = self.method(id).ok_or(OcaStatus::DeviceError)?;
        let mut samples = Vec::new();
        for p in method.outputs {
            samples.push(sample(&p.ty, &mut self.rng).ok_or(OcaStatus::NotImplemented)?);
        }
        Ok(EchoAnswer {
            echo: self,
            id,
            samples: samples.into_iter(),
            bytes: Vec::new(),
        })
    }
}

/// The sampled outputs of one call of an [`Echo`], taken in order by the
/// generated trait functions.
#[derive(Debug)]
pub(crate) struct EchoAnswer<'a> {
    echo: &'a mut Echo,
    id: MethodId,
    samples: alloc::vec::IntoIter<Vec<u8>>,
    bytes: Vec<u8>,
}

impl EchoAnswer<'_> {
    /// The next output, decoded from its sample, and kept re-encoded for
    /// `answers`; `DeviceError` when there is none or it does not round-trip.
    pub(crate) fn output<T: Decode + Encode>(&mut self) -> Result<T, OcaStatus> {
        let bytes = self.samples.next().ok_or(OcaStatus::DeviceError)?;
        let value: T = from_bytes(&bytes).map_err(|_| OcaStatus::DeviceError)?;
        value
            .encode(&mut self.bytes)
            .map_err(|_| OcaStatus::DeviceError)?;
        Ok(value)
    }

    /// Records the outputs taken in `answers`.
    pub(crate) fn done(self) {
        self.echo.answers.push((self.id, self.bytes));
    }
}

impl Object for Echo {
    fn class(&self) -> &'static ClassInfo {
        self.class
    }

    fn dispatch(
        &mut self,
        cx: &mut Context<'_>,
        method: MethodId,
        param_count: u8,
        params: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<u8, OcaStatus> {
        let class = self.class.name;
        crate::generated::dispatch_by_class(self, class, cx, method, param_count, params, out)
            .unwrap_or(Err(OcaStatus::BadMethod))
    }

    fn as_any_mut(&mut self) -> &mut dyn core::any::Any {
        self
    }
}
