# SDD ledger, plan: docs/superpowers/plans/2026-12-13-plan-5a-net.md

Spec: docs/superpowers/specs/2026-12-13-plan-5-transports-design.md (UDP deferred by the maintainer 2026-12-13). Approved to run subagent-driven by the maintainer ("yup, yes").
Base: main eae7041. Branch plan-5a-net.
Task 1: dispatched (opus), base eae7041
Task 1: implemented 3176081 (27/27 core tests, full check exit 0, implementer's run; trailer says Opus 5.5, left: The maintainer does not mind). Review dispatched. Task 2: dispatched (opus), base 3176081.
Task 1: review (opus): spec compliant, quality good, 0 Critical; the one Important is the trailer. Ruling: leave trailers as the subagents write them (the maintainer 2026-12-13: "fable5.2 is fine, don't care") - cost if wrong: an amend before push. 6 minors deferred to the final wave (task-1-review.md).
Task 1: complete (commits main..3176081, review clean)
Task 2: implemented aad4dc3 (full check exit 0, implementer's run). Review dispatched. Task 3: dispatched (opus), base aad4dc3.
Task 2: review (sonnet): spec PASS, quality PASS, 0 Critical/Important; minors deferred to the final wave (task-2-review.md: C: Sync note, lost doc line, thin test, object safety undocumented).
Task 2: complete (commits 3176081..aad4dc3, review clean)
Task 3: implemented 10a868e (full check exit 0, implementer's run; brief names Value::Float32 / oca_gain::GAIN do not exist, used Value::F32 / PROP_GAIN). Review dispatched. Task 4: dispatched (opus), base 10a868e.
Task 3: review (sonnet): spec PASS; 2 Important: (1) Prepared is not tied to the object/property/value it was checked for, so a mismatched set_prepared sends the wrong setter silently; (2) task_ended / connection_ended call order undocumented, task_ended twice pushes two Ended. Rulings: Prepared carries its own target and value and set_prepared takes them from it (signature change, before task 6 uses it); task_ended is idempotent and the order is documented. Fix round 1 queued behind task 4 (one tree); must land before task 6.
Task 4: implemented e007c87 (full check exit 0, 1233 tests, implementer's run; hostile peak 2.9 MB vs 6.3 MB bound). Concerns: session count read from Debug output; 50 ms eviction window in a socket test. Review dispatched. Task 3: fix round 1 dispatched.
Task 4: review (opus): spec compliant with reported deviations; I1 the server task never yields while an accept_stream stream stays ready (starves the runtime); I2 the 50 ms eviction window can fail on a loaded machine. Rulings: I1 yield/consume budget per turn; I2 widen to 2000/2500 ms (brief owner agrees); m1 add a small public Device::sessions_open() and use it in the test; fix Interrupted loop and call poll_shutdown on close. Fix round 1 queued behind task 3's fix.
Task 3: fix round 1/5 (2 addressed; commit 6e6946a; full check exit 0 implementer's run). New signatures: check_write takes Value by value; set_prepared(conn, prepared, now); Prepared has ono()/id()/value(); set_prepared returns UnknownObject if the class changed. Task 6 brief amended. Re-review dispatched. Task 4: fix round 1 dispatched.
Task 3: re-review (sonnet): both fixed, clean; minor: set_prepared consumes Prepared, docs should say read ono()/id() first (final wave).
Task 3: complete (commits aad4dc3..6e6946a excl. e007c87, review clean)
Task 4: fix round 1/5 (I1, I2 + minors; commit 11f5b60; full check exit 0, 1251 tests, implementer's run). tokio is now optional behind feature `device` in aes70-net; Device::sessions_open() added. Re-review dispatched.
Task 5: dispatched (opus), base 11f5b60.
Task 4: re-review (sonnet): I1, I2 fixed, clean.
Task 4: complete (commits 10a868e..11f5b60 excl. 6e6946a, review clean)
Task 5: implemented 602f574 (full check exit 0, implementer's run; code written before tests, two tests verified by mutation). Review dispatched. Task 6: dispatched (opus), base 602f574.
Task 5: review (opus): compliant, approved, 0 Critical/Important; 8 minors for the final wave (task-5-review.md: Interrupted-forever spins, shutdown tasks can pile up under fast reconnect, tokio minimum version for task::coop, Rider re-export for task 6).
Task 5: complete (commits 11f5b60..602f574, review clean)
Task 6: implemented 3e03ab4 (full check exit 0, implementer's run). Concerns: hostile_controller test takes ~181 s (adds 3 min to check.sh; only 8 of 200 rounds reach Live). Ruling for the final wave: shorten the test keep-alive so quiet rounds end fast and more rounds reach Live; cost if wrong: brief figures change. Review dispatched.
HANDOVER: The maintainer 2026-12-13: the Linux machine takes over orchestrating all non-Mac work. This session stops after task 6's review; tasks 7-9 and the final review are NOT started.
Task 6: review (opus): spec PASS with one gap; supervisor is a faithful move. 3 Important, all OPEN (not fixed here, handed over): I1 hostile_controller passes even if the mirror task panics (count panics, assert loss); I2 its flood stops below the memory bound, so it cannot catch unbounded growth; I3 aes70-net's PROVISIONAL list and README say it has none but it now carries the mirror supervisor's rules. Plus: make the test faster (keep_alive_ms ~200, stop waiting on a stalled command count, damage after Live). 7 minors in task-6-review.md.
Task 6: implemented and reviewed, FIX ROUND 1 NOT STARTED.
Controller's own verification on 3e03ab4: AES70_REQUIRE_MODEL=1 scripts/check.sh exit 0, 1317 tests, 0 warnings/SKIP. Branch plan-5a-net = 8 commits on main eae7041, LOCAL, not pushed.
