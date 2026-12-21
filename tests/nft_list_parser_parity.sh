#!/usr/bin/env bash
# nft/apply parses the text lists of a rule with the parser of
# config/rule, the one the validator and the sing-box rules use: the
# subnets nft puts into a rule's sets are the subnets sing-box expects for
# that rule (UC-182).
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROKOP_LIB="$ROOT_DIR/rust/src/router"
NFT_APPLY=nft/apply
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT
export PROKOP_NFT_SUBNET_CACHE_DIR="$WORK_DIR/nft-subnet-cache"

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

# Separators, comments, CRLF, blanks, IPv6 and values that are not subnets.
text=$'198.51.100.7, 203.0.113.0/24 # office\r\n2001:db8::7 // v6\n\n  not-an-ip 198.51.100.300\n192.0.2.1,,192.0.2.0/30 2001:db8:1::/48\n# 192.0.2.99\nexample.com'

# The subnets the rule parser accepts, all and by family.
expected_all='198.51.100.7,203.0.113.0/24,2001:db8::7,192.0.2.1,192.0.2.0/30,2001:db8:1::/48'
expected_v4='198.51.100.7,203.0.113.0/24,192.0.2.1,192.0.2.0/30'
expected_v6='2001:db8::7,2001:db8:1::/48'
expected_comma='198.51.100.7,203.0.113.0/24,2001:db8::7,not-an-ip 198.51.100.300,192.0.2.1,192.0.2.0/30 2001:db8:1::/48,example.com'

# The CSV modes of nft/apply.
[ "$("$PROKOP_RUST_CORE" router-v1 "$NFT_APPLY" "$PROKOP_LIB" domain-subnet-text-csv "$text" subnets)" = "$expected_all" ] ||
  fail "domain-subnet-text-csv differs from the rule parser"
[ "$("$PROKOP_RUST_CORE" router-v1 "$NFT_APPLY" "$PROKOP_LIB" text-list-to-csv "$text" comma)" = "$expected_comma" ] ||
  fail "text-list-to-csv differs from the rule parser"

# The elements nft/apply adds to the rule's sets.
TEXT="$text" node -e '
process.stdout.write([JSON.stringify({
  section: [{
    ".name": "parity",
    ".type": "section",
    enabled: "1",
    action: "connection",
    ip_cidr_text_mode: "1",
    ip_cidr_text: process.env["TEXT"]
  }]
}), "\n"].join(""));
' -- >"$WORK_DIR/fixture.json"
batch="$WORK_DIR/batch.nft"
: >"$batch"
PROKOP_NFT_BATCH_FILE="$batch" "$PROKOP_RUST_CORE" router-v1 "$NFT_APPLY" "$PROKOP_LIB" nft-populate-runtime-sets-fixture \
  "$WORK_DIR/fixture.json" 1 "" ProkopTable prokop_subnets prokop_ports prokop_ip_ports prokop_interfaces localv4 0x00100000 ||
  fail "populating the rule's sets failed"
grep -Fqx "add element inet ProkopTable prokop_rule_parity_subnets { $expected_v4 }" "$batch" ||
  fail "the IPv4 set of the rule differs from the rule parser: $(cat "$batch")"
grep -Fqx "add element inet ProkopTable prokop_rule_parity_subnets6 { $expected_v6 }" "$batch" ||
  fail "the IPv6 set of the rule differs from the rule parser: $(cat "$batch")"

printf 'nft list parser parity checks passed\n'
