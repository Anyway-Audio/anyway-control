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
- **Windows.** CI builds and tests on Linux and macOS only; nothing has run
  on Windows.
- **Discovery on a real network.** Announcement and browsing by DNS-SD ran
  on loopback and against a simulated engine only, never beside the system's
  own responders (`avahi-browse`, `dns-sd`), nor over Wi-Fi.
- **Recovery after a link goes down and up.** After the device's process is
  killed and started again, the page and the controller (`anyway-control`, over TCP and
  over WebSocket) say the connection is lost, come back with the new
  device's values and get later changes (`scripts/recovery-check.sh`, and
  the page's test in `scripts/web-node-test.sh`; loopback only). A controller
  machine's network link going down and up needs a real link and has not
  been tried.
- **The WebSocket listener across a real LAN.** Its hostile-input tests ran
  on loopback only.
- **The 8-hour endurance run** (`virtual-amp` with one controller over TCP
  and one over WebSocket, no subscription dropped, memory flat after the
  first hour). No completed run is recorded here; none has been made across
  a real LAN.
