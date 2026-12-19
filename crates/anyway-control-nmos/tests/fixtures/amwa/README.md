# AMWA NMOS schemas and examples (test fixtures)

Copied from the AMWA NMOS specification repositories, under their licence,
the Apache License 2.0 (each folder's `LICENSE`), with each repository's
`NOTICE` kept beside it. Not part of this crate's published package.

| Folder | Repository | Tag |
|---|---|---|
| `is-04-v1.3.3` | <https://github.com/AMWA-TV/is-04> | `v1.3.3` |
| `is-05-v1.1.2` | <https://github.com/AMWA-TV/is-05> | `v1.1.2` |
| `is-05-v1.2.0` | <https://github.com/AMWA-TV/is-05> | `v1.2.0` |
| `is-09-v1.0.0` | <https://github.com/AMWA-TV/is-09> | `v1.0.0` |

`schemas/` holds the repository's `APIs/schemas/` unchanged.

`examples/` holds a selection of the repository's `examples/` (IS-05: all of
them), **changed** as follows, and in no other way:

- Every unicast IPv4 address was replaced by an address of the
  documentation ranges of RFC 5737 (192.0.2.0/24), one for one, so that
  distinct addresses stay distinct. Multicast addresses are unchanged.
- Every MAC address and PTP clock identity was replaced by a synthetic one
  (`02-00-00-00-00-NN`, `02-00-00-ff-fe-00-00-NN`), one for one, keeping
  its letter case.
- In `is-09-v1.0.0/examples/global-get-200.json` the syslog host name was
  replaced by `syslog.example.com`.
