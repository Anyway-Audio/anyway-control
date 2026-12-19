# Trust and security

**Anyone who can reach a device's listener can control it.** There is no
login and no encryption: AES70's secure sessions are not implemented and the
crates have no TLS of their own (a TLS stream can be handed to a server).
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
- Reserved, not built: every command already passes one authorization
  hook (`anyway_control_device::Authorizer`) that sees who the session is
  (`Grant`: principal, role, way, address), and every method has a need
  (read, operate, administer). By default the hook decides exactly as
  before (read-only or full), so this changes nothing yet. Pairing, keys,
  roles beyond read-only and full, device lock and the secure page
  transport (WebSocket subprotocol `x-anyway-ocp1-tls`, refused today) are
  to come.
- Run a device only on a network whose users you trust, and keep it off the
  internet.

To report a security fault privately, see [SECURITY.md](../SECURITY.md)
(GitHub's private vulnerability reporting); do not open a public issue.
