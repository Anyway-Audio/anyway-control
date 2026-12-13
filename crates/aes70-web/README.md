# aes70-web

AES70 (OCA) in the browser: the `aes70-controller` core wrapped for a web
page that controls one device, or many, over WebSocket. It has no I/O and
no clock: the page's script opens the sockets, moves the bytes and keeps the
time, and this crate does everything else (the OCP.1 connection, the live
mirror of the device, requests, subscriptions, reconnection, keep-alive
lapses). Built for `wasm32-unknown-unknown` with the feature `wasm`, it is a
WebAssembly module with a JavaScript class `Engine`; natively it is plain
Rust, and every layer is tested natively against a real `aes70-device`
device in memory.

This crate is early: expect its API to change between alpha releases. The
browser side's WebSocket glue and the page are not here yet, nor is a
WebSocket server (see "What is not there").

## Three layers

1. `Session`: one device over one transport at a time. Bytes in
   (`receive`), bytes out (`transmit`), time in as milliseconds, the next
   deadline out (`next_deadline`, then `handle_timeout`). It holds a
   `Connection` and a `Mirror`, the requests and subscriptions the host
   made, and the reconnection schedule, and gives `Event`s.
2. `Engine`: a `Session` behind the JavaScript-facing API, all values as
   JSON text and all names as the model spells them (`"Gain"`,
   `"SetGain"`, `"PropertyChanged"`, or IDs `"4.1"`). Tested natively.
3. `bindings` (feature `wasm`): the wasm-bindgen exports, `Engine` in
   JavaScript, one call per `Engine` method; JSON text becomes JavaScript
   values through `JSON.parse` and back through `JSON.stringify`.

## The host's loop

After every call into the session (or the `Engine`):

1. `transport()`: the ID of the transport the session wants open. Close
   any open socket with another ID (or when it is `None`); open one for
   the ID when none is open, then `opened(id, now)` (Rust:
   `transport_opened`), or `closed(id, now)` when it fails.
2. `transmit()`: send these bytes on the open socket.
3. `takeChanges()` (Rust: `poll_event` until `None`).
4. `nextDeadline()`: one timer for it, replacing the last, that calls
   `handleTimeout(now)`.

Socket events report with their transport's ID: `receive(id, bytes, now)`
for each message, `closed(id, now)` when it closes. Events of a socket the
session no longer wants do nothing, so a late `close` of an old socket
cannot end the new one. `now` is `performance.now()`; a time earlier than
one given before counts as the latest given.

A page with many engines holds one `Engine` each, all in one wasm
instance; each has its own connection and mirror, bounded by
`maxTotalBytes`, and nothing is shared between them.

The same loop in Rust, the "transport" here an `aes70-device` `Device`
in memory:

```rust
use aes70_device::controls::Gain;
use aes70_device::{Device, DeviceInfo};
use aes70_web::{Event, Options, Session, State};

let mut device = Device::new(DeviceInfo::default(), aes70_device::Limits::default());
let gain = device.add(device.root(), "Gain", Gain::new("Gain", -80.0..=12.0, -6.0))?;
let mut session = Session::new(Options::default(), 0);

// The session asks for a transport at once: "open" one.
let id = session.transport().expect("a transport wanted");
let seat = device.connect(0).expect("a free session").session;
session.transport_opened(id, 0);
// Move bytes until neither side has any.
loop {
    let up = session.transmit();
    device.receive(seat, &up, 0);
    let mut down = Vec::new();
    device.transmit(seat, &mut down);
    if up.is_empty() && down.is_empty() {
        break;
    }
    session.receive(id, &down, 0);
}
assert_eq!(session.state(), State::Live);
assert_eq!(session.mirror().find("Gain"), Ok(gain.ono()));
let mut events = Vec::new();
while let Some(e) = session.poll_event() {
    events.push(e);
}
assert!(events.contains(&Event::State(State::Live)));
// Nothing due before the next keep-alive.
assert!(session.next_deadline().is_some_and(|t| t <= 1000));
# Ok::<(), aes70_device::AddError>(())
```

## States, and what the page does

| State | Meaning | The page |
|---|---|---|
| `connecting` | A transport is wanted and not open yet | open a WebSocket for `transport()`; `opened` when it opens |
| `syncing` | Open; the mirror reads the device | move bytes |
| `live` | The mirror holds the device and follows it | move bytes; show and edit |
| `waiting` | The transport was lost or an attempt failed; `reason` says why, `retryAt` when the next attempt is | close the socket; show the last values greyed (the mirror keeps them, `stale`); `retryNow()` to skip the wait |
| `closed` | `close()`, or a loss with `reconnect` off | close the socket; drop the engine |

Reasons: the connection core closed it (bytes that do not decode, nothing
heard for three keep-alive intervals, a limit passed), the transport
closed, the transport did not open within `connectTimeoutMs`, a new
keep-alive interval, or `close()`.

Waits between attempts: 1 s after a failure, doubled after each attempt
that does not reach `live`, up to 30 s, each shortened at random by up to
a quarter (so that many engines lost at once do not all come back at
once); reaching `live` starts again from 1 s. Reads and calls need an
open transport and are not queued across a loss; edits through the mirror
need `live`.

## Keep-alives and hidden tabs

The connection sends a keep-alive declaring its interval (1 s by default)
and the device answers in kind; a device closes a session that sends
nothing for three intervals, and the session closes a connection that
hears nothing for three. Browsers throttle timers in hidden tabs (Chrome:
at most once a second, then once a minute after some minutes hidden;
UNVERIFIED in detail, and it changes), so `handleTimeout` can come late.
Three things help:

- Every `receive` also runs what is due. The device's own keep-alives
  arrive as messages every interval, and each carries the page's keep-alive
  out, as long as the browser delivers WebSocket messages to a hidden tab
  (UNVERIFIED in browsers; tested here with a host whose timer never
  fires).
- `setKeepAlive(ms, now)` asks for another interval. The interval is
  declared when a connection starts, so with a socket open the session
  drops it and asks at once for a new one (reason "reconnecting with a new
  keep-alive interval", no wait, no failed attempt); the mirror recovers on
  it, and tells only what changed. 30 s lets a device wait 90 s, enough for
  timers that fire once a minute.
- A call later than the next deadline by one keep-alive interval or more
  gives a `lapse` change (`due`, `now`, `lateMs`): the device may have
  dropped the session. If it did, its socket closes and the session
  reconnects by itself.

What a page should do on `visibilitychange`:

- `document.hidden` becomes true: if the page must keep its sessions
  while hidden, `setKeepAlive(30000, now)` on each engine (one reconnect
  each); a view-only page can leave them.
- It becomes visible again: call `handleTimeout(now)` on each engine
  (timers may have been held back), then `retryNow(now)` on those
  `waiting`, then `setKeepAlive(1000, now)` if it was raised. Treat a
  `lapse` as "the values may be old": they become current again when the
  connection is live, or after a recovery.

A page that must never miss a keep-alive can run its engines in a
dedicated Worker, where throttling may not apply (UNVERIFIED).

## The JavaScript API

`now` is always `performance.now()`. Methods that fail throw an `Error`
with a message. Values cross as JSON (see "Values").

```text
new Engine(now, options?)        options: {keepAliveMs, commandTimeoutMs,
                                 firstRetryMs, maxRetryMs, connectTimeoutMs,
                                 reconnect, seed, maxObjects, maxTotalBytes,
                                 readLabels, maxNotifications}, all optional
transport(): number | undefined  the socket to have open
opened(id, now)                  receive(id, bytes: Uint8Array, now)
closed(id, now)                  transmit(): Uint8Array
handleTimeout(now)               nextDeadline(): number | undefined
retryNow(now)                    setKeepAlive(ms, now)
close(now)
state(): {state, reason, retryAt, failedAttempts, keepAliveMs, truncated}
identity(): {name, model, manufacturer, serial, version}
find(rolePath): number           the object number, e.g. find("Ch 1/Gain")
treeGeneration(): number         moves when the tree changes
objects(): [{ono, path, role, label, class, classId, exactClass, owner,
             members, membersRead, watched, followed}]
object(ono): {...} | null
class(ono): {name, classId, properties: [{name, id, type, get, set}],
             methods: [{name, id, inputs: [{name, type}], outputs}],
             events: [{name, id, type}]}
watch(ono, now)   unwatch(ono, now)   watchAll(now)
value(ono, property): {property, id, state, value, min, max}
set(ono, property, value, now)   a checked write through the mirror
read(ono, property, now): number            a request; its answer comes as a change
call(ono, method, args: [], now): number    one value per input
callRaw(ono, level, index, paramCount, bytes, now): number
subscribe(ono, event, now)   unsubscribe(ono, event, now)
takeChanges(): [{type, ...}]
```

`property`, `method` and `event` are names (`"Gain"`, `"OcaGain.Gain"`,
`"SetGain"`, `"PropertyChanged"`, any case) or IDs (`"4.1"`). `state` of
a value is `current`, `stale` (the connection was lost), `notRead` or
`unreadable` (with `error`).

### Changes

Each change has a `type`:

- `state`: `state`, and for `waiting` and `closed` `reason`, for
  `waiting` `retryAt`.
- `identity`: read it with `identity()`.
- `objectAdded`, `objectRemoved`, `object` (its entry changed: read it
  with `object(ono)`): `ono`. Objects found by the first sync are not
  announced one by one: read `objects()` when `live` comes, and again
  whenever `treeGeneration()` has moved.
- `property`: `ono`, `property`, `id`, `state`, `value`, `min`, `max`.
- `writeFailed`: `ono`, `property`, `id`, `error`.
- `answer`: `request`, `ok`, and `value` (`min`, `max`) for a read,
  `outputs` for a call, `paramCount` and `bytes` for a raw call, `error`
  when `ok` is false.
- `subscribed`: `ono`, `event`, `ok`, `error`; once per connection.
- `notification`: `ono`, `event`, `name`, and `value` (for
  `PropertyChanged` also `property` and `id`); `data` (bytes) when it
  cannot be decoded, `exception: true` for an exception notification.
- `lapse`: `due`, `now`, `lateMs`.
- `exception` (`ono`), `overflow` (changes were lost: read again what is
  shown), `truncated` (the device has more than the limits let the mirror
  hold), `ended` (the last change after `close()`).

### Values

One converter for every type, guided by the model's type descriptions
(`aes70_web::value`):

| AES70 | JSON |
|---|---|
| boolean | `true` / `false` |
| integers up to 32 bits, enum, bitset | number |
| 64-bit integers | number when within ±2^53, else a decimal string; either is read |
| float32, float64 | number; `"NaN"`, `"Infinity"`, `"-Infinity"` for those |
| string | string |
| blob, long blob, opaque | array of byte numbers (a plain array, not a `Uint8Array`) |
| bitstring | array of booleans |
| class ID | array of numbers |
| list, array | array |
| 2-D list, 2-D array | array of rows |
| map, multimap | array of `[key, value]` pairs; read also as an object when the key is a string |
| variant | `{"variant": 0 or 1, "value": ...}` |
| struct | object by the model's field names (`{"ONo": 4097, "ClassIdentification": {...}}`) |

An enum is read from its number or from an item's name, in any case.
`OcaAnyValue` has no type to read it as: such a value cannot be written
by name (`callRaw` can).

Why a dynamic value and not generated per-class bindings: the class table
(about 140 KB of data) is in the module anyway, since the mirror needs it
to know each class's properties; generated bindings per class and type
would add code for each of the model's classes and types on top of it,
where one converter walks the descriptions already there. JSON text
crosses the boundary as one string per call, read by the engine's own
small reader (no serde) and by the browser's `JSON.parse`.

## Sizes

`scripts/web-size.sh` builds the module in release (profile
`wasm-release`: opt-level `z`, LTO, one codegen unit, `panic = "abort"`),
runs wasm-bindgen, and prints the sizes raw and gzipped. Measured with
rustc 1.100.1 and wasm-bindgen 0.2.130:

| | raw | gzip -9 |
|---|---|---|
| the module, after wasm-bindgen | 551,285 | 182,526 |
| the same, brotli -q 11 | | 149,513 |
| the JavaScript glue (`--target web`) | 18,587 | 3,993 |
| wasm-opt -Oz (binaryen 133), not used | 502,110 | 201,473 |

wasm-opt makes the module smaller raw but larger gzipped, so it is not
used. Of the module, about 168 KB is read-only data (the class table, its
names and the type descriptions) and about 120 KB is `BTreeMap` code,
copied for each key and value type of the controller core's mirror and
connection; this crate's own code is about 53 KB.

## Features

| Feature | What it brings |
|---|---|
| `wasm` | module `bindings`: the wasm-bindgen exports (`Engine`); depends on `wasm-bindgen` |

Without a feature the crate is the pure `Session`, `Engine`, `json` and
`value`, with no dependency but `aes70-controller`.

## Rust version

`aes70-web` declares Rust 1.83, `aes70-controller`'s (wasm-bindgen 0.2.130
declares 1.81). `scripts/check.sh` checks it with 1.83.0 when that
toolchain is installed. The wasm-bindgen command-line tool must be the
exact version of the library in `Cargo.lock`; the scripts check it.

## What is not there

- The browser's WebSocket glue (`web-sys`) and the page; the WebSocket
  server (`aes70-net`, planned). The Node test (`scripts/web-node-test.sh`)
  relays bytes over TCP to `aes70-net`'s `virtual-amp` example.
- No discovery: the page is given addresses.
- Edits are not queued across a loss.
- Checked against `aes70-device` in memory and, through Node, over TCP;
  not in a browser, not against other devices.

## Provisional rules

`aes70_web::PROVISIONAL` lists this crate's rules that neither the
standard nor the wire-format notes settle, one line each:

- a session asks for its first transport when it is made; a transport not opened within connect_timeout_ms, or closed before the mirror is Live, is a failed attempt
- the wait after a failed attempt or a loss starts at first_retry_ms and doubles after each attempt that does not reach Live, up to max_retry_ms; reaching Live starts it again from first_retry_ms; each wait is shortened by a random part of up to a quarter of it
- a keep-alive interval set while a transport is open with another interval drops that transport and asks at once for a new one, with no wait and no failed attempt counted
- a call into the session later than the connection's next deadline by the keep-alive interval or more is a lapse, given once per deadline; with a keep-alive interval of 0 there are none
- every receive runs what is due, as handle_timeout does
- the host's subscriptions are made again on every connection, each answer given; notifications past max_notifications are dropped and counted
- reads and calls need an open transport and are not queued across a loss; those open when it is lost fail with Closed
