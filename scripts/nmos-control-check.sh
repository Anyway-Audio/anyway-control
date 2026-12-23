#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore

# anyway-nmos-control as a person uses it, with real multicast DNS and real
# TCP, in network namespaces: the person's computer, a registry and six
# made-up devices, and one that never registers, each with an address of
# its own on one virtual switch.
# Nothing reaches this machine's own network, and no root is needed
# (Linux with unprivileged user namespaces, ip, nsenter, python3).
#
#   scripts/nmos-control-check.sh [DIRECTORY]   (default target/debug)
#
# It needs anyway-nmos-control, anyway-nmos-registry and examples/mock-node
# built there. Documentation addresses only (192.0.2.0/24).

set -u
if [ "${1-}" != --inside ]; then
    bin=$(realpath "${1:-$(dirname "$0")/../target/debug}")
    for f in anyway-nmos-control anyway-nmos-registry examples/mock-node; do
        [ -x "$bin/$f" ] || { echo "nmos-control-check: no $bin/$f: build it first" >&2; exit 2; }
    done
    exec unshare --user --map-root-user --net --mount-proc --pid --fork --kill-child \
        "$BASH" "$(realpath "$0")" --inside "$bin"
fi

bin=$2
work=$(mktemp -d)
fail=0
ok() { echo "ok: $*"; }
bad() { echo "FAILED: $*"; fail=1; }
# What a file must hold, and must not.
has() { grep -qF -- "$2" "$1" && ok "$3" || { bad "$3 (no \"$2\")"; sed 's/^/    /' "$1"; }; }
lacks() { grep -qF -- "$2" "$1" && { bad "$3 (\"$2\")"; sed 's/^/    /' "$1"; } || ok "$3"; }

# The switch is in this namespace, which has no address; every computer is
# a namespace of its own, held by a process that sleeps.
declare -A holder
on() { # NUMBER COMMAND...
    local n=$1
    shift
    nsenter --net="/proc/${holder[$n]}/ns/net" "$@"
}
ip link set lo up
ip link add switch type bridge mcast_snooping 0
ip link set switch up
for n in 1 5 10 11 12 13 14 15 16; do
    unshare --net sleep 1000 &
    holder[$n]=$!
    sleep 0.1
    ip link add "port$n" type veth peer name eth0 netns "${holder[$n]}" || exit 2
    ip link set "port$n" master switch up
    on "$n" ip link set lo up
    on "$n" ip addr add "192.0.2.$n/24" dev eth0
    on "$n" ip link set eth0 up
done
sleep 1

# Every multicast DNS packet from the person's computer: whether it answers
# or announces anything.
python3 -I - >"$work/heard" <<'P' &
import socket, struct
s = socket.socket(socket.AF_PACKET, socket.SOCK_DGRAM, socket.htons(0x0800))
while True:
    p, _ = s.recvfrom(65535)
    ihl = (p[0] & 15) * 4
    if p[9] != 17 or socket.inet_ntoa(p[12:16]) != "192.0.2.1":
        continue
    sport, dport = struct.unpack("!HH", p[ihl:ihl + 4])
    if dport != 5353:
        continue
    flags, qd, an, ns, ar = struct.unpack("!HHHHH", p[ihl + 10:ihl + 20])
    print("ANSWER" if flags & 0x8000 else "question", flush=True)
P

node() { # NUMBER NAME ARGUMENTS
    local n=$1 name=$2
    shift 2
    on "$n" "$bin/examples/mock-node" "192.0.2.$n:80" "$name" "$@" >"$work/node$n" 2>&1 &
}
control() { on 1 timeout 60 "$bin/anyway-nmos-control" --undo-folder "$work/undo" "$@"; }

# 1. No registry: the nodes that announce themselves are read.
node 10 Stage --receivers 0 --sender --announce --register 192.0.2.5:8010
node 11 "Amp 1" --announce --register 192.0.2.5:8010
node 16 "Old box" --announce
sleep 2
control list >"$work/1" 2>&1
has "$work/1" "no registry: " "with no registry the nodes are read"
has "$work/1" '"Mic" on "Stage"' "the stagebox's sender is listed"
control connect "Amp 1/In 1" Mic >"$work/1b" 2>&1
has "$work/1b" "1 of 1 done" "and connected"

# 2. A registry comes while somebody watches, and four more devices.
control watch 40 >"$work/2" 2>&1 &
watch=$!
sleep 5
on 5 "$bin/anyway-nmos-registry" --listen 192.0.2.5:8010 --announce --priority 10 >"$work/registry" 2>&1 &
registry=$!
for n in 2 3 4 5; do
    refuses=
    [ "$n" = 3 ] && refuses=--refuses
    node $((10 + n)) "Amp $n" --register 192.0.2.5:8010 $refuses
done
wait "$watch"
has "$work/2" "registry \"Anyway registry " "the registry is found and named"
has "$work/2" 'Read(Live)' "and read"
has "$work/2" '"In 1" on' "the list was there from the start"
has "$work/2" 'new: receiver ' "and a device it has comes into the list"

has "$work/2" 'Now reading "Anyway registry ' "that it took over is said"
has "$work/2" "1 device seen before is not in it" "with the device that is not in it"

# 3. Five held, and taken: the one that refuses is named. (A node that found
# no registry waits longer each time before it tries again: up to 32 s here.)
for _ in $(seq 25); do
    control list >"$work/wait" 2>&1
    [ "$(grep -c '^receiver ' "$work/wait")" = 5 ] && grep -q '^sender ' "$work/wait" && break
    sleep 2
done
{
    echo list
    for n in 1 2 3 4 5; do echo "hold \"Amp $n/In 1\" Mic"; done
    echo "take now"
    echo undo
} | control >"$work/3" 2>&1
cat "$work/3"
has "$work/3" "read, live" "the registry is read"
has "$work/3" "5 held, nothing sent" "five are held"
has "$work/3" "4 of 5 done, 1 not done" "four of five are done"
has "$work/3" "locked by the front panel" "the one that refused says why"
has "$work/3" "not done: In 1 on Amp 3: " "and is named"

# 4. The registry goes, without a goodbye: what was there stays, nothing new
# is taken; then the nodes are read themselves again.
control watch 60 >"$work/4" 2>&1 &
watch=$!
sleep 4
# (The program itself: $registry is this shell's.)
kill -KILL $(pgrep -f "^$bin/anyway-nmos-registry" || echo "$registry")
wait "$watch"
has "$work/4" "out of reach" "the registry's end is said"
lacks "$work/4" "gone: receiver" "and takes no device away"

# 5. Whoever looked has announced nothing.
sleep 0.5
has "$work/heard" question "the browse asked"
lacks "$work/heard" ANSWER "and nothing was announced by looking"

if [ "$fail" = 1 ]; then tail -n 5 "$work"/node* "$work/registry"; fi
rm -rf "$work"
[ "$fail" = 0 ] && echo "nmos-control-check: OK"
exit "$fail"
