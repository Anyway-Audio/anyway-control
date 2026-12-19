#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore

# NEEDS A BENCH: two machines on one wired LAN, and an operator at the
# controller machine who may take its link down (sudo). Not part of
# scripts/check.sh and not run by CI.
#
# Run it at the controller machine's own console, never over a session
# (ssh, remote desktop) that rides IFACE: taking IFACE down cuts that
# session. If the script stops while the link is down (Ctrl-C, TERM, a
# failure), it brings the link back up on its way out with
# --run-link-commands, and says so; without that flag it tells the operator
# to bring it up.
#
# Recovery after the controller machine's link goes down and up (gate
# M-B-19, the link half; the device-process half is scripts/recovery-check.sh,
# on loopback, in CI). Run it on the controller machine against a
# `virtual-amp` on ANOTHER machine, started there with:
#
#   cargo run -p anyway-control-net --features web --example virtual-amp -- \
#     --web 0.0.0.0:65080
#
# Usage: scripts/link-recovery-check.sh DEVICE_IP IFACE [--port N] [--web-port N]
#          [--downs "10 60"] [--run-link-commands] [--log-dir DIR]
#
#   DEVICE_IP            the device machine's address on the LAN
#   IFACE                this machine's interface that reaches it
#   --port N             the device's TCP port (default 65000)
#   --web-port N         its web listener's port (default 65080)
#   --downs "S ..."      how long the link stays down, in seconds, one round
#                        each (default "10 60")
#   --run-link-commands  take the link down and up itself with
#                        `sudo ip link set IFACE down|up` (Linux). Without it
#                        the script prints the commands and waits for the
#                        operator to press Enter after each one (use this
#                        for `nmcli device disconnect IFACE`, a cable pull,
#                        or macOS: `sudo ifconfig IFACE down|up`).
#   --log-dir DIR        where the dated log goes (default
#                        ~/.local/state/anyway-control/bench, outside the
#                        repository). It holds the addresses used: keep it
#                        private, never commit it.
#
# Two controllers, `anyway-control watch` over TCP and over WebSocket, watch
# "Ch 1/Gain". In each round the link goes down for S seconds. While it is
# down the operator changes the gain ON THE DEVICE MACHINE (the script prints
# the command), so that the value the controllers held is stale. After the
# link is back, each controller must:
#   - say the connection is lost, at the latest after the link is back
#     (whether loss is seen while the link is down, by keep-alive lapse with
#     no TCP reset, is recorded, not required: it is what this run finds out);
#   - say it reconnected, and show the device's new value, the stale one
#     never shown after "# reconnected";
#   - get a change made afterwards (the subscription was made again).
# A controller that never said the connection was lost and still shows the
# new value is reported as "kept the connection" (TCP survived the outage)
# and passes only if it got the changes.
#
# The control page's half is not driven here: open the device's page
# (scripts/web-page.sh, then virtual-amp --page DIR) in a browser on this
# machine during the run and note whether it says the connection is lost
# and comes back with the new value.
#
# Exit status: 0 every check OK, 1 a check failed, 2 a usage error or a
# program that did not build.

set -uo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

usage() { sed -n '/^# Usage:/,/^#   --log-dir/p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2; }

device="" iface="" port=65000 web_port=65080 downs="10 60" run_link=0
log_dir="${HOME}/.local/state/anyway-control/bench"
while [ $# -gt 0 ]; do
  case $1 in
    --port) port=${2:-}; shift 2 || usage ;;
    --web-port) web_port=${2:-}; shift 2 || usage ;;
    --downs) downs=${2:-}; shift 2 || usage ;;
    --run-link-commands) run_link=1; shift ;;
    --log-dir) log_dir=${2:-}; shift 2 || usage ;;
    -h|--help) usage ;;
    -*) echo "link-recovery-check: unknown option $1" >&2; usage ;;
    *) if [ -z "$device" ]; then device=$1; elif [ -z "$iface" ]; then iface=$1; else usage; fi; shift ;;
  esac
done
{ [ -n "$device" ] && [ -n "$iface" ]; } || usage
case $device in 127.*|localhost) echo "link-recovery-check: give the device's LAN address (loopback recovery is scripts/recovery-check.sh)" >&2; exit 2 ;; esac
if [ "$run_link" = 1 ] && ! command -v ip >/dev/null 2>&1; then
  echo "link-recovery-check: --run-link-commands needs ip(8) (Linux); without it the commands are printed" >&2
  exit 2
fi

if ! command -v cargo >/dev/null 2>&1 && [ -f "$HOME/.cargo/env" ]; then
  . "$HOME/.cargo/env"
fi
cli=$(cargo build -q -p anyway-control-cli --bin anyway-control --message-format=json-render-diagnostics |
  sed -n 's/.*"executable":"\([^"]*\/anyway-control\)".*/\1/p' | tail -n 1)
[ -n "$cli" ] || { echo "link-recovery-check: anyway-control did not build" >&2; exit 2; }

mkdir -p "$log_dir" || exit 2
log="$log_dir/link-recovery-check-$(date -u +%Y%m%dT%H%M%SZ).log"
exec > >(tee "$log") 2>&1
echo "link-recovery-check: $(date -u +%Y-%m-%dT%H:%M:%SZ), commit $(git rev-parse --short HEAD 2>/dev/null || echo unknown)"
echo "link-recovery-check: device tcp $device:$port, web $device:$web_port; link $iface; rounds: $downs s; log $log"

work=$(mktemp -d "${TMPDIR:-/tmp}/link-recovery-check.XXXXXX")
tcp_pid="" ws_pid=""
# 1 from the moment the link is taken down until it is known to be up again.
link_is_down=0
restore_link() {
  [ "$link_is_down" = 1 ] || return 0
  if [ "$run_link" = 1 ]; then
    echo "link-recovery-check: RESTORING THE LINK: the script stopped with $iface down; running: sudo ip link set $iface up"
    local try
    for try in 1 2 3; do
      if sudo ip link set "$iface" up; then
        link_is_down=0
        echo "link-recovery-check: LINK RESTORED: $iface is set up again"
        return 0
      fi
      sleep 2
    done
    echo "link-recovery-check: COULD NOT RESTORE THE LINK: run 'sudo ip link set $iface up' by hand NOW"
  else
    echo "link-recovery-check: THE LINK MAY STILL BE DOWN: the script stopped after asking for $iface to be taken down; bring it up by hand NOW"
  fi
}
cleanup() {
  restore_link
  for p in "$tcp_pid" "$ws_pid"; do [ -n "$p" ] && kill "$p" 2>/dev/null; done
  wait "$tcp_pid" "$ws_pid" 2>/dev/null
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

failed=0
ok() { echo "OK   $1"; }
bad() { echo "FAIL $1"; failed=1; }
note() { echo "NOTE $1"; }
stamp() { date -u +%H:%M:%S; }

# has_after FILE SKIP PATTERN: a line matching the extended expression
# PATTERN after the first SKIP lines of FILE. One awk reading the file
# itself, so no pipe can end in SIGPIPE under pipefail; the pattern goes
# through the environment, which awk takes without escape processing.
has_after() {
  [ -f "$1" ] || return 1
  PATTERN=$3 awk -v skip="$2" 'NR > skip && $0 ~ ENVIRON["PATTERN"] { found = 1; exit } END { exit !found }' "$1"
}
# wait_after FILE SKIP PATTERN SECONDS: has_after within SECONDS.
wait_after() {
  local i
  for i in $(seq 1 $(($4 * 10))); do
    has_after "$1" "$2" "$3" && return 0
    sleep 0.1
  done
  return 1
}
gain_line() { printf '^Ch 1/Gain\\.Gain = %s$' "$1"; }

"$cli" watch "$device:$port" "Ch 1/Gain" >"$work/tcp" 2>"$work/tcp.err" &
tcp_pid=$!
"$cli" watch "ws://$device:$web_port/" "Ch 1/Gain" >"$work/ws" 2>"$work/ws.err" &
ws_pid=$!

value=0
"$cli" set "$device:$port" "Ch 1/Gain" Gain "$value" >/dev/null || { bad "cannot set the gain on the device"; exit 1; }
for f in tcp ws; do
  wait_after "$work/$f" 0 "$(gain_line "$value")" 20 && ok "$f controller live, gain $value dB" || bad "$f controller not live"
done
[ "$failed" = 0 ] || exit 1

link() { # $1 = down or up
  if [ "$run_link" = 1 ]; then
    echo "$(stamp) sudo ip link set $iface $1"
    # Down: counted as down from before the command, since it may act and
    # still fail. Up: down until the command succeeds.
    [ "$1" = down ] && link_is_down=1
    sudo ip link set "$iface" "$1" || { bad "ip link set $iface $1 failed"; return 1; }
  else
    [ "$1" = down ] && link_is_down=1
    echo "$(stamp) OPERATOR: take the link $1 now (for example: sudo ip link set $iface $1), then press Enter"
    read -r _ </dev/tty || { bad "no answer from the operator"; return 1; }
  fi
  [ "$1" = up ] && link_is_down=0
  return 0
}

round=0
for secs in $downs; do
  round=$((round + 1))
  stale=$((-3 * round))
  fresh=$((-3 * round - 20))
  echo "--- round $round: link down for $secs s"
  "$cli" set "$device:$port" "Ch 1/Gain" Gain "$stale" >/dev/null
  for f in tcp ws; do
    wait_after "$work/$f" 0 "$(gain_line "$stale")" 10 || bad "$f controller did not see $stale dB before the outage"
  done
  tcp_before=$(wc -l <"$work/tcp") ws_before=$(wc -l <"$work/ws")
  link down || break
  down_at=$(date +%s)
  echo "$(stamp) OPERATOR, ON THE DEVICE MACHINE, within $secs s:"
  echo "         anyway-control set 127.0.0.1:$port \"Ch 1/Gain\" Gain $fresh"
  if [ "$run_link" = 1 ]; then
    sleep "$secs"
  else
    echo "         then wait until $secs s have passed since the link went down"
  fi
  for f in tcp ws; do
    before=$tcp_before; [ "$f" = ws ] && before=$ws_before
    if has_after "$work/$f" "$before" '^# lost connection$'; then
      note "$f controller said the connection was lost while the link was down"
    else
      note "$f controller did not say the connection was lost while the link was down"
    fi
  done
  link up || break
  echo "$(stamp) link up after $(( $(date +%s) - down_at )) s"
  for f in tcp ws; do
    before=$tcp_before; [ "$f" = ws ] && before=$ws_before
    if wait_after "$work/$f" "$before" '^# lost connection$' 90; then
      ok "$f controller said the connection was lost"
      if wait_after "$work/$f" "$before" '^# reconnected$' 90; then
        ok "$f controller reconnected"
      else
        bad "$f controller did not reconnect within 90 s of the link coming back"
        continue
      fi
      after=$(awk '/^# reconnected$/ {n = NR} END {print n + 0}' "$work/$f")
      if has_after "$work/$f" "$after" "$(gain_line "$stale")"; then
        bad "$f controller showed the stale $stale dB after reconnecting"
      fi
      wait_after "$work/$f" "$after" "$(gain_line "$fresh")" 20 \
        && ok "$f controller shows the device's new $fresh dB after reconnecting" \
        || bad "$f controller did not show the new $fresh dB after reconnecting"
    else
      note "$f controller kept its connection through the outage (never said lost)"
      wait_after "$work/$f" "$before" "$(gain_line "$fresh")" 30 \
        && ok "$f controller got the change made during the outage" \
        || bad "$f controller kept the connection but never showed $fresh dB: a stale value shown as live"
    fi
  done
  # The subscription works again: a change made now arrives.
  later=$((fresh - 1))
  "$cli" set "$device:$port" "Ch 1/Gain" Gain "$later" >/dev/null
  for f in tcp ws; do
    wait_after "$work/$f" 0 "$(gain_line "$later")" 20 \
      && ok "$f controller gets a change after the outage ($later dB)" \
      || bad "$f controller did not get a change after the outage"
  done
done

echo "--- the controllers' output"
for f in tcp ws; do echo "  $f:"; sed 's/^/    /' "$work/$f"; done
if [ "$failed" = 0 ]; then echo "link-recovery-check: all OK"; else echo "link-recovery-check: FAILED"; fi
exit "$failed"
