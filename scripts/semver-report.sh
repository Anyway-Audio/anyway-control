#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore

# Runs `cargo semver-checks` on each published library crate against its
# latest version on crates.io, and says what it finds. Until 1.0 any release
# may break the API, but never silently: a breaking change found in a
# frozen crate BLOCKS (exit 1) unless CHANGELOG.md says so, in its
# "## Unreleased" section (or the section of the version this tree is being
# released as), on a line that names the crate in backquotes and
# carries the word "Breaking" (the form every such entry has had:
# "- `anyway-control-net`, **Breaking:** ..."). The tool reports that a
# break exists, not that the entry describes it: the reviewer reads that.
# A break in a frozen crate blocks only when both its version in this tree
# and the baseline's are beta or later. It exits 1 whenever a check could
# not run (no tool, a failed build, no crates.io), so "could not run" never
# looks like "nothing found". See CONTRIBUTING.md, "Semver checks".
#
# Frozen crates (the `frozen` list below): every crate checked, but
# anyway-control-nmos, which is reported only while its API is being built.
# At 1.0 the acknowledgement goes away: a break then needs a new major
# version.
# Checked: every crate below, anyway-control-net with its tokio-tungstenite
# types exempt. anyway-control-nmos's first version on crates.io,
# 0.1.0-beta.1, is its first baseline. A crate
# that is not on crates.io yet
# (its first release) has no baseline: it is skipped with a notice, not a failure
# (see published_yet). Not checked: anyway-control-cli and anyway-control-gen (not
# published), and the `test-support` features (no stability promise).
#
# Needs cargo-semver-checks on the PATH (CI installs a pinned version: see
# .github/workflows/ci.yml) and network access to crates.io.

set -uo pipefail
frozen=" anyway-control-model anyway-control-ocp1 anyway-control-device anyway-control-client anyway-control-net anyway-control-web anyway-control-discovery anyway-control-face "
changelog=${SEMVER_CHANGELOG:-CHANGELOG.md}
root=$(git rev-parse --show-toplevel 2>/dev/null || pwd)
cd "$root"

summary=${GITHUB_STEP_SUMMARY:-/dev/null}
broken=()
failed=()
blocked=()

# --release-type minor: the versions are pre-releases, between which
# Cargo's rules allow any change, so left to itself the tool would skip
# every lint. Declaring the release a minor one runs exactly the lints
# whose change needs a new major version: the breaking ones.
is_alpha() { case $1 in *-alpha*) return 0 ;; *) return 1 ;; esac; }

# The version of $1 in this tree (the end of `cargo pkgid`'s answer:
# ...#X.Y.Z, or ...#name@X.Y.Z).
tree_version() {
  local id
  id=$(cargo pkgid -p "$1" 2>/dev/null) || return 1
  id=${id##*#}
  printf '%s\n' "${id##*@}"
}

# Whether CHANGELOG.md lists a break in crate $1: a line that names the
# crate in backquotes and says "Breaking", in the "## Unreleased" section
# or, when $2 (this tree's version) is given, in that version's section
# (the release being prepared: its heading starts "## $2 "). Returns 0 for
# yes.
acknowledged() {
  awk -v version="$2" '
    /^## / { on = ($0 ~ /^## Unreleased/) || (version != "" && index($0, "## " version " ") == 1) }
    on' "$changelog" 2>/dev/null |
    grep -F -- "\`$1\`" | grep -q 'Breaking'
}

# Whether a breaking change in crate $1, found against baseline version
# $2 (empty if unknown), blocks. Returns 0 for yes.
blocks() {
  case $frozen in *" $1 "*) ;; *) return 1 ;; esac
  local mine release=""
  mine=$(tree_version "$1") || mine=""
  # A tree whose version is already published is not a release in
  # preparation: only "## Unreleased" counts then.
  [ -n "$mine" ] && [ "$mine" != "$2" ] && release=$mine
  acknowledged "$1" "$release" && return 1
  is_alpha "$mine" && return 1
  # Cannot tell: block (fail closed) rather than wave a break through.
  { [ -z "$mine" ] || [ -z "$2" ]; } && return 0
  is_alpha "$2" && return 1
  return 0
}

# Whether crate $1 exists on crates.io: 0 yes, 1 no (HTTP 404), 2 cannot tell
# (any other answer, or no network). A new crate has no baseline version to
# compare with, and cargo semver-checks fails on it.
published_yet() {
  local code
  code=$(curl -s -o /dev/null -w '%{http_code}' -A 'anyway-semver-report' \
    "https://crates.io/api/v1/crates/$1") || return 2
  case $code in 200) return 0 ;; 404) return 1 ;; *) return 2 ;; esac
}

check_if_published() { # $1 = crate, rest = arguments for check
  local crate=$1 rc
  published_yet "$crate"
  rc=$?
  if [ "$rc" = 1 ]; then
    echo "semver-report: $crate is not on crates.io yet: no baseline, skipped"
    echo "::notice title=semver-checks::$crate is new (not on crates.io yet): no baseline to check against"
    return 0
  fi
  # 0: published. 2: cannot tell; run the check, which then reports a failure
  # to run if there is really no baseline.
  check "$@"
}

check() { # $1 = crate, rest = arguments for cargo semver-checks
  local crate=$1 out status baseline
  shift
  out=$(mktemp)
  echo "::group::$crate $*"
  cargo semver-checks --package "$crate" --release-type minor "$@" 2>&1 | tee "$out"
  status=${PIPESTATUS[0]}
  echo "::endgroup::"
  if [ "$status" = 0 ]; then
    echo "semver-report: $crate $*: no breaking change found"
  elif grep -q 'semver requires new major version' "$out"; then
    # The baseline's version, from the tool's line "Parsing NAME vX.Y.Z
    # (baseline)", with the colour codes taken out first. If the line is
    # not found, a frozen crate's break blocks (see blocks).
    baseline=$(sed 's/\x1b\[[0-9;]*m//g' "$out" |
      sed -n 's/^ *Parsing [^ ]* v\([^ ]*\) (baseline.*/\1/p' | head -n 1)
    broken+=("$crate")
    if blocks "$crate" "$baseline"; then
      blocked+=("$crate")
      echo "::error title=semver-checks::$crate: breaking changes against its last published version, $baseline, that CHANGELOG.md does not list: add a line naming \`$crate\` and marked Breaking under \"## Unreleased\" (see the log)"
    else
      echo "::warning title=semver-checks::$crate: breaking changes against its last published version (see the log)"
    fi
    grep -E '^--- failure ' "$out" | sed "s/^--- failure \(.*\) ---$/semver-report: $crate: \1/"
  else
    failed+=("$crate")
    echo "::warning title=semver-checks::$crate: the check could not run (see the log)"
  fi
  rm -f "$out"
}

# With the features a user gets.
check anyway-control-model --default-features
check anyway-control-ocp1 --default-features
check anyway-control-device --default-features --features std
check anyway-control-client --default-features --features std
check anyway-control-net --default-features --features controller,device,websocket,web
check anyway-control-web --default-features
check_if_published anyway-control-discovery --default-features --features net,server,server-web
check_if_published anyway-control-nmos --default-features
check_if_published anyway-control-face --default-features --features std,engine

{
  echo "## Semver report"
  echo
  if [ ${#broken[@]} -eq 0 ] && [ ${#failed[@]} -eq 0 ]; then
    echo "No breaking change found against the last published versions."
  fi
  if [ ${#broken[@]} -gt 0 ]; then
    echo "Breaking changes in: ${broken[*]}. Each must be listed in"
    echo "CHANGELOG.md, marked \"Breaking\"."
  fi
  if [ ${#failed[@]} -gt 0 ]; then
    echo "Could not run for: ${failed[*]} (see the log)."
  fi
  if [ ${#blocked[@]} -gt 0 ]; then
    echo
    echo "BLOCKING: ${blocked[*]}: a breaking change that CHANGELOG.md's"
    echo "\"## Unreleased\" section does not list (a line naming the crate in"
    echo "backquotes, marked \"Breaking\")."
  elif [ ${#broken[@]} -gt 0 ]; then
    echo
    echo "Not blocking: each is listed under \"## Unreleased\" in CHANGELOG.md,"
    echo "marked \"Breaking\", or is in a crate that is reported only."
  fi
} | tee -a "$summary"

# A check that could not run fails, whatever the crate.
if [ ${#failed[@]} -gt 0 ]; then
  echo "::error title=semver-checks::could not run for: ${failed[*]}"
  exit 1
fi
if [ ${#blocked[@]} -gt 0 ]; then
  echo "::error title=semver-checks::breaking changes CHANGELOG.md does not list, in: ${blocked[*]}"
  exit 1
fi
exit 0
