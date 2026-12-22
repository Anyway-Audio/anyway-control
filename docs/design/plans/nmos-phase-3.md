<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
<!-- Copyright (C) 2026 Chase Fiore -->

# NMOS phase 3: the controller

The plan for phase 3 of [the NMOS design](../nmos.md) (sections 7 and 16):
what Anyway Route needs from Anyway Control to be the controller the
approved screens ask for. Written 2026-12-22, before any of it is built.
The State column is kept as the work goes.

It is built on the branch `feat/nmos-phase2` (the Node listener and
BCP-004-01), in pieces that are each one pull request's worth. Nothing is
pushed before Control #88 is merged. It moves onto `anyway-http` when that
crate is reviewed, not before; until then the network side stays in
`anyway-control-nmos-net`.

## The rule of the pieces

As the registry and `registration::Registrar` are: **the logic has no I/O
and no clock of its own.** Each piece is a state machine in
`anyway-control-nmos` behind the feature `controller`. It is told the time
(a monotonic `Duration`, and TAI where NMOS needs one), it gives out the
calls it wants made (`poll`), and it is given their answers (`answer`).
`anyway-control-nmos-net` (feature `controller`) makes the calls: an
HTTP/1.1 client and a WebSocket client with tokio. So every rule is tested
with no socket, and the same code runs in a page.

## What a hostile or huge registry can do, and the bound for each

The lessons of the registry's reviews (#83), applied from the first line.
A registry, a Node and every answer they give are untrusted input.

| It can | Bound | Then |
|---|---|---|
| Send an answer of any size | Every HTTP answer is read under a byte limit set by its call (a page of resources 1 MiB; an IS-05 answer 256 KiB; an SDP 64 KiB) and a deadline for the whole answer | The call fails; nothing of it is kept |
| Send a Grain of any size | A WebSocket message limit (1 MiB) set before the handshake; a Grain over it closes the connection and starts a resync | Stale, said so |
| Hold any number of resources | A count limit and a byte limit for the whole mirror (defaults 65,536 resources, 64 MiB, the registry's own figures), and a byte limit for one resource (256 KiB) | The mirror stops taking new resources, keeps what it has, and says "full: N left out" for the user. It never evicts what a route uses |
| Send resources faster than they can be shown | Grains are applied as they come; the events given out are merged per resource, and their list is bounded | A resource changed 1,000 times is one event |
| Page for ever (a `Link` that never ends, or goes in circles) | A limit on pages for one sync (from the count limit and the page size), and each `next` must move on | The sync fails |
| Point links anywhere (`ws_href`, `href`, `manifest_href`, a `Link`) | A link is used only when its scheme is `http` or `ws` and its host is an address literal the peer filter admits; no name is ever looked up for it, and no redirect is followed. A `ws_href` must be at the registry's own address | The call is not made, and the reason is kept |
| Answer slowly, or never | One deadline for a whole call; one deadline for a whole sync; pings on the WebSocket and a limit on silence | Stale |
| Send text that is shown to a person | Labels, descriptions and error texts are cut to a length and stripped of control characters before they are given out | Shown cut |
| Send IDs twice, references to nothing, a Sender of one Node under a Device of another | Kept as sent (a mirror shows what is there), and counted; a reference that leads nowhere is "not found", never a panic | Shown, and marked |
| Cost more to remove than to add | Removal and resync cost what is removed, with a budget for one call, as the registry's expiry does | The rest at the next poll |
| Many registries or Nodes announced at once | At most 16 registries and 1,024 peer-to-peer Nodes held, by the order found | The others are counted and said |

Every limit is a field of the piece's `Config`, with its default written in
`docs/nmos-controller.md` beside the registry's limits.

## Pieces

| # | Piece | Where | Proof | State |
|---|---|---|---|---|
| A | `bcp004::evaluate` says, when no enabled set fits, which parameter failed first in the nearest set (media type, sample rate, channel count, sample depth, packet time, transport, in that order), what the stream had and what the set takes, and whether a set that is not enabled would fit | `bcp004.rs` | unit tests for each of the screens' lines of words | done: `Verdict::NotSatisfied(Unmet)`, with `Unmet::nearest` and `Unmet::disabled_fit`. Transport ("unicast only") is not a Constraint Set parameter: it is compared in piece D, from the Sender's and the Receiver's `transport` |
| B | The mirror, no I/O: one source (a registry's Query API, or one Node's Node API) feeding a store of the six resource lists; the sync by pages, then Grains; `stale` with its reason and since when, per source; resync after a loss with backoff; events merged per resource; the bounds above | `controller/mirror.rs` | unit tests with made-up answers; a property test: after any sequence of Grains the store equals a fresh sync | done: `controller::mirror::Mirror`, tests in `tests/mirror.rs` (against this crate's registry in memory, and made-up answers). Decided while building: a Grain over the limit turns the source to polling (it would loop on resync otherwise); a polled walk reads everything again, and the next begins after an interval of at least 5 s, ten times the walk's time, and its bytes at 256 KiB/s, at most 5 min; one failure of any kind's socket makes the whole mirror stale and syncs all six again (simpler than mending one kind, and a registry that drops one socket has usually dropped all) |
| C | Several sources at once: registries by priority (the best used, the others "standing by", two at one priority both read and joined by ID with one warning), and peer-to-peer Nodes when no registry is used; which source each resource came from | `controller/sources.rs` | unit tests of each row of the screens' "two registries at once" table | to do |
| D | The IS-05 client, no I/O: for one Receiver or Sender, read `constraints`, `staged`, `active` and `transporttype`; stage; activate at once, at an absolute or a relative time; bulk for one device; the answer read into a result per Receiver; undo as a request that puts back what `active` held before | `controller/connect.rs` | unit tests against this crate's own `is05` model as the Node (the two halves written against each other) | to do |
| E | Take: several changes, grouped into one bulk request per device with one absolute TAI time; the check that a Receiver has not changed since it was held; a result that lists what was not done first, each with its reason in the screens' words (400, 423, 401 and 403, 404, 5xx, no answer, "accepted, not done"), and never a single "done" when one failed | `controller/take.rs` | unit tests: five Receivers, one refuses; one device does not answer; one changed meanwhile | to do |
| F | The two switches, no I/O: **look** (browse and read) and **show** (serve, register, advertise), each on or off while running; what each asks of the network when it changes (start or stop a browse, a listener, the registration with its unregistering, the advertisement with its goodbye) | `controller/switches.rs`, and `registration::Registrar` gains a restart after `shutdown` | unit tests: every order of the four changes leaves nothing announced that is off | to do |
| G | The HTTP client: one call, HTTP/1.1, under a byte limit and one deadline, to an address literal only, no redirects; the head read by the reader the listener uses | `anyway-control-nmos-net`, `client.rs` | unit tests over loopback against a server that answers too much, too slowly, and with a redirect | to do |
| H | The WebSocket client for a subscription, and the task that runs a mirror: makes its calls, feeds its answers, wakes it at its deadlines | `anyway-control-nmos-net`, `mirror.rs` | loopback tests against this repository's own registry: a Node registers, changes, expires; the registry is stopped and started | to do |
| I | The task that runs the IS-05 client and Take | `anyway-control-nmos-net`, `connect.rs` | loopback tests against the phase-2 Node listener with the `is05` model behind it (the mock Node) | to do |
| J | Browse for `_nmos-query._tcp`, `_nmos-register._tcp` and `_nmos-node._tcp` with `anyway-dns`, feeding piece C; nothing is announced by looking | `anyway-control-nmos-net`, feature `announce` | a network namespace: a registry and a Node announced, found; `scripts/no-real-mdns.sh` | to do |
| K | A program that is the controller with no screen, for the proofs below and for a person at a terminal: list, watch, connect, hold and take | `tools/anyway-nmos-control` | the proofs | to do |
| L | Fuzz targets: a page of resources, a Grain, an IS-05 answer, a link | `fuzz/` | CI job "Fuzz targets" | to do |
| M | `docs/nmos-controller.md`: what it does, its limits, what was measured | docs | review | to do |

Order: A (small, and the Node side needs it too), then B, D, E, F with no
network, then G to J, then K, L, M. C comes after B and before J.

## Proof

1. **Our own registry and a mock Node**, in tests (pieces H and I) and in
   a network namespace that holds only loopback.
2. **The AMWA testing tool** where it covers a controller: the controller
   suites of IS-04 and IS-05 put questions to an operator about what the
   controller shows. UNVERIFIED until tried: whether those questions can be
   answered by a script against piece K, and which BCP suites have a
   controller side at all. The tool is used as a black box, in the
   namespace, as for the registry.
3. **nmos-cpp** (Sony's, Apache-2.0) as a black box: its registry and its
   node as the other side, from the image already in podman's store.
4. **As the user sees it**: Hold, change five, Take, with one of the five
   Receivers refusing. The result must name the one that refused, in the
   screens' words, with the four that were done listed after it; written
   out in `docs/nmos-controller.md` as it is printed.
5. **Take's lead time, measured**: on the lab network, the time from the
   bulk request to each device's answer, for our Node and nmos-cpp's. The
   figure and how it was taken go in `docs/nmos-controller.md`. The lead
   time offered must exceed the slowest answer seen; until it is measured
   there is no default, and the program says so. Only the PM runs the
   Raspberry Pis: a run that needs them is written out as commands.

## Not in phase 3

- Anything in Anyway Route: the engine, the page, the screens.
- IS-08 (the per-channel columns), BCP-008 and IS-12 status (grey stays
  grey), TLS and authorization.
- The move onto `anyway-http`, and one listener for a process: after the
  review of Base #20.
- Matching a device found two ways (the screens' six rules): Route's, since
  it joins NMOS with AES70 and SAP. The mirror gives it what the rules
  read (IDs, the Sender's SDP, `interfaces[].port_id`, addresses).

## Carried from phase 2 on this branch

- The privacy scan's finding in `guard.rs` (a `.local` test host) is fixed
  before the first push.
- The Node listener takes `http::Pieces` when #88 is merged.
