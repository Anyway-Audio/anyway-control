# Changelog

What a user of each crate will notice, release by release.
docs/changes.md has the long form (to `0.1.0-alpha.7`). Until 1.0 any
release may break the API; each break is marked "Breaking".

Primo Mobile was renamed Anyway Control on 2026-12-17. Entries below this
note were written under the old names and stay as written.

## 0.1.0-beta.16 (2027-01-02), the shapes of Anyway Route 1.0, every text of a device by number, signed programs for macOS

The nine crates on crates.io move to `0.1.0-beta.16` together, each requiring the others at exactly that version. They require the crates of Anyway Base at `0.1.0-beta.16` at least, as `0.1.0-beta.15` did. The breaks are marked below.

- **Added** (`anyway-control-face`): the shapes of Anyway Route 1.0, each NotImplemented until a host does it. AnywayRoutes is in the face now (feature `engine`, class version 2, `Host::routes`): Take, the sets, a computer's place. AnywayDevice class version 3: GetChecks and GetReport. AnywayEngine class version 8: GetClocksHeard. A standard Identify object (`Host::identifies`), a send's address over SetEndpointAdaptationData (`Host::moves_sends`), a channel taken out of a send (`Host::takes_send_gaps`), device states 5 to 7, the register of alerts and checks, and `request`, a controller's calls of the new members. A host that implements none of it answers as before, but for the class versions.
- **Added** (`anyway-control-face`): every English text of a device by number, for a screen in another language. AnywayDevice is class version 4: GetTextDetails (method 3.19) answers the message numbers and details of any text the device gave (history lines, events, device states, the Dante output blocks' texts), and GetRefusal (method 3.20) why this session's last command was refused, in words and by number. No entry has a field more, so older controllers and older devices go on as they did. A host gives them with `Host::text_details` and `Host::refusal`. NUMBERS.md, "Texts by number".
- **Added** (`anyway-control-device`): `Object::reason` and `Context::refused`: an object can say why a command failed, and the session's last refused command is kept.
- **Added** (`anyway-control-discovery`): TXT `place=` (`AnywayKeys::place`). **Breaking**: `AnywayKeys` has a field more; `AnywayKeys::new` is unchanged.

- **Breaking** (`anyway-control-face`): the test engine `VirtualEngine` has a field more, `clocks_heard`. Code that writes it out in full adds `clocks_heard: None`.
- **Added** (`anyway-control-net`): the web listener can send a body without an end, sound for a page's `<audio>` say: `StreamSource`, `Streamed`, `StreamRefused` and `WebOptions::with_stream`. Off unless a host gives one. The host bounds how many there are (409 and 503 are its answers): the listener has no bound of its own for them, and any page that can reach the listener can ask for one.

- **macOS**: the programs of a release are signed with a Developer ID and notarized by Apple, so a copy downloaded with a browser runs too. A release without the signing secrets fails (docs/packaging/macos-signing.md).

## 0.1.0-beta.15 (2026-12-30), Dante output blocks: streams of 1, 2, 4 or 8 channels for Dante receivers, passed on between engines

The nine crates on crates.io move to `0.1.0-beta.15` together, each requiring the others at exactly that version. They require the crates of Anyway Base at `0.1.0-beta.16` at least, as `0.1.0-beta.14` did. The breaks are marked below; both are in `anyway-control-face`.

- **Added** (`anyway-control-face`, feature `engine`): AnywayEngine is class version 7: the Dante output blocks (methods 3.29 to 3.38, property 3.13, module `dante`). A block is one stream of a fixed address, session and size that a Dante receiver subscribes to as one device, with a name, a label for each channel, a delay of 5 or 10 ms and a home engine: GetDanteBlocks (pages of 8, in priority order, with the engines of the chain, each a node or a conductor and its rank), AddDanteBlock, RenameDanteBlock, SetDanteLabel, SetDanteBlockDelay, SetDanteBlockHome, TakeOverDanteBlocks, GetDantePresence (what another engine of the chain needs to place blocks, and whether it could send none now: no clock or no wired network), SetDanteBlockOrder (the priority of the blocks, top first, at most 256) and RebalanceDanteBlocks, and the property DanteBlocks, which raises only their generation. SetDanteChain takes a rank for each engine (`dante_rank`: none, primary, secondary), and its form without ranks still decodes and ranks none. A label has no comma and no line break, a block's name no line break (ParameterError). New groups `dante_engine_kind`, `dante_rank` and `dante_fit`, and flag 16 of `dante_line_flags`, away from home. The host has `EngineFacts::dante_blocks` and `EngineFacts::dante_presence` and nine new `Change` variants (`AddDanteBlock`, `RenameDanteBlock`, `SetDanteLabel`, `SetDanteBlockDelay`, `SetDanteBlockHome`, `TakeOverDanteBlocks`, `SetDanteBlockChain`, `SetDanteBlockOrder`, `RebalanceDanteBlocks`); an added block is answered as `Applied::DanteLine`, and pushed as `Notice::DanteLines`. **Breaking** for an engine that has blocks: GetDanteLines, AddDanteLine, AcceptDanteReceiver, SetDanteDelay and SetDanteSetUp answer NotImplemented and DanteLines is never raised; RemoveDanteLine, SetDanteRoute, SetDanteChain and the document work on its blocks. An engine without blocks is as in class version 6, and answers NotImplemented to each new member. In the test helper `testing`, `VirtualEngine` has new public fields, `dante_blocks` and `dante_presence`: a literal without `..Default::default()` gets it.

- **Added** (`anyway-control-face`, feature `engine`): SetDanteSetUp (AnywayEngine class version 6, method 3.28): a person's word that the receiver of a Dante line is set up in Dante Controller, kept with the line by the host, so that every controller reads it (flag 8, `dante_line_flags::SET_UP`). Nobody checks it, and it does not say that the receiver plays. The host gets `Change::SetDanteSetUp`; version 5's members are unchanged, and an engine of version 5 answers BadMethod.

## 0.1.0-beta.14 (2026-12-27), the Dante lines, what the alerts say as numbers, a quiet device read again within 30 s, a take that does not wait for a busy device

The nine crates on crates.io move to `0.1.0-beta.14` together, each requiring the others at exactly that version. They require `anyway-http`, `anyway-dns`, `anyway-conformance` and `anyway-trust`, crates of Anyway Base, at `0.1.0-beta.16` at least. Moving from beta.13 your own code needs a change only if it writes out the test engine in full (below); if it uses `anyway-dns` through Base or by itself, read the Base entry: on Linux and Android a program that shares port 5353 by `SO_REUSEPORT` alone and starts after ours can no longer bind it.

### What breaks, and what to change

One, in a test helper. `scripts/semver-report.sh` finds no other break against `0.1.0-beta.13`, and a check of `anyway-control-nmos` (features `controller`, `is12`, `is12-net`, `registry`), `anyway-control-net` and `anyway-control-client` with all their features finds none either.

1. `anyway-control-face`, **Breaking:** `VirtualEngine.dante`, `VirtualEngine.dante_document` and `VirtualEngine.alert_details` (feature `engine`, module `testing`): `VirtualEngine` has three more public fields. **Change:** a literal `VirtualEngine { .. }` that names every field gets `dante: None`, `dante_document: None` and `alert_details: None`, or ends with `..Default::default()` (it implements `Default`). The AnywayEngine class is version 5 now; a controller that reads class versions finds the new methods only on an engine that answers 5.

### New

- **Added** (`anyway-control-face`, feature `engine`): AnywayEngine is class version 5: the Dante lines (methods 3.19 to 3.27, property 3.12, module `dante`). A line is a stream whose address never changes, for one Dante receiver that a person subscribes to it once in Dante Controller; a controller reads the lines with their states in pages of 16 (GetDanteLines; the property DanteLines raises only their generation, so that no change is too long for a slow reader), adds and removes one, chooses what each channel carries, accepts another receiver under the same name, sets the delay and the computers that carry the lines, and passes the whole from one engine to another (GetDanteDocument, PutDanteDocument). No state says that a Dante receiver plays: that is never known. An engine without `EngineFacts::dante_lines` answers NotImplemented. `Refused` has two new reasons, `InTheWay` (InvalidRequest) and `NotYet` (ProcessingFailed). In the test helper `testing`, `VirtualEngine` has two new public fields, `dante` and `dante_document`: a literal without `..Default::default()` gets both. A channel whose source may be another device than the one chosen says so (states 6 and 7), and the source it has, given again, accepts that device.

- **Added** (`anyway-control-face`, feature `engine`): GetAlertDetails (AnywayEngine class version 5, method 3.40): what the standing alerts say as message numbers and typed details, for a screen that writes the sentence in its own language. Everything else is as it was: GetAlerts gives the English text whole, and an alert is acknowledged with it. An engine without `EngineFacts::alert_details` answers NotImplemented. `numbers.json` has a new group, `detail_kind`. In the test helper `testing`, `VirtualEngine` has a new public field, `alert_details`: a literal without `..Default::default()` gets it.

### Changed

- **Changed** Anyway Base `0.1.0-beta.16`: `anyway-dns`, `anyway-http`, `anyway-conformance` and `anyway-trust` are required at that version at least (they were beta.15, beta.15, beta.15 and beta.11), and the lock files take it. What it does to a program that uses `anyway-dns` (the programs `anyway-control` and `anyway-nmos-control`, and the crates `anyway-control-discovery` and `anyway-control-nmos-net` with their features that browse or announce): on Linux and Android the multicast DNS driver no longer sets `SO_REUSEPORT` on port 5353, so that two drivers on two cards of one computer no longer take each other's packets and find nothing; a program that shares port 5353 by that option alone and starts after ours can no longer bind it (Avahi and systemd-resolved are shared with as before, by `SO_REUSEADDR`). From beta.15: a registry that a DNS server names is no longer taken as gone when one record of its list cannot be read (it was, for up to five minutes), what is whole is told after 2 s instead of waiting for the slowest name, and a card with a 169.254 address is used on Windows. Control's peer filters already leave link-local IPv6 out (`anyway-control-net` and `anyway-control-nmos-net`, `peer.rs`). `anyway-nmos-control --conformance X=strict` for one standard is tested as the statements print it (`aes67=strict`, `ptp=strict`, `st2059-2=strict`, `st2110-10=strict`, `st2110-31=strict`, `aes70=strict`, `nmos=strict`: accepted, and only `nmos` changes what it does). The statement in docs/conformance names the standard "AMWA NMOS" now, as Base writes it. Nothing in Control's API breaks by it. A program that depends on these crates takes Base beta.16 too.

### Fixed

- **Fixed** (`anyway-control-face`, feature `engine`, the Dante lines): a host that counts `Wait` (the seconds until AddDanteLine will do) down and announces it raised the generation of the lines 35 times in 35 s, to every controller. `Wait` is read as it is and left out of what is compared; a controller counts it down itself. The generation begins at 1 again with the engine.

- **Fixed** `anyway-control-nmos` (feature `controller`): a Take could be told by `Operation::wake_at` (and so `Take::wake_at`) to wake "now" where `poll` had just given nothing: `poll` marked an item's transport file, grown old, as to be read again, which lifted what held the item back, and only the next `poll` read the item. A program that loops on `poll` until nothing and then sleeps to `wake_at` went round once more at no time (found by the regression audit, seed 4463 of the random test; with devices that ask for waits of all kinds, as other makers' do, it was likelier). `poll` now asks the same rule again after such a marking, so that what it finds and what `wake_at` says agree. Nothing changes in the API.

- **Fixed** `anyway-control-client` (B-2026-12-22-d, the library's part): a mirror of a device that went quiet (another controller called DisableNotifications, or the device ended a subscription and does not let it be made again) showed old values as `Stale` for as long as the slow re-read took to come to them: 10 minutes, and one value in 5 s, so 300 gains took 100 minutes. While the device is quiet, each value that is `Stale` for that is now read again within `MirrorLimits::quiet_recheck_ms` (30 s by default), one at a time and at least 1 s apart, those values only (a pass over 100 of them takes 100 s, and sixteen controllers send such a device 16 commands a second in all, for as long as the silence lasts). A value read so is `Stale` still, and announced when it differs. **Added** `MirrorLimits::quiet_recheck_ms` (0: as before). The page (`anyway-control-web`) takes the mirror's options by name (`quietRecheckMs`). What Route's page and phone do with their own objects stays in Route.

- **Fixed** `anyway-control-client` (a regression of the entry above, found in review): while any value of a quiet device was `Stale`, the slow re-read of all the other values (`recheck_ms`, 10 minutes) stopped, for ever when a subscription was gone for good, so a silent change of another value showed as `Current` for hours. The two passes now have a timer and a cursor each, and neither starves the other (the one that has waited longer goes first).

- **Fixed** `anyway-control-nmos-net` (review of the take that waits 250 ms for a bare `503`): with less than 1 s of the call's time left after the pause, the `503` is kept and the Take says the device is busy, not that it does not answer.

- **Fixed** `anyway-control-net` (device server, review of the yield after a slow turn): the time of the look is stamped before the yield, not after it (another task of the thread may hold it for long once woken); and a deadline that passes within 100 ms of the last look is shown by a look of its own, not after up to 100 ms of going round the loop.

- **Fixed** `anyway-control-net` (feature `device`): with one worker thread, a controller that kept its time could still be closed after a very slow command of another one (6 of 360 turns arranged to do it): the server's read of its connection found nothing, though its keep-alives were in the system, because the runtime had not looked at the sockets since the turn began, and that was taken for silence. Silence is now judged by when the runtime last looked (the server yields after a turn when more than 100 ms have passed since), so a very slow turn delays the judgement by one turn and never replaces it. Nothing changes in the API. On Windows the server lets the runtime look three times, not once: when a read finds nothing, the first look there may only take back the socket's old request, and the second asks anew and sees the bytes. With one look a controller that kept its time was closed after a very slow turn (4 of 4 runs of the test `long_turns_all_the_time_keep_the_heard_and_close_the_silent` on a real Windows 11 machine).

- **Fixed** `anyway-nmos-control` and `anyway-control-nmos-net` (feature `controller`): a take of 15 or more Receivers from one device needed 1.1 s because a read that a device refused with a bare `503` (no `Retry-After`: what Anyway's own devices say while the place of a connection closed a moment ago is not free yet) was waited out for a whole second. Such a read is now asked once more after 250 ms before the take waits at all. A `503` that says how long to wait, a second one, and a request to change are as before. Nothing changes in the API.

- **Fixed** (`anyway-control-net`, `anyway-control-device`): a controller that kept sending its keep-alives was closed for silence when the server's own turn took over three of its intervals (a flood answered, a command that takes long). The server read each connection once in a turn, stamped what it read with the time before the reads, then judged silence by a later clock. A session is now closed for silence, and its locks released for silence, only if a read of its own connection, begun after its deadline, found nothing: a slow turn delays the judgement by one read and never replaces it, and a controller that goes quiet is still closed. New: `Device::read_empty(session, at)`, which `anyway-control-net` calls; a host that never calls it has silence judged by the clock of `handle_timeout` as before. The code is the same in `0.1.0-beta.10` and before, so those have the fault. Known gap: with one worker thread, a read can find nothing although bytes are in the system's buffer that the runtime has not seen yet; rare, and a later change.

- **Fixed** `anyway-control-nmos` (feature `controller`, `controller::sources::Sources`): when a registry that was found dropped, its first socket to end could make `Sources` read the next one, and the other sockets were then put down to be closed and stayed so when they ended by themselves a moment later: the caller was asked to close what was gone. Our own reader ignores that; another program that closes what it is asked to close, may not. Harmless in our programs. Found by the night's random test.

- **Fixed** `scripts/install.sh`: a token in `GH_TOKEN` or `GITHUB_TOKEN` that has expired or been revoked is answered by GitHub with 401, which the script took for an attack on the download: it said REFUSED. It says now that gh is not signed in, or its token is no longer good, and what to do (`gh auth login`), at the first read of the tag and at the later check that the tag's commit is on main and at the build attestation too. Nothing is installed in either case. Only gh's own 401 line counts, never beside another error.

## 0.1.0-beta.13 (2026-12-25), programs to download, output groups and blocks of outputs, a take of many receivers that works

The nine crates on crates.io move to `0.1.0-beta.13` together, each requiring the others at exactly that version. They require `anyway-http` at `0.1.0-beta.14`, `anyway-dns` at `0.1.0-beta.13` and `anyway-trust` at `0.1.0-beta.11`, crates of Anyway Base.

### What breaks, and what to change

One, in a test helper. `scripts/semver-report.sh` finds no other break against `0.1.0-beta.12`; what is new in the `controller` feature is additive (`Failure` and `Config` are `#[non_exhaustive]`, the new methods of `Host` and `EngineFacts` have defaults).

1. `anyway-control-face`, **Breaking:** `VirtualEngine.output_groups` (feature `engine`, module `testing`): `VirtualEngine` has a new public field. **Change:** a literal `VirtualEngine { .. }` gets `output_groups: Vec::new()`, or ends with `..Default::default()` (it implements `Default`).

### New

- **Programs to download.** `anyway-control`, `anyway-nmos-control` and `anyway-nmos-registry` are on the release page as ready-made archives (`.github/workflows/release.yml`, started by a `v*` tag): Linux x86-64 and arm64 (glibc 2.35 or later; both also static, on musl), macOS on Apple silicon (not signed or notarized yet) and Windows x86-64 (not signed). Each has the licence texts and third-party notices, a `SHA256SUMS` file and a build attestation (docs/verifying-downloads.md). `scripts/install.sh` downloads, checks and installs them on Linux and macOS.
- **Outputs in blocks** (`anyway-control-face`). `Host::more_outputs` lists output ports whose numbers don't follow on from the others, as of a second sound output of the machine (257 and on). They are listed, named and routed to like the others; AddPort and DeletePort go on meaning the ports of `Host::ports`. The contract (ascending, after the last of `ports`, none twice, at most 65,535) is asserted in a debug build, and a receiver's channel map is checked against the outputs with their numbers made once (10,000 entries with 1,024 outputs took 35 ms).
- **Output groups** (`anyway-control-face`, feature `engine`). AnywayEngine is class version 4: GetOutputGroups (method 3.17) and OutputGroups (property 3.11) say which sound device of the engine's computer each output port is of, and whether it is there (`EngineFacts::output_groups`, none by default). The group that is the computer's own choice says which output the computer uses now (Next, NextID; both empty when the host gives no ID), and MoveSpeakers(id) (3.18, `Change::MoveSpeakers`) has it play there, only while it is silent and only on the output the person was shown.
- **Which engine is this** (`anyway-control-face`). AnywayDevice is class version 2: GetInstance (method 3.16) and Instance (property 3.7) answer 16 random bytes the host drew when it started (`Host::instance`; none by default, which answers NotImplemented). A controller can tell one device at two addresses from two devices with one device ID (cards cloned from one image). It is no authentication. `numbers::DEVICE_CLASS_VERSION` is new; `CLASS_VERSION` stays 1.
- **A new receiver flag** (`anyway-control-face`): 1024, `flags::CHANNELS_MISSING` (`channels_missing` in `numbers.json`): the send lost channels this subscription uses, and the others play on.
- `anyway-control-nmos` (feature `controller`): `Config::per_address` and `Failure::Busy`; `anyway-control-nmos-net`: `Head::retry_after`.

### Fixed in `anyway-nmos-control` and `anyway-control-nmos` (feature `controller`)

- **A take of 15 or more Receivers from one device** left part or all undone, with "the sender's device did not answer; nothing was sent (the answer could not be read)". Anyway's own devices answer eight connections from one address at once and say `503` to the ninth, and a `503` to the read of a Sender's file ended the item. A Take now holds its calls to one address, of every kind together, to `Config::per_address` (5 by default; a request to change may take one more place), and a `503` to a read before the change is a wait and a new try: at the device's `Retry-After` (a second if it says none, 250 ms to 10 s), at most 20 times, never past the time of a scheduled take. What is still busy then is said as "the device was busy (503); nothing was sent". Against five real Routes (beta.5), takes of 10, 15, 30 and 50 Receivers, 20 each: all 2,100 changed (before: 15 Receivers 88 of 300 reported done, 30: 176 of 600, 50: 199 of 1,000). A `503` to a request to change is as before.
- **A take that never ended**, with some changes left at "waiting for the device": a device took no request for several Receivers or Senders at once (`404`, `405` or `501`) and, while that request was out, something else answered at its address or it no longer said who it is. Those changes now end with that as the reason, and nothing is sent. After `stop_unsent` (on a `Take` or an `Operation`) a device that had refused the request for several was still sent each change alone: now none follows (`Outcome::Stopped`), and a stopped change stays stopped, whatever a read still out says. A read of `/active` still out kept its place for ever, so with `Config::parallel` of 1 a change already sent never got its confirmation: the place is given back.
- **The words** where a Take stops because something changed meanwhile: a device reached through another network card was said to be "at another address", with the same address behind it; now the card is named by its address. A sender whose transport file is another one at the same place is said to have that, with the file's path.
- **The registry in use** could go from the list, though it had just answered, when this computer's network changed and more than 64 registries were remembered: the best word on an address that answers, or did in the last two minutes, is now the last to be forgotten. Nodes that were known already were not read when the registry in use was found no more while it still answered: the list stayed empty until something found changed again. `Sources::take_events` could tell a resource as removed that it had never told as added; it now keeps the IDs of what it told (some 30 bytes each).
- `list` of `anyway-nmos-control` with a `--wait` under 6 s said that no registry and no Node was found where two were there and a person had to choose. It says that now.

### Fixed in all three programs

- **Fixed** `anyway-control`, `anyway-nmos-control` and `anyway-nmos-registry`: a program that could not write its output (a full disk, `/dev/full`) panicked (exit 101) with a message that went to the same place, so nothing was seen. It now ends with exit 1 and one line on stderr (`anyway-control: cannot write its output: No space left on device (os error 28)`). A closed pipe (`anyway-control ... | head`) used to panic too; it now ends quietly with exit 141, as a shell command does.

### Fixed in `anyway-control-nmos`

- When an immediate activation (`activate_immediate`) is refused by the device (a `400` or `500`), `/staged` of that Sender or Receiver goes back to what it was before that request, not to `/active`, so earlier staging stays. Before, what the refused request staged stayed there, and a later request for another Sender used it. It holds for `PATCH` and for the bulk endpoints, each entry for itself; scheduled activations (`202`) are as before. If anything staged more meanwhile, that is kept and nothing is put back (`Connection::staged_back`, new).

## 0.1.0-beta.12 (2026-12-23), an NMOS controller for a terminal, the secure transport in a WebSocket, every IS-12 change told

The nine crates on crates.io move to `0.1.0-beta.12` together, each requiring the others at exactly that version. They require `anyway-http` at `0.1.0-beta.14`, `anyway-dns` at `0.1.0-beta.13` and `anyway-trust` at `0.1.0-beta.11`, crates of Anyway Base.

### What breaks, and what to change

Two breaks, both in `anyway-control-nmos` and behind a feature that is not on by default (`controller` and `is12`). `scripts/semver-report.sh` cannot see them: it checks the default features and `registry`.

1. **Breaking** (`anyway-control-nmos`, feature `controller`; on crates.io in `0.1.0-beta.11`): the last argument of `Operation::new` and of `Take::new`, and the one of `compare`, is now `&dyn Now` (a trait) where it was `&dyn Fn(Uuid) -> Option<Shown>`. **Change:** pass `&AsHeld { held, peers }` (`held`: the mirror or all sources, `peers`: the filter of addresses that may be called) for what a mirror holds; for anything else, implement `Now` (`sender` and `target`). Both are in `controller::connect`.
2. **Breaking** (`anyway-control-nmos`, feature `is12`): `ncp::monitor::Observation` has a new field, `taken`: another number at every activation, also one that changed nothing. **Change:** give a count of the activations; with a constant, only those that change something are seen.

### Changes

- **Fixed** (`anyway-control-nmos-net`, feature `registry`): the first connection after all places were taken and then let go is answered. It was refused with 503.
- **Fixed** (`anyway-control-net`, features `web` and `websocket`; `anyway-control-nmos`, feature `is12-net`; `anyway-control-nmos-net`, feature `registry`): a peer whose connection is ended while it still sends reads what was said last. The connection was closed with its bytes unread, which resets it, and on Windows a reset takes away what was not read yet. Measured there: of 240 AES70 WebSockets closed for a message that is too long or is not OCP.1, whose page read only after it had sent, none was told why; of those that read all the time 235 were. The server now ends its sending side and reads on until the peer closes, for at most 1 s and 1 MiB (`anyway_http::goodbye`), with the session's place free meanwhile. For AES70 over TCP and TLS too, whose last words are Exception notifications.
- **Fixed** (`anyway-control-nmos`, feature `is12-net`; `anyway-control-nmos-net`, feature `registry`): a client's own close of a WebSocket is answered with one (RFC 6455 section 5.5.1), which it was not.
- **Fixed** (`anyway-control-nmos`): an IS-05 or IS-08 body is read only in the form its schema has. A mode given as an object (`{"activate_immediate":null}`), and an object given as a list of its values, were taken as if they were right; they are answered 400. A program that counts or checks a request before handing it over could read it as something else than this crate did.
- **Fixed** (`anyway-control-nmos`): what a registry refused for want of its parent (a Sender whose Device it had refused) is sent once it takes the parent. It stayed missing until it changed itself.
- **Fixed** (`anyway-control-nmos`): a resource whose registration was on its way when its registry disappeared (from the list the program gives) is sent to the next one. One that still held the Node was never sent it.
- **Fixed** (`anyway-control-nmos`): a Node whose registry disappeared (from the list the program gives) asks the others again, also when each of them had failed before. It asked none, and stayed unregistered until the list changed again. And a registry that comes to the list is asked at once, also in the wait that begins when all have failed.
- **Added** (`anyway-control-nmos`, feature `controller`): before the first change to a device its Node API is asked who it is, and nothing is sent when that is not the Node the registry names; a device without one must list the very Receiver or Sender, and the result says so.
- **Changed** (`anyway-control-nmos`, feature `controller`): the known gaps of `controller::take` listed in 0.1.0-beta.11 are gone (it went by a device's address without asking who answers there, and did not stop when a Receiver had another label or device than the person was shown): a change says which Receiver or Sender the person saw (`Item::on`, `Target`), and is not sent when that is another by now. `Operation::new`, `Take::new` and `compare` take a `Now` (`AsHeld` for a mirror or all sources) in place of a function. Who answers at a device's address is asked again while changes are still to go out.
- **Added** (`anyway-control-nmos`, feature `controller`): `controller::sources::Sources`, which registries and Nodes are read. The registries a person named, side by side; with none named exactly one that was found, as IS-04 has it, replaced only when it is out; the Nodes themselves only when there is no registry. What a source that is out holds stays in the list, not confirmed, and nothing is taken there. Two named registries that differ on a device, a transport file or a label are a conflict, and nothing is taken until they agree.
- **Added** (`anyway-control-nmos-net`, feature `controller`): the tasks that read the registries and Nodes (`controller::reader::Reader`) and carry out a Take (`controller::taker::carry_out`), over a transport given to them.
- **Changed** (`anyway-control-nmos`, feature `is12`): an activation that changes nothing is a new start for a status monitor too (healthy for the reporting delay, counters and messages reset), as BCP-008 has it. Repeated without a packet, or with nothing changed, it is that once in 30 s at most, so that a dead stream is not kept healthy. `Device::set_every_activation` turns that limit off.
- **Changed** (`anyway-control-nmos`, feature `is12`): each change that one message of a controller makes is told, in its order, as MS-05-02 has it. A property changed several times was told once, with its last value. A block's list of members is still told once for a message.
- **Added** `anyway-nmos-control`, an NMOS controller for a terminal: list, watch, connect, hold and take, undo. Ctrl-C during a take cancels what is not due yet and says for each whether that arrived; what an undo needs is in a file before the first change goes out, so that a new run can undo or cancel. Not published yet. `undo` names the take of another run and asks; `undo yes` doesn't ask.
- **Added** (`anyway-control-nmos`, feature `controller`): `Saved`, what an undo of one change needs, to be kept outside of the program and compared with what the device shows; `stop_unsent` of a `Take`; `Outcome::Off`, an undo to "off" that is judged by the enable and the other end and says what the device kept; `Outcome::Stopped`. `anyway-control-nmos-net`: `controller::taker::carry_out_until`.
- **Added** (`anyway-control-nmos-net`, feature `client`): `controller::client::Network`, the calls and WebSockets of the controller's tasks over real sockets, by `anyway-http`'s client.
- **Added** (`anyway-control-nmos-net`, feature `browse`): `controller::browse` finds registries, and Nodes where there is none, by multicast DNS, and announces nothing. What still answers stays listed when its announcement ends.
- **Added** (`anyway-control-nmos`, `anyway-control-nmos-net`, `anyway-nmos-control`): registries are found through the network's DNS server too (DNS-SD over unicast DNS, which IS-04 prefers), to read (`browse::Look`) and to register one's own Node with (`browse::ToRegister`): `controller::registries`. One is read, or registered with, at a private address in any subnet; its devices in other subnets are offered by prefix and called when a person allows it. A registry that was found is called only while the link that leads to it is the one it was found by, and was there all the while (`browse::Door`); after that link was lost, or this computer slept, it is shown with when it was last confirmed until it is found again. Another card that comes and goes changes nothing. On a computer with two network cards in subnets of the same numbers the way travels with each call, from what was found to the device it tells of (`controller::link::At`; `browse::Door::way` for `client::Network::with_ways`); two at one address on two cards are two, and a person chooses. `anyway-nmos-control --conformance strict` follows IS-04's rules for finding a registry to the letter (`browse::Dns::strict`), and docs/conformance says row by row what holds as delivered. One that a person named is contacted in every network. The locks of `controller` have one order, `controller::order`, which debug builds check.
- **Added** (`anyway-control-nmos`): `registration::Registrar::restart`, and `controller::switches::Switches` (feature `controller`): looking and showing, each turned on and off while a program runs, in an order in which nothing is announced that is not served.
- **Added** (`anyway-control-net`, features `secure` and `web`; docs/design/secure-control.md, "Inside a WebSocket"): a web listener whose server has a `secure::Security` takes the subprotocol `x-anyway-ocp1-tls`, which it refused before, and carries the secure transport in that WebSocket, with the keys, roles and pairing of the secure port. It is the device's side of a control page that can be approved: **no page uses it yet**. Such a session is `Via::WebSocketTls`. Its handshake shares the places, the deadlines and the turns of the secure port's. Its messages are at most 20 KiB (`ws::MAX_SECURE_MESSAGE_BYTES`).
  - A client that offers this subprotocol beside `AES70-OCP.1` now gets the secure one, where it got the plain one.
  - A server with several secure listeners has one set of places for their handshakes, where each listener had its own.
- **Added** (`anyway-control-net`, features `secure` and `controller`): `secure::controller::prove_over` and `ask_over`, which are `connect_unverified` and `ask_to_pair` over a stream already connected.
- **Added** (`anyway-control-web`, features `secure` and `secure-wasm`): a page's end of the secure transport in a WebSocket, `secure::Link` and in JavaScript `SecureLink`: bytes in and out, asking to be approved by six digits, and no byte of the page's to a device whose key has changed. A key that the known one signed for is followed. The module by itself, with its JavaScript, is 190,100 bytes gzipped (`tools/anyway-control-page-secure`). No page uses it yet.

## 0.1.0-beta.11 (2026-12-23), IS-12 status monitoring, IS-08 channel mapping, IS-09 system settings, the controller's side of NMOS (a library, no network client yet)

The nine crates on crates.io move to `0.1.0-beta.11` together, each requiring the others at exactly that version. `anyway-dns`, `anyway-http` and `anyway-trust`, crates of Anyway Base, are now required at `0.1.0-beta.11`.

### What breaks, and what to change

Nothing in the nine crates on crates.io: code that builds with `0.1.0-beta.10` builds with this release unchanged. `scripts/semver-report.sh` finds no breaking change against the last published version in any of them, and it now checks `anyway-control-nmos` with its feature `registry` on as well as with the defaults.

One break, in a crate that is not on crates.io:

1. `anyway-control-nmos-net`, **Breaking:** `announce::start` takes a new last argument, `system: bool`, whether to advertise a System API (`_nmos-system._tcp`). **Change:** pass `false` to advertise what you did before.

### New

In plain words:

- **IS-12 and BCP-008:** a device can be watched. Each Receiver and Sender has a status monitor, and a controller reads it over IS-12. What a device does not measure is never shown as healthy.
- **IS-08:** a device's audio channel map, which input channel feeds which output channel, can be read and changed through the Channel Mapping API, with every constraint checked.
- **IS-09:** a program can serve its system settings (`/global`), and a device can read them at start.
- **Taking other makers' devices:** the controller's side of NMOS exists as a library with no I/O: a mirror of what a registry or a Node holds, the IS-05 client, and `Take`, which changes many Receivers at once and says what was done. There is no network client in this release; a program brings its own.

Each, in full:

- **Added: IS-12 and BCP-008 status monitoring** (docs/design/nmos-is12.md). `anyway-control-nmos`, feature `is12`: module `ncp`, the MS-05-02 device model with a monitor for each Receiver (BCP-008-01) and Sender (BCP-008-02), and the IS-12 messages, with no I/O. What a program does not measure is never shown as healthy. Feature `is12-net`, the one part of the crate that does I/O (tokio): the WebSocket sessions, mounted on a program's own listener. A session may only read unless the program lets it do more. What waits for the sessions has a limit for each and one for all together (`ncp::net::Options`): at most 28.0 MB with the default limits, worked out from them, and 16.7 MB measured with everything full.
- **Added** (`anyway-control-nmos`, feature `controller`): `controller::connect`, the IS-05 client with no I/O, and `controller::take::Take`. An `Operation` changes Receivers or Senders of one device: it reads each `/active`, sends one `PATCH` or one bulk request (at once, at a TAI time, or staged only), and reads the device's own `/active` again; a Receiver is `Active` only when that shows what was asked. Refused (with the status and the device's words, cleaned and cut), no answer, "accepted, not done" and "changed since it was held" are each said for each Receiver. `undo` puts back what was active before. `Take` groups held changes by device and reports how many of how many were done, those not done first, and how old the list was that was decided on when that is 10 s or more. Nothing is called before `poll`. A Receiver's change that names a Sender carries that Sender as a person saw it (`connect::Shown`: ID, label, Device, and where its transport file is): it stops, unsent, as "Changed meanwhile: was X, is now Y" when the Sender is no longer that, or when its transport file, read again at that moment, names another stream. "Active" is said only when the legs the device shows are the stream's groups, ports and sources. Undo is held to what each device last showed, puts nothing back blind (`Undo::unread`), leaves what another controller set (`Undo::left`), and names a pending scheduled change, which `When::Cancel` cancels. A scheduled change is not sent once its time has passed. Links are called only through the caller's peer filter (`link::PeerFilter`, `link::Admitted`).
- **Added** (`anyway-control-nmos`, feature `controller`): `controller::mirror::Mirror`, a copy of what one registry's Query API or one Node's Node API holds, with no I/O. By subscriptions (one for each kind; the first Grain is the sync and has a bound of its own, 16 MiB) or, where there are none or the Grains are too large, by polling: an ask for what changed every 5 s, and a full walk for what is gone at an interval that grows with what a walk cost. It says when it is stale, why, and since when, keeps what it held, and syncs again after a backoff. After a loss, the same registry (by its Grains' `source_id`) is believed at once; with another, or one that cannot be told, what the new sync does not hold is kept for 30 s, not confirmed, so a registry that restarts does not empty the screen, and a link that flaps cannot keep a ghost. `Config::small()` for a small device, with `Mirror::set_pinned` for what the device itself uses (taken over the budget up to a byte cap of its own, read by ID at once and before every full walk), and one first Grain in memory at a time. `Mirror::as_of` says how old what is held may be; a walk has one deadline; a copy whose update was not taken is marked `Entry::outdated` and is not confirmed. What a walk of a polled registry does not hold waits 30 s before it goes; a full mirror syncs again when there is room; devices registered at v1.0 to v1.2 are asked for (`query.downgrade`). Bounded against the source: resources and bytes held (what is over is left out and counted), one resource too large is passed over and counted without losing the rest, pages in a walk, changes held for the caller. A resource is kept as its text: 2,400 Receivers cost 1.19 bytes of memory for a byte held (measured). `controller::link` reads every link a source gives: an address literal only, no userinfo, no loopback unless the source is on loopback, and a `ws_href` only at its registry's address; no `Link` header is followed. The bound is on memory: `Config::most_memory`, 69.4 MiB (3.4 MiB small) whatever a registry sends; 1,024 devices of 34 resources take 20.4 MiB, 24.7 MiB while they are first read. A polled registry is asked for a subscription again after an hour.
- **Added** (`anyway-control-nmos`): `Verdict::only_packet_time_unknown` names the one doubt that reading the stream's SDP settles, and `StreamParams::set_packet_times` takes what the SDP says.
- **Added: NMOS IS-08 and IS-09's server** (`anyway-control-nmos`; docs/design/plans/nmos-is08-is09.md).
  - `is08`: the audio channel map of a device (`Io`, `Action`, every constraint checked), the Channel Mapping API v1.0 as a request handler (`ChannelMapping`, `MapFace`), and a controller's side with no I/O (`is08::client`). `api::Api::set_other_apis` lists it under `/x-nmos/`. A platform whose Input got another identifier while it stayed the same can still take the old one (`MapFace::renamed`).
  - `is09::handle` serves a System API's `/global`; `is09::Reader` reads one at start, the next if it fails.
  - `anyway-nmos-registry --system FILE` serves a System API beside the registry, advertised as `_nmos-system._tcp` with `--announce`. `registry::Config` has a field `system`. **Breaking** (`anyway-control-nmos-net`, not published): `announce::start` takes whether to advertise one.
  - `registration::Registrar`: a call is given up after 5 s at most, however long the heartbeat interval, and a registry that forgets the Node under a longer interval is sent heartbeats every 5 s again. `registration::Registry::from_txt`: the first of a repeated TXT key counts (RFC 6763).
- **Added** (`anyway-control-face`): a stream that is on and that the device does not run, because its limit is reached, has a state of its own: `Fine::Held` (8), `SendFine::Held` (12), and `ErrorHalt` with code 6 in the endpoint's standard status. Before, a device could only report it as disabled. Both enums are `#[non_exhaustive]`, so a new variant breaks no match of yours.

### Fixed

- **Security** (`anyway-control-net`, features `websocket` and `web`): a WebSocket that sends pings, pongs or empty messages without end is closed with 1008. Each ping is answered, so that a few connections could slow every session of a device. A connection has 60 of them when it is new (`ws::IDLE_FRAMES`) and 10 more each second, of which it keeps up to 600: a client that pings ten times a second notices nothing. The same holds for a controller's WebSocket to a device.
- **Fixed** (`anyway-control-net`, `anyway-control-device`): a controller that kept sending its keep-alives was closed for silence when the server's own turn took over three of its intervals (a flood answered, a command that takes long). The server read each connection once in a turn, stamped what it read with the time before the reads, then judged silence by a later clock. A session is now closed for silence, and its locks released for silence, only if a read of its own connection, begun after its deadline, found nothing: a slow turn delays the judgement by one read and never replaces it, and a controller that goes quiet is still closed. New: `Device::read_empty(session, at)`, which `anyway-control-net` calls; a host that never calls it has silence judged by the clock of `handle_timeout` as before. The code is the same in `0.1.0-beta.10` and before, so those have the fault. Known gap: with one worker thread, a read can find nothing although bytes are in the system's buffer that the runtime has not seen yet; rare, and a later change.
- **Fixed** (`anyway-control-nmos`): `registration::Registrar` after a `409`. The Node is unregistered at the API version the registry's `Location` names and registered again at v1.3, as IS-04 requires, and so is any resource below it; before, it was never unregistered. Give the header with the new `Registrar::answer_at`; without it a `409` counts as a failure, as before.
- **Fixed** (`anyway-control-nmos`): `api::Api` names a Receiver in a Sender's IS-04 subscription only for an active unicast Sender, as IS-04 requires; for a multicast one it is null, whatever `receiver_id` IS-05 was given (`/active` shows that).
- **Fixed** (`anyway-control-nmos`): the wait between rounds of failure grows, to 64 s, for every refusal, until everything is registered (after a `409`, until a heartbeat is taken too). It went back to 1 s after any answer that was not a `5xx`, so a single registry that answered `409` was asked about 4,800 times in an hour.
- **Fixed** (`anyway-control-nmos`): a resource that changed at a registry that had restarted empty, before the next heartbeat, was refused there (`400`, no parent) and then left out when everything was registered again, until it changed once more. It is registered again with the rest.

### Changed

- Anyway Base `0.1.0-beta.11` (`anyway-dns`, `anyway-http`, `anyway-trust`), required on purpose, not by the range that admitted it.
- Docs: the share of the session table that one IPv6 /64 gets (three quarters of `Limits::max_sessions`, growing with it) and what a site with every controller in one /64 sets to have all of it. No change in behaviour.

### NMOS: what can be used in this release

- From crates.io, `anyway-control-nmos` `0.1.0-beta.11`: what `0.1.0-beta.10` had, and, by features, `is12` (the device model and the IS-12 messages, with no I/O), `is12-net` (the WebSocket sessions, which need tokio and `anyway-http`; `anyway-control-nmos` without this feature pulls in no tokio), `controller` (the mirror, `connect` and `take`, with no I/O), and, with no feature needed, `is08` and `is09`.
- Not on crates.io, so only from a checkout of this repository at the tag `v0.1.0-beta.11`: `anyway-control-nmos-net` and the program `anyway-nmos-registry` (now with `--system FILE`).
- Tested against the AMWA NMOS Testing Tool and on loopback only, as the design notes record (docs/design/nmos-is12.md): the controller's side (the mirror, `connect`, `take`), IS-08, IS-09 and IS-12 have not yet been run against another maker's device or controller.
- **Known gaps of `controller::take`:** it goes by a device's address and does not ask who answers there, so another device that has taken the address and has a Receiver of the same ID is changed in its place; and it does not stop when a Receiver has another label, or belongs to another device, than the person was shown (for a Sender it does). The next release asks before every change, and `Operation::new` and `Take::new` will change for it. Until then, do not build the controls of a live system on it.
- Not in this release: a network client for the controller's side (a program wires the mirror, `connect` and `take` to its own HTTP and WebSocket), IS-10, and IS-04 and IS-05 for a device of `anyway-control-face` out of the box.

### For contributors

- `scripts/semver-report.sh` also checks `anyway-control-nmos` with the feature `registry`.
- Fuzz targets `ncp_message`, `channel_mapping` and `channel_map_device`, in CI and the nightly run.
- `scripts/privacy-allowlist.txt` has entries for the synthetic link-local addresses of the controller's link tests.
- `scripts/web-common.sh`: a failed wasm build or a failed `wasm-bindgen` run now fails `web-size.sh` and `web-node-test.sh`; before, the size check ended green after a failed build (found by the secure-page work; the same two lines are on `feat/secure-page`).

## 0.1.0-beta.10 (2026-12-22), the NMOS registry's memory

Only `anyway-control-nmos` changes; the nine crates on crates.io move to `0.1.0-beta.10` together, each requiring the others at exactly that version. Nothing breaks: code that builds with `0.1.0-beta.9` builds with this release unchanged (`scripts/semver-report.sh` finds no breaking change in any crate). Anyone who runs the registry (`anyway-control-nmos` with feature `registry`, or the program `anyway-nmos-registry`, which is not on crates.io) should move to this release: `0.1.0-beta.8` and `0.1.0-beta.9` have the fault below.

### Security

- **Security** (`anyway-control-nmos`, feature `registry`, on crates.io in `0.1.0-beta.8` and `0.1.0-beta.9`; the program `anyway-nmos-registry`): the registry counted a resource as its JSON text, but holds it as values, which can take a hundred times as much. A Node of 211 kB with an attribute of its own made of many small objects was accepted and took 20.4 MB, so the limit of 64 MiB for all resources stood for about 6 GB (calculated from that one). Any peer that may register could do it. What is held is now counted as well (`Registry::held_bytes`), with a limit for all resources (`Config::max_held_bytes`, 512 MiB, past it 503) and for one (`Config::max_resource_held_bytes`, 4 MiB, past it 413). The limits on the text stay as they were. Ordinary resources are counted at 4.9 times their text (a Device) to 12.6 (a Receiver with BCP-004-01 Constraint Sets), so a store of resources above about 8 times is now full before it reaches 64 MiB of text. 1,500 Nodes with 51,000 resources in all are counted at 364 MB and take 325 MB, and none is refused; a Receiver of 250 kB, nearly all Constraint Sets, is still taken. The changes waiting in a subscription are held as text, as they were counted, and a list or a first Grain no longer copies a whole kind as values.
- **Security** (`anyway-control-nmos`): a request body is weighed before it is read, and one that would take more than 8 MiB of memory is answered 413: a registration, an IS-05 `PATCH` and a bulk request (`SenderPatch::from_json`, `ReceiverPatch::from_json`, `parse_bulk`). In earlier releases with IS-05 a body of 256 KiB could take about 25 MB (calculated) for as long as it was read; nothing of it stayed.

### NMOS: what can be used in this release

- From crates.io, `anyway-control-nmos` `0.1.0-beta.10`: what `0.1.0-beta.9` had, with the fixes above. It is a library with no I/O.
- Not on crates.io, so only from a checkout of this repository at the tag `v0.1.0-beta.10`: `anyway-control-nmos-net` and the program `anyway-nmos-registry`, as in `0.1.0-beta.9`.
- Not in this release: IS-12, which is not released yet.

## 0.1.0-beta.9 (2026-12-22), level meters, BCP-004-01 Receiver constraint sets

The nine crates on crates.io move to `0.1.0-beta.9` together, each requiring the others at exactly that version. Nothing breaks: code that builds with `0.1.0-beta.8` builds with this release unchanged (`scripts/semver-report.sh` finds no breaking change in any crate).

### New

- **Added: level meters** by the standard's own classes (AES70-1-2024 8.5.2, 8.6.4, 9.5).
  - `anyway-control-face`: `meters::Meters`, which a device that measures levels adds beside the face: a block `Meters` with a peak and an RMS `OcaAudioLevelSensor` per channel (inputs, outputs, received per output, sends) and four `OcaNumericObserverList`, each telling its group's readings in one notification every 100 ms: 40 notifications a second for two channels or sixty-four (about 42 kB/s at sixty-four of each kind). A channel not measured is `Unknown` and reads NaN, on its sensors and in a list. `Meters::watched` says whether anybody watches (and is told: notifications are on), so that the device measures only then, and makes every value unknown when nobody does. The sensors and lists are read-only and not lockable. Their roles are in the register (`numbers::roles`, and `roles` in `numbers.json`).
  - `anyway-control-device`: `controls::NumericObserverList`; `AudioLevelSensor::with_law`, `with_state`, `with_asked`, `state`, `set_min_interval`, `set_measured` and `read_only` (a meter made without them is as before); `Device::subscribed`, `Device::notifications_on` and `Context::subscribed`.
- **Added** (`anyway-control-nmos`): `bcp004`, the Constraint Sets of BCP-004-01 Receiver Capabilities: the model, the audio parameter constraints, and `evaluate` and `evaluate_caps`, which check a stream's parameters against a Receiver's `media_types` and sets. The verdict has three values. `Satisfied`: every constraint of an enabled set was evaluated and met. `NotSatisfied`: every enabled set has a constraint that failed, with which parameter failed first in the nearest set, what the stream had, what the set takes, and whether a set that is not enabled would fit. `Unknown`: neither could be shown, with what was not evaluated and why (a parameter or keyword this crate does not know, a value of the wrong type, a list over 256 values, a parameter of the stream not known). A set that cannot be read is kept, marked, and does not spoil the others. One part that was read and fails is a no whatever else could not be read, and a constraint with no keyword is met by anything. Packet times compare in whole frames when the sample rate is known, and within 0.5 % when it is not.

### Fixed

- **Security** (`anyway-control-nmos-net`, not published; the program `anyway-nmos-registry`): a client of a subscription's WebSocket that sent pings and never read made the registry queue an answer to each, outside its count of waiting bytes and with no limit, until the memory was gone (the same loop in another listener, not released, took 1.79 GB in 25 s). An answer is now written before anything more is read, a client that takes no bytes for 5 s is closed, and what waits to be written has a bound. The AES70 WebSocket (`anyway-control-net`) had such a bound already. A test fails when any WebSocket in this repository is made without one.

### NMOS: what can be used in this release

- From crates.io, `anyway-control-nmos` `0.1.0-beta.9`: what `0.1.0-beta.8` had, and `bcp004` above. It is a library with no I/O.
- Not on crates.io, so only from a checkout of this repository at the tag `v0.1.0-beta.9`: `anyway-control-nmos-net` and the program `anyway-nmos-registry`, as in `0.1.0-beta.8`, and new in that crate:
  - `node`, a bounded listener for a Node's own APIs (the Node API and the Connection API of `anyway-control-nmos::api`), written in pieces as the registry's is. When every place is taken, a newcomer whose address holds fewer connections than the address holding the most is given the place of the connection that has waited longest for a request, so kept-alive connections of two addresses cannot shut a third out.
- Not in this release: IS-04 and IS-05 for a device of `anyway-control-face` out of the box. The handlers are here; a program wires them to its own listener, as Anyway Route does.

### For contributors

- `publish.yml` takes `ref`, a full commit id on main's history, for a dry run only, so the whole check job can run on the merge commit before it is tagged (a pushed tag cannot be moved). A run with `dry_run` false refuses it, and the publish job does not start when it is set. docs/RELEASING.md, step 4.

## 0.1.0-beta.8 (2026-12-22), secure control (off by default), session limits, the mirror on a silent connection, an NMOS guard and registry

The nine crates on crates.io move to `0.1.0-beta.8` together, each requiring the others at exactly that version. `anyway-trust`, new on crates.io, is a crate of Anyway Base and is required by a range. First what breaks and what to change, then what is new, then what of NMOS can be used.

### What breaks, and what to change

1. `anyway-control-device`, **Breaking:** `Limits` has three new fields, `Limits::max_sessions_per_address` (default `Some(4)`), `Limits::max_sessions_per_ipv6_subnet` (default `None`: the table less a quarter, 12 of 16; read it with `Limits::ipv6_subnet_sessions()`) and `Limits::max_sessions_per_key` (default `Some(4)`: the sessions of one key of secure control, whatever its role). **Change:** a program that writes `Limits { .. }` out in full adds the three, or ends it with `..Limits::default()`. In behaviour: one network address now holds at most 4 sessions, and the addresses of one IPv6 /64 at most 12 together; past that a newcomer from there may take only the place of a dead session of its own. Loopback addresses, grants with no address and sessions whose grant is assigned (an approved controller) are not counted. Set `None` where many controllers share one address (behind a NAT). Before, one peer could hold every session and keep every newcomer out.
2. `anyway-control-device`, **Breaking:** `Limits::admin_seats` defaults to 1 (was 0), and `Grant` has a new field, `Grant::assigned` (set by the new `Grant::assigned()`). One seat of the table is kept for an administrator the host's policy assigned, or one from a loopback address or with no address; the last seat is never kept, so a device of one session serves whoever comes. An Admin role that every peer gets by default (a server with no policy) neither takes the seat nor counts. **Change:** a program that writes `Grant { .. }` out in full adds `assigned`; a policy that names its administrators calls `Grant::assigned()` for them; set `admin_seats` to 0 for the old behaviour. With the default limits everybody else now gets at most 15 of the 16 seats while no such administrator is connected.
3. `anyway-control-net`, **Breaking:** `ServerBuilder::start` refuses a server with no listener (`InvalidInput`): a device listens on at least one port (AES70-3-2024 8.4.2). **Change:** add a listener, or, for a server that serves only the streams `DeviceHandle::accept_stream` gives it, call the new `ServerBuilder::streams_only()`.
4. **Breaking:** these enums are now `#[non_exhaustive]`: `anyway-control-ocp1` `Pdu`; `anyway-control-device` `AddError`, `controls::PreampItem`, `controls::DeviceLock`, `controls::SwitchKind`; `anyway-control-client` `Style`, `IdentityRead`, `IdentityAnswer`; `anyway-control-face` `Latency`, `TimeSource`, `adaptation::SendDataError`. **Change:** a `match` on one of them from another crate needs a wildcard arm (`_ => ..`). Building their values is as before.
5. `anyway-control-face`, **Breaking (behaviour):** the endpoint of a redundant set's second path no longer stands for the whole receiver. `ApplyEndpointCommand` on it answers OK when it asks for the state the receiver is in and `InvalidRequest` otherwise; `SetEndpointUserLabel`, `SetEndpointChannelMap` and `SetEndpointAdaptationData` on it answer `InvalidRequest`. Before, Stop on one leg stopped both. `DeleteEndpoint` removes one leg, as before. **Change:** a controller sends these to the first path's endpoint.
6. `anyway-control-face`, **Breaking (behaviour):** a stream name, a unit identity (from the adaptation data or `IDExternal`), an endpoint label or a send name with a control character is refused (`ParameterError`), and one longer than `MAX_TEXT_LEN` (255 bytes) too (`ParameterOutOfRange`), in `AddEndpoint`, `SetEndpointUserLabel` and `SetEndpointAdaptationData`. Before, a line break in `IDExternal` added lines to the adaptation data, which then did not parse. **Change:** a controller checks the text a person types, or shows the refusal.
7. `anyway-control-face`, **Breaking (behaviour):** who made a change, and from where, is no longer told to a Viewer. `GetHistory` gives a session below Operator each line's source with the principal's ID, its name and the peer empty, and the `HistoryAdded` event, which every subscriber gets alike, always carries it so (the kind and the way in stay). **Change:** a controller that may see them (Operator or above) reads the line again with `GetHistory` when `HistoryAdded` arrives.
8. `anyway-control-ocp1`, **Breaking (behaviour):** one dynamic decode (`decode_value`, `skip_value`) makes at most 262,144 values through one `Reader` (`VALUE_ITEMS_DEFAULT`) and fails with `DecodeError::TooManyValues` past it. A `Value` is 32 bytes in memory whatever its size on the wire, so a 1 MiB answer of one-byte list items decoded to 32 MiB; it is now refused at 8 MiB. **Change:** a program that really reads more values in one decode sets its own number with `Reader::with_value_items`.
9. `anyway-control-device`, **Breaking (behaviour):** a session with `Role::Operator` can no longer lock a block (`SetLockNoWrite`, `SetLockNoReadWrite` and `Unlock` on an `OcaBlock`, the root block included), nor call `OcaMediaRecorderPlayer.Open`: both need `Role::Admin` and are answered `PermissionDenied`. **Change:** none unless your own access policy gives `Role::Operator` (no default does); an object that opens nothing but its own media can allow `Open` again in its `method_access`.
10. `anyway-control-device`, **Breaking (behaviour):** what an object under LockNoReadWrite raises is sent to the lockholder's subscriptions only (AES70-1-2024 clause 26 rule 5: only the lockholder reads the object), every event of it; a LockNoReadWrite on the device manager does so for every object (rule 10). Until now every subscriber was sent the values. The change of the lock state itself (property 1.6) still goes to all. When the lock ends, the last change of each property that was withheld is sent to those it was withheld from (at most 1,024 changes and 64 KiB are kept; an event that is not a property change is not sent later), so a controller subscribed to one property's changes still learns the value. The subscription manager's own events (NotificationsDisabled, SynchronizeState) are withheld by no lock. **Change:** nothing in a controller that takes PropertyChanged as it comes; one that must not show an old value meanwhile reads the lock state, or uses the mirror, which shows the values as `Stale`.
11. **Security, Breaking** (`anyway-control-nmos`): a web page of any site could change a node through the NMOS APIs. A `POST` with a `text/plain` body needs no preflight, and CORS only withheld the answer's headers: the IS-05 bulk `POST` was carried out and activated Senders and Receivers. Every request is now checked before anything is done (new module `guard`): a method that can change state, sent with an `Origin` the policy does not let write, is 403; a `Host` that is not an IP address, `localhost` or a listed name (`Api::set_host_names`) is 403, and a state-changing request with no `Host` is 400 (DNS rebinding); a `PATCH` of `/staged` or a `POST` to `/bulk` without `Content-Type: application/json` is 415. `api::Request` has two new fields, `host` and `content_type`, and is `#[non_exhaustive]`; `Cors` is `#[non_exhaustive]` and has a new policy, `AnyRead` (every origin may read, the listed origins may change things). A preflight answers a fixed `Access-Control-Allow-Headers` and no longer echoes the request's. **Change:** build a request with `Request::new` and the `with_` methods (`with_host`, `with_json`, `with_content_type`), not as a struct literal, and pass both headers of the HTTP request, or every change is refused; a `match` on `Cors` needs a wildcard arm; a node reached by a DNS name lists it with `Api::set_host_names`.

Deprecated, not broken: `anyway-control-net` `Server::builder` and `serve_tcp`. A server now says who may change its device: `Server::secured(device, security)` for approved controllers only once the device's owner turns that on (feature `secure`; a new `Security` is `Mode::Open`, and everyone may still change the device), or `Server::open_to_everyone(device)` for what `Server::builder(device)` did. For `serve_tcp(device, addr)` write `Server::open_to_everyone(device).tcp(addr).start()`, `addr` a `SocketAddr`. The old names still work, with a warning (a build that denies warnings must change them now), and go before 1.0.

Not breaking, but seen on the wire: a `Mirror` sends three more commands at the start of every sync (the device's versions, below) and holds two more subscriptions on the device.

### New

Secure control, off by default (docs/design/secure-control.md). **It has not had an independent review yet**; without the feature `secure` nothing changes.

- It uses `anyway-trust` (device keys, pairing by six digits and by a pasted line or QR text, the store of approved peers, removal, key changes), a crate of Anyway Base (https://github.com/Anyway-Audio/anyway-base), by a range: `0.1.0-beta.10` or later. What a controller may do, the mode and the device lock are here: `secure::{Role, Terms, Mode, DeviceLock, Settings, Book}`.
- `anyway-control-net`, feature `secure`: `secure::Security` with `Server::secured` and `ServerBuilder::secure_tcp` (OCP.1 over TLS 1.3, both keys proved), the modes open, secure and secure-strict, roles, the device lock, the AnywaySecurity object (64000), and `secure::controller` for the other end. With a new `Security` the device stays open to everyone, but only an approved admin (not a loopback session) may call DisableNotifications or lock the root block or a manager; `Security::break_lock` and `break_locks` break any AES70 lock locally. `Admission::peer_key` is filled over the secure transport.
- `anyway-control-device`: `Device::wrap_authorizer`, `Device::set_principal`, `Device::release_lock` and `Device::release_locks`. Lightweight subscriptions are answered NotImplemented on a session that came by `Via::Tls` or `Via::WebSocketTls`.
- `anyway-control-face`: the register has class index 6 (AnywaySecurity) and its object and members.

Devices (`anyway-control-device`, `anyway-control-net`, `anyway-control-face`):

- Exception notifications (AES70-3-2024 6.2.4.7; AES70-1-2024 9.2.3). A session the device ends itself (evicted for a newcomer, silent past its heartbeat, malformed data, a queue it does not read) is sent one for each event it held a Normal new-style subscription to, before the connection closes: `Device::take_last_words` gives them to the transport, and `anyway-control-net`'s server writes them (at most 128 KiB, given up after 5 s; `ServerBuilder::closing_limits(streams, last_bytes)` lowers what the closing streams may hold, by default 256 streams of 128 KiB). A Lightweight subscription's goes as a datagram to its destination. Each says CancelledByDevice, TryAgain true. An old-style subscription has no Exception form and ends unannounced. `anyway-control-ocp1` has the exception types as `ExceptionData::UNSPECIFIED`, `CANCELLED_BY_DEVICE`, `OBJECT_DELETED` and `DEVICE_ERROR`.
- `anyway-control-device`: `Refusal::NotImplemented`, so that a host's `Authorizer` can answer NotImplemented (8) for a method the standard does not require and the host chooses not to have (AES70-2-2024 B.3.0): the command is answered and nothing runs. `testing::Peer::adopt` is new.
- `anyway-control-net` (feature `device`): a server reads what is waiting before it closes a session for silence, so a machine that slept or was busy no longer closes controllers whose keep-alives have arrived.
- `anyway-control-net`: the device's server, its web listener and the controller offer a stream at most 64 KiB in one write. Windows takes one write whole whatever its size, and held up to a session's whole queue (1 MiB by default), or a page's largest file, for a peer that never reads, outside `Limits::max_queued_bytes`.
- `anyway-control-net` (feature `web`): a file is sent with an `ETag` (a strong tag of its bytes), and a request whose `If-None-Match` names it, or is `*`, is answered `304 Not Modified` with no body. Every answer is still `Cache-Control: no-cache`, so a browser asks each time and a file it holds is not sent again. No API change.
- `anyway-control-face`: `build` refuses a device whose root block already has one of the face's roles (`AddError::RoleInUse`), so a second `build` on one device leaves it as it was. The reset offset of an endpoint's counters goes when the host removes the endpoint on its own, not only at `DeleteEndpoint`. `adaptation::write` and `write_send` write a control character already held as U+FFFD, and `write` leaves out an empty identity, so what is served always parses.
- `anyway-control-face`: `FaceOptions::lock_everything` stays off by default (the device manager, the subscription manager and the root block are not lockable). Its documentation now says that this is a declared departure from AES70-1-2024 clause 26 rule 10 and AES70-2-2024 B.3.1, why, and what turning it on opens: one session's NoReadWrite lock on the device manager answers every other controller Locked, reads included. A lock covers the object locked: the device object repeats the transport object's endpoints (history, states, sends), so to hide the endpoints from other controllers, lock the device object too.

Controllers (`anyway-control-client`, `anyway-control-web`, the `anyway-control` program):

- The live mirror no longer shows an old value as `Current` on a connection that lives while its notifications do not. Values are `Stale` while another controller has notifications turned off (OcaSubscriptionManager 3.3 and 3.4, AES70-2-2024 Annex A), and what the device lists is read again afterwards: `Change::Notifications { on }`, `Mirror::notifications_on`. The mirror subscribes again, after 1 s doubling to 60 s, to an object whose subscription the device ended by an Exception notification, its values `Stale` until then. As a backstop it reads each watched value that can change again every 10 minutes, never two within 5 s, so sixteen controllers send a device 3.2 commands a second at most (`MirrorLimits::recheck_ms`; 0: never). An adapter that runs a mirror itself calls `Mirror::turn` when the new `Mirror::next_timeout` is due; `anyway-control-net`'s task and `session::Session` already do.
- A controller reads what edition the device is before it chooses a method that has two forms (AES70-1-2024, the compatibility rules of its introduction). `DeviceVersion`, `VersionRead` and `VersionReader` read GetOcaVersion and the class versions of the device manager and the subscription manager; `Connection::assume_version` and `IdentityReader::assume_version` take the result, and the `Mirror` reads them first, at every start and recovery (`Mirror::device_version()`). A device whose subscription manager is below class version 3 is sent AddSubscription and never AddSubscription2, and one whose device manager is below 3 is not asked GetManufacturer or GetProduct. A device that does not answer the reads is treated as before (the newer form first, the older on a refusal), and that fallback now works both ways.
- The mirror and another controller's lock against reading (LockNoReadWrite): the object's values are `Stale`, never `Current`; `Mirror::locked_by_another(ono)` and the new `Change::Locked { ono, locked }` say when; every value is read again when the lock ends. Learnt at once when the object, or the device manager, is watched, or from the first change the device sends of the object again; otherwise by the slow re-reads.
- `anyway-control-web`: a `notifications` change (`on`), a `locked` change (`ono`, `locked`), and the option `recheckMs`.
- `anyway-control watch` prints `# notifications off` and `# notifications back`, and `# notifications ended: <path>` and `# notifications back: <path>` for one object; `# locked by another controller: <path>` and `# lock ended: <path>`, with no value printed for that object meanwhile.

All crates:

- `anyway-control-model`, `anyway-control-ocp1`, `anyway-control-device`, `anyway-control-client` and `anyway-control-web` have `#![forbid(unsafe_code)]`, as the others had. No code changed: none of them had any.
- Closed on purpose, and staying so: `anyway-control-ocp1` `Value`, `KeepAlive` and `heartbeat::Due`, `anyway-control-model` `TypeDesc` and `OcaVariant`, `anyway-control-client` `Json`, `anyway-control-face` `PortRef`. A `match` on these needs no wildcard arm; a new variant would be a deliberate major change.
- `anyway-dns` now comes from Anyway Base (https://github.com/Anyway-Audio/anyway-base), the repository of the crates the Anyway products share; its name on crates.io is the same. `anyway-control-discovery` requires it as `0.1.0-beta.4` (that version or any later `0.1`), no longer `=0.1.0-beta.4`, so a program that also uses Anyway Stream builds in one tree whichever `anyway-dns` each was released against. Nothing changes in behaviour or API.

### Fixed

- `anyway-control-net`: a listener asked on port 0 tries ports 61 apart, not one after another. On Windows a start inside a run of ports the system keeps from programs (300 in a row on a machine with Hyper-V) spent all 256 tries there and failed with PermissionDenied. Found by the first run of the tests on Windows.

### NMOS: what can be used in this release

- From crates.io, `anyway-control-nmos` `0.1.0-beta.8`, a library with no I/O. As before: the IS-04 v1.3 resources, IS-05 v1.1 and v1.2 for RTP, the Node API and the Connection API as a request handler (`api::Api`, now behind the guard above), and registration with a registry as a state machine (`registration::Registrar`). New, with the feature `registry`: an IS-04 registry as a request handler, `registry::Registry`. It has the Registration API and the Query API of v1.0 to v1.3: registrations checked against the AMWA schemas of the version asked, 409 across versions, heartbeats and garbage collection (12 s); queries with version translation, `query.downgrade`, basic queries, RQL, ancestry and paging; subscriptions and their data Grains. Everything it holds is bounded in bytes and in count (64 MiB of resources, 256 KiB each; `registry::Config`), and every interval is measured by a monotonic clock the caller passes (`registry::Now`). The program that uses it brings the rest itself: the HTTP server, the WebSocket connections, the timer and the DNS-SD advertisement. The AMWA IS-04 schemas (Apache-2.0) are in the crate's package, so its `license` is now `AGPL-3.0-or-later AND Apache-2.0`; the code's licence is unchanged.
- Not on crates.io, so only from a checkout of this repository at the tag `v0.1.0-beta.8`: `anyway-control-nmos-net` (an HTTP/1.1 reader with bounds, a peer filter, and with its features the registry's listener, WebSocket connections, timer and DNS-SD advertisement) and the program `anyway-nmos-registry` (`cargo run -p anyway-nmos-registry -- --listen 127.0.0.1:8010`; docs/nmos-registry.md). AMWA `nmos-testing` IS-04-02 (Registry APIs) against that program, at v1.0 to v1.3: no test fails. Its state is in memory (a restart empties it) and one instance does not share state with another. `anyway-control-nmos-net` goes to crates.io with the release that is first used outside this repository.
- Not in this release: IS-04 and IS-05 for a device of `anyway-control-face` out of the box. The handlers are here; a program wires them to its own listener, as Anyway Route does.
- `docs/design/nmos.md` is the design for the whole NMOS family; `docs/design/plans/nmos-phase-1.md` the first phase.

### For contributors

- CI and `rust-toolchain.toml` use Rust 1.100.1, not `stable`, so a new Rust release no longer turns every pull request red the day it comes out. A new job, "Windows", runs the workspace's tests on Windows, with every feature of `anyway-control-net` and `anyway-control-discovery`. `.gitattributes` turns line-ending conversion off (`* -text`).
- `scripts/semver-report.sh` blocks again: a breaking change found by cargo-semver-checks in any crate but `anyway-control-nmos` fails CI unless this file names the crate and each broken item in backquotes on a line marked "Breaking" (CONTRIBUTING.md, "Semver checks"). Its frozen list had been empty, so nothing blocked.
- Fuzzing: `fuzz/` is one cargo-fuzz workspace: nine targets for OCP.1, the sessions, the web listener, stored data, discovery and JSON, and four for the NMOS registry's readers of network input (thirteen in all), with seed corpora made by the crates' own writers. The job "Fuzz targets" runs each for 10 s on every pull request, and the workflow "Fuzz nightly" each for 5 minutes a night; a crash is reported by the target's name only, its input neither printed nor kept. `scripts/check.sh` checks that the targets build. `anyway-control-net` has a feature `fuzzing` for it (two hidden functions; no part of the API).
- The workflows: a pull request that is a draft, and a push to `main`, start no tests; a pull request marked ready is tested on the fast machines, and a nightly run on GitHub's own keeps the build cache warm.
- `anyway-control-nmos-net` (not published): the registry offers a socket at most 64 KiB in one write (`http::Pieces`, `http::MAX_WRITE_BYTES`). Windows takes one write whole whatever its size while its send buffer has room (measured on Windows 11 loopback: 64,000,000 bytes in one call to a peer that reads nothing), so what was written for a client that does not read left the registry's count and its 5 s write limit. Found on the first Windows CI run.

## 0.1.0-beta.7 (2026-12-22), OcaControlNetwork, served DeviceRole, AnywayEngine v3 PTP guards

- `.github/workflows/publish.yml` takes a required `tag` input and publishes that tag's code (annotated, on main's history, every listed version equal to the tag's), as Anyway Route's does; docs/RELEASING.md says so. `anyway-dns` stays at `=0.1.0-beta.4` (its source is not in this repository).

- `anyway-control-face`: an OcaControlNetwork object (role `Control Network`, class ID 1.4.1, object 4099), read-only, for AES70-1-2018 7.3.1 and the OCA compliance tool; `Host::control_network` (default: port 0, no interface) gives it the control port and the system interfaces. Breaking: `Face` has a new field `control_network`. The README says which 2018 network objects are left out and why.
- `anyway-control-device`: `DeviceManagerHook::set_device_role_granted`, the role with the caller's grant (default: `set_device_role`).
- `anyway-control-face`: the device manager's DeviceRole is served through the host: `Change::SetDeviceRole` (Administer) and `Host::device_role` (default empty), raised to subscribers when set and served again from `build`. A host that does not handle `Change::SetDeviceRole` answers SetDeviceRole as its `apply` refuses it.

- `anyway-control-face`: AnywayEngine class version 3, the engine's PTP guards (both off by default; Anyway Route's F61 and F66): GetTrustedLeaders and SetTrustedLeaders (methods 3.13 and 3.14, property TrustedLeaders 3.9) set the grandmasters the engine may follow, by clock identity, at most 64; GetHeldStep and AcceptHeldStep (methods 3.15 and 3.16, property HeldStep 3.10) show the step the step guard holds and follow it, only as read. Both setters are Administer and reach the host as `Change::SetTrustedLeaders` and `Change::AcceptStep`; the engine answers them from the new `EngineFacts::trusted_leaders` and `EngineFacts::step_held` (default off, none held) and pushes the new `Notice::ClockGuards` when they change. Earlier versions' members are unchanged. `testing::VirtualEngine` gains the public fields `trusted_leaders` and `step_held`: code that builds one with a struct expression and no `..Default::default()` must add them (it is not made `#[non_exhaustive]`, which would stop tests outside the crate from building one at all).

## 0.1.0-beta.6 (2026-12-21), anyway-dns 0.1.0-beta.4

- Released so that Anyway Control builds in one tree with Anyway Stream
  0.1.0-beta.7, which needs `anyway-dns =0.1.0-beta.4`: cargo takes only
  one of two `0.1.0` pre-releases of a crate, so with beta.5's
  `=0.1.0-beta.3` the two did not resolve together. All crates move to
  `0.1.0-beta.6` together (the exact pins).
- `anyway-control-discovery` and `anyway-control-cli`: `anyway-dns`
  `=0.1.0-beta.4` (was `=0.1.0-beta.3`). Its source is unchanged; only its
  manifest moved (Rust 1.95, `if-addrs` 0.16, `windows-sys` 0.61). Nothing
  changes in behaviour or API. `if-addrs` 0.13.4 and `windows-sys` 0.59.0
  leave `Cargo.lock`.

## 0.1.0-beta.5 (2026-12-21), sends to a phone, Rust 1.95

- Released so that Anyway Route can make a send to a phone's own unicast
  address (Route #107). All crates move to `0.1.0-beta.5` together (the
  exact pins); `anyway-dns` stays at `=0.1.0-beta.3`.
- **Changed**: every crate declares Rust 1.95 (`rust-version`, now one
  value for the whole workspace; it was 1.81 to 1.88 by crate), the same
  in every Anyway repository. `scripts/msrv.sh` checks each crate on
  1.95.0 with the dependencies resolved for it
  (`CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=fallback cargo update`).
- `anyway-control-net`: `if-addrs` 0.16.0 (was 0.13.4); nothing changes in
  behaviour.
- **Added** (sends to a phone that cannot receive multicast):
  - `anyway-control-face`: `Host::takes_unicast_send_address` (false by
    default), for a host that takes a unicast address and its port from
    a send's adaptation data and nothing else of it.
    `transport::requested_unicast` reads it that way. Text that asks for
    no unicast address is not read and not refused. Text that does ask
    for one (`adaptation::asks_unicast`) is refused as
    `anyway-route-send 1` refuses it.
    `adaptation::unicast_destination` and
    `transport::UNICAST_SEND_KEEP_ALIVE_MS` (10 000) are new too. A
    send to a unicast address reads cast mode Unicast.
  - `anyway-control-device`: `Device::grants()` lists each open session
    and its grant, so a host can end what a session asked for once the
    session is gone. `Context::keep_alive_ms()` is the calling session's
    keep-alive interval at the call, and `Device::keep_alive_ms(session)`
    any session's as it stands now (a session may change or turn it off
    later).
  - No new AES70 member, number or class version.
- **Changed**, for a host that takes a send's address
  (`Host::takes_send_address`):
  - `adaptation::parse_send` (public) now takes a unicast address on its
    `group:` line, where it answered `OutOfRange` before. Addresses in
    0.0.0.0/8 and 240.0.0.0/4 are still refused.
  - AddEndpoint lets a session name only its own peer address (IPv4, or
    IPv4-mapped IPv6), unless it may administer the device; any other
    address is `PermissionDenied`, the Lightweight notifications rule.
    A unicast send also needs a session keep-alive of at most 10 s, else
    `ParameterError`.
  - AddEndpoint now checks a send's channel map before its adaptation
    data, so a map that is not the device's inputs is
    `ParameterOutOfRange` whatever the text says.

## 0.1.0-beta.4 (2026-12-20), one session, one value form, anyway-dns 0.1.0-beta.3

- Released so that Anyway Route can build Anyway Control and Anyway
  Stream `0.1.0-beta.6` together: `anyway-control-discovery` (and the
  unpublished `anyway-control-cli`) now pin `anyway-dns` at
  `=0.1.0-beta.3`, the version Stream `0.1.0-beta.6` takes (no API change
  in `anyway-dns`). All crates move to `0.1.0-beta.4` together (the exact
  pins).
- `scripts/semver-report.sh` (cargo-semver-checks 0.52.0) reports
  `anyway-control-web`'s `session`, `json` and `value` items (`Session`,
  `Options`, `Event`, `State`, `Reason`, `Answered`, `RequestId`,
  `TransportId`, `STABLE_LIVE_MS`, `KEEP_ALIVE_CHANGE_MIN_MS`, `Json`,
  `Obj`, `parse`, `string`, `MAX_DEPTH`, `to_json`, `from_json`, `write`)
  as removed: not a break. They moved to `anyway-control-client` and
  `anyway-control-web` re-exports them at the same paths (below); the tool
  does not follow a re-export from another crate. It finds no break in
  the other crates.

- One JSON form of AES70 values, and structured errors (drift bug D10
  of the one-base audit).
  - `anyway-control-client` gains feature `json`: `json` (the small
    JSON reader and writer that was `anyway_control_web::json`) and
    `json::value` (the value converter that was `anyway_control_web::value`,
    now versioned: `VALUE_JSON_VERSION` = 1), both moved unchanged;
    `anyway-control-web` re-exports them under their old paths.
  - **Breaking** (`anyway-control --json` output): values are now written in
    that form, the one the web engine writes, so the same value gives the
    same JSON in both. Before, the tool wrote an enum by item name (now
    its number), a blob in hex (now an array of byte numbers), a
    bitstring as binary digits (now an array of booleans), a variant as
    `{index, value}` (now `{variant, value}`), 64-bit integers past 2^53
    as numbers (now decimal strings, which JavaScript reads exactly),
    infinities as `"inf"` (now `"Infinity"`), and whole floats as `-80.0`
    (now `-80`). The text form (without `--json`) does not change.
  - `anyway-control-client`: `Error::kind`, a stable name for each kind
    of error, and `json::error_members`.
  - `anyway-control-web`: each `error` in a change (`answer`,
    `subscribed`, `writeFailed`, an `unreadable` value) now comes with
    `errorKind` and, for a device's answer, `status` (the `OcaStatus` by
    name, `"Locked"` say) or `statusCode`. Pages decide on those, not on
    the text. The virtual-amp example's `refusalText` reads `status`.

- One controller session and one reconnection schedule for every
  controller (fixes drift bug D1 of the one-base audit).
  - `anyway-control-client` gains `session` (the controller session that
    was `anyway_control_web::session`, moved unchanged; `anyway-control-web`
    re-exports it under its old paths) and `reconnect` (`Backoff`,
    `Reconnect`, `STABLE_LIVE_MS`).
  - `anyway-control-net`'s live mirror (`mirror`, `mirror_tcp`,
    `mirror_ws`) now reconnects by `Reconnect`, as the browser's session
    does. Before, it started the waits again from `first_retry_ms` as soon
    as a sync reached `Live`, with no jitter: a device that dropped its
    controllers right after `Live` was retried every second, by every
    desktop controller at once. Now the waits keep doubling until a
    connection stays `Live` for 10 s, and each wait is shortened by a
    random part of up to a quarter of it. Behaviour change: such a loss
    counts in `MirrorHandle::failed_attempts`, which goes back to 0 only
    after 10 s `Live` (it was 0 as soon as `Live`). `MirrorOptions` gains
    `seed` (`None` by default: drawn when the task starts).
  - `anyway-control-ocp1` gains `Heartbeat` (and `heartbeat::Due`,
    `keep_alive_form`, `keep_alive_ms`): the keep-alive timer the
    controller's `Connection` and the device's session both keep now, in
    place of a copy each. No behaviour change.

- `anyway-control-nmos`: a multicast-only RTP Sender can advertise its
  limit in IS-05 `/constraints`. `Constraints::rtp_mcast_sender` (and
  `Constraint::multicast_group`) gives each leg's `destination_ip` a
  `pattern`, `is05::MULTICAST_GROUP_PATTERN`, and a `description`: `auto`
  or an IPv4 multicast group (224.0.0.0/4) outside the control blocks
  224.0.0.0/24 and 224.0.1.0/24 and SAP's 224.2.127.254 and
  239.255.255.255. A `Connection` now takes that one pattern (any other
  is still refused) and refuses a `PATCH` outside it with 400, by
  `is05::sendable_group`, the same rule as
  `anyway_control_face::adaptation::sendable_group` (a test checks they
  agree, and that the pattern matches exactly what the check admits).
  So a unicast `destination_ip` on an `rtp.mcast` Sender is refused by an
  advertised constraint, as IS-05 describes. IPv6 groups are refused too
  (sends are IPv4 only). Anyway Route needs to use
  `Constraint::multicast_group` for its Senders' `destination_ip`.

## 0.1.0-beta.3 (2026-12-20), AES70 conformance fixes

- Released so that Anyway Route can take the AES70 conformance fixes of
  the 2026-12-20 audit from crates.io. All crates move to `0.1.0-beta.3`
  together (the exact pins); `anyway-dns` stays at `=0.1.0-beta.2`.

AES70 conformance fixes from the 2026-12-20 audit. Each has a test that
cites its clause.

- `anyway-control-face`, **Breaking, wire change:** the organisation ID in
  Anyway's class IDs is now `00 00 00`, the value AES70-1-2024 6.2.2.5.4
  defines as undefined authority, in place of the placeholder `FF FF FF`.
  `numbers::ORGANISATION_ID` is `[0, 0, 0]`, and the class IDs on the wire
  change once: AnywayDevice from `1.2.65535.255.65535.2` to
  `1.2.65535.0.0.2`, AnywayEngine from `1.2.65535.255.65535.3` to
  `1.2.65535.0.0.3` (`numbers.json` regenerated;
  `organisation_id_placeholder` stays `true`). Controllers that find the
  objects by role, as Control's client and page do, are unaffected; one
  keyed on the old class ID must take the new one. A registered IEEE
  Company ID may replace `00 00 00` later, again in one release.

- `anyway-control-device`, `anyway-control-net`: Lightweight
  notifications (AES70-3-2024 8.4.3.1.3). A Lightweight subscription sends
  each notification as one UDP datagram to the Ocp1IPNetworkAddress given;
  an empty address, or an empty blob, means the subscriber. A destination
  that does not decode answers BadFormat. Port 0, or an empty address with
  no peer address, answers ParameterError. A session that may not
  administer the device may name only its own address, its IPv6 scope
  kept (PermissionDenied otherwise): a viewer or operator cannot make the
  device send to another host. Without datagrams a Lightweight
  subscription still answers NotImplemented. New API:
  `Device::set_lightweight`, `lightweight`, `take_datagrams` and
  `dropped_datagrams`, and the `Datagram` struct. At most
  `Limits::max_queued_bytes` of datagrams wait; the rest are dropped and
  counted. **Behaviour change:** `ServerBuilder::lightweight(on)` is on by
  default, so every server now binds a UDP socket per address family
  (unspecified address, any port); `lightweight(false)` binds none. `Server::lightweight_addrs()` is
  also new.
- `anyway-control-net`, **Breaking:** listeners are held to the AES70-3-2024
  port ranges (8.4.3.1.1, 8.4.3.4.1). TCP must use 49152 to 65535;
  WebSocket must use 80 or 49152 to 65535. `start` refuses another port
  with `InvalidInput`, a listener bound by the caller
  (`ServerBuilder::tcp_listener`) included, and a refused port is never a reason to fall back.
  Port 0 now picks a free port in 49152 to 65535, not the OS's choice. New:
  `DYNAMIC_PORTS`, `WEB_SOCKET_HTTP_PORT` and `port_allowed`.
  `WebOptions::private()` (field `private`) marks a web listener that is
  not an AES70 transport. It may use any port and is never announced; its
  `Bound` says so with the new field `private`.
- `anyway-control-discovery`: a private web listener is not announced.
- `anyway-control-face`: SetLabel on the transport object (Streams),
  AnywayDevice and AnywayEngine (AES70-1-2024 8.3.2). It is an Administer
  action and passes to the host as the new `Change::SetObjectLabel { object:
  FaceObject, label }`. The label is read back through the new
  `Host::object_label` (default `None`, which answers an empty label), and a
  change raises PropertyChanged. Labels past the text limit answer
  ParameterOutOfRange. `FaceObject` (Streams, Device, Engine) is new.
  **Breaking:** `testing::Settings` has a new field, `labels`.
- `anyway-control-face`: the transport object answers
  GetAdaptationIdentifier with `Anyway1`
  (`numbers::adaptation::IDENTIFIER`; `identifier` in numbers.json;
  AES70-1-2024 7.1).
- `anyway-control-device`: a session that holds a lock and has sent
  nothing for `Limits::lock_silence_ms` loses its locks (AES70-1-2024 26
  rule 9). The default is 5 minutes, and `None` turns the rule off. Their
  end is announced and the session stays open. A behaviour change, not
  an API break (`Limits` is `#[non_exhaustive]`).
- `anyway-control-device`, `anyway-control-face`, **behaviour change:** a
  parameter in an invalid format answers BadFormat, not ParameterError
  (the model's `OcaStatus` meanings). This covers bytes that do not decode
  (a value cut short, text that is not UTF-8, an enum value the model does
  not list) and bytes past the parameters given. A missing parameter still
  answers ParameterError.
- `anyway-control-ocp1`, **behaviour change:** `decode_value` reads an
  enum value the model does not list as `Value::Enum` with the number
  received, so a controller keeps reading a newer device (AES70-1-2024
  0.2). The typed decoders still refuse such a value, and `encode_value`
  will not write it. Provisional.
- `anyway-control-client`, **behaviour change:** an exception notification
  ends its subscription (AES70-1-2024 9.2.3). It is delivered first, then
  the pair leaves the connection's table: later notifications for it are
  dropped, and a new subscribe sends the add again. The live mirror does
  not subscribe again by itself.
- `anyway-control-model`: `ClassInfo::check_class_id` and `ClassIdError`
  check a class ID against the Lineage Key rules (AES70-1-2024 6.2.2.5).
- `anyway-control-device`, **Breaking:** `AddError` has new variants
  (`AddError` is not `#[non_exhaustive]`):
  - `WrongManager`: `add_at` puts a manager class at another manager's
    number (AES70-1-2024 8.2).
  - `RoleInUse`: another member of the block has the role (8.3.1).
    **Behaviour change:** code that adds two members with one role to a
    block now gets this error. The new `Limits::unique_roles` (default
    `true`) turns the check off, for building other makers' trees in
    tests.
  - `BadClassId(ClassIdError)`: the class ID breaks the Lineage Key rules.

## 0.1.0-beta.2 (2026-12-19), `anyway-control-nmos` published

- Released so that Anyway Route can take `anyway-control-nmos` and the
  members below (settable ports, SetPortName, AnywayEngine version 2,
  `DANTE_FOUND`) from
  crates.io instead of from git. All crates move to `0.1.0-beta.2` together
  (the exact pins).
- `anyway-control-face`: settable ports. Capability bit 17,
  `SETTABLE_PORTS` (`settable_ports` in numbers.json), says the device's
  sound card is virtual; with it the transport object answers AES70's own
  AddPort (adds after the last port of its direction, answers its ID; at
  most `MAX_SETTABLE_PORTS`, 64, in each, else BufferOverflow) and
  DeletePort (the last port of its direction only, else InvalidRequest),
  as `Change::AddPort { port, name }` and `Change::DeletePort(port)`, both
  Administer. Without the bit both answer InvalidRequest: a hardware
  device's ports are fixed. An empty name lets the host name the port.
  Additive. Numbered in NUMBERS.md; `VirtualHost` takes both.
- `anyway-control-nmos` is new on crates.io. Its first version,
  `0.1.0-beta.1`, was published by hand by the owner on 2026-12-20 from
  `main` at 4b90a35, before this release and its tag (there is no
  `v0.1.0-beta.1` tag for that commit; the crate's code is the same as in
  this release). From `0.1.0-beta.2` on it is published by `publish.yml`,
  last in `PUBLISH_ORDER`, behind a new input, `nmos_trusted_publisher`.
  Its README is the docs.rs front page. No change to its code or API.
- `anyway-control-face`: capability bit 16, `DANTE_FOUND` (`dante_found` in
  numbers.json): set by an engine on a DevicesFound entry for a Dante device
  it found only by Dante's own DNS-SD (`_netaudio-arc._udp`, browsed and
  resolved, never controlled), never announced in TXT. Such an entry has no
  WebSocket URL, its Address is the bare address, and its Device ID is the
  8-byte `id=` of its `_netaudio-cmc._udp` TXT (its PTP clock's identity)
  then zeros. Additive: a reader that
  ignores the bit sees a device it cannot open. Numbered in NUMBERS.md.
- `anyway-control-face`: AnywayEngine class version 2 (additive; version
  1's members and layouts are unchanged; AnywayDevice stays at 1).
  `AcknowledgeAlert(sequence, text)` and `GetAcknowledgedAlerts` with the
  `AcknowledgedAlerts` property: an alert acknowledged as its text reads,
  for every controller of the engine, until its text changes or it ends.
  `ClearEvents` and `GetEventsCleared` with the `EventsCleared` property: a
  cutoff at the newest event that every controller reads; the event log is
  never touched. `GetMetricsURL` and the `MetricsURL` property, from the new
  `EngineFacts::metrics_url` (empty by default). Both are kept by the face,
  in memory, as counter offsets are; acknowledging and clearing are Operate
  and go through the host's authorize hook. Numbered in NUMBERS.md.
- `anyway-control-face`: the transport object's `SetPortName`, as the new
  `Change::SetPortName { port: PortRef, name }` (Administer), and
  `Notice::Ports`, after which `announce` raises the ports. New `Change`
  variants `AcknowledgeAlert` and `ClearEvents`, never passed to `apply`.
  `VirtualHost` names its ports and its engine has a metrics URL.

## 0.1.0-beta.1 (2026-12-19), the first beta

The first beta: what it promises and what it does not is in the README's
"Beta" section and docs/what-exists.md. All eight crates move to
`0.1.0-beta.1` together (the exact pins), and all eight are published
through `publish.yml` for the first time (`anyway-control-face` included).

In the beta preparation:

- Nothing is frozen until 1.0:
  `scripts/semver-report.sh` reports breaking changes and blocks none (its
  frozen list is empty). The required CI check keeps its name.
- CI: a new job, "Privacy scan and licence notices": `scripts/privacy-scan.sh`
  (tracked files and every file a published crate uploads; private
  addresses, host names, home folders, mail addresses; an allow-list with a
  reason and a count per entry; an optional private deny-list, never
  committed, named by `ANYWAY_CONTROL_PRIVACY_DENYLIST`), its tests
  (`scripts/test-privacy-scan.sh`), `scripts/check-licence-notice.sh` and
  the CLA check's self-test. Ported from Anyway Stream.
- New bench scripts, not run by CI and not run yet:
  `scripts/lan-web-check.sh` (the web listener across a real LAN) and
  `scripts/link-recovery-check.sh` (the controllers after this machine's
  link goes down and up). Each writes a dated log outside the repository.
- Documents: a "Beta" section (the README, docs/what-exists.md) and the licence
  position of the generated code (docs/licence.md); docs/help-wanted.md brought up to date (discovery beside
  Avahi on Linux, the 8-hour run on loopback); a yank policy and the release
  steps in `docs/RELEASING.md`; supported versions in `SECURITY.md`. No
  change to any crate's code or API.

## 0.1.0-alpha.10 (2026-12-19), `anyway-control-face` published

- Released so that Anyway Route can take `anyway-control-face` and the
  Anyway TXT keys of `anyway-control-discovery` from crates.io instead of
  from git. All crates move to `0.1.0-alpha.10` together (the exact pins);
  `anyway-control-model` and `anyway-control-ocp1` have no change of their
  own. `anyway-control-face` is new on crates.io at this release (its first
  publish is by hand, docs/RELEASING.md). `anyway-control-nmos` is not
  published yet.

- `anyway-control-discovery`: a host can announce the Anyway TXT keys of
  the device core (A.2: `anyway`, `aid`, `caps`, `st`, `fw`) on `_oca._tcp`
  and `_ocaws._tcp`. `Announcer::start_with` / `Announcement::start_with`
  take `Option<&AnywayKeys>`; `set_anyway` changes them later, in place (new
  `EngineRegistration::update_txt`, through anyway-dns `Registration::update`:
  no goodbye, no probe; at most 10 a minute, the latest keys winning; an engine
  without it registers again); `ServerAnnounceOptions::anyway`
  for `announce_server`. New: `AnywayKeys::validate`, `Txt::wire_len`,
  `MAX_TXT_BYTES` (1300, RFC 6763 section 6.2), `AnywayKeyError::TooLong`,
  `SkipReason::BadKeys`, `AnnouncementState::anyway_error`. `fw` must be
  `major.minor.build`; only `anyway=1` is written. Existing `start` calls are unchanged.

The "bones" of secure control: types and one hook, no change in what any
device allows by default, no new dependency.

- `anyway-control-device`: `Need` (`Read`, `Operate`, `Administer`) for
  every method, by `method_access(class, method)`; `tests/access_table.txt`
  now lists each method's need (it said read or write). `Role` (`Viewer`,
  `Operator`, `Admin`) with `meets`; `Access::ReadOnly` is a viewer and
  `Access::Full` an admin (`From` both ways). `Principal`, `PrincipalKind`,
  `Via` and `Grant`: who a session is. `Device::connect_as(now, grant)`,
  `Device::grant`, `Device::role`, `Device::set_role`. The hook:
  `Authorizer` (`decide`, `observe`), `AuthzRequest`, `Decision`,
  `Refusal` (`PermissionDenied`, `Locked`), the default `RoleAuthorizer`
  and `Device::set_authorizer`; it is called where the read-only check
  was, before the lock check. `testing::Peer::connect_as`.
- The first cut of operate and administer (Provisional): `OcaBlock`'s
  recalls are operate but `ApplyParameterData` is administer; the
  filters' `SetSampleRate` is administer; media transport follows one rule
  in every model (routing operate, configuration administer);
  `OcaMediaRecorderPlayer`'s `Open` and `Close` are operate like `Play`;
  the lock methods are operate on a class that has an operate method (an
  operator may lock what it may operate) and administer on any other.
- `Principal::id` is `Option<[u8; 32]>` (`None`: no key). `Admission`,
  `Decision` and `Refusal` are not `Copy` (room for data-carrying
  fields); `Authorizer::observe` takes `&Decision`.
- **Breaking** (`anyway-control-device`): `Object::method_access` and the
  free function `method_access` return `Need`, not `Access`: an override
  that returned `Access::ReadOnly` returns `Need::Read`, and one that
  returned `Access::Full` returns `Need::Operate` or `Need::Administer`.
  `Device::set_access` and `set_role` release a session's locks whenever
  its role is lowered (before: only from full to read-only, the one way
  to lower it then).
- `anyway-control-net`: `ServerBuilder::admission_policy` is asked with an
  `Admission` (peer, listener, port, the WebSocket upgrade's `Origin`, and
  a reserved peer key) and answers a `Grant`; `access_policy` and
  `network_access` work as before on top of it. `Admission::grant`,
  `DeviceHandle::accept_stream_as`. The web listener now passes the
  upgrade's `Origin` on to the policy (it checked it and dropped it).
  The Origin is passed exactly as received; `web::normalise_origin` gives
  the form the listener compares, for a policy's own use.
- `anyway-control-net` (feature `websocket`): `ws::SECURE_SUBPROTOCOL`,
  `x-anyway-ocp1-tls`, reserved for secure page sessions. An upgrade that
  offers it without `AES70-OCP.1` is refused with 400 and the body "secure
  page sessions are not built yet" (it was refused with 400 before, with
  no reason).
- `anyway-control-client`: `Refusal` and `Error::refusal`, a typed
  `PermissionDenied` or `Locked`.
- `anyway-control-web`: refused answers, subscriptions and mirror writes
  carry `refused` (`"permissionDenied"` or `"locked"`) and `role`;
  `Engine::set_role` (`setRole` in JavaScript) tells the engine the
  session's role.

- New crate `anyway-control-nmos` (not published yet): the AMWA NMOS data
  model, with no I/O and no clock (TAI times are passed in).
  - IS-04 v1.3: `Node`, `Device`, `Source`, `Flow`, `Sender`, `Receiver`
    (audio Sources, raw audio Flows, audio Receivers) and the Registration
    API's body (`Registration`), read and written as the v1.3.3 schemas'
    JSON; `MacAddress`, `ClockIdentity`, `Clock` (PTP and internal).
  - `TaiTime` (`<seconds>:<nanoseconds>`, also `Version`), with
    `next_version`, which only increases; `Uuid` in the schemas' form, version 4
    from bytes the caller gives and version 5; `IdScheme`, every ID of a
    node derived from its node ID.
  - IS-05 v1.1 and v1.2 for RTP: `SenderLeg`, `ReceiverLeg` (every key of
    the RTP schemas, `ext_` kept, `auto` resolved by the schemas'
    defaults), `SenderStaged`, `ReceiverStaged`, `SenderPatch`,
    `ReceiverPatch`, `TransportFile`, `Constraints`; `Connection`, the
    staging and activation state machine (immediate, scheduled absolute
    and relative, cancel, 423 while a scheduled activation is pending, a
    refused patch changes nothing); bulk (`parse_bulk`, `BulkItem::run_all`,
    `BulkResult`); `NmosError`, the error body.
  - BCP-002-01 `GroupHint` and BCP-002-02 `Asset` tags.
  - IS-09 v1.0, read side: `Global` (the `/global` resource), the
    heartbeat interval, `domain_mismatch` (reported, never applied), and
    `SystemChange` (the same system or another).
  - `api::Api`: the Node API and Connection API request handler, with no
    I/O (paths with and without a trailing slash, 404, 405, 501 for the
    deprecated `/target`, CORS for listed origins only, preflights, bulk,
    `/transportfile`, `/transporttype`), through the caller's `api::Face`;
    activations fill the IS-04 subscriptions and bump their versions.
  - `registration::Registrar`: IS-04 registration as a state machine
    (order, heartbeats, each documented error case, failover, backoff,
    unregistration) and `Registry::from_txt`.
  - Tested against the AMWA JSON schemas (IS-04 v1.3.3, IS-05 v1.1.2 and
    v1.2.0, IS-09 v1.0.0) with the `boon` validator (a dev-dependency), and
    the AMWA examples round-trip unchanged.

The device core: what every Anyway device serves, and the crate a device
builds it with. Every number and rule below is Provisional until 1.0.

- New crate `anyway-control-face` (`no_std` with `alloc`; features `std`
  and `engine`; not on crates.io yet, placed after
  `anyway-control-device` in `PUBLISH_ORDER`): the AES70 face of a
  device.
  - `Host`, the trait a device implements over its own settings, and
    `HostCell` (`MutexCell` with `std`); `Change`, one edit, with
    `Change::need()`; `ChangeSource`. The face checks the input, then the
    session's role against the change's need, then `Host::authorize`,
    before `Host::apply`, which saves before it answers. A counter reset
    (`Change::ResetCounters`, Administer) takes the same two checks and is
    kept by the face. On a microcontroller the host cell is a blocking
    mutex taken in thread mode, never a critical section held across a
    flash write.
  - `build` places the transport object (OcaMediaTransportApplication,
    role `Streams`, 4096), `AnywayDevice` (class index 2, 4097: device
    info, fine states, send states, device states, clock and its settings,
    the history ring with its sources, the session's access, latencies,
    link offsets, power-loss restore, restart and factory reset) and, with
    feature `engine` and capability bit 4, `AnywayEngine` (class index 3,
    4098: paged streams seen and devices found, alerts, health, clock
    history, events), at the next free numbers when those are taken.
    `announce` raises what the host's notices say changed. The device
    manager's name goes through the host; its operational state reads
    Updating while `DeviceFacts::updating` is set, else follows the
    device states. A history answer is at most 16 KiB.
  - `id`: `device_id_from_eui48` and `nmos_node_id`, the same IDs as
    `anyway-control-nmos` without `std` (a test checks they are equal).
  - The register: `numbers` (class IDs, roles, members, TXT keys,
    capability and state bits (state bit 5: unofficial firmware running;
    bit 6: owner-install window open), fine states, flags, error codes, device
    state codes, sources, namespaces), described in `NUMBERS.md`, with
    `numbers.json` generated from it and kept equal by a test. Class index
    1 (AnywayRouteSubscriptions) is withdrawn and never reused. The
    organisation ID `FF FF FF` is a placeholder.
  - `testing::VirtualHost`, an in-memory host shaped like a small device
    (a store of two checked copies, lazy gain and low-cut saves, mute and
    low cut kept, a +48 V latch, sends unmuted when a ramp or relay has
    settled, restart, power loss and factory reset),
    `testing::VirtualFirmware` (two slots, trial, confirm, revert; an
    image by the release key, or by an owner key enrolled within 30 s of a
    press on the unit, which runs as unofficial firmware; a factory reset
    clears the key) and
    `testing::VirtualEngine`.
  - Builds for `thumbv7em-none-eabihf` with and without `engine`.
- `anyway-control-device`: `Limits::small()` (8 sessions, 4 read-only
  seats, one admin seat) and `Limits::admin_seats` (0 by default: no
  change); `Context::grant`; `DeviceManager::set_reset_cause` and
  `reset_cause` (GetResetCause still answers PowerOn until a device sets
  another); `DeviceManagerHook::set_device_name_granted` (provided: it
  calls `set_device_name`, so an existing hook works as before);
  `FirmwareManager` over a `FirmwareHost` (an update in AES70's order,
  refused while locked, `NotImplemented` for a hosted program; it belongs
  to the session that started it, others get `InvalidRequest`, and it is
  abandoned when that session closes; the manager checks the header, the
  model code (`FirmwareHost::model_code`), the component and the length
  before `FirmwareHost::verify`, which checks the signature over the whole
  image; a bad header stops the chunk stream as soon as its 60 bytes are
  in) with `firmware::ImageHeader`; `DeviceManager::operational_state`; `DeviceTimeManager` with a time source;
  `MediaClockManager`; ready-made `AudioLevelSensor` (at most one change
  per 100 ms), `FilterClassical`, `IdentificationActuator`,
  `CounterSetAgent`; `controls::preamp` (`add_channel`, `PreampHook`, the
  send muted before a pad or phantom change and unmuted by the host once
  the relay or ramp settled, phantom only by a session or
  `restore_after_power_loss`, phantom on or off only by the session that
  holds the device lock while it is on (`PreampHook::device_lock`,
  `DeviceLock`: off, a session, or the unit), the low cut's on/off an
  operator's, the channel's `Mute` and low cut (`PreampLowCut`,
  `LowCut`) saved: the mute and the low-cut switch before the answer, gain
  and low-cut frequency and order lazily with `LazySaver`).
- `anyway-control-discovery`: the device core's TXT keys, `AnywayKeys`
  (`anyway`, `aid`, `caps`, `st`, `fw`), `Txt::with_anyway` and
  `Txt::anyway`.
- `anyway-control-nmos`: `IdScheme::from_device_id` and
  `Uuid::device_id_from_eui48`, with their namespaces.
- `anyway-control-net` (feature `web`): `WebOptions::device_core()` (the
  local-network Origin rule) and `WebOptions::with_sdp`, which serves
  `/sdp/<endpoint>` as `application/sdp`; `WebOptions::sdp` is a new
  field (the struct is `non_exhaustive`).
- Breaking changes: none to an existing API. Behaviour changes: none
  unless a device opts in (`Limits::admin_seats`, `set_reset_cause`,
  `WebOptions::device_core`).

## 0.1.0-alpha.9 (2026-12-18)

- `anyway-control-net` (feature `web`): an allowed-origins list that can
  change while the server runs. `web::OriginList` is a handle to one shared
  list, cheap to clone, with `insert`, `remove`, `set` (all or nothing),
  `set_lossy` (the valid entries at once, the refused returned), `clear`,
  `contains`, `len`, `is_empty`, `to_vec`, and an optional bound
  (`with_limit`, `limit`); `web::BadOrigin` is its error. Origins are
  stored normalised (`http://host:port`, port 80 when not written, one
  trailing dot of a name or IPv4 literal dropped, host read by the listener's strict
  rules; ASCII names only, so internationalised names go in as punycode)
  and matched exactly. `WebOptions::listed`
  sets `OriginPolicy::Listed` with a list; the new field
  `WebOptions::origin_list` holds it (an empty list by default). Each
  WebSocket upgrade reads the list; sessions already open are not closed
  when their origin is removed. The list is only as trustworthy as what
  feeds it (DNS-SD is not authenticated). Additive: `allow_origin` and
  every other constructor work as before; the `Host` rule and the peer
  filter are unchanged.
- `anyway-control-net`: `allow_origin`'s fixed origins are compared in the
  same normalised form as the list's. Every entry that matched before
  still matches; entries that could never match (written without a port,
  or an IPv6 literal written longer) now match their origin.
- The other six crates take the workspace version `0.1.0-alpha.9` with no
  change to their code or API, because every crate pins the others at the
  exact same version.

## 0.1.0-alpha.8, `anyway-control-discovery` published

- `anyway-control-discovery` is published on crates.io (it had
  `publish = false`) so that Anyway Route can announce itself by mDNS with
  it. It is new at this release: its first version on crates.io is
  `0.1.0-alpha.8`, AGPL-3.0-or-later, `no_std` without features; feature
  `net` (Rust 1.85) is the announcer, browser, finder and connector over
  `anyway-dns` `=0.1.0-beta.2`, feature `server` announces an
  `anyway-control-net` server's listeners. Its API is the one of the
  repository's `0.1.0-alpha.7`, with the names `AnywayEngine`,
  `AnywayBrowse` and `AnywayRegistration`. It is an alpha: several rules
  are Provisional (`PROVISIONAL`, its README), and any release may break
  its API.
- The other six crates take the workspace version `0.1.0-alpha.8` with no
  change to their code or API, because every crate pins the others at the
  exact same version.
- `scripts/semver-report.sh` checks the discovery crate (a report only) and
  skips a crate that is not on crates.io yet.
- `.github/workflows/publish.yml` and `docs/RELEASING.md` list it, after
  `anyway-control-net` and before `anyway-control-web`.

## 0.1.0-alpha.7, the first release under the `anyway-control-*` names

It is the next release after the `aes70-*` crates' last version,
`0.1.0-alpha.6`, not a re-publish of it.

### Removed and changed

- The old `aes70-*` names were retired and removed from crates.io, so no
  last release of them is published: `legacy/` (the one-line re-export
  crates meant for that) and its CI job "Legacy shims (not required)" are
  deleted, and `scripts/semver-report.sh` no longer builds a baseline from
  the old names.
- `anyway-control-discovery` and `anyway-control-cli` depend on `anyway-dns`
  `=0.1.0-beta.2` (AGPL-3.0-or-later) instead of `paradiso-dns`
  `=0.1.0-beta.1`. In `anyway-control-discovery` (not published) the
  engine types are now `AnywayEngine`, `AnywayBrowse` and
  `AnywayRegistration` (were `Paradiso*`), and `net::paradiso_dns` is
  `net::anyway_dns`; no alias is kept, as the crate is not on crates.io.

### Renamed

| Old (crates.io, 0.1.0-alpha.6) | New (0.1.0-alpha.7) | Library name |
|---|---|---|
| `aes70-model` | `anyway-control-model` | `anyway_control_model` |
| `aes70-ocp1` | `anyway-control-ocp1` | `anyway_control_ocp1` |
| `aes70-device` | `anyway-control-device` | `anyway_control_device` |
| `aes70-controller` | `anyway-control-client` | `anyway_control_client` |
| `aes70-net` | `anyway-control-net` | `anyway_control_net` |
| `aes70-web` | `anyway-control-web` | `anyway_control_web` |
| `aes70-discovery` (not published) | `anyway-control-discovery` (not published) | |
| `aes70-gen` (not published) | `anyway-control-gen` (not published) | |
| `oca` (not published) | `anyway-control-cli` (not published), program `anyway-control` | |
| repository `TheChaseFiore/primo-mobile` | `Anyway-Audio/anyway-control` | |

The six published crates all differ from their `0.1.0-alpha.6` (the name and
the licence), so all take `0.1.0-alpha.7`. The code and the public API are
otherwise the same (the semver check against the old releases found no
breaking change).

- **Licence:** AGPL-3.0-or-later (the old crates were MPL-2.0), in every
  crate of this release.
- The changes to the command line, environment variables and announced
  strings that came with the rename are in the README, "Changes since
  0.1.0-alpha.6".
