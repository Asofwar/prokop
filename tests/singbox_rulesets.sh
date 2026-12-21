#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RULESETS_MODULE=singbox/rulesets
PROKOP_LIB="$ROOT_DIR/rust/src/router"
CONSTANTS_MODULE=core/constants

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

assert_eq() {
  local expected="$1"
  local actual="$2"
  local label="$3"

  [ "$actual" = "$expected" ] || fail "$label: expected '$expected', got '$actual'"
}

assert_eq srs \
  "$("$PROKOP_RUST_CORE" router-v1 "$RULESETS_MODULE" "$PROKOP_LIB" file-extension 'https://example.com/path/rule.srs?token=1#x')" \
  "ruleset file extension"
"$PROKOP_RUST_CORE" router-v1 "$RULESETS_MODULE" "$PROKOP_LIB" is-community youtube >/dev/null ||
  fail "youtube should be a community ruleset"
if "$PROKOP_RUST_CORE" router-v1 "$RULESETS_MODULE" "$PROKOP_LIB" is-community unknown_service >/dev/null 2>&1; then
  fail "unknown service should not be a community ruleset"
fi
assert_eq domains \
  "$("$PROKOP_RUST_CORE" router-v1 "$RULESETS_MODULE" "$PROKOP_LIB" kind-from-reference-hint 'https://example.com/geosite-custom.srs')" \
  "domain ruleset hint"
assert_eq subnets \
  "$("$PROKOP_RUST_CORE" router-v1 "$RULESETS_MODULE" "$PROKOP_LIB" kind-from-reference-hint '/tmp/geoip-cidr.json')" \
  "subnet ruleset hint"
assert_eq subnets \
  "$("$PROKOP_RUST_CORE" router-v1 "$RULESETS_MODULE" "$PROKOP_LIB" kind-from-reference-hint 'https://raw.githubusercontent.com/Greeg0ry/b4geoip-forkop/main/srs/valve.srs')" \
  "b4geoip ruleset hint"
assert_eq unknown \
  "$("$PROKOP_RUST_CORE" router-v1 "$RULESETS_MODULE" "$PROKOP_LIB" kind-from-reference-hint '/tmp/custom.srs')" \
  "unknown ruleset hint"
assert_eq source \
  "$("$PROKOP_RUST_CORE" router-v1 "$RULESETS_MODULE" "$PROKOP_LIB" remote-format 'https://example.com/rules.json')" \
  "json remote ruleset format"
assert_eq binary \
  "$("$PROKOP_RUST_CORE" router-v1 "$RULESETS_MODULE" "$PROKOP_LIB" remote-format 'https://example.com/rules.srs')" \
  "srs remote ruleset format"
assert_eq binary \
  "$("$PROKOP_RUST_CORE" router-v1 "$RULESETS_MODULE" "$PROKOP_LIB" remote-format 'https://example.com/rules.unknown')" \
  "unknown remote ruleset format"
assert_eq 'http://mirror.example/forkop/lists/rulesets/community/youtube.srs' \
  "$(SRS_MAIN_URL='http://mirror.example/forkop/lists/rulesets/community' "$PROKOP_RUST_CORE" router-v1 "$RULESETS_MODULE" "$PROKOP_LIB" community-url youtube)" \
  "mirrored community ruleset URL"
assert_eq 'http://mirror.example/forkop/lists/rulesets/github.srs' \
  "$(SRS_GITHUB_URL='http://mirror.example/forkop/lists/rulesets/github.srs' "$PROKOP_RUST_CORE" router-v1 "$RULESETS_MODULE" "$PROKOP_LIB" community-url github)" \
  "mirrored GitHub ruleset URL"
assert_eq 'https://github.com/itdoginfo/allow-domains/releases/latest/download' \
  "$(PROKOP_MIRROR_BASE_URL='http://mirror.example' "$PROKOP_RUST_CORE" router-v1 "$CONSTANTS_MODULE" "$PROKOP_LIB" get SRS_FALLBACK_MAIN_URL)" \
  "community ruleset fallback URL"
assert_eq 'https://github.com/zxc-rv/ad-filter/releases/latest/download/adlist.srs' \
  "$(PROKOP_MIRROR_BASE_URL='http://mirror.example' "$PROKOP_RUST_CORE" router-v1 "$CONSTANTS_MODULE" "$PROKOP_LIB" get SRS_FALLBACK_ADS_HAGEZI_PRO_URL)" \
  "adblock ruleset fallback URL"

[ "$("$PROKOP_RUST_CORE" router-v1 singbox/rulesets "$PROKOP_LIB" kind-from-reference-hint geoip)" = subnets ] || fail "geoip kind"

printf 'singbox rulesets checks passed\n'
