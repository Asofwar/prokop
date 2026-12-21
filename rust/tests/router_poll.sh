#!/usr/bin/env bash
# The LuCI polling path must never re-execute the worker, including a cache hit.
set -euo pipefail
cd "$(dirname "$0")/../.."
core=$(realpath "${1:-rust/target/release/prokop-core}")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/config" "$tmp/run" "$tmp/saved"
cp prokop/files/etc/config/prokop "$tmp/config/prokop"
printf "config globals 'globals'\n" >"$tmp/config/network"
export PROKOP_UCI_CONFIG_DIR="$tmp/config" PROKOP_UCI_SAVEDIR="$tmp/saved"
export PROKOP_RUNTIME_STATE_DIR="$tmp/run" TMP_SING_BOX_FOLDER="$tmp/sing-box"
export PROKOP_SYSTEM_INFO_CACHE_FILE="$tmp/info" PROKOP_LIB="$tmp/lib"
export PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_DIR="$tmp/flash"
poll() {
    local op=$1 filter=$2
    shift 2
    strace -qqf -e trace=execve -s 512 -o "$tmp/trace" "$core" cli "$op" "$@" >"$tmp/result"
    jq -e -s "length == 1 and (.[0] | $filter)" "$tmp/result" >/dev/null
    if [[ $(grep -Fc "execve(\"$core\"" "$tmp/trace") != 1 ]]; then
        echo "Repeated prokop-core execution in $op" >&2
        grep -F "execve(\"$core\"" "$tmp/trace" >&2
        exit 1
    fi
}
poll get_system_info '.prokop_version != null and has("torrserver_installed")'
test -s "$tmp/info"
cp "$tmp/result" "$tmp/initial"
poll get_system_info '.prokop_version != null'
cmp "$tmp/initial" "$tmp/result"
poll get_status 'has("running") and has("dns_configured")'
poll get_sing_box_status 'has("running") and has("enabled")'
poll get_ui_state '.service.prokop.running != null and .actions.service != null'
poll get_zapret_status 'has("installed")'
poll get_subscription_metadata '. == {}' missing
poll get_outbound_metadata '. == {"names":{},"countries":{}}' missing
poll get_subscription_metadata '. == {}' ../outside
echo 'Native polling, metadata defaults and cache hit: OK'

# Preserve the DNS override on converting old interface maps. A named
# child wins, even when the legacy JSON contradicts it.
cat >"$tmp/old.json" <<'JSON'
{
  "settings":{".name":"settings",".type":"settings","config_version":"1.0.1"},
  "section":[{".name":"home",".type":"section","action":"connection",
    "interfaces":["wg0","wg1","wg2"],"domain_resolver_enabled":"1",
    "interface_settings":"{\"wg0\":{\"domain_resolver_enabled\":\"0\",\"domain_resolver_dns_type\":\"dot\",\"domain_resolver_dns_server\":\"dns.example\"},\"wg1\":{\"domain_resolver_enabled\":false},\"wg2\":{\"domain_resolver_dns_server\":\"ignored.example\"}}"}],
  "section_interface":[{".name":"keep",".type":"section_interface","section":"home","name":"wg2","domain_resolver_dns_server":"10.0.0.1"}]
}
JSON
migrate() {
    "$core" router-v1 config/migration "$PROKOP_LIB" migrate-fixture "$1"
}
migrate "$tmp/old.json" >"$tmp/migrated"
jq -e '
    (.config.settings.applied_migrations|length) == 18 and
    (.config.section_interface|length)==3 and
    (.config.section_interface|INDEX(.name)|
      .wg0.domain_resolver_enabled=="0" and .wg0.domain_resolver_dns_type=="dot" and
      .wg0.domain_resolver_dns_server=="dns.example" and .wg1.domain_resolver_enabled=="1" and
      .wg2.domain_resolver_dns_server=="10.0.0.1")
' "$tmp/migrated" >/dev/null
jq .config "$tmp/migrated" >"$tmp/current"
migrate "$tmp/current" | jq -e '.changed==false' >/dev/null
mkdir -p "$tmp/run/section-cache" "$tmp/run/subscription-metadata"
printf '%s\n' '{"source_index":1,"source_section":"home-subscription-1","name":"old"}' >"$tmp/run/subscription-metadata/home.json"
poll get_subscription_metadata '.[0].name=="old" and .[0].source_index==1' home
printf '%s\n' '{"subscriptionMetadata":[{"sourceIndex":1,"name":"new"}]}' >"$tmp/run/section-cache/home.json"
poll get_subscription_metadata '.[0].name=="new" and .[0].sourceIndex==1' home
echo 'Legacy resolver profiles, named children and metadata: OK'
