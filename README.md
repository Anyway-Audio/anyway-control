# Anyway Control

Anyway Control is the control part of Anyway Audio: AES70 (OCA) device
control in Rust, an open implementation of AES70-2024, the AES standard for
controlling and monitoring networked audio devices. Home page:
<https://anyway.audio>.

It is one of three open projects that fit together:

- [Anyway Stream](https://github.com/Anyway-Audio/anyway-stream): AES67, the audio.
- **Anyway Control** (this one): AES70 (OCA), the control.
- [Anyway Route](https://github.com/Anyway-Audio/anyway-route): patching, built on both.

This project is independent. It is not affiliated with or endorsed by the OCA
Alliance or the Audio Engineering Society.

## Status

Beta releases, at `0.1.0-beta.16`. Any release may break the
API. Each crate pins the others to the exact same version. The library is
nine published crates (`anyway-control-model`, `-ocp1`, `-device`, `-client`,
`-net`, `-discovery`, `-web`, `-face`, the device core's AES70 face, and
`-nmos`, the NMOS data model, first on crates.io at `0.1.0-beta.1`).
Up to `0.1.0-alpha.6` the crates were published as `aes70-*`; those names were
retired and removed from crates.io. What each crate and tool is:
[docs/what-exists.md](docs/what-exists.md).

## Beta

What the first beta promises, and what it does not (in full:
[docs/what-exists.md](docs/what-exists.md)).

- Nothing is frozen until 1.0: any crate may change its API in any beta. Each
  breaking change is in [CHANGELOG.md](CHANGELOG.md), marked "Breaking".
- Tested on Linux, macOS and Windows in CI. What has run
  outside CI, and what has not, is in [docs/help-wanted.md](docs/help-wanted.md).
- A published version is yanked only when it is harmful, never for an API
  change ([docs/RELEASING.md](docs/RELEASING.md)).

## Install

The crates are beta releases; name the version, as a pre-release is not
picked by a plain requirement. These commands install `0.1.0-beta.16`:

    cargo add anyway-control-model@=0.1.0-beta.16 anyway-control-ocp1@=0.1.0-beta.16
    cargo add anyway-control-device@=0.1.0-beta.16 anyway-control-client@=0.1.0-beta.16
    cargo add anyway-control-net@=0.1.0-beta.16 --features device,controller
    cargo add anyway-control-discovery@=0.1.0-beta.16 --features net
    cargo add anyway-control-web@=0.1.0-beta.16
    cargo add anyway-control-face@=0.1.0-beta.16 --features std,engine
    cargo add anyway-control-nmos@=0.1.0-beta.16

## Download

From the first release made by `release.yml` on, the command line programs are
ready-made on the
[release page](https://github.com/Anyway-Audio/anyway-control/releases) (pre-releases
for now; earlier releases have none): `anyway-control` (an AES70 controller),
`anyway-nmos-control` (an NMOS controller) and `anyway-nmos-registry` (an
NMOS registry), three in each archive.

- Linux (x86-64, arm64; glibc 2.35 or later, or Alpine and other musl systems) and macOS on Apple silicon:
  `curl -fsSL https://raw.githubusercontent.com/Anyway-Audio/anyway-control/main/scripts/install.sh | sh`
  (read it first if you like). It checks the download and installs into `~/.local/bin`.
- Windows x86-64: the `.zip` of the release page; unpack it. Not signed: SmartScreen may warn.
- The macOS programs are signed and notarized from the first release after 0.1.0-beta.15; before that they are not, and the script's download runs as it is.
- Check a file yourself: [docs/verifying-downloads.md](docs/verifying-downloads.md).

## Quick start

The command-line controller, `anyway-control`, is on the release pages
(above), or built from this repository (it is not on crates.io). The `virtual-amp` example of `anyway-control-net` is a
two-channel amplifier you can control with it. See the
[wiki](https://github.com/Anyway-Audio/anyway-control/wiki) for walkthroughs.

    cargo run -p anyway-control-cli -- browse
    cargo run -p anyway-control-cli -- tree <address or name>

## What works, and what does not yet

- Both sides speak OCP.1 over TCP, or over a byte stream you supply (a TLS
  stream, a pipe), and over WebSocket for a web page. Discovery by DNS-SD is in
  `anyway-control-discovery`.
- The device side has been driven by one outside controller, AES70py. The
  controller side has read the public AES70 test devices.
- The crates have been read against the text of AES70-1, AES70-2 and AES70-3
  (2024), clause by clause; what was found and changed is in the
  [CHANGELOG](CHANGELOG.md). That is our own reading: no conformance is claimed,
  and nothing has been tried against a real maker's device. Discovery has run on loopback, against
  a simulated engine and once on a wired network beside Avahi on Linux. Windows
  has run the tests in CI only.
- **There is no login and no encryption.** Anyone who can reach a device's
  listener can control it. Run a device only on a network you trust
  ([docs/trust-and-security.md](docs/trust-and-security.md)).

## Documentation

- [docs/README.md](docs/README.md): the index of the reference documents:
  what exists today, trust and security, help wanted, development (layout,
  checks, regenerating), the changes in each alpha, releasing and the licence.
- The [wiki](https://github.com/Anyway-Audio/anyway-control/wiki): guides.
- [CHANGELOG.md](CHANGELOG.md): what changed, release by release.

## Licence, security, contributing

Copyright (C) 2026 Chase Fiore. Licensed under the
[GNU Affero General Public License, version 3 or later](LICENSE)
(AGPL-3.0-or-later). Commercial licences are offered for products that cannot meet the AGPL ([COMMERCIAL.md](COMMERCIAL.md)).
The full statement is in [docs/licence.md](docs/licence.md); the names are
covered by [TRADEMARKS.md](TRADEMARKS.md).

- Security: report a fault privately, see [SECURITY.md](SECURITY.md).
- Contributing: [CONTRIBUTING.md](CONTRIBUTING.md), under the
  [Contributor Licence Agreement](CLA.md) and the Developer Certificate of Origin.
- Sponsoring: the Sponsor button at the top of this page supports the
  maintainer (hardware to test against, a Windows driver certificate, development tools).
