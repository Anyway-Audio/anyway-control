# Full NMOS in Rust: design

Status: draft, 2026-12-22. Phase 1 is built in the same pull request as this
document; the phases after it are plans, not code.

This is the design for the whole AMWA NMOS family in the Anyway projects. It
extends the first NMOS design (IS-04 Node API and IS-05 on each Anyway Route
engine, built in December 2026), which ruled a registry of our own out of
scope. The owner changed that on 2026-12-22: Anyway is to hold a complete NMOS
implementation in Rust, registry included, with Anyway Route as the controller.
Everything else the first design settled stands; section 14 lists what this
document keeps and the three things it changes.

The AMWA specifications are cited by specification, page and heading (they have
no clause numbers). They are free to read at <https://specs.amwa.tv>. Their text
is CC BY-ND and is not copied here; their JSON schemas and examples are
Apache-2.0 and are used as data, with AMWA's LICENSE and NOTICE kept beside
them. Sony's `nmos-cpp` (Apache-2.0) was not read for this work: the code is
written from the specifications. AMWA's `nmos-testing` is run as a black box:
its documentation and its results are read, never its test code.

**UNVERIFIED** marks what was not confirmed from a specification or from a run.

## 1. What exists today

| Piece | Where | State |
|---|---|---|
| IS-04 v1.3 resources (audio kinds), TAI versions, IDs | `anyway-control-nmos` (`is04`, `tai`, `id`) | built |
| Node API and Connection API request handler, no I/O | `anyway-control-nmos` (`api`) | built |
| IS-05 v1.1 and v1.2 for RTP: staged, active, constraints, activations, bulk | `anyway-control-nmos` (`is05`) | built |
| Registration client state machine | `anyway-control-nmos` (`registration`) | built |
| BCP-002-01 and BCP-002-02 tags | `anyway-control-nmos` (`bcp002`) | built |
| IS-09 read side | `anyway-control-nmos` (`is09`) | built, not yet used by Route |
| The NMOS listener, registry calls, DNS-SD glue | Anyway Route's program (`anyway-route-cli`, `nmos.rs`) | built, but in a platform, not shared |
| A registry, a Query API, a controller, BCP-004-01, IS-08, IS-12, TLS, authorization | nowhere | not built |

Results on record before this work (Route, `nmos-testing` at commit `017b7d8`):
IS-04-01 49 pass, 0 fail; IS-04-03 17 pass, 0 fail; IS-05-01 57 pass, 4 fail
(the tool's own exception on a session-level `c=` line, since changed in
Stream); IS-05-02 53 pass, 2 fail (unicast on a multicast Sender, refused by
design).

## 2. Target

| Specification | Version | Role | Phase |
|---|---|---|---|
| IS-04 Registration API | v1.0 to v1.3 | registry | 1 |
| IS-04 Query API, with WebSocket subscriptions | v1.0 to v1.3 | registry | 1 |
| IS-04 Node API | v1.3 | node | built; gaps in 1 and 2 |
| BCP-004-01 Receiver Capabilities | v1.0 | node, controller | 2 |
| IS-05 Connection API, RTP, SDP transport files | v1.1, v1.2 | node | built; second leg and unicast in 2 |
| IS-04 Query client, IS-05 client | v1.3, v1.1 | controller (Route) | 3 |
| IS-08 Audio Channel Mapping | v1.0 | node | 4 |
| IS-09 System API | v1.0 | node (read), registry host (serve) | 2 |
| BCP-002-01, BCP-002-02 | v1.0 | node | built |
| IS-12 Control Protocol, MS-05-02, BCP-008-01, BCP-008-02 | v1.0 | node | 5 |
| IS-11 Stream Compatibility Management | v1.0 | node | 6, with video (IPMX) |
| BCP-003-01 TLS, BCP-003-02 and IS-10 authorization | v1.0 | all | 7, the security phase |
| IS-07 Events and Tally | v1.0 | none yet | not planned: section 10 |

Out of scope everywhere: MQTT transports, IS-06 (network control), IS-13
(annotation), IS-14 (device configuration) until a use is named.

## 3. The one-base rule, applied

The logic is written once, in crates with no I/O. A platform (the Route engine,
the desktop app, a small device, the registry program, the browser page through
WebAssembly) only wires sockets, timers and storage to it.

| Layer | Crate | Holds | Depends on |
|---|---|---|---|
| Model and rules, no I/O | `anyway-control-nmos` | every resource, every API as a request handler (a parsed request in, a response out), every state machine (registration client, activations, the registry's store, subscriptions and grains, garbage collection), driven by the time the caller passes in | `serde`, `serde_json`, `sha1`; `boon` (JSON Schema) only with the `registry` feature |
| Wiring, tokio | `anyway-control-nmos-net` (new in phase 1) | one HTTP/1.1 listener with the peer, Host, origin and size rules; the WebSocket upgrade; timers; DNS-SD advertisement through `anyway-dns`; later the outbound HTTP and WebSocket clients | `tokio`, `httparse`, `tokio-tungstenite`, `anyway-dns` |
| Programs | `anyway-nmos-registry` (new in phase 1); Anyway Route; later devices | flags, logging, the system clock | the two crates above |

Rules that follow:

- **No clock, no random source, no socket in `anyway-control-nmos`.** Times are
  TAI values passed in. IDs the registry makes (its own instance ID,
  subscription IDs) are name-based UUIDs under a seed the program passes in.
- **Features, not forks.** A node on a small device builds
  `anyway-control-nmos` with no features: it gets the Node API, IS-05 and the
  registration client, and no JSON Schema engine. The `registry` feature adds
  the registry and its schemas. Later features: `controller`, `is08`, `is12`.
- **The listener is shared.** Today Route's program holds the NMOS listener and
  its rules. Phase 2 moves Route onto `anyway-control-nmos-net`, so the rules
  (peers, Host, origins, bounds) are one implementation for the node, the
  registry and every later API.
- **The page is a view.** The routing page reaches NMOS through the engine
  (an AES70 method on the engine, which then uses the controller logic), not by
  calling other makers' APIs from the browser: browsers block that with CORS,
  mixed content and local-network rules. The controller logic still compiles to
  WebAssembly (no I/O), so a page can use it when a deployment allows.

### Reuse of Anyway Stream

| Need | Stream code | How |
|---|---|---|
| SDP transport files, written | `anyway-stream` SDP writer and description catalogue (`describe_server`) | a Sender's `/transportfile` and `manifest_href` serve exactly the catalogue's bytes; NMOS writes no SDP of its own |
| SDP transport files, read | `anyway-stream-proto` SDP parser | the platform parses a Receiver's `transport_file` and hands the parameters to `ReceiverPatch::fill_from_transport_file`; the model keeps the text only |
| mDNS advertisement and browse | `anyway-dns` (`Mdns`, `ServiceSpec`, `Txt`, `browse`) | `_nmos-register._tcp`, `_nmos-query._tcp`, `_nmos-node._tcp`, later `_nmos-system._tcp` and `_nmos-auth._tcp`; one responder per program |
| Unicast DNS-SD (IS-04 "Discovery", "Unicast vs. Multicast DNS-SD") | `anyway-dns` wide-area browse, today inside Stream's RAVENNA code | to be lifted into `anyway-dns` (a Stream change), then used by `anyway-control-nmos-net`; phase 2 |
| PTP time for scheduled activations | Stream's PTP status | the platform passes TAI from PTP when locked, else system time plus the TAI offset |

`anyway-control-nmos` does not depend on Stream: SDP text and parsed parameters
cross the boundary as values. `anyway-control-nmos-net` depends on `anyway-dns`
only.

## 4. The registry (phase 1)

### 4.1 Store

`registry::Registry` holds, per resource: its JSON as registered, its type, the
API version it was registered at, and two paging timestamps (created, updated),
each unique and strictly increasing per registry (IS-04 "APIs: Query
Parameters", "Pagination"). Per Node: the time of its last heartbeat. Per
resource that has any: the resources below it, so that removing a Node costs
what the Node holds and not a pass over the store for each resource.

**Two clocks.** Every call is given the time twice (`registry::Now`): TAI, for
what is shown (paging timestamps, Grains, a heartbeat's answer), and a
monotonic reading, for every interval (a Node's expiry, a subscription's
update rate and idle time). Setting the wall clock therefore removes no Node
and holds back no Grain. Paging timestamps only increase, whatever TAI does.

The store keeps JSON values, not the typed `is04` structures: a registry must
hold video, data and mux resources and attributes defined outside IS-04, which
the typed audio model does not carry.

Bounds, all fixed at start, so that nothing grows without limit:

| What | Default | Past it |
|---|---|---|
| resources | 65,536 | 503 |
| bytes of all resources (as JSON text) | 64 MiB | 503 |
| memory of all resources (their values, keys, strings and places) | 512 MiB | 503 |
| memory of one resource | 4 MiB | 413 |
| memory a request body takes once read, estimated before it is | 8 MiB (also IS-05 `PATCH` and bulk) | 413 |
| bytes of one resource | 256 KiB (a Device that lists 1,700 Senders is about 70 KiB) | 413 |
| text of a schema error in an answer | 2,048 bytes | cut |
| subscriptions | 256 | 503 |
| query parameters in one subscription | 16 | 400 |
| RQL expression | 2,048 bytes, 16 deep | 400 |
| bytes of changes waiting in one subscription for its next Grain | 1 MiB | its connections are closed |
| an attribute path in a query (a basic query's key, a path in RQL) | 256 bytes, 16 parts; split once when the query is read | 400 |
| the value a basic query compares with | 2,048 bytes | 400 |
| Grains waiting for one WebSocket connection | 64, and 4 MiB after the first | the connection is closed |
| the first Grain of a connection (the whole state it sees) | 160 MiB | the connection is closed |
| connections | 512; 64 from one address; 256 from one IPv6 /64 | 503 |
| bytes of Grains waiting for all connections | 256 MiB | the connection whose Grain would pass it is closed |
| resources removed by one `poll` | 4,096 (the Node that passes it is finished) | the rest in the next call, due at once |

A Grain counts as waiting until it has been written, not only until a
connection's task has taken it. A client that is cut connects again to a persistent subscription and is sent the whole state; a non-persistent subscription is removed when its last connection closes, so its client makes a new one (`POST /subscriptions`) and connects to that.

With a store near full, a first Grain is over 100 MiB and counts against the
256 MiB while it is written: only two clients can take it at once, and two
that never read keep the others out until their writes are given up (5 s).
Accepted for now: the peer filter decides who may connect at all.

Memory: JSON grows once it is read, and how much depends on what it is.
Ordinary resources are counted at 4.9 times their text (a Device) to 12.6
(a Receiver with BCP-004-01 Constraint Sets; 14 when it is nearly all sets),
Senders at 7.3; `{"":0}` takes about 100 times. Above about 8 times, the
512 MiB of memory are reached before the 64 MiB of text. Measured in review:
1,500 Nodes with 51,000 resources in all are counted at 364 MB, take 325 MB,
and none is refused. So what is held is counted beside the text
(`Registry::held_bytes`, an estimate from above for a 64-bit machine that
`tests/registry_memory.rs` holds against an allocator that counts), and a
body is weighed before it is read. What waits in a subscription is kept as
text, which is what it is counted as.

The last bound keeps one call short: the listener lets waiting
requests (the heartbeats of live Nodes among them) go between two calls, so a
very large Node expiring cannot make the others look dead.

### 4.2 Registration API

IS-04 Registration API (RAML) and "Behaviour: Registration".

| Request | Answer |
|---|---|
| `GET /x-nmos/`, `/x-nmos/registration/`, `/{version}/` | the lists |
| `POST /{version}/resource` | 201 new, 200 update, with `Location`; 400 for: a body that fails the schema of `{version}`; an `id` held by another type; a `version` older than the one held; a changed parent ID; a parent that is absent or of the wrong type ("Referential Integrity"); 409 with `Location` when the resource is held at another API version |
| `GET /{version}/resource/{type}/{id}` | 200, 404, 409 |
| `DELETE /{version}/resource/{type}/{id}` | 204, and every child removed at once ("Referential Integrity"); 404; 409 |
| `POST /{version}/health/nodes/{id}` | 200 `{"health": "<seconds>"}`; 404; 409 |
| `GET /{version}/health/nodes/{id}` | 200; 404; 409 |

- **Validation.** Each body is checked against the AMWA JSON schemas of the
  version in the URL (draft-04, `boon`). The four schema sets (v1.0.3, v1.1.3,
  v1.2.2, v1.3.3) are compiled into the crate under the `registry` feature.
- **Garbage collection.** A Node with no heartbeat for 12 s (configurable; the
  default of "Heartbeating") is removed with all its descendants.
  `Registry::collect(now)` does it; the program calls it on a timer.
- **Children.** Device by `node_id`; Source, Sender, Receiver by `device_id`;
  Flow by `device_id`, or by `source_id` at v1.0, where Flows have no
  `device_id`.

### 4.3 Query API

IS-04 Query API (RAML), "Behaviour: Querying", "APIs: Query Parameters",
"Upgrade Path".

- **Lists and single resources** for the six types.
- **Versions.** A request at version Q is answered with the resources
  registered at Q or later (same major), with the keys added after Q removed
  ("Upgrade Path", "Version Translations"); translated resources are not
  validated. `query.downgrade=D` adds the resources registered at D up to Q, as
  they are. A downgrade across major versions is 400. A single resource held
  below what the request can see is 409 with `Location`.
- **Basic queries.** Any attribute, `.` into objects and arrays, exact match on
  the value's text; an unknown attribute gives an empty list.
- **Paging.** `paging.since`, `paging.until`, `paging.limit` (default 10,
  maximum 100), `paging.order` (`update` or `create`), with `Link` (`next`,
  `prev`, `first`, `last`), `X-Paging-Limit`, `X-Paging-Since` and
  `X-Paging-Until`, following the examples and edge cases of "Pagination".
  Filters are applied before paging.
- **RQL** (`query.rql`): `eq`, `ne`, `gt`, `ge`, `lt`, `le`, `and`, `or`,
  `not`, `in` and `out`, bounded in depth and length (400 beyond). Anything
  else is 501, `matches` included (no regular expression engine is built in).
- **Ancestry** (`query.ancestry_id`, `_type`, `_generations`) for Sources and
  Flows, with `X-Ancestry-Generations`.
- **Subscriptions.** `POST /subscriptions` (201 new, 200 when one with the same
  attributes exists), `GET`, `GET /{id}`, `DELETE /{id}` (204 for a persistent
  one; 403 for a non-persistent one, as "Subscriptions" requires). `secure`
  true or `authorization` true is 400 until phase 7. A subscription is seen
  only at the API version it was made at.
- **WebSocket.** `ws_href` is
  `ws://<host>/x-nmos/query/{version}/subscriptions/{id}/ws`, where `<host>`
  is the `Host` of the request being answered (checked by the guard), worked
  out for each answer and never stored: one client cannot set the address
  another is sent to. On connection:
  one grain with every matching resource as a sync event (`pre` equals `post`).
  Then grains of added (`post`), removed (`pre`) and modified (both) events,
  no more often than `max_update_rate_ms`; several changes to one resource in
  that time are merged. Events are seen through the subscription's version,
  downgrade and filter: a resource that starts to match is an addition, one
  that stops is a removal. A non-persistent subscription is removed when its
  last connection closes.

### 4.4 Discovery of the registry

IS-04 "Discovery: Registered Operation". The registry program advertises
`_nmos-register._tcp` and `_nmos-query._tcp` by mDNS with `api_proto`,
`api_ver`, `api_auth` and `pri`, and the legacy `_nmos-registration._tcp`
that Nodes of v1.2 and older browse for. **Off unless `--announce` is
given**, and never on a real interface in tests.

Unicast DNS-SD advertisement is a matter of the plant's DNS server, not of the
registry program; the documentation gives the records to add.

### 4.5 What the registry is not

- Not a cluster. One process, state in memory, lost at restart (nodes register
  again on the 404 to their next heartbeat, as "Node Encounters HTTP 404 On
  Heartbeat" requires). Persistence and redundancy ("APIs: Load Balancing &
  Redundancy") are later work, and need a design of their own.
- Not secured until phase 7: plain HTTP, no authorization. Anyone who can reach
  the port can register and delete. The listener's peer filter (loopback and
  local subnets by default) is the only guard, as for AES70 today.

## 5. The Node API: gaps

| Gap | Fix | Phase |
|---|---|---|
| BCP-004-01 receiver capabilities (`constraint_sets`, caps `version`) are not modelled; `nmos-testing` IS-04-01 test_27 is "Not Implemented" | `bcp004` module: constraint sets, the audio parameter constraints of the NMOS Capabilities register, the meta attributes; a check of a Flow or an SDP's parameters against a Receiver's sets; Route fills its receivers with what they truly take | 2 |
| Only audio Sources, Flows and Receivers | video, data and mux kinds as typed resources | 6 |
| Unicast DNS-SD for finding a registry | section 3, reuse of `anyway-dns` | 2 |
| `attached_network_device` (LLDP) | the field exists; reading LLDP is the platform's, and optional in IS-04 | not planned |
| The deprecated `/target` | stays 501, as IS-04 v1.3 allows | none |
| Node API at v1.2 and older | not served; the registry translates for old clients | none |
| IS-09: use `is04.heartbeat_interval`, report a PTP domain that differs | wire `is09` in Route | 2 |

## 6. IS-05 (built; what remains)

Kept as built: staged and active parameters, constraints, immediate and
scheduled activations, bulk, `/transportfile`, `/transporttype`, for
`urn:x-nmos:transport:rtp`. Remaining, phase 2: the Receiver's second leg
(ST 2022-7) applied; unicast Senders (`rtp.ucast`) once Stream sends unicast;
`sender_id` kept across restarts; scheduled activations on PTP time.

## 7. The controller (phase 3)

Anyway Route is the controller. Logic in `anyway-control-nmos` (feature
`controller`), no I/O:

- A **mirror** of a registry: it takes Query API answers and WebSocket grains
  and holds the six resource lists, consistent after each grain; it asks for a
  new sync when a connection is lost.
- **Connection requests**: for a Sender and a Receiver, the IS-05 `PATCH`
  bodies (the Sender's transport file fetched and passed on, `sender_id` set),
  the checks before sending (transport, format, BCP-004-01 constraint sets),
  and the reading of the answers.
- Peer-to-peer: the same mirror fed from Node APIs found by `_nmos-node._tcp`.

Wiring in `anyway-control-nmos-net`: the HTTP client and the WebSocket client.
Proved with `nmos-testing` IS-04-04 and IS-05-03 (the controller suites, which
need an operator or a scripted answer to each question: UNVERIFIED which).

## 8. IS-08 audio channel mapping (phase 4)

IS-08 v1.0, Channel Mapping API. Route's matrix is already a channel map; IS-08
is a second view of it, never a second state.

- Inputs: each Receiver (and each sound-device input group); outputs: each
  Sender's Source (and each sound-device output group). `/io`, `/inputs`,
  `/outputs` with `caps`, `/map/active`, `/map/activations` (immediate and
  scheduled, on the same activation machine as IS-05).
- Built on 2026-12-22, with a controller's side and IS-09's server:
  [the design and plan](plans/nmos-is08-is09.md), which goes before this
  section where they differ (what the Inputs and Outputs are).
- Model and handler in `anyway-control-nmos` (`is08`), the map itself read and
  written through a trait the platform implements, as `api::Face` does for
  IS-05. The Device lists `urn:x-nmos:control:cm-ctrl/v1.0`.
- Proved with IS-08-01 and IS-08-02.

## 9. IS-12 and status (phase 5), IS-11 (phase 6)

- **IS-12** is JSON over WebSocket carrying the MS-05-02 class model. It sits
  beside AES70 in Control and is mapped onto the same objects the AES70 device
  serves, so one object tree has two wire forms. BCP-008-01 (receiver status)
  and BCP-008-02 (sender status) are IS-12 monitors fed from the engine's real
  states and counters. It needs its own design note before code. Proved with
  IS-12-01, BCP-008-01-01, BCP-008-02-01.
- **IS-11** constrains what a Sender may send to what a Receiver or a sink can
  take. Its main use is video and IPMX; it follows the video resource kinds.
  Proved with IS-11-01.

## 10. IS-07: no use yet

IS-07 carries events (boolean, number, string) from a data Source to
subscribers. Anyway has no producer or consumer of such events today: status
goes through BCP-008 over IS-12 (and AES70), and tally and call keys belong to
the intercom work, which is not designed. IS-07 is taken up when that work
names a use; nothing is built for it before.

## 11. Security

**Done, in every NMOS handler** (`anyway-control-nmos`, module `guard`), because
CORS alone does not stop a request: a browser sends a "simple" cross-site
`POST` without asking, and a handler that only withholds the CORS headers has
already carried it out.

- A request that can change state (any method but `GET`, `HEAD`, `OPTIONS`)
  with an `Origin` that the policy does not let write: 403, nothing done.
- A body must say `Content-Type: application/json` (415), which a browser
  sends cross-site only after a preflight; the preflight is refused for an
  origin that may not write.
- The `Host` must be an IP address, `localhost` or a listed name (403), and a
  state-changing request must have one (400): against DNS rebinding.
- A WebSocket request is checked the same way (browsers do not apply CORS to
  WebSockets).
- CORS answers are what IS-04 and IS-05 ask ("APIs: Server Side Implementation
  Notes"): three policies, listed origins only (the default, none listed),
  any origin may read and listed origins may write, and any origin may do
  both (a test bench; `nmos-testing` needs it, as it sends an `Origin` with
  every request).

**Phase 7, named, not started:**

- **BCP-003-01**: TLS 1.2 and 1.3 on every listener and client, `api_proto`
  `https`, `wss://` for subscriptions.
- **IS-10 and BCP-003-02**: the node and the registry as resource servers
  (tokens checked against the authorization server's keys, found by
  `_nmos-auth._tcp`), and as clients where they call out.
- **BCP-003-03** certificate provisioning, if a plant asks.

Until then every program says at start, and every document says, that NMOS is
plain HTTP with no authorization, and registries or nodes that require either
are skipped. The TLS and token libraries are dependency decisions for that
phase.

## 12. Proof: the AMWA testing tool

`nmos-testing` (github.com/AMWA-TV/nmos-testing), run on one machine, in a
container or a network namespace that holds only loopback, so nothing it or we
announce reaches a network. Its mock registries, mock nodes and mDNS run inside
the same namespace.

| API | Suite | Phase | Bar |
|---|---|---|---|
| Registration and Query APIs | IS-04-02 | 1 | zero Fail; each other state listed with its reason |
| Node API | IS-04-01, IS-04-03 | built; re-run in 2 | zero Fail; test_27 (BCP-004-01) passing |
| Connection API | IS-05-01, IS-05-02 | built; re-run in 2 | zero Fail, or each stated as a departure |
| Controller | IS-04-04, IS-05-03 | 3 | zero Fail |
| Channel mapping | IS-08-01, IS-08-02 | 4 | zero Fail |
| System API | IS-09-01 (serve), IS-09-02 (discovery) | 2 | zero Fail |
| IS-12, status | IS-12-01, BCP-008-01-01, BCP-008-02-01 | 5 | zero Fail |
| Stream compatibility | IS-11-01 | 6 | zero Fail |
| TLS, authorization | BCP-003-01, IS-10-01 | 7 | zero Fail |

Beside the tool, in the crates' own tests: every answer is checked against the
AMWA schemas; the AMWA examples are read and written back; each state machine
is driven with a passed-in clock through every case its specification page
lists.

What the tool cannot show: behaviour with other makers' nodes and controllers
on a real network. That is an interoperability run on the bench, recorded
apart from these tables.

## 13. Phases

| Phase | Content | Repositories |
|---|---|---|
| 1 | The registry (Registration and Query APIs, subscriptions), `anyway-control-nmos-net`, the `anyway-nmos-registry` program, IS-04-02 passing; the cross-site write guard on every NMOS handler | Control |
| 2 | Route on the shared listener and the new guard; BCP-004-01 (model, then Route's Receivers); unicast DNS-SD; IS-09; IS-05 remainders; node suites re-run | Control, Route, Stream (`anyway-dns`) |
| 3 | The controller: mirror, connection requests, Route's page using it | Control, Route |
| 4 | IS-08 | Control, Route |
| 5 | IS-12, BCP-008-01, BCP-008-02 (own design note first) | Control, Route |
| 6 | Video, data and mux resource kinds; IS-11 (with IPMX) | Control, Stream, Route |
| 7 | BCP-003-01, IS-10 and BCP-003-02 | all |

The plan of each phase is in `docs/design/plans/`.

## 14. What the first design settled, and what changes

The first design (IS-04 and IS-05, approved by the owner on 2026-12-18) is
kept. In particular:

- **One source of truth.** A node's resources are computed from the engine's
  patch each time; NMOS holds only staged parameters and pending activations.
  The registry does not change that: it holds what Nodes send it, in memory,
  and is the truth of nothing.
- **Off unless asked for.** A node serves NMOS only with `--nmos`. The registry
  is a separate program that someone starts, and it advertises itself only with
  `--announce`.
- **The node speaks IS-04 v1.3 only**, and IS-05 v1.1 and v1.2. The registry
  serves v1.0 to v1.3 because its clients are other makers' Nodes and
  controllers; that adds nothing to the node.
- **No TLS and no authorization in the first release, said plainly**; peers on
  the local subnets and loopback by default, more by an explicit prefix. The
  registry follows the same rule. TLS and IS-10 come with the secure-control
  work (phase 7).
- **CORS for listed origins only; `*` is an opt-in with a warning.** Kept, and
  made stricter (below).
- Receivers as fixed stereo output pairs, a connection made over IS-05 pinned
  to its address, a controller may set a send's group and port, IS-09 read
  only (its PTP domain reported, never applied; another system ID reported, and
  no send held for it), `/target` answers 501, the NMOS listener separate from the
  page's.
- `nmos-testing` and third-party registries and controllers are run as black
  boxes; NMOS suites are gates for 1.0, not for a beta.
- The crate with no I/O is `anyway-control-nmos`, in Anyway Control.

What changes:

| Change | Was | Why |
|---|---|---|
| A registry of our own is built | "never a registry" | the owner asked for it on 2026-12-22 (a complete NMOS implementation in Rust) |
| BCP-008-01 and BCP-008-02 (status) move from the round after the node to the IS-12 phase | with BCP-004-01 and IS-08 | both are defined as MS-05-02 monitor classes reached over IS-12; there is nothing to serve them on before IS-12 exists. BCP-004-01 and IS-08 stay where they were, ahead of it |
| A request that changes state is refused by its `Origin`, `Content-Type` and `Host`, in the handler itself; a third CORS policy (any origin reads, listed origins write) | CORS headers withheld from unlisted origins, checks left to the program | a review on 2026-12-22 found that withholding headers does not stop a "simple" cross-site `POST`; the rule had to live where every program gets it |
| Route's NMOS listener is to move into `anyway-control-nmos-net` (phase 2) | written in Route | the one-base rule of 2026-12-20: the registry needs the same bounded listener, so it is written once. It stays separate from the page's listener |

## 15. Moving to Anyway Base

Anyway Base (the repository of the crates every Anyway product shares) went
live on 2026-12-22. The NMOS model, its guard, the peer filter and the HTTP
listener are shared logic: Route serves a node with them, Control's registry
program serves a registry with them, and Stream may later. They belong in
Base, so that each product switches once.

**Two crates, not one** (the project manager's rulings of 2026-12-22). The
HTTP parts are not NMOS: reading a request head under bounds, the `Host` and
`Origin` guard, the peer filter, the pool of connections and the serving of
a page's files with `ETag`s. Route's page listener (today the `web` module of
`anyway-control-net`) needs the same parts. They become one crate of their
own in Base, `anyway-http` (the name was free on crates.io on 2026-12-22),
with one listener in a process as its goal: one accept loop and one set of
bounds, on which a program mounts the page, the NMOS APIs and the WebSocket
upgrades it serves (architecture review, R-arc-6). NMOS's own network glue
(the registry's listener, its WebSocket connections, its DNS-SD
advertisement) goes into `anyway-control-nmos` behind `net` features and
uses that crate. The OCP.1 WebSocket upgrade and the grants of AES70 stay in
Control, behind a hook of the HTTP crate.

**Order**, after this pull request merges in Control:

1. A pull request in Base with `anyway-http`, made by merging the parts of
   `anyway-control-net`'s `web.rs` with `anyway-control-nmos-net`'s `http`,
   `peer` and `guard`, with both test suites
   ([the plan](plans/base-http-crate.md)).
2. A pull request in Base that moves `anyway-control-nmos` with its history,
   its listener behind `net` features, on `anyway-http`.
3. Control's `anyway-control-net` takes `anyway-http` in place of its own
   `web.rs` parts.
4. Route: its page listener and its NMOS listener become one, on
   `anyway-http`.

Until step 4 nothing in Route changes, and phase 2's Control work (the node
listener, BCP-004-01) is kept as a branch.

A local preparation of step 2 (not pushed, and made before this ruling, so
with the HTTP parts still inside the NMOS crate) showed what the table below
says: the model builds with `alloc` only for both targets after the changes
listed, and Base's gates pass.

**What Base asks, and what it takes to meet it.**

| Base's rule | `anyway-control-nmos` today | What it takes |
|---|---|---|
| Builds with no standard library (CI builds each crate for `thumbv7em-none-eabihf` and `wasm32-unknown-unknown`) | Uses `std` throughout, though for little: `BTreeMap`, `BTreeSet`, `VecDeque`, `String`, `Duration`, `IpAddr`, `std::error::Error` | `#![no_std]` with `alloc`; `alloc::collections`, `core::time::Duration`, `core::net` (Rust 1.77 and later) and `core::error::Error` (1.81) in place of the `std` paths; `serde` and `serde_json` with `default-features = false` and `alloc`. No type in the public API changes |
| No I/O unless a feature says so | None in the model. The registry (`registry` feature) has none either, but its schema validator (`boon`) needs `std` | `registry` implies a `std` feature. A registry on a small device would need a validator with no `std`, which is not planned |
| The I/O behind a feature, not in a crate of its own that is all I/O | `anyway-control-nmos-net` is all I/O (tokio) | Its NMOS parts (`registry`, `announce`) become the module `net` of the model crate, behind the features `net`, `net-registry` and `announce`. Its HTTP parts (`http`, `peer`) and the model's `guard` go to `anyway-http`, whose no-I/O half (the head parser, the guard, the prefix arithmetic) builds with no standard library and whose listener is behind a feature |
| Nothing in Base names a crate of a product | The model depends on `serde`, `serde_json`, `sha1` and, optionally, `boon`; the listener on `tokio`, `httparse`, `tokio-tungstenite`, `futures-util`, `if-addrs` and `anyway-dns` (already in Base) | Nothing. `anyway-nmos-registry`, a program, stays in Control and depends on Base |
| One version and one release for all Base crates; caret requirements from the products | Exact pins (`=0.1.0-beta.7`) inside Control | The crates take Base's version at the move; Control and Route depend on them by caret |
| Fuzz targets for readers of network input live with the crate | `fuzz/` here: the head, the query string, RQL, a registration body | They move with the crates |

The peer filter (`peer::PeerFilter`) and Control's AES70 listener filter
(`anyway-control-net`, `peer.rs`) do the same job twice today; in
`anyway-http` they become one (`IpPrefix`, the local subnets, admission by
prefix). What `peer.rs` does with AES70's grants stays in Control.


## 16. What Route needs: a full Node, and the controller of the approved screens

Written 2026-12-22 against Route main `edfa539` and the screens the owner
approved that day (the coordination note "NMOS in Route's screens, and
saved sets"). Nothing here is built. Route is not changed before step 4 of
section 15.

### 16.1 Where Route is

An engine started with `--nmos` already is a Node: the IS-04 v1.3 Node API
and IS-05 v1.1 and v1.2 on its own port (3212), registration with failover,
the peer-to-peer advertisement, on `anyway-control-nmos` `=0.1.0-beta.7`.
Its listener is its own (`tools/anyway-route-cli/src/nmos.rs`, 1,595 lines,
and `heads.rs`): one request per connection, its own head reader, Host rule
and peer filter. The metrics listener has a second head reader and Host
rule. The device core's WebSocket listener is `anyway-control-net`'s. Route
has no controller side at all: it reads no registry and patches no other
maker's device.

### 16.2 Onto `anyway-http`

| # | Change | Note |
|---|---|---|
| 1 | The NMOS listener's head reader, guard, peer filter and seats become `anyway-http`'s (`head`, `guard`, `peers`, `seats`, `io`); `heads.rs`'s NMOS half and the listener loop of `nmos.rs` go | Route's cases (`heads.rs` tests, the `nmos_head` fuzz target) move to `anyway-http` first, so nothing Route refuses today is let in |
| 2 | **The Host rule gets stricter.** Route serves any IPv4 or IPv6 literal; `anyway-http` serves only private, link-local and loopback literals, `.local` names and `localhost` | The engine must list its `--interface` address when it is a routable one, and the computer's name, as it lists the name today. A plant on public addresses would otherwise get 403 from its own Node |
| 3 | `--nmos-allow-origin *` becomes `Cors::Any`; a list becomes `Cors::Listed` | Unchanged for the user |
| 4 | Keep-alive: `io::read_request` serves several requests on a connection; Route closes after one | Fewer connections from a registry or a controller that polls. The per-address seats bound it |
| 5 | The metrics listener takes the same reader and Host rule | Its Host rule (loopback and private only) is already the strict one |
| 6 | `IpPrefix` comes from `anyway-http::prefix`, not `anyway_control_net::device` | A rename |
| 7 | Answers are offered to the socket in pieces of at most 64 KiB (`Pieces`, found on Windows in the registry) | Route's largest answer is small, but the rule is the listener's, not the handler's |
| 8 | One listener for the process (architecture review R-arc-6): NMOS, metrics, the page's files and the device core's WebSocket on one port, by path | Needs mounts in `anyway-http`, which do not exist yet. Until then Route keeps its ports and only shares the rules |

Needs first: `anyway-http` published once by hand; `anyway-control-nmos`
moved to Base on it (section 15, step 2) and released; Control's net crate
on it (step 3).

### 16.3 A full Node: what is missing

| Gap | What it takes | From |
|---|---|---|
| Receiver capabilities (BCP-004-01) | Each Receiver's constraint sets from what the engine can take: media types L16 and L24, the rates of the sound device, channel counts, packet times | `bcp004` (phase 2, on the branch `feat/nmos-phase2`) |
| Node API v1.0 to v1.2 | Not served: the Node speaks IS-04 v1.3 only (sections 5 and 14). "By translation" would not be truthful for a Node: a Sender of ours that has no SDP yet has `manifest_href` null, which v1.3 allows and v1.0 to v1.2 do not, so such a Sender would have to be left out of the older versions, and a controller there would see a Node with Senders missing. A v1.2 controller reads our Node through a registry: ours passes such a Sender on, translated, as IS-04 allows a Query API to | None |
| Unicast DNS-SD for registries | `--dns-server` and `--dns-domain` used to find `_nmos-register._tcp` | `anyway-dns` |
| Staged parameters kept across a restart | In the patch file's folder, not in the patch | Route |
| The second leg applied | An IS-05 activation sets the second path of a subscription | Route, with ST 2022-7 |
| IS-08 | The engine's output map as IS-08 outputs, so another maker's controller routes per channel, not per pair | Phase 4 |
| Status (BCP-008-01, IS-12) | Each Receiver and Sender says whether it plays | Phase 5 |
| System parameters (IS-09) | The model is there (`is09`); the engine does not read them | Route |
| TLS and authorization (BCP-003, IS-10) | Not before the security design (section 11) | Later |
| The AMWA tool's Node suites (IS-04-01, IS-05-01, IS-05-02) run against an engine | In a network namespace, as the registry's suite is | Section 12 |

### 16.4 The controller, screen by screen

Route's engine becomes the controller; the page only draws what the engine
holds. Each row names what the approved screens ask and what must exist.

| The screen | The engine needs | Control must give |
|---|---|---|
| **Look, but don't announce.** Looking is on by default; "Show this engine" is off until turned on | Two switches where there is one flag. Looking: browse `_nmos-query._tcp`, `_nmos-register._tcp` and `_nmos-node._tcp`, read, announce nothing, serve nothing. Showing: today's `--nmos`, turned on and off while the engine runs (listener, registration and advertisement start and stop without a restart), and kept in the engine's settings | The mirror (phase 3): a Query API client with the WebSocket subscription, and peer-to-peer reads of Node APIs, bounded as the registry is (bytes and counts) |
| **The registry block**, one select in one column: Automatic, At an address, Run one here, None | Automatic: the best priority found, then peer to peer. The states "Standing by", "Not used" with its reason, two at one priority (read both, join by ID, one WARN), engines on different registries (one WARN) | The mirror reads several registries at once and says which resource came from which |
| **Run one here** | The engine hosts `registry::Registry` behind its own listener and announces it at priority 99; asks first when one is found already | Phase 1 (built). The listener glue is `anyway-control-nmos`'s `net-registry` feature after step 2 |
| **When the registry is lost** | Routes play on; one WARN; a device that leaves is struck through at once and goes after 60 s unless it has a route | The mirror keeps what it last read, marked stale, and says when each resource was last seen |
| **One list, one matrix**: an NMOS Device is a device; the same device found two ways is shown once | The six matching rules (node ID from the device ID, the SDP's `o=`, a hardware address, one address with one Node, and the two that stay uncertain), the "Same device?" answer kept by the engine | `IdScheme::from_device_id` (there); Sender SDPs through the mirror, fetched under the same bounds as Route's `manifest_href` rule (`http://` and an address, no name looked up) |
| **A click**: one IS-05 `PATCH`, then `/active` read; the crossing shows what `/active` says | An IS-05 client per device with a time limit; the asked, refused and "accepted, not done" states; the refusal words by status (400, 423, 401 and 403, 404, 5xx, no answer) | An IS-05 client in the model: the requests built and the answers read with no I/O, as `registration::Registrar` is |
| **Grey**: connected, sound not reported | A third state beside playing and not: on by `/active`, with no status. Only our own engines and, later, BCP-008 devices turn it black or red | Nothing until phase 5 |
| **`ALL`**: one column for a Receiver that takes a whole stream | A receive in the engine's model that has no channel map. The crossing is on the stream's row | Nothing new: a Receiver without IS-08 |
| **What cannot be patched** is shaded with a dot, with the reason in words | For each send and Receiver, `bcp004::evaluate`, shaded only when every enabled set fails; the words from the first failure (media type, rate, channels, depth, packet time, transport); "Try anyway" in the trace only | `bcp004` (branch `feat/nmos-phase2`): `evaluate` gives a `Verdict` (satisfied, not evaluated, not satisfied). `NotSatisfied` says neither which parameter failed in the nearest set nor whether a disabled set would fit: both must be added for the words |
| **Hold and Take** | Held changes live in the page, never staged on a device. Take sends one bulk request per device with one absolute TAI time, to devices locked to PTP; a receive that changed since it was held is left and listed; the result lists what was not done first | The bulk request and a scheduled absolute activation in the IS-05 client. The lead time must exceed the slowest device's answer: to be measured, not chosen |
| **Changed by another controller** | The matrix follows and never changes it back; one line in Events | The mirror's change events carry the resource before and after |
| **Kept locations** | The engine keeps a location by NMOS ID for a device that cannot keep one | Nothing |
| **Large systems**: 300 devices | The list goes to the page in pages, then as changes; the page draws only what is seen | The mirror's bounds sized for it: 300 devices with 8 sends and 8 receives each are 300 Nodes, 300 Devices, 2,400 Senders, Sources and Flows each, and 2,400 Receivers |
| **IS-08 columns** | Find a free Receiver, connect, then map; undo the connection when the map is refused | An IS-08 client. Phase 4 plans only the node side |

### 16.5 Order

1. Section 15, steps 1 to 3 (`anyway-http`, the NMOS crate in Base, Control
   on it).
2. Route onto `anyway-http` (16.2, rows 1 to 7): no new behaviour but the
   stricter Host rule.
3. "Show this engine" as a setting changed while running; looking split
   from it. Still no controller: looking reads and shows a list.
4. The mirror and the IS-05 client in Control (phase 3), then the screens'
   steps 1 to 4 in their own order.
5. The Node's gaps (16.3) beside it: BCP-004-01 first, since "cannot" needs
   the same code on both sides.

Not known, and not to be guessed: how real devices of other makers behave
(none has been tried), and whether they honour a scheduled bulk change
across several Receivers.
