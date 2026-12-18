# aes70-net (deprecated)

**DEPRECATED: this crate was renamed to [`anyway-control-net`](https://crates.io/crates/anyway-control-net).**

This release (0.1.0-alpha.7) holds no code of its own: it re-exports `anyway-control-net` 0.1.0-alpha.7 (pinned exactly), so code that still names `aes70-net` keeps building. No further releases will be made under this name. Nothing was yanked, and the earlier `aes70-net` releases stay available.

To migrate, change the dependency to `anyway-control-net` and the paths from `aes70_net::` to `anyway_control_net::`. The list of every renamed crate and the changes that came with the rename: <https://github.com/Anyway-Audio/anyway-control#changes-since-010-alpha6>.

Source: <https://github.com/Anyway-Audio/anyway-control>. Licence: AGPL-3.0-or-later; commercial licences exist (see the repository). The earlier releases of `aes70-net` keep their licence (MPL-2.0 for 0.1.0-alpha.3 to 0.1.0-alpha.6).
