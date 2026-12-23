#!/usr/bin/env bash
# core/constants: the fork's release channel by default, and an opt-in
# dependency mirror (a set PROKOP_MIRROR_BASE_URL wins, even when empty; then
# UCI; empty means none; no built-in default host).
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROKOP_LIB="$ROOT_DIR/rust/src/router"
CONSTANTS_MODULE=core/constants

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

# constant NAME [VAR=value...]: the constant with only the given overrides.
constant() {
  local name="$1"
  shift
  env -u PROKOP_MIRROR_BASE_URL -u PROKOP_RELEASE_REPO -u PROKOP_RELEASE_BASE_URL \
    -u GITHUB_RAW_URL -u SRS_MAIN_URL "$@" "$PROKOP_RUST_CORE" router-v1 "$CONSTANTS_MODULE" "$PROKOP_LIB" get "$name"
}

assert_eq() {
  [ "$2" = "$1" ] || fail "$3: expected '$1', got '$2'"
}

assert_eq 'Asofwar/prokop' "$(constant PROKOP_RELEASE_REPO)" "fork release repository"
assert_eq '' "$(constant PROKOP_RELEASE_BASE_URL)" "fork release channel"
assert_eq 'owner/repo' "$(constant PROKOP_RELEASE_REPO PROKOP_RELEASE_REPO=owner/repo)" "release repository override"

assert_eq '' "$(constant PROKOP_MIRROR_BASE_URL PROKOP_MIRROR_BASE_URL=)" "an empty environment mirror"
assert_eq 'https://raw.githubusercontent.com/itdoginfo/allow-domains/main' \
  "$(constant GITHUB_RAW_URL PROKOP_MIRROR_BASE_URL=)" "lists without a mirror"
assert_eq 'https://github.com/itdoginfo/allow-domains/releases/latest/download' \
  "$(constant SRS_MAIN_URL PROKOP_MIRROR_BASE_URL=)" "community rule sets without a mirror"
assert_eq 'https://own-mirror.example' \
  "$(constant PROKOP_MIRROR_BASE_URL PROKOP_MIRROR_BASE_URL=https://own-mirror.example//)" "trailing slashes"
assert_eq 'https://own-mirror.example/forkop/lists/allow-domains' \
  "$(constant GITHUB_RAW_URL PROKOP_MIRROR_BASE_URL=https://own-mirror.example/)" "lists through an opted-in mirror"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export PROKOP_UCI_STATE_FILE="$work/state"
printf '%s\n' 'prokop.settings=settings' 'prokop.settings.mirror_base_url=https://uci.example/' >"$work/state"
assert_eq 'https://uci.example' "$(constant PROKOP_MIRROR_BASE_URL)" "mirror from UCI"
assert_eq '' "$(constant PROKOP_MIRROR_BASE_URL PROKOP_MIRROR_BASE_URL=)" "explicit override of UCI"

printf 'fork mirror constants checks passed\n'
