# Trust and security

**Anyone who can reach a device's listener can control it**, unless its
program is built with secure control and its owner has turned it on (the last
section). AES70's own secure sessions are not implemented.
Any AES70 controller, `anyway-control`, or any web page that may open the WebSocket
(`Origin` policy `SameHost` by default, so only the device's own page) can
read and write every control the device exposes.

- By default a server accepts only this machine and peers on the local
  subnet (`PeerFilter::LocalSubnets`). That keeps out other networks, not a
  neighbour: it trusts the source address, which a host on the same network
  can forge. `PeerFilter::Any` removes even that.
- A server can give every peer but this machine read-only sessions
  (`network_access(Access::ReadOnly)`); nothing does by default.
  "This machine" means loopback: a remote peer arriving through a proxy or
  forward on the device's machine (a container's userland proxy, an SSH
  `-L` forward, a reverse proxy) comes from 127.0.0.1 and gets full access,
  and so does any local program.
- The control page's rule that phones are view-only is a rule of the page's
  layout, not security: any other client on the network can still write.
- Run a device only on a network whose users you trust, and keep it off the
  internet.

## Secure control

`anyway-control-net`'s feature `secure` lets a device take changes from
approved controllers only: a key for each, approved once by six digits, with
a role (viewer, operator, admin), over TLS 1.3. **It is off by default**, in
the build and on the device; `virtual-amp` and `anyway-control` do not have
it yet. Once on, everyone else on the network may still read, and any local
program is still an admin. The control page cannot be approved yet, so on
other machines it only reads. It has had no independent review. What it
stops and what it does not, row by row:
[design/secure-control.md](design/secure-control.md).

To report a security fault privately, see [SECURITY.md](../SECURITY.md)
(GitHub's private vulnerability reporting); do not open a public issue.
