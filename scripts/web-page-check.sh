#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore
#
# A static check of a web page's files against what the web listener's
# Content-Security-Policy allows (anyway_control_net::web::CONTENT_SECURITY_POLICY)
# and what the page promises (nothing loaded from anywhere else):
#
#   scripts/web-page-check.sh [DIR ...]   (default: the virtual amplifier's
#                                          page sources)
#   scripts/web-page-check.sh --self-test (each rule catches what it is for)
#
# Every *.html, *.css, *.mjs and *.js in each DIR (not below it):
# - in every file: no URL with a scheme (http:, https:, data:, blob:, ftp:,
#   javascript:, file:) and no protocol-relative "//host" in src or href
#   (the licence header is an SPDX identifier, with no URL); the one
#   exception, in HTML only, is the link to the source that the AGPL asks
#   for, exactly href="https://github.com/Anyway-Audio/anyway-control",
#   removed before the check;
# - HTML: no <style> element, no style= attribute, no on*= attribute, no
#   <script> but <script type="module" src="..."></script> with nothing
#   inside, no <base>, <iframe>, <object>, <embed>, <img>, <meta http-equiv>;
# - CSS: no url(), no @import, no @font-face;
# - JavaScript: no eval, new Function, innerHTML, outerHTML,
#   insertAdjacentHTML, document.write, setAttribute("style"...), cssText,
#   createElement("style"), importScripts.
# Prints each breach and exits 1 when there is one. Needs only bash, grep,
# sed and tr.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

# The one URL allowed, as an HTML attribute, exactly.
SOURCE_LINK='href="https://github.com/Anyway-Audio/anyway-control"'
failed=0

breach() {
    echo "web-page-check: $1: $2" >&2
    failed=1
}

# has <file text> <extended regexp>: whether the text matches, ignoring case.
has() {
    # A here-string, not a pipe: grep -q stops at the first match, and a
    # writer cut off by it would fail the pipeline (pipefail).
    grep -qiE -- "$2" <<<"$1"
}

check_file() {
    local f="$1" text joined
    # The text (in HTML, with the source link taken out), and the text on
    # one line (tags may span lines).
    case "$f" in
        *.html) text="$(cat "$f")"; text="${text//"$SOURCE_LINK"/}" ;;
        *) text="$(cat "$f")" ;;
    esac
    joined="$(printf '%s' "$text" | tr '\n\r\t' '   ')"
    if has "$text" '(^|[^[:alnum:]_.+-])(https?|data|blob|ftp|javascript|file):'; then
        breach "$f" "a URL with a scheme (only the page's own files may be used)"
    fi
    if has "$joined" '(src|href)[[:space:]]*=[[:space:]]*["'"'"']?//'; then
        breach "$f" "a protocol-relative URL"
    fi
    case "$f" in
        *.html)
            if has "$joined" '<style([[:space:]>]|$)'; then breach "$f" "a <style> element"; fi
            if has "$joined" '<[^>]*[[:space:]]style[[:space:]]*='; then breach "$f" "a style= attribute"; fi
            if has "$joined" '<[^>]*[[:space:]]on[a-z]+[[:space:]]*='; then breach "$f" "an on*= attribute"; fi
            local all good
            all="$(printf '%s' "$joined" | { grep -oiE '<script' || true; } | wc -l | tr -d ' ')"
            good="$(printf '%s' "$joined" | { grep -oiE '<script type="module" src="[^"<>]+"></script>' || true; } | wc -l | tr -d ' ')"
            if [ "$all" != "$good" ]; then
                breach "$f" "a <script> that is not <script type=\"module\" src=\"...\"></script> (inline script)"
            fi
            if has "$joined" '<(base|iframe|object|embed|img|frame)([[:space:]>/]|$)'; then
                breach "$f" "a <base>, <iframe>, <frame>, <object>, <embed> or <img>"
            fi
            if has "$joined" '<meta[^>]*http-equiv'; then breach "$f" "a <meta http-equiv>"; fi
            ;;
        *.css)
            if has "$text" 'url[[:space:]]*\('; then breach "$f" "url() (no image or font is loaded)"; fi
            if has "$text" '@import'; then breach "$f" "@import"; fi
            if has "$text" '@font-face'; then breach "$f" "@font-face (system fonts only)"; fi
            ;;
        *.mjs | *.js)
            if has "$text" '(^|[^[:alnum:]_.])eval[[:space:]]*\('; then breach "$f" "eval"; fi
            if has "$text" 'new[[:space:]]+Function[[:space:]]*\('; then breach "$f" "new Function"; fi
            if has "$text" '(innerHTML|outerHTML|insertAdjacentHTML|document\.write)'; then
                breach "$f" "markup from text (innerHTML and the like): device strings go in as text only"
            fi
            if has "$text" 'setAttribute[[:space:]]*\([[:space:]]*["'"'"'`]style'; then breach "$f" "setAttribute(\"style\")"; fi
            if has "$text" 'cssText'; then breach "$f" "cssText"; fi
            if has "$text" 'createElement[[:space:]]*\([[:space:]]*["'"'"'`]style'; then breach "$f" "createElement(\"style\")"; fi
            if has "$text" 'importScripts'; then breach "$f" "importScripts"; fi
            ;;
    esac
}

check_dir() {
    local dir="$1" f n=0
    for f in "$dir"/*.html "$dir"/*.css "$dir"/*.mjs "$dir"/*.js; do
        [ -f "$f" ] || continue
        check_file "$f"
        n=$((n + 1))
    done
    if [ "$n" -eq 0 ]; then
        breach "$dir" "no page files"
    fi
    echo "web-page-check: $dir: $n files"
}

self_test() {
    local t bad=0
    t="$(mktemp -d)"
    trap 'rm -rf "$t"' RETURN
    expect() {
        local name="$1" content="$2"
        rm -f "$t"/*
        printf '%s\n' "$content" >"$t/$name"
        # Caught: the check ran to its end (exit 0) and named a breach.
        local said
        if said="$( (check_file "$t/$name") 2>&1 >/dev/null)" && [ -n "$said" ]; then
            echo "ok: caught $name: $content"
        else
            echo "FAIL: not caught: $name: $content" >&2
            bad=1
        fi
    }
    expect a.html '<p style="color: red">x</p>'
    expect a.html '<a href="https://github.com/Anyway-Audio/anyway-control/x">s</a>'
    expect a.html '<a href="https://github.com/Anyway-Audio/anyway-controlX">s</a>'
    expect a.html '<a href="https://githubXcom/Anyway-Audio/anyway-control">s</a>'
    expect a.mjs 'const s = "href=\"https://github.com/Anyway-Audio/anyway-control\"";'
    expect a.html '<p
  style = "x">'
    expect a.html '<style>p{}</style>'
    expect a.html '<button onclick="go()">'
    expect a.html '<body
 onload=go()>'
    expect a.html '<script>alert(1)</script>'
    expect a.html '<script type="module" src="page.mjs">alert(1)</script>'
    expect a.html '<script src="page.js"></script>'
    expect a.html '<img src="logo.png">'
    expect a.html '<link rel="icon" href="data:,">'
    expect a.html '<a href="http://192.0.2.1/">'
    expect a.html '<script type="module" src="//192.0.2.1/x.mjs"></script>'
    expect a.html '<meta http-equiv="refresh" content="0">'
    expect a.css 'body { background: url(x.png) }'
    expect a.css '@import "other.css";'
    expect a.css '@font-face { font-family: x }'
    expect a.css 'a { b: c } /* https://example.com/ */'
    expect a.mjs 'el.innerHTML = name;'
    expect a.mjs 'eval("1")'
    expect a.mjs 'const f = new Function("x")'
    expect a.mjs 'el.setAttribute("style", "x")'
    expect a.mjs 'el.style.cssText = "x"'
    expect a.mjs 'document.createElement("style")'
    expect a.mjs 'import("https://example.com/x.mjs")'
    expect a.js 'fetch("data:text/plain,x")'
    # And what must pass.
    rm -f "$t"/*
    printf '%s\n' "// SPDX-License-Identifier: AGPL-3.0-or-later" 'el.style.transform = "scaleX(1)"; const ws = `ws://${location.host}/`; ev.data;' >"$t/ok.mjs"
    printf '%s\n' '<!doctype html><script type="module" src="ok.mjs"></script><p class="x">metadata: a</p><footer><a href="https://github.com/Anyway-Audio/anyway-control">Source (AGPL)</a></footer>' >"$t/ok.html"
    printf '%s\n' "/* SPDX-License-Identifier: AGPL-3.0-or-later */" '.a { transform: scaleX(1); }' >"$t/ok.css"
    local said
    if said="$( (for f in "$t"/*; do check_file "$f"; done) 2>&1 >/dev/null)" && [ -z "$said" ]; then
        echo "ok: allowed files pass"
    else
        echo "FAIL: an allowed file was refused" >&2
        bad=1
    fi
    return "$bad"
}

if [ "${1:-}" = "--self-test" ]; then
    if self_test; then echo "web-page-check: self-test passed"; exit 0; fi
    exit 1
fi
if [ "$#" -eq 0 ]; then
    set -- crates/anyway-control-net/examples/virtual-amp-page
fi
for dir in "$@"; do
    check_dir "$dir"
done
if [ "$failed" = 1 ]; then
    echo "web-page-check: FAIL" >&2
    exit 1
fi
echo "web-page-check: ok"
