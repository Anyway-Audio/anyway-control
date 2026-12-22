<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
<!-- Copyright (C) 2026 Chase Fiore -->

# Fuzz targets

[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) (libFuzzer) targets
for what the NMOS registry reads from the network, and for what
`anyway-trust` reads from another device, a clipboard or the disk. A
workspace of its own, not published; it uses only the public API of
`anyway-control-nmos`, `anyway-control-nmos-net` and `anyway-trust`.

## Run

```sh
rustup toolchain install nightly --profile minimal
cargo install cargo-fuzz --locked
cd fuzz
cargo +nightly fuzz build                       # every target
cargo +nightly fuzz run registry_query -- -max_total_time=60
```

`cargo fuzz run` adds what it finds to `corpus/<target>/`; to keep the
checked-in seeds as they are, name a scratch directory first:
`cargo +nightly fuzz run registry_query /some/scratch corpus/registry_query`.
Nothing here touches the network: inputs are bytes in memory. CI runs each
target for 10 s on a pull request and 60 s on `main` (job "Fuzz targets").

## Targets

Each must never panic, overflow or allocate without bound.

| Target | What it reads | Also checked |
|---|---|---|
| `http_head` | `http::parse_head`: a request head as a peer sends it | the body length is within the bound; there is one `Host` |
| `registry_query` | a Query API query string, whole: basic queries, paging, downgrade, ancestry, RQL | the status is 200, 400, 409 or 501; a `Link` header holds nothing that ends its URL |
| `registry_rql` | an RQL expression, in a query and in a subscription | the status |
| `registration` | any bytes as the body of `POST /resource`, at v1.0 to v1.3 | the status; an error answer is at most 8 KiB; the resource bound holds |
| `pairing_line` | a pasted pairing line | one that reads is written the same |
| `pairing_messages` | the four pairing messages, and typed digits | the same |
| `pairing_limits` | any order of requests, codes, refusals and waiting | the approver's bounds; only digits revealed in their own channel, in time, approve |
| `key_change` | a chain of signed key changes | one that leads from nobody approved changes nothing |
| `trust_book` | the store of approved peers | one that reads is written to one that reads the same |

`cargo run --example make_seeds` writes the seeds of the last five, the same
at every run; they hold no real key. OCP.1's decoder, the session machine and
the web request head have no target yet.
