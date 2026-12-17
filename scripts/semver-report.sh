#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore

# Runs `cargo semver-checks` on each published library crate against its
# latest version on crates.io, and says what it finds. It is a report (exit
# 0 whatever breaking change is found) except for the frozen crates, which
# BLOCK (exit 1) when both the crate's version in this tree and the
# baseline's (the latest on crates.io) are beta or later: not an alpha,
# between which any change is allowed, so the first beta (whose baseline is
# an alpha) is a report too. It exits 1 whenever a check could not run (no
# tool, a failed build, no crates.io), and for a frozen crate at beta whose
# baseline version cannot be read from the tool's output, so "could not
# run" never looks like "nothing found". See CONTRIBUTING.md, "Semver
# checks".
#
# Frozen crates (gate M-B-09's proposal; edit the list to change it):
#   anyway-control-model, anyway-control-ocp1, anyway-control-device, anyway-control-client
# Reported only: anyway-control-net (its tokio-tungstenite types are exempt) and
# anyway-control-web. Not checked: anyway-control-discovery, anyway-control-cli and anyway-control-gen (not
# published), and the `test-support` features (no stability promise).
#
# Needs cargo-semver-checks on the PATH (CI installs a pinned version: see
# .github/workflows/ci.yml) and network access to crates.io.

set -uo pipefail
frozen=" anyway-control-model anyway-control-ocp1 anyway-control-device anyway-control-client "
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

# Whether a breaking change in crate $1, found against baseline version
# $2 (empty if unknown), blocks. Returns 0 for yes.
blocks() {
  case $frozen in *" $1 "*) ;; *) return 1 ;; esac
  local mine
  mine=$(tree_version "$1") || mine=""
  is_alpha "$mine" && return 1
  # Cannot tell: block (fail closed) rather than wave a break through.
  { [ -z "$mine" ] || [ -z "$2" ]; } && return 0
  is_alpha "$2" && return 1
  return 0
}

# The rename from aes70-* (transition). Until a crate has a release under
# its new name on crates.io, its baseline is the latest release of the old
# crate, with [package] name rewritten to the new name: cargo-semver-checks
# finds the baseline package by the current package's name, and takes the
# library name from the manifest (the package name and, as cargo package
# writes it into the tarball, the [lib] name), so the rewrite is enough for a crate that
# depends on no renamed sibling (--baseline-root; --baseline-rev does not
# work across a rename). A crate that depends on renamed siblings still
# resolves the old sibling names from crates.io, so the types it re-exports
# have other paths in the baseline: a break reported for that reason is a
# false one, which is why this report does not block while the baseline is
# an alpha. Delete this map, and old_baseline, after the first release of
# the new names; check() then asks crates.io for the new name itself.
declare -A old_name=(
  [anyway-control-model]=aes70-model
  [anyway-control-ocp1]=aes70-ocp1
  [anyway-control-device]=aes70-device
  [anyway-control-client]=aes70-controller
  [anyway-control-net]=aes70-net
  [anyway-control-web]=aes70-web
)
baseline_dirs=()
trap 'rm -rf "${baseline_dirs[@]}"' EXIT

# Whether crate $1 has a release on crates.io.
on_crates_io() {
  curl -fsS -o /dev/null -A "anyway-control-ci semver-report" "https://crates.io/api/v1/crates/$1" 2>/dev/null
}

# Prints the directory of the renamed baseline of crate $1 (old name $2).
old_baseline() {
  local crate=$1 old=$2 version dir
  version=$(curl -fsS -A "anyway-control-ci semver-report" "https://crates.io/api/v1/crates/$old" |
    python3 -c 'import json,sys; print(json.load(sys.stdin)["crate"]["max_version"])') || return 1
  dir=$(mktemp -d) || return 1
  baseline_dirs+=("$dir")
  curl -fsSL -A "anyway-control-ci semver-report" "https://crates.io/api/v1/crates/$old/$version/download" |
    tar -xz -C "$dir" --strip-components=1 || return 1
  grep -q "^name = \"$old\"\$" "$dir/Cargo.toml" || return 1
  # The package name, and the library name that cargo package writes out
  # in full (name = "aes70_model").
  sed -i -e "s/^name = \"$old\"\$/name = \"$crate\"/" \
    -e "s/^name = \"${old//-/_}\"\$/name = \"${crate//-/_}\"/" "$dir/Cargo.toml"
  printf '%s\n' "$dir"
}

check() { # $1 = crate, rest = arguments for cargo semver-checks
  local crate=$1 out status baseline root
  shift
  if [ -n "${old_name[$crate]:-}" ] && ! on_crates_io "$crate"; then
    if root=$(old_baseline "$crate" "${old_name[$crate]}"); then
      set -- "$@" --baseline-root "$root"
    else
      echo "::warning title=semver-checks::$crate: no baseline (not on crates.io under its new name, and the old crate ${old_name[$crate]} could not be prepared)"
    fi
  fi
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
      echo "::error title=semver-checks::$crate: breaking changes against its last published version, $baseline, which a frozen crate may not make (see the log)"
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

{
  echo "## Semver report"
  echo
  if [ ${#broken[@]} -eq 0 ] && [ ${#failed[@]} -eq 0 ]; then
    echo "No breaking change found against the last published versions."
  fi
  if [ ${#broken[@]} -gt 0 ]; then
    echo "Breaking changes in: ${broken[*]}. Each must be marked \"Breaking\""
    echo "in the README's change list."
  fi
  if [ ${#failed[@]} -gt 0 ]; then
    echo "Could not run for: ${failed[*]} (see the log)."
  fi
  if [ ${#blocked[@]} -gt 0 ]; then
    echo
    echo "BLOCKING: ${blocked[*]} (frozen, and beta or later on both sides)."
  else
    echo
    echo "Not blocking: only the frozen crates block (${frozen}), and only"
    echo "when neither their version nor their baseline's is an alpha."
  fi
} | tee -a "$summary"

# A check that could not run fails, whatever the crate.
if [ ${#failed[@]} -gt 0 ]; then
  echo "::error title=semver-checks::could not run for: ${failed[*]}"
  exit 1
fi
if [ ${#blocked[@]} -gt 0 ]; then
  echo "::error title=semver-checks::breaking changes in frozen crates: ${blocked[*]}"
  exit 1
fi
exit 0
