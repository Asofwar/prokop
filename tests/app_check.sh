#!/usr/bin/env bash
set -eo pipefail

# Issue #10: an application check of a rule (option app_check observe or
# enforce, with app_check_url, app_check_expect, app_check_min_bytes and
# app_check_max_time) for the Priority worker and the pin guard.
#   1. generation: with the check, every Priority group of the rule gets its
#      payload probe and learns the check; a rule with the pin guard gets a
#      node probe and the guard learns the check; off, absent or invalid
#      changes nothing, and the reload signature changes only when it is on;
#   2. Priority: the check runs through the group's probe after the delay
#      check; in the enforce mode a failure quarantines the node, in the
#      observe mode it is only recorded; an inconclusive check leaves the
#      node to its delay check;
#   3. the pin guard: in the enforce mode a failed check counts as a failed
#      check, the switch waits until the fallback's server does not fail the
#      same check; the observe mode and an inconclusive check never count.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
GENERATOR_MODULE=singbox/generator
PRIORITY_MODULE=singbox/priority
GUARD_MODULE=singbox/pin_guard
W="$(mktemp -d)"

cleanup() { rm -rf "$W"; }
trap cleanup EXIT
fail() { printf 'FAIL: app_check: %s\n' "$1" >&2; exit 1; }

mkdir -p "$W/bin"
printf '#!/bin/sh\nprintf "%%s\\n" "$*" >>"%s/logger.log"\n' "$W" >"$W/bin/logger"
chmod +x "$W/bin/logger"
export PATH="$W/bin:$PATH"

# 1. Generation.
fixture() { # name app_check-options-json-fragment
  cat >"$W/$1.json" <<JSON
{
  "settings": { ".name": "settings", ".type": "settings", "log_level": "warn" },
  "section": [ { ".name": "proxy", ".type": "section", "enabled": "1", "action": "proxy", "pin_guard": "1",
    "domain_suffix": [ "a.example" ], $2
    "selector_proxy_links": [
      "vless://00000000-0000-4000-8000-000000000001@alpha.example:443?encryption=none&security=tls&sni=alpha.example#Alpha",
      "vless://00000000-0000-4000-8000-000000000002@beta.example:443?encryption=none&security=tls&sni=beta.example#Beta"
    ] } ],
  "urltest": [ { ".name": "ut_main", ".type": "urltest", "section": "proxy", "name": "Auto" } ],
  "priority_group": [ { ".name": "pg_main", ".type": "priority_group", "section": "proxy", "name": "Main" } ],
  "priority_level": [ { ".name": "pl_main", ".type": "priority_level", "group": "pg_main", "name": "All", "order": "0", "regex": [ "Alpha|Beta" ] } ]
}
JSON
}
generate() {
  mkdir -p "$W/$1-config.json.section-cache"
  "$PROKOP_RUST_CORE" router-v1 "$GENERATOR_MODULE" "$LIB" generate-config-fixture "$W/$1.json" "$W/$1-config.json" 127.0.0.1 \
    >"$W/$1.log" 2>&1 || fail "$1 was not generated: $(cat "$W/$1.log")"
}
fixture on '"app_check": "enforce", "app_check_url": "https://api.telegram.org/", "app_check_expect": "302", "app_check_min_bytes": "10", "app_check_max_time": "9",'
fixture observe '"app_check": "observe", "app_check_url": "https://api.telegram.org/",'
fixture off '"app_check": "off", "app_check_url": "https://api.telegram.org/",'
fixture absent ''
fixture invalid '"app_check": "enforce", "app_check_url": "ftp://api.telegram.org/",'
for name in on observe off absent invalid; do generate "$name"; done

node -e '
let fs = require("fs");
let config = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
let cache = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
function fail(message) {
  throw new Error(message + "\n");
}
function find(list, fn) {
  for (let item of list || []) if (fn(item)) return item;
  return null;
}
let want = {
  section: "proxy",
  mode: "enforce",
  url: "https://api.telegram.org/",
  expect: "302",
  min_bytes: 10,
  max_time: 9
};
let group = cache.priorityGroups["proxy-priority-pg_main-out"];
if (!find(config.outbounds, o => o.tag == "proxy-priority-pg_main-out-probe")) fail("a Priority group of a rule with the check has no probe to run it through");
if (group.payload_check !== false) fail("the check turned the generic payload download on: " + JSON.stringify(group));
if (JSON.stringify(group.app_check) != JSON.stringify(want)) fail("the Priority worker does not learn the check: " + JSON.stringify(group.app_check));
if (!find(config.outbounds, o => o.tag == "proxy-out-probe") || cache.nodeProbe == null) fail("a rule with the pin guard and the check has no node probe");
if (JSON.stringify(cache.pinGuard.appCheck) != JSON.stringify(want)) fail("the pin guard does not learn the check: " + JSON.stringify(cache.pinGuard));
' -- "$W/on-config.json" "$W/on-config.json.section-cache/proxy.json" || fail "generation with the check"
node -e '
let cache = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
let check = cache.priorityGroups["proxy-priority-pg_main-out"].app_check;
process.exit(check.mode == "observe" && check.expect == "2xx" && check.min_bytes == 0 && check.max_time == 15 ? 0 : 1);
' -- \
  "$W/observe-config.json.section-cache/proxy.json" || fail "the observe mode or the defaults are not learned"
for name in off invalid; do
  cmp -s "$W/$name-config.json" "$W/absent-config.json" || fail "app_check $name changed the sing-box configuration"
  cmp -s "$W/$name-config.json.section-cache/proxy.json" "$W/absent-config.json.section-cache/proxy.json" ||
    fail "app_check $name changed the section cache"
done
if grep -q 'probe' "$W/absent-config.json"; then fail "a probe was made without the check"; fi

sig() { "$PROKOP_RUST_CORE" router-v1 service/state "$LIB" sing-box-signature-fixture "$1"; }
[ "$(sig "$W/off.json")" = "$(sig "$W/absent.json")" ] || fail "app_check off changed the signature of a rule that never had it"
[ "$(sig "$W/on.json")" != "$(sig "$W/absent.json")" ] || fail "app_check must change the signature, or reload keeps the old probes"
[ "$(sig "$W/on.json")" != "$(sig "$W/observe.json")" ] || fail "the mode of the check must change the signature"

if [ -n "${PROKOP_TEST_SING_BOX:-}" ]; then
  "$PROKOP_TEST_SING_BOX" check -c "$W/on-config.json" >"$W/check.log" 2>&1 ||
    fail "sing-box rejects the configuration with the check: $(cat "$W/check.log")"
fi

# 2a. Priority: the request goes through the group's probe and is judged
#     like node_probe_check.
mkdir -p "$W/peers/diagnostics"
ln -s "$ROOT_DIR/tests/helpers/clash_peer.js" "$W/peers/diagnostics/runtime"
cat >"$W/bin/curl" <<'SH'
#!/bin/sh
printf '%s\n' "$*" >>"$CURL_LOG"
printf '%s' "$CURL_ANSWER"
exit "${CURL_EXIT:-0}"
SH
chmod +x "$W/bin/curl"
printf '{"tag":"g","probe_tag":"g-probe","probe_port":4580,"levels":[{"outbounds":["a"]}],"app_check":{"section":"proxy","mode":"enforce","url":"https://api.telegram.org/","expect":"302","min_bytes":10,"max_time":9}}\n' >"$W/group.json"
transfer() { # curl-exit curl-answer
  : >"$W/clash.log"
  : >"$W/curl.log"
  CLASH_LOG="$W/clash.log" CURL_LOG="$W/curl.log" CURL_EXIT="$1" CURL_ANSWER="$2" PROKOP_TEST_MODULES="$W/peers" \
    "$PROKOP_RUST_CORE" router-v1 "$PRIORITY_MODULE" "$LIB" app-check-transfer-fixture "$W/group.json" a |
    node -e '
let v = JSON.parse(require("fs").readFileSync(0, "utf8"));
process.stdout.write([v.status, " ", v.reason, "\n"].join(""));
' --
}
[ "$(transfer 0 '302 20 0.2')" = "success " ] || fail "a passing check failed: $(transfer 0 '302 20 0.2')"
grep -qx 'clash-api set_group_proxy g-probe a auto' "$W/clash.log" || fail "the probe was not pointed at the node: $(cat "$W/clash.log")"
grep -q -- '--max-time 9 -x http://127.0.0.1:4580 https://api.telegram.org/' "$W/curl.log" ||
  fail "the check did not go through the probe with its URL and time: $(cat "$W/curl.log")"
[ "$(transfer 0 '200 20 0.2')" = "failure http_status" ] || fail "an unexpected status must fail the node"
[ "$(transfer 0 '302 5 0.2')" = "failure short_body" ] || fail "a short answer must fail the node"
[ "$(transfer 28 '000 0 9.0')" = "failure timeout" ] || fail "a timeout must fail the node"
[ "$(transfer 7 '000 0 0')" = "inconclusive probe_inbound_unreachable" ] || fail "an unreachable probe must be inconclusive"

# 2b. Priority rounds: a fails the check, b passes, c is inconclusive. In
#     the enforce mode a is quarantined for 60 s and checked again after
#     it; c, inconclusive, is chosen on its delay and checked again after
#     60 s; b's pass holds for 180 s.
scenario() { # mode payload_check
  cat <<JSON
{"group":{"tag":"g","payload_check":$2,"probe_tag":"g-probe","probe_port":4580,
  "app_check":{"section":"proxy","mode":"$1","url":"https://api.telegram.org/"},
  "levels":[{"outbounds":["a","b"]},{"outbounds":["c"]}]},
 "latencies":{"a":100,"b":200,"c":50},
 "payload":{"a":true,"b":true,"c":true},
 "app":{"a":"failure","b":"success","c":"inconclusive"},
 "rounds":[{"now":0},{"now":10},{"now":70},{"now":100,"skip":"b"},{"now":130,"skip":"b"},{"now":200}]}
JSON
}
rounds() { scenario "$1" "$2" >"$W/scenario.json"; "$PROKOP_RUST_CORE" router-v1 "$PRIORITY_MODULE" "$LIB" payload-fixture "$W/scenario.json"; }
expected='[ { "selected": "b", "downloads": [ ], "quarantined": [ "a" ], "app_checks": [ "a", "b" ] }, { "selected": "b", "downloads": [ ], "quarantined": [ "a" ], "app_checks": [ ] }, { "selected": "b", "downloads": [ ], "quarantined": [ "a" ], "app_checks": [ "a" ] }, { "selected": "c", "downloads": [ ], "quarantined": [ "a" ], "app_checks": [ "c" ] }, { "selected": "c", "downloads": [ ], "quarantined": [ "a" ], "app_checks": [ "a" ] }, { "selected": "b", "downloads": [ ], "quarantined": [ "a" ], "app_checks": [ "a", "b" ] } ]'
actual="$(rounds enforce false)"
[ "$actual" = "$expected" ] || fail "enforce rounds differ:
$actual"
expected='[ { "selected": "a", "downloads": [ ], "quarantined": [ ], "app_checks": [ "a" ] }, { "selected": "a", "downloads": [ ], "quarantined": [ ], "app_checks": [ ] }, { "selected": "a", "downloads": [ ], "quarantined": [ ], "app_checks": [ ] }, { "selected": "a", "downloads": [ ], "quarantined": [ ], "app_checks": [ ] }, { "selected": "a", "downloads": [ ], "quarantined": [ ], "app_checks": [ ] }, { "selected": "a", "downloads": [ ], "quarantined": [ ], "app_checks": [ "a" ] } ]'
actual="$(rounds observe false)"
[ "$actual" = "$expected" ] || fail "the observe mode must not change the choice:
$actual"
# With the generic payload check too, both run: the download first.
actual="$(rounds enforce true)"
case "$actual" in
  '[ { "selected": "b", "downloads": [ "a", "b" ], "quarantined": [ "a" ], "app_checks": [ "a", "b" ] }'*) ;;
  *) fail "the payload download and the check do not run together:
$actual" ;;
esac
# Without the check nothing new runs and the rounds carry no app_checks.
scenario enforce true | node -e '
let s = JSON.parse(require("fs").readFileSync(0, "utf8"));
delete s.group.app_check;
process.stdout.write([JSON.stringify(s)].join(""));
' -- >"$W/plain.json"
case "$("$PROKOP_RUST_CORE" router-v1 "$PRIORITY_MODULE" "$LIB" payload-fixture "$W/plain.json")" in
  *app_checks*) fail "a group without the check ran it" ;;
esac

# 3. The pin guard against a Clash API double and a node probe double that
#    answers each check from check-plan (S success, F failure, I
#    inconclusive) and logs the node it checked.
mkdir -p "$W/run/section-cache" "$W/api"
mkdir -p "$W/peers/singbox"
ln -s "$ROOT_DIR/tests/helpers/clash_peer.js" "$W/peers/singbox/node_probe"
export PROKOP_RUNTIME_STATE_DIR="$W/run" PROKOP_TEST_MODULES="$W/peers" PIN_TEST_API="$W/api" \
  PROKOP_PIN_GUARD_INTERVAL_MS=1 PROKOP_LIB="$LIB"
FALLBACK=proxy-urltest-ut_main-out
guard_cache() { # mode
  printf '{"section":"proxy","pinGuard":{"section":"proxy","selector":"proxy-out","fallback":"%s","url":"https://www.gstatic.com/generate_204","appCheck":{"section":"proxy","mode":"%s","url":"https://api.telegram.org/","expect":"2xx","min_bytes":0,"max_time":9}}}\n' \
    "$FALLBACK" "$1" >"$W/run/section-cache/proxy.json"
}
api() {
  cat >"$W/api/proxies.json" <<JSON
{"proxies":{
  "proxy-out":{"type":"Selector","now":"node-a","all":["$FALLBACK","node-a","node-b"]},
  "$FALLBACK":{"type":"URLTest","now":"node-b","all":["node-a","node-b"],"history":[]},
  "node-a":{"type":"VLESS","history":[]},
  "node-b":{"type":"VLESS","history":[]}
}}
JSON
  : >"$W/api/calls"
  : >"$W/api/checks"
  rm -f "$W/api/check-plan" "$W/run/pin-guard.json"
}
run() { PROKOP_PIN_GUARD_CYCLES="$1" PROKOP_PIN_GUARD_APP_RECHECK_SECONDS="${2:-60}" "$PROKOP_RUST_CORE" router-v1 "$GUARD_MODULE" "$LIB" worker || fail "the worker failed"; }
now() { node -e 'process.stdout.write([JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).proxies["proxy-out"].now].join(""));' -- "$W/api/proxies.json"; }
checked() { awk '{ printf "%s ", $3 }' "$W/api/checks"; }

# 3a. enforce: three failed checks, the fallback's server passes: switch.
guard_cache enforce
api
printf 'F F F S' >"$W/api/check-plan"
run 3
[ "$(now)" = "$FALLBACK" ] || fail "three failed application checks did not switch the rule (now $(now))"
[ "$(checked)" = "node-a node-a node-a node-b " ] || fail "the guard did not check the chosen server and then the fallback's: $(checked)"
grep -q '^check proxy node-a https://api.telegram.org/ 2xx 0 9$' "$W/api/checks" || fail "the check was not run with the rule's profile: $(head -n1 "$W/api/checks")"
grep -qx "set_group_proxy proxy-out $FALLBACK auto" "$W/api/calls" || fail "the switch is not marked auto"

# 3b. enforce: the fallback's server fails too: stay, and try again at the
#     next failed check.
api
printf 'F F F F F S' >"$W/api/check-plan"
run 3
[ "$(now)" = node-a ] || fail "the guard switched to a fallback that fails the same check"
[ ! -e "$W/run/pin-guard.json" ] || fail "a record without a switch"
api
printf 'F F F F F S' >"$W/api/check-plan"
run 4
[ "$(now)" = "$FALLBACK" ] || fail "the guard did not switch once the fallback passed (now $(now))"
[ "$(checked)" = "node-a node-a node-a node-b node-a node-b " ] || fail "unexpected checks: $(checked)"

# 3c. enforce: an inconclusive check never counts; a pass holds for a while.
api
printf 'I I I I I' >"$W/api/check-plan"
run 5
[ "$(now)" = node-a ] || fail "inconclusive application checks switched the rule"
api
printf 'S F F F' >"$W/api/check-plan"
run 4
[ "$(now)" = node-a ] || fail "a passed check did not hold for its recheck time"
[ "$(checked)" = "node-a " ] || fail "a passed check was repeated before its recheck time: $(checked)"

# 3d. observe: failures are logged, never counted, and not repeated at
#     every check.
guard_cache observe
api
: >"$W/logger.log"
printf 'F F F F F' >"$W/api/check-plan"
run 5
[ "$(now)" = node-a ] || fail "the observe mode switched the rule"
[ "$(checked)" = "node-a " ] || fail "the observe mode repeated a failed check before its recheck time: $(checked)"
grep -q 'observe mode, not counted' "$W/logger.log" || fail "the observe mode does not log the failure"
if grep -q 'telegram' "$W/logger.log"; then fail "the URL of the check (it may hold a token) went to the log"; fi
api
printf 'F F F F F' >"$W/api/check-plan"
run 3 0
[ "$(now)" = node-a ] || fail "the observe mode switched the rule"
[ "$(checked)" = "node-a node-a node-a " ] || fail "the observe mode did not check again after the recheck time: $(checked)"

printf 'OK: app check\n'
