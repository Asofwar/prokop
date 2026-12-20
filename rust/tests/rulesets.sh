#!/usr/bin/env bash
# Compare both nft output files and the matcher summary at the ucode boundary.
set -euo pipefail
cd "$(dirname "$0")/../.."
export CORE TRACE
CORE=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$CORE"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
TRACE="$tmp/trace"
lib="$PWD/prokop/files/usr/lib"
input="$tmp/rules 'with spaces'.json"
cat >"$tmp/worker" <<'SH'
#!/bin/sh
# Exercise the standalone v1 protocol of a pre-router worker.
[ "$1" != router-v1 ] || exit 2
"$CORE" "$@"
rc=$?
echo "$1:$rc" >>"$TRACE"
exit "$rc"
SH
chmod +x "$tmp/worker"

check() {
    local status=$1 mode variant
    for mode in bypass capture; do
        : >"$TRACE"
        for variant in old new router; do
            export PROKOP_RUST_CORE=off
            if [[ $variant == new ]]; then export PROKOP_RUST_CORE="$tmp/worker"; fi
            if [[ $variant == router ]]; then export PROKOP_RUST_CORE="$CORE"; fi
            ucode -L "$lib" "$lib/routing/rulesets.uc" extract-ip-cidr-nft \
                "$input" "$tmp/$variant.u" "$tmp/$variant.s" "${2:-[]}" "${3:-[]}" "$mode"
        done
        cmp "$tmp/old.u" "$tmp/new.u"
        cmp "$tmp/old.u" "$tmp/router.u"
        cmp "$tmp/old.s" "$tmp/new.s"
        cmp "$tmp/old.s" "$tmp/router.s"
        [[ $(cat "$TRACE") == "$status" ]] || { echo "expected $status for $mode, got $(cat "$TRACE")" >&2; exit 1; }
    done
}
cat >"$tmp/info.uc" <<'UC'
let s = require("routing.rulesets").ruleset_info(ARGV[0]);
print(s.rules, "/", s.domains, "/", s.addresses);
UC
info() {
    local worker result
    : >"$TRACE"
    for worker in off "$tmp/worker"; do
        result=$(PROKOP_RUST_CORE="$worker" ucode -L "$lib" "$tmp/info.uc" "$input")
        [[ $result == "$1" ]] || { echo "expected $1, got $result" >&2; exit 1; }
    done
    [[ $(cat "$TRACE") == "$2" ]]
}

cat >"$input" <<'JSON'
{"version":3,"rules":[
  {"ip_cidr":["10.0.0.0/8","2001:DB8::/32","10.0.0.0/8"],"port_range":[":10","11-15","65533:","12-13"],"port":[16,"00020"]},
  {"type":"logical","mode":"and","rules":[
    {"ip_cidr":" 192.0.2.6 "},{"port_range":["8:8080"]},{"port":[443,8443]}]},
  {"type":"logical","mode":"and","rules":[{"ip_cidr":"192.0.2.7"},{"port":80},{"port_range":"81-82"}]},
  {"type":"logical","mode":"or","rules":[
    {"ip_cidr":"192.0.2.1","source_ip_cidr":"192.0.2.2"},{"ip_cidr":"192.0.2.3","invert":true},
    {"ip_cidr":"192.0.2.4","process_name":"client"},{"ip_cidr":"192.0.2.5","domain_regex":"test"}]},
  {"type":"logical","mode":"and","rules":[{"ip_cidr":"192.0.2.8"},
    {"type":"logical","mode":"or","rules":[{"port":[1,2,3]},{"port_range":"3-7"}]}]},
  {"ip_cidr":["192.0.2.9"],"port":[]},{"ip_cidr":["192.0.2.10"],"port":[-1,0,65536,"invalid","2:1"]},
  {"ip_cidr":"192.0.2.11","network":"tcp"},{"ip_cidr":"192.0.2.12","invert":false},
  {"ip_cidr":"192.0.2.13","port_range":":"},{"ip_cidr":"192.0.2.14","port_range":"10-12"},
  {"ip_cidr":"192.0.2.15","port":["8080","80","443"]}
]}
JSON
check nft-v1:0
check nft-v1:0 '[443,8443,65535]' '[":3","9:14","80:90"]'
info true/true/true info-v1:0
echo '{"rules":[{"rules":[{"source_ip_cidr":"::1","domain":[],"domain_suffix":""}]}]}' >"$input"
info true/false/true info-v1:0
echo '{"rules":[{"domain_keyword":"x","ip_cidr":[]}]}' >"$input"
info true/true/false info-v1:0
echo '{"rules":[]}' >"$input"
info false/false/false info-v1:0
echo '{"rules":[{"ip_cidr":"::ffff:192.0.2.5"}]}' >"$input"
check nft-v1:0
echo '{"rules":[' >"$input"
check nft-v1:3
info false/false/false info-v1:3

# Malformed/truncated replies cannot replace either file with partial data.
cat >"$tmp/worker" <<'SH'
#!/bin/sh
# Exercise the standalone v1 protocol of a pre-router worker.
[ "$1" != router-v1 ] || exit 2
echo called >>"$TRACE"
echo '{"version":1,"kind":"nft","mode":"bypass","unscoped":"wrong\n","unscoped_bytes":8,"scoped":"","scoped_bytes":0}'
SH
echo '{"rules":[{"ip_cidr":["192.0.2.100"]},{"ip_cidr":"192.0.2.101","port":[443]}]}' >"$input"
check called
info true/false/true called
echo 'Rust/ucode rule sets: PASS'
