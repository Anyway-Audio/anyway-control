#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore

# Runs `cargo semver-checks` on each published library crate against its
# latest version on crates.io, and says what it finds. Until 1.0 any release
# may break the API, but never silently: a breaking change found in a
# frozen crate BLOCKS (exit 1) unless CHANGELOG.md lists it, in its
# "## Unreleased" section (or the section of the version this tree is being
# released as): each item the tool names as broken (an enum, a function, a
# field's struct or the field) must stand in backquotes on a line that also
# names the crate in backquotes and carries the word "Breaking" (the form
# every such entry has had: "- `anyway-control-net`, **Breaking:**
# `ServerBuilder::start` ..."). So one Breaking entry does not open the gate
# for the rest of its crate: a break found later needs its own. The tool
# checks that each broken item is named, not that the entry describes the
# break truly: the reviewer reads that.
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

# The items cargo-semver-checks names as broken in its output (file $1),
# one a line: of each line under a "Failed in:", the path after the kind
# word ("enum Pdu in /...", "field Limits.x in /...", "function a::b,
# previously in file ..."), or the first word when the line starts with the
# path.
broken_items() {
  sed 's/\x1b\[[0-9;]*m//g' "$1" | awk '
    BEGIN {
      n = split("enum struct union trait function method variant field type const static macro module feature attribute impl associated", k, " ")
      for (i = 1; i <= n; i++) kind[k[i]] = 1
    }
    /^Failed in:/ { on = 1; next }
    on && /^[[:space:]]*$/ { on = 0 }
    on {
      m = split($0, w, " ")
      i = 1
      while (i < m && (w[i] in kind)) i++
      item = w[i]
      sub(/[,:;]+$/, "", item)
      if (item != "") print item
    }' | sort -u
}

# The words CHANGELOG.md puts in backquotes on the lines that list a break
# in crate $1: lines that name the crate in backquotes and say "Breaking",
# in the "## Unreleased" section or, when $2 (this tree's version) is
# given, in that version's section (the release being prepared: its heading
# starts "## $2 "). One a line.
listed_words() {
  awk -v version="$2" '
    /^## / { on = ($0 ~ /^## Unreleased/) || (version != "" && index($0, "## " version " ") == 1) }
    on' "$changelog" 2>/dev/null |
    grep -F -- "\`$1\`" | grep 'Breaking' |
    grep -o '`[^`]*`' | tr -c 'A-Za-z0-9_\n' '\n' | grep -v '^$' | sort -u
}

# The broken items of crate $1 (from the tool's output, file $3) that
# CHANGELOG.md does not name: an item is named when its own name, or for a
# member (Type::member, Type.member) its type's, is one of listed_words.
# Prints them; prints "(none could be read from the tool's output)" when the
# output names no item, so that a break is never waved through unread.
unlisted() {
  local items words item last parent
  items=$(broken_items "$3")
  if [ -z "$items" ]; then
    echo "(none could be read from the tool's output)"
    return
  fi
  words=$(listed_words "$1" "$2")
  while IFS= read -r item; do
    last=${item##*[:.]}
    parent=${item%[:.]*}
    parent=${parent%:}
    parent=${parent##*[:.]}
    if printf '%s\n' "$words" | grep -qxF -- "$last"; then continue; fi
    if [ "$parent" != "$item" ] && printf '%s\n' "$words" | grep -qxF -- "$parent"; then continue; fi
    printf '%s\n' "$item"
  done <<<"$items"
}

# Whether CHANGELOG.md lists every break found in crate $1 (version section
# $2, tool output $3). Returns 0 for yes.
acknowledged() {
  [ -z "$(unlisted "$1" "$2" "$3")" ]
}

# The version section of CHANGELOG.md, beside "## Unreleased", that may
# list the breaks of crate $1 found against baseline $2: this tree's
# version when it is not yet published (a release in preparation), else
# none.
release_of() {
  local mine
  mine=$(tree_version "$1") || mine=""
  [ -n "$mine" ] && [ "$mine" != "$2" ] && printf '%s\n' "$mine"
  return 0
}

# Whether a breaking change in crate $1, found against baseline version
# $2 (empty if unknown) with the tool's output in file $3, blocks. Returns
# 0 for yes.
blocks() {
  case $frozen in *" $1 "*) ;; *) return 1 ;; esac
  local mine
  mine=$(tree_version "$1") || mine=""
  # A tree whose version is already published is not a release in
  # preparation: only "## Unreleased" counts then.
  acknowledged "$1" "$(release_of "$1" "$2")" "$3" && return 1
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
  local crate=$1 out status baseline missing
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
    if blocks "$crate" "$baseline" "$out"; then
      blocked+=("$crate")
      missing=$(unlisted "$crate" "$(release_of "$crate" "$baseline")" "$out" | tr '\n' ' ')
      echo "::error title=semver-checks::$crate: breaking changes against its last published version, $baseline, that CHANGELOG.md does not list: ${missing}: for each, a line under \"## Unreleased\" that names \`$crate\` and the item in backquotes and is marked Breaking (see the log)"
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
# The module registry is the part of the crate that a program runs (the
# program anyway-nmos-registry), and the one the default features leave out.
# Features the last published version does not have (is12, is12-net,
# controller) add to the API and cannot break it, so they are not named here.
check_if_published anyway-control-nmos --default-features --features registry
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
    echo "\"## Unreleased\" section does not list (for each broken item, a line"
    echo "naming the crate and the item in backquotes, marked \"Breaking\")."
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
