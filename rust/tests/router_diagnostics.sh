#!/usr/bin/env bash
# Router inventory must be useful to the read ACL without disclosing
# credentials. An invalid notification state must not consume an event.
set -euo pipefail
cd "$(dirname "$0")/../.."
export PROKOP_RUST_CORE PROKOP_LIB="$PWD/prokop/files/usr/lib"
PROKOP_RUST_CORE=$(realpath "${1:-rust/target/release/prokop-core}")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/bin" "$tmp/run"
export PATH="$tmp/bin:$PATH" PROKOP_UCI_STATE_FILE="$tmp/state" PROKOP_RUNTIME_STATE_DIR="$tmp/run"
export PROKOP_DHCP_LEASES_FILE="$tmp/leases" PROKOP_NOTIFY_NO_FLUSH=1
export PROKOP_NOTIFY_PERSIST_FILE="$tmp/persist" PROKOP_CRONTAB_FILE="$tmp/crontab"
export PROKOP_HISTORY_FILE="$tmp/history"
alice() { ucode -L "$PROKOP_LIB" "$PROKOP_LIB/diagnostics/alice.uc" "$@"; }
manager() { ucode -L "$PROKOP_LIB" "$PROKOP_LIB/notify/manager.uc" "$@"; }
cat >"$tmp/devices.json" <<'JSON'
{
 "settings":{"alice_mode_enabled":"1","alice_ips":["192.0.2.0/24","198.51.100.0/25","198.51.100.128/25","2001:db8::/65"],
   "source_network_interfaces":["br-lan","wg*","awg*"]},"now":1000,
 "neigh":[{"dst":"192.0.2.55","dev":"br-lan","state":["REACHABLE"],"lladdr":"00:11:22:33:44:55"}],
 "leases":"123 00:11:22:33:44:55 192.0.2.55 phone *",
 "wg_dump":"awg_server\tpub\tPSK\thost:5000\t198.51.100.0/24\t925\t123\t98\t0\nwg1\tother\tPSK\thost:1234\t2001:db8::/64\t0\t123\t98\t0",
 "wireguard_peers":[{"public_key":"pub","description":"VPN"}]
}
JSON
PROKOP_RUST_CORE=/disabled alice get-alice-devices-fixture "$tmp/devices.json" | jq -S . >"$tmp/reference"
alice get-alice-devices-fixture "$tmp/devices.json" | jq -S . >"$tmp/current"
diff -u "$tmp/reference" "$tmp/current"
jq -e '[.devices[].status] == ["prokop","prokop","mixed"] and
  [.devices[].online] == [true,true,false] and .warnings == [] and .devices[0].name == "phone"' "$tmp/current" >/dev/null
cat >"$tmp/state" <<'UCI'
prokop.settings=settings
prokop.settings.alice_mode_enabled=1
prokop.settings.source_network_interfaces=br-lan awg*
prokop.settings.alice_ips=192.0.2.7
network.peer=amneziawg_awg_server
network.peer.public_key=public-test-key
network.peer.description=Friend
prokop.settings.notify_enabled=1
prokop.settings.notify_webhook_url=https://example.test/secret-topic
UCI
: >"$tmp/leases"
printf '#!/bin/sh\necho "[]"\n' >"$tmp/bin/ip"
printf '#!/bin/sh\nexit 1\n' >"$tmp/bin/wg"
cat >"$tmp/bin/awg" <<'SH'
#!/bin/sh
printf 'awg_server\tprivate-test-key\tlocal-test-key\t1603\toff\t1\t2\t3\t4\n'
printf 'awg_server\tpublic-test-key\tpsk-test-key\t203.0.113.42:1603\t192.0.2.7/32\t%s\t0\t0\toff\n' "$(date +%s)"
SH
printf '#!/bin/sh\necho called >>"%s"\nprintf 202\n' "$tmp/sends" >"$tmp/bin/curl"
printf '#!/bin/sh\nexit 0\n' >"$tmp/bin/logger"
chmod +x "$tmp/bin/"*
alice get-alice-devices >"$tmp/peers"
jq -e '.devices | length == 1 and .[0].status == "prokop" and .[0].name == "Friend" and .[0].online' "$tmp/peers" >/dev/null
! grep -Eq 'test-key|203\.0\.113\.42|:1603' "$tmp/peers" || exit 1

# Simulate a target that cannot be atomically replaced, even by root.
ucode -L "$PROKOP_LIB" "$PROKOP_LIB/diagnostics/health.uc" record reload failure
echo '{"overall":"ok"}' >"$tmp/health"
export PROKOP_NOTIFY_HEALTH_FILE="$tmp/health"
notify="$tmp/run/notify"
mkdir "$notify/state.json"
if manager flush 2>"$tmp/error"; then exit 1; fi
test -z "$(find "$tmp" -name sends)"
test "$(find "$notify/queue" -name '*.json' | wc -l)" = 1
rmdir "$notify/state.json"
manager flush
test "$(wc -l <"$tmp/sends")" = 1
test -z "$(find "$notify/queue" -name '*.json')"
manager status | jq -e '.pending == 0 and .last.webhook.status == "ok"' >/dev/null
# A successful check needs the actual listening ports. A substring match
# can give a healthy status for a different daemon on 5300 or 16020.
ports() {
    printf '%s\n' "udp 0 0 127.0.0.42:$1 0.0.0.0:*" "tcp 0 0 0.0.0.0:$2 0.0.0.0:* LISTEN" \
        'tcp6 0 0 [::1]:1602 :::* LISTEN' |
        ucode -L "$PROKOP_LIB" "$PROKOP_LIB/diagnostics/runtime.uc" sing-box-standard-ports-listening-fixture
}
ports 53 1602
if ports 5300 1602 || ports 53 16020; then
    echo 'unrelated port counted as listening' >&2
    exit 1
fi

# Resolve through the Rust read-only path and a local sing-box list.
export PROKOP_CONFIG="$tmp/prokop"
cat >"$PROKOP_CONFIG" <<EOF
config settings 'settings'
 option config_path '$tmp/sb.json'
config section 'office'
 option action 'connection'
 option label 'Office'
EOF
printf '%s\n' '{"version":3,"rules":[{"domain_suffix":["example.org"]}]}' >"$tmp/domains.json"
cat >"$tmp/sb.json" <<EOF
{
  "route":{"final":"direct-out",
    "rule_set":[{"type":"local","tag":"domains","format":"source","path":"$tmp/domains.json"}],
    "rules":[{"action":"route","inbound":["tproxy-in"],"rule_set":"domains","outbound":"office-out"}]},
  "outbounds":[{"type":"direct","tag":"direct-out"},{"type":"vless","tag":"office-out"}]
}
EOF
if [[ -z "${PROKOP_TEST_SING_BOX:-}" ]]; then
    cat >"$tmp/bin/match" <<'SH'
#!/bin/sh
exec ucode -- "$PWD/tests/helpers/sing_box_rule_set_stub.uc" "$@"
SH
    chmod +x "$tmp/bin/match"
fi
export PROKOP_RULESET_MATCH_BIN="${PROKOP_TEST_SING_BOX:-$tmp/bin/match}"
trace(){
    "$PROKOP_RUST_CORE" router-v1 diagnostics/route_trace "$PROKOP_LIB" fixture "$1" 192.0.2.6 TCP 443 198.18.0.2 '198.18.0.2 dev eth0'
}
trace www.example.org | jq -e '.rule.section=="office" and .outbound.value=="office-out"' >/dev/null
trace unrelated.test | jq -e '.rule.section==null and .rule.reason=="no_rule_matched"' >/dev/null
# Unsupported matchers must never get reported as a definitive route.
printf '%s\n' '{"version":3,"rules":[{"domain_suffix":["example.org"],"port":[8443]}]}' >"$tmp/domains.json"
trace www.example.org | jq -e '.rule.provenance=="unknown" and .rule.section==null' >/dev/null
# Exercise the native profile registry directly, without a ucode fallback.
probe_uc="$PROKOP_LIB/diagnostics/service_probe.uc"
PROKOP_RUST_CORE=off ucode -L "$PROKOP_LIB" "$probe_uc" list | jq -S . >"$tmp/profiles-ref"
"$PROKOP_RUST_CORE" router-v1 diagnostics/service_probe "$PROKOP_LIB" list | jq -S . >"$tmp/profiles"
diff -u "$tmp/profiles-ref" "$tmp/profiles"
echo "router diagnostics: OK"
