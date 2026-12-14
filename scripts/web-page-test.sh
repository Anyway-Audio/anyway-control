#!/usr/bin/env bash
# This Source Code Form is subject to the terms of the Mozilla Public
# License, v. 2.0. If a copy of the MPL was not distributed with this
# file, You can obtain one at https://mozilla.org/MPL/2.0/.
#
# The virtual amplifier's control page, without a browser: the build
# script's directory rules (scripts/web-page.sh --self-test), the static
# check of its files (scripts/web-page-check.sh, its self-test first), then
# its pure logic under Node (scripts/web-page-test.cjs imports the page's
# own module). The static check needs only bash and grep and always runs.
# The Node part needs Node 22 or newer (an older Node is an error): when
# Node is missing it prints SKIP and the reason and exits 0, as
# scripts/web-node-test.sh does, unless AES70_REQUIRE_WEB=1 (CI): then that
# is an error.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
. scripts/web-common.sh
scripts/web-page.sh --self-test >/dev/null
scripts/web-page-check.sh --self-test >/dev/null
scripts/web-page-check.sh
if ! command -v node >/dev/null 2>&1; then
    web_skip "node not installed (Node 22 or newer); the page's logic not tested"
    exit 0
fi
node_major="$(node -p 'process.versions.node.split(".")[0]')"
if [ "$node_major" -lt 22 ]; then
    echo "error: node $(node --version) found; the test needs Node 22 or newer" >&2
    exit 1
fi
node scripts/web-page-test.cjs
