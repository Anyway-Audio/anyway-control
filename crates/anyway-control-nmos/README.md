# anyway-control-nmos

The AMWA NMOS data model in Rust, with no I/O: no sockets, no threads, no
clock and no random source. Times are passed in (TAI), random bytes are
passed in, and answers come back as values. One feature is the exception:
`is12-net`, off by default, holds IS-12's WebSocket sessions.

- **IS-04 v1.3** (tag v1.3.3): the Node, Device, Source, Flow, Sender and
  Receiver resources, read and written as exactly the JSON of the AMWA
  schemas; the Registration API's request body. Sources, Flows and
  Receivers are the audio kinds (`urn:x-nmos:format:audio`, raw audio
  Flows).
- **Versions and IDs**: TAI `<seconds>:<nanoseconds>` strings
  (`TaiTime`), versions that only increase (`TaiTime::next_version`),
  UUIDs in the schemas' form, version 4 from bytes the caller gives and
  version 5 (name-based) for every ID derived from a node ID
  (`IdScheme`).
- **IS-05 v1.1 and v1.2**, RTP: staged and active parameters, the `PATCH`
  bodies, transport files, `auto` resolution by the schemas' defaults,
  constraints, activation (immediate, scheduled absolute, scheduled
  relative, cancel) as a state machine (`is05::Connection`), and bulk.
  The RTP schemas of the two versions are the same, so one set of types
  serves both.
- **BCP-002-01** group hints and **BCP-002-02** asset tags.
- **IS-08 v1.0** (`is08`): the Channel Mapping API as a request handler,
  with immediate and scheduled activations and every constraint checked. It
  keeps no map: the program's face gives the device as it is and takes each
  change whole (`is08::MapFace`). And a controller's side
  (`is08::client`): another maker's device read under bounds, its
  per-channel columns, and what one click on them takes.
- **IS-09 v1.0** (`is09`): the System API's `/global` resource, served
  (`is09::handle`) and read once at start (`is09::Reader`): the heartbeat
  interval, a PTP domain that differs (reported, never applied), and
  whether the node is in the system it was in before.
- **The Node API and the Connection API** as a request handler
  (`api::Api`): a parsed request in, a response out. Every path of IS-04
  v1.3's Node API and IS-05's `/single` and `/bulk`, with and without a
  trailing slash, 404 and 405 with `Allow`, error bodies, CORS for listed
  origins only, preflights, `/transportfile` and `/transporttype`. The
  program's face checks and applies changes through a trait (`api::Face`);
  activations fill the IS-04 subscriptions (a Sender names its Receiver
  there only while it is active and unicast, as IS-04 asks).
- **Registration** (`registration::Registrar`): IS-04 "Behaviour:
  Registration" as a state machine, driven by the answers and the time the
  caller passes in. Registration in order, heartbeats, the 200, 400, 404,
  409 and 5xx cases, failover with a heartbeat first, exponential backoff,
  unregistration children first; registries picked from their TXT records.
  On a 409 the resource is unregistered at the API version the registry's
  `Location` names, then registered again: hand that header over with
  `Registrar::answer_at`. With `Registrar::answer`, which has no place for
  it, a 409 counts as a failure of that registry.

- **A controller's mirror** (feature `controller`,
  `controller::mirror::Mirror`): a copy of what a registry's Query API,
  or one Node's Node API, holds, kept current by subscriptions or by
  reading it again, and said to be stale when it is not, with how old
  what it holds may be (`Mirror::as_of`). No I/O: it
  gives out the calls to make and is given their answers. Everything a
  source sends is bounded (`controller::mirror::Config`).

- **A controller's connections** (feature `controller`,
  `controller::connect` and `controller::take`): the IS-05 client with
  no I/O. A change is done only when the device's own `/active` shows
  it; refused, no answer and "accepted, not done" are said for each
  Receiver; several changes on several devices are taken at one TAI
  time, and the result says how many of how many. A change carries
  the Sender as the person saw it and is not sent when that Sender
  has since become another ("Changed meanwhile: was X, is now Y").

- **An IS-04 registry** (feature `registry`, `registry::Registry`): the
  Registration API and the Query API of v1.0 to v1.3 as a request handler,
  still with no I/O. Registrations are checked against the AMWA schemas of
  the version asked (compiled in) and for referential integrity; a resource
  held at another version answers 409; Nodes whose heartbeats stop are
  removed with all that is theirs. Queries: resources of other versions
  translated ("Upgrade Path"), `query.downgrade`, basic queries, RQL
  (`and`, `or`, `not`, `eq`, `ne`, `gt`, `ge`, `lt`, `le`, `in`, `out`),
  ancestry queries, and paging as IS-04 "APIs: Query Parameters" gives it.
  Subscriptions and their data Grains (sync, added, removed, modified,
  merged within `max_update_rate_ms`) for the WebSocket connections that
  the program holds. `anyway-control-nmos-net` gives it sockets.
- **IS-12 v1.0 and BCP-008-01/-02** (feature `is12`, `ncp`): the MS-05-02
  device model with a status monitor for each Receiver and Sender, and the
  JSON messages of the control protocol. The program gives readings; what it
  says is not measured is never shown as healthy. Feature `is12-net` adds
  the sessions over WebSocket (`ncp::net`), the crate's only I/O (tokio): at
  most 16, 4 from one address; one that does not read (64 messages or 4 MiB
  waiting, 12 MiB for all together) or answers no ping is closed.
- **A guard on every request** (`guard`): a request that can change state
  is refused when a browser sent it for a page that may not write (its
  `Origin`), when its body is not `application/json`, or when its `Host` is
  not an IP address, `localhost` or a listed name. `api::Api` and the
  registry apply it themselves: pass them the `Host`, `Origin` and
  `Content-Type` headers (`api::Request`). So do `is08::ChannelMapping`
  and `is09::handle`.
- **Bodies are weighed before they are read**: a request whose JSON would
  take more than 8 MiB of memory is answered 413.

It is a beta, the model for Anyway Route's NMOS node; first on crates.io at
`0.1.0-beta.1`. Licensed
AGPL-3.0-or-later, as the rest of Anyway Control.

## Example

```rust
use anyway_control_nmos::is05::{
    ActivationMode, Connection, Constraints, SenderLeg, SenderPatch, SenderStaged, Staging,
};
use anyway_control_nmos::TaiTime;

let interface = "192.0.2.10".parse().unwrap();
let staged = SenderStaged {
    receiver_id: None,
    master_enable: true,
    transport_params: vec![SenderLeg::default()],
};
let mut sender = Connection::new(staged, Constraints::rtp_sender(&[&[interface]])).unwrap();

// A controller schedules a change two seconds after its request.
let patch: SenderPatch = serde_json::from_str(
    r#"{"master_enable": false,
        "activation": {"mode": "activate_scheduled_relative", "requested_time": "2:0"}}"#,
)
.unwrap();
let now = TaiTime::new(1_800_000_000, 0).unwrap();
let Staging::Scheduled(pending) = sender.patch(&patch, now).unwrap() else { panic!() };
assert_eq!(pending.mode, ActivationMode::ScheduledRelative);
assert_eq!(pending.activation_time, TaiTime::new(1_800_000_002, 0).unwrap());

// Locked until then: another change is refused with 423.
assert_eq!(sender.patch(&SenderPatch::default(), now).unwrap_err().code, 423);

// The caller's timer, on TAI time, takes the activation when it is due.
assert!(sender.take_due(now).is_none());
let (params, _) = sender.take_due(pending.activation_time).unwrap();
assert!(!params.master_enable);
assert!(!sender.locked());
```

## What it does not do

- No sockets, but for IS-12's sessions (feature `is12-net`): the HTTP
  listener and client, DNS-SD and timers belong to the program that serves
  the node (for Anyway, Anyway Route), as do the check of the peer and the
  limit on a request's length. This crate gives it the resources, the
  answers and the rules.
- The registry keeps its state in memory, is one instance (no peering with
  another registry), and has no TLS and no authorization. Unknown RQL
  operators answer 501.
- No SDP parser. A Receiver's transport file is held as text; the caller
  reads it and hands the parameters it found to
  `ReceiverPatch::fill_from_transport_file`.
- Audio only for Sources, Flows and Receivers; RTP only for IS-05.
- Constraints with a `pattern` are refused when a `Connection` is made (no
  regular expression engine here), except `is05::MULTICAST_GROUP_PATTERN`,
  the `destination_ip` of a multicast-only Sender
  (`Constraints::rtp_mcast_sender`), which is checked by hand as
  `is05::sendable_group`; the face's other checks go in
  `Connection::patch_with` (or `api::Face`).
- The deprecated IS-04 `/target` answers 501, as v1.3 allows.
- When an immediate activation fails in the face, the answer is the
  face's error (a 500 is what IS-05 allows for a failure caused by
  activation) and the patch stays staged: IS-05 stages before it
  activates. Checks that can refuse beforehand belong in the face's
  `check_sender` and `check_receiver`, which leave staged unchanged.
- IS-04 v1.2 and older for a Node (the registry serves them), IS-05
  v1.0, IS-10: not yet.
- BCP-004-01 (`bcp004`): a verdict is "satisfied" only when every
  constraint of a set was evaluated, and "not satisfied" only when one
  was evaluated and failed. A constraint on a parameter the crate has no
  name for, an unknown keyword or a malformed value gives "unknown",
  with what was not evaluated. The caller gives the stream's parameters
  (`StreamParams`); the crate does not read an SDP for them.

## Rust version

Rust 1.95, the workspace's `rust-version` (every Anyway repository uses
the same one). `scripts/msrv.sh` checks the crate on 1.95.0. The tests
build on it too.

## Tests

Every resource and response the crate writes is checked against the AMWA
JSON schemas (IS-04 v1.3.3, IS-05 v1.1.2 and v1.2.0, IS-08 v1.0.1, IS-09
v1.0.0, IS-12 v1.0.1), and the AMWA examples of IS-04, IS-05 and IS-09
read and write back unchanged. The schemas and examples are
copied into `tests/fixtures/amwa` under their own licence (Apache-2.0, with
the AMWA NOTICE kept; addresses in the examples were changed, see the
README there). They are not part of the published package.

Two sets are the exception: they are in `schemas/`, unchanged, each with
AMWA's LICENSE and NOTICE, and are part of the published package. The IS-04
schemas (v1.0.3, v1.1.3, v1.2.2, v1.3.3), with which the registry checks
registrations; and the class and datatype descriptors of MS-05-02 and of the
monitoring feature set, which the IS-12 device model shows. They are
Apache-2.0; the rest of the crate is AGPL-3.0-or-later, so the package's
licence is `AGPL-3.0-or-later AND Apache-2.0`.
