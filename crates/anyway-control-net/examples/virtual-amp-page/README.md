# The virtual amplifier's control page

A small control page that `anyway-control-net`'s `virtual-amp` example serves from
its own web listener: the device's identity, one strip per channel with a
level meter, a gain and a mute, and the connection's state. Plain HTML, CSS
and one JavaScript module; no framework, no bundler, no npm package, no
web font, nothing loaded from anywhere but the listener. The AES70 work
(the connection, the live mirror of the device, reconnecting) is
`anyway-control-web`'s WebAssembly engine; the module opens its WebSocket, moves the
bytes, keeps its timer and draws.

**Seen in headless Firefox on loopback at 1200 and 320 px, no
interaction; not in Chrome or Safari, not on a phone.** (The reviewer's
run: the page connected, showed the identity and two strips with moving
meters, logged no console or Content-Security-Policy entry, and did not
scroll sideways at 320 px.) Everything else is tested without a browser:
the listener serving the files (a Rust test in `virtual-amp.rs`), the
page's pure logic under Node (`scripts/web-page-test.sh`), a static check
of its files (`scripts/web-page-check.sh`), and its script run under Node
against a real device in a stand-in DOM (`scripts/web-page-dom-test.cjs`:
no layout, no CSS, no Content-Security-Policy, no rendering). Controlling
it in a browser, and how it behaves on a phone, are for the check below.

## Files

| File | What |
|---|---|
| `index.html` | The page: the head (identity, link state), the view-only line, the strips' list, the strip's `<template>` |
| `page.css` | The one stylesheet: light and dark (`prefers-color-scheme`), `prefers-reduced-motion`, 320 px wide and up |
| `page.mjs` | The one module: its exports are the pure logic (no DOM); its browser part runs only where there is a `document` |
| `help.html` | Served at `/` when the example has no `--page`: says how to build the page |

`anyway_control_web.js` (the wasm-bindgen glue, `--target web`) and
`anyway_control_web_bg.wasm` (the module) are generated: `scripts/web-page.sh`
builds them, with copies of the three page files and gzipped forms of all
five, into one git-ignored directory (`target/anyway-control-web-page` by default,
under `CARGO_TARGET_DIR` when set). The script writes only those ten
names and never removes a directory: it creates `DIR` when absent, and
refuses, changing nothing, a `DIR` that holds anything else (choose an
empty or previously built directory), a `DIR` that is a symbolic link, and
a `DIR` inside the repository that git does not ignore (so the page's
sources here are refused). `virtual-amp --web ADDR --page DIR` reads those
five names from `DIR` at start, and `name.gz` beside each when present,
and serves only them; the table is fixed, so no request reaches any other
file. `DIR` is trusted as the operator's own: its files are served as
they are, and symbolic links in it are followed. A `name.gz` is served
only when it is not older than `name` and its gzip trailer records
`name`'s length (ISIZE, the last four bytes); otherwise `name` alone is
served and the example prints one warning line at start. Why not embedded in the example: an ordinary `cargo build`
or `cargo test` would then need the wasm target and the wasm-bindgen tool,
or a build script running them; this way neither needs anything beyond
Rust, and nothing generated is committed. Without `--page` the example
serves `help.html` and `page.css`, which are embedded.

Sizes (wasm-bindgen 0.2.130, rustc 1.100.1, `gzip -9 -n`), as
`scripts/web-page.sh` prints them:

| File | Raw | gzip |
|---|---|---|
| `index.html` | 2,764 | 1,135 |
| `page.css` | 8,519 | 2,819 |
| `page.mjs` | 26,865 | 8,925 |
| the page's own three | 38,148 | 12,879 |
| `anyway_control_web.js` | 21,266 | 4,299 |
| `anyway_control_web_bg.wasm` | 564,209 | 186,117 |
| all five | 623,623 | 203,295 |

## What the page does

- Connects to `ws://` + `location.host` + `/` (the listener's upgrade
  path), so the `Origin` the browser sends matches the `Host`: the
  listener's default rule (`OriginPolicy::SameHost`) accepts the page only
  when it was loaded from the same listener.
- Shows the device's name, manufacturer and model, and version.
- One strip per block holding a gain (`OcaGain`), a mute (`OcaMute`) or a
  level sensor (`OcaLevelSensor`, `OcaAudioLevelSensor`), named by the
  block's role path (`virtual-amp`: "Ch 1" and "Ch 2"); at most 32.
- The meter: the sensor's `Reading` (the device notifies it ten times a
  second), drawn at most 30 times a second with a CSS transform, on a fixed
  scale of -60 to +20 dB (green to -18, amber to 0, red above), a peak line
  held 1.5 s, and the reading as text. Drawing stops while the tab is
  hidden (`requestAnimationFrame` does not run then).
- The gain: a slider over the device's range (its `Gain` minimum and
  maximum), its value as text, and -1 dB / +1 dB buttons. The buttons send
  what they are asked for, past the ends too: the device decides, so at
  +12 dB the + button shows the device's refusal.
- The mute: a toggle button (`aria-pressed`), lit when muted.
- Each write is numbered per control, and each answer is tied to the
  write it answers (the engine keeps at most one write in flight and one
  waiting per property). A refusal of an older write while a newer one is
  pending, or while the slider is still held, is dropped. The latest write
  refused: the strip says why ("Not set: outside the device's range."),
  and the control returns to the device's value; the next write clears it.
- A pending write wins: a value read or notified meanwhile that is not
  the one written (a re-read after the tab was hidden, another
  controller's) does not end it; it ends on its own value, its refusal, or
  after 3 s (a device that clamps).
- Values changed by another controller (another page, `anyway-control`) follow live:
  the page watches every object it shows.
- The link state, always shown: "Connecting", "Connected, reading the
  device", "Connected", "Connection lost" with "retrying in N s" and a
  "Retry now" button. The waits are the engine's own (1 s doubling to
  30 s). While not connected, the controls are off and the values grey.
- When the tab is shown again after being hidden (browsers hold timers
  back in hidden tabs), the page runs what is due at once, retries at once
  when waiting, and reads every value again.
- Device strings (names, roles, error texts) go into the page as text
  only, never as markup. A name longer than 120 characters is cut with an
  ellipsis, the whole of it in the element's `title`.
- Every control's accessible name carries its channel ("Ch 1 gain",
  "Mute Ch 1", "Ch 1 gain up 1 dB", "Ch 1 level").

### View-only on phones

The owner's rule: phones view, they do not control. The page decides it
by one pure function, `isViewOnly` in `page.mjs` (tested under Node):

    view-only = matchMedia("(pointer: coarse)").matches
                && Math.min(screen.width, screen.height) < 600

The primary pointer is a finger, and the screen's short side is under 600
CSS pixels: phones (short sides of about 320 to 440) are view-only;
tablets (744 and up), laptops with a touch screen (their primary pointer
is the touchpad or mouse) and narrow desktop windows (the screen is
measured, not the window) keep their controls. On a view-only device
every control is disabled and one line says why; and every handler
checks the same gate (one function, `canWrite`) before writing, so no
event writes while view-only even at a control left enabled by mistake. There is no switch to
allow control on a phone in this version.

This is a rule of the page's interface, from screen and input heuristics,
**not security**: anyone on the network can control the device with any
client (another browser, `anyway-control`, any AES70 controller), and a phone can
too, with another program.

## The owner's check (a phone and a laptop)

On the machine that runs the example, from the repository, with the wasm
target and the wasm-bindgen tool installed (`rustup target add
wasm32-unknown-unknown`, `scripts/web-tools.sh`). Choose the machine's
own LAN address for `IP` (here 192.0.2.10; the example listens there
only, for both its TCP and its web port):

    scripts/web-page.sh
    cargo run -p anyway-control-net --features web --example virtual-amp -- --bind 192.0.2.10 --announce --web 192.0.2.10:65080 --page target/anyway-control-web-page

The address must be one the listener accepts as `Host` (its rule, in
`anyway_control_net::web`): a private one (10/8, 172.16/12, 192.168/16), link-local
or loopback; 192.0.2.10 above is a placeholder and would itself be refused.
Open the page by that address. To find it from another machine on the
network, the example announces itself by DNS-SD with `--announce` (its TCP listener,
`_oca._tcp`, under "Virtual Amp"): `cargo run -p anyway-control-cli -- browse` there
lists it, with the address and the host name its announcement claims
(`<machine>-mdns.local`; its own responder answers for it), and the page
is on the same address at the web port. A `.local` name works as `Host`
too, the machine's own (when its system responder publishes it) or that
one, but then open the page by that name throughout; whether a given
browser resolves `.local` names is not checked here. (With `CARGO_TARGET_DIR` set, the page is in `$CARGO_TARGET_DIR/anyway-control-web-page`:
the script prints the directory.) Then open `http://192.0.2.10:65080/` on
the laptop and on the phone, both on the same network. Ctrl-C stops the
example.

What to look at:

1. The page loads with no error in the browser's console (on a laptop:
   the developer tools; an error naming the Content-Security-Policy is the
   one to report), and the head shows "Virtual Amp", "Anyway Audio Virtual
   Amp", the version, and a green lamp with "Connected".
2. Two strips, "Ch 1" and "Ch 2", whose meters move smoothly (a slow
   swing over 4 s, the two channels a quarter of it apart), with the level as text; the
   peak line holds, then falls.
3. On the laptop: drag Ch 1's gain; the value follows, and the meter moves
   with the gain. Use the keyboard: Tab to the slider, arrow keys; the
   focus ring is visible on every control. Mute Ch 2: the button lights
   and its meter drops to the floor.
4. A refusal: on the laptop, take Ch 1's gain to +12 dB and press +: the
   strip says "Not set: outside the device's range." and the slider stays
   at +12 dB.
5. Live updates: with the page open on the laptop and the phone, change a
   gain on the laptop; the phone follows. Or from a terminal, with
   another controller: `cargo run -p anyway-control-cli -- set 192.0.2.10:65000 "Ch 2/Mute" State Muted`
   (then `Unmuted`); both pages follow.
6. On the phone: the line "View only: this looks like a phone, ..." is
   shown, every control is greyed and does not respond, and the meters and
   values still move.
7. Connection: stop the example (Ctrl-C): "Connection lost, retrying in
   N s", values grey. Start it again: "Connected" by itself within 30 s,
   or at once with "Retry now".
8. A hidden tab: switch to another tab (or lock the phone) for a minute,
   come back: within a few seconds the page is "Connected" and the meters
   move again.
9. Layout: narrow the laptop's window to its smallest and turn the phone
   both ways: no sideways scrolling, nothing overlaps, nothing jumps when
   the numbers change. Light and dark (the system setting) both read well;
   with "reduce motion" set, the lamp does not pulse.

What is not checked here at all: screen readers (the page has labels,
`aria-live` for the link state and the strips' errors, `role="meter"`),
browsers other than the two used, and a page served by name (`.local`)
rather than by address.
