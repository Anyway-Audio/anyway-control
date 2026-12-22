# Contributing

Contributions are welcome: bug reports, fixes, tests against real devices and
controllers, and new features.

For now, though, **outside code contributions (fixes, features) are on
hold** until the CLA is final: it is a draft, pending legal review. Issues,
discussions, bug reports and test results are welcome now. The rest of this
file describes how code contributions will work.

## Licence of contributions

This project is licensed under the GNU Affero General Public License,
version 3 or later (AGPL-3.0-or-later; [LICENSE](LICENSE)), from
`0.1.0-alpha.7` on. Releases already published keep their licence (MPL-2.0 from
`0.1.0-alpha.3` to `0.1.0-alpha.6`), and so does the main-branch source
before this change (up to commit `afe1eb3`). See docs/licence.md.

Two things go with every contribution:

1. **The Contributor Licence Agreement ([CLA.md](CLA.md)), once.** It lets
   the maintainer offer your contribution under the AGPL and, for the
   commercial licences ([COMMERCIAL.md](COMMERCIAL.md)), under other terms
   too, and it carries a patent licence. You keep the copyright in your
   work. To sign it, add a line to [CLA-SIGNATURES](CLA-SIGNATURES) in a
   commit of your first pull request, a commit you author yourself: your
   GitHub login, the CLA version (it is at the top of CLA.md) and the date,
   e.g. `octocat 0.2 2027-01-15`. You sign the text of that version as
   published on the main branch, identified by the SHA-256 that
   CLA-SIGNATURES records for it, not any text a pull request proposes.
   Author your commits with an email address linked to your GitHub account
   (the `users.noreply.github.com` address will do).

   CI's "CLA signatures" job is a reminder and a record, not proof of
   identity. A pull request opened by the maintainer or by Dependabot is
   exempt; in any other, it fails unless whoever opened it and the author
   of every commit are in CLA-SIGNATURES. GitHub names a commit's author
   from its email address, which anyone can set, so a maintainer confirms
   that a login added to CLA-SIGNATURES is that person's own, in a commit
   they authored, before merging.
2. **A `Signed-off-by` line on every commit** (the DCO, next section).

Every source file starts with the licence header, in the file's comment
style:

    SPDX-License-Identifier: AGPL-3.0-or-later
    Copyright (C) 2026 Chase Fiore

New files need it too (`scripts/check-licence-notice.sh` checks the first
ten lines). Generated files get it from the generator. In a file you create,
you may name yourself as the copyright holder on the `Copyright` line, or
add a line of your own beside it.

## Sign your commits off

Each commit must carry a `Signed-off-by` line (`git commit -s`). With it you
certify the Developer Certificate of Origin, version 1.1
(https://developercertificate.org/): that you wrote the change or otherwise
have the right to submit it under this project's licence. The DCO and the
CLA work together: the sign-off says where each change came from; the CLA
says what the project may do with it.

## Sources

Do not copy code from other AES70 implementations, and do not paste text from
the AES70 standard. Describe behaviour in your own words and say where you
learned it.

## Before you open a pull request

Run the full check:

    scripts/check.sh

A pull request runs it on Linux and on macOS, without the model file.

## Semver checks

`scripts/semver-report.sh` runs `cargo semver-checks` on each published
library crate against its latest version on crates.io. Until 1.0 a release
may break the API, but not silently: a break found fails the check unless
CHANGELOG.md lists it under "## Unreleased", on a line that names the crate
and the broken item in backquotes and is marked "Breaking" (for example
"- `anyway-control-net`, **Breaking:** `ServerBuilder::start` ..."), with
what to change in code that used the old form. Every item the tool names
must be named so (its own name, or for a member its type's): one entry
does not cover the rest of its crate. `anyway-control-nmos` is reported only, while its
API is being built. A check that cannot run fails. CI installs the tool;
you need not.

## Dependencies

CI checks every dependency with `cargo deny check` against `deny.toml`:
advisories (RustSec), licences, bans and sources (crates.io only). To run
it locally, install the version CI pins:

    cargo install --locked cargo-deny@0.22.3
    cargo deny --locked check

A new dependency must be under a licence in `deny.toml`'s list, each one
that may be combined with AGPL-3.0-or-later code; a new licence is added
there only after it is read, and never GPL-2.0-only, nor one that bars
combination with the GPL family.

## Rust versions and the size of the web module

`scripts/msrv.sh` (part of the full check) checks each library crate on the
`rust-version` it declares; CI fails if a toolchain is missing. If you raise
a `rust-version`, the script says so until its table is changed.
`scripts/web-size.sh` fails when `anyway-control-web`'s module is over 200,000 bytes
gzipped; CI runs it. The budget is the project's ruling: 200 KB, measured
186,601 bytes on 2026-12-17; it can be changed later (160 KB is the other option).
