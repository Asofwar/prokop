#!/usr/bin/env bash
set -eo pipefail

# Issue #8: a request through a chosen node of a proxy rule while the rule's
# own selector, its connections and UCI stay as they are.
#   - with node_probe the generator adds a probe selector "<rule>-out-probe"
#     holding every node of the rule and a mixed inbound on the loopback
#     address routed to it; the rule's selector is the same as without it;
#     without the option nothing is added and the signature is unchanged;
#   - node_probe.uc points only the probe selector at the node, with the
#     "auto" mark, checks the node against the running pool and judges a
#     request as success, failure or inconclusive; a failure of the check
#     itself never counts against the node;
#   - one lease per rule: a second one is refused until the first is
#     released or runs out; releasing closes only the probe's connections;
#     the watchdog ends a lease at its deadline.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/prokop/files/usr/lib"
GENERATOR_UC="$LIB/singbox/generator.uc"
PROBE_UC="$LIB/singbox/node_probe.uc"
W="$(mktemp -d)"

cleanup() { rm -rf "$W"; }
trap cleanup EXIT
fail() { printf 'FAIL: node_probe: %s\n' "$1" >&2; exit 1; }

mkdir -p "$W/bin"
printf '#!/bin/sh\nexit 0\n' >"$W/bin/logger"
chmod +x "$W/bin/logger"
export PATH="$W/bin:$PATH"

fixture() { # node_probe of rule proxy, node_probe of rule other
  cat <<JSON
{
  "settings": { ".name": "settings", ".type": "settings", "log_level": "warn" },
  "section": [
    { ".name": "proxy", ".type": "section", "enabled": "1", "action": "connection", "node_probe": "$1",
      "domain_suffix": [ "a.example" ],
      "selector_proxy_links": [
        "vless://00000000-0000-4000-8000-000000000001@alpha.example:443?encryption=none&security=tls&sni=alpha.example#Alpha",
        "vless://00000000-0000-4000-8000-000000000002@beta.example:443?encryption=none&security=tls&sni=beta.example#Beta"
      ], "urltests": [ "ut_main" ] },
    { ".name": "other", ".type": "section", "enabled": "1", "action": "connection", "node_probe": "$2",
      "domain_suffix": [ "b.example" ],
      "selector_proxy_links": [
        "vless://00000000-0000-4000-8000-000000000003@gamma.example:443?encryption=none&security=tls&sni=gamma.example#Gamma"
      ] }
  ],
  "urltest": [ { ".name": "ut_main", ".type": "urltest", "section": "proxy", "name": "Auto" } ]
}
JSON
}

generate() { # name node_probe_proxy node_probe_other
  fixture "$2" "$3" >"$W/fixture-$1.json"
  mkdir -p "$W/config-$1.json.section-cache"
  ucode -L "$LIB" "$GENERATOR_UC" generate-config-fixture \
    "$W/fixture-$1.json" "$W/config-$1.json" "127.0.0.1" >"$W/generate.log" 2>&1 ||
    fail "generation failed: $(cat "$W/generate.log")"
}

fixture 1 0 | sed 's/"urltests":/"scenario_group":"proxy-urltest-ut_main-out","urltests":/' >"$W/group.json"
mkdir -p "$W/group-config.json.section-cache"
ucode -L "$LIB" "$GENERATOR_UC" generate-config-fixture "$W/group.json" "$W/group-config.json" "127.0.0.1"
node -e 'const g=require(process.argv[1]).outbounds.find(o=>o.tag==="proxy-out"); if(g.outbounds.length!==1||g.default!=="proxy-urltest-ut_main-out")process.exit(1)' "$W/group-config.json"
sed 's/proxy-urltest-ut_main-out/missing/' "$W/group.json" >"$W/missing.json"
if ucode -L "$LIB" "$GENERATOR_UC" generate-config-fixture "$W/missing.json" "$W/group-config.json" "127.0.0.1" >/dev/null 2>&1; then fail "missing group allowed"; fi

# 1. The probe path of a rule with node_probe.
generate on 1 0
generate off 0 0
generate both 1 1
ucode -e '
let fs = require("fs");
let on = json(fs.readfile(ARGV[0]));
let off = json(fs.readfile(ARGV[1]));
let cache = json(fs.readfile(ARGV[2]));
function fail(message) { die(message + "\n"); }
function find(list, fn) { for (let item in list || []) if (fn(item)) return item; return null; }
let main = find(on.outbounds, (o) => o.tag == "proxy-out");
let probe = find(on.outbounds, (o) => o.tag == "proxy-out-probe");
if (!probe || probe.type != "selector" || sprintf("%J", probe.outbounds) != sprintf("%J", [ "proxy-1-out", "proxy-2-out" ]))
    fail("the probe selector must hold every node of the rule: " + sprintf("%J", probe));
if (index(probe.outbounds, "proxy-urltest-ut_main-out") >= 0)
    fail("the probe selector must hold nodes only, not the URLTest group");
if (sprintf("%J", main) != sprintf("%J", find(off.outbounds, (o) => o.tag == "proxy-out")))
    fail("node_probe changed the rule selector: " + sprintf("%J", main));
if (find(on.outbounds, (o) => o.tag == "other-out-probe"))
    fail("a rule without node_probe got a probe selector");
let inbound = find(on.inbounds, (i) => i.listen_port == 4620);
if (!inbound || inbound.type != "mixed" || inbound.listen != "127.0.0.1")
    fail("the probe inbound must be a mixed inbound on 127.0.0.1:4620: " + sprintf("%J", inbound));
let rule = find(on.route.rules, (r) => r.inbound == inbound.tag);
if (!rule || rule.outbound != probe.tag || length(keys(rule)) != 3)
    fail("the probe inbound must route to the probe selector and nothing else: " + sprintf("%J", rule));
let np = cache.nodeProbe || {};
if (np.section != "proxy" || np.tag != probe.tag || np.port != 4620 || np.inbound != inbound.tag)
    fail("the section cache does not name the probe: " + sprintf("%J", np));
if (match(probe.tag, /-out-probe$/) == null)
    fail("the stop capture (service/lifecycle.uc) skips only -out-probe selectors: " + probe.tag);
' "$W/config-on.json" "$W/config-off.json" "$W/config-on.json.section-cache/proxy.json" || fail "probe path generation"

if grep -q -- '-out-probe' "$W/config-off.json"; then fail "a probe selector was generated without node_probe"; fi
if grep -q '"listen_port": 462' "$W/config-off.json"; then fail "a probe inbound was generated without node_probe"; fi
ucode -e '
let c = json(require("fs").readfile(ARGV[0]));
let ports = sort(map(filter(c.inbounds, (i) => match(i.tag, /^node-probe-/) != null), (i) => i.listen_port));
if (sprintf("%J", ports) != "[ 4620, 4621 ]") die("each rule needs a port of its own: " + sprintf("%J", ports) + "\n");
' "$W/config-both.json" || fail "probe ports"

# 1b. A node named like the probe selector gets another tag (SB-12).
fixture 1 0 | ucode -e '
let f = json(require("fs").readfile("/dev/stdin"));
f.section[0].outbound_jsons = [ sprintf("%J", { type: "direct", tag: "proxy-out-probe" }) ];
print(sprintf("%J\n", f));' >"$W/fixture-clash.json"
mkdir -p "$W/config-clash.json.section-cache"
ucode -L "$LIB" "$GENERATOR_UC" generate-config-fixture \
  "$W/fixture-clash.json" "$W/config-clash.json" "127.0.0.1" >"$W/generate.log" 2>&1 ||
  fail "a node named like the probe selector failed the generation: $(cat "$W/generate.log")"
ucode -e '
let c = json(require("fs").readfile(ARGV[0]));
let probe = filter(c.outbounds, (o) => o.tag == "proxy-out-probe");
if (length(probe) != 1 || probe[0].type != "selector" || index(probe[0].outbounds, "proxy-out-probe-1") < 0)
    die("the probe selector lost its tag to the node: " + sprintf("%J", probe) + "\n");
' "$W/config-clash.json" || fail "probe tag reservation"

if [ -n "${PROKOP_TEST_SING_BOX:-}" ]; then
  "$PROKOP_TEST_SING_BOX" check -c "$W/config-both.json" >"$W/check.log" 2>&1 ||
    fail "sing-box rejects the configuration with node probes: $(cat "$W/check.log")"
fi

# 1c. The reload signature: changed by node_probe=1, not by node_probe=0.
sig() { ucode -L "$LIB" "$LIB/service/state.uc" sing-box-signature-fixture "$1"; }
fixture 0 0 | sed 's/"node_probe": "0", //g' >"$W/absent.json"
[ "$(sig "$W/fixture-off.json")" = "$(sig "$W/absent.json")" ] ||
  fail "node_probe=0 changed the signature of a rule that never had it"
[ "$(sig "$W/fixture-on.json")" != "$(sig "$W/fixture-off.json")" ] ||
  fail "node_probe=1 must change the sing-box signature, or reload leaves sing-box without the probe"

# 2. The verdict of a request.
verdict() { ucode -L "$LIB" "$PROBE_UC" classify-fixture "$@" | ucode -e 'let v = json(require("fs").readfile("/dev/stdin")); print(v.status, " ", v.reason, "\n");'; }
[ "$(verdict 0 '204 0 0.3')" = "success " ] || fail "a 204 is a success: $(verdict 0 '204 0 0.3')"
[ "$(verdict 0 '200 100 0.3' 200 100)" = "success " ] || fail "an exact status and enough bytes is a success"
[ "$(verdict 0 '403 100 0.3')" = "failure http_status" ] || fail "a 403 is a failure of the node"
[ "$(verdict 0 '200 10 0.3' 2xx 100)" = "failure short_body" ] || fail "a short body is a failure of the node"
[ "$(verdict 0 '201 0 0.3' 200)" = "failure http_status" ] || fail "an exact status must match exactly"
[ "$(verdict 28 '000 0 20.0')" = "failure timeout" ] || fail "a timeout is a failure of the node"
[ "$(verdict 35 '000 0 1.0')" = "failure transfer_failed" ] || fail "a TLS failure is a failure of the node"
[ "$(verdict 56 '000 0 1.0')" = "failure transfer_failed" ] || fail "a broken transfer is a failure of the node"
[ "$(verdict 7 '000 0 0.0')" = "inconclusive probe_inbound_unreachable" ] || fail "an unreachable probe inbound says nothing of the node"
[ "$(verdict 127 '')" = "inconclusive curl_missing" ] || fail "a missing curl says nothing of the node"
[ "$(verdict 2 '')" = "inconclusive curl_error" ] || fail "a curl usage error says nothing of the node"

# 3. The runtime against a fake Clash API and a fake curl.
RUN="$W/run"
mkdir -p "$RUN/section-cache"
cp "$W/config-on.json.section-cache/proxy.json" "$RUN/section-cache/proxy.json"
cat >"$RUN/proxies.json" <<'JSON'
{ "proxies": {
  "proxy-out": { "type": "Selector", "now": "proxy-urltest-ut_main-out", "all": [ "proxy-1-out", "proxy-2-out", "proxy-urltest-ut_main-out" ] },
  "proxy-out-probe": { "type": "Selector", "now": "proxy-1-out", "all": [ "proxy-1-out", "proxy-2-out" ] },
  "proxy-1-out": { "type": "VLESS" }, "proxy-2-out": { "type": "VLESS" } } }
JSON
cat >"$RUN/connections.json" <<'JSON'
{ "connections": [
  { "id": "user-1", "chains": [ "proxy-1-out", "proxy-urltest-ut_main-out", "proxy-out" ], "metadata": { "type": "tproxy/tproxy-in" } },
  { "id": "probe-1", "chains": [ "proxy-2-out", "proxy-out-probe" ], "metadata": { "type": "mixed/node-probe-proxy-in" } } ] }
JSON
cat >"$RUN/clash.uc" <<'UC'
let fs = require("fs");
let dir = getenv("FAKE_CLASH_DIR");
fs.writefile(dir + "/clash.log", (fs.readfile(dir + "/clash.log") || "") + join(" ", ARGV) + "\n");
if (fs.stat(dir + "/clash-down") != null) exit(1);
let action = ARGV[1];
if (action == "get_proxies") { print(fs.readfile(dir + "/proxies.json")); exit(0); }
if (action == "get_connections") { print(fs.readfile(dir + "/connections.json")); exit(0); }
if (action == "set_group_proxy") {
    let p = json(fs.readfile(dir + "/proxies.json"));
    if (fs.stat(dir + "/switch-ignored") == null) p.proxies[ARGV[2]].now = ARGV[3];
    fs.writefile(dir + "/proxies.json", sprintf("%J", p));
    print("{\"success\":true}\n");
    exit(0);
}
if (action == "close_connection") { print("{\"success\":true}\n"); exit(0); }
exit(1);
UC
cat >"$W/bin/curl" <<'SH'
#!/bin/sh
printf '%s\n' "$*" >>"$FAKE_CLASH_DIR/curl.log"
printf '%s' "$FAKE_CURL_ANSWER"
exit "${FAKE_CURL_EXIT:-0}"
SH
chmod +x "$W/bin/curl"

export FAKE_CLASH_DIR="$RUN"
export PROKOP_DIAGNOSTICS_UC="$RUN/clash.uc"
export PROKOP_SECTION_CACHE_DIR="$RUN/section-cache"
export PROKOP_NODE_PROBE_LEASE_DIR="$RUN/leases"
export PROKOP_NODE_PROBE_UC="$PROBE_UC"
export PROKOP_LIB="$LIB"

probe() { ucode -L "$LIB" "$PROBE_UC" "$@"; }
field() { ucode -e "let v = json(require('fs').readfile('/dev/stdin')); print(v.$1 == null ? '' : v.$1, '\n');"; }
reset_logs() { : >"$RUN/clash.log"; : >"$RUN/curl.log"; }
user_selector_untouched() {
  if grep -q 'set_group_proxy proxy-out ' "$RUN/clash.log"; then fail "$1: the rule selector was switched: $(cat "$RUN/clash.log")"; fi
  grep -q '"proxy-out": { "type": "Selector", "now": "proxy-urltest-ut_main-out"' <(ucode -e 'print(sprintf("%J\n", json(require("fs").readfile(ARGV[0]))))' "$RUN/proxies.json") ||
    fail "$1: the rule selector moved"
  if grep -q 'close_connection user-1' "$RUN/clash.log"; then fail "$1: a user connection was closed"; fi
}

# list
out="$(probe list)"
[ "$(printf '%s' "$out" | ucode -e 'let v = json(require("fs").readfile("/dev/stdin")); print(sprintf("%J", v.probes[0].nodes), " ", v.probes[0].proxy, "\n");')" = '[ "proxy-1-out", "proxy-2-out" ] http://127.0.0.1:4620' ] ||
  fail "list must name the running pool and the proxy: $out"

# Multi-target observation uses the same reserved selector and one budget.
reset_logs
printf 'prokop.proxy=section\nprokop.proxy.probe_targets=https://a.example 200,206\nprokop.proxy.app_check_max_bytes=4096\n' >"$W/targets"
out="$(PROKOP_UCI_STATE_FILE="$W/targets" FAKE_CURL_ANSWER='206 64 0.42' probe multi proxy proxy-2-out)"
[ "$(printf '%s' "$out" | field status)" = success ] || fail "unexpected multi probe result: $out"
grep -q -- '--max-filesize 4096' "$RUN/curl.log" || fail "missing budget"
user_selector_untouched "multi"
[ ! -e "$RUN/leases/proxy" ] || fail "multi left a lease"

# check: success through the probe only.
reset_logs
set +e
out="$(FAKE_CURL_ANSWER='204 0 0.42' probe check proxy proxy-2-out)"; rc=$?
set -e
[ "$rc" = 0 ] && [ "$(printf '%s' "$out" | field status)" = success ] || fail "a passing check must succeed (rc=$rc): $out"
grep -qx 'clash-api set_group_proxy proxy-out-probe proxy-2-out auto' "$RUN/clash.log" ||
  fail "the probe selector was not pointed at the node with the auto mark: $(cat "$RUN/clash.log")"
grep -q -- '-x http://127.0.0.1:4620 https://www.gstatic.com/generate_204' "$RUN/curl.log" ||
  fail "the request did not go through the probe inbound: $(cat "$RUN/curl.log")"
user_selector_untouched "check"
[ ! -e "$RUN/leases/proxy" ] || fail "a check left its lease behind"

# check: a node failure and a mechanism failure.
set +e
out="$(FAKE_CURL_EXIT=28 FAKE_CURL_ANSWER='000 0 20.0' probe check proxy proxy-1-out https://api.telegram.org/ 2xx 0 5)"; rc=$?
set -e
[ "$rc" = 1 ] && [ "$(printf '%s' "$out" | field reason)" = timeout ] || fail "a timeout must fail the node (rc=$rc): $out"
grep -q -- '--max-time 5 ' "$RUN/curl.log" || fail "max_time was not passed to curl"
set +e
out="$(FAKE_CURL_EXIT=7 FAKE_CURL_ANSWER='000 0 0' probe check proxy proxy-1-out)"; rc=$?
set -e
[ "$rc" = 2 ] && [ "$(printf '%s' "$out" | field status)" = inconclusive ] || fail "an unreachable probe inbound must be inconclusive (rc=$rc): $out"

# check: a node outside the running pool, an unknown rule, bad input, no Clash API.
reset_logs
set +e
out="$(probe check proxy proxy-9-out)"; rc=$?
set -e
[ "$rc" = 2 ] && [ "$(printf '%s' "$out" | field reason)" = node_not_in_pool ] || fail "a node outside the pool must be refused (rc=$rc): $out"
if grep -q set_group_proxy "$RUN/clash.log"; then fail "a node outside the pool was selected"; fi
[ ! -s "$RUN/curl.log" ] || fail "a node outside the pool was requested through"
set +e
out="$(probe check other proxy-1-out)"; rc=$?
set -e
[ "$rc" = 2 ] && [ "$(printf '%s' "$out" | field reason)" = node_probe_not_enabled ] || fail "a rule without a probe must be refused (rc=$rc): $out"
for args in "proxy proxy-1-out ftp://x" "proxy proxy-1-out https://x 2x" "proxy proxy-1-out https://x 2xx abc" "proxy proxy-1-out https://x 2xx 0 0" "../proxy proxy-1-out"; do
  set +e
  # shellcheck disable=SC2086
  out="$(probe check $args)"; rc=$?
  set -e
  [ "$rc" = 2 ] || fail "bad input must be refused as inconclusive: $args -> $out"
done
touch "$RUN/clash-down"
set +e
out="$(probe check proxy proxy-1-out)"; rc=$?
set -e
rm -f "$RUN/clash-down"
[ "$rc" = 2 ] && [ "$(printf '%s' "$out" | field reason)" = clash_api_unavailable ] || fail "no Clash API must be inconclusive (rc=$rc): $out"
touch "$RUN/switch-ignored"
set +e
out="$(probe check proxy proxy-2-out)"; rc=$?
set -e
rm -f "$RUN/switch-ignored"
[ "$rc" = 2 ] && [ "$(printf '%s' "$out" | field reason)" = probe_not_switched ] || fail "a probe that did not switch must be inconclusive (rc=$rc): $out"

# lease: one at a time; release closes only the probe's connections.
reset_logs
out="$(probe lease proxy proxy-2-out 60)" || fail "lease failed: $out"
lease="$(printf '%s' "$out" | field lease)"
[ "$(printf '%s' "$out" | field proxy)" = http://127.0.0.1:4620 ] && [ -n "$lease" ] || fail "a lease must answer the proxy and its id: $out"
set +e
out="$(probe lease proxy proxy-1-out 60)"; rc=$?
out2="$(probe check proxy proxy-1-out)"; rc2=$?
set -e
[ "$rc" = 1 ] && [ "$(printf '%s' "$out" | field error)" = busy ] || fail "a second lease must be refused (rc=$rc): $out"
[ "$rc2" = 2 ] && [ "$(printf '%s' "$out2" | field reason)" = busy ] || fail "a check during a lease must be inconclusive (rc=$rc2): $out2"
set +e
out="$(probe release proxy wrong)"; rc=$?
set -e
[ "$rc" = 1 ] && [ -e "$RUN/leases/proxy/lease.json" ] || fail "a release with another id must not end the lease (rc=$rc): $out"
out="$(probe release proxy "$lease")" || fail "release failed: $out"
[ "$(printf '%s' "$out" | field released)" = true ] || fail "the lease was not released: $out"
grep -qx 'clash-api close_connection probe-1' "$RUN/clash.log" || fail "the probe connection was not closed: $(cat "$RUN/clash.log")"
user_selector_untouched "lease"
[ ! -e "$RUN/leases/proxy" ] || fail "the lease directory is left after release"

# A lease past its deadline is taken over.
probe lease proxy proxy-1-out 60 >/dev/null || fail "lease after release failed"
ucode -e '
let fs = require("fs");
let l = json(fs.readfile(ARGV[0]));
l.expires = 0;
fs.writefile(ARGV[0], sprintf("%J", l));' "$RUN/leases/proxy/lease.json"
out="$(probe lease proxy proxy-2-out 60)" || fail "a stale lease was not taken over: $out"
probe release proxy >/dev/null || fail "release without an id failed"
[ ! -e "$RUN/leases/proxy" ] || fail "release without an id must end any lease"

# The watchdog ends a lease at its deadline.
reset_logs
probe lease proxy proxy-2-out 1 >/dev/null || fail "short lease failed"
for _ in $(seq 1 50); do
  [ -e "$RUN/leases/proxy" ] || break
  sleep 0.1
done
[ ! -e "$RUN/leases/proxy" ] || fail "the watchdog did not end the lease at its deadline"
grep -qx 'clash-api close_connection probe-1' "$RUN/clash.log" || fail "the watchdog did not close the probe connection"
user_selector_untouched "watchdog"

printf 'OK: node probe\n'
