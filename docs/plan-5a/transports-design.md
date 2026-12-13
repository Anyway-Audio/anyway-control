# Plan 5: finding devices, and more ways to reach them (design)

Date 2026-12-13. Status: questions Q1 to Q3 answered by the maintainer 2026-12-13 (all three as picked); design taken as approved with them. Facts and sources: `docs/superpowers/overnight/plan-5-facts.md`.
The standard's text is not in hand. Every rule taken from open-source readings is marked PROVISIONAL in code and READMEs and is
re-checked in the conformance review when the text arrives.

## Change 2026-12-13 (the maintainer): UDP is deferred

The maintainer asked whether UDP is needed ("it seems like udp causes a lot of issues") and agreed to drop it for now: nothing being built needs it,
and its rules rest on one implementation's reading. Everything about UDP and datagrams below (goal 2, datagram mode, heartbeat cap, UDP
table and send budget, `udp://`) is NOT built in this round. It gets its own plan if the standard's text makes it mandatory or a real user
needs it. The plans are now: 5a the networking crate (TCP moved and made generic, multi-listener server, idle rule, `tcp://`, alpha.5);
5b discovery; 5c WebSocket.

## Why

A controller should find devices by itself, and a device should be found without anyone typing an address. The standard also carries
OCP.1 over UDP and WebSocket, and some peers speak only one of them. Cielo's engine must announce itself and Cielo's controller app must
list devices; both get that from here. Primo Mobile builds no GUI.

## Goals

1. A device announces itself by DNS-SD; a controller browses and gets a feed of found, changed and lost devices.
2. OCP.1 over UDP, both sides.
3. OCP.1 over WebSocket, both sides.
4. A full session table can no longer lock new controllers out (ruling R15 from plan 3), and a peer cannot pin a session for hours.
5. `oca browse`; `oca` accepts `udp://`, `ws://` and a browsed instance name.

## Not goals

- TLS, DTLS, secure WebSocket. ON HOLD by the maintainer (2026-12-13: "hold for now, remind me when it comes up again, might build it in rust").
  The adapters are made generic over the byte stream, so a user can wrap their own TLS stream meanwhile.
- OCP.2 (JSON). "Fast" notification delivery to a UDP address (stays NotImplemented).
- Registering services in a unicast DNS server. Browsing a unicast DNS domain IS in (the shared code already does it).
- Any GUI.

## Anti-goals

- Heavy dependencies reaching the no_std cores, or the cores' MSRV rising.
- A device that can be made to hold unbounded state by spoofed UDP packets or mDNS traffic.
- Two DNS implementations to maintain across Paradiso and Primo Mobile.

## Decisions by the maintainer (2026-12-13)

New crates for networking; discovery shares and extends Paradiso's DNS code; UDP opens only on a keep-alive; a quiet session is never
closed while there is room, and when the table is full the longest-silent session without a heartbeat is dropped; announce `protovers=1`
(PROVISIONAL); WebSocket by `tungstenite`; TLS on hold.

## Approaches

A. Features inside the two existing crates: least churn, but WebSocket and DNS dependencies land beside no_std cores. Rejected by the maintainer.
B. New crates, cores untouched except a datagram mode. CHOSEN.
C. One crate per transport: most crates to version for little gain. Not chosen.

## Shape (my calls unless marked the maintainer)

### Crates

| Crate | Repository | What it is |
|---|---|---|
| `aes70-net` (new) | Primo Mobile | Every tokio adapter: TCP (moved here), UDP, WebSocket; device side and controller side behind features `device`, `controller`, `udp`, `websocket`. The mirror-over-TCP supervisor moves here too and becomes mirror-over-any-transport. |
| `aes70-discovery` (new) | Primo Mobile | DNS-SD for AES70: a device announcer and a controller browser, with the AES70 service types and TXT rules. Sans-IO state machines plus a tokio driver. |
| `paradiso-dns` (new) | Paradiso | The generic part: DNS message codec (moved out of `paradiso-proto`), a generic sans-IO browser (the RAVENNA browser made generic over service type), and a new sans-IO responder. No AES70 or RAVENNA knowledge. `paradiso-proto`/`paradiso` re-use it. |

- `aes70-device` and `aes70-controller` keep their `tcp` modules for one release as deprecated re-exports of `aes70-net`... NOT possible
  without a dependency cycle (aes70-net depends on them). So: their `tokio` features and `tcp` modules are REMOVED in the release that adds
  `aes70-net` (alpha, breaking, listed in the READMEs). The cores become tokio-free; their MSRV drops to what the code needs without tokio (1.82 today: `Option::is_none_or`).
- `paradiso-dns` targets MSRV 1.85, std (sockets stay outside it; it is sans-IO but may use std collections). It is published from Paradiso
  with the maintainer's say-so before `aes70-discovery` can be published; until then Primo Mobile's workspace uses a path/git dependency locally.
- Why `paradiso-dns` lives in Paradiso: the code and its tests are there. Cost: a Paradiso change and release, coordinated with the
  session working there (done on its own worktree and branch, like the licence change).

### Cores: datagram mode, heartbeat cap, idle rule (`aes70-device`, `aes70-controller`, `aes70-ocp1`)

- Device: `connect_datagram(now)`, `receive_datagram(session, &[u8], now)` (exactly one PDU; anything else is dropped and counted, the
  session stays), `transmit_datagrams(session, &mut Vec<Vec<u8>>)` (one PDU each, none larger than `Limits::max_datagram_len`, default 1452).
  Controller `Connection`: the same pair, plus a constructor flag for datagram mode.
- A response that cannot fit one datagram is replaced by a response with status BufferOverflow (PROVISIONAL status choice). A notification that
  cannot fit is dropped and counted. The controller refuses to send a command that cannot fit, with an error.
- Only a valid keep-alive datagram opens a datagram session; anything else from an unknown peer is ignored (the maintainer: strict). No waiting state.
- Heartbeat: on datagram sessions only (the maintainer, Q2), a requested heartbeat is clamped to `Limits::max_datagram_heartbeat_s` (default 60), and 0 is
  treated as the cap, so expiry stays armed. On a stream the controller's value is honoured and 0 still means none.
- Idle rule (the maintainer): when `connect`/`connect_datagram` finds the table full, the device closes the session that has been silent longest
  among those with no heartbeat, if it has been silent at least `Limits::min_idle_evict_ms` (default 30 000), and admits the newcomer;
  otherwise the newcomer is refused as today. Datagram sessions have their own table (Q1).
- No retransmission: a lost command is a timed-out command (both references agree).

### `aes70-net`

- Stream adapters generic over `AsyncRead + AsyncWrite + Unpin + Send`: the controller's `connect_stream(stream, limits)` and the device
  server's `accept_stream(stream)`; `connect_tcp` / `serve_tcp` are thin wrappers and keep their names. This is where a user plugs TLS in.
- One device `Server` owns the device and any number of listeners: `Server::builder(device).tcp(addr).udp(addr).websocket(addr, path).start()`,
  returning the server, a `DeviceHandle` and the bound addresses. All share one session table.
- UDP device loop: sessions keyed by peer (address, port); unknown peers past the table bound are ignored. UDP controller:
  `connect_udp(addr, limits)`, sends its keep-alive first, command timeout at least twice the heartbeat.
- WebSocket (`tokio-tungstenite`): binary frames, payloads joined into one byte stream, so it is a stream adapter over a small
  frame-to-bytes shim. Subprotocol `AES70-OCP.1` offered by our client and echoed by our server; a client offering none is accepted.
  Path "/" by default. A text frame closes the connection. Maximum message size = the PDU limit. Ping answered. Plain HTTP requests get 400.
- Mirror: `mirror(connect, options)` where `connect` is a closure called for every attempt and returning a connected transport (TCP, UDP or
  WebSocket); `mirror_tcp` stays as a wrapper with its signature unchanged. `aes70-net` knows nothing of discovery: `aes70-discovery` depends on
  `aes70-net` and supplies a closure that resolves the instance again on each attempt.
- A hostile-peer test per transport (random datagrams, spoofed peers, oversize frames) under the same memory bound as the TCP one.

### `paradiso-dns`

- Codec: what `dns.rs` has, plus AAAA and NSEC (needed by a responder's negative answers), names compared case-insensitively.
- Browser: generic over service type and optional sub-type; multicast and unicast-domain modes as today; events found / changed / lost with
  instance, host, addresses (v4 and v6), port, TXT; bounded cache.
- Responder (new, RFC 6762/6763): probe, rename on conflict ("Name (2)"), announce, answer queries (PTR, SRV, TXT, A, AAAA, service
  enumeration), known-answer suppression, goodbye, re-announce on change; several services per responder; bounded work per packet and rate
  limits so it cannot be used to amplify traffic.
- Sans-IO: `handle_packet(bytes, from, now)`, `poll(now) -> packets to send`, `next_timeout()`. Paradiso's thread driver keeps working on it.

### `aes70-discovery`

- Depends on `aes70-net` (never the reverse). Announcer: built from the server's bound transports; registers `_oca._tcp`, `_oca._udp`, `_ocaws._tcp` as served; instance name = the
  device name, else the model name, else "AES70 device", cut to 63 bytes on a character boundary; re-registered when the name changes. For that the
  core gains a name getter and a change signal on `DeviceHandle` (the hook stays the user's). On a name conflict only the announced name is
  renamed ("Name (2)"), never the device's own name; TXT in this order: `txtvers=1`,
  `protovers=1`, then `path=` for WebSocket when not "/". PROVISIONAL.
- Browser: `browse(options) -> Browser` with `next().await` giving `Found / Changed / Lost` of a `DeviceRecord { instance, transports: [..] }`
  (the service types of one instance merged), and `pick(record) -> Target` preferring TCP, then WebSocket, then UDP. Unicast domain
  browsing through options (`domain`, `server`).
- tokio driver with socket2 for the multicast sockets, on every usable interface, IPv4 and IPv6.
- The `virtual-amp` example announces itself with this and drops the `dns-sd` command stopgap.

### `oca`

`oca browse [--timeout s] [--json] [--domain d --server a]`; the device argument accepts `host:port` (TCP), `tcp://`, `udp://host:port`,
`ws://host:port/path`, or an instance name (browsed for up to the timeout; ambiguous or not found is exit 2 with a clear line).

### Added after the builder check (my calls)

- Only a valid keep-alive datagram creates a UDP session; there is no "waiting" state. The controller's UDP mode refuses keep-alive 0 and
  sends its first keep-alive twice.
- `connect` reports the session it evicted so the adapter closes that socket.
- UDP and big answers: a block with more than about 100 members does not fit one datagram. The mirror and `oca tree`, on BufferOverflow from
  a datagram connection, say so plainly ("too large for UDP; use TCP") and do not retry. PROVISIONAL.
- WebSocket: the session opens only after the handshake; handshake timeout 5 s; at most 8 handshakes in progress; outgoing data in messages of
  at most 64 KiB; plain HTTP gets 400 (verify what the library does, else answer by hand).
- `paradiso-dns`: one time base (milliseconds), `IpAddr` throughout, a case-insensitive compare method (equality unchanged), record types in a
  non_exhaustive enum. Unicast lookups over TCP get their own async code in the drivers; the blocking helper stays in `paradiso`.
- Discovery driver: rescans interfaces and re-announces when addresses change; shares port 5353 with the system's responder (SO_REUSEPORT).
  "Lost" for a device = its last service type expired; one type expiring is "Changed". No IPv6 or no multicast on an interface is skipped
  with a note, not an error; no usable interface at all is an error from `start`.
- Server: a listener that fails to bind fails `start` and nothing is left running. Port 0 is allowed; the bound ports are what is announced.
- `oca` reads the device argument in order: scheme, then host:port, then instance name; `--instance` forces a name that contains a colon.
- Tests: recorded-packet tests for the responder; two responders in one process for rename-on-conflict; timings with a hand-fed clock (the
  state machines are sans-IO, so no paused tokio clock near sockets); a memory bound and a spoofing test per transport; our responder beside
  macOS's own is the maintainer's check.

### Migration (the release that adds `aes70-net` is 0.1.0-alpha.5, breaking)

- `virtual-amp` moves to `aes70-net`'s examples. `scripts/check.sh`, `device-check.sh`, `controller-check.sh` drop `--features tokio` and
  point at the new crate. The controller's `tcp`, `tcp_mirror`, `tcp_mirror_handle` tests and the device's `tcp` tests move with the code.
  `tools/oca` changes imports. READMEs and crate descriptions of the two cores lose the adapter; `aes70-net` gets its own README.
- `serve_tcp`, `connect_tcp`, `mirror_tcp` keep their signatures, so an outside user (Cielo) changes one dependency line and its imports.
  The Cielo session makes that change; this plan gives it the exact lines.
- Paradiso: the workspace MSRV is 1.88, so `paradiso-dns` declares 1.85 and CI-style check runs it with 1.85 once (the maintainer's Mac has rustup);
  `paradiso-proto` gains its first dependency (its README line changes); the locked `mac-driver` worktree carries its own copy of the
  moved files and will need a merge when it lands.

### Answered by the maintainer 2026-12-13 (each as picked below)

- Q1. UDP sessions and the session table. My pick: UDP has its own bound (`Limits::max_datagram_sessions`, default 16), separate from the
  stream sessions, and a UDP newcomer can only evict another UDP session. Then forged UDP packets can never push out a TCP controller.
- Q2. The 60 s heartbeat cap. My pick: apply it to UDP only. On TCP honour what the controller asks: the socket itself reports a dead
  peer, and an honest controller that asked for 300 s would otherwise be dropped after 180 s.
- Q3. UDP reply budget. A forged request can make the device send many more bytes to a victim than the attacker sent. My pick: yes, a
  per-session send budget (default 64 KiB per second, over-budget answers dropped and counted), plus nothing is ever sent to a peer before its
  keep-alive.

## Order of work: three plans

- **5a: networking crate and UDP.** Core datagram mode, heartbeat cap, idle rule; `aes70-net` with TCP moved and made generic, the
  multi-listener server, UDP both sides, mirror over any transport; `oca` `udp://`. Check: AES70 Explorer over UDP against the virtual amp
  (the maintainer), loopback and hostile tests.
- **5b: discovery.** `paradiso-dns` in Paradiso (extract, generalise, responder), `aes70-discovery`, `oca browse`, the example announces.
  Check: `dns-sd -B _oca._tcp` sees the virtual amp; `oca browse` sees it and a second instance with a conflicting name gets renamed;
  Explorer finds it if Explorer browses (its documentation does not say).
- **5c: WebSocket.** Both sides, `oca` `ws://`. Check: aes70py over WebSocket against the virtual amp; loopback and hostile tests.

Each plan ends with the full check, a final review, and an alpha release only on the maintainer's say-so.

## Left to the builder

Module layout, buffer sizes, responder timings (RFC 6762 gives them), exact error and counter names, how the frame-to-bytes shim is built.

## Risks

- UDP rules rest mostly on one implementation's reading; the conformance review may change the opening rule, the size limit or the
  over-size answer. They are isolated behind `Limits` and marked PROVISIONAL.
- The Paradiso change touches a repo another session is working in; it is an extraction with re-exports, done on its own branch.
- Removing the `tcp` modules from the two core crates breaks every current user (Cielo, `oca`); the fix is a dependency and an import path.
