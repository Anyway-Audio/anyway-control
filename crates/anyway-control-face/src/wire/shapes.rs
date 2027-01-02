// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The wire layouts of the sets, the Take, the place, the checks, the
//! report and the clocks heard. A layout that is a method's input, or that
//! is kept in a file, begins with its format: a method's fields cannot
//! grow, so another layout is another format, and a reader refuses a
//! format it does not know before it reads on.

use alloc::string::String;
use alloc::vec::Vec;

use anyway_control_device::model::{FieldDesc, OcaBlob, OcaLongBlob, StructDesc, TypeDesc};
use anyway_control_device::ocp1::{Decode, DecodeError, Encode, EncodeError, Reader};

use super::{
    ClockEntry, PartEntry, WireTime, AID, BITS, BOOL, CLOCK, PART, TEXT, TIME, U16, U32, U64, U8,
};
use crate::numbers::set_line;

/// The one format there is of each layout that has one.
pub const FORMAT: u8 = 1;

const TAKE_NUMBER: TypeDesc = TypeDesc::Array(&TypeDesc::U8, 8);

wire! {
    /// One channel of a stream, as a Take names it. It is looked for in
    /// this order: the device and its send's UID; the origin and the
    /// session; the name, if only one stream has it. All empty: nothing.
    SourceKey, SOURCE_KEY, "AnywayStreamChannel" {
        /// Zeros: not known.
        device_id: [u8; 16] = "DeviceID" => AID,
        /// The send's own ID in its device; empty: not known.
        uid: String = "UID" => TEXT,
        name: String = "Name" => TEXT,
        /// The address in its origin, as text; empty: not known.
        origin: String = "Origin" => TEXT,
        /// 0: not known.
        session_id: u64 = "SessionID" => U64,
        /// From 1.
        channel: u16 = "Channel" => U16,
    }
}

impl Eq for TakeResultEntry {}
impl Eq for TakeAnswerEntry {}

impl SourceKey {
    /// Whether it names nothing: the output is to play nothing.
    pub fn is_nothing(&self) -> bool {
        *self == SourceKey::default()
    }
}

wire! {
    /// One output of a Take.
    TakeLineEntry, TAKE_LINE, "AnywayTakeLine" {
        output: u16 = "Output" => U16,
        to: SourceKey = "To" => TypeDesc::Struct(&SOURCE_KEY),
        /// Whether Expects is asked: if the output plays something else,
        /// nothing at all is changed.
        asked: bool = "Asked" => BOOL,
        expects: SourceKey = "Expects" => TypeDesc::Struct(&SOURCE_KEY),
    }
}

wire! {
    /// Take's input.
    TakeEntry, TAKE, "AnywayTake" {
        /// [`FORMAT`].
        format: u8 = "Format" => U8,
        /// The same for all engines in one press. An engine asked again
        /// with a number it has answered gives the same answer and changes
        /// nothing.
        number: [u8; 8] = "Number" => TAKE_NUMBER,
        /// The set it comes from; zeros: none. With no lines, the engine
        /// takes its own lines of this set as it keeps it.
        set: [u8; 16] = "Set" => AID,
        /// The set's name, for the history.
        name: String = "Name" => TEXT,
        lines: Vec<TakeLineEntry> = "Lines" => TypeDesc::List(&TypeDesc::Struct(&TAKE_LINE)),
    }
}

wire! {
    /// What a Take did with one output.
    TakeResultEntry, TAKE_RESULT, "AnywayTakeResult" {
        output: u16 = "Output" => U16,
        /// `numbers::take_result`.
        result: u8 = "Result" => U8,
        /// `numbers::source_match`: by what its source was found.
        matched: u8 = "Matched" => U8,
    }
}

wire! {
    /// Take's answer.
    TakeAnswerEntry, TAKE_ANSWER, "AnywayTakeAnswer" {
        /// [`FORMAT`].
        format: u8 = "Format" => U8,
        /// Whether anything was changed: all of it, or nothing.
        applied: bool = "Applied" => BOOL,
        /// The set that puts back what this Take changed; zeros: none is
        /// kept.
        undo: [u8; 16] = "Undo" => AID,
        results: Vec<TakeResultEntry> = "Results" => TypeDesc::List(&TypeDesc::Struct(&TAKE_RESULT)),
    }
}

wire! {
    /// A set in GetSets' list.
    SetHeadEntry, SET_HEAD, "AnywaySetHead" {
        id: [u8; 16] = "ID" => AID,
        edit: [u8; 16] = "Edit" => AID,
        name: String = "Name" => TEXT,
        saved_at: WireTime = "SavedAt" => TypeDesc::Struct(&TIME),
        saved_by: String = "SavedBy" => TEXT,
        lines: u32 = "Lines" => U32,
        /// `numbers::set_flags`.
        flags: u16 = "Flags" => BITS,
        /// The Take this one undoes (flag 4); else zeros.
        take: [u8; 8] = "Take" => TAKE_NUMBER,
    }
}

wire! {
    /// A send that a set's lines name, once.
    SetSendEntry, SET_SEND, "AnywaySetSend" {
        /// Zeros: not known.
        device_id: [u8; 16] = "DeviceID" => AID,
        device_name: String = "DeviceName" => TEXT,
        uid: String = "UID" => TEXT,
        name: String = "Name" => TEXT,
        origin: String = "Origin" => TEXT,
        session_id: u64 = "SessionID" => U64,
        /// The channels' names, from channel 1: what a send that is not
        /// there is drawn from.
        channels: Vec<String> = "Channels" => TypeDesc::List(&TypeDesc::String),
    }
}

impl SetSendEntry {
    /// Its channel `channel`, as a Take names it.
    pub fn channel(&self, channel: u16) -> SourceKey {
        SourceKey {
            device_id: self.device_id,
            uid: self.uid.clone(),
            name: self.name.clone(),
            origin: self.origin.clone(),
            session_id: self.session_id,
            channel,
        }
    }
}

wire! {
    /// An output of a device in a set.
    SetOutputEntry, SET_OUTPUT, "AnywaySetOutput" {
        number: u16 = "Number" => U16,
        name: String = "Name" => TEXT,
    }
}

wire! {
    /// A line of a set: its kind and that kind's bytes. One of a kind not
    /// known is kept as it is and left out of a recall ([`SetLine`]).
    SetLineEntry, SET_LINE, "AnywaySetLine" {
        /// `numbers::set_line`.
        kind: u8 = "Kind" => U8,
        data: OcaBlob = "Data" => TypeDesc::Blob,
    }
}

/// A line of a set, read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SetLine {
    /// Output `output` plays `source`: the place in the set's sends, from
    /// 0, and the channel; `None`, nothing.
    Route {
        output: u16,
        source: Option<(u16, u16)>,
    },
    /// The same, of a set made for Undo: only if the output still plays
    /// `made`, what the Take it undoes made.
    Undo {
        output: u16,
        source: Option<(u16, u16)>,
        made: Option<(u16, u16)>,
    },
}

impl SetLine {
    /// The line's bytes: each number as OCP.1 encodes it.
    pub fn entry(self) -> SetLineEntry {
        let mut data = Vec::new();
        let mut put = |all: &[u16]| {
            all.iter().for_each(|n| data.extend(n.to_be_bytes()));
        };
        let pair = |s: Option<(u16, u16)>| s.unwrap_or((set_line::NOTHING, 0));
        let kind = match self {
            SetLine::Route { output, source } => {
                let (send, channel) = pair(source);
                put(&[output, send, channel]);
                set_line::ROUTE
            }
            SetLine::Undo {
                output,
                source,
                made,
            } => {
                let ((send, channel), (was, was_channel)) = (pair(source), pair(made));
                put(&[output, send, channel, was, was_channel]);
                set_line::UNDO
            }
        };
        SetLineEntry { kind, data }
    }
}

impl SetLineEntry {
    /// The line, read; `None` for a kind not known, or one cut short.
    /// Bytes after those known are a later version's and are not read.
    pub fn read(&self) -> Option<SetLine> {
        let n = |i: usize| {
            let b = self.data.get(i * 2..i * 2 + 2)?;
            Some(u16::from_be_bytes([b[0], b[1]]))
        };
        let pair = |i: usize| {
            let (send, channel) = (n(i)?, n(i + 1)?);
            Some((send != set_line::NOTHING).then_some((send, channel)))
        };
        match self.kind {
            set_line::ROUTE => Some(SetLine::Route {
                output: n(0)?,
                source: pair(1)?,
            }),
            set_line::UNDO => Some(SetLine::Undo {
                output: n(0)?,
                source: pair(1)?,
                made: pair(3)?,
            }),
            _ => None,
        }
    }
}

wire! {
    /// A device that receives, in a set.
    SetDeviceEntry, SET_DEVICE, "AnywaySetDevice" {
        /// Zeros: not known yet, found by its name.
        device_id: [u8; 16] = "DeviceID" => AID,
        name: String = "Name" => TEXT,
        location: String = "Location" => TEXT,
        outputs: Vec<SetOutputEntry> = "Outputs" => TypeDesc::List(&TypeDesc::Struct(&SET_OUTPUT)),
        lines: Vec<SetLineEntry> = "Lines" => TypeDesc::List(&TypeDesc::Struct(&SET_LINE)),
    }
}

wire! {
    /// A set of routes: GetSet's answer, PutSet's input, and what a set's
    /// file holds.
    SetEntry, SET, "AnywaySet" {
        /// [`FORMAT`].
        format: u8 = "Format" => U8,
        id: [u8; 16] = "ID" => AID,
        /// Drawn anew at each edit.
        edit: [u8; 16] = "Edit" => AID,
        /// The edits it was made from, the newest first.
        earlier: Vec<[u8; 16]> = "Earlier" => TypeDesc::List(&AID),
        name: String = "Name" => TEXT,
        saved_at: WireTime = "SavedAt" => TypeDesc::Struct(&TIME),
        saved_by: String = "SavedBy" => TEXT,
        /// `numbers::set_flags`.
        flags: u16 = "Flags" => BITS,
        /// The Take this one undoes (flag 4); else zeros.
        take: [u8; 8] = "Take" => TAKE_NUMBER,
        sends: Vec<SetSendEntry> = "Sends" => TypeDesc::List(&TypeDesc::Struct(&SET_SEND)),
        devices: Vec<SetDeviceEntry> = "Devices" => TypeDesc::List(&TypeDesc::Struct(&SET_DEVICE)),
    }
}

impl SetEntry {
    /// How many lines it holds, over all devices.
    pub fn line_count(&self) -> usize {
        self.devices.iter().map(|d| d.lines.len()).sum()
    }

    /// Its entry in the list.
    pub fn head(&self) -> SetHeadEntry {
        SetHeadEntry {
            id: self.id,
            edit: self.edit,
            name: self.name.clone(),
            saved_at: self.saved_at.clone(),
            saved_by: self.saved_by.clone(),
            lines: self.line_count() as u32,
            flags: self.flags,
            take: self.take,
        }
    }
}

wire! {
    /// The place of a computer: what another needs to take it.
    PlaceEntry, PLACE, "AnywayPlace" {
        /// [`FORMAT`].
        format: u8 = "Format" => U8,
        device_id: [u8; 16] = "DeviceID" => AID,
        /// How often the place was taken: whoever has the higher number
        /// has the place, among those that do not play yet.
        number: u64 = "Number" => U64,
        /// The program's version, as text.
        version: String = "Version" => TEXT,
        /// The patch file's text.
        patch: OcaLongBlob = "Patch" => TypeDesc::LongBlob,
        /// The labels file's text.
        labels: OcaLongBlob = "Labels" => TypeDesc::LongBlob,
    }
}

wire! {
    /// Whether an engine plays in its place: with its instance
    /// (GetInstance), the proof of who answers, for a session that may
    /// only read.
    PlaceStateEntry, PLACE_STATE, "AnywayPlaceState" {
        device_id: [u8; 16] = "DeviceID" => AID,
        number: u64 = "Number" => U64,
        /// `numbers::place_state`.
        state: u8 = "State" => U8,
        /// Where the other one with this device ID is; empty: none is
        /// known.
        other: String = "Other" => TEXT,
    }
}

wire! {
    /// A check: one thing looked at, with its result.
    CheckEntry, CHECK, "AnywayCheck" {
        /// `numbers::check`, or an alert's number on a device without
        /// AnywayEngine.
        kind: u16 = "Kind" => U16,
        /// `numbers::check_result`. A result above those known is "not
        /// checked".
        result: u8 = "Result" => U8,
        /// 0: the device.
        endpoint: u32 = "Endpoint" => U32,
        /// Seconds since it was looked at.
        age: u32 = "Age" => U32,
        /// Whole, in English, with what to do.
        text: String = "Text" => TEXT,
        parts: Vec<PartEntry> = "Parts" => TypeDesc::List(&TypeDesc::Struct(&PART)),
    }
}

wire! {
    /// A code of a report and what it stands for.
    ReportCodeEntry, REPORT_CODE, "AnywayReportCode" {
        /// As the text has it: `name-1`.
        code: String = "Code" => TEXT,
        value: String = "Value" => TEXT,
    }
}

wire! {
    /// GetReport's answer.
    ReportEntry, REPORT, "AnywayReport" {
        /// [`FORMAT`].
        format: u8 = "Format" => U8,
        /// Whether older parts were left out.
        cut: bool = "Cut" => BOOL,
        /// UTF-8, blanked: no path, user or host name is in it.
        text: OcaLongBlob = "Text" => TypeDesc::LongBlob,
        /// Only of names, addresses and device IDs that AES70 shows
        /// already.
        codes: Vec<ReportCodeEntry> = "Codes" => TypeDesc::List(&TypeDesc::Struct(&REPORT_CODE)),
    }
}

wire! {
    /// A PTP clock heard on the network.
    ClockHeardEntry, CLOCK_HEARD, "AnywayClockHeard" {
        /// The address it was heard from, as text.
        address: String = "Address" => TEXT,
        /// What it says of its maker; empty: nothing.
        maker: String = "Maker" => TEXT,
        /// Whether it answered; else all there is comes from what it
        /// announces.
        answered: bool = "Answered" => BOOL,
        /// The port's state by IEEE 1588-2019 table 20; 0: not known.
        port_state: u8 = "PortState" => U8,
        steps_removed: u16 = "StepsRemoved" => U16,
        clock: ClockEntry = "Clock" => TypeDesc::Struct(&CLOCK),
    }
}

/// The input of a method whose layout begins with its format: read only if
/// that is [`FORMAT`] and there are at most `max` bytes.
#[cfg(feature = "engine")]
pub(crate) fn formatted<P: anyway_control_device::ocp1::Params>(
    param_count: u8,
    params: &[u8],
    max: usize,
) -> Result<P, anyway_control_device::model::OcaStatus> {
    use anyway_control_device::model::OcaStatus;
    if param_count == 0 {
        return Err(OcaStatus::ParameterError);
    }
    if params.first().is_some_and(|f| *f != FORMAT) || params.len() > max {
        return Err(OcaStatus::ParameterOutOfRange);
    }
    P::decode_params(param_count, params).map_err(super::decode_status)
}

/// A value kept as bytes: one in [`FORMAT`], whole, with nothing after it.
pub fn from_kept<T: Decode>(bytes: &[u8]) -> Result<T, KeptError> {
    match bytes.first() {
        Some(&FORMAT) => {}
        Some(&f) if f > FORMAT => return Err(KeptError::Newer(f)),
        _ => return Err(KeptError::Damaged),
    }
    anyway_control_device::ocp1::from_bytes(bytes).map_err(|_| KeptError::Damaged)
}

/// Why kept bytes were not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptError {
    /// A later program's format.
    Newer(u8),
    Damaged,
}
