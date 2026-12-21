#!/usr/bin/env bash
set -eo pipefail

# Issue #11: with settings.subscription_hot_update on and sing-box-extended
# 2.7.3 or newer, the servers of subscription rules sit in provider files
# that the running core reloads in place (singbox/providers).
#
# 1. The generator names a rule's servers "<rule>/<name>" with the option on
#    and a supporting core, and as before otherwise.
# 2. The conversion moves them into providers only where the result means
#    the same as config.json (groups by provider and an exact include regex,
#    a default that stays first), and refuses everything else.
# 3. prepare-runtime writes the derived configuration and the provider
#    files before a start; an older core gets config.json as it is.
# 4. hot-apply writes only provider files, and only when the derived
#    configuration is unchanged; a core that does not take a new file gets
#    the previous one back and the update falls back to a restart.
#
# The core is a stub: curl answers the Clash API with the provider file the
# "core" last loaded, and loads the current one only when told to.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROKOP_LIB="$ROOT_DIR/rust/src/router"
GENERATOR=singbox/generator
PROVIDERS=singbox/providers
WORK_DIR="$(mktemp -d)"
EXTENDED="1.14.6-extended-2.7.4"

cleanup() { rm -rf "$WORK_DIR"; }
trap cleanup EXIT
fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }

mkdir -p "$WORK_DIR/bin" "$WORK_DIR/subscriptions" "$WORK_DIR/run" "$WORK_DIR/core"
printf '#!/bin/sh\nexit 0\n' >"$WORK_DIR/bin/logger"
# `env ... sing-box -c <path> check`: refuses providers while
# $REFUSE_PROVIDERS exists, as a core that does not know them would.
cat >"$WORK_DIR/bin/sing-box" <<'SH'
#!/bin/sh
[ "$1" = -c ] && [ -e "$REFUSE_PROVIDERS" ] && grep -q '"providers"' "$2" && { echo "unknown field providers"; exit 1; }
exit 0
SH
# The Clash API of the core: GET /providers/proxies/<rule> answers what
# the core loaded. The core loads the current provider file when
# $CORE_TAKES exists, and keeps what it had otherwise.
cat >"$WORK_DIR/bin/curl" <<'SH'
#!/bin/sh
url=""
for arg in "$@"; do case "$arg" in http*|*:9090/*) url="$arg" ;; esac; done
rule="${url##*/providers/proxies/}"
[ "$rule" != "$url" ] || exit 7
file="$PROKOP_SING_BOX_PROVIDER_DIR/$rule.json"
loaded="$CORE_DIR/$rule.json"
[ -f "$file" ] || { printf '{"message":"not found"}'; exit 0; }
if [ ! -f "$loaded" ] || { [ -e "$CORE_TAKES" ] && ! cmp -s "$file" "$loaded"; }; then
  cp "$file" "$loaded"
  date +%s%N >"$loaded.at"
fi
node -e '
let fs = require("fs");
let rule = process.argv[1];
let doc = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
process.stdout.write([JSON.stringify({
  type: "Proxy",
  vehicleType: "Local",
  name: rule,
  proxies: doc.outbounds.map(o => ({
    name: rule + "/" + o.tag,
    type: o.type
  })),
  updatedAt: fs.readFileSync(process.argv[2] + ".at", "utf8").trim()
})].join(""));
' -- "$rule" "$loaded"
SH
chmod +x "$WORK_DIR/bin/"*

export PATH="$WORK_DIR/bin:$PATH"
export PROKOP_LIB
export PROKOP_RUNTIME_STATE_DIR="$WORK_DIR/run"
export PROKOP_SING_BOX_PROVIDER_DIR="$WORK_DIR/run/sing-box-providers"
export PROKOP_SING_BOX_RUNTIME_CONFIG="$WORK_DIR/run/sing-box-runtime.json"
export PROKOP_SING_BOX_USER_DECISION_FILE="$WORK_DIR/run/sing-box-user"
export PROKOP_PROVIDER_VERIFY_SECONDS=3
export CORE_DIR="$WORK_DIR/core" CORE_TAKES="$WORK_DIR/core-takes" REFUSE_PROVIDERS="$WORK_DIR/refuse-providers"
export TMP_SUBSCRIPTION_FOLDER="$WORK_DIR/subscriptions"

# --- 1. The generator --------------------------------------------------------

write_servers() {
  # $1: port of "Oslo"; $2: an extra server tag, or "".
  {
    printf '{"outbounds":[\n'
    printf ' {"type":"vless","tag":"Riga 1","server":"192.0.2.10","server_port":443,"uuid":"00000000-0000-4000-8000-000000000001"},\n'
    printf ' {"type":"vless","tag":"Riga (2)","server":"192.0.2.11","server_port":443,"uuid":"00000000-0000-4000-8000-000000000002"},\n'
    [ -n "$2" ] && printf ' {"type":"trojan","tag":"%s","server":"192.0.2.13","server_port":443,"password":"other"},\n' "$2"
    printf ' {"type":"trojan","tag":"Oslo","server":"192.0.2.12","server_port":%s,"password":"secret"}\n' "$1"
    printf ']}\n'
  } >"$WORK_DIR/subscriptions/vpn-subscription-1.json"
}
write_servers 443 ""
printf 'https://sub.example/vpn\n' >"$WORK_DIR/subscriptions/vpn-subscription-1.url"
: >"$WORK_DIR/subscriptions/vpn-subscription-1.user_agent"

fixture() {
  # $1: subscription_hot_update; $2: a URLTest include regex or "".
  local urltest=""
  [ -n "$2" ] && urltest=",\"urltest_enabled\":\"1\",\"urltest_check_interval\":\"3m\",\"urltest_tolerance\":\"50\",\"urltest_filter_mode\":\"include\",\"urltest_include_regex\":[\"$2\"]"
  cat <<JSON
{"settings":{".name":"settings",".type":"settings","dns_server":"1.1.1.1","service_listen_address":"127.0.0.1","subscription_hot_update":"$1"},
 "section":[{".name":"vpn",".type":"section","enabled":"1","action":"connection","proxy_config_type":"subscription"$urltest}],
 "subscription_url":[{".name":"s1",".type":"subscription_url","section":"vpn","url":"https://sub.example/vpn"}]}
JSON
}
generate() {
  # $1: fixture, $2: output, $3: sing-box version
  "$PROKOP_RUST_CORE" router-v1 "$GENERATOR" "$PROKOP_LIB" generate-config-fixture "$1" "$2" 127.0.0.1 0 1 "" "$3" >"$WORK_DIR/generate.log" 2>&1 ||
    fail "generation failed: $(cat "$WORK_DIR/generate.log")"
}
tags() {
  node -e '
let c = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
process.stdout.write([c.outbounds.filter(o => ["vless", "trojan"].indexOf(o.type) >= 0).map(o => o.tag).join(","), "\n"].join(""));
' -- "$1"
}

fixture 1 "" >"$WORK_DIR/on.json"
fixture 0 "" >"$WORK_DIR/off.json"
fixture 1 Riga >"$WORK_DIR/filtered.json"
generate "$WORK_DIR/on.json" "$WORK_DIR/on-config.json" "$EXTENDED"
[ "$(tags "$WORK_DIR/on-config.json")" = "vpn/Riga 1,vpn/Riga (2),vpn/Oslo" ] ||
  fail "servers are not named by their rule with the option on: $(tags "$WORK_DIR/on-config.json")"
generate "$WORK_DIR/off.json" "$WORK_DIR/off-config.json" "$EXTENDED"
[ "$(tags "$WORK_DIR/off-config.json")" = "Riga 1,Riga (2),Oslo" ] ||
  fail "servers were renamed with the option off: $(tags "$WORK_DIR/off-config.json")"
generate "$WORK_DIR/on.json" "$WORK_DIR/old-core-config.json" "1.14.3-extended-2.7.2"
[ "$(tags "$WORK_DIR/old-core-config.json")" = "Riga 1,Riga (2),Oslo" ] ||
  fail "servers were renamed for a core without providers: $(tags "$WORK_DIR/old-core-config.json")"
generate "$WORK_DIR/on.json" "$WORK_DIR/upstream-config.json" "1.12.12"
[ "$(tags "$WORK_DIR/upstream-config.json")" = "Riga 1,Riga (2),Oslo" ] ||
  fail "servers were renamed for upstream sing-box"

# --- 2. The conversion ---------------------------------------------------------

convert() { "$PROKOP_RUST_CORE" router-v1 "$PROVIDERS" "$PROKOP_LIB" convert-fixture "$1" "${2:-vpn}"; }

generate "$WORK_DIR/filtered.json" "$WORK_DIR/filtered-config.json" "$EXTENDED"
convert "$WORK_DIR/on-config.json" >"$WORK_DIR/on-converted.json"
convert "$WORK_DIR/filtered-config.json" >"$WORK_DIR/filtered-converted.json"
node -e '
let fs = require("fs");
function load(p) {
  return JSON.parse(fs.readFileSync(p, "utf8"));
}
function assert(c, m) {
  if (!c) throw new Error(m + "\n");
}
function group(config, tag) {
  for (let o of config.outbounds) if (o.tag == tag) return o;
  return null;
}
let all = load(process.argv[1]);
assert(all.converted === true, "a plain subscription rule was not converted: " + all.reason);
let c = all.config;
assert(c.outbounds.filter(o => o.tag.indexOf("vpn/") == 0).length == 0, "servers stayed in the configuration");
assert(JSON.stringify(c.providers) == JSON.stringify([{
  type: "local",
  tag: "vpn",
  path: process.argv[3] + "/vpn.json"
}]), "provider definition: " + JSON.stringify(c.providers));
assert(JSON.stringify(all.providers.vpn.map(o => o.tag)) == JSON.stringify(["Riga 1", "Riga (2)", "Oslo"]), "provider servers keep their order under their names within the rule");
let selector = group(c, "vpn-out");
assert(selector.include == null, "a selector of every server needs no include regex");
assert(JSON.stringify(selector.providers) == JSON.stringify(["vpn"]) && selector.outbounds.length == 0, "selector by provider");
assert(selector.default == null, "the default that is the first server is the first member without it");
let narrowed = load(process.argv[2]);
assert(narrowed.converted === true, "a filtered URLTest rule was not converted: " + narrowed.reason);
let urltest = group(narrowed.config, "vpn-urltest-out");
assert(urltest.include == "^(?:vpn/Riga 1|vpn/Riga \\(2\\))$", "exact, escaped include regex: " + urltest.include);
assert(urltest.outbounds.length == 0, "urltest members come from the provider");
let main = group(narrowed.config, "vpn-out");
assert(main.default == "vpn-urltest-out", "a default that is no server stays");
assert(JSON.stringify(main.outbounds) == JSON.stringify(["vpn-urltest-out"]), "own members stay explicit");
' -- "$WORK_DIR/on-converted.json" "$WORK_DIR/filtered-converted.json" "$PROKOP_SING_BOX_PROVIDER_DIR" ||
  fail "conversion of generated configurations"

# Configurations the conversion must refuse.
refused() {
  # $1: description; $2: configuration JSON
  printf '%s\n' "$2" >"$WORK_DIR/case.json"
  convert "$WORK_DIR/case.json" >"$WORK_DIR/case-result.json"
  node -e '
let r = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
process.exit(r.converted === false && r.reason != "" ? 0 : 1);
' -- \
    "$WORK_DIR/case-result.json" || fail "$1 was converted: $(cat "$WORK_DIR/case-result.json")"
}
A='{"type":"socks","tag":"vpn/a","server":"192.0.2.1","server_port":1080}'
B='{"type":"socks","tag":"vpn/b","server":"192.0.2.2","server_port":1080}'
refused "a route rule naming a server" \
  "{\"outbounds\":[$A,$B,{\"type\":\"selector\",\"tag\":\"vpn-out\",\"outbounds\":[\"vpn/a\",\"vpn/b\"]}],\"route\":{\"rules\":[{\"domain\":[\"x.example\"],\"outbound\":\"vpn/b\"}]}}"
refused "another outbound whose detour is a server" \
  "{\"outbounds\":[$A,$B,{\"type\":\"socks\",\"tag\":\"chain\",\"server\":\"192.0.2.3\",\"server_port\":1080,\"detour\":\"vpn/a\"},{\"type\":\"selector\",\"tag\":\"vpn-out\",\"outbounds\":[\"vpn/a\",\"vpn/b\"]}]}"
refused "a server whose detour is another server" \
  "{\"outbounds\":[{\"type\":\"socks\",\"tag\":\"vpn/a\",\"server\":\"192.0.2.1\",\"server_port\":1080,\"detour\":\"vpn/b\"},$B,{\"type\":\"selector\",\"tag\":\"vpn-out\",\"outbounds\":[\"vpn/a\",\"vpn/b\"]}]}"
refused "a selector whose default server would not come first" \
  "{\"outbounds\":[$A,$B,{\"type\":\"selector\",\"tag\":\"vpn-out\",\"outbounds\":[\"vpn/a\",\"vpn/b\"],\"default\":\"vpn/b\"}]}"
refused "a selector whose default server follows its own members" \
  "{\"outbounds\":[$A,$B,{\"type\":\"direct\",\"tag\":\"direct-out\"},{\"type\":\"selector\",\"tag\":\"vpn-out\",\"outbounds\":[\"direct-out\",\"vpn/a\"],\"default\":\"vpn/a\"}]}"
refused "a urltest in an order of its own" \
  "{\"outbounds\":[$A,$B,{\"type\":\"urltest\",\"tag\":\"vpn-urltest-out\",\"outbounds\":[\"vpn/b\",\"vpn/a\"]}]}"
refused "a server of a type a provider skips" \
  "{\"outbounds\":[{\"type\":\"direct\",\"tag\":\"vpn/a\"},$B,{\"type\":\"selector\",\"tag\":\"vpn-out\",\"outbounds\":[\"vpn/a\",\"vpn/b\"]}]}"
refused "a configuration without servers of the rule" \
  '{"outbounds":[{"type":"direct","tag":"direct-out"}]}'

# --- 3. prepare-runtime ------------------------------------------------------

{
  printf 'prokop.settings=settings\nprokop.settings.subscription_hot_update=1\n'
  printf 'prokop.settings.config_path=%s\n' "$WORK_DIR/config.json"
  printf 'prokop.vpn=section\nprokop.vpn.enabled=1\n'
  printf 'sing-box.main=sing-box\nsing-box.main.conffile=%s\n' "$PROKOP_SING_BOX_RUNTIME_CONFIG"
} >"$WORK_DIR/uci.state"
export PROKOP_UCI_STATE_FILE="$WORK_DIR/uci.state"

prepare() { "$PROKOP_RUST_CORE" router-v1 "$PROVIDERS" "$PROKOP_LIB" prepare-runtime "$WORK_DIR/config.json" "$1"; }
cp "$WORK_DIR/on-config.json" "$WORK_DIR/config.json"

[ "$("$PROKOP_RUST_CORE" router-v1 "$PROVIDERS" "$PROKOP_LIB" conffile "$WORK_DIR/config.json")" = "$PROKOP_SING_BOX_RUNTIME_CONFIG" ] ||
  fail "sing-box does not run the derived configuration with the option on"

prepare "1.14.3-extended-2.7.2" || fail "prepare-runtime failed for an older core"
cmp -s "$WORK_DIR/config.json" "$PROKOP_SING_BOX_RUNTIME_CONFIG" ||
  fail "a core without providers does not run config.json as it is"
[ -z "$(ls -A "$PROKOP_SING_BOX_PROVIDER_DIR" 2>/dev/null)" ] || fail "provider files were left for a core without providers"

prepare "$EXTENDED" || fail "prepare-runtime failed"
grep -q '"providers"' "$PROKOP_SING_BOX_RUNTIME_CONFIG" || fail "the derived configuration has no providers"
grep -q '"Oslo"' "$PROKOP_SING_BOX_PROVIDER_DIR/vpn.json" || fail "the provider file has no servers"
cmp -s "$WORK_DIR/on-config.json" "$WORK_DIR/config.json" || fail "prepare-runtime changed config.json"

# A configuration the core refuses with providers runs as config.json.
touch "$REFUSE_PROVIDERS"
prepare "$EXTENDED" || fail "prepare-runtime failed on a refused check"
cmp -s "$WORK_DIR/config.json" "$PROKOP_SING_BOX_RUNTIME_CONFIG" ||
  fail "a configuration the core refuses with providers does not fall back to config.json"
[ -z "$(ls -A "$PROKOP_SING_BOX_PROVIDER_DIR" 2>/dev/null)" ] || fail "provider files were left after a refused check"
rm -f "$REFUSE_PROVIDERS"
prepare "$EXTENDED" || fail "prepare-runtime failed again"

# --- 4. hot-apply --------------------------------------------------------------

hot_apply() { "$PROKOP_RUST_CORE" router-v1 "$PROVIDERS" "$PROKOP_LIB" hot-apply "$1" "$EXTENDED"; }
provider_hash() { md5sum "$PROKOP_SING_BOX_PROVIDER_DIR/vpn.json" | cut -d' ' -f1; }
runtime_hash() { md5sum "$PROKOP_SING_BOX_RUNTIME_CONFIG" | cut -d' ' -f1; }
# The core loads the file sing-box started with.
touch "$CORE_TAKES"
curl "http://127.0.0.1:9090/providers/proxies/vpn" >/dev/null

# a) A changed server: applied in place, the derived configuration unchanged.
write_servers 8443 ""
generate "$WORK_DIR/on.json" "$WORK_DIR/stage.json" "$EXTENDED"
before_runtime="$(runtime_hash)"
status=0; hot_apply "$WORK_DIR/stage.json" || status=$?
[ "$status" = 0 ] || fail "a changed server was not applied in place (status $status)"
grep -q '"server_port": 8443' "$PROKOP_SING_BOX_PROVIDER_DIR/vpn.json" || fail "the provider file was not updated"
[ "$(runtime_hash)" = "$before_runtime" ] || fail "an update in place rewrote the derived configuration"

# b) An added server joins the selector of every server in place.
write_servers 8443 "Tallinn"
generate "$WORK_DIR/on.json" "$WORK_DIR/stage.json" "$EXTENDED"
status=0; hot_apply "$WORK_DIR/stage.json" || status=$?
[ "$status" = 0 ] || fail "an added server was not applied in place (status $status)"
grep -q '"Tallinn"' "$PROKOP_SING_BOX_PROVIDER_DIR/vpn.json" || fail "the added server is not in the provider file"

# c) A removed server, in place too.
write_servers 8443 ""
generate "$WORK_DIR/on.json" "$WORK_DIR/stage.json" "$EXTENDED"
status=0; hot_apply "$WORK_DIR/stage.json" || status=$?
[ "$status" = 0 ] || fail "a removed server was not applied in place (status $status)"
grep -q '"Tallinn"' "$PROKOP_SING_BOX_PROVIDER_DIR/vpn.json" && fail "the removed server is still in the provider file"

# d) A core that does not take the new file: the previous file is put back
#    and the update restarts sing-box.
rm -f "$CORE_TAKES"
before="$(provider_hash)"
write_servers 9443 ""
generate "$WORK_DIR/on.json" "$WORK_DIR/stage.json" "$EXTENDED"
status=0; hot_apply "$WORK_DIR/stage.json" || status=$?
[ "$status" = 3 ] || fail "an update the core did not take was not left to a restart (status $status)"
[ "$(provider_hash)" = "$before" ] || fail "the previous provider file was not put back"
touch "$CORE_TAKES"

# e) A change beyond the servers (a filtered URLTest appears): not in place,
#    nothing written.
generate "$WORK_DIR/filtered.json" "$WORK_DIR/stage.json" "$EXTENDED"
before="$(provider_hash)"
status=0; hot_apply "$WORK_DIR/stage.json" || status=$?
[ "$status" = 3 ] || fail "a changed group structure was applied in place (status $status)"
[ "$(provider_hash)" = "$before" ] && [ "$(runtime_hash)" = "$before_runtime" ] ||
  fail "an update that needs a restart wrote provider files"

# f) sing-box not on the derived configuration yet: a restart.
sed -i "s|^sing-box.main.conffile=.*|sing-box.main.conffile=$WORK_DIR/config.json|" "$WORK_DIR/uci.state"
write_servers 7443 ""
generate "$WORK_DIR/on.json" "$WORK_DIR/stage.json" "$EXTENDED"
status=0; hot_apply "$WORK_DIR/stage.json" || status=$?
[ "$status" = 3 ] || fail "an update was applied in place while sing-box runs config.json (status $status)"

# g) The option off: a restart, and sing-box runs config.json.
sed -i "s|^sing-box.main.conffile=.*|sing-box.main.conffile=$PROKOP_SING_BOX_RUNTIME_CONFIG|; s|^prokop.settings.subscription_hot_update=.*|prokop.settings.subscription_hot_update=0|" "$WORK_DIR/uci.state"
status=0; hot_apply "$WORK_DIR/stage.json" || status=$?
[ "$status" = 3 ] || fail "an update was applied in place with the option off (status $status)"
[ "$("$PROKOP_RUST_CORE" router-v1 "$PROVIDERS" "$PROKOP_LIB" conffile "$WORK_DIR/config.json")" = "$WORK_DIR/config.json" ] ||
  fail "sing-box does not run config.json with the option off"

printf 'subscription_hot_update: PASS\n'
