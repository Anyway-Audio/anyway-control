# anyway-control-client

The controller side of AES70 (OCA), in Rust: what a control application
uses to talk to an AES70 device. It is `no_std` (with `alloc`) and builds
on `anyway-control-model` (the generated object model) and `anyway-control-ocp1` (the OCP.1
wire protocol), which it re-exports as `anyway_control_client::model` and
`anyway_control_client::ocp1`.

This crate is early: read "What is not there"
before relying on it. The `anyway-control` command-line tool in `tools/anyway-control-cli` is built
on it.

## Four layers

1. `Connection`: one connection to one device, with no networking of its
   own: bytes and a millisecond clock in, bytes and events out. It sends
   commands, matches their answers, keeps the connection alive and holds
   the subscriptions.
2. `generated`: a typed call builder per method, a proxy per class and a
   notification reader per property and event, for every class of the
   model.
3. `generic`: the same by name, through the class tables, with dynamic
   `Value`s: read, write and call on any object whose class is known only
   at run time.
4. `mirror::Mirror`: a live local copy of a device's object tree and of
   the values someone watches, with a feed of what changed; what a
   graphical controller is built on.

The crate has no networking: `anyway-control-net` (`anyway_control_net::controller`) runs a
`Connection` (`connect_tcp`, `connect_stream`) or a `Mirror` (`mirror_tcp`,
`mirror`) over TCP or any byte stream with tokio.

## A typed call, in memory

Here a `Connection` talks to an `anyway-control-device` `Device` holding one gain,
bytes handed across by hand:

```rust
use anyway_control_client::generated::calls::oca_gain;
use anyway_control_client::{Connection, Event, Limits};
use anyway_control_device::controls::Gain;
use anyway_control_device::{Device, DeviceInfo};

let mut device = Device::new(DeviceInfo::default(), anyway_control_device::Limits::default());
let gain = device.add(device.root(), "Gain", Gain::new("Gain", -80.0..=12.0, -6.0))?;
let session = device.connect(0).expect("a free session").session;

let mut conn = Connection::new(Limits::default(), 0);
let token = conn.send(oca_gain::get_gain(gain.ono()), 0).expect("room to send");

device.receive(session, &conn.transmit(), 0);
let mut answer = Vec::new();
device.transmit(session, &mut answer);
conn.receive(&answer, 0);

let Some(Event::Answer { id, result }) = conn.poll_event() else { panic!("an answer") };
assert_eq!(id, token.id());
assert_eq!(token.finish(result), Ok((-6.0, -80.0, 12.0)));
# Ok::<(), anyway_control_device::AddError>(())
```

## A generic read

The same read by name, the answer a `Reading` of dynamic `Value`s (the
device and the byte exchange as above):

```rust
use anyway_control_client::generic;
use anyway_control_client::model::OCA_GAIN;
use anyway_control_client::ocp1::Value;
# use anyway_control_client::{Connection, Event, Limits};
# use anyway_control_device::controls::Gain;
# use anyway_control_device::{Device, DeviceInfo};
# let mut device = Device::new(DeviceInfo::default(), anyway_control_device::Limits::default());
# let gain = device.add(device.root(), "Gain", Gain::new("Gain", -80.0..=12.0, -6.0))?;
# let session = device.connect(0).expect("a free session").session;
# let mut conn = Connection::new(Limits::default(), 0);

let p = generic::property_by_name(&OCA_GAIN, "gain").expect("OcaGain has Gain");
let call = generic::read(gain.ono(), &OCA_GAIN, p).expect("Gain has a getter");
let token = conn.send(call, 0).expect("room to send");
# device.receive(session, &conn.transmit(), 0);
# let mut answer = Vec::new();
# device.transmit(session, &mut answer);
# conn.receive(&answer, 0);
let Some(Event::Answer { result, .. }) = conn.poll_event() else { panic!("an answer") };
let reading = token.finish(result).expect("the device answered OK");
assert_eq!(reading.value, Value::F32(-6.0));
assert_eq!(reading.min, Some(Value::F32(-80.0)));
# Ok::<(), anyway_control_device::AddError>(())
```

## A mirror with a waker

A graphical program runs the mirror on a tokio runtime and reads it from
its own thread; the waker asks for a redraw. That is `anyway-control-net`'s
`anyway_control_net::controller::mirror_tcp` (or `mirror`, over any stream), whose
`MirrorHandle` has `set_waker`, `take_changes`, `read` and `set`; the
example is in the `anyway-control-net` README, where it is tested. Without tokio the
same is "Driving the mirror from your own task", below.

## The connection

- `Call<R>`: a command (target, method, encoded parameters) and how to
  decode its answer as an `R`.
- `Connection::send` puts each command in a PDU of its own, response
  required, with handles counting up from 1; at most `max_outstanding` on
  the wire and the rest waiting in order, up to `max_queued_commands` and
  `max_queued_bytes` (past them `send` is `Error::Busy`). The bytes
  queued for the device and not yet taken by `transmit` are held near
  `max_output_bytes`: a command, subscribe or write whose PDU would take
  them past it is `Error::OutputFull`, nothing is queued and the
  connection stays open (a device that stops reading); one whose PDU
  alone is past it is `Error::PduTooLarge`. Only new commands are
  refused: those already waiting for a slot still go out as slots free,
  so the bytes queued can pass the limit by up to `max_queued_bytes`, and
  over TCP the task holds up to one more chunk it has taken from the
  connection but the socket has not yet taken. Keep-alives are
  queued regardless; over the limit for three keep-alive intervals the
  connection closes with `CloseReason::Limit("output bytes")`. A command not
  answered within `command_timeout_ms` ends with `Error::Timeout`; an
  answer that comes late, twice, or for a handle never sent is counted in
  `dropped_answers`.
- `Event`: each command's answer (`Token::finish` makes it typed: a status
  other than `OK` is `Error::Status`, parameters that do not decode
  `Error::Decode`), each notification (old and new style alike), and the
  close.
- Keep-alives: one when the connection is made and again after
  `keep_alive_ms` with nothing sent, in seconds when the interval is whole
  seconds and in milliseconds otherwise; three intervals with nothing
  received close the connection (`CloseReason::KeepAliveLost`).
- Closing, for any reason, fails every command still outstanding or waiting
  with `Error::Closed`, then gives one `Event::Closed`. Bytes that do not
  frame or decode close with `CloseReason::BadPdu`; more than
  `max_pending_events` events not taken close with
  `CloseReason::Limit("events")`, and more than `max_pending_event_bytes`
  of answer parameters and notification data not taken with
  `CloseReason::Limit("event bytes")`.
- `id()`: a number unique to the connection in the process; the mirror
  uses it to work only on the connection it was started on.
- `resolve_class(id)`: the class with a class ID a device reports, or,
  for one the model does not have (a maker's own subclass), its longest
  known prefix with `exact: false`; `OcaRoot` when nothing matches.
- `IdentityReader` and `IdentityRead`: the device manager reads that make
  an `Identity` (name, model, manufacturer, serial, version), falling back
  to the deprecated `GetModelDescription` (3.6) for a device that refuses
  `GetProduct` or `GetManufacturer`.

### Subscriptions

`Connection::subscribe(emitter, event, now)` counts users per (emitter,
event): the first sends the subscribe to the subscription manager (object
4), a later one is answered at once (or, while the first one's command is
on the wire, with its outcome). `unsubscribe` by the last user sends the
removal. Either way the returned `CommandId` gets exactly one
`Event::Answer`, `Ok` with an empty `Answer` on success. Requests made
while a pair's command is on the wire are applied together when it ends.

The first subscribe uses AES70-2024's `AddSubscription2` (3.8); a device
that refuses it with `NotImplemented` or `BadMethod` is switched to the
older `AddSubscription` (3.1), and any other refusal is the subscribe's
answer.
`style()` tells which (`None` until settled). `property_changed(&n,
class)` reads a property-changed notification's property and new value,
as the type the model gives that property in `class` or an ancestor. The
exact rules are in the Provisional list below.

## Generated calls, proxies and notification readers

`anyway_control_client::generated` is written by the generator from the model,
one entry per method, class, property and event:

- `calls::<class>::<method>(ono, inputs…)`: the `Call` of that method on
  object `ono`. Names and inputs are those of `anyway-control-device`'s class traits:
  snake_case, with the class name (less `Oca`) appended when an ancestor
  already has a method of that name (`get_lock_state_media_clock`), one
  function per method ID under its current name, deprecated methods marked.
  The result is `()` for no output, the type for one, a tuple in model order
  for more. A last input with no fixed layout is passed as `rest_count` (the
  parameters from it on) and `rest` (their bytes).
- `<Class>Proxy<C>`: a proxy for one object, with an async function per
  method of its class, sent through a `C: Caller`. Inherited methods are
  reached through `Deref` to the parent class's proxy, down to
  `OcaRootProxy`, which holds the caller and the object number; every proxy
  implements `Proxy` (`new`, `ono`, `CLASS`). `anyway_control_net::controller::Client` is a
  `Caller`.
- `events::<class>::<property>_changed(&n)`: the new value, typed, when
  notification `n` is a property-changed event (1.1) for that property ID,
  else `None`. A notification names the property ID, not the emitter's
  class, so a reader cannot tell apart two classes' properties with the same
  ID. `OcaLibrary.Volumes` and `OcaStreamConnector.Streams` have no reader:
  their type holds an `OcaAnyValue`, which does not decode on its own.
- `events::<class>::<EVENT>` and `events::<class>::<event>(&n)`: each event's
  ID and its data, typed; OcaRoot's `property_changed` gives the change with
  its value as bytes (`PropertyChangedRaw`).
- `events::<class>::<EVENT>_EVENT`: a `TypedEvent<T>` pairing the event's
  class, ID and reader, for every event of the model but OcaRoot's
  PropertyChanged (whose reader borrows the notification;
  `watch_property` reads it typed); code generic over events takes one,
  as `Subscriber::subscribe_event` does. An event ID names an event only
  within its class and subclasses (3.1 is CounterUpdate on an
  OcaCounterNotifier, StatusChange on an OcaGrouper) and a notification
  does not name the emitter's class, so a `TypedEvent` used on an object
  of another class misreads that class's event; nothing checks it.
- Each class's proxy over a `C: Subscriber` (a `Caller` that can also
  subscribe to typed events; `anyway_control_net::controller::Client` is one) has
  `subscribe_<event>()` per event of its class, and its ancestors'
  through `Deref`: the safe way, since the proxy picks the event. It
  returns `C::Typed<T>`, the client's typed subscription
  (`anyway_control_net::controller::TypedSubscription<T>` for `Client`).
- Every reader gives `None` for an exception notification (Notification2
  with the exception flag), whose data is exception data, not the event's.
- An exception notification also ends its subscription (AES70-1-2024
  9.2.3): it is delivered, then the pair leaves the connection's table, so
  a later subscribe to it sends the add again.
- `ALL_PROXIES`: the class of every proxy. With feature `test-support`,
  `ALL_CALLS` lists every method as data.

## Generic access

`anyway_control_client::generic` works from the class tables:
`property_by_name` and `method_by_name` find a property or method in any
case, an unqualified name in the nearest class, a qualified one
(`"OcaRoot.Role"`) in the class named; `property_by_id` and
`properties` list what a class has. `read` gives a `Call<Reading>` (the
value and, when the getter gives them, its limits), `write` the setter's
call for a `Value`, `invoke` any method's call with its inputs as
`Value`s (its outputs as `Vec<Value>`), and `invoke_with_rest` one whose
last input has no fixed layout. `members`, `class_of` and `role_of` read
a block's members, an object's class ID and its role; `label_of` its
label, by the getter of `label_property` (the class's `Label`:
OcaWorker's 2.3, OcaAgent's 2.1; `None` for a class without one, such as
a manager). A value that does not fit its type is `Error::Encode` when the call is sent, and nothing goes on
the wire.

## The live mirror

`Mirror` has no networking and no clock either: `start(conn, now)` begins
a sync (the device's version, then the identity, the managers and the tree
from the root block, each block subscribed for its members), and every event of the connection is
offered to `handle`, which says whether it was the answer to one of the
mirror's own commands. Then:

- `state()`: `Connecting`, `Syncing`, `Live` or `Lost`.
- `device_version()`: what the device says its AES70 version is
  (`GetOcaVersion` and the class versions of its device manager and
  subscription manager), read first on each connection. The mirror acts at
  that version (AES70-1-2024, the compatibility rules of its introduction):
  a device older than AES70-2024 is subscribed with `AddSubscription` and
  identified with `GetModelDescription` from the start, not after a
  refusal; a newer one is used as far as this crate's model goes. Without
  the mirror, read it with `VersionRead::ALL` and `VersionReader`, and
  give it to `Connection::assume_version` and
  `IdentityReader::assume_version`.
- `objects()`, `object(ono)`, `root()`, `managers()`, `identity()`;
  `find("Ch 1/Gain")` by role path (the rule of the `role_path` module:
  per segment exactly, else in any case when only one member matches so;
  `Err(RolePathError::Ambiguous)` with the candidates' object numbers when
  a segment matches two or more, `NotFound` when none); `role_paths()`
  the other way, every object's path that `find` gives back as that
  object, built in one pass (same-role siblings and what lies under them
  are left out: name those by number); keep it with `tree_generation()`,
  which moves only when an object comes or goes, a role changes or a
  block's member list changes (never for a label or a value), and build it
  again only when that number has moved. An `ObjectEntry` has
  its class ID and the nearest class the model knows (`exact_class`), its
  `role` (`None` while unread or refused, which an empty role is not),
  its `label` (never delays the tree: read once `Live`, after all other
  work, each arriving as `Change::Object`; none more asked on a
  connection after one times out; `None` while unread, refused, too
  large, or for a class without one, such as the managers; kept up to date
  by the label's change notification while the object is `followed`;
  never part of a role path),
  owner, members (blocks) with `members_read` (false when the list shown
  is not from a successful read on this connection: not yet read, the read
  failed, or the connection is lost), `watched` (its values are read),
  `followed` (a subscription the device confirmed keeps them up to date)
  and, while watched, every property with a `ValueState`: `NotRead`,
  `Current`, `Stale` (the connection was lost, or its notifications do
  not come: see below) or `Unreadable`. An
  object not watched has no property entries (`property(id)` is `None`);
  its `class` lists what could be watched. Readers match a property on its
  ID only, so a GUI looks a control's property up by the class it expects
  (`OcaGain.Gain` and `OcaMute.State` are both 4.1).
- `watch(ono)`, `unwatch`, `watch_all`: read an object's values and
  follow their changes; `unwatch` drops the property entries. A second
  `watch` of a watched object reads again what a timeout left unreadable.
- `set(conn, ono, property, value, now)`: a checked write; a write the
  device refuses ends with `Change::WriteFailed`.
- `poll_change()`: the feed. `State`, `Identity`, `ObjectAdded`,
  `ObjectRemoved`, `Object` (followed, watched, members read, owner,
  role or label changed), `Property`, `WriteFailed`, `Overflow`
  (changes were lost: re-read what is shown) and `Truncated` (the device has more than
  the limits let the mirror hold, or a list could not be read). `Change`,
  `MirrorState`, `ValueState` and the connection's `Event` are
  `#[non_exhaustive]`: match them with a `_` arm.
- `truncated()`: whether the device has had more than the limits let the
  mirror hold, or a manager or member list could not be read;
  `writes_in_flight()`: the writes on the connection not yet answered.
- `connection_lost()` (or `connection_lost_with(reason)`, the writes then
  failing with that reason) makes it `Lost` as a close does; `start` on a new
  connection then recovers: the tree is walked again, entries of objects
  still there with the same class ID kept, and the reader told only what
  differs.

### A connection whose notifications stop

Keep-alives prove that the device is there, not that it still tells of
changes. So that an old value is never shown as `Current` for long:

- Any controller may turn notifications off for all (OcaSubscriptionManager
  3.3, AES70-2-2024 Annex A). The device says so and lists what changed
  once they are back: `Change::Notifications { on }`,
  `notifications_on()`. Meanwhile every value is `Stale`.
- A device may end a subscription, with an exception notification
  (AES70-1-2024 9.2.3; AES70-3-2024 6.2.4.7): `Change::Exception`, the
  object no longer `followed` and its values `Stale` until the mirror has
  subscribed again, which it tries by itself after 1 s, then after waits
  doubling to 60 s, unless the device says not to.
- For the device that says nothing, every watched value that can change is
  read again every `MirrorLimits::recheck_ms` (10 min; 0: never), one at a
  time and never two within 5 s, so that sixteen controllers cost a device
  3.2 commands a second at most. N values take the longer of 10 min and
  N x 5 s: 300 gains of 4 such values each take 100 minutes. Until it is
  read again such a value is still `Current`: this is the limit, and also
  what covers a controller that connects while notifications are already
  off, which AES70 gives no way to ask. A host that needs it sooner reads
  what it shows.

### Another controller's lock

Under another controller's LockNoReadWrite only the lockholder reads the
object (AES70-1-2024 clause 26 rule 5), and a lock on the device manager
is one on every object (rule 10). A device of this project then sends
the other controllers none of the object's changes, so the mirror does
not go on showing what it holds: the object's values are `Stale`,
`Mirror::locked_by_another(ono)` is true and `Change::Locked { ono,
locked }` says when that begins and ends. When the lock ends every value
is read again. The mirror learns of both at once when the object is
watched (or, for the device manager's lock, the device manager is):
their lock state is told to every controller. Otherwise it learns from
its slow re-reads, so within `recheck_ms`, or from the first change the
device sends of the object again (a device of this project sends the last
value it withheld when the lock ends). The values of an object first
watched under the lock are `Unreadable(Status(Locked))` until then.
LockNoWrite changes nothing here: reads and notifications go on.

This covers the mirror only. A subscription made with
`Connection::subscribe`, `Session::subscribe` or a client's own ends with
its exception notification, and it is for its user to make again.

### Driving the mirror from your own task

An adapter that runs the mirror in a task of its own (as `anyway_control_net::controller::MirrorHandle`
does, with its handle in other tasks) has nine more methods, public with
no feature, and the type `mirror::Prepared`:

- `turn(conn, now)` starts the work waiting that the connection has room
  for; it does nothing unless the mirror is `Syncing` or `Live` on
  `conn`, the connection it was last started on (a mirror turned only on
  a foreign connection stalls, with no error).
- `next_timeout()` is when `turn` next has timed work (subscribing
  again, a slow re-read): call `turn` then, or neither is done on a quiet
  connection.
- `changes_queued()` counts the changes queued since the mirror was made
  (it only grows: when it moves, changes came); `has_changes()` says
  whether some wait to be taken. Both in any state.
- A write taken in one task and sent in another is split in two:
  `check_write(ono, id, value, &queued)` refuses what `set` would refuse
  (`NotLive` unless `Live`), counting the writes `queued` elsewhere (one
  per property) against `MirrorLimits::max_changes`, and gives a
  `Prepared` that holds the object, the property and the value it was
  checked for (`ono()`, `id()`, `value()`) with the setter and the
  encoded value; `set_prepared(conn, prepared, now)` writes exactly that,
  checking again what can have changed: `NotLive` unless `Live` on its
  own connection, `UnknownObject` when the object is gone or now of
  another class, `Busy`. On an error nothing is sent.
- `write_refused(ono, id, error)` reports, as `WriteFailed`, a write the
  adapter held and never gave to `set_prepared` (or that `set_prepared`
  refused); never for one `set_prepared` accepted.
- At the task's end, on every path and in this order:
  `connection_ended(error)` (as `connection_lost`, for a connection that
  will not come back: `Lost`, the writes failing with `error`; nothing
  unless `Syncing` or `Live`), then `write_refused` for each write still
  queued, then `task_ended()`, which queues `Change::Ended` once (a second
  call adds nothing) and changes nothing else.

No call panics in any state.

## The controller session

`session::Session` is one device over whatever transport its host opens,
with no I/O and no clock of its own: it holds the `Connection`, the live
`Mirror`, the host's reads, calls and subscriptions, and the
reconnection schedule, and tells the host which transport it wants open,
the bytes to send, its events and its next deadline. The browser runs it
through `anyway-control-web` (its `Engine`, over a WebSocket); it is here
so that native hosts run the same copy. Its documentation is in
`anyway-control-web`'s README, which re-exports it as
`anyway_control_web::Session`.

`reconnect::Reconnect` is the schedule itself, used by `Session` and by
`anyway-control-net`'s live mirror task: waits from `first_retry_ms`
doubling to `max_retry_ms` (`reconnect::Backoff`), each less a seeded
random part of up to a quarter of it, starting again from the first only
once a connection has stayed `Live` for `reconnect::STABLE_LIVE_MS`
(10 s). A device that reaches `Live` and drops at once is still backed
off, and controllers that lost it together do not come back together.

The keep-alive timer, `anyway_control_ocp1::Heartbeat`, is the one the
device's session keeps too.

## JSON (feature `json`)

`json` is a small JSON reader and writer (no serde), and `json::value`
the one JSON form of AES70 values, version `VALUE_JSON_VERSION` (1),
guided by the model's type descriptions: what the browser's engine and
`anyway-control --json` both write, so the same value gives the same JSON
in both. `json::error_members` writes an error as `error` (text for
people), `errorKind` (`Error::kind`) and `status` (the device's
`OcaStatus` by name). The table of forms is in `anyway-control-web`'s
README.

## Over TCP with tokio

Not in this crate: `anyway-control-net` has it. `anyway_control_net::controller` holds
`connect_tcp`, `connect_stream`, `Client` (a `Caller` and a `Subscriber`),
`Subscription`, `TypedSubscription`, `Lagged`, the two buffer constants
`SUBSCRIPTION_BUFFER` and `SUBSCRIPTION_BUFFER_BYTES`, `mirror_tcp`,
`mirror`, `MirrorHandle` and `MirrorOptions`, with the behaviour this
README described for `tcp` in 0.1.0-alpha.4 (see "Moving from
0.1.0-alpha.4" in the `anyway-control-net` README). Its examples are tested there.

## Limits

Everything a device can make the controller hold is bounded:

| Where | Bound | Default |
|---|---|---|
| `Limits` | `max_pdu_len`: largest PDU accepted, sync byte included | 1 MiB |
| | `max_outstanding`: commands on the wire, not yet answered | 8 |
| | `max_queued_commands` / `max_queued_bytes`: commands waiting to be sent | 1024 / 4 MiB |
| | `max_pending_events` / `max_pending_event_bytes`: events not yet taken | 4096 / 4 MiB |
| | `command_timeout_ms`: wait for an answer | 5000 |
| | `keep_alive_ms`: keep-alive interval (0: none) | 1000 |
| | `max_subscriptions`: (emitter, event) pairs | 65,536 |
| | `max_output_bytes`: bytes queued for the device, not yet transmitted | 1 MiB |
| `MirrorLimits` | `max_objects`: objects held, managers included | 100,000 |
| | `max_depth`: block nesting below the root block | 64 |
| | `max_value_bytes`: largest value kept | 64 KiB |
| | `max_total_bytes`: per object its entry, class ID, role and label (each as its heap block) and list place, and while watched its property entries and the memory its values and limits hold (not their wire bytes) | 64 MiB |
| | `max_changes`: changes waiting before the feed overflows; properties with a write not ended (`MirrorHandle::set`'s queue included) plus `WriteFailed` changes not yet taken (`set` is `Busy` while this many wait) | 4096 |

The mirror also has at most 32 of its own commands started at once.
`tests/hostile.rs` feeds 20,000 damaged device sessions to a connection
and mirror with these defaults and checks that nothing panics, that memory
stays bounded, and that all of it is given back; `tests/mirror_scale.rs`
measures a mirror of about 100,000 objects against `max_total_bytes`.

## What is not there

- No discovery (mDNS / DNS-SD) in this crate: the device's address is
  given. `anyway-control-discovery` (feature `net`) finds one by
  name, as `anyway-control` does.
- No networking at all in this crate: TCP and any byte stream are in
  `anyway-control-net`; no UDP, no WebSocket, no TLS.
- Checked against `anyway-control-device` and, read-only with `anyway-control`, the public
  AES70 test devices (`scripts/controller-check.sh --outside`); read
  against the text of AES70-1, -2 and -3 (2024) by its authors, with no
  conformance claimed.

## Changes in 0.1.0-alpha.6

Released 2026-12-16. No change to the crate's code or API: the version, and
the exact pins on `aes70-model` and `aes70-ocp1`, are `0.1.0-alpha.6`. Its
behaviour follows `aes70-ocp1`'s corrected encodings (see that README).

## Changes in 0.1.0-alpha.5

- **Breaking: the `tokio` feature and module `tcp` are gone; `connect_tcp`,
  `Client`, `Subscription`, `TypedSubscription`, `Lagged`, the two buffer
  constants, `mirror_tcp`, `MirrorHandle` and `MirrorOptions` are
  `aes70_net::controller::...` with the same signatures.** The crate has no
  tokio dependency or dev-dependency any more, and the six `PROVISIONAL`
  rules of the mirror supervisor moved to `aes70_net::PROVISIONAL`. See
  "Moving from 0.1.0-alpha.4" in the `aes70-net` README.
- New trait `Subscriber`: a `Caller` that can also subscribe to typed
  events, with an associated `Typed<T>` (the client's typed subscription)
  and `subscribe_event(emitter, event)`. `aes70_net::controller::Client`
  implements it.
- The generated `subscribe_<event>()` methods are on `<Class>Proxy<C>` for
  every `C: Subscriber`, no longer only on the proxy over the TCP client,
  and return `C::Typed<T>` (for `Client` still `TypedSubscription<T>`). Breaking only for code that wrote
  the return type out.
- The mirror's adapter surface is public, with no feature (it was
  crate-private behind the feature `tokio`, now gone): `Mirror::turn`, `changes_queued`,
  `has_changes`, `connection_ended`, `task_ended`, `write_refused`,
  `check_write` and `set_prepared`, and the type `mirror::Prepared`.
  A `Prepared` carries the object, property and value it was checked for
  (`ono()`, `id()`, `value()`): `check_write(ono, id, value, &queued)`
  takes the value by value, and `set_prepared(conn, prepared, now)` takes
  no object, property or value of its own. `set_prepared` also refuses
  (`UnknownObject`) an object now of another class than when checked, and
  `task_ended` queues `Change::Ended` only once; nothing else changes in
  behaviour.
- The crate declares Rust 1.83 (for its generated code).

## Changes in 0.1.0-alpha.4

- `Limits`, `mirror::MirrorLimits` and `MirrorOptions` (now `aes70_net::controller::MirrorOptions`) are
  `#[non_exhaustive]`: their fields stay public, but outside this crate
  they are built from `Default` with fields set one by one
  (`let mut options = MirrorOptions::default(); options.reconnect = false;`),
  not as struct literals (not even with `..Default::default()`), so a
  field added later is not a breaking change. Breaking for code that
  builds them with a literal.
- New `MirrorLimits::read_labels` (default true; over TCP
  `MirrorOptions::mirror.read_labels`). Off, the mirror sends no label
  getter of its own and every `ObjectEntry::label` stays `None`, label
  notifications included; a watched object's label property is still read
  and followed as one of its properties. On, nothing changes.
- `aes70-controller`: one rule for role paths, in the new module
  `role_path` (`resolve`, `RolePathError`): per segment the member whose
  role is the segment exactly, else the one whose role is the segment in any
  case when only one is; two or more candidates at any step is
  `RolePathError::Ambiguous { segment, candidates }`. `Mirror::find` now
  returns `Result<u32, RolePathError>` (was `Option<u32>`, the lowest
  object number when several matched, exact match only) and
  `Mirror::find_all` is gone: an ambiguous path's error lists the
  candidates. `oca` uses the same function, so a path whose first segment
  names two objects now fails even when only one of them has the rest of
  the path.
- `aes70-controller`: new `Mirror::role_paths()`, every object's role path
  that `Mirror::find` gives back as that object, built in one pass over
  the tree; new `role_path::index`, the same over any tree. `RolePathError`
  is `#[non_exhaustive]`. New `Mirror::tree_generation()`, a number
  that moves only when an object is added or removed, a role changes or a
  block's member list changes, never for a label or a value: rebuild a
  `role_paths` index only when it has moved. A `Change::Object` alone is
  no reason to rebuild (most are labels). `oca watch` does so, so labels
  arriving no longer rebuild its index.
- `oca watch` prints an object whose role path would not name it again
  (same-role siblings, say) as `#<number>`; in JSON `path` is now always a
  string (it was `null` for an object with no known role path, and a
  same-role sibling got the shared, ambiguous path).
- `aes70-controller`: the bytes a `Connection` queues for the device are
  held near the new `Limits::max_output_bytes` (default 1 MiB). A
  `send`, `subscribe`, `unsubscribe` or mirror write whose PDU would take
  the bytes not yet transmitted past it fails with the new
  `Error::OutputFull` and queues nothing; the connection stays open.
  Keep-alives are still queued; over the limit for three keep-alive
  intervals, the connection closes with `CloseReason::Limit("output
  bytes")`. Over TCP the error reaches the caller of a call or subscribe;
  a mirror write refused so ends with `Change::WriteFailed` carrying
  `OutputFull`, and the mirror's other commands wait for room. Code that
  builds `Limits` field by field needs the new field.
- `aes70-controller`: `MirrorLimits::max_total_bytes` now counts a
  watched value (and its limits) by the memory it holds, not by its wire
  bytes: every heap block it owns, each item of a list, struct, grid or map
  as a whole `Value`, plus two words per block; a scalar counts nothing
  beyond its property entry. A list of many small items counts many times
  its wire size, so a mirror watching such values truncates sooner than
  before (values past the budget are `Unreadable(TooLarge)`). The same
  count is released when the value is replaced or dropped.
  `max_value_bytes` still compares wire bytes. No API change.
- `aes70-controller`: a write `MirrorHandle::set` accepted no longer
  vanishes when the mirror's task ends other than by its handles going (a
  panic, an abort, its runtime shutting down, even before the task first
  ran): each write still queued or on the connection ends with
  `Change::WriteFailed` carrying the new `Error::TaskEnded`, and the
  feed's last change is the new `Change::Ended`. Once the task has ended,
  `set` returns `Err(Error::TaskEnded)` at once (it was `NotLive`),
  `watch`, `unwatch` and `watch_all` do nothing, `changed()` resolves at
  once (it could wait forever), and the wake function is called once. A
  loop of `changed().await` and `take_changes()` must stop at `Ended`.
  New `MirrorHandle::is_running()`. The feed no longer drops
  `WriteFailed` when full; instead failures not yet taken count against
  `MirrorLimits::max_changes` with the writes not ended, and while
  `max_changes` of them wait `set` is `Busy` for every property, so a
  program that never drains the feed sees `set` turn `Busy`
  (`Mirror::set` too). Code
  matching `Error` or `Change` exhaustively already needs a wildcard
  (both `#[non_exhaustive]`).
- `aes70-controller`: objects' labels in the mirror. `ObjectEntry` has a
  new public field `label: Option<String>` (code building an
  `ObjectEntry` by hand must set it). A label never fails and never
  delays the tree: the mirror reads labels only once `Live`, after all
  other work, at most 4 at once, for every object whose class has one (not
  the managers), and each label read that changes the entry arrives as
  `Change::Object`. A refusal by status (`BadONo` included; the
  object stays) or an answer past `max_value_bytes` leaves `None`; after
  a label read times out no more are asked on that connection and what was
  known is kept. A label's `PropertyChanged` (a followed object) keeps it
  fresh. The label and, now, the role are counted in `max_total_bytes` as
  the heap block each holds (the role was counted by its length); past the
  budget a label is `None` and the mirror truncated. Role paths (`find`,
  `role_paths`) are unchanged: labels play no part. New
  `generic::label_property(class)` and `generic::label_of(ono, class)`:
  AES70 has no label in OcaRoot (OcaWorker's is 2.3, read by 2.8;
  OcaAgent's 2.1), so it is found by class.
- `oca tree` reads each object's label after the tree itself and prints
  it, quoted and escaped (`"` and `\` too), after the role when it is not
  empty and not the role (`Gain  "Lead vocal"  OcaGain  #4097`); its JSON
  has a new `label` key on every object, `null` when unknown. It waits
  for labels only within the time left of `--timeout` and then prints the
  tree with the labels it has, exit 0, a note on stderr saying how many
  are missing; a label never answered, refused or cut off by a closed
  connection is never an error. New `--no-labels` reads none. `oca info`
  reads no labels.
- `aes70-controller`: typed subscriptions for every event, not only
  property changes. The generator writes `events::<class>::<EVENT>_EVENT`,
  a new `TypedEvent<T>` (class, event ID and reader; `class()`, `id()`,
  `decode(&n)`, `reader()`), for each event whose data decodes on its own (15 in the
  model; OcaRoot's PropertyChanged has none, `watch_property` covers it).
  New `Client::subscribe_event(emitter, event)` (of `aes70_net::controller` since 0.1.0-alpha.5), generic over it,
  gives a `TypedSubscription<T>` of the event's data; it fails as
  `subscribe` does, `Error::OutputFull` included. The emitter must be of
  the event's class (`TypedEvent::class()`) or a subclass, unchecked; each
  class's proxy over the TCP client has
  `subscribe_<event>()` per event of its class, which picks the right one.
  `TypedEvent` is made only by the generated code.
- `aes70-controller`: exception notifications (Notification2 with the
  exception flag) are no longer read as event data. A typed subscription
  (`watch_property`, `subscribe_event`) yields the new
  `Error::Exception(data)`, carrying the exception data as bytes;
  `property_changed` returns it; every generated reader gives `None`.
  Code that took an exception's bytes as a value now gets the error.
- `aes70-controller`: the live mirror no longer reads an exception
  notification (Notification2 with the exception flag) of PropertyChanged
  as a property change: its data is exception data, so no stored value,
  limit or label changes (before, data that happened to parse as a change
  was stored as the value). The mirror gives the new
  `Change::Exception(ono)` instead, once while one for the object waits
  unread. `oca watch` ignores it.
- `aes70-controller`: the mirror's feed holds one `Change::Object` per
  object while it waits unread (a later one for the same object is not
  queued again, as for `Property`), and these wait apart from
  `max_changes`, up to `max_objects` of them. So the burst of label reads
  after `Live` on a large device no longer overflows the feed and pushes
  out watched values' changes. A reader that counted `Object` changes
  can see fewer (the entry is read from the mirror either way). The
  mirror's queue of labels to read is now kept per object (in object
  number order, once each), and an object removed leaves it.
- `aes70-controller`: a command, subscribe or write whose PDU alone is
  larger than `Limits::max_output_bytes` now fails with the new
  `Error::PduTooLarge` (it was `OutputFull`, which waiting never cured:
  a caller retrying on `OutputFull` looped for ever, and a mirror with a
  limit smaller than one command retried its sync for ever, never reaching
  `Live`). The mirror ends such work as if the device had refused it: a
  read is `Unreadable(PduTooLarge)`, a write ends with `WriteFailed`, a
  member or manager list is unread and the mirror truncated. A refused
  unsubscribe over TCP is not retried for it.
- `aes70-controller`: when the mirror gives up on a block's member list
  or the manager list (timed out twice), a later read of it that times out
  is again sent once more (before, the first retry used up the one retry
  for the rest of the connection).

## Rust version

Rust 1.95, the workspace's `rust-version` (every Anyway repository uses
the same one). `scripts/msrv.sh` checks the crate on 1.95.0.
The crate has no tokio: the tokio adapters are in `anyway-control-net`.

## Provisional rules

`anyway_control_client::PROVISIONAL` lists the controller-side rules that neither
the model nor the wire-format notes settle, one line each:

- one command per PDU
- commands from a device are ignored
- an old-style notification's context is ignored
- the controller's keep-alive interval is 1 s
- three silent intervals mean the device is gone
- a whole PDU of any type counts as hearing from the device
- a command's timeout runs from when it goes on the wire, not from when it is queued
- a keep-alive interval of 0 sends no keep-alive and never closes for silence
- a command, subscribe or write whose PDU would take the bytes not yet transmitted past max_output_bytes is OutputFull and queues nothing; keep-alives are queued regardless, and three keep-alive intervals over the limit close with Limit("output bytes"), never without keep-alives
- a command, subscribe or write whose PDU alone is larger than max_output_bytes is PduTooLarge, for good, and queues nothing; the mirror ends such work as if the device had refused it (a read Unreadable(PduTooLarge), a write WriteFailed, a member or manager list unread and the mirror truncated)
- the first subscribe uses AddSubscription2 (3.8) with delivery mode Normal and an empty destination, unless the connection was told (Connection::assume_version) that the device's subscription manager is older than class version 3, the version that has AddSubscription2 (the marks of AES70-2-2024 Annex A): then it uses AddSubscription (3.1)
- a subscribe answered NotImplemented or BadMethod switches the connection to the old style for good and is repeated with AddSubscription (3.1); an old-style subscribe sent first on the word of the device's version and refused so switches to the new style for good, the same way; a style is switched once
- an old-style subscribe names subscriber method 1.1 of object 0, an empty context, delivery mode Normal and an empty destination
- the caller sees one answer per subscribe or unsubscribe, carrying the final result
- unsubscribe uses the removal of the subscription's style (3.9 or 3.2)
- a notification for an (emitter, event) with no user is dropped and counted
- past max_subscriptions (65,536) pairs a subscribe of a new pair is Busy
- the style is settled by the first subscribe answered OK or refused NotImplemented or BadMethod; other failures leave it unsettled, and so does the device's version, which only chooses the style tried first
- once the new style has been answered OK, a refusal does not switch styles
- a pair has at most one subscription command on the wire; requests made meanwhile wait for it, then are applied together as one command for their net effect, or none when the device already holds what they ask for
- a subscribe made while the pair's subscribe is on the wire, with nothing waiting before it, gets that command's outcome
- an unsubscribe that waited on a subscribe that failed is OK
- a removal serving several waiting requests gives its result to the last unsubscribe among them, OK to the others
- a removal that cannot be queued leaves the device holding the subscription, with no users
- subscribe and unsubscribe are Busy only for capacity: max_subscriptions, max_pending_events (counting the requests waiting) and the command queue
- a subscription command's answer parameters are not kept
- after a subscribe or a removal times out, the controller's table can disagree with the device until the connection closes
- a failed removal still forgets the pair
- closing forgets every subscription
- the mirror emits ObjectAdded and ObjectRemoved only once Live or during a recovery; objects found during the first sync are read from objects() when Live comes
- past max_changes the mirror's feed drops new Property changes and queues one Overflow until it is taken; other changes are queued up to twice max_changes, then dropped, except State, Identity, Truncated, Ended and WriteFailed, which are always queued, and Object, which waits apart: one per object while unread, not counted in max_changes, up to max_objects of them, then dropped with an Overflow
- when the connection's subscription limit is reached the mirror does not wait: a block it cannot subscribe is still walked, a watch it cannot subscribe leaves the object unwatched (with Change::Object each time once Live), and the mirror is truncated
- the mirror reads a watched object's values only once its subscribe has been answered
- a subscribe the device refuses leaves the object not followed and, once Live, gives Change::Object; a watched object keeps watched, its values read once, and a later watch tries the subscribe again
- the mirror has at most 32 of its own commands started at once
- a label never fails and never delays the tree: the mirror reads each object's label, when its class has one (by name, the nearest Label with a getter: OcaWorker 2.3, OcaAgent 2.1), only once Live, after all other work, at most 4 at once; each label read that changes the entry gives Change::Object; a refusal by status (BadONo included) or an answer past max_value_bytes leaves it None and truncates nothing; after a label read times out no more are asked on that connection and what was known is kept; a label PropertyChanged from any object held updates it
- an exception notification of PropertyChanged (Notification2 with the exception flag) changes no value the mirror holds, the property it concerns being unknown; it gives Change::Exception, once while one for the object waits unread, and the object is no longer followed, its values Stale
- after an exception ended a subscription of the mirror's it subscribes again, unless TryAgain is false: every one ended in one round, 1 s later, then after waits doubling to 60 s while the device refuses, from 1 s again once 60 s pass without an ended or refused one; exception data that does not decode does not forbid it
- the mirror subscribes to the subscription manager's NotificationsDisabled and SynchronizeState before it reads anything, and goes without when the device refuses; from the first until the second every value is Stale, a value read meanwhile too; then the objects listed (all, for a list that does not decode) are read again and the others' values are Current without a read, except during a recovery, when all are read; a SynchronizeState with no NotificationsDisabled before it only has the objects listed read again
- a PropertyChanged from any object but the subscription manager 1 s or more after NotificationsDisabled means that notifications are back without a SynchronizeState: every watched value and member list is read again
- a watched object whose read the device refuses as Locked is under another controller's LockNoReadWrite (AES70-1-2024 clause 26 rules 5 and 10; its own lock or the device manager's): Mirror::locked_by_another is true, Change::Locked says so, every value the mirror holds of it is Stale (never Current, the device sending this controller none of its changes), a value never read is Unreadable(Status(Locked)), and what an earlier read found unreadable stays as it was; the first read of it answered afterwards, by any getter but the four a device answers under any lock (GetClassIdentification, GetLockable, GetRole, GetLockState), ends that and every value is read again; a change of a watched object's lock state (property 1.6) has the object read again at once, a change of the watched device manager's every watched object; with neither watched the lock and its end are found by the slow re-reads, which also read a value Unreadable(Status(Locked)); a change the device sends of such an object also says that the lock has ended (Change::Locked false, the values read again, then the change), once: a device then found to refuse the reads still, so one that sends changes under a lock, is not believed again for that object; the lockholder's own mirror sees none of this
- while Live with no other work waiting the mirror reads each watched value it holds that can change (not a role, an owner, a serial number and the like) again every MirrorLimits::recheck_ms (10 min), one at a time and at least 5 s apart, so at most twelve a minute; it announces only a value that differs, and keeps the value when the read times out
- a block's members are read again whenever it becomes followed
- a subscribe, a block's member list or the manager list of the mirror's that times out is sent again once; a subscribe timing out again counts as a refusal
- a block's member list or the manager list the mirror cannot read (refused, not decoding, or timed out twice) truncates the mirror; the block keeps the list it had, with members_read false, and once Live gives Change::Object
- a watch of an object already watched and followed reads again its properties left Unreadable by Timeout or Closed, not those the device refused or that did not decode
- the mirror builds an object's property entries when it is first watched and drops them when it is unwatched; max_total_bytes counts, per object, twice its map entry (B-tree nodes can be half empty), its class ID, role and label (each as its heap block) and place in a list, and while watched its property entries and the heap its stored values and limits hold (a whole Value per list, struct, grid or map item and two words per heap block), not their wire bytes
- an object a block lists while another block holds it stays with the first owner, and moves to the listing block when the owner lets it go
- the mirror gives no Change::Object during a sync: the reader reads objects() when Live comes, and a recovery gives one, before its Live, for each object whose followed or members_read ended different from before the loss or whose role or owner changed
- the mirror has at most one write per property on the connection and one value waiting; a newer value replaces the waiting one, and a value equal to the one in flight drops it
- at most max_changes properties have a write waiting or in flight, a WriteFailed not yet taken from the feed counting as one, past which set() of another property is Busy; while max_changes WriteFailed changes wait, set() of any property is Busy
- after a write is answered OK the mirror reads a watched property back once, unless the object is followed and a notification of the property carrying the value written came between sending the write and its answer
- a write whose object is removed ends with WriteFailed carrying UnknownObject
- a write the connection refuses as OutputFull ends with WriteFailed carrying OutputFull; the mirror's other commands refused so wait in its queue for its next turn
- State(Lost) stands for every Current value becoming Stale and nothing followed; writes in flight or waiting then fail with WriteFailed, carrying Closed(Transport) when the loss came through connection_lost(), the reason given when it came through connection_lost_with()
- a recovery keeps an object's entry when the same number has the same class ID, re-reads every role (and, once Live, every label), and gives Property, Identity and Object changes only for what differs; State(Live) after it means every watched value is Current again
- the mirror does no work on a connection while it is not started or Lost: watch, unwatch and watch_all only record what is wanted, and the next sync or recovery carries it out
- each Connection has a process-unique id; the mirror works only on the connection it was last started on: handle() given another connection does nothing and returns false, set() is NotLive, and watch, unwatch and watch_all only record what is wanted
- a recovery removes managers the device no longer lists or lists with another class ID
- during a recovery identity() shows the identity read before until the re-read is complete
- a watch of an object whose class ID changed across a recovery is dropped with the old object
- the device's version is three reads, sent together: GetOcaVersion (3.1) of the device manager and GetClassIdentification (1.1) of the device manager and of the subscription manager; a read that fails for any reason leaves its part unknown, and an unknown part decides nothing
- the mirror reads the device's version before anything else on each connection (a sync or a recovery): until all three reads have ended it sends no other command of its own and starts no subscription, then it tells the connection and reads the identity as that version has it; a device manager older than class version 3 is not asked GetProduct or GetManufacturer and is read with GetModelDescription at once; a device that answers none of the reads is mirrored as one of unknown version; a device that never answers them delays the sync by one command timeout
- a device that says it is newer than the client's model (DeviceVersion::is_newer) is treated as one of the model's version: the client reads and writes only what its model has
