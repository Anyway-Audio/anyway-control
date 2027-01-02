#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore

# Installs the prebuilt Anyway Control command line programs (`anyway-control`,
# `anyway-nmos-control`, `anyway-nmos-registry`) from a GitHub release of Anyway
# Control, on Linux (x86-64, arm64; glibc 2.35 or later, or musl: Alpine gets
# the static `-musl` programs) or macOS (Apple silicon). It downloads the
# archive for this machine and the release's SHA256SUMS, checks the archive
# against it and, where the GitHub CLI (`gh`) is installed and signed in,
# checks the archive's build attestation (that Anyway Control's release
# workflow built this very file, at this version's tag: nothing is installed
# if it did not), and installs the three programs into PREFIX/bin (default
# ~/.local/bin) and their licence and notices into
# PREFIX/share/doc/anyway-control. It never runs sudo, and needs no
# capability or firewall rule: the programs open ordinary ports only.
#
# What is checked, and what is still trusted (docs/verifying-downloads.md).
# SHA256SUMS comes from the same release as the archive and is not signed:
# it shows the download is whole, not who made it. The attestation is the
# check of that: it is signed through Sigstore with the identity of the
# GitHub Actions run that built the file, and it is taken only for this
# repository, its workflow .github/workflows/release.yml, this version's
# tag, the commit that tag names (which must be on main) and a runner of
# GitHub's. A file put into a release by hand, or by anything but that
# workflow, has none and is refused. It does not show that the workflow or
# the source at that tag is what it should be: that rests on who may change
# main and make a v* tag (a setting of the repository: verifying-downloads.md).
# Still trusted: GitHub (its Actions runners and its account of which
# workflow ran), Sigstore, the people who can change this repository's main
# and tag it, this script itself, and `gh`. Without `gh`, or with it
# not signed in, the attestation is not checked and the script says so: then
# the release itself is trusted too.
#
# Usage: sh install.sh [--version VERSION] [--prefix PREFIX]
#   or:  curl -fsSL https://raw.githubusercontent.com/Anyway-Audio/anyway-control/main/scripts/install.sh | sh -s -- [options]
#   --version V   the release to install, e.g. 0.1.0-beta.13 (default: the
#                 newest release, pre-releases included, that has a build
#                 for this machine)
#   --prefix P    install into P/bin (default: $HOME/.local)
#   --require-attestation  install nothing unless the build attestation
#                 was checked (so: needs `gh`, signed in)
#   --no-attestation  do not check the build attestation (SHA256SUMS only)
#   --help        this text
# Environment: ANYWAY_CONTROL_VERSION and ANYWAY_CONTROL_PREFIX are read as the
# two options; ANYWAY_CONTROL_RELEASES_URL replaces
# https://github.com/Anyway-Audio/anyway-control/releases/download (for a
# mirror or a test; the attestation is asked of GitHub all the same, by the
# file's SHA-256); ANYWAY_CONTROL_ATTESTATION is auto (the default: checked where
# `gh` can), require or off, as the two options.
#
# Needs: curl or wget, tar, and sha256sum or shasum. To check the build
# attestation: the GitHub CLI (`gh`, with `gh attestation verify`), signed in.

set -eu

repo="Anyway-Audio/anyway-control"
version="${ANYWAY_CONTROL_VERSION:-}"
prefix="${ANYWAY_CONTROL_PREFIX:-}"
attestation="${ANYWAY_CONTROL_ATTESTATION:-auto}"
releases="${ANYWAY_CONTROL_RELEASES_URL:-https://github.com/$repo/releases/download}"
api="https://api.github.com/repos/$repo/releases?per_page=30"
min_glibc="2.35"
programs="anyway-control anyway-nmos-control anyway-nmos-registry"
build_hint="build from source: cargo build --release -p anyway-control-cli -p anyway-nmos-control -p anyway-nmos-registry"

say() { printf '%s\n' "$*"; }
die() { printf 'install.sh: %s\n' "$*" >&2; exit 1; }
usage() {
  cat <<'USAGE'
Installs the prebuilt Anyway Control programs (anyway-control,
anyway-nmos-control, anyway-nmos-registry) for Linux or macOS.

Usage: sh install.sh [--version VERSION] [--prefix PREFIX]
  --version V   the release to install, e.g. 0.1.0-beta.13 (default: the
                newest release that has a build for this machine)
  --prefix P    install into P/bin (default: $HOME/.local)
  --require-attestation  install nothing unless the download's build
                attestation was checked (needs the GitHub CLI, gh, signed in)
  --no-attestation  do not check it: the release's SHA256SUMS only
  --help        this text

The download is checked against the release's SHA256SUMS (that it is whole)
and, where gh is installed and signed in, against its build attestation (that
Anyway Control's release workflow built it, at that version's tag). Without gh
the second check is not made, and the script says so.

Environment: ANYWAY_CONTROL_VERSION, ANYWAY_CONTROL_PREFIX (the two options),
ANYWAY_CONTROL_ATTESTATION (auto, require or off), and
ANYWAY_CONTROL_RELEASES_URL (a mirror of the releases' download folder).
It never runs sudo.
USAGE
}

# A version is MAJOR.MINOR.PATCH, digits only, with an optional
# pre-release part after '-' (letters, digits, dots and hyphens, no empty
# part): 0.1.0, 0.1.0-beta.4.
valid_version() {
  _v=$1
  _core=${_v%%-*}
  case "$_core" in
    *[!0-9.]*|.*|*.|*..*) return 1 ;;
    *.*.*.*) return 1 ;;
    *.*.*) ;;
    *) return 1 ;;
  esac
  if [ "$_core" != "$_v" ]; then
    _pre=${_v#*-}
    case "$_pre" in
      ""|*[!0-9A-Za-z.-]*|.*|*.|*..*) return 1 ;;
    esac
  fi
  return 0
}

# Single quotes around a value, for a line meant to be pasted into a shell.
shell_quote() { printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"; }

# Status 0 when gh's output says GitHub answered 401 (an expired or revoked token), and
# only that: it holds one of gh's own lines for it (gh 2.104: `gh api` ends the JSON body
# with `}gh: Bad credentials (HTTP 401)`, `gh attestation verify` says
# `Error: HTTP 401: Bad credentials (https://...)`; the status at the end of the line or
# followed by ": "), and no other line that says an error (`gh:` or `Error:`; a verification
# that failed is refused, whatever else was said). A number that begins with 401 is not
# one. Colours and carriage returns are not part of the text.
is_http_401() { _t=$(printf '%s\n' "$1" | tr -d '\r' | sed "s/$(printf '\033')\[[0-9;]*[A-Za-z]//g"); _own='(^|[]}]) *(gh: .*\(HTTP 401\)|Error: (.*: )?HTTP 401(: .*)?)$'; printf '%s\n' "$_t" | grep -Eq "$_own" && ! { printf '%s\n' "$_t" | grep -E '(^|[]}]) *(gh:|Error:)' | grep -Evq "$_own"; }; }

# The build attestation of a downloaded file (see "What is checked" at the
# top): that this repository's release workflow built it, from this version's
# tag, at the commit that tag names, which is on main, on a runner of
# GitHub's. `gh api` reads the tag and whether its commit is on main;
# `gh attestation verify` asks GitHub for the attestations of the file's
# SHA-256 and checks their Sigstore signatures. Ends the script, with nothing
# installed, when any of that does not hold; says so and goes on when the
# check cannot be made (no gh, or gh not signed in: its status 4), unless one
# was required. $2 is the file's SHA-256. Uses $tag,
# $repo and $attestation.
check_attestation() {
  _file=$1
  _sum=$2
  _name=${_file##*/}
  if [ "$attestation" = off ]; then
    say "  build attestation: not checked (turned off); SHA256SUMS alone vouches for this download."
    return 0
  fi
  _why=""
  if ! command -v gh >/dev/null 2>&1; then
    _why="the GitHub CLI (gh) is not installed"
  elif ! gh attestation verify --help 2>/dev/null | grep -q -- '--source-digest'; then
    _why="this gh is too old to check one (it has no 'gh attestation verify --source-digest')"
  else
    # The tag itself (refs/tags/TAG: a branch of that name is not asked about), and the
    # commit it names. A signed or annotated tag is an object of its own, which names it.
    _status=0
    _ref=$(gh api "repos/$repo/git/ref/tags/$tag" --jq '.object.type + " " + .object.sha' 2>&1) || _status=$?
    if [ "$_status" = 0 ] && [ "${_ref%% *}" = tag ]; then
      _ref=$(gh api "repos/$repo/git/tags/${_ref#* }" --jq '.object.type + " " + .object.sha' 2>&1) || _status=$?
    fi
    # An expired or revoked token (GH_TOKEN or GITHUB_TOKEN in the environment) is answered
    # with 401 and gh's status 1, not 4: the same as not signed in.
    if [ "$_status" != 0 ] && is_http_401 "$_ref"; then
      _status=4
    fi
    if [ "$_status" = 4 ]; then
      _why="gh is not signed in, or its token is no longer good (gh auth login, then run this again)"
    else
      _refused="Nothing was installed. (If GitHub could not be reached, try again; --no-attestation installs on SHA256SUMS alone.)"
      _commit=${_ref#* }
      if [ "$_status" != 0 ] || [ "${_ref%% *}" != commit ] ||
         ! printf '%s\n' "$_commit" | grep -Eqx '[0-9a-f]{40}'; then
        printf '%s\n' "$_ref" | sed 's/^/  gh: /' >&2
        die "REFUSED: could not read $repo's tag $tag, which $_name should have been built from. $_refused"
      fi
      # base...head: "behind" or "identical" says main holds the commit; "ahead" or
      # "diverged", that the tag is of a commit that is not on main. A 401 here (the token
      # went bad since the tag was read) is not signed in, like the first one.
      _on=$(gh api "repos/$repo/compare/main...$_commit" --jq .status 2>&1) || _status=$?
      if [ "$_status" != 0 ] && is_http_401 "$_on"; then
        _status=4
        _why="gh is not signed in, or its token is no longer good (gh auth login, then run this again)"
      elif [ "$_status" != 0 ]; then
        printf '%s\n' "$_on" | sed 's/^/  gh: /' >&2
        die "REFUSED: could not find whether $repo's tag $tag is on main. $_refused"
      fi
    fi
    if [ "$_status" != 4 ]; then
      case "$_on" in
        identical|behind) ;;
        *) die "REFUSED: $repo's tag $tag ($_commit) is not on main ($_on): a release is built from main. Nothing was installed." ;;
      esac
      _out=$(gh attestation verify "$_file" --repo "$repo" \
        --signer-workflow "$repo/.github/workflows/release.yml" \
        --source-ref "refs/tags/$tag" --source-digest "$_commit" \
        --deny-self-hosted-runners 2>&1) || _status=$?
      if [ "$_status" != 0 ] && [ "$_status" != 4 ] && is_http_401 "$_out"; then
        _status=4
      fi
      case "$_status" in
        0)
          say "  build attestation ok: signed for a run of $repo's release workflow, on a runner of"
          say "  GitHub's, at the tag $tag (commit $_commit, which is on main)."
          say "  That is where this file was built, as GitHub and Sigstore say; it is not a check of the source."
          return 0 ;;
        4) _why="gh is not signed in, or its token is no longer good (gh auth login, then run this again)" ;;
        *)
          printf '%s\n' "$_out" | sed 's/^/  gh: /' >&2
          die "REFUSED: $_name has no build attestation that passes: nothing shows that $repo's release workflow built it at $tag ($_commit). $_refused" ;;
      esac
    fi
  fi
  if [ "$attestation" = require ]; then
    die "the build attestation of $_name could not be checked: $_why. Nothing was installed (--require-attestation)."
  fi
  say "  build attestation: NOT checked: $_why."
  say "  The checksum shows the download is whole, not who built it: this release on GitHub is trusted as it is."
  return 0
}

# The whole script is this function, called on the last line, so that a
# download cut short (`curl ... | sh`) runs nothing.
main() {
while [ "$#" -gt 0 ]; do
  case "$1" in
    --version) [ "$#" -ge 2 ] || die "--version needs a value"; version="$2"; shift 2 ;;
    --version=*) version="${1#*=}"; shift ;;
    --prefix) [ "$#" -ge 2 ] || die "--prefix needs a value"; prefix="$2"; shift 2 ;;
    --prefix=*) prefix="${1#*=}"; shift ;;
    --require-attestation) attestation=require; shift ;;
    --no-attestation) attestation=off; shift ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown option '$1' (try --help)" ;;
  esac
done

case "$attestation" in
  auto|require|off) ;;
  *) die "ANYWAY_CONTROL_ATTESTATION is auto, require or off (got '$attestation')" ;;
esac
version="${version#v}"
if [ -n "$version" ] && ! valid_version "$version"; then
  die "'$version' is not a version (want e.g. 0.1.0-beta.13)"
fi

if [ -z "$prefix" ]; then
  [ -n "${HOME:-}" ] || die "HOME is not set; give --prefix"
  prefix="$HOME/.local"
fi
case "$prefix" in
  /*) ;;
  *) prefix="$(pwd)/${prefix#./}" ;;
esac
bindir="$prefix/bin"
docdir="$prefix/share/doc/anyway-control"

# Status 0 when the system's C library is musl (Alpine): its dynamic loader, or
# ldd saying so.
is_musl() {
  for _l in /lib/ld-musl-*.so.1; do
    [ -e "$_l" ] && return 0
  done
  ldd --version 2>&1 | grep -qi musl
}

# --- What machine this is ---------------------------------------------------

os=$(uname -s)
arch=$(uname -m)
case "$os" in
  Linux)
    case "$arch" in
      x86_64|amd64) arch=x86_64 ;;
      aarch64|arm64) arch=aarch64 ;;
      *) die "no prebuilt programs for Linux on '$arch' (x86_64 and aarch64 only); $build_hint" ;;
    esac
    # A 64-bit kernel can run a 32-bit system (Raspberry Pi OS 32-bit does).
    if [ "$(getconf LONG_BIT 2>/dev/null || echo 64)" = 32 ]; then
      die "this is a 32-bit system on a 64-bit kernel; the prebuilt programs are 64-bit only. $build_hint"
    fi
    # glibc 2.35 or later gets the `-gnu` programs; a musl system (Alpine) the static `-musl`
    # ones, which need no library. A system that answers for glibc is glibc, whatever else is
    # installed (musl's loader can be there for cross builds).
    glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null || true)
    case "$glibc" in
      "glibc "*)
        glibc=${glibc#glibc }
        g_major=${glibc%%.*}; g_rest=${glibc#*.}; g_minor=${g_rest%%.*}
        m_major=${min_glibc%%.*}; m_minor=${min_glibc#*.}
        case "$g_major$g_minor" in
          *[!0-9]*|"") die "could not read the glibc version ('$glibc')" ;;
        esac
        if [ "$g_major" -lt "$m_major" ] || { [ "$g_major" -eq "$m_major" ] && [ "$g_minor" -lt "$m_minor" ]; }; then
          die "glibc $glibc is older than $min_glibc, which the prebuilt programs need. $build_hint"
        fi
        target="$arch-unknown-linux-gnu"
        ;;
      *)
        is_musl || die "no GNU C library found, and not musl either; the prebuilt programs need glibc $min_glibc or later, or musl. $build_hint"
        target="$arch-unknown-linux-musl"
        ;;
    esac
    ;;
  Darwin)
    # Under Rosetta, uname says x86_64 on an Apple silicon Mac.
    if [ "$arch" = x86_64 ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ]; then
      arch=arm64
    fi
    case "$arch" in
      arm64|aarch64) target="aarch64-apple-darwin" ;;
      *) die "no prebuilt programs for Intel Macs; $build_hint" ;;
    esac
    ;;
  *)
    die "no installer for '$os'. Windows: download the .zip from https://github.com/$repo/releases and unpack it"
    ;;
esac

# --- Tools --------------------------------------------------------------------

if command -v curl >/dev/null 2>&1; then
  fetch() { curl --proto '=https,file' --proto-redir '=https' --fail --silent --show-error --location --retry 3 -o "$2" "$1"; }
  fetch_stdout() { curl --proto '=https' --proto-redir '=https' --fail --silent --show-error --location --retry 3 \
    -H 'Accept: application/vnd.github+json' "$1"; }
elif command -v wget >/dev/null 2>&1; then
  # wget cannot be told to refuse a redirect to http as curl is; every URL
  # given to it must be https (checked below), and --https-only is added
  # where this wget has it (GNU wget; not BusyBox's).
  if wget --help 2>&1 | grep -q -- '--https-only'; then wget_https="--https-only"; else wget_https=""; fi
  # shellcheck disable=SC2086
  fetch() { wget --quiet $wget_https -O "$2" "$1"; }
  # shellcheck disable=SC2086
  fetch_stdout() { wget --quiet $wget_https --header='Accept: application/vnd.github+json' -O - "$1"; }
  case "$releases" in
    https://*) ;;
    *) die "with wget, ANYWAY_CONTROL_RELEASES_URL must be an https:// URL (got '$releases'); file:// needs curl" ;;
  esac
else
  die "needs curl or wget"
fi
case "$releases" in
  https://*|file://*) ;;
  *) die "ANYWAY_CONTROL_RELEASES_URL must be an https:// or file:// URL (got '$releases')" ;;
esac

if command -v sha256sum >/dev/null 2>&1; then
  sha256() { sha256sum "$1" | cut -d' ' -f1; }
elif command -v shasum >/dev/null 2>&1; then
  sha256() { shasum -a 256 "$1" | cut -d' ' -f1; }
else
  die "needs sha256sum or shasum"
fi
command -v tar >/dev/null 2>&1 || die "needs tar"

# --- Which release --------------------------------------------------------

if [ -z "$version" ]; then
  # The newest release with a build for this target. GitHub's
  # releases/latest leaves out pre-releases, and every release so far is
  # one, so the list is read instead (newest first). Each download URL is
  # .../releases/download/v<version>/anyway-control-<version>-<target>.tar.gz.
  list=$(fetch_stdout "$api") || die "could not read the list of releases from $api"
  url=$(printf '%s\n' "$list" | tr ',' '\n' \
    | sed -n 's|.*"browser_download_url" *: *"\([^"]*/anyway-control-[^"/]*-'"$target"'\.tar\.gz\)".*|\1|p' \
    | head -n 1)
  [ -n "$url" ] || die "no release has a build for $target yet; $build_hint"
  file=${url##*/}
  version=${file#anyway-control-}
  version=${version%-"$target".tar.gz}
  valid_version "$version" || die "the release list gave '$version', which is not a version"
fi

tag="v$version"
archive="anyway-control-$version-$target.tar.gz"
base="$releases/$tag"

# --- Download and check ------------------------------------------------------

tmp=$(mktemp -d 2>/dev/null || mktemp -d -t anyway-install) || die "could not make a temporary folder"
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' HUP INT TERM

say "Anyway Control $version for $target"
say "  from $base/"
fetch "$base/SHA256SUMS" "$tmp/SHA256SUMS" || die "could not download $base/SHA256SUMS (is $version a release with binaries?)"
fetch "$base/$archive" "$tmp/$archive" || die "could not download $base/$archive"

want=$(awk -v f="$archive" '$2 == f || $2 == "*" f { print $1; exit }' "$tmp/SHA256SUMS")
[ -n "$want" ] || die "SHA256SUMS has no line for $archive"
got=$(sha256 "$tmp/$archive")
if [ "$got" != "$want" ]; then
  die "checksum mismatch for $archive: got $got, SHA256SUMS says $want. Nothing was installed."
fi
say "  checksum ok: $got"
check_attestation "$tmp/$archive" "$got"

(cd "$tmp" && tar -xzf "$archive") || die "could not unpack $archive"
src="$tmp/anyway-control-$version-$target"
for p in $programs; do
  [ -f "$src/$p" ] || die "$archive does not hold anyway-control-$version-$target/$p"
done

# --- Install -------------------------------------------------------------------

mkdir -p "$bindir" 2>/dev/null || die "could not create $bindir; give a --prefix you can write to"
[ -w "$bindir" ] || die "$bindir is not writable by $(id -un 2>/dev/null || echo you); give a --prefix you can write to (this script never runs sudo)"
# Nothing is changed until all three are ready: a program's name that is a folder is refused,
# then each is copied beside the old one under a temporary name (the trap removes what is left
# of them if the script ends first), and only then are all three renamed over the old ones. A
# running copy is not disturbed, and a failed copy leaves the old ones in place.
for p in $programs; do
  [ ! -d "$bindir/$p" ] || die "$bindir/$p is a folder; remove or move it. Nothing was installed."
done
cleanup() {
  rm -rf "$tmp"
  # Whole paths: the prefix may have a space in it.
  for _s in $programs; do rm -f "$bindir/.$_s.new.$$"; done
}
trap cleanup EXIT
for p in $programs; do
  new="$bindir/.$p.new.$$"
  cp "$src/$p" "$new" || die "could not write into $bindir. Nothing was installed."
  chmod 755 "$new" || die "could not make $new executable. Nothing was installed."
done
for p in $programs; do
  mv -f "$bindir/.$p.new.$$" "$bindir/$p" || die "could not replace $bindir/$p"
done

docs_ok=no
if mkdir -p "$docdir" 2>/dev/null; then
  docs_ok=yes
  for f in LICENSE README.md CHANGELOG.md COMMERCIAL.md TRADEMARKS.md THIRD-PARTY-NOTICES.txt; do
    if [ -f "$src/$f" ]; then cp "$src/$f" "$docdir/$f" || docs_ok=no; fi
  done
fi

for p in $programs; do
  say "Installed $bindir/$p"
done
if [ "$docs_ok" = yes ]; then
  say "  licence and notices: $docdir/"
else
  say "  (could not copy the licence and notices into $docdir; they are in the archive)"
fi
for p in $programs; do
  "$bindir/$p" --version 2>/dev/null || say "  (note: $bindir/$p --version did not run here)"
done

case ":${PATH:-}:" in
  *":$bindir:"*) ;;
  *)
    say ""
    say "$bindir is not on your PATH. Add it, for example in ~/.profile:"
    say "  export PATH=$(shell_quote "$bindir"):\"\$PATH\""
    ;;
esac

if [ "$os" = Darwin ]; then
  say ""
  if codesign -dvv "$bindir/anyway-control" 2>&1 | grep -q '^Authority=Developer ID Application'; then
    say "macOS: these programs are signed with a Developer ID."
  else
    say "macOS: these programs are not signed with a Developer ID."
    say "Downloaded by this script they are not quarantined and run as they are."
  fi
fi
}

main "$@"
