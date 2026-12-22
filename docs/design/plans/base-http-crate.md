# `anyway-http`: one HTTP crate in Anyway Base

The plan for step 1 of [the move to Base](../nmos.md) (section 15): a pull
request in the Base repository. It starts when the NMOS registry's pull
request has merged in Control, and not before.

## What it is

One crate for what every Anyway program does when it answers HTTP on a LAN,
so that a process has one listener: one accept loop, one set of bounds, one
guard. A program mounts on it what it serves: a page's files, request
handlers (the NMOS APIs), and upgrades to WebSocket (OCP.1 for a page, the
subscriptions of a registry).

It is made from two listeners that exist and are tested, by merging them,
not by writing a third:

| Part | From Control `anyway-control-net` (`web.rs`, `peer.rs`) | From `anyway-control-nmos` and `-nmos-net` | In `anyway-http` |
|---|---|---|---|
| Request head | `read_head`, `route`: one request per connection, `GET` and `HEAD` only, 8 KiB and 64 fields, 5 s | `http::parse_head`, `read_request`: persistent connections, bodies to 256 KiB, one deadline for the head, `Expect: 100-continue`, 411 for chunked | one parser with no I/O (`head`), one reader with the deadlines; per mount: which methods, whether a body, whether the connection persists |
| `Host` and `Origin` | `host_allowed`, `origin_allowed`, `OriginPolicy`, `OriginList`, `normalise_origin` (the page's rules: same origin, a list) | `guard`: `Cors::{Listed, Any, AnyRead}`, state-changing methods, `Content-Type` | one guard with no I/O: the `Host` rule once; an origin policy per mount (a page reads same-origin; an API has a CORS policy and the write rule) |
| Peers | `IpPrefix`, `local_subnets`, `PeerFilter` (with AES70 grants) | `peer::{Prefix, PeerFilter, canonical}` | `IpPrefix` and admission by prefix; the local subnets behind the listener's feature. Grants stay in Control |
| Connections | `Pool`: 16 handshakes, 4 headless and 8 answering per address, the headless grace, eviction of the oldest | seats: 512 in all, 64 per address, 256 per IPv6 /64 | one pool with both rules: places by state (no head yet, answering, upgraded) and by address and /64 |
| Files | `File`, gzip forms, `ETag` and 304, the security headers, the Content Security Policy | none | as it is, as a mount |
| Upgrade | the OCP.1 upgrade (`ws.rs`), counted in the device's session table | the registry's subscriptions | a hook: the crate checks the handshake headers and hands over the stream (`Replay`); what speaks on it is the program's. `tokio-tungstenite` stays out of the crate |
| Answers | `answer`, `reason` | `http::encode`, `refusal` | one writer |

## Shape

- `#![no_std]` with `alloc` by default: `head` (the parser), `guard` (`Host`,
  `Origin`, `Content-Type`), `prefix` (`IpPrefix`), `etag`. No I/O, fuzzed.
- Feature `tokio`: `listener` (the accept loop, the pool, the deadlines),
  `files`, the upgrade hook. Needs `std`.
- Edition 2024, `stability = "settling"`, the workspace's version;
  `#![deny(missing_docs)]`; README and LICENSE of its own.
- Depends on `httparse` (it has no `std` need) and, with `tokio`, on `tokio`
  and `if-addrs`. Nothing of a product.

## Steps

Each with its test first; the two existing suites are the proof that nothing
either listener did is lost.

| # | Step | Proof |
|---|---|---|
| 1 | The crate's skeleton in Base: manifest, README, LICENSE, the lints, the entries in the README table and CHANGELOG | `scripts/check.sh --quick`; `check-packages.sh` counts it (it reads `git ls-files`, so only once the manifest is tracked) |
| 2 | `prefix`: `IpPrefix` from Control's `peer.rs` with its tests, plus `canonical` and the /64 of an address | Control's prefix tests, moved; the /64 tests of the registry's listener |
| 3 | `head`: one parser. Start from `http::parse_head` (bodies, `Expect`, persistent connections) and add what `web.rs`'s `route` checks that it does not (64 fields at most, the WebSocket key's form, `HEAD`) | both crates' head tests, moved; the fuzz target `nmos_http_head`, renamed |
| 4 | `guard`: the `Host` rule once (the two `host_allowed` differ: compare them case by case first, and keep the stricter answer for each case unless a test of the other needs the looser), then the origin policies | `a_web_page_cannot_change_*` from the NMOS tests and the `Host` and `Origin` tests of `web_tests.rs`, both passing on the one guard |
| 5 | The pool: Control's `Pool` (places by state, headless grace, eviction) with the registry's seats by address and /64 | `web_tests.rs`'s pool tests, moved; `an_address_has_its_seats_and_an_ipv6_subnet_a_larger_share` |
| 6 | The reader and writer with deadlines: one deadline for the head, one for the body, the idle time, the write timeout | `a_head_sent_a_byte_at_a_time_runs_out_of_time` and the other reader tests; `web_tests.rs`'s 408 and 431 tests |
| 7 | Mounts: files (with `ETag`, gzip, the headers), handlers (a function from request to answer), upgrades (the hook) | the rest of `web_tests.rs`, run against a listener with one file mount and one upgrade hook; `tests/registry_loopback.rs`'s plain HTTP cases against a handler mount |
| 8 | One listener, several mounts: a page, a handler and an upgrade on one port | a new loopback test with all three; the bounds hold across mounts |
| 9 | Fuzz targets (`http_head`, `http_guard`), the semver entry, docs | Base's `scripts/check.sh --all` |

`web_tests.rs` is 1,551 lines and `web.rs` 1,870; both come with their
history (the way the first three crates came to Base).

## What stays where

- Control: the OCP.1 WebSocket subprotocol and session (`ws.rs`), AES70
  grants and admissions (`Access`, `Grant`, `Admission`, the rest of
  `peer.rs`), `ServerBuilder::web`, which becomes a thin use of the crate
  (step 3 of the order).
- `anyway-control-nmos`: the NMOS handlers, the CORS answers the AMWA
  specifications ask for, the registry's WebSocket connections and timer.
- The programs: which port, which mounts, which origins.

## Open, to settle in the pull request

- The name: `anyway-http` is free on crates.io (checked 2026-12-22). It
  serves only; if a client is ever wanted it is a feature of the same crate.
- Whether a page mount may keep "one request per connection" while an API
  mount on the same port persists. The plan says per mount; if the pool
  cannot bound that simply, every connection persists with the registry's
  idle time.
- TLS (the NMOS design's phase 7) goes in this crate, behind a feature. Not
  in this pull request.
