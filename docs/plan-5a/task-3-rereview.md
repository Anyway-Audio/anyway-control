# Task 3 re-review (fix commit 6e6946a)

Scope: the two Important findings, the new UnknownObject path in set_prepared, and new bugs in touched lines (read from the diff and current sources; nothing run).

## Verdicts
- Important 1 (Prepared not tied to object, property, value): FIXED. Prepared now owns ono, id, value and the class; fields stay private with ono()/id()/value() getters. check_write takes the value by value; set_prepared(conn, prepared, now) has no ono/id/value parameters, so a mismatch cannot be written. set_prepared re-checks the class (class_id slice compared by value), so an object that vanished or changed class is UnknownObject. Properties are fixed by class, so a same-class object cannot lose a property. Mirror::set, tcp_mirror (Queued(u64, Prepared), take_writes, hand_over) and task.rs (lost, Ended::drop) are consistent with the new API.
- Important 2 (task_ended order and idempotence): FIXED. Feed.ended makes task_ended queue Ended once; connection_ended and task_ended docs state the order (connection_ended, write_refused for held writes, task_ended, then take changes) and the per-state behaviour; Ended::drop follows that order. A Mirror-level "Driving the mirror from your own task" section and the README match. Test task_ended_twice_gives_one_ended covers it.

## The UnknownObject path
Correct and consistent. The refusal returns before any slot is created or changed (slots.entry comes after the object, class and Busy checks), so no in-flight or waiting state is touched and no Work is pushed. The Prepared is consumed. In tcp_mirror::hand_over ono and id are copied out before the move, so write_refused reports WriteFailed exactly once: not lost, not left in flight. The lost() and Ended::drop paths report each drained Prepared once via take_writes (it empties the map). A write replaced in the handle's queue by a newer one for the same property is dropped silently, as before the fix (not a regression).

## New bugs in touched lines
None found.

## Findings
Critical: none.
Important: none.
Minor: a direct (non-tcp_mirror) caller loses the ono and id when set_prepared consumes the Prepared on Err; it must read ono()/id() before the call, as hand_over does. The docs say write_refused is the report path but do not say to capture them first. Nothing tests that a refused set_prepared leaves the mirror's slots empty, though the class-change test does check nothing was sent. Ended is still skipped by the bound check (feed.rs:100), as before.
