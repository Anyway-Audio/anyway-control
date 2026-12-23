# Secure control: approved controllers only

What is built, how it works, and what it stops and does not. The code:
`anyway-trust` (keys, pairing, the store; no I/O; a crate of Anyway Base) and
`anyway-control-net`, feature `secure` (the transport and the rules). **Off
by default**: a server without a `Security` is as it was, and a new
`Security` is in the open mode, which is as it was but for what
acts on every controller at once (below).

## In one paragraph

Every device and every controller has one P-256 key and is known by its
fingerprint. A controller connects over TLS 1.3 on a port of its own, both
ends proving their keys. Unknown, it may read, and ask to be approved: it
shows six digits, and someone who already controls the device types them
there. From then on its key has a role: viewer, operator or admin. Other
makers' controllers keep plain AES70 and, once the device is secured, read
and subscribe but change nothing. The device's own machine stays an admin.

## Modes

| Mode | Plain AES70 from the network | Secure transport, unknown key | Secure transport, approved key | This machine (loopback) |
|---|---|---|---|---|
| `Open` (default) | as before | as before | as before | as before |
| `Secure` | reads | reads, may ask | its role | admin |
| `SecureStrict` | closed at once | may ask, reads nothing else | its role | admin |

"As before" is what the host's access policy gives, full control unless it
says otherwise. The mode is changed on the device's own machine
(`Security::set_mode`), never over AES70, and holds for open sessions at
once.

Every command passes the one authorizer hook. In order: a stranger in the
strict mode; who may change the list of approved controllers (below); the
role against the method's need; the device lock, which answers `Locked` to
an operator's change while an admin may still make it. AES70's own locks
come after, unchanged (AES70-1-2024 26).

**While the device is open, everyone is an admin of it, but not of the list
of approved controllers.** That list, the requests, the device lock and the
breaking of locks are for an approved admin or this machine in every mode.
Otherwise a stranger could approve its own key today and still be there
after the owner secures the device.

**What acts on every controller at once** is for an approved admin alone, in
every mode, the open one included. Anyone else is answered
`PermissionDenied`, a loopback session too: that it comes from this machine
is a label, not a person's approval. Two cases:

- *Silencing the device.* `OcaSubscriptionManager.DisableNotifications`
  (AES70-2-2024, method 3.3) stops the notifications of every controller for
  as long as the caller stays connected. They would go on showing old values
  as current. An approved admin who does it is undone when it disconnects,
  is removed or loses the role. `ReEnableNotifications` keeps its ordinary
  need.
- *Locking everyone out.* A lock on the device manager locks the whole
  device (AES70-1-2024 26 rule 10), and `SetLockNoReadWrite` stops reads as
  well. Whoever held it could keep it by talking. So only they may lock the
  device manager, any other manager or the root block. An object of
  `OcaLockManager`, which nothing here has, would have to hold its
  `LockWait` to the same rule: the hook does not see which object it asks
  for.

An approved admin can still lock the whole device, and then no other session
gets through, this machine's included: rule 10 leaves no exception, and the
AnywaySecurity object is locked with the rest. The way past it is not AES70:
`Security::break_lock(1)`, or `break_locks()` for all of them, called by the
device's own program for a local command; `recover` does it too. Removing
that admin on the machine also ends its locks, and so does five minutes of
its silence.

**What a lock keeps to itself.** Ruled, and built apart from this: while an
object is held under a `NoReadWrite` lock, only the holder may read it
(AES70-1-2024 26 rule 5), so its `PropertyChanged` values go to the holder
alone. The other sessions' mirrors show what they had as stale, "locked by
another controller", never as current, and read the object again when the
lock ends, however it ends (`Security::break_lock` included). The device
then sends the last value it withheld of each property to those it withheld
it from, so that a controller subscribed to one property's changes, which is
sent no lock state, learns it too. Nor may anyone learn the value another
way meanwhile: not from the history, a meter or a viewer's log. The
subscription manager's own events are withheld by no lock.

**Before `FaceOptions::lock_everything` can default to on**
(`anyway-control-face`), all of this must hold, and the change of default
and the rule must land in one release:

- Only an approved admin (a key a person approved; not the default grant,
  not `PrincipalKind::Local` by label alone) may call `SetLockNoWrite` and
  `SetLockNoReadWrite` on the device manager (object 1), the subscription
  manager (object 4) and the root block (object 100). Every other session is
  answered `PermissionDenied` there. The reason is rule 10 above: such a
  lock takes the whole device, reads included for `SetLockNoReadWrite`, for
  as long as its holder keeps talking, since `Limits::lock_silence_ms` ends
  only a silent holder's.
- Tested with the three lockable, as that option leaves them: an ordinary
  session's lock on each is refused and a second session still reads; an
  approved admin's is taken, and another approved admin's `Unlock` is
  answered `Locked`, which is AES70's own rule.

The rule and the test are here, for a server that is given a `Security`. A
server without one has no such rule, so the option stays off there.

## AES70's own security

- Access control is outside AES70 and left to the application, which may
  use AES70's security to protect it (AES70-1-2024 clause 25, Note 2). The
  refusals are the model's own statuses, `PermissionDenied` and `Locked`.
- A device may offer secure and insecure control side by side
  (AES70-1-2024 6.1 item 3, clause 25). Plain `_oca._tcp` and `_ocaws._tcp`
  stay as they are, so any maker's controller still connects, reads,
  subscribes and meters a secured device, and controls an open one.
- AES70's own TLS session type is TLS 1.2 with a pre-shared key and one
  cipher suite (AES70-3-2024 8.4.3.2.2). It is not built: rustls does not
  have that suite, and one shared key names nobody and cannot be taken from
  one controller. Nothing here is in its way: it is another transport type
  with its own port (8.4.2) and service name, `_ocasec._tcp` (Table 4), and
  the Security Manager's object number stays free (AES70-1-2024 8.2, Table
  3). Our transport is never announced under that name, because a standard
  controller would try its pre-shared key there and fail.
- Lightweight notifications are datagrams in clear, which AES70-3-2024
  8.4.3.2.4 notes as a loophole of a TLS session. A session over the secure
  transport is answered `NotImplemented` for them.

## The secure transport

TLS 1.3 only (rustls, on ring). ALPN `anyway-ocp1/1`. Each end shows one
self-signed certificate on its P-256 key; its names, dates and issuer are
not looked at, so a wrong clock breaks nothing. The fingerprint is the
SHA-256 of the key's SubjectPublicKeyInfo with the point uncompressed. No
session is resumed and no early data is taken: every connection proves both
keys again. Inside is OCP.1, unchanged.

A connection first waits, for 1 s at most, until its whole first message is
there, which costs the device next to nothing. Then it runs its handshake,
for 5 s at most, which costs a signature. For strangers there are 80 places
to wait (40 from one address) and 32 to run (16 from one address). Nobody
queues for a place: when they are taken, the oldest connection of the
address with the most goes. An honest one is through within milliseconds on
a local network, so it is lost only when as many others arrive in that time.
**This machine, and the addresses approved controllers were last seen at,
have places of their own** (40 and 16) and are served first. The address is
kept in the store for this, and nothing gives it out.

**What this can't do.** Who a connection is from is known only at the end of
its handshake, so an attacker *at the same address* as a controller (behind
one NAT, or on this machine) shares its places. It must send whole first
messages, not just open connections, and fast. Measured on a desktop
computer, over loopback, 40 connections each (`measure_floods`; the flood
ran on the same computer, and a small device gives way sooner):

| Flood, a second | A stranger | An approved controller, at another address than the flood | One at the flood's address | This machine, flooded from itself |
|---|---|---|---|---|
| Connections that say nothing or five bytes, 10,000 (first two columns also 20,000) | 0 lost | 0 lost | 0 lost | 0 lost |
| Whole first messages, 200 | 0 | not measured | 0 | 0 |
| Whole first messages, 800 | 0 | 0 | 0 | not measured |
| Whole first messages, 2,000 | 7 lost | 0 | 34 lost | 40 lost |

Said plainly, two things:

- **About 2,000 whole first messages a second, from many addresses, can
  still block a first pairing.** At that rate 7 of 40 strangers were lost
  here, and 38 of 40 in the reviewer's run. Each message costs the device a
  signature. An approved controller at its own address lost none.
- **At the same address, an honest first message must arrive before 24 newer
  connections from there do** (40 for an address where no approved
  controller was seen). On a local network that is milliseconds; over a slow
  radio link it is less sure.

So a program on the device's machine can shut the secure listener to that
machine. It is no more than such a program can do already: it is an admin
over plain loopback, which this does not touch. Telling the accounts of one
machine apart would not change that. Sessions already open are served
throughout, up to 32 ms late at 2,000 a second.

### Inside a WebSocket

A page in a browser has no TCP connection of its own. It asks the web listener
for the WebSocket subprotocol `x-anyway-ocp1-tls`, and the payloads of the
binary messages are the bytes of the same TLS connection as on the secure port:
same keys, same ALPN, same pairing, same roles. How the bytes are cut into
messages means nothing. The rules of the web listener (`Host`, `Origin`, the
peer filter) come first, as for a plain page.

- **One count.** After the upgrade a page's connection waits for its first
  message and runs its handshake in the places of the secure port, under the
  same 1 s and 5 s, and one handshake begins in a turn of the server, however
  they came. A second way in is no second budget for a flood.
- **Its first message is read**, up to 4,101 bytes, where a TCP connection's is
  only looked at, and given to the handshake again. What is no TLS handshake
  is closed without an answer.
- **It may hold and cost little** until it is a session. A message has room for
  one TLS record (20 KiB; a plain WebSocket's has 64), for as long as it lasts:
  the page cuts what it sends. It may send 8 pings, pongs or empty messages,
  and is closed after them; as a session it has the rate that every WebSocket
  has (`ws::IDLE_FRAMES`). Each ping is answered, and 80 connections that sent
  5,000 a second each held up an admin's change by 323 ms at the median before
  that.
- **Never the plain one by accident.** A client that offers this subprotocol
  beside the plain one gets this. A server without secure control refuses it,
  or takes the plain one where that is offered too.
- **A rule for the page: once it holds a device's key it offers this
  subprotocol alone, always.** When that is refused, or the device proves
  another key, it changes nothing and says so. It never goes on in plain.
- **Whose page it is** counts only for "this machine": a page of another host,
  open on the device's own machine, is a stranger until its key is approved.
- **In the strict mode** the web listener closes the network's connections at
  once, this kind included, page and files, as before. The page belongs to
  the ordinary secure mode; in the strict one an approved phone uses its app,
  over the secure port. One that waits or runs its handshake when the mode is
  turned strict is closed too; a session that is open and approved goes on.
- With no session free it is closed with 1013, after the handshake.

**The page's end** is `anyway-control-web`'s module `secure` (`SecureLink` in
JavaScript): bytes in and out, for the page's own WebSocket. The page fetches
it as a file of its own, only when somebody asks to control or it holds a key;
`scripts/web-secure-size.sh` holds that file to 200,000 bytes gzipped.

- **Who the device is, is settled there and not in the page's script.** Until
  it is, nothing can be sent. A device that proves another key than the one
  the page holds is asked one thing, the changes of its key
  (`GetKeyChanges`). In the handshake before that, any device that asks gets
  the page's public key and the proof that the page holds it: an impostor can
  recognise this browser again, and learns nothing more. When the known key signed for the new one, the page goes
  on and keeps the new one; else the link is closed to the page for good.
- **The parts:** TLS is rustls on ring, as at the device. The page's secret key
  is made and used by ring alone. `p256` reads public keys and checks the
  signatures of key changes. The certificate that shows the key is the one
  thing written here. **No outside body has audited how these parts are put
  together**, and `p256` has had no independent audit.
- **What it cannot do:** a page that came over plain HTTP can have been changed
  on its way, and then does what the changer likes. The page's key lies in the
  browser's storage of the device's address, where any page from that address
  can read it.
- **A key that is missing is never a stranger by accident.** `new SecureLink`
  throws without the device's key; `SecureLink.stranger` is for a device that
  never had one here. The page keeps its own key and the device's together, in
  one write, when the person has said yes, and never one alone: its own key
  without the device's means that the device's was lost, and the page says so
  and asks again. When the browser lost both, nothing tells it from a new one.
- The page ends a link that is `Opening` for longer than 5 s: the module has
  no clock.

Such a session is `Via::WebSocketTls` in the device's history, whatever the
host's access policy calls it, and is never told anything over UDP, as one of
the secure port is not.

## Pairing

The controller shows six digits; someone who already controls the device
types them there. Both ends make them from their keys, the TLS session and
two random numbers, one of which the controller commits to first, so someone
in the middle cannot search for a match: each request is one chance in a
million, and there are at most 8 in the life of one code. A device can also
make a line to paste or show as a QR code, which names its key and holds a
one-time secret. The protocol, its reasons, limits and formats are in
`anyway-trust`'s design, [pairing.md](https://github.com/Anyway-Audio/anyway-base/blob/main/docs/design/pairing.md).
What is this side's:

- The exporter's label is `EXPORTER-anyway-pairing-v1` (RFC 8446 7.5).
- Only an approved admin or this machine may type the digits.
- The controller asks its person "does the other screen say approved?" before
  it keeps the device's key.

## What is kept

`Security::open_folder` keeps three files, on Unix with mode 0600 in a
folder with mode 0700; files others can read or write are refused, as are
symbolic links and files of another account. A folder that is already there
must be this account's, and nobody else may write in it. Each file is
replaced whole. A change is saved before it holds;
one that cannot be saved is not made.

- `device.key`: the private key, PKCS #8, not encrypted.
- `device.rotations`: the signed changes of this device's key.
- `trust.json`: the mode and the device lock (`settings`), the approved peers (key, name,
  what for, role, when, by whom, earlier keys, last address) and the removed keys. JSON,
  `"anyway_trust": 1`. Read strictly: an unknown field, a key twice or a
  list too long makes the whole file damaged. One exception: when an older
  program meets a peer approved for something it does not know in every
  detail (a new use, a new role, a new condition), that one peer gets
  nothing, the others keep what they have, and its entry is written back as
  it was. A kind of "who did it" that it does not know is written back too.
  Anything else unknown, a mode or a field of the file, makes the file
  damaged for the older program: guessing at a mode could open the device.
  **Going back to an older version may therefore need the backup made
  before the upgrade**; without it the device comes up secured with nobody
  approved, and the newer file is kept as `trust.json.bad`. At most 64 peers and 256 removed keys.

Who did something is kept as what it is (`By`): this machine, an approved
peer with its key, or anyone else. A controller that calls itself "this
computer" is still shown as a peer, with its key beside the name, and AES70
gives the kind as a number.

**A store that cannot be opened stops the server.** When the folder or a
file in it is not this account's alone, or the key does not read, there is
nothing to serve with, and serving without it would be a device open to
everyone. `Server::secured` takes the answer of `open_folder` as it
is; given an error, `start` fails with it before it binds a port. (A store
that opens but is damaged or gone is the other case, below: the device
serves, secured, with nobody approved.) An error that keeps a device off
the network is noticed and put right; one that opens it is not.

**An old copy put back is believed.** Whoever can write the folder, or
restores a backup of it, brings back what it says: a controller removed
since is approved again. Nothing in the file can tell, since every part of
it is as old as the rest. After restoring a backup, look through the
approved peers. A count kept outside the file (in the operating system's
key store, or in hardware) would show it; there is none yet.

A device with other storage implements `secure::Keeper`. Keychain (macOS,
iOS) and DPAPI (Windows) are not built; on Windows the files have the
folder's rights.

## Removing, and changing keys

**Removing** a controller closes its sessions at once and makes it a
stranger, by its present key or any earlier one. It may ask again; the
request says it was removed. The list is each device's own: a device that
was off keeps the controller until it is removed there too.

**Changing a key** without pairing again: the old key signs for the new and
the new for the old. A device follows such a chain (8 changes at most) only
in a session that proves the last key, and only from a key it has approved
now. Anyone may show it one, so it checks no signature before it knows that
the chain leads from an approved key to the session's, and takes 4 a session
at most; the old key is a stranger's from then on. A controller does the same
with a device it knows (`connect_known`). Whoever stole a key can also sign
for a key of their own, so for a stolen key the answer is removal, or
`start_over` for the device: a new key nothing vouches for, and nobody
approved.

## Nobody is locked out

- An upgrade leaves the device open to everyone it was open to; only what
  acts on every controller at once needs an approved admin. Controllers can be approved while the device
  is still open, and the mode is changed after.
- `set_mode`, removing a peer and lowering a role are refused when they
  would leave no approved admin and no working loopback admin. "Working" is
  checked: a listener must take loopback connections, and the host's access
  policy must make them admins.
- This machine (loopback) is an admin in every mode. A host behind a proxy
  or a port forward, where strangers arrive from loopback, says so with
  `trust_this_machine(false)`.
- A device that stalled (a sleeping machine, a busy one) reads what is
  waiting before it closes anyone for silence.
- `Security::recover`, for a local command: open, unlocked, every AES70
  lock broken, peers kept.
- A store that is damaged, from a newer version or gone beside a key never
  opens the device: it comes up in `Secure` with nobody approved, says so
  (`Security::fault`), keeps the damaged file, and its own machine puts it
  right.

## Threats

| Who | What it stops | What it does not |
|---|---|---|
| **Someone on the same network** (a guest, a stranger at a venue jack) with any AES70 controller | Secured: every change, the clock's settings included, on TCP and WebSocket. | In `Open`, nothing: the network must be trusted. In `Secure`, they read names, routes and levels (`SecureStrict` stops that). |
| **Someone on the network who wants to blind or freeze the device for all** (`DisableNotifications`, a lock on the device manager) | Both, in every mode. | In `Open`, a stranger can still lock single controls, and change anything. An approved admin can do both; the machine itself breaks the lock. |
| **Someone who listens** | Over the secure transport, reading what is said. | Plain sessions are in clear. Who talks to whom, when and how much always shows. No post-quantum key exchange: traffic recorded now could be read by a future quantum computer. |
| **Someone in the middle** (ARP spoofing, a rogue access point) | Changing or replaying what an approved controller says; posing as a device to a controller that knows it (`IdentityChanged`); pairing in the middle, but for 8 chances in a million each time. | Cutting the connection. Changing what a *plain* controller reads. Someone who does not check that the other screen says "approved" may trust an impostor. |
| **A stranger who guesses** digits, or floods with requests | Guessing: the limits above. Strangers cannot keep out a controller with a pairing line, or an admin's session. | Strangers can use up the requests, so that a controller *without* a line waits. |
| **A stolen pairing line** | Getting in: the digits. | One wasted request, which the admin sees. |
| **A stolen laptop or phone** | After removal: everything, at once, at each device that was told. | Until then it has its role. There is no list shared between devices yet. |
| **A stolen or copied device** (its disk, a backup) | It does not hold any other device's key. | Its key: someone can pose as that device to its controllers until they forget it. Files are not encrypted. An old copy of the store, put back, approves again whoever was removed since. |
| **An account on the device's machine** | Nothing, on purpose: that is the owner's way back. | A local program is an admin over loopback. |
| **A proxy or port forward on the device's machine** | With `trust_this_machine(false)`: its clients are strangers. | By default they arrive from loopback and are admins. |
| **A web page in someone's browser** | Another site: the web listener's `Host` and `Origin` rules, as before. A page of another host open on the device's *own* machine, over loopback: a stranger. | No page can be approved yet (the device's side is there, the page's is not), so in `Secure` the control page changes things only on the device's own machine. |
| **An operator** | Changing settings, names, the clock, who is approved; changing anything while the device lock is on; locking a block or the whole device. | It can lock what it may operate; an admin breaks that lock (`BreakLock`). |
| **An approved admin gone bad** | Changing the mode or taking the last way in. | Everything else, approving friends included. The host's events say who did what. |
| **Broken or hostile input** | Every parser is bounded, tested with any input and fuzzed; `unsafe` is forbidden in both crates. | A fault in ring, rustls or p256. p256 states that it has not been audited; it signs and checks key changes and makes the key, and the TLS session does not use it. |
| **Floods** | Handshakes, requests, sessions and lines are bounded. This machine and the addresses of approved controllers have places of their own to connect, an approved controller has a claim to a session that strangers at its own address cannot take, and one key holds 4 sessions at most, a stolen admin's included. | Enough traffic still fills a network, and handshakes cost processor time in the task that serves control: on a small device a flood of them slows every controller. A flood from a controller's own address, or on the machine itself, can keep new connections from there out while it lasts. |
| **PTP, SAP, mDNS, NMOS** | Nothing. | Not covered here. NMOS is the host's to hold to the mode. Discovery says where to look, never whom to trust. |

## What a host does (Anyway Route, others)

1. Turn on feature `secure`; `Security::open_folder` beside its settings,
   its answer, the error too, to `Server::secured`, and
   `secure_tcp`. **Never start the control listener without it because it
   did not open.** Show `fault()`.
2. Give local commands, and a page on the device's own machine, for: who
   asks, approve (digits and role), refuse, list, remove, role, mode, device
   lock, break locks, pairing line, change key, start over, recover. Never offer the mode
   or `recover` to the network.
3. Write `on_event` in its history; show who asks as a banner ("Kitchen
   phone asks to control: type the digits it shows").
4. Hold everything that is not AES70 to the mode itself, NMOS above all: a
   change by an NMOS client is an unknown stranger's, so refuse it unless the
   mode is `Open`.
5. With a `Security` on its server, it can drop a refusal of its own of
   `DisableNotifications`, and may build the face with `lock_everything`.
6. Announce the port (`GetSecurityInfo` gives it over plain AES70, but not
   in the strict mode) and set capability bit 13 and state bits 0 and 1 of
   the register.
7. List only the pages of approved devices as WebSocket origins once
   secured.
8. As a controller: `connect_known` for approved devices, and never plain
   AES70 for them without asking the person.
9. Say in words what the mode does not cover.

## Before secure mode may be on by default

- One key holds only a few sessions (`Limits::max_sessions_per_key`, 4):
  **done.** The seat kept for an admin is then a last resort only.
- Hosts give their owner the way back by the in-process API (`recover`,
  `break_locks`, `approve`), not by AES70 alone, and show
  `Security::fault()`.
- A run on a small device: what 2,000 whole first messages a second do to
  the sessions already open.
- An old `trust.json` put back is noticed.
- `p256` has had an independent audit, or is replaced.
- The control page can be approved (first of the open points).

## Open points

- **The page.** The device's side of a secure session inside a WebSocket is
  there; no page has the other side yet. Until one does, securing a device
  makes the control page read-only on every other machine, which is why
  `Secure` must not become a default yet.
- **The default grant stays admin until secure control is on by default.** A
  server without it cannot tell who anyone is, so an operator by default
  would break today's controllers and protect nothing. The two change
  together: then a stranger gets less, and admin comes only from an
  approval, the host's own policy or loopback.
- **One approval for several devices** (a site with a key of its own, signed
  credentials, removals that spread). The store is versioned for it; none
  of it is here.
- **ring or aws-lc-rs.** rustls now marks its ring provider as lacking
  post-quantum key exchange. It does not weaken who may change a device.
  Weigh it before audio keys cross this channel.
- **`p256` has had no independent audit** (it says so itself). It makes the
  key and signs and checks key changes; TLS uses ring. Weigh it again with
  ring.
- **An old store put back** is not noticed (above): a count outside the file.
- Key stores of macOS, iOS and Windows.
