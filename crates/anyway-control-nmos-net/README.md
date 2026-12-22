# anyway-control-nmos-net

AMWA NMOS over the network, with tokio. The rules and the answers are
`anyway-control-nmos`'s, which has no I/O; this crate gives them sockets.

- **One HTTP/1.1 listener** (`http`): a request head of at most 8 KiB and a
  body of at most 256 KiB, each read within 5 s; persistent connections,
  closed after 15 s with no request; no chunked bodies (411); exactly one
  `Host`; a cap on connections, in all and from one address; a peer filter
  (loopback and the local subnets, and the prefixes the program adds). A
  connection from another peer is closed unanswered.
- **An IS-04 registry** (`registry::serve`): the Registration API and the
  Query API of `anyway_control_nmos::registry::Registry`, the WebSocket
  connections of its subscriptions, and the timer that removes Nodes whose
  heartbeats stopped and sends the data Grains that are due. A connection
  that does not take its Grains (64 waiting) is closed: the client connects
  again and is sent the whole state.
- **DNS-SD** (feature `announce`): the registry's `_nmos-register._tcp`,
  `_nmos-query._tcp` and legacy `_nmos-registration._tcp` advertisements by
  multicast DNS, through `anyway-dns`. Only when the program asks for it.

## What it does not do

- No TLS (BCP-003-01) and no authorization (IS-10): plain HTTP and `ws://`.
  Anyone the peer filter lets in can register, delete and subscribe.
- The Node API and the Connection API are not served from here yet: Anyway
  Route still has its own listener for them. Moving it here is the next
  step (docs/design/nmos.md, phase 2).
- Times are the system clock on the TAI timescale (UTC + 37 s), not PTP.

## Rust version

Rust 1.95, the workspace's `rust-version`.
