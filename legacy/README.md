# legacy: the last releases of the old `aes70-*` crates

Each directory is one old crate name, published once more as a **shim** of the renamed crate (design: rename-design.md section 3.1 of the project notes). Nothing is yanked.

| Old crate | Shim version | Depends on (exact `=` pin) | Holds |
|---|---|---|---|
| `aes70-model` | 0.1.0-alpha.7 | `anyway-control-model` | `pub use anyway_control_model::*` (`no_std`) |
| `aes70-ocp1` | 0.1.0-alpha.7 | `anyway-control-ocp1` | `pub use` (`no_std`) |
| `aes70-device` | 0.1.0-alpha.7 | `anyway-control-device` | `pub use` (`no_std`) |
| `aes70-controller` | 0.1.0-alpha.7 | `anyway-control-client` | `pub use` (`no_std`); the crate changed its name twice over: `controller` became `client` |
| `aes70-net` | 0.1.0-alpha.7 | `anyway-control-net` | `pub use` |
| `aes70-web` | 0.1.0-alpha.7 | `anyway-control-web` | `pub use` |

- Features are forwarded one for one (`test-support`, `std`, `controller`, `device`, `websocket`, `web`, `unstable-tungstenite`, `wasm`).
- The version of a shim equals the version of the crate it points to, as the exact pin requires, and is higher than the old crate's last release (0.1.0-alpha.6). A build that mixes old and new names gets the same types.
- Each description starts "DEPRECATED: renamed to ...", and each README is a short moved notice.
- `aes70-web` re-exports the Rust API only. The WebAssembly module of the old crate (`wasm-bindgen` exports) is built from the crate's own `cdylib`; a shim is not a replacement for building a module. Anyone who builds one depends on `anyway-control-web`. UNVERIFIED: that the `wasm` feature of the shim produces a working module (it was not built for wasm32 here).
- `aes70-controller`'s library name was `aes70_controller`; the new one is `anyway_control_client`.
- The shims are a workspace of their own (`legacy/Cargo.toml`, own `Cargo.lock`), excluded from the root workspace (`exclude = ["legacy"]`), so the root's builds, locks and `scripts/check.sh` do not see them. No required job builds or packages them: CI checks them in the job "Legacy shims (not required)". `smoke/` (not published) is a consumer that uses the old names.
- Dependencies are `path` plus the exact `version`: a build here always uses the in-tree new crates, and Cargo refuses a pin that does not match them.

Publishing: `docs/RELEASING.md`, "Legacy shims". After they are published and the new crates move past the pinned versions, the pins no longer match the tree: delete `legacy/` (and the CI job) in the same change.
