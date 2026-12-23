#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROKOP_LIB="$ROOT_DIR/rust/src/router"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT
fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }

# sing-box 1.14 refuses to use an address rule-set as a DNS query filter: the
# addresses only exist once the answer is known, so such a set has to be
# evaluated against the response. Below 1.14 there is no response matching at
# all, so both kinds must collapse back into the single query rule this fork
# has always emitted - that backward compatibility is the point of the test.
for name in discord telegram cloudflare meta twitter roblox; do
  [ "$("$PROKOP_RUST_CORE" router-v1 singbox/rulesets "$PROKOP_LIB" community-kind "$name")" = mixed ] || fail "$name must be mixed"
done
for name in russia_inside youtube porn news anime; do
  [ "$("$PROKOP_RUST_CORE" router-v1 singbox/rulesets "$PROKOP_LIB" community-kind "$name")" = domains ] || fail "$name must contain domains only"
done
[ "$("$PROKOP_RUST_CORE" router-v1 singbox/rulesets "$PROKOP_LIB" community-kind not-a-list)" = unknown ] || fail "unknown list"
echo 'DNS ruleset kinds: OK'
