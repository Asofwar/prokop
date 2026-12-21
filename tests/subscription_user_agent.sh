#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CACHE_MODULE=subscription/cache
PROKOP_LIB="$ROOT_DIR/rust/src/router"
WORK_DIR="$(mktemp -d)"

cleanup() {
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

assert_file() {
  local path="$1"
  local expected="$2"
  local actual

  actual="$(cat "$path")"
  [ "$actual" = "$expected" ] || fail "expected candidates '$expected', got '$actual'"
}

default_ua="sing-box/1.12.0"
prokop_ua="Happ/1.1.0"
default_candidates="$(printf '%s\n%s' \
  "$prokop_ua" \
  "$default_ua")"
preferred_candidates="$default_candidates"

cache_worker() {
  PROKOP_VERSION=1.1.0 "$PROKOP_RUST_CORE" router-v1 "$CACHE_MODULE" "$PROKOP_LIB" "$@"
}

cache_worker write-user-agent-candidates "$WORK_DIR/default.txt" "" "" "$default_ua"
assert_file "$WORK_DIR/default.txt" "$default_candidates"

cache_worker write-user-agent-candidates "$WORK_DIR/preferred.txt" "" Mihomo "$default_ua"
assert_file "$WORK_DIR/preferred.txt" "$preferred_candidates"

cache_worker write-user-agent-candidates "$WORK_DIR/unsupported-preferred.txt" "" Hiddify "$default_ua"
assert_file "$WORK_DIR/unsupported-preferred.txt" "$default_candidates"

cache_worker write-user-agent-candidates "$WORK_DIR/custom.txt" "Custom/1.0" Hiddify "$default_ua"
assert_file "$WORK_DIR/custom.txt" "Custom/1.0"

cache_worker user-agent-matches-config "" "$default_ua" "$default_ua" >/dev/null ||
  fail "default UA should match automatic config"
if cache_worker user-agent-matches-config "" Mihomo "$default_ua" >/dev/null 2>&1; then
  fail "removed fallback UA should not match automatic config"
fi
cache_worker user-agent-matches-config "" Happ/2.8.0 "$default_ua" >/dev/null ||
  fail "legacy Happ compatibility UA should keep existing caches usable"
cache_worker user-agent-matches-config "" Happ/1.0.9 "$default_ua" >/dev/null ||
  fail "automatic UA of an earlier Prokop version should keep the cache usable after an upgrade"
cache_worker user-agent-matches-config "" sing-box/1.11.4 "$default_ua" >/dev/null ||
  fail "automatic UA of an earlier sing-box version should keep the cache usable after a core update"
if cache_worker user-agent-matches-config "" "Happ/1.0.9 extra" "$default_ua" >/dev/null 2>&1; then
  fail "a Happ UA with extra text is not an automatic profile"
fi
if cache_worker user-agent-matches-config "Custom/1.0" Happ/1.0.9 "$default_ua" >/dev/null 2>&1; then
  fail "configured UA should reject an earlier automatic cached UA"
fi
# Earlier automatic profiles keep a cache usable but are never sent again.
cache_worker write-user-agent-candidates "$WORK_DIR/old-preferred.txt" "" Happ/1.0.9 "$default_ua"
assert_file "$WORK_DIR/old-preferred.txt" "$default_candidates"
if cache_worker user-agent-matches-config "" "Unknown" "$default_ua" >/dev/null 2>&1; then
  fail "unknown cached UA should not match automatic config"
fi
cache_worker user-agent-matches-config "Custom/1.0" "Custom/1.0" "$default_ua" >/dev/null ||
  fail "configured UA should match exact cached UA"
if cache_worker user-agent-matches-config "Custom/1.0" Hiddify "$default_ua" >/dev/null 2>&1; then
  fail "configured UA should reject fallback cached UA"
fi

printf 'subscription user-agent checks passed\n'
