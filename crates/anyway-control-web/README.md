# anyway-control-web

AES70 (OCA) in the browser: the `anyway-control-client` core wrapped for a web
page that controls one device, or many, over WebSocket. It has no I/O and
no clock: the page's script opens the sockets, moves the bytes and keeps the
time, and this crate does everything else (the OCP.1 connection, the live
mirror of the device, requests, subscriptions, reconnection, keep-alive
lapses). Built for `wasm32-unknown-unknown` with the feature `wasm`, it is a
WebAssembly module with a JavaScript class `Engine`; natively it is plain
Rust, and every layer is tested natively against a real `anyway-control-device`
device in memory.

This crate is early: expect its API to change between alpha releases. The
browser side's WebSocket glue is the page's own script, not in this crate
(see "What is not there"); `anyway-control-net`'s `virtual-amp` example serves a
small demo page built on it (`crates/anyway-control-net/examples/virtual-amp-page`).

## Use it

```toml
[dependencies]
anyway-control-web = "=0.1.0-beta.12"   # add features = ["wasm"] to build the module
```

A pre-release version is not chosen by `^` or `*` requirements, so name it
as above (`cargo add anyway-control-web@=0.1.0-beta.12`). Building the WebAssembly
module needs the `wasm32-unknown-unknown` target and the wasm-bindgen
command-line tool of the exact version in your `Cargo.lock`.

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
   `handleTimeout(now)`. Clamp the delay to 2,147,483,647 ms (2^31 - 1):
   a browser fires a `setTimeout` longer than that at once.

```text
const due = engine.nextDeadline();
clearTimeout(timer);
if (due !== undefined) {
  const delay = Math.min(Math.max(due - performance.now(), 0), 2147483647);
  timer = setTimeout(() => { engine.handleTimeout(performance.now()); loop(); }, delay);
}
```

Socket events report with their transport's ID: `receive(id, bytes, now)`
for each message, `closed(id, now)` when it closes. Events of a socket the
session no longer wants do nothing, so a late `close` of an old socket
cannot end the new one. `now` is `performance.now()`; a time earlier than
one given before counts as the latest given.

The waits between attempts are jittered from a seed. `new Engine` draws
it from `crypto.getRandomValues` (or `Math.random` where there is no
`crypto`), unless the options give `seed`; in Rust, `Options::new(seed)`
takes it, and there is no `Default`, so a host cannot forget it. Two
sessions with the same seed, lost at the same moment, come back at the
same moment.

A page with many engines holds one `Engine` each, all in one wasm
instance; each has its own connection and mirror, bounded by
`maxTotalBytes`, and nothing is shared between them.

The same loop in Rust, the "transport" here an `anyway-control-device` `Device`
in memory:

```rust
use anyway_control_device::controls::Gain;
use anyway_control_device::{Device, DeviceInfo};
use anyway_control_web::{Event, Options, Session, State};

let mut device = Device::new(DeviceInfo::default(), anyway_control_device::Limits::default());
let gain = device.add(device.root(), "Gain", Gain::new("Gain", -80.0..=12.0, -6.0))?;
// A real host draws the seed from a random source.
let mut session = Session::new(Options::new(0x5eed), 0);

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
assert!(events
    .iter()
    .any(|e| matches!(e, Event::State { state: State::Live, .. })));
// Nothing due before the next keep-alive.
assert!(session.next_deadline().is_some_and(|t| t <= 1000));
# Ok::<(), anyway_control_device::AddError>(())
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
that does not stay `live` for 10 s (`STABLE_LIVE_MS`), up to 30 s, each
shortened at random by up to a quarter (so that many engines lost at once
do not all come back at once); staying `live` for 10 s starts again from
1 s and sets `failedAttempts` to 0. So a device that reaches `live` and
then fails at once still backs off. Reads and calls need an open
transport and are not queued across a loss; edits through the mirror
need `live`.

## Keep-alives and hidden tabs

The connection sends a keep-alive declaring its interval (1 s by default)
and the device answers in kind; a device closes a session that sends
nothing for three intervals, and the session closes a connection that
hears nothing for three. Browsers throttle timers in hidden tabs (Chrome:
at most once a second, then once a minute after some minutes hidden;
UNVERIFIED in detail, and it changes), so `handleTimeout` can come late.
Three things help:

- Every `receive` also runs what is due (all but a keep-alive change
  waiting for its 10 s floor, which `handleTimeout` makes). The device's own keep-alives
  arrive as messages every interval, and each carries the page's keep-alive
  out, as long as the browser delivers WebSocket messages to a hidden tab
  (UNVERIFIED in browsers; tested here with a host whose timer never
  fires).
- `setKeepAlive(ms, now)` asks for another interval. The interval is
  declared when a connection starts, so with a socket open the session
  drops it and asks at once for a new one (reason "reconnecting with a new
  keep-alive interval", no wait, no failed attempt); the mirror recovers on
  it, and tells only what changed. 30 s lets a device wait 90 s, enough for
  timers that fire once a minute. A change comes no sooner than 10 s
  (`KEEP_ALIVE_CHANGE_MIN_MS`) after the socket opened: one made earlier
  waits until then (its time is in `nextDeadline()`), and a change back to
  the interval in use cancels it. A page flipping the interval on every
  `visibilitychange` thus opens at most one socket per 10 s per engine.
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
  `waiting`, then `setKeepAlive(1000, now)` if it was raised. A tab
  hidden and shown again within 10 s of a socket opening has its change
  wait for the floor, or cancelled when it is back to the interval in
  use. Treat a
  `lapse` as "the values may be old": they become current again when the
  connection is live, or after a recovery.

A page that must never miss a keep-alive can run its engines in a
dedicated Worker, where throttling may not apply (UNVERIFIED).

## The JavaScript API

`now` is always `performance.now()`. Methods that fail throw an `Error`
with a message. Values cross as JSON (see "Values").

Every number given is checked, and a bad one throws (JavaScript's own
conversion to a 32-bit integer would wrap it into another number without
a word): object numbers and transport IDs are whole numbers in
0..4294967295, levels and indexes 0..65535, `paramCount` 0..255,
`setKeepAlive`'s interval 0..4294967295 ms, option numbers 0..2^53 - 1
(`maxEvents`, `maxObjects`, `maxTotalBytes` and `maxChanges` also within
the module's 32-bit sizes, 0..4294967295). A number parameter must be a
JavaScript number: `null`, `undefined`, a string (even `"5"`), a boolean,
an array or an object throws, naming the parameter. NaN, infinities,
negative numbers, fractions and numbers past the range throw. `now` must be a finite number from 0 to 2^53 - 1; its fraction
(which `performance.now()` has) is dropped. Bytes given (`receive`,
`callRaw`) are a `Uint8Array` or an `ArrayBuffer`; anything else throws.

```text
new Engine(now, options?)        options: {keepAliveMs, commandTimeoutMs,
                                 firstRetryMs, maxRetryMs, connectTimeoutMs,
                                 reconnect, seed, maxObjects, maxTotalBytes,
                                 readLabels, recheckMs, quietRecheckMs, maxEvents, maxChanges}, all
                                 optional
transport(): number | undefined  the socket to have open
opened(id, now)                  receive(id, bytes: Uint8Array | ArrayBuffer, now)
closed(id, now)                  transmit(): Uint8Array
handleTimeout(now)               nextDeadline(): number | undefined
retryNow(now)                    setKeepAlive(ms, now)
close(now)                       setRole(role)  "viewer", "operator", "admin" or ""
state(): {state, reason, retryAt, failedAttempts, keepAliveMs, truncated,
          droppedNotifications, droppedEvents}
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
callRaw(ono, level, index, paramCount, bytes: Uint8Array | ArrayBuffer, now): number
subscribe(ono, event, now)   unsubscribe(ono, event, now)
takeChanges(): [{type, ...}]
```

`property`, `method` and `event` are names (`"Gain"`, `"OcaGain.Gain"`,
`"SetGain"`, `"PropertyChanged"`, any case) or IDs (`"4.1"`). `state` of
a value is `current`, `stale` (the connection was lost, or its
notifications do not come), `notRead` or
`unreadable` (with `error`).

### Changes

Each change has a `type`:

- `state`: `state`, and for `waiting` and `closed` `reason`, for
  `waiting` `retryAt`: those of that transition, not of a later one
  (`state()` gives the current ones). `connecting`, `syncing` and `live`
  carry neither.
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
- `subscribed`: `ono`, `event`, `ok`, `error`; once per connection. None
  for a subscription unsubscribed before its answer came. A refused one
  (`ok` false, any error but the connection closing) is removed: subscribe
  again to retry.
- A refusal (Provisional): when the device answered `PermissionDenied` or
  `Locked`, an `answer`, `subscribed` or `writeFailed` change also has
  `refused` (`"permissionDenied"`: the session's role does not allow it;
  `"locked"`: something is locked against it) and `role`, the session's
  role as last given to `setRole`, or `null` when not known (the default;
  AES70 has no method that tells it, so the host learns it from the
  device's own API and passes it on). The page words the refusal ("ask an
  admin", "locked") and greys what the role cannot use. In Rust:
  `anyway_control_client::Error::refusal` and `Refusal`.
- An `error` is the error's text, for people; with it come `errorKind`,
  a stable name (`"status"`, `"timeout"`, `"closed"`, `"notLive"`, ...:
  `anyway_control_client::Error::kind`) and, when the device answered
  with a status, `status`, the `OcaStatus` by name (`"Locked"`,
  `"PermissionDenied"`, `"NotImplemented"`, `"DeviceError"`, ...), or
  `statusCode` for a status the model does not list. A page decides on
  `errorKind` and `status`; the text may change. The same members come
  with `unreadable` values. (`anyway_control_client::json::error_members`.)
- `notification`: `ono`, `event`, `name`, and `value` (for
  `PropertyChanged` also `property` and `id`); `data` (bytes) when it
  cannot be decoded, `exception: true` for an exception notification.
- `lapse`: `due`, `now`, `lateMs`.
- `dropped`: `notifications`, `events`, the totals so far.

`maxEvents` (default 4096) bounds the `notification`, `state`,
`subscribed` and `lapse` changes waiting to be taken. Past it a
`notification`, `subscribed` or `lapse` is dropped and counted, and a
`state` replaces the latest `state` waiting (counted in `events`) and
takes its place in the order: while the queue is full, the order between
kinds of change is not kept. One `dropped` waits at a time, kept up to
date. Answers and `dropped` are outside the bound; instead `read`, `call`
and `callRaw` throw "busy" while the changes waiting and the requests open
reach `maxEvents`, so at most 2 × `maxEvents` + 1 of these changes wait
(8,193 by default). The mirror's changes (`identity`, `object...`,
`property`, `writeFailed` and the rest) have their own bound,
`maxChanges` (default 4096), past which they give `overflow`.
- `notifications` (`on`): the device's notifications went off for every
  controller, or came back. Off: every value is now `stale`, with no
  `property` change each; on: every value is `current` but those being
  read again, which come as `property`. Read again what is shown; what you
  follow with `subscribe` was not told of either.
- `locked` (`ono`, `locked`): another controller holds, or no longer
  holds, a lock against reading on the watched object (or on the device
  manager, which locks every object). While it does the object's values
  are `stale` (one never read is `unreadable`, error Locked) and the
  device sends none of its changes; show it as locked by another
  controller, not as its last value. When it ends the values are read
  again and come as `property`.
- `exception` (`ono`), `overflow` (changes were lost: read again what is
  shown), `truncated` (the device has more than the limits let the mirror
  hold), `ended` (the last change after `close()`).

### Values

One converter for every type, guided by the model's type descriptions
(`anyway_control_web::value`, which is
`anyway_control_client::json::value`): the one JSON form of AES70 values,
version 1 (`VALUE_JSON_VERSION`). The command-line tool
(`anyway-control --json`) writes the same form, so a value gives the same
JSON in both.

| AES70 | JSON |
|---|---|
| boolean | `true` / `false` |
| integers up to 32 bits, enum, bitset | number |
| 64-bit integers | number when within ±2^53, else a decimal string; either is read |
| float32, float64 | number; `"NaN"`, `"Infinity"`, `"-Infinity"` for those (a device's NaN or infinity is given as that string, since JSON has none, and the strings set them); a number too large for the type is refused, not made an infinity |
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
runs wasm-bindgen, and prints the sizes raw and gzipped; it fails when
the module is more than 200,000 bytes gzipped, the budget for this stage.
Measured with rustc 1.100.1 and wasm-bindgen 0.2.130:

| | raw | gzip -9 |
|---|---|---|
| the module, after wasm-bindgen | 564,209 | 186,135 |
| the same, brotli -q 11 | | 152,467 |
| the JavaScript glue (`--target web`) | 21,266 | 4,312 |
| wasm-opt -Oz (binaryen 133), not used | 513,873 | 207,043 |

The platform seed (`crypto.getRandomValues`, `Math.random`) costs 376
bytes of module (164 gzipped) and 814 bytes of glue; it uses two
wasm-bindgen imports, not `js-sys` or `web-sys`. Taking every number
as a `JsValue` and checking it is a JavaScript number costs 5,312 bytes
of module (1,417 gzipped); the glue is 26 bytes smaller raw, 19 larger
gzipped.

wasm-opt makes the module smaller raw but larger gzipped, so it is not
used. Of the module, about 168 KB is read-only data (the class table, its
names and the type descriptions) and about 120 KB is `BTreeMap` code,
copied for each key and value type of the controller core's mirror and
connection; this crate's own code is about 53 KB.

## Features

| Feature | What it brings |
|---|---|
| `wasm` | module `bindings`: the wasm-bindgen exports (`Engine`); depends on `wasm-bindgen` |
| `secure` | module `secure`: a page's end of the secure transport of `anyway-control-net` inside a WebSocket (TLS 1.3 by rustls on ring), with the asking to be approved; its rules are in the repository's `docs/design/secure-control.md` |
| `secure-wasm` | module `secure_bindings`: `SecureLink`, its JavaScript class, without `Engine`, for a module of its own that a page fetches only when it needs it; ring's C needs a clang that has the target wasm32 |

Without a feature the crate is the pure `Session`, `Engine`, `json` and
`value`, with no dependency but `anyway-control-client`.

## Rust version

Rust 1.95, the workspace's `rust-version` (every Anyway repository uses
the same one). `scripts/msrv.sh` checks the crate on 1.95.0.
The wasm-bindgen command-line tool must be the exact version of the
library in `Cargo.lock`; the scripts check it.

## What is not there

- The browser's WebSocket glue (`web-sys`): a page opens its sockets in
  its own script, as `anyway-control-net`'s demo page
  (`crates/anyway-control-net/examples/virtual-amp-page/page.mjs`) does. The Node test
  (`scripts/web-node-test.sh`, part of `scripts/check.sh` and of CI) is the
  page's script: it opens a WebSocket with Node's built-in `WebSocket`
  (Node 22 or newer; it sends no `Origin`, which the device accepts) to
  the web listener of `anyway-control-net`'s `virtual-amp` example and relays bytes
  to the module.
- No discovery: the page is given addresses.
- Edits are not queued across a loss.
- Checked against `anyway-control-device` in memory and, through Node, over WebSocket.
  It has never been run in a real browser, except one look in a headless
  Firefox on loopback; not on a phone, not against other devices.

## Limits set by the project

- Size: the module's 186,135 bytes gzipped are accepted for now; the
  budget for this stage is 200,000 bytes gzipped, and
  `scripts/web-size.sh` fails above it. Making the controller core's
  maps smaller (about 120 KB of `BTreeMap` code) is a later, separate
  task.
- `wasm-bindgen` is a caret dependency (`0.2.130`), and the CLI is
  checked against the version in `Cargo.lock` (see the manifest's
  comment for why).
- Publishing: this crate is first published as `0.1.0-alpha.6`; its version
  is the workspace's.

## Provisional rules

`anyway_control_web::PROVISIONAL` lists this crate's rules that neither the
standard nor the wire-format notes settle, one line each:

- a session asks for its first transport when it is made; a transport not opened within connect_timeout_ms, or closed before the session stayed Live for STABLE_LIVE_MS (10 s), is a failed attempt
- the wait after a failed attempt or a loss starts at first_retry_ms and doubles after each attempt that does not stay Live for STABLE_LIVE_MS, up to max_retry_ms; staying Live that long starts it again from first_retry_ms; each wait is shortened by a random part of up to a quarter of it, from Options::seed
- a keep-alive interval set while a transport is open with another interval drops that transport and asks at once for a new one, with no wait and no failed attempt counted, but no sooner than KEEP_ALIVE_CHANGE_MIN_MS (10 s) after that transport opened
- a call into the session later than the connection's next deadline by the keep-alive interval or more is a lapse, given once per deadline; with a keep-alive interval of 0 there are none
- every receive runs what is due, as handle_timeout does, except a keep-alive change waiting for KEEP_ALIVE_CHANGE_MIN_MS, which only handle_timeout makes
- the host's subscriptions are made again on every connection, each answer given; one refused (any error but Closed) is removed; the answer to one unsubscribed since is not given
- max_events bounds the notification, State, Subscribed and Lapse events waiting to be polled: past it a notification, Subscribed or Lapse is dropped and counted in one Dropped event, and a State replaces the latest State waiting, in that State's place, so the order between kinds of events is not kept while the queue is full; answers and the Dropped event are outside the bound, and reads and calls are Busy while the events waiting and the requests open reach max_events, so at most 2 * max_events + 1 events wait; the mirror's changes have their own bound, MirrorLimits::max_changes, and their own overflow change
- reads and calls need an open transport and are not queued across a loss; those open when it is lost fail with Closed
