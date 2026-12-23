#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore

# Fails if a test, an example or a doctest could start multicast DNS on
# this machine's network without being asked. Run by scripts/check.sh.
#
# 1. The tests run the `anyway-control` program only through tools/anyway-control-cli/tests/support/anyway_control.rs
#    (which sets ANYWAY_CONTROL_NO_MDNS, in a test-hooks build that has no real
#    driver): CARGO_BIN_EXE_anyway-control nowhere else, and no Command::new in anyway-control's
#    tests or sources elsewhere.
# 2. A real driver is started (AnywayEngine::start, Mdns::start) only in
#    the files allowed below, each gated:
#    - crates/anyway-control-discovery/src/net/anyway.rs: the function itself;
#    - tools/anyway-control-cli/src/engine.rs: compiled out of the test-hooks build;
#    - crates/anyway-control-net/examples/virtual-amp.rs: only with --announce
#      (its test announces_only_when_asked_and_never_from_loopback checks
#      the default is off).
#    - crates/anyway-control-nmos-net/src/announce.rs: the function a program
#      calls (anyway-nmos-registry only with --announce); no test calls it.
#    - tools/anyway-nmos-control/src/session.rs: the program itself, and
#      only without --registry; its tests always give --registry.
#    - tools/anyway-nmos-control/examples/mock-node.rs: only with
#      --announce; only scripts/nmos-control-check.sh gives it, in a network
#      namespace.
#    Anywhere, a doc code block (Rust doc comments, READMEs) that starts
#    one must be `no_run` or `ignore`: it is compiled, never run.

set -eu
cd "$(dirname "$0")/.."

fail=0
bad() {
    echo "no-real-mdns: $*" >&2
    fail=1
}

helper=tools/anyway-control-cli/tests/support/anyway_control.rs

for f in $(git ls-files '*.rs'); do
    [ "$f" = "$helper" ] && continue
    if grep -Eq 'CARGO_BIN_EXE_anyway-control([^-[:alnum:]_]|$)' "$f"; then
        bad "$f runs the anyway-control program other than through $helper"
    fi
done
for f in $(git ls-files 'tools/anyway-control-cli/*.rs'); do
    [ "$f" = "$helper" ] && continue
    if grep -q 'Command::new' "$f"; then
        bad "$f spawns a process other than through $helper"
    fi
done

allowed() {
    case "$1" in
        crates/anyway-control-discovery/src/net/anyway.rs | tools/anyway-control-cli/src/engine.rs | crates/anyway-control-net/examples/virtual-amp.rs | crates/anyway-control-nmos-net/src/announce.rs | tools/anyway-nmos-control/src/session.rs | tools/anyway-nmos-control/examples/mock-node.rs) return 0 ;;
        *) return 1 ;;
    esac
}

# Each line that starts a real driver, with whether it is in a doc code
# block and whether that block runs: "<line> <in-block> <runs>".
starts() {
    awk '
        {
            line = $0
            doc = line
            sub(/^[ \t]*(\/\/\/|\/\/!)[ ]?/, "", doc)
            if (doc ~ /^[ \t]*```/) {
                if (inblock) { inblock = 0 } else {
                    inblock = 1
                    attrs = doc
                    sub(/^[ \t]*```/, "", attrs)
                    runs = (attrs == "" || attrs ~ /^rust/) && attrs !~ /(no_run|ignore|compile_fail|text)/
                }
                next
            }
            if (line ~ /(AnywayEngine::start\(|[^_]Mdns::start\()/) {
                print FNR, inblock, (inblock ? runs : 0)
            }
        }
    ' "$1"
}

for f in $(git ls-files '*.rs' '*.md'); do
    starts "$f" | while read -r line inblock runs; do
        if [ "$inblock" = 1 ]; then
            if [ "$runs" = 1 ]; then
                echo "$f:$line: a doc code block that runs starts a real multicast DNS driver (make it no_run)"
            fi
        elif ! allowed "$f"; then
            echo "$f:$line: starts a real multicast DNS driver outside the files allowed (scripts/no-real-mdns.sh)"
        fi
    done
done >"${TMPDIR:-/tmp}/no-real-mdns.$$"
if [ -s "${TMPDIR:-/tmp}/no-real-mdns.$$" ]; then
    sed 's/^/no-real-mdns: /' "${TMPDIR:-/tmp}/no-real-mdns.$$" >&2
    fail=1
fi
rm -f "${TMPDIR:-/tmp}/no-real-mdns.$$"

[ "$fail" = 0 ] && echo "no-real-mdns: OK"
exit "$fail"
