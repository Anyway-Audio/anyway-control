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
2. **An announcement speaks of its card's network only.** An address outside
   that card's subnet is dropped, unless the routes lead there by that very
   card.
3. **When a place ends.** It begins when it is heard, after the links were
   looked at. It ends when that link or address is lost, the card is made anew,
   the route is another (a place by the routes), or the computer slept. Then it
   has to be found again.
4. **Two places at one address are two rows,** with their cards' names. Only one
   is ever called.
5. **The one in use stays the one, also while it is away.** Another card's never
   steps in by itself: a cable that is out for a moment at a show does not hand
   the registry over to the hotel's. It ends when its card comes back with
   another address, or a person chooses. While it is away and another is there,
   the list says both in one line, and how to use the other.
6. **None in use, and two there:** neither is called until a person chooses. The
   choice lasts as in 5, and not over a restart. Where only one is heard nobody
   is asked anything.
7. **DNS and a person come first.** Their word stands before any announcement at
   that address, and none changes it.
8. **A device that did not announce itself** goes the way of what told of it, the
   registry or the Node that is read, where two cards' subnets hold its address;
   otherwise by the routes. No announcement changes that.
9. **No way known:** if two cards hold its address and nothing that is read tells
   which, it is not called, and the program says so.
10. **When it is asked.** Right before the connection, and once more when that
    stands, before anything is sent. What is forgotten keeps its way until the
    list has been told.

**One registry on two cards.** A computer with a cable and Wi-Fi in one network
hears the same registry twice. With the same full name at the same address on
both it is one, and nobody is asked: it goes by the card it was heard on first,
and by the other when that link is lost. The price: somebody who takes both the
name and the address in the other network is taken for it when neither was in
use, or when its link is lost.

**What this does not cover.** A device whose cable is moved while a connection
to it waits: nothing says so of an address that two networks share. Before a
change a device is asked who it is, and nothing is sent to another one.
