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
