# Help wanted

Things this project could not try, so nothing here is checked against them.
Each is a gate the 1.0 release needs, and each is open to anyone who has the
gear:

- **A hardware AES70 device.** Our controller has read the public AES70 test
  devices (`scripts/controller-check.sh --outside`, 2026-12-17) and our
  device has been driven by AES70py (`scripts/device-check.sh`), and that is
  all. No maker's device has been tried, either side. Send `anyway-control info` and
  `anyway-control tree` output, and what a set did.
- **The AES70 compliance tool.** Not owned, and its terms are not known to
  us. `virtual-amp` has not been run against it.
- **A second independent controller**, a maker's app. Only AES70py has
  driven our device.
- **Browsers and phones.** The control page was run in headless Firefox on
  loopback and in a stand-in DOM under Node. It has not been run in a
  desktop browser by a person, in Chrome, Safari, on an iPhone or on
  Android. Send the browser, its version, and which of the page's checks
  failed.
- **Windows.** CI runs the tests there; nothing has run on a Windows machine on
  a real network.
- **Discovery on more real networks.** On 2026-12-17 announcement and
  browsing ran once on a wired network on Linux beside Avahi: `avahi-browse`
  saw our announcement, ours saw Avahi's, a device was reached by name, and
  the system's own lookups kept working. That run was on a build from
  before the move to `anyway-dns`, and is to be repeated on the release
  candidate. Not yet run beside macOS's mDNSResponder (`dns-sd`), on
  Windows, or over Wi-Fi.
- **Recovery after a link goes down and up.** After the device's process is
  killed and started again, the page and the controller (`anyway-control`, over TCP and
  over WebSocket) say the connection is lost, come back with the new
  device's values and get later changes (`scripts/recovery-check.sh`, and
  the page's test in `scripts/web-node-test.sh`; loopback only). A controller
  machine's network link going down and up needs a real link and has not
  been tried; `scripts/link-recovery-check.sh` is written for it and has not
  been run yet.
- **The WebSocket listener across a real LAN.** Its hostile-input tests ran
  on loopback only. `scripts/lan-web-check.sh` is written for the LAN run
  (foreign `Origin` and `Host`, malformed frames, a peer from off the
  subnet) and has not been run yet.
- **The 8-hour endurance run** (`virtual-amp` with one controller over TCP
  and one over WebSocket, no subscription dropped, memory flat after the
  first hour). One run on loopback, on one machine, completed and passed on
  2026-12-17: the device and both controllers stayed up for the 8 hours,
  both controllers saw the same changes, and no process's memory grew after
  the first hour. That run was on a build from before the rename. A run on
  `0.1.0-beta.1` on 2026-12-19 does not count: its output files were
  replaced after 3 h 24 min, so nothing is known of the rest.
  `scripts/endurance.sh` runs it and now fails in the minute that happens.
  None has been made across a real LAN, and none has passed on a beta yet.
