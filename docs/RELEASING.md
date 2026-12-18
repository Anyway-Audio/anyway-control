# Releasing

Irreversible: a published version of a crate can be yanked but never removed,
and a name, once taken, is taken. Nothing here is done by an agent, and no
agent ever reads or handles a crates.io token.

## What is published

Seven crates, in dependency order: `anyway-control-model`,
`anyway-control-ocp1`, `anyway-control-device`, `anyway-control-client`,
`anyway-control-net`, `anyway-control-discovery`, `anyway-control-web`
(the order of `PUBLISH_ORDER` in `.github/workflows/publish.yml`).
`anyway-control-gen` and `anyway-control-cli` have `publish = false`.
`0.1.0-alpha.7` is on crates.io for the first six; `anyway-control-discovery`
first appears at `0.1.0-alpha.8`, which all seven take (the exact pins).

The crates require each other at exact versions (`version = "=0.1.0-alpha.8"`
beside the `path`). To change the version: the `version` of
`[workspace.package]` in `Cargo.toml`, every `=` pin
(`git grep -n 'version = "=0.1.0' -- '*/Cargo.toml'`), and `Cargo.lock`
(`cargo update --workspace`), in one commit.

`anyway-control-discovery` and `anyway-control-cli` depend on `anyway-dns`
`=0.1.0-beta.2` from crates.io. Of the published crates only
`anyway-control-discovery` depends on it. `anyway-control-discovery`'s
features `server` and `server-web` depend on `anyway-control-net` and
`anyway-control-device`, so it is published after them. `anyway-control-net`
has `anyway-control-discovery` as a dev-dependency by path only, with no
version, so that it is left out of net's package; do not add a version to
it.

## A new crate's first publish

Trusted publishing cannot create a crate: crates.io needs the crate to exist
before a trusted publisher can be added to it. So the first version of a
crate that is not on crates.io yet (`anyway-control-discovery` at
`0.1.0-alpha.8`) is published **by hand by the owner with a crates.io token**
(see "First publish" below: `cargo publish --dry-run -p NAME` first, then
`cargo publish -p NAME`, in the order above, with the earlier crates of the
release already on the index). Then the owner adds a trusted publisher to
the new crate (see "Trusted publisher registration") and revokes the token.
Only after that can `publish.yml` publish its later versions. Until then, do
not list that crate in a `publish.yml` run (the `publish` job would fail at
its turn). `scripts/semver-report.sh` skips a crate that is not on crates.io
yet, as it has no baseline.

## First publish of the `anyway-control-*` names

The names are `anyway-control-model`, `anyway-control-ocp1`,
`anyway-control-device`, `anyway-control-client`, `anyway-control-net` and
`anyway-control-web`. The old `aes70-*` names were retired and removed from
crates.io; nothing is published under them.

The owner publishes from their own machine with their own crates.io token:

1. The crates.io account that publishes has a verified email and is the one
   the crates are to belong to. Whether the GitHub organisation team
   (`github:Anyway-Audio:<team>`) is added as co-owner afterwards (`cargo
   owner --add`) is the owner's call.
2. One token from crates.io "Account Settings, API Tokens" for the whole
   release: "publish-new" (the `anyway-control-*` names; if the page offers a
   crate-name scope, it is that pattern). It is never pasted
   into a log, a chat, an issue or a file: `cargo login` prompts for it, or
   it is `CARGO_REGISTRY_TOKEN` in the owner's own shell. Afterwards the
   owner revokes it.
3. A clean checkout of `main` at the merged release-prep commit
   (`.cargo_vcs_info.json` records the commit). `scripts/check.sh` and
   `scripts/check-licence-notice.sh` pass. `git grep -n 'version = "=0.1.0'
   -- '*/Cargo.toml'` shows only `0.1.0-alpha.8`.
4. In dependency order, one at a time. **Just before each publish, dry-run
   that crate with the same arguments**, and publish only if the dry run
   passes. The block skips a crate whose version is already on crates.io
   (read from the crates.io API with `curl`; it prints "already
   published"), so after a failure (the rate limit, say) the **same block
   is run again** and continues where it stopped. It stops at the first
   failure (`set -e`):

       (
         set -e
         v=0.1.0-alpha.8
         for c in anyway-control-model anyway-control-ocp1 \
                  anyway-control-device anyway-control-client \
                  anyway-control-net anyway-control-discovery \
                  anyway-control-web; do
           if [ "$(curl -s -o /dev/null -w '%{http_code}' -A 'anyway-release-check' \
                   "https://crates.io/api/v1/crates/$c/$v")" = 200 ]; then
             echo "$c $v already published"; continue
           fi
           cargo publish --dry-run -p "$c"
           cargo publish -p "$c"
         done
       )

   (The HTTP status 200 for `/api/v1/crates/NAME/VERSION` meaning "that
   version exists" is UNVERIFIED here; the endpoint was not read from
   crates.io documentation. If it answers anything else for an existing
   version, the block would try to publish it again, and cargo would
   refuse: nothing breaks, but check by hand.)

   Only the first dry run can succeed before anything is published; each
   later one needs its dependencies on the index (the dev-dependencies
   `anyway-control-device` of the client, and `-client` and `-device` of
   net and web, are packaged with their versions). So the dry run is
   in the loop, not all up front. If one fails to resolve a crate just
   published, wait and run the block again. That `cargo
   publish` waits for each crate to reach the index before it returns is
   UNVERIFIED (no cargo documentation cited here). The dry run of
   `anyway-control-model` was run on the prepared branch and passed.
   Rate limit: crates.io limits how fast new names can be published
   (recollection: a burst of about five, then roughly one per ten
   minutes), so the sixth publish may be refused and told to wait.
   UNVERIFIED: not read from crates.io documentation.
5. Make one signed tag `v0.1.0-alpha.8` after the last crate is published
   (it matches the repository's `v*` tag ruleset, which stops it being
   moved or deleted), then revoke the token.

## Trusted publisher registration

Trusted publishing (crates.io, GitHub OIDC) is per crate and is bound to
repository owner, repository name, workflow filename and, optionally, an
environment. It cannot create a crate: each crate must exist first (the
steps above). Then, for each crate (all seven), in crates.io "Settings, Trusted
Publishing, Add, GitHub":

- repository owner: `Anyway-Audio`
- repository name: `anyway-control`
- workflow filename: not decided: **this repository has no publish workflow
  yet** (`.github/workflows/` holds `ci.yml`, `codeql.yml` and
  `retry-capacity.yml`). Register the filename of the workflow that will be
  written, and an environment (`release`, with required reviewers and
  deployments limited to `main`) alongside it.

Whether a publisher set up under the old repository owner or name carries
over, and how crates.io checks it (names, or also numeric IDs), is
UNVERIFIED; assume it does not carry over, and register anew.
