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
| Send an answer of any size | Every HTTP answer is read under a byte limit set by its call (a page of resources 1 MiB; an IS-05 answer 256 KiB; an SDP 64 KiB) and a deadline for the whole answer | The call fails; nothing of it is kept. For a page, see "One resource too large" |
| Hold one resource too large to read (five of 250 KB fill a 1 MiB page; one Node's fault must not blind every controller) | A page is asked for with `paging.limit` 100 (16 until the fifth review: 52,000 resources at 120 ms a page could not be walked in five minutes; a registry gives as many as it will). A page over its byte limit is asked for again with half the limit, down to 1. A page of one that is still over the limit is one resource over the bound: it is passed over by the `X-Paging-Until` of that answer's head (the head is read before the body, and the body is dropped), and counted. In a Grain, a resource over the limit for one resource (256 KiB) is left out and counted, and the rest of the Grain is kept | "N too large, left out", per source; everything else is shown |
| Send a Grain of any size | Two limits, set before the handshake. The **first** Grain of a subscription is the registry's whole state for that kind (measured in review, 12-22: 2,400 Receivers made 2.35 MB), so it has its own bound: 16 MiB by default, 512 KiB for a small device. A **later** Grain is a change: 2 MiB. A first Grain over its bound does not start a resync (the next would be as large, for ever): that source is read by pages instead (polled mode, below), and says so. A later Grain over its bound closes the connection and resyncs once; if the resync's later Grains are too large again, polled mode | Never a loop: "read by polling: the registry's answers are too large" |
| Hold any number of resources | A count limit and a byte limit **for all sources together** (piece C owns the budget and gives each mirror its share; a mirror alone has the whole): 65,536 resources in 48 MiB of memory on a desktop, 4,096 in 2 MiB in the small-device configuration (`Config::small()`). And a byte limit for one resource (256 KiB; 64 KiB small). (Changed 12-22: the limit counted the text kept, and many tiny resources cost several times their text.) It counts what each takes: its text, its label and a fixed cost for its place (`RESOURCE_COST`). The whole of a mirror, with the pins, the changes that wait and the Grain being read, is `Config::most_memory`: 69.4 MiB, and 3.4 MiB small. `tests/mirror_memory.rs` holds it against an allocator that counts, for registries that send tiny resources, long labels, deep nesting, `{"":0}` by the thousand and keys with escapes, subscribed and polled: at most 64.0 MiB and 2.5 MiB. A Grain or a page that would cost the reader far more than its text is taken as one too large. **The site it is made for**: 1,024 devices of 34 resources (34,816; 14.7 MiB of text) held in 20.4 MiB, 24.7 MiB at the peak while the first Grains are read; a month of 300 devices all changed each week, 6.0 MiB held at the end of every week, 8.1 MiB at the peak | The mirror stops taking new resources, keeps what it has, and says "full: N left out" for the user. It never evicts what a route uses |
| Send resources faster than they can be shown | Grains are applied as they come; the events given out are merged per resource, and their list is bounded | A resource changed 1,000 times is one event |
| Page for ever (a `Link` that never ends, or goes in circles) | A limit on pages for one sync (from the count limit and the page size), and each `next` must move on | The sync fails |
| Point links anywhere, to aim this program at somebody (`ws_href`, a Node's `href` and `api.endpoints`, a Device's `controls[].href`, a Sender's `manifest_href`, a `Link`) | One function reads every link, whatever it is for. It is used only when: its scheme is `http` or `ws`; it has no userinfo (`user@`); it has only printable ASCII, no space and no backslash; its host is the address literal of one host (no group, no broadcast, no zone) that the peer filter admits (no name is ever looked up for it); and **its host is not a loopback address unless the source it came from was itself reached on loopback** (the peer filter's standing yes to loopback is for who may call us, not for where a stranger may send us). No redirect is followed. A `ws_href` must be at the registry's own address (any port: other makers' registries serve their WebSockets on a port of their own). A `Link` header is never followed: paging goes by `paging.since` built here. **Nothing is fetched on sight.** A `manifest_href` (the SDP) and a `controls[].href` (IS-05, IS-08) are called only when the person acts on that Sender, Receiver or Device (opens it, holds or takes a connection); until then the packet time is "not known" and `bcp004` says so (`Verdict::Unknown`) | The call is not made, and the reason is kept and shown: "link refused: loopback", "userinfo", "not an address", "outside the allowed networks" |
| Answer slowly, or never | One deadline for a whole call; one deadline for a whole sync; one deadline for a whole walk of a polled source (5 min: a registry that answers every page just inside the call's time cannot keep a walk going for hours; the kinds read whole by then are acted on: what they no longer hold goes after the grace time, counted from the walk's failing, so a registry too large to walk in time still loses what has left; fifth review). What a walk reads has no cap in bytes (fourth review: 51,000 resources passed a 16 MiB cap every time, and a small device was stale for good): what is HELD is bounded, and what is not held is counted; pings on the WebSocket and a limit on silence | Stale ("the walk took too long"). And a mirror says **as of when** what it holds was read (`Mirror::as_of`): for a polled mirror the start of its last finished walk, for changes and for removals each; for a subscribed one, now less the update rate it asked for |
| Send text that is shown to a person | Labels, descriptions and error texts are cut to a length and stripped of control characters before they are given out | Shown cut |
| Send IDs twice, references to nothing, a Sender of one Node under a Device of another | Kept as sent (a mirror shows what is there), and counted; a reference that leads nowhere is "not found", never a panic | Shown, and marked |
| Cost more to remove than to add | Removal and resync cost what is removed, with a budget for one call, as the registry's expiry does | The rest at the next poll |
| Many registries or Nodes announced at once | At most 16 registries and 1,024 peer-to-peer Nodes held, by the order found | The others are counted and said |

Every limit is a field of the piece's `Config`, with its default written in
`docs/nmos-controller.md` beside the registry's limits.

## The mirror's three hard cases

Added 12-22 after the review of this plan.

**A registry that restarts.** It answers with nothing until its Nodes
come back, which they do one heartbeat later. (Changed 12-22 after the
second review.)

- *Which registry it is.* Every Grain carries the `source_id` of the
  Query API instance that made it. The mirror keeps the one of its last
  whole sync. After a loss, a first Grain with **the same** `source_id`
  is the same instance, which lost nothing: what that Grain does not hold
  is removed at once, as in any sync. A first Grain with **another**
  `source_id`, or with none, may be a registry that has just started:
  what it does not hold is kept, marked "not confirmed since" the loss,
  for the grace time. A polled source has no Grains and so no identity:
  after a loss it always has the grace time.
- *The grace time* is 30 s by default (two of IS-04's 12 s expiry and a
  margin), and **starts at the first whole sync after the loss**, not at
  the loss: a registry that was away for long still gets all of it.
- *It never starts again for an item that is already waiting.* Each sync
  after a loss has its own deadline, for what that sync was the first
  not to hold. A link that flaps every 20 s therefore cannot keep a ghost
  for ever: an item absent since the first sync goes when the first
  deadline comes, whatever was lost and found again meanwhile, and
  whether the mirror is live or stale at that moment.
- *A second loss does not end it early.* When the link drops again and
  the next first Grain is from the same instance as the last, what
  already waits keeps its deadline (third review, 12-22: it went at
  once, 27 s early).
- *A polled registry that began again between two walks* gave no failed
  call, and nothing in its answers says so (with one Node back before
  the walk, even its newest update time is newer than before). So
  **every removal by a full walk of a polled registry waits the grace
  time** (fourth review, 12-22): what the walk did not hold is not
  confirmed for 30 s, then goes. A removal in a polled registry is
  therefore seen one walk and 30 s late. A Node's own Node API is the
  Node's word, and what is not in its lists goes at once.
- What comes back before its deadline is as it was, with no event but
  its own change, if any. The person sees "the registry restarted? N not
  confirmed", not an empty matrix and a full one a moment later. A route
  in use is not touched by any of this: the mirror reports, it connects
  and disconnects nothing.

**Polled mode** (no subscriptions, or Grains too large). Two walks:

- *What changed*: `paging.order=update` with `paging.since` set to the
  last `X-Paging-Until`, every `poll_min` (5 s). It costs what changed. It
  cannot show a deletion.
- *What is gone*: a full walk in `paging.order=create`, compared with the
  store; what the walk did not meet and that was held before the walk
  began is removed. Its interval grows with the measured size and time of
  the last full walk (at least ten times what it took, and at least its
  bytes at 256 KiB/s, between 30 s and 300 s), counted from the walk's
  end, so a walk never overlaps the next. Until a full walk says so, a
  deletion is not seen, and the freshness says "deletions seen every N s".

A Node's own Node API has no paging and no subscriptions: it is one read
per kind, under the page's byte limit, on the same growing interval.

**A registry without paging** (IS-04 lets a Query API leave it out: it
then answers a list whole, with no `X-Paging-Until`). An answer with
resources and without that header is taken as the whole list of its
kind. There is then nowhere to go on from, so there is no ask for what
changed: such a registry is read by full walks only, and a change is
seen as late as a deletion (the freshness says the interval). A whole
list over the page's byte limit cannot be asked for in halves: that kind
is not read, what was held of it stays, it is counted ("N too large"),
and the other kinds are read.

**An old copy is said to be old** (third review). When an update of a
resource that is held is not taken (the mirror is full, or the update is
over the bound for one resource), the copy held stays and is marked
`outdated`, with one event; `is_confirmed` is false for it. It is never
shown as the registry's.

**A subscribed mirror reads nothing by ID** (fourth review, 12-22: a
late answer brought back what a Grain had removed). Dropping the answer
when a Grain touched that ID meanwhile is not enough: the property test
found that a registry sends no Grain at all for a resource added and
removed within one update interval, so the answer cannot be put in
order with the Grains. A first Grain can. So when something is first
pinned that a live subscribed mirror does not hold, it syncs once more
(the pin is taken over the budget as it is met), by the same rule and
timing as filling up, below: within 30 s of its last whole sync at the
soonest. A polled mirror reads by ID, and there nothing else is read
while that call is out; its answer never puts an older `version` over a
newer one.

**A full mirror fills up again.** When something is removed while
something was left out, and there is room, a subscribed mirror syncs
once more (not live meanwhile: "filling up"), no sooner than 30 s after
its last whole sync, and with a wait that doubles to 5 min while such
syncs follow one another. A polled mirror meets what it left out at
every full walk.

**Older devices.** A v1.3 Query API leaves out what is registered at
v1.0 to v1.2 unless asked, so every read and every subscription asks
with `query.downgrade=v1.0`. A registry that refuses that (400 or 501)
is asked once more without, and the mirror says that older devices are
not read (`Mirror::reads_older_versions`). Which versions a device
speaks is in its Node (`controller::node_versions`).

**Too large.** The rows "one resource too large" and "a Grain of any
size" in the table above. The test of each is that the mirror goes on
showing everything else, and says what it left out.

## A small device against a large registry

Added 12-22 after the second review. 300 devices of ours are about
10,200 resources; `Config::small()` holds 4,096 and 2 MiB. So a small
device will often be full, read by polling (the first Grain of a kind is
over its 512 KiB), and say "full: N left out". That is the right outcome
for a list a person scrolls; it is not acceptable for what the device
itself uses. So:

- **What its own routes use is pinned** (`Mirror::set_pinned`, at most
  256 resources: the Senders it receives from, their Flows, Sources,
  Devices and Nodes). A pinned resource is not left out for fullness: it
  is taken over the budget, up to a cap of the pins' own (4 MiB of
  memory; 512 KiB small: 256 times the bound for one resource would be 16.7 MB
  against a small device's 2 MiB). A pin past the cap is left out and
  said (`Mirror::pinned_left_out`).
- **Pinned resources of a polled registry are read by ID**
  (`GET .../senders/<id>`): at once when one is first pinned that a live
  mirror does not hold, and all of them at the start of every full walk,
  before any page: a walk of 10,200 resources at 100 a page is
  102 calls, and what a route uses must not wait for its turn in it. The
  answer is taken only under the ID asked for. Any answer but 200 (404:
  gone; 409: registered at another version) is passed over and fails
  nothing; no answer is asked for again 5 s later.
- **The six first Grains are taken one at a time**: the mirror asks for
  the next kind's subscription only when the first Grain of the one
  before has been applied, so only one first Grain is ever in memory
  (16 MiB at most by default, 512 KiB small), not six.
- What is left out is left out in the order met, and nothing held is put
  out for it: the list does not flicker between two halves of a registry.

## The packet time, not known

SDPs are fetched only when a person acts (the table above, links). So
before that, every Receiver that constrains the packet time, ours
included, gives `bcp004::Verdict::Unknown` with one entry: the packet
time, not known. Shown like any other doubt, most of a matrix would look
doubtful for no fault of anyone. So the screens get a state of its own
for exactly that verdict: **"nothing failed; only the packet time isn't
known"**, light, next to "compatible", and resolved to a yes or a no
when the person selects the cell (the SDP is then read). Every other
`Unknown` (an unknown parameter or keyword, a set that cannot be read)
keeps the doubtful state with its words. Route's page agent
(a671644fce6550593) was told on 12-22.

## Pieces

| # | Piece | Where | Proof | State |
|---|---|---|---|---|
| A | (Reworked 12-22 after review: see below the table.) `bcp004::evaluate` says, when no enabled set fits, which parameter failed first in the nearest set (media type, sample rate, channel count, sample depth, packet time, transport, in that order), what the stream had and what the set takes, and whether a set that is not enabled would fit | `bcp004.rs` | unit tests for each of the screens' lines of words | done: `Verdict::NotSatisfied(Unmet)`, with `Unmet::nearest` and `Unmet::disabled_fit`. Transport ("unicast only") is not a Constraint Set parameter: it is compared in piece D, from the Sender's and the Receiver's `transport` |
| B | The mirror, no I/O: one source (a registry's Query API, or one Node's Node API) feeding a store of the six resource lists. **Subscribe first**: six subscriptions, and the first Grain of each replaces all that the mirror holds of that kind; no page walk beside it. Polled mode, a restart of the registry, and what is too large: the section "The mirror's three hard cases". `stale` with its reason and since when, per source; resync after a loss with backoff; events merged per resource; the bounds above | `controller/mirror.rs` | unit tests with made-up answers; a property test: after any sequence of Grains the store equals a fresh sync; the review's cases as tests (2,400 Receivers in a first Grain; five resources of 250 KB; a registry that restarts empty) | done on `feat/nmos-phase3`, to this text. `controller::mirror::Mirror`, and `controller::link` (the one reader of links, used for `ws_href` now and for every other link in pieces D and G). Measured (`tests/mirror_memory.rs`, 2,400 Receivers of about 940 bytes, first Grain 2.38 MB): memory held 1.19 to 1 of the text, and 1.23 to 1 at the peak while the Grain is read (a resource is kept as its text; no tree of the Grain is built). Decided here: a later Grain too large syncs again once, and a second within ten minutes turns to polling; an ask for what changed costs one call a kind when nothing changed (it reads until an empty page, since a registry may give fewer than asked); a Node API list too large is passed over for that kind and counted, and the Node's other kinds are read. The peer filter on a link's address is piece G's (this crate has no interfaces to look at). After the second review: the registry's identity (`source_id`), a deadline for each sync after a loss, `Mirror::set_pinned`, one first Grain at a time, and a registry without paging, as the sections above say. After the third review (12-22, points 1 to 5): pins are read by a queue of their own (no place in the walk to lose), a refusal of one is passed over, the walk's deadline and byte cap, `Mirror::as_of`, `Entry::outdated`, the grace kept over a second loss, a polled restart seen by the newest update going backwards, the pins' byte cap; and a property test over random delays, losses, restarts, refusals and pins (40 runs of 400 steps, subscribed and polled): what is shown as live and confirmed was the registry's truth no longer ago than `as_of` says. Then from points 6 and 9: the backoff begins at the first again only after 60 s live (a registry that drops after every sync got 79 syncs in a minute), and `query.downgrade`. Fourth review (12-22): the four paragraphs above marked so, the turnover run as a test (short in the gates, a month of 300 devices by hand), and the property test extended with a read by ID racing a removal or a change, and a registry partly back after a restart. What that test's registry lacked: its answers were instant (no answer on its way while Grains arrive), a restart brought back all or nothing, and it checked only that what is shown is true, never that what should stay is still shown. Extended, it found two things more: that no Grain is sent for a resource added and removed within one update interval (so a subscribed mirror reads nothing by ID), and that with more removals waiting than there were places, one took over an older one's deadline and went early (now a newer one takes the newest's place, and no deadline ever moves earlier). The rest of the third review (12-22): a Grain or page is given up after 4,096 items that cannot be read (16 MB of `1,1,1` took 4.4 s); a polled registry is asked for a subscription again after an hour, with the pages going on until one is given, and half as often each time that ends in polling again (1, 3, 7, 15 h); a later Grain may be 2 MiB; a link is refused for a zone of its own, a group, broadcast or old IPv4-in-IPv6 address and any character that is not ASCII, and an IPv6 link-local one gets the zone its source was reached on; a label's bidirectional and invisible characters are shown as U+FFFD |
| C | Several sources at once: registries by priority (the best used, the others "standing by", two at one priority both read and joined by ID with one warning), and peer-to-peer Nodes when no registry is used; which source each resource came from. Joined by ID, **the copy with the newest `version` wins** (a tie: the source found first), and **a resource goes only when it is gone from every source that held it**. The memory budget of all sources is here | `controller/sources.rs` | unit tests of each row of the screens' "two registries at once" table | done: `controller::sources::Sources`, driven as a mirror is, and `Holds` (what `Shown::of` and `control_for` read: one mirror or all). **Three designs were reviewed; this is the PM's simple rule of 12-23.** The first two joined several registries that were merely found, and each rule for whose word counts opened the next hole: anybody can announce a registry. Now: (1) registries a person **named** are the truth, all of them read side by side (at most 4), and nothing that is found is read beside them. (2) With none named **exactly one** that was found is read: the best priority, by chance among equals, kept as long as it answers, replaced when it has been out for 30 s. That is IS-04 v1.3's own procedure ("Discovery - Registered Operation", Query API, "Client Interaction Procedure", steps 3 and 4 and the paragraph after them); nothing in its text asks a client to read several. `Sources::reading` says which one it is, for "Use this one always"; `others_like_it` for one warning. (3) Nodes themselves when no registry that was found answers (see J). (4) What a source that is out holds stays, not confirmed, and nothing is taken there (`Doubt::NotConfirmed`: refused for a Sender and for where a Receiver is controlled); a change already under way is not stopped by it. When the next registry takes over, what the old one held stays so until the new one confirms it, and goes when that one has been live for a minute. (5) Two **named** ones, both live, that differ on an ID (Node, Device, controls, transport file, its label or its Device's) are a conflict, and nothing is taken there until they agree or the person removes one; the same for two Nodes that claim one ID. No picks are remembered. (6) The budget: equal parts for the named, all of it for the one found; what a registry before it held is cut to half. What this gives up: devices spread over several found registries; the person names them, once. The reviewer's probes are tests (`tests/sources.rs`); 5,000 Senders of one Device in two registries are listed in 6 ms (7.1 s before). One first Grain on its way at a time over all sources, at most 16 HTTP calls out, 256 KiB an answer of a Node's own API, and all Nodes read once in 50 ms for each (1,024: every 51 s). Not here: "engines on different registries" (Route knows its engines), and a caller's own buffers for later Grains (piece H) |
| D | The IS-05 client, no I/O: for one Receiver or Sender, read `constraints`, `staged`, `active` and `transporttype`; stage; activate at once, at an absolute or a relative time; bulk for one device; the answer read into a result per Receiver; undo as a request that puts back what `active` held before | `controller/connect.rs` | unit tests against this crate's own `is05` model as the Node (the two halves written against each other) | done: `controller::connect::Operation`. Three rules from the start: nothing is sent before a person acts; `Staged` and `Active` only when the device's own `/staged` or `/active`, read after the request, shows what was asked (a 200 alone is `Accepted`); an outcome for each Receiver. Each change reads `/active` first (kept for undo, compared with what was held), sends, reads again. Decided: a relative-time activation is not offered (an absolute time is the same for every device); a value asked as `auto` is not compared in `/active`; a request with no answer is followed by a read of `/active`, and is `Active` if the device shows the change; what is kept of a device is at most 2 x 16 KiB of text a Receiver. The list's age is said with a result once it is 10 s or more |
| E | Take: several changes, grouped into one bulk request per device with one absolute TAI time; the check that a Receiver has not changed since it was held; a result that lists what was not done first, each with its reason in the screens' words (400, 423, 401 and 403, 404, 5xx, no answer, "accepted, not done"), and never a single "done" when one failed | `controller/take.rs` | unit tests: five Receivers, one refuses; one device does not answer; one changed meanwhile | done: `controller::take::Take` and its `Report` ("4 of 5 done, 1 not done", then each line). No default lead time: the caller gives it, until it is measured. Added 12-22 (Route had played the wrong device when an address or a name was reused): a change goes with the Sender as the person saw it, `connect::Shown` (ID, label, Device ID, Device label), and `Operation::compare` / `Take::compare` end it as `SenderChanged` ("Changed meanwhile: was X, is now Y") when any of these is no longer so, up to the moment its request goes out; a Receiver's change that names a Sender and carries no `Shown` cannot be made (`SenderNotShown`), and `Operation::new` and `Take::new` take the lookup, so the comparison cannot be forgotten. A Sender held and not confirmed counts as held, so a lost registry stops no Take. A saved set (Route's F3) keeps a `Shown` for each Sender: one that names a Sender long gone compares as gone, and never binds to another by its label alone. **Fifth review, 12-22 (changes needed, all done):** (1) "active" needs the stream: the groups, ports and sources of the transport file sent are compared with the legs in `/active`, and with the file the device shows, so a device that took the Sender's ID and plays the old stream is "accepted, not done". (2) Undo overwrites nobody: each item is held to what the device last showed; one never read afterwards is in `Undo::unread` (read it, show it, then `undo_as_read`); and, found by the property test, one that last showed neither what was before nor what was asked is another controller's and goes to `Undo::left`. (3) The Sender's transport file is read again when the change is to be sent and must name the stream of the file held (paths and formats; a session version that only counts up is the same stream), else `StreamChanged` ("Changed meanwhile: the stream was X, is now Y"). (4) One Receiver twice in a Take, by whatever links: `TakeFault::Duplicate`. (5) `When::At` carries its time on the caller's clock too: a request not out by then is `TooLate`; an accepted change not yet shown is in `Undo::pending` and is cancelled with `When::Cancel`; one not shown after its time while `/staged` still holds the activation is `NotConfirmed` ("not confirmed; it may still switch"). (6) A change for at once is read again for 2 s, 250 ms apart. Low: the first read must have the shape of an IS-05 `/active`; a link is called only as `link::Admitted`, which only the caller's `PeerFilter` makes. Property test (`active_is_what_the_device_shows_and_undo_touches_only_what_we_set`, 300 seeds): devices that refuse, ignore, take half, answer late, lose answers or run a slow clock, and a second controller, around a Take and its undo. **Read again with fresh eyes before the push, 12-22 (each seen failing first):** "active" was still said of a leg the device shows switched off, of a second leg still on the old stream (IS-05: a leg the file has no path for is off), of an old source filter under a stream that has none, and of a group still joined under a unicast stream; undo took a change of `transport_params` alone for ours whatever it showed (now every difference from "before" must be one this operation asked for, else `Undo::left`); a scheduled change whose answer was lost was not in `Undo::pending`, and ended as "the device does not show it" while it could still switch; a cancel would have cancelled another controller's activation (now `/staged` is read first and must hold the time that is ours, else `ChangedMeanwhile`), and said "cancelled" of one that had switched (`AlreadySwitched`); a cancel item run with "now" would have activated whatever was staged (`NotACancel`). And what a device's answer takes in memory while it is read is bounded, not only its text (`tests/connect_memory.rs`: at most 351 kB for a 16 KiB answer; `{"":0}` repeated took about 100 times its text). **A Take across many devices (12-22):** at most 16 devices are being read or sent to at once (`DEVICES_AT_ONCE`); one that only waits for the Take's time holds no place, or the 17th would always be too late. A change that is over keeps its outcome, the `/active` before it when an undo needs that, and a digest of the last one shown. Measured, 300 devices of one Receiver with two-path streams, and their undo: 1.4 MB at most, 0.5 MB when it is over; with every answer as large as it may be, 5.0 MB and 2.3 MB. A device of which nothing is heard for 500 ms (`SILENT_AFTER`) gives its place up and waits beside, at most 256 of them (`BESIDE`); it has a place again when its answer comes, and those known not to answer go last (`Take::silent_last`). So 40 dead devices at the front of 300, with 2 s of lead time, leave the other 260 done (a test). Sixteen places come free every half second, so each 16 dead ones that nobody knew of cost half a second of the lead time (100 at the front of 300: 4.5 s are enough); what is not out at the time is not sent (`TooLate`), never late. `take::Silent` remembers over a page's session who did not answer. **The review of 5058ad3 (12-23):** requests have places of their own beside the reads, or a slow device of many Receivers got nothing (40 at 1.3 s an answer: none in 45 s; now all in 31 s); a read's age counts from the question, for a device slower than 1 s as long as its answer takes, and the Sender's file is read so that it is in before `/active` is. **The review of c85c15f (12-23):** that file is read at most once in 500 ms (`FILE_EVERY`), whatever asks for it, and once for all devices of a Take that need it (28,601 reads in 31 s before, now 14); a device that has never said a word is found dead once, not for each of its Receivers (after the review of c66b01f only when a read got no answer twice and nothing asked of it is still out, so one lost answer leaves no healthy device undone: 10 s for a dead one); `Silent` forgets a device when anything is heard from its address, and after five minutes; **The review of 7624010 (12-23, all done):** (1) the request waited for every item's reads, so a check could be 5 s old and more when it was used, and another controller's change since then was overwritten: now each change goes out when its own reads are in (what is ready within 250 ms goes together), a read older than 1 s is made again right before sending, both must still say what the first said, and undo keeps the last `/active` read before the request. At a common time too each is sent when ready, and none starts before the time. A silent Sender's device is asked once for all its files. (2) A transport file with no Sender named is refused (`StreamWithoutSender`); `Item::connect_pasted_sdp` is for a file a person gave. (3) A cancel compares `/active` with what was asked: `AlreadySwitched`, or `NothingWaits` ("not known whether it switched"). (4) Honest devices: session-level source filters by their group, several sources in one filter, a device with fewer legs on any of the paths, a device that shows only its own path in its file. (5) The second read of the file compares the `o=` address; an undo leaves a leg where anything nobody asked for has changed but what follows from the rest (RTCP and FEC ports and addresses), and asks for the old Sender: gone is `OldSenderGone` (`Item::though_gone` when the person says so), another stream is `StreamChanged`. The random test's own fault (seed 1482) is mended; 100,000 seeds pass. **Who answers there (12-23, asked by the PM):** before the first change to a device in an operation, its Node API is asked for `/self`, at the very address of its Connection API, and the ID compared with the Node that the registry names for that Device (`control_for`, `Control::of_node`): another one is `AnotherDevice` ("another device answers at this address") and nothing is sent. No Node API there, or no registry that says which Node: the Connection API's list must have the very Receiver or Sender, and the result says that it went by that alone (`IdentifiedBy::ListAlone`, a note in the `Report`); no list either is `NotIdentified`. Asked beside the first reads, and again while anything is unsent, before the answer is older than a read of `/active` may be (1 s; for a slow device twice its answer): **the review of ac0ee53 (12-23)** had another device take the address after 5 s and get 34 of 40 changes. A device that has said who it is must say so again, its list alone will not do; one lost answer is asked for again. `/self` does not tell two Nodes on one host apart. That word, asked for again, keeps no place in a Take (the review of 2a680fe: 40 devices of silent Senders answered it again and again, and 236 of 300 changes were too late). **What was changed (same review):** every change carries its `Target`, the Receiver or Sender as the person saw it (label, Device, Node, where it is controlled), compared like the Sender that is connected: `TargetChanged` ("was \"In 1\" on \"Amp A\", is now \"Main PA\" ..."), and no change is made without one but an undo's. `Now` gives both, `AsHeld` from a mirror or all sources; `poll_compared` looks each up once, right before its request (150 look-ups for 150 devices, 107,270 before). To come with the look-up of `.local` names: `conflict` and `more` as a refusal. Left open: IS-05 has no conditional request, so a change that reaches the device after our last read (at most 1 s, and the way of the request) is overwritten unnoticed, and an undo then puts back what was there before it |
| F | The two switches, no I/O: **look** (browse and read) and **show** (serve, register, advertise), each on or off while running; what each asks of the network when it changes (start or stop a browse, a listener, the registration with its unregistering, the advertisement with its goodbye) | `controller/switches.rs`, and `registration::Registrar` gains a restart after `shutdown` | unit tests: every order of the four changes leaves nothing announced that is off | done: `controller::switches::Switches` and `Registrar::restart`. Seven parts, each with what it needs; the listener is on before the Node is registered or advertised and stays until it is unregistered and its goodbye is out, or 5 s have passed; if the listener ends by itself, both are taken back. A part that cannot start is tried again after 1 s, doubling to 64 s, and at once when a person turns the switch. All 4,096 sequences of six turns are run at three speeds, with every fifth act saying nothing for a minute. A restart asked for during a shutdown waits until everything begun is unregistered |
| G | The HTTP and WebSocket client | Anyway Base, `anyway-http`, feature `client`; here `anyway-control-nmos-net`, feature `client`: `controller::client::Network`, a `Transport` | `tests/client_loopback.rs` over real sockets: our registry read, followed, lost and read again; a message over its limit; four of 8 MB at once | done. A message over 64 KiB is read one at a time over all sockets, for at most 30 s; a peer of which nothing is heard for 40 s has gone |
| H | The task that runs the sources: makes their calls, feeds their answers, wakes them at their deadlines | `anyway-control-nmos-net`, feature `controller`: `controller::reader::Reader`, over the trait `controller::transport::Transport` | `tests/controller.rs`: against this repository's own registry with no sockets, on a paused clock: read, followed by its subscription, lost, read again, let go; a task that panics ends its call | done over a transport given to it; not over real sockets yet (G). **The review of dd64cd0 (12-23):** the task of a WebSocket that panicked was never reported, and its registry stayed live: it is closed now, and read again. One WebSocket message waits at a time, so a slow program reads slower and holds no more. The one redirect that is followed is IS-04's slash at the end of a path (`docs/APIs.md`), for a `GET`, once, to the same host, port and query |
| I | The task that carries out a Take | `controller::taker::carry_out` | same: five devices of which one is dead, a Sender that changed between look and request, another device at the address, the registry lost before and during, a task that panics | done over a transport given to it. A change is compared with what is held right before its request, and all that is unsent every 250 ms (it was before every call: 107,270 look-ups for 150 changes). Dropping the future begins nothing more and drops the calls that are out; what was sent stays sent, and what an undo needs is lost: a program lets it end, and undoes |
| J | Finding registries (`_nmos-query._tcp`), Nodes (`_nmos-node._tcp`) and registries to register with (`_nmos-register._tcp`) by multicast DNS; nothing is announced by looking | the rules, no I/O: `controller::announced`; the threads: `anyway-control-nmos-net`, feature `browse`, `controller::browse::{Look, ToRegister}` | `tests/announced.rs`; `tests/browse_loopback.rs` over real sockets on loopback, in CI's step "Multicast DNS on loopback"; `scripts/no-real-mdns.sh`; with the real driver, `scripts/nmos-control-check.sh` (K) | done. An announcement proves nothing: one that ended takes nothing away that still answers, and what did answer stays listed for 2 minutes after its last answer (a goodbye is anybody's to send, and a registry is started again). Of two announcements of one address the usable one counts, then the better priority. Nodes are browsed for only after 3 s with no usable registry, as IS-04 v1.3 has it ("Discovery - Peer to Peer Operation", "Client Interaction Procedure"). A registry with two addresses is no second one in the warning; a Node is read at one address of an interface, and at the next when that is silent for 30 s. Fixed in `Sources` on the way: 16 announced registries with a better priority pushed the one that is read off the list. **The rule (12-23, the PM, after the review of db52fc4): what a device answers on its own connection counts more than anything that is announced. An announcement may add a candidate, and never takes away what works.** What broke it, each a test now: (a) one announced registry that never answers emptied the list of live Nodes: a registry that was found is shown, and the Nodes are let go, only when it has been live; and one that is out for 30 s has the Nodes read beside it again. (b) A goodbye and then the registry's address with `api_auth=true` barred a live registry: of what answers, or did in the last 2 minutes, no announcement says that it cannot be used. (c) 16 dead registries, there first, kept the good one out: one that did not answer is behind all not tried yet, and is tried for 10 s only (behind 16 dead ones the good one was read after 20 s, behind 40 after 4 min). (d) Found by looking for more: (b) held for a Node that is read, and for the registry that this program's own Node is registered with (`ToRegister`), by a sign-in or by a priority of 100. **The review of 2673714 (12-23):** (c) held only in a test that handed the list over every second; `Look` does so when it changes. All that were found are kept (at most 1,024) and the 16 listed are chosen anew with every choice, tested through `Look`. A registry takes over from Nodes that answer only after 10 s live without a break (one that answered 1 s in 11 left ten Nodes unsure for 243 of 440 s, now for none), and one that keeps breaking off counts as out. What the Nodes had stays for 60 s, not confirmed, and `Sources::not_in_it` counts the Devices for "Now reading <registry>. N devices seen before are not in it", with the offer to name a registry. What stays: a stranger's registry that does answer takes over from the Nodes, as IS-04 has it; and a stranger who announces a new, better, dead address every few seconds keeps a good one out for as long. Naming the registry is the remedy for both. **Found by the fuzz targets (12-23):** a registry on trial could fill the whole budget and keep it when the Nodes' lists came: up to twice the bound. Now it holds at every step: Nodes share evenly, but none loses what it holds because more are announced (one keeps up to an eighth of all); a registry beside them and what was there before have what the Nodes leave; named registries have equal parts and what is over is put out and counted. And a mirror woke its driver over and over while a read by ID kept the next walk waiting. **From this a rule for tests: through the piece that will call it, not with a caller of the test's own.** **Not here:** DNS-SD over unicast DNS, which IS-04 prefers for registries ("Discovery", "Unicast vs. Multicast DNS-SD") and `anyway-dns` has not: a registry in another subnet is named by a person. The `ver_` records of a Node (it is read by the clock instead). IPv6 |
| K | A program that is the controller with no screen, for the proofs below and for a person at a terminal: list, watch, connect, hold, take, undo; Ctrl-C cancels what is not due, and an undo works in a new run | `tools/anyway-nmos-control`; `examples/mock-node` there, a made-up device (our own Node side with no audio), which can refuse | `tests/cli.rs` over loopback TCP; `scripts/nmos-control-check.sh`: with the real multicast DNS, each computer in a network namespace of its own: nodes read with no registry, the registry that comes, five held of which one refuses, the registry killed, and nothing announced by looking | done. A take has no default lead time: `take now`, or `take SECONDS`. Not here: BCP-004 caps are not judged, only the transport |
| L | Fuzz targets, each with what the reviews taught as its checks: `nmos_link`, `nmos_sources` (pages, Grains and ends in any order), `nmos_announced`, `nmos_take` (IS-05 answers in any order) | `fuzz/` | CI job "Fuzz targets", and every night | done. They found two faults in `Sources` and the mirror on their first day (see J). Last runs (12-23): `nmos_link` 7.2 million inputs, `nmos_announced` 700,000 and `nmos_sources` 59,000 scripts in 2 min each (425,000 in 10 min the day before), `nmos_take` 107,000 scripts in 10 min, nothing found. Each was tried on code with a guard taken out: the comparison before a request, asking again who answers, a stranger at the address, a registry that is not read, a forged announcement, a wrong port or source shown as active, the bound of memory, a walk that waits, a link to loopback: all found. (Not with libFuzzer's `-fork`, which passes over an input of the corpus that fails: run the corpus without it first, as CI does.) |
| M | `docs/nmos-controller.md`: what it does, its limits, what was measured | docs | review | written |

Piece A after the review of 12-22: the verdict has three values, not two.
`Satisfied` only when every constraint of a set was evaluated and met;
`NotSatisfied` only when every enabled set has a constraint that was
evaluated and failed; otherwise `Unknown`, with what was not evaluated and
why (a parameter this crate has no name for, an unknown keyword, a value
of the wrong type, a list over 256 values, a parameter of the stream not
known). `evaluate_caps` checks `caps.media_types` first. One set that
cannot be read is kept in its place, marked, and does not spoil the
others. Packet times compare in whole frames when the sample rate is
known, and within 0.5 % when it is not. The grey cells' words for
`Unknown` are Route's: "may not fit: <what> not known".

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

- The listeners' move onto `anyway-http` (waits for its beta.11, and is done once), and with it the second review's point about places: a newcomer's connection protected for a short time, and evictions limited a second, so that one host with ever new addresses cannot throw an honest client's idle connection out each time.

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
