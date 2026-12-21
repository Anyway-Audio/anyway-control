// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Every edit a controller can ask of a device, as one [`Change`] each, and
//! who asks ([`ChangeSource`]). The face checks the input and asks the
//! host's [`Host::authorize`](crate::Host::authorize) before the host sees
//! a change; [`Change::need`] is what the change needs of the session's
//! role (secure-control R2).

use alloc::string::String;
use alloc::vec::Vec;

use anyway_control_device::{Grant, Need, Principal, Role, Via};

use crate::history::Source;
use crate::model::{
    ClockSettings, EndpointId, FaceObject, MapEntry, NewSender, PortRef, ReceiverConfig, RelayAsk,
    SendAt, StreamRef,
};

/// One edit.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Change {
    /// The device's name.
    Rename(String),
    /// A new receiver; the host gives its endpoint.
    AddReceiver(ReceiverConfig),
    /// A second path for receiver `id`; the host gives its endpoint.
    AddPath { id: EndpointId, sdp: Option<String> },
    /// Removes a receiver or a send.
    Remove(EndpointId),
    /// Removes a second path, by its endpoint.
    RemovePath(EndpointId),
    /// A receiver's map, checked against the output ports.
    SetMap { id: EndpointId, map: Vec<MapEntry> },
    /// Enables or disables a receiver or a send.
    SetEnabled { id: EndpointId, on: bool },
    /// A receiver's label, or a send's name (its label).
    SetLabel { id: EndpointId, label: String },
    /// The stream a receiver follows.
    SetSource { id: EndpointId, stream: StreamRef },
    /// A new send, at what `at` asks (empty unless the host takes a send's
    /// address); the host gives its endpoint.
    AddSender { sender: NewSender, at: SendAt },
    /// A send's input ports, channel 1 first, checked against the inputs.
    SetSenderSources { id: EndpointId, sources: Vec<u16> },
    /// A new group the host picks for send `id`.
    RepickGroup(EndpointId),
    /// A receiver's link offset, in microseconds.
    SetLinkOffset { id: EndpointId, us: u32 },
    /// The PTP settings.
    SetClock(ClockSettings),
    /// Whether phantom switch `ono` is turned on again after a power loss.
    SetPowerLossRestore { ono: u32, on: bool },
    /// A software restart, after the answer.
    Restart,
    /// A factory reset, after the answer: the device ID is kept.
    FactoryReset,
    /// Resets an endpoint's counters. The face keeps the offsets itself:
    /// it checks the need and asks [`Host::authorize`](crate::Host::authorize),
    /// and never passes this change to `apply`.
    ResetCounters(EndpointId),
    /// An output's or an input's name (the transport object's
    /// SetPortName); the port is checked against the device's.
    SetPortName { port: PortRef, name: String },
    /// A port added after the last of its direction (the transport
    /// object's AddPort), on a device with settable ports (capability bit
    /// 17): `port` is the new one, numbered one past the last; `name` may
    /// be empty, and the host then names it.
    AddPort { port: PortRef, name: String },
    /// The last port of its direction removed (the transport object's
    /// DeletePort), on a device with settable ports. Routes on it are the
    /// host's to keep or drop, and to say.
    DeletePort(PortRef),
    /// Acknowledges alert `seq` as its text reads (AnywayEngine). Kept by
    /// the face, like [`Change::ResetCounters`]: never passed to `apply`.
    AcknowledgeAlert { seq: u64, text: String },
    /// Records the newest event as a cutoff every controller reads and
    /// applies, the log itself untouched (AnywayEngine). Kept by the face:
    /// never passed to `apply`.
    ClearEvents,
    /// The Label of one of the face's objects (its SetLabel,
    /// AES70-1-2024 8.3.2), at most `MAX_TEXT_LEN` bytes; empty is allowed.
    /// The host keeps it and answers it from [`Host::object_label`](crate::Host::object_label).
    SetObjectLabel { object: FaceObject, label: String },
    /// Starts, renews or stops a relay (AnywayEngine class version 3).
    /// Never passed to `apply`: the face asks
    /// [`Host::relay`](crate::Host::relay) once the hook allows it.
    Relay(RelayAsk),
}

impl Change {
    /// What the change needs of the session's role: the Need of the method
    /// that asks for it.
    pub fn need(&self) -> Need {
        match self {
            Change::AddReceiver(_)
            | Change::AddPath { .. }
            | Change::Remove(_)
            | Change::RemovePath(_)
            | Change::SetMap { .. }
            | Change::SetEnabled { .. }
            | Change::SetSource { .. }
            | Change::AddSender { .. }
            | Change::SetSenderSources { .. }
            | Change::RepickGroup(_)
            | Change::SetLinkOffset { .. }
            | Change::AcknowledgeAlert { .. }
            | Change::ClearEvents
            | Change::Relay(_) => Need::Operate,
            Change::Rename(_)
            | Change::SetLabel { .. }
            | Change::SetClock(_)
            | Change::SetPowerLossRestore { .. }
            | Change::Restart
            | Change::FactoryReset
            | Change::ResetCounters(_)
            | Change::SetPortName { .. }
            | Change::AddPort { .. }
            | Change::DeletePort(_)
            | Change::SetObjectLabel { .. } => Need::Administer,
        }
    }

    /// The endpoint it is about, if one.
    pub fn endpoint(&self) -> Option<EndpointId> {
        match self {
            Change::AddPath { id, .. }
            | Change::SetMap { id, .. }
            | Change::SetEnabled { id, .. }
            | Change::SetLabel { id, .. }
            | Change::SetSource { id, .. }
            | Change::SetSenderSources { id, .. }
            | Change::SetLinkOffset { id, .. } => Some(*id),
            Change::Remove(id)
            | Change::RemovePath(id)
            | Change::RepickGroup(id)
            | Change::ResetCounters(id) => Some(*id),
            _ => None,
        }
    }
}

/// Who asks for a change: the session's grant (principal, role, way in,
/// peer), or the device's own code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangeSource {
    pub grant: Grant,
}

impl ChangeSource {
    /// The device's own code: a local admin.
    pub fn device() -> ChangeSource {
        ChangeSource {
            grant: Grant::new(Principal::local(), Role::Admin, Via::Local),
        }
    }

    /// The session holding `grant`, or the device's own code when `None`.
    pub fn of(grant: Option<&Grant>) -> ChangeSource {
        grant.map_or_else(ChangeSource::device, |g| ChangeSource { grant: g.clone() })
    }

    /// The source a history line records.
    pub fn source(&self) -> Source {
        if self.grant.via == Via::Local && self.grant.principal == Principal::local() {
            return Source::device();
        }
        Source::of(&self.grant)
    }
}
