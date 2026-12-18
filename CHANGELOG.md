# Changelog

What a user of each crate will notice, release by release. The README's
"Changes" sections have the long form. Every version so far is an alpha: any
release may break the API.

Primo Mobile was renamed Anyway Control on 2026-12-17. Entries below this
note were written under the old names and stay as written.

## Unreleased: 0.1.0-alpha.7, the first release under the `anyway-control-*` names

Not on crates.io yet (the plan, not a fact read from the registry:
UNVERIFIED until the owner has published). It is the next release after the
`aes70-*` crates' last version, `0.1.0-alpha.6`, not a re-publish of it.

### Removed and changed

- The old `aes70-*` names were retired and removed from crates.io, so no
  last release of them is published: `legacy/` (the one-line re-export
  crates meant for that) and its CI job "Legacy shims (not required)" are
  deleted, and `scripts/semver-report.sh` no longer builds a baseline from
  the old names.
- `anyway-control-discovery` and `anyway-control-cli` depend on `anyway-dns`
  `=0.1.0-beta.2` (AGPL-3.0-or-later) instead of `paradiso-dns`
  `=0.1.0-beta.1`. In `anyway-control-discovery` (not published) the
  engine types are now `AnywayEngine`, `AnywayBrowse` and
  `AnywayRegistration` (were `Paradiso*`), and `net::paradiso_dns` is
  `net::anyway_dns`; no alias is kept, as the crate is not on crates.io.

### Renamed

| Old (crates.io, 0.1.0-alpha.6) | New (0.1.0-alpha.7) | Library name |
|---|---|---|
| `aes70-model` | `anyway-control-model` | `anyway_control_model` |
| `aes70-ocp1` | `anyway-control-ocp1` | `anyway_control_ocp1` |
| `aes70-device` | `anyway-control-device` | `anyway_control_device` |
| `aes70-controller` | `anyway-control-client` | `anyway_control_client` |
| `aes70-net` | `anyway-control-net` | `anyway_control_net` |
| `aes70-web` | `anyway-control-web` | `anyway_control_web` |
| `aes70-discovery` (not published) | `anyway-control-discovery` (not published) | |
| `aes70-gen` (not published) | `anyway-control-gen` (not published) | |
| `oca` (not published) | `anyway-control-cli` (not published), program `anyway-control` | |
| repository `TheChaseFiore/primo-mobile` | `Anyway-Audio/anyway-control` | |

The six published crates all differ from their `0.1.0-alpha.6` (the name and
the licence), so all take `0.1.0-alpha.7`. The code and the public API are
otherwise the same (the semver check against the old releases found no
breaking change). The old names get one last release each, a shim of the new
crate at the same version, `0.1.0-alpha.7` (see `legacy/README.md`); nothing
is yanked.

- **Licence:** AGPL-3.0-or-later (the old crates were MPL-2.0), in every
  crate of this release.
- **Dependency kept:** `anyway-control-discovery` (not published) and the
  command-line tool still depend on `paradiso-dns` 0.1.0-beta.1 from
  crates.io. `anyway-dns` is not published yet; swapping to it is a later
  pull request.
- The changes to the command line, environment variables and announced
  strings that came with the rename are in the README, "Changes since
  0.1.0-alpha.6".
