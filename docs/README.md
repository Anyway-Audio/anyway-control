# Anyway Control documentation

The reference documents for this repository. The [README](../README.md) is the short version; the [wiki](https://github.com/Anyway-Audio/anyway-control/wiki) has guides. Each crate's own README (in `crates/*/`) is its crates.io page and lists its Provisional rules.

- [what-exists.md](what-exists.md): every crate and tool, and what the library does and does not do yet.
- [nmos-registry.md](nmos-registry.md): the NMOS IS-04 registry program, its limits, and its results with the AMWA NMOS Testing Tool. The design for the whole NMOS family is [design/nmos.md](design/nmos.md), that of IS-12 and status monitoring [design/nmos-is12.md](design/nmos-is12.md), phase 1's plan [design/plans/nmos-phase-1.md](design/plans/nmos-phase-1.md), the rule for which way a device is called on a computer with two network cards [design/nmos-way-to-a-device.md](design/nmos-way-to-a-device.md), and the plan for the shared HTTP crate [design/plans/base-http-crate.md](design/plans/base-http-crate.md).
- [nmos-controller.md](nmos-controller.md): the NMOS controller: what it holds to, which registry it reads, its limits, what was measured and what was not.
- [conformance/README.md](conformance/README.md): which standards are gone through row by row, and what holds; made from the facts in `conformance/`.
- [trust-and-security.md](trust-and-security.md): who can control a device, the limits that exist, and what is reserved but not built. To report a fault, see [SECURITY.md](../SECURITY.md).
- [design/secure-control.md](design/secure-control.md): approved controllers only: the modes, the pairing, what is kept, and the table of what it stops and does not.
- [help-wanted.md](help-wanted.md): what could not be tried, each a gate for 1.0.
- [development.md](development.md): the layout of the repository, the full check, regenerating the generated code, and the model file.
- [changes.md](changes.md): the long form of the changes in each alpha, `0.1.0-alpha.1` to `0.1.0-alpha.7`. The short form is [CHANGELOG.md](../CHANGELOG.md).
- [RELEASING.md](RELEASING.md): how a release is made. Irreversible; done by the maintainer.
- [packaging/macos-signing.md](packaging/macos-signing.md): the secrets that sign the Mac programs, and how to try them.
- [licence.md](licence.md): the full licence statement (AGPL-3.0-or-later, the older licences, commercial licences). See also [COMMERCIAL.md](../COMMERCIAL.md) and [TRADEMARKS.md](../TRADEMARKS.md).
