# AMWA NMOS schemas and examples (test fixtures)

Copied from the AMWA NMOS specification repositories, under their licence,
the Apache License 2.0 (each folder's `LICENSE`), with each repository's
`NOTICE` kept beside it. Not part of this crate's published package.

| Folder | Repository | Tag |
|---|---|---|
| `is-04-v1.3.3` | <https://github.com/AMWA-TV/is-04> | `v1.3.3` |
| `is-05-v1.1.2` | <https://github.com/AMWA-TV/is-05> | `v1.1.2` |
| `is-05-v1.2.0` | <https://github.com/AMWA-TV/is-05> | `v1.2.0` |
| `is-08-v1.0.1` | <https://github.com/AMWA-TV/is-08> | `v1.0.1` |
| `is-09-v1.0.0` | <https://github.com/AMWA-TV/is-09> | `v1.0.0` |
| `bcp-004-01-v1.0.0` | <https://github.com/AMWA-TV/bcp-004-01> | `v1.0.0` |
| `is-12-v1.0.1` | <https://github.com/AMWA-TV/is-12> | `v1.0.1` |

`schemas/` holds the repository's `APIs/schemas/` unchanged. The IS-04
schemas are not here: they are part of the crate, in its `schemas/` folder
(the registry compiles them in), and the tests read them from there.

The IS-08 examples were in sub-folders; here they are side by side, each as
published. Its `action` schemas have a slip (`"action:"`), kept as it is.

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

The example files changed in these ways (the others are as published):

- `is-04-v1.3.3/examples/nodeapi-deviceid-get-200.json`
- `is-04-v1.3.3/examples/nodeapi-devices-get-200.json`
- `is-04-v1.3.3/examples/nodeapi-self-get-200.json`
- `is-04-v1.3.3/examples/nodeapi-senderid-get-200.json`
- `is-04-v1.3.3/examples/nodeapi-senders-get-200.json`
- `is-04-v1.3.3/examples/registrationapi-resource-post-request.json`
- `is-05-v1.1.2/examples/bulk-receiver-post.json`
- `is-05-v1.1.2/examples/receiver-active-get-200.json`
- `is-05-v1.1.2/examples/receiver-active-get-200-uninit.json`
- `is-05-v1.1.2/examples/receiver-constraints-get-200-2022-7.json`
- `is-05-v1.1.2/examples/receiver-constraints-get-200.json`
- `is-05-v1.1.2/examples/receiver-get-200.json`
- `is-05-v1.1.2/examples/receiver-patch-absolute.json`
- `is-05-v1.1.2/examples/receiver-patch.json`
- `is-05-v1.1.2/examples/receiver-patch-redundant-streams.json`
- `is-05-v1.1.2/examples/receiver-patch-relative.json`
- `is-05-v1.1.2/examples/receiver-patch-transportfile.json`
- `is-05-v1.1.2/examples/receiver-patch-unicast.json`
- `is-05-v1.1.2/examples/receiver-pending-get-200.json`
- `is-05-v1.1.2/examples/receiver-stage-scheduled-absolute.json`
- `is-05-v1.1.2/examples/receiver-stage-scheduled-relative.json`
- `is-05-v1.1.2/examples/receiver-stage-scheduled-transportfile.json`
- `is-05-v1.1.2/examples/receiver-stage-success.json`
- `is-05-v1.1.2/examples/receiver-stage-success-redundant-streams.json`
- `is-05-v1.1.2/examples/sender-active-get.json`
- `is-05-v1.1.2/examples/sender-active-get-uninit.json`
- `is-05-v1.1.2/examples/sender-constraints-get-200-2022-7.json`
- `is-05-v1.1.2/examples/sender-constraints-get-200.json`
- `is-05-v1.1.2/examples/sender-constraints-get-200-websocket-ext.json`
- `is-05-v1.1.2/examples/sender-get-200.json`
- `is-05-v1.1.2/examples/sender-patch-absolute.json`
- `is-05-v1.1.2/examples/sender-patch.json`
- `is-05-v1.1.2/examples/sender-patch-redundant-streams.json`
- `is-05-v1.1.2/examples/sender-patch-relative.json`
- `is-05-v1.1.2/examples/sender-patch-unicast.json`
- `is-05-v1.1.2/examples/sender-stage-absolute-success.json`
- `is-05-v1.1.2/examples/sender-stage-relative-success.json`
- `is-05-v1.1.2/examples/sender-stage-success.json`
- `is-05-v1.1.2/examples/sender-stage-success-redundant-streams.json`
- `is-05-v1.2.0/examples/bulk-receiver-post.json`
- `is-05-v1.2.0/examples/receiver-active-get-200.json`
- `is-05-v1.2.0/examples/receiver-active-get-200-uninit.json`
- `is-05-v1.2.0/examples/receiver-constraints-get-200-2022-7.json`
- `is-05-v1.2.0/examples/receiver-constraints-get-200.json`
- `is-05-v1.2.0/examples/receiver-get-200.json`
- `is-05-v1.2.0/examples/receiver-patch-absolute.json`
- `is-05-v1.2.0/examples/receiver-patch.json`
- `is-05-v1.2.0/examples/receiver-patch-redundant-streams.json`
- `is-05-v1.2.0/examples/receiver-patch-relative.json`
- `is-05-v1.2.0/examples/receiver-patch-transportfile.json`
- `is-05-v1.2.0/examples/receiver-patch-unicast.json`
- `is-05-v1.2.0/examples/receiver-pending-get-200.json`
- `is-05-v1.2.0/examples/receiver-stage-scheduled-absolute.json`
- `is-05-v1.2.0/examples/receiver-stage-scheduled-relative.json`
- `is-05-v1.2.0/examples/receiver-stage-scheduled-transportfile.json`
- `is-05-v1.2.0/examples/receiver-stage-success.json`
- `is-05-v1.2.0/examples/receiver-stage-success-redundant-streams.json`
- `is-05-v1.2.0/examples/sender-active-get.json`
- `is-05-v1.2.0/examples/sender-active-get-uninit.json`
- `is-05-v1.2.0/examples/sender-constraints-get-200-2022-7.json`
- `is-05-v1.2.0/examples/sender-constraints-get-200.json`
- `is-05-v1.2.0/examples/sender-constraints-get-200-websocket-ext.json`
- `is-05-v1.2.0/examples/sender-get-200.json`
- `is-05-v1.2.0/examples/sender-patch-absolute.json`
- `is-05-v1.2.0/examples/sender-patch.json`
- `is-05-v1.2.0/examples/sender-patch-redundant-streams.json`
- `is-05-v1.2.0/examples/sender-patch-relative.json`
- `is-05-v1.2.0/examples/sender-patch-unicast.json`
- `is-05-v1.2.0/examples/sender-stage-absolute-success.json`
- `is-05-v1.2.0/examples/sender-stage-relative-success.json`
- `is-05-v1.2.0/examples/sender-stage-success.json`
- `is-05-v1.2.0/examples/sender-stage-success-redundant-streams.json`
- `is-09-v1.0.0/examples/global-get-200.json`
