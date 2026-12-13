# Plan 5a handover (written 2026-12-13 on the Mac)

The maintainer, 2026-12-13: "the linux machine is going to take over orchestrating all non mac work." This file is for the session that continues.

## Where things stand

- Repo: TheChaseFiore/primo-mobile. `main` = eae7041 (0.1.0-alpha.4 published to crates.io, MPL-2.0).
- Branch `plan-5a-net`: 8 commits on main, head 3e03ab4. Full check on that head (Mac, 2026-12-13): exit 0, 1317 tests, no warnings.
  NOT pushed unless the maintainer said so after this was written; check `git ls-remote origin plan-5a-net`.
- Plan: `docs/superpowers/plans/2026-12-13-plan-5a-net.md` (9 tasks). Design: `docs/superpowers/specs/2026-12-13-plan-5-transports-design.md`
  (UDP deferred by the maintainer; TLS on hold, remind him when it comes up). Run subagent-driven (the maintainer agreed).
- Ledger with every ruling: `docs/superpowers/plan-5a/ledger.md`. Per-task briefs, reports, reviews beside it.

## Done (implemented, reviewed, fixes in)

Tasks 1 to 5: device idle rule; Subscriber trait; mirror adapter surface public (Prepared carries its target; check_write takes the value by
value); aes70-net device server; aes70-net controller client.

## Next, in order

1. Task 6 fix round 1 (review: `task-6-review.md`): I1 hostile_controller must fail when the mirror task panics; I2 its flood must pass the memory
   bound; I3 list the supervisor's PROVISIONAL rules in aes70-net (lib.rs and README); make the test fast (about 181 s now). Then a scoped re-review.
2. Task 7 (`task-7-brief.md`): oca accepts tcp://, runs on aes70-net. Note for it: `Rider` must be re-exported in aes70-net's controller module.
3. Task 8: migration (virtual-amp moves, scripts, old tcp modules and the tokio feature deleted from the cores, Rust 1.82 line in check.sh).
   aes70-controller's PROVISIONAL entries for the supervisor move with it.
4. Task 9: version 0.1.0-alpha.5, pins, aes70-net publishable, five-crate publish DRY RUN only.
5. Final whole-branch review (most capable model), one fix wave, then deferred minors from tasks 1, 2, 3, 5 (in each task-N-review.md).
6. The maintainer's say-so for push / PR / merge / publish. Then tell the Cielo session the exact dependency and import lines (task 8 writes them).
7. After 5a: 5b discovery (needs a new crate paradiso-dns in the Paradiso repo), 5c WebSocket.

## Rules that are not in the repository (binding)

- Push, PR, merge only when the maintainer says. Ask before every cargo publish; alpha suffix until he says otherwise.
- Never push: docs/superpowers/, .superpowers/, reference/, .cargo/, branches named backup/pre-public-*. Never `git add -A`.
- The maintainer's email is private: commits use the GitHub no-reply address (check `git config user.email` on the new machine BEFORE the first commit).
- Never read or copy AES70.js (GPL) or the commercial C++ library; copy no code from other implementations.
- Public devices at aes70x.net: read, subscribe, unsubscribe, keep-alive only.
- Every new source file carries the MPL notice. Generated files only through tools/aes70-gen.
- Commit trailers: The maintainer does not mind which model name they carry.
- Tests that wait on real sockets never use tokio's paused clock.

## What the new machine needs that git does not carry

- `docs/superpowers/` (plans, designs, ledgers, this file): git-ignored, local to the Mac.
- `reference/AES70-2-2024-AnnexA.xmi` (the model file; `AES70_REQUIRE_MODEL=1 scripts/check.sh` fails without it) and the reference checkouts
  (aes70py, SwiftOCA, OcaToolsAndDemos) under `reference/`.
- The assistant's memory directory on the Mac (project decisions): not shared between machines.
- Toolchains: rustup with 1.81.0, 1.85.0, 1.88.0 (and 1.82.0 for task 8's new check line), target thumbv7em-none-eabihf; Python 3.12+ for the
  interop scripts; `gh` logged in; crates.io token in ~/.cargo/credentials.toml only if that machine is to publish.
