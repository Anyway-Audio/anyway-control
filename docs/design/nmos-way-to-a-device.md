<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->
<!-- Copyright (C) 2026 Chase Fiore -->

# The way to a device (2026-12-23)

What a controller's calls to a registry, a Node or a device rest on, when that
ends, and who may change it. A computer at a show often has two network cards
in subnets of the same numbers, the show's network and a hotel's Wi-Fi: then an
address alone says nothing about who answers there. The code is
`controller::ways` and `controller::browse` in `anyway-control-nmos-net`.

1. **An address and a place.** A registry or a Node is an address and the card
   it was heard on, or "by the routes" when a DNS server or a person named it.
   **The way travels with the call:** what a registry tells of is called the way
   the registry was found, and is never looked up by its address again. So no
   later word on that address changes where a call goes.
2. **An announcement speaks of its card's network only.** An address outside
   that card's subnet is dropped, unless the routes lead there by that very
   card.
3. **When a place ends.** What is heard counts when the links are looked at
   after it was heard and are the same as when the browse began. A place ends
   when that link or address is lost, the card is made anew, the route is
   another (a place by the routes), or the computer slept. Then it has to be
   heard again. A connection that is there ends with its place, and what it
   still seems to say is not believed.
4. **Two places at one address are two rows,** with their cards' names. Only one
   is ever called. When it is another than before, what was read from the first
   is not the other's, and a change that was held for one is shown again before
   it goes to the other.
5. **The one in use stays the one, also while it is away.** Another card's never
   steps in by itself, not even one of the same name: a cable that is out for a
   moment at a show does not hand the registry over to the hotel's, and the
   program cannot tell that from Wi-Fi into the same network. The person is
   asked at once, with one key. It is over when its card has another address, or
   the routes lead there otherwise: then what is on that card now is taken
   without a word, and what is on another one after a person chose it.
6. **None in use, and two there:** neither is called until a person chooses. One
   is always heard first, so where two cards' subnets hold the address the first
   waits 3 s for another. The choice lasts as in 5, and not over a restart. With
   one card, or one registry, nobody is asked anything. A program that nobody
   sits at has a setting that names the card; without it, and with two at one
   address, it registers with neither and says why.
7. **A person comes first, then DNS.** What a person named is called without a
   word. A DNS server's word goes before an announcement on the card that the
   routes lead out of; with one at that address on another card both are shown,
   for the DNS server may be the hotel's.
8. **A device that did not announce itself** goes the way of what told of it, the
   registry or the Node that is read, where two cards' subnets hold its address;
   otherwise by the routes. A registry in the hotel can so name a device of the
   show: who it is, is asked before a change (what this does not cover, below).
9. **No way known:** if two cards hold its address and nothing tells which, it is
   not called, and the program says so.
10. **When it is asked.** Right before the connection, and once more when that
    stands, before anything is sent: the way has to be the same, and by the same
    link. What is forgotten keeps its way until the list has been told.

**One registry on two cards.** A computer with a cable and Wi-Fi in one network
hears the same registry twice. With the same full name at the same address on
both, and none in use yet, it is one, and nobody is asked: it goes by the card
that the routes lead out of, not by the one it was heard on first, which is a
race that anybody can win. If the routes lead there by neither, a person
chooses. The program says it, once when it comes up and in the list: "heard under one name on eth0
and eth1, and taken for one; it is called through eth0". The price: where the
routes prefer the other network, somebody there who takes both the name and the
address is taken for it. Once it is in use 5 holds.

**What this does not cover.** A new call to a device after a move that nothing
showed (docs/nmos-controller.md lists what that is). And after a move with the
same card and the same address: once anything is heard on that card in the new
network, what the old network's registry told of is called there again, though
it is shown as not confirmed and nothing new is taken there. Before a change a device is
asked who it is, and nothing is sent to another one.
