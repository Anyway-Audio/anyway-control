# Checking a download: what is verified, and what is still trusted

Every file of a release that has prebuilt programs has a **build attestation**: a signed statement
that this repository's release workflow built that very file. This page says how to check it,
what `scripts/install.sh` checks by itself, and, plainly, what is still taken on trust.
(The crates on crates.io are
another matter: `cargo` checks them against the registry's checksums, and they are published
through crates.io trusted publishing; see [RELEASING.md](RELEASING.md).)

## Two checks, for two questions

**Is the download whole?** `SHA256SUMS`, in each release, lists the SHA-256 of every file:

    grep ' anyway-control-<version>-<target>' SHA256SUMS | sha256sum -c      # macOS: shasum -a 256 -c

`SHA256SUMS` is not signed and comes from the same release as the files. It catches a damaged
or cut-short download. It does not say who made the file: whoever can change a release can
change a file and its line in `SHA256SUMS` together.

**Who built it?** The attestation (GitHub artifact attestations: SLSA build provenance, signed
through Sigstore with the identity of the GitHub Actions run, and logged publicly). With the
[GitHub CLI](https://cli.github.com), signed in (`gh auth login`):

    gh attestation verify anyway-control-<version>-<target>.tar.gz \
      --repo Anyway-Audio/anyway-control \
      --signer-workflow Anyway-Audio/anyway-control/.github/workflows/release.yml \
      --source-ref refs/tags/v<version> \
      --deny-self-hosted-runners

It passes only when the file, by its SHA-256, was built by a run of
`.github/workflows/release.yml`, in this repository, for the tag `v<version>`, on a runner of
GitHub's. The same line checks the Windows `.zip` and `SHA256SUMS` itself. A file put into a
release by hand, by another workflow, from another repository or a fork, or changed after it
was built, has no attestation that passes, and `gh` says so and ends with an error.

The workflow makes the attestation in its last job, from the very files it then uploads to the
release, and nothing else in this repository can make one for that workflow and tag.

**What that line does not show.** That the tag is on `main`, or that the workflow at the tag
is the one reviewed on `main`: a `v*` tag runs `release.yml` as it is in the tagged commit,
wherever that commit is. Two things stand against a tag made on some other commit:

- Only the owner can make a `v*` tag: a ruleset of this repository ("release tags: only the
  owner creates"; [RELEASING.md](RELEASING.md#programs)). It is a setting, which a download
  cannot check. The release workflow's first job also refuses a tag whose commit is not on
  `main`'s history (`git merge-base --is-ancestor`); that guards against a slip, since a tag on
  another commit runs that commit's own copy of the workflow.
- `scripts/install.sh` does check it: it reads the tag (`refs/tags/v<version>`), refuses it
  unless its commit is on `main`, and asks for the attestation of that commit
  (`--source-digest`). By hand:

      gh api repos/Anyway-Audio/anyway-control/git/ref/tags/v<version> --jq .object    # the tag; a signed tag is an object,
      gh api repos/Anyway-Audio/anyway-control/git/tags/<that sha> --jq .object.sha    # which names the commit
      gh api repos/Anyway-Audio/anyway-control/compare/main...<commit> --jq .status    # "behind" or "identical": on main

  and add `--source-digest <commit>` to the line above.

## What checks it for you

`scripts/install.sh` checks `SHA256SUMS` always, and the attestation where `gh` is installed
and signed in: the tag, that its commit is on `main`, and the attestation for that commit. A
file that does not pass is refused and nothing is installed. Without
`gh`, or with `gh` not signed in, it says "build attestation: NOT checked" and goes on with the
checksum alone. `--require-attestation` (or `ANYWAY_CONTROL_ATTESTATION=require`) installs nothing
unless the attestation was checked; `--no-attestation` skips it. Nothing checks the Windows `.zip` for you: run the
line above by hand.

## What is still trusted

The attestation moves the trust from "whoever can write to the release" to the following. None
of it is checked by anything of ours.

- **GitHub.** Its hosted runners build the files, and GitHub's token service says which
  repository, workflow and tag a run belongs to. A fault or an intruder there defeats this.
- **Sigstore** (the public certificate authority and log the attestation is signed through),
  and **`gh`**, which checks it.
- **Whoever can change this repository's `main` branch or push a `v*` tag.** The attestation
  says the release workflow built the file from the tagged source; it does not say the source
  is good. A change to `main` needs a pull request with green CI; who may push a `v*` tag is
  limited to the owner by a ruleset (see above).
- **What the build is made from**: the crates in `Cargo.lock` (checksummed, crates.io only),
  the Rust toolchain (a pinned version) and the runner images. Pinned so that they do not
  change unseen, not audited line by line.
- **The install script itself**, as you fetched it. The README gives the line that fetches
  and runs it; to read it first, or to take a release's own copy, fetch it from the tag:
  `https://raw.githubusercontent.com/Anyway-Audio/anyway-control/v<version>/scripts/install.sh`.
- **Without `gh`**: all of the above, and also the release as it stands on GitHub (the
  checksum only shows the download is whole).

The macOS programs are signed with a Developer ID and notarized from the first release after
0.1.0-beta.15 (`codesign -dvv anyway-control` shows by whom). The build is not
reproducible bit for bit, so a second party cannot yet rebuild a release and compare.
