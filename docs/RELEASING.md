# Releasing

Irreversible: a published version of a crate can be yanked but never removed,
and a name, once taken, is taken. The project manager (an agent) prepares
and merges the release pull request and starts `publish.yml`; the owner
approves each publish in the GitHub environment "release", which is what
lets a publish reach crates.io. No agent ever reads or handles a crates.io
token, and a hand publish with a token (a new crate's first version, below,
"`anyway-control-discovery`") is the owner's alone.

## What is published

Nine crates, in publish order: `anyway-control-model`,
`anyway-control-ocp1`, `anyway-control-device`, `anyway-control-client`,
`anyway-control-net`, `anyway-control-discovery`, `anyway-control-face`,
`anyway-control-web`, then `anyway-control-nmos` (the order of
`PUBLISH_ORDER` in `.github/workflows/publish.yml`). `anyway-control-face` was published by
hand, like `anyway-control-discovery` before it, at `0.1.0-alpha.10`; the
owner added its trusted publisher on crates.io on 2026-12-19, so
`publish.yml` publishes those eight (all but `anyway-control-nmos`) from
`0.1.0-beta.1` on. Its dev-dependency on
`anyway-control-nmos` is by path only, so it is left out of the package.
`anyway-control-gen` and `anyway-control-cli` have `publish = false`.
`0.1.0-alpha.7` is on crates.io for the first six; `anyway-control-discovery`
first appears at `0.1.0-alpha.8`, which all seven take (the exact pins), and
those seven are on crates.io at `0.1.0-alpha.8`, `0.1.0-alpha.9` and
`0.1.0-alpha.10`, each with its trusted publisher (`0.1.0-alpha.9` went out
through `publish.yml`). All eight are on crates.io at `0.1.0-alpha.10`;
`anyway-control-face` first appears there.
`anyway-control-nmos` is the ninth: its first version, `0.1.0-beta.1`,
was published by hand by the owner on 2026-12-20 from `main` at 4b90a35
(below, "A new crate"), and it is last in `PUBLISH_ORDER` (it depends on no
crate of this workspace). The owner added its trusted publisher then, so
from `0.1.0-beta.2` on `publish.yml` lists it like the others, with the
input `nmos_trusted_publisher` "yes"; `publish.yml` refuses a list
containing it while that input is "no". `scripts/semver-report.sh` checks it
against its latest version on crates.io, as the others.

**Stability.** Nothing is frozen until 1.0: every crate may break its API in any beta, and each break is listed in
CHANGELOG.md, marked "Breaking", with a migration note.
`scripts/semver-report.sh` blocks a break that CHANGELOG.md does not list
(under "## Unreleased", or under the heading of the version being released:
a line naming the crate and each broken item in backquotes, marked "Breaking");
`anyway-control-nmos` is reported only. When a release is made, the
"## Unreleased" heading becomes the version's ("## 0.1.0-beta.16 (date), ..."),
which the check reads until that version is on crates.io. Which crates are
stable at 1.0 is decided for that release.

The crates require each other at exact versions (`version = "=0.1.0-alpha.10"`
beside the `path`). To change the version: the `version` of
`[workspace.package]` in `Cargo.toml`, every `=` pin
(`git grep -n 'version = "=0.1.0' -- '*/Cargo.toml'`), the version named in
the documents (`git grep -n '0\.1\.0-alpha\.N' -- '*.md' '*.yml'`, N the old
number: READMEs, SECURITY.md, the bug-report template; CHANGELOG.md's
history stays), `Cargo.lock` (`cargo update --workspace`) and
`fuzz/Cargo.lock` (the same command in `fuzz/`: `scripts/check.sh` builds
the fuzz targets with `--locked`), in one commit.

`anyway-control-discovery` and `anyway-control-cli` depend on `anyway-dns`
from crates.io, a crate of Anyway Base
(https://github.com/Anyway-Audio/anyway-base), by an ordinary requirement
(`0.1.0-beta.4`: that version or any later 0.1), not `=`. A release of
Anyway Base therefore needs no release here; `Cargo.lock` takes a newer
`anyway-dns` when `cargo update` or Dependabot moves it. Of the published crates only
`anyway-control-discovery` depends on it. `anyway-control-discovery`'s
features `server` and `server-web` depend on `anyway-control-net` and
`anyway-control-device`, so it is published after them. `anyway-control-net`
has `anyway-control-discovery` as a dev-dependency by path only, with no
version, so that it is left out of net's package; do not add a version to
it.

## The steps of a release (from the first beta on)

1. One pull request to `main` holds the release: the version bump (above),
   CHANGELOG.md's entries moved under the new version, and the README's
   version strings. Every required check is green on its head, and the
   "Privacy scan and licence notices" job too.
2. On that head, before merging: `AES70_REQUIRE_MODEL=1 AES70_REQUIRE_WEB=1
   AES70_REQUIRE_TOOLCHAINS=1 scripts/check.sh` with the model file present,
   no `SKIP` line; `scripts/privacy-scan.sh` with the private deny-list
   (`ANYWAY_CONTROL_PRIVACY_DENYLIST=<file>`, kept outside the repository and
   never committed or shown); the bench runs the release's gates name.
3. The project manager merges it once every check above is green and a
   review independent of its author approves it (the owner's ruling of 2026-12-20; until then the owner
   merged release pull requests).
4. Before the tag, a dry run on the merge commit: `publish.yml` on `main`
   with `ref` the merge commit's full id, `tag` `vVERSION` (the tag need not
   exist yet), `dry_run` true and the crates as in step 6. It must be green
   before the tag is made: a tag cannot be moved once it is pushed. `ref` is
   refused when `dry_run` is false, so nothing is published from it.
5. The signed, annotated tag `vVERSION` on the merge commit, pushed (the
   `v*` tag ruleset stops it being moved or deleted). It comes before the
   publish: `publish.yml` publishes the code of that tag.
6. The project manager runs `publish.yml` on `main` with `tag` `vVERSION`
   (both jobs check out the tag, and refuse one that is not annotated or not
   on main's history, or a listed version that differs from the tag's),
   `dry_run` true, then false (the real run waits for the owner's approval in
   the environment "release"), the crates as
   `anyway-control-model@VERSION ...` in publish order, with
   `discovery_trusted_publisher` and `nmos_trusted_publisher` "yes".
7. The GitHub release page, a pre-release for a beta. Pushing the tag
   (step 5) starts `release.yml`, which builds the programs (below) and
   creates the page itself, a pre-release when the version has a
   pre-release part, with the programs' archives and SHA256SUMS. To write
   the page by hand first instead: `gh release create vVERSION --verify-tag
   --prerelease --title "Anyway Control VERSION" --notes-file NOTES`, NOTES
   being that version's CHANGELOG.md section; the workflow then adds its
   files to it and never replaces one.
8. From crates.io: a scratch project that depends on the published crates
   at `=VERSION` builds.

## Yanking

As for Anyway Stream, a published version is yanked only when it is
harmful:

- it has a security fault (SECURITY.md);
- it harms the network or the devices on it: it sets a value other than the
  one asked, reports a wrong value, or leaves a device controllable where
  the README says it is not;
- it does not build from crates.io.

Never for an API change, and never because a newer version exists: that is
fixed by a new version, and superseded pre-releases stay. A yank is
`cargo yank --version <version> <crate>`, by the owner, after the fixed
version is published, and is never followed by deleting the tag. Each yank
gets a line in CHANGELOG.md with the reason. Yanking does not delete: a
yanked version still resolves from an existing `Cargo.lock`.

## How a release is published

The eight crates on crates.io (`anyway-control-model`, `-ocp1`,
`-device`, `-face`, `-client`, `-net`, `-discovery`, `-web`) are published
through `publish.yml` (trusted publishing, started on `main` with
`tag=vVERSION`: the tag's code is what is published), as
`anyway-control-model@VERSION ...` in publish order, with
`discovery_trusted_publisher` "yes". Each has its trusted publisher (see
below). Run it with `dry_run` true first. `anyway-control-nmos` joins them
from `0.1.0-beta.2`, listed last with `nmos_trusted_publisher` "yes".

`anyway-control-face` is a new crate and takes the same one-time path as
`anyway-control-discovery` did (below), at `0.1.0-alpha.10`: the seven were
published through `publish.yml` first, then the owner published
`anyway-control-face` by hand with a "publish-new" token limited to its name.
The owner added its trusted publisher (the same four fields as below) on
2026-12-19; from `0.1.0-beta.1` on it is listed in `publish.yml` like the
others. crates.io's trusted publisher endpoint
loads the crate before it accepts a configuration (`load_crate` in
`src/controllers/trustpub/github_configs/create.rs` of rust-lang/crates.io),
so there is no publisher for a crate that does not exist yet.

### `anyway-control-nmos` (done, `0.1.0-beta.1`)

The same one-time path as `anyway-control-face` and
`anyway-control-discovery`. `anyway-control-nmos` depends on no crate of
this workspace (serde, serde_json and sha1 only), so it needed nothing else
on the index first. The owner published `0.1.0-beta.1` by hand on
2026-12-20 with a "publish-new" token limited to its name, from `main` at
4b90a35 (the commit that made it ready, after the release `0.1.0-beta.1`
of the other crates, so it has no tag of its own), then added its trusted
publisher (the four fields below) and removed the token. `0.1.0-beta.2` is
its first release through `publish.yml`.

### `anyway-control-discovery` (done, `0.1.0-alpha.8`)

`anyway-control-discovery` was the exception, **once** (done for
`0.1.0-alpha.8`; kept as the procedure for a new crate): trusted publishing
cannot create a crate (crates.io needs the crate to exist before a trusted
publisher can be added), so its first version was published by hand by the
owner:

1. The six crates above are on crates.io at `0.1.0-alpha.8` first (the
   discovery crate needs `anyway-control-model`, and with its features
   `server` and `server-web` `-net` and `-device`, on the index).
2. A token from crates.io "Account Settings, API Tokens", scope
   "publish-new", limited to the crate name `anyway-control-discovery` (if
   the page offers no crate-name scope, say so and decide before going on).
   It is never pasted into a log, a chat, an issue or a file: `cargo login`
   prompts for it, or it is `CARGO_REGISTRY_TOKEN` in the owner's own shell.
3. From a clean checkout of `main` at the release commit
   (`scripts/check.sh` and `scripts/check-licence-notice.sh` pass):
   `cargo publish --dry-run -p anyway-control-discovery` (it can pass only
   once the six are on the index), then `cargo publish -p
   anyway-control-discovery`.
4. The owner adds its trusted publisher (below) and revokes the token.
5. Later releases list `anyway-control-discovery@VERSION` in `publish.yml`
   in order, with the input `discovery_trusted_publisher` set to "yes".
   `publish.yml` refuses a list containing it while that input is "no".

`scripts/semver-report.sh` skips a crate that is not on crates.io yet (no
baseline).

## First publish of the `anyway-control-*` names (done, `0.1.0-alpha.7`)

For the record, the procedure for the first release: by hand with a token
scoped to the `anyway-control-*` names, in dependency order, one dry run
before each publish, then one signed tag `v0.1.0-alpha.7` (it matches the repository's
`v*` tag ruleset, which stops it being moved or deleted). The old `aes70-*`
names were retired and removed from crates.io; nothing is published under
them. Notes that held then and may again: that `cargo publish` waits for
each crate to reach the index before it returns is UNVERIFIED; crates.io
rate-limits new names (recollection: a burst of about five, then roughly one
per ten minutes; UNVERIFIED); the dry run of a crate needs its dependencies
on the index, so the dry runs go in the loop, one before each publish.
Make the release's signed tag `v0.1.0-alpha.10` after the last crate is
published.

## Programs

`.github/workflows/release.yml` builds the three command line programs,
`anyway-control` (package `anyway-control-cli`), `anyway-nmos-control` and
`anyway-nmos-registry`, for the release page, as Anyway Stream's and
Anyway Route's do. They are not published to crates.io (`publish = false`).

- **What a release holds**: one archive per target,
  `anyway-control-VERSION-TARGET.tar.gz` (`.zip` for Windows), with the three
  programs, LICENSE, README.md, CHANGELOG.md, COMMERCIAL.md, TRADEMARKS.md and
  THIRD-PARTY-NOTICES.txt (`scripts/third-party-notices.py`: each linked
  crate's licence texts, and AMWA's Apache-2.0 notices for the specification
  files the NMOS programs hold); and `SHA256SUMS`. Targets:
  `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu` (built on Ubuntu
  22.04, so glibc 2.35 or later), `x86_64-unknown-linux-musl` and
  `aarch64-unknown-linux-musl` (static, built in Alpine:
  `packaging/musl/build-musl.sh`), `aarch64-apple-darwin` (Apple silicon, built
  on `macos-26-intel` across, named in one line of the workflow), and
  `x86_64-pc-windows-msvc`. The macOS programs are signed
  with a Developer ID and notarized, the Windows ones are not signed.
- **When it runs**: on a pushed tag `v*` (the real run), and by hand
  (`workflow_dispatch`: a dry run, nothing published). There is no
  pull-request trigger. A run by hand on `main` ends with the job
  "Would this be released", which prints `would release: yes` or fails; the
  job `release` runs only on a tag push and only when that job passed. It asks
  `needs.ready.result` alone: an `if` with `needs.*` also sees skipped jobs
  further up (Anyway Route's 0.1.0-beta.4 had every job green and no release).
- **The tag**: the first job refuses a tag whose commit is not on `main`'s history.
  A ruleset ("release tags: only the owner creates", `v*`) lets only the owner make the
  tag; the job "Would this be released" also fails when the
  tag `v<version>` exists already (in a run by hand) or its release already holds
  files (on a tag).
- **Before the tag**: run it by hand on `main` at the commit that is about to
  be tagged (with the `publish.yml` dry run of step 4): it must be green and
  say `would release: yes`.
- **Pinned**: the Rust toolchain (`RUST_TOOLCHAIN`, the same as
  `rust-toolchain.toml`), the runners by image version, the Alpine image by
  digest, every action by commit. The release job alone has `contents: write`,
  `id-token: write` and `attestations: write`, and attests every file and
  SHA256SUMS; `docs/verifying-downloads.md` says what that proves.
- **Install**: `scripts/install.sh` (README, "Download"), tested by the
  workflow on Linux x86-64 and arm64, Alpine and an Apple silicon Mac, and
  its attestation check by `scripts/test-install-attestation.sh` with a
  stand-in `gh`.
- **macOS signing**: the job `mac-sign`, on a tag and in a run by hand on `main`,
  where a person approves it (environment `signing`). With a secret missing it
  fails and nothing is released. The secrets, and how to try it:
  [packaging/macos-signing.md](packaging/macos-signing.md). First used
  for 0.1.0-beta.16.
- **Not done**: a Windows installer or `install.ps1`, `.deb`/`.rpm` packages.

## Trusted publisher registration

Trusted publishing (crates.io, GitHub OIDC) is per crate and is bound to
repository owner, repository name, workflow filename and, optionally, an
environment. It cannot create a crate: each crate must exist first (the
steps above). All nine have theirs (`anyway-control-nmos`'s was added by the owner on 2026-12-20; `0.1.0-alpha.9` was published through `publish.yml`; `anyway-control-face`'s was added by the owner on 2026-12-19). For a new crate, in crates.io "Settings, Trusted Publishing,
Add, GitHub":

- repository owner: `Anyway-Audio`
- repository name: `anyway-control`
- workflow filename: `publish.yml`
- environment: `release` (required reviewers; deployments limited to `main`)

Whether a publisher set up under the old repository owner or name carries
over, and how crates.io checks it (names, or also numeric IDs), is
UNVERIFIED; assume it does not carry over, and register anew.
