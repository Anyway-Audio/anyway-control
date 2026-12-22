# AMWA NMOS IS-04 schemas

The JSON schemas of the AMWA NMOS Discovery and Registration Specification
(IS-04), copied unchanged from `APIs/schemas/` of
<https://github.com/AMWA-TV/is-04> at the tags below, under their licence,
the Apache License 2.0. Each folder keeps the repository's `LICENSE` and
`NOTICE`.

| Folder | Tag |
|---|---|
| `is-04-v1.0.3` | `v1.0.3` |
| `is-04-v1.1.3` | `v1.1.3` |
| `is-04-v1.2.2` | `v1.2.2` |
| `is-04-v1.3.3` | `v1.3.3` |

They are part of this crate's package: the registry (feature `registry`)
checks every registration against the schemas of the API version it was sent
to. The crate's tests check what the crate writes against the v1.3.3 set.
