#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore
#
# Builds the virtual amplifier's control page into one directory, for
#   virtual-amp --web ADDR --page DIR
# (anyway-control-net's example; see crates/anyway-control-net/examples/virtual-amp-page):
# anyway-control-web's module and its wasm-bindgen glue for the browser
# (--target web, as scripts/web-size.sh builds them), the page's own
# index.html, page.css and page.mjs, and a gzip -9 copy of each beside it
# (name.gz), which the listener sends to a browser that takes gzip. Runs
# scripts/web-page-check.sh on the result and prints each file's size,
# raw and gzipped, and the totals.
#
#   scripts/web-page.sh [DIR]   (default: $CARGO_TARGET_DIR/anyway-control-web-page,
#                                else target/anyway-control-web-page)
#
# DIR holds the build and nothing else: it is created when absent; one
# that exists must hold only the ten names this writes (the five files and
# their .gz), each a regular file, as an earlier build left it, else this
# refuses and changes nothing (choose an empty or previously built
# directory). Only those ten names are removed and written; no directory is
# ever removed. DIR itself must not be a symbolic link, and a DIR inside
# this repository must be one git ignores (the default is inside the build
# directory, which git ignores; outside a git checkout, as from a source
# archive, that check is skipped with a note). A relative DIR is from the
# current directory. Plain bash 3.2 and POSIX tools (macOS).
#   scripts/web-page.sh --self-test   tests those rules, without building.
#
# Needs the target wasm32-unknown-unknown and the wasm-bindgen CLI of
# Cargo.lock's version (scripts/web-tools.sh installs it): when either is
# missing it prints SKIP and the reason and exits 0, unless
# AES70_REQUIRE_WEB=1 (CI): then that is an error.
set -euo pipefail
here="$PWD"
cd "$(dirname "${BASH_SOURCE[0]}")/.."
root="$(pwd -P)"
NAMES=(index.html page.css page.mjs anyway_control_web.js anyway_control_web_bg.wasm)
# Whether this is a git checkout (a source tarball is not): only then is a
# DIR inside it checked against what git ignores.
if git -C "$root" rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    in_git=yes
else
    in_git=no
fi

# Plain bash 3.2 and POSIX tools only here (macOS): no realpath -m,
# readlink -f or other GNU options.

# $1 (absolute) without "." and empty components, each ".." taking off
# the one before it: by the text alone.
normalize() {
    local part out=() parts=()
    IFS=/ read -r -a parts <<<"$1"
    for part in ${parts[@]+"${parts[@]}"}; do
        case "$part" in
            "" | .) ;;
            ..) if [ "${#out[@]}" -gt 0 ]; then unset "out[$((${#out[@]} - 1))]"; out=(${out[@]+"${out[@]}"}); fi ;;
            *) out+=("$part") ;;
        esac
    done
    if [ "${#out[@]}" -eq 0 ]; then
        echo /
    else
        (IFS=/; printf '/%s\n' "${out[*]}")
    fi
}

# $1 (absolute, normalized) with the symbolic links of its longest
# existing prefix resolved (cd -P, pwd -P), the rest appended as it is.
physical() {
    local p="$1" rest="" base
    while [ ! -d "$p" ]; do
        rest="/${p##*/}$rest"
        p="${p%/*}"
        [ -n "$p" ] || p=/
    done
    base="$(cd -P -- "$p" && pwd -P)"
    [ "$base" = / ] && base=""
    printf '%s%s\n' "$base" "$rest"
}

# Why DIR ($1, absolute) may not be used, on stderr, and status 1; or
# nothing and status 0.
refuse() {
    local dir="$1" real entry name ok
    # Trailing slashes off, so "link/" is seen as the link it names.
    while [ "$dir" != / ] && [ "${dir%/}" != "$dir" ]; do dir="${dir%/}"; done
    case "/$dir/" in
        // | */./* | */../*) echo "error: refusing to build the page into '$dir'" >&2; return 1 ;;
    esac
    case "$dir" in
        /*) ;;
        *) echo "error: '$dir' is not an absolute path" >&2; return 1 ;;
    esac
    if [ -L "$dir" ]; then
        echo "error: $dir is a symbolic link; refusing to write through it: give the directory itself" >&2
        return 1
    fi
    if [ -e "$dir" ] && [ ! -d "$dir" ]; then
        echo "error: $dir exists and is not a directory" >&2
        return 1
    fi
    real="$(physical "$dir")"
    case "$in_git:$real/" in
        "yes:$root"/*)
            if ! git -C "$root" check-ignore -q --no-index -- "$real/"; then
                echo "error: $dir is inside this repository and git does not ignore it; refusing to write there: choose a directory outside it, or under target/" >&2
                return 1
            fi
            ;;
    esac
    [ -d "$dir" ] || return 0
    local found=()
    for entry in "$dir"/* "$dir"/.[!.]* "$dir"/..?*; do
        [ -e "$entry" ] || [ -L "$entry" ] || continue
        name="${entry##*/}"
        ok=no
        for n in "${NAMES[@]}"; do
            if [ "$name" = "$n" ] || [ "$name" = "$n.gz" ]; then ok=yes; fi
        done
        if [ "$ok" = no ] || [ -L "$entry" ] || [ ! -f "$entry" ]; then found+=("$name"); fi
    done
    if [ "${#found[@]}" -gt 0 ]; then
        echo "error: $dir holds what this did not build: ${found[*]}; nothing was changed. Choose an empty or previously built directory." >&2
        return 1
    fi
}

# The five files from the directories $1 (the page) and $2 (the package)
# into DIR $3, each with its .gz: the ten names removed first, then written.
install_page() {
    local page="$1" pkg="$2" dir="$3" n
    mkdir -p -- "$dir"
    for n in "${NAMES[@]}"; do rm -f -- "$dir/$n" "$dir/$n.gz"; done
    cp -- "$page/index.html" "$page/page.css" "$page/page.mjs" "$dir/"
    cp -- "$pkg/anyway_control_web.js" "$pkg/anyway_control_web_bg.wasm" "$dir/"
    for n in "${NAMES[@]}"; do
        # -n: no name or time in the header, so the same input gives the same bytes.
        gzip -9 -n -c "$dir/$n" >"$dir/$n.gz"
    done
}

self_test() {
    local src listing
    # Global, for the trap. Only the self-test's own temporary directory
    # is ever removed whole.
    t="$(mktemp -d)"
    trap 'rm -rf -- "$t"' EXIT
    src="$t/src"
    mkdir "$src"
    for n in "${NAMES[@]}"; do echo "fake $n" >"$src/$n"; done
    fails=0
    bad() { echo "FAIL: $*" >&2; fails=$((fails + 1)); }
    # Absent: created and built.
    refuse "$t/new" 2>/dev/null || bad "an absent directory refused"
    install_page "$src" "$src" "$t/new"
    [ "$(ls "$t/new" | wc -l | tr -d ' ')" = 10 ] || bad "a new build is not ten files"
    # Built before: rebuilt, the new bytes in.
    echo "changed" >"$src/page.css"
    if refuse "$t/new" 2>/dev/null; then
        install_page "$src" "$src" "$t/new"
        [ "$(cat "$t/new/page.css")" = changed ] || bad "a rebuild left the old page.css"
        [ "$(gzip -dc "$t/new/page.css.gz")" = changed ] || bad "a rebuild left the old page.css.gz"
    else
        bad "a previously built directory refused"
    fi
    # A foreign file: refused, the directory untouched.
    mkdir "$t/foreign"
    echo keep >"$t/foreign/notes.txt"
    echo "old" >"$t/foreign/index.html"
    listing="$(ls -la "$t/foreign"; cat "$t/foreign"/*)"
    said="$(refuse "$t/foreign" 2>&1)" && bad "a directory with a foreign file accepted"
    case "$said" in *notes.txt*"empty or previously built"*) ;; *) bad "the refusal does not name the file: $said" ;; esac
    [ "$(ls -la "$t/foreign"; cat "$t/foreign"/*)" = "$listing" ] || bad "the refused directory changed"
    # A hidden file, a subdirectory, a link named like a page file: refused.
    mkdir "$t/hidden" && touch "$t/hidden/.keep"
    refuse "$t/hidden" 2>/dev/null && bad "a hidden file accepted"
    mkdir -p "$t/sub/index.html"
    refuse "$t/sub" 2>/dev/null && bad "a directory named index.html accepted"
    mkdir "$t/linked" && ln -s "$t/foreign/notes.txt" "$t/linked/page.css"
    refuse "$t/linked" 2>/dev/null && bad "a symbolic link named page.css accepted"
    # DIR a symbolic link, even to a built directory: refused.
    ln -s "$t/new" "$t/link"
    said="$(refuse "$t/link" 2>&1)" && bad "a symbolic link DIR accepted"
    case "$said" in *"symbolic link"*) ;; *) bad "the link refusal: $said" ;; esac
    said="$(refuse "$t/link//" 2>&1)" && bad "a symbolic link DIR with a trailing slash accepted"
    case "$said" in *"symbolic link"*) ;; *) bad "the link/ refusal: $said" ;; esac
    # "." and ".." are taken off before the check (normalize); refuse itself
    # turns down a path that still has them.
    refuse "$t/link/../new" 2>/dev/null && bad "a path with .. accepted"
    [ "$(normalize "/a/./b//c/../d/")" = /a/b/d ] || bad "normalize: $(normalize "/a/./b//c/../d/")"
    [ "$(normalize "/..")" = / ] || bad "normalize /.."
    [ "$(physical "$t/link/x/y")" = "$(cd -P "$t/new" && pwd -P)/x/y" ] || bad "physical: $(physical "$t/link/x/y")"
    # A file, the root, dot paths: refused.
    refuse "$t/foreign/notes.txt" 2>/dev/null && bad "a file accepted"
    refuse / 2>/dev/null && bad "/ accepted"
    refuse "$t/new/.." 2>/dev/null && bad "a .. path accepted"
    refuse "relative/dir" 2>/dev/null && bad "a relative path accepted"
    # Inside the repository: its own sources and its root refused, an
    # ignored path accepted; outside a git checkout, not checked.
    if [ "$in_git" = yes ]; then
        said="$(refuse "$root/crates/anyway-control-net/examples/virtual-amp-page" 2>&1)" && bad "the page's sources accepted"
        case "$said" in *"git does not ignore"*) ;; *) bad "the repository refusal: $said" ;; esac
        refuse "$root" 2>/dev/null && bad "the repository accepted"
        refuse "$root/scripts/page-out" 2>/dev/null && bad "an unignored path in the repository accepted"
        refuse "$root/target/anyway-control-web-page-self-test-$$" 2>/dev/null || bad "an ignored path in the repository refused"
    else
        echo "note: not a git checkout: the repository cases not tested"
    fi
    local was="$in_git"
    in_git=no
    refuse "$root/scripts/page-out" 2>/dev/null || bad "outside git, a path refused as unignored"
    in_git="$was"
    [ "$fails" -eq 0 ] || exit 1
    echo "web-page.sh self-test: ok"
}

if [ "${1:-}" = --self-test ]; then
    self_test
    exit 0
fi
out="${1:-${CARGO_TARGET_DIR:-$root/target}/anyway-control-web-page}"
case "$out" in
    /*) ;;
    *) out="$here/$out" ;;
esac
# Checked and written by the same text: "." and ".." taken off first.
out="$(normalize "$out")"
if [ "$in_git" = no ]; then
    echo "note: $root is not a git checkout: DIR is not checked against what git ignores"
fi
. scripts/web-common.sh
src=crates/anyway-control-net/examples/virtual-amp-page
refuse "$out"
if ! web_build web; then
    echo "the control page was not built"
    exit 0
fi
# Checked again: the build took a while.
refuse "$out"
install_page "$src" "$WEB_PKG" "$out"
size() { stat -c %s "$1" 2>/dev/null || stat -f %z "$1"; }
printf '%-22s %10s %10s\n' file raw gzip-9
page_raw=0
page_gz=0
for name in "${NAMES[@]}"; do
    raw="$(size "$out/$name")"
    gz="$(size "$out/$name.gz")"
    printf '%-22s %10d %10d\n' "$name" "$raw" "$gz"
    case "$name" in
        index.html | page.css | page.mjs)
            page_raw=$((page_raw + raw))
            page_gz=$((page_gz + gz))
            ;;
    esac
    total_raw=$((${total_raw:-0} + raw))
    total_gz=$((${total_gz:-0} + gz))
done
printf '%-22s %10d %10d\n' "page (html, css, mjs)" "$page_raw" "$page_gz"
printf '%-22s %10d %10d\n' "all five" "$total_raw" "$total_gz"
scripts/web-page-check.sh "$out"
echo "page built in $out (wasm-bindgen $WEB_BINDGEN_VERSION); serve it with"
echo "  cargo run -p anyway-control-net --features web --example virtual-amp -- --bind IP --web IP:PORT --page $out"
