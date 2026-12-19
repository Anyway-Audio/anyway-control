#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore

# NEEDS A BENCH: two machines on one wired LAN. Not part of scripts/check.sh,
# not run by CI, and never run against a device on a network you do not own.
#
# The WebSocket listener across a real LAN (gate M-B-08). Run it on a
# controller machine against a `virtual-amp` on ANOTHER machine of the same
# subnet, started there with its web listener on its LAN address:
#
#   cargo run -p anyway-control-net --features web --example virtual-amp -- \
#     --web 0.0.0.0:65080 --page DIR        # DIR built by scripts/web-page.sh
#
# Usage: scripts/lan-web-check.sh DEVICE_IP [--web-port N] [--off-subnet ADDR:PORT] [--log-dir DIR]
#
#   DEVICE_IP              the device machine's IPv4 address on the LAN
#   --web-port N           its web listener's port (default 65080)
#   --off-subnet ADDR:PORT the same listener reached at an address of the
#                          device that this machine reaches from OUTSIDE the
#                          device's subnet (an overlay network's address, for
#                          one): the peer filter (PeerFilter::LocalSubnets,
#                          the default) must refuse it. Left out: that check
#                          is reported as NOT RUN.
#   --log-dir DIR          where the dated log goes (default
#                          ~/.local/state/anyway-control/bench, outside the
#                          repository). The log holds the addresses used:
#                          keep it private, never commit it.
#
# What it checks, from this machine:
#   1. the device's own page loads (GET /, 200) and a WebSocket upgrade whose
#      Origin is that page's (policy SameHost) is accepted (101);
#   2. an upgrade with a foreign Origin is refused with 403, before any 101;
#   3. a request with a foreign Host is refused with 403;
#   4. an upgraded session that sends bytes that are not OCP.1 is closed with
#      1007, and one that sends a text message with 1011 (AES70-3-2024
#      8.4.3.4.4);
#   5. with --off-subnet, a connection from off the subnet gets no HTTP
#      answer at all (closed by the peer filter before any request is read).
#      The device's count of refused peers is not printed by `virtual-amp`
#      (it sets no ServerBuilder::on_refused), so that count is not checked
#      here: read it on the device by other means, or record it as not read.
#
# Needs: bash, curl, python3 (3.8 or later, standard library only). Nothing
# runs as root. Exit status: 0 every check run passed, 1 a check failed,
# 2 a usage error or a tool missing.

set -uo pipefail

usage() { sed -n '/^# Usage:/,/^#   --log-dir/p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2; }

device="" port=65080 off="" log_dir="${HOME}/.local/state/anyway-control/bench"
while [ $# -gt 0 ]; do
  case $1 in
    --web-port) port=${2:-}; shift 2 || usage ;;
    --off-subnet) off=${2:-}; shift 2 || usage ;;
    --log-dir) log_dir=${2:-}; shift 2 || usage ;;
    -h|--help) usage ;;
    -*) echo "lan-web-check: unknown option $1" >&2; usage ;;
    *) [ -z "$device" ] || usage; device=$1; shift ;;
  esac
done
[ -n "$device" ] || usage
for tool in curl python3; do
  command -v "$tool" >/dev/null 2>&1 || { echo "lan-web-check: needs $tool" >&2; exit 2; }
done
case $device in 127.*|localhost) echo "lan-web-check: give the device's LAN address, not loopback (the loopback runs are CI's)" >&2; exit 2 ;; esac

mkdir -p "$log_dir" || exit 2
log="$log_dir/lan-web-check-$(date -u +%Y%m%dT%H%M%SZ).log"
exec > >(tee "$log") 2>&1
echo "lan-web-check: $(date -u +%Y-%m-%dT%H:%M:%SZ), commit $(git -C "$(dirname "$0")" rev-parse --short HEAD 2>/dev/null || echo unknown)"
echo "lan-web-check: device web listener $device:$port; log $log"

failed=0
ok() { echo "OK      $1"; }
bad() { echo "FAIL    $1"; failed=1; }
notrun() { echo "NOT RUN $1"; }

base="http://$device:$port"
key="dGhlIHNhbXBsZSBub25jZQ=="

# Status code of one request; extra curl arguments follow the URL.
status_of() {
  curl -s -o /dev/null -w '%{http_code}' --max-time 10 "$@"
}

# 1. The page, and a same-host upgrade.
code=$(status_of "$base/")
[ "$code" = 200 ] && ok "the device's page loads (GET /: 200)" || bad "GET / answered $code, wanted 200"

upgrade() { # $1 = Origin (empty: none), $2 = Host
  local args=(-H "Connection: Upgrade" -H "Upgrade: websocket" -H "Sec-WebSocket-Version: 13"
    -H "Sec-WebSocket-Key: $key" -H "Sec-WebSocket-Protocol: AES70-OCP.1" -H "Host: $2")
  [ -n "$1" ] && args+=(-H "Origin: $1")
  # A 101 keeps the connection open: --max-time ends it (curl exit 28) and
  # -w still prints the 101 received. Checked with curl 8.21 against a
  # stand-in server that answers 101 and holds the connection; an older curl
  # that prints 000 here would fail check 1 wrongly. Check 4 below makes its
  # own upgrade in Python and reads the 101 itself, so a real 101 is also
  # confirmed without curl.
  curl -s -o /dev/null -w '%{http_code}' --max-time 3 "${args[@]}" "$base/"
}
code=$(upgrade "$base" "$device:$port")
[ "$code" = 101 ] && ok "an upgrade from the device's own page (Origin $base) is accepted (101)" \
  || bad "a same-host upgrade answered $code, wanted 101"

# 2. A foreign Origin. 192.0.2.0/24 is a documentation range (RFC 5737).
code=$(upgrade "http://192.0.2.10:8080" "$device:$port")
[ "$code" = 403 ] && ok "an upgrade with a foreign Origin is refused (403)" \
  || bad "an upgrade with a foreign Origin answered $code, wanted 403"

# 3. A foreign Host.
code=$(status_of -H "Host: example.com" "$base/")
[ "$code" = 403 ] && ok "a request with a foreign Host is refused (403)" \
  || bad "a request with Host example.com answered $code, wanted 403"

# 4. Malformed frames, over a real upgraded session.
python3 -I - "$device" "$port" <<'PY' || failed=1
import base64, os, socket, struct, sys

host, port = sys.argv[1], int(sys.argv[2])

def session():
    s = socket.create_connection((host, port), timeout=10)
    key = base64.b64encode(os.urandom(16)).decode()
    s.sendall((f"GET / HTTP/1.1\r\nHost: {host}:{port}\r\nOrigin: http://{host}:{port}\r\n"
               f"Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n"
               f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Protocol: AES70-OCP.1\r\n\r\n").encode())
    head = b""
    while b"\r\n\r\n" not in head:
        chunk = s.recv(4096)
        if not chunk:
            raise RuntimeError("closed during the handshake")
        head += chunk
    status = head.split(b"\r\n", 1)[0]
    if b" 101 " not in status + b" ":
        raise RuntimeError("handshake answered " + status.decode(errors="replace"))
    return s, head.split(b"\r\n\r\n", 1)[1]

def send(s, opcode, payload):
    mask = os.urandom(4)
    n = len(payload)
    head = bytes([0x80 | opcode])
    head += bytes([0x80 | n]) if n < 126 else bytes([0x80 | 126]) + struct.pack("!H", n)
    s.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))

def close_code(s, buf):
    """The code of the first close frame from the device, skipping other frames."""
    while True:
        while len(buf) < 2:
            chunk = s.recv(4096)
            if not chunk:
                return None
            buf += chunk
        op, n = buf[0] & 0x0F, buf[1] & 0x7F
        at = 2
        if n == 126:
            while len(buf) < 4: buf += s.recv(4096)
            n, at = struct.unpack("!H", buf[2:4])[0], 4
        elif n == 127:
            while len(buf) < 10: buf += s.recv(4096)
            n, at = struct.unpack("!Q", buf[2:10])[0], 10
        while len(buf) < at + n:
            chunk = s.recv(4096)
            if not chunk:
                return None
            buf += chunk
        body, buf = buf[at:at + n], buf[at + n:]
        if op == 0x8:
            return struct.unpack("!H", body[:2])[0] if len(body) >= 2 else 1005

failed = False
for label, opcode, payload, want in [
    ("bytes that are not OCP.1 (no sync byte)", 0x2, b"\x00" * 16, 1007),
    ("a text message", 0x1, b"hello", 1011),
]:
    try:
        s, rest = session()
        send(s, opcode, payload)
        got = close_code(s, rest)
        s.close()
    except (OSError, RuntimeError) as e:
        print(f"FAIL    {label}: {e}")
        failed = True
        continue
    if got == want:
        print(f"OK      {label}: closed with {want}")
    else:
        print(f"FAIL    {label}: closed with {got}, wanted {want}")
        failed = True
sys.exit(1 if failed else 0)
PY

# 5. Off the subnet.
if [ -n "$off" ]; then
  code=$(curl -s -o /dev/null -w '%{http_code}' --max-time 10 "http://$off/")
  rc=$?
  if [ "$code" = 000 ] && [ "$rc" != 28 ] && [ "$rc" != 7 ]; then
    ok "a connection from off the subnet ($off) got no HTTP answer (curl exit $rc: closed by the peer filter)"
  elif [ "$rc" = 7 ] || [ "$rc" = 28 ]; then
    bad "off the subnet ($off): could not connect at all (curl exit $rc), so the peer filter was not reached: check the address"
  else
    bad "a connection from off the subnet ($off) was answered $code, wanted no answer"
  fi
else
  notrun "off-subnet refusal (no --off-subnet given)"
fi
notrun "the device's count of refused peers (virtual-amp does not print it)"

if [ "$failed" = 0 ]; then echo "lan-web-check: all run checks OK"; else echo "lan-web-check: FAILED"; fi
exit "$failed"
