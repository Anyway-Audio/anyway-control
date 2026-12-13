# Task 5 review: aes70-net controller client over any byte stream

Reviewed: task-5-brief.md, task-5-report.md, review-task-5.diff, and the files on disk:
crates/aes70-net/src/controller.rs, src/controller/task.rs, src/controller/wire.rs,
tests/controller_stream.rs, tests/controller_tcp.rs, Cargo.toml, README.md, scripts/check.sh,
compared with crates/aes70-controller/src/tcp.rs, src/tcp/task.rs, tests/tcp.rs.
No cargo was run (read-only review). Test results are taken from the report, not re-run.

## Verdict 1: spec compliance — COMPLIANT

- `connect_stream<S>(stream, limits) -> Client` with the bounds the brief asks for (controller.rs:129-137). `connect_tcp` keeps its signature and now connects, sets TCP_NODELAY and calls `connect_stream` (controller.rs:115-119).
- `impl Subscriber for Client` with `type Typed<T> = TypedSubscription<T>` is there, and it matches `aes70_controller::proxy::Subscriber` (proxy.rs:25-34). Generated `subscribe_<event>` works over it, and `a_generated_proxy_subscribes_through_the_net_client` checks this.
- `Client`, `Subscription`, `TypedSubscription`, `Lagged`, both buffer constants and `impl Caller` are a straight copy. diff -u against tcp.rs shows only import paths, doc text, the dropped `mirror_tcp` re-export (Task 6) and the dropped `READ_CHUNK` (moved to wire.rs).
- `Runner::run` takes a `Wire`. Reading and writing go through `poll_read`, then `poll_write` and `poll_flush`, inside `Wire`. Nothing calls socket readiness. task.rs never matches on `Wire`.
- The copied routing, subscription buffers, unsubscribe retries (`Busy`/`OutputFull` kept in order) and close reasons are identical. I checked the old and new task.rs line by line. The only change in them is `Event::Closed(_)` becoming `_` (task.rs:399), which the crate boundary forces.
- Tests: all four brief tests are present. `controller_tcp.rs` is a faithful copy: diff -u shows only imports, the cfg line and the module doc. The three unit tests moved.
- Manifest: feature `controller = ["dep:aes70-controller", "dep:tokio"]`, adding no tokio features. check.sh has the `--no-default-features --features controller` line. The READMEs (crate and root) carry the alpha.5 change lines, "Connecting a controller", and the `connect_stream` paragraph under "Your own stream (TLS)".
- Deviations, each stated as a ruling and acceptable:
  - Ruling 1: `Wire::Stream(Stream)` holds a private struct instead of `Box<dyn ByteStream>`.
  - Ruling 2: three extra crate-private methods.
  - Ruling 6: the README example was copied, not moved, because the old module still exists.
  - The brief's step 2 (watching the tests fail first) was skipped. The report says so and puts two mutation checks in its place.

## Verdict 2: quality — APPROVED (no Critical, no Important; Minor below)

### Behaviour checked through the move
- **Command timeouts and keep-alive.** The timer logic is unchanged: `next_timeout` sets the deadline, `reset`, and the timer is polled only when there is a deadline. Ruling 5 changes the order within one turn: bytes read in the same poll are now received and routed before `handle_timeout`. This is an improvement. A keep-alive that arrived just before the deadline now counts, and the guarantee that an answer is routed before a request can reuse its command ID is stronger, because `route()` runs straight after `poll_fn` (task.rs:~295).
- **Output limit refusal.** The `Wire` holds at most one batch taken from `conn.transmit()`, and takes the next only after the last one is written *and flushed* (wire.rs:203-215). Backpressure therefore stays in the core's queue, and `OutputFull` and `Busy` are refused exactly as before. A flush that never completes keeps `sending()` true, so the core's queue fills and calls are refused or time out, which is the same as a blocked socket.
- **Subscriptions and unsubscribe on drop.** The code is the same as before (`Control::Unsubscribe`, `unsubscribing` VecDeque, retried at the top of every turn).
- **closed() semantics.** `closed` is published (task.rs:216) before `wire.close()` (task.rs:217) and before the request queue is dropped, as before. One difference: `closed()` can now resolve while the stream is still alive in the shutdown task, for up to 5 s. For a `TcpStream`, `poll_shutdown` completes on its first poll, so a TCP peer sees FIN as promptly as with the old drop. This is documented in the README.
- **Partial writes with duplex(1).** `poll_write` returning `Ok(1)` loops (wire.rs:177-206). `Pending` leaves `sending()` true, so `poll_wakes` polls the write again with the task's waker. An over-reported `n` is clamped, and `get(..).unwrap_or_default()` cannot panic. There is no lost wakeup that I could find:
  - the read is polled on every `poll_wakes`;
  - the write is polled whenever `sending()`;
  - `send()` at the top of the loop polls with the task's own context.
- **Always-ready stream.** `consume_budget()` runs once per turn (task.rs:225), and the report's mutation check shows the test catches its removal.
- **Pending for ever.** Timers, requests and control still wake the task, so calls time out and `close()` works (`a_stream_that_never_answers_ends_calls_by_timeout`).
- **Errors.** A non-`Interrupted` error sets `failed`, then `Wake::Failed` gives `CloseReason::Transport` and the stream is dropped without shutdown.
- **Interrupted.** `Pending` plus `wake_by_ref` (wire.rs:223), so it is never retried in a loop inside one poll.
- **Zero-length read.** This is EOF, giving `Transport` (wire.rs:153-156), the same as the old `try_read Ok(0)`. The buffer is always 64 KiB, so a 0-byte read can only mean EOF.
- **Never-completing shutdown.** Bounded at 5 s by `tokio::time::timeout` (wire.rs:135), and the test checks a 4-10 s window.
- **Detached shutdown task.**
  - Leak: no. Only the stream moves into the task; the 64 KiB buffer and the batch are dropped. The task always ends within 5 s, or when the runtime shuts down.
  - Outliving the runtime: no. A runtime that is dropped cancels it and drops the stream.
  - Pile-up: bounded by the close rate times 5 s (see Minor 2).
- **Subscriber trait.** Implemented, and checked by the generated-proxy test.
- **Wire seam.** The enum has one variant and is matched only in wire.rs. `poll_recv(conn, now)` and `poll_send(conn)` both fit a datagram variant: one `receive` per datagram, and one datagram per `transmit` batch. `sending()`, `batches()` and `close()` are generic enough. A UDP variant adds a match arm in each method and changes nothing in task.rs or `Client`.

### Critical
None.

### Important
None.

### Minor
1. **wire.rs:160, 187, 201, 223 (and the shutdown closure at wire.rs:127-133): `Interrupted` for ever is a busy spin.** `wake_by_ref` plus `Pending` re-polls at once.
   - Failing input: the test's `Interrupting` stream. With no keep-alive set, the client task spins one core at 100 % until `close()`. The detached shutdown task then spins for a further 5 s.
   - It neither starves the runtime nor hangs (the test proves that), but a one-shot `Interrupted` is the realistic case, not a permanent one.
   - Possible remedies: a small back-off, or counting consecutive `Interrupted` and treating N in a row as failure. Optional.
2. **wire.rs:122-137: shutdown tasks can pile up, each holding the stream (an fd for TCP or TLS) for up to 5 s.** Sequence: a user stream whose `poll_shutdown` never completes, driven by a loop that reconnects with a short retry delay (the Task 6 mirror). That leaves up to `5 s / retry_delay` live streams, and each may still hold a seat in a device's session table, so a newcomer can be refused for up to 5 s. TCP is not affected. Worth one sentence in Task 6, or a note in the README.
3. **wire.rs:126: `tokio::spawn` panics when no runtime context is set.** It is reachable only through crate-private `Runner::run`, which already needs tokio for `sleep_until`. Task 6's supervisor should keep driving `Runner::run` inside a spawned task, never through `block_on` from a foreign executor. No action now.
4. **controller.rs:46-48: `mod task` is private and `Rider` is no longer re-exported** (the old code had `pub(crate) use task::{runner, Rider}`). The brief says `Rider` and `runner` "stay crate-private for Task 6". As written, a sibling module such as a future `crate::mirror` cannot name `controller::task::Rider`. Task 6 must add `pub(crate) use task::{runner, Rider};` back. This was likely left out to keep clippy free of unused-import warnings. Make sure the Task 6 brief says so.
5. **Cargo.toml:16: `tokio = "1"` with no minimum, while task.rs:225 (and device.rs:695) use `tokio::task::coop::consume_budget`.** That module is public only in recent tokio 1.x releases. A minimal-versions resolve, or a downstream lock pinned to an older tokio 1.x, fails to build. The pattern predates this task (device side), and the rust-version comment already assumes tokio 1.54. Consider `version = "1.44"` or newer, whichever release first exposes `task::coop` (cannot verify from the diff).
6. **Cargo.toml (dev-dependencies): the `aes70-controller` dev-dependency is redundant.** Both integration tests are `#![cfg(all(feature = "controller", feature = "device"))]`, so they only build when the optional dependency is already on. It is harmless, but it makes aes70-controller part of every dev build of the crate.
7. **task.rs:399: `_ => {}` swallows any future `Event` variant silently.** The arm is forced by `#[non_exhaustive]`, and the comment says so. Noted only because the old code matched exhaustively, so a new core event would have been a compile error here, and now it is not.
8. **Process.** The brief's step 2 was not observed, and of the new tests only the starvation and shutdown tests were seen failing (by mutation). The four brief tests and the `Interrupted` test were never seen failing.

### Cannot verify from the diff
- That the 8 + 15 tests and `scripts/check.sh` pass (no cargo run). Taken from the report.
- Which tokio release first made `tokio::task::coop` public (Minor 5).
- How Task 6's supervisor will drive `Runner::run` (Minors 2, 3 and 4 depend on it).
