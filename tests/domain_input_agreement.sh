#!/bin/sh
set -eu
# FE-4 and A10: the router and the page give a domain the same verdict.
#   - A domain copied with an invisible character (zero-width space, soft
#     hyphen, BOM) is refused: kept as it is it would never match, and the
#     traffic it should route would go direct.
#   - A top-level label may hold digits with a letter (.i2p), as on the page;
#     an all-digit one is an address, never a domain. Punycode top-level
#     labels (xn--p1ai) are domains too.
# validateDomain.ts holds the page's side (vitest).
ROOT="$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)"
LIB="$ROOT/rust/src/router"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT HUP INT TERM
fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }

node -e 'console.log(JSON.stringify(["\u200byoutube.com","exam\u00adple.com","example.com\ufeff","you\u2060tube.com","сайт.рф","example.i2p","youtube.com"].map(value=>({value}))))' >"$WORK/input"
"$PROKOP_RUST_CORE" router-v1 tests/fixtures "$LIB" batch domain "$WORK/input" >"$WORK/output"
node -e 'require("node:assert/strict").deepEqual(JSON.parse(require("fs").readFileSync(process.argv[1])),[null,null,null,null,"xn--80aswg.xn--p1ai","example.i2p","youtube.com"])' "$WORK/output"
trace() { PROKOP_LIB="$LIB" "$PROKOP_RUST_CORE" router-v1 diagnostics/route_trace "$LIB" fixture "$1" '' TCP 443 '' '' >/dev/null 2>&1; }
trace example.i2p || fail "route trace refuses a digit in the top-level label"
trace xn--80aswg.xn--p1ai || fail "route trace refuses a punycode top-level label"
! trace example.123 || fail "route trace takes an all-digit top-level label for a domain"


echo "domain_input_agreement: OK"
