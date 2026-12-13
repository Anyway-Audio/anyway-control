# Task 4 re-review: fix commit 11f5b60 (aes70-net)

Read-only; nothing compiled or run. Checked against task-4-review.md and review-task-4-fix.diff, with tokio 1.54.2 source for `consume_budget`.

## Verdicts

- **I1: fixed.** `run` now calls `tokio::task::coop::consume_budget().await` after every `poll_turn` that returned Ready. It costs one budget unit per turn and yields only when the task's budget (128 per poll) is spent, so normal traffic sees no added latency or extra yield. The yield sits between turns, outside `poll_turn`. Nothing is held across it, so the order is unchanged: flush, accept, jobs (up to 256 drained), timer, closing list, reads. A turn that did work still returns Ready at once. New test `an_always_ready_stream_does_not_starve_the_runtime` uses a current-thread runtime in a real-time-bounded thread, which is the right way to catch it. `rt` is already a tokio feature of the crate, so the call is available.
- **I2: fixed.** The test is split. The "fresh session refuses" half uses a 3,600,000 ms window and relies on no timing. The eviction half keeps 50 ms and only needs *more* time to pass (sleep 150 ms), so load can only help it.

## Minors

- m2 (Interrupted): fixed. Interrupted in poll_write, poll_flush and poll_read now does `wake_by_ref` and returns false (not progressed), so the task goes through Pending and the runtime. A stream interrupted for ever costs CPU (the task is re-woken in a loop) but cannot hold the task inside one poll; the sibling-TCP-client test covers it. Acceptable.
- m3 (stale now): fixed. `handle_timeout(millis_since(self.start))`. The accept, connect and receive calls still use the turn-start `now`, which is harmless.
- m4 (poll_shutdown): fixed correctly. Ended sessions go to a `closing` list (cap 256, oldest dropped without waiting), polled with `poll_shutdown` every turn from a `retain_mut` that checks `until > at` first. A stream whose shutdown never completes is dropped after 5 s, by a separate `closing_timer` that is reset only when the oldest `until` changes (entries are pushed in time order, so the first is the earliest). Each poll is non-blocking, so the server task is never held. A Pending shutdown that registers no waker is still covered by the timer. A stream that failed (`failed`, set by `fail`) is dropped at once; a device-closed, evicted, refused, or peer-EOF stream is shut down. TCP shutdown is Ready at once, so the peer still sees EOF in the same turn. New test `a_closed_session_s_stream_is_shut_down` covers the call; none covers the 5 s drop of a never-completing shutdown (not required, only noted).
- m1 (Debug count): fixed with a public `Device::sessions_open()`, a core test, README entries in the device crate, the root README and the net README example.
- m5 (device lost on bind error): doc line added. m6 (doc test swallowing errors): fixed (IPv6 bind checked first, then `start().await?`). m7: fixed (the example now uses `sessions_open`). m8 (zero-length read rule): documented in "Your own stream".

## New bugs in the touched lines

None Critical or Important found. Points checked and found sound: the new removal loop in `poll_turn` (borrow ends before `remove`, index not advanced after a remove, evicted-and-failed cannot occur because `fail` disconnects first); `admit` removing only the evicted connection by position; the closing timer going stale when the list is empty (it is reset on the next non-empty first, whose `until` always differs).

Minor notes only:
1. Unrequested scope: the fix removes the `controller` feature, the `aes70-controller` dependency and dev-dependency from crates/aes70-net/Cargo.toml (and Cargo.lock), and the README feature row. Task 5 (task-5-brief.md) must re-add them, and Task 4's brief wanted the feature in the manifest. Harmless now, but the owner should know. The crate description in Cargo.toml and lib.rs still mention the controller.
2. A shutdown that is Pending and wakes itself every poll busy-spins for up to 5 s. Bounded, so acceptable.
3. The long doc lines added in `start` and `run` are not wrapped (rustfmt does not wrap comments; cosmetic).
