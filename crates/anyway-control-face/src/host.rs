// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The host of the face: what the face reads, and the one edit path.
//!
//! The rules every host keeps: the face holds its host in a [`HostCell`]
//! and never calls the device while inside it; the face has checked an
//! edit's input and asked [`Host::authorize`] before [`Host::apply`] sees
//! it; a host saves an edit (by its saving class: before the answer, or
//! lazily) before it returns `Ok`; an edit it refuses changes nothing.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use anyway_control_device::Refusal;

use crate::change::{Change, ChangeSource};
use crate::history::History;
use crate::model::{
    Applied, ClockStatus, DeviceFacts, DeviceState, EndpointId, FaceTime, Latency, Notice, Ports,
    ReceiverConfig, ReceiverStatus, Refused, RelayAnswer, RelayAsk, SenderConfig, SenderStatus,
    StreamFacts,
};

/// What the face needs of whoever runs the streams. No type of any
/// particular product: a host shows its settings in the face's model.
pub trait Host {
    /// The device's facts for GetDeviceInfo.
    fn info(&self) -> DeviceFacts;
    /// Now.
    fn now(&self) -> FaceTime;
    /// The device's name.
    fn name(&self) -> &str;
    /// Every receiver, in the host's order, with its status (`None` before
    /// it has one).
    fn receivers(&self, f: &mut dyn FnMut(EndpointId, &ReceiverConfig, Option<&ReceiverStatus>));
    /// Every send, in the host's order, with its status.
    fn senders(&self, f: &mut dyn FnMut(EndpointId, &SenderConfig, Option<&SenderStatus>));
    /// The output and input ports.
    fn ports(&self) -> Ports<'_>;
    /// The device states, in code order.
    fn device_states(&self) -> &[DeviceState];
    /// The clock; `None` for a device that runs none (read as no clock).
    fn clock(&self) -> Option<ClockStatus>;
    /// Each endpoint's latency.
    fn latencies(&self, f: &mut dyn FnMut(EndpointId, Latency));
    /// Each phantom switch's object number and power-loss restore flag;
    /// none on a device without phantom power.
    fn power_loss_restore(&self, f: &mut dyn FnMut(u32, bool)) {
        let _ = f;
    }
    /// What the host reads of a description; `None` when it does not
    /// parse.
    fn stream_facts(&self, sdp: &str) -> Option<StreamFacts>;
    /// Whether the host reads a send's address from its adaptation data
    /// (`anyway-route-send 1`'s group, port and session). False: the face
    /// does not read it, and [`Change::AddSender`]'s `at` is empty.
    fn takes_send_address(&self) -> bool {
        false
    }
    /// The Label the host keeps for one of the face's objects
    /// ([`Change::SetObjectLabel`]); `None` (the default) when none was
    /// set, and the object answers its role.
    fn object_label(&self, object: crate::model::FaceObject) -> Option<String> {
        let _ = object;
        None
    }
    /// The one edit path. Saves before `Ok`.
    fn apply(
        &mut self,
        now: FaceTime,
        src: &ChangeSource,
        change: Change,
    ) -> Result<Applied, Refused>;
    /// What changed since last taken, for the announcer.
    fn take_notices(&mut self, out: &mut Vec<Notice>);
    /// The hook (secure-control R2), asked before every change. By default
    /// it allows all; the host records the source.
    fn authorize(&self, src: &ChangeSource, change: &Change) -> Result<(), Refusal> {
        let _ = (src, change);
        Ok(())
    }
    /// Starts, renews or stops a relay (AnywayEngine class version 3,
    /// capability bit 8), once the face has checked the input, the
    /// session's role and the hook ([`Change::Relay`]). The answer is the
    /// variant of the ask: [`RelayAnswer::Started`] for a start, and so on.
    /// A stream or relay the host does not have is [`Refused::Unknown`];
    /// a relay past the host's caps is [`Refused::TooMany`]. By default the
    /// host relays nothing: [`Refused::NotImplemented`].
    fn relay(
        &mut self,
        now: FaceTime,
        src: &ChangeSource,
        ask: RelayAsk,
    ) -> Result<RelayAnswer, Refused> {
        let _ = (now, src, ask);
        Err(Refused::NotImplemented)
    }
    /// The history ring.
    fn history(&self) -> &History;
    /// The engine's facts (feature `engine`); `None` for a device that is
    /// not an engine.
    #[cfg(feature = "engine")]
    fn engine(&self) -> Option<&dyn crate::engine::EngineFacts> {
        None
    }
}

/// How the face reaches its host: a `std` mutex ([`MutexCell`], feature
/// `std`), or on a microcontroller a blocking mutex taken in thread mode
/// that leaves interrupts on. Not a critical section: [`Host::apply`]
/// saves to flash before it returns, and interrupts (PTP timestamps, audio
/// DMA) must keep running through that write. `with` runs `f` once, with
/// the host held.
pub trait HostCell {
    /// Runs `f` with the host.
    fn with<R>(&self, f: impl FnOnce(&mut dyn Host) -> R) -> R;
}

/// A host cell as the face's objects hold it: object-safe.
pub(crate) trait DynCell: Send {
    fn run(&self, f: &mut dyn FnMut(&mut dyn Host));
}

impl<C: HostCell + Send> DynCell for C {
    fn run(&self, f: &mut dyn FnMut(&mut dyn Host)) {
        self.with(|h| f(h));
    }
}

/// A boxed cell.
pub(crate) type Cell = Box<dyn DynCell>;

/// Runs `f` with the host behind `cell`.
pub(crate) fn with<R>(cell: &dyn DynCell, f: impl FnOnce(&mut dyn Host) -> R) -> R {
    let mut f = Some(f);
    let mut result = None;
    cell.run(&mut |h| {
        if let Some(f) = f.take() {
            result = Some(f(h));
        }
    });
    result.expect("a host cell runs its function once")
}

/// A host behind a `std` mutex, shared by clones. A thread that panicked
/// while holding it does not stop the others.
#[cfg(feature = "std")]
pub struct MutexCell<H>(std::sync::Arc<std::sync::Mutex<H>>);

#[cfg(feature = "std")]
impl<H> Clone for MutexCell<H> {
    fn clone(&self) -> Self {
        MutexCell(self.0.clone())
    }
}

#[cfg(feature = "std")]
impl<H> MutexCell<H> {
    /// A cell holding `host`.
    pub fn new(host: H) -> MutexCell<H> {
        MutexCell(std::sync::Arc::new(std::sync::Mutex::new(host)))
    }

    /// The host, held.
    pub fn lock(&self) -> std::sync::MutexGuard<'_, H> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(feature = "std")]
impl<H: Host> HostCell for MutexCell<H> {
    fn with<R>(&self, f: impl FnOnce(&mut dyn Host) -> R) -> R {
        let mut guard = self.lock();
        f(&mut *guard)
    }
}

#[cfg(feature = "std")]
impl<H> core::fmt::Debug for MutexCell<H> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("MutexCell(..)")
    }
}
