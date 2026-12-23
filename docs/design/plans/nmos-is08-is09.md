<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
<!-- Copyright (C) 2026 Chase Fiore -->

# NMOS IS-08 and IS-09: design and plan

Phase 4 of [the NMOS design](../nmos.md) (section 8), and the IS-09 part of
phase 2. Written 2026-12-22. Read for it: IS-08 v1.0.1 (repository at
`b433d60`; its API and schemas are those of the tag `v1.0.1`) and IS-09
v1.0.0 (at `fe6bc59`; those of the tag `v1.0.0`). They are cited by page and
heading.

## 1. The channel-mapping model (`is08`, no I/O)

| Type | Holds |
|---|---|
| `Io` | the Inputs and Outputs by identifier (properties, channels, caps; an Input's parent, an Output's Source ID), and the active map |
| `Entry` | what one Output channel carries: an Input's channel, or nothing |
| `Action` | the entries an activation changes, and no others |
| `check` | whether an action fits an `Io`: every Output, channel and Input exists; `routable_inputs`; `reordering`; `block_size` |
| `ChannelMapping` | the request handler: the pending scheduled activations, the last activation. **Nothing else** |

- **The map is never kept by the handler.** It asks its platform for the
  `Io` at each request (`MapFace::io`), so what AES70 or the page changed is
  shown at once ("Interaction with Other Protocols").
- **A write is one call**, `MapFace::apply(&Action)`: the platform takes all
  of it or none.
- Order of an activation: the body reads (400); an Output it names is not
  named by a pending activation (423, for an immediate one too); it fits
  (400); then it is applied (200) or kept (202). A scheduled one is checked
  again when it is due, against what the device is then; if it no longer
  fits it is dropped, and the platform is told why (IS-08 has no way to tell
  the client).
- The checks look at each Output named, as it would be after the action:
  "Input Constraints" speaks of the mapping, not of the request.
- Activation identifiers are name-based UUIDs under a seed of the run, so
  none is used twice.
- Bounds: 64 pending activations (503 past it); the listener bounds the
  body. An action can name no more entries than the device has channels.
- One API instance per Node, no `<api selector>`.
- The published schemas of the `action` have a slip (`"action:"`), so they
  check nothing inside it. We check it as the schemas mean it.

## 2. Anyway Route's patch as a channel map

Two halves that never cross: streams go to the card's outputs, and the
card's inputs go to sends.

| IS-08 | Route | Identifier | Why |
|---|---|---|---|
| Output, one per pair of card outputs | the pair of an IS-04 Receiver ("Out 1-2") | `out-<first output>` | A lock (423) holds one Output: a scheduled change on one pair must not hold up the rest. `sourceid` null |
| Output, one per send | the send's inputs, in the order of its channels | `send-<uid>` | `sourceid` is the IS-04 Source of the send |
| Input, one per stream the patch receives | a stream's channels | `stream-` and a name-based UUID of its origin address, session number and session name | Two devices may send one session name, and a saved map must never play the other. When only the session number is new, the old identifier still stands for the stream (`MapFace::renamed`). `parent` is the lowest Receiver that plays it, else null |
| Input `card` | the card's inputs | `card` | parent null |

- `routable_inputs`: a card output takes any stream, or nothing; a send
  takes `card` only, and not nothing (a send's channel always has an input).
- **The way back**: entries of card outputs become the lines of a Take
  (`RouteLine`: output, stream name, channel); entries of sends become the
  sends' source lists. Both go in **one edit of the patch**: one save, one
  endpoints notice, the history lines of a Take, made "via NMOS". It is
  the code a click and Hold and Take run (`Patch::with_routes`).
- **A stream with no route left.** By the page's rule its subscription goes.
  An IS-08 controller that cleared a route could then never set it again,
  since the Input would be gone. So the NMOS layer keeps, in memory, the
  streams it has shown and that are no longer in the patch (name, last
  description, channel count; at most 32, the oldest out first), and shows them as
  Inputs. That is a list of what can be chosen, not of what is routed: the
  map is still only the patch. After a restart they are gone.
- A subscription turned off plays nothing: its outputs show null. Routing a
  channel of it turns it on, as a click does.
- **IS-04 versions**: a changed map bumps the Device, and the Source of each
  send changed ("Interoperability: NMOS IS-04", "Version Increments"),
  whoever changed it.
- What IS-05 says stays true: a Receiver *is* its pair of outputs. A pair
  that IS-08 leaves on another stream shows that stream in `/active`.

## 3. The client: other makers' devices, column by column (`is08::client`)

No I/O, as the IS-05 client: it gives the call to make and is given the
answer.

- **Reading**: `/io` and `/map/active`, under bounds (1,024 Inputs or
  Outputs, 4,096 channels in all; labels cut to 128 characters, control
  characters removed). An answer that breaks them is refused whole.
- **Columns**: one per channel of each Output that does not feed one of the
  device's own Senders. An Output whose Receiver Inputs cannot reorder, or
  move in blocks, gives none: the device's Receivers are then drawn `ALL`.
- **A click**: a Receiver already on that stream, else a free one
  (`master_enable` false, no output routed from its Input); connect it
  (IS-05, the phase 3 client); read `/io` again, since the channels follow
  the stream; map; read `/map/active`. The crossing shows what that says. If
  the map is refused, a Receiver connected for this click is turned off
  again. No Receiver free: "no free receiver: 2 of 2 in use".
- Refusals in the screens' words, by status, as for IS-05.
- **Not known**: how other makers' devices behave. None has been tried.

## 4. IS-09

**Serving it** (`is09::SystemApi`, in the registry program): `/global` at
`/x-nmos/system/v1.0/`, read only, from a file the operator writes
(`--system FILE`), advertised as `_nmos-system._tcp` with `--announce`.
Without the file it is not served: a system's ID must be made once and kept
("Overview", "System ID"), and the registry keeps nothing on disk. A file
with no `version` takes the time it was last changed, so a restart is not a
new configuration.

**Reading it** (Route, with `--nmos`): once at start, as "Behaviour: Node
Start-Up" describes.

| It says | Route |
|---|---|
| `is04.heartbeat_interval` | uses it, for the registration only; an alert above 60 s. No call is waited for longer than 5 s, and a registry that forgets the Node in between (404) is sent a heartbeat every 5 s from then on |
| `ptp.domain_number` | says so in the history when it differs. Never applied |
| `ptp.announce_receipt_timeout` | nothing |
| `syslog`, `syslogv2` | nothing: Route sends no syslog |
| another system `id` than last time | says so. Sends are not turned off (below) |

The first design (its question Q13) held the sends when the system's ID had
changed. That is dropped: a System API is found by multicast DNS with no
proof of who runs it, so any host could silence an engine. Nothing read here
changes what a person has set: not the domain, not the registry given, not a
send.

## 5. Tasks

| # | Task | Where | Proof |
|---|---|---|---|
| 1 | Model, `check`, reading and writing | `is08/{mod,model}.rs` | unit tests, AMWA schemas and examples |
| 2 | Handler and activations | `is08/server.rs` | unit tests of each response; schemas |
| 3 | Client | `is08/client.rs` | against task 2 as the device |
| 4 | System API | `is09.rs`, the registry program | unit tests; IS-09-01 |
| 5 | Fuzz targets: a request to the Channel Mapping API, a device's answers | `fuzz/` | short runs |
| 6 | Route: the map from and to the patch, one edit | `anyway-route-core` `nmos/mapping.rs`, `core.rs` | unit tests; random maps equal the page's clicks |
| 7 | Route: served, scheduled, IS-09 read | `anyway-route-cli` | loopback; IS-08-01, IS-08-02, IS-09-02 |
