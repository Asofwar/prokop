#!/usr/bin/env bash
# Use real UCI files, the production directory lock and disposable service peers.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
export PROKOP_LIB="$ROOT/rust/src/router"
WORK=$(mktemp -d)
export WORK
trap 'rm -rf "$WORK"' EXIT
export PROKOP_RUNTIME_STATE_DIR="$WORK/run" PROKOP_UI_STATE_DIR="$WORK/ui"
export PROKOP_CONFIG_FILE="$WORK/config/prokop"
export PROKOP_UCI_CONFIG_DIR="$WORK/config" PROKOP_UCI_SAVEDIR="$WORK/deltas"
export PROKOP_RELOAD_LOCK_DIR="$WORK/reload.lock" PROKOP_OPKG_RECOVERY_DIR="$WORK/pkg"
export PROKOP_HISTORY_FILE="$WORK/history" PROKOP_TEST_DRIVER="$WORK/peer"
export PROKOP_DNSMASQ_CONFIG_FILE="$WORK/config/dhcp" DNSMASQ_INIT="$WORK/bin/dnsmasq"
export PATH="$WORK/bin:$PATH"
mkdir -p "$WORK"/{run,config,deltas,pkg,bin,ui}
cd "$WORK"
printf '0\n' >run/shutdown_correctly
touch run/start.explicit
printf '{}\n' >config.json
cat >config/prokop <<CFG
config settings 'settings'
    option config_path '$WORK/config.json'
    list dns_server '192.0.2.1'
    list bootstrap_dns_server '192.0.2.2'
CFG
cat >config/sing-box <<CFG
config sing-box 'main'
    option enabled '1'
    option conffile '$WORK/config.json'
CFG
cat >bin/nft <<'SH'
#!/bin/sh
case "$*" in *Guard*|*guard*) [ -e "$WORK/guard" ];; *) exit 0;; esac
SH
cat >bin/sing-box <<'SH'
#!/bin/sh
echo check >> "$WORK/calls"
echo 'sensitive detail never sent to LuCI'
if [ -e "$WORK/race" ];then touch "$WORK/up";fi
if [ -e "$WORK/guard-race" ];then touch "$WORK/guard";fi
if [ -e "$WORK/slow" ];then sleep 1;fi
[ ! -e "$WORK/invalid" ]
SH
cat >peer <<'SH'
#!/bin/sh
case "$2/$4" in
service/state/ui-runtime-state)
    if [ -e "$WORK/up" ];then echo '{"sing_box_running":true,"prokop_running":true,"owned_sing_box_processes":1}'
    else echo '{"sing_box_running":false,"prokop_running":false,"owned_sing_box_processes":0}';fi ;;
service/state/sing-box-absent) [ ! -e "$WORK/up" ] && [ ! -e "$WORK/exists" ];;
service/state/start-managed-sing-box-runtime)
    echo start >> "$WORK/calls"
    if [ ! -e "$WORK/broken" ];then touch "$WORK/up";fi
    exit 0 ;;
service/state/wait-prokop-stable-start|service/state/prokop-stably-running) [ -e "$WORK/up" ];;
nft/apply/tproxy-route-rule-present) [ ! -e "$WORK/no-route" ];;
*/stop*|*/restart*) echo unsafe >> "$WORK/calls";exit 1;;
*) exec "$PROKOP_RUST_CORE" "$@" ;;
esac
SH
chmod +x peer bin/*
health() { "$PROKOP_RUST_CORE" cli get_health_status; }
repair() { "$PROKOP_RUST_CORE" cli health_repair "$@"; }
auto() { "$PROKOP_RUST_CORE" router-v1 diagnostics/health "$PROKOP_LIB" auto; }
assert_json() {
  node -e 'const fs=require("node:fs"), r=JSON.parse(fs.readFileSync(0,"utf8")); if (!('"$1"')) throw Error(JSON.stringify(r));'
}
: >calls
health | assert_json 'r.self_heal.checks.sing_box.available && !r.self_heal.checks.sing_box.automatic'
auto
[ ! -s calls ]
printf "    option self_heal_sing_box '1'\n" >>config/prokop
# A failed WAN/Clash probe alone is never proof of process death.
touch exists
auto
repair sing_box | assert_json 'r.status==="skipped"'
rm exists
for guard in run/stop.requested pkg/pending guard no-route;do
    touch "$guard"
    auto
    repair sing_box | assert_json 'r.status==="skipped"'
    rm "$guard"
done
[ ! -s calls ]
touch race
repair sing_box | assert_json 'r.status==="skipped"'
[ "$(cat calls)" = check ]
rm up race
# A lifecycle guard may appear during a long configuration check.
touch guard-race
repair sing_box | assert_json 'r.status==="skipped"'
if grep -q '^start$' calls;then exit 1;fi
rm guard guard-race
touch slow broken
repair sing_box >result &
pid=$!
for _ in {1..100};do [ "$(wc -l <calls)" -ge 3 ] && break; sleep 0.03;done
auto
wait "$pid"
assert_json 'r.status==="failed" && r.reason==="still_down"' <result
[ "$(grep -c '^start$' calls)" = 1 ]
health | assert_json 'r.self_heal.checks.sing_box.retry_after>0 && !r.self_heal.checks.sing_box.available'
auto
[ "$(grep -c '^start$' calls)" = 1 ]
if grep -qE 'sensitive detail|config.json' run/self-heal.json;then exit 1;fi
if grep -q unsafe calls;then exit 1;fi
echo 'self-heal runtime guard, single execution and post-check passed'
# The monitor's timer reads only opt-in flags. It must not repair DNS configuration.
rm -f slow broken run/self-heal.json
touch invalid
repair sing_box | assert_json 'r.reason==="invalid_config"'
[ "$(grep -c '^start$' calls)" = 1 ]
rm invalid run/self-heal.json
export PROKOP_FW_WATCH_INTERVAL_MS=20 PROKOP_FW_WATCH_ITERATIONS=20 PROKOP_SERVICE_INIT="$WORK/peer"
"$PROKOP_RUST_CORE" router-v1 service/fw_watch "$PROKOP_LIB" watch
for _ in {1..100};do [ -e up ] && break;sleep 0.05;done
test -e up
for _ in {1..100};do grep -qs recovered run/self-heal.json && break;sleep 0.05;done
health | assert_json 'r.self_heal.checks.sing_box.last.result==="recovered" && r.self_heal.checks.sing_box.last.automatic'
repair sing_box | assert_json 'r.status==="skipped"'
[ "$(grep -c '^start$' calls)" = 2 ]
export SB_DNS_INBOUND_ADDRESS=127.0.0.42
cat >config/dhcp <<'CFG'
config dnsmasq
    list server '127.0.0.42'
    list server '/lan/192.0.2.1'
    option noresolv '0'
    option cachesize '800'
    option serversfile '/etc/prokop/killswitch/dnsmasq.servers'
config host
    option name 'keep'
CFG
cp config/dhcp before
rm -f ui/current.json
cat >bin/dnsmasq <<'SH'
#!/bin/sh
echo "$1" >> "$WORK/dns-calls"
if [ -f "$WORK/other" ];then echo '# concurrent writer' >> "$WORK/config/dhcp";fi
[ ! -e "$WORK/reject" ] || cmp -s "$WORK/config/dhcp" "$WORK/before"
SH
cat >bin/pidof <<'SH'
#!/bin/sh
[ "$1" = dnsmasq ]
SH
chmod +x bin/dnsmasq bin/pidof
# A substring is not ownership: a per-domain forwarder belongs to its author.
sed 's|127\.0\.0\.42|/private/&|' before >config/dhcp
health | assert_json 'r.self_heal.checks.dns_config.condition==="unmanaged" && !r.self_heal.checks.dns_config.available'
repair dns_config confirm | assert_json 'r.status==="skipped" && r.reason==="unmanaged"'
[ ! -e dns-calls ]
cp before config/dhcp
rm -f ui/current.json
health | assert_json 'r.self_heal.checks.dns_config.available && !r.self_heal.checks.dns_config.automatic'
repair dns_config | assert_json 'r.reason==="confirmation_required"'
repair arbitrary | assert_json 'r.reason==="invalid_action"'
auto
cmp before config/dhcp
[ ! -e dns-calls ]
echo staged >deltas/dhcp
repair dns_config confirm | assert_json 'r.reason==="pending_changes"'
rm deltas/dhcp
touch reject
repair dns_config confirm | assert_json 'r.reason==="rolled_back"'
cmp before config/dhcp
[ "$(wc -l <dns-calls)" -eq 2 ]
rm run/self-heal.json
touch other
repair dns_config confirm | assert_json 'r.reason==="repair_failed"'
grep -q 'concurrent writer' config/dhcp
rm other reject run/self-heal.json
cp before config/dhcp
repair dns_config confirm | assert_json 'r.status==="recovered"'
grep -q /lan/192.0.2.1 config/dhcp
grep -Fq "option serversfile '/etc/prokop/killswitch/dnsmasq.servers'" config/dhcp
grep -q keep config/dhcp
health | assert_json 'r.self_heal.checks.dns_config.condition==="healthy"'
echo 'self-heal scheduler, confirmation, DNS backup and guarded rollback passed'
# Recover only a monitor with a matching committed selection.
cat >>config/prokop <<'CFG'
    list dns_server '192.0.2.3'
    option self_heal_dns_monitor '1'
CFG
printf '#!/bin/sh\necho 203.0.113.1\n' >bin/dig
chmod +x bin/dig
export PROKOP_DNS_FAILOVER_STATE_FILE="$WORK/run/dns-failover.json"
export PROKOP_DNS_FAILOVER_PID_FILE="$WORK/run/dns-failover.pid"
stop_monitor() { "$PROKOP_RUST_CORE" router-v1 singbox/dns_failover "$PROKOP_LIB" stop-runtime; }
trap 'stop_monitor; rm -rf "$WORK"' EXIT
repair dns_monitor | assert_json 'r.status==="skipped"'
cat >run/dns-failover.json <<'JSON'
{"version":1,"dns_type":"udp","dns_detour":"","bootstrap_servers":["192.0.2.2"],"main_servers":["192.0.2.1","192.0.2.3"],"bootstrap_index":0,"main_index":1}
JSON
health | assert_json 'r.self_heal.checks.dns_monitor.available && r.self_heal.checks.dns_monitor.automatic'
auto
health | assert_json 'r.self_heal.checks.dns_monitor.condition==="healthy" && r.self_heal.checks.dns_monitor.last.automatic && r.self_heal.checks.dns_monitor.last.result==="recovered"'
assert_json 'r.main_index===1' <run/dns-failover.json
repair dns_monitor | assert_json 'r.status==="skipped"'
stop_monitor
repair dns_monitor | assert_json 'r.reason==="cooldown"'
rm run/self-heal.json
repair dns_monitor | assert_json 'r.status==="recovered"'
assert_json 'r.main_index===1' <run/dns-failover.json
if grep -q unsafe calls;then exit 1;fi
echo 'self-heal manual and automatic DNS monitor recovery preserved the active selection'
