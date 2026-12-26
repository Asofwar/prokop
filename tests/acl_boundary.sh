#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ACL="$ROOT_DIR/luci-app-prokop/root/usr/share/rpcd/acl.d/luci-app-prokop.json"
DIAGNOSTICS=diagnostics/runtime
PROKOP_LIB="$ROOT_DIR/rust/src/router"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

node - "$ACL" <<'NODE'
const fs = require('node:fs');
const groups = JSON.parse(fs.readFileSync(process.argv[2], 'utf8'));
const acl = groups['luci-app-prokop'];
const grants = acl.read.file;
const RO = '/usr/libexec/prokop-ro';
function allowed(command) {
  return Object.entries(grants).some(([pattern, permissions]) => {
    const matcher = new RegExp('^' + pattern.replace(/[.*+?^${}()|[\]\\]/g, '\\$&').replace(/\\\*/g, '.*') + '$');
    return permissions.includes('exec') && matcher.test(command);
  });
}
const mutations = [
  '/usr/bin/prokop', '/usr/bin/prokop stop', '/usr/bin/prokop full_uninstall',
  '/usr/bin/prokop show_sing_box_config raw', '/etc/init.d/prokop stop',
  '/usr/bin/prokop clash_api set_group_proxy group direct',
  '/usr/bin/prokop config_snapshot_create manual',
  '/usr/bin/prokop config_snapshot_restore 1',
  '/usr/bin/prokop config_snapshot_delete 1',
  '/usr/bin/prokop config_snapshot_clear',
  '/usr/bin/prokop history_clear',
  '/usr/bin/prokop history_retention_set 50 20',
  '/usr/bin/prokop validate_nfqws_strategy_json test',
  '/usr/bin/prokop autotune_policy_set mode auto',
  '/usr/bin/prokop autotune_target_set yt youtube.com',
  '/usr/bin/prokop autotune_target_remove yt',
  '/usr/bin/prokop autotune_apply youtube',
  '/usr/bin/prokop autotune_apply_async youtube',
  '/usr/bin/prokop autotune_rollback',
  '/usr/bin/prokop autotune_run_async all',
  '/usr/bin/prokop autotune_run all',
  '/usr/bin/prokop autotune_if_due',
  '/usr/bin/prokop killswitch_sync',
  '/usr/bin/prokop killswitch_disable',
];
// UC-001: rpcd passes the caller's env table to the child, so the read role
// may only reach the CLI through the wrapper that starts it with env -i.
for (const command of [
  ...mutations,
  ...mutations.map(command => command.replace(/^\/usr\/bin\/prokop(?= |$)/, RO)),
  RO,
  '/usr/bin/prokop get_status', '/usr/bin/prokop get_system_info',
  '/usr/bin/prokop get_ui_capabilities', '/usr/bin/prokop global_check masked',
  '/usr/bin/prokop show_sing_box_config masked',
]) {
  if (allowed(command)) throw Error(`read role may execute ${command}`);
}
// UC-034: no read-only page runs these. check_proxy starts extra sing-box
// instances and fetches through the outbounds, the latency commands probe
// arbitrary URLs and rewrite the admin's progress file, and check_nft dumps
// the unmasked nft table.
for (const command of [
  'check_proxy', 'check_nft', 'check_sing_box_logs', 'show_sing_box_version',
  'get_outbound_metadata main', 'autotune_target youtube',
  'clash_api get_proxy_latency main 5000 http://192.168.1.1/',
  'clash_api get_proxy_latencies ["main"] 5000 /tmp/run/prokop/ui-state/latency-actions/x.json',
  'clash_api get_group_latency main 10000',
]) {
  if (allowed(RO + ' ' + command)) throw Error(`read role may execute ${command}`);
}
// killswitch_status: the kill-switch status of Settings and Rules, which a
// viewer role opens read-only (luci_killswitch_status_readonly.sh, UC-231).
for (const command of [
  RO + ' get_status', RO + ' get_ui_state', RO + ' killswitch_status',
  RO + ' get_readonly_config_sections',
  RO + ' get_health_status',
  RO + ' get_history',
  RO + ' autotune_status',
  RO + ' get_ui_capabilities',
  RO + ' show_version',
  RO + ' check_nft_rules',
  RO + ' check_logs',
  RO + ' clash_api get_proxies',
  RO + ' clash_api get_connections',
  RO + ' autotune_groups',
  RO + ' autotune_run_status 1_1',
  RO + ' route_trace example.org 192.168.1.1 TCP 443',
  RO + ' config_snapshot_list',
  RO + ' config_snapshot_diff 123',
  RO + ' connectivity_test example.org TCP 443',
  // Service check: fixed targets per profile, no free host (#27).
  RO + ' service_probe youtube',
  RO + ' service_probe_list',
  // Observed CDN delivery of rules (#40): names and numbers, no path.
  RO + ' delivery_status',
  // Environment diagnostics: flags, interface names, clock state only.
  RO + ' check_environment',
]) {
  if (!allowed(command)) throw Error(`read diagnostic missing: ${command}`);
}
// Upstream 1.0.24 grants the whole CLI to the read group; this branch must not.
if ('/usr/bin/prokop' in grants || RO in grants) throw Error('wildcard CLI exec granted to read role');
for (const pattern of Object.keys(grants)) {
  if (/config_snapshot_(create|restore|delete)/.test(pattern)) {
    throw Error(`snapshot mutation granted to read role: ${pattern}`);
  }
}
// rpcd needs the ubus file.exec method before it evaluates the file-scope
// command patterns above; without it no read command can run at all.
if (!acl.read.ubus?.file?.includes('exec')) throw Error('read role cannot reach file.exec');
if (acl.read.ubus.file.length !== 1) {
  throw Error('read role got extra ubus file methods');
}
// UC-034: no Prokop page lists procd services; the list carries every
// service's command line and environment.
if ('service' in acl.read.ubus) throw Error('read role may list procd services');
for (const pattern of Object.keys(grants)) {
  if (!pattern.startsWith(RO + ' ') && !pattern.includes('/run/prokop/')) {
    throw Error(`unexpected read file grant: ${pattern}`);
  }
  // rpcd serves file.read itself, so these paths do not depend on the env.
  if (!pattern.startsWith(RO + ' ') && grants[pattern].join() !== 'read') {
    throw Error(`read role may do more than read ${pattern}`);
  }
}
if (acl.read.uci?.includes('prokop')) throw Error('raw UCI exposed to read role');
if (!groups['luci-app-prokop-admin']?.read?.uci?.includes('prokop')) {
  throw Error('admin role lost UCI read access');
}
// The rule device pickers read the static leases (dhcp, read only) to warn
// about an address without one; the admin role reads nothing else and
// writes nothing.
if (JSON.stringify(groups['luci-app-prokop-admin'].read.uci) !== JSON.stringify(['prokop', 'dhcp'])) {
  throw Error(`admin role reads unexpected UCI packages: ${groups['luci-app-prokop-admin'].read.uci}`);
}
if ('write' in groups['luci-app-prokop-admin'] || Object.keys(groups['luci-app-prokop-admin'].read).join() !== 'uci') {
  throw Error('admin role gained more than UCI read access');
}
if (acl.read.uci?.includes('dhcp') || acl.write.uci?.includes('dhcp')) {
  throw Error('the Prokop read or write role must not carry dhcp access');
}
for (const path of ['/etc/sing-box/config.json', '/tmp/sing-box/config.json']) {
  if (grants[path]?.includes('read')) throw Error(`raw JSON exposed: ${path}`);
}
for (const path of ['/var/run/prokop/section-cache/*', '/tmp/run/prokop/section-cache/*']) {
  if (grants[path]?.includes('read')) throw Error(`raw subscription cache exposed: ${path}`);
}
if (!acl.write.file['/usr/bin/prokop']?.includes('exec')) throw Error('write role lost control CLI');
NODE

cat >"$WORK_DIR/prokop" <<'EOF'
config settings 'settings'
config section 'main'
EOF
cat >"$WORK_DIR/state" <<'EOF'
prokop.settings=settings
prokop.settings.config_path=CONFIG_PATH
prokop.main=section
prokop.main.action=proxy
prokop.main.label=Main
prokop.main.password=do-not-expose
prokop.main.subscription_urls=https://example.test/?token=secret
EOF
sed -i "s|CONFIG_PATH|$WORK_DIR/sing-box.json|" "$WORK_DIR/state"
cat >"$WORK_DIR/sing-box.json" <<'EOF'
{"outbounds":[{"type":"urltest","tag":"group","outbounds":["node-a"],"url":"https://example.test/?token=secret","interval":"1m"},{"type":"vless","tag":"node-a","uuid":"do-not-expose"}],"experimental":{"clash_api":{"external_controller":"192.168.1.1:9090","secret":"secret"}}}
EOF

PROKOP_CONFIG="$WORK_DIR/prokop" PROKOP_UCI_STATE_FILE="$WORK_DIR/state" \
  "$PROKOP_RUST_CORE" router-v1 "$DIAGNOSTICS" "$PROKOP_LIB" get-readonly-config-sections >"$WORK_DIR/sections.json"
PROKOP_CONFIG="$WORK_DIR/prokop" PROKOP_UCI_STATE_FILE="$WORK_DIR/state" \
  "$PROKOP_RUST_CORE" router-v1 "$DIAGNOSTICS" "$PROKOP_LIB" get-dashboard-runtime-metadata >"$WORK_DIR/runtime.json"
node - "$WORK_DIR/sections.json" "$WORK_DIR/runtime.json" <<'NODE'
const fs = require('node:fs');
const sections = JSON.parse(fs.readFileSync(process.argv[2], 'utf8'));
const runtime = JSON.parse(fs.readFileSync(process.argv[3], 'utf8'));
const output = JSON.stringify({sections, runtime});
if (!sections.some(section => section['.name'] === 'main' && section.action === 'proxy')) {
  throw Error('read-only dashboard lost section metadata');
}
if (runtime.urltestGroups.group.outbounds[0] !== 'node-a') {
  throw Error('read-only dashboard lost runtime group metadata');
}
// UC-125: the router address of the controller, never its secret.
if (JSON.stringify(runtime.clashControllerHosts) !== '["192.168.1.1"]') {
  throw Error(`controller host not reported: ${JSON.stringify(runtime.clashControllerHosts)}`);
}
if (/secret|do-not-expose/.test(output)) throw Error('read-only metadata leaked raw secrets');
NODE

# UC-125: a controller on a wildcard answers on the inbound listen
# addresses; loopback is never reported as the router.
controller_hosts() {
  printf '%s\n' "$1" >"$WORK_DIR/sing-box.json"
  PROKOP_CONFIG="$WORK_DIR/prokop" PROKOP_UCI_STATE_FILE="$WORK_DIR/state" \
    "$PROKOP_RUST_CORE" router-v1 "$DIAGNOSTICS" "$PROKOP_LIB" get-dashboard-runtime-metadata |
    node -e 'process.stdout.write(JSON.stringify(JSON.parse(require("node:fs").readFileSync(0, "utf8")).clashControllerHosts))'
}
[ "$(controller_hosts '{"experimental":{"clash_api":{"external_controller":"0.0.0.0:9090"}},"inbounds":[{"listen":"127.0.0.42"},{"listen":"192.168.1.1"},{"listen":"::1"},{"listen":"192.168.1.1"}]}')" = '["192.168.1.1"]' ] ||
  { printf 'FAIL: wildcard controller hosts\n' >&2; exit 1; }
[ "$(controller_hosts '{"experimental":{"clash_api":{"external_controller":"127.0.0.1:9090"}}}')" = '[]' ] ||
  { printf 'FAIL: loopback controller reported as the router\n' >&2; exit 1; }
[ "$(controller_hosts '{}')" = '[]' ] ||
  { printf 'FAIL: controller hosts without a clash API\n' >&2; exit 1; }

printf 'ACL read boundary checks passed\n'
