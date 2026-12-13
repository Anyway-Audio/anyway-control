# Plan 5 builder check (2026-12-13)

Read-only check of specs/2026-12-13-plan-5-transports-design.md against plan-5-facts.md and the code as it is (primo-mobile main working tree; paradiso main d17a0e5). Verdict: plannable for 5a after the owner answers Q1-Q3 below; 5b needs the cycle in C1 resolved first.

## 1. Contradictions

- C1 Dependency cycle aes70-net <-> aes70-discovery. aes70-net's `discovery` feature (mirror target "a discovered instance, re-resolved on each reconnect") needs aes70-discovery; aes70-discovery's announcer is "built from the server's bound transports" and `pick(record) -> Target` returns aes70-net's types. Pick one direction. Suggest: aes70-discovery depends on aes70-net (owns Target conversion and the announcer-from-Server helper); aes70-net's mirror takes a generic "resolve target" async closure, no `discovery` feature.
- C2 "The cores' MSRV returns to 1.81" is false today for aes70-controller: crates/aes70-controller/src/generic.rs:82 uses `Option::is_none_or` (stable 1.82). Either rewrite that line or say 1.82; add both cores to the `cargo +1.81.0 check` line in scripts/check.sh.
- C3 UDP: "unknown peers past the table bound are ignored" vs the idle rule ("when connect/connect_datagram finds the table full ... evicts ... and admits the newcomer", "waiting datagram sessions are evicted first"). For UDP, which wins? As written, one spoofed datagram can evict a quiet heartbeat-less TCP/WebSocket session (>= 30 s silent) when the table is full.
- C4 Name changes "through the device-manager hook's accepted value": the hook (DeviceManagerHook, managers.rs:59) is the user's single slot, set by `set_hook`; the announcer in another crate cannot see its result without stealing or wrapping that slot. A core API is needed (e.g. `Device::device_name()` plus a change counter or an event the Server polls after each job/PDU), and that is a core change the design does not list.
- C5 Instance name = device name: DeviceInfo.name defaults to "" and MAX_TEXT_LEN is 255 bytes (base.rs:220); a DNS label is at most 63 bytes. The rule is incomplete (see S5).
- C6 Not a contradiction but a false comfort: "the fix is a dependency and an import path" — Cielo pins `aes70-device = { version = "0.1.0-alpha.4", features = ["tokio"] }` (cielo-core/Cargo.toml:15,19), so alpha.4 is already the published contract; the breaking release must be alpha.5 and Cielo needs a coordinated change.

## 2. Owner questions (change what gets built)

- Q1 Session table: do UDP sessions share `max_sessions` with TCP/WS (design: "all share one session table")? Spoofed keep-alives from 16 forged sources make 16 heartbeat sessions (cap 60 s, so held 180 s, renewable forever) that the idle rule never evicts: TCP controllers locked out again, so goal 4 fails under UDP spoofing. Options: a separate `max_datagram_sessions` (suggest 8), or datagram sessions evictable regardless of heartbeat.
- Q2 Heartbeat cap on TCP too: a well-behaved controller that asks for 300 s and sends every 300 s is dropped after 180 s silence. Accept (SwiftOCA's choice), or cap only the expiry and also answer/echo the clamped value? Confirm.
- Q3 UDP amplification: a spoofed keep-alive plus a small GetMembers yields up to 1452 bytes to the victim (~50x). The anti-goals cover mDNS only. Want a per-session/global UDP send budget? (Suggest yes, bytes per second per peer and in total, in Limits.)
- Q4 Version and timing: publish aes70-net as alpha.5 together with the core break, and who changes Cielo (this session or the Cielo session)?
- Q5 On a name conflict, rename only the DNS-SD instance ("Amp (2)") or also the device's DeviceName? (Suggest instance only.)

## 3. Builder can settle (suggested answer)

- S1 Opening rule: create a UDP session only on a datagram that is a valid keep-alive; drop everything else from unknown peers without state. The "waiting" state then disappears (same strictness, less state).
- S2 Controller datagram mode: refuse keep_alive_ms = 0 (or force 1000); send the keep-alive twice (start and before the first command) since a lost first keep-alive makes every command time out; command timeout max(limit, 2 x heartbeat).
- S3 Eviction reporting: `connect`/`connect_datagram` return the evicted SessionId (or adapters check `is_open` each turn) so the adapter closes the evicted socket.
- S4 Time base in paradiso-dns: RAVENNA Browser uses i64 ns and `source: Ipv4Addr` (ravenna.rs:159,219); pick u64 ms or Duration and IpAddr, adapt Paradiso's callers.
- S5 Instance name: device name, else model, else "AES70 device"; truncate to 63 bytes on a char boundary; rename on conflict without touching DeviceName.
- S6 Name case-insensitivity: `Name(pub Vec<String>)` has derived PartialEq; add an `eq_ignore_case` method rather than change Eq (Paradiso users compare names).
- S7 WebSocket: create the session only after the handshake; handshake timeout (5 s) and a cap on handshakes in flight; split outgoing data into binary messages of at most 64 KiB (Python websockets' default max_size is 1 MiB and our queue can reach 1 MiB); a client offering subprotocols that exclude AES70-OCP.1 gets none echoed; check whether tokio-tungstenite actually writes a 400 for plain HTTP (it may just error), else write it ourselves.
- S8 Unicast-domain browsing: `ask_over_tcp` is blocking std code in the paradiso crate, not in the sans-IO part; aes70-discovery's driver does its own UDP 53 + TCP fallback.
- S9 Interfaces: rescan if-addrs every few seconds and re-announce on address change; bind 5353 with SO_REUSEADDR/REUSEPORT (macOS mDNSResponder holds it).
- S10 oca target parsing: scheme first (tcp/udp/ws), else host:port if the port is numeric and there is no space, else instance name; names containing ':' need `--name` or a quoted form, say so in --help.

## 4. Missing, will bite

- Migration list is absent. Concretely: virtual-amp moves out of aes70-device (an aes70-device example depending on aes70-net is a dev-dependency cycle; put it in aes70-net, or an examples crate, as it also needs aes70-discovery); scripts/device-check.sh:60 and controller-check.sh:54 build `-p aes70-device --features tokio --example virtual-amp`; scripts/check.sh lines 12-21 use `--features tokio`; aes70-controller dev-depends on aes70-device features tokio and its tests tcp.rs, tcp_mirror.rs, tcp_mirror_handle.rs move to aes70-net; tools/oca (main.rs, identity.rs, target.rs, watch.rs, tests/cli.rs, tests/watch.rs) switch imports; both core READMEs (TCP doc tests, feature list, MSRV paragraph); Cargo.toml descriptions that say "and a tokio TCP adapter"; NEXT.md. Keep `serve_tcp`/`connect_tcp`/`mirror_tcp` signatures identical so outside users change one path.
- UDP size limit vs real trees: GetMembers of a block with more than ~100 members exceeds 1452 bytes, so the mirror and `oca tree` over UDP get BufferOverflow. Say what the mirror does (fail that block with a clear error) and test it.
- paradiso-dns MSRV 1.85 inside a 1.88 workspace: nothing in Paradiso checks 1.85; add a toolchain check there. paradiso-proto's "no dependencies" line and its published alpha change (re-export + RecordData gains AAAA/NSEC: breaking for exhaustive matches; mark non_exhaustive).
- Coexistence with the mac-driver worktree's copy of dns.rs/ravenna.rs (Paradiso session in flight) — extraction will conflict on merge.
- Failure cases unspecified: bind failure of one listener in the builder (all-or-nothing?), port 0 with announcements, IPv6 bind where unavailable, responder on a host without multicast, browse with no interfaces, `Lost` when only one of an instance's three services expires.
- Tests: no plan for the responder without a network (pcap-style packet fixtures, two responders in one process for the conflict test), for RFC 6762 timing (tokio test-util paused time), or for interop of our responder with mDNSResponder in CI (local only, the maintainer's Mac). Hostile tests need a stated memory bound per transport, and a UDP spoofing test for Q1.
