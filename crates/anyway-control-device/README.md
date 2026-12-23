# anyway-control-device

The device side of AES70 (OCA), in Rust: what a device maker writes so that
AES70 controllers can find a device's objects, read and set them, subscribe to
their changes and lock them. It is `no_std` (with `alloc`) and builds on
`anyway-control-model` (the generated object model) and `anyway-control-ocp1` (the OCP.1 wire
protocol). It has no networking of its own: the tokio adapters that serve a
device over TCP, or over any byte stream, are in `anyway-control-net`.

This crate is early: read "What is not there
yet" before relying on it.

## A device in twenty lines

Two channels, each a block holding a gain and a mute, served on port 65000.
Local code changes an object through `Device::with`, which hands it a
`Context`, so that subscribed controllers are told of the change.

```rust
use anyway_control_device::controls::{Gain, Mute};
use anyway_control_device::{Block, Device, DeviceInfo, Limits};

// DeviceInfo and Limits are #[non_exhaustive]: start from Default and
// set fields.
let mut info = DeviceInfo::default();
info.model = "Virtual Amp".into();
info.manufacturer = "Example Audio".into();
info.name = "Amp 1".into();
let mut device = Device::new(info, Limits::default());
let mut gains = Vec::new();
for channel in ["Ch 1", "Ch 2"] {
    let block = device.add(device.root(), channel, Block::new())?;
    gains.push(device.add(block, "Gain", Gain::new("Gain", -80.0..=12.0, 0.0))?);
    device.add(block, "Mute", Mute::new("Mute", false))?;
}
device.with(gains[0], |gain, cx| gain.set(cx, -6.0)).expect("in range");

# Ok::<(), anyway_control_device::AddError>(())
```

To serve this device over TCP, hand it to `anyway_control_net::device::Server` (or
the `ServerBuilder` for several listeners); the served example is in the
`anyway-control-net` README, where it is tested.

The `virtual-amp` example is this device with a level sensor per channel
whose reading is a slow sine plus the channel's gain in dB (so a cut lowers
it), at the bottom of its range when muted, updated ten times a second through
a `DeviceHandle`:
`cargo run -p anyway-control-net --features device --example virtual-amp` (port
65000; `--port N` for another). `scripts/device-check.sh` starts it and
drives it with AES70py as the controller.

## Writing your own object

For each class of the model, `generated` has a trait (`OcaRoot`,
`OcaWorker`, `OcaActuator`, `OcaGain`, ...), each extending its parent
class's trait. Each method of the class is a function taking a `Context` and
the method's inputs and returning its outputs (`()`, one value, or a tuple) or
an `OcaStatus`; every function answers `NotImplemented` until you write it.
To make a type an object:

1. implement the class's trait and each of its ancestors' (an empty `impl`
   keeps the defaults); `impl_worker!` implements `OcaWorker` from a
   `WorkerBase` field (enabled, label, latency, owner, path), `impl_agent!`
   `OcaAgent` from an `AgentBase`;
2. write `impl_object!(Type, TraitName, CLASS_INFO)`, which makes it an
   `Object` dispatched through the class's generated dispatch function;
3. call `cx.property_changed(property_id, &new_value)` whenever a property
   changes, from a controller's call or from your own code: the device
   compares nothing and guesses nothing. (`cx.event` raises any other
   event.)

The model's IDs and data types come from `anyway-control-model` and the wire encoding
from `anyway-control-ocp1`; the crate re-exports them as `anyway_control_device::model` and
`anyway_control_device::ocp1`, so anyway-control-device is the only dependency an object needs.

```rust
use anyway_control_device::generated::{OcaActuator, OcaGain, OcaRoot};
use anyway_control_device::model::{oca_gain, OcaDB, OcaStatus};
use anyway_control_device::{impl_object, impl_worker, Context, Device, DeviceInfo, Limits, WorkerBase};

/// A gain that only takes whole decibels.
struct Stepped {
    base: WorkerBase,
    db: OcaDB,
}

impl OcaRoot for Stepped {}
impl_worker!(Stepped, base);
impl OcaActuator for Stepped {}

impl OcaGain for Stepped {
    fn get_gain(&mut self, _cx: &mut Context<'_>) -> Result<(OcaDB, OcaDB, OcaDB), OcaStatus> {
        Ok((self.db, -80.0, 12.0))
    }

    fn set_gain(&mut self, cx: &mut Context<'_>, db: OcaDB) -> Result<(), OcaStatus> {
        if !(-80.0..=12.0).contains(&db) || db.fract() != 0.0 {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        if db != self.db {
            self.db = db;
            cx.property_changed(oca_gain::PROP_GAIN, &db);
        }
        Ok(())
    }
}

impl_object!(Stepped, OcaGain, anyway_control_device::model::OCA_GAIN);

let mut device = Device::new(DeviceInfo::default(), Limits::default());
let gain = device.add(device.root(), "Gain", Stepped { base: WorkerBase::new("Main"), db: 0.0 })?;
assert_eq!(device.with(gain, |g, cx| g.set_gain(cx, -6.5)), Err(OcaStatus::ParameterOutOfRange));
assert_eq!(device.with(gain, |g, cx| g.set_gain(cx, -6.0)), Ok(()));
assert_eq!(device.with(gain, |g, _| g.db), -6.0);
# Ok::<(), anyway_control_device::AddError>(())
```

A method whose last input has no fixed layout (class-specific construction
parameters, for example) takes `rest_count` and `rest`, the parameter count
and bytes from that input on. A method named like a different method of an
ancestor class gets the class name appended
(`OcaMediaClock.GetLockState` is `get_lock_state_media_clock`). Old method
names that share an ID with a renamed method get no function of their own.

## Saving or refusing the device name

The device manager (object 1) is built in, and `add_at` will not replace
it. To decide its settable items yourself, set a `DeviceManagerHook` on
it: `SetDeviceName`, `SetDeviceRole`, `SetUserInventoryCode`,
`SetEnabled`, `SetMessage` and `SetLoggingEnabled` ask the hook first,
from a controller or from local code. `Ok(value)` keeps `value` (which
may differ from the one asked for) and announces it when it changed;
`Err(status)` answers the controller `status` and keeps and announces
nothing. A hook answering `Err(OK)`, or returning text longer than 255
bytes, is a mistake: the controller is answered `DeviceError` and nothing
is kept (long text is not cut).

A lock is checked first: when another session has locked the manager, the
command answers `Locked` and the hook is not asked. Text past 255 bytes is
refused with `ParameterOutOfRange` before the hook is asked, for every
text item once a hook is set, even one whose method you left to its
default. Apart from that, each method you do not write answers as without
a hook: the name is accepted, the other items answer `NotImplemented`. A
device that never had a hook behaves exactly as before; after
`clear_hook` the values kept so far are still answered.

Not covered: `SetResetKey` answers `NotImplemented`, with or without a
hook. It is a security item and waits for the standard's text.
`ClearResetCause` and `ApplyPatch` are actions, not settings, and are not
covered either.

**What a hook must not do.** It runs while the device handles a command,
on the one thread or task that owns the device (in `anyway-control-net`, the server
task serving every connection). It must return quickly: no
blocking I/O (no file writes, no network), no sleeping, no waiting on a
lock that other code may hold while it calls the device. It must not call
back into the device: waiting on `DeviceHandle::with` from inside the hook
deadlocks, because that job is queued for the task that is running the
hook. Decide from what the hook holds in memory, hand the accepted value
to a task of your own (over a channel, as below) to save, and return.

```rust
use anyway_control_device::generated::OcaDeviceManager;
use anyway_control_device::model::{OcaStatus, OcaString};
use anyway_control_device::{Device, DeviceInfo, DeviceManagerHook, Limits, SessionId};
use std::sync::mpsc;

/// Checks a new name and hands it to the task that saves the settings.
struct Rename {
    to_save: mpsc::Sender<String>,
}

impl DeviceManagerHook for Rename {
    fn set_device_name(
        &mut self,
        _from: Option<SessionId>,
        name: OcaString,
    ) -> Result<OcaString, OcaStatus> {
        if name.trim().is_empty() {
            return Err(OcaStatus::ParameterOutOfRange);
        }
        // Queue the save and return at once; the writer is gone: refuse.
        self.to_save
            .send(name.clone())
            .map_err(|_| OcaStatus::ProcessingFailed)?;
        Ok(name)
    }
}

let (to_save, saved) = mpsc::channel();
let mut info = DeviceInfo::default();
info.name = "Amp 1".into();
let mut device = Device::new(info, Limits::default());
let dm = device.device_manager();
device.with(dm, |m, _| m.set_hook(Rename { to_save }));
// Local code goes through the hook too (with no session).
assert_eq!(device.with(dm, |m, cx| m.set_device_name(cx, " ".into())), Err(OcaStatus::ParameterOutOfRange));
assert_eq!(device.with(dm, |m, cx| m.set_device_name(cx, "Stage Left".into())), Ok(()));
assert_eq!(device.with(dm, |m, cx| m.get_device_name(cx)), Ok("Stage Left".into()));
// Your own task (thread) receives the names and writes the settings file.
assert_eq!(saved.try_recv().as_deref(), Ok("Stage Left"));
```

## Read-only sessions

Each session has an access level, `Access::Full` or `Access::ReadOnly`.
`Device::connect(now)` opens a full session, as always;
`Device::connect_with(now, Access::ReadOnly)` opens a read-only one, and
`Device::set_access` raises or lowers a session while it is open (a
pairing approved, a controller demoted). A read-only session is answered
`PermissionDenied` (status 15) for every method that is not a read, the
session staying open; the check comes before the lock check and before any
object code runs, so it covers the root methods, the managers, the
ready-made objects and your own alike. Local code (`Device::with`, hooks
with no session) is never checked.

The rule is deny by default (`anyway_control_device::is_read`): a read is a method
whose model name starts with `Get`, one of `OcaBlock`'s `Find` methods
or its `FetchCurrentParameterData` (AES70-2-2024 Annex E, clause E.7),
`OcaSubscriptionManager`'s add and remove subscription methods (the
caller's own subscriptions; notifications go over the session itself
only), or `OcaLog`'s record retrieval. Everything else is a write,
including every lock method, `DisableNotifications` and
`ReEnableNotifications` (they act on the whole device), and any method a
later model adds.

**Needs and roles** (Provisional, a first cut). Every method has a `Need`:
`Read` (the reads above), `Operate` (everyday show changes) or
`Administer` (everything else). `method_access(class, method)` gives it.
An actuator's own writes are `Operate`, except `OcaSwitch`'s position
names and enable flags and the filters' `SetSampleRate`. So are:
`OcaBlock`'s recalls (`ApplyParamSet`, `ApplyParamDataset`; not
`ApplyParameterData`, whose data can reach any member's settings),
`OcaMatrix.SetCurrentXY`, `OcaMediaRecorderPlayer`'s open, close, play,
stop, record, position and play option, and `OcaRamper`'s ramp settings.
Media transport follows one rule in every model (the older
`OcaMediaTransportNetwork` and stream network classes and the newer
application and session agent): routing is `Operate` (adding, deleting,
connecting and disconnecting a connector, endpoint or connection, its
channel or pin map, its connection parameters, starting and stopping it),
configuration is `Administer` (coding, stream modes, alignment, timing,
names, network settings). The lock methods are `Operate` on a class that
has an `Operate` method, so an operator may lock and unlock what it may
operate, and `Administer` on any other (a block's recall counts, a
manager has none). Every other write is `Administer`: labels and names,
structure, the managers, and any method nobody sorted. A method that
runs other methods (`OcaMatrix`'s proxy and `ExecuteMethod`, command
sets, tasks) is `Administer` until it is built; when it is, each inner
call must pass the authorizer with the caller's grant. A `Role` meets
needs: `Viewer` reads, `Operator` reads and operates, `Admin` does
everything. `Access::ReadOnly` is a viewer and `Access::Full` an admin, so
the two levels above are two of the three roles. An object of an
extension class sorts its own methods with `Object::method_access` (by
default `method_access` for its class). `tests/access_table.txt` lists
every method of every class with its need, and `tests/access.rs` fails
when the rule and the list differ, so a new method is classified on
purpose.

**Who a session is.** A session holds a `Grant`: a `Principal` (its
`PrincipalKind`, `Local` or `Anonymous` today, with `Paired`,
`SiteMember`, `Engine` and `Token` reserved; a key fingerprint, zero
today; a name), its `Role`, the `Via` it came by (`Tcp`, `WebSocket`,
`Local`, `Other`; `Tls`, `WebSocketTls` and `Nmos` reserved) and the
peer's address. `Device::connect_as(now, grant)` opens one;
`connect_with(now, access)` is that with an anonymous principal.
`Device::grant`, `Device::role` and `Device::set_role` read and change it.
A viewer takes a read-only seat; an operator or admin a full one.

**The hook.** Every command from a session is put to the device's
`Authorizer` with an `AuthzRequest` (the session, its grant, the target,
its class, the method and its need) before the lock check and before any
object code runs. `Decision::Deny(Refusal::PermissionDenied)` or
`Deny(Refusal::Locked)` answers the command with that status and nothing
runs, and `Deny(Refusal::NotImplemented)` does the same for a method the
host chooses not to have (AES70-2-2024 B.3.0); `Authorizer::observe` is told every decision (to log them). The
default, `RoleAuthorizer`, allows what the role meets: with today's grants
it decides exactly as the read-only rule did (`tests/authz.rs` checks it
for every method of the table). `Device::set_authorizer` replaces it (a
device lock, a host's own roles).

Read-only sessions hold at most `Limits::read_only_seats()` seats
(`Limits::max_read_only_sessions`; by default half of `max_sessions`): a
read-only newcomer past it, or one arriving at a full table, may only take
the place of an idle read-only session, never a full one. A full newcomer
at a full table takes the place of a read-only session while any is open
(an idle one first, else the one silent longest, whatever its heartbeat),
and of an idle full session only when none is. So read-only peers can
neither keep a full controller out nor make one full controller cost
another its seat. With `max_sessions` of 1 the default share is 0: every
read-only session is refused.

AES70-1-2024 (clause 25, Note 2) leaves access control to the application;
`PermissionDenied` is the model's own status. Who is read-only is the
server's choice: `anyway-control-net` asks an access policy for each connection
(`ServerBuilder::access_policy`, `network_access`); by default every
session is full, so nothing changes for a device that sets nothing.

## What is in the crate

- `Device`: the object tree and the controllers' sessions, with no networking
  of its own: bytes and a millisecond clock in, bytes out. It answers the
  `OcaRoot` methods of every object itself, locks included, and holds the root
  block (object 100), a `DeviceManager` (1) filled in from `DeviceInfo` and a
  `SubscriptionManager` (4); a `DeviceManagerHook` set on the device manager
  decides its settable items. `Block` is a ready-made block that lists its
  members and finds them by role and by role path (not by label).
- Subscriptions in the old style (PDU type 2, with subscriber method and
  context) and the new style (PDU type 5); events are sent to every matching
  subscription after the responses of the command that raised them.
- Keep-alives: once a controller sends one, the device sends its own after an
  interval with nothing sent, and closes the session after three intervals with
  nothing received.
- Locks: a lock belongs to the session that set it and ends with it. Objects
  you add are lockable, and so are the root block and the managers.
  `Device::set_lockable` changes that. A lock on
  the device manager (object 1) locks the whole device for other sessions.
- Access levels: `Access`, `Device::connect_with`, `Device::set_access`,
  `is_read`, `Object::method_access` (see "Read-only sessions"); needs,
  roles, grants and the hook: `Need`, `Role`, `Principal`, `Via`, `Grant`,
  `Authorizer`, `RoleAuthorizer`, `Device::connect_as`,
  `Device::set_authorizer`.
- `controls`: ready-made `Gain`, `Mute`, `Polarity`, `Delay`, `Switch`,
  `LevelSensor` and the basic actuators and sensors (`BooleanActuator`,
  `Int8Actuator` ... `Float64Sensor`, `StringActuator`, `BitstringSensor`,
  ...). Each keeps its own state, refuses values outside its range with
  `ParameterOutOfRange`, and raises `PropertyChanged` on every change,
  whether a controller or local code made it.
- `WorkerBase` and `impl_worker!`, `AgentBase` and `impl_agent!`: the
  properties every worker or agent has.
- Serving it is `anyway-control-net`'s job (`anyway_control_net::device`): `Server` binds a
  port for a `Device`; `Server::run` serves it, one session per connection,
  and keeps its time with or without traffic; a `DeviceHandle` runs local code
  on the device from other tasks. Objects are `Send`. Adds coalesce per
  output: the server runs every `with` call already queued (up to 256 a turn)
  before it writes, so the member list of a watched block is announced once
  for the adds of all of them; a loop that awaits each `with` before making
  the next gives an output, and an announcement, per add, so make a bulk add
  in one `with`.
- `testing::Peer` (feature `test-support`): a scripted controller for tests.

## Limits

What peers can make the device hold is bounded by `Limits`: sessions open at
once (default 16), the largest PDU accepted (`anyway_control_ocp1::DEFAULT_MAX_PDU_LEN`),
subscriptions per session (4096) and bytes queued for a session that is not
reading (1 MiB; past it the session is closed). Bytes that do not frame, or a
PDU that does not decode, close the session. A hostile-session test
(`tests/hostile.rs`) feeds 20,000 damaged sessions to a device beside a
well-behaved one and checks that nothing panics, that the well-behaved session
is still answered, that no session makes the device's memory peak pass twice
the largest PDU plus the queue limit, and that once each damaged session is
gone, and the device name and labels it may have changed are put back, the
device holds no more memory than before.

When all `max_sessions` seats are taken, a newcomer takes the place of the
session without a heartbeat that has been silent longest, if that is at least
`min_idle_evict_ms` (default 30 s), and is refused otherwise; a session with a
trusted heartbeat is never taken, its own three-interval timeout ends it. The
interval is the controller's to choose (up to 65535 s, or 4294967295 ms in
the millisecond form), so only a heartbeat of at most
`max_trusted_keep_alive_ms` (default 60 s) shields its session: one that
announced longer counts, for this rule, as having none. Over TCP a peer can
so hold a seat without sending anything for three of its own intervals, at
most 3 minutes by default, and longer only while seats are free. That also
holds for a well-behaved controller: one whose interval is over the limit
(two minutes, say) loses its seat to a newcomer in a full table once it is
the longest silent of the untrusted sessions and has been silent at least
`min_idle_evict_ms`, though it keeps to its interval. Raise
`max_trusted_keep_alive_ms` to keep such controllers.

What a controller sets is kept after its session ends, though: it can leave up
to 255 bytes in every label and in the device name, and 65535 characters
in each string setting.

## What is not there yet

- No network announcement (mDNS / DNS-SD) in this crate: `anyway-control-discovery`
  (feature `server`) announces a device that `anyway-control-net`
  serves, as the `virtual-amp` example does.
- No UDP and no WebSocket: OCP.1 over TCP, or any byte stream, only (in
  `anyway-control-net`).
- No TLS and no secure sessions; a read-only access level per session
  ("Read-only sessions"), not yet tied to any identity.
- Read against the text of AES70-1, -2 and -3 (2024) by its authors, with no
  conformance claimed. It follows the class model and
  the wire-format notes. Where they leave a rule open, the crate makes a
  choice and lists it in `PROVISIONAL` (below); those are the rules that may
  change.
- Checked against one controller only (AES70py, by `scripts/device-check.sh`);
  not yet against AES70 Explorer, other controllers or real devices. No
  outside body has tested or certified it.
- A 2018-era controller calling `GetMembersRecursive` (3.6) gets the 2024
  list (`OcaBlockMember`), not the 2018 one (`OcaObjectSearchResult`): the
  model reuses the method ID with another result type and a request carries
  nothing to tell the two apart, so the device does not guess. The
  controller side uses `GetActionObjects` (3.5), which has one form.
- Status codes the device never returns: `ProcessingFailed`,
  `PartiallySucceeded` (the model has the subscription lists answer `OK`
  with a status per item), `Timeout` (no method here has a timeout),
  `OutOfMemory`, `Busy` and
  `ProtocolVersionError` (any non-zero protocol version is accepted). The
  model gives each only a one-line meaning, not the cases, so none is
  guessed. `BufferOverflow` also answers a session's subscription limit.
- Classes other than the ready-made ones answer `NotImplemented` until you
  implement them.

## Changes in 0.1.0-alpha.7

Additions only: nothing changes for a device that
opens its sessions with `Device::connect`.

- Access levels per session (see "Read-only sessions"): `Access`
  (`Full`, `ReadOnly`; `#[non_exhaustive]`), `Device::connect_with`,
  `Device::set_access`, `Device::access`, `Device::read_only_sessions_open`,
  `is_read` and `method_access`, and a defaulted trait method
  `Object::method_access` (a type that also implements another trait
  with a method of that name must name the trait at the call). A read-only session is answered `PermissionDenied` (15) for
  every method that is not a read. Provisional.
- New `Limits::max_read_only_sessions` (default `None`: half of
  `max_sessions`) and `Limits::read_only_seats()`; `Limits` is
  `#[non_exhaustive]`, so the field breaks no caller. A full newcomer at a
  full table now takes the place of a read-only session while any is open;
  with only full sessions, as before. Provisional.
- `OcaBlock.FetchCurrentParameterData` is a read (AES70-2-2024 Annex E,
  clause E.7: it uploads a block's parameter values to the controller).
- `testing::Peer::connect_with` (feature `test-support`).

## Changes in 0.1.0-alpha.6

Released 2026-12-16. Breaking, in the API: `AddError::EmptyRole` (see the
entry on the root block's role below). Breaking, in behaviour: the entries marked so.

- New `Limits::max_trusted_keep_alive_ms` (default 60_000): a session whose
  controller announced a longer keep-alive interval counts as one without a
  heartbeat for the idle rule of a full session table, so it can be evicted
  for a newcomer once it has been silent longest and at least
  `min_idle_evict_ms`. Before, any heartbeat shielded its session, and a
  controller announcing 65535 s could hold a seat silently for some 54 h.
  Nothing changes on the wire, nor while seats are free. `Limits` is
  `#[non_exhaustive]`, so the new field breaks no caller. Provisional.
- **Behaviour change:** the managers and the root block are now
  lockable from the start (AES70-2-2024 B.3.1 lets only read-only objects
  say they are not), and a lock on the device manager locks every other
  object for other sessions, leaving their own locks as they were
  (AES70-1-2024 clause 26 rules 10 and 11). Before, the root block and every
  manager answered `NotImplemented` to a lock (the model says all concrete
  managers are lockable). A device that relied on the old default calls
  `Device::set_lockable(ono, false)`.
  Provisional.
- **Behaviour change:** an old-style subscription (`AddSubscription` 3.1, `AddPropertyChangeSubscription` 3.5) with a subscriber context over 4 bytes is refused with `ParameterOutOfRange` (the limit was 255), and `GetMaximumSubscriberContextLength` answers 4 (was 255). The model allows no context or at most four bytes, and says arbitrary lengths were allowed in 2015 only. Provisional.
- **Behaviour change:** `AddPropertyChangeSubscription2List` (3.14) answers
  `OK` with one status per pair (it added all or none, and failed with the
  first bad status); a pair that fails (unknown object, session limit) no
  longer undoes the pairs before it. A subscription identical to one held
  (same emitter, property, delivery mode and destination) is reported
  `InvalidRequest` in the list and by `AddPropertyChangeSubscription2`
  (3.13), as the model says; both answered `OK` before. `AddSubscription2`
  and its list are unchanged (the model has no such rule for them).
  Provisional.
- **Behaviour change:** `DisableNotifications` and `ReEnableNotifications`
  now act on the whole device, as the model says: while notifications are off
  no subscriber gets any (the subscription manager's own events excepted),
  `NotificationsDisabled` (3.1) is raised when they go off, and
  `SynchronizeState` (3.2) with the numbers of the objects that raised events
  meanwhile when they come on, by `ReEnableNotifications` from any session or
  automatically when the session that turned them off ends. They acted on the
  calling session only, and raised nothing. The `State` property raises no
  `PropertyChanged`. Provisional.
- **2018 controllers:** the deprecated device manager methods that
  AES70-2-2018 (B.4.3) required now answer real values instead of
  `NotImplemented`: `GetModelDescription`, `GetModelGUID`,
  `GetDeviceRevisionID`, `GetState` and `GetEnabled` (true until a hook sets
  otherwise; `SetEnabled` stays the hook's). New `DeviceInfo` fields
  `organization_id` and `model_code` (`DeviceInfo` is `#[non_exhaustive]`:
  not a break) fill `GetModelGUID` and the manufacturer's organization ID in
  `GetManufacturer` (zeros before). `GetMembersRecursive` (3.6) still
  answers in the 2024 form: see "What is not there yet". Provisional.
- **Behaviour change:** the root block's role is now empty, not `"Root"`:
  AES70-1-2024 8.3.1 reserves the empty Role for the root block. A
  controller that looked for the role `"Root"` must look at object 100
  instead. **Breaking:** `AddError` is not
  `#[non_exhaustive]` and has a new variant, `EmptyRole`: `Device::add` and
  `add_at` refuse an empty role for any other object (the reserved value),
  and a `match` on `AddError` without a wildcard no longer compiles.
  Provisional.
- `DeviceManager::set_operational_state`: its documentation says what
  happens to details longer than 65,535 bytes (held, not sent:
  `GetOperationalState` answers `DeviceError`).

## Changes in 0.1.0-alpha.5

- **Breaking: the `tokio` feature and module `tcp` are gone; `serve_tcp`,
  `Server` and `DeviceHandle` are `aes70_net::device::...` with the same
  signatures.** The crate has no tokio dependency or dev-dependency any more.
  The `virtual-amp` example moved to `aes70-net`:
  `cargo run -p aes70-net --features device --example virtual-amp`. See
  "Moving from 0.1.0-alpha.4" in the `aes70-net` README.
- `Device::connect` returns `Option<Admitted>` (was
  `Option<SessionId>`): `Admitted::session` is the new session and
  `Admitted::evicted` the session closed to make room for it, whose
  transport is to be closed. Breaking: callers add `.session` (or
  `.map(|a| a.session)`). `Admitted` is `#[non_exhaustive]`.
- New `Limits::min_idle_evict_ms` (default 30_000) and the idle rule for a
  full session table: with `max_sessions` open, a new session takes the
  place of the session without a heartbeat (no keep-alive, or one of zero)
  that has been silent longest, lowest id on a tie, if that is at least
  `min_idle_evict_ms`; otherwise it is refused. The evicted session is
  closed as `Device::disconnect` closes one (queue dropped, subscriptions
  removed, locks released and announced). A session with a heartbeat is
  never evicted (since changed: see "Changes in 0.1.0-alpha.6"). Before, a full table refused every newcomer, and a session
  that never sent a keep-alive held its seat for ever. Provisional.
- New `Device::sessions_open()`: how many sessions are open.
- New `DeviceManager::set_operational_state`: the device's own code sets
  the state `GetOperationalState` answers; subscribers to property 3.17 are
  told when the generic state or the details change. Provisional.
- The crate declares Rust 1.82.

## Changes in 0.1.0-alpha.4

- `DeviceInfo` and `Limits` are `#[non_exhaustive]`: their fields stay
  public, but outside this crate they are built from `Default` with fields
  set one by one (`let mut info = DeviceInfo::default(); info.name =
  "Amp 1".into();`), not as struct literals (not even with
  `..Default::default()`), so a field added later is not a breaking
  change. Breaking for code that builds them with a literal.
- The TCP server runs every `DeviceHandle::with` call
  already queued, up to 256 a turn, before it writes (it ran one per turn),
  and the job queue holds 256 calls (was 16): adds from many `with` calls
  queued together share one member announcement per output (1,000 adds
  from 1,000 calls queued at once: 8 notifications, not hundreds). A loop
  that awaits each `with` before the next still announces per add: make a
  bulk add in one `with`. No API change.
- Adding objects to a block a session watches no longer
  announces the whole member list on every add. The device marks the block
  and sends one `ActionObjects` (3.2) change carrying the list as it then
  is at its next call that can queue output: `transmit`, `receive`
  (before each PDU), `handle_timeout`, `with`, `disconnect` or a session
  closing, `set_lockable` ending a lock. So n adds in a row cost one
  notification of n entries, not n growing lists. A subscriber whose queue
  the announcement overflows is now closed at that later call (`is_open`
  right after the adds still reads true), and a `transmit` for one session
  can close another; check `is_open` after `transmit` (the TCP server
  does, and closes the socket). A block too long to list (over 65535
  members) counts one dropped event per announcement, not one per add.
- New `DeviceManagerHook`, set with `DeviceManager::set_hook` (and
  removed with `DeviceManager::clear_hook`), lets the device maker accept,
  change or refuse `SetDeviceName`, `SetDeviceRole`,
  `SetUserInventoryCode`, `SetEnabled`, `SetMessage` and
  `SetLoggingEnabled`, from controllers and local code alike: the
  controller receives the hook's refusal status, and subscribers get
  `PropertyChanged` only for an accepted value that differs from the one
  held. A lock is checked before the hook. A hook answer of `Err(OK)`, or
  text over 255 bytes, is answered `DeviceError` and keeps nothing. With a
  hook, the other items work: `GetDeviceRole` and `GetMessage` answer the
  value kept (empty before), `GetUserInventoryCode` and
  `GetLoggingEnabled` answer `NotImplemented` until a value is accepted
  (`GetEnabled` answers `true`). The role, like the name, has a
  `set_device_role_granted` form that is told the caller's grant.
  `SetResetKey` is deliberately not covered. The hook runs on the device's
  task and must return quickly and never call back into the device (see
  "Saving or refusing the device name" in the aes70-device README). A
  device that never had a hook behaves exactly as before.
  `DeviceManager`'s `Debug` output now lists these items and whether a hook
  is set.

## Rust version

Rust 1.95, the workspace's `rust-version` (every Anyway repository uses
the same one). `scripts/msrv.sh` checks the crate on 1.95.0.
The crate has no tokio: the adapters that need tokio are in
`anyway-control-net`.

## Provisional rules

`anyway_control_device::PROVISIONAL` lists the device-side rules that neither the model
nor the wire-format notes settle, one line each:

- an ID shared by a deprecated and a current method name answers in the current form
- a call giving exactly the parameters a method takes, with leftover bytes after them, is BadFormat; so is a parameter whose bytes do not decode (cut short, not UTF-8, an enum value the model does not list), while a parameter with no byte of it left is ParameterError (missing)
- parameters beyond those a method takes are ignored
- a call claiming more parameters than the typed inputs, with no bytes after them, is ParameterError (every OCP.1 value takes at least one byte)
- responses and notifications sent by a controller are ignored
- a PDU of an undefined type (above 5) is ignored before any other check of its header
- the root block's role is empty (AES70-1-2024 8.3.1 reserves the empty Role for the root block, without saying outright that the root block has it); Device::add and add_at refuse an empty role for any other object with AddError::EmptyRole
- Device::add and add_at refuse a role another member of the block has (AddError::RoleInUse; AES70-1-2024 8.3.1 says roles should be unique within a block), unless Limits::unique_roles is off; roles are compared as stored, cut to the text limit
- the device manager's role is "DeviceManager"
- the device manager's name in GetManagers is "DeviceManager"
- a manager added at its fixed object number is a member of no block
- the root block is object 100 (ROOT_BLOCK_ONO): the model does not give its number
- object numbers below 4096 (FIRST_FREE_ONO) are reserved, and the device's own objects start there: the model does not give the number
- a command PDU whose responses, with what is already queued for the session, would pass max_queued_bytes closes the session; its remaining commands are not executed
- GetOcaVersion answers 3: the model gives no number for its edition
- OcaManufacturer holds the manufacturer's name
- OcaProduct holds the model as name and model ID, the version as revision level and the manufacturer as brand name
- every other field of OcaManufacturer and OcaProduct is empty or zero
- GetDeviceRole answers an empty string until a DeviceManagerHook accepts a role
- GetMessage answers an empty string until a DeviceManagerHook accepts a message
- GetResetCause answers PowerOn until the device sets another with DeviceManager::set_reset_cause; the model gives ResetCause no change event, so a change raises nothing
- GetOperationalState answers NormalOperation with no details until the device sets another with DeviceManager::set_operational_state
- set_operational_state keeps the generic state and the details as the device gives them, without checking the details; PropertyChanged for property 3.17 is raised when either differs from the one held
- the subscription manager is always present at object 4
- the subscription manager's role is "SubscriptionManager"
- the subscription manager's name in GetManagers is "SubscriptionManager"
- a subscription is held per session, emitter, event and style, whatever its delivery mode: adding it again with another mode or destination moves it
- an old-style subscription (AddSubscription, AddPropertyChangeSubscription) keeps the subscriber method and context and is notified with PDU type 2
- a new-style subscription (the 2 forms) is notified with PDU type 5
- a property-change subscription is one on event 1.1 filtered to one property ID
- an event is delivered to every matching subscription, including those of the session whose command raised it
- a session subscribed to one event in both styles gets a notification in each
- a plain and a property-change subscription of one session matching one change each deliver
- each notification is sent as a PDU of its own
- an old-style notification (PDU type 2) has parameter count 2: the context and the event
- Normal-mode notifications go over the subscribing session, and a Normal subscription with a destination address is refused with NotImplemented; Lightweight ones, once the transport sends datagrams (Device::set_lightweight), go as one UDP datagram each to the Ocp1IPNetworkAddress given (an OcaString address then a u16 port; the null address, or an empty blob, means the subscriber), are refused NotImplemented without, BadFormat for a destination that does not decode, ParameterError for port 0 or a null address with no peer address, and PermissionDenied for any address but its own to a session that may not administer the device (its own address keeps its IPv6 scope); at most Limits::max_queued_bytes of datagrams wait, the rest are dropped and counted
- subscribing to an object that does not exist is BadONo
- adding a subscription the session already holds (same event, property filter and style; for the old style the same subscriber method) twice is OK and delivers once, except through AddPropertyChangeSubscription2 (3.13) and its list (3.14), whose identical subscription answers InvalidRequest (the model says so there and not for AddSubscription2)
- adding an old-style subscription the session already holds takes the new context
- removing a subscription that does not exist, or one on an object that does not exist, is OK
- the delivery mode and destination given to a removal are ignored
- DisableNotifications stops the notifications of every session, not the caller's alone, and raises NotificationsDisabled (3.1) from the subscription manager; with notifications off already it does nothing
- ReEnableNotifications, from any session, turns notifications on again and raises SynchronizeState (3.2) with the numbers of the objects that raised events meanwhile (ascending, each once, subscribed to or not); with notifications on it does nothing
- events of the subscription manager itself are delivered while notifications are off
- notifications raised while notifications are off are dropped, not held for later: only the emitter is noted for SynchronizeState
- when the session that turned notifications off ends, they are turned on as ReEnableNotifications would
- the subscription manager's State property (3.1) raises no PropertyChanged when notifications are turned off or on
- a subscription past max_subscriptions_per_session is BufferOverflow
- GetMaximumSubscriberContextLength answers 4 (the model allows 0 or 4)
- a subscriber context longer than 4 bytes, in AddSubscription (3.1) or AddPropertyChangeSubscription (3.5), the only methods that carry one, is ParameterOutOfRange (the model names no status for it)
- the subscription manager's methods called by the device's own code (no session) are InvalidRequest
- AddSubscription2List answers one status per event and the call OK
- AddSubscription2List with a refused delivery mode or destination refuses the whole call
- the property-change list methods pair Emitters and Properties by position; lists of different lengths are ParameterError
- AddPropertyChangeSubscription2List (3.14) answers OK with one status per pair in ResultStatuses (an output by a generator override; the model has an input): OK, InvalidRequest for an identical subscription held already or earlier in the list, BadONo, BufferOverflow; pairs before a failing one stay added
- a command PDU's responses are queued before the notifications its commands caused
- events raised by a command that then fails are still delivered
- a response PDU that does not encode is replaced by one answering every command DeviceError
- a command PDU's events not delivered early are delivered at the end of the PDU, to the subscriptions held then: a subscription removed later in the same PDU gets nothing
- an event that no subscription matches when it is raised is dropped at once: a subscription added later in the same PDU does not get it
- when the events a command PDU has raised and not yet delivered take more than max_queued_bytes (their data plus a fixed size each), the responses so far are queued as a response PDU of their own, then those events are delivered, and the PDU runs on, its later commands answered in a later response PDU
- an early delivery that closes the commanding session stops its PDU: its remaining commands are not executed
- subscribing to an event ID that the emitter's class does not define is accepted (it never delivers)
- notification PDUs count towards max_queued_bytes as responses do: a session whose queue would pass it is closed and its queue freed
- closing a session, by disconnect or otherwise, removes its subscriptions
- a session has no heartbeat, and never times out, until its controller sends a keep-alive
- the controller's latest keep-alive sets the interval
- a well-formed keep-alive of interval 0 (either form) turns the session's heartbeat off and does not close the session; AES70-3-2024 gives zero no meaning
- after one interval with nothing queued for a session, the device queues a keep-alive of its own
- the device's keep-alive is in the form (seconds or milliseconds) and value of the controller's latest one
- the device's keep-alives count towards max_queued_bytes as responses do
- a session on which no PDU (of any type) has been received for three keep-alive intervals is closed
- a time earlier than one given before counts as the latest time given: no time passed
- a heartbeat deadline that would pass u64::MAX milliseconds never falls due
- a keep-alive of interval 0 is accepted with any non-zero protocol version
- a lock belongs to the session that set it
- the holder's commands are never refused for its own lock
- while LockNoReadWrite is held, every command on that object from another session answers Locked, except 1.1, 1.2, 1.5 and 1.7
- while LockNoWrite is held, another session's commands whose method name (the model's current name for the ID as called) starts with Get pass; the rest answer Locked
- under another session's lock, a method ID the object's class does not define answers BadMethod, not Locked
- locking an object another session has locked answers Locked
- locking an object that is not lockable answers NotImplemented
- objects the device author adds are lockable unless Device::set_lockable turns it off
- every manager and the root block start lockable (the model says all concrete managers are, and AES70-2-2024 clause B.3.1 lets only read-only objects answer False to GetLockable); Device::set_lockable(ono, false) opts out
- a lock on the device manager (object 1) applies to every other object as a lock on that object would, for the other sessions (AES70-1-2024 clause 26 rules 10 and 11); locks on the other objects are neither changed nor lifted by it
- turning lockable off ends a lock in force on that object
- a session holding a lock that has received nothing for Limits::lock_silence_ms (default 300 s; None turns the rule off) has its locks released and their end announced, its session left open (AES70-1-2024 clause 26 rule 9)
- Unlock by a session that does not hold the lock answers Locked
- unlocking an unlocked object answers OK
- the holder may change the lock kind
- locking again with the same kind is OK and changes nothing
- local code (Device::with) is never blocked by a lock
- each change of lock state raises PropertyChanged for 1.6 (LockState), including the end of a lock when its session ends
- a lock ends when its session ends, however the session ends
- a command PDU's events are delivered before the session is closed for passing max_queued_bytes, so the end of its locks is announced last
- subscriptions ignore locks: an object under another session's lock still takes subscriptions through the subscription manager
- what an object under LockNoReadWrite raises goes to the lockholder's subscriptions only (AES70-1-2024 clause 26 rule 5: only the lockholder reads it, and a notification is a read), every event of it and not property changes alone; a LockNoReadWrite on the device manager does so for every object (rule 10), and an object's own lock by another session then leaves nobody to be sent it (rule 11); the change of the lock state itself (property 1.6) is sent to every subscriber, as any session may call GetLockState; the last change of each property that was withheld is sent, after the change of the lock state, to each session it was withheld from as soon as the locks let that session read the object again (so a subscription to one property's changes, which is sent no lock state, still learns the value); a later change of that property takes its place, or ends it, also when that change is sent to nobody (notifications are off, nobody is subscribed to it then, or its value does not encode), so that an old value is never sent as the latest; at most 1,024 such changes and 64 KiB of them are kept, and past that the value is learnt by reading; an event that is not a property change is not sent later; the subscription manager's own events are withheld by no lock; LockNoWrite withholds nothing; the lock in force when the notifications are queued decides, which is after every command of the PDU that raised them
- a worker or agent in no block (the root block) answers owner 0
- a worker or agent in no block has empty role and object-number paths
- a path runs from the root block's member down to the object; the root block is not in it
- a worker whose WorkerBase has no latency answers NotImplemented to GetLatency and SetLatency
- a negative or non-finite latency is ParameterOutOfRange
- a set to the value a property already has answers OK and raises no PropertyChanged
- a ready-made control refuses NaN and the infinities for a float kind with ParameterOutOfRange
- a ready-made sensor's set_reading with a non-finite value keeps the old reading and raises nothing
- the ready-made sensors' reading state is always Valid
- a ready-made sensor's reading outside its range is clamped to it
- OcaSwitch GetPosition answers min 0 and max the number of names less one (0 with no names)
- an OcaSwitch position at or beyond the number of names is ParameterOutOfRange
- an OcaSwitch name index at or beyond the number of names is ParameterOutOfRange
- OcaSwitch SetPositionNames with another number of names than the switch has is ParameterOutOfRange
- OcaBitstringActuator SetSetting with another number of bits is ParameterOutOfRange
- a bit number at or beyond the number of bits (OcaBitstringActuator GetBit and SetBit, OcaBitstringSensor GetBit) is ParameterOutOfRange
- OcaBitstringSensor GetBit (an OcaUint8 in the model) answers 1 for a set bit and 0 for a clear one
- a ready-made control refuses a string, position name or bitstring longer than its u16 wire length with ParameterOutOfRange
- a ready-made control's constructor cuts a string, position name or bitstring to the 65535 characters, names or bits a wire length allows
- WorkerBase::new and AgentBase::new cut a label to its first 255 bytes, at a character boundary
- SetLabel refuses a label longer than 255 bytes with ParameterOutOfRange
- text the device holds (identity, roles, labels) is at most 255 bytes: local code's longer text is cut at a character boundary; SetLabel and SetDeviceName over the network refuse longer text with ParameterOutOfRange
- with a DeviceManagerHook set, SetDeviceRole, SetUserInventoryCode and SetMessage refuse text longer than 255 bytes with ParameterOutOfRange before the hook is asked; without one they answer NotImplemented, whatever the length
- GetUserInventoryCode and GetLoggingEnabled answer NotImplemented until a DeviceManagerHook accepts a value
- the deprecated AES70-2-2018 device manager getters answer from DeviceInfo and the operational state: GetModelDescription (manufacturer, model, version), GetModelGUID (organization_id and model_code, reserved byte 0), GetDeviceRevisionID (version), GetState (Operational, Initializing, Updating or Error by the generic operational state; Disabled in place of Operational, or besides the others, once a hook has set Enabled to false), GetEnabled (true until a DeviceManagerHook accepts another value)
- GetMembersRecursive (3.6) answers in the 2024 form (OcaBlockMember list), not the 2018 one (OcaObjectSearchResult list): the model gives both the one method ID and the request tells a device nothing about which form the controller expects
- a DeviceManagerHook answer of Err(OK), or text longer than 255 bytes, is answered DeviceError and nothing is kept (the text is not cut)
- SetResetKey answers NotImplemented, with or without a DeviceManagerHook
- a case-insensitive string comparison (OcaStringComparisonType) compares the Unicode lowercase forms of both strings
- a block search's class filter matches objects of the class it names and of every class derived from it (whose class ID it begins)
- a block search result field that the ResultFlags do not ask for is sent empty or zero
- a block search result's label is always empty: the block cannot read another object's label
- a block search result's container path lists the blocks holding the object, from the root block's member down to the object's own block; the root block is not in it
- FindActionObjectsByRoleRecursive lists depth first, each block before its members
- FindActionObjectsByRolePath compares each role exactly, case-sensitive
- an empty role path finds nothing
- a block search that would find more than 65535 results answers BufferOverflow
- Device::add and add_at raise PropertyChanged for ActionObjects (3.2) on the block added to, the value its whole new member list, once for all the adds since it was last announced, at the device's next call that can queue output (transmit, receive, handle_timeout, with, disconnect or a session closing, set_lockable ending a lock)
- a block with more than 65535 members raises nothing when its member list is announced; that counts as one dropped event
- when max_sessions sessions are open, a new one takes the place of the session without a heartbeat that has been silent longest, if that is at least min_idle_evict_ms; otherwise it is refused
- a session whose keep-alive interval is longer than Limits::max_trusted_keep_alive_ms (default 60_000 ms) counts as one without a heartbeat for that rule, its heartbeat and its own timeout running as announced: a well-behaved controller with a longer interval (two minutes, say) loses its seat to a newcomer in a full table once it is the longest silent of those sessions and has been silent at least min_idle_evict_ms; raise max_trusted_keep_alive_ms to keep such controllers
- a read-only session (Access::ReadOnly) is answered PermissionDenied, before the lock check and before any object code runs, for every method that is not a read; a read is a method whose model name (the current name for the ID as called) starts with Get, OcaBlock's Find methods and FetchCurrentParameterData (AES70-2-2024 Annex E, clause E.7), OcaSubscriptionManager's Add and Remove subscription methods (every form) and OcaLog's OpenRetrievalSession, RetrieveRecords and CloseRetrievalSession; every other method, a method the class does not define included, is a write (AES70-1-2024 clause 25 leaves access control to the application)
- an object can open a method to read-only sessions, or close one, through Object::method_access; every ready-made object keeps the rule of method_access
- every method has a Need: Read when is_read; Operate for an actuator's own writes (OcaSwitch's position names and enable flags and the filters' SetSampleRate excepted) and the writes method_access lists (preset recall but not ApplyParameterData, matrix crosspoint, media transport routing by one rule in every model, recorder transport controls, ramps); the lock methods Operate on a class that has an Operate method and Administer on any other; Administer for everything else, a method the class does not define included
- roles: a viewer meets Read, an operator Read and Operate, an admin every need; Access::ReadOnly is a viewer and Access::Full an admin
- every command from a session is put to the device's Authorizer (by default RoleAuthorizer: the session's role meets the method's need) before the lock check and before any object code runs; a refusal answers PermissionDenied or Locked, or NotImplemented for a method the host chooses not to have (AES70-2-2024 B.3.0: a method not required of a class is present and answers NotImplemented)
- a session whose role is Viewer counts against Limits::read_only_seats; an operator or admin does not
- read-only sessions hold at most Limits::read_only_seats of the session table (max_read_only_sessions, by default half of max_sessions rounded down); a read-only newcomer past it, or one arriving at a full table, may take the place of a read-only session only, under the idle rule, and is refused otherwise
- with the session table full, a full newcomer takes the place of a read-only session while any is open (the idle one silent longest, else the one silent longest, lowest id on a tie, whatever its heartbeat), and of a full session, by the idle rule, only when none is
- Device::set_access or set_role releases a session's locks (announcing their end) and turns notifications it turned off on again when its new role loses Need::Administer or Need::Operate that the old one met; its subscriptions stay
- Limits::admin_seats seats are kept for admin sessions: while fewer such admins than that are open, any other newcomer sees the table as full that many seats early, less those admins open, and is admitted only under the rules of a full table; one seat is kept by default, and never the last seat; the admins they are kept for are those whose grant is assigned (Grant::assigned: a decision about that peer), is from a loopback address or has no address, so an Admin role every peer gets by default neither takes a kept seat nor counts as an admin open
- one address holds at most Limits::max_sessions_per_address sessions (4 by default; None: no limit), counted by the address of the session's grant, an IPv4-mapped address as its IPv4 address, loopback and a grant with no address not counted; a newcomer from an address at its limit takes the place of that address's own session without a trusted heartbeat that has been silent longest, if silent at least min_idle_evict_ms, and is refused otherwise; several addresses on one host cannot be told from several hosts, so such a host holds the limit once for each: with IPv4 addresses up to every seat not kept for an admin, which only knowing who the peers are closes
- one key (the one a session's grant proved) holds at most Limits::max_sessions_per_key sessions (4 by default; None: no limit), whatever its role and addresses and with no exception; a newcomer of a key at its limit takes only the place of that key's own idle session, and is refused otherwise; a grant that is assigned is spared the limits of its address and of its IPv6 /64, not this one
- the addresses of one IPv6 /64 (its first 64 bits; link-local addresses are one /64) hold together at most Limits::max_sessions_per_ipv6_subnet sessions (None, the default: max_sessions less a quarter of it, 12 of 16, so it grows with the table; at least 1; Some(usize::MAX): no limit), since a host can give itself any number of addresses in its subnet; a site whose controllers are all in one /64 therefore gets three quarters of max_sessions unless it sets this limit or a larger table; a newcomer from a /64 at its limit takes only the place of a session of that /64, by the same rule, and is refused otherwise; an IPv4 address, loopback and a grant with no address are in no /64
- a session the device ends itself (evicted for a newcomer, silent for three of its heartbeat's intervals, malformed data, a queue it does not read) leaves last words for its transport to write before closing (Device::take_last_words): an Exception notification for each event it held a Normal new-style subscription to, type CancelledByDevice (1, one byte), TryAgain true, an empty blob, at most 56 to a PDU; a Lightweight subscription's Exception notification goes as a datagram to its destination however the session ended, also when its connection is simply gone; an old-style subscription ends unannounced; a subscription the controller removes is not announced; the last words waiting are bounded by max_queued_bytes and max_sessions, the oldest dropped first
- no object is removed at run time (the device has no call that removes one, and OcaBlock's DeleteMember is not implemented), so no Exception notification of type ObjectDeleted (2) is ever sent; a way to remove an object must send one to each of its subscribers, and forget the changes a lock withheld of it
- Limits::small() is the device core's minimum: 8 sessions, 4 read-only seats, 256 subscriptions per session, 64 KiB queued per session, one admin seat
- the firmware manager's update runs StartUpdateProcess, BeginActiveImageUpdate, AddImageData (consecutive IDs from the first given, each chunk 1 to max_chunk bytes, 8 KiB by default), VerifyImage, EndActiveImageUpdate, EndUpdateProcess; a step out of that order is InvalidRequest, a new StartUpdateProcess from the same session abandons an open process, a step from another session is InvalidRequest, the process is abandoned when its session closes, every step but GetComponentVersions answers Locked while the host's lock is on and NotImplemented for a hosted program, and BeginPassiveComponentUpdate answers NotImplemented
- the firmware image header is AWFW, header version 1, model code, component, version, body length and SHA-256 of the body, 60 bytes big-endian; component 1 is the main image; VerifyImage is ProcessingFailed before the host is asked unless the header reads, its model code is the host's, its component is the one begun and the bytes written are the header and the body length it states, and a chunk past that length is ParameterOutOfRange
- a ready-made AudioLevelSensor raises PropertyChanged at most once per 100 ms, carrying the peak held since the last one; its law is Peak
- a preamp switch mutes the channel's own send before a pad or phantom change and saves the change before answering, and never unmutes: the host unmutes once the ramp or the relay has settled; a failed save switches it back and answers DeviceError; the preamp's mute and its low cut's on/off are saved before answering, its gain and the low cut's frequency and order lazily; the low cut's on/off needs Operate, like its frequency
- phantom power is changed only by a session's call, on or off, and while the device lock is on only by the session that holds it, with the switch's role (normal lock rules: every other session, and every session while the unit itself holds the lock, is answered Locked); it is turned on otherwise only by PreampSwitch::restore_after_power_loss, and the device's own code is answered PermissionDenied
- a preamp gain takes the hardware's step and raises PropertyChanged with the value taken whenever it differs from the value asked for; it is saved lazily
- FilterClassical's SetMultiple mask bits are 0 frequency, 1 passband, 2 shape, 3 order, 4 parameter; one value out of range refuses the whole call
- a ready-made CounterSetAgent raises nothing when its counters change
- the DeviceTimeManager's SetDeviceTime answers NotImplemented: the device time follows its source
