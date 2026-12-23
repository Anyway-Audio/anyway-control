# The NMOS controller

What this repository does on the controller's side of AMWA NMOS: finding
registries (IS-04), keeping a list of other makers' senders and receivers,
and connecting them (IS-05). The rules are `anyway-control-nmos`'s module
`controller`, with no sockets and no clock; `anyway-control-nmos-net` runs
them over the network. `anyway-nmos-control` is a program for a terminal
made of both. The design is
[design/plans/nmos-phase-3.md](design/plans/nmos-phase-3.md).

    cargo run -p anyway-nmos-control -- list
    cargo run -p anyway-nmos-control -- connect "Amp 1/In 1" Mic

With no command it reads commands, one on each line.

| Flag | Meaning | Default |
|---|---|---|
| `--registry ADDR:PORT` | read this registry's Query API and no other (repeatable: a site with several names them all) | one is found, through the network's DNS server or by multicast DNS |
| `--dns-server ADDR[:PORT]`, `--dns-domain DOMAIN` | ask these for registries (repeatable) | the DNS servers and search domains this computer is set up with |
| `--no-dns` | ask no DNS server | off |
| `--interface ADDR` | look on the interface with this address only | all |
| `--allow PREFIX` | call devices on this prefix too (repeatable) | the local subnets |
| `--card CARD` | go by this network card alone: its name as the system shows it, or its own address | all |
| `--conformance SPEC` | `strict`: IS-04's rules to the letter, below | `anyway` |
| `--no-local-subnets` | call the `--allow` prefixes and `--registry` only: nothing in this computer's subnets, and no registry because a DNS server names it | off |
| `--this-machine` | call this computer too | off: a registry's link never leads to a program here |
| `--wait SECONDS` | how long a command waits for the list | 15 |
| `--undo-folder FOLDER` | where what an undo needs is kept | the user's state folder (Linux: `~/.local/state/anyway-nmos-control`) |
| `--no-undo-file` | keep it in this run only | off |

| Command | What it does |
|---|---|
| `list` | the registries, senders and receivers, and what each receiver plays by its registry's word |
| `watch [SECONDS]` | what changes |
| `connect RECEIVER SENDER`, `disconnect RECEIVER` | one, now |
| `hold RECEIVER SENDER`, `hold RECEIVER off` | keeps a change here; nothing is sent |
| `held`, `release RECEIVER`, `release all` | what is held; let go of it |
| `take now` | sends all that is held, each as soon as it can be |
| `take SECONDS` | the same, to switch together that long from now by the devices' own PTP clocks |
| `allow PREFIX` | calls devices in this prefix too, until the program ends |
| `use ADDR:PORT [CARD]` | the registry there is the one that was found before the link to it was lost |
| `undo` | puts back what the last take or connect did, or cancels it if its time has not come; not what somebody else has changed since. The take of another run of the program is named first, and it asks |
| `undo yes` | the same without asking, for a file of commands |

**Ctrl-C during a take** cancels what is not due yet on every device, and says
for each whether the cancel arrived. A second one ends the program at once,
and says what is still set to happen. So does a terminal that is closed, but
for the saying: what is set on the devices happens, and `undo` in a new run
cancels it or puts it back.

The program ends with 0 only when everything asked for is done.

## What it holds to

- **"Active" is the device's own word.** A change is done when the device's
  `/active`, read after the request, shows what was asked. A `200` to the
  request alone is not.
- **What is connected is what you saw.** A change carries the receiver and
  the sender as they were shown: label, device, node, address, and the
  sender's stream. If any of it is another when the change would go out,
  nothing is sent, and it says "Changed meanwhile: was ..., is now ...".
- **A device says who it is first.** Its Node API is asked for its ID before
  a change, and again about every second while changes are still to go out.
  Another device at that address gets nothing. A device with no Node API is
  taken by its Connection API's list, and the result says so.
- **An undo touches nothing that somebody else has set.** What it needs is in
  a file before the first change goes out, for its owner to read alone, so
  that a new run of the program can undo or cancel after this one was ended.
  The file proves nothing by itself: each device is asked what it shows and
  what waits there, and what is not this change any more is left alone. Where
  the file cannot be written, nothing is sent. Only the last take can be
  undone, **of all runs of the program by one account on one computer**: two
  people who share both give each run a folder of its own (`--undo-folder`).
- **Off is off.** Many devices go on showing the file and the group they had
  when they are taken off. An undo to "off" is done when the device shows it
  off, and says what stayed.
- **What a device answers counts more than what is announced.** An
  announcement may add a candidate, and never takes away what works.
- **Looking announces nothing**, and nothing is sent to a device before you
  ask for it.

## Which registry is read

1. Those you name, all of them, and nothing else. Two that say different
   things of one device are a conflict, and nothing is taken there until
   they agree or one is removed.
2. With none named, exactly one that was found, kept for as long as it
   answers. The list says which it is. When it has been out for 30 s the next
   is read. One that the network's DNS server names (DNS-SD over unicast DNS)
   comes before any that announce themselves by multicast; among each, the
   best priority, as IS-04 has it.
3. While no registry answers, the devices themselves, where they announce
   themselves.

**The DNS server first.** The DNS servers this computer is set up with are
asked for `_nmos-query._tcp` in its search domains. When they say that there
is none, or nothing within 2 s, registries are looked for by multicast.
While a registry that they name answers, no other is looked for. In two things
this departs from IS-04: when the one they name does not respond, multicast
is asked all the same, or a forgotten DNS record would leave a site without
its registry. And what the DNS server names comes before what announces
itself, whatever the priorities: anyone in the room can announce a registry
of priority 0, and nobody there may take the site's own away. With
`--conformance strict` both are as IS-04 has them; then a hotel's DNS server
that names an address of the show is believed, and you are not asked which is
meant ("Two cards", below). With no search domain nothing is asked.

**Where it may be.** A registry that the DNS server names is read at an
address of a private network in any subnet (10/8, 172.16/12, 192.168/16,
100.64/10, fc00::/7). At any other address it is shown and not used: name it
yourself. The devices that it lists in other subnets are shown and not called
until you allow their prefix; the list offers it, with how many devices are
there and who says so.

**In another network.** What was found in the studio is not called in the
hotel, where its address is somebody else's. A registry that was found,
through a DNS server or by multicast, is called while **the link that leads to
it** is the one it was found by: this computer's own address and card on the
way there. Once that link or its address was lost, or another one leads there,
or this computer slept, the registry stays in the list, with when it was last
confirmed, and is called when it is found again. Where it really is there that
takes a second or two: it announces itself again when it is asked, or the DNS
server names it again. Having the same address again is no proof: many laptops
have one fixed address for every show. If the DNS server is silent after a
cable was out, and you know that this is the place, say `use ADDR:PORT`; that
counts for this one address, until that link is lost again.

What happens to another card changes nothing: Wi-Fi beside a cable may come
and go, also when the DNS server that named the registry was behind it. A
connection that is there goes on when a VPN comes; it ends with the link it was
made from. **A registry that you named with `--registry` is contacted in every
network, and in whatever subnet it is.** With `--no-local-subnets` nothing else
is called but the `--allow` prefixes, whatever a DNS server says.

**Two cards.** A show's network and a hotel's Wi-Fi are both 192.168.1.x often
enough. What was heard by multicast on one network card is called through that
card, and so is what a registry on it tells of, whatever the system's routes
say. Two registries at one address, each on a card of its own, are two: none is
called before you choose, once, with `use ADDR:PORT CARD`. The one in use stays
the one: when its cable is out and another is there on Wi-Fi at the same address,
the program asks at once ("Use it? y"), and does not go on by itself. `--card
CARD` goes by one card alone; with `--registry` it says which way that one is.
With one card, or one registry, nothing of this is asked. The rule is
[design/nmos-way-to-a-device.md](design/nmos-way-to-a-device.md).

Where the system does not let a program choose the card (Linux before 5.7)
nothing is called, and the list says so. Where Linux drops what comes back by
another card than its routes prefer (`rp_filter` set to 1), such a call times
out: set it to 2.

What it cannot see: that the switch this computer is plugged into was itself
carried to another network, with nothing else changed; that another gateway
answers behind the same card, for a registry in another subnet; that a virtual
machine was stopped and started somewhere else; and on macOS and Windows a
cable that was out, or a Wi-Fi that was another, for less than a second. A
change of the DNS server alone is not taken for another network.

A registry that is found takes over from devices that answer only after it
has been live for 10 s without a break. What was there and is not in it stays
for a minute, "not confirmed", and it is said: "Now reading ... N devices
seen before are not in it".

A registry that is out keeps its devices in the list, "not confirmed", and
nothing new is taken there. **On a site with more than one registry, and
wherever strangers are on the network, name yours.** Anybody can announce a
registry: one that answers is read like any other, and somebody who
announces a new dead address with a better priority every few seconds keeps
the right one waiting for as long. With a named registry nothing that is
announced counts.

## Five held and taken, one refuses

As `scripts/nmos-control-check.sh` prints it, with made-up devices
(`examples/mock-node`), each in a network namespace of its own:

```text
held: In 1 on Amp 1: Mic from Stage (now Mic from Stage)
1 held, nothing sent
held: In 1 on Amp 2: Mic from Stage (now off)
2 held, nothing sent
held: In 1 on Amp 3: Mic from Stage (now off)
3 held, nothing sent
held: In 1 on Amp 4: Mic from Stage (now off)
4 held, nothing sent
held: In 1 on Amp 5: Mic from Stage (now off)
5 held, nothing sent
4 of 5 done, 1 not done
not done: In 1 on Amp 3: the device failed (500: locked by the front panel) (asked: Mic from Stage; it had: off) [receiver 66a9d13a-5cce-52ec-9a3f-8cb8fe51846a at 192.0.2.13:80]
In 1 on Amp 1: now Mic from Stage (was Mic from Stage) [receiver 0f3c9c8f-4d5a-5655-a1ed-38518c134102 at 192.0.2.11:80]
In 1 on Amp 2: now Mic from Stage (was off) [receiver 8e8aa2a0-6fdf-5335-9ad6-6d4d7c596e15 at 192.0.2.12:80]
In 1 on Amp 4: now Mic from Stage (was off) [receiver 0c6e5ad4-b09d-569b-99af-bcc5d6238517 at 192.0.2.14:80]
In 1 on Amp 5: now Mic from Stage (was off) [receiver 991ce622-9811-58af-86c4-27ff645379d6 at 192.0.2.15:80]
```

## Limits, and what it does not do

- **A change can overwrite another controller's.** IS-05 has no "only if it
  is still as I read it". What reaches a device between our last look at it
  (at most 1 s before the request; for a device that takes long to answer, as
  long as that) and our request is overwritten unnoticed.
- **`take SECONDS` has no default.** It must be longer than the slowest
  device needs, and nobody has measured that on real devices yet. What is not
  out by then is not sent. It relies on this computer's clock (moved to TAI
  by a fixed 37 s) and the devices' PTP agreeing.
- Two Nodes on one host cannot be told apart by who they are.
- No HTTPS and no sign-in (BCP-003-01, IS-10): such registries and devices
  are listed as not used.
- Whoever answers DNS can name a registry, and DNSSEC is not checked: what
  it names is tried like any other. Your DNS server, and whoever it asks,
  learn that somebody in your domain looks for NMOS. A private domain
  (`lan`, `home.arpa`, `fritz.box`, one without a dot) is not asked of a
  server on the internet.
- A link by a host name, `.local` too, is not followed yet.
- Multicast is browsed over IPv4; links, and what a DNS server names, may be
  IPv6.
- Whether a receiver can play a stream is judged by its transport only, not
  by its BCP-004 capabilities (the crate can; this program does not show
  it).
- No IS-08 (channels inside a device), no BCP-008 status.
- Bounds of one list: 65,536 resources and 48 MiB of them, 256 KiB each; at
  most 16 registries listed and 4 named ones read, 1,024 Nodes; 1,024
  devices in a take, 16 worked on at a time. What does not fit is left out
  and counted.

## Measured

On Linux, with devices played by a program and not by hardware (2026-12-23):

| What | Figure |
|---|---|
| A list of 1,024 devices with 34 resources each | 20.4 MiB held, 24.7 MiB at the peak |
| 300 devices, a month of 81,600 devices added and removed | 6.0 MiB held at the end of every week, 8.1 MiB at the peak |
| The most a hostile registry could make it take | 64.0 MiB (its bound: 69.4 MiB) |
| A take of 300 devices | 2.0 MB; 5.5 MB with answers as large as may be |
| 300 devices, 40 of them dead, a take 2 s ahead | 260 done in time, the 40 named |
| A good registry behind 16 dead ones with the same priority | read after 20 s; behind 40 after 4 min |

## Not tested

- Real devices of any maker: it was tried with our own engines and with made-up
  devices. Try it on yours before a show.
- A real site's network.
- macOS and Windows beyond one computer. On a Mac the program's own tests pass
  (2026-12-23: made-up devices on loopback, a take, an undo, Ctrl-C once and
  twice, a closed terminal). On Windows Ctrl-C during a take, and an undo in a
  new run, were tried by hand in the same way. Finding registries by multicast
  was tried on neither.
- The controller suites of the AMWA NMOS Testing Tool.
- The registry and the node of Sony's nmos-cpp.
- How long before its time a take must be sent.
