// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

#![doc = include_str!("../README.md")]
#![no_std]
#![forbid(unsafe_code)]
extern crate alloc;
#[cfg(any(test, feature = "std"))]
extern crate std;

mod access;
mod authz;
mod base;
mod block;
mod context;
pub mod controls;
mod device;
pub mod firmware;
mod handle;
mod locks;
/// One trait per class of the model, for a device author to implement, and
/// one dispatch function per class.
#[rustfmt::skip]
#[allow(deprecated, unused_variables, clippy::all)]
pub mod generated;
mod managers;
mod object;
mod session;
mod setup;
mod subscriptions;
#[cfg(feature = "test-support")]
pub mod testing;
mod time;
mod tree;

pub use access::{is_read, method_access, Access, Need, Role};
pub use authz::{
    Authorizer, AuthzRequest, Decision, Grant, Principal, PrincipalKind, Refusal, RoleAuthorizer,
    Via,
};
pub use base::MAX_TEXT_LEN;
pub use base::{AgentBase, WorkerBase};
pub use block::Block;
pub use context::{Context, RaisedEvent, RefusedCommand, SessionId};
pub use device::{Admitted, Device};
pub use firmware::{FirmwareHost, FirmwareManager};
pub use handle::{AddError, Handle};
pub use managers::{DeviceManager, DeviceManagerHook, SubscriptionManager};
pub use object::{ClassDispatch, Object};
pub use setup::{DeviceInfo, Limits};
pub use subscriptions::Datagram;
pub use time::{DeviceClock, DeviceTimeManager, MediaClockManager};
pub use tree::Tree;

/// The object model (`anyway-control-model`): class descriptions, method,
/// property and event IDs, and the data types methods take and return.
pub use anyway_control_model as model;
/// The OCP.1 wire protocol (`anyway-control-ocp1`): encoding and decoding values
/// and PDUs.
pub use anyway_control_ocp1 as ocp1;

/// What [`impl_object!`], [`impl_worker!`] and [`impl_agent!`] expand to
/// name; not part of the API.
#[doc(hidden)]
pub mod __private {
    pub use crate::base::{owner, path, set_label, set_latency, set_property};
    pub use alloc::string::String;
    pub use alloc::vec::Vec;
    pub use anyway_control_model::{oca_agent, oca_worker, ClassInfo, MethodId, OcaStatus};
}

/// Device-side rules that neither the model nor the wire-format notes
/// settle, one entry per rule; do not present them as settled.
pub const PROVISIONAL: &[&str] = &[
    "an ID shared by a deprecated and a current method name answers in the current form",
    "a call giving exactly the parameters a method takes, with leftover bytes after them, is BadFormat; so is a parameter whose bytes do not decode (cut short, not UTF-8, an enum value the model does not list), while a parameter with no byte of it left is ParameterError (missing)",
    "parameters beyond those a method takes are ignored",
    "a call claiming more parameters than the typed inputs, with no bytes after them, is ParameterError (every OCP.1 value takes at least one byte)",
    "responses and notifications sent by a controller are ignored",
    "a PDU of an undefined type (above 5) is ignored before any other check of its header",
    "the root block's role is empty (AES70-1-2024 8.3.1 reserves the empty Role for the root block, without saying outright that the root block has it); Device::add and add_at refuse an empty role for any other object with AddError::EmptyRole",
    "Device::add and add_at refuse a role another member of the block has (AddError::RoleInUse; AES70-1-2024 8.3.1 says roles should be unique within a block), unless Limits::unique_roles is off; roles are compared as stored, cut to the text limit",
    "the device manager's role is \"DeviceManager\"",
    "the device manager's name in GetManagers is \"DeviceManager\"",
    "a manager added at its fixed object number is a member of no block",
    "the root block is object 100 (ROOT_BLOCK_ONO): the model does not give its number",
    "object numbers below 4096 (FIRST_FREE_ONO) are reserved, and the device's own objects start there: the model does not give the number",
    "a command PDU whose responses, with what is already queued for the session, would pass max_queued_bytes closes the session; its remaining commands are not executed",
    "GetOcaVersion answers 3: the model gives no number for its edition",
    "OcaManufacturer holds the manufacturer's name",
    "OcaProduct holds the model as name and model ID, the version as revision level and the manufacturer as brand name",
    "every other field of OcaManufacturer and OcaProduct is empty or zero",
    "GetDeviceRole answers an empty string until a DeviceManagerHook accepts a role",
    "GetMessage answers an empty string until a DeviceManagerHook accepts a message",
    "GetResetCause answers PowerOn until the device sets another with DeviceManager::set_reset_cause; the model gives ResetCause no change event, so a change raises nothing",
    "GetOperationalState answers NormalOperation with no details until the device sets another with DeviceManager::set_operational_state",
    "set_operational_state keeps the generic state and the details as the device gives them, without checking the details; PropertyChanged for property 3.17 is raised when either differs from the one held",
    "the subscription manager is always present at object 4",
    "the subscription manager's role is \"SubscriptionManager\"",
    "the subscription manager's name in GetManagers is \"SubscriptionManager\"",
    "a subscription is held per session, emitter, event and style, whatever its delivery mode: adding it again with another mode or destination moves it",
    "an old-style subscription (AddSubscription, AddPropertyChangeSubscription) keeps the subscriber method and context and is notified with PDU type 2",
    "a new-style subscription (the 2 forms) is notified with PDU type 5",
    "a property-change subscription is one on event 1.1 filtered to one property ID",
    "an event is delivered to every matching subscription, including those of the session whose command raised it",
    "a session subscribed to one event in both styles gets a notification in each",
    "a plain and a property-change subscription of one session matching one change each deliver",
    "each notification is sent as a PDU of its own",
    "an old-style notification (PDU type 2) has parameter count 2: the context and the event",
    "Normal-mode notifications go over the subscribing session, and a Normal subscription with a destination address is refused with NotImplemented; Lightweight ones, once the transport sends datagrams (Device::set_lightweight), go as one UDP datagram each to the Ocp1IPNetworkAddress given (an OcaString address then a u16 port; the null address, or an empty blob, means the subscriber), are refused NotImplemented without, BadFormat for a destination that does not decode, ParameterError for port 0 or a null address with no peer address, and PermissionDenied for any address but its own to a session that may not administer the device (its own address keeps its IPv6 scope); at most Limits::max_queued_bytes of datagrams wait, the rest are dropped and counted",
    "subscribing to an object that does not exist is BadONo",
    "adding a subscription the session already holds (same event, property filter and style; for the old style the same subscriber method) twice is OK and delivers once, except through AddPropertyChangeSubscription2 (3.13) and its list (3.14), whose identical subscription answers InvalidRequest (the model says so there and not for AddSubscription2)",
    "adding an old-style subscription the session already holds takes the new context",
    "removing a subscription that does not exist, or one on an object that does not exist, is OK",
    "the delivery mode and destination given to a removal are ignored",
    "DisableNotifications stops the notifications of every session, not the caller's alone, and raises NotificationsDisabled (3.1) from the subscription manager; with notifications off already it does nothing",
    "ReEnableNotifications, from any session, turns notifications on again and raises SynchronizeState (3.2) with the numbers of the objects that raised events meanwhile (ascending, each once, subscribed to or not); with notifications on it does nothing",
    "events of the subscription manager itself are delivered while notifications are off",
    "notifications raised while notifications are off are dropped, not held for later: only the emitter is noted for SynchronizeState",
    "when the session that turned notifications off ends, they are turned on as ReEnableNotifications would",
    "the subscription manager's State property (3.1) raises no PropertyChanged when notifications are turned off or on",
    "a subscription past max_subscriptions_per_session is BufferOverflow",
    "GetMaximumSubscriberContextLength answers 4 (the model allows 0 or 4)",
    "a subscriber context longer than 4 bytes, in AddSubscription (3.1) or AddPropertyChangeSubscription (3.5), the only methods that carry one, is ParameterOutOfRange (the model names no status for it)",
    "the subscription manager's methods called by the device's own code (no session) are InvalidRequest",
    "AddSubscription2List answers one status per event and the call OK",
    "AddSubscription2List with a refused delivery mode or destination refuses the whole call",
    "the property-change list methods pair Emitters and Properties by position; lists of different lengths are ParameterError",
    "AddPropertyChangeSubscription2List (3.14) answers OK with one status per pair in ResultStatuses (an output by a generator override; the model has an input): OK, InvalidRequest for an identical subscription held already or earlier in the list, BadONo, BufferOverflow; pairs before a failing one stay added",
    "a command PDU's responses are queued before the notifications its commands caused",
    "events raised by a command that then fails are still delivered",
    "a response PDU that does not encode is replaced by one answering every command DeviceError",
    "a command PDU's events not delivered early are delivered at the end of the PDU, to the subscriptions held then: a subscription removed later in the same PDU gets nothing",
    "an event that no subscription matches when it is raised is dropped at once: a subscription added later in the same PDU does not get it",
    "when the events a command PDU has raised and not yet delivered take more than max_queued_bytes (their data plus a fixed size each), the responses so far are queued as a response PDU of their own, then those events are delivered, and the PDU runs on, its later commands answered in a later response PDU",
    "an early delivery that closes the commanding session stops its PDU: its remaining commands are not executed",
    "subscribing to an event ID that the emitter's class does not define is accepted (it never delivers)",
    "notification PDUs count towards max_queued_bytes as responses do: a session whose queue would pass it is closed and its queue freed",
    "closing a session, by disconnect or otherwise, removes its subscriptions",
    "a session has no heartbeat, and never times out, until its controller sends a keep-alive",
    "the controller's latest keep-alive sets the interval",
    "a well-formed keep-alive of interval 0 (either form) turns the session's heartbeat off and does not close the session; AES70-3-2024 gives zero no meaning",
    "after one interval with nothing queued for a session, the device queues a keep-alive of its own",
    "the device's keep-alive is in the form (seconds or milliseconds) and value of the controller's latest one",
    "the device's keep-alives count towards max_queued_bytes as responses do",
    "a session on which no PDU (of any type) has been received for three keep-alive intervals is closed",
    "a time earlier than one given before counts as the latest time given: no time passed",
    "a heartbeat deadline that would pass u64::MAX milliseconds never falls due",
    "a keep-alive of interval 0 is accepted with any non-zero protocol version",
    "a lock belongs to the session that set it",
    "the holder's commands are never refused for its own lock",
    "while LockNoReadWrite is held, every command on that object from another session answers Locked, except 1.1, 1.2, 1.5 and 1.7",
    "while LockNoWrite is held, another session's commands whose method name (the model's current name for the ID as called) starts with Get pass; the rest answer Locked",
    "under another session's lock, a method ID the object's class does not define answers BadMethod, not Locked",
    "locking an object another session has locked answers Locked",
    "locking an object that is not lockable answers NotImplemented",
    "objects the device author adds are lockable unless Device::set_lockable turns it off",
    "every manager and the root block start lockable (the model says all concrete managers are, and AES70-2-2024 clause B.3.1 lets only read-only objects answer False to GetLockable); Device::set_lockable(ono, false) opts out",
    "a lock on the device manager (object 1) applies to every other object as a lock on that object would, for the other sessions (AES70-1-2024 clause 26 rules 10 and 11); locks on the other objects are neither changed nor lifted by it",
    "turning lockable off ends a lock in force on that object",
    "a session holding a lock that has received nothing for Limits::lock_silence_ms (default 300 s; None turns the rule off) has its locks released and their end announced, its session left open (AES70-1-2024 clause 26 rule 9)",
    "Unlock by a session that does not hold the lock answers Locked",
    "unlocking an unlocked object answers OK",
    "the holder may change the lock kind",
    "locking again with the same kind is OK and changes nothing",
    "local code (Device::with) is never blocked by a lock",
    "each change of lock state raises PropertyChanged for 1.6 (LockState), including the end of a lock when its session ends",
    "a lock ends when its session ends, however the session ends",
    "a command PDU's events are delivered before the session is closed for passing max_queued_bytes, so the end of its locks is announced last",
    "subscriptions ignore locks: an object under another session's lock still takes subscriptions through the subscription manager",
    "what an object under LockNoReadWrite raises goes to the lockholder's subscriptions only (AES70-1-2024 clause 26 rule 5: only the lockholder reads it, and a notification is a read), every event of it and not property changes alone; a LockNoReadWrite on the device manager does so for every object (rule 10), and an object's own lock by another session then leaves nobody to be sent it (rule 11); the change of the lock state itself (property 1.6) is sent to every subscriber, as any session may call GetLockState; the last change of each property that was withheld is sent, after the change of the lock state, to each session it was withheld from as soon as the locks let that session read the object again (so a subscription to one property's changes, which is sent no lock state, still learns the value); a later change of that property takes its place, or ends it, also when that change is sent to nobody (notifications are off, nobody is subscribed to it then, or its value does not encode), so that an old value is never sent as the latest; at most 1,024 such changes and 64 KiB of them are kept, and past that the value is learnt by reading; an event that is not a property change is not sent later; the subscription manager's own events are withheld by no lock; LockNoWrite withholds nothing; the lock in force when the notifications are queued decides, which is after every command of the PDU that raised them",
    "a worker or agent in no block (the root block) answers owner 0",
    "a worker or agent in no block has empty role and object-number paths",
    "a path runs from the root block's member down to the object; the root block is not in it",
    "a worker whose WorkerBase has no latency answers NotImplemented to GetLatency and SetLatency",
    "a negative or non-finite latency is ParameterOutOfRange",
    "a set to the value a property already has answers OK and raises no PropertyChanged",
    "a ready-made control refuses NaN and the infinities for a float kind with ParameterOutOfRange",
    "a ready-made sensor's set_reading with a non-finite value keeps the old reading and raises nothing",
    "the ready-made sensors' reading state is always Valid",
    "a ready-made sensor's reading outside its range is clamped to it",
    "OcaSwitch GetPosition answers min 0 and max the number of names less one (0 with no names)",
    "an OcaSwitch position at or beyond the number of names is ParameterOutOfRange",
    "an OcaSwitch name index at or beyond the number of names is ParameterOutOfRange",
    "OcaSwitch SetPositionNames with another number of names than the switch has is ParameterOutOfRange",
    "OcaBitstringActuator SetSetting with another number of bits is ParameterOutOfRange",
    "a bit number at or beyond the number of bits (OcaBitstringActuator GetBit and SetBit, OcaBitstringSensor GetBit) is ParameterOutOfRange",
    "OcaBitstringSensor GetBit (an OcaUint8 in the model) answers 1 for a set bit and 0 for a clear one",
    "a ready-made control refuses a string, position name or bitstring longer than its u16 wire length with ParameterOutOfRange",
    "a ready-made control's constructor cuts a string, position name or bitstring to the 65535 characters, names or bits a wire length allows",
    "WorkerBase::new and AgentBase::new cut a label to its first 255 bytes, at a character boundary",
    "SetLabel refuses a label longer than 255 bytes with ParameterOutOfRange",
    "text the device holds (identity, roles, labels) is at most 255 bytes: local code's longer text is cut at a character boundary; SetLabel and SetDeviceName over the network refuse longer text with ParameterOutOfRange",
    "with a DeviceManagerHook set, SetDeviceRole, SetUserInventoryCode and SetMessage refuse text longer than 255 bytes with ParameterOutOfRange before the hook is asked; without one they answer NotImplemented, whatever the length",
    "GetUserInventoryCode and GetLoggingEnabled answer NotImplemented until a DeviceManagerHook accepts a value",
    "the deprecated AES70-2-2018 device manager getters answer from DeviceInfo and the operational state: GetModelDescription (manufacturer, model, version), GetModelGUID (organization_id and model_code, reserved byte 0), GetDeviceRevisionID (version), GetState (Operational, Initializing, Updating or Error by the generic operational state; Disabled in place of Operational, or besides the others, once a hook has set Enabled to false), GetEnabled (true until a DeviceManagerHook accepts another value)",
    "GetMembersRecursive (3.6) answers in the 2024 form (OcaBlockMember list), not the 2018 one (OcaObjectSearchResult list): the model gives both the one method ID and the request tells a device nothing about which form the controller expects",
    "a DeviceManagerHook answer of Err(OK), or text longer than 255 bytes, is answered DeviceError and nothing is kept (the text is not cut)",
    "SetResetKey answers NotImplemented, with or without a DeviceManagerHook",
    "a case-insensitive string comparison (OcaStringComparisonType) compares the Unicode lowercase forms of both strings",
    "a block search's class filter matches objects of the class it names and of every class derived from it (whose class ID it begins)",
    "a block search result field that the ResultFlags do not ask for is sent empty or zero",
    "a block search result's label is always empty: the block cannot read another object's label",
    "a block search result's container path lists the blocks holding the object, from the root block's member down to the object's own block; the root block is not in it",
    "FindActionObjectsByRoleRecursive lists depth first, each block before its members",
    "FindActionObjectsByRolePath compares each role exactly, case-sensitive",
    "an empty role path finds nothing",
    "a block search that would find more than 65535 results answers BufferOverflow",
    "Device::add and add_at raise PropertyChanged for ActionObjects (3.2) on the block added to, the value its whole new member list, once for all the adds since it was last announced, at the device's next call that can queue output (transmit, receive, handle_timeout, with, disconnect or a session closing, set_lockable ending a lock)",
    "a block with more than 65535 members raises nothing when its member list is announced; that counts as one dropped event",
    "when max_sessions sessions are open, a new one takes the place of the session without a heartbeat that has been silent longest, if that is at least min_idle_evict_ms; otherwise it is refused",
    "a session whose keep-alive interval is longer than Limits::max_trusted_keep_alive_ms (default 60_000 ms) counts as one without a heartbeat for that rule, its heartbeat and its own timeout running as announced: a well-behaved controller with a longer interval (two minutes, say) loses its seat to a newcomer in a full table once it is the longest silent of those sessions and has been silent at least min_idle_evict_ms; raise max_trusted_keep_alive_ms to keep such controllers",
    "a read-only session (Access::ReadOnly) is answered PermissionDenied, before the lock check and before any object code runs, for every method that is not a read; a read is a method whose model name (the current name for the ID as called) starts with Get, OcaBlock's Find methods and FetchCurrentParameterData (AES70-2-2024 Annex E, clause E.7), OcaSubscriptionManager's Add and Remove subscription methods (every form) and OcaLog's OpenRetrievalSession, RetrieveRecords and CloseRetrievalSession; every other method, a method the class does not define included, is a write (AES70-1-2024 clause 25 leaves access control to the application)",
    "an object can open a method to read-only sessions, or close one, through Object::method_access; every ready-made object keeps the rule of method_access",
    "every method has a Need: Read when is_read; Operate for an actuator's own writes (OcaSwitch's position names and enable flags and the filters' SetSampleRate excepted) and the writes method_access lists (preset recall but not ApplyParameterData, matrix crosspoint, media transport routing by one rule in every model, recorder transport controls, ramps); the lock methods Operate on a class that has an Operate method and Administer on any other; Administer for everything else, a method the class does not define included",
    "roles: a viewer meets Read, an operator Read and Operate, an admin every need; Access::ReadOnly is a viewer and Access::Full an admin",
    "every command from a session is put to the device's Authorizer (by default RoleAuthorizer: the session's role meets the method's need) before the lock check and before any object code runs; a refusal answers PermissionDenied or Locked, or NotImplemented for a method the host chooses not to have (AES70-2-2024 B.3.0: a method not required of a class is present and answers NotImplemented)",
    "a session whose role is Viewer counts against Limits::read_only_seats; an operator or admin does not",
    "read-only sessions hold at most Limits::read_only_seats of the session table (max_read_only_sessions, by default half of max_sessions rounded down); a read-only newcomer past it, or one arriving at a full table, may take the place of a read-only session only, under the idle rule, and is refused otherwise",
    "with the session table full, a full newcomer takes the place of a read-only session while any is open (the idle one silent longest, else the one silent longest, lowest id on a tie, whatever its heartbeat), and of a full session, by the idle rule, only when none is",
    "Device::set_access or set_role releases a session's locks (announcing their end) and turns notifications it turned off on again when its new role loses Need::Administer or Need::Operate that the old one met; its subscriptions stay",
    "Limits::admin_seats seats are kept for admin sessions: while fewer such admins than that are open, any other newcomer sees the table as full that many seats early, less those admins open, and is admitted only under the rules of a full table; one seat is kept by default, and never the last seat; the admins they are kept for are those whose grant is assigned (Grant::assigned: a decision about that peer), is from a loopback address or has no address, so an Admin role every peer gets by default neither takes a kept seat nor counts as an admin open",
    "one address holds at most Limits::max_sessions_per_address sessions (4 by default; None: no limit), counted by the address of the session's grant, an IPv4-mapped address as its IPv4 address, loopback and a grant with no address not counted; a newcomer from an address at its limit takes the place of that address's own session without a trusted heartbeat that has been silent longest, if silent at least min_idle_evict_ms, and is refused otherwise; several addresses on one host cannot be told from several hosts, so such a host holds the limit once for each: with IPv4 addresses up to every seat not kept for an admin, which only knowing who the peers are closes",
    "one key (the one a session's grant proved) holds at most Limits::max_sessions_per_key sessions (4 by default; None: no limit), whatever its role and addresses and with no exception; a newcomer of a key at its limit takes only the place of that key's own idle session, and is refused otherwise; a grant that is assigned is spared the limits of its address and of its IPv6 /64, not this one",
    "the addresses of one IPv6 /64 (its first 64 bits; link-local addresses are one /64) hold together at most Limits::max_sessions_per_ipv6_subnet sessions (None, the default: max_sessions less a quarter of it, 12 of 16, so it grows with the table; at least 1; Some(usize::MAX): no limit), since a host can give itself any number of addresses in its subnet; a site whose controllers are all in one /64 therefore gets three quarters of max_sessions unless it sets this limit or a larger table; a newcomer from a /64 at its limit takes only the place of a session of that /64, by the same rule, and is refused otherwise; an IPv4 address, loopback and a grant with no address are in no /64",
    "a session the device ends itself (evicted for a newcomer, silent for three of its heartbeat's intervals, malformed data, a queue it does not read) leaves last words for its transport to write before closing (Device::take_last_words): an Exception notification for each event it held a Normal new-style subscription to, type CancelledByDevice (1, one byte), TryAgain true, an empty blob, at most 56 to a PDU; a Lightweight subscription's Exception notification goes as a datagram to its destination however the session ended, also when its connection is simply gone; an old-style subscription ends unannounced; a subscription the controller removes is not announced; the last words waiting are bounded by max_queued_bytes and max_sessions, the oldest dropped first",
    "no object is removed at run time (the device has no call that removes one, and OcaBlock's DeleteMember is not implemented), so no Exception notification of type ObjectDeleted (2) is ever sent; a way to remove an object must send one to each of its subscribers, and forget the changes a lock withheld of it",
    "Limits::small() is the device core's minimum: 8 sessions, 4 read-only seats, 256 subscriptions per session, 64 KiB queued per session, one admin seat",
    "the firmware manager's update runs StartUpdateProcess, BeginActiveImageUpdate, AddImageData (consecutive IDs from the first given, each chunk 1 to max_chunk bytes, 8 KiB by default), VerifyImage, EndActiveImageUpdate, EndUpdateProcess; a step out of that order is InvalidRequest, a new StartUpdateProcess from the same session abandons an open process, a step from another session is InvalidRequest, the process is abandoned when its session closes, every step but GetComponentVersions answers Locked while the host's lock is on and NotImplemented for a hosted program, and BeginPassiveComponentUpdate answers NotImplemented",
    "the firmware image header is AWFW, header version 1, model code, component, version, body length and SHA-256 of the body, 60 bytes big-endian; component 1 is the main image; VerifyImage is ProcessingFailed before the host is asked unless the header reads, its model code is the host's, its component is the one begun and the bytes written are the header and the body length it states, and a chunk past that length is ParameterOutOfRange",
    "a ready-made AudioLevelSensor raises PropertyChanged at most once per 100 ms, carrying the peak held since the last one; its law is Peak",
    "a preamp switch mutes the channel's own send before a pad or phantom change and saves the change before answering, and never unmutes: the host unmutes once the ramp or the relay has settled; a failed save switches it back and answers DeviceError; the preamp's mute and its low cut's on/off are saved before answering, its gain and the low cut's frequency and order lazily; the low cut's on/off needs Operate, like its frequency",
    "phantom power is changed only by a session's call, on or off, and while the device lock is on only by the session that holds it, with the switch's role (normal lock rules: every other session, and every session while the unit itself holds the lock, is answered Locked); it is turned on otherwise only by PreampSwitch::restore_after_power_loss, and the device's own code is answered PermissionDenied",
    "a preamp gain takes the hardware's step and raises PropertyChanged with the value taken whenever it differs from the value asked for; it is saved lazily",
    "FilterClassical's SetMultiple mask bits are 0 frequency, 1 passband, 2 shape, 3 order, 4 parameter; one value out of range refuses the whole call",
    "a ready-made CounterSetAgent raises nothing when its counters change",
    "the DeviceTimeManager's SetDeviceTime answers NotImplemented: the device time follows its source",
];
