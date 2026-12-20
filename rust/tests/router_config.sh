#!/usr/bin/env bash
# Run validation and generation as one customer of the UCI schema.
set -euo pipefail
cd "$(dirname "$0")/../.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export PROKOP_RUST_CORE PROKOP_LIB="$PWD/prokop/files/usr/lib"
PROKOP_RUST_CORE=$(realpath "${1:-rust/target/release/prokop-core}")
export PROKOP_UCI_STATE_FILE="$tmp/uci" PROKOP_UCI_LOG_FILE="$tmp/log"
export PROKOP_CONFIG_FILE="$tmp/prokop" PROKOP_RUNTIME_STATE_DIR="$tmp/run"
export PROKOP_SNAPSHOT_DIR="$tmp/snapshots" PROKOP_SNAPSHOT_LOCK_DIR="$tmp/run/snap.lock"
export PROKOP_SNAPSHOT_HASH_DIR="$tmp/hash" PROKOP_UCI_SAVEDIR="$tmp/save"
export PROKOP_AUTOTUNE_APPLY_STATE="$tmp/apply.json" PROKOP_HISTORY_FILE="$tmp/history"
export PROKOP_PENDING_RELOAD_FILE="$tmp/run/reload.pending" PROKOP_RELOAD_LOCK_DIR="$tmp/run/reload.lock"
mkdir -p "$tmp/run" "$tmp/bin"
export PATH="$tmp/bin:$PATH"
worker() { "$PROKOP_RUST_CORE" router-v1 "$1" "$PROKOP_LIB" "${@:2}"; }
cat >"$tmp/bin/ubus" <<'SH'
#!/bin/sh
printf '%s\n' '{"interface":[{"ipv6-address":[{"address":"2001:db8:1::1"}]}]}'
SH
cat >"$tmp/bin/logger" <<'SH'
#!/bin/sh
echo "$*" >>"$PROKOP_RUNTIME_STATE_DIR/warnings"
SH
chmod +x "$tmp/bin/"*
cat >"$tmp/fixture" <<'JSON'
{"settings":{"dns_server":["1.1.1.1"],"bootstrap_dns_server":["1.1.1.1"],"yacd_secret_key":"fixture"},
 "section":[{".name":"main","action":"connection","selector_proxy_links":["socks5://192.0.2.1:1080#A","socks5://192.0.2.2:1080#B"],"domain_suffix":["example.test"]}],
 "urltest":[{".name":"g1",".type":"urltest","section":"main","name":"group","check_interval":"10m","testing_url":"https://example.test/","tolerance":"50"}],
 "urltest_override":[{"rule":"main","tag":"main-urltest-g1-out","testing_url":"https://example.test/","check_interval":"5m","idle_timeout":"1h","tolerance":"1e3"}]}
JSON
cat >"$tmp/uci" <<'EOF'
prokop.o=urltest_override
prokop.o.rule=main
prokop.o.tag=main-urltest-g1-out
prokop.o.check_interval=5m
prokop.o.idle_timeout=1h
prokop.o.testing_url=https://example.test/
prokop.o.tolerance=1e3
EOF
worker config/validator validate-runtime-fixture "$tmp/fixture"
grep -Fq 'sing-box uses 1.' "$tmp/run/warnings"
worker singbox/generator generate-config-fixture "$tmp/fixture" "$tmp/candidate" 127.0.0.1 0 1 '' 1.14.1
jq -e 'any(.outbounds[]; .tag=="main-urltest-g1-out" and .tolerance==1 and .interval=="5m")' "$tmp/candidate" >/dev/null
# Only the generator may discard raw conditions after the shared schema
# has parsed them. Validation still needs the original options.
cat >"$tmp/matchers" <<'JSON'
{"settings":{"log_level":"error"},"section":[
 {".name":"skip","enabled":"0","action":"block","domain_suffix":["disabled.test"]},
 {".name":"ordinary","action":"block","domain_suffix":[".A-B.test","full:Exact.TEST","bad-","a\u0000bad","пример.рф"]},
 {".name":"filtered","action":"block","domain":"example.test keyword:ABC regex:^site",
  "ip_cidr_text":"192.0.2.0/24","source_ip_cidr":["192.0.2.5","AA:BB:CC:DD:EE:01"],
  "excluded_source_ip_cidr":["192.0.2.8","aa-bb-cc-dd-ee-02"]}]}
JSON
snapshot() {
    jq -nc --arg fixture "${2:-$tmp/matchers}" --argjson validation "$1" '{fixture:$fixture,validation:$validation}' |
        ucode -L "$PROKOP_LIB" "$PROKOP_LIB/core/router.uc" settings
}
snapshot false "$tmp/fixture" | jq -e '.sections[0] |
    (has("selector_proxy_links") | not) and (.__inputs.urls | length)==2' >/dev/null
snapshot false | jq -e '
    (.sections | length)==2 and
    (.sections[0] | (has("domain_suffix")|not) and
        .__inputs.domains=={domain:["exact.test"],domain_suffix:[".a-b.test","xn--e1afmkfd.xn--p1ai"]} and
        (.__inputs | has("devices")|not)) and
    (.sections[1] | (has("domain") or has("ip_cidr_text")|not) and
        .__inputs.has_dns_matchers and .__inputs.devices.source_ip_cidr.ips==["192.0.2.5"])' >/dev/null
snapshot true | jq -e '(.sections | length)==3 and .sections[1].domain_suffix[0]==".A-B.test" and
    .sections[2].ip_cidr_text=="192.0.2.0/24"' >/dev/null
generate() {
    ucode -L "$PROKOP_LIB" "$PROKOP_LIB/singbox/generator.uc" generate-config-fixture \
        "$tmp/matchers" "$tmp/$1" 127.0.0.1 0 1 '' 1.14.1
}
PROKOP_RUST_CORE=off generate reference
generate actual
jq -e --slurpfile ref "$tmp/reference" '.==$ref[0]' "$tmp/actual" >/dev/null

jq '.settings.dns_server=["[2001:0db8:0001:0:0:0:0:1]:53"]' "$tmp/fixture" >"$tmp/loop"
if worker config/validator validate-runtime-fixture "$tmp/loop" >"$tmp/error"; then exit 1; fi
grep -Fq 'queries would loop' "$tmp/error"

# A UCI file below the 2 MiB limit can be larger after JSON escaping.
printf "config settings 'settings'\n" >"$PROKOP_CONFIG_FILE"
node -e 'process.stdout.write("#"+"\\\\".repeat(610000)+"\n")' >>"$PROKOP_CONFIG_FILE"
id=$(worker config/snapshots create manual | jq -er '.snapshot.id')
[[ $(stat -c %s "$tmp/snapshots/$id.json") -gt 2105344 ]]
worker config/snapshots list | jq -e --arg id "$id" 'any(.[]; .id==$id)' >/dev/null
PROKOP_RUST_CORE=/dev/null ucode -L "$PROKOP_LIB" "$PROKOP_LIB/config/snapshots.uc" list |
    jq -e --arg id "$id" 'any(.[]; .id==$id)' >/dev/null

# Compare both implementations on the same generated legacy configs, including migrations without markers.
unset PROKOP_UCI_STATE_FILE PROKOP_UCI_LOG_FILE
PROPERTY_RUST_PARITY=1 bash tests/property_config_migration.sh
echo 'Validation, snapshot compatibility and UCI migration: PASS'
