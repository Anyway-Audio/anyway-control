// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! The IS-05 client, with no I/O: the requests to one device's
//! Connection API, and what its answers mean.
//!
//! Three rules hold here, and every type is shaped by them.
//!
//! 1. **Nothing is sent to a device before a person acts.** This module
//!    has no timer of its own and reads nothing on sight. A
//!    `controls[].href` or a `manifest_href` is only checked
//!    ([`control_of`], [`manifest_call`]); a call is made when the caller
//!    asks for one ([`read`]) or starts an [`Operation`], which a program
//!    does on a person's click and at no other time.
//! 2. **What a device answers is what is shown.** An [`Outcome`] is
//!    [`Staged`](Outcome::Staged) or [`Active`](Outcome::Active) only
//!    when the device's own `/staged` or `/active`, read after the
//!    request, shows what was asked. A `200` to the request alone is
//!    [`Accepted`](Outcome::Accepted), which is not done. Refused, no
//!    answer, and "accepted, not done" are each a state of their own.
//! 3. **A set of changes says for each one what happened.** An
//!    [`Operation`] of several Receivers has an [`Outcome`] for each; a
//!    bulk answer is read per element, one that it does not name has no
//!    answer, and no method here sums them up as one success.
//!
//! An operation on one Receiver or Sender goes: read `/active` (kept, for
//! [`Operation::undo`], and compared with what was held if the caller
//! gave that), send the request (`PATCH`, or one bulk `POST` for
//! several), then read `/active` again (`/staged` for a change that only
//! stages) and compare. A device is untrusted: every answer is read under
//! a byte limit, what it says in an error is cut and cleaned, and what is
//! kept of it is its text, a bounded number of bytes for each item.

use core::fmt;
use core::time::Duration;
use std::net::{IpAddr, SocketAddr};

use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::link::{self, Link, LinkFault, Scheme};
pub use super::mirror::{CallId, Failure};
use crate::id::Uuid;
use crate::is05::{
    Activation, ActivationMode, ApiVersion, BulkResult, ReceiverPatch, SenderPatch, TransportFile,
};
use crate::TaiTime;

/// The bounds of the client. A device's answers are untrusted.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Config {
    /// The time for one call.
    pub call_timeout: Duration,
    /// The most bytes read of one `/staged`, `/active` or `/constraints`,
    /// and of the answer to one `PATCH`. What is kept of an item is at
    /// most twice this (its `/active` before and after).
    pub resource_bytes: usize,
    /// The most bytes read of a Sender's transport file.
    pub sdp_bytes: usize,
    /// The most Receivers or Senders in one [`Operation`].
    pub max_items: usize,
    /// The most calls to one device at a time.
    pub parallel: usize,
    /// The most characters kept of what a device says in an error.
    pub error_chars: usize,
    /// How long after a scheduled activation's time `/active` is first
    /// read.
    pub settle: Duration,
    /// How many more times `/active` is read, [`Config::confirm_every`]
    /// apart, when a scheduled activation does not show yet.
    pub confirm_tries: u8,
    /// The time between those reads.
    pub confirm_every: Duration,
    /// The most [`Difference`]s kept for one item.
    pub max_differences: usize,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            call_timeout: Duration::from_secs(5),
            resource_bytes: 16 * 1024,
            sdp_bytes: 16 * 1024,
            max_items: 256,
            parallel: 4,
            error_chars: 200,
            settle: Duration::from_millis(250),
            confirm_tries: 3,
            confirm_every: Duration::from_secs(1),
            max_differences: 8,
        }
    }
}

impl Config {
    /// The most bytes read of a bulk answer for `items` elements.
    fn bulk_bytes(&self, items: usize) -> usize {
        4096 + 1024 * items
    }
}

/// A Sender or a Receiver.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Side {
    /// A Sender.
    Sender,
    /// A Receiver.
    Receiver,
}

impl Side {
    /// The name in a path: `senders` or `receivers`.
    pub const fn plural(self) -> &'static str {
        match self {
            Side::Sender => "senders",
            Side::Receiver => "receivers",
        }
    }
}

/// One device's Connection API: where it is, and its version.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Control {
    /// Where to connect.
    pub addr: SocketAddr,
    /// The version of the API there.
    pub version: ApiVersion,
    /// The path of the API, with a `/` at its end.
    base: String,
}

impl Control {
    /// From a checked link to the API's base (as a Device's
    /// `controls[].href` gives it, with the version in its path). A link
    /// with a query is refused.
    pub fn new(link: Link, version: ApiVersion) -> Result<Control, LinkFault> {
        if link.target.contains('?') {
            return Err(LinkFault::BadPath);
        }
        let mut base = link.target;
        if !base.ends_with('/') {
            base.push('/');
        }
        Ok(Control {
            addr: link.addr,
            version,
            base,
        })
    }

    /// The path of the API, with a `/` at its end.
    pub fn base(&self) -> &str {
        &self.base
    }
}

/// Why a Device gives no Connection API to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ControlFault {
    /// The Device could not be read.
    Unreadable,
    /// It lists no Connection API of a version this crate speaks.
    None,
    /// It lists one, and its link is not one to follow.
    Link(LinkFault),
}

impl fmt::Display for ControlFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ControlFault::Unreadable => f.write_str("the device could not be read"),
            ControlFault::None => f.write_str("the device has no connection control"),
            ControlFault::Link(l) => l.fmt(f),
        }
    }
}

/// The most `controls` of a Device that are looked at.
pub const MAX_CONTROLS: usize = 64;

/// Finds the Connection API in an IS-04 Device (its JSON text, as the
/// mirror holds it) that came from the source reached at `from`: the
/// newest version this crate speaks, and the first of its links that
/// passes [`link::check`]. Nothing is called.
pub fn control_of(device: &str, from: IpAddr) -> Result<Control, ControlFault> {
    #[derive(Deserialize)]
    struct Ctl {
        #[serde(rename = "type", default)]
        kind: Option<Box<str>>,
        #[serde(default)]
        href: Option<Box<str>>,
    }
    #[derive(Deserialize)]
    struct Dev {
        #[serde(default)]
        controls: Vec<Value>,
    }
    let dev: Dev = serde_json::from_str(device).map_err(|_| ControlFault::Unreadable)?;
    let mut fault = ControlFault::None;
    for version in ApiVersion::ALL.iter().rev() {
        for c in dev.controls.iter().take(MAX_CONTROLS) {
            let Ok(c) = Ctl::deserialize(c) else { continue };
            let (Some(kind), Some(href)) = (c.kind, c.href) else {
                continue;
            };
            if &*kind != version.control_type() {
                continue;
            }
            match link::check(&href, Scheme::Http, from).and_then(|l| Control::new(l, *version)) {
                Ok(control) => return Ok(control),
                Err(e) => {
                    if fault == ControlFault::None {
                        fault = ControlFault::Link(e);
                    }
                }
            }
        }
    }
    Err(fault)
}

/// An HTTP call for the caller to make. No redirect is followed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    /// Its number.
    pub id: CallId,
    /// Where: an address, never a name.
    pub addr: SocketAddr,
    /// `GET`, `PATCH` or `POST`.
    pub method: &'static str,
    /// The request target.
    pub target: String,
    /// The JSON body of a `PATCH` or a `POST`.
    pub body: Option<Vec<u8>>,
    /// The most bytes of answer body to read: one more is
    /// [`Failure::TooLarge`].
    pub limit: usize,
    /// The time for the whole call: past it, [`Failure::Timeout`].
    pub timeout: Duration,
}

/// What came of a [`Call`]. Every call gets one, by its timeout at the
/// latest: that is the caller's part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// An answer, whatever its status.
    Answer {
        /// The status.
        status: u16,
        /// The body.
        body: Vec<u8>,
    },
    /// None.
    Failed(Failure),
}

/// What of a Sender or Receiver to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// `/constraints`.
    Constraints,
    /// `/staged`.
    Staged,
    /// `/active`.
    Active,
    /// `/transporttype`.
    TransportType,
}

impl View {
    const fn path(self) -> &'static str {
        match self {
            View::Constraints => "constraints",
            View::Staged => "staged",
            View::Active => "active",
            View::TransportType => "transporttype",
        }
    }
}

fn single(control: &Control, side: Side, id: Uuid, tail: &str) -> String {
    format!("{}single/{}/{id}/{tail}", control.base, side.plural())
}

/// The call that reads one view of one Sender or Receiver, for when a
/// person asks to see it. Read the answer with [`read_as`].
pub fn read(
    control: &Control,
    side: Side,
    id: Uuid,
    view: View,
    call: CallId,
    config: &Config,
) -> Call {
    Call {
        id: call,
        addr: control.addr,
        method: "GET",
        target: single(control, side, id, view.path()),
        body: None,
        limit: config.resource_bytes,
        timeout: config.call_timeout,
    }
}

/// Why a view could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadFault {
    /// The device answered with this status, not 200.
    Status(u16),
    /// No answer.
    Failed(Failure),
    /// A 200 whose body is not what the view holds.
    Unreadable,
}

/// Reads the answer to a [`read`]: `is05::Response<ReceiverStaged>` or
/// `Response<SenderStaged>` for `/staged` and `/active` of an RTP
/// Receiver or Sender, `is05::Constraints`, a `String` for
/// `/transporttype`, or a `serde_json::Value` for a transport this crate
/// has no types for.
pub fn read_as<T: DeserializeOwned>(reply: &Reply) -> Result<T, ReadFault> {
    match reply {
        Reply::Answer { status: 200, body } => {
            serde_json::from_slice(body).map_err(|_| ReadFault::Unreadable)
        }
        Reply::Answer { status, .. } => Err(ReadFault::Status(*status)),
        Reply::Failed(f) => Err(ReadFault::Failed(*f)),
    }
}

/// Why a Sender gives no transport file to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ManifestFault {
    /// The Sender could not be read.
    Unreadable,
    /// It has no `manifest_href`.
    None,
    /// It has one, and it is not a link to follow.
    Link(LinkFault),
}

/// The call that fetches a Sender's transport file from the
/// `manifest_href` of its IS-04 resource (its JSON text, from the source
/// reached at `from`): for when a person selects that Sender, never on
/// sight. The answer is the SDP itself, at most [`Config::sdp_bytes`].
pub fn manifest_call(
    sender: &str,
    from: IpAddr,
    call: CallId,
    config: &Config,
) -> Result<Call, ManifestFault> {
    #[derive(Deserialize)]
    struct Sender {
        #[serde(default)]
        manifest_href: Option<Box<str>>,
    }
    let s: Sender = serde_json::from_str(sender).map_err(|_| ManifestFault::Unreadable)?;
    let href = s.manifest_href.ok_or(ManifestFault::None)?;
    let link = link::check(&href, Scheme::Http, from).map_err(ManifestFault::Link)?;
    Ok(Call {
        id: call,
        addr: link.addr,
        method: "GET",
        target: link.target,
        body: None,
        limit: config.sdp_bytes,
        timeout: config.call_timeout,
    })
}

/// What an SDP says of the packet time: its `a=ptime` and its
/// `a=maxptime`, in milliseconds, for
/// [`StreamParams::set_packet_times`](crate::bcp004::StreamParams::set_packet_times).
/// `None` for one the SDP does not give, gives as no time (not a number
/// above zero), or gives twice with two values (two media that differ).
/// This is no SDP parser: only these two lines are looked for.
pub fn sdp_packet_times(sdp: &str) -> (Option<f64>, Option<f64>) {
    fn one(sdp: &str, name: &str) -> Option<f64> {
        let mut found: Option<f64> = None;
        for line in sdp.lines() {
            let Some(v) = line.trim_end().strip_prefix(name) else {
                continue;
            };
            let t: f64 = v
                .trim()
                .parse()
                .ok()
                .filter(|t: &f64| t.is_finite() && *t > 0.0)?;
            match found {
                Some(f) if f != t => return None,
                _ => found = Some(t),
            }
        }
        found
    }
    (one(sdp, "a=ptime:"), one(sdp, "a=maxptime:"))
}

/// Whether a Receiver's `transport` takes a Sender's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportFit {
    /// It does.
    Yes,
    /// It does not: another transport, or unicast against multicast.
    No,
    /// It cannot be told from the two names: the Sender says `rtp` and
    /// not which, and the Receiver takes only one.
    Unknown,
}

/// Compares the IS-04 `transport` of a Sender and a Receiver
/// (`urn:x-nmos:transport:rtp`, with `.ucast` or `.mcast` or neither).
/// A Receiver with neither takes both; a Sender with neither does not
/// say which it sends.
pub fn transport_fit(sender: &str, receiver: &str) -> TransportFit {
    const PREFIX: &str = "urn:x-nmos:transport:";
    let (Some(s), Some(r)) = (sender.strip_prefix(PREFIX), receiver.strip_prefix(PREFIX)) else {
        return if sender == receiver {
            TransportFit::Yes
        } else {
            TransportFit::Unknown
        };
    };
    let split = |t: &'_ str| match t.split_once('.') {
        Some((base, sub)) => (base.to_owned(), Some(sub.to_owned())),
        None => (t.to_owned(), None),
    };
    let ((s_base, s_sub), (r_base, r_sub)) = (split(s), split(r));
    if s_base != r_base {
        return TransportFit::No;
    }
    match (s_sub, r_sub) {
        (_, None) => TransportFit::Yes,
        (None, Some(_)) => TransportFit::Unknown,
        (Some(a), Some(b)) if a == b => TransportFit::Yes,
        _ => TransportFit::No,
    }
}

/// The patch that connects a Receiver to a Sender: the Sender's ID, its
/// transport file as fetched, and `master_enable` on.
pub fn connect_patch(sender: Uuid, sdp: &str) -> ReceiverPatch {
    ReceiverPatch {
        sender_id: Some(Some(sender)),
        master_enable: Some(true),
        transport_file: Some(TransportFile::sdp(sdp)),
        ..ReceiverPatch::default()
    }
}

/// The patch that disconnects a Receiver: no Sender, and `master_enable`
/// off. Its transport parameters stay as they are.
pub fn disconnect_patch() -> ReceiverPatch {
    ReceiverPatch {
        sender_id: Some(None),
        master_enable: Some(false),
        ..ReceiverPatch::default()
    }
}

/// When a change is to take effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    /// It is staged and not activated.
    Stage,
    /// At once (`activate_immediate`).
    Now,
    /// At a TAI time (`activate_scheduled_absolute`).
    At {
        /// The time, on the device's clock.
        tai: TaiTime,
        /// How long from the moment the request is sent until that
        /// time, by the caller's reckoning: `/active` is read that long
        /// after, and not before.
        due_in: Duration,
    },
}

impl When {
    fn activation(self) -> Option<Activation> {
        match self {
            When::Stage => None,
            When::Now => Some(Activation::IMMEDIATE),
            When::At { tai, .. } => Some(Activation {
                mode: Some(ActivationMode::ScheduledAbsolute),
                requested_time: Some(tai),
            }),
        }
    }

    /// Where the device shows the change.
    fn place(self) -> Place {
        match self {
            When::Stage => Place::Staged,
            _ => Place::Active,
        }
    }
}

/// One Receiver's or Sender's part of an [`Operation`].
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// The Receiver or Sender.
    pub id: Uuid,
    patch: Map<String, Value>,
    held: Option<Box<str>>,
}

impl Item {
    /// A Receiver and its patch. The patch's own `activation` is not
    /// used: the operation's [`When`] is.
    pub fn receiver(id: Uuid, patch: &ReceiverPatch) -> Item {
        Item::typed(id, serde_json::to_value(patch))
    }

    /// A Sender and its patch, likewise.
    pub fn sender(id: Uuid, patch: &SenderPatch) -> Item {
        Item::typed(id, serde_json::to_value(patch))
    }

    fn typed(id: Uuid, v: Result<Value, serde_json::Error>) -> Item {
        let patch = match v {
            Ok(Value::Object(m)) => m,
            // A patch is a struct of plain values: it is always an object.
            _ => Map::new(),
        };
        Item::raw(id, patch)
    }

    /// A patch as JSON, for a transport this crate has no types for.
    pub fn raw(id: Uuid, mut patch: Map<String, Value>) -> Item {
        patch.remove("activation");
        Item {
            id,
            patch,
            held: None,
        }
    }

    /// With the `/active` that a person was looking at when they decided
    /// on this change (its JSON text): if the device's `/active` differs
    /// from it when the operation starts, in anything but `activation`,
    /// the change is not sent ([`Outcome::ChangedMeanwhile`]). A text
    /// larger than [`Config::resource_bytes`] or that is not JSON counts
    /// as differing.
    pub fn held(mut self, active: &str) -> Item {
        self.held = Some(active.into());
        self
    }

    /// The patch, without `activation`.
    pub fn patch(&self) -> &Map<String, Value> {
        &self.patch
    }
}

/// Where a device shows a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// `/staged`.
    Staged,
    /// `/active`.
    Active,
}

/// The step of an operation at which a device gave no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The read of `/active` before anything was sent: nothing was sent.
    Before,
    /// The request itself. It may have reached the device: `/active` was
    /// read afterwards and did not show the change (or could not be
    /// read either).
    Request,
    /// The read after a request that the device accepted.
    After,
}

/// How a device refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// 400: it does not take these settings.
    BadRequest,
    /// 401 or 403: this controller is not allowed.
    NotAllowed,
    /// 404: it has no such Receiver or Sender (any more).
    NotFound,
    /// 423: locked, a scheduled activation is pending.
    Locked,
    /// 5xx: the device failed.
    DeviceFailed,
    /// Any other status that is not a yes.
    Other,
}

impl Refusal {
    /// By HTTP status.
    pub const fn of(status: u16) -> Refusal {
        match status {
            400 => Refusal::BadRequest,
            401 | 403 => Refusal::NotAllowed,
            404 => Refusal::NotFound,
            423 => Refusal::Locked,
            500..=599 => Refusal::DeviceFailed,
            _ => Refusal::Other,
        }
    }
}

/// One thing asked that the device does not show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    /// What: `master_enable`, `transport_params[0].multicast_ip`.
    pub what: String,
    /// The value asked, as JSON, cut to 64 characters.
    pub asked: String,
    /// The value the device shows, likewise (`null` when it shows none).
    pub shown: String,
}

/// What happened to one Receiver's or Sender's change.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// Nothing is known yet: the request is not answered.
    Waiting,
    /// The device said yes to the request (200 or 202), and its own
    /// `/staged` or `/active` has not been read yet, or does not show
    /// the change yet (a scheduled activation whose time has not come).
    /// Not done.
    Accepted,
    /// The device's `/staged` shows what was asked. Nothing is active.
    Staged,
    /// The device's `/active` shows what was asked.
    Active {
        /// `false` when the request itself got no answer and `/active`
        /// shows the change all the same.
        answered: bool,
    },
    /// "Accepted, not done": the device said yes, and its own `/staged`
    /// or `/active` does not show what was asked.
    AcceptedNotShown {
        /// Where it was looked for.
        place: Place,
        /// What differs, at most [`Config::max_differences`].
        differences: Vec<Difference>,
    },
    /// The device said no.
    Refused {
        /// The status.
        status: u16,
        /// What it says in its error, cleaned and cut; may be empty.
        error: String,
    },
    /// The device did not answer.
    NoAnswer {
        /// At which step.
        stage: Stage,
        /// How.
        failure: Failure,
    },
    /// The device's `/active` was not what the person was looking at
    /// when they decided ([`Item::held`]). Nothing was sent.
    ChangedMeanwhile,
}

impl Outcome {
    /// Whether nothing more will come of it.
    pub fn is_final(&self) -> bool {
        !matches!(self, Outcome::Waiting | Outcome::Accepted)
    }

    /// Whether the device shows what was asked: [`Outcome::Staged`] or
    /// [`Outcome::Active`], and nothing else.
    pub fn is_shown(&self) -> bool {
        matches!(self, Outcome::Staged | Outcome::Active { .. })
    }

    /// How it was refused, for [`Outcome::Refused`].
    pub fn refusal(&self) -> Option<Refusal> {
        match self {
            Outcome::Refused { status, .. } => Some(Refusal::of(*status)),
            _ => None,
        }
    }
}

impl fmt::Display for Outcome {
    /// For a person, in one line.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Outcome::Waiting => f.write_str("waiting for the device"),
            Outcome::Accepted => f.write_str("accepted, not done yet"),
            Outcome::Staged => f.write_str("staged"),
            Outcome::Active { answered: true } => f.write_str("active"),
            Outcome::Active { answered: false } => {
                f.write_str("active (the request got no answer; the device shows it)")
            }
            Outcome::AcceptedNotShown { place, differences } => {
                f.write_str("accepted, not done: the device ")?;
                f.write_str(match place {
                    Place::Staged => "has not staged",
                    Place::Active => "does not show",
                })?;
                for (i, d) in differences.iter().enumerate() {
                    let sep = if i == 0 { " " } else { ", " };
                    write!(f, "{sep}{} {} (it shows {})", d.what, d.asked, d.shown)?;
                }
                Ok(())
            }
            Outcome::Refused { status, error } => {
                f.write_str(match Refusal::of(*status) {
                    Refusal::BadRequest => "refused: the device does not take these settings",
                    Refusal::NotAllowed => "refused: not allowed",
                    Refusal::NotFound => "refused: the device has no such receiver or sender",
                    Refusal::Locked => "refused: locked, a scheduled change is pending",
                    Refusal::DeviceFailed => "the device failed",
                    Refusal::Other => "refused",
                })?;
                write!(f, " ({status}")?;
                if !error.is_empty() {
                    write!(f, ": {error}")?;
                }
                f.write_str(")")
            }
            Outcome::NoAnswer { stage, failure } => {
                f.write_str(match stage {
                    Stage::Before => "no answer; nothing was sent",
                    Stage::Request => "no answer to the request; the device does not show it",
                    Stage::After => "accepted, then no answer; not known whether it is done",
                })?;
                f.write_str(match failure {
                    Failure::NoConnection => " (no connection)",
                    Failure::Timeout => " (timed out)",
                    Failure::TooLarge => " (the answer was too large)",
                    Failure::Unreadable => " (the answer could not be read)",
                })
            }
            Outcome::ChangedMeanwhile => f.write_str("changed since it was held; left as it is"),
        }
    }
}

/// Why an [`Operation`] cannot be made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationFault {
    /// More items than [`Config::max_items`].
    TooMany,
    /// An ID twice.
    Duplicate(Uuid),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    /// `/active` is to be read (`None`), or is being read.
    Before(Option<CallId>),
    /// Read; to be sent.
    Ready,
    /// The request is out.
    Sent(CallId),
    /// The request is over; the device's own word is to be read.
    After {
        call: Option<CallId>,
        not_before: Duration,
        tries_left: u8,
        /// The failure of the request, when it got no answer.
        unanswered: Option<Failure>,
    },
    Done,
}

#[derive(Clone, Debug)]
struct Slot {
    item: Item,
    phase: Phase,
    outcome: Outcome,
    before: Option<Box<str>>,
    after: Option<Box<str>>,
}

/// One set of changes to the Receivers, or the Senders, of one device:
/// a state machine with no I/O.
///
/// Making one is the act: [`poll`](Self::poll) then gives the calls to
/// make, [`answer`](Self::answer) takes what came of each, and
/// [`wake_at`](Self::wake_at) says when to poll again with nothing
/// answered (a scheduled activation's time). When
/// [`is_done`](Self::is_done), every item has a final [`Outcome`], and
/// nothing more is ever asked for.
#[derive(Clone, Debug)]
pub struct Operation {
    control: Control,
    side: Side,
    when: When,
    config: Config,
    slots: Vec<Slot>,
    next_call: u64,
    in_flight: usize,
    no_bulk: bool,
    bulk_call: Option<CallId>,
    sent_at: Option<Duration>,
    list_age: Option<Duration>,
}

/// From this age on, how old the list was that a person decided on is
/// said with the result ([`Operation::list_age_to_show`]): a polled
/// mirror may be minutes behind and still live.
pub const SHOW_AGE_AFTER: Duration = Duration::from_secs(10);

impl Operation {
    /// A set of changes, each to take effect by `when`. Call numbers
    /// start at `first_call` (for a caller that runs several operations).
    pub fn new(
        control: Control,
        side: Side,
        items: Vec<Item>,
        when: When,
        first_call: CallId,
        config: Config,
    ) -> Result<Operation, OperationFault> {
        if items.len() > config.max_items {
            return Err(OperationFault::TooMany);
        }
        let mut seen = std::collections::BTreeSet::new();
        for i in &items {
            if !seen.insert(i.id) {
                return Err(OperationFault::Duplicate(i.id));
            }
        }
        Ok(Operation {
            control,
            side,
            when,
            config,
            slots: items
                .into_iter()
                .map(|item| Slot {
                    item,
                    phase: Phase::Before(None),
                    outcome: Outcome::Waiting,
                    before: None,
                    after: None,
                })
                .collect(),
            next_call: first_call.0,
            in_flight: 0,
            no_bulk: false,
            bulk_call: None,
            sent_at: None,
            list_age: None,
        })
    }

    /// Says how old the list was that the person decided on: the
    /// [`age`](super::mirror::AsOf::age) of the mirror's
    /// [`as_of`](super::mirror::Mirror::as_of), and `Duration::MAX` for
    /// a mirror never read whole.
    pub fn decided_on(mut self, list_age: Duration) -> Operation {
        self.list_age = Some(list_age);
        self
    }

    /// The age to say with the result: the one given to
    /// [`decided_on`](Self::decided_on), when it is
    /// [`SHOW_AGE_AFTER`] or more (`Duration::MAX`: never read whole).
    /// Whoever shows the outcomes shows this with them.
    pub fn list_age_to_show(&self) -> Option<Duration> {
        self.list_age.filter(|age| *age >= SHOW_AGE_AFTER)
    }

    /// The device's Connection API.
    pub fn control(&self) -> &Control {
        &self.control
    }

    /// Senders or Receivers.
    pub fn side(&self) -> Side {
        self.side
    }

    /// When the changes take effect.
    pub fn when(&self) -> When {
        self.when
    }

    /// How many items.
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Whether it has none.
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Each item's ID and what happened to it so far, in the order
    /// given.
    pub fn outcomes(&self) -> impl Iterator<Item = (Uuid, &Outcome)> {
        self.slots.iter().map(|s| (s.item.id, &s.outcome))
    }

    /// One item's outcome.
    pub fn outcome(&self, id: Uuid) -> Option<&Outcome> {
        self.slot(id).map(|s| &s.outcome)
    }

    /// The `/active` of an item as it was before anything was sent (its
    /// JSON text), once read.
    pub fn before(&self, id: Uuid) -> Option<&str> {
        self.slot(id).and_then(|s| s.before.as_deref())
    }

    /// The `/staged` or `/active` of an item as last read after the
    /// request.
    pub fn after(&self, id: Uuid) -> Option<&str> {
        self.slot(id).and_then(|s| s.after.as_deref())
    }

    fn slot(&self, id: Uuid) -> Option<&Slot> {
        self.slots.iter().find(|s| s.item.id == id)
    }

    /// Whether every item has a final outcome.
    pub fn is_done(&self) -> bool {
        self.slots.iter().all(|s| s.phase == Phase::Done)
    }

    fn call_id(&mut self) -> CallId {
        let id = CallId(self.next_call);
        self.next_call += 1;
        id
    }

    fn get(&mut self, i: usize, view: View) -> (CallId, Call) {
        let id = self.call_id();
        self.in_flight += 1;
        (
            id,
            read(
                &self.control,
                self.side,
                self.slots[i].item.id,
                view,
                id,
                &self.config,
            ),
        )
    }

    /// The body of one item's `PATCH`: its patch and the activation.
    fn body(&self, i: usize) -> Value {
        let mut m = self.slots[i].item.patch.clone();
        if let Some(a) = self.when.activation() {
            m.insert(
                "activation".into(),
                serde_json::to_value(a).unwrap_or(Value::Null),
            );
        }
        Value::Object(m)
    }

    /// The next call to make, if any is due at `now`.
    pub fn poll(&mut self, now: Duration) -> Option<Call> {
        if self.in_flight >= self.config.parallel.max(1) {
            return None;
        }
        // 1. What each item's `/active` is, before anything is sent.
        if let Some(i) = self
            .slots
            .iter()
            .position(|s| s.phase == Phase::Before(None))
        {
            let (id, call) = self.get(i, View::Active);
            self.slots[i].phase = Phase::Before(Some(id));
            return Some(call);
        }
        // 2. The request, once every read is in: one bulk request for
        // several, a `PATCH` for one (or for each, on a device without
        // bulk).
        let reading = self
            .slots
            .iter()
            .any(|s| matches!(s.phase, Phase::Before(_)));
        let ready: Vec<usize> = (0..self.slots.len())
            .filter(|i| self.slots[*i].phase == Phase::Ready)
            .collect();
        if !reading && !ready.is_empty() {
            self.sent_at.get_or_insert(now);
            let id = self.call_id();
            self.in_flight += 1;
            let (method, target, body, limit) = if ready.len() >= 2 && !self.no_bulk {
                let body: Vec<Value> = ready
                    .iter()
                    .map(|i| {
                        let mut m = Map::new();
                        m.insert(
                            "id".into(),
                            Value::String(self.slots[*i].item.id.to_string()),
                        );
                        m.insert("params".into(), self.body(*i));
                        Value::Object(m)
                    })
                    .collect();
                for i in &ready {
                    self.slots[*i].phase = Phase::Sent(id);
                }
                self.bulk_call = Some(id);
                (
                    "POST",
                    format!("{}bulk/{}", self.control.base, self.side.plural()),
                    Value::Array(body),
                    self.config.bulk_bytes(ready.len()),
                )
            } else {
                let i = ready[0];
                self.slots[i].phase = Phase::Sent(id);
                (
                    "PATCH",
                    single(&self.control, self.side, self.slots[i].item.id, "staged"),
                    self.body(i),
                    self.config.resource_bytes,
                )
            };
            return Some(Call {
                id,
                addr: self.control.addr,
                method,
                target,
                body: Some(body.to_string().into_bytes()),
                limit,
                timeout: self.config.call_timeout,
            });
        }
        // 3. The device's own word, when its time has come.
        let view = match self.when.place() {
            Place::Staged => View::Staged,
            Place::Active => View::Active,
        };
        let i = self.slots.iter().position(
            |s| matches!(s.phase, Phase::After { call: None, not_before, .. } if not_before <= now),
        )?;
        let (id, call) = self.get(i, view);
        if let Phase::After { call: c, .. } = &mut self.slots[i].phase {
            *c = Some(id);
        }
        Some(call)
    }

    /// When to call [`poll`](Self::poll) next if nothing is answered
    /// first: `now` when a call is due, a later time for a read that
    /// waits for an activation's time, `None` when only answers are
    /// awaited or it is done.
    pub fn wake_at(&self, now: Duration) -> Option<Duration> {
        if self.in_flight >= self.config.parallel.max(1) {
            return None;
        }
        let reading = self
            .slots
            .iter()
            .any(|s| matches!(s.phase, Phase::Before(_)));
        if self
            .slots
            .iter()
            .any(|s| s.phase == Phase::Before(None) || (!reading && s.phase == Phase::Ready))
        {
            return Some(now);
        }
        self.slots
            .iter()
            .filter_map(|s| match s.phase {
                Phase::After {
                    call: None,
                    not_before,
                    ..
                } => Some(not_before.max(now)),
                _ => None,
            })
            .min()
    }

    /// When the device's own word is first read after a request sent at
    /// `now`.
    fn first_read(&self, now: Duration) -> (Duration, u8) {
        match self.when {
            When::At { due_in, .. } => (
                self.sent_at.unwrap_or(now) + due_in + self.config.settle,
                self.config.confirm_tries,
            ),
            _ => (now, 0),
        }
    }

    fn finish(slot: &mut Slot, outcome: Outcome) {
        slot.phase = Phase::Done;
        slot.outcome = outcome;
    }

    fn refused(&self, status: u16, body: &[u8]) -> Outcome {
        #[derive(Deserialize)]
        struct E {
            #[serde(default)]
            error: Option<String>,
        }
        let error = serde_json::from_slice::<E>(body)
            .ok()
            .and_then(|e| e.error)
            .unwrap_or_default();
        Outcome::Refused {
            status,
            error: clean(&error, self.config.error_chars),
        }
    }

    /// The request for item `i` was accepted, or got no answer.
    fn sent(&mut self, now: Duration, i: usize, unanswered: Option<Failure>) {
        let (not_before, tries_left) = self.first_read(now);
        let slot = &mut self.slots[i];
        slot.phase = Phase::After {
            call: None,
            not_before,
            tries_left,
            unanswered,
        };
        if unanswered.is_none() {
            slot.outcome = Outcome::Accepted;
        }
    }

    /// Takes what came of a call. An answer to a call this operation did
    /// not make, or made and has had answered, is ignored.
    pub fn answer(&mut self, now: Duration, id: CallId, reply: Reply) {
        let limit = self.config.resource_bytes;
        // A read before.
        if let Some(i) = self
            .slots
            .iter()
            .position(|s| s.phase == Phase::Before(Some(id)))
        {
            self.in_flight -= 1;
            let outcome = match reply {
                Reply::Answer { status: 200, body } => match text(body, limit) {
                    Some(t) => {
                        let slot = &mut self.slots[i];
                        let changed = slot
                            .item
                            .held
                            .as_deref()
                            .is_some_and(|held| !same_but_activation(held, &t, limit));
                        slot.before = Some(t);
                        if changed {
                            Self::finish(slot, Outcome::ChangedMeanwhile);
                        } else {
                            slot.phase = Phase::Ready;
                        }
                        return;
                    }
                    None => Outcome::NoAnswer {
                        stage: Stage::Before,
                        failure: Failure::Unreadable,
                    },
                },
                Reply::Answer { status, body } => self.refused(status, &body),
                Reply::Failed(failure) => Outcome::NoAnswer {
                    stage: Stage::Before,
                    failure,
                },
            };
            Self::finish(&mut self.slots[i], outcome);
            return;
        }
        // The request.
        let sent: Vec<usize> = (0..self.slots.len())
            .filter(|i| self.slots[*i].phase == Phase::Sent(id))
            .collect();
        if self.bulk_call == Some(id) {
            self.bulk_call = None;
            if !sent.is_empty() {
                self.in_flight -= 1;
                self.bulk_answered(now, &sent, reply);
            }
            return;
        }
        if sent.len() == 1 {
            self.in_flight -= 1;
            let i = sent[0];
            match reply {
                Reply::Answer {
                    status: 200 | 202, ..
                } => self.sent(now, i, None),
                Reply::Answer { status, body } => {
                    let outcome = self.refused(status, &body);
                    Self::finish(&mut self.slots[i], outcome);
                }
                Reply::Failed(f) => self.sent(now, i, Some(f)),
            }
            return;
        }
        // A read after.
        let Some(i) = self
            .slots
            .iter()
            .position(|s| matches!(s.phase, Phase::After { call: Some(c), .. } if c == id))
        else {
            return;
        };
        self.in_flight -= 1;
        let Phase::After {
            tries_left,
            unanswered,
            ..
        } = self.slots[i].phase
        else {
            return;
        };
        let place = self.when.place();
        let read = match reply {
            Reply::Answer { status: 200, body } => text(body, limit).ok_or(Failure::Unreadable),
            Reply::Answer { .. } => Err(Failure::Unreadable),
            Reply::Failed(f) => Err(f),
        };
        let differences = match &read {
            Ok(t) => Ok(differences(
                &self.slots[i].item.patch,
                t,
                place,
                self.config.max_differences,
            )),
            Err(f) => Err(*f),
        };
        let slot = &mut self.slots[i];
        if let Ok(t) = read {
            slot.after = Some(t);
        }
        match differences {
            Ok(d) if d.is_empty() => {
                let outcome = match place {
                    Place::Staged => Outcome::Staged,
                    Place::Active => Outcome::Active {
                        answered: unanswered.is_none(),
                    },
                };
                Self::finish(slot, outcome);
            }
            _ if tries_left > 0 => {
                slot.phase = Phase::After {
                    call: None,
                    not_before: now + self.config.confirm_every,
                    tries_left: tries_left - 1,
                    unanswered,
                };
            }
            result => {
                let outcome = match (unanswered, result) {
                    (Some(failure), _) => Outcome::NoAnswer {
                        stage: Stage::Request,
                        failure,
                    },
                    (None, Ok(differences)) => Outcome::AcceptedNotShown { place, differences },
                    (None, Err(failure)) => Outcome::NoAnswer {
                        stage: Stage::After,
                        failure,
                    },
                };
                Self::finish(slot, outcome);
            }
        }
    }

    fn bulk_answered(&mut self, now: Duration, sent: &[usize], reply: Reply) {
        match reply {
            Reply::Answer { status: 200, body } => {
                let results: Vec<BulkResult> = if body.len() <= self.config.bulk_bytes(sent.len()) {
                    serde_json::from_slice(&body).unwrap_or_default()
                } else {
                    Vec::new()
                };
                for &i in sent {
                    let id = self.slots[i].item.id;
                    // The first element that names it: a second is not
                    // looked at, nor one that names what was not asked.
                    match results.iter().find(|r| r.id == id) {
                        Some(r) if matches!(r.code, 200 | 202) => self.sent(now, i, None),
                        Some(r) => {
                            let outcome = Outcome::Refused {
                                status: r.code,
                                error: clean(
                                    r.error.as_deref().unwrap_or(""),
                                    self.config.error_chars,
                                ),
                            };
                            Self::finish(&mut self.slots[i], outcome);
                        }
                        // Not named: no answer for this one, whatever
                        // the others got.
                        None => self.sent(now, i, Some(Failure::Unreadable)),
                    }
                }
            }
            // A device without bulk: each by its own `PATCH`.
            Reply::Answer {
                status: 404 | 405 | 501,
                ..
            } => {
                self.no_bulk = true;
                for &i in sent {
                    self.slots[i].phase = Phase::Ready;
                }
            }
            Reply::Answer { status, body } => {
                let outcome = self.refused(status, &body);
                for &i in sent {
                    Self::finish(&mut self.slots[i], outcome.clone());
                }
            }
            Reply::Failed(f) => {
                for &i in sent {
                    self.sent(now, i, Some(f));
                }
            }
        }
    }

    /// The changes that put back what was active before, for the items
    /// this operation changed or may have changed: those now
    /// [`Outcome::Active`] (each held to what the device showed after,
    /// so that a change made since by someone else is left alone),
    /// those accepted and not shown, and those with no answer after the
    /// request went out. Refused items and those never sent are not in
    /// it, nor is anything of an operation that only staged. Run them as
    /// a new operation with [`When::Now`], when a person asks.
    pub fn undo(&self) -> Vec<Item> {
        if self.when == When::Stage {
            return Vec::new();
        }
        self.slots
            .iter()
            .filter_map(|s| {
                let held = match &s.outcome {
                    Outcome::Active { .. } => s.after.clone(),
                    Outcome::AcceptedNotShown { .. }
                    | Outcome::NoAnswer {
                        stage: Stage::Request | Stage::After,
                        ..
                    } => None,
                    _ => return None,
                };
                let Ok(Value::Object(mut before)) =
                    serde_json::from_str::<Value>(s.before.as_deref()?)
                else {
                    return None;
                };
                before.remove("activation");
                Some(Item {
                    id: s.item.id,
                    patch: before,
                    held,
                })
            })
            .collect()
    }
}

/// A body as text, if it is within the limit and is a JSON object.
fn text(body: Vec<u8>, limit: usize) -> Option<Box<str>> {
    if body.len() > limit {
        return None;
    }
    let t = String::from_utf8(body).ok()?;
    matches!(serde_json::from_str::<Value>(&t), Ok(Value::Object(_))).then(|| t.into())
}

/// A device's words for a person: control characters to spaces, cut.
fn clean(s: &str, chars: usize) -> String {
    s.chars()
        .take(chars)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// A value as JSON for a person, cut to 64 characters.
fn shown(v: Option<&Value>) -> String {
    clean(&v.unwrap_or(&Value::Null).to_string(), 64)
}

/// Whether two JSON values say the same: numbers by value (`5004` and
/// `5004.0`), strings without regard to ASCII case (an ID or an IPv6
/// address written in capitals).
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x == y || x.as_f64() == y.as_f64(),
        (Value::String(x), Value::String(y)) => x.eq_ignore_ascii_case(y),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, p)| y.get(k).is_some_and(|q| same(p, q)))
        }
        _ => a == b,
    }
}

/// Whether two `/active` texts say the same but for `activation`.
fn same_but_activation(a: &str, b: &str, limit: usize) -> bool {
    let read = |t: &str| {
        if t.len() > limit {
            return None;
        }
        match serde_json::from_str::<Value>(t) {
            Ok(Value::Object(mut m)) => {
                m.remove("activation");
                Some(Value::Object(m))
            }
            _ => None,
        }
    };
    matches!((read(a), read(b)), (Some(x), Some(y)) if same(&x, &y))
}

/// What of `asked` the device's `/staged` or `/active` (`text`) does not
/// show. `sender_id`, `receiver_id`, `master_enable` and every other key
/// of the patch must be there with the value asked; of
/// `transport_params`, each key asked in each leg (in `/active`, a value
/// asked as `auto` is the device's to choose and is not compared); of
/// `transport_file`, only whether there is one, since a device may keep
/// the file in its own words.
fn differences(
    asked: &Map<String, Value>,
    text: &str,
    place: Place,
    max: usize,
) -> Vec<Difference> {
    let got: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let mut out = Vec::new();
    let mut differ = |what: String, asked: &Value, got: Option<&Value>| {
        if out.len() < max {
            out.push(Difference {
                what: clean(&what, 64),
                asked: shown(Some(asked)),
                shown: shown(got),
            });
        }
    };
    for (key, want) in asked {
        let have = got.get(key);
        match key.as_str() {
            "activation" => {}
            "transport_file" => {
                let has =
                    |v: Option<&Value>| v.and_then(|v| v.get("data")).is_some_and(|d| !d.is_null());
                if has(Some(want)) != has(have) {
                    differ(key.clone(), want, have);
                }
            }
            "transport_params" => {
                let (Some(want_legs), Some(have_legs)) =
                    (want.as_array(), have.and_then(Value::as_array))
                else {
                    differ(key.clone(), want, have);
                    continue;
                };
                for (n, leg) in want_legs.iter().enumerate() {
                    let Some(leg) = leg.as_object() else { continue };
                    for (k, v) in leg {
                        if place == Place::Active && v.as_str() == Some("auto") {
                            continue;
                        }
                        let h = have_legs.get(n).and_then(|l| l.get(k));
                        if !h.is_some_and(|h| same(h, v)) {
                            differ(format!("transport_params[{n}].{k}"), v, h);
                        }
                    }
                }
            }
            _ => {
                if !have.is_some_and(|h| same(h, want)) {
                    differ(key.clone(), want, have);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transports() {
        const RTP: &str = "urn:x-nmos:transport:rtp";
        const U: &str = "urn:x-nmos:transport:rtp.ucast";
        const M: &str = "urn:x-nmos:transport:rtp.mcast";
        assert_eq!(transport_fit(M, RTP), TransportFit::Yes);
        assert_eq!(transport_fit(U, RTP), TransportFit::Yes);
        assert_eq!(transport_fit(RTP, RTP), TransportFit::Yes);
        assert_eq!(transport_fit(M, M), TransportFit::Yes);
        assert_eq!(transport_fit(M, U), TransportFit::No, "unicast only");
        assert_eq!(transport_fit(U, M), TransportFit::No);
        assert_eq!(transport_fit(RTP, U), TransportFit::Unknown);
        assert_eq!(
            transport_fit("urn:x-nmos:transport:mqtt", RTP),
            TransportFit::No
        );
        assert_eq!(transport_fit("x", "y"), TransportFit::Unknown);
    }

    #[test]
    fn packet_times_of_an_sdp() {
        let sdp = "v=0\r\nm=audio 5004 RTP/AVP 96\r\na=ptime:1\r\na=maxptime:1.0\r\n";
        assert_eq!(sdp_packet_times(sdp), (Some(1.0), Some(1.0)));
        assert_eq!(sdp_packet_times("v=0\r\n"), (None, None));
        // Two media that agree, and two that do not.
        assert_eq!(
            sdp_packet_times("a=ptime:0.125\na=ptime:0.125\n").0,
            Some(0.125)
        );
        assert_eq!(sdp_packet_times("a=ptime:1\na=ptime:4\n").0, None);
        // No time.
        for bad in [
            "a=ptime:0",
            "a=ptime:-1",
            "a=ptime:nan",
            "a=ptime:inf",
            "a=ptime:x",
        ] {
            assert_eq!(sdp_packet_times(bad).0, None, "{bad}");
        }
    }

    #[test]
    fn values_compare_as_a_person_would() {
        let v = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        assert!(same(&v("5004"), &v("5004.0")));
        assert!(same(&v(r#""FE80::1""#), &v(r#""fe80::1""#)));
        assert!(!same(&v("5004"), &v(r#""5004""#)));
        assert!(!same(&v("true"), &v("false")));
        assert!(!same(&v("null"), &v("false")));
        assert!(same_but_activation(
            r#"{"a":1,"activation":{"mode":null}}"#,
            r#"{"activation":{"mode":"activate_immediate"},"a":1.0}"#,
            1024
        ));
        assert!(!same_but_activation(r#"{"a":1}"#, r#"{"a":2}"#, 1024));
        assert!(
            !same_but_activation(r#"{"a":1}"#, r#"{"a":1}"#, 4),
            "over the limit"
        );
        assert!(!same_but_activation("x", "x", 1024), "not JSON");
    }

    #[test]
    fn a_devices_words_are_cleaned_and_cut() {
        assert_eq!(clean("a\u{1b}[31mb\nc", 6), "a [31m");
        assert_eq!(shown(None), "null");
        assert_eq!(
            shown(Some(&Value::String("x".repeat(100)))).chars().count(),
            64
        );
    }
}
