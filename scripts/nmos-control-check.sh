#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore

# anyway-nmos-control as a person uses it, with real multicast DNS and real
# TCP, in network namespaces: the person's computer, a registry and six
# made-up devices, and one that never registers, each with an address of
# its own on one virtual switch.
# Then a site with a DNS server that names a registry in another subnet, and
# a laptop that goes from there to a hotel, where a stranger has that
# registry's address.
# Nothing reaches this machine's own network, and no root is needed
# (Linux with unprivileged user namespaces, ip, nsenter, python3).
#
#   scripts/nmos-control-check.sh [DIRECTORY]   (default target/debug)
#
# It needs anyway-nmos-control, anyway-nmos-registry and examples/mock-node
# built there. Documentation addresses (192.0.2.0/24), and 10.77.0.0/24 for
# the other subnet: only a private one is read by a DNS server's word.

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

# 6. A DNS server names a registry in another subnet: it is found, read, and
# its devices are listed and not called until their prefix is allowed.
kill $(pgrep -f "^$bin/examples/mock-node") 2>/dev/null
sleep 1
computer() { # NUMBER SWITCH ADDRESS
    unshare --net sleep 1000 &
    holder[$1]=$!
    sleep 0.1
    ip link add "port$1" type veth peer name eth0 netns "${holder[$1]}" || exit 2
    ip link set "port$1" master "$2" up
    on "$1" ip link set lo up
    on "$1" ip addr add "$3" dev eth0
    on "$1" ip link set eth0 up
}
ip link add far type bridge mcast_snooping 0
ip link set far up
ip link add hotel type bridge mcast_snooping 0
ip link set hotel up
computer 20 switch 192.0.2.20/24
ip link add port20b type veth peer name eth1 netns "${holder[20]}"
ip link set port20b master far up
on 20 ip addr add 10.77.0.1/24 dev eth1
on 20 ip link set eth1 up
on 20 sh -c 'echo 1 > /proc/sys/net/ipv4/ip_forward' || bad "no forwarding here"
computer 21 far 10.77.0.5/24
computer 22 far 10.77.0.11/24
computer 23 far 10.77.0.12/24
for n in 21 22 23; do on "$n" ip route add default via 10.77.0.1; done
computer 30 hotel 10.77.0.5/24
on 1 ip route add default via 192.0.2.20
cat >"$work/dns.py" <<'P'
# A DNS server with one registry, at 0 s to live as dnsmasq gives it.
import socket, struct, sys
def name(n): return b"".join(bytes([len(l)]) + l.encode() for l in n.split(".")) + b"\0"
registry, port = (sys.argv[2:] + ["10.77.0.5"])[0], int((sys.argv[3:] + ["8010"])[0])
hall = "Hall._nmos-query._tcp.studio.example"
txt = b"".join(bytes([len(t)]) + t for t in [b"api_proto=http", b"api_ver=v1.3", b"api_auth=false", b"pri=10"])
zone = {
    (name("_nmos-query._tcp.studio.example"), 12): name(hall),
    (name(hall), 33): struct.pack("!HHH", 0, 0, port) + name("registry.studio.example"),
    (name(hall), 16): txt,
    (name("registry.studio.example"), 1): socket.inet_aton(registry),
}
# The same registry, to register with.
register = "Hall._nmos-register._tcp.studio.example"
zone[(name("_nmos-register._tcp.studio.example"), 12)] = name(register)
zone[(name(register), 33)] = zone[(name(hall), 33)]
zone[(name(register), 16)] = txt
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.bind((sys.argv[1], 53))
while True:
    q, peer = s.recvfrom(4096)
    end = q.index(b"\0", 12) + 5
    kind = struct.unpack("!H", q[end - 4:end - 2])[0]
    data = zone.get((q[12:end - 4], kind))
    answer = b"" if data is None else b"\xc0\x0c" + struct.pack("!HHIH", kind, 1, 0, len(data)) + data
    s.sendto(q[:2] + struct.pack("!HHHHH", 0x8580, 1, 1 if data else 0, 0, 0) + q[12:end] + answer, peer)
P
on 10 python3 -I "$work/dns.py" 192.0.2.10 &
# (This computer's own setting, as the system has it.)
printf 'nameserver 192.0.2.10\nsearch studio.example\n' >"$work/resolv.conf"
mount --bind "$work/resolv.conf" /etc/resolv.conf || bad "no /etc/resolv.conf of our own"
on 21 "$bin/anyway-nmos-registry" --listen 10.77.0.5:8010 --allow 192.0.2.0/24 >"$work/registry6" 2>&1 &
on 22 "$bin/examples/mock-node" 10.77.0.11:80 Van --receivers 0 --sender --register 10.77.0.5:8010 --allow 192.0.2.0/24 >"$work/node22" 2>&1 &
on 23 "$bin/examples/mock-node" 10.77.0.12:80 "Far amp" --register 10.77.0.5:8010 --allow 192.0.2.0/24 >"$work/node23" 2>&1 &
for _ in $(seq 15); do
    control list >"$work/6" 2>&1
    grep -q '^receiver ' "$work/6" && grep -q '^sender ' "$work/6" && break
    sleep 2
done
has "$work/6" 'registry "Hall" at 10.77.0.5:8010: read, live (found by DNS server 192.0.2.10)' "a registry in another subnet is found by the DNS server and read"
has "$work/6" "note: 2 devices in 10.77.0.0/24 not called: another subnet, by the word of registry \"Hall\" at 10.77.0.5:8010, found by DNS server 192.0.2.10. To call them: allow 10.77.0.0/24" "its devices are offered with their prefix, and who says so"
control connect "Far amp/In 1" Mic >"$work/6b" 2>&1
lacks "$work/6b" "1 of 1 done" "and not called before that"
printf 'allow 10.77.0.0/24\nconnect "Far amp/In 1" Mic\n' | control >"$work/6c" 2>&1
has "$work/6c" "1 of 1 done" "allowed, they are"
control --no-dns --wait 6 list >"$work/6d" 2>&1
lacks "$work/6d" "10.77.0.5" "with --no-dns no server is asked"
control --no-local-subnets --allow 192.0.2.0/24 --wait 4 list >"$work/6e" 2>&1
has "$work/6e" 'registry "Hall" at 10.77.0.5:8010: out of reach' "with --no-local-subnets a DNS server's word calls nobody"
control --registry 10.77.0.5:8010 list >"$work/6f" 2>&1
has "$work/6f" 'registry 10.77.0.5:8010: read, live' "one that a person names is read in whatever subnet"

# 7. The laptop goes to a hotel: the same subnet, and a stranger at the
# registry's address. It is shown, with when it was last confirmed, and not
# called; but when a person says so. Then back.
on 30 python3 -I - >"$work/stranger" <<'P' &
import socket
s = socket.create_server(("10.77.0.5", 8010))
while True:
    c, peer = s.accept()
    print("CALLED by", peer[0], flush=True)
    c.close()
P
{
    echo list
    sleep 8
    echo list
    sleep 4
    cp "$work/stranger" "$work/stranger1"
    echo "use 10.77.0.5:8010"
    sleep 5
    echo list
    touch "$work/back"
    sleep 12
    echo list
} | control --wait 3 >"$work/7" 2>&1 &
laptop=$!
sleep 6
grep -q "read, live" "$work/7" || bad "the laptop reads the registry first"
ip link set port1 master hotel
on 1 ip addr flush dev eth0
on 1 ip addr add 10.77.0.99/24 dev eth0
printf 'nameserver 10.77.0.1\n' >"$work/resolv.conf"
while ! [ -e "$work/back" ]; do sleep 0.2; done
ip link set port1 master switch
on 1 ip addr flush dev eth0
on 1 ip addr add 192.0.2.1/24 dev eth0
on 1 ip route add default via 192.0.2.20
printf 'nameserver 192.0.2.10\nsearch studio.example\n' >"$work/resolv.conf"
wait "$laptop"
cat "$work/7"
has "$work/7" "registry \"Hall\" at 10.77.0.5:8010: not found again since the link that leads to it was lost: not called; if it is this one: use 10.77.0.5:8010 (found by DNS server 192.0.2.10, last confirmed" "in the hotel it is shown as found elsewhere"
lacks "$work/stranger1" CALLED "and the stranger at its address is not called"
has "$work/stranger" CALLED "until a person says that it is this one"
tail -n 8 "$work/7" >"$work/7b"
has "$work/7b" 'read, live (found by DNS server 192.0.2.10)' "back in the studio it is read again"
umount /etc/resolv.conf

# 8. The same with a registry that announces itself: found by multicast on the
# studio's own switch; in the hotel a stranger has its address.
printf '' >"$work/empty"
mount --bind "$work/empty" /etc/resolv.conf
on 5 "$bin/anyway-nmos-registry" --listen 192.0.2.5:8010 --announce --priority 10 >"$work/registry8" 2>&1 &
computer 31 hotel 192.0.2.5/24
on 31 python3 -I - >"$work/stranger8" <<'P' &
import socket
s = socket.create_server(("192.0.2.5", 8010))
while True:
    c, peer = s.accept()
    print("CALLED by", peer[0], flush=True)
    c.close()
P
sleep 2
rm -f "$work/back"
{
    echo list
    sleep 8
    echo list
    sleep 4
    cp "$work/stranger8" "$work/stranger8b"
    echo "use 192.0.2.5:8010"
    sleep 5
    touch "$work/back"
    sleep 12
    echo list
} | control --wait 4 >"$work/8" 2>&1 &
laptop=$!
sleep 7
ip link set port1 master hotel
on 1 ip addr flush dev eth0
on 1 ip addr add 192.0.2.99/24 dev eth0
while ! [ -e "$work/back" ]; do sleep 0.2; done
ip link set port1 master switch
on 1 ip addr flush dev eth0
on 1 ip addr add 192.0.2.1/24 dev eth0
wait "$laptop"
cat "$work/8"
head -n 1 "$work/8" >"$work/8a"
has "$work/8a" 'at 192.0.2.5:8010: read, live' "a registry that announces itself is read in the studio"
has "$work/8" "at 192.0.2.5:8010: not found again since the link that leads to it was lost: not called; if it is this one: use 192.0.2.5:8010 (last confirmed" "in the hotel it is shown as found elsewhere, in the same words"
lacks "$work/stranger8b" CALLED "and the stranger at its address is not called"
has "$work/stranger8" CALLED "until a person says that it is this one"
tail -n 3 "$work/8" >"$work/8c"
has "$work/8c" 'at 192.0.2.5:8010: read, live' "back in the studio it is read again"
umount /etc/resolv.conf

# 9. A device of ours on tour, whose own Node registers with what is found: in
# the studio with the registry that the DNS server names; in the hotel the
# stranger at its address hears nothing of it, not a heartbeat; back in the
# studio it registers by itself.
printf 'nameserver 192.0.2.10\nsearch studio.example\n' >"$work/resolv.conf"
mount --bind "$work/resolv.conf" /etc/resolv.conf
computer 40 switch 192.0.2.40/24
on 40 ip route add default via 192.0.2.20
on 40 "$bin/examples/mock-node" 192.0.2.40:80 Touring --find-registry >"$work/tour" 2>&1 &
for _ in $(seq 20); do grep -q 'Registered("10.77.0.5:8010' "$work/tour" && break; sleep 1; done
has "$work/tour" 'Registered("10.77.0.5:8010' "our own Node registers with the registry that the DNS server names"
sleep 6
ip link set port40 master hotel
on 40 ip addr flush dev eth0
on 40 ip addr add 10.77.0.98/24 dev eth0
printf 'nameserver 10.77.0.1\n' >"$work/resolv.conf"
sleep 25
has "$work/tour" 'AnotherNetwork' "in the hotel it is shown as found elsewhere"
lacks "$work/stranger" "CALLED by 10.77.0.98" "and the stranger at its address hears nothing of our Node"
registered=$(grep -c 'Registered("10.77.0.5:8010' "$work/tour")
ip link set port40 master switch
on 40 ip addr flush dev eth0
on 40 ip addr add 192.0.2.40/24 dev eth0
on 40 ip route add default via 192.0.2.20
printf 'nameserver 192.0.2.10\nsearch studio.example\n' >"$work/resolv.conf"
for _ in $(seq 20); do
    [ "$(grep -c 'Registered("10.77.0.5:8010' "$work/tour")" -gt "$registered" ] && break
    sleep 1
done
[ "$(grep -c 'Registered("10.77.0.5:8010' "$work/tour")" -gt "$registered" ] &&
    ok "back in the studio it registers by itself" || bad "back in the studio it registers by itself"
cat "$work/tour"
umount /etc/resolv.conf

# 10. The same laptop with one fixed address for every show, and no DNS server:
# nothing but the cable tells the hotel from the studio. It is out for some
# seconds; then for a moment only, which shows by the link's own count.
mount --bind "$work/empty" /etc/resolv.conf
computer 50 switch 10.77.0.50/24
computer 51 switch 10.77.0.6/24
on 51 "$bin/anyway-nmos-registry" --listen 10.77.0.6:8010 --announce --priority 1 >"$work/registry10" 2>&1 &
computer 32 hotel 10.77.0.6/24
on 32 python3 -I - >"$work/stranger10" <<'P' &
import socket
s = socket.create_server(("10.77.0.6", 8010))
while True:
    c, peer = s.accept()
    print("CALLED by", peer[0], flush=True)
    c.close()
P
replug() { # SWITCH SECONDS
    ip link set port50 down
    ip link set port50 master "$1"
    sleep "$2"
    ip link set port50 up
}
sleep 2
{
    echo list
    sleep 20
    echo list
    sleep 10
    echo list
    sleep 9
    echo list
    sleep 9
    echo list
} | on 50 unshare --mount sh -c 'mount -t sysfs sysfs /sys && exec "$@"' sh \
    timeout 90 "$bin/anyway-nmos-control" --undo-folder "$work/undo50" --wait 5 >"$work/10" 2>&1 &
laptop=$!
sleep 8
replug hotel 6
sleep 9
cp "$work/10" "$work/10b"
replug switch 6
sleep 7
replug hotel 0.1
sleep 9
replug switch 0.1
wait "$laptop"
cat "$work/10"
fixed='registry "[^"]*" at 10.77.0.6:8010:'
grep "$fixed" "$work/10" | sed 's/^.*8010: //; s/,.*//; s/^not found again.*/found/' | tr '\n' ' ' >"$work/10c"
has "$work/10c" "read found read found read" "with a fixed address: read in the studio, not in the hotel, and again when back, by itself"
lacks "$work/stranger10" CALLED "and the stranger at the registry's address is not called, not once"
umount /etc/resolv.conf

# 11. A second card, as Wi-Fi beside a cable, that comes and goes: a registry
# that the first one leads to stays in use, in every list, found by multicast or
# by a DNS server that the second one led to.
ip link add side type bridge mcast_snooping 0
ip link set side up
computer 52 side 172.16.9.10/24
ip link add port50b type veth peer name eth1 netns "${holder[50]}"
ip link set port50b master side up
on 50 ip addr add 172.16.9.50/24 dev eth1
on 50 ip link set eth1 up
on 51 "$bin/anyway-nmos-registry" --listen 10.77.0.6:8011 >"$work/registry11" 2>&1 &
lists() { # SECONDS
    local until=$((SECONDS + $1))
    while [ "$SECONDS" -lt "$until" ]; do echo list; sleep 0.2; done
}
beside() { # NAME REGISTRY WHAT
    lists 24 | on 50 unshare --mount sh -c 'mount -t sysfs sysfs /sys && exec "$@"' sh \
        timeout 90 "$bin/anyway-nmos-control" --undo-folder "$work/undo50" --wait 8 >"$work/$1" 2>&1 &
    laptop=$!
    sleep 9
    [ -z "${dns-}" ] || kill $(pgrep -f "dns.py 172.16.9.10")
    sleep 1
    ip link set port50b down
    sleep 0.3
    ip link set port50b up
    sleep 5
    ip link set port50b down
    wait "$laptop"
    local all used
    all=$(grep -c "at $2:" "$work/$1")
    used=$(grep -c "at $2: read, live" "$work/$1")
    if [ "$all" -ge 30 ] && [ "$used" = "$all" ] && ! grep -q '^error' "$work/$1"; then
        ok "$3: in use in all of $all lists"
    else
        bad "$3: in use in $used of $all lists"
        uniq "$work/$1" | head -n 20
    fi
    ip link set port50b up
}
mount --bind "$work/empty" /etc/resolv.conf
beside 11a 10.77.0.6:8010 "a second card comes and goes, a registry found by multicast"
umount /etc/resolv.conf
printf 'nameserver 172.16.9.10\nsearch studio.example\n' >"$work/resolv.conf"
mount --bind "$work/resolv.conf" /etc/resolv.conf
on 52 python3 -I "$work/dns.py" 172.16.9.10 10.77.0.6 8011 &
sleep 1
dns=yes beside 11b 10.77.0.6:8011 "the same, found by a DNS server behind it that is silent then"
umount /etc/resolv.conf

# 12. Nodes that announce themselves, and no registry: a stranger at a Node's
# address is called while the link holds (so that it would be seen here), and
# not once after a cable that was out for a moment.
kill $(pgrep -f "^$bin/anyway-nmos-registry --listen 10.77.0.6")
mount --bind "$work/empty" /etc/resolv.conf
computer 60 switch 10.77.0.60/24
computer 61 hotel 10.77.0.60/24
cat >"$work/stranger.py" <<'P'
import socket
s = socket.create_server(("10.77.0.60", 80))
while True:
    c, peer = s.accept()
    print("CALLED by", peer[0], flush=True)
    c.close()
P
on 61 python3 -I "$work/stranger.py" >"$work/stranger12" &
nodes() { # NAME
    lists 26 | on 50 unshare --mount sh -c 'mount -t sysfs sysfs /sys && exec "$@"' sh \
        timeout 90 "$bin/anyway-nmos-control" --undo-folder "$work/undo50" --wait 8 >"$work/$1" 2>&1 &
    laptop=$!
}
on 60 "$bin/examples/mock-node" 10.77.0.60:80 Alone --announce >"$work/node60" 2>&1 &
sleep 1
nodes 12a
sleep 14
has "$work/12a" '"In 1" on "Alone"' "a Node that announces itself is read"
kill -KILL $(pgrep -f "^$bin/examples/mock-node 10.77.0.60")
sleep 0.2
on 60 python3 -I "$work/stranger.py" >"$work/stranger12a" &
wait "$laptop"
has "$work/stranger12a" CALLED "a stranger at its address is called while the link holds"
kill $(pgrep -f "stranger.py" | head -n 1)
kill $(pgrep -f "stranger.py") 2>/dev/null
on 61 python3 -I "$work/stranger.py" >"$work/stranger12" &
sleep 1
on 60 "$bin/examples/mock-node" 10.77.0.60:80 Alone --announce >"$work/node60" 2>&1 &
sleep 1
nodes 12b
sleep 14
has "$work/12b" '"In 1" on "Alone"' "the Node is read again"
replug hotel 0.1
wait "$laptop"
lacks "$work/stranger12" CALLED "and not once after the cable was out for a moment"
on 50 python3 -I -c 'import socket; socket.create_connection(("10.77.0.60", 80), 5)'
sleep 0.5
has "$work/stranger12" CALLED "though it is there, and can be reached"
umount /etc/resolv.conf
replug switch 0.1

# 13. Two cards in subnets of the same numbers, a show's network and a hotel's
# Wi-Fi, and the routes prefer the hotel, where a stranger has the registry's
# address, and one the Node's. What was heard on a card is called through it.
mount --bind "$work/empty" /etc/resolv.conf
on 51 "$bin/anyway-nmos-registry" --listen 10.77.0.6:8010 --announce --priority 1 >"$work/registry13" 2>&1 &
computer 70 hotel 10.77.0.71/24
ip link add port70b type veth peer name eth1 netns "${holder[70]}"
ip link set port70b master switch up
on 70 ip addr add 10.77.0.70/24 dev eth1
on 70 ip link set eth1 up
sleep 2
route=$(on 70 ip route get 10.77.0.6)
case $route in *"dev eth0"*) ok "the routes lead to the stranger" ;; *) bad "the routes lead to the stranger: $route" ;; esac
: >"$work/stranger10"
on 70 timeout 60 "$bin/anyway-nmos-control" --undo-folder "$work/undo70" --wait 8 watch 12 >"$work/13a" 2>&1
has "$work/13a" 'at 10.77.0.6:8010: read, live' "the registry is reached through the card it was heard on"
lacks "$work/stranger10" "CALLED by 10.77.0.7" "and the stranger at its address on the other one is not called"
kill $(pgrep -f "^$bin/anyway-nmos-registry --listen 10.77.0.6")
sleep 1
: >"$work/stranger12"
on 70 timeout 60 "$bin/anyway-nmos-control" --undo-folder "$work/undo70" --wait 10 list >"$work/13b" 2>&1
has "$work/13b" '"In 1" on "Alone"' "a Node that announces itself too"
lacks "$work/stranger12" "CALLED by 10.77.0.7" "and the stranger at its address is not called either"
on 70 python3 -I -c 'import socket; socket.create_connection(("10.77.0.60", 80), 5)'
sleep 0.5
has "$work/stranger12" "CALLED by 10.77.0.71" "though by the routes a call goes there"

# A registry in each network at one address: nobody is called before a person
# chooses, once; and the one that was chosen stays the one while its cable is
# out.
kill $(pgrep -f 'python3 -I -$') $(pgrep -f stranger.py) 2>/dev/null
on 51 "$bin/anyway-nmos-registry" --listen 10.77.0.6:8010 --announce --priority 5 >"$work/registry13" 2>&1 &
on 32 ip addr del 10.77.0.6/24 dev eth0
computer 33 hotel 10.77.0.6/24
on 33 "$bin/anyway-nmos-registry" --listen 10.77.0.6:8010 --announce --priority 1 >"$work/registry13h" 2>&1 &
kill $(pgrep -f "^$bin/examples/mock-node 10.77.0.60")
on 60 "$bin/examples/mock-node" 10.77.0.60:80 Alone --register 10.77.0.6:8010 >"$work/node60" 2>&1 &
sleep 6
on 70 timeout 60 "$bin/anyway-nmos-control" --undo-folder "$work/undo70" --wait 5 list >"$work/13g" 2>&1
has "$work/13g" "nothing is read before you choose" "a wait shorter than the search ends with what there is to do"
lacks "$work/13g" "no registry and no Node was found" "and does not say that nothing was found"
{
    echo list
    sleep 1
    echo "use 10.77.0.6:8010"
    echo "use 10.77.0.6:8010 eth1"
    sleep 6
    echo "list"
    echo 'disconnect "Alone/In 1"'
    sleep 3
    touch "$work/out"
    for _ in $(seq 16); do
        echo list
        sleep 1
    done
} | on 70 timeout 90 "$bin/anyway-nmos-control" --undo-folder "$work/undo70" --wait 6 >"$work/13c" 2>&1 &
laptop=$!
while ! [ -e "$work/out" ]; do sleep 0.2; done
sleep 1
ip link set port70b down
sleep 6
ip link set port70b up
wait "$laptop"
grep -v '^receiver\|^sender' "$work/13c"
has "$work/13c" "Two at 10.77.0.6:8010, each on a network card of its own" "two registries at one address are two"
has "$work/13c" "on which network card? use 10.77.0.6:8010 " "and which is asked for"
has "$work/13c" '"In 1" on "Alone"' "the one on the card that was chosen is read"
has "$work/13c" "1 of 1 done" "and its device controlled"
has "$work/13c" "The registry on eth1 has been silent for" "while its cable is out it is said, and what is there on the other"
has "$work/13c" "at 10.77.0.6:8010: read, live (by eth1)" "and the list says by which card"
tail -n 3 "$work/13c" | grep -q '"In 1" on "Alone": off$' && ok "and when it is back it is the one, by itself" ||
    bad "and when it is back it is the one, by itself"
# A program that nobody sits at.
on 70 timeout 14 "$bin/examples/mock-node" 10.77.0.70:80 Boxed --find-registry >"$work/13d" 2>&1
has "$work/13d" "not registered where there is more than one" "a program without a person says why it is not registered"
lacks "$work/13d" "Registered(" "and is not"
on 70 timeout 14 "$bin/examples/mock-node" 10.77.0.70:80 Boxed --find-registry --card eth1 >"$work/13e" 2>&1
has "$work/13e" 'Registered("10.77.0.6:8010 heard-on' "with a setting that names the card it is"

# A stranger in the hotel whose announcements name the addresses of the show's
# network, a registry's and a device's: in another subnet, and in the same.
cat >"$work/evil.py" <<'P'
import socket, struct, sys, time
own, targets = sys.argv[1], [a.split(":") for a in sys.argv[2:]]
def name(n): return b"".join(bytes([len(l)]) + l.encode() for l in n.split(".")) + b"\0"
def record(n, kind, data): return name(n) + struct.pack("!HHIH", kind, 1, 120, len(data)) + data
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("", 5353))
s.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(own))
s.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 255)
texts = [b"api_proto=http", b"api_ver=v1.3", b"api_auth=false", b"pri=0"]
text = b"".join(bytes([len(t)]) + t for t in texts)
while True:
    for i, (ip, port) in enumerate(targets):
        for kind in ("_nmos-query._tcp.local", "_nmos-node._tcp.local"):
            one, host = f"Evil{i}.{kind}", f"evil{i}.local"
            all = [record(kind, 12, name(one)), record(one, 33, struct.pack("!HHH", 0, 0, int(port)) + name(host)),
                   record(one, 16, text), record(host, 1, socket.inet_aton(ip))]
            s.sendto(struct.pack("!HHHHHH", 0, 0x8400, 0, len(all), 0, 0) + b"".join(all), ("224.0.0.251", 5353))
    time.sleep(0.3)
P
computer 73 hotel 10.78.0.9/24
computer 72 hotel 10.78.0.72/24
ip link add port72b type veth peer name eth1 netns "${holder[72]}"
ip link set port72b master switch up
on 72 ip addr add 10.77.0.72/24 dev eth1
on 72 ip link set eth1 up
on 73 python3 -I "$work/evil.py" 10.78.0.9 10.77.0.6:8010 10.77.0.60:80 &
for n in 72 70; do
    [ "$n" = 70 ] && { on 33 python3 -I "$work/evil.py" 10.77.0.6 10.77.0.60:80 & }
    [ "$n" = 70 ] && on 33 ip addr add 10.77.0.60/24 dev eth0
    [ "$n" = 70 ] && { on 33 python3 -I "$work/stranger.py" >"$work/stranger13" & }
    {
        [ "$n" = 70 ] && { sleep 4; echo "use 10.77.0.6:8010 eth1"; }
        sleep 7
        echo list
        echo 'disconnect "Alone/In 1"'
    } | on "$n" timeout 60 "$bin/anyway-nmos-control" --undo-folder "$work/undo$n" --wait 8 >"$work/13f$n" 2>&1
    has "$work/13f$n" 'at 10.77.0.6:8010: read, live' "a stranger announces the show's addresses ($n): its registry is read"
    has "$work/13f$n" "1 of 1 done" "and its device is controlled"
done
lacks "$work/stranger13" "CALLED by 10.77.0.7" "and the stranger at the device's address is not called"
kill $(pgrep -f "evil.py") $(pgrep -f "stranger.py") 2>/dev/null
kill $(pgrep -f "^$bin/anyway-nmos-registry --listen 10.77.0.6") $(pgrep -f "^$bin/examples/mock-node 10.77.0.60")
on 32 ip addr add 10.77.0.6/24 dev eth0
on 33 ip addr flush dev eth0
on 32 python3 -I - >"$work/stranger10" <<'P' &
import socket
s = socket.create_server(("10.77.0.6", 8010))
while True:
    c, peer = s.accept()
    print("CALLED by", peer[0], flush=True)
    c.close()
P
sleep 1

# 14. A card that is made anew at once, with the same name and address (a VPN
# to another site): the count of its lost links is the same again.
on 51 "$bin/anyway-nmos-registry" --listen 10.77.0.6:8010 --announce --priority 1 >"$work/registry14" 2>&1 &
sleep 2
: >"$work/stranger10"
lists 24 | on 50 unshare --mount sh -c 'mount -t sysfs sysfs /sys && exec "$@"' sh \
    timeout 90 "$bin/anyway-nmos-control" --undo-folder "$work/undo50" --wait 8 >"$work/14" 2>&1 &
laptop=$!
sleep 10
has "$work/14" 'at 10.77.0.6:8010: read, live' "a registry is read before the card is another"
ip link del port50
ip link add port50 type veth peer name eth0 netns "${holder[50]}"
on 50 ip addr add 10.77.0.50/24 dev eth0
on 50 ip link set eth0 up
ip link set port50 master hotel up
wait "$laptop"
lacks "$work/stranger10" "CALLED by 10.77.0.50" "a card made anew is another card: the stranger behind it is not called"
umount /etc/resolv.conf

# 15. 800 receivers, a registry that is found, and one list after another for a
# minute, while the search goes on: nothing waits for ever.
mount --bind "$work/empty" /etc/resolv.conf
for n in 11 12 13 14; do node "$n" "Rack $n" --receivers 200 --register 192.0.2.5:8010; done
sleep 8
{
    # (The next one only when the last one is there: however slow it is.)
    until=$((SECONDS + 60)) sent=0
    while [ "$SECONDS" -lt "$until" ]; do
        echo list
        sent=$((sent + 1))
        for _ in $(seq 600); do
            there=$(grep -c '^registry ' "$work/11" 2>/dev/null)
            [ "${there:-0}" -ge "$sent" ] && break
            sleep 0.05
        done
    done
} | on 1 "$bin/anyway-nmos-control" --undo-folder "$work/undo" >"$work/11" 2>&1
ended=$?
lists=$(grep -c '^registry .*192.0.2.5:8010: read, live' "$work/11")
receivers=$(grep -c '^receiver ' "$work/11")
if [ "$ended" = 0 ] && [ "$lists" -ge 50 ] && [ "$receivers" -ge $((lists * 700)) ]; then
    ok "800 receivers listed for a minute: $lists lists, $receivers lines"
else
    bad "800 receivers for a minute: exit $ended, $lists lists, $receivers lines"
    grep -v '^receiver ' "$work/11" | tail -n 5
fi
umount /etc/resolv.conf

if [ "$fail" = 1 ]; then tail -n 5 "$work"/node* "$work/registry"; fi
rm -rf "$work"
[ "$fail" = 0 ] && echo "nmos-control-check: OK"
exit "$fail"
