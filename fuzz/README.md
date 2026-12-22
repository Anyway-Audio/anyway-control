# Fuzz targets

One cargo-fuzz target for each parser of `anyway-trust` (what arrives from
another device, from a person's clipboard or from the disk), and one that
drives the pairing's limits. Needs a nightly toolchain and cargo-fuzz.

| Target | Reads |
|---|---|
| `pairing_line` | A pasted pairing line |
| `pairing_messages` | The four pairing messages, and typed digits |
| `pairing_limits` | Any order of requests, codes and waiting |
| `key_change` | A chain of signed key changes |
| `trust_book` | The store's file |

`cargo +nightly fuzz run <target> target/corpus/<target> corpus/<target>`
(make `target/corpus/<target>` first) in this
folder. `cargo run --example make_seeds` writes the seeds in `corpus/`,
which are the same at every run and hold no real key. CI runs each target
for 60 s. OCP.1's decoder, the session machine and the web request head
have no target yet.
