# Releasing

Irreversible: a published version of a crate can be yanked but never removed,
and a name, once taken, is taken. Nothing here is done by an agent, and no
agent ever reads or handles a crates.io token.

## What is published

Eight crates, in dependency order: `anyway-control-model`,
`anyway-control-ocp1`, `anyway-control-device`, `anyway-control-face`,
`anyway-control-client`, `anyway-control-net`, `anyway-control-discovery`,
`anyway-control-web` (the order of `PUBLISH_ORDER` in
`.github/workflows/publish.yml`). `anyway-control-face` is not on
crates.io yet: like `anyway-control-discovery`, its first publish is by
hand, before its trusted publisher is set. Its dev-dependency on
`anyway-control-nmos` is by path only, so it is left out of the package.
`anyway-control-gen` and `anyway-control-cli` have `publish = false`.
`0.1.0-alpha.7` is on crates.io for the first six; `anyway-control-discovery`
first appears at `0.1.0-alpha.8`, which all seven take (the exact pins), and
all seven are on crates.io at `0.1.0-alpha.8` and `0.1.0-alpha.9`, each with
its trusted publisher (`0.1.0-alpha.9` went out through `publish.yml`).
`anyway-control-face`'s first version is `0.1.0-alpha.10` (below).
`anyway-control-nmos` has no release yet and is not in `PUBLISH_ORDER`.

The crates require each other at exact versions (`version = "=0.1.0-alpha.10"`
beside the `path`). To change the version: the `version` of
`[workspace.package]` in `Cargo.toml`, every `=` pin
(`git grep -n 'version = "=0.1.0' -- '*/Cargo.toml'`), the version named in
the documents (`git grep -n '0\.1\.0-alpha\.N' -- '*.md' '*.yml'`, N the old
number: READMEs, SECURITY.md, the bug-report template; CHANGELOG.md's
history stays), and `Cargo.lock` (`cargo update --workspace`), in one
commit.

`anyway-control-discovery` and `anyway-control-cli` depend on `anyway-dns`
`=0.1.0-beta.2` from crates.io. Of the published crates only
`anyway-control-discovery` depends on it. `anyway-control-discovery`'s
features `server` and `server-web` depend on `anyway-control-net` and
`anyway-control-device`, so it is published after them. `anyway-control-net`
has `anyway-control-discovery` as a dev-dependency by path only, with no
version, so that it is left out of net's package; do not add a version to
it.

## How a release is published

The seven crates that are on crates.io (`anyway-control-model`, `-ocp1`,
`-device`, `-client`, `-net`, `-discovery`, `-web`) are published through
`publish.yml` (trusted publishing), as `anyway-control-model@0.1.0-alpha.10
...` in publish order, with `discovery_trusted_publisher` "yes". Each needs
its trusted publisher first (see below). Run it with `dry_run` true first.

`anyway-control-face` is a new crate and takes the same one-time path as
`anyway-control-discovery` did (below), at `0.1.0-alpha.10`: the seven are
published through `publish.yml` first (face needs `anyway-control-model` and
`anyway-control-device` at `0.1.0-alpha.10` on the index), then the owner
publishes `anyway-control-face` by hand with a "publish-new" token limited to
the name `anyway-control-face`, adds its trusted publisher (the same four
fields as below) and revokes the token. From the next release it is listed
in `publish.yml` like the others. crates.io's trusted publisher endpoint
loads the crate before it accepts a configuration (`load_crate` in
`src/controllers/trustpub/github_configs/create.rs` of rust-lang/crates.io),
so there is no publisher for a crate that does not exist yet.

`anyway-control-discovery` is the exception, **once**: trusted publishing
cannot create a crate (crates.io needs the crate to exist before a trusted
publisher can be added), so its first version, `0.1.0-alpha.8`, is
published by hand by the owner:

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

## Trusted publisher registration

Trusted publishing (crates.io, GitHub OIDC) is per crate and is bound to
repository owner, repository name, workflow filename and, optionally, an
environment. It cannot create a crate: each crate must exist first (the
steps above; whether the six existing ones have theirs is to be checked on crates.io before `publish.yml` is used for them). For `anyway-control-discovery`, in crates.io "Settings, Trusted Publishing,
Add, GitHub":

- repository owner: `Anyway-Audio`
- repository name: `anyway-control`
- workflow filename: `publish.yml`
- environment: `release` (required reviewers; deployments limited to `main`)

Whether a publisher set up under the old repository owner or name carries
over, and how crates.io checks it (names, or also numeric IDs), is
UNVERIFIED; assume it does not carry over, and register anew.
