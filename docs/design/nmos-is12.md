<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
<!-- Copyright (C) 2026 Chase Fiore -->

# IS-12 and BCP-008: status monitoring

How an Anyway device tells any NMOS controller whether each of its
Receivers and Senders works. Written 2026-12-22. The model and the
messages are `anyway-control-nmos`'s module `ncp` (feature `is12`, no
I/O); the WebSocket is
`ncp::net` (feature `is12-net`), the crate's only I/O.

## Specifications followed

Read as text, models and schemas; no implementation's source was read.

| Specification | Version | Commit read |
|---|---|---|
| IS-12 NMOS Control Protocol | v1.0.1 | `e34b13a` |
| MS-05-01 NMOS Control Architecture | v1.0.0 | `e21e206` |
| MS-05-02 NMOS Control Framework | v1.0.0 | `85e13ee` |
| BCP-008-01 Receiver Status Monitoring | v1.0.0 | `d9c8c02` |
| BCP-008-02 Sender Status Monitoring | v1.0.0 | `051ff7f` |
| NMOS Control Feature Sets, monitoring | no tag | `f44bc5a` |

## The model

| Object (role) | Object ID | Class |
|---|---|---|
| `root` | 1 | NcBlock (1.1) |
| `root/DeviceManager` | 2 | NcDeviceManager (1.3.1) |
| `root/ClassManager` | 3 | NcClassManager (1.3.2) |
| `root/receivers`, `root/senders` | 4, 5 | NcBlock (1.1) |
| `root/receivers/receiver-<IS-04 ID>` | 100 and up | NcReceiverMonitor (1.2.2.1) |
| `root/senders/sender-<IS-04 ID>` | 100 and up | NcSenderMonitor (1.2.2.2) |

- The first five object IDs are constant. A monitor's is not (`constantOid`
  false) and is not used again after its Receiver or Sender goes. The role
  is made from the IS-04 ID, so it is the same after a restart.
- The class manager gives AMWA's own descriptors, compiled in unchanged
  (`schemas/`, Apache-2.0), and the ten primitive types, for which AMWA
  publishes no file. There is no class of our own.
- A monitor's touchpoint is its Receiver or Sender.
- `statusReportingDelay` publishes its bounds as a runtime constraint: 0 to
  10 s in steps of 1, 3 by default.

## What can be changed, and by whom

A session has an access, given by the program for the peer: to read (the
default), to operate, to administer.

| | Read | Operate | Administer |
|---|---|---|---|
| Every property and counter; subscribe | yes | yes | yes |
| `statusReportingDelay`, `autoResetCountersAndMessages`, `ResetCountersAndMessages` | 401 | yes | yes |
| `userLabel` | 401 | 401 | yes, if the program keeps it |
| `enabled` of a monitor, `deviceName`, `deviceRole`, `userInventoryCode` | 406 | 406 | 406 |

- Anyway Route gives its NMOS peers **operate**. That is its own rule for
  them: an IS-05 change is made as an operator, and over AES70 setting a
  label needs an administrator (`OcaWorker.SetLabel` in
  `tests/access_table.txt`). So no label can be set over NMOS there.
- The three monitor settings change how a status is reported, never the
  audio. They are shared by all controllers and last until the program
  ends.
- The longest delay is 10 s for everybody: BCP-008 lets a device publish the
  values it takes ("Receiver status reporting delay"; 3 s must be among
  them), and has one set of limits for a monitor, not one for each peer.
- A reset takes a fault's message from every controller. The program is told
  who made one and what the message was, for its own record (`Host::note`).
  So that nobody fills that record, an address has one line of a sort (a
  reset, a setting, a session closed or refused) and the next after 10 s,
  1 min, 10 min and then an hour, from the start again after a quiet hour; a
  reset never waits more than a minute. Six lines of a sort in 10 s for all
  together. What was held back is counted in the next line.
- A label is kept by the program before it is shown or answered.
- A browser page whose origin may only read gets read, whoever its peer is.
  An origin that is not allowed is refused at the handshake (403).

## How a status is made

The program gives, a few times a second, a reading for each of the four
domains: healthy, partially healthy (why), unhealthy (why), **not measured
(why)**, or not used. `ncp::monitor` turns readings into what is shown:

- Worse is shown at once. Better is shown once it has held for
  `statusReportingDelay`, at the best level that has held that long.
- When it is turned on, the connection and the stream read `Healthy`, and
  no status gets worse until the delay is over (the grace). The counters and
  messages are reset unless `autoResetCountersAndMessages` is off.
- **Healthy in the grace is the specification's word, not a measurement.**
  While no packet has come, the connection's and the overall message say
  "Just switched on: no packets yet". BCP-008 lets a message give further
  details beside any status ("Connection status"); the activation itself
  resets the messages, so it stands from the next look on (0.25 s in Anyway
  Route), and a reset takes it away.
- **Each activation is a new start, but one that is repeated is held back.**
  BCP-008 asks for the grace and the reset at every activation ("Receiver
  status reporting delay", "transition counters", "status messages"), and a
  take that changes nothing gets them too. While it is on, one that changes
  nothing, or that comes with no packet since the last new start, is a new
  start once in 30 s at most (`LEAST_AGAIN`); between, its status stays as it
  is, recovers as any other does, and nothing is reset. Off for less than a
  second counts as on. This is a departure (`nmos.monitor-new-start` in Anyway
  Base's registry): a controller that repeats itself every few seconds would
  show a dead stream as healthy for good. `Device::set_every_activation` is
  the standard to the letter.
- **What is left of that**: whoever may connect a Receiver may turn it off
  for a second and on again, and it then reads `Inactive` for that second
  and `Healthy` for the delay, as BCP-008 has it. Every subscriber is told
  each time.
- **A reading has an age.** Two seconds after the program last told one, it
  is not measured any more, whatever stopped: this is looked at by the
  sessions' own tasks, not by what tells. A program that stops ends its
  sessions.
- At a deactivation the overall, connection and stream statuses are
  `Inactive` at once.
- A new synchronisation source is at least `PartiallyHealthy` until it has
  held for the delay, with "Source change from: ...".
- A step to a less healthy state is counted; steps from or to a neutral
  state are not.
- A message stays as "Previously: ..." after a recovery. A message that was
  reset comes back when what is read changes.

**Not measured is never healthy.** The specifications have no value for "not
known". It is shown as `PartiallyHealthy` (`SomeDown` for the link), with
a message that starts "Not measured: ". The overall status then is at best
partially healthy. The one exception is the specifications' own: in the
first seconds after an activation a status MUST read `Healthy`, whatever is
known.

## Anyway Route's readings

`crates/anyway-route-core/src/nmos/monitor.rs` in Anyway Route; its
`docs/nmos.md` has the table a user reads.

| Status | Measured from | Not measured when |
|---|---|---|
| Link | Linux: `carrier` of each interface. Any system: its address has gone. An interface that packets come in on is up | macOS and Windows, until packets come in on it |
| Connection (Receiver) | The subscription's state; packets lost or too late in the last second (unhealthy); one of two ST 2022-7 paths silent (partially healthy) | Packets come and the first second is not yet counted |
| Stream (Receiver) | A format it cannot play (unhealthy); the playout jumping again and again (partially healthy) | No packets |
| Transmission (Sender) | The send's state; packets the network refused in the last second (unhealthy) | The engine has not looked at it yet |
| Essence (Sender) | No input device, or too few inputs (unhealthy); the input short of audio (partially healthy). **Silence is not looked for** | Nothing is being sent |
| Synchronisation | What times the stream: a locked PTP leader (healthy), a lost lock or a fall back to the stream's own packets (unhealthy; partially healthy while PTP is locked). `NotUsed` when the stream names no PTP clock, on the engine's own clock, or when the engine is the leader | The stream has no description yet |

What no reading can see: whether the audio itself is right, whether a
switch or the far end drops what a Sender sent, and a cable pulled on macOS
or Windows while the address stays.

## Limits

| | |
|---|---|
| A message from a controller | 64 KiB (413 above, closed at 1 KiB more); 256 commands; at most 16 times its limit in memory once read, 413 above: 256 commands of the usual shape and a subscription to about 6,000 objects are within it |
| One answer | 256 KiB of results and the one that passes it; commands after it answer 413, are not carried out, and are told to be sent again in a message of their own. One command is always answered whole: 4,000 monitors asked for recursively are over 512 KiB in one answer |
| Sessions | 16; 4 from one address. With all 16 taken, a newcomer whose address would have fewer gets the place of the oldest session of the address with the most. The last 2 places are for this computer (loopback); a quarter of a table of less than 8 |
| Pings and pongs | 1,000 in a second, then the session is closed |
| Waiting for one controller | 64 messages or 4 MiB, then it is closed, but what changed at once is one message for this; 5 s for one write, the answer to a ping included, before anything more is read |
| Waiting for all controllers | 12 MiB, never passed: the one with the most waiting is closed first |
| A silent peer | Pinged every 20 s, closed after 50 s |

The session limits are `ncp::net::Options`, for a program with a smaller
budget. A session closed for one of them is given the reason in the close
frame, unless it was ended in the middle of a message it did not read; a
refused one is answered 503. The program is told of both (`Host::note`).
After the reason, and after the answer to a controller's own close, the
connection's sending side ends and what the controller still sends is read
and dropped until it closes, at most 1 s and 1 MiB (`anyway_http::goodbye`):
a connection closed with bytes unread is reset, and on Windows the
controller then loses the reason. Its place in the table is free before that.
As many connections as there are places may wait so; for one more, the one
that has waited longest is dropped.

An unreadable message, or one command with no usable handle, is an `Error`
message and nothing of the message is done. The connection stays open.

No TLS and no authorization (BCP-003, IS-10): as the other NMOS APIs here.

## Later

- **Labels by a token.** Without a login an NMOS peer sets no user label.
  Once IS-10 authorization is in (the authorization server of
  `anyway-http`), a session whose token grants writing to `ncp` may be given
  *administer*, and so set them. Nothing is prepared for it.
- **Silence at a Sender's input.** Not looked for today. When the engine
  measures its input levels, an input that is silent can be told in
  `essenceStatus` (BCP-008-02, "Essence status", names it as an example of
  a message).
- **The link on macOS and Windows.** Both systems say whether an interface
  has a link; it is not read yet.

## Tested

On 2026-12-22, on Linux, in network namespaces that hold only loopback (or
one virtual link), with nothing on a real network.

**AMWA NMOS Testing Tool**, commit `017b7d8`, used as a black box, on its
own copies of the specifications at the commits above.

| Suite | Against | Pass | Fail | Could Not Test | Manual | Test Disabled | Not Applicable | Total |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| IS-12-01 | `examples/ncp_device`, every access | 118 | 0 | 19 | 0 | 11 | 3 | 151 |
| IS-12-01, invasive and exhaustive | the same | 121 | 0 | 27 | 0 | 0 | 3 | 151 |
| BCP-008-01-01 | Anyway Route, null card | 98 | 0 | 0 | 4 | 0 | 3 | 105 |
| BCP-008-02-01 | Anyway Route, null card | 94 | 0 | 0 | 7 | 0 | 3 | 104 |
| IS-12-01 | Anyway Route, null card | 98 | **26** | 13 | 0 | 11 | 3 | 151 |

- **The 26 failures against Anyway Route have one cause**: the suite sets
  user labels, and Anyway Route refuses them (see "What can be changed").
  The first is `test_11`; every later test that reads the model repeats its
  message, "expected notifications not received in time". Anyway Route
  changed to take labels, for this one run only, gives 118 Pass and 0 Fail,
  as the example does.
- Could Not Test: twelve are the classes and datatypes of the device
  configuration and identification feature sets, which are not used; the
  others are for what the model has none of (a class of our own, a
  deprecated property, a writable sequence). `test_ms05_22` says it found no
  runtime constraint, though each monitor publishes one: why is not known.
- Manual: the tool asks a person to force an error, a change of source or a
  loss. The unit tests of `ncp::monitor` make each of these.
- Test Disabled: the invasive tests, which the second row turns on.
- Not Applicable: the suite's own set-up and tear-down.
- The tool sends an `Origin`: `--allow-origin '*'` or its like is needed, on
  a bench only.

**Two engines**, one sending to the other over loopback, the receiving
one's monitor watched over IS-12: healthy at the activation; the sending
engine frozen for 8 s, "no packets" 0.6 s later; going on again, "packets
lost" (8,001 lost packets counted, 1 ms each), and healthy 4.7 s later. **A link
taken down** at its far end: "v0 is down" within the first second.

The suites, the two engines and the property tests below were run again
after the review of the same day: the same counts.

**No packet, and whatever a peer does**: 400 random walks of 400 steps
(activations that change something or nothing, resets, other delays, turned
off for less than a second) never show a dead stream as healthy once one
delay and one grace are over.

**Memory**, by a counting allocator, on a 64-bit machine. The model holds
2.8 KB for each Receiver with a message in all four statuses, and about
0.35 MB once for the descriptors, when a controller first asks for them.
The most the sessions can hold is worked out from the limits
(`most` in `tests/ncp_memory.rs`, which fails past the budget): 28.0 MB with
the default limits (budget 32 MiB); 2.6 MB with 4 sessions, 128 KiB for each,
512 KiB for all, answers of 64 KiB and messages of 8 KiB (budget 3 MiB). A
program that turns on serde_json's `preserve_order` has larger values: 29.5 MB
and 3.1 MB, within the same budgets. The
sum takes notifications of 20 KB and 8 KB. A program with longer names,
labels or lists of members adds more than their length: a list takes about 7
times its text while it is answered (4,000 monitors: 679 KB of text, 4.7 MB),
a notification of it 8 times, and a
subscription 24 KB for each session that watches 4,000 objects. Each change
of a message is told, in its order, as MS-05-02 has it; only a block's
members are read and told once for a message, as they are at its end (a
program that takes labels: each label would send the whole list again),
in notification messages closed at 16 KiB and made for one
session after another. 256 resets of 256 Receivers (9 properties each) with 16
sessions take 0.5 MB beside the 5.4 MB that then wait; 256 settings of one
monitor 0.1 MB beside 0.6 MB. With everything full at
once 16.7 MB and 1.0 MB were measured. A message is weighed before it is read as JSON:
64 KiB of `{"":0}` took 6.4 MB. What is sent is written from the queue that
counts it, header and text in one write, and goes with the queue when the
session is ended.

**Answers.** The largest answer to the testing tool in IS-12-01 was 30 KB
(the datatypes) of 697 answers, 893 when invasive, and none was cut. How
much other makers' controllers ask for at once is not known: none was tried.

**Fuzzing**: target `ncp_message`, 284,844 runs in 301 s, no finding.

**Not tested**: another maker's NMOS controller (none is owned), a real
network interface, PTP locked to a real leader (the readings are unit
tested), macOS and Windows.
