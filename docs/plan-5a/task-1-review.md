# Task 1 review: device core idle rule, connect reports what it evicted

Reviewed: docs/superpowers/plan-5a/task-1-brief.md (Task 1 + global constraints + Review Focus 1), task-1-report.md, review-task-1.diff (commit 3176081), with source read for context (device.rs, session.rs, tcp.rs, context.rs). No cargo run (read-only review); test results are the implementer's claim.

## Verdict 1: spec compliance -- COMPLIANT, one deviation (commit trailer)

Checked against the brief, item by item:

- `Limits::min_idle_evict_ms: u64`, default 30_000, doc line word for word from the brief (setup.rs:51-60, 70). Yes. Extra doc paragraph states the rule; agrees with the code.
- `Admitted { session, evicted }`, `#[derive(Clone, Copy, Debug, PartialEq, Eq)]`, `#[non_exhaustive]`, doc lines as in the brief (device.rs:62-70); exported from lib.rs. Yes.
- `Device::connect(&mut self, now: u64) -> Option<Admitted>` (device.rs:275). Yes.
- Rule: below max_sessions nobody is evicted (the branch is only entered at `len() >= max_sessions`); full table looks only at `!has_heartbeat()` sessions (heartbeat None = none sent or turned off by keep-alive 0, session.rs:88-92); oldest `last_received` (initialised to the opening time, session.rs:51; updated per whole PDU); tie -> lowest SessionId (BTreeMap iterates in SessionId order, SessionId derives Ord on u32, `min_by_key` returns the first minimum); `now - last >= min_idle_evict_ms` evicts, else None; closes through the same private `close` that `disconnect` calls (device.rs:404-406, 467-478: queue dropped with the session, subscriptions removed, locks released and announced). Yes.
- PROVISIONAL: code comment (device.rs:279), `PROVISIONAL` entry word for word, README "Provisional rules" entry word for word (README.md:486). Yes.
- tcp.rs: `device.connect(now).map(|a| a.session)` (tcp.rs:360); the evicted Connection is marked closed by `flush` (`!device.is_open`, tcp.rs:139) and dropped by `retain` (tcp.rs:330). Yes.
- testing.rs `Peer::connect` and every mechanical caller listed in Files: controller README (both doc-test lines), controller tests/support/mod.rs, tests/support/mirror.rs, tests/hostile.rs, oca watch_tests.rs. The grep the brief asks for now shows only `.session`-style callers. Device tests/hostile.rs has no direct call (uses Peer) -- confirmed by grep.
- Tests: `max_sessions` changed to `.session`; all six named tests present; the three given in full match the brief exactly (only rustfmt reflow); the two sketched bodies do what the sketches say (keep-alive 600 then 0 at 1_000, evicted at 31_000; one-hour-silent session, room left -> evicted None, old one open); `eviction_frees_what_the_session_held` checks subscriptions_held == 0, lock holder None and exactly one LockState=NoLock change for the Gain to b. Extras: `a_tie_evicts_the_lowest_session_id` and a `min_idle_evict_ms` needle -- both small, justified, declared under Rulings.
- Docs: device README "Limits" gains the rule; "What is not there yet" drops "No idle limit"; new "Changes in 0.1.0-alpha.5" (connect return type, breaking; Admitted; field; rule); root README same lines in a new section above alpha.4. Yes.
- Global constraints touched by this task: no new dependency, no_std untouched, no unsafe, no new panic path (`saturating_sub`, `?` on an empty filter), new settings field has default and doc line. Yes.

Deviation: commit trailer is `Co-Authored-By: Claude Opus 5.5`, the brief's global constraint says `Co-Authored-By: Claude Fable 5.2` (see Important 1).

"Full check exit 0", the test counts, and "seen failing first": Cannot verify from diff (cargo not run by this review).

## Verdict 2: quality -- GOOD; no Critical findings, one Important (process), Minors only in code

### Critical

None.

### Important

1. Commit 3176081 message trailer -- spec deviation. The global constraint "Every commit message ends with the line `Co-Authored-By: Claude Fable 5.2 <noreply@anthropic.com>`" is not met; the implementer used Opus 5.5 following the harness reminder and flagged it (report, Rulings 1). Whether the plan's line or the harness's wins is the controller's/the maintainer's call; either way the six earlier commits and this one now differ. Fix if wanted: amend the trailer before push (nothing is pushed). Not a code defect.

### Minor

1. device.rs:276-292 -- a heartbeat session that is already past its three-interval deadline still blocks a newcomer if `handle_timeout` has not run yet. Input: max_sessions 2, both sessions send keep-alive 1 s at t=0, never again; `dev.connect(10_000)` without a `handle_timeout(10_000)` first -> None, although both sessions are already dead by their own rule. The brief does not require `connect` to run due timeouts, and the TCP loop's timer fires on `next_timeout`, so in practice the window is one loop turn; a one-line doc note ("call handle_timeout first if time has passed") or running due closes inside `connect` would remove it. Untested either way.
2. device.rs:290-291 -- the cascade path (closing the evicted session releases a lock whose announcement overflows a third session's queue, which `close` then also closes) is not covered by any test; `evicted` names only the chosen one (Rulings 2). Input: max_sessions 3, c subscribed to the Gain with max_queued_bytes tiny and not reading, a holding the lock and idle -> a and c both closed, `evicted == Some(a)` only. Behaviour matches the code comment; an adapter relying only on `evicted` would keep c's stream until its next `is_open` check (tcp.rs does check). Worth one test in Task 4 or here.
3. setup.rs:51-60 / README.md:258-261 -- nothing says how to switch eviction off. `min_idle_evict_ms = u64::MAX` does (now.saturating_sub(..) < u64::MAX always, except now = u64::MAX with last 0), and `0` evicts the oldest heartbeat-less session immediately. One doc line ("u64::MAX: never evict") would help users who want the old behaviour.
4. crates/aes70-device/README.md:258-261 -- the brief asks for the rule "in two sentences" in "Limits"; the paragraph is one sentence joined by a semicolon, and it does not mention that the evicted session's locks and subscriptions are freed (the alpha.5 change list does). Cosmetic.
5. tcp.rs:360 -- new session ids could equal an evicted id still held by a not-yet-retained Connection only after u32 wrap of `next_session` (about 4.3e9 connects); then the stale Connection would be kept by `retain` and share the session with the newcomer. Pre-existing in kind (disconnect has the same window) and practically unreachable; noted only because eviction now closes sessions from inside `connect`, while the stale Connection is still in the vector for the rest of that wake batch.
6. For Task 4 (not this task): "its socket sees end-of-file" in Review Focus 1 -- dropping a TcpStream that still has unread input makes the kernel send RST, not FIN, so the evicted peer may see a reset rather than EOF. Task 4's socket test should allow for that or read-drain before dropping.

### Checked and found correct

- `?` on an empty filtered iterator returns None for max_sessions 0 or an all-heartbeat table -- no panic.
- Clock: `now` is clamped by `advance` before use, and last_received values were all stamped with clamped clocks, so `saturating_sub` never hides a real backwards jump.
- Test `a_heartbeat_turned_off_makes_a_session_evictable_again`: KEEP_ALIVE_ZERO bytes (12-byte keep-alive, seconds form, 0) match the copy in tests/keepalive.rs per the report -- Cannot verify from diff that the bytes are identical to that file, only that they decode as the test expects if the implementer's run is right.
- Test `eviction_frees_what_the_session_held`: a's calls happen at Peer.now 0, b's at 10_000, so a is the one silent 30 s at connect(30_000); assertions match the brief's sketch.
- Docs agree with the code in all three places (Limits doc, connect doc, both changelogs).
