# anyway-control-nmos-net

AMWA NMOS over the network, with tokio. The rules and the answers are
`anyway-control-nmos`'s, which has no I/O; this crate gives them sockets.

- **One HTTP/1.1 reader** (`http`): a request head of at most 8 KiB, whole
  within 5 s of its first byte however slowly it is sent, and a body of at
  most 256 KiB within 5 s more; persistent connections, closed after 15 s
  with no request; `Expect: 100-continue` answered; no chunked bodies
  (411); exactly one `Host`.
- **A peer filter** (`peer`): loopback and the local subnets, and the
  prefixes the program adds. A connection from another peer is closed
  unanswered.
- **An IS-04 registry** (feature `registry`, `registry::serve`): the
  Registration API and the Query API of
  `anyway_control_nmos::registry::Registry`, the WebSocket connections of
  its subscriptions, and the timer that removes Nodes whose heartbeats
  stopped and sends the data Grains that are due. Connections are capped
  in all, per address, and per IPv6 /64 (a larger share). Expiry and update
  rates run on a monotonic clock. A connection that does not take its
  Grains (64 or 4 MiB waiting, or 256 MiB waiting for all), or answers no
  ping for two intervals, is closed: the client of a persistent subscription
  connects again and is sent the whole state; one of a non-persistent
  subscription makes a new subscription first.
- **DNS-SD** (feature `announce`): the registry's `_nmos-register._tcp`,
  `_nmos-query._tcp` and legacy `_nmos-registration._tcp` advertisements by
  multicast DNS, through `anyway-dns`. Only when the program asks for it.
  Beside them, if the program serves an IS-09 System API and says so
  (`announce::start`'s `system`), `_nmos-system._tcp`.
- **The controller's tasks** (feature `controller`): `reader::Reader` reads
  registries and Nodes and keeps the one list of them current;
  `taker::carry_out` carries out a Take or an undo. Both work over a
  `transport::Transport` that the program gives: with the feature `client`,
  `client::Network`, over real sockets by `anyway-http`'s client.
- **Finding** (feature `browse`): `controller::browse::Look` finds
  registries, and Nodes where there is none, for the `Reader`: through the
  network's DNS server and by multicast DNS. `ToRegister` finds those to
  register one's own Node with, in the same way. What was found in one network
  is not called in another, not even with a heartbeat: the program's client
  asks a `Door` before each connection. A registry that a person named is
  contacted in every network. Looking announces nothing.

## What it does not do

- No TLS (BCP-003-01) and no authorization (IS-10): plain HTTP and `ws://`.
  Anyone the peer filter lets in can register, delete and subscribe.
- The Node API and the Connection API are not served from here yet: Anyway
  Route still has its own listener for them. Moving it here is the next
  step (docs/design/nmos.md, phase 2).
- Times are the system clock on the TAI timescale (UTC + 37 s), not PTP.

## Rust version

Rust 1.95, the workspace's `rust-version`.
