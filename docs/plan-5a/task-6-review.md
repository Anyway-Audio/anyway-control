# Task 6 review: aes70-net, the mirror over any transport (commit 3e03ab4)

Read: task-6-brief.md (task text, the later review changes, global constraints, Review Focus), task-6-report.md, review-task-6.diff.
Compared: the new crates/aes70-net/src/controller/mirror.rs and mirror/task.rs (rebuilt from the diff) against
crates/aes70-controller/src/tcp_mirror.rs and tcp_mirror/task.rs, line by line with diff(1); the copied tests against
crates/aes70-controller/tests/tcp_mirror.rs and tcp_mirror_handle.rs. Also read (not part of the diff, needed to judge the
move): crates/aes70-net/src/controller/wire.rs and controller/task.rs (Task 5). Cargo was not run.

## Verdicts

1. **Spec compliance: PASS, with one gap in the global constraints (PROVISIONAL, Important) and one assertion of the brief left out (Minor).**
   The signatures of `mirror` and `mirror_tcp` match the brief. The crate-private `start(connect, options)` matches. All seven
   test files and parts are there. The copied tests differ from the old ones only in `use` lines and cfg lines.
2. **Quality: GOOD for the moved code. The new hostile test is weaker than it claims (two Important findings).**
   The supervisor is a faithful move. Apart from the closure signature, the only change in `supervise` is that `set_nodelay`
   moved into `mirror_tcp`'s closure.

## What was checked and holds

- **Retry delay.** mirror/task.rs:104-149 is the old code with `connect()` for `connect(addr.clone())`. `delay` starts at
  `max(first_retry_ms, 1)`. It doubles after each sleep, capped at `max(max_retry_ms, first)`, and is reset to `first` after a
  connection that reached Live (lines 129-131). There is always a sleep of at least 1 ms between two attempts (line 145), so a
  closure that fails at once, or returns a stream that is already closed, cannot spin. With the defaults the gap is 1 s, then
  2 s and so on.
- **Connect timeout.** `tokio::time::timeout(connect_timeout, connect())` is made fresh for every attempt (line 108). It is
  unchanged. In `mirror_tcp`, `set_nodelay` now runs inside the timeout. It used to run just after it. That changes nothing.
- **failed_attempts.** It goes up on Err or timeout (lines 134-140), and on a loss before Live (`lost(.., failed)`). It is reset
  in `MirrorRider::note` once Live. All unchanged. `last_loss` is set in `lost`, unchanged.
- **Each queued write is reported once.** On a loss, `lost` takes the handle queue (`Closed(reason)`), after
  `connection_lost_with`. On the end, `Ended::drop` calls `connection_ended(TaskEnded)`, then refuses the handle queue with
  `TaskEnded`, then calls `task_ended`. That is the documented order, connection_ended before task_ended. In `hand_over`
  (mirror.rs:205-210), `set_prepared` consumes the `Prepared`; ono and id are read before the call so that a refusal can be
  reported. The output-limit refusal still comes through `set_prepared` / `write_refused` as WriteFailed: that path is
  unchanged. Cannot verify from the diff how OutputFull surfaces inside the core. It is untouched here.
- **Change::Ended and is_running.** `Ended` is moved into `supervise` as before, so a panic, an abort, a runtime shutdown or a
  task dropped before its first poll all end it. The unit tests for these four cases were copied with their assertions.
- **A closure that panics.** The panic happens inside the spawned task, so `Ended` runs. A panic inside the user's stream
  methods behaves the same way. A panic in `poll_shutdown` stays inside the separate shutdown task.
- **mirror_tcp.** Its signature is the same (`addr: String, options`). It resolves on every attempt (`addr.clone()` per call)
  and turns on TCP_NODELAY. Its behaviour is the same.
- **Copied tests.** Only imports and cfg lines differ, as the report says. Checked with diff.
- **Shutdown of an old stream.** `Wire::close` spawns the shutdown with a 5 s cap and returns at once, so a reconnect is never
  delayed. `a_shutdown_that_never_ends_does_not_hold_the_reconnect` tests this, and the report says it was seen failing under a
  mutation.

## Critical

None.

## Important

**I1. A panic in the mirror task passes the hostile test unseen.** tests/hostile_controller.rs:422, 511-513 (also 425-433).
- `mirror_tcp` throws its JoinHandle away. A panic in the supervisor or in the runner ends the task through `Ended`, which
  releases the waker token, and the round "ends cleanly". Tokio catches the panic and only prints it.
- The test records `loss` into a map but never asserts anything about it.
- Failing sequence: a mutated PDU drives an `unwrap` in the mirror's apply path. The task panics, the token count drops to 1, the
  memory checks pass, and the test passes. Yet the module doc (lines 23-24) and the README both say "nothing panics".
- Fix: install a `std::panic::set_hook` that counts panics, and assert zero per round. A cheap extra check: `loss.is_some()` on
  every round. With reconnect off, every normal end goes through `lost()`; a panic in the runner leaves `last_loss` at None on
  the first connection.

**I2. The memory bound cannot catch the growth the flood round is meant to catch.** tests/hostile_controller.rs:94 against
491-493.
- The flood is capped at 64 MiB (FLOOD_BYTES). The per-round bound is 79,691,776 B.
- A regression that kept every unsubscribed Notification2 would hold about 64 MiB of data, plus roughly 2 % overhead for
  1 KiB blocks. That stays under the bound, so the flood round passes even with unbounded buffering.
- The observed peaks (about 339 KB) show the code is fine today, but the test would not notice if it stopped being fine.
- Fix, either:
  - send more than the bound before stopping (for example `bound + 16 MiB`, still stopped by a failed write); or, cheaper,
  - add a second, tight assertion for the flood kind, since the flood should hold no more than one read chunk plus a frame:
    for example peak < `max_queued_bytes + 4 MiB`, or "peak does not grow with bytes sent", by comparing a 4 MiB flood with a
    64 MiB flood.
- The bound itself is decision 7 and should stay as it is.

**I3. The mirror supervisor's PROVISIONAL rules are now implemented in aes70-net, but aes70-net says it has none.**
crates/aes70-net/src/lib.rs:23 (`PROVISIONAL = &[]`), crates/aes70-net/README.md "Provisional rules" ("There are none: the
adapters add no rule of their own"), and mirror/task.rs:142-149 (no PROVISIONAL comment).
- The global constraint says a rule is marked "where it is implemented", is listed in "the crate's" const, and appears word for
  word in that crate's README.
- `aes70_controller::PROVISIONAL` entries 110-115 describe code that, after this task, also lives in aes70-net and is shipped
  as aes70-net's `mirror` / `mirror_tcp` / `MirrorHandle`:
  - mirror_tcp's retry doubling;
  - MirrorHandle wishes;
  - set refusal, Closed, latest value;
  - failed_attempts;
  - TaskEnded.
- Entry 114 also says "refused", which is TCP wording; for `mirror`, the closure's Err is the case.
- The README sentence above is now untrue.
- The implementer's ruling 3 says "the plan says the net crate gains none". I found no such sentence in task-6-brief.md.
- Fix: add the six entries (reworded for `mirror`), the comments and the README lines now, or get an explicit deferral to
  Task 8 recorded. At the least, correct the README sentence.

## Minor

- **M1.** tests/mirror_any.rs:146-150. The brief says each refused attempt is "one which failed_attempts() counted before Live
  reset it". The test checks `calls == 2 + refused` and a final `failed_attempts() == 0`, but not the counting. Fix: track the
  maximum of `failed_attempts()` in `until` (as test 5 does) and assert it is at least `refused`.
- **M2.** Piled-up shutdown tasks. They are bounded only by 5 s times the attempt rate (wire.rs `close`, mirror/task.rs:129-131).
  - Take a closure that wraps each stream in a type whose `poll_shutdown` never ends, a device that lets each connection reach
    Live and then drops it, and `first_retry_ms = 0`.
  - The delay resets to 1 ms after every Live, so up to about 5 s / (sync time + 1 ms) streams wait in shutdown tasks, each
    holding a socket.
  - With the defaults (1 s) the most is about 5. This is harmless, but it is not documented and no test covers it.
  - Fix: document it, or cap the number of streams waiting in shutdown (drop the oldest).
- **M3.** The timeout cannot cut a closure that blocks inside the synchronous `connect()` call, before it returns its future (for
  example a blocking DNS lookup). Such a closure holds a runtime worker, and the timeout never starts. The docs say "nothing
  hangs past connect_timeout_ms" only of the future; one sentence in the `mirror` doc would make that clear. This is unchanged
  from the old code.
- **M4.** In the moved unit tests (mirror/task.rs tests: `writes_queued_*`, `retry_delay_resets_once_live`), the
  `TcpStream` handed out through `Wire::stream` no longer gets TCP_NODELAY, which the old supervisor set. The paused-clock test
  uses `command_timeout_ms = u64::MAX` and `keep_alive_ms = 0`, so a Nagle delay cannot fire a timeout. Harmless, but the tests
  no longer run quite as they did.
- **M5.** tests/mirror_any.rs:336. When the body panics, `within_real_time` reports "the body panicked" and loses the message.
  Joining the thread and passing on its payload would keep it.
- **M6.** Review Focus 3 asks that "a well-behaved peer beside it is still answered". hostile_controller.rs runs no second mirror
  beside the hostile one. The task text does not ask for one, and the starvation test in mirror_any covers the case for a stream
  that is always ready. Optional: a second, clean mirror on the same current-thread runtime during flood rounds.
- **M7.** mirror.rs:214. The doc line runs past the width the file wraps at elsewhere; rustfmt does not wrap comments.

## The hostile test: 8 of 200 rounds reach Live, and a run takes about 181 s

**Is it still testing what it claims?** Partly.
- What holds:
  - "Nothing hangs": every round's end is awaited against real time.
  - "Memory returns to its baseline": checked within 64 KiB after every round.
  - The warm-up round shows the playback gate is faithful.
- What does not hold:
  - "Nothing panics" cannot be seen (I1).
  - "Memory stays bounded" cannot fail for the flood (I2).
- The damaged rounds mostly test the framer and decoder. Of all damaged rounds, only 8 reached Live.
  - Most mutations hit the sync: a flipped bit or a raised size field gives BadPdu, which closes the connection; a truncation
    leaves the sync unfinished.
  - So the mirror code after Live is barely exercised by hostile input: apply of PropertyChanged, recovery, the write path.
  - The core hostile test in aes70-controller already covers the framer and decoder without sockets.
  - What the socket test adds is the adapter: chunking, EOF, Wire, the task's end and memory.

**Where the time goes (from the report).**
- About 42 Nothing rounds at about 3 s: command_timeout 500 does not close the connection, because timed-out commands are
  retried; the connection ends at KeepAliveLost after three silent keep-alive intervals.
- About 56 Damaged rounds at about 0.9 s, waiting for a command count the mirror never reaches.
- The 1 s silent ending in a quarter of the rounds.

**A change that makes it faster and more meaningful.**
1. In `round` (hostile_controller.rs:335-337), set `options.limits.keep_alive_ms` to about 200 ms, beside the
   command_timeout_ms the brief already changes from the default. Nothing rounds then end in about 0.6 s, which saves about
   100 s. A shorter silence (for example 300 ms instead of 1 s at line 393) saves more.
2. In the playback gate (lines 379-383), give up waiting for `wait_for` once the count has not moved for about 300 ms, instead of
   waiting out PATIENCE or the mirror's own close. This saves most of the 0.9 s per damaged round.
3. Split Damaged into two kinds, so that most damage reaches the mirror rather than the framer:
   - (a) the undamaged sync up to Live, then only the ten change PDUs damaged;
   - (b) damage inside message bodies with the PDU and message size fields recomputed afterwards, so that the framing is valid
     and the bad counts and values reach the decoder of values and the mirror's apply and answer code.
   Report how many rounds per kind reached Live. Expect (a) to be Live in nearly every round. That turns "8 of 200" into a
   figure that shows the mirror's own state code is under attack.
4. Together with I1 (panic hook) and I2 (tight flood bound), 200 rounds should fit in roughly 40-60 s and test what the module
   doc says. Cannot verify the timings without running it.
