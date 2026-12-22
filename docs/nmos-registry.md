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
| `--allow-origin ORIGIN` | let the browser page of this origin read and change the registry (repeatable); `*` lets every page of every site do both, for a test bench only | none |
| `--allow-any-origin-to-read` | let every browser page read, never change | off |
| `--host-name NAME` | a host name the registry is reached by, besides IP addresses and `localhost` (repeatable) | none |
| `--announce` | advertise by multicast DNS on the interface of `--listen`: `_nmos-register._tcp`, `_nmos-query._tcp` and the legacy `_nmos-registration._tcp` | off |
| `--priority N` | the `pri` advertised: 0 to 99 live (0 the highest), 100 and over development | 100 |
| `--expiry SECONDS` | a Node with no heartbeat for this long is removed with everything it registered | 12 |

## What it does

- **Registration API**: `POST /resource`, `GET` and `DELETE
  /resource/{type}/{id}`, `POST` and `GET /health/nodes/{id}`. A registration
  is checked against the AMWA schema of the version in the path, and a child
  is refused before its parent. A resource held at another version answers
  409. Removing a resource removes what belongs to it.
- **Query API**: every resource list and single resource; resources registered
  at an older version are translated up, and those of a newer version are
  shown only with `query.downgrade`. Basic queries, RQL (`query.rql`),
  ancestry queries and paging (`paging.since`, `paging.until`, `paging.limit`,
  `paging.order`, the `Link` and `X-Paging-*` headers; 10 a page by default,
  100 at most).
- **Subscriptions**: `POST /subscriptions`, then a WebSocket at the `ws_href`
  answered; it is sent the present state, then each change, no more often
  than `max_update_rate_ms`. A subscription that is not `persist` goes when
  its last connection does.

## Limits, and what it does not do

- State is in memory: a restart empties the registry, and Nodes register
  again when their heartbeat is answered 404.
- At most 65,536 resources, 256 subscriptions, 512 connections (64 from one
  address); requests of at most 8 KiB of headers and 256 KiB of body. A
  WebSocket connection with 64 Grains waiting is closed.
- One registry: it does not share state with another instance.
- **No TLS and no authorization** (BCP-003-01, IS-10): plain HTTP. Whoever the
  peer filter answers can register, delete and subscribe. Keep it on a
  network you trust.
- A browser page changes nothing unless its origin was allowed: a request that
  can change state needs an allowed `Origin` (or none, as from a Node),
  `Content-Type: application/json`, and a `Host` the registry is known by.
- No unicast DNS-SD advertisement (that is a zone file on the DNS server), no
  IS-09 System API.
- RQL operators other than `and`, `or`, `not`, `eq`, `ne`, `gt`, `ge`, `lt`,
  `le`, `in`, `out` answer 501.
- Times are the system clock moved to TAI by a fixed 37 s, not PTP.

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
  it).
- **Manual** (`test_25_1`, ancestry queries over WebSockets): the tool leaves
  it to the tester. Not done by hand.
- **Not Applicable**: the tool's own set-up and tear-down steps; the 409 test
  below v1.3; and at v1.0 the tests of paging, downgrade, RQL and ancestry
  queries and of a Sender with a null `flow_id`, which that version does not
  have.

Not tested here: HTTPS (`ENABLE_HTTPS`), unicast DNS-SD (`DNS_SD_MODE`
unicast), and the registry with real Nodes of other makers.
