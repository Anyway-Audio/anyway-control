# NMOS phase 1: the registry

The plan for phase 1 of [the NMOS design](../nmos.md), and what became of
each step. Phase 1 is one pull request in Anyway Control.

## Steps

| # | Step | Where | Proof | State |
|---|---|---|---|---|
| 1 | The design for the whole family | `docs/design/nmos.md` | review | done |
| 2 | The AMWA IS-04 schemas of v1.0 to v1.3 in the crate, with AMWA's LICENSE and NOTICE; the v1.3.3 set moves out of the test fixtures | `crates/anyway-control-nmos/schemas/`, `registry::schema_files` | `schema_tables_list_every_file` | done |
| 3 | API versions, resource types, version translation ("Upgrade Path") | `registry/version.rs` | unit tests | done |
| 4 | The store and the Registration API rules: schema check, referential integrity, 409 across versions, heartbeats, garbage collection | `registry/mod.rs` | `tests/registry.rs` | done |
| 5 | Query parameters: basic queries, downgrade, RQL, ancestry, paging as the specification's examples | `registry/query.rs` | unit tests on each example of "Pagination" | done |
| 6 | Subscriptions and data Grains: sync, added, removed, modified, merged within the update rate, seen through the filter | `registry/subscription.rs` | `tests/registry.rs`, Grains checked against the AMWA schema | done |
| 7 | Both APIs as one request handler | `registry/http.rs` | `tests/registry.rs`, every answer against the AMWA schemas | done |
| 8 | The request guard (Origin, Host, Content-Type) on the registry and on the Node and Connection APIs | `guard.rs`, `api.rs` | `a_web_page_cannot_change_*` in `tests/api.rs` and `tests/registry.rs` | done |
| 9 | The listener: HTTP/1.1 under bounds, WebSocket connections, the timer, the peer filter | `crates/anyway-control-nmos-net` | unit tests; `tests/registry_loopback.rs` over loopback TCP | done |
| 10 | DNS-SD advertisement of the registry | `anyway-control-nmos-net`, feature `announce` | `nmos-testing` test_01, test_02 | done |
| 11 | The program | `tools/anyway-nmos-registry` | `nmos-testing` IS-04-02 | done |
| 12 | `nmos-testing` IS-04-02 at v1.0 to v1.3, in a network namespace that holds only loopback | `docs/nmos-registry.md` | the table there | done |
| 13 | BCP-004-01 receiver capabilities in the model | `anyway-control-nmos` | schema tests, then IS-04-01 test_27 | **moved to phase 2**: it is proved only with a node under the tool, and the node is Anyway Route |
| 14 | The review's findings: removal that costs what is removed, with a budget for one call; a monotonic clock for every interval; `ws_href` made for each request; bounds in bytes; one deadline for a request head; the pong checked; SIGTERM | `registry/`, `anyway-control-nmos-net`, the program | `a_large_node_expires_in_time_for_the_others_to_be_heard`, `a_step_of_the_wall_clock_removes_no_node_and_holds_no_grain`, `each_client_is_given_a_ws_href_at_the_address_it_used`, `bytes_are_bounded`, `a_head_sent_a_byte_at_a_time_runs_out_of_time`, `a_full_queue_drops_its_connection_and_counts_nothing_twice`, `a_subscriber_that_never_answers_a_ping_is_closed` | done |
| 15 | Fuzz targets for the request head, the query string, RQL and a registration body | `fuzz/` | CI job "Fuzz targets" | done |

## Not in phase 1

- Anyway Route on the shared listener and on the new guard: Route's own
  listener already refuses a foreign `Origin` and a foreign `Host` before the
  handler, so it is not open meanwhile, except when started with
  `--nmos-allow-origin '*'`. When Route takes this version of
  `anyway-control-nmos` it must pass the `Host` and `Content-Type` headers
  (`Request::host`, `Request::content_type`).
- The Node API suites (IS-04-01, IS-04-03) were not run again: nothing a node
  serves changed except the refusals of step 8, and they need Route.
- Publishing `anyway-control-nmos-net` to crates.io: with the release that
  Route first uses it in.
- Persistence, more than one registry instance, TLS, authorization.

## Phase 2, in order

Before any of it: this pull request is merged, and the crates move to Anyway
Base ([the design, section 15](../nmos.md)). Route changes only after that.

1. Route's NMOS listener replaced by `anyway-control-nmos-net` (the Node API
   and Connection API served by the shared listener; Route's registry calls
   and DNS-SD browse move too).
2. `bcp004`: constraint sets and the audio parameter constraints, a check of
   a stream's parameters against a Receiver's sets; Route's Receivers say what
   they truly take.
3. Unicast DNS-SD (the wide-area browse lifted into `anyway-dns`).
4. IS-09 read in Route; the System API served by the registry program.
5. IS-05 remainders: second leg, `sender_id` kept, PTP time for activations.
6. IS-04-01, IS-04-03, IS-05-01, IS-05-02 and IS-09-01, IS-09-02 run again.
