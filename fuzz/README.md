<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
<!-- Copyright (C) 2026 Chase Fiore -->

# Fuzz targets

[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) (libFuzzer) targets
for everything in Anyway Control that reads bytes or text from outside: a
controller's or a device's OCP.1, a browser's HTTP head and WebSocket
frames, data a device stores and serves, DNS-SD answers, JSON from a
page or a command line, and what the NMOS registry and controller
read from the network. A workspace of its own, not published. It uses the crates'
public API, and for the web listener the two hidden functions of
`anyway-control-net`'s feature `fuzzing` (the listener's routing and its
connection handling have no other way in).

## Run

```sh
rustup toolchain install nightly --profile minimal
cargo install cargo-fuzz --locked
cd fuzz
cargo +nightly fuzz build                       # every target
cargo +nightly fuzz run ocp1_pdu -- -max_total_time=60
```

`cargo fuzz run` adds what it finds to `corpus/<target>/`; to keep the
checked-in seeds as they are, name a scratch directory first:
`cargo +nightly fuzz run ocp1_pdu /some/scratch/ocp1_pdu corpus/ocp1_pdu`.
Nothing here touches the network: inputs are bytes in memory, and the web
connection runs over an in-memory pipe. CI runs each target for 10 s on a
pull request and 60 s on `main` (job "Fuzz targets"). The workflow "Fuzz nightly"
(`.github/workflows/fuzz-nightly.yml`) runs each target for 5 minutes
every night, one job per target; the corpus is carried between nights in
the Actions cache (`fuzz-corpus-<target>-*`). In both a crash fails the
job and is reported by the target's name only: the log and the artifacts
of a public repository are public, so the crashing input is neither
printed nor kept. Run the target at the same commit on a machine of your
own to find it again. `scripts/check.sh` also checks that the targets
still build (`cargo check` in `fuzz/`).

## Targets

Each must never panic, overflow, hang or allocate without bound.

| Target | Entry point | What must hold |
| --- | --- | --- |
| `ocp1_pdu` | `ocp1::decode_pdu`; `ocp1::Framer` fed the bytes in chunks | a PDU that decodes is written (`encode_pdu`) and read back equal; the framer holds only what it was given, at most one PDU's limit, and returns no PDU past it; after an error it is dead and empty |
| `ocp1_value` | `ocp1::decode_value` and `skip_value` for the type of any property or method parameter of any class of the model; `PropertyChangedRaw::parse` | `skip_value` agrees with `decode_value` on whether and how far the value reads; a value that is written (`encode_value`) reads back to the same bytes |
| `shapes` | The layouts of the Take, the sets, the place, the checks, the report and the clocks heard (`anyway_control_face::wire`); `check_take`, `check_set` | What reads is written again and reads back to the same bytes; a good set is good again once kept |
| `device_session` | `Device::receive`, `transmit`, `handle_timeout` on a device with the face's objects and two controls, fed a script of chunks from one session | what the device sends frames and decodes; one session's output stays bounded; a second, quiet session is still answered `GetOcaVersion` (OK, or Locked while the first holds a lock on the device manager) |
| `controller_session` | `client::Connection::receive` with a `Mirror` watching everything, fed a script of chunks as the device's bytes | the mirror holds no more objects than its limit; events and bytes to send stay bounded |
| `web_head` | `net::web`'s routing of a whole request head (Host, Origin, upgrade headers, file routes), with three option bits; `normalise_origin`, `OriginList::insert` | the answer is a status the listener knows; an upgrade only for a GET; a normalised origin is its own normal form |
| `web_connection` | one connection to the web listener over an in-memory pipe: head, answer or WebSocket handshake, then frames read through `WsStream` | it ends; no more bytes are read from the WebSocket than were sent |
| `secure_web` | the secure transport inside a WebSocket, from after the upgrade: frames, or bytes made into frames, through the wait for the first message and the TLS handshake | it ends within its deadlines; what it answers is bounded; nothing made up is a session |
| `stored_data` | `face::adaptation::parse`, `parse_send`, `asks_unicast`, `write`; `device::firmware::ImageHeader::parse` | what parses is written and parses to the same; what `write` makes from any text parses |
| `discovery` | `discovery::Txt::parse`, `Seen`, `DeviceTable::seen` and `lost`, `Transport::from_service_type`, `instance_name`, `numbered_instance` | the table never passes its limits and is empty once every way is lost; a TXT record reads back the same; an instance name fits a DNS label |
| `json` | `client::json::parse`, `json::value::from_json` as the type of any property of any class | a value that reads is written (`to_json`) and reads back to the same text |
| `http_head` | `nmos-net`'s `http::parse_head`: a request head as a peer sends it | the body length is within the bound; there is one `Host` |
| `registry_query` | the NMOS registry's Query API given a query string, whole: basic queries, paging, downgrade, ancestry, RQL | the status is 200, 400, 409 or 501; a `Link` header holds nothing that ends its URL |
| `registry_rql` | an RQL expression, in a query and in a subscription | the status |
| `registration` | any bytes as the body of `POST /resource`, at v1.0 to v1.3 | the status; an error answer is at most 8 KiB; the resource bound holds |
| `nmos_link` | the controller's `link::check`, `check_ws`, `control_of`, `manifest_link`, `sdp_legs`: a link or a resource from a registry or a device | a link used is one host's address and a target that can stand in a request; never this machine by a stranger's word; nothing past the peer filter |
| `nmos_sources` | `controller::sources::Sources` against hostile registries and Nodes: any answers, pages, Grains and ends, in any order | what is held stays in its bounds; the changes told add up to the list; only a live source confirms; one found registry is read at a time; it never spins |
| `nmos_announced` | `controller::announced::Announced`: any order of announcements, goodbyes and forged ones | what answered in the last two minutes stays listed, and is not said to be unusable |
| `nmos_take` | `controller::take::Take` against hostile devices, while Receivers and Senders change in the list | nothing is sent to a device that has not just said who it is, nor for what is another by then, nor late; "active" only when the device's last `/active` shows it, by a second reading; it always ends |
| `ncp_message` | IS-12 messages to a device model with a Receiver and a Sender monitor, from one session of each access | each is answered once, first, with a message IS-12 knows; the answer is bounded; a session that may only read changes nothing |
| `channel_mapping` | IS-08 requests: any text as an activation's body, any path | the status; a refused request changes nothing; a map made meets every constraint; pending activations stay bounded |
| `channel_map_device` | another maker's IS-08 answers: `/io`, `/map/active`, a refusal | what is kept is bounded and cleaned; a click on any column ends |

The DNS wire format itself is `anyway-dns`'s, a crate of the Anyway Stream
repository, fuzzed there (`dns_wire`, `dns_message`). Pairing, key changes
and the store of approved peers are `anyway-trust`'s, a crate of Anyway Base,
fuzzed there. WebSocket framing is
tungstenite's; `web_connection` runs it as this crate configures it.

## Seeds

`corpus/<target>/` holds seeds with documentation addresses and made-up
names; no capture of a real network is used. Those of the first nine
targets are written by the crates' own writers; to make them again:
`cargo +nightly run --example make_seeds -- corpus`. Those of the
NMOS targets are written by hand, or are what a run found, cut down.
