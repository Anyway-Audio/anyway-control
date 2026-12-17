# Contributing

Contributions are welcome: bug reports, fixes, tests against real devices and
controllers, and new features.

## Licence of contributions

This project is licensed under the Mozilla Public License, version 2.0
([LICENSE](LICENSE)). By contributing you agree that your contribution is
licensed under the same terms.

Every source file starts with the MPL notice:

    This Source Code Form is subject to the terms of the Mozilla Public
    License, v. 2.0. If a copy of the MPL was not distributed with this
    file, You can obtain one at https://mozilla.org/MPL/2.0/.

New files need it too. Generated files get it from the generator.

## Sign your commits off

Each commit must carry a `Signed-off-by` line (`git commit -s`). With it you
certify the Developer Certificate of Origin, version 1.1
(https://developercertificate.org/): that you wrote the change or otherwise
have the right to submit it under this project's licence.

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
library crate against its latest version on crates.io. The frozen crates are
`aes70-model`, `aes70-ocp1`, `aes70-device` and `aes70-controller`: from the
second beta on, a breaking change in one of them fails CI. Before that,
between alphas and for the first beta (whose baseline is an alpha), any change
is allowed and a break found is a warning; `aes70-net` and
`aes70-web` only report. Every break goes in the README's change list marked
"Breaking". CI installs the tool; you need not.

## Rust versions and the size of the web module

`scripts/msrv.sh` (part of the full check) checks each library crate on the
`rust-version` it declares; CI fails if a toolchain is missing. If you raise
a `rust-version`, the script says so until its table is changed.
`scripts/web-size.sh` fails when `aes70-web`'s module is over 200,000 bytes
gzipped; CI runs it. The budget is the project's ruling: 200 KB, measured
186,601 bytes on 2026-12-17; it can be changed later (160 KB is the other option).
