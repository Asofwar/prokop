#!/usr/bin/env bash
# Native generator, metadata and DNS cache.
set -euo pipefail
cd "$(dirname "$0")/../.."
export PROKOP_RUST_CORE
PROKOP_RUST_CORE=$(realpath "${1:-rust/target/release/prokop-core}")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export PROKOP_RUNTIME_STATE_DIR="$tmp/state"
export PROKOP_LIB="$tmp/prokop"
export PROKOP_URLTEST_START_SEED='router-test-2026'
mkdir -p "$PROKOP_RUNTIME_STATE_DIR"
cat >"$tmp/settings.json" <<'JSON'
{"settings":{"log_level":"error"},"section":[{".name":"demo","action":"block","domain_suffix":["example.test"]}]}
JSON
invoke() { "$PROKOP_RUST_CORE" router-v1 "$1" "$PROKOP_LIB" "${@:2}"; }
invoke singbox/generator generate-config-fixture "$tmp/settings.json" "$tmp/new" 127.0.0.1 0 1 '' 1.14.1
[[ $(stat -c %a "$tmp/new") == 600 ]]
jq -e 'any(.route.rules[]; .domain_suffix? | arrays | index("example.test"))' "$tmp/new" >/dev/null
echo 'Router entry points: PASS'
mkdir "$tmp/bin"
export PATH="$tmp/bin:$PATH" COUNTRY_LOG="$tmp/query" PROKOP_COUNTRY_IS_URL=https://country.invalid/
cat >"$tmp/bin/dig" <<'SH'
#!/bin/sh
printf 'dig %s\n' "$*" >>"$COUNTRY_LOG"
case " $* " in
    *' alpha.example A '*) echo 8.8.8.8 ;;
    *' beta.example A '*) echo 1.1.1.1 ;;
    *' @9.9.9.9 country.invalid A '*) echo 8.6.112.0 ;;
esac
SH
cat >"$tmp/bin/curl" <<'SH'
#!/bin/sh
printf 'curl %s\n' "$*" >>"$COUNTRY_LOG"
while [ "$#" -gt 0 ]; do
    case "$1" in
        -o) out=$2; shift ;;
    esac
    shift
done
printf '[{"ip":"8.8.8.8","country":"de"},{"ip":"1.1.1.1","country":"nl"}]\n' >"$out"
printf %s "${HTTP_STATUS:-200}"
SH
chmod +x "$tmp/bin/"*
cat >"$tmp/countries.json" <<'JSON'
{"settings":{"bootstrap_dns_server":"9.9.9.9"},"section":[
{".name":"first","action":"proxy","selector_proxy_links":["vless://00000000-0000-4000-8000-000000000001@alpha.example:443?encryption=none#A"]},
{".name":"second","action":"proxy","selector_proxy_links":["vless://00000000-0000-4000-8000-000000000002@alpha.example:443?encryption=none#B","vless://00000000-0000-4000-8000-000000000003@beta.example:443?encryption=none#C","vless://00000000-0000-4000-8000-000000000004@198.18.0.1:443?encryption=none#D"]}],
"urltest":[
{".name":"ut1","section":"first","name":"Exclude NL","filter_mode":"exclude","detect_server_country":"country_is","exclude_countries":["NL"]},
{".name":"ut2","section":"second","name":"Exclude NL","filter_mode":"exclude","detect_server_country":"country_is","exclude_countries":["NL"]}]}
JSON
generate() { invoke singbox/generator generate-config-fixture "$tmp/countries.json" "$tmp/$1" 127.0.0.1 0 1 '' 1.14.1; }
generate warm
[[ $(grep -c ' alpha.example ' "$COUNTRY_LOG") == 1 && $(grep -c ' country.invalid ' "$COUNTRY_LOG") == 1 ]]
[[ $(grep -c '^curl .*--resolve country.invalid:443:8.6.112.0' "$COUNTRY_LOG") == 2 ]]
if grep -Fq '198.18.' "$COUNTRY_LOG"; then exit 1; fi
jq -e '(.outboundMetadata.countries|map(.)|sort)==["DE","NL"]' "$tmp/warm.section-cache/second.json" >/dev/null
: >"$COUNTRY_LOG"
generate warm
[[ ! -s "$COUNTRY_LOG" ]]
HTTP_STATUS=429 generate throttled 2>"$tmp/warning"
grep -Fq 'rate-limited' "$tmp/warning"
[[ $(grep -c '^curl ' "$COUNTRY_LOG") == 1 ]]
echo 'Country cache, private addresses and API throttling: PASS'
