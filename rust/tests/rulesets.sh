#!/usr/bin/env bash
# Test both nft rule categories and the matcher summary against the file protocol.
set -euo pipefail
cd "$(dirname "$0")/../.."
CORE=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$CORE"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
lib="$tmp/lib"
mkdir "$lib"
export PROKOP_LIB="$lib"
input="$tmp/rules 'with spaces'.json"
check() {
    local mode rc ports=${2:-[]} ranges=${3:-[]}
    for mode in bypass capture; do
        "$CORE" router-v1 routing/rulesets "$lib" extract-ip-cidr-nft \
            "$input" "$tmp/u" "$tmp/s" "$ports" "$ranges" "$mode"
        rc=0
        "$CORE" nft-v1 "$mode" "$ports" "$ranges" "$input" >"$tmp/out" || rc=$?
        [[ $rc == "$1" ]]
        if ((rc));then
            test ! -s "$tmp/u" && test ! -s "$tmp/s" || exit 1
        else
            jq -j .unscoped "$tmp/out" |cmp - "$tmp/u"
            jq -j .scoped "$tmp/out" |cmp - "$tmp/s"
        fi
    done
}
info() {
    local rc=0
    "$CORE" info-v1 "$input" >"$tmp/out" || rc=$?
    [[ $rc == "$2" ]]
    if ((rc==0));then
        [[ $(jq -r '[.rules,.domains,.addresses] | join("/")' "$tmp/out") == "$1" ]]
    else
        test ! -s "$tmp/out"
    fi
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
check 0
check 0 '[443,8443,65535]' '[":3","9:14","80:90"]'
info true/true/true 0
echo '{"rules":[{"rules":[{"source_ip_cidr":"::1","domain":[],"domain_suffix":""}]}]}' >"$input"
info true/false/true 0
echo '{"rules":[{"domain_keyword":"x","ip_cidr":[]}]}' >"$input"
info true/true/false 0
echo '{"rules":[]}' >"$input"
info false/false/false 0
echo '{"rules":[{"ip_cidr":"::ffff:192.0.2.5"}]}' >"$input"
check 0
echo '{"rules":[' >"$input"
check 3
info false/false/false 3

echo 'Native rule sets: PASS'
