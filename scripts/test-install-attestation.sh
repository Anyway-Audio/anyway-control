#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-or-later
# Copyright (C) 2026 Chase Fiore

# Tests scripts/install.sh's check of the build attestation (docs/verifying-downloads.md)
# with a stand-in `gh` first on PATH, which answers as told and writes down what it was asked:
# no network, no GitHub account, nothing built. Against a release folder made here (a stand-in
# command in each archive, with SHA256SUMS), installed into a temporary prefix with a
# temporary HOME: nothing of the machine's own is touched.
#
# Usage: sh scripts/test-install-attestation.sh
# Runs where install.sh does (Linux x86-64 or arm64, or macOS on Apple silicon).
# release.yml's job "install.sh on ..." runs it on each.

set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d 2>/dev/null || mktemp -d -t install-attestation)
trap 'rm -rf "$work"' EXIT
fail() { echo "test-install-attestation: FAILED: $*" >&2; exit 1; }

# A release folder: every archive install.sh may pick, each with a stand-in program.
make_release() {
  _version=$1
  _dir="$work/releases/v$_version"
  mkdir -p "$_dir"
  for _t in x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu aarch64-apple-darwin; do
    _name="anyway-control-$_version-$_t"
    mkdir -p "$work/pack/$_name"
    for _p in anyway-control anyway-nmos-control anyway-nmos-registry; do
      printf '#!/bin/sh\necho "%s %s"\n' "$_p" "$_version" >"$work/pack/$_name/$_p"
      chmod 755 "$work/pack/$_name/$_p"
    done
    echo licence >"$work/pack/$_name/LICENSE"
    (cd "$work/pack" && tar -czf "$_dir/$_name.tar.gz" "$_name")
  done
  if command -v sha256sum >/dev/null 2>&1; then
    (cd "$_dir" && sha256sum anyway-control-* >SHA256SUMS)
  else
    (cd "$_dir" && shasum -a 256 anyway-control-* >SHA256SUMS)
  fi
}

# The stand-in gh. `gh attestation verify --help` names --source-digest unless GH_FAKE_OLD
# is set. Every other call is written to $GH_FAKE_LOG, one argument a line. `gh api` ends with
# status $GH_FAKE_API_STATUS; else the tag is said to name $GH_FAKE_REF ("commit SHA", or
# "tag SHA" for an annotated tag, whose object then names "commit $GH_FAKE_SHA"), and that
# commit to be $GH_FAKE_ON main ("behind": on it). A verify ends with status $GH_FAKE_STATUS.
mkdir -p "$work/bin" "$work/home"
cat >"$work/bin/gh" <<'GH'
#!/bin/sh
case " $* " in
  *" --help "*) [ -n "${GH_FAKE_OLD:-}" ] || echo "      --source-digest string"; exit 0 ;;
esac
printf '%s\n' "$@" >>"$GH_FAKE_LOG"
case "$1 $2" in
  "api repos/"*)
    [ "${GH_FAKE_API_STATUS:-0}" = 0 ] || { echo "${GH_FAKE_API_MSG:-stand-in gh api, status $GH_FAKE_API_STATUS}" >&2; exit "$GH_FAKE_API_STATUS"; }
    case "$2" in
      */git/ref/tags/*) echo "$GH_FAKE_REF" ;;
      */git/tags/*) echo "commit $GH_FAKE_SHA" ;;
      */compare/main...*)
        [ "${GH_FAKE_COMPARE_STATUS:-0}" = 0 ] || { echo "${GH_FAKE_COMPARE_MSG:-stand-in gh compare}" >&2; exit "$GH_FAKE_COMPARE_STATUS"; }
        echo "${GH_FAKE_ON:-behind}" ;;
      *) echo "stand-in gh: unexpected api call $2" >&2; exit 1 ;;
    esac
    exit 0 ;;
esac
[ "${GH_FAKE_STATUS:-0}" = 0 ] || echo "${GH_FAKE_VERIFY_MSG:-Error: stand-in gh, status $GH_FAKE_STATUS}" >&2
exit "${GH_FAKE_STATUS:-0}"
GH
chmod 755 "$work/bin/gh"
log="$work/gh.log"
sha=0123456789abcdef0123456789abcdef01234567
tagobj=fedcba9876543210fedcba9876543210fedcba98

# run NAME VERSION [install.sh options]: installs into $work/prefix-NAME; its output is in
# $work/out-NAME and its status in $status.
run() {
  _n=$1 _v=$2
  shift 2
  rm -f "$log"
  status=0
  HOME="$work/home" PATH="$work/bin:$PATH" GH_FAKE_LOG="$log" GH_FAKE_SHA="$sha" GH_FAKE_REF="${ref:-commit $sha}" \
    ANYWAY_CONTROL_RELEASES_URL="file://$work/releases" \
    sh "$here/install.sh" --version "$_v" --prefix "$work/prefix-$_n" "$@" \
    >"$work/out-$_n" 2>&1 || status=$?
}
# Before each run that sets a variable for itself: none of an earlier run's is left. A shell
# may keep what is written before a function's name after the function returns, and hand it
# to what runs next (macOS's /bin/sh does), so `X=1 run a` then `run b` would give b X too.
# What gh 2.104.0 prints for an expired token (a made-up token against api.github.com):
# `gh api` ends the JSON body with its line, with nothing between; `gh attestation verify`
# says `Error: HTTP 401: ...`, and under a terminal also a line that says what failed.
real_api_401=$(printf '{\r\n  "message": "Bad credentials",\r\n  "documentation_url": "https://docs.github.com/rest",\r\n  "status": "401"\r\n}gh: Bad credentials (HTTP 401)\n')
real_verify_401=$(printf 'Loaded digest sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855 for file:///tmp/f\n\033[0;31m\342\234\227 Loading attestations from GitHub API failed\033[0m\n\nError: HTTP 401: Bad credentials (https://api.github.com/repos/o/r/attestations/sha256:e3b0?per_page=30)')
clean() { unset GH_FAKE_COMPARE_STATUS GH_FAKE_COMPARE_MSG GH_FAKE_VERIFY_MSG GH_FAKE_API_MSG GH_FAKE_STATUS GH_FAKE_API_STATUS GH_FAKE_OLD GH_FAKE_ON ANYWAY_CONTROL_ATTESTATION ref; }
installed() { [ -x "$work/prefix-$1/bin/anyway-control" ] && [ -x "$work/prefix-$1/bin/anyway-nmos-registry" ]; }
said() { grep -q -- "$2" "$work/out-$1" || { cat "$work/out-$1"; fail "$1: did not say '$2'"; }; }

make_release 9.9.9

# 1. An attestation that passes: installed, and gh was asked for this repository, its release
#    workflow, this version's tag and GitHub's runners.
clean; GH_FAKE_STATUS=0 run ok 9.9.9
[ "$status" = 0 ] || { cat "$work/out-ok"; fail "ok: install.sh failed"; }
installed ok || fail "ok: not installed"
said ok "build attestation ok"
for want in attestation verify --repo Anyway-Audio/anyway-control --signer-workflow \
            Anyway-Audio/anyway-control/.github/workflows/release.yml --source-ref refs/tags/v9.9.9 \
            --source-digest "$sha" --deny-self-hosted-runners; do
  grep -q -x -- "$want" "$log" || { cat "$log"; fail "ok: gh was not given '$want'"; }
done
grep -q -- 'anyway-control-9\.9\.9-.*\.tar\.gz$' "$log" || fail "ok: gh was not given the archive"

grep -q -x -- "repos/Anyway-Audio/anyway-control/git/ref/tags/v9.9.9" "$log" || fail "ok: the tag was not read as refs/tags/v9.9.9"
grep -q -x -- "repos/Anyway-Audio/anyway-control/compare/main...$sha" "$log" || fail "ok: gh was not asked whether the tag's commit is on main"
said ok "commit $sha, which is on main"

# 2. No attestation that passes: refused, nothing installed.
clean; GH_FAKE_STATUS=1 run refused 9.9.9
[ "$status" != 0 ] || fail "refused: install.sh went on without an attestation"
installed refused && fail "refused: installed all the same"
said refused "REFUSED"
said refused "Nothing was installed"

# 3. gh not signed in (its status 4): said, and installed on the checksum; required: not.
clean; GH_FAKE_API_STATUS=4 run signedout 9.9.9
[ "$status" = 0 ] || { cat "$work/out-signedout"; fail "signedout: install.sh failed"; }
installed signedout || fail "signedout: not installed"
said signedout "NOT checked: gh is not signed in"
clean; GH_FAKE_API_STATUS=4 run signedout-required 9.9.9 --require-attestation
[ "$status" != 0 ] || fail "signedout-required: install.sh went on"
installed signedout-required && fail "signedout-required: installed all the same"
said signedout-required "could not be checked"

# 3b. gh holds an expired token (GH_TOKEN in the environment): GitHub answers 401 and gh ends
#     with status 1, not 4. The same as not signed in: said, installed on the checksum;
#     required: not.
clean; GH_FAKE_API_STATUS=1 GH_FAKE_API_MSG="$real_api_401" run expired 9.9.9
[ "$status" = 0 ] || { cat "$work/out-expired"; fail "expired: install.sh failed"; }
installed expired || fail "expired: not installed"
said expired "NOT checked: gh is not signed in"
clean; GH_FAKE_API_STATUS=1 GH_FAKE_API_MSG="$real_api_401" run expired-required 9.9.9 --require-attestation
[ "$status" != 0 ] || fail "expired-required: install.sh went on"
installed expired-required && fail "expired-required: installed all the same"
said expired-required "could not be checked"
# A 404 or another failure is still a refusal (the tag cannot be read).
clean; GH_FAKE_API_STATUS=1 GH_FAKE_API_MSG="gh: Not Found (HTTP 404)" run notfound 9.9.9
[ "$status" != 0 ] || fail "notfound: install.sh went on"
said notfound "could not read"

# 3c. The token goes bad later in the same script: the tag was read, then GitHub answers the
#     compare, or the verify, with 401. The same as 3b, not a refusal of the release.
for _step in compare verify; do
  clean
  if [ "$_step" = compare ]; then
    GH_FAKE_COMPARE_STATUS=1 GH_FAKE_COMPARE_MSG="$real_api_401" run "late-$_step" 9.9.9
  else
    GH_FAKE_STATUS=1 GH_FAKE_VERIFY_MSG="$real_verify_401" run "late-$_step" 9.9.9
  fi
  [ "$status" = 0 ] || { cat "$work/out-late-$_step"; fail "late-$_step: install.sh failed"; }
  installed "late-$_step" || fail "late-$_step: not installed"
  said "late-$_step" "NOT checked: gh is not signed in"
  clean
  if [ "$_step" = compare ]; then
    GH_FAKE_COMPARE_STATUS=1 GH_FAKE_COMPARE_MSG="$real_api_401" run "late-$_step-req" 9.9.9 --require-attestation
  else
    GH_FAKE_STATUS=1 GH_FAKE_VERIFY_MSG="$real_verify_401" run "late-$_step-req" 9.9.9 --require-attestation
  fi
  [ "$status" != 0 ] || fail "late-$_step-req: install.sh went on"
  installed "late-$_step-req" && fail "late-$_step-req: installed all the same"
  said "late-$_step-req" "could not be checked"
done
# A 404 at the compare is still a refusal.
clean; GH_FAKE_COMPARE_STATUS=1 GH_FAKE_COMPARE_MSG="gh: Not Found (HTTP 404)" run late-404 9.9.9
[ "$status" != 0 ] || fail "late-404: install.sh went on"
said late-404 "could not find whether"
# Only gh's own 401 line counts: not a number that begins with 401, and not a 401 beside an
# error of the verification itself (a release that fails the check is refused, whatever else
# was said).
clean; GH_FAKE_STATUS=1 GH_FAKE_VERIFY_MSG="Error: bundle of HTTP 4010 bytes" run late-4010 9.9.9
[ "$status" != 0 ] || fail "late-4010: install.sh went on"
installed late-4010 && fail "late-4010: installed all the same"
said late-4010 "has no build attestation that passes"
clean; GH_FAKE_STATUS=1 GH_FAKE_VERIFY_MSG="warning: registry said HTTP 401
Error: expected SourceRepositoryRef to be refs/tags/v9.9.9, got refs/heads/x" run late-both 9.9.9
[ "$status" != 0 ] || fail "late-both: install.sh went on"
installed late-both && fail "late-both: installed all the same"
said late-both "has no build attestation that passes"
clean; GH_FAKE_STATUS=1 GH_FAKE_VERIFY_MSG="$real_verify_401
Error: expected SourceRepositoryRef to be refs/tags/v9.9.9, got refs/heads/x" run late-401-and-error 9.9.9
[ "$status" != 0 ] || fail "late-401-and-error: install.sh went on"
installed late-401-and-error && fail "late-401-and-error: installed all the same"
clean; GH_FAKE_STATUS=1 GH_FAKE_VERIFY_MSG="HTTP 403: rate limit exceeded" run late-403 9.9.9
[ "$status" != 0 ] || fail "late-403: install.sh went on"
clean; GH_FAKE_COMPARE_STATUS=1 GH_FAKE_COMPARE_MSG="gh: Bad credentials (HTTP 4010)" run late-c4010 9.9.9
[ "$status" != 0 ] || fail "late-c4010: install.sh went on"

# 4. A gh too old to check: said, installed; required: not.
clean; GH_FAKE_OLD=1 GH_FAKE_STATUS=1 run old 9.9.9
[ "$status" = 0 ] || { cat "$work/out-old"; fail "old: install.sh failed"; }
said old "NOT checked: this gh is too old"
[ ! -e "$log" ] || fail "old: gh was asked to verify"
clean; GH_FAKE_OLD=1 ANYWAY_CONTROL_ATTESTATION=require run old-required 9.9.9
[ "$status" != 0 ] || fail "old-required: install.sh went on"
installed old-required && fail "old-required: installed all the same"

# 5. Turned off: gh is not asked, installed, and said.
clean; GH_FAKE_STATUS=1 run off 9.9.9 --no-attestation
[ "$status" = 0 ] || { cat "$work/out-off"; fail "off: install.sh failed"; }
installed off || fail "off: not installed"
[ ! -e "$log" ] || fail "off: gh was asked"
said off "not checked (turned off)"

# 7. An unknown setting is refused before anything is downloaded.
clean; ANYWAY_CONTROL_ATTESTATION=maybe run setting 9.9.9
[ "$status" != 0 ] || fail "setting: ANYWAY_CONTROL_ATTESTATION=maybe was taken"
said setting "auto, require or off"

# 8. The tag's commit is not on main: refused before the attestation is asked for.
clean; GH_FAKE_ON=diverged run offmain 9.9.9
[ "$status" != 0 ] || fail "offmain: installed from a tag that is not on main"
installed offmain && fail "offmain: installed all the same"
said offmain "is not on main"
if grep -q -x -- verify "$log"; then fail "offmain: the attestation was asked for"; fi

# 9. The tag cannot be read (there is none): refused.
clean; GH_FAKE_API_STATUS=1 run notag 9.9.9
[ "$status" != 0 ] || fail "notag: installed without a tag"
installed notag && fail "notag: installed all the same"
said notag "REFUSED: could not read"

# 10. A signed or annotated tag: the commit its object names is the one checked. A tag that
#     names no commit is refused.
clean; ref="tag $tagobj" run annotated 9.9.9
[ "$status" = 0 ] || { cat "$work/out-annotated"; fail "annotated: install.sh failed"; }
grep -q -x -- "repos/Anyway-Audio/anyway-control/git/tags/$tagobj" "$log" || fail "annotated: the tag object was not read"
grep -q -x -- "$sha" "$log" || fail "annotated: the attestation was not asked for the commit"
clean; ref="tree $sha" run notcommit 9.9.9
[ "$status" != 0 ] || fail "notcommit: installed from a tag that names no commit"
installed notcommit && fail "notcommit: installed all the same"

# 11. All three or none. A program's name that is a folder in the bin folder: refused before
#     anything is copied. A copy that fails for the third program (an unreadable file in the
#     archive; not tried as root, which reads it): none of the three is replaced, the old ones
#     stay, and no temporary file is left.
mkdir -p "$work/prefix-dir/bin/anyway-nmos-registry"
clean; run dir 9.9.9 --no-attestation
[ "$status" != 0 ] || fail "dir: installed over a folder"
said dir "is a folder"
[ ! -e "$work/prefix-dir/bin/anyway-control" ] || fail "dir: a program was installed all the same"
if [ "$(id -u)" != 0 ]; then
  make_release 9.9.8
  _d="$work/releases/v9.9.8"
  for _f in "$_d"/anyway-control-9.9.8-*.tar.gz; do
    python3 -I - "$_f" <<'PY'
import sys, tarfile, io
path = sys.argv[1]
with tarfile.open(path) as t:
    members = [(m, t.extractfile(m).read() if m.isfile() else None) for m in t.getmembers()]
with tarfile.open(path, "w:gz") as t:
    for m, data in members:
        if m.name.endswith("/anyway-nmos-registry"):
            m.mode = 0
        t.addfile(m, io.BytesIO(data) if data is not None else None)
PY
  done
  if command -v sha256sum >/dev/null 2>&1; then
    (cd "$_d" && sha256sum anyway-control-* >SHA256SUMS)
  else
    (cd "$_d" && shasum -a 256 anyway-control-* >SHA256SUMS)
  fi
  mkdir -p "$work/prefix-half way/bin"
  for _p in anyway-control anyway-nmos-control anyway-nmos-registry; do echo old >"$work/prefix-half way/bin/$_p"; done
  # The prefix has a space: a neighbour whose name is its first half stays as it was.
  echo mine >"$work/prefix-half"
  clean; run "half way" 9.9.8 --no-attestation
  [ "$status" != 0 ] || fail "half: install.sh went on with an unreadable program"
  said "half way" "Nothing was installed"
  for _p in anyway-control anyway-nmos-control anyway-nmos-registry; do
    [ "$(cat "$work/prefix-half way/bin/$_p")" = old ] || fail "half: $_p was replaced"
  done
  for _l in "$work/prefix-half way/bin"/.*.new.*; do
    [ ! -e "$_l" ] || fail "half: a temporary file was left: $_l"
  done
  [ "$(cat "$work/prefix-half")" = mine ] || fail "half: a neighbour's file was deleted"
fi

echo "test-install-attestation: ok (12 cases)"
