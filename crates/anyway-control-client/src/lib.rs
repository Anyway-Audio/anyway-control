// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![doc = include_str!("../README.md")]
#![no_std]
#![forbid(unsafe_code)]
extern crate alloc;
#[cfg(any(test, feature = "std"))]
extern crate std;

mod call;
mod classes;
mod connection;
mod error;
pub mod generic;
/// A call builder per method, a proxy per class and typed notification
/// readers, for every class of the model.
#[rustfmt::skip]
#[allow(deprecated, clippy::all)]
pub mod generated;
mod identity;
#[cfg(feature = "json")]
pub mod json;
mod limits;
pub mod mirror;
mod proxy;
pub mod reconnect;
pub mod role_path;
pub mod session;
mod subscribe;
mod version;

pub use call::Call;
pub use classes::{resolve_class, Resolved};
pub use connection::{Answer, CommandId, Connection, Event, Notification, Token};
pub use error::{CloseReason, Error, Refusal};
pub use identity::{Identity, IdentityAnswer, IdentityRead, IdentityReader};
pub use limits::Limits;
#[cfg(feature = "test-support")]
pub use proxy::CallCase;
pub use proxy::{Caller, Proxy, Subscriber, TypedEvent};
pub use subscribe::{property_changed, Style};
pub use version::{DeviceVersion, VersionRead, VersionReader};

/// The object model (`anyway-control-model`): class descriptions, method,
/// property and event IDs, and the data types methods take and return.
pub use anyway_control_model as model;
/// The OCP.1 wire protocol (`anyway-control-ocp1`): encoding and decoding values
/// and PDUs.
pub use anyway_control_ocp1 as ocp1;

/// Controller-side rules that neither the model nor the wire-format notes
/// settle, one entry per rule; do not present them as settled.
pub const PROVISIONAL: &[&str] = &[
    "one command per PDU",
    "commands from a device are ignored",
    "an old-style notification's context is ignored",
    "the controller's keep-alive interval is 1 s",
    "three silent intervals mean the device is gone",
    "a whole PDU of any type counts as hearing from the device",
    "a command's timeout runs from when it goes on the wire, not from when it is queued",
    "a keep-alive interval of 0 sends no keep-alive and never closes for silence",
    "a command, subscribe or write whose PDU would take the bytes not yet transmitted past max_output_bytes is OutputFull and queues nothing; keep-alives are queued regardless, and three keep-alive intervals over the limit close with Limit(\"output bytes\"), never without keep-alives",
    "a command, subscribe or write whose PDU alone is larger than max_output_bytes is PduTooLarge, for good, and queues nothing; the mirror ends such work as if the device had refused it (a read Unreadable(PduTooLarge), a write WriteFailed, a member or manager list unread and the mirror truncated)",
    "the first subscribe uses AddSubscription2 (3.8) with delivery mode Normal and an empty destination, unless the connection was told (Connection::assume_version) that the device's subscription manager is older than class version 3, the version that has AddSubscription2 (the marks of AES70-2-2024 Annex A): then it uses AddSubscription (3.1)",
    "a subscribe answered NotImplemented or BadMethod switches the connection to the old style for good and is repeated with AddSubscription (3.1); an old-style subscribe sent first on the word of the device's version and refused so switches to the new style for good, the same way; a style is switched once",
    "an old-style subscribe names subscriber method 1.1 of object 0, an empty context, delivery mode Normal and an empty destination",
    "the caller sees one answer per subscribe or unsubscribe, carrying the final result",
    "unsubscribe uses the removal of the subscription's style (3.9 or 3.2)",
    "a notification for an (emitter, event) with no user is dropped and counted",
    "past max_subscriptions (65,536) pairs a subscribe of a new pair is Busy",
    "the style is settled by the first subscribe answered OK or refused NotImplemented or BadMethod; other failures leave it unsettled, and so does the device's version, which only chooses the style tried first",
    "once the new style has been answered OK, a refusal does not switch styles",
    "a pair has at most one subscription command on the wire; requests made meanwhile wait for it, then are applied together as one command for their net effect, or none when the device already holds what they ask for",
    "a subscribe made while the pair's subscribe is on the wire, with nothing waiting before it, gets that command's outcome",
    "an unsubscribe that waited on a subscribe that failed is OK",
    "a removal serving several waiting requests gives its result to the last unsubscribe among them, OK to the others",
    "a removal that cannot be queued leaves the device holding the subscription, with no users",
    "subscribe and unsubscribe are Busy only for capacity: max_subscriptions, max_pending_events (counting the requests waiting) and the command queue",
    "a subscription command's answer parameters are not kept",
    "after a subscribe or a removal times out, the controller's table can disagree with the device until the connection closes",
    "a failed removal still forgets the pair",
    "closing forgets every subscription",
    "the mirror emits ObjectAdded and ObjectRemoved only once Live or during a recovery; objects found during the first sync are read from objects() when Live comes",
    "past max_changes the mirror's feed drops new Property changes and queues one Overflow until it is taken; other changes are queued up to twice max_changes, then dropped, except State, Identity, Truncated, Ended and WriteFailed, which are always queued, and Object, which waits apart: one per object while unread, not counted in max_changes, up to max_objects of them, then dropped with an Overflow",
    "when the connection's subscription limit is reached the mirror does not wait: a block it cannot subscribe is still walked, a watch it cannot subscribe leaves the object unwatched (with Change::Object each time once Live), and the mirror is truncated",
    "the mirror reads a watched object's values only once its subscribe has been answered",
    "a subscribe the device refuses leaves the object not followed and, once Live, gives Change::Object; a watched object keeps watched, its values read once, and a later watch tries the subscribe again",
    "the mirror has at most 32 of its own commands started at once",
    "a label never fails and never delays the tree: the mirror reads each object's label, when its class has one (by name, the nearest Label with a getter: OcaWorker 2.3, OcaAgent 2.1), only once Live, after all other work, at most 4 at once; each label read that changes the entry gives Change::Object; a refusal by status (BadONo included) or an answer past max_value_bytes leaves it None and truncates nothing; after a label read times out no more are asked on that connection and what was known is kept; a label PropertyChanged from any object held updates it",
    "an exception notification of PropertyChanged (Notification2 with the exception flag) changes no value the mirror holds, the property it concerns being unknown; it gives Change::Exception, once while one for the object waits unread, and the object is no longer followed, its values Stale",
    "after an exception ended a subscription of the mirror's it subscribes again, unless TryAgain is false: every one ended in one round, 1 s later, then after waits doubling to 60 s while the device refuses, from 1 s again once 60 s pass without an ended or refused one; exception data that does not decode does not forbid it",
    "the mirror subscribes to the subscription manager's NotificationsDisabled and SynchronizeState before it reads anything, and goes without when the device refuses; from the first until the second every value is Stale, a value read meanwhile too; then the objects listed (all, for a list that does not decode) are read again and the others' values are Current without a read, except during a recovery, when all are read; a SynchronizeState with no NotificationsDisabled before it only has the objects listed read again",
    "a PropertyChanged from any object but the subscription manager 1 s or more after NotificationsDisabled means that notifications are back without a SynchronizeState: every watched value and member list is read again",
    "a watched object whose read the device refuses as Locked is under another controller's LockNoReadWrite (AES70-1-2024 clause 26 rules 5 and 10; its own lock or the device manager's): Mirror::locked_by_another is true, Change::Locked says so, every value the mirror holds of it is Stale (never Current, the device sending this controller none of its changes), a value never read is Unreadable(Status(Locked)), and what an earlier read found unreadable stays as it was; the first read of it answered afterwards, by any getter but the four a device answers under any lock (GetClassIdentification, GetLockable, GetRole, GetLockState), ends that and every value is read again; a change of a watched object's lock state (property 1.6) has the object read again at once, a change of the watched device manager's every watched object; with neither watched the lock and its end are found by the slow re-reads, which also read a value Unreadable(Status(Locked)); a change the device sends of such an object also says that the lock has ended (Change::Locked false, the values read again, then the change), once: a device then found to refuse the reads still, so one that sends changes under a lock, is not believed again for that object; the lockholder's own mirror sees none of this",
    "while Live with no other work waiting the mirror reads each watched value it holds that can change (not a role, an owner, a serial number and the like) again every MirrorLimits::recheck_ms (10 min), one at a time and at least 5 s apart, so at most twelve a minute; it announces only a value that differs, and keeps the value when the read times out",
    "a block's members are read again whenever it becomes followed",
    "a subscribe, a block's member list or the manager list of the mirror's that times out is sent again once; a subscribe timing out again counts as a refusal",
    "a block's member list or the manager list the mirror cannot read (refused, not decoding, or timed out twice) truncates the mirror; the block keeps the list it had, with members_read false, and once Live gives Change::Object",
    "a watch of an object already watched and followed reads again its properties left Unreadable by Timeout or Closed, not those the device refused or that did not decode",
    "the mirror builds an object's property entries when it is first watched and drops them when it is unwatched; max_total_bytes counts, per object, twice its map entry (B-tree nodes can be half empty), its class ID, role and label (each as its heap block) and place in a list, and while watched its property entries and the heap its stored values and limits hold (a whole Value per list, struct, grid or map item and two words per heap block), not their wire bytes",
    "an object a block lists while another block holds it stays with the first owner, and moves to the listing block when the owner lets it go",
    "the mirror gives no Change::Object during a sync: the reader reads objects() when Live comes, and a recovery gives one, before its Live, for each object whose followed or members_read ended different from before the loss or whose role or owner changed",
    "the mirror has at most one write per property on the connection and one value waiting; a newer value replaces the waiting one, and a value equal to the one in flight drops it",
    "at most max_changes properties have a write waiting or in flight, a WriteFailed not yet taken from the feed counting as one, past which set() of another property is Busy; while max_changes WriteFailed changes wait, set() of any property is Busy",
    "after a write is answered OK the mirror reads a watched property back once, unless the object is followed and a notification of the property carrying the value written came between sending the write and its answer",
    "a write whose object is removed ends with WriteFailed carrying UnknownObject",
    "a write the connection refuses as OutputFull ends with WriteFailed carrying OutputFull; the mirror's other commands refused so wait in its queue for its next turn",
    "State(Lost) stands for every Current value becoming Stale and nothing followed; writes in flight or waiting then fail with WriteFailed, carrying Closed(Transport) when the loss came through connection_lost(), the reason given when it came through connection_lost_with()",
    "a recovery keeps an object's entry when the same number has the same class ID, re-reads every role (and, once Live, every label), and gives Property, Identity and Object changes only for what differs; State(Live) after it means every watched value is Current again",
    "the mirror does no work on a connection while it is not started or Lost: watch, unwatch and watch_all only record what is wanted, and the next sync or recovery carries it out",
    "each Connection has a process-unique id; the mirror works only on the connection it was last started on: handle() given another connection does nothing and returns false, set() is NotLive, and watch, unwatch and watch_all only record what is wanted",
    "a recovery removes managers the device no longer lists or lists with another class ID",
    "during a recovery identity() shows the identity read before until the re-read is complete",
    "a watch of an object whose class ID changed across a recovery is dropped with the old object",
    "the device's version is three reads, sent together: GetOcaVersion (3.1) of the device manager and GetClassIdentification (1.1) of the device manager and of the subscription manager; a read that fails for any reason leaves its part unknown, and an unknown part decides nothing",
    "the mirror reads the device's version before anything else on each connection (a sync or a recovery): until all three reads have ended it sends no other command of its own and starts no subscription, then it tells the connection and reads the identity as that version has it; a device manager older than class version 3 is not asked GetProduct or GetManufacturer and is read with GetModelDescription at once; a device that answers none of the reads is mirrored as one of unknown version; a device that never answers them delays the sync by one command timeout",
    "a device that says it is newer than the client's model (DeviceVersion::is_newer) is treated as one of the model's version: the client reads and writes only what its model has",
];
