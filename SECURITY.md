# Security policy

## Reporting a vulnerability

Report it privately, through GitHub's private vulnerability reporting: the
**Report a vulnerability** button on this repository's **Security** tab
(https://github.com/Anyway-Audio/anyway-control/security/advisories/new).
Please do not open a public issue, pull request or discussion for it. If
the button is missing, open a public issue that says only that you have
something to report privately, with no detail.

Say what you found, the version or commit, how to reproduce it (a packet
capture or a few bytes is ideal), and what it lets an attacker do. Remove
your own network's addresses and host names first.

## In scope

- Every parser fed by the network: OCP.1 messages, the WebSocket and HTTP
  handling of the web listener, and the DNS-SD records of
  `anyway-control-discovery`, in `anyway-control-ocp1`, `anyway-control-device`, `anyway-control-client`,
  `anyway-control-net`, `anyway-control-web` and `anyway-control-discovery`.
- Anything reachable from the network while a device built on these
  crates, or `anyway-control`, runs: a panic, a hang, unbounded memory or CPU,
  reading or writing outside a buffer.

Out of scope: what a device built on these crates allows anyone on the
network to do. There is no TLS of its own, no login and no secure
sessions: anyone who can reach such a device can control it with any
client (another browser, `anyway-control`, any AES70 controller). By default a
server accepts only this machine and the local subnet, which keeps out
other networks and not a neighbour (a source address can be forged). The
README's "Trust and security" says the same. Reports that a limit does not hold
(a table that grows without limit, a connection that cannot be closed)
are in scope.

## Supported versions

Anyway Control is alpha: the crates are published as `aes70-*` `0.1.0-alpha.6` and, from the first release under the new names, as `anyway-control-*` from `0.1.0-alpha.7` (from `0.1.0-alpha.8` for `anyway-control-discovery`), latest `0.1.0-alpha.10`. Only the
latest published version of each crate, and `main`, receive fixes; there
are no backports.

## What to expect

Reports are read. This is a small volunteer project with one maintainer,
with no guarantee of a response time. A fix is made in the advisory's
private fork, released as a new version of each affected crate, and the
advisory is published with it, crediting you unless you ask not to be
named. A published version with a security fault may be yanked.
