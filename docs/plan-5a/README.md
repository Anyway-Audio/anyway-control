# Plan 5a (the networking crate `aes70-net`): working papers

Committed on 2026-12-13 at the maintainer's request, so that the session
continuing this plan on another machine can read it. These were git-ignored
notes under `docs/superpowers/` on the machine that wrote them; the plan's
own line that says they are never committed is overridden by that request.
They are kept as written, apart from this: the maintainer is not named.

Start with `HANDOVER.md`. The code is on branch `plan-5a-net`.

| File here | Path the papers call it by |
|---|---|
| `plan.md` | `docs/superpowers/plans/2026-12-13-plan-5a-net.md` |
| `transports-design.md` | `docs/superpowers/specs/2026-12-13-plan-5-transports-design.md` |
| `HANDOVER.md`, `ledger.md` | `docs/superpowers/plan-5a/` |
| `task-N-review.md`, `task-N-rereview.md`, `task-6-report.md` | `docs/superpowers/plan-5a/` |
| `builder-check.md` | `docs/superpowers/overnight/plan-5-builder-check.md` |

Not here:

- The per-task briefs: each is the task's own section of `plan.md`.
- The review diffs: `git diff` over the commits the ledger names gives them.
- `plan-5-facts.md`, the facts the design was written from. It restates,
  with file and line references, what other implementations do, some of
  them under the OCA Alliance's licence; whether that belongs in a public
  repository is the maintainer's decision. Nothing in plan 5a's remaining
  tasks (TCP only) should need it; ask if one does.
- The earlier cut of the plan with UDP, which is not to be executed.
