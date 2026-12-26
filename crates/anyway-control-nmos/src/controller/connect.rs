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
//!    ([`control_of`], [`manifest_link`]), and passes the caller's peer
//!    filter there, or there is no link to call
//!    ([`Admitted`]); a call is made when the
//!    caller asks for one ([`read`]) or starts an [`Operation`], which a
//!    program does on a person's click and at no other time.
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
//! And a fourth since: **what is connected is exactly what the person
//! saw.** A Receiver's change that names a Sender carries that Sender as
//! it was shown ([`Shown`]: its ID, label, Device and where its
//! transport file is). It is not sent when the Sender is no longer that
//! ([`Outcome::SenderChanged`]), nor when its transport file, read again
//! at that moment, names another stream than the file in the patch
//! ([`Outcome::StreamChanged`]): an address or a name reused by another
//! device connects nothing. **And it is connected on exactly the Receiver
//! that the person saw**: every change carries its [`Target`] (label,
//! Device, Node, and where it is controlled), compared in the same way
//! ([`Outcome::TargetChanged`]): "In 1" that is "Main PA" by now, or is at
//! another address, gets nothing.
//!
//! An operation on one Receiver or Sender goes: read `/active` (kept, for
//! [`Operation::undo`], and compared with what was held if the caller
//! gave that); read the Sender's transport file again; send the request
//! (`PATCH`, or one bulk `POST` for several); then read `/active` again
//! (`/staged` for a change that only stages) and compare, the groups,
//! ports and sources of the transport file with the legs the device
//! shows too, for up to [`Config::shown_within`]. A device is untrusted:
//! every answer is read under a byte limit, what it says in an error is
//! cut and cleaned, and what is kept of it is its text, a bounded number
//! of bytes for each item.
//!
//! Each change goes out when its own reads are in: a silent device, or a
//! silent Sender's, holds up nobody else. A read that was asked for
//! longer than [`Config::fresh_for`] ago when the change could go out is
//! made again first.
//!
//! **Who answers there.** An address is not a device: a registry may be
//! behind, an address is given to another when crews change over, and a
//! name found by multicast DNS is anybody's word. So before a change its
//! device's Node API is asked who it is (`/self`), and nothing is sent when
//! that is another Node than the one the registry names
//! ([`Outcome::AnotherDevice`]). The answer holds as long as a read of
//! `/active` does ([`Config::fresh_for`]) and is asked for again while
//! anything is unsent; for a slow device it holds for twice the time it
//! took to answer. Where no Node API answers at that
//! address, a change goes out only if the Connection API lists the very
//! Receiver or Sender it is for, and the result says that it went by that
//! alone ([`Operation::identified_by`]). A device that has said who it is
//! must say so again: its list alone will not do then.
//!
//! `/self` tells hosts apart, and not two Nodes on one host: it says who
//! has the Node API at an address, and the Connection API at another port
//! there may be another Node's. IS-05 has nothing by which that one says
//! whose it is; what is left is that it must have the very Receiver.
//!
//! **The limit of this.** IS-05 has no request that says "only if it is
//! still as I read it". Another controller's change that a device takes
//! after our last read of `/active` and before our `PATCH` reaches it is
//! overwritten, is not noticed, and an undo puts back what was there
//! before theirs. That time is at most [`Config::fresh_for`], counted
//! from the moment `/active` was asked for, and the way of the request. A
//! device that takes longer than that to answer has no read so young: for
//! it the time is as long as its answer took, and up to
//! [`Config::gather`] more. (The Sender's file may be older by the time
//! that both devices took.) It cannot be closed from here.

use core::fmt;
use core::time::Duration;
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use super::link::{self, Admitted, At, LinkFault, PeerFilter, Reached, Scheme, Via};
use super::mirror::Entry;
pub use super::mirror::{CallId, Failure};
use super::sources::{Copied, Doubt, Holds};
use super::{clean, Kind};
use crate::id::Uuid;
use crate::is05::{
    Activation, ActivationMode, ApiVersion, BulkResult, ReceiverPatch, SenderPatch, TransportFile,
};
use crate::serde_util::{weight, First};
use crate::TaiTime;

/// The bounds of the client. A device's answers are untrusted.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Config {
    /// The time for one call.
    pub call_timeout: Duration,
    /// The most bytes read of one `/staged`, `/active` or `/constraints`,
    /// and of the answer to one `PATCH`. What is kept of an item that
    /// is over is at most one of these (its `/active` before, for an
    /// undo) and its outcome.
    pub resource_bytes: usize,
    /// The most bytes read of a Sender's transport file. One larger is
    /// not sent either.
    pub sdp_bytes: usize,
    /// The most Receivers or Senders in one [`Operation`].
    pub max_items: usize,
    /// The most reads of one device at a time, and the most requests to
    /// change (which have places of their own, so that they do not wait
    /// behind the reads of a slow device). While changes are still to be
    /// sent, one read fewer.
    pub parallel: usize,
    /// The most Senders' transport files read at a time.
    pub sender_reads: usize,
    /// The most calls of a [`Take`](super::take::Take) at once to one
    /// address, of every kind together (reads, files of Senders, and one
    /// more for a request to change): a device answers few connections from
    /// one address (Anyway's own answer eight, the ninth gets `503`), and
    /// the bound leaves room under that for others. A lone [`Operation`]
    /// is not held to it; its own bounds are `parallel` and `sender_reads`.
    pub per_address: usize,
    /// How old the reads of `/active` and of the Sender's transport file
    /// may be when a change goes out (default 1 s), counted from when they
    /// were asked for: older ones are made again first. For a device that
    /// takes longer than this to answer, see the module's "The limit of
    /// this".
    pub fresh_for: Duration,
    /// How long a change that is ready waits for others of its device,
    /// to go in one request (default 250 ms).
    pub gather: Duration,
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
    /// How long a device has to show a change it accepted for at once
    /// (or to stage): its `/active` is read again that long, since an
    /// honest device may answer 202 and switch a moment later.
    pub shown_within: Duration,
    /// The time between those reads.
    pub shown_every: Duration,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            call_timeout: Duration::from_secs(5),
            resource_bytes: 16 * 1024,
            sdp_bytes: 16 * 1024,
            max_items: 256,
            parallel: 4,
            sender_reads: 8,
            per_address: 5,
            fresh_for: Duration::from_secs(1),
            gather: Duration::from_millis(250),
            error_chars: 200,
            settle: Duration::from_millis(250),
            confirm_tries: 3,
            confirm_every: Duration::from_secs(1),
            max_differences: 8,
            shown_within: Duration::from_secs(2),
            shown_every: Duration::from_millis(250),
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
    /// Where to connect, and which way.
    pub addr: At,
    /// The version of the API there.
    pub version: ApiVersion,
    /// The path of the API, with a `/` at its end.
    base: String,
    /// Which Node a registry says is there.
    who: Option<Who>,
}

/// The Node that should be at a [`Control`]'s address.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Who {
    node: Uuid,
    /// Its `/self`, at that same address.
    api: Option<Admitted>,
}

impl Control {
    /// From a checked link to the API's base (as a Device's
    /// `controls[].href` gives it, with the version in its path) that
    /// the caller's peer filter admits. A link with a query is refused.
    pub fn new(link: Admitted, version: ApiVersion) -> Result<Control, LinkFault> {
        if link.target().contains('?') {
            return Err(LinkFault::BadPath);
        }
        let mut base = link.target().to_owned();
        if !base.ends_with('/') {
            base.push('/');
        }
        Ok(Control {
            addr: link.addr(),
            version,
            base,
            who: None,
        })
    }

    /// With the Node that a registry says this device is: its ID, and its
    /// IS-04 resource (JSON text, from the source reached at `from`), if
    /// that is held. [`control_for`] does this. Its Node API is asked at
    /// this same address only: at another it would say nothing of who
    /// answers here.
    pub fn of_node(
        mut self,
        node: Uuid,
        resource: Option<&str>,
        from: impl Into<Reached>,
        peers: &dyn PeerFilter,
    ) -> Control {
        let api = resource.and_then(|r| node_self(r, self.addr.ip(), from.into(), peers));
        self.who = Some(Who { node, api });
        self
    }

    /// Whether it is the same API of the same Node.
    fn is_same(&self, other: &Control) -> bool {
        let node = |c: &Control| c.who.as_ref().map(|w| w.node);
        (self.addr, self.version, &self.base) == (other.addr, other.version, &other.base)
            && node(self) == node(other)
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
    /// No source holds it, or its Device.
    NotHeld,
    /// Its registry is out of reach, or two that a person named differ on
    /// what it is.
    InDoubt(Doubt),
}

impl fmt::Display for ControlFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ControlFault::Unreadable => f.write_str("the device could not be read"),
            ControlFault::None => f.write_str("the device has no connection control"),
            ControlFault::Link(l) => l.fmt(f),
            ControlFault::NotHeld => f.write_str("it is in no list any more"),
            ControlFault::InDoubt(doubt) => doubt.fmt(f),
        }
    }
}

/// Where the Receiver or Sender with this ID is controlled, by the
/// Device that its own source gives for it: [`control_of`] for what one
/// mirror or all sources hold. [`Target::of`] gives this with all that a
/// change needs.
pub fn control_for(
    held: &dyn Holds,
    side: Side,
    id: Uuid,
    peers: &dyn PeerFilter,
) -> Result<Control, ControlFault> {
    let target = Target::of(held, side, id, peers)?;
    match target.doubt {
        Some(doubt) => Err(ControlFault::InDoubt(doubt)),
        None => Ok(target.control),
    }
}

/// The Device of a resource by the word of the same source, or else of any:
/// with where that was reached, and why nothing may be taken by it.
fn device_of(held: &dyn Holds, from: At, device: Uuid) -> Option<(&Entry, At, Option<Doubt>)> {
    match held.find_at(from, Kind::Device, device) {
        Some(entry) => Some((entry, from, None)),
        None => held
            .find(Kind::Device, device)
            .map(|c| (c.entry, c.from, c.doubt)),
    }
}

/// The Receiver or the Sender that a person was looking at when they
/// decided to change it: what [`Shown`] is for the Sender that is
/// connected, for the one that is changed. A saved set that changes
/// anything keeps one of these for each change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// A Sender or a Receiver.
    pub side: Side,
    /// Its ID.
    pub id: Uuid,
    /// Its label, as shown.
    pub label: String,
    /// The ID of its Device.
    pub device: Uuid,
    /// The Device's label, as shown.
    pub device_label: String,
    /// Where it is controlled, and which Node that is.
    pub control: Control,
    /// Why no change of it is made, as [`Shown::doubt`].
    pub doubt: Option<Doubt>,
}

impl Target {
    /// What a mirror, or all sources, hold of it now.
    pub fn of(
        held: &dyn Holds,
        side: Side,
        id: Uuid,
        peers: &dyn PeerFilter,
    ) -> Result<Target, ControlFault> {
        #[derive(Deserialize)]
        struct Of {
            device_id: Uuid,
        }
        #[derive(Deserialize)]
        struct OfNode {
            node_id: Uuid,
        }
        let kind = match side {
            Side::Sender => Kind::Sender,
            Side::Receiver => Kind::Receiver,
        };
        let copy = held.find(kind, id).ok_or(ControlFault::NotHeld)?;
        let of: Of =
            serde_json::from_str(&copy.entry.text).map_err(|_| ControlFault::Unreadable)?;
        let (device, from, doubt) =
            device_of(held, copy.from, of.device_id).ok_or(ControlFault::NotHeld)?;
        let control = control_of(&device.text, from, peers)?;
        let of_node: OfNode =
            serde_json::from_str(&device.text).map_err(|_| ControlFault::Unreadable)?;
        let node = held.find_at(from, Kind::Node, of_node.node_id);
        Ok(Target {
            side,
            id,
            label: copy.entry.label.as_ref().into(),
            device: of.device_id,
            device_label: device.label.as_ref().into(),
            control: control.of_node(of_node.node_id, node.map(|n| &*n.text), from, peers),
            doubt: copy.doubt.or(doubt),
        })
    }

    /// Whether it is still what it was: all but where its Node API is
    /// asked, which is no part of what a person saw.
    fn is_still(&self, was: &Target) -> bool {
        (self.side, self.id, &self.label) == (was.side, was.id, &was.label)
            && (self.device, &self.device_label) == (was.device, &was.device_label)
            && self.control.is_same(&was.control)
            && self.doubt == was.doubt
    }
}

impl fmt::Display for Target {
    /// `"In 1" on "Amp A"`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        on(f, &self.label, &self.device_label)
    }
}

fn on(f: &mut fmt::Formatter<'_>, label: &str, device: &str) -> fmt::Result {
    write!(f, "\"{}\" on \"{}\"", clean(label, 64), clean(device, 64))
}

/// What is so now, for the comparison with what a person saw.
pub trait Now {
    /// The Sender, as it is held now ([`Shown::of`]); `None`: gone.
    fn sender(&self, id: Uuid) -> Option<Shown>;
    /// What is to be changed, as it is held now ([`Target::of`]); `None`:
    /// gone, or controlled from here no more.
    fn target(&self, side: Side, id: Uuid) -> Option<Target>;
}

/// [`Now`] by what a mirror, or all sources, hold.
#[derive(Clone, Copy)]
pub struct AsHeld<'a> {
    /// Who holds it.
    pub held: &'a dyn Holds,
    /// The addresses that may be called.
    pub peers: &'a dyn PeerFilter,
}

impl Now for AsHeld<'_> {
    fn sender(&self, id: Uuid) -> Option<Shown> {
        Shown::of(self.held, id, self.peers)
    }

    fn target(&self, side: Side, id: Uuid) -> Option<Target> {
        Target::of(self.held, side, id, self.peers).ok()
    }
}

/// The link to a Node's own `/self` at the address `at`, from its IS-04
/// resource: by `api.endpoints`, or by `href`.
fn node_self(node: &str, at: IpAddr, from: Reached, peers: &dyn PeerFilter) -> Option<Admitted> {
    #[derive(Deserialize)]
    struct Node {
        #[serde(default)]
        href: Option<String>,
        #[serde(default)]
        api: Option<Api>,
    }
    #[derive(Deserialize)]
    struct Api {
        #[serde(default)]
        versions: First<String, 8>,
        #[serde(default)]
        endpoints: First<Endpoint, 16>,
    }
    #[derive(Deserialize)]
    struct Endpoint {
        host: String,
        port: u16,
        protocol: String,
    }
    let node: Node = serde_json::from_str(node).ok()?;
    let (versions, endpoints) = node
        .api
        .map_or_else(Default::default, |a| (a.versions.0, a.endpoints.0));
    // The newest version of IS-04 this crate reads that it has.
    let version = ["v1.3", "v1.2", "v1.1", "v1.0"]
        .into_iter()
        .find(|v| versions.iter().any(|w| w == v))
        .unwrap_or("v1.3");
    let of_endpoint = |e: &Endpoint| {
        let host = match e.host.parse::<IpAddr>() {
            Ok(IpAddr::V6(ip)) => format!("[{ip}]"),
            _ => e.host.clone(),
        };
        (e.protocol == "http").then(|| format!("http://{host}:{}", e.port))
    };
    endpoints
        .iter()
        .filter_map(of_endpoint)
        .chain(node.href)
        .filter_map(|root| {
            let href = format!("{}/x-nmos/node/{version}/self", root.trim_end_matches('/'));
            link::check(&href, Scheme::Http, from).ok()
        })
        .filter(|link| link::same_host(link.addr.ip(), at))
        .find_map(|link| link::admit(link, peers).ok())
}

/// The most `controls` of a Device that are looked at.
pub const MAX_CONTROLS: usize = 64;

/// Finds the Connection API in an IS-04 Device (its JSON text, as the
/// mirror holds it) that came from the source reached at `from`: the
/// newest version this crate speaks, and the first of its links that
/// passes [`link::check`] and that `peers`, the caller's peer filter,
/// admits. Nothing is called.
pub fn control_of(
    device: &str,
    from: impl Into<Reached>,
    peers: &dyn PeerFilter,
) -> Result<Control, ControlFault> {
    let from = from.into();
    #[derive(Deserialize)]
    struct Ctl {
        #[serde(rename = "type", default)]
        kind: Option<Box<str>>,
        #[serde(default)]
        href: Option<Box<str>>,
    }
    #[derive(Deserialize)]
    struct Dev<'a> {
        #[serde(borrow, default)]
        controls: First<&'a RawValue, MAX_CONTROLS>,
    }
    let dev: Dev = serde_json::from_str(device).map_err(|_| ControlFault::Unreadable)?;
    let mut fault = ControlFault::None;
    for version in ApiVersion::ALL.iter().rev() {
        for c in &dev.controls.0 {
            let Ok(c) = serde_json::from_str::<Ctl>(c.get()) else {
                continue;
            };
            let (Some(kind), Some(href)) = (c.kind, c.href) else {
                continue;
            };
            if &*kind != version.control_type() {
                continue;
            }
            match link::check(&href, Scheme::Http, from)
                .and_then(|l| link::admit(l, peers))
                .and_then(|l| Control::new(l, *version))
            {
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
    /// Where: an address, never a name, and which way.
    pub addr: At,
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

impl fmt::Display for ReadFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadFault::Status(status) => write!(f, "refused ({status})"),
            ReadFault::Failed(failure) => write!(f, "no answer ({failure})"),
            ReadFault::Unreadable => f.write_str("the answer could not be read"),
        }
    }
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

/// The checked and admitted link to a Sender's transport file: the
/// `manifest_href` of its IS-04 resource (its JSON text, from the source
/// reached at `from`). Nothing is called.
pub fn manifest_link(
    sender: &str,
    from: impl Into<Reached>,
    peers: &dyn PeerFilter,
) -> Result<Admitted, ManifestFault> {
    #[derive(Deserialize)]
    struct Sender {
        #[serde(default)]
        manifest_href: Option<Box<str>>,
    }
    let s: Sender = serde_json::from_str(sender).map_err(|_| ManifestFault::Unreadable)?;
    let href = s.manifest_href.ok_or(ManifestFault::None)?;
    link::check(&href, Scheme::Http, from)
        .and_then(|l| link::admit(l, peers))
        .map_err(ManifestFault::Link)
}

/// The call that fetches a Sender's transport file from its
/// [`manifest_link`]: for when a person selects that Sender, never on
/// sight. The answer is the SDP itself, at most [`Config::sdp_bytes`].
pub fn manifest_call(link: &Admitted, call: CallId, config: &Config) -> Call {
    Call {
        id: call,
        addr: link.addr(),
        method: "GET",
        target: link.target().to_owned(),
        body: None,
        limit: config.sdp_bytes,
        timeout: config.call_timeout,
    }
}

/// One media path of a stream, as its SDP gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Leg {
    /// Where it is sent: a group, or one host. `None`: not given.
    pub dest: Option<IpAddr>,
    /// The port.
    pub port: u16,
    /// Who may send it (the SDP's source filter for this address), at
    /// most eight, sorted. Empty: not given.
    pub sources: Vec<IpAddr>,
}

impl fmt::Display for Leg {
    /// `239.1.1.1:5004 from 192.0.2.1`, or `... from 192.0.2.1 or
    /// 192.0.2.2`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.dest {
            Some(d) => write!(f, "{d}:{}", self.port)?,
            None => write!(f, "port {}", self.port)?,
        }
        for (n, s) in self.sources.iter().enumerate() {
            write!(f, " {} {s}", if n == 0 { "from" } else { "or" })?;
        }
        Ok(())
    }
}

impl Leg {
    /// What a device's leg should show as `key` for this path of `sdp`,
    /// when `shown` is not that. A path to a group: that group; to one
    /// host: no group. With no source filter: no source, or the address
    /// of the stream's own origin. A path without an address says
    /// nothing of one.
    fn differs(&self, key: &str, shown: Option<&Value>, sdp: &str) -> Option<Value> {
        let none = shown.is_none_or(Value::is_null);
        let is = |ip: IpAddr| {
            shown
                .and_then(Value::as_str)
                .and_then(|s| s.parse::<IpAddr>().ok())
                .is_some_and(|a| link::same_host(a, ip))
        };
        let address = |ip: IpAddr| Value::String(ip.to_string());
        match key {
            "multicast_ip" => match self.dest {
                Some(d) if d.is_multicast() => (!is(d)).then(|| address(d)),
                Some(_) => (!none).then_some(Value::Null),
                None => None,
            },
            "source_ip" => match self.sources.as_slice() {
                [] => (!none && !origin(sdp).is_some_and(is)).then_some(Value::Null),
                [one] => (!is(*one)).then(|| address(*one)),
                any => (!any.iter().any(|s| is(*s))).then(|| {
                    let any: Vec<String> = any.iter().map(IpAddr::to_string).collect();
                    Value::String(any.join(" or "))
                }),
            },
            "destination_port" => {
                let port = u64::from(self.port);
                (port != 0 && shown.and_then(Value::as_u64) != Some(port))
                    .then(|| Value::from(port))
            }
            _ => None,
        }
    }

    /// Whether a device's leg shows this path.
    fn is_shown(&self, have: &Value, sdp: &str) -> bool {
        STREAM_KEYS
            .iter()
            .all(|k| self.differs(k, have.get(*k), sdp).is_none())
    }
}

/// What of a device's leg says which stream it plays.
const STREAM_KEYS: [&str; 3] = ["multicast_ip", "destination_port", "source_ip"];

/// Which path of a stream each of a device's legs is for: the first for
/// the first, and so on. A device with fewer legs than the stream has
/// paths may play any of them: each leg is for the first path it shows
/// that no leg before it does, or for the first one free.
fn paths<'a>(legs: &'a [Leg], have: &[Value], sdp: &str) -> Vec<Option<&'a Leg>> {
    if have.len() >= legs.len() {
        return (0..have.len()).map(|n| legs.get(n)).collect();
    }
    let mut free: Vec<&Leg> = legs.iter().collect();
    have.iter()
        .map(|h| {
            let at = free.iter().position(|l| l.is_shown(h, sdp)).unwrap_or(0);
            Some(free.remove(at))
        })
        .collect()
}

/// The address in an SDP's `o=` line: who made the stream.
fn origin_of(sdp: &str) -> Option<&str> {
    let o = sdp.lines().find_map(|l| l.trim_end().strip_prefix("o="))?;
    o.split_whitespace().nth(5)
}

fn origin(sdp: &str) -> Option<IpAddr> {
    origin_of(sdp)?.parse().ok()
}

/// The most media paths read of one SDP.
pub const MAX_LEGS: usize = 8;

/// The media paths an SDP names, at most [`MAX_LEGS`]: for each `m=`
/// line its port, the address of its `c=` line (or the session's), and
/// the sources of the `a=source-filter` line for that address (its own,
/// or the session's: a session may have one for each group). This is no
/// SDP parser: only these lines are looked for.
pub fn sdp_legs(sdp: &str) -> Vec<Leg> {
    /// The address filtered (`None`: `*`, any), and who may send there.
    type Filter = (Option<IpAddr>, Vec<IpAddr>);
    fn addr(v: &str) -> Option<IpAddr> {
        // `IN IP4 239.1.1.1/32`: the third word, up to a slash.
        v.split_whitespace().nth(2)?.split('/').next()?.parse().ok()
    }
    fn filter(v: &str) -> Option<Filter> {
        // ` incl IN IP4 239.1.1.1 192.0.2.1 192.0.2.2`.
        let mut words = v.split_whitespace();
        (words.next()? == "incl").then_some(())?;
        let to = words.nth(2)?;
        let to = match to {
            "*" => None,
            to => Some(to.parse().ok()?),
        };
        let mut from: Vec<IpAddr> = words.take(8).filter_map(|w| w.parse().ok()).collect();
        from.sort_unstable();
        from.dedup();
        Some((to, from))
    }
    fn sources(filters: &[Filter], dest: Option<IpAddr>) -> Option<Vec<IpAddr>> {
        let exact = |f: &&Filter| f.0.is_some() && f.0 == dest;
        let any = |f: &&Filter| f.0.is_none();
        filters
            .iter()
            .find(exact)
            .or_else(|| filters.iter().find(any))
            .map(|(_, from)| from.clone())
    }
    const MAX_FILTERS: usize = 16;
    let mut session_dest = None;
    let mut session_filters: Vec<Filter> = Vec::new();
    // Each path, whether it has a `c=` of its own, and its filters.
    let mut found: Vec<(Leg, bool, Vec<Filter>)> = Vec::new();
    for line in sdp.lines() {
        let line = line.trim_end();
        if let Some(m) = line.strip_prefix("m=") {
            if found.len() >= MAX_LEGS {
                break;
            }
            let port = m
                .split_whitespace()
                .nth(1)
                .and_then(|p| p.split('/').next())
                .and_then(|p| p.parse().ok())
                .unwrap_or(0);
            let leg = Leg {
                dest: session_dest,
                port,
                sources: Vec::new(),
            };
            found.push((leg, false, Vec::new()));
        } else if let Some(c) = line.strip_prefix("c=") {
            match found.last_mut() {
                Some((leg, own, _)) if !*own => {
                    leg.dest = addr(c);
                    *own = true;
                }
                None => session_dest = addr(c),
                _ => {}
            }
        } else if let Some(f) = line.strip_prefix("a=source-filter:") {
            let filters = match found.last_mut() {
                Some((_, _, filters)) => filters,
                None => &mut session_filters,
            };
            if filters.len() < MAX_FILTERS {
                filters.extend(filter(f));
            }
        }
    }
    found
        .into_iter()
        .map(|(mut leg, _, filters)| {
            leg.sources = sources(&filters, leg.dest)
                .or_else(|| sources(&session_filters, leg.dest))
                .unwrap_or_default();
            leg
        })
        .collect()
}

/// What makes a stream this stream and not another, from its SDP: its
/// media paths, its formats (`a=rtpmap` lines, at most 16), and the
/// address of who made it (`o=`): another device may use the same group.
fn stream_of(sdp: &str) -> (Vec<Leg>, Vec<&str>, Option<&str>) {
    let formats = sdp
        .lines()
        .filter_map(|l| l.trim_end().strip_prefix("a=rtpmap:"))
        .map(str::trim)
        .take(16)
        .collect();
    (sdp_legs(sdp), formats, origin_of(sdp))
}

/// A stream's media paths in words: `239.1.1.1:5004 from 192.0.2.1`,
/// two joined by ` and `.
fn stream_words(sdp: &str) -> String {
    let legs = sdp_legs(sdp);
    if legs.is_empty() {
        return "no stream".into();
    }
    let words: Vec<String> = legs.iter().map(Leg::to_string).collect();
    words.join(" and ")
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
        /// The same moment on the clock of [`Operation::poll`]'s `now`,
        /// by the caller's reckoning. A request that is not out by then
        /// is not sent ([`Outcome::TooLate`]); `/active` is read after
        /// it, and not before.
        due: Duration,
    },
    /// A pending scheduled activation is cancelled, and nothing else is
    /// changed: for the items of [`Undo::pending`] and no others.
    Cancel,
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
            When::Cancel => Some(Activation {
                mode: None,
                requested_time: None,
            }),
        }
    }

    /// Where the device shows the change.
    fn place(self) -> Place {
        match self {
            When::Stage | When::Cancel => Place::Staged,
            _ => Place::Active,
        }
    }
}

/// The Sender a person was looking at when they decided to connect it:
/// what a controller showed them of it.
///
/// A Sender's ID outlives neither a device swap nor every firmware, and
/// a label or an address is reused when crews change over. So a change
/// goes with all of this, and is not sent when any of it is no longer so
/// ([`Outcome::SenderChanged`]). A saved set that names a Sender keeps
/// one of these: by its label alone it never binds to another Sender.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    /// The Sender's ID.
    pub sender: Uuid,
    /// Its label, as shown.
    pub label: String,
    /// The ID of its Device.
    pub device: Uuid,
    /// The Device's label, as shown; empty when none was held.
    pub device_label: String,
    /// Where its transport file is read (its `manifest_href`), if it
    /// has one that may be called.
    pub manifest: Option<Admitted>,
    /// Why no change that names it is made: its registry is out of reach,
    /// or two that a person named differ on what it is
    /// ([`Seen::doubt`](super::sources::Seen::doubt)).
    pub doubt: Option<Doubt>,
}

impl Shown {
    /// From a Sender's JSON text (from the source reached at `from`),
    /// its label as shown, and its Device's label as shown. `None` when
    /// the text does not read as a Sender with this ID.
    pub fn read(
        sender: Uuid,
        text: &str,
        label: &str,
        device_label: Option<&str>,
        from: impl Into<Reached>,
        peers: &dyn PeerFilter,
    ) -> Option<Shown> {
        #[derive(Deserialize)]
        struct Ids {
            id: Uuid,
            device_id: Uuid,
        }
        let ids: Ids = serde_json::from_str(text).ok()?;
        (ids.id == sender).then(|| Shown {
            sender,
            label: label.into(),
            device: ids.device_id,
            device_label: device_label.unwrap_or_default().into(),
            manifest: manifest_link(text, from, peers).ok(),
            doubt: None,
        })
    }

    /// What a mirror, or all sources, hold of a Sender now, for
    /// [`Operation::compare`]: `None` when it holds none. A copy that
    /// is held and not confirmed (its registry is out of reach) counts
    /// as it is held: losing a registry does not stop a Take.
    pub fn of(held: &dyn Holds, sender: Uuid, peers: &dyn PeerFilter) -> Option<Shown> {
        let Copied { entry, from, doubt } = held.find(Kind::Sender, sender)?;
        let mut shown = Shown::read(sender, &entry.text, &entry.label, None, from, peers)?;
        shown.doubt = doubt;
        if let Some((device, _, doubt)) = device_of(held, from, shown.device) {
            shown.device_label = device.label.as_ref().into();
            // (A label that only a registry out of reach has is no more
            // than that.)
            shown.doubt = shown.doubt.or(doubt);
        }
        Some(shown)
    }
}

impl fmt::Display for Shown {
    /// `"Mic 1" on "Stagebox A"`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        on(f, &self.label, &self.device_label)
    }
}

/// An `/active` to compare with, but for its `activation`.
#[derive(Clone, Debug, PartialEq)]
enum Held {
    /// As it was given: not looked at yet.
    Text(Box<str>),
    /// Of one read: equal for two that say the [`same`].
    Digest([u8; 20]),
    /// One that cannot be read: everything differs from it.
    Unreadable,
}

/// The digest of a text, for [`Held::Digest`]: `None` for one that is no
/// object within the limit.
fn digest(text: &str, limit: usize) -> Option<[u8; 20]> {
    object(text, limit).map(digest_of)
}

/// Equal for two that say the same but for `activation`: numbers by
/// value (`5004` and `5004.0`), strings without regard to ASCII case (an
/// ID or an IPv6 address written in capitals), as [`same`] compares.
fn digest_of(m: Map<String, Value>) -> [u8; 20] {
    use sha1::{Digest, Sha1};
    fn add(h: &mut Sha1, v: &Value) {
        match v {
            Value::Null => h.update(b"n"),
            Value::Bool(b) => h.update([b'b', u8::from(*b)]),
            Value::Number(n) => {
                // By value, and minus nought is nought.
                let n = n.as_f64().unwrap_or(f64::NAN);
                h.update(b"d");
                h.update((if n == 0.0 { 0.0 } else { n }).to_bits().to_be_bytes());
            }
            Value::String(t) => add_text(h, &t.to_ascii_lowercase()),
            Value::Array(a) => {
                h.update(b"[");
                h.update(a.len().to_string());
                h.update(b":");
                a.iter().for_each(|v| add(h, v));
            }
            Value::Object(m) => {
                h.update(b"{");
                h.update(m.len().to_string());
                h.update(b":");
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort_unstable();
                for k in keys {
                    add_text(h, k);
                    add(h, &m[k.as_str()]);
                }
            }
        }
    }
    fn add_text(h: &mut Sha1, t: &str) {
        h.update(b"s");
        h.update(t.len().to_string());
        h.update(b":");
        h.update(t);
    }
    let mut m = m;
    m.remove("activation");
    let mut h = Sha1::new();
    add(&mut h, &Value::Object(m));
    h.finalize().into()
}

/// One Receiver's or Sender's part of an [`Operation`].
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// The Receiver or Sender.
    pub id: Uuid,
    /// JSON text: a tree of values takes many times as much.
    patch: Box<str>,
    held: Option<Held>,
    shown: Option<Shown>,
    target: Option<Box<Target>>,
    /// Made by an undo: it puts back what a device had, and names no
    /// Sender that a person picked.
    restore: bool,
    /// It puts that back though the Sender it had is gone.
    though_gone: bool,
    /// Its stream has no Sender: a person gave the file itself.
    pasted: bool,
    /// It cancels a scheduled activation, and nothing else.
    cancels: Option<Cancels>,
}

/// The activation a cancel is for.
#[derive(Clone, Debug, PartialEq)]
struct Cancels {
    time: TaiTime,
    /// The patch it would activate.
    asked: Box<str>,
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
            patch: Value::Object(patch).to_string().into(),
            held: None,
            shown: None,
            target: None,
            restore: false,
            though_gone: false,
            pasted: false,
            cancels: None,
        }
    }

    /// A Receiver connected to the Sender a person saw, with that
    /// Sender's transport file as it was fetched for them.
    pub fn connect(receiver: Uuid, sender: Shown, sdp: &str) -> Item {
        Item::receiver(receiver, &connect_patch(sender.sender, sdp)).shown(sender)
    }

    /// A Receiver connected to a stream that no Sender is named for: the
    /// person gave the transport file itself, and nothing here can say
    /// whose it is, or read it again. Every other change that carries a
    /// file must name its Sender
    /// ([`OperationFault::StreamWithoutSender`]).
    pub fn connect_pasted_sdp(receiver: Uuid, sdp: &str) -> Item {
        let patch = ReceiverPatch {
            sender_id: Some(None),
            master_enable: Some(true),
            transport_file: Some(TransportFile::sdp(sdp)),
            ..ReceiverPatch::default()
        };
        Item {
            pasted: true,
            ..Item::receiver(receiver, &patch)
        }
    }

    /// Only the activation of `slot` that is scheduled for `time` is
    /// cancelled. The device's `/staged` is read first, and one
    /// scheduled for another time is another controller's and is left
    /// alone ([`Outcome::ChangedMeanwhile`]).
    fn cancel(id: Uuid, asked: Box<str>, time: TaiTime) -> Item {
        Item {
            cancels: Some(Cancels { time, asked }),
            ..Item::raw(id, Map::new())
        }
    }

    /// An item of an [`Undo`] that puts back a connection to a Sender
    /// that is gone, since the person said so
    /// ([`Outcome::OldSenderGone`]).
    pub fn though_gone(mut self) -> Item {
        self.though_gone = true;
        self
    }

    /// With the Sender as the person saw it when they decided to connect
    /// it. A Receiver's change that names a Sender must have this
    /// ([`OperationFault::SenderNotShown`]): the operation sends it only
    /// while the Sender is still so, and its transport file still names
    /// the stream of the file in the patch.
    pub fn shown(mut self, sender: Shown) -> Item {
        self.shown = Some(sender);
        self
    }

    /// With the Receiver or Sender that is changed as the person saw it.
    /// Every change must have this but those of an [`Undo`]
    /// ([`OperationFault::TargetNotShown`]): it is sent only while that is
    /// still so.
    pub fn on(mut self, target: Target) -> Item {
        self.target = Some(Box::new(target));
        self
    }

    /// What [`on`](Self::on) was given.
    pub fn target(&self) -> Option<&Target> {
        self.target.as_deref()
    }

    /// With the `/active` that a person was looking at when they decided
    /// on this change (its JSON text): if the device's `/active` differs
    /// from it when the operation starts, in anything but `activation`,
    /// the change is not sent ([`Outcome::ChangedMeanwhile`]). A text
    /// larger than [`Config::resource_bytes`] or that is not JSON counts
    /// as differing.
    pub fn held(mut self, active: &str) -> Item {
        self.held = Some(Held::Text(active.into()));
        self
    }

    /// The patch, without `activation`.
    pub fn patch(&self) -> Map<String, Value> {
        object(&self.patch, usize::MAX).unwrap_or_default()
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
    /// The read of the Sender's transport file, on the Sender's device,
    /// before anything was sent: nothing was sent.
    Sender,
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
    /// An undo that takes a Receiver or Sender off again: the device's
    /// `/active` shows it off, with the other end it had before. What it
    /// goes on showing of the change that was undone (a file, a group)
    /// plays no part while it is off.
    Off {
        /// What stayed set: as it is shown, against what was there before.
        rest: Vec<Difference>,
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
    /// The device that answers at this address is not the one the
    /// registry names. Nothing was sent.
    AnotherDevice {
        /// The Node that should be there, if a registry said.
        node: Option<Uuid>,
        /// The Node that is; `None`: it has no Node API, and does not list
        /// this Receiver or Sender.
        is: Option<Uuid>,
    },
    /// Nobody at this address says who it is: neither a Node API nor the
    /// list of the Connection API can be read. Nothing was sent.
    NotIdentified,
    /// The Sender is no longer what the person saw when they decided
    /// ([`Item::shown`]): another label, another device, or gone.
    /// Nothing was sent.
    SenderChanged {
        /// What they saw.
        was: Box<Shown>,
        /// What it is now; `None`: gone.
        is: Option<Box<Shown>>,
    },
    /// What was to be changed is no longer what the person saw: nothing
    /// was sent.
    TargetChanged {
        /// As it was when they decided.
        was: Box<Target>,
        /// As it is now; `None`: gone.
        is: Option<Box<Target>>,
    },
    /// The Sender's transport file, read again when the change was to
    /// be sent, names another stream than the one the person decided on
    /// (other groups, ports, sources or formats), or is gone. Nothing
    /// was sent.
    StreamChanged {
        /// The stream of the file held: `239.1.1.1:5004 from 192.0.2.1`.
        was: String,
        /// The stream now; `None`: the Sender has no file any more.
        is: Option<String>,
    },
    /// A scheduled change whose time had come before its request could
    /// go out. Nothing was sent.
    TooLate,
    /// A scheduled change that the device accepted and does not show
    /// after its time, while its `/staged` still holds the activation
    /// (or cannot be read): its clock may be behind, and it may still
    /// switch.
    NotConfirmed {
        /// What differs.
        differences: Vec<Difference>,
    },
    /// The device's `/staged` holds no activation any more
    /// ([`When::Cancel`]): nothing will switch.
    Cancelled,
    /// The change to be cancelled is the one that is active: it switched
    /// first.
    AlreadySwitched,
    /// Nothing waited on the device when it was to be cancelled, and it
    /// does not show the change either: it may have switched, and
    /// somebody changed it since. Nothing was sent.
    NothingWaits,
    /// The person stopped it before it went out
    /// ([`Operation::stop_unsent`]). Nothing was sent.
    Stopped,
    /// An undo would connect a Sender that is held no more
    /// ([`Item::though_gone`]). Nothing was sent.
    OldSenderGone,
}

impl Outcome {
    /// Whether nothing more will come of it.
    pub fn is_final(&self) -> bool {
        !matches!(self, Outcome::Waiting | Outcome::Accepted)
    }

    /// Whether the device shows what was asked: [`Outcome::Staged`],
    /// [`Outcome::Active`] or [`Outcome::Cancelled`], and nothing else.
    pub fn is_shown(&self) -> bool {
        matches!(
            self,
            Outcome::Staged | Outcome::Active { .. } | Outcome::Off { .. } | Outcome::Cancelled
        )
    }

    /// How it was refused, for [`Outcome::Refused`].
    pub fn refusal(&self) -> Option<Refusal> {
        match self {
            Outcome::Refused { status, .. } => Some(Refusal::of(*status)),
            _ => None,
        }
    }
}

/// What differs between two ways to one address, in words.
struct OtherWay(At, At);

impl fmt::Display for OtherWay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let card = |at: At| match at.via {
            Via::Routes => None,
            Via::RoutesBy(card) | Via::Heard(card) | Via::Named(card) => Some(card),
        };
        match (card(self.0), card(self.1)) {
            (None, Some(is)) => write!(f, "through the network card {}", is.own),
            (Some(was), Some(is)) if was.index != is.index => {
                write!(f, "through another network card, {}", is.own)
            }
            (Some(was), Some(is)) if was.own != is.own => {
                write!(
                    f,
                    "through a network card that now has the address {}",
                    is.own
                )
            }
            _ => f.write_str("in another way"),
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
            Outcome::Off { rest } => {
                f.write_str("off")?;
                for (n, d) in rest.iter().enumerate() {
                    let sep = if n == 0 { "; still set: " } else { ", " };
                    write!(f, "{sep}{} {}", d.what, d.shown)?;
                }
                Ok(())
            }
            Outcome::Stopped => f.write_str("not sent: stopped"),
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
            Outcome::NoAnswer {
                stage: stage @ (Stage::Before | Stage::Sender),
                failure: Failure::Busy(_),
            } => f.write_str(match stage {
                Stage::Sender => "the sender's device was busy (503); nothing was sent",
                _ => "the device was busy (503); nothing was sent",
            }),
            Outcome::NoAnswer { stage, failure } => {
                f.write_str(match stage {
                    Stage::Before => "no answer; nothing was sent",
                    Stage::Request => "no answer to the request; the device does not show it",
                    Stage::After => "accepted, then no answer; not known whether it is done",
                    Stage::Sender => "the sender's device did not answer; nothing was sent",
                })?;
                write!(f, " ({failure})")
            }
            Outcome::ChangedMeanwhile => f.write_str("changed since it was held; left as it is"),
            Outcome::AnotherDevice { is: Some(is), .. } => {
                write!(
                    f,
                    "another device answers at this address ({is}); nothing was sent"
                )
            }
            Outcome::AnotherDevice { is: None, .. } => {
                f.write_str("the device at this address does not have it; nothing was sent")
            }
            Outcome::NotIdentified => {
                f.write_str("the device at this address does not say who it is; nothing was sent")
            }
            Outcome::SenderChanged { was, is } => {
                write!(f, "Changed meanwhile: was {was}, is now ")?;
                match is {
                    None => f.write_str("gone"),
                    Some(is) => {
                        write!(f, "{is}")?;
                        if let Some(doubt) = is.doubt {
                            write!(f, ", and {doubt}")?;
                        } else if is.to_string() == was.to_string() {
                            if is.sender != was.sender {
                                write!(f, " (another sender, {})", is.sender)?;
                            } else if is.device != was.device {
                                write!(f, " (another device, {})", is.device)?;
                            } else {
                                match (&was.manifest, &is.manifest) {
                                    (Some(was), Some(is)) if was.addr() == is.addr() => {
                                        let file = is.target();
                                        write!(f, " (with another transport file, {file})")?;
                                    }
                                    (Some(was), Some(is)) if was.addr().addr == is.addr().addr => {
                                        write!(f, " ({})", OtherWay(was.addr(), is.addr()))?;
                                    }
                                    (_, Some(m)) => {
                                        write!(f, " (at another address, {})", m.addr())?;
                                    }
                                    (_, None) => f.write_str(" (with no transport file)")?,
                                }
                            }
                        }
                        Ok(())
                    }
                }
            }
            Outcome::TargetChanged { was, is } => {
                write!(f, "Changed meanwhile: was {was}, is now ")?;
                let Some(is) = is else {
                    return f.write_str("gone");
                };
                write!(f, "{is}")?;
                let node = |t: &Target| t.control.who.as_ref().map(|w| w.node);
                if let Some(doubt) = is.doubt {
                    write!(f, ", and {doubt}")
                } else if is.to_string() != was.to_string() {
                    Ok(())
                } else if is.device != was.device {
                    write!(f, " (another device, {})", is.device)
                } else if let (Some(node), true) = (node(is), node(is) != node(was)) {
                    write!(f, " (on another node, {node})")
                } else if is.control.addr.addr == was.control.addr.addr {
                    write!(
                        f,
                        " (controlled {})",
                        OtherWay(was.control.addr, is.control.addr)
                    )
                } else {
                    write!(f, " (controlled at another address, {})", is.control.addr)
                }
            }
            Outcome::StreamChanged { was, is } => {
                write!(f, "Changed meanwhile: the stream was {was}, is now ")?;
                f.write_str(is.as_deref().unwrap_or("gone"))
            }
            Outcome::TooLate => f.write_str("not sent: its time had passed"),
            Outcome::NotConfirmed { .. } => f.write_str("not confirmed; it may still switch"),
            Outcome::Cancelled => f.write_str("cancelled; nothing will switch"),
            Outcome::AlreadySwitched => f.write_str("too late to cancel: it has switched"),
            Outcome::NothingWaits => {
                f.write_str("nothing waits there; not known whether it switched")
            }
            Outcome::OldSenderGone => {
                f.write_str("the sender it had before is gone; left as it is")
            }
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
    /// This item's [`Item::shown`] names another Sender than its patch
    /// connects.
    ShownOtherSender(Uuid),
    /// This Receiver's change names a Sender, and does not say what
    /// Sender the person saw ([`Item::shown`]).
    SenderNotShown(Uuid),
    /// This change does not say what the person saw of the Receiver or
    /// Sender that it changes ([`Item::on`]).
    TargetNotShown(Uuid),
    /// What this item says of that is of another one, or of another
    /// [`Control`] than the operation's.
    OtherTarget(Uuid),
    /// Nothing may be taken by this item's Receiver or Sender now
    /// ([`Target::doubt`]).
    TargetInDoubt(Uuid, Doubt),
    /// Nothing may be taken from this item's Sender now
    /// ([`Shown::doubt`]).
    SenderInDoubt(Uuid, Doubt),
    /// This item's patch carries a transport file, and the Sender shown
    /// has none to read again.
    NoTransportFile(Uuid),
    /// This Receiver's change carries a transport file and names no
    /// Sender: [`Item::connect`], or [`Item::connect_pasted_sdp`].
    StreamWithoutSender(Uuid),
    /// [`When::Cancel`] is for the items of [`Undo::pending`] and for no
    /// others, and they are for nothing else: with another [`When`] such an item would activate whatever
    /// is staged.
    NotACancel(Uuid),
}

impl fmt::Display for OperationFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OperationFault::TooMany => f.write_str("too many changes for one device"),
            OperationFault::Duplicate(id) => write!(f, "{id} is in it twice"),
            OperationFault::ShownOtherSender(id) => {
                write!(f, "{id}: it connects another sender than the one shown")
            }
            OperationFault::SenderNotShown(id) => {
                write!(f, "{id}: it does not say which sender was seen")
            }
            OperationFault::TargetNotShown(id) => {
                write!(f, "{id}: it does not say what was seen of it")
            }
            OperationFault::OtherTarget(id) => {
                write!(f, "{id}: what was seen is another one, or elsewhere")
            }
            OperationFault::TargetInDoubt(id, doubt) => write!(f, "{id}: {doubt}"),
            OperationFault::SenderInDoubt(id, doubt) => write!(f, "{id}: its sender: {doubt}"),
            OperationFault::NoTransportFile(id) => {
                write!(f, "{id}: its sender has no transport file to read")
            }
            OperationFault::StreamWithoutSender(id) => {
                write!(f, "{id}: it names a stream and no sender")
            }
            OperationFault::NotACancel(id) => {
                write!(
                    f,
                    "{id}: a cancel is for what an undo gives, and for that alone"
                )
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    /// `/active` is to be read (`None`), or is being read.
    Before(Option<CallId>),
    /// Read; to be sent.
    Ready,
    /// The request is out, alone or with others.
    Sent {
        call: CallId,
        bulk: bool,
    },
    /// The request is over; the device's own word is to be read.
    After {
        call: Option<CallId>,
        not_before: Duration,
        tries_left: u16,
        /// The failure of the request, when it got no answer.
        unanswered: Option<Failure>,
    },
    /// A scheduled change is not shown after its time: `/staged` is
    /// read, to see whether the activation still waits there.
    Pending {
        call: Option<CallId>,
        differences: Vec<Difference>,
        /// The failure of the request, when it got no answer.
        unanswered: Option<Failure>,
    },
    /// Nothing waits on the device any more: `/active` is read, to see
    /// whether that is because it was cancelled or because it switched.
    Switched {
        call: Option<CallId>,
        /// Whether we saw it wait and sent the cancel.
        sent: bool,
    },
    Done,
}

impl Phase {
    /// The call to the device that is out for it.
    fn call(&self) -> Option<CallId> {
        match self {
            Phase::Before(call)
            | Phase::After { call, .. }
            | Phase::Pending { call, .. }
            | Phase::Switched { call, .. } => *call,
            Phase::Sent { call, .. } => Some(*call),
            Phase::Ready | Phase::Done => None,
        }
    }
}

/// Whether an item's change can be put back, by what its device last
/// showed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Back {
    /// It is as it was before.
    Nothing,
    /// It shows something that this operation did not set.
    NotOurs,
    /// It shows what this operation set, whole or in part.
    Ours,
}

/// The second reading of the Sender's transport file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Manifest {
    /// None is needed: the item names no Sender with a file.
    None,
    Needed,
    Out(CallId),
    /// Read, and it names the stream held.
    Same,
}

#[derive(Clone, Debug)]
struct Slot {
    item: Item,
    phase: Phase,
    outcome: Outcome,
    before: Option<Box<str>>,
    /// What the device last showed; its digest once it is over.
    after: Option<Box<str>>,
    last: Option<[u8; 20]>,
    /// Once it is over: whether its change can be put back.
    back: Option<Back>,
    /// Why it is not to be sent, found while a read of its own was
    /// under way: its outcome once that read is in. Or found while the
    /// request for several was out: its outcome if the device takes none.
    changed: Option<Outcome>,
    manifest: Manifest,
    /// Its Sender's file, in the operation's list.
    file: Option<usize>,
    /// When `/active`, and the Sender's transport file, were last read,
    /// and how often they had to be read again.
    active_read: Check,
    manifest_read: Check,
    again: u8,
    /// It got no answer to its read of `/active`, and is asked for once
    /// more from then on.
    again_from: Option<Duration>,
    /// How often a read of it was answered `503`, busy.
    busy: u8,
    /// Whether a lost answer to a read of it was asked for once more.
    lost: bool,
}

/// One read before a request: when it was asked, and how long the answer
/// took. What it says may be as old as the question.
#[derive(Clone, Copy, Debug, Default)]
struct Check {
    asked: Duration,
    took: Duration,
}

impl Check {
    fn ask(&mut self, now: Duration) {
        self.asked = now;
    }

    fn answered(&mut self, now: Duration) {
        self.took = now.saturating_sub(self.asked);
    }

    fn came(&self) -> Duration {
        self.asked + self.took
    }

    /// Until when it is good: [`Config::fresh_for`] from when it was
    /// asked. A device that takes longer than that to answer gives none
    /// so young: for it as long as `took`, and [`Config::gather`].
    fn good_until(&self, took: Duration, config: &Config) -> Duration {
        self.asked + config.fresh_for.max(took + config.gather)
    }
}

/// By what a device was known to be the one the registry names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentifiedBy {
    /// Its own Node API: it is that Node.
    Node,
    /// It has no Node API at that address, or no registry says which Node
    /// it should be: only its Connection API's list, which has the very
    /// Receiver or Sender. Whoever shows the result says so.
    ListAlone,
}

/// How far the question is who answers at the device's address: asked
/// beside the first reads, and nothing is sent before the answer. Then it
/// is asked again before the answer is old ([`Operation::who_until`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Identity {
    NotAsked,
    /// `/self` of the Node API is being read.
    Node(CallId),
    /// It gave no answer: the Connection API's list is to be read.
    List(Option<CallId>),
    Known(IdentifiedBy),
    /// It is not the one, or does not say.
    Refused,
}

/// The most bytes read of the Connection API's list of its Receivers or
/// Senders (some 1,600 of them), and how many are looked at.
const LIST_BYTES: usize = 64 * 1024;
const MAX_LISTED: usize = 2_048;

/// How long after a refused connection a device is asked once more.
const ASK_AGAIN: Duration = Duration::from_millis(500);

/// The least time between two reads of one Sender's transport file,
/// whatever asks for it.
pub const FILE_EVERY: Duration = Duration::from_millis(500);

/// The reads of one Sender's file: when the last was asked for, and its
/// call while it is out.
#[derive(Clone, Copy, Debug, Default)]
struct FileRead {
    asked: Option<Duration>,
    out: Option<CallId>,
}

/// How often the reads before a request are made again because they had
/// grown old. With many Receivers on a slow device an item may lose its
/// turn some times over, though every read is answered: enough for that,
/// and an end for what can never be young enough.
const MAX_AGAIN: u8 = 20;

/// How long a read waits when a device said `503` and no more: what
/// Anyway's own devices ask for.
const BUSY_WAIT: Duration = Duration::from_secs(1);
/// What a device's `Retry-After` is held to (at least, at most).
const BUSY_LEAST: Duration = Duration::from_millis(250);
const BUSY_MOST: Duration = Duration::from_secs(10);
/// How often one item's read is answered busy, and tried again, before it
/// is over: a device that is busy for good is said to be.
const MAX_BUSY: u8 = 20;

impl Slot {
    /// Whether a read of this item is under way.
    fn reading(&self) -> bool {
        matches!(self.phase, Phase::Before(Some(_))) || matches!(self.manifest, Manifest::Out(_))
    }

    /// Whether it is still before its request.
    fn unsent(&self) -> bool {
        matches!(self.phase, Phase::Before(_) | Phase::Ready)
    }

    /// Whether a request may still go out for it: it has none out, or only
    /// the one for several, which a device without bulk refuses. Then each
    /// would go out alone.
    fn may_be_sent(&self) -> bool {
        self.unsent() || matches!(self.phase, Phase::Sent { bulk: true, .. })
    }

    /// Whether every read before its request is in: since when.
    fn ready_since(&self) -> Option<Duration> {
        let in_ =
            self.phase == Phase::Ready && matches!(self.manifest, Manifest::None | Manifest::Same);
        in_.then(|| match self.manifest {
            Manifest::Same => self.active_read.came().max(self.manifest_read.came()),
            _ => self.active_read.came(),
        })
    }

    /// Where the Sender's transport file is.
    fn link(&self) -> Option<&Admitted> {
        self.item.shown.as_ref()?.manifest.as_ref()
    }

    /// Until when its reads are good: of `/active`, and of the Sender's
    /// file if that is read.
    /// `device`: how long the device's last answer took, for an item whose
    /// own `/active` was not read yet.
    fn good_until(&self, device: Duration, config: &Config) -> (Duration, Option<Duration>) {
        let (active, file) = (&self.active_read, &self.manifest_read);
        // `/active` is the last to be read again, so that nothing makes
        // it older than its own answer; the file then waits for it.
        let read = self.manifest == Manifest::Same;
        (
            active.good_until(active.took, config),
            read.then(|| file.good_until(file.took + active.took.max(device), config)),
        )
    }

    /// Whether a read before its request is still to come.
    fn is_reading(&self) -> bool {
        self.unsent() && self.ready_since().is_none()
    }

    /// Whether what a device last showed (`shown`) can be put back.
    fn back(&self, shown: &str) -> Back {
        self.before.as_deref().map_or(Back::NotOurs, |before| {
            back(before, &self.item.patch(), shown)
        })
    }

    /// Of an undo that takes it off: whether the device shows it off, with
    /// the other end that is asked for.
    fn is_off_again(&self) -> bool {
        let asked = self.item.patch();
        let shown = self.after.as_deref().and_then(|t| object(t, usize::MAX));
        let Some(shown) = shown.filter(|_| self.item.restore) else {
            return false;
        };
        asked.get("master_enable") == Some(&Value::Bool(false))
            && ["master_enable", "sender_id", "receiver_id"]
                .iter()
                .all(|k| match (asked.get(*k), shown.get(*k)) {
                    (Some(a), Some(b)) => same(a, b),
                    (None, _) => true,
                    (Some(_), None) => false,
                })
    }

    /// It is over: what is kept is its outcome, and what an undo needs.
    fn shrink(&mut self) {
        let unknown = matches!(
            self.outcome,
            Outcome::NoAnswer {
                stage: Stage::Request | Stage::After,
                ..
            }
        );
        let sent = unknown
            || matches!(
                self.outcome,
                Outcome::Active { .. } | Outcome::Off { .. } | Outcome::AcceptedNotShown { .. }
            );
        self.back = match self.after.take() {
            Some(after) if sent => {
                self.last = digest(&after, usize::MAX);
                Some(self.back(&after))
            }
            _ => None,
        };
        // Never read afterwards: `undo_as_read` needs all of it. And one
        // that may still wait: a cancel needs what was asked.
        let waits = matches!(self.outcome, Outcome::NotConfirmed { .. });
        if !(unknown || waits) {
            self.item.patch = "{}".into();
        }
        let unread = unknown && self.back.is_none();
        if !unread && self.back != Some(Back::Ours) {
            self.before = None;
        }
        self.item.held = None;
        self.item.shown = None;
        self.item.target = None;
    }

    /// What puts back what was there before, held to `held`.
    fn put_back(&self, held: Held) -> Option<Item> {
        Item::put_back(self.item.id, self.before.as_deref()?, held)
    }
}

impl Item {
    /// What puts back what was active `before`, held to `held`.
    fn put_back(id: Uuid, before: &str, held: Held) -> Option<Item> {
        let mut before = object(before, usize::MAX)?;
        before.remove("activation");
        Some(Item {
            id,
            patch: Value::Object(before).to_string().into(),
            held: Some(held),
            shown: None,
            target: None,
            restore: true,
            though_gone: false,
            pasted: false,
            cancels: None,
        })
    }
}

/// What puts back the changes of an [`Operation`]: [`Operation::undo`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Undo {
    /// The changes that put back what was active before, each held to
    /// what the device last showed this operation: if somebody else has
    /// changed the Receiver since, it is left alone
    /// ([`Outcome::ChangedMeanwhile`]). To be run with [`When::Now`].
    pub items: Vec<Item>,
    /// Items that may have been changed, and whose `/active` this
    /// operation never read afterwards. Nothing is put back blind: read
    /// each ([`read`]), show it to the person, and make its item with
    /// [`Operation::undo_as_read`].
    pub unread: Vec<Uuid>,
    /// Items whose scheduled activation the device accepted and has not
    /// shown: it may still be pending. To be run with [`When::Cancel`].
    pub pending: Vec<Item>,
    /// Items that last showed neither what was there before nor what
    /// was asked (another controller's change, most likely): left as
    /// they are, and named so that a person can look.
    pub left: Vec<Uuid>,
}

impl Undo {
    /// Whether there is nothing to put back, read or cancel.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
            && self.unread.is_empty()
            && self.pending.is_empty()
            && self.left.is_empty()
    }
}

/// What an undo needs of one change, to be kept outside of the program (a
/// file) before the change goes out: another run of the program can then
/// put it back, or cancel it.
///
/// It holds no more than what was active before and what was asked, and
/// where. Read again it proves nothing by itself: the device is asked what
/// it shows now, and only what still is this change is touched
/// ([`Saved::now`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    /// Whether it is a Sender; else a Receiver.
    pub is_sender: bool,
    /// Its ID.
    pub id: Uuid,
    /// The device's Connection API: its address, version and path.
    addr: At,
    version: String,
    base: String,
    /// The Node that a registry says is there, and its `/self`.
    node: Option<Uuid>,
    node_api: Option<(At, String)>,
    /// Its `/active` before (JSON text), and the patch.
    before: Box<str>,
    asked: Box<str>,
    /// When it is to switch, for a scheduled change.
    pub time: Option<TaiTime>,
}

/// What is to be done about a [`Saved`] change now.
#[derive(Clone, Debug, PartialEq)]
pub enum SavedNow {
    /// It is active: this puts back what was there before (with
    /// [`When::Now`]).
    PutBack(Item),
    /// It waits for its time: this cancels it (with [`When::Cancel`]).
    Cancel(Item),
    /// What was there before is active, and nothing of it waits.
    Nothing,
    /// Something else is active, or waits: somebody has changed it since.
    /// It is left alone.
    NotOurs,
}

impl Saved {
    /// Of a change that is about to be made. `None` when it is not held to
    /// the `/active` that the person saw ([`Item::held`]): then nobody
    /// knows yet what to put back.
    pub fn of(control: &Control, side: Side, item: &Item, when: When) -> Option<Saved> {
        let Some(Held::Text(before)) = &item.held else {
            return None;
        };
        let who = control.who.as_ref();
        Some(Saved {
            is_sender: side == Side::Sender,
            id: item.id,
            addr: control.addr,
            version: control.version.to_string(),
            base: control.base.clone(),
            node: who.map(|w| w.node),
            node_api: who
                .and_then(|w| w.api.as_ref())
                .map(|api| (api.addr(), api.target().to_owned())),
            before: before.clone(),
            asked: item.patch.clone(),
            time: match when {
                When::At { tai, .. } => Some(tai),
                _ => None,
            },
        })
    }

    /// A Sender or a Receiver.
    pub fn side(&self) -> Side {
        if self.is_sender {
            Side::Sender
        } else {
            Side::Receiver
        }
    }

    /// The device's Connection API, if `peers` admits it now.
    pub fn control(&self, peers: &dyn PeerFilter) -> Result<Control, LinkFault> {
        let link = |addr: At, target: &str| {
            let good = target.starts_with('/')
                && target.len() <= link::MAX_TARGET_BYTES
                && target.bytes().all(|b| b.is_ascii_graphic() && b != b'#');
            let link = link::Link {
                addr,
                target: target.to_owned(),
            };
            good.then_some(link)
                .ok_or(LinkFault::BadPath)
                .and_then(|l| link::admit(l, peers))
        };
        let version = ApiVersion::ALL
            .iter()
            .find(|v| v.to_string() == self.version)
            .ok_or(LinkFault::BadPath)?;
        let mut control = Control::new(link(self.addr, &self.base)?, *version)?;
        if let Some(node) = self.node {
            let api = self.node_api.as_ref();
            // (Asked at the same address only, as `Control::of_node`.)
            let api = api.filter(|(addr, _)| link::same_host(addr.ip(), self.addr.ip()));
            let api = api.and_then(|(addr, target)| link(*addr, target).ok());
            control.who = Some(Who { node, api });
        }
        Ok(control)
    }

    /// What is to be done, by the device's `/active` and, for a scheduled
    /// change, its `/staged`, as just read.
    pub fn now(&self, active: &str, staged: Option<&str>, config: &Config) -> SavedNow {
        let limit = config.resource_bytes;
        if let (Some(time), Some(staged)) = (self.time, staged) {
            match waits(staged, limit) {
                Waits::For(at) if at == time => {
                    return SavedNow::Cancel(Item::cancel(self.id, self.asked.clone(), time));
                }
                Waits::Nothing => {}
                _ => return SavedNow::NotOurs,
            }
        }
        let asked = object(&self.asked, usize::MAX).unwrap_or_default();
        let held = digest(active, limit).map(Held::Digest);
        match (back(&self.before, &asked, active), held) {
            (Back::Nothing, _) => SavedNow::Nothing,
            (Back::Ours, Some(held)) => Item::put_back(self.id, &self.before, held)
                .map_or(SavedNow::NotOurs, SavedNow::PutBack),
            _ => SavedNow::NotOurs,
        }
    }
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
///
/// Beside the first reads the device is asked who it is, and again while
/// anything is unsent, before that answer is old.
///
/// For each item: the device's `/active` is read (and compared with
/// what the person held); the Sender's transport file is read again and
/// compared with the one in the patch; the request goes out, as soon as
/// these two are in and not older than [`Config::fresh_for`]; and the
/// device's own `/active` is read until it shows what was asked, or for
/// [`Config::shown_within`].
#[derive(Clone, Debug)]
pub struct Operation {
    control: Control,
    side: Side,
    when: When,
    config: Config,
    slots: Vec<Slot>,
    next_call: u64,
    /// Calls out to the device, and to Senders' devices.
    in_flight: usize,
    /// Requests to change that are out.
    requests: usize,
    /// The question who it is, while it is out.
    identity_calls: usize,
    sender_calls: usize,
    /// The addresses that a [`Take`](super::take::Take) holds to its bound
    /// of calls at once: nothing is asked of them until it says otherwise.
    held_off: BTreeSet<IpAddr>,
    /// The same for requests to change, which may take one place more.
    held_off_requests: BTreeSet<IpAddr>,
    no_bulk: bool,
    /// Whether it has asked for anything yet.
    started: bool,
    /// Whether the device itself answered: `None` until a call to it has
    /// ended, and `Some(true)` from its first answer on.
    device_answers: Option<bool>,
    /// Who answers at the device's address.
    identity: Identity,
    /// By what that was known, last; it stands when a later answer is
    /// another's.
    known_by: Option<IdentifiedBy>,
    /// When the answer that stands was asked for, or the first one.
    who_read: Check,
    /// How often who answers was asked and the device was busy, and not
    /// before when it is asked again.
    who_busy: u8,
    who_again: Duration,
    /// The same question once more, while the answer still stands; and
    /// that it got none.
    renewal: Option<(CallId, Duration)>,
    renewal_lost: bool,
    /// The Senders' files, one for each place there is one
    /// ([`Slot::file`]).
    files: Vec<FileRead>,
    /// How long the device's last read before a request took.
    device_took: Duration,
    /// One of its reads got no answer twice.
    silent_twice: bool,
    /// Since when nothing has been heard of its calls.
    quiet_since: Duration,
    list_age: Option<Duration>,
}

/// From this age on, how old the list was that a person decided on is
/// said with the result ([`Operation::list_age_to_show`]): a polled
/// mirror may be minutes behind and still live.
pub const SHOW_AGE_AFTER: Duration = Duration::from_secs(10);

/// The transport file in a patch, if it carries one.
fn sdp_of(patch: &Map<String, Value>) -> Option<&str> {
    patch.get("transport_file")?.get("data")?.as_str()
}

impl Operation {
    /// A set of changes, each to take effect by `when`. Call numbers
    /// start at `first_call` (for a caller that runs several
    /// operations). `is` gives what is held now, as for
    /// [`compare`](Self::compare): an item whose Sender, or whose own
    /// Receiver, is no longer what the person saw is over before anything
    /// is called.
    pub fn new(
        control: Control,
        side: Side,
        items: Vec<Item>,
        when: When,
        first_call: CallId,
        config: Config,
        is: &dyn Now,
    ) -> Result<Operation, OperationFault> {
        if items.len() > config.max_items {
            return Err(OperationFault::TooMany);
        }
        let mut seen = BTreeSet::new();
        let mut slots = Vec::with_capacity(items.len());
        let mut links: BTreeMap<Admitted, usize> = BTreeMap::new();
        for mut item in items {
            if !seen.insert(item.id) {
                return Err(OperationFault::Duplicate(item.id));
            }
            match &item.target {
                Some(t) => {
                    if (t.side, t.id) != (side, item.id) || !t.control.is_same(&control) {
                        return Err(OperationFault::OtherTarget(item.id));
                    }
                    let now = is.target(side, item.id).and_then(|now| now.doubt);
                    if let Some(doubt) = t.doubt.or(now) {
                        return Err(OperationFault::TargetInDoubt(item.id, doubt));
                    }
                }
                None if item.restore || item.cancels.is_some() => {}
                None => return Err(OperationFault::TargetNotShown(item.id)),
            }
            let patch = item.patch();
            let sdp = sdp_of(&patch).map(str::len);
            let named = patch
                .get("sender_id")
                .and_then(Value::as_str)
                .map(|s| s.parse::<Uuid>().ok());
            let mut manifest = Manifest::None;
            match &item.shown {
                Some(shown) => {
                    if named != Some(Some(shown.sender)) {
                        return Err(OperationFault::ShownOtherSender(item.id));
                    }
                    // As it was shown, and as it is held now.
                    let now = is.sender(shown.sender).and_then(|now| now.doubt);
                    if let Some(doubt) = shown.doubt.or(now) {
                        return Err(OperationFault::SenderInDoubt(item.id, doubt));
                    }
                    if sdp.is_some() {
                        if shown.manifest.is_none() {
                            return Err(OperationFault::NoTransportFile(item.id));
                        }
                        manifest = Manifest::Needed;
                    }
                }
                None if side == Side::Receiver && !item.restore => {
                    if named.is_some() {
                        return Err(OperationFault::SenderNotShown(item.id));
                    }
                    if sdp.is_some() && !item.pasted {
                        return Err(OperationFault::StreamWithoutSender(item.id));
                    }
                }
                None => {}
            }
            if item.cancels.is_some() != (when == When::Cancel) {
                return Err(OperationFault::NotACancel(item.id));
            }
            if let Some(Held::Text(t)) = &item.held {
                item.held =
                    Some(digest(t, config.resource_bytes).map_or(Held::Unreadable, Held::Digest));
            }
            // An undo that connects a Sender again: is it still there,
            // and does it still send that stream?
            let mut gone = false;
            if let (true, Side::Receiver, Some(Some(sender))) = (item.restore, side, named) {
                item.shown = is.sender(sender).filter(|s| s.sender == sender);
                gone = item.shown.is_none() && !item.though_gone;
                if sdp.is_some() && item.shown.as_ref().is_some_and(|s| s.manifest.is_some()) {
                    manifest = Manifest::Needed;
                }
            }
            let mut slot = Slot {
                item,
                phase: Phase::Before(None),
                outcome: Outcome::Waiting,
                before: None,
                after: None,
                last: None,
                back: None,
                changed: None,
                manifest,
                file: None,
                active_read: Check::default(),
                manifest_read: Check::default(),
                again: 0,
                again_from: None,
                busy: 0,
                lost: false,
            };
            if gone {
                Self::finish(&mut slot, Outcome::OldSenderGone);
            }
            if !gone && sdp.is_some_and(|len| len > config.sdp_bytes) {
                // It would not be read again whole, so it is not sent.
                Self::finish(
                    &mut slot,
                    Outcome::NoAnswer {
                        stage: Stage::Sender,
                        failure: Failure::TooLarge,
                    },
                );
            }
            slot.file = slot.link().cloned().map(|link| {
                let next = links.len();
                *links.entry(link).or_insert(next)
            });
            slots.push(slot);
        }
        let mut op = Operation {
            control,
            side,
            when,
            config,
            slots,
            next_call: first_call.0,
            in_flight: 0,
            requests: 0,
            identity_calls: 0,
            sender_calls: 0,
            held_off: BTreeSet::new(),
            held_off_requests: BTreeSet::new(),
            no_bulk: false,
            started: false,
            device_answers: None,
            silent_twice: false,
            identity: Identity::NotAsked,
            known_by: None,
            who_read: Check::default(),
            who_busy: 0,
            who_again: Duration::ZERO,
            renewal: None,
            renewal_lost: false,
            files: vec![FileRead::default(); links.len()],
            device_took: Duration::ZERO,
            quiet_since: Duration::ZERO,
            list_age: None,
        };
        op.compare(is);
        Ok(op)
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

    /// Compares the Sender of every item not yet sent, and the Receiver or
    /// Sender that it changes, with what is so now. An item for which
    /// either differs from what the person saw ([`Item::shown`],
    /// [`Item::on`]) ends as [`Outcome::SenderChanged`] or
    /// [`Outcome::TargetChanged`], and nothing more is sent for it.
    /// [`new`](Self::new) does it once; call it again whenever the list
    /// changes, or use [`poll_compared`](Self::poll_compared): it holds up
    /// to the moment the request goes out.
    pub fn compare(&mut self, is: &dyn Now) {
        // A registry that goes away while a change is under way says
        // nothing against it: it is what was confirmed when the person
        // decided.
        let known = |doubt: Option<Doubt>| doubt.filter(|d| *d != Doubt::NotConfirmed);
        for slot in &mut self.slots {
            // Out, or over: the device's own answer is what counts. (Of a
            // request for several it may be that it takes none.)
            if !slot.may_be_sent() {
                continue;
            }
            if let Some(was) = &slot.item.target {
                let mut now = is.target(self.side, slot.item.id);
                if let Some(now) = &mut now {
                    now.doubt = known(now.doubt);
                }
                if !now.as_ref().is_some_and(|now| now.is_still(was)) {
                    let outcome = Outcome::TargetChanged {
                        was: was.clone(),
                        is: now.map(Box::new),
                    };
                    Self::stop(slot, outcome);
                    continue;
                }
            }
            let Some(was) = &slot.item.shown else {
                continue;
            };
            let mut now = is.sender(was.sender);
            if let Some(now) = &mut now {
                now.doubt = known(now.doubt);
            }
            if now.as_ref() != Some(was) {
                let outcome = Outcome::SenderChanged {
                    was: Box::new(was.clone()),
                    is: now.map(Box::new),
                };
                Self::stop(slot, outcome);
            }
        }
    }

    /// [`poll`](Self::poll), with a comparison right before a request:
    /// what is sent is what was so at that moment.
    pub fn poll_compared(&mut self, now: Duration, is: &dyn Now) -> Option<Call> {
        if self.may_send() && self.sends_at(now).is_some_and(|at| at <= now) {
            self.compare(is);
        }
        self.poll(now)
    }

    /// Sends nothing more: what is not out ends as [`Outcome::Stopped`].
    /// What is out goes on: its answer is taken, and its result read. When
    /// that answer is that the device takes no request for several, none
    /// goes out for each.
    pub fn stop_unsent(&mut self) {
        for slot in self.slots.iter_mut().filter(|s| s.may_be_sent()) {
            if slot.unsent() {
                // A read of its own that is out is no longer waited for: its
                // answer finds no item to take it, so its place is given
                // back here, or it would be held for ever.
                if matches!(slot.phase, Phase::Before(Some(_))) {
                    self.in_flight -= 1;
                }
                Self::finish(slot, Outcome::Stopped);
            } else {
                Self::stop(slot, Outcome::Stopped);
            }
        }
    }

    /// Whether a request to change is out, and not answered.
    pub fn is_sending(&self) -> bool {
        self.requests > 0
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
    /// JSON text): once read, and until it is over; after that only for
    /// one that an undo would put back or read again.
    pub fn before(&self, id: Uuid) -> Option<&str> {
        self.slot(id).and_then(|s| s.before.as_deref())
    }

    fn slot(&self, id: Uuid) -> Option<&Slot> {
        self.slots.iter().find(|s| s.item.id == id)
    }

    /// Whether every item has a final outcome.
    pub fn is_done(&self) -> bool {
        self.slots.iter().all(|s| s.phase == Phase::Done)
    }

    /// Whether it is reading what is there, or sending: from its first
    /// call to the answer of its request, and in every read after that,
    /// but not while it waits for its time.
    pub(super) fn is_busy(&self) -> bool {
        self.in_flight + self.requests + self.identity_calls + self.sender_calls > 0
            || (self.started && self.slots.iter().any(Slot::unsent))
    }

    /// Whether it has nothing out and waits only for the time that a busy
    /// device asked for: it keeps no place among those being read.
    pub(super) fn resting(&self, now: Duration) -> bool {
        let out = self.in_flight + self.requests + self.identity_calls + self.sender_calls;
        let busy = self.who_again > now
            || self
                .slots
                .iter()
                .any(|s| s.busy > 0 && s.unsent() && s.changed.is_none());
        self.is_busy() && out == 0 && busy && self.wake_at(now).is_none_or(|at| at > now)
    }

    /// By what the device was known to be the right one; `None` while that
    /// is not known, and when it never was.
    pub fn identified_by(&self) -> Option<IdentifiedBy> {
        self.known_by
    }

    /// Until when it is known who answers there: as long as a read of
    /// `/active` is good. A device that takes long to say so is asked
    /// again at once, and the answer stands until the next can be in.
    fn who_until(&self) -> Duration {
        let Check { asked, took } = self.who_read;
        asked + self.config.fresh_for.max(took * 2 + self.config.gather)
    }

    /// From when the question who answers there is to be asked (again).
    fn who_from(&self) -> Option<Duration> {
        if self.held_off.contains(&self.control.addr.addr.ip()) {
            return None;
        }
        let mut unsent = self.slots.iter();
        if !unsent.any(|s| s.unsent() && s.changed.is_none()) {
            return None;
        }
        let from = match self.identity {
            Identity::NotAsked | Identity::List(None) => Some(Duration::ZERO),
            Identity::Known(_) if self.renewal.is_none() => {
                let early = self.who_read.took * 2;
                let from = self.who_until().saturating_sub(early);
                Some(from.max(self.who_read.came()))
            }
            _ => None,
        };
        from.map(|from| from.max(self.who_again))
    }

    fn ask_who(&mut self, now: Duration) -> Call {
        let id = self.call_id();
        let api = self.control.who.as_ref().and_then(|w| w.api.clone());
        let by_node = matches!(
            self.identity,
            Identity::NotAsked | Identity::Known(IdentifiedBy::Node)
        );
        let api = api.filter(|_| by_node);
        if let Identity::Known(_) = self.identity {
            self.renewal = Some((id, now));
        } else {
            self.who_read.ask(now);
            self.identity = match api {
                Some(_) => Identity::Node(id),
                None => Identity::List(Some(id)),
            };
        }
        let (addr, target, limit) = match api {
            Some(api) => (
                api.addr(),
                api.target().to_owned(),
                self.config.resource_bytes.max(16 * 1024),
            ),
            None => {
                let list = format!("{}single/{}/", self.control.base, self.side.plural());
                (self.control.addr, list, LIST_BYTES)
            }
        };
        self.identity_calls += 1;
        Call {
            id,
            addr,
            method: "GET",
            target,
            body: None,
            limit,
            timeout: self.config.call_timeout,
        }
    }

    /// A device that has never said a word, was asked for one thing twice,
    /// and has nothing asked of it still out is dead. It is not asked for
    /// each of its other Receivers too: each would take as long.
    fn give_up_if_dead(&mut self) {
        let out = self.in_flight + self.identity_calls > 0;
        if out || !self.silent_twice || self.device_answers == Some(true) {
            return;
        }
        for slot in &mut self.slots {
            if slot.phase == Phase::Before(None) && slot.changed.is_none() {
                let (stage, failure) = (Stage::Before, Failure::Timeout);
                Self::stop(slot, Outcome::NoAnswer { stage, failure });
            }
        }
    }

    /// Whether this call is the question who answers there.
    fn is_who(&self, id: CallId) -> bool {
        matches!(self.identity, Identity::Node(c) | Identity::List(Some(c)) if c == id)
            || self.renewal.is_some_and(|(c, _)| c == id)
    }

    /// What the device says it is. `true` when this was that answer.
    fn told_who(&mut self, now: Duration, id: CallId, reply: &Reply) -> bool {
        #[derive(Deserialize)]
        struct Own {
            id: Uuid,
        }
        if !self.is_who(id) {
            return false;
        }
        self.identity_calls -= 1;
        let renewed = self.renewal.take_if(|(c, _)| *c == id);
        if let Some(wait) = Self::busy_wait(reply) {
            // Busy: asked again when it said, as often as a read.
            if renewed.is_none() {
                self.who_read.answered(now);
            }
            match self.busy_until(now, self.who_busy, wait) {
                Some(until) => {
                    self.who_busy += 1;
                    self.who_again = until;
                    if renewed.is_none() {
                        self.identity = match self.identity {
                            Identity::List(_) => Identity::List(None),
                            _ => Identity::NotAsked,
                        };
                    }
                }
                // What was said before still stands, as long as it is good:
                // that is asked again when it is not, and the answer to
                // that ends the items.
                None if renewed.is_some() && now <= self.who_until() => {
                    self.who_again = now + wait;
                }
                None => {
                    let (stage, failure) = (Stage::Before, Failure::Busy(wait));
                    for slot in self.slots.iter_mut().filter(|s| s.may_be_sent()) {
                        Self::stop(slot, Outcome::NoAnswer { stage, failure });
                    }
                    self.identity = Identity::Refused;
                }
            }
            return true;
        }
        let by = match self.identity {
            Identity::Node(_) => IdentifiedBy::Node,
            Identity::Known(by) => by,
            _ => IdentifiedBy::ListAlone,
        };
        let node = self.control.who.as_ref().map(|w| w.node);
        let body = match reply {
            Reply::Answer { status: 200, body } => Some(body.as_slice()),
            _ => None,
        };
        // Whether each item may be sent to who answered; `None`: it did
        // not say.
        let said: Option<Vec<Option<Outcome>>> = match by {
            IdentifiedBy::Node => body
                .and_then(|b| serde_json::from_slice::<Own>(b).ok())
                .map(|own| {
                    let another = Outcome::AnotherDevice {
                        node,
                        is: Some(own.id),
                    };
                    let another = (Some(own.id) != node).then_some(another);
                    vec![another; self.slots.len()]
                }),
            IdentifiedBy::ListAlone => body
                .filter(|b| b.len() <= LIST_BYTES)
                .and_then(|b| serde_json::from_slice::<First<String, MAX_LISTED>>(b).ok())
                .map(|First(listed)| {
                    let listed: BTreeSet<Uuid> = listed
                        .iter()
                        .filter_map(|l| l.trim_end_matches('/').parse().ok())
                        .collect();
                    let another = Outcome::AnotherDevice { node, is: None };
                    let has = |s: &Slot| listed.contains(&s.item.id);
                    let each = self.slots.iter();
                    each.map(|s| (!has(s)).then(|| another.clone())).collect()
                }),
        };
        let said = match (said, renewed) {
            (Some(said), _) => said,
            // No Node API there: its list is asked.
            (None, None) if by == IdentifiedBy::Node => {
                self.identity = Identity::List(None);
                return true;
            }
            // One lost answer is not another device.
            (None, Some(_)) if !self.renewal_lost => {
                self.renewal_lost = true;
                return true;
            }
            (None, _) => {
                let outcome = match reply {
                    Reply::Failed(f @ (Failure::NoConnection | Failure::Timeout)) => {
                        Outcome::NoAnswer {
                            stage: Stage::Before,
                            failure: *f,
                        }
                    }
                    _ => Outcome::NotIdentified,
                };
                vec![Some(outcome); self.slots.len()]
            }
        };
        if let Some((_, asked)) = renewed {
            self.who_read.ask(asked);
        }
        self.who_read.answered(now);
        self.renewal_lost = false;
        self.identity = Identity::Refused;
        for (slot, no) in self.slots.iter_mut().zip(said) {
            match no {
                None => {
                    self.identity = Identity::Known(by);
                    self.known_by = Some(by);
                }
                Some(outcome) if slot.may_be_sent() => Self::stop(slot, outcome),
                Some(_) => {}
            }
        }
        true
    }

    /// Whether the device answered any call to it; `None`: none has ended.
    pub fn device_answers(&self) -> Option<bool> {
        self.device_answers
    }

    /// While calls are out: since when nothing has been heard of any.
    pub(super) fn quiet_since(&self) -> Option<Duration> {
        (self.in_flight + self.requests + self.identity_calls + self.sender_calls > 0)
            .then_some(self.quiet_since)
    }

    /// An answer to one of its calls has begun: the caller may say so,
    /// for a [`Take`](super::take::Take) to keep a place for it.
    ///
    /// The word who answers there, asked for once more, does not count: a
    /// device gives it again and again while it waits for a file that
    /// never comes, and would keep its place for that.
    pub fn heard(&mut self, now: Duration, id: CallId) {
        if !self.renewal.is_some_and(|(c, _)| c == id) {
            self.quiet_since = now;
        }
    }

    fn call_id(&mut self) -> CallId {
        self.started = true;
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
    fn body(&self, i: usize) -> String {
        let mut m = self.slots[i].item.patch();
        if let Some(a) = self.when.activation() {
            m.insert(
                "activation".into(),
                serde_json::to_value(a).unwrap_or(Value::Null),
            );
        }
        Value::Object(m).to_string()
    }

    /// The changes that go out at `now`, or when the next do. All that
    /// are ready go together: when no other read is awaited, or when one
    /// of them has waited for [`Config::gather`].
    fn sends_at(&self, now: Duration) -> Option<Duration> {
        // Not before it is known who answers there, nor when that is no
        // longer known.
        let known = matches!(self.identity, Identity::Known(_));
        let until = self.who_until();
        if !known || now > until {
            return None;
        }
        let since = self.slots.iter().filter_map(Slot::ready_since).min()?;
        if !self.slots.iter().any(Slot::is_reading) {
            return Some(now);
        }
        // No longer than the first of them is good.
        let first = self
            .slots
            .iter()
            .filter(|s| s.ready_since().is_some())
            .map(|s| {
                let (active, file) = s.good_until(self.device_took, &self.config);
                file.map_or(active, |f| f.min(active))
            })
            .min()?;
        Some((since + self.config.gather).min(first).min(until).max(now))
    }

    /// From when an item's `/active` may be asked for before its request:
    /// so that it does not come long before the Sender's file, and grow
    /// old while that is awaited.
    fn active_from(&self, slot: &Slot) -> Option<Duration> {
        if slot.phase != Phase::Before(None) || slot.changed.is_some() {
            return None;
        }
        let file = &slot.manifest_read;
        let from = match slot.manifest {
            // Its device answered before in this time.
            Manifest::Out(_) => (file.asked + file.took).saturating_sub(self.device_took),
            // To be asked for: `took` tells how long that will be, and no
            // sooner than a file is read again.
            Manifest::Needed if !file.took.is_zero() => {
                (self.file_from(slot) + file.took).saturating_sub(self.device_took)
            }
            _ => Duration::ZERO,
        };
        Some(from.max(slot.again_from.unwrap_or_default()))
    }

    /// Whether an item's file, if it was read, will still be good when an
    /// `/active` asked for now is in.
    fn file_lasts(&self, slot: &Slot, now: Duration) -> bool {
        let until = slot.good_until(self.device_took, &self.config).1;
        until.is_none_or(|until| now + self.device_took <= until)
    }

    /// How many items wait for a file before their `/active` is asked for.
    fn waiting_for_files(&self) -> usize {
        let waits = |s: &&Slot| {
            s.phase == Phase::Before(None)
                && s.changed.is_none()
                && !s.manifest_read.took.is_zero()
                && matches!(s.manifest, Manifest::Needed | Manifest::Out(_))
        };
        self.slots.iter().filter(waits).count()
    }

    /// The item whose `/active` is asked for next. One whose Sender's file
    /// would be old by the time `/active` is in needs that first, and
    /// another has its turn: only now that there is a place, since for a
    /// later one it would be old again; and for no more items at a time
    /// than files may be read.
    fn next_active(&mut self, now: Duration) -> Option<usize> {
        // An item whose file has grown old is marked as to be read again,
        // which lifts what held it back (an item that waits for a file is
        // not held by the age of it): the same rule is asked once more, so
        // that what `poll` finds and what `wake_at` judges afterwards is the
        // same. (A third pass would find nothing new.)
        let (found, marked) = self.next_active_once(now);
        if found.is_none() && marked {
            return self.next_active_once(now).0;
        }
        found
    }

    /// One pass of [`Operation::next_active`]: the item to read, and whether
    /// an item was marked as needing its file.
    fn next_active_once(&mut self, now: Duration) -> (Option<usize>, bool) {
        let mut waiting = self.waiting_for_files();
        let mut marked = false;
        for i in 0..self.slots.len() {
            let slot = &self.slots[i];
            if self.active_from(slot).is_none_or(|at| at > now) {
                continue;
            }
            if self.file_lasts(slot, now) {
                return (Some(i), marked);
            }
            if waiting < self.config.sender_reads.max(1) {
                waiting += 1;
                marked |= self.slots[i].manifest != Manifest::Needed;
                self.slots[i].manifest = Manifest::Needed;
            }
        }
        self.join_files();
        (None, marked)
    }

    /// How long a device asks to be left alone, when `reply` says it is
    /// busy: `503` to a read, at its `Retry-After` (held to 250 ms at
    /// least and 10 s at most).
    fn busy_wait(reply: &Reply) -> Option<Duration> {
        match reply {
            Reply::Failed(Failure::Busy(wait)) => Some(*wait),
            Reply::Answer { status: 503, .. } => Some(BUSY_WAIT),
            _ => None,
        }
        .map(|wait| wait.clamp(BUSY_LEAST, BUSY_MOST))
    }

    /// Until when an item that was answered busy `tried` times waits: not
    /// at all (`None`) when it has tried enough, or the wait would end at
    /// or after the time of a scheduled change, which must not be sent
    /// late.
    fn busy_until(&self, now: Duration, tried: u8, wait: Duration) -> Option<Duration> {
        let until = now + wait;
        let late = matches!(self.when, When::At { due, .. } if until >= due);
        (tried < MAX_BUSY && !late).then_some(until)
    }

    /// Whether one more read of the device may start. While something is
    /// still to be sent one place fewer: it is the request's.
    fn may_read(&self) -> bool {
        self.free_reads() > 0 && !self.held_off.contains(&self.control.addr.addr.ip())
    }

    fn free_reads(&self) -> usize {
        let places = self.config.parallel.max(1);
        let unsent = self.slots.iter().any(Slot::unsent);
        // One that has not answered yet, and let one read go by: a single
        // question at a time says whether it is there.
        let places = match self.device_answers {
            // (And none more once it was silent twice: what is still out
            // tells.)
            Some(false) if unsent => usize::from(!self.silent_twice),
            _ if unsent => (places - 1).max(1),
            _ => places,
        };
        places.saturating_sub(self.in_flight)
    }

    /// Whether one more request may go out. (There are never more than
    /// the reads bring in.)
    fn may_send(&self) -> bool {
        self.requests < self.config.parallel.max(1)
            && !self
                .held_off_requests
                .contains(&self.control.addr.addr.ip())
    }

    /// Nothing is asked of these addresses until this is said again: the
    /// [`Take`](super::take::Take) has as many calls out to each as it
    /// allows.
    /// A request to change may take one place more than a read: it is the
    /// call that counts, and what is read is young only until it is sent.
    pub(super) fn hold_off(&mut self, reads: BTreeSet<IpAddr>, requests: BTreeSet<IpAddr>) {
        self.held_off = reads;
        self.held_off_requests = requests;
    }

    /// The Sender's file that is to be read next, by one of the items that
    /// need it, and from when it may be: not sooner than
    /// [`FILE_EVERY`] after it was last asked for, whatever asks.
    fn sender_read(&self) -> Option<(usize, Duration)> {
        if self.sender_calls >= self.config.sender_reads.max(1) {
            return None;
        }
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.unsent() && s.manifest == Manifest::Needed && s.changed.is_none())
            .filter(|(_, s)| {
                s.link()
                    .is_none_or(|l| !self.held_off.contains(&l.addr().addr.ip()))
            })
            .map(|(i, s)| (i, self.file_from(s)))
            .min_by_key(|(_, at)| *at)
    }

    /// From when an item's file may be asked for (again).
    fn file_from(&self, slot: &Slot) -> Duration {
        let read = slot.file.and_then(|n| self.files[n].asked);
        read.map_or(Duration::ZERO, |asked| asked + FILE_EVERY)
    }

    /// An item that needs a file that is being read waits for that.
    fn join_files(&mut self) {
        for slot in &mut self.slots {
            if !slot.unsent() || slot.manifest != Manifest::Needed || slot.changed.is_some() {
                continue;
            }
            let read = slot.file.map(|n| self.files[n]);
            if let Some(FileRead {
                asked: Some(asked),
                out: Some(id),
            }) = read
            {
                slot.manifest = Manifest::Out(id);
                slot.manifest_read.ask(asked);
            }
        }
    }

    /// Whether this call is a read of a Sender's file.
    pub(super) fn is_file(&self, id: CallId) -> bool {
        self.slots.iter().any(|s| s.manifest == Manifest::Out(id))
    }

    /// The file this call is for was asked for at `asked`, for another
    /// operation of the same Take.
    pub(super) fn file_asked(&mut self, id: CallId, asked: Duration) {
        for slot in &mut self.slots {
            if slot.manifest == Manifest::Out(id) {
                slot.manifest_read.ask(asked);
            }
        }
        for read in self.files.iter_mut().filter(|f| f.out == Some(id)) {
            read.asked = Some(asked);
        }
    }

    /// Reads before a request that have grown old are to be made again.
    fn refresh(&mut self, now: Duration) {
        for slot in &mut self.slots {
            if slot.ready_since().is_none() {
                continue;
            }
            let (active, file) = slot.good_until(self.device_took, &self.config);
            let (active, file) = (now > active, file.is_some_and(|until| now > until));
            if !active && !file {
                continue;
            }
            if slot.again >= MAX_AGAIN {
                let stage = if active { Stage::Before } else { Stage::Sender };
                let failure = Failure::Timeout;
                Self::finish(slot, Outcome::NoAnswer { stage, failure });
                continue;
            }
            slot.again += 1;
            if active {
                slot.phase = Phase::Before(None);
            }
            if file {
                slot.manifest = Manifest::Needed;
            }
        }
    }

    /// The next call to make, if any is due at `now`.
    pub fn poll(&mut self, now: Duration) -> Option<Call> {
        let none_out = self.quiet_since().is_none();
        let call = self.next_due(now)?;
        if none_out {
            self.quiet_since = now;
        }
        Some(call)
    }

    fn next_due(&mut self, now: Duration) -> Option<Call> {
        if matches!(self.when, When::At { due, .. } if now >= due) {
            // Its time has come. What is not out is not sent: a device
            // would refuse it, or switch at once and alone.
            for slot in self.slots.iter_mut().filter(|s| s.unsent()) {
                Self::stop(slot, Outcome::TooLate);
            }
        }
        self.refresh(now);
        self.join_files();
        let room = self.may_read();
        // 1. The requests that are ready: one bulk request for several,
        // a `PATCH` for one (or for each, on a device without bulk).
        // They have places of their own: behind the reads of a slow device
        // they would wait until their own reads were old again.
        if self.may_send() && self.sends_at(now).is_some_and(|at| at <= now) {
            return Some(self.send());
        }
        // 2. What each item's `/active` is, before anything is sent.
        if let Some(i) = room.then(|| self.next_active(now)).flatten() {
            // (Of a cancel: what waits there.)
            let view = match self.when {
                When::Cancel => View::Staged,
                _ => View::Active,
            };
            let (id, call) = self.get(i, view);
            let slot = &mut self.slots[i];
            slot.phase = Phase::Before(Some(id));
            slot.active_read.ask(now);
            return Some(call);
        }
        // Who is it that answers there? Beside the first reads.
        if self.who_from().is_some_and(|at| at <= now) {
            return Some(self.ask_who(now));
        }
        // 3. The Sender's transport file, once more: is it still the
        // stream the person decided on? One read for all that need it.
        if let Some((i, _)) = self.sender_read().filter(|(_, at)| *at <= now) {
            match self.slots[i].link().cloned() {
                Some(link) => {
                    let id = self.call_id();
                    self.sender_calls += 1;
                    let call = manifest_call(&link, id, &self.config);
                    if let Some(n) = self.slots[i].file {
                        self.files[n] = FileRead {
                            asked: Some(now),
                            out: Some(id),
                        };
                    }
                    self.join_files();
                    return Some(call);
                }
                // `new` lets no such item in.
                None => self.slots[i].manifest = Manifest::None,
            }
        }
        if !room {
            return None;
        }
        // 4. The device's own word, when its time has come.
        let view = match self.when.place() {
            Place::Staged => View::Staged,
            Place::Active => View::Active,
        };
        if let Some(i) = self.slots.iter().position(
            |s| matches!(s.phase, Phase::After { call: None, not_before, .. } if not_before <= now),
        ) {
            let (id, call) = self.get(i, view);
            if let Phase::After { call: c, .. } = &mut self.slots[i].phase {
                *c = Some(id);
            }
            return Some(call);
        }
        // 5. A scheduled change that does not show: does it still wait?
        // And one that waits no more: did it switch?
        let i = self.slots.iter().position(|s| {
            matches!(
                s.phase,
                Phase::Pending { call: None, .. } | Phase::Switched { call: None, .. }
            )
        })?;
        let view = match self.slots[i].phase {
            Phase::Switched { .. } => View::Active,
            _ => View::Staged,
        };
        let (id, call) = self.get(i, view);
        if let Phase::Pending { call: c, .. } | Phase::Switched { call: c, .. } =
            &mut self.slots[i].phase
        {
            *c = Some(id);
        }
        Some(call)
    }

    /// Every change that is ready goes out.
    fn send(&mut self) -> Call {
        let ready: Vec<usize> = (0..self.slots.len())
            .filter(|i| self.slots[*i].ready_since().is_some())
            .collect();
        let call = self.call_id();
        self.requests += 1;
        let (method, target, body, limit) = if ready.len() >= 2 && !self.no_bulk {
            let body: Vec<String> = ready
                .iter()
                .map(|i| {
                    let id = self.slots[*i].item.id;
                    format!(r#"{{"id":"{id}","params":{}}}"#, self.body(*i))
                })
                .collect();
            for i in &ready {
                self.slots[*i].phase = Phase::Sent { call, bulk: true };
            }
            (
                "POST",
                format!("{}bulk/{}", self.control.base, self.side.plural()),
                format!("[{}]", body.join(",")),
                self.config.bulk_bytes(ready.len()),
            )
        } else {
            let i = ready[0];
            self.slots[i].phase = Phase::Sent { call, bulk: false };
            (
                "PATCH",
                single(&self.control, self.side, self.slots[i].item.id, "staged"),
                self.body(i),
                self.config.resource_bytes,
            )
        };
        Call {
            id: call,
            addr: self.control.addr,
            method,
            target,
            body: Some(body.into_bytes()),
            limit,
            timeout: self.config.call_timeout,
        }
    }

    /// When to call [`poll`](Self::poll) next if nothing is answered
    /// first: `now` when a call is due, a later time for a change that
    /// waits for others or a read that waits for an activation's time,
    /// `None` when only answers are awaited or it is done.
    pub fn wake_at(&self, now: Duration) -> Option<Duration> {
        let file = self.sender_read().map(|(_, at)| at.max(now));
        let who = self.who_from().map(|at| at.max(now));
        if file == Some(now) || who == Some(now) {
            return Some(now);
        }
        // What is not out by its time is over then.
        let due = match self.when {
            When::At { due, .. }
                if self.slots.iter().any(|s| s.unsent() && s.changed.is_none()) =>
            {
                Some(due.max(now))
            }
            _ => None,
        };
        let sends = self.may_send().then(|| self.sends_at(now)).flatten();
        if !self.may_read() {
            return sends.into_iter().chain(due).chain(file).chain(who).min();
        }
        if self.slots.iter().any(|s| {
            matches!(
                s.phase,
                Phase::Pending { call: None, .. } | Phase::Switched { call: None, .. }
            )
        }) {
            return Some(now);
        }
        let none_waits = self.waiting_for_files() == 0;
        let reads = self
            .slots
            .iter()
            // (One that needs its file first wakes nobody while others
            // wait for theirs: those do.)
            .filter(|s| none_waits || self.file_lasts(s, now))
            .filter_map(|s| self.active_from(s))
            .map(|at| at.max(now))
            .min();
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
            .chain(reads)
            .chain(file)
            .chain(sends)
            .chain(due)
            .chain(who)
            .min()
    }

    /// When the device's own word is first read after a request
    /// answered at `now`, and how many more times.
    fn first_read(&self, now: Duration) -> (Duration, u16) {
        match self.when {
            When::At { due, .. } => (
                due.max(now) + self.config.settle,
                u16::from(self.config.confirm_tries),
            ),
            _ => {
                let every = self.config.shown_every.as_millis().max(1);
                let tries = (self.config.shown_within.as_millis() / every).min(1_000);
                (now, u16::try_from(tries).unwrap_or(1_000))
            }
        }
    }

    /// The time between two reads of the device's own word.
    fn read_every(&self) -> Duration {
        match self.when {
            When::At { .. } => self.config.confirm_every,
            _ => self.config.shown_every,
        }
    }

    fn finish(slot: &mut Slot, outcome: Outcome) {
        slot.phase = Phase::Done;
        slot.outcome = outcome;
        slot.changed = None;
        slot.shrink();
    }

    /// Ends an item that is not to be sent: at once, or, while a read
    /// of its own is under way, when that read is in. One that is out in a
    /// request for several ends so only if the device takes none. What is
    /// over stays as it is.
    fn stop(slot: &mut Slot, outcome: Outcome) {
        if slot.phase == Phase::Done {
            return;
        }
        if slot.changed == Some(Outcome::TooLate) && matches!(outcome, Outcome::NoAnswer { .. }) {
            // It was late because nobody answered: that is the reason.
            slot.changed = Some(outcome);
        } else if slot.reading() || !slot.unsent() {
            slot.changed.get_or_insert(outcome);
        } else {
            Self::finish(slot, outcome);
        }
    }

    /// Ends an item whose reads are in and that was found changed.
    fn settle(slot: &mut Slot) {
        if !slot.reading() {
            if let Some(outcome) = slot.changed.take() {
                Self::finish(slot, outcome);
            }
        }
    }

    /// What ends an item, when the Sender's transport file as just read
    /// does not name the stream of the one in its patch.
    fn file_changed(slot: &Slot, reply: &Reply, sdp_bytes: usize) -> Option<Outcome> {
        let patch = slot.item.patch();
        let held = sdp_of(&patch).unwrap_or("");
        let no_answer = |failure| {
            Some(Outcome::NoAnswer {
                stage: Stage::Sender,
                failure,
            })
        };
        let body = match reply {
            Reply::Answer { status: 200, body } => body,
            Reply::Answer {
                status: 404 | 410, ..
            } => {
                return Some(Outcome::StreamChanged {
                    was: stream_words(held),
                    is: None,
                });
            }
            Reply::Answer { .. } => return no_answer(Failure::Unreadable),
            Reply::Failed(failure) => return no_answer(*failure),
        };
        if body.len() > sdp_bytes {
            return no_answer(Failure::TooLarge);
        }
        let Ok(now) = core::str::from_utf8(body) else {
            return no_answer(Failure::Unreadable);
        };
        if stream_of(now) == stream_of(held) {
            return None;
        }
        let was = stream_words(held);
        let mut is = stream_words(now);
        if is == was {
            is = match origin_of(now) {
                o if o != origin_of(held) => {
                    format!("{is} of another device ({})", o.unwrap_or("not named"))
                }
                _ => format!("{is} in another format"),
            };
        }
        Some(Outcome::StreamChanged {
            was,
            is: Some(clean(&is, 200)),
        })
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
        slot.changed = None;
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
        self.heard(now, id);
        // (An answer to a call that is not out says nothing of the device.)
        let of_the_device =
            self.slots.iter().any(|s| s.phase.call() == Some(id)) || self.is_who(id);
        if of_the_device {
            let answered = !matches!(
                reply,
                Reply::Failed(Failure::NoConnection | Failure::Timeout)
            );
            self.device_answers = Some(answered || self.device_answers == Some(true));
        }
        if self.told_who(now, id, &reply) {
            self.give_up_if_dead();
            return;
        }
        let limit = self.config.resource_bytes;
        // A read before.
        if let Some(i) = self
            .slots
            .iter()
            .position(|s| s.phase == Phase::Before(Some(id)))
        {
            self.in_flight -= 1;
            if let Some(wait) = Self::busy_wait(&reply) {
                let until = self.busy_until(now, self.slots[i].busy, wait);
                let slot = &mut self.slots[i];
                slot.busy += 1;
                match until {
                    // Asked again when it asked for that.
                    Some(until) if slot.changed.is_none() => {
                        slot.again_from = Some(until);
                        slot.phase = Phase::Before(None);
                    }
                    // Found changed meanwhile: nothing is read of it any
                    // more, so this read is in, and it ends if no other
                    // is out.
                    Some(_) => {
                        slot.phase = Phase::Ready;
                        slot.active_read.answered(now);
                        Self::settle(slot);
                    }
                    None => {
                        slot.phase = Phase::Ready;
                        slot.active_read.answered(now);
                        let (stage, failure) = (Stage::Before, Failure::Busy(wait));
                        Self::stop(slot, Outcome::NoAnswer { stage, failure });
                        Self::settle(slot);
                    }
                }
                return;
            }
            let side = self.side;
            let silent = matches!(
                reply,
                Reply::Failed(Failure::NoConnection | Failure::Timeout)
            );
            let read = match reply {
                // An answer that is no `/active` of IS-05 is no ground
                // to send anything on.
                Reply::Answer { status: 200, body } => text(body, limit)
                    .filter(|t| has_shape(t, side))
                    .ok_or(Outcome::NoAnswer {
                        stage: Stage::Before,
                        failure: Failure::Unreadable,
                    }),
                Reply::Answer { status, body } => Err(self.refused(status, &body)),
                Reply::Failed(failure) => Err(Outcome::NoAnswer {
                    stage: Stage::Before,
                    failure,
                }),
            };
            let slot = &mut self.slots[i];
            slot.phase = Phase::Ready;
            slot.active_read.answered(now);
            self.device_took = slot.active_read.took;
            match read {
                Ok(t) => {
                    let changed = match &slot.item.held {
                        None => false,
                        Some(Held::Digest(held)) => digest(&t, limit) != Some(*held),
                        Some(_) => true,
                    };
                    if slot.item.held.is_none() {
                        // Read again before it is sent, it must still
                        // be this.
                        slot.item.held = digest(&t, limit).map(Held::Digest);
                    }
                    let cancels = slot.item.cancels.as_ref();
                    let waiting = cancels.map(|c| (c.time, waits(&t, limit)));
                    slot.before = Some(t);
                    match waiting {
                        // Ours waits there: it is cancelled.
                        Some((time, Waits::For(at))) if at == time => {}
                        // Nothing does: nothing is sent, and whether it
                        // switched is looked at.
                        Some((_, Waits::Nothing)) => {
                            slot.phase = Phase::Switched {
                                call: None,
                                sent: false,
                            };
                            return;
                        }
                        Some(_) => Self::stop(slot, Outcome::ChangedMeanwhile),
                        None if changed => Self::stop(slot, Outcome::ChangedMeanwhile),
                        None => {}
                    }
                }
                Err(outcome) => {
                    // One lost answer is not a dead device: each read is
                    // asked for once more.
                    if silent && slot.changed.is_none() && !slot.lost {
                        let refused = outcome
                            == Outcome::NoAnswer {
                                stage: Stage::Before,
                                failure: Failure::NoConnection,
                            };
                        let wait = if refused { ASK_AGAIN } else { Duration::ZERO };
                        slot.lost = true;
                        slot.again_from = Some(now + wait);
                        slot.phase = Phase::Before(None);
                        return;
                    }
                    Self::stop(slot, outcome.clone());
                    self.silent_twice |= silent;
                    self.give_up_if_dead();
                    let slot = &mut self.slots[i];
                    Self::settle(slot);
                    return;
                }
            }
            Self::settle(slot);
            return;
        }
        // The Sender's transport file.
        let of: Vec<usize> = (0..self.slots.len())
            .filter(|i| self.slots[*i].manifest == Manifest::Out(id))
            .collect();
        if let Some(first) = of.first() {
            self.sender_calls -= 1;
            for read in self.files.iter_mut().filter(|f| f.out == Some(id)) {
                read.out = None;
            }
            if let Some(wait) = Self::busy_wait(&reply) {
                for i in of {
                    let until = self.busy_until(now, self.slots[i].busy, wait);
                    let slot = &mut self.slots[i];
                    slot.busy += 1;
                    match until {
                        // Asked for again when it asked for that.
                        Some(until) if slot.changed.is_none() => {
                            slot.manifest = Manifest::Needed;
                            if let Some(n) = slot.file {
                                self.files[n].asked = Some(until.saturating_sub(FILE_EVERY));
                            }
                        }
                        // Found changed meanwhile: this read is in.
                        Some(_) => {
                            slot.manifest = Manifest::Same;
                            slot.manifest_read.answered(now);
                            Self::settle(slot);
                        }
                        None => {
                            slot.manifest = Manifest::Same;
                            slot.manifest_read.answered(now);
                            let (stage, failure) = (Stage::Sender, Failure::Busy(wait));
                            Self::stop(slot, Outcome::NoAnswer { stage, failure });
                            Self::settle(slot);
                        }
                    }
                }
                self.join_files();
                return;
            }
            // A device that says nothing is not asked for its other
            // files either: each would take as long.
            let silent = matches!(
                reply,
                Reply::Failed(Failure::NoConnection | Failure::Timeout)
            );
            let addr = |s: &Slot| Some(s.item.shown.as_ref()?.manifest.as_ref()?.addr());
            let host = addr(&self.slots[*first]);
            for slot in &mut self.slots {
                let same = slot.manifest == Manifest::Out(id);
                let too = silent
                    && slot.unsent()
                    && slot.manifest == Manifest::Needed
                    && addr(slot) == host;
                if !same && !too {
                    continue;
                }
                slot.manifest = Manifest::Same;
                slot.manifest_read.answered(now);
                if let Some(outcome) = Self::file_changed(slot, &reply, self.config.sdp_bytes) {
                    Self::stop(slot, outcome);
                }
                Self::settle(slot);
            }
            return;
        }
        // The request.
        let out = |bulk| Phase::Sent { call: id, bulk };
        let sent: Vec<usize> = (0..self.slots.len())
            .filter(|i| [out(true), out(false)].contains(&self.slots[*i].phase))
            .collect();
        if sent.iter().any(|i| self.slots[*i].phase == out(true)) {
            self.requests -= 1;
            self.bulk_answered(now, &sent, reply);
            return;
        }
        if sent.len() == 1 {
            self.requests -= 1;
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
        // Whether a scheduled change still waits.
        if let Some(i) = self
            .slots
            .iter()
            .position(|s| matches!(s.phase, Phase::Pending { call: Some(c), .. } if c == id))
        {
            self.in_flight -= 1;
            let time = match self.when {
                When::At { tai, .. } => Some(tai),
                _ => None,
            };
            let waits = match reply {
                // One for another time is another controller's.
                Reply::Answer { status: 200, body } => {
                    text(body, limit).is_none_or(|t| match waits(&t, limit) {
                        Waits::For(at) => Some(at) == time,
                        Waits::Nothing => false,
                        Waits::Unknown => true,
                    })
                }
                // Not known: it cannot be said that nothing will switch.
                _ => true,
            };
            let slot = &mut self.slots[i];
            let Phase::Pending {
                differences,
                unanswered,
                ..
            } = core::mem::replace(&mut slot.phase, Phase::Done)
            else {
                return;
            };
            let outcome = match unanswered {
                _ if waits => Outcome::NotConfirmed { differences },
                Some(failure) => Outcome::NoAnswer {
                    stage: Stage::Request,
                    failure,
                },
                None => Outcome::AcceptedNotShown {
                    place: Place::Active,
                    differences,
                },
            };
            Self::finish(slot, outcome);
            return;
        }
        // Whether what was to be cancelled switched first.
        if let Some(i) = self
            .slots
            .iter()
            .position(|s| matches!(s.phase, Phase::Switched { call: Some(c), .. } if c == id))
        {
            self.in_flight -= 1;
            let read = match reply {
                Reply::Answer { status: 200, body } => text(body, limit).ok_or(Failure::Unreadable),
                Reply::Answer { .. } => Err(Failure::Unreadable),
                Reply::Failed(f) => Err(f),
            };
            let slot = &mut self.slots[i];
            let sent = matches!(slot.phase, Phase::Switched { sent: true, .. });
            let switched = |t: &str| {
                slot.item.cancels.as_ref().is_some_and(|c| {
                    let asked = object(&c.asked, usize::MAX).unwrap_or_default();
                    waits(t, limit) == Waits::For(c.time)
                        || (!asked.is_empty()
                            && differences(&asked, t, Place::Active, 1, limit).is_empty())
                })
            };
            let outcome = match read {
                Ok(t) if switched(&t) => Outcome::AlreadySwitched,
                Ok(_) if sent => Outcome::Cancelled,
                Ok(_) => Outcome::NothingWaits,
                Err(failure) => Outcome::NoAnswer {
                    stage: Stage::After,
                    failure,
                },
            };
            Self::finish(slot, outcome);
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
            Ok(t) if self.when == When::Cancel => {
                let time = self.slots[i].item.cancels.as_ref().map(|c| c.time);
                Ok(still_scheduled(t, time, limit))
            }
            Ok(t) => Ok(differences(
                &self.slots[i].item.patch(),
                t,
                place,
                self.config.max_differences,
                limit,
            )),
            Err(f) => Err(*f),
        };
        let every = self.read_every();
        let scheduled = matches!(self.when, When::At { .. });
        let cancel = self.when == When::Cancel;
        let slot = &mut self.slots[i];
        if let Ok(t) = read {
            slot.after = Some(t);
        }
        match differences {
            // It waits no more: cancelled, or did it switch first?
            Ok(d) if d.is_empty() && cancel => {
                slot.phase = Phase::Switched {
                    call: None,
                    sent: true,
                };
            }
            Ok(rest) if !rest.is_empty() && place == Place::Active && slot.is_off_again() => {
                Self::finish(slot, Outcome::Off { rest });
            }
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
                    not_before: now + every,
                    tries_left: tries_left - 1,
                    unanswered,
                };
            }
            result => match (unanswered, result) {
                (_, Ok(differences)) if scheduled => {
                    slot.phase = Phase::Pending {
                        call: None,
                        differences,
                        unanswered,
                    };
                }
                (Some(failure), _) => Self::finish(
                    slot,
                    Outcome::NoAnswer {
                        stage: Stage::Request,
                        failure,
                    },
                ),
                (None, Ok(differences)) => {
                    Self::finish(slot, Outcome::AcceptedNotShown { place, differences });
                }
                (None, Err(failure)) => Self::finish(
                    slot,
                    Outcome::NoAnswer {
                        stage: Stage::After,
                        failure,
                    },
                ),
            },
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
                    let slot = &mut self.slots[i];
                    slot.phase = Phase::Ready;
                    // Stopped meanwhile, or another device answers there.
                    Self::settle(slot);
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

    /// What puts back the changes of this operation, for the items it
    /// changed or may have changed: those now [`Outcome::Active`],
    /// those accepted and not shown, and those with no answer after the
    /// request went out. Each is held to what the device last showed
    /// this operation, so that a change made since by someone else is
    /// left alone; one whose `/active` was never read afterwards is in
    /// [`Undo::unread`], and one that may still be pending in
    /// [`Undo::pending`]. Refused items and those never sent are in
    /// none, nor is anything of an operation that only staged or
    /// cancelled. For when a person asks.
    pub fn undo(&self) -> Undo {
        let mut undo = Undo::default();
        let time = match self.when {
            When::Now => None,
            When::At { tai, .. } => Some(tai),
            When::Stage | When::Cancel => return undo,
        };
        for s in &self.slots {
            // Sent, and its end not known yet, or never known: the
            // device may hold the activation.
            let under_way = !s.unsent() && s.phase != Phase::Done;
            let unknown = matches!(
                s.outcome,
                Outcome::NotConfirmed { .. }
                    | Outcome::NoAnswer {
                        stage: Stage::Request | Stage::After,
                        ..
                    }
            );
            if let (Some(time), true) = (time, under_way || unknown) {
                undo.pending
                    .push(Item::cancel(s.item.id, s.item.patch.clone(), time));
            }
            if under_way {
                if time.is_none() {
                    undo.unread.push(s.item.id);
                }
                continue;
            }
            match &s.outcome {
                Outcome::Active { .. }
                | Outcome::Off { .. }
                | Outcome::AcceptedNotShown { .. }
                | Outcome::NoAnswer {
                    stage: Stage::Request | Stage::After,
                    ..
                } => match (s.back, s.last) {
                    (Some(Back::Ours), Some(last)) => {
                        undo.items.extend(s.put_back(Held::Digest(last)));
                    }
                    (Some(Back::Nothing), _) => {}
                    (Some(_), _) => undo.left.push(s.item.id),
                    (None, _) => undo.unread.push(s.item.id),
                },
                _ => {}
            }
        }
        undo
    }

    /// The change that puts back what an item of [`Undo::unread`] had
    /// before, held to `active`: its `/active` as just read and shown
    /// to the person. `None` for an item that is not one of those, and
    /// when `active` shows what was there before, or something that is
    /// not this operation's doing.
    pub fn undo_as_read(&self, id: Uuid, active: &str) -> Option<Item> {
        if !self.undo().unread.contains(&id) {
            return None;
        }
        let slot = self.slot(id)?;
        let limit = self.config.resource_bytes;
        let held = Held::Digest(digest(active, limit)?);
        (slot.back(active) == Back::Ours)
            .then(|| slot.put_back(held))
            .flatten()
    }
}

/// Whether the change `asked` of what was active `before` can be put back,
/// by what the device shows now.
fn back(before: &str, asked: &Map<String, Value>, shown: &str) -> Back {
    // (Every text here was within its limit when it was read.)
    let (Some(before), Some(now)) = (object(before, usize::MAX), object(shown, usize::MAX)) else {
        return Back::NotOurs;
    };
    if digest_of(before.clone()) == digest_of(now.clone()) {
        Back::Nothing
    } else if ours(asked, &before, &now) {
        Back::Ours
    } else {
        Back::NotOurs
    }
}

/// Whether a text is the `/active` of an IS-05 Receiver or Sender: its
/// enable, its legs, its activation, and the other end.
fn has_shape(text: &str, side: Side) -> bool {
    let Some(m) = object(text, usize::MAX) else {
        return false;
    };
    let other = match side {
        Side::Receiver => "sender_id",
        Side::Sender => "receiver_id",
    };
    m.get("master_enable").is_some_and(Value::is_boolean)
        && m.get("transport_params").is_some_and(Value::is_array)
        && m.get("activation").is_some_and(Value::is_object)
        && m.contains_key(other)
}

/// What a `/staged` says still waits there (or an `/active`, what made
/// it so).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Waits {
    /// Its `activation.mode` is null, or at once.
    Nothing,
    /// An activation for this time.
    For(TaiTime),
    /// It cannot be told.
    Unknown,
}

fn waits(text: &str, limit: usize) -> Waits {
    let Some(m) = object(text, limit) else {
        return Waits::Unknown;
    };
    let activation = m.get("activation");
    match activation.and_then(|a| a.get("mode")) {
        Some(Value::Null) => Waits::Nothing,
        Some(Value::String(mode)) if mode == "activate_immediate" => Waits::Nothing,
        Some(Value::String(mode)) if mode == "activate_scheduled_absolute" => activation
            .and_then(|a| a.get("requested_time"))
            .and_then(Value::as_str)
            .and_then(|t| t.parse().ok())
            .map_or(Waits::Unknown, Waits::For),
        _ => Waits::Unknown,
    }
}

/// What a `/staged` still holds of the activation to be cancelled: the
/// difference, unless nothing waits there any more.
fn still_scheduled(text: &str, ours: Option<TaiTime>, limit: usize) -> Vec<Difference> {
    let shown = match waits(text, limit) {
        Waits::Nothing => return Vec::new(),
        // Another controller's, made since: ours is gone.
        Waits::For(at) if Some(at) != ours => return Vec::new(),
        Waits::For(at) => at.to_string(),
        Waits::Unknown => "not readable".into(),
    };
    vec![Difference {
        what: "activation".into(),
        asked: "null".into(),
        shown,
    }]
}

/// A device's text as a JSON object, if it is within the limit and
/// would take no more than [`GROWTH`] times the limit in memory once
/// read: `{"":0}` and the like take a hundred times their length.
fn object(t: &str, limit: usize) -> Option<Map<String, Value>> {
    if t.len() > limit || weight(t) > limit.saturating_mul(GROWTH) {
        return None;
    }
    match serde_json::from_str(t) {
        Ok(Value::Object(m)) => Some(m),
        _ => None,
    }
}

/// How many times [`Config::resource_bytes`] one answer may take in
/// memory while it is read (a real `/active` with its transport file
/// takes about twice its text).
const GROWTH: usize = 8;

/// A body as text, if it is within the limit and is a JSON object.
fn text(body: Vec<u8>, limit: usize) -> Option<Box<str>> {
    let t = String::from_utf8(body).ok()?;
    object(&t, limit).is_some().then(|| t.into())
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

/// Whether every difference between what a device showed `before` and
/// what it shows `now` is this operation's doing (`asked`, its patch),
/// whole or in part. What it asked is shown as asked, or as it was; and
/// nothing it did not ask is different, but for what a device chooses
/// itself. When in doubt it is somebody else's.
fn ours(asked: &Map<String, Value>, before: &Map<String, Value>, now: &Map<String, Value>) -> bool {
    let is = |a: Option<&Value>, b: Option<&Value>| match (a, b) {
        (Some(a), Some(b)) => same(a, b),
        (None, None) => true,
        (Some(v), None) | (None, Some(v)) => v.is_null(),
    };
    // Every plain value asked (the other end's ID, the enable) is shown:
    // another controller's connection shows another ID.
    let plain = asked
        .iter()
        .filter(|(_, v)| !v.is_object() && !v.is_array())
        .all(|(k, v)| is(now.get(k), Some(v)));
    // And none that was not asked has moved.
    let quiet = now.keys().chain(before.keys()).all(|k| {
        asked.contains_key(k)
            || matches!(k.as_str(), "activation" | "transport_params")
            || is(now.get(k), before.get(k))
    });
    if !plain || !quiet {
        return false;
    }
    // The file: the stream that was sent, or the one before.
    let sdp = sdp_of(asked);
    if let (Some(sent), Some(theirs)) = (sdp, sdp_of(now)) {
        let stream = sdp_legs(theirs);
        let sent = sdp_legs(sent);
        let ours = !stream.is_empty() && stream.iter().all(|l| sent.contains(l));
        if !ours && Some(stream) != sdp_of(before).map(sdp_legs) {
            return false;
        }
    }
    let legs = |m: &Map<String, Value>| match m.get("transport_params") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    let (asked_legs, before_legs, now_legs) = (legs(asked), legs(before), legs(now));
    if before_legs.len() != now_legs.len() {
        return false;
    }
    let stream = sdp.map(sdp_legs).unwrap_or_default();
    let paths = paths(&stream, &now_legs, sdp.unwrap_or_default());
    // A device that is taken off may clear its legs.
    let off = asked.get("master_enable") == Some(&Value::Bool(false));
    now_legs
        .iter()
        .zip(&before_legs)
        .enumerate()
        .all(|(n, (now, before))| {
            let (Some(now), Some(before)) = (now.as_object(), before.as_object()) else {
                return is(Some(now), Some(before));
            };
            let asked = asked_legs.get(n).and_then(Value::as_object);
            now.keys().chain(before.keys()).all(|k| {
                let (is_now, was) = (now.get(k), before.get(k));
                if is(is_now, was) || (off && is_now.is_none_or(Value::is_null)) {
                    return true;
                }
                match asked.and_then(|a| a.get(k)) {
                    Some(v) if v.as_str() == Some("auto") => return true,
                    Some(v) => return is(is_now, Some(v)),
                    None => {}
                }
                if follows(k, is_now, now) {
                    return true;
                }
                if sdp.is_none() {
                    return false;
                }
                match (k.as_str(), paths[n]) {
                    ("rtp_enabled", path) => is_now == Some(&Value::Bool(path.is_some())),
                    (k, Some(leg)) if STREAM_KEYS.contains(&k) => {
                        leg.differs(k, is_now, sdp.unwrap_or_default()).is_none()
                    }
                    // Its interface, once it has a stream to play.
                    ("interface_ip", Some(_)) => {
                        was.is_none_or(|w| w.is_null() || w.as_str() == Some("auto"))
                    }
                    _ => false,
                }
            })
        })
}

/// Whether a value of a leg that nobody asked for is the one that
/// follows from the others (IS-05, the RTP transport parameters: where
/// RTCP and FEC go when they are left to the device).
fn follows(key: &str, now: Option<&Value>, leg: &Map<String, Value>) -> bool {
    let after = |port: &str, n: u64| {
        let port = leg.get(port).and_then(Value::as_u64);
        port.is_some() && now.and_then(Value::as_u64) == port.map(|p| p + n)
    };
    match key {
        "rtcp_destination_port" => after("destination_port", 1),
        "fec1D_destination_port" => after("destination_port", 2),
        "fec2D_destination_port" => after("destination_port", 4),
        "rtcp_source_port" => after("source_port", 1),
        "fec1D_source_port" => after("source_port", 2),
        "fec2D_source_port" => after("source_port", 4),
        "rtcp_destination_ip" | "fec_destination_ip" => {
            let to = ["multicast_ip", "destination_ip", "interface_ip"]
                .iter()
                .filter_map(|k| leg.get(*k))
                .find(|v| !v.is_null());
            matches!((now, to), (Some(a), Some(b)) if same(a, b))
        }
        _ => false,
    }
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
    limit: usize,
) -> Vec<Difference> {
    let got = object(text, limit).map_or(Value::Null, Value::Object);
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
    // The stream of the transport file that was sent: a device that
    // took the Sender's ID and still listens to another group has not
    // done it. A key the patch gives itself was compared above.
    if let Some(sdp) = sdp_of(asked) {
        let legs = sdp_legs(sdp);
        let have_legs = got
            .get("transport_params")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        let explicit = |n: usize, k: &str| {
            asked
                .get("transport_params")
                .and_then(|p| p.get(n))
                .and_then(|l| l.get(k))
                .is_some()
        };
        if have_legs.is_empty() && !legs.is_empty() {
            differ(
                "transport_params".into(),
                &Value::String(stream_words(sdp)),
                got.get("transport_params"),
            );
        }
        let paths = paths(&legs, have_legs, sdp);
        for (n, have) in have_legs.iter().enumerate() {
            let mut want = |k: &str, want: Value| {
                differ(format!("transport_params[{n}].{k}"), &want, have.get(k));
            };
            let on = have.get("rtp_enabled").and_then(Value::as_bool);
            let own = explicit(n, "rtp_enabled");
            let Some(leg) = paths[n] else {
                // A leg the stream has no path for is off (IS-05,
                // "Behaviour - RTP Transport Type"): one that is on
                // still plays something else.
                if on == Some(true) && !own {
                    want("rtp_enabled", Value::Bool(false));
                }
                continue;
            };
            for k in STREAM_KEYS {
                if explicit(n, k) {
                    continue;
                }
                if let Some(v) = leg.differs(k, have.get(k), sdp) {
                    want(k, v);
                }
            }
            if on == Some(false) && !own {
                want("rtp_enabled", Value::Bool(true));
            }
        }
        // The file the device shows, when it shows one that reads.
        let theirs = got
            .get("transport_file")
            .and_then(|f| f.get("data"))
            .and_then(Value::as_str);
        if let Some(theirs) = theirs {
            let their_legs = sdp_legs(theirs);
            // (A device may show only the path it plays.)
            if !their_legs.iter().all(|l| legs.contains(l)) {
                differ(
                    "transport_file".into(),
                    &Value::String(stream_words(sdp)),
                    Some(&Value::String(stream_words(theirs))),
                );
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_shown_of_a_sender_is_read_from_its_own_text() {
        let id: Uuid = "11111111-1111-4111-8111-111111111111".parse().unwrap();
        let device: Uuid = "22222222-2222-4222-8222-222222222222".parse().unwrap();
        let from: IpAddr = "192.0.2.5".parse().unwrap();
        let all = |_: IpAddr| true;
        let text = format!(
            r#"{{"id":"{id}","device_id":"{device}","label":"x","manifest_href":"http://192.0.2.7/sdp"}}"#
        );
        let shown = Shown::read(id, &text, "Mic 1", Some("Stagebox A"), from, &all).unwrap();
        assert_eq!((shown.sender, shown.device), (id, device));
        assert_eq!(shown.to_string(), "\"Mic 1\" on \"Stagebox A\"");
        // Another resource's text under this ID, or none: nothing shown.
        assert_eq!(Shown::read(device, &text, "Mic 1", None, from, &all), None);
        assert_eq!(Shown::read(id, "[]", "Mic 1", None, from, &all), None);
        // No Device held: its label is empty, and that differs from one.
        let bare = Shown::read(id, &text, "Mic 1", None, from, &all).unwrap();
        assert_ne!(bare, shown);
    }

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
        let d = |t: &str| digest(t, 1024);
        assert!(d("{}").is_some());
        assert_eq!(
            d(r#"{"a":1,"B":"FE80::1","activation":{"mode":null}}"#),
            d(r#"{"activation":{"mode":"activate_immediate"},"B":"fe80::1","a":1.0}"#),
        );
        for other in [
            r#"{"a":2}"#,
            r#"{"a":"1"}"#,
            r#"{"b":1}"#,
            r#"{"a":[1]}"#,
            r#"{"a":true}"#,
            r#"{"a":null}"#,
            r#"{"a":1,"b":null}"#,
        ] {
            assert_ne!(d(r#"{"a":1}"#), d(other), "{other}");
        }
        assert_ne!(d(r#"{"a":["bc","d"]}"#), d(r#"{"a":["b","cd"]}"#));
        assert_ne!(d(r#"{"a":[[1],2]}"#), d(r#"{"a":[[1,2]]}"#));
        assert_eq!(digest(r#"{"a":1}"#, 4), None, "over the limit");
        assert_eq!(d("x"), None, "not JSON");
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
