# Releasing

Irreversible: a published version of a crate can be yanked but never removed,
and a name, once taken, is taken. Nothing here is done by an agent, and no
agent ever reads or handles a crates.io token.

## What is published

Six crates, in dependency order: `anyway-control-model`,
`anyway-control-ocp1`, `anyway-control-device`, `anyway-control-client`,
`anyway-control-net`, `anyway-control-web`. `anyway-control-discovery`,
`anyway-control-gen` and `anyway-control-cli` have `publish = false`.

The crates require each other at exact versions (`version = "=0.1.0-alpha.7"`
beside the `path`). To change the version: the `version` of
`[workspace.package]` in `Cargo.toml`, every `=` pin
(`git grep -n 'version = "=0.1.0' -- '*/Cargo.toml'`), and `Cargo.lock`
(`cargo update --workspace`), in one commit.

`anyway-control-discovery` and `anyway-control-cli` depend on `paradiso-dns`
`=0.1.0-beta.1` **from crates.io, and that stays** for this release:
`anyway-dns` is not published yet. The swap to `anyway-dns` is a later pull
request, after Anyway Stream has published it. None of the six published
crates depends on `paradiso-dns` (it is a dependency of the unpublished
`anyway-control-discovery`, and of `anyway-control-net` only as a
dev-dependency through it, by path).

## First publish of the `anyway-control-*` names

Old and new, as in `CHANGELOG.md`:

| Old (0.1.0-alpha.6) | New (0.1.0-alpha.7) |
|---|---|
| `aes70-model` | `anyway-control-model` |
| `aes70-ocp1` | `anyway-control-ocp1` |
| `aes70-device` | `anyway-control-device` |
| `aes70-controller` | `anyway-control-client` |
| `aes70-net` | `anyway-control-net` |
| `aes70-web` | `anyway-control-web` |

The owner publishes from their own machine with their own crates.io token:

1. The crates.io account that publishes has a verified email and is the one
   the crates are to belong to. Whether the GitHub organisation team
   (`github:Anyway-Audio:<team>`) is added as co-owner afterwards (`cargo
   owner --add`) is the owner's call. `cargo owner --list` for the old
   crates was not read: UNVERIFIED who owns them.
2. A token from crates.io "Account Settings, API Tokens", limited to
   "publish-new" and "publish-update" and, if the page offers it, to the
   names `anyway-control-*` (UNVERIFIED that it does). It is never pasted
   into a log, a chat, an issue or a file: `cargo login` prompts for it, or
   it is `CARGO_REGISTRY_TOKEN` in the owner's own shell. Afterwards the
   owner revokes it.
3. A clean checkout of `main` at the merged release-prep commit
   (`.cargo_vcs_info.json` records the commit). `scripts/check.sh` and
   `scripts/check-licence-notice.sh` pass. `git grep -n 'version = "=0.1.0'
   -- '*/Cargo.toml'` shows only `0.1.0-alpha.7`.
4. In dependency order, one at a time. **Just before each publish, dry-run
   that crate with the same arguments**, and publish only if the dry run
   passes. A block like this stops at the first failure (`set -e`):

       (
         set -e
         for c in anyway-control-model anyway-control-ocp1 \
                  anyway-control-device anyway-control-client \
                  anyway-control-net anyway-control-web; do
           cargo publish --dry-run -p "$c"
           cargo publish -p "$c"
         done
       )

   Only the first dry run can succeed before anything is published; each
   later one needs its dependencies on the index (the dev-dependencies
   `anyway-control-device` of the client, and `-client` and `-device` of
   net and web, are packaged with their versions). So the dry run is
   in the loop, not all up front. If one fails to resolve a crate just
   published, wait and run that crate's two commands again. That `cargo
   publish` waits for each crate to reach the index before it returns is
   UNVERIFIED (no cargo documentation cited here). The dry run of
   `anyway-control-model` was run on the prepared branch and passed.
   Rate limit: crates.io limits how fast new names can be published
   (recollection: a burst of about five, then roughly one per ten
   minutes), so the sixth publish may be refused and told to wait.
   UNVERIFIED: not read from crates.io documentation.
5. Tag the commit (signed, `anyway-control-v0.1.0-alpha.7`).

## Trusted publisher registration

Trusted publishing (crates.io, GitHub OIDC) is per crate and is bound to
repository owner, repository name, workflow filename and, optionally, an
environment. It cannot create a crate: each of the six must exist first (the
steps above). Then, for each of the six, in crates.io "Settings, Trusted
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
UNVERIFIED; assume it does not carry over, and register anew. Then revoke
the token.

## Legacy shims

The old names (`aes70-model`, `aes70-ocp1`, `aes70-device`,
`aes70-controller`, `aes70-net`, `aes70-web`) get one last release each,
from [`legacy/`](../legacy/README.md): a shim of the new crate at the same
version (`0.1.0-alpha.7`), pinned exactly. They are published **after all
six new crates are on crates.io**, by the owner, from the commit that holds
`legacy/` on `main`. Nothing is yanked. The token is never pasted anywhere.

1. All six `anyway-control-*` crates are on crates.io at `0.1.0-alpha.7`.
2. `cargo test --locked --manifest-path legacy/Cargo.toml` passes.
3. One block, which stops at the first failed command (`set -e`): every dry
   run first, then the publishes, so nothing is published after a failed
   dry run (in `legacy/`; a shim needs only the new crate it points to):

       cd legacy
       (
         set -e
         for c in aes70-model aes70-ocp1 aes70-device aes70-controller \
                  aes70-net aes70-web; do
           cargo publish --dry-run -p "$c"
         done
         for c in aes70-model aes70-ocp1 aes70-device aes70-controller \
                  aes70-net aes70-web; do
           cargo publish -p "$c"
         done
       )

4. Tag the commit `legacy-v0.1.0-alpha.7` and check from a clean account
   that a scratch project depending on `aes70-net` builds.
5. Then delete `legacy/` and the CI job "Legacy shims (not required)" in one
   pull request: the new crates move on from the pinned versions and the
   exact pins would no longer match the tree.
