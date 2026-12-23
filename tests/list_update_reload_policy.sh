#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
RELOAD_MODULE=service/reload
STATE_MODULE=service/state
PROKOP_LIB="${PROKOP_TEST_LIB:-$ROOT_DIR/rust/src/router}"
WORK_DIR="$(mktemp -d)"

cleanup() {
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}


cat >"$WORK_DIR/base.json" <<'JSON'
{"section":[{".name":"alpha","enabled":"1","action":"connection","ports":"80","excluded_source_ip_cidr":["192.0.2.1/32"],"source_network_interfaces":["br-lan"],"remote_domain_lists":["https://lists.test/a.lst"]},{".name":"beta","enabled":"1","action":"block","community_lists":["telegram"]}]}
JSON
cat >"$WORK_DIR/local.json" <<'JSON'
{"section":[{".name":"alpha","enabled":"1","action":"block","ports":"443","excluded_source_ip_cidr":["192.0.2.2/32"],"source_network_interfaces":["guest"],"remote_domain_lists":["https://lists.test/a.lst"]},{".name":"beta","enabled":"1","action":"block","community_lists":["telegram"]}]}
JSON
cat >"$WORK_DIR/source.json" <<'JSON'
{"section":[{".name":"alpha","enabled":"1","action":"connection","ports":"80","remote_domain_lists":["https://lists.test/b.lst"]},{".name":"beta","enabled":"1","action":"block","community_lists":["telegram"]}]}
JSON
cat >"$WORK_DIR/reordered.json" <<'JSON'
{"section":[{".name":"beta","enabled":"1","action":"block","community_lists":["telegram"]},{".name":"alpha","enabled":"1","action":"connection","ports":"80","excluded_source_ip_cidr":["192.0.2.1/32"],"source_network_interfaces":["br-lan"],"remote_domain_lists":["https://lists.test/a.lst"]}]}
JSON

list_signature() {
  "$PROKOP_RUST_CORE" router-v1 "$STATE_MODULE" "$PROKOP_LIB" list-update-signature-fixture "$1"
}

base_signature="$(list_signature "$WORK_DIR/base.json")"
[ "$base_signature" = "$(list_signature "$WORK_DIR/local.json")" ] ||
  fail "local routing conditions changed the list source signature"
[ "$base_signature" = "$(list_signature "$WORK_DIR/reordered.json")" ] ||
  fail "section ordering changed the list source signature"
[ "$base_signature" != "$(list_signature "$WORK_DIR/source.json")" ] ||
  fail "a changed list URL did not change the list source signature"

plan_output="$("$PROKOP_RUST_CORE" router-v1 "$RELOAD_MODULE" /usr/lib/prokop plan \
  svc dns sb nft-old zq zr z2q z2r br list cron 1 sections \
  svc dns sb nft-new zq zr z2q z2r br list cron sections 0 \
  0 0 1 1 0)"
printf '%s\n' "$plan_output" | awk -F '\t' '$1 == "needs_nft_rebuild" && $2 == "1" { found = 1 } END { exit found ? 0 : 1 }' ||
  fail "local nft change did not request an nft rebuild"
printf '%s\n' "$plan_output" | awk -F '\t' '$1 == "needs_list_update" && $2 == "1" { found = 1 } END { exit found ? 0 : 1 }' ||
  fail "local nft change did not request restoration of downloaded subnet sets"

# Every independent upstream participates in the signature.
for key in community_lists remote_domain_lists remote_subnet_lists rule_set rule_set_with_subnets domain_ip_lists; do
  jq --arg key "$key" '.section[0][$key]=["https://other.test/changed.srs"]' "$WORK_DIR/base.json" >"$WORK_DIR/other.json"
  [ "$base_signature" != "$(list_signature "$WORK_DIR/other.json")" ] || fail "$key missing from list signature"
done
printf 'list reload policy checks passed\n'
