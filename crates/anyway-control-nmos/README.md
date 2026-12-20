# anyway-control-nmos

The AMWA NMOS data model in Rust, with no I/O: no sockets, no threads, no
clock and no random source. Times are passed in (TAI), random bytes are
passed in, and answers come back as values.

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
- **IS-09 v1.0**, the read side: the System API's `/global` resource, the
  heartbeat interval, a PTP domain that differs (reported, never applied),
  and whether the node is in the system it was in before.
- **The Node API and the Connection API** as a request handler
  (`api::Api`): a parsed request in, a response out. Every path of IS-04
  v1.3's Node API and IS-05's `/single` and `/bulk`, with and without a
  trailing slash, 404 and 405 with `Allow`, error bodies, CORS for listed
  origins only, preflights, `/transportfile` and `/transporttype`. The
  program's face checks and applies changes through a trait (`api::Face`);
  activations fill the IS-04 subscriptions.
- **Registration** (`registration::Registrar`): IS-04 "Behaviour:
  Registration" as a state machine, driven by the answers and the time the
  caller passes in. Registration in order, heartbeats, the 200, 400, 404,
  409 and 5xx cases, failover with a heartbeat first, exponential backoff,
  unregistration children first; registries picked from their TXT records.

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

- No sockets: the HTTP listener and client, DNS-SD and timers belong to
  the program that serves the node (for Anyway, Anyway Route), as do the
  peer, Host and size checks on requests. This crate gives it the
  resources, the answers and the rules.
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
- A `409` from a registry (it holds the Node at another API version) is
  not answered by unregistering at that version, as IS-04 asks: this crate
  speaks v1.3 only, so the registrar moves on to the next registry. The
  program should say so in its history.
- When an immediate activation fails in the face, the answer is the
  face's error (a 500 is what IS-05 allows for a failure caused by
  activation) and the patch stays staged: IS-05 stages before it
  activates. Checks that can refuse beforehand belong in the face's
  `check_sender` and `check_receiver`, which leave staged unchanged.
- IS-04 v1.2 and older, IS-05 v1.0, BCP-004-01 receiver capabilities,
  IS-08, IS-10, IS-12: not yet.

## Rust versions

The library builds with Rust 1.85 (its `rust-version`, that of `sha1`
0.11). The tests need Rust 1.88: the schema validator `boon`, a
dev-dependency, brings `icu_normalizer` 2.4, which declares 1.88.

## Tests

Every resource and response the crate writes is checked against the AMWA
JSON schemas (IS-04 v1.3.3, IS-05 v1.1.2 and v1.2.0, IS-09 v1.0.0), and the
AMWA examples read and write back unchanged. The schemas and examples are
copied into `tests/fixtures/amwa` under their own licence (Apache-2.0, with
the AMWA NOTICE kept; addresses in the examples were changed, see the
README there). They are not part of the published package.
