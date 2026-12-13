# Task 6 report: aes70-net, the mirror over any transport

Status: DONE_WITH_CONCERNS (small concerns, listed below)
Commit: 3e03ab4 `feat(net): mirror over any transport through a connect closure` (on plan-5a-net, not pushed)

## What changed

- `crates/aes70-net/src/controller/mirror.rs` (new, from `aes70-controller/src/tcp_mirror.rs`):
  - `MirrorOptions` and `MirrorHandle` are copied with all their methods, docs and behaviour.
  - New `pub fn mirror<C, F, S>(connect: C, options) -> MirrorHandle`, with the signature from the brief. It wraps the user's closure into the crate-private `start`: each call's future is mapped through `Wire::stream`.
  - `mirror_tcp(addr: String, options)` keeps its signature. It is `mirror` with a closure that connects a `TcpStream` to `addr` and turns `TCP_NODELAY` on. The nodelay call moved here from the supervisor.
  - Crate-private `start(connect, options) -> (MirrorHandle, JoinHandle<()>)` replaces `start(addr, options, connect)`. Its closure is `Fn() -> F` with `F: Future<Output = io::Result<Wire>>`.
  - Imports now go through `aes70_controller::{mirror, model, ocp1, ..}`. The module doc and the `mirror` doc describe the closure:
    - it is called for every attempt;
    - it is where the address is resolved and where TLS goes;
    - the three ways an attempt fails;
    - the stream is used as by `connect_stream`;
    - the shutdown never holds the next attempt.
- `crates/aes70-net/src/controller/mirror/task.rs` (new, from `tcp_mirror/task.rs`):
  - `supervise` takes the closure with no address: `connect()`, not `connect(addr.clone())`.
  - `Runner::run` is given the `Wire` from the closure.
  - `MirrorRider`, `lost`, `Ended` and the retry and timeout logic are the copied code.
  - `Mirror::check_write` (by value), `set_prepared` (from `Prepared`) and the order of `connection_ended` / `task_ended` were already the final ones in the source, so nothing changed there.
- `crates/aes70-net/src/controller.rs`:
  - `mod mirror;` and `pub use mirror::{mirror, mirror_tcp, MirrorHandle, MirrorOptions};`
  - a module-doc paragraph about the mirror.
- `crates/aes70-net/src/lib.rs`: the doc line of `controller` now mentions the mirror.
- `crates/aes70-net/README.md`:
  - the features-table row now lists the mirror;
  - new section "The live mirror over the network" with two `no_run` doc tests (cfg `controller`): the waker example from the controller README's "A mirror with a waker", using `aes70_net::controller::mirror_tcp`, and a `mirror(|| async { .. })` example over a stream of the user's own, with comments where a resolver and a TLS handshake would go;
  - a paragraph on `tests/hostile_controller.rs`;
  - the line "The live mirror is not here yet." is removed from "What is not there";
  - two lines under "Changes in 0.1.0-alpha.5".
- `README.md` (root): one line under "Changes in 0.1.0-alpha.5".
- No manifest change: the tokio features already there (`net`, `rt`, `sync`, `time`; dev: `io-util`, `macros`, `test-util`, ...) were enough.

## Tests

All files under `tests/` carry the cfg lines of the plan: `all(controller, device)`, or `controller` alone for `hostile_controller.rs`.

- `tests/mirror_tcp.rs`: a copy of `aes70-controller/tests/tcp_mirror.rs`. Only two `use` lines and the cfg line changed. 10 pass. Two of them are among the paused-clock tests that were agreed to move unchanged.
- `tests/mirror_handle.rs`: a copy of `tests/tcp_mirror_handle.rs`. Only the imports changed, including the helper path `support::mirror::{..}`, which became `support::{..}`. 7 pass.
- `tests/support/mod.rs`: `amp`, `amp_info`, `Channel`, `Rig` (only `new`, `with`, `start`, `record`, `pump`, `round`, `set`) and the minimal `Link` that `Rig` needs. Copied from the controller's `tests/support/`, with `aes70_model`/`aes70_ocp1` paths now going through `aes70_controller::{model, ocp1}`.
- Unit tests in `mirror/task.rs`: all 8 were copied with their assertions unchanged. Three of them run on the paused clock, as before. What changed besides imports:
  - the calls to `start` (closure first, no address);
  - closures yield `io::Result<Wire>`, with `TcpStream::connect(..).map(Wire::stream)`;
  - `aes70_device::tcp::serve_tcp` became `crate::device::serve_tcp`;
  - `gains` and the three tests that serve a device carry `#[cfg(feature = "device")]`, so the lib tests still build with `controller` alone;
  - `retry_delay_resets_once_live` builds its `Limits` field by field, because `Limits` is `#[non_exhaustive]` outside its crate and the struct literal no longer compiles.
- `tests/mirror_any.rs` (real clock; `first_retry_ms` 50 and `max_retry_ms` 200 wherever it reconnects), 7 tests, all passing:
  - the five from the brief:
    - `the_closure_is_called_once_per_attempt_and_may_change_address`: counts calls and refused connects, and asserts calls == 2 + refused.
    - `a_mirror_over_a_one_byte_pipe`: `objects()` over the pipe is compared with a `mirror_tcp` of the same device. The comparison covers ono, class, role, owner, members, the watched/followed flags and every property's state. Labels are off for both.
    - `a_closure_that_fails_is_a_failed_attempt`
    - `a_closure_that_never_finishes_is_cut_at_connect_timeout`
    - `a_stream_that_dies_before_live_is_a_failed_attempt_then_the_next_one_works`
  - two more, for the overriding notes:
    - `a_mirror_on_an_always_ready_stream_does_not_starve_the_runtime`: endless keep-alives joined with a sink, on a current-thread runtime in its own thread, bounded by 30 s of real time. A second mirror beside it, over a pipe, still reaches Live.
    - `a_shutdown_that_never_ends_does_not_hold_the_reconnect`: the first stream reads end-of-file, takes all writes and never finishes `poll_shutdown`. The mirror is Live on the next stream within 2 s, against a 5 s shutdown allowance.
- `tests/hostile_controller.rs` (only this test, with the counting allocator from `hostile_device.rs`, `current_thread`, seed 7, 200 rounds; `AES70_HOSTILE_ROUNDS`/`SEED` change them):
  - **Recording.** It is made through the cores: start, then `watch_all` before the first turn, as the handle asks it, then ten changes. Each device PDU is recorded with the number of commands the mirror had sent before it. On playback a PDU waits until the mirror has sent that many, so an undamaged playback is the real session.
  - **Warm-up round.** An undamaged round runs first and must reach Live. It doubles as a check that the recording is faithful, and it makes what is made once before the baseline is taken.
  - **Round kinds.** Damaged as the core test damages it, sent in random chunks; random bytes; a flood of valid Notification2 PDUs (32 x 1 KiB each, from an object nobody subscribed to) up to 64 MiB or until the write fails; nothing at all.
  - **End of a round.** In one round of four (draws made before writing), a damaged or random round stays silent for 1 s instead of closing. Changes are drained throughout. Then the handle is dropped, and the task's end is awaited within 30 s of real time: the waker holds a token, which is released when the task's shared state goes.
  - **Asserts.** Every round: the peak above the round's start is under `max_total_bytes + max_queued_bytes + 8 MiB` (79,691,776 B). Once the task has ended, live bytes are within 64 KiB of the baseline. That is checked after every round, given up to 5 s for the runtime to free a stream's shutdown task.
  - **Three runs in a row** (`cargo test -p aes70-net --all-features --test hostile_controller`): all passed. Kinds were damaged 56, random 52, flood 50, nothing 42. 8 rounds were Live when the device went quiet.
    - Worst peaks: **339,403 B**, **335,431 B**, **339,403 B**.
    - At most 480 B away from the baseline.
    - About 181 s each.
  - Loss reasons seen in a 40-round run: damaged gave BadPdu (BadSize, TrailingBytes, PduTooLarge), KeepAliveLost and Transport; random gave BadSync; flood gave Transport after the full 64 MiB was sent and the write side closed; nothing gave KeepAliveLost.
- **Seen failing first:**
  - All four new or copied test files failed to compile before the code existed: unresolved imports `aes70_net::controller::{mirror, mirror_tcp, MirrorHandle, MirrorOptions}`, which is the brief's step 2.
  - The two extra tests were written after the code (the code was moved, not new). Each was then seen failing against a mutation, and both mutations were reverted with `git checkout`:
    - With `consume_budget` commented out in `controller/task.rs`, the starvation test failed ("not done within 30 s of real time").
    - With `Wire::close` made to await the shutdown inline, the shutdown test failed ("live within 2 s"). The first version of that test passed even under the mutation, because a write to a dropped duplex fails, so the stream was never shut down. The stream was changed to accept writes, and only then did the mutation make it fail.
  - `a_mirror_over_a_one_byte_pipe` failed on its first real run, through a fault in the test: the TCP mirror went Live before its `watch` was asked. Both now watch before their task first runs.

## Commands run

- `cargo test -p aes70-net --all-features --test mirror_any --test mirror_tcp --test mirror_handle --test hostile_controller --no-run`: unresolved imports, as expected (before the code).
- `cargo test -p aes70-net --all-features --lib --test mirror_any --test mirror_tcp --test mirror_handle`: 12 + 7 + 10 + 7 passed. The last three were also run three times in a row: all green.
- `cargo test -p aes70-net --all-features --test hostile_controller`, three times: passed (figures above).
- `cargo clippy -p aes70-net --all-targets --all-features -- -D warnings`: two `redundant_closure` lints in the moved unit tests (`|| pending::<..>()`), fixed by passing the function. Clean after that, also with `--no-default-features --features controller` and with no features.
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps -p aes70-net --all-features`: clean. Doc tests: 7 passed.
- `cargo fmt --all`, then `AES70_REQUIRE_MODEL=1 scripts/check.sh`: **exit 0**. No warnings, no SKIP. It took about 5 minutes; `hostile_controller` alone was 181 s of that.

## Rulings

1. **Names in the brief that differ in the code.**
   - Moved unit tests that serve a device use `crate::device::serve_tcp` and are gated `#[cfg(feature = "device")]`; otherwise the lib tests do not build with `controller` alone.
   - The `Limits` struct literal became field assignments (`#[non_exhaustive]`).
   - `support::mirror::{..}` became `support::{..}`, because the brief puts the helpers in `tests/support/mod.rs`.
   - Cost if wrong: none to behaviour; the assertions are unchanged.
2. **The controller README section was copied, not moved.** "A mirror with a waker" stays in `aes70-controller`'s README, because `aes70_controller::tcp::mirror_tcp` still exists until Task 8. Task 5 ruled the same way for `connect_tcp`. Cost: Task 8 must delete it there.
3. **`PROVISIONAL`.** `aes70_net::PROVISIONAL` stays empty. The mirror's provisional rules ("mirror_tcp waits first_retry_ms ...", the MirrorHandle ones) stay in `aes70_controller::PROVISIONAL`, and the plan says the net crate gains none. The code that implements them now also lives in aes70-net, with no `PROVISIONAL` comment, as in the old module, which had none either. Cost if wrong: when Task 8 deletes the old module, those entries may need to move to aes70-net (const, README and comments).
4. **The README examples use a multi-thread runtime builder with `enable_all`.** The old example used `Runtime::new()`. aes70-net's tokio has no `rt-multi-thread` feature, and the doc tests use the dev-dependency, which has it. The examples are `no_run`, so only compilation is checked. Cost: a user copying the example needs `rt-multi-thread` in their own tokio dependency, as they would for `Runtime::new()`.
5. **Hostile test design, beyond the brief.** These are the gating of the recording by command count, the undamaged warm-up round that must reach Live, the 1 s silent ending in one round of four, the flood as 64 KiB writes of 32 x 1 KiB notifications, and the 5 s grace before the per-round baseline check. Cost if wrong: the test could be easier or harder than intended; its figures are reported above.
6. **The `objects()` comparison in the one-byte-pipe test** compares a projection, not `Debug` of the whole entries. Cost: fields left out (exact_class, label, which is off) are not compared.
7. **Commit trailer:** `Co-Authored-By: Claude Opus 5.5`, as tasks 1 to 5 did (the plan text says Fable 5.2).

## Concerns

- `hostile_controller` takes about 181 s in debug, against 12 s for `hostile_device`.
  - Most of the time is the "nothing" rounds (about 3 s each). With no answer, the mirror is not closed by `command_timeout_ms` = 500, because timed-out commands are retried or truncated. It ends at `KeepAliveLost`, three silent keep-alive intervals.
  - Damaged rounds also take about 0.9 s each, waiting on a command count the mirror never reaches.
  - This adds about 3 min to `scripts/check.sh`. Fewer default rounds, or a shorter `keep_alive_ms` in the test, would cut it; both depart from the brief's figures, so I left them.
- Only 8 of 200 rounds were Live when the hostile device went quiet: the damage stops most syncs. The warm-up round shows that an undamaged playback reaches Live.
- The brief's "Run; expect PASS" held for the moved tests. The two extra tests were not written before the code (it was moved), but both were seen failing against mutations.
