# aes70-controller

The controller side of AES70 (OCA), in Rust: what a control application
uses to talk to an AES70 device. It is `no_std` (with `alloc`) and builds
on `aes70-model` (the generated object model) and `aes70-ocp1` (the OCP.1
wire protocol), which it re-exports as `aes70_controller::model` and
`aes70_controller::ocp1`.

Not yet published (`publish = false`), and early: read "What is not there
yet" before relying on it.

## A connection in memory

`Connection` is one controller's connection to one device, with no
networking of its own: bytes and a millisecond clock in, bytes and events
out. Here it talks to an `aes70-device` `Device` holding one gain, bytes
handed across by hand:

```rust
use aes70_controller::model::oca_gain;
use aes70_controller::ocp1::Params;
use aes70_controller::{Call, Connection, Event, Limits};
use aes70_device::controls::Gain;
use aes70_device::{Device, DeviceInfo};

let mut device = Device::new(DeviceInfo::default(), aes70_device::Limits::default());
let gain = device.add(device.root(), "Gain", Gain::new("Gain", -80.0..=12.0, -6.0))?;
let session = device.connect(0).expect("a free session");

let mut conn = Connection::new(Limits::default(), 0);
let call = Call::new(gain.ono(), oca_gain::GET_GAIN, &(), <(f32, f32, f32)>::decode_params);
let token = conn.send(call, 0).expect("room to send");

device.receive(session, &conn.transmit(), 0);
let mut answer = Vec::new();
device.transmit(session, &mut answer);
conn.receive(&answer, 0);

let Some(Event::Answer { id, result }) = conn.poll_event() else { panic!("an answer") };
assert_eq!(id, token.id());
assert_eq!(token.finish(result), Ok((-6.0, -80.0, 12.0)));
# Ok::<(), aes70_device::AddError>(())
```

## What is in the crate

- `Call<R>`: a command (target, method, encoded parameters) and how to
  decode its answer as an `R`.
- `Connection`: sends each command in a PDU of its own, response required,
  with handles counting up from 1; at most `Limits::max_outstanding` (8) on
  the wire and the rest waiting in order, up to `max_queued_commands` and
  `max_queued_bytes` (past them `send` is `Error::Busy`). A command not
  answered within `command_timeout_ms` (5 s) ends with `Error::Timeout`;
  an answer that comes late, twice, or for a handle never sent is counted in
  `dropped_answers`.
- `resolve_class(id)`: the class with a class ID a device reports, or,
  for one the model does not have (a maker's own subclass), its longest
  known prefix with `exact: false`; `OcaRoot` when nothing matches.
- `Event`: each command's answer (`Token::finish` makes it typed: a status
  other than `OK` is `Error::Status`, parameters that do not decode
  `Error::Decode`), each notification (old and new style alike), and the
  close.
- Keep-alives: one when the connection is made and again after an interval
  (`keep_alive_ms`, 1 s) with nothing sent, in seconds when the interval is
  whole seconds and in milliseconds otherwise; three intervals with nothing
  received close the connection (`CloseReason::KeepAliveLost`).
- Closing, for any reason, fails every command still outstanding or waiting
  with `Error::Closed`, then gives one `Event::Closed`. Bytes that do not
  frame or decode close with `CloseReason::BadPdu`; more than
  `max_pending_events` events not taken close with
  `CloseReason::Limit("events")`, and more than `max_pending_event_bytes`
  (4 MiB) of answer parameters and notification data not taken with
  `CloseReason::Limit("event bytes")`.

## Subscriptions

`Connection::subscribe(emitter, event, now)` counts users per (emitter,
event). The first user sends the subscribe command to the subscription
manager (object 4); a later user is answered at once, with no bytes on the
wire, or, while the first user's command is still on the wire, with that
command's outcome. If the subscribe fails, every user waiting on it gets the
error and the pair has no users again. `unsubscribe` by the last user sends
the removal and reports its result; by any other user, or for a pair nobody
holds, it is answered at once. Either way the returned `CommandId` gets
exactly one `Event::Answer`, `Ok` with an empty `Answer` on success.

A pair has at most one command on the wire. Subscribes and unsubscribes
made while it is there wait, and when it ends are applied together: one
command for their net effect, or none when they cancel out, so the device
ends as the last request asks; each is answered in the order made.

The first subscribe uses AES70-2024's `AddSubscription2` (3.8). A device
that refuses it with `NotImplemented` or `BadMethod` is switched to the
older `AddSubscription` (3.1) for good, and the command is repeated inside
the connection: the caller still sees one answer. `style()` tells which
(`None` until settled); removals use the matching method (3.9 or 3.2).

A notification for a pair nobody is subscribed to is dropped and counted
(`dropped_notifications`), and the table holds at most
`Limits::max_subscriptions` (65,536) pairs; past it `subscribe` is
`Error::Busy`. Closing forgets every subscription. `property_changed(&n,
class)` reads a property-changed notification's property and new value, as
the type the model gives that property in `class` or an ancestor.

## Generated calls, proxies and notification readers

`aes70_controller::generated` is written by the generator from the model,
one entry per method, class, property and event:

- `calls::<class>::<method>(ono, inputs…)`: the `Call` of that method on
  object `ono`. Names and inputs are those of `aes70-device`'s class traits:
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
  implements `Proxy` (`new`, `ono`, `CLASS`). `tcp::Client` is a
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
- `ALL_PROXIES`: the class of every proxy. With feature `test-support`,
  `ALL_CALLS` lists every method as data.

## Over TCP with tokio

With feature `tokio`, `tcp::connect_tcp(addr, limits)` connects to a
device (`TCP_NODELAY` on) and spawns one task that owns the socket and the
`Connection`: it reads, writes, sleeps until the connection's next timeout
and routes its events. The `Client` it returns is cloneable, `Send` and
`Sync`, and a `Caller`, so the generated proxies' futures can be spawned:

```rust,ignore
use aes70_controller::generated::{events::oca_gain, OcaGainProxy};
use aes70_controller::tcp::{connect_tcp, Client};

let client = connect_tcp("192.0.2.10:65000", Limits::default()).await?;
let gain: OcaGainProxy<Client> = client.object(gain_ono);
gain.set_gain(-6.0).await?;
let mut changes = client.watch_property(gain_ono, oca_gain::gain_changed).await?;
while let Some(value) = changes.next().await { /* Ok(dB), or Err(Lagged / Decode) */ }
```

- `Client::subscribe(emitter, event)` gives a `Subscription` once the
  device has answered; each one gets every notification for its pair, and
  dropping it unsubscribes (an unsubscribe the connection refuses for a
  full queue is retried until it is taken or the connection closes). `watch_property(ono, reader)` subscribes to the
  object's property-changed event and yields the values the reader takes,
  skipping the notifications it answers `None` for.
- A subscription buffers up to `SUBSCRIPTION_BUFFER` (256) notifications
  and `SUBSCRIPTION_BUFFER_BYTES` (1 MiB) of their data, whichever comes
  first; past either the oldest are dropped, and the reader's next item is
  `Err(Lagged(n))` (`Err(Error::Lagged(n))` for a typed one) before the
  rest. After the connection closes, `next` gives what is left, then
  `None`.
- A socket error or end of stream closes with `CloseReason::Transport`;
  `Client::close` with `CloseReason::Local`, as does dropping every
  `Client`, which also ends the task. `closed()` resolves with the reason,
  and a call made once closed is `Err(Error::Closed(reason))` at once.
- The connection's clock counts milliseconds of tokio's `Instant` from the
  connect, so tests with paused time work.

`tcp::mirror_tcp(addr, options)` runs the live mirror (`mirror::Mirror`) the
same way, in a task that connects, mirrors and, with `options.reconnect`,
connects again (after `first_retry_ms`, doubling to `max_retry_ms`; reset
once a sync reaches `Live`), the mirror recovering on the new connection.
The `MirrorHandle` it returns is cloneable and callable from any thread,
async or not, and never waits on the network: `read(|m| ...)` runs a quick
closure on the copy under its lock, `take_changes()` drains the feed,
`watch`, `unwatch` and `watch_all` are queued for the task (never lost
between connections), `set` checks what the copy can tell and queues the
write (`Busy` past `WRITE_QUEUE`, 256), `set_waker` is called after each
batch of changes and after each failed attempt to connect (a graphical
program asks for a redraw; one that panics is dropped),
`failed_attempts()` counts the attempts that failed since the mirror was
last `Live` (each bounded by `connect_timeout_ms`), `changed().await`
resolves while changes wait, and `client()` gives a `Client` of the
mirrored connection, whose calls and subscriptions share it with the
mirror. The task ends when every handle is dropped.

## What is not there yet

- Commands a device sends are ignored, and an old-style notification's
  subscriber context is dropped.
- Checked only against `aes70-device`.

## Rust version

`aes70-controller` declares Rust 1.85, as `aes70-device` does.

## Provisional rules

`aes70_controller::PROVISIONAL` lists the controller-side rules that neither
the model nor the wire-format notes settle, one line each:

- one command per PDU
- commands from a device are ignored
- an old-style notification's context is ignored
- the controller's keep-alive interval is 1 s
- three silent intervals mean the device is gone
- a whole PDU of any type counts as hearing from the device
- a command's timeout runs from when it goes on the wire, not from when it is queued
- a keep-alive interval of 0 sends no keep-alive and never closes for silence
- the first subscribe uses AddSubscription2 (3.8) with delivery mode Normal and an empty destination
- a subscribe answered NotImplemented or BadMethod switches the connection to the old style for good and is repeated with AddSubscription (3.1)
- an old-style subscribe names subscriber method 1.1 of object 0, an empty context, delivery mode Normal and an empty destination
- the caller sees one answer per subscribe or unsubscribe, carrying the final result
- unsubscribe uses the removal of the subscription's style (3.9 or 3.2)
- a notification for an (emitter, event) with no user is dropped and counted
- past max_subscriptions (65,536) pairs a subscribe of a new pair is Busy
- the style is settled by the first subscribe answered OK or refused NotImplemented or BadMethod; other failures leave it unsettled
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
- past max_changes the mirror's feed drops new Property changes and queues one Overflow until it is taken; other changes are queued up to twice max_changes, then dropped, except State, Identity and Truncated, which are always queued
- when the connection's subscription limit is reached the mirror does not wait: a block it cannot subscribe is still walked, a watch it cannot subscribe leaves the object unwatched, and the mirror is truncated
- the mirror reads a watched object's values only once its subscribe has been answered
- a subscribe the device refuses leaves the object not followed and, once Live, gives Change::Object; a watched object keeps watched, its values read once, and a later watch tries the subscribe again
- the mirror has at most 32 of its own commands started at once
- a block's members are read again whenever it becomes followed
- an object a block lists while another block holds it stays with the first owner, and moves to the listing block when the owner lets it go
- the mirror gives no Change::Object during a sync: the reader reads objects() when Live comes, and a recovery gives one, before its Live, for each object whose followed ended different from before the loss or whose role or owner changed
- the mirror has at most one write per property on the connection and one value waiting; a newer value replaces the waiting one, and a value equal to the one in flight drops it
- at most max_changes properties have a write waiting or in flight; past that set() is Busy
- after a write is answered OK the mirror reads a watched property back once, unless the object is followed and a notification of the property carrying the value written came between sending the write and its answer
- a write whose object is removed ends with WriteFailed carrying UnknownObject
- State(Lost) stands for every Current value becoming Stale and nothing followed; writes in flight or waiting then fail with WriteFailed, carrying Closed(Transport) when the loss came through connection_lost()
- a recovery keeps an object's entry when the same number has the same class ID, re-reads every role, and gives Property, Identity and Object changes only for what differs; State(Live) after it means every watched value is Current again
- the mirror does no work on a connection while it is not started or Lost: watch, unwatch and watch_all only record what is wanted, and the next sync or recovery carries it out
- each Connection has a process-unique id; the mirror works only on the connection it was last started on: handle() given another connection does nothing and returns false, set() is NotLive, and watch, unwatch and watch_all only record what is wanted
- a recovery removes managers the device no longer lists or lists with another class ID
- during a recovery identity() shows the identity read before until the re-read is complete
- a watch of an object whose class ID changed across a recovery is dropped with the old object
- mirror_tcp waits first_retry_ms after a failed attempt or a loss, doubled after each attempt that does not reach Live, up to max_retry_ms; a sync that reaches Live starts it again from first_retry_ms
- MirrorHandle keeps watch, unwatch and watch_all as each object's latest wish, watch_all clearing those before it, until the task hands them to the mirror on a connection
- a write MirrorHandle::set queued that the mirror then refuses ends with WriteFailed carrying the mirror's error; one still queued when the connection is lost carries Closed with the connection's reason
- an attempt to connect fails when refused, past connect_timeout_ms, or when its connection is lost before the sync reaches Live; MirrorHandle::failed_attempts counts them since the mirror was last Live, and each wakes the wake function
