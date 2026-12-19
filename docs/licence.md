# Licence

The full licence statement. A short version is in the [README](../README.md); the text of the licence is [LICENSE](../LICENSE).

Copyright (C) 2026 Chase Fiore.

**From the next release on** (the first release after `0.1.0-alpha.6`, for
every crate of this repository), this project is licensed under the GNU
Affero General Public License, version 3, or (at your option) any later
version: AGPL-3.0-or-later. The text is in [LICENSE](../LICENSE).

**Releases already published keep the licence they were published under.**
Every version on crates.io up to and including `0.1.0-alpha.6` is under the
Mozilla Public License 2.0 (from `0.1.0-alpha.3`), and those up to
`0.1.0-alpha.2` under MIT or Apache-2.0. The source on the main branch before
this change (up to commit `afe1eb3`) is under MPL-2.0 too. This change does
not alter or withdraw those licences: anyone may keep using, changing and
shipping those versions under them.

In short, and not as a replacement for the licence (nor legal advice), what
AGPL-3.0-or-later asks of you:

- **Running it** for any purpose, commercial included, asks nothing of you;
  neither does changing it for your own private use.
- **If you ship it**, changed or not, on its own or inside a product (an
  application, a device's firmware), you pass on the same freedoms: the
  people you give it to get the licence text and the complete source code
  of the work based on this project, your changes included, under the same
  licence. A program built with these crates is usually such a work. On a
  device sold to consumers, that includes what they need to install a
  changed version.
- **If you change it and let people use it over a network** (a device's
  AES70 control or web page, a hosted service), you offer those people the
  source code of your changed version as well, even if you never ship a
  copy to them.

What the AGPL does **not** require: it does not make a product's AES70
control open (a licensee may restrict or remove it), and outside consumer
products it does not require that the owner can install a changed firmware.
That openness comes only from the conditions of a commercial licence
([COMMERCIAL.md](../COMMERCIAL.md)) and of the "compatible" label
([TRADEMARKS.md](../TRADEMARKS.md)).

Serving `anyway-control-web`'s WebAssembly module (or the `virtual-amp` control
page) to browsers ships it to them, so the source is owed even for an
unchanged module; the page links to it. Whether a separate JavaScript user
interface that uses the module only through its JSON facade is a work based
on it is a question for counsel; the project states no view on it yet.

If your product cannot meet these terms, a commercial licence may be
available, under conditions that keep the network open: see
[COMMERCIAL.md](../COMMERCIAL.md). The project's names are covered by
[TRADEMARKS.md](../TRADEMARKS.md).

Why this licence: the aim is control software for networked audio that any
manufacturer can build into a product and that stays open and independent of
any one company's platform. The AGPL keeps this library, and every
improvement made to it, open to everyone who receives it or uses it over a
network.

Contributions are accepted under the [Contributor Licence Agreement](../CLA.md)
and the Developer Certificate of Origin; see
[CONTRIBUTING.md](../CONTRIBUTING.md).
