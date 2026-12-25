# anyway-control-cli

`anyway-control`, the Anyway Control command line (it was `oca`): an AES70
(OCA) controller, built on `anyway-control-client`. It
reads a device's identity and object tree, gets and sets properties, calls
methods and watches values change, over OCP.1 on TCP or on a WebSocket; it
lists the devices announced on the local network (DNS-SD) and reaches one
by its name.

The program is named `anyway-control` so that the `anyway` command of Anyway
Stream can run it: for a subcommand it does not know, `anyway` runs
`anyway-<subcommand>` from the `PATH` (git-style dispatch), so
`anyway control info ...` and `anyway-control info ...` do the same. The
package is not published (`publish = false`); it is built from this
repository:

    cargo build -p anyway-control-cli            # target/debug/anyway-control
    cargo run -p anyway-control-cli -- info 127.0.0.1:65000

To try it, start the two-channel virtual amplifier of `anyway-control-device` in
another terminal:

    cargo run -p anyway-control-net --features device --example virtual-amp

With `--announce` it also announces itself by DNS-SD on the local network
(it does not without), so that, on the same network:

    cargo run -p anyway-control-cli -- browse
    cargo run -p anyway-control-cli -- info "Virtual Amp"

## Naming a device, an object, a property

- The device is `host:port` or `tcp://host:port` (AES70 devices often
  listen on 65000); the scheme may be in any case and the two forms mean
  the same. Or `ws://host[:port][/path]`: OCP.1 over a WebSocket, to a
  device's web listener (port 80 and path `/` when left out). The client
  sends no `Origin`, and the device checks the `Host` it sends: use the
  device's private or loopback address or a `.local` name; a public name
  is refused with 403. `wss://` is a usage error (this client has no TLS),
  as is `udp://` (exit 64): nothing is sent.
- Or the device's name, as `anyway-control browse` lists it (`"Virtual Amp"`), found
  by DNS-SD (below). A name is looked for only when the argument cannot
  be an address or a host name: it has no scheme, colon or slash, and
  has a character no host name has (a space, `_`, `(`, a letter outside
  ASCII). An IP address or a host name without its port (`192.0.2.10`,
  `localhost`, `amp.local`, `Amp1`, `::1`) is a usage error (exit 64:
  "needs :port, or use --instance NAME to look a device up by name"),
  never a multicast query; so is a malformed address. `--instance` reads
  the argument as a name whatever it looks like (`--instance Amp1`,
  `--instance "Rack 1/Amp: Left"`). `--no-mdns` (any command, or
  `ANYWAY_CONTROL_NO_MDNS` set; the old name `OCA_NO_MDNS` is still read) never uses multicast DNS: a name then fails with
  exit 2 at once, and so does `browse`. The name is
  looked for for at most 3 s (half of `--timeout` when that is shorter),
  in any ASCII case; once seen, 250 ms more for other hosts claiming it.
  Not found is exit 2 with the names seen, one per line; claimed by
  several hosts is exit 2 with each host and its addresses (give one of
  them instead); found, it is connected to by TCP, else WebSocket, and
  messages name it as `"Virtual Amp" (192.0.2.10:65000)`. `anyway-control watch`
  finds it again, on the same host, at each reconnection. Every command
  takes every form.
- An object is a role path from the root block, roles joined by `/`
  (`"Ch 1/Gain"`), each matched exactly or else, when only one member
  matches so, in any case; `/` is the root block; `4097` or `#4097` is an
  object number. A path matching nothing fails with exit 1, and so does one
  where any segment matches more than one object (the message names their
  object numbers). `anyway-control watch` resolves paths by the same rule, the one of
  `anyway_control_client::role_path`.
- A property or method is named as the model names it, in any case
  (`gain`, `SetGain`). Where a class and an ancestor both have one of
  that name, `OcaRoot.Role` names the ancestor's.

Values are written and printed by the type the model gives: integers in
decimal; floats in their shortest form (`-6`, `0.5`), `inf`, `-inf` or
`nan`; `true` / `false`; an enum item by name (any case on input) or
number; a bitset as numbers joined by `|`; a blob in hex (`0x` empty); a
bitstring in binary digits (`0b` empty); a class ID dotted (`1.1.3`);
lists `[a, b]`, structs `{a, b}` in field order, maps `{k: v}`, a
variant `<index>:<value>`. A string is given bare as a whole argument
and is quoted, with JSON escapes, inside other values and on output, so
nothing a device sends can act on the terminal. Nor can what is typed: a
message that quotes an argument (the device, an object path, a property
or method name, a value, the argument parser's own messages) prints it as
visible ASCII, anything else as `\u{hex}`.

## Commands

Every command takes `--json`. `info`, `tree`, `get`, `set` and `call` take
`--timeout <seconds>` (default 5): give up after that long, connecting
included; `watch`'s is below.

Values in JSON have the one JSON form of AES70 values, version 1
(`anyway_control_client::json::value`), which the browser's engine
(`anyway-control-web`) writes too: integers as numbers (64-bit ones past
2^53 as decimal strings), floats as numbers (`"NaN"`, `"Infinity"`,
`"-Infinity"`), an enum or a bitset as its number, a blob as an array
of byte numbers, a bitstring as an array of booleans, a class ID as an
array, lists as arrays, a map as `[key, value]` pairs, a variant as
`{"variant", "value"}`, a struct as an object by field name. The text
form above keeps names (an enum's item, say).

### `anyway-control browse`

Listens on the local network for `--timeout` seconds (default 3) and
lists the AES70 devices announced there (DNS-SD over multicast DNS, every
IPv4 interface that can multicast: `_oca._tcp`, `_ocaws._tcp` and the
other AES70 types), by name: the name, quoted and escaped as `tree`
quotes labels, then each way to reach it, one per address, as the device
argument takes it, with the host the device names:

    "Desk Amp"
      tcp://192.0.2.20:65000  desk.local
    "Virtual Amp"
      tcp://192.0.2.10:65000  amp-1.local
      ws://192.0.2.10:65080/  amp-1.local

A way `anyway-control` cannot use is listed with its service type (`_oca._udp
192.0.2.10:65001 (not used by anyway-control)`). With `--json`, one object
`{version, devices}`: `version` is 1 (raised when a field changes
meaning or goes, not when one is added); `devices` holds one object per
device, `{instance, device, ways}`, `device` the way `anyway-control` would
connect to by that name (`"tcp://192.0.2.10:65000"`), null when several
hosts claim the name or no way can be used; each way `{type, host,
interface, port, addresses, path}` (`path` null but for `_ocaws._tcp`).
Nothing seen is exit 0 with no output and a note on stderr. A device that
says goodbye before the end is not listed. What it prints is what is on
the network when it runs: addresses and host names of other machines.

### `anyway-control info <device>`

The identity, one `name: value` line each, and how many objects the tree
holds:

    model: Virtual Amp
    manufacturer: Anyway Audio
    serial: 0001
    device name: Virtual Amp
    version: 0.1.0-beta.13
    objects: 9

With `--json`, one object with keys `model`, `manufacturer`,
`serial`, `device_name`, `version` and `objects`. Model and version
come from `GetProduct`, the manufacturer from `GetManufacturer`; for a
device that refuses those, from the deprecated `GetModelDescription`. A
field the device does not give is empty.

### `anyway-control tree <device>`

The object tree from the root block down, one `<role>  <class>  #<number>`
line per object, members indented two spaces under their block; an
object's label, quoted (a `"` in it as `\"`), follows its role when the
label is not empty and not the role itself
(`Gain  "Lead vocal"  OcaGain  #4097`):

    Root  OcaBlock  #100
      Ch 1  OcaBlock  #4096
        Gain  OcaGain  #4097
        Mute  OcaMute  #4098
        Level  OcaLevelSensor  #4099

A `+` after the class name marks a class the model does not have exactly
(a maker's own subclass, shown as its nearest known ancestor); `?` is a
role the device did not give, `(no role)` an empty one. With `--json`,
nested objects `{ono, role, label, class, class_id, exact, members}`
(`label` null when the device did not give it or the class has none).
A label never fails and never delays the tree: the labels are read after
the tree, one more command per object, only within the time left of
`--timeout` (less a tenth, at most 0.25 s, to print). Those not read by
then, or after a label read went unanswered or the connection closed, are
left out, with a note on stderr (`anyway-control: 2 of 3 labels not read within the
time`); the exit code stays 0. A refused label is left out with no note.
`--no-labels` reads none; `info` reads none. What the walk had to leave out (an object it could not read, a tree past its
limits) is noted on stderr as `anyway-control: ...`.

### `anyway-control get <device> <object> [property]`

Without a property, every property that has a getter, one line each, the
limits after a value when the getter gives them, and `! <why>` for one
the device would not read:

    Role: "Gain"
    Ports: ! NotImplemented
    Gain: 0  (min -80, max 12)

With a property, its value alone (`0`). With `--json`: for one property
`{name, value}` with `min` and `max` when given; for all,
`{ono, class, properties}`, each property `{name, value, ...}` or
`{name, error}`.

### `anyway-control set <device> <object> <property> <value>`

Writes the property, then reads it back and prints the value the device
holds (it may differ from the one sent, clamped say): `anyway-control set ... "Ch
1/Mute" State Muted` prints `Muted`. When the read-back is refused the
value sent is printed and a note goes to stderr (`"read_back": false` in
JSON). With `--json`, as `get` of one property.

### `anyway-control call <device> <object> <method> [inputs...]`

Calls the method with its inputs, in order, and prints its outputs one per
line (`GetGain` of a gain at -6 dB: `-6`, `-80`, `12`); with `--json`
an array. A method whose last input has no fixed layout cannot be called
from the command line.

### `anyway-control watch <device> [object]`

The value of each property of the object (every object when left out),
then a line for each change, as `<role path>.<Property> = <value>`:

    Ch 1/Level.Reading = -27.713833
    Ch 1/Level.Reading = -26.476189

`<path>.<Property> unreadable (<why>)` for a property that cannot be
read. The path is printed only when, given back to `anyway-control`, it names the
same object; otherwise the object prints as `#<number>`, which `anyway-control`
accepts back as input: an object with a sibling of the same role (two
`Sensors/Level Meter` print as `#4109` and `#4110`), or below such a
sibling, one with a role holding `/` or a role `anyway-control` would read as an
object number (`4097`), one whose role is not known, and a manager. The
root block prints as `/`. `anyway-control tree` shows every object's number beside
its role. How an object prints can change during a watch: when a sibling
with the same role is added, its later lines print `#<number>`, and its
path again once the sibling is gone. Notes come
as they happen: `# lost connection`, `# reconnected`, `# missed
changes`, `# incomplete` (the device holds more than the mirror's
limits), `# notifications off` and `# notifications back` (another
controller turned the device's notifications off for all, so nothing
printed since is known to hold; what changed meanwhile follows the
second), `# locked by another controller: <path>` and `# lock ended:
<path>` (another controller locked that object, or the whole device,
against reading: nothing is printed for it meanwhile, and its values
follow the second), and `# notifications ended: <path>` and `# notifications back:
<path>` (the device ended the subscription to that object, and it has
been made again). With `--json`, one JSON object per line: `{ono, path, property,
value}` or `{..., unreadable}`, and `{event}` for a note (with `ono`
and `path` when it is about one object); `path` is
always a string, chosen as in text (`"#4109"` where the path would not
name the object).

Options: `--count <n>` stops after `n` changes (the starting values do
not count); `--timeout <seconds>` stops after that long in all, exit 0 if
the device was reached by then and 2 if not, and without it the watch goes
on until interrupted; `--retry` keeps trying when the first attempt to
connect fails. Once the device has been reached it is reconnected to after
a loss, whatever `--retry` says.

## Changes in 0.1.0-alpha.6

Released 2026-12-16 (with the library; `oca` is not published).

- New `oca browse`: the AES70 devices announced on the local network
  (DNS-SD, IPv4), with `--json` and `--timeout`.
- The device argument may be a device's name (no scheme, colon or slash,
  and a character no host name has), found by DNS-SD, for every command,
  `watch` included (found again at each reconnection); `--instance` reads
  any argument as a name. A host name or IP address without a port stays
  exit 64. Not
  found and claimed by several hosts are exit 2, the candidates listed.
  A name used to be a usage error (exit 64, "finding devices by name is
  not supported yet"); the messages for a malformed address now say
  `--instance` where it would read the argument as a name.
- `--no-mdns`, or `OCA_NO_MDNS` set, turns multicast DNS off: a name
  fails at once with exit 2. Every test that runs `oca` uses a build
  (feature `test-hooks`) that has no real multicast DNS driver at all.

- The device argument may be `ws://host[:port][/path]` (OCP.1 over
  WebSocket) for every command, `watch` included; `wss://` is a usage
  error saying TLS is not supported. A device that refuses the upgrade
  (403 for a `Host` it does not accept, 503 busy, 404 for a wrong path),
  is no WebSocket server, or does not answer within 10 s ends with exit 2
  and a sentence saying which.

- A device argument that is not an address is still a usage error (exit
  64), now told what is wrong: "no device given" (empty, or `tcp://` with
  nothing after it), "no path after host:port" (`a/b`, `tcp://h:1/x`),
  "no port after the host" (`tcp://h`), or "the port must be a number from
  0 to 65535" (`h:`, `h:port`, `h:65536`), each with the two forms. Only
  an argument with neither scheme, colon nor slash (what a device name
  looks like) is told that finding devices by name is not supported yet;
  before, every malformed argument was.

## Changes in 0.1.0-alpha.5

- The device argument may be `tcp://host:port` as well as `host:port`.
  `udp://`, `ws://`, any other scheme, and an argument with no scheme that
  does not end in `:<port>` (what a device name will look like) are usage
  errors, exit 64, before anything touches the network. An argument
  without a port used to reach the resolver and end with exit 2; it now
  ends with 64. Messages name the device as `host:port`, without the
  scheme.
- `oca` runs on `aes70-net` (`aes70_net::controller`); no other change to
  the commands.

## Changes in 0.1.0-alpha.4

- Built against the `0.1.0-alpha.4` crates, whose settings structs are
  `#[non_exhaustive]`. No change to the commands: `tree --no-labels`
  still reads no labels (`tree` walks the tree itself; it does not run the
  mirror).
- One rule for role paths, shared with `aes70-controller`'s mirror: each
  segment matched exactly, else in any case when only one member matches
  so. A path where any segment matches two or more objects now fails with
  exit 1, naming them, even when only one of them has the rest of the path
  (`"Twin/X"` with two `Twin` used to succeed).
- `watch` prints an object whose role path would not name it again as
  `#<number>`, and its JSON `path` is always a string (`"#4109"`; it was
  `null` for an object with no known role path).
- `tree` reads each object's label after the tree and prints it after
  its role, quoted and escaped, when not empty and not the role; its JSON
  has a new `label` key on every object (`null` when unknown). Labels are
  read only within the time left of `--timeout`: those not read are left
  out with a note on stderr, never an error. New `--no-labels` reads
  none. `info` reads no labels.
- `oca`: device strings in text and JSON output now also escape the
  zero-width space, the word joiner and the byte-order mark (U+200B,
  U+2060, U+FEFF, written `\u{200b}` and so on in text, `\u200b` in
  JSON), which could make two roles look alike. The zero-width joiners,
  which scripts and emoji need, are left as they are.
- `watch` exits 2 ("the mirror's task ended") if the controller's mirror
  task ends (only a panic does: it reconnects by itself) instead of
  waiting for good; labels arriving no longer make it rebuild its role
  path index (it rebuilds only when the mirror's tree generation moves).

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Done. |
| 1 | The device answered with an error, or no object matches the path. |
| 2 | Could not connect, lost the connection, or no outcome within `--timeout`; a device's name not found, or claimed by several hosts (the candidates listed); multicast DNS could not start. (A device argument with a malformed port, or with a scheme other than `tcp://` and `ws://`, is 64, not 2.) |
| 64 | Bad usage: a device argument that is not `host:port`, `tcp://host:port`, `ws://host[:port][/path]` or a name, a value that does not parse or fit its type, a name the class does not have, a property that cannot be read or set. Nothing was written or called. |

## Checked how

`scripts/controller-check.sh` runs every command against the virtual
amplifier and prints one `OK` or `FAIL` line each. With `--outside` it
also runs `info`, `tree`, `get /` and `watch`, read-only, against the
public AES70 test devices `eu.aes70x.net:65000` and
`usa.aes70x.net:65000`. Do not send `set` or `call` to devices that are
not yours.

`anyway-control browse` and names are tested against `anyway-control-discovery`'s simulated
engine (no sockets, `src/discover_tests.rs`), and on loopback only by
`tests/discovery_loopback.rs`: virtual amplifiers announced in the test's
process, `anyway-control browse` and `anyway-control` by name in another, every multicast DNS
driver on a group and port of the test's own (never 224.0.0.251 or
5353), multicast time to live 0. Built with feature `test-hooks` and run
with `AES70_MDNS_TESTS=1` (CI runs it on Linux and macOS):

    AES70_MDNS_TESTS=1 cargo test -p anyway-control-cli --features test-hooks --test discovery_loopback -- --ignored

Not tested: a real network, other responders (Bonjour, Avahi), several
interfaces, IPv6 (not supported).
