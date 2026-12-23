# The NMOS registry

`anyway-nmos-registry` is an AMWA NMOS IS-04 registry: Nodes register their
resources with it, and controllers ask it what exists and are told of every
change. It serves the Registration API and the Query API of IS-04 v1.0 to
v1.3. The design is [design/nmos.md](design/nmos.md).

    cargo run -p anyway-nmos-registry -- --listen 127.0.0.1:8010

| Flag | Meaning | Default |
|---|---|---|
| `--listen ADDR:PORT` | where to listen | `127.0.0.1:8010` |
| `--allow PREFIX` | answer peers on this prefix too (repeatable) | loopback and the local subnets |
| `--no-local-subnets` | answer loopback and the `--allow` prefixes only | off |
| `--allow-origin ORIGIN` | let the browser page of this origin read and change the registry (repeatable); `*` lets every page of every site do both, and so does `null` (any page can send it): both for a test bench only | none |
| `--allow-any-origin-to-read` | let every browser page read, never change | off |
| `--host-name NAME` | a host name the registry is reached by, besides IP addresses and `localhost` (repeatable) | none |
| `--announce` | advertise by multicast DNS on the interface of `--listen`: `_nmos-register._tcp`, `_nmos-query._tcp` and the legacy `_nmos-registration._tcp` | off |
| `--priority N` | the `pri` advertised. Nodes pick the lowest number from 0 to 99 and take 100 or more only when set up for development: **give 0 to 99 for a registry that Nodes in use are to find** | 100 (development) |
| `--expiry SECONDS` | a Node with no heartbeat for this long is removed with everything it registered | 12 |
| `--system FILE` | serve an IS-09 System API too, from this JSON file (below); with `--announce` it is advertised as `_nmos-system._tcp` | not served |
| `--licences` | print the licences of what the program holds (AMWA's schemas, Apache-2.0), and stop | |

Ctrl-C or SIGTERM stops it; with `--announce` the multicast DNS goodbye is
sent first.

## What it does

- **Registration API**: `POST /resource`, `GET` and `DELETE
  /resource/{type}/{id}`, `POST` and `GET /health/nodes/{id}`. A registration
  is checked against the AMWA schema of the version in the path, and a child
  is refused before its parent. A resource held at another version answers
  409. Removing a resource removes what belongs to it.
- **Query API**: every resource list and single resource. A query at one
  version also sees what was registered at a later one, with the keys that
  version lacks removed; what was registered at an earlier version is shown
  only when the query asks for it with `query.downgrade`. Basic queries, RQL (`query.rql`),
  ancestry queries and paging (`paging.since`, `paging.until`, `paging.limit`,
  `paging.order`, the `Link` and `X-Paging-*` headers; 10 a page by default,
  100 at most). RQL has `and`, `or`, `not`, `eq`, `ne`, `gt`, `ge`, `lt`,
  `le`, `in` and `out`; `matches` and anything else answer 501.
- **Subscriptions**: `POST /subscriptions`, then a WebSocket at the `ws_href`
  answered; it is sent the present state, then each change, no more often
  than `max_update_rate_ms`. A subscription that is not `persist` goes when
  its last connection does.

## The System API (IS-09)

A Node asks a System API once, at start, for parameters that hold for the
whole system. The registry serves one when it is given the file:

```json
{
  "id": "3b8be755-08ff-452b-b217-c9151eb21193",
  "label": "Example plant",
  "is04": { "heartbeat_interval": 5 },
  "ptp": { "announce_receipt_timeout": 3, "domain_number": 127 }
}
```

- `id` is the system's own UUID. Make one (`uuidgen`) and never change it:
  a Node that sees another ID takes it that it was moved to another system.
- `version` may be left out: it is then the time the file was last changed.
  A restart of the registry is not a new version.
- `syslog` and `syslogv2` (`hostname`, `port`) are optional.
- Keep `heartbeat_interval` well under `--expiry`.
- The file is read at start. Change it, then start the registry again.
- It is served at `/x-nmos/system/v1.0/global`, read only.

## Limits, and what it does not do

- State is in memory: a restart empties the registry, and Nodes register
  again when their heartbeat is answered 404.
- At most 65,536 resources and 64 MiB of them (as JSON text), 256 KiB each
  (a larger registration is answered 413). In memory at most 512 MiB for
  all and 4 MiB for one, counted as they are held: ordinary resources take
  5 (a Device) to 13 times their text (a Receiver with Constraint Sets), so
  above about 8 times this limit comes before the one on the text. 1,500
  Nodes with 51,000 resources in all took 325 MB when measured in review.
- At most 256 subscriptions, of 16 query parameters each. An attribute
  path in a query (`a.b.c`, also inside RQL) may be 256 bytes and 16 parts,
  and the value it is compared with 2,048 bytes (400 beyond).
- At most 512 connections: 64 from one address, and 256 from the addresses
  of one IPv6 /64 together.
- A Node that expires is removed with everything under it, at most 4,096
  resources at a time (the Node that passes the number is finished);
  between two such steps the requests that are waiting are answered, so a
  very large Node going away does not hold up the heartbeats of the others.
- A request has 8 KiB of headers and 256 KiB of body at most. Its headers
  must arrive within 5 s of their first byte and its body within 5 s more; a
  connection may wait 15 s between requests. A body must have a
  `Content-Length`: a chunked body is answered 411.
- A WebSocket connection that falls behind (64 Grains or 4 MiB waiting, or
  256 MiB held for all connections together, counted until written), whose
  first Grain would be over 160 MiB, or that answers no ping for a minute,
  is closed. The client of a persistent subscription connects again and is
  sent the whole state. A non-persistent subscription is removed when its
  last connection closes: its client makes a new one
  (`POST /subscriptions`) and connects to that.
- The first Grain of a connection is the whole state its subscription
  sees, and it counts against the 256 MiB while it is written. With a store
  near full that Grain is over 100 MiB, so only two clients can be sent it
  at once, and a third is closed and must try again. Two clients that ask
  for everything and never read can so keep others from connecting, for
  the 5 s after which a write is given up, and again each time they
  return. The peer filter is what keeps such clients out.
- Expiry and update rates are measured by a clock that does not step:
  setting the computer's clock removes no Node.
- One registry: it does not share state with another instance.
- **No TLS and no authorization** (BCP-003-01, IS-10): plain HTTP. Whoever the
  peer filter answers can register, delete and subscribe. Keep it on a
  network you trust.
- A browser page changes nothing unless its origin was allowed: a request that
  can change state needs an allowed `Origin` (or none, as from a Node),
  `Content-Type: application/json`, and a `Host` the registry is known by.
- No unicast DNS-SD advertisement (that is a zone file on the DNS server), no
  IS-09 System API.
- Times are the system clock moved to TAI by a fixed 37 s, not PTP.

### A registry on loopback only, and names

A registry started on a loopback address is meant to be read from this
machine only. The `Host` check that keeps a web page from reaching it by a
name of its own takes `.local` names today whatever address the connection
came to. So somebody on the local network who can answer multicast DNS can
make a `.local` name resolve to 127.0.0.1 in a browser on this machine,
and a page of theirs can then read (not change) a loopback-only registry.
`anyway-http` decides this per connection (a connection that came to a
loopback address takes loopback names only), and the registry has that
rule when it moves onto `anyway-http` with anyway-base 0.1.0-beta.10.
Until then: a loopback-only registry is not a secret from a hostile local
network.

## Running the AMWA NMOS Testing Tool against it

Start the registry for the tool with:

```sh
anyway-nmos-registry --listen 127.0.0.1:8010 --announce --priority 0 \
  --allow-origin null --allow-origin http://127.0.0.1:8010
```

(with the address and port the tool is given), or with `--allow-origin '*'`.
Why each flag, as measured with `nmos-testing` commit `017b7d8`:

- `--allow-origin null`: the tool sends `Origin: null` with its HTTP
  requests. With no origin allowed, the registry refuses every one that
  changes something (403), and 48 tests fail. That is the guard working.
- `--allow-origin http://<address>:<port>` (the registry's own): the tool
  opens its WebSocket connections with the registry's own address as
  `Origin`. With only `null` listed those handshakes are refused (403) and
  four tests fail (`test_22_2`, `test_23_1`, `test_24_1`, `test_31`).
- `--priority 0` (any of 0 to 99): at 100 the tool warns that the registry
  is advertised as a development one.
- `--announce`: the tool looks for the DNS-SD advertisements.

Both forms give the same results. Both let any web page change the
registry (any page can make its requests carry `Origin: null`), so they are
for a test bench: run the tool and the registry where no browser reaches
them, as here in a network namespace that holds only loopback.

## Tested with the AMWA NMOS Testing Tool

`nmos-testing` (commit `017b7d8`), suite IS-04-02 (Registry APIs), on
2026-12-22, against `anyway-nmos-registry --listen 127.0.0.1:8010 --announce
--priority 0 --allow-origin '*'` (the tool sends an `Origin` with its
requests). The tool and the registry ran in a network namespace that holds
only a loopback interface. One Node with a Device, two Sources, two Flows, a
Sender, a Receiver and a subscription was registered beforehand, so that the
tool's tests of single resources had something to read.

| IS-04 version | Pass | Fail | Warning | Could Not Test | Test Disabled | Manual | Not Applicable | Total |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| v1.3 | 74 | 0 | 0 | 2 | 16 | 1 | 3 | 96 |
| v1.2 | 70 | 0 | 0 | 1 | 16 | 1 | 4 | 92 |
| v1.1 | 70 | 0 | 0 | 1 | 16 | 1 | 4 | 92 |
| v1.0 | 54 | 0 | 0 | 1 | 16 | 1 | 20 | 92 |

The tests that did not run:

- **Test Disabled** (16): the authorization tests, which run only against an
  API with IS-10.
- **Could Not Test**: `GET` (and at v1.3 `OPTIONS`) on
  `/resource/{resourceType}/{resourceId}` of the Registration API, for which
  the tool found no resource to ask for (the path answers; our own tests read
  it). It is the tool's result for any registry, not a gap here: the same
  tool commit, run the same way at v1.3 against the registry of Sony's
  nmos-cpp (the public image `rhastie/nmos-cpp`, built from nmos-cpp
  `b6c8367`, used as a black box), reports the same two tests as Could Not
  Test. That run: 73 Pass, 0 Fail, 2 Could Not Test, 1 Not Implemented
  (`test_25`, ancestry queries, which this registry passes), 16 Test
  Disabled, 1 Manual, 3 Not Applicable, of 96.
- **Manual** (`test_25_1`, ancestry queries over WebSockets): the tool leaves
  it to the tester. Not done by hand.
- **Not Applicable**: the tool's own set-up and tear-down steps; the 409 test
  below v1.3; and at v1.0 the tests of paging, downgrade, RQL and ancestry
  queries and of a Sender with a null `flow_id`, which that version does not
  have.

Not tested here: HTTPS (`ENABLE_HTTPS`), unicast DNS-SD (`DNS_SD_MODE`
unicast), and the registry with real Nodes of other makers.

**The System API** (`--system`): suite IS-09-01 at the same tool commit, in the
same kind of namespace, on 2026-12-22. Of 15 entries 5 tests ran, and all 5
passed: 0 Fail, 0 Warning. The other 10:

- **Test Disabled** (7): the authorization tests. They run once the System
  API takes IS-10 tokens and the tool is told so (`ENABLE_AUTH`).
- **Not Applicable** (3): the tool's own set-up and tear-down steps.
