#!/usr/bin/env bash
# No network or live configuration. A stub provider changes the UCI file
# at the exact point at which a slow response can be superseded by LuCI.
set -euo pipefail
cd "$(dirname "$0")/../.."
export PROKOP_RUST_CORE PROKOP_LIB="$PWD/prokop/files/usr/lib"
PROKOP_RUST_CORE=$(realpath "${1:-rust/target/release/prokop-core}")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export PROKOP_UCI_STATE_FILE="$tmp/state" TMP_SING_BOX_FOLDER="$tmp/sing"
export PROKOP_RUNTIME_STATE_DIR="$tmp/runtime"
export PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_DIR="$tmp/subscriptions"
export PROKOP_RULESET_CACHE_DIR="$tmp/cache" PROKOP_RULESET_RUNTIME_CACHE_DIR="$tmp/ram"
export PROKOP_PERSISTENT_LIST_CACHE_DIR="$tmp/lists" PROKOP_RULESET_RUNTIME_MANIFEST="$tmp/manifest.json"
export TEST_DATA="$tmp" PATH="$tmp/bin:$PATH"
mkdir -p "$tmp/bin"
cat >"$tmp/bin/curl" <<'SH'
#!/bin/sh
set -eu
out=
while [ "$#" -gt 0 ]; do
    case "$1" in
        -o|--output) out=$2; shift ;;
    esac
    shift
done
echo fetch >>"$TEST_DATA/requests"
if [ -n "${RULE_FILE:-}" ]; then
    cp "$RULE_FILE" "$out"
    exit
fi
if [ -n "${EDIT_SOURCE:-}" ]; then
    sed -i 's/source\.test/edited.test/' "$PROKOP_UCI_STATE_FILE"
fi
printf 'vless://11111111-1111-1111-1111-111111111111@192.0.2.10:%s?security=none&type=tcp#demo\n' "${NODE_PORT:-443}" >"$out"
SH
cat >"$tmp/bin/sing-box" <<'SH'
#!/bin/sh
case "$1" in
    version) echo 'sing-box version 1.14.1' ;;
    rule-set)
        [ "$2" = decompile ] || exit 1
        echo decompile >>"$TEST_DATA/decompiles"
        cp "$3" "$5" ;;
    *) exit 1 ;;
esac
SH
printf '#!/bin/sh\nexit 0\n' >"$tmp/bin/logger"
chmod +x "$tmp/bin/"*
cat >"$tmp/state" <<'STATE'
prokop.settings=settings
prokop.vpn=section
prokop.vpn.action=connection
prokop.vpn.enabled=1
prokop.first=subscription_url
prokop.first.section=vpn
prokop.first.url=https://source.test/api
prokop.second=subscription_url
prokop.second.section=vpn
prokop.second.url=https://manual.test/api
prokop.second.subscription_update_enabled=0
STATE
call() {
    "$PROKOP_RUST_CORE" router-v1 "$1" "$PROKOP_LIB" "${@:2}"
}
call subscription/cache ensure-runtime-dirs
meta="$tmp/runtime/section-cache/vpn.json"
printf '%s\n' '{"subscriptionMetadata":[{"version":1,"title":"Manual","sourceIndex":2,"sourceSection":"vpn-subscription-2"}]}' >"$meta"
[[ $(call subscription/cache update-request 0) == $'1\t0\t0\t0' ]]
[[ $(wc -l <"$tmp/requests") == 1 ]]
jq -e '.subscriptionMetadata | length==1 and .[0].title=="Manual" and .[0].sourceIndex==2' "$meta" >/dev/null
feed="$tmp/sing/subscriptions/vpn-subscription-1.json"
persisted="$tmp/subscriptions/vpn-subscription-1.json"
cp "$feed" "$tmp/previous"
[[ $(EDIT_SOURCE=1 NODE_PORT=9443 call subscription/cache update-request 1 vpn 1) == $'0\t0\t0\t1' ]]
grep -Fq 'https://edited.test/api' "$tmp/state"
cmp "$feed" "$tmp/previous"
cmp "$persisted" "$tmp/previous"
[[ $(stat -c %a "$persisted") == 600 ]]

# Failure in a sidecar must leave the previous feed and request identity
# intact. Simulate an unavailable destination even when running as root.
mv "$tmp/subscriptions/vpn-subscription-1.headers" "$tmp/header-backup"
mkdir "$tmp/subscriptions/vpn-subscription-1.headers"
printf '%s\n' '{"outbounds":[{"type":"direct","tag":"new"}]}' >"$tmp/new"
if call subscription/cache persist-source-cache vpn-subscription-1 "$tmp/new" https://changed.test/profile NewAgent "" ""; then
    echo 'commit with unusable header destination succeeded' >&2
    exit 1
fi
cmp "$persisted" "$tmp/previous"
[[ $(cat "$tmp/subscriptions/vpn-subscription-1.url") == https://source.test/api ]]

# Only one decompile to publish a fresh binary, none on equal data.
export RULE_FILE="$tmp/rule"
printf '%s\n' '{"version":3,"rules":[{"domain_suffix":["example.test"]}]}' >"$RULE_FILE"
printf '%s\n' '{"route":{"rule_set":[{"type":"remote","tag":"bin","url":"https://rules.test/list.srs"}]}}' >"$tmp/cfg"
call singbox/ruleset_cache materialize-config "$tmp/cfg"
path=$(jq -er '.route.rule_set[0] | select(.format=="binary") | .path' "$tmp/cfg")
cmp "$path" "$RULE_FILE"
[[ $(tail -n1 "$path.validated") == plain ]]
rc=0
call singbox/ruleset_cache refresh || rc=$?
[[ $rc == 1 && $(wc -l <"$tmp/decompiles") == 1 ]]
# Force a RAM-only refresh and make that entry due. An unchanged response
# must reset last_success so the next check makes no network request.
export PROKOP_PERSISTENT_LIST_CACHE_AVAILABLE_BYTES=0
printf '%s\n' '{"version":3,"rules":[{"port":443}]}' >"$RULE_FILE"
call singbox/ruleset_cache refresh
jq 'map_values(.last_success=1)' "$tmp/manifest.json" >"$tmp/due"
mv "$tmp/due" "$tmp/manifest.json"
rc=0
call singbox/ruleset_cache refresh-if-due || rc=$?
[[ $rc == 1 ]]
before=$(wc -l <"$tmp/requests")
rc=0
call singbox/ruleset_cache refresh-if-due || rc=$?
[[ $rc == 1 && $(wc -l <"$tmp/requests") == "$before" ]]
[[ $(wc -l <"$tmp/decompiles") == 2 ]]
echo 'Rust subscription and rule-set cache tests passed'
