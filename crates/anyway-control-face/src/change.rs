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
    ClockSettings, EndpointId, FaceObject, MapEntry, NewSender, PortRef, ReceiverConfig, SendAt,
    StreamRef,
};
use crate::wire::{DanteReceiverEntry, DanteSourceEntry};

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
    /// The device manager's DeviceRole (3.6). Empty clears it.
    SetDeviceRole(String),
    /// The engine's trusted-leader list (AnywayEngine): follow only these
    /// grandmasters, by clock identity in the form
    /// `00-1D-C1-FF-FE-12-34-56` (upper case, checked by the face), at most
    /// [`TRUSTED_LEADERS_MAX`](crate::engine::TRUSTED_LEADERS_MAX); the
    /// engine's own clock always counts as listed. `None` turns the list
    /// off: the best clock heard leads, as by default.
    SetTrustedLeaders(Option<Vec<String>>),
    /// Follows the step the engine's step guard holds (AnywayEngine), the
    /// one the controller read: `by_ns`, new minus old, in nanoseconds.
    /// The face checks it is the one held now.
    AcceptStep { by_ns: i64 },
    /// The group of outputs that is the computer's own choice (kind 1 of
    /// AnywayEngine's OutputGroups) plays on what the computer uses now:
    /// for when the output it played on is gone. `id`: that output, as the
    /// controller read it (NextID). The face checks that the group is
    /// silent now and that this is where it would go; the computer may use
    /// another by the time the host moves it, which then moves nothing.
    MoveSpeakers { id: String },
    /// A Dante line for `receiver` (AnywayEngine), of 1 to 8 channels,
    /// silent at first. The host makes its number, address and session and
    /// answers [`Applied::DanteLine`](crate::model::Applied::DanteLine).
    AddDanteLine {
        receiver: DanteReceiverEntry,
        channels: u16,
    },
    /// The Dante line `uid`, which the face checked is there, removed.
    RemoveDanteLine { uid: [u8; 16] },
    /// What channel `channel` (from 1) of a Dante line carries; `None`,
    /// silence. The source it has already, given again, is a person's word
    /// that the device found for it now is the right one.
    SetDanteRoute {
        uid: [u8; 16],
        channel: u16,
        source: Option<DanteSourceEntry>,
    },
    /// Device `device_id`, which answers to the name of a Dante line's
    /// receiver now, is its receiver from here on.
    AcceptDanteReceiver { uid: [u8; 16], device_id: [u8; 16] },
    /// The delay of every Dante line, 5 or 10 ms.
    SetDanteDelay { ms: u16 },
    /// The computers that carry the Dante lines, first to last, each once.
    /// A host that knows no spares refuses more than one
    /// ([`Refused::OutOfRange`](crate::model::Refused::OutOfRange)).
    SetDanteChain(Vec<[u8; 16]>),
    /// Another computer's Dante document, in the form
    /// [`EngineFacts::dante_document`](crate::engine::EngineFacts::dante_document)
    /// answers: joined with this one's, the newer of each part holding.
    /// Answers [`Applied::DanteDocument`](crate::model::Applied::DanteDocument).
    PutDanteDocument(Vec<u8>),
    /// A person's word that the receiver of the Dante line `uid` is set up
    /// in Dante Controller, or that it is not. The host keeps it with the
    /// line and checks nothing.
    SetDanteSetUp { uid: [u8; 16], set_up: bool },
    /// A Dante output block named `name` (class version 7), of `channels`
    /// channels, sent by the engine `home` while it is heard; silent at
    /// first. The face checks the name, 1 to 8 channels and a home that is
    /// not zero; which sizes there are is the host's (it refuses others as
    /// [`Refused::OutOfRange`](crate::model::Refused::OutOfRange)). The
    /// host makes its number, address and session and answers
    /// [`Applied::DanteLine`](crate::model::Applied::DanteLine) with its UID.
    AddDanteBlock {
        name: String,
        channels: u16,
        home: [u8; 16],
    },
    /// The block `uid`, which the face checked is there, named `name`.
    RenameDanteBlock { uid: [u8; 16], name: String },
    /// The label of channel `channel` (from 1, within the block) of the
    /// block `uid`; empty: none.
    SetDanteLabel {
        uid: [u8; 16],
        channel: u16,
        label: String,
    },
    /// The delay of the block `uid`, 5 or 10 ms.
    SetDanteBlockDelay { uid: [u8; 16], ms: u16 },
    /// The engine that sends the block `uid` while it is heard, not zero.
    SetDanteBlockHome { uid: [u8; 16], home: [u8; 16] },
    /// This engine gives up to the engine `id`, now, the blocks it sends
    /// that `id` would take; given its own ID, it takes over now what it
    /// would otherwise take only at the next change (Take over now). The
    /// face checks only that `id` is not zero.
    TakeOverDanteBlocks([u8; 16]),
    /// The engines that may send the Dante output blocks (class version
    /// 7), first to last, each once, with its rank
    /// (`numbers::dante_rank`): at most one primary and one secondary. What
    /// SetDanteChain asks of an engine that has blocks; one of the form
    /// without ranks ranks none. A host that knows no spares refuses more
    /// than one ([`Refused::OutOfRange`](crate::model::Refused::OutOfRange)).
    SetDanteBlockChain(Vec<([u8; 16], u8)>),
    /// The blocks, top first (class version 7): each UID once, none zero,
    /// at most 256. The first has the best place when engines go offline.
    /// A UID the host does not know is the host's to refuse
    /// ([`Refused::Unknown`](crate::model::Refused::Unknown)); a block the
    /// list leaves out keeps its place after those named.
    ///
    /// `take_over` is true when the person confirmed that the block
    /// dragged takes over at once: the host does a scoped fresh placement
    /// in the same change of the document.
    SetDanteBlockOrder {
        uids: Vec<[u8; 16]>,
        take_over: bool,
    },
    /// Blocks back to their homes, the rest where they fit best (class
    /// version 7). What moves is silent for a moment.
    RebalanceDanteBlocks,
    /// A send's address: the group, the port or both
    /// (SetEndpointAdaptationData on a send). Its session stays.
    SetSenderAddress { id: EndpointId, at: SendAt },
    /// Several outputs' sources at once, all of them or none
    /// (`AnywayRoutes`). The host answers [`Applied::Take`], also when it
    /// changed nothing, and the same again for a number it has answered.
    ///
    /// [`Applied::Take`]: crate::model::Applied::Take
    #[cfg(feature = "engine")]
    Take(crate::wire::TakeEntry),
    /// Keep this set, or its mark if it is deleted: checked, and made from
    /// the edit that is here. `protected`: it is, or was.
    #[cfg(feature = "engine")]
    PutSet {
        set: crate::wire::SetEntry,
        protected: bool,
    },
    /// Take the place of another computer: OK is "I am looking". `known`:
    /// the highest number of it that the controller read anywhere.
    #[cfg(feature = "engine")]
    TakePlace {
        place: crate::wire::PlaceEntry,
        known: u64,
    },
    /// A person's word that this computer plays in its place, or is
    /// silent.
    #[cfg(feature = "engine")]
    SetPlacePlays(bool),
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
            | Change::MoveSpeakers { .. }
            | Change::AddDanteLine { .. }
            | Change::RemoveDanteLine { .. }
            | Change::SetDanteRoute { .. }
            | Change::AcceptDanteReceiver { .. }
            | Change::SetDanteDelay { .. }
            | Change::SetDanteChain(_)
            | Change::PutDanteDocument(_)
            | Change::SetDanteSetUp { .. }
            | Change::AddDanteBlock { .. }
            | Change::RenameDanteBlock { .. }
            | Change::SetDanteLabel { .. }
            | Change::SetDanteBlockDelay { .. }
            | Change::SetDanteBlockHome { .. }
            | Change::TakeOverDanteBlocks(_)
            | Change::SetDanteBlockChain(_)
            | Change::SetDanteBlockOrder { .. }
            | Change::RebalanceDanteBlocks
            | Change::SetSenderAddress { .. }
            | Change::ClearEvents => Need::Operate,
            #[cfg(feature = "engine")]
            Change::Take(_)
            | Change::PutSet {
                protected: false, ..
            } => Need::Operate,
            #[cfg(feature = "engine")]
            Change::PutSet { .. } | Change::TakePlace { .. } | Change::SetPlacePlays(_) => {
                Need::Administer
            }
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
            | Change::SetObjectLabel { .. }
            | Change::SetDeviceRole(_)
            | Change::SetTrustedLeaders(_)
            | Change::AcceptStep { .. } => Need::Administer,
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
            | Change::SetSenderAddress { id, .. }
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
