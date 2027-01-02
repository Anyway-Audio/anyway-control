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
    ReceiverConfig, ReceiverStatus, Refused, SenderConfig, SenderStatus, StreamFacts,
};

/// What the face needs of whoever runs the streams. No type of any
/// particular product: a host shows its settings in the face's model.
pub trait Host {
    /// The device's facts for GetDeviceInfo.
    fn info(&self) -> DeviceFacts;
    /// Now.
    fn now(&self) -> FaceTime;
    /// The instance of the running device: 16 random bytes, drawn anew at
    /// each start and the same on every connection until it ends, for
    /// GetInstance. None (the default) answers NotImplemented; so do 16
    /// zeros.
    ///
    /// Two connections that read one device ID and one instance lead to one
    /// device (at two addresses, or at another than before). One device ID
    /// and two instances at the same time are two devices, made from one
    /// image say. An instance that changed is a restart, or another device.
    ///
    /// It is no proof of who answers: any device can read another's and say
    /// it. A host takes it from the system's random source, never from its
    /// device ID, clock or address, and keeps it in memory only: written to
    /// a disk it would be copied with it, and it belongs in no log.
    fn instance(&self) -> Option<[u8; 16]> {
        None
    }
    /// The device's name.
    fn name(&self) -> &str;
    /// The device manager's DeviceRole (3.6), set with
    /// [`Change::SetDeviceRole`]; empty (the
    /// default) when the host keeps none. A host keeps it within
    /// `MAX_TEXT_LEN` bytes: a longer one is not served.
    fn device_role(&self) -> &str {
        ""
    }
    /// Every receiver, in the host's order, with its status (`None` before
    /// it has one).
    fn receivers(&self, f: &mut dyn FnMut(EndpointId, &ReceiverConfig, Option<&ReceiverStatus>));
    /// Every send, in the host's order, with its status.
    fn senders(&self, f: &mut dyn FnMut(EndpointId, &SenderConfig, Option<&SenderStatus>));
    /// The output and input ports.
    fn ports(&self) -> Ports<'_>;
    /// Outputs beside those of [`Host::ports`], each by its number and
    /// name, in ascending order: numbers after the last of those
    /// (`ports().outputs.len()`), none twice, with gaps, as of a second
    /// sound output of the machine. A number is a `u16`: 65,535 is the
    /// most of any output, these included. They are ports like the
    /// others, listed after them; AddPort and DeletePort mean those of
    /// `ports` alone. A host that breaks the order or repeats a number is
    /// caught by a debug assertion when its ports are listed. None by
    /// default.
    fn more_outputs(&self, f: &mut dyn FnMut(u16, &str)) {
        let _ = f;
    }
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
    /// Whether the host takes a unicast address (and its port) from a
    /// send's adaptation data, and nothing else of it, when it does not
    /// take the whole address ([`Host::takes_send_address`] false): a send
    /// to the caller (a phone that hears no multicast). Text that asks for
    /// no unicast address is not read, as for a host that takes none (no
    /// group, port or session id reaches the host, and text of another
    /// format is not refused); text that asks for one is read as
    /// `anyway-route-send 1` and refused as it says (see
    /// `transport::requested_unicast`). False by default.
    fn takes_unicast_send_address(&self) -> bool {
        false
    }
    /// Whether a send may have a channel with no input: silent, and the
    /// others keep their numbers. Its place in the send's sources is 0.
    /// False: every channel up to the last has an input.
    fn takes_send_gaps(&self) -> bool {
        false
    }
    /// Whether it does [`Change::SetSenderAddress`]. False:
    /// SetEndpointAdaptationData on a send is ParameterError.
    fn moves_sends(&self) -> bool {
        false
    }
    /// Its checks (`numbers::check`), at most 64, each alert too on a
    /// device without AnywayEngine; `None` (the default) answers
    /// NotImplemented. Called with the host held: it answers what it has
    /// looked at already and starts nothing. It pushes [`Notice::Checks`]
    /// when a result or a text changes, at most once a second.
    fn checks(&self) -> Option<Vec<crate::wire::CheckEntry>> {
        None
    }
    /// The device's report, blanked, at most `limits::REPORT_BYTES`.
    /// Called with the host held: one that takes long to make is made
    /// elsewhere, and [`Refused::NotYet`] answers until it is there.
    ///
    /// # Errors
    ///
    /// Why it gives none; [`Refused::NotImplemented`] by default.
    fn report(&self) -> Result<crate::wire::ReportEntry, Refused> {
        Err(Refused::NotImplemented)
    }
    /// The Label of the Identify object: what shows the device ("Screen",
    /// "Lamp", "Tone", "Nothing to show"). `None` (the default): the face
    /// adds no such object. The device's own code shows it while
    /// `Face::identify` is active, and ends that after 10 s.
    fn identifies(&self) -> Option<String> {
        None
    }
    /// The Label the host keeps for one of the face's objects
    /// ([`Change::SetObjectLabel`]); `None` (the default) when none was
    /// set, and the object answers its role.
    fn object_label(&self, object: crate::model::FaceObject) -> Option<String> {
        let _ = object;
        None
    }
    /// The control port and the system interfaces the device is controlled
    /// over, for the control network object. By default none known: port 0
    /// and no interface.
    fn control_network(&self) -> crate::model::ControlNetworkFacts {
        crate::model::ControlNetworkFacts::default()
    }
    /// The one edit path. Saves before `Ok`.
    fn apply(
        &mut self,
        now: FaceTime,
        src: &ChangeSource,
        change: Change,
    ) -> Result<Applied, Refused>;
    /// Why the last [`Host::apply`] was refused, in words and by number,
    /// taken: asked once after each that was. `None` (the default): the
    /// status is all there is. GetRefusal gives it to the session that
    /// asked for the change.
    fn refusal(&mut self) -> Option<crate::wire::ReasonEntry> {
        None
    }
    /// The numbers and details of each of `texts`, in their order: texts
    /// this device gave in English (a history line, an event, a state), as
    /// they read there; no parts for one it does not know or has no number
    /// for. `None` (the default) for a device that numbers nothing:
    /// GetTextDetails answers NotImplemented.
    fn text_details(&self, texts: &[String]) -> Option<Vec<Vec<crate::wire::PartEntry>>> {
        let _ = texts;
        None
    }
    /// What changed since last taken, for the announcer.
    fn take_notices(&mut self, out: &mut Vec<Notice>);
    /// The hook (secure-control R2), asked before every change. By default
    /// it allows all; the host records the source.
    fn authorize(&self, src: &ChangeSource, change: &Change) -> Result<(), Refusal> {
        let _ = (src, change);
        Ok(())
    }
    /// The history ring.
    fn history(&self) -> &History;
    /// The engine's facts (feature `engine`); `None` for a device that is
    /// not an engine.
    #[cfg(feature = "engine")]
    fn engine(&self) -> Option<&dyn crate::engine::EngineFacts> {
        None
    }
    /// What the AnywayRoutes object shows; `None` (the default), the face
    /// adds no such object.
    #[cfg(feature = "engine")]
    fn routes(&self) -> Option<&dyn crate::routes::RoutesFacts> {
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
