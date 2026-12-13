# Plan 5a: Networking Crate — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One new crate, `aes70-net`, that holds every tokio adapter: the TCP adapters moved out of the two cores and made generic over the byte stream, a device server that owns any number of listeners, and the live mirror over any transport through a connect closure. The device core gains an idle rule for a full session table; the cores lose their `tokio` feature and drop to Rust 1.82. `oca` accepts `tcp://` and runs on `aes70-net`. Everything becomes `0.1.0-alpha.5`.

**Architecture:** The two sans-IO cores stay the only place protocol rules live. `aes70-net` depends on the cores (never the reverse) and is only plumbing: one device task that owns the `Device`, every listener and every stream; one controller task per connection that drives a `Connection` over a byte stream; a mirror supervisor that asks a closure for a fresh stream on every attempt. Both adapters read and write through `AsyncRead` / `AsyncWrite` only, so a TLS stream, a pipe or (plan 5c) a WebSocket shim is served like a TCP socket. Work order: cores first (each change testable in memory), then `aes70-net` built beside the old `tcp` modules, then `oca` moved over, then the old modules deleted, then the version.

**Tech Stack:** Rust 2021; cores `no_std` + `alloc` with no new dependency; `aes70-net` on tokio 1 (`net`, `rt`, `sync`, `time`), nothing else; clap and serde_json in `oca` only.

**Spec:** `docs/superpowers/specs/2026-12-13-plan-5-transports-design.md`, with its top section "Change 2026-12-13 (the maintainer): UDP is deferred": nothing about UDP or datagrams is built here. Facts: `docs/superpowers/overnight/plan-5-facts.md`. Builder's check: `docs/superpowers/overnight/plan-5-builder-check.md`. The earlier cut of this plan with UDP, `docs/superpowers/plans/2026-12-13-plan-5a-net-udp.md`, is kept for a later UDP plan and is not to be executed.

**Precondition:** `main` is at or after eae7041 (PR #8 merged, `0.1.0-alpha.4`). Work on a new branch `plan-5a-net` cut from `main`.

**Not in this plan:** UDP (deferred), discovery (5b), WebSocket (5c), TLS (on hold). Seams left for them: the generic stream entry points (`DeviceHandle::accept_stream`, `connect_stream`, the stream a `mirror` closure returns) are what a WebSocket shim and a user's TLS wrapper plug into; `ServerBuilder` can gain `.websocket(addr, path)` and `ListenerKind` is `#[non_exhaustive]`; `Server::bound()` is what an announcer reads; `mirror(connect, options)` takes a closure so discovery can resolve an instance again on every attempt; inside the controller adapter all reading and writing goes through one crate-private type (`Wire`, Task 5), so a datagram link is one more variant there and one more public constructor, with no change to `Client` or the supervisor. The device-name getter and change signal on `DeviceHandle` wait for 5b.

**Human checks (not tasks):** none is required. After Task 8 the maintainer may point AES70 Explorer at `virtual-amp` over TCP as before; nothing on the wire changes in this plan. If Rust 1.82.0 is not installed (`rustup toolchain list` shows 1.81.0, 1.85.0 and 1.88.0 today), the new 1.82 line of `scripts/check.sh` prints SKIP; installing it is the maintainer's call.

## Global Constraints

- Branch `plan-5a-net` from `main`. Nothing is pushed and nothing is published by this plan; the publish step is a dry run.
- One cargo command at a time on this 8 GB Mac: never in parallel, never in the background.
- The full check is `AES70_REQUIRE_MODEL=1 scripts/check.sh`; it must exit 0 before every commit, so the workspace builds and passes after every task.
- Every new source file (Rust, shell, Python) starts with the three-line MPL-2.0 notice, as `crates/aes70-device/src/setup.rs` and `scripts/check.sh` do; `Cargo.toml` files carry none, as today. The new crate directory holds its own `LICENSE`.
- Generated files are changed only through `tools/aes70-gen` (change the emitter, regenerate, commit the output); the generator's `--check` must stay clean.
- The cores (`aes70-model`, `aes70-ocp1`, `aes70-device`, `aes70-controller`) stay `#![no_std]` with `alloc`, build for `thumbv7em-none-eabihf`, and gain no dependency. Time in the cores is a `u64` of monotonic milliseconds given by the caller.
- Never read or copy AES70.js (GPL) or any commercial C++ library. Copy no code from any other implementation. The facts file is the source for what other implementations do; do not open `reference/` to settle a question this plan leaves open, ask instead.
- The public devices at aes70x.net are read-only: never set a property or call a method that changes them. Nothing in `scripts/check.sh` or in any test touches the network beyond loopback.
- Tests that wait on real sockets never use tokio's paused clock (`start_paused`, `tokio::time::pause`). Timings that need an exact clock are tested on the sans-IO cores with a hand-fed `now`. The six older tests that run paused over loopback are moved unchanged (the maintainer agreed; listed in Task 8); the rule binds every test this plan writes.
- Never `git add -A` or `git add .`: add files by name. `docs/superpowers/`, `reference/`, `.cargo/` and `.superpowers/` are git-ignored and never committed (this plan and `NEXT.md` included).
- Every commit message ends with the line `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`.
- Every rule that rests on a reading of other implementations rather than on the standard is marked `PROVISIONAL` in a code comment where it is implemented, is an entry of the crate's `PROVISIONAL: &[&str]`, and is listed word for word in that crate's README under "Provisional rules" (the existing `tests/provisional.rs` pattern keeps them in step; `aes70-net` gets the same const and test).
- Every public API change is listed in the README of its crate and in the root README under "Changes in 0.1.0-alpha.5". Each task adds its own lines when it makes the change; Task 9 only checks the list is complete.
- New settings structs are `#[non_exhaustive]` and built from `Default`; new fields of the existing `Limits` structs get a default and a doc line saying it. No `Limits` field is added that only UDP would need.
- No `unsafe` (the counting allocators of the hostile tests excepted). No panic reachable from network input: no indexing, `unwrap` or unchecked arithmetic on bytes, lengths or times a peer supplies. Every collection that grows from peer input has a bound in a `Limits` struct.
- A step that says "copy" a test file means: same tests, same assertions, only imports and helper paths changed; a moved test that fails is a finding to report, not to edit.

## Decisions taken while planning (each is a finding for the final report)

1. **`connect` returns `Option<Admitted>`** (the session plus the session evicted for it), a breaking change of the device core, as the spec asks.
2. **`subscribe_<event>` on the generated proxies** is today an inherent impl for `Proxy<tcp::Client>` inside `aes70-controller`; the client moves to another crate, where such an impl is not allowed. A new trait `aes70_controller::Subscriber` carries it (Task 2).
3. **The mirror's adapter surface becomes public** (`Mirror::turn`, `check_write`, `set_prepared`, `Prepared` and five more, today `pub(crate)` behind `tokio`): the supervisor now lives in another crate (Task 3).
4. **`ServerBuilder::start()` returns `(Server, DeviceHandle)`**, as `serve_tcp` does; the bound addresses are `Server::bound()`. It binds and spawns nothing; `Server::run()` is still awaited by the caller.
5. **No public `Link` type.** It existed in the earlier cut only to cover UDP. The controller side is generic over `AsyncRead + AsyncWrite + Unpin + Send + 'static`: `connect_stream(stream, limits)` and a `mirror` closure that returns a stream. A blanket "any stream or a UDP socket" trait is not possible later (the two impls would overlap in the compiler's eyes), so the UDP plan adds its own constructor beside these and a variant to the private `Wire`; nothing public of this plan has to change for it.
6. **Which device arguments `oca` refuses.** An argument with a scheme other than `tcp` is a usage error (exit 64). So is an argument with no scheme that does not end in `:<port>`, because that is what an instance name will look like; today such an argument reaches the resolver and ends with exit 2. That one exit code changes.
7. **Memory bound of the socket hostile tests.** The existing bounds are stated for the cores alone. Through the adapter a connection also holds one batch taken from the device and a 64 KiB read chunk, so the device-side test allows the core test's bound plus `max_queued_bytes` plus 1 MiB; the controller-side test uses the core test's bound as it is (`MirrorLimits::max_total_bytes + Limits::max_queued_bytes + 8 MiB`). A run past either is a finding, not a figure to raise.

## Review Focus

1. **A full stream table.** Expected: a newcomer is refused while every session is fresh; once a session without heartbeat has been silent `min_idle_evict_ms` it is closed, *its* socket sees end-of-file, and the newcomer is answered; a session with a heartbeat is never the one evicted; what the evicted session held (locks, subscriptions) is freed. Tests in Task 1 (core) and Task 4 (socket).
2. **A byte stream that moves one byte at a time** (what a user's TLS wrapper or 5c's WebSocket shim may do: short reads, short writes, `Pending` between them). Expected: both generic adapters and the mirror work over `tokio::io::duplex(1)` end to end, with no reliance on socket readiness calls. Tests in Tasks 4, 5 and 6.
3. **A hostile peer through the moved adapters.** Damaged, oversized and endless input over a real TCP socket, to the device server and to a mirroring controller. Expected: no panic, the hostile connection is closed by the core's rules, a well-behaved peer beside it is still answered, memory stays under the bound of decision 7 and returns to its baseline. Tests in Task 4 (device) and Task 6 (controller).
4. **A mirror's connect closure that misbehaves.** It returns an error, never finishes, or hands out a stream that dies before the mirror is `Live`. Expected: each is one failed attempt counted by `failed_attempts()`; with `reconnect` the closure is called again after the retry delay and may give another address; without it the feed ends with `Change::Ended`; nothing hangs past `connect_timeout_ms`. Tests in Task 6.
5. **Several listeners, and one that cannot bind.** Expected: every listener feeds the one session table (a seat taken on one port is taken on all); a bind failure fails `start` with the system's error and leaves nothing bound; `bound()` reports the ports the system chose; a stream given to a stopped server is refused, not lost silently. Tests in Task 4.

---

### Task 1: Device core: the idle rule, and `connect` reports what it evicted

**Files:**
- Modify: `crates/aes70-device/src/setup.rs` (`Limits`), `src/session.rs` (what the rule reads: whether a session has a heartbeat, when it last received), `src/device.rs` (`Device::connect`, new `Admitted`), `src/lib.rs` (export `Admitted`; `PROVISIONAL`), `src/testing.rs` (`Peer::connect`), `src/tcp.rs` (the one `device.connect(now)` call), `README.md` ("Limits", "What is not there yet" loses "No idle limit", new section "Changes in 0.1.0-alpha.5", "Provisional rules")
- Modify (callers of `connect`, mechanical): `crates/aes70-device/tests/core.rs`, `tests/hostile.rs`, `crates/aes70-controller/tests/support/mod.rs`, `tests/support/mirror.rs`, `tests/hostile.rs`, `crates/aes70-controller/README.md` (the doc test at "A generic read"), `tools/oca/src/watch_tests.rs`; root `README.md` (new section "Changes in 0.1.0-alpha.5", above the alpha.4 one). Find any other with `grep -rn "\.connect(" crates tools --include="*.rs" --include="*.md"`.
- Test: `crates/aes70-device/tests/core.rs`

**Interfaces:**
- Consumes: `Device::connect(&mut self, now: u64) -> Option<SessionId>`, `Session::new`, `Session::received`, `Device::close` (private), `Limits::max_sessions`.
- Produces:

```rust
// setup.rs, in Limits
/// How long a session must have been silent before a newcomer may take
/// its place in a full table, in ms (default 30_000).
pub min_idle_evict_ms: u64,

// device.rs, exported from lib.rs
/// What Device::connect did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Admitted {
    /// The new session.
    pub session: SessionId,
    /// The session closed to make room for it; its transport is to be closed.
    pub evicted: Option<SessionId>,
}
pub fn connect(&mut self, now: u64) -> Option<Admitted>;
```

- The rule (the maintainer's; new `PROVISIONAL` entry "when max_sessions sessions are open, a new one takes the place of the session without a heartbeat that has been silent longest, if that is at least min_idle_evict_ms; otherwise it is refused"): with fewer than `max_sessions` sessions open, nobody is evicted, however silent. With the table full, look only at sessions with no heartbeat (none sent, or turned off by a keep-alive of 0); take the one whose last received PDU (or opening) is oldest, the lowest `SessionId` on a tie; if `now` minus that time is at least `min_idle_evict_ms`, close it exactly as `Device::disconnect` does (queue dropped, subscriptions removed, locks released and announced) and admit the newcomer with `evicted: Some(it)`; else `None`. A session with a heartbeat is never evicted: its own three-interval rule ends it.
- In `src/tcp.rs` the call becomes `device.connect(now).map(|a| a.session)`: the evicted session's socket is already dropped by the loop's `connections.retain(|c| c.open && device.is_open(c.session))`.

- [ ] **Step 1: Failing tests** in `tests/core.rs` (change the existing `max_sessions` test to use `.session`; add):

```rust
fn two_seats(min_idle: u64) -> Device {
    let mut limits = Limits::default();
    limits.max_sessions = 2;
    limits.min_idle_evict_ms = min_idle;
    Device::new(info(), limits)
}
#[test]
fn full_table_refuses_while_everyone_is_fresh() {
    let mut dev = two_seats(30_000);
    let a = dev.connect(0).unwrap();
    assert_eq!(a.evicted, None);
    dev.connect(0).unwrap();
    assert_eq!(dev.connect(29_999), None);
    assert!(dev.is_open(a.session));
}
#[test]
fn full_table_evicts_the_longest_silent_session_without_heartbeat() {
    let mut dev = two_seats(30_000);
    let a = dev.connect(0).unwrap().session;
    let b = dev.connect(0).unwrap().session;
    dev.receive(b, &get_role_pdu(1), 10_000); // any whole command PDU: b was heard at 10 s
    let c = dev.connect(30_000).unwrap();
    assert_eq!(c.evicted, Some(a));
    assert!(!dev.is_open(a) && dev.is_open(b) && dev.is_open(c.session));
    assert_eq!(dev.connect(39_999), None);            // b silent 29_999 ms, c fresh
    assert_eq!(dev.connect(40_000).unwrap().evicted, Some(b));
}
#[test]
fn a_session_with_a_heartbeat_is_never_evicted() {
    let mut dev = two_seats(30_000);
    let a = dev.connect(0).unwrap().session;
    let b = dev.connect(0).unwrap().session;
    dev.receive(a, &keep_alive_bytes(KeepAlive::Seconds(600)), 0);
    let c = dev.connect(60_000).unwrap();
    assert_eq!(c.evicted, Some(b));                   // not a, though just as silent
    dev.receive(c.session, &keep_alive_bytes(KeepAlive::Seconds(600)), 60_000);
    assert_eq!(dev.connect(200_000), None);           // both have a heartbeat: nobody to evict
    assert!(dev.is_open(a));
}
#[test]
fn a_heartbeat_turned_off_makes_a_session_evictable_again() { /* keep-alive 600 s, then keep-alive 0 at 1_000; with the table full a newcomer at 31_000 evicts it */ }
#[test]
fn room_left_means_nobody_is_evicted() { /* max 2, one session silent for an hour, connect => evicted None, the old one open */ }
#[test]
fn eviction_frees_what_the_session_held() {
    /* a locks a Gain (1.3) and subscribes to something; b subscribes to the Gain's PropertyChanged.
       After a is evicted: dev.subscriptions_held(a) == 0, and b's Peer::take_notifications()
       holds one PropertyChanged of 1.6 (LockState) = NoLock for the Gain. */
}
```

  `get_role_pdu` and `keep_alive_bytes`: use the helpers the test files already have (`tests/keepalive.rs` has `keep_alive_bytes`), or add them beside `info()`.

- [ ] **Step 2: Run; expect compile failures** on `.session` / `min_idle_evict_ms` (`cargo test -p aes70-device --test core`).
- [ ] **Step 3: Implement** `Admitted`, the field (default 30_000) and the rule in `Device::connect`; update the callers listed under Files (each is `.connect(..)` followed by `.session` or `.map(|a| a.session)`).
- [ ] **Step 4: Run the device and controller tests; expect PASS** (`cargo test -p aes70-device --features tokio`, then `cargo test -p aes70-controller --features tokio`, then `cargo test -p oca`).
- [ ] **Step 5: Docs.** Device README: "Limits" gains the rule in two sentences; "What is not there yet" drops "No idle limit…"; "Changes in 0.1.0-alpha.5" lists `Limits::min_idle_evict_ms`, `Admitted`, the new return type of `connect` (breaking) and the rule; the `PROVISIONAL` entry is mirrored. Root README gets the same lines under its own new "Changes in 0.1.0-alpha.5".
- [ ] **Step 6: Full check, commit** — `feat(device): a full session table evicts the longest-silent session without heartbeat`

---

### Task 2: Controller core: `Subscriber`, so generated `subscribe_<event>` methods work with any client

**Files:**
- Modify: `crates/aes70-controller/src/proxy.rs` (the trait; `support` re-exports it), `src/lib.rs` (export), `src/tcp.rs` (`impl Subscriber for Client`, until Task 8 deletes the file), `tools/aes70-gen/src/emit/controller.rs` (`class_events`: the `subscribe_impl` block and its doc text), `tools/aes70-gen/tests/controller.rs` (the assertions on the emitted impl), `tools/aes70-gen/tests/fixtures/mini_controller.rs` (only if it holds a subscribe impl), `crates/aes70-controller/README.md` ("Generated calls, proxies and notification readers", new "Changes in 0.1.0-alpha.5"), root `README.md`
- Regenerate: `crates/aes70-controller/src/generated.rs`
- Create: `crates/aes70-controller/tests/subscriber.rs`

**Interfaces:**
- Consumes: `Caller`, `TypedEvent<T>`, the proxies' `caller()` and `ono()`; today's emitted block `#[cfg(feature = "tokio")] impl crate::generated::XProxy<crate::tcp::Client> { pub async fn subscribe_x(&self) -> Result<crate::tcp::TypedSubscription<T>, Error> }`.
- Why: an inherent impl for `XProxy<Client>` must live in the crate that defines `XProxy`; once `Client` is in `aes70-net` that crate cannot name it.
- Produces:

```rust
// proxy.rs, exported as aes70_controller::Subscriber
/// A Caller that can also subscribe to typed events: what a client of a running connection is.
pub trait Subscriber: Caller {
    /// The client's typed subscription to events carrying a T.
    type Typed<T: Send + 'static>: Send;
    /// Subscribes to "event" of object "emitter".
    fn subscribe_event<T: Send + 'static>(
        &self,
        emitter: u32,
        event: TypedEvent<T>,
    ) -> impl core::future::Future<Output = Result<Self::Typed<T>, Error>> + Send;
}

// emitted, per class with typed events, with no cfg attribute
impl<C: Subscriber> crate::generated::OcaCounterNotifierProxy<C> {
    pub async fn subscribe_counter_update(
        &self,
    ) -> Result<C::Typed<aes70_model::OcaCounterUpdateEventData>, Error> {
        Subscriber::subscribe_event(self.caller(), self.ono(), COUNTER_UPDATE_EVENT).await
    }
}

// tcp.rs
impl Subscriber for Client { type Typed<T: Send + 'static> = TypedSubscription<T>; /* delegates to Client::subscribe_event */ }
```

- [ ] **Step 1: Failing tests**

```rust
// tools/aes70-gen/tests/controller.rs: replace the two tcp::Client assertions with
assert!(flat(&src).contains("impl<C: Subscriber> crate::generated::OcaCounterNotifierProxy<C> {"));
assert!(flat(&src).contains("pub async fn subscribe_counter_update( &self, ) -> Result<C::Typed<aes70_model::OcaCounterUpdateEventData>, Error>"));
assert!(!src.contains("feature = \"tokio\""));
assert!(!src.contains("crate::tcp::"));

// crates/aes70-controller/tests/subscriber.rs: a client that is neither tokio nor TCP
struct Fake;
impl Caller for Fake { /* every call ends Err(Error::Busy) */ }
impl Subscriber for Fake {
    type Typed<T: Send + 'static> = (u32, TypedEvent<T>);
    /* answers Ok((emitter, event)) */
}
#[test]
fn a_proxy_subscribes_through_any_subscriber() {
    let proxy = OcaCounterNotifierProxy::new(Fake, 4100);
    let (emitter, event) = block_on(proxy.subscribe_counter_update()).unwrap();
    assert_eq!(emitter, 4100);
    assert_eq!(event.id(), EventId { level: 3, index: 1 });
    assert!(core::ptr::eq(event.class(), &aes70_model::OCA_COUNTER_NOTIFIER));
}
```

  `block_on`: a ten-line poll loop with a no-op waker in the test file (the future is ready at once); no runtime.

- [ ] **Step 2: Run; expect failures** (`cargo test -p aes70-gen --test controller`; the new controller test does not compile).
- [ ] **Step 3: Implement the trait and the emitter change; regenerate** with the command in the root README's "Regenerate"; `--check` is clean.
- [ ] **Step 4: Run; expect PASS**, including `proxy_subscribes_to_its_class_events` in `crates/aes70-controller/tests/tcp.rs` unchanged (`cargo test -p aes70-controller --features tokio`).
- [ ] **Step 5: Docs.** Controller README and root README, "Changes in 0.1.0-alpha.5": trait `Subscriber`; the generated `subscribe_<event>` methods are on `Proxy<C: Subscriber>` and return `C::Typed<T>` (breaking only for code that wrote the return type out).
- [ ] **Step 6: Full check, commit** — `feat(controller): Subscriber trait; generated subscribe methods no longer name the TCP client`

---

### Task 3: Controller core: the mirror's adapter surface becomes public

**Files:**
- Modify: `crates/aes70-controller/src/mirror/feed.rs` (the `#[cfg(feature = "tokio")] impl super::Mirror` block), `src/mirror/write.rs` (`Prepared`, `check_write`, `set_prepared`), `src/mirror/mod.rs` (export `Prepared` without the cfg), `README.md` ("The live mirror", "Changes in 0.1.0-alpha.5"), root `README.md`
- Create: `crates/aes70-controller/tests/mirror_adapter.rs`

**Interfaces:**
- Consumes: the mirror's existing crate-private methods, used today only by `src/tcp_mirror/task.rs`; `tests/support/mirror.rs` (`Rig`).
- Produces (all `pub`, no feature gate, documented as "for an adapter that runs the mirror in a task of its own"; signatures unchanged from today's `pub(crate)` ones, behaviour unchanged):

```rust
impl Mirror {
    pub fn turn(&mut self, conn: &mut Connection, now: u64);
    pub fn changes_queued(&self) -> u64;
    pub fn has_changes(&self) -> bool;
    pub fn connection_ended(&mut self, error: Error);
    pub fn task_ended(&mut self);
    pub fn write_refused(&mut self, ono: u32, id: PropertyId, error: Error);
    pub fn check_write<Q>(&self, ono: u32, id: PropertyId, value: &Value,
        queued: &BTreeMap<(u32, PropertyId), Q>) -> Result<Prepared, Error>;
    pub fn set_prepared(&mut self, conn: &mut Connection, ono: u32, id: PropertyId, value: Value,
        prepared: Prepared, now: u64) -> Result<(), Error>;
}
/// A write checked against the copy; made by check_write, spent by set_prepared.
pub struct Prepared { /* private fields, as today */ }   // aes70_controller::mirror::Prepared
```

  If reading the code shows the supervisor uses a crate-private item not in this list, add it here the same way and say so in the report; do not widen anything the supervisor does not use.

- [ ] **Step 1: Failing test** in `tests/mirror_adapter.rs` (uses `mod support;` and the `Rig` the other mirror tests use):

```rust
#[test]
fn the_adapter_surface_is_public_without_any_feature() {
    /* a Live mirror of the two-channel amp over Rig::new:
       let before = mirror.changes_queued();
       let prepared = mirror.check_write::<()>(gain_ono, oca_gain::GAIN, &Value::Float32(-6.0), &BTreeMap::new()).unwrap();
       mirror.set_prepared(&mut conn, gain_ono, oca_gain::GAIN, Value::Float32(-6.0), prepared, now).unwrap();
       rig.run(); the device's gain is -6.0;
       mirror.write_refused(gain_ono, oca_gain::GAIN, Error::Busy) => take_changes() holds one Change::WriteFailed;
       assert!(mirror.changes_queued() > before); assert!(!mirror.has_changes()) once taken;
       mirror.turn(&mut conn, now) is callable;
       mirror.connection_ended(Error::Closed(CloseReason::Transport)) => state() is Lost;
       mirror.task_ended() => the last change is Change::Ended */
}
#[test]
fn check_write_refuses_what_set_would_refuse() { /* a read-only property: check_write is the same Err as Mirror::set gives */ }
```

- [ ] **Step 2: Run; expect "method is private" / unresolved `Prepared`** (`cargo test -p aes70-controller --test mirror_adapter`, without `--features tokio`).
- [ ] **Step 3: Implement** (visibility, cfg attributes and doc comments only).
- [ ] **Step 4: Run; expect PASS; then the whole suite** with and without `--features tokio`, one after the other.
- [ ] **Step 5: Docs.** README "The live mirror": a paragraph "Driving the mirror from your own task" naming the eight methods and `Prepared`. "Changes in 0.1.0-alpha.5" in the controller README and the root README: they are public.
- [ ] **Step 6: Full check, commit** — `feat(controller): public adapter surface for the mirror`

---

### Task 4: `aes70-net`: the crate, and the device server over TCP and any byte stream

**Files:**
- Create: `crates/aes70-net/Cargo.toml`, `crates/aes70-net/LICENSE` (a copy of the root `LICENSE`, as each crate has), `crates/aes70-net/README.md`, `src/lib.rs`, `src/device.rs` (start from a copy of `crates/aes70-device/src/tcp.rs`), `tests/device_tcp.rs` (a copy of `crates/aes70-device/tests/tcp.rs`), `tests/device_stream.rs`, `tests/hostile_device.rs`, `tests/provisional.rs` (as `crates/aes70-controller/tests/provisional.rs`)
- Modify: root `Cargo.toml` (workspace member, if members are listed by name), `scripts/check.sh`, root `README.md` ("What exists today", "Layout", "Changes in 0.1.0-alpha.5")
- Not touched: `crates/aes70-device/src/tcp.rs` and its tests stay until Task 8.

**Interfaces:**
- Consumes: `aes70_device::{Device, SessionId, Admitted, Limits}`; `Device::connect`, `receive`, `transmit`, `next_timeout`, `handle_timeout`, `is_open`, `disconnect`.
- Produces: the manifest

```toml
[package]
name = "aes70-net"
description = "AES70 over the network with tokio: serves an aes70-device over TCP or any byte stream from one server with several listeners, connects an aes70-controller the same way, and runs the live mirror with reconnection."
edition.workspace = true
rust-version = "1.85"            # tokio 1.54 declares it
license.workspace = true
version.workspace = true
repository.workspace = true
keywords.workspace = true
categories = ["multimedia::audio", "network-programming"]
publish = false                  # Task 9 turns it on

[dependencies]
aes70-device = { path = "../aes70-device", version = "=0.1.0-alpha.4", optional = true }
aes70-controller = { path = "../aes70-controller", version = "=0.1.0-alpha.4", optional = true }
tokio = { version = "1", default-features = false, features = ["net", "rt", "sync", "time"] }

[features]
default = []
device = ["dep:aes70-device"]            # module device
controller = ["dep:aes70-controller"]    # module controller

[dev-dependencies]
aes70-device = { path = "../aes70-device", version = "=0.1.0-alpha.4", features = ["test-support"] }
aes70-controller = { path = "../aes70-controller", version = "=0.1.0-alpha.4", features = ["test-support"] }
tokio = { version = "1", default-features = false, features = ["io-util", "macros", "net", "rt", "rt-multi-thread", "signal", "sync", "test-util", "time"] }

[package.metadata.docs.rs]
all-features = true
```

  Every file under `tests/` except `provisional.rs` (which needs no feature) starts (after the notice) with `#![cfg(feature = "device")]`, or `#![cfg(all(feature = "device", feature = "controller"))]` when it uses both sides, so `cargo test -p aes70-net` without features builds; the tests run with `--all-features`.

  and module `aes70_net::device` (feature `device`):

```rust
pub struct Server { /* the device, every listener, the job queue */ }
pub struct ServerBuilder { /* the device and what to bind */ }
#[derive(Clone, Debug)]
pub struct DeviceHandle { /* sender of the job queue */ }

/// What a listener of a Server speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ListenerKind { Tcp }
/// One listener of a Server, as bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Bound { pub kind: ListenerKind, pub addr: SocketAddr }

impl Server {
    pub fn builder(device: Device) -> ServerBuilder;
    /// Every listener, in the order the builder was given them, with the ports the system chose.
    pub fn bound(&self) -> &[Bound];
    /// The first listener's address; 0.0.0.0:0 when the server has none.
    pub fn local_addr(&self) -> SocketAddr;
    pub async fn run(self) -> io::Result<()>;
}
impl ServerBuilder {
    /// Adds a TCP listener to bind at "addr" (port 0: the system chooses).
    pub fn tcp(self, addr: SocketAddr) -> Self;
    /// Adds a TCP listener already bound.
    pub fn tcp_listener(self, listener: tokio::net::TcpListener) -> Self;
    /// Binds everything asked for. The first failure is returned and nothing stays bound.
    pub async fn start(self) -> io::Result<(Server, DeviceHandle)>;
}
/// As before the move: one TCP listener. Signature unchanged from aes70_device::tcp::serve_tcp.
pub async fn serve_tcp(device: Device, addr: impl ToSocketAddrs) -> io::Result<(Server, DeviceHandle)>;
impl DeviceHandle {
    /// Unchanged from aes70_device::tcp::DeviceHandle::with.
    pub async fn with<R: Send + 'static>(&self, f: impl FnOnce(&mut Device) -> R + Send + 'static) -> Option<R>;
    /// Gives the server a connected byte stream to serve as one session (a TLS stream, a pipe, a
    /// WebSocket shim). False once the server has stopped. A stream the device has no session for
    /// (Device::connect is None) is dropped.
    pub async fn accept_stream<S>(&self, stream: S) -> bool
    where S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static;
}
```

  `src/lib.rs`: crate docs from the README, `pub mod device` behind the feature, `pub const PROVISIONAL: &[&str] = &[];` (the adapters add no rule of their own; the const and its test are there so the first one added cannot be forgotten).

- What changes against the copied `tcp.rs`, and nothing else:
  1. One task still owns the device and everything else. It holds a list of TCP listeners instead of one; `poll_wakes` polls each, and each has its own accept pause. A fatal accept error on any listener ends `run` with it, as today.
  2. A connection holds `Box<dyn ByteStream>` (a private trait, blanket-implemented for `AsyncRead + AsyncWrite + Unpin + Send`). Reading is `AsyncRead::poll_read` into the 64 KiB chunk and writing is `AsyncWrite::poll_write`, both called from the loop's `poll_fn`; a batch fully written is followed by `poll_flush`. No `try_read`, `try_write` or readiness call on this path. An accepted `TcpStream` gets `set_nodelay(true)` before it is boxed. A read of 0 bytes or any I/O error ends the session, as today.
  3. The invariant of the old module's header stays and is restated there: per connection at most one batch taken from the device is held, so a peer that does not read leaves its bytes in the device, where `max_queued_bytes` closes it.
  4. Streams from `accept_stream` arrive through the job queue and are given a session with `device.connect(now)` exactly as accepted TCP streams are. When `connect` evicted a session, its connection is dropped in the same turn.
  5. `start` binds in builder order; `tcp_listener` entries count as bound. A server with no listener is allowed (it serves only what `accept_stream` gives it).

- [ ] **Step 1: Failing tests.** Copy `crates/aes70-device/tests/tcp.rs` to `tests/device_tcp.rs` with `aes70_device::tcp::` changed to `aes70_net::device::`. New, in `tests/device_stream.rs` (real clock throughout; `soon(fut)` = `tokio::time::timeout(30 s, fut)`; `command_pdu`, `keep_alive` and the raw `Client` helper as in the copied file, the helper made generic over the stream):

```rust
#[tokio::test]
async fn a_one_byte_pipe_is_served() {
    let (server, handle) = Server::builder(device(Limits::default())).start().await.unwrap();
    assert_eq!(server.bound(), &[]);
    tokio::spawn(server.run());
    let (ours, theirs) = tokio::io::duplex(1);
    assert!(handle.accept_stream(theirs).await);
    let mut c = Client::over(ours);
    let (name,): (String,) = soon(c.call(1, m(3, 4), &())).await.unwrap();
    assert_eq!(name, "Amp 1");
    // 200 calls in one write, answers read back one byte at a time, all 200 handles in order
}
#[tokio::test]
async fn accept_stream_after_the_server_stopped_is_false() {
    /* run() is aborted and awaited; handle.accept_stream(duplex end) == false; handle.with(..) is None */
}
#[tokio::test]
async fn two_listeners_share_one_session_table() {
    /* max_sessions = 1; builder.tcp(127.0.0.1:0).tcp(127.0.0.1:0); bound() has two different ports,
       both ListenerKind::Tcp; a client on the first is answered; a client on the second is closed at once */
}
#[tokio::test]
async fn a_listener_that_cannot_bind_fails_start_and_leaves_nothing_bound() {
    /* a std TcpListener holds port P; a free port F is found by binding and dropping;
       builder.tcp(127.0.0.1:F).tcp(127.0.0.1:P).start() is Err with kind AddrInUse;
       binding F again afterwards is Ok */
}
#[tokio::test]
async fn eviction_closes_the_evicted_socket_and_serves_the_newcomer() {
    /* max_sessions = 1, min_idle_evict_ms = 50. A connects and is answered, then stays silent.
       B connecting at once is closed (A is fresh). After a real sleep of 150 ms, C connects and is
       answered, and A's next read is end-of-file. */
}
#[tokio::test]
async fn a_peer_with_a_heartbeat_keeps_its_seat() {
    /* as above, but A sent keep-alive Seconds(5): after 150 ms C is closed at once and A is still answered */
}
#[tokio::test]
async fn serve_tcp_is_the_builder_with_one_listener() { /* bound() == [Bound { kind: Tcp, addr: local_addr() }] */ }
```

  New, in `tests/hostile_device.rs` (this file holds only this test: its counting allocator, written as in `crates/aes70-device/tests/hostile.rs`, covers the whole binary):

```rust
#[tokio::test(flavor = "current_thread")]
async fn hostile_tcp_peers_beside_a_good_one() {
    /* serve_tcp on 127.0.0.1:0 with the full virtual amp and default limits. A good TCP client G
       (keep-alive Seconds(1)) is answered first; the baseline of live bytes is read then.
       AES70_HOSTILE_ROUNDS rounds (default 300, seed 11 from AES70_HOSTILE_SEED), one hostile TCP
       connection per round, each one of: the recorded valid session damaged as the core test damages
       it (bit flips, inserted/deleted/repeated bytes, truncation), written in random chunks;
       random bytes; a size field of 0xFFFF_FFFF then silence; a valid stream of commands whose
       answers are never read, until the server closes it; a connection opened and dropped.
       Every round: no panic in the server task (its JoinHandle is not finished); G gets a correct
       GetGain answer; whatever the hostile socket receives frames and decodes; the peak of live
       bytes above the baseline is at most
           B_core + limits.max_queued_bytes + (1 << 20)
       where B_core is the per-round bound of crates/aes70-device/tests/hostile.rs, written here
       as the same expression that file uses.
       After the last round, once handle.with(|d| d.sessions_open()) is back to 1 (polled, up to 30 s
       of real time): live bytes are within 64 KiB of the baseline. */
}
```

  If `Device` has no public count of open sessions, poll for G being the only session another way the public API allows (for example the eviction of nobody when one more peer connects with `max_sessions` = 2) and say which in the report; do not add a core method for the test without reporting it.

- [ ] **Step 2: Run; expect "unresolved import aes70_net"** (`cargo test -p aes70-net --all-features`).
- [ ] **Step 3: Implement** the crate and the module. Move the unit test `accept_errors_are_sorted` with the code.
- [ ] **Step 4: Run; expect PASS. Run `hostile_device` three times in a row** and report the three peaks; a failure that comes and goes is a finding, not something to loosen.
- [ ] **Step 5: `scripts/check.sh`** gains, beside the existing lines (the old `--features tokio` lines stay until Task 8): `cargo clippy -p aes70-net --all-targets --all-features -- -D warnings`; `cargo test -p aes70-net --all-features`; `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p aes70-net --all-features`; `cargo check -p aes70-net --no-default-features --features device` (Task 5 adds the `controller` line), so each feature builds alone.
- [ ] **Step 6: README of the crate** (first version; later tasks add to it): what it is, the features table, "Serving a device" with a doc-tested `serve_tcp` example and a builder example with two listeners, "Your own stream (TLS)" showing `accept_stream` with `tokio::io::duplex`, "Limits" (one batch per connection; who closes what; the idle rule as the server shows it), "What is not there" (TLS itself, UDP, WebSocket, discovery), "Changes in 0.1.0-alpha.5" (new crate; what moved from where), "Provisional rules" (none). Root README: the crate in "What exists today" and "Layout".
- [ ] **Step 7: Full check, commit** — `feat(net): new crate aes70-net; device server over TCP and any byte stream`

---

### Task 5: `aes70-net`: the controller client over any byte stream

**Files:**
- Create: `crates/aes70-net/src/controller.rs` (from a copy of `crates/aes70-controller/src/tcp.rs`), `src/controller/task.rs` (from `src/tcp/task.rs`), `src/controller/wire.rs`, `tests/controller_tcp.rs` (a copy of `crates/aes70-controller/tests/tcp.rs`), `tests/controller_stream.rs`
- Modify: `crates/aes70-net/src/lib.rs`, `README.md`, `scripts/check.sh` (the `controller` feature line)

**Interfaces:**
- Consumes: `aes70_controller::{Connection, Caller, Subscriber, Proxy, TypedEvent, Call, Answer, CommandId, Event, Notification, Error, CloseReason, Limits}`, `aes70_controller::generated::events::oca_root::PROPERTY_CHANGED`; `aes70_net::device` as the test counterpart.
- Produces, in `aes70_net::controller` (feature `controller`); every item not shown keeps the name, signature and behaviour it has in `aes70_controller::tcp` (`Client` with `object`, `subscribe`, `watch_property`, `subscribe_event`, `closed`, `close`; `Subscription`; `TypedSubscription<T>`; `Lagged`; `SUBSCRIPTION_BUFFER`; `SUBSCRIPTION_BUFFER_BYTES`; `impl Caller for Client`):

```rust
/// Spawns the task that runs a connection with "limits" over "stream", on the current tokio
/// runtime. The stream is used as it is: for a TcpStream turn TCP_NODELAY on first, as connect_tcp does.
pub fn connect_stream<S>(stream: S, limits: Limits) -> Client
where S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static;
/// Signature unchanged from aes70_controller::tcp::connect_tcp.
pub async fn connect_tcp(addr: impl ToSocketAddrs, limits: Limits) -> io::Result<Client>;
impl Subscriber for Client { type Typed<T: Send + 'static> = TypedSubscription<T>; }

// wire.rs, crate-private: the one place the task touches the transport
pub(crate) enum Wire { Stream(Box<dyn ByteStream>) }
impl Wire {
    pub(crate) fn stream<S>(stream: S) -> Wire where S: AsyncRead + AsyncWrite + Unpin + Send + 'static;
    /// Reads what is ready into the connection. Ready(Err) on end-of-file or an I/O error.
    pub(crate) fn poll_recv(&mut self, cx: &mut Context<'_>, conn: &mut Connection, now: u64) -> Poll<io::Result<()>>;
    /// Writes what the connection has to send, then flushes.
    pub(crate) fn poll_send(&mut self, cx: &mut Context<'_>, conn: &mut Connection) -> Poll<io::Result<()>>;
}
```

- What changes against the copies: `Runner::run` takes a `Wire` instead of a `TcpStream`; reading is `poll_read` and writing `poll_write` then `poll_flush`, inside `Wire`, called from the task's `poll_fn`, with no socket readiness call; `Rider` and `runner` stay crate-private for Task 6. Everything else (routing, subscription buffers, unsubscribe retries, close reasons) is the copied code. `Wire` has one variant on purpose: it is the seam where a datagram link would go, and nothing outside `wire.rs` may match on it.

- [ ] **Step 1: Failing tests.** Copy `crates/aes70-controller/tests/tcp.rs` to `tests/controller_tcp.rs` (imports to `aes70_net::controller` and `aes70_net::device`). New, in `tests/controller_stream.rs` (real clock):

```rust
#[tokio::test]
async fn both_adapters_talk_through_a_one_byte_pipe() {
    /* device Server with no listener; (a, b) = tokio::io::duplex(1); handle.accept_stream(a);
       client = connect_stream(b, Limits::default()); typed get_gain == 0.0, set_gain(-6.0), get == -6.0;
       a watch_property subscription then yields 100 device-side changes in order */
}
#[tokio::test]
async fn the_other_end_going_away_closes_the_client_with_transport() {
    /* drop the device end of a duplex: client.closed().await == CloseReason::Transport; a call is Err(Closed(Transport)) */
}
#[tokio::test]
async fn a_generated_proxy_subscribes_through_the_net_client() {
    /* OcaCounterNotifierProxy<Client>::subscribe_counter_update over connect_stream yields the update raised on the device */
}
#[tokio::test]
async fn a_stream_that_never_answers_ends_calls_by_timeout() {
    /* the other duplex end is held and never read or written; command_timeout_ms = 200:
       a call is Err(Error::Timeout) within 2 s of real time and the client is still usable for close() */
}
```

- [ ] **Step 2: Run; expect unresolved imports. Step 3: Implement**, moving the unit tests of `tcp.rs` (`typed_event_exception_is_not_event_data`, `watched_property_exception_is_not_a_value`, `buffer_is_capped_by_bytes`) with the code. **Step 4: Run; expect PASS** (`cargo test -p aes70-net --all-features`).
- [ ] **Step 5: README**: "Connecting a controller" (doc-tested `connect_tcp` example moved from the controller README's "Over TCP with tokio"), "Your own stream (TLS)" gains `connect_stream`; `scripts/check.sh` gains `cargo check -p aes70-net --no-default-features --features controller`.
- [ ] **Step 6: Full check, commit** — `feat(net): controller client over TCP and any byte stream`

---

### Task 6: `aes70-net`: the mirror over any transport

**Files:**
- Create: `crates/aes70-net/src/controller/mirror.rs` (from `crates/aes70-controller/src/tcp_mirror.rs`), `src/controller/mirror/task.rs` (from `src/tcp_mirror/task.rs`, its unit tests included), `tests/mirror_tcp.rs` (a copy of `crates/aes70-controller/tests/tcp_mirror.rs`), `tests/mirror_handle.rs` (a copy of `tests/tcp_mirror_handle.rs`), `tests/support/mod.rs` (only `amp`, `amp_info` and what of `Rig` the copied tests use, from `crates/aes70-controller/tests/support/`), `tests/mirror_any.rs`, `tests/hostile_controller.rs`
- Modify: `crates/aes70-net/src/controller.rs` (re-exports), `README.md`

**Interfaces:**
- Consumes: `Wire`, `runner`, `Rider` (Task 5); the mirror's public adapter surface (Task 3); `aes70_controller::mirror::{Mirror, MirrorLimits, MirrorState, Change, Prepared}`.
- Produces, in `aes70_net::controller`; `MirrorOptions` (fields `limits`, `mirror`, `reconnect`, `first_retry_ms`, `max_retry_ms`, `connect_timeout_ms`) and `MirrorHandle` (`read`, `take_changes`, `watch`, `unwatch`, `watch_all`, `set`, `is_running`, `last_loss`, `failed_attempts`, `set_waker`, `client`, `changed`) are as in `aes70_controller::tcp`:

```rust
/// Starts a task, on the current tokio runtime, that calls "connect" for every attempt, runs a mirror
/// on the stream it gives and, with options.reconnect, tries again after a failed attempt or a loss.
/// "connect" is where the address is resolved, so a closure may give another address each time.
pub fn mirror<C, F, S>(connect: C, options: MirrorOptions) -> MirrorHandle
where
    C: Fn() -> F + Send + 'static,
    F: core::future::Future<Output = io::Result<S>> + Send + 'static,
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static;
/// Signature unchanged from aes70_controller::tcp::mirror_tcp. Each attempt connects a TcpStream
/// to "addr" and turns TCP_NODELAY on.
pub fn mirror_tcp(addr: String, options: MirrorOptions) -> MirrorHandle;
```

  The crate-private `start(connect, options) -> (MirrorHandle, JoinHandle<()>)`, whose closure yields `io::Result<Wire>`, replaces `start(addr, options, connect)` for the unit tests (`Wire::stream(stream)` where they handed out a `TcpStream`); `mirror` wraps the user's closure into it.
- An attempt fails when `connect` is `Err`, takes longer than `connect_timeout_ms`, or when the connection is lost before `Live`: all counted by `failed_attempts` as today.

- [ ] **Step 1: Failing tests.** The two copied files and the copied unit tests (imports changed; `aes70_device::tcp::serve_tcp` becomes `crate::device::serve_tcp` / `aes70_net::device::serve_tcp`). New, in `tests/mirror_any.rs` (real clock; `first_retry_ms = 50`, `max_retry_ms = 200` in every test that reconnects):

```rust
#[tokio::test]
async fn the_closure_is_called_once_per_attempt_and_may_change_address() {
    /* device A (gain 0) and device B (gain -3) on two ports; the closure reads the address from an
       Arc<Mutex<SocketAddr>> and counts its calls. Live on A with one call; point at B, stop A:
       Lost, then Live with the watched gain Current(-3.0); the count is 2 plus any refused attempts,
       each of which failed_attempts() counted before Live reset it */
}
#[tokio::test]
async fn a_mirror_over_a_one_byte_pipe() {
    /* connect = a closure handing out the controller end of a fresh tokio::io::duplex(1) whose
       other end goes to DeviceHandle::accept_stream: Live; objects() as over TCP;
       a device-side change arrives as Change::Property; MirrorHandle::set writes the device */
}
#[tokio::test]
async fn a_closure_that_fails_is_a_failed_attempt() { /* Err(io::ErrorKind::NotFound) with reconnect = false: failed_attempts() == 1, Change::Ended, is_running() false */ }
#[tokio::test]
async fn a_closure_that_never_finishes_is_cut_at_connect_timeout() {
    /* std::future::pending() with connect_timeout_ms = 100, reconnect = true: failed_attempts() reaches 3
       within 5 s of real time; the closure was called at least 3 times */
}
#[tokio::test]
async fn a_stream_that_dies_before_live_is_a_failed_attempt_then_the_next_one_works() {
    /* first call: a duplex whose other end is dropped at once; later calls: a real device.
       failed_attempts() was 1 at some point (seen through changed()), then state() is Live */
}
```

  New, in `tests/hostile_controller.rs` (only this test in the file; counting allocator as in `crates/aes70-controller/tests/hostile.rs`):

```rust
#[tokio::test(flavor = "current_thread")]
async fn a_hostile_tcp_device_cannot_grow_or_hang_a_mirror() {
    /* A raw TcpListener plays the device. The PDUs a real virtual amp sends to a mirror (sync,
       watch_all, ten changes) are recorded once through the cores, as the core hostile test records them.
       AES70_HOSTILE_ROUNDS rounds (default 200, seed 7): mirror_tcp(addr, options with reconnect = false,
       default limits, command_timeout_ms = 500); the listener accepts and sends one of: the recording
       damaged (bit flips, truncation, PDUs duplicated and reordered, size fields and counts raised) in
       random chunks; random bytes; an endless stream of valid notifications nobody subscribed to
       (64 MiB or until the socket closes); nothing at all. Changes are drained throughout.
       Every round: no panic (is_running() turns false or the handle is dropped; either way the task's
       end is awaited within 30 s of real time: nothing hangs); the peak of live bytes above the
       round's start is under
           MirrorLimits::default().max_total_bytes + Limits::default().max_queued_bytes + (8 << 20);
       once the handle is dropped and the task has ended, live bytes are within 64 KiB of the baseline
       taken before the first round. */
}
```

- [ ] **Step 2: Run; expect unresolved imports. Step 3: Implement. Step 4: Run; expect PASS** (the copied tests unchanged in what they assert). **Run `hostile_controller` three times in a row** and report the three peaks.
- [ ] **Step 5: README**: "The live mirror over the network" (the doc-tested example moved from the controller README's "A mirror with a waker", using `mirror_tcp`; a second one with `mirror(|| …)` over a stream of the user's own, showing where a TLS handshake would go).
- [ ] **Step 6: Full check, commit** — `feat(net): mirror over any transport through a connect closure`

---

### Task 7: `oca`: `tcp://`, on `aes70-net`

**Files:**
- Create: `tools/oca/src/device_arg.rs`
- Modify: `tools/oca/Cargo.toml`, `src/main.rs` (`Target::device`, `connect`, imports, the module doc), `src/watch.rs` (`Watch::device`, the mirror call), `src/walk.rs`, `src/target.rs`, `src/identity.rs` (imports), `src/watch_tests.rs`, `tests/cli.rs`, `tests/watch.rs`, `tests/support/` (imports; new tests), `tools/oca/README.md` ("Naming a device, an object, a property", new "Changes in 0.1.0-alpha.5", "Exit codes")

**Interfaces:**
- Consumes: `aes70_net::controller::{connect_tcp, mirror_tcp, Client, MirrorHandle, MirrorOptions}`; `aes70_net::device::{Server, serve_tcp, DeviceHandle}` in tests.
- Produces:

```rust
// device_arg.rs
/// The device argument: "host:port" or "tcp://host:port".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceArg { /* the address, private */ }
impl std::str::FromStr for DeviceArg { type Err = String; /* ... */ }
impl std::fmt::Display for DeviceArg { /* the address without a scheme: what messages have always shown */ }
impl DeviceArg {
    /// "host:port", for the resolver.
    pub fn addr(&self) -> &str;
}
```

  `Target::device` and `Watch::device` become `DeviceArg` (clap parses them through `FromStr`; a bad one is clap's usage error, exit 64, before anything touches the network). `connect(&Target)` calls `connect_tcp(target.device.addr(), limits)`; `watch` calls `mirror_tcp(device.addr().to_string(), options)`. A later plan turns the struct into something with kinds; nothing outside `device_arg.rs` looks inside it.
- Parsing rule: text before the first `://` is the scheme, in any case. `tcp` is accepted. `udp` and `ws` are refused with `<scheme>:// is not supported yet; use host:port or tcp://host:port`; any other scheme with `unknown scheme <scheme>; use host:port or tcp://host:port`. The address (the whole argument when there is no `://`) must be non-empty, hold no `/`, and end in `:` and a port from 0 to 65535 (so `[::1]:65000` works); anything else, which is what a browsed instance name will be, is refused with `a device is host:port or tcp://host:port; finding devices by name is not supported yet`. The host part is passed to the resolver as it is.

- [ ] **Step 1: Failing tests**

```rust
// device_arg.rs unit tests
#[test]
fn parses() {
    for (text, addr) in [
        ("amp.local:65000", "amp.local:65000"),
        ("tcp://10.0.0.5:65000", "10.0.0.5:65000"),
        ("TCP://[::1]:65000", "[::1]:65000"),
    ] {
        let d: DeviceArg = text.parse().unwrap();
        assert_eq!(d.addr(), addr);
        assert_eq!(d.to_string(), addr);
    }
    for bad in ["udp://h:1", "ws://h:1", "wss://h:1", "http://h:1", "tcp://", "tcp://h:1/x", "://h:1",
                "", "Amp 1", "amp.local", "h:port", "h:65536", "Front of House._oca._tcp.local."] {
        assert!(bad.parse::<DeviceArg>().is_err(), "{bad}");
    }
    assert!("udp://h:1".parse::<DeviceArg>().unwrap_err().contains("not supported yet"));
    assert!("Amp 1".parse::<DeviceArg>().unwrap_err().contains("by name"));
}
// tests/cli.rs
#[test] fn tree_over_tcp_scheme_equals_tree_without() { /* stdout and exit of "oca tree tcp://A" == those of "oca tree A" */ }
#[test] fn get_and_set_over_tcp_scheme() { /* set tcp://A "Ch 1/Gain" Gain -6 prints -6; get A then prints -6 */ }
#[test] fn unsupported_device_forms_exit_64_without_touching_the_network() {
    /* for each of "udp://127.0.0.1:1", "ws://127.0.0.1:1", "Amp 1", and each of info, tree, watch:
       exit 64, stdout empty, stderr names "tcp://host:port", done in under 2 s though --timeout is 30 */
}
#[test] fn messages_name_the_device_without_the_scheme() { /* unreachable "tcp://127.0.0.1:<closed port>": exit 2, stderr contains "127.0.0.1:<port>" */ }
// tests/watch.rs
#[test] fn watch_over_tcp_scheme_prints_a_change() { /* "oca watch tcp://A "Ch 1/Gain" --count 1"; the device sets -6: last line "Ch 1/Gain.Gain = -6" */ }
```

- [ ] **Step 2: Run; expect failures** (`cargo test -p oca`).
- [ ] **Step 3: Implement.** `Cargo.toml`: `aes70-controller` without `features = ["tokio"]`; `aes70-net = { path = "../../crates/aes70-net", features = ["controller"] }`; dev: `aes70-net` with `device` too, `aes70-device` without `tokio`. Every `aes70_controller::tcp::` becomes `aes70_net::controller::` and every `aes70_device::tcp::` becomes `aes70_net::device::` (`main.rs`, `identity.rs`, `target.rs`, `walk.rs`, `watch.rs`, `watch_tests.rs`, `tests/cli.rs`, `tests/watch.rs`, `tests/support/`).
- [ ] **Step 4: Run; expect PASS**, the existing `cli` and `watch` tests untouched in what they assert (`unreachable_host_exits_2` and `bad_usage_exits_64` above all).
- [ ] **Step 5: README of `oca`**: the two device forms; one line that `udp://`, `ws://` and names are usage errors for now; "Exit codes" says an argument without a port is now 64, not 2; "Changes in 0.1.0-alpha.5". Root README likewise.
- [ ] **Step 6: Full check, commit** — `feat(oca): tcp:// device argument; oca runs on aes70-net`

---

### Task 8: Migration: the example, the scripts, and the old modules go

**Files:**
- Move (`git mv`): `crates/aes70-device/examples/virtual-amp.rs` to `crates/aes70-net/examples/virtual-amp.rs`
- Delete (`git rm`): `crates/aes70-device/src/tcp.rs`, `crates/aes70-device/tests/tcp.rs`, `crates/aes70-controller/src/tcp.rs`, `src/tcp/task.rs`, `src/tcp_mirror.rs`, `src/tcp_mirror/task.rs`, `crates/aes70-controller/tests/tcp.rs`, `tests/tcp_mirror.rs`, `tests/tcp_mirror_handle.rs`
- Modify: `crates/aes70-device/Cargo.toml`, `src/lib.rs`, `src/managers.rs` (a doc line naming `tcp::DeviceHandle`), `README.md`; `crates/aes70-controller/Cargo.toml`, `src/lib.rs`, `src/error.rs`, `src/proxy.rs`, `src/mirror/mod.rs`, `src/mirror/feed.rs` (doc lines naming `tcp::`), `README.md`; `tools/aes70-gen/src/emit/controller.rs` (doc text naming `tcp::Client`; regenerate); `crates/aes70-net/Cargo.toml` (`[[example]]`), `README.md`; root `Cargo.toml` (the comment on `rust-version`), root `README.md`; `scripts/check.sh`, `scripts/device-check.sh`, `scripts/controller-check.sh`, `scripts/interop.sh` (only if it names the example or the feature); `tools/oca/README.md` (the line that starts the example)

**Interfaces:**
- Consumes: everything of Tasks 4 to 7. After this task nothing in the workspace names `aes70_device::tcp`, `aes70_controller::tcp` or a `tokio` feature of a core.
- Produces:
  - `aes70-device` and `aes70-controller`: no `tokio` feature, no `tokio` dependency or dev-dependency, no `tcp` module, no `[[test]]` or `[[example]]` entries with `required-features = ["tokio"]`; the `std` and `test-support` features stay; `rust-version = "1.82"` in both (the controller's `Option::is_none_or` needs it; if `cargo +1.82.0 check` shows the code needs more, set what it needs and report). The controller's dev-dependency on `aes70-device` keeps `features = ["test-support"]` only. Descriptions lose "and a tokio TCP adapter" / "and tokio TCP adapters" and say "the tokio adapters are in aes70-net".
  - `virtual-amp`: an example of `aes70-net` (`[[example]] name = "virtual-amp"`, `required-features = ["device"]`) serving TCP only, as today: same arguments, same one line `listening on <port>`, same exit codes; only its imports and its header comment change. The new run line: `cargo run -p aes70-net --features device --example virtual-amp -- [--port N]`.
  - `scripts/check.sh`: the four `--features tokio` lines of the cores become plain ones (clippy, test, doc without the feature; drop a line that then repeats another); a new block, written like the 1.81 one beside it:

```sh
if rustup toolchain list | grep -q '^1\.82\.0'; then
    cargo +1.82.0 check -p aes70-device -p aes70-controller
else
    echo "SKIP: Rust 1.82.0 not installed; aes70-device and aes70-controller not checked on their rust-version"
fi
```

    (use the same test for the toolchain that the 1.81 block uses, whatever it is); the `aes70-net` lines of Tasks 4 and 5 stay.
  - `scripts/device-check.sh` and `scripts/controller-check.sh` build and start `-p aes70-net --features device --example virtual-amp`; their header comments say "the virtual-amp example of aes70-net". `controller-check.sh` gains one local line after the existing ones and before `stop_amp`: `check 'tree over tcp://' ' +Gain  OcaGain  #[0-9]+' tree "tcp://$amp_at"`. The `--outside` part is untouched (read-only).
- The six moved tests that run on tokio's paused clock over loopback sockets, kept as they are in `aes70-net` (the maintainer agreed; rewriting them is not this plan's work): `device_tcp.rs: quiet_peer_without_keepalive_stays_open`; `controller_tcp.rs: server_gone_closes_client`, `silent_device_is_given_up`; `mirror_tcp.rs: reconnects_and_resyncs`, `retry_delay_doubles_to_the_cap`; and the unit test `retry_delay_resets_once_live` in `controller/mirror/task.rs`. If the copies of Tasks 4 to 6 show a different set, report the set found.

- [ ] **Step 1: Prove the copies are whole before deleting.** For each deleted test file, list its `#[test]` / `#[tokio::test]` function names and the same for its copy in `crates/aes70-net/tests/` (`grep -c` and a sorted `diff` of the names); likewise the unit tests of the four deleted source files against `crates/aes70-net/src/`. Paste the counts in the report. A missing test is copied over before anything is deleted.
- [ ] **Step 2: Move the example, change the scripts, delete the old modules and features**, fix every doc line that names them (`grep -rn "tcp::\|features tokio\|feature = \"tokio\"" crates tools scripts README.md` must come back empty except inside `crates/aes70-net`, where only `tokio::` paths may match), regenerate the controller's generated file for the doc text.
- [ ] **Step 3: READMEs of the two cores.** Device: "A device in twenty lines" ends with a pointer to `aes70-net` instead of the `#[cfg(feature = "tokio")]` block (the served example is in the `aes70-net` README, doc-tested there); "What is in the crate", "What is not there yet", "Rust version" (1.82; no tokio); "Changes in 0.1.0-alpha.5": **breaking: the `tokio` feature and module `tcp` are gone; `serve_tcp`, `Server` and `DeviceHandle` are `aes70_net::device::…` with the same signatures.** Controller: "A mirror with a waker" and "Over TCP with tokio" become a short section pointing to `aes70-net` (their examples live there since Tasks 5 and 6); "What is not there"; "Rust version"; "Changes in 0.1.0-alpha.5": **breaking: the `tokio` feature and module `tcp` are gone; `connect_tcp`, `Client`, `Subscription`, `TypedSubscription`, `Lagged`, the two buffer constants, `mirror_tcp`, `MirrorHandle` and `MirrorOptions` are `aes70_net::controller::…` with the same signatures.**
- [ ] **Step 4: `aes70-net` README: "Moving from 0.1.0-alpha.4"**, the exact lines an outside user changes (this is what the Cielo session is given):

```toml
# before
aes70-device = { version = "=0.1.0-alpha.4", features = ["tokio"] }
aes70-controller = { version = "=0.1.0-alpha.4", features = ["tokio"] }
# after
aes70-device = "=0.1.0-alpha.5"
aes70-controller = "=0.1.0-alpha.5"
aes70-net = { version = "=0.1.0-alpha.5", features = ["device", "controller"] }
```

  and the table of what else changes: `aes70_device::tcp::X` is `aes70_net::device::X`; `aes70_controller::tcp::X` is `aes70_net::controller::X`; `device.connect(now)` gives `Option<Admitted>` (take `.session`; close the transport of `.evicted` when you drive the core yourself); a full table may now close a session that sends no keep-alive and has been silent 30 s (`Limits::min_idle_evict_ms`), so a controller that wants its seat sends keep-alives; code that wrote out `tcp::TypedSubscription<T>` as the return of a generated `subscribe_<event>` writes `aes70_net::controller::TypedSubscription<T>`; the virtual amp is `cargo run -p aes70-net --features device --example virtual-amp`; needs Rust 1.85 for `aes70-net`, 1.82 for the cores alone.
- [ ] **Step 5: Run** `cargo test -p aes70-device`, then `cargo test -p aes70-controller`, then `cargo test -p aes70-net --all-features`, then `cargo test -p oca`; expect PASS. Then `scripts/device-check.sh`, then `scripts/controller-check.sh` (without `--outside`); paste both outputs in the report.
- [ ] **Step 6: Full check, commit** — `refactor!: tokio adapters live in aes70-net only; cores lose the tokio feature`

---

### Task 9: `0.1.0-alpha.5`: version, pins, publish setup, and the final check

**Files:**
- Modify: root `Cargo.toml` (`version = "0.1.0-alpha.5"`), `crates/aes70-ocp1/Cargo.toml`, `crates/aes70-device/Cargo.toml`, `crates/aes70-controller/Cargo.toml`, `crates/aes70-net/Cargo.toml` (every `version = "=0.1.0-alpha.4"` pin becomes `"=0.1.0-alpha.5"`; in `aes70-net` also `publish = true`), `Cargo.lock` (by cargo), root `README.md`, `crates/aes70-device/README.md`, `crates/aes70-controller/README.md`, `crates/aes70-ocp1/README.md` (only if it names the version), `crates/aes70-net/README.md`, `tools/oca/README.md` (the sample `version: 0.1.0-alpha.4` line), any test that pins the version string (find with `grep -rn "alpha\.4" crates tools scripts`)
- Local only, never committed: `docs/superpowers/NEXT.md` (5a done; 5b and 5c next; UDP deferred with its kept plan; the six paused-clock tests).

**Interfaces:**
- Consumes: the whole branch.
- Produces: five crates at `0.1.0-alpha.5` pinning each other exactly; `aes70-net` ready to publish: `publish = true`, `description`, `license`, `repository`, `keywords`, its own `categories`, `README.md` and `LICENSE` in its directory (the README is the crate's front page: check it reads well alone), `[package.metadata.docs.rs] all-features = true`. `oca` and `aes70-gen` stay `publish = false`.

- [ ] **Step 1: A failing check first.** Add to `crates/aes70-net/tests/provisional.rs` (these two carry no `cfg` on a feature):

```rust
/// The crate and the cores it is built on are one release.
#[test]
fn versions_agree() {
    let manifest = include_str!("../Cargo.toml");
    let pin = format!("version = \"={}\"", env!("CARGO_PKG_VERSION"));
    assert_eq!(manifest.matches(&pin).count(), 4, "two dependencies and two dev-dependencies pin {pin}");
    assert_eq!(env!("CARGO_PKG_VERSION"), "0.1.0-alpha.5");
}
/// The README tells an alpha.4 user what to change.
#[test]
fn readme_has_the_migration_and_the_changes() {
    let readme = include_str!("../README.md");
    for heading in ["\n## Moving from 0.1.0-alpha.4\n", "\n## Changes in 0.1.0-alpha.5\n", "\n## Provisional rules\n"] {
        assert!(readme.contains(heading), "{heading}");
    }
}
```

- [ ] **Step 2: Run; expect `versions_agree` to fail** (`cargo test -p aes70-net --all-features --test provisional`).
- [ ] **Step 3: Bump the version and every pin; set `publish = true`.** Root README: the paragraph that names the crates on crates.io (five crates, alpha.5, `aes70-net` not published until the maintainer says so), "What exists today" ("Both sides speak OCP.1 over TCP only" stays true and gains "or over a byte stream you supply"; still no UDP, discovery, WebSocket or TLS), "Layout", "Check".
- [ ] **Step 4: Audit "Changes in 0.1.0-alpha.5"** in the root README and in each crate's README against this list; every line must be there, in the crate that owns it:
  - `aes70-device`: `Device::connect` returns `Option<Admitted>` (breaking); `Admitted`; `Limits::min_idle_evict_ms` and the idle rule; feature `tokio` and module `tcp` removed (breaking); Rust 1.82.
  - `aes70-controller`: trait `Subscriber` and the generated `subscribe_<event>` methods now on `Proxy<C: Subscriber>` returning `C::Typed<T>`; `Mirror::{turn, changes_queued, has_changes, connection_ended, task_ended, write_refused, check_write, set_prepared}` and `mirror::Prepared` public; feature `tokio` and module `tcp` removed (breaking); Rust 1.82.
  - `aes70-net`: new crate; `device::{Server, ServerBuilder, DeviceHandle, Bound, ListenerKind, serve_tcp}` with `accept_stream`; `controller::{connect_stream, connect_tcp, Client, mirror, mirror_tcp, …}`; what kept its signature (`serve_tcp`, `connect_tcp`, `mirror_tcp` and the types around them).
  - `oca`: `tcp://`; `udp://`, `ws://` and names are usage errors for now; an argument without a port is exit 64.
  - `aes70-ocp1`, `aes70-model`: version only.
  And the `PROVISIONAL` lists of the three crates against their READMEs (their tests do this; read the one new entry, the idle rule, once for sense). Then `grep -rni "udp\|datagram" crates tools scripts README.md`: every hit must be a "not there" line, the refused `oca` scheme or its test, or text that was there before this branch; anything else is a leftover to remove.
- [ ] **Step 5: Run; expect PASS** (`cargo test -p aes70-net --all-features --test provisional`).
- [ ] **Step 6: The full check:** `AES70_REQUIRE_MODEL=1 scripts/check.sh`. Paste its last 30 lines, and any SKIP line, in the report.
- [ ] **Step 7: Both check scripts**, one after the other: `scripts/device-check.sh`, then `scripts/controller-check.sh` (without `--outside`: nothing about TCP on the wire changed, and the outside devices are not this plan's to load). Paste both outputs.
- [ ] **Step 8: Publish dry run, nothing uploaded:** `cargo publish --dry-run -p aes70-model -p aes70-ocp1 -p aes70-device -p aes70-controller -p aes70-net` (one command: cargo 1.100 packages the five together, so `aes70-net`'s pins on the unpublished alpha.5 cores resolve). It must end without error; paste the "Packaged" lines and any warning. Then `cargo package --list -p aes70-net` and check the list holds `LICENSE`, `README.md`, `Cargo.toml`, `src/`, `examples/virtual-amp.rs` and `tests/`, and nothing from `docs/` or `reference/`. If cargo refuses the five-package form, stop and report; do not publish anything to make it pass.
- [ ] **Step 9: Commit** (files by name, `Cargo.lock` included) — `0.1.0-alpha.5: aes70-net, idle rule, cores without tokio`. Do not push, do not tag, do not publish. Report: the branch name and head, the three pasted outputs, the peaks of the two hostile tests, and the findings under "Decisions taken while planning" that the maintainer should see (items 5, 6 and 7 above all).

---

## Self-review against the design (done while writing; what it found is fixed above)

**Every requirement of the re-cut 5a has a task** (the design's top section: "5a the networking crate (TCP moved and made generic, multi-listener server, idle rule, `tcp://`, alpha.5)").

| Requirement (design, 5a after the deferral) | Task |
|---|---|
| Idle rule: a full table evicts the longest-silent session without heartbeat after `min_idle_evict_ms`; a quiet session is never closed while there is room; `connect` reports the eviction (goal 4, ruling R15) | 1 (core), 4 (socket closed) |
| New crate `aes70-net`, features `device` / `controller` | 4 |
| TCP adapters moved and generic over `AsyncRead + AsyncWrite + Unpin + Send`; `accept_stream`, `connect_stream`; `serve_tcp` / `connect_tcp` keep their signatures | 4, 5 |
| A user-supplied stream works on both sides (the TLS seam of "Not goals") | 4 (device), 5 (both ends), 6 (mirror) |
| One `Server` with any number of listeners, one session table; bind failure fails `start`; port 0; bound addresses | 4 |
| Mirror supervisor moves and becomes `mirror(connect, options)` with a closure per attempt; `mirror_tcp` unchanged | 3 (surface), 6 |
| Generated subscribe methods survive the client's move (not in the design; forced by the code) | 2 |
| `oca` accepts `tcp://`; `udp://`, `ws://` and names are usage errors for now | 7 |
| Hostile-peer tests for the moved adapters, with a memory bound | 4 (device), 6 (controller) |
| Migration: `virtual-amp`, scripts, tests, READMEs, crate descriptions, removal of `tokio` feature and `tcp` modules; exact lines for Cielo | 8 |
| Cores' MSRV without tokio (1.82), checked, SKIP when the toolchain is absent | 8 |
| `0.1.0-alpha.5`, exact pins, `aes70-net` publishable (LICENSE, README, description, `publish = true`) | 4 (files), 9 |
| Full check, both check scripts, five-crate publish dry run | 9 |
| Deferred by the design's top section, so no task: goal 2, datagram mode in either core, heartbeat cap, UDP table, send budget, `connect_udp`, the UDP server loop, `udp://` | none; the kept plan `2026-12-13-plan-5a-net-udp.md` has them |
| Not 5a: discovery, WebSocket, name getter and change signal | seams listed in the header; no task |

**Nothing of UDP is left in.** No `Limits` field beyond `min_idle_evict_ms`; no `udp` feature; `ListenerKind` has one variant; no `Link`; `Admitted`'s doc names `connect` only; the mirror gains no "too large" flag; `PROVISIONAL` gains one entry (the idle rule) in `aes70-device` and none elsewhere; Task 9 greps for leftovers. `aes70-ocp1` and `aes70-model` change in version only.

**The build passes after every task.** Tasks 1 to 3 change only the cores and keep the old `tcp` modules compiling (Task 1 edits the one `connect` call in `src/tcp.rs`; Task 2 gives the old `Client` its `Subscriber` impl; Task 3 only widens visibility). Tasks 4 to 6 add `aes70-net` beside them; its tests are copies, so for a few tasks some tests run in two places. Task 7 moves `oca`. Only Task 8 deletes, after proving the copies whole. The version moves last, so every pin stays `=0.1.0-alpha.4` until Task 9 changes them all in one commit.

**Names and signatures agree across tasks** (checked by reading each "Consumes" against the "Produces" it names):
- `Admitted { session, evicted }` and `Limits::min_idle_evict_ms`: produced in 1; used by 4 (eviction over sockets) and named in 8's migration lines.
- `Subscriber` with `type Typed<T: Send + 'static>: Send`: produced in 2; implemented by the old client in 2 and by `aes70_net::controller::Client` in 5.
- The mirror's eight adapter methods and `Prepared`: made public in 3; used by 6; audited in 9.
- `Server::builder`, `ServerBuilder::{tcp, tcp_listener, start}`, `Server::{bound, local_addr, run}`, `Bound`, `ListenerKind::Tcp`, `DeviceHandle::{with, accept_stream}`, `serve_tcp`: produced in 4; used by the tests of 5, 6 and 7 and by the example in 8.
- `connect_stream -> Client`, `connect_tcp`, crate-private `Wire::{stream, poll_recv, poll_send}`, `runner`, `Rider`: produced in 5; `Wire` and `runner` used by 6; `connect_tcp` by 7.
- `mirror<C, F, S>` / `mirror_tcp`, `MirrorOptions`, `MirrorHandle`: produced in 6; `mirror_tcp` used by 7.
- `DeviceArg::{from_str, addr}` and its `Display`: produced and used in 7 only.

**Fixed during the review:** the test files of `aes70-net` are gated on the features they use instead of a self dev-dependency, so a bare `cargo test -p aes70-net` builds and `versions_agree`'s count of four pins is exact; the hostile socket tests were split into two files because one counting allocator covers a whole test binary; `connect_stream` is infallible (it could only fail for a link kind that no longer exists), so `mirror` has no "link refused" failure; the mirror-over-a-pipe test uses `duplex(1)` so Review Focus 2 covers the mirror too; a server with no listener is said to be allowed, since three tests rely on it; the 1.82 toolchain block prints SKIP because 1.82.0 is not installed on this Mac today; the publish dry run is one five-package command, since a dry run of `aes70-net` alone cannot resolve cores that are not on crates.io yet.

**Left open on purpose:** the six paused-clock tests are moved as they are (the maintainer agreed); the hostile tests' memory bounds through the adapters (decision 7) are stated, not yet measured, and a miss is reported rather than loosened; `oca`'s exit code for an argument without a port changes from 2 to 64 (decision 6).
