#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PROKOP_LIB="$ROOT_DIR/rust/src/router"
GENERATOR_MODULE=singbox/generator
PARSER_MODULE=subscription/parser
VALIDATOR_MODULE=config/validator
WORK_DIR="$(mktemp -d)"

cleanup() {
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

mkdir -p "$WORK_DIR/subscriptions"
cat >"$WORK_DIR/subscriptions/proxy-subscription-1.json" <<'JSON'
{
  "outbounds": [
    { "type": "socks", "tag": "germany", "server": "127.0.0.1", "server_port": 1101 },
    { "type": "socks", "tag": "germany", "server": "127.0.0.1", "server_port": 1102 },
    { "type": "socks", "tag": "bypass-out", "server": "127.0.0.1", "server_port": 1103 },
    { "type": "socks", "tag": "proxy-urltest-ut_name-out", "server": "127.0.0.1", "server_port": 1104 },
    { "type": "socks", "tag": "json-hop", "server": "127.0.0.1", "server_port": 1105 },
    { "type": "socks", "tag": "proxy-priority-pg_main-out", "server": "127.0.0.1", "server_port": 1106 },
    { "type": "socks", "tag": "dns-server", "server": "127.0.0.1", "server_port": 1107 }
  ]
}
JSON
printf '%s\n' 'https://duplicate.example/sub' >"$WORK_DIR/subscriptions/proxy-subscription-1.url"
: >"$WORK_DIR/subscriptions/proxy-subscription-1.user_agent"

cat >"$WORK_DIR/runtime-tags.json" <<'JSON'
{
  "settings": { ".name": "settings", ".type": "settings", "log_level": "warn" },
  "section": [
    {
      ".name": "proxy",
      ".type": "section",
      "enabled": "1",
      "action": "connection",
      "subscription_urls": [ "https://duplicate.example/sub" ],
      "interfaces": [ "wg0" ],
      "outbound_jsons": [
        "{\"type\":\"socks\",\"tag\":\"germany\",\"server\":\"127.0.0.1\",\"server_port\":1201}",
        "{\"type\":\"socks\",\"tag\":\"germany\",\"server\":\"127.0.0.1\",\"server_port\":1203}",
        "{\"type\":\"direct\",\"tag\":\"direct-out\"}",
        "{\"type\":\"socks\",\"tag\":\"json-hop\",\"server\":\"127.0.0.1\",\"server_port\":1202}",
        "{\"type\":\"selector\",\"tag\":\"json-group\",\"outbounds\":[\"proxy-json-4-out\",\"direct-out\"],\"default\":\"json-hop\"}",
        "{\"type\":\"direct\",\"tag\":\"service-mixed-in\"}"
      ],
      "domain_suffix": [ "example.org" ]
    },
    {
      ".name": "backup",
      ".type": "section",
      "enabled": "1",
      "action": "connection",
      "outbound_jsons": [
        "{\"type\":\"socks\",\"tag\":\"json-hop\",\"server\":\"127.0.0.1\",\"server_port\":1301}"
      ],
      "domain_suffix": [ "backup.example.org" ]
    }
  ],
  "urltest": [
    {
      ".name": "ut_name",
      ".type": "urltest",
      "section": "proxy",
      "name": "By name",
      "filter_mode": "include",
      "include_outbounds": [ "germany", "wg0", "json-hop" ]
    },
    {
      ".name": "ut_regex",
      ".type": "urltest",
      "section": "proxy",
      "name": "By regex",
      "filter_mode": "include",
      "include_regex": [ "^germany$" ]
    }
  ],
  "priority_group": [
    {
      ".name": "pg_main",
      ".type": "priority_group",
      "section": "proxy",
      "name": "Priority"
    }
  ],
  "priority_level": [
    {
      ".name": "pl_main",
      ".type": "priority_level",
      "group": "pg_main",
      "name": "All",
      "order": "0",
      "filter_mode": "disabled"
    }
  ]
}
JSON

runtime_config="$WORK_DIR/runtime-config.json"
mkdir -p "$runtime_config.section-cache"
TMP_SUBSCRIPTION_FOLDER="$WORK_DIR/subscriptions" \
  "$PROKOP_RUST_CORE" router-v1 "$GENERATOR_MODULE" "$PROKOP_LIB" generate-config-fixture \
    "$WORK_DIR/runtime-tags.json" "$runtime_config" "127.0.0.1" "0"

node -e '
let fs = require("fs");
let config = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
let proxy_cache = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
let backup_cache = JSON.parse(fs.readFileSync(process.argv[3], "utf8"));
let by_tag = {};
let count = 0;
for (let outbound of config.outbounds || []) {
  if (by_tag[outbound.tag]) throw new Error("duplicate generated outbound tag: " + outbound.tag + "\n");
  by_tag[outbound.tag] = outbound;
  count++;
}
if (Object.keys(by_tag).length != count) throw new Error("generated outbound tags are not globally unique\n");
for (let tag of ["direct-out", "bypass-out", "proxy-out", "backup-out", "germany", "germany-1", "germany-2", "germany-3", "bypass-out-1", "dns-server-1", "service-mixed-in-1", "proxy-urltest-ut_name-out-1", "proxy-priority-pg_main-out-1", "proxy-interface-1-out", "direct-out-1", "json-hop", "json-hop-1", "json-hop-2", "json-group", "proxy-urltest-ut_name-out", "proxy-urltest-ut_regex-out", "proxy-priority-pg_main-out"]) if (!by_tag[tag]) throw new Error("missing allocated outbound tag: " + tag + "\n");
let json_group = by_tag["json-group"];
if ((json_group.outbounds || []).length != 2 || json_group.outbounds[0] != "json-hop-1" || json_group.outbounds[1] != "direct-out-1") throw new Error("JSON outbound references were not rewritten to allocated tags\n");
if (json_group.default != "json-hop-1") throw new Error("JSON selector default was not rewritten to its allocated tag\n");
let name_group = by_tag["proxy-urltest-ut_name-out"];
let regex_group = by_tag["proxy-urltest-ut_regex-out"];
if ((name_group.outbounds || []).length != 7) throw new Error("display-name filter did not select duplicate subscription, JSON and interface outbounds\n");
for (let tag of ["germany", "germany-1", "germany-2", "germany-3", "proxy-interface-1-out", "json-hop", "json-hop-1"]) if (name_group.outbounds.indexOf(tag) < 0) throw new Error("display-name filter is missing " + tag + "\n");
if ((regex_group.outbounds || []).length != 4) throw new Error("display-name regex did not collapse runtime suffixes\n");
for (let tag of ["germany", "germany-1", "germany-2", "germany-3"]) if (regex_group.outbounds.indexOf(tag) < 0) throw new Error("display-name regex is missing " + tag + "\n");
let names = proxy_cache.outboundMetadata.names || {};
for (let tag of ["germany", "germany-1", "germany-2", "germany-3"]) if (names[tag] != "germany") throw new Error("runtime suffix leaked into display name for " + tag + "\n");
if (names["proxy-interface-1-out"] != "wg0" || names["json-hop"] != "json-hop" || names["json-hop-1"] != "json-hop") throw new Error("interface or JSON display tag metadata is missing\n");
if (names["bypass-out-1"] != "bypass-out" || names["dns-server-1"] != "dns-server" || names["service-mixed-in-1"] != "service-mixed-in" || names["proxy-urltest-ut_name-out-1"] != "proxy-urltest-ut_name-out" || names["proxy-priority-pg_main-out-1"] != "proxy-priority-pg_main-out") throw new Error("system-tag collision suffix leaked into display metadata\n");
if ((backup_cache.outboundMetadata.names || {})["json-hop-2"] != "json-hop") throw new Error("cross-section JSON tag allocation or display metadata is invalid\n");
' -- "$runtime_config" "$runtime_config.section-cache/proxy.json" \
  "$runtime_config.section-cache/backup.json" || fail "runtime outbound tag allocation"

cat >"$WORK_DIR/duplicate-json-tags.json" <<'JSON'
{
  "settings": { ".name": "settings", ".type": "settings" },
  "section": [
    {
      ".name": "proxy",
      ".type": "section",
      "enabled": "1",
      "action": "connection",
      "outbound_jsons": [
        "{\"type\":\"direct\",\"tag\":\"same\"}",
        "{\"type\":\"direct\",\"tag\":\"same\"}"
      ],
      "domain_suffix": [ "example.org" ]
    }
  ]
}
JSON

cat >"$WORK_DIR/tagless-json.json" <<'JSON'
{
  "settings": { ".name": "settings", ".type": "settings" },
  "section": [
    {
      ".name": "proxy",
      ".type": "section",
      "enabled": "1",
      "action": "connection",
      "outbound_jsons": [ "{\"type\":\"direct\"}" ],
      "domain_suffix": [ "example.org" ]
    }
  ]
}
JSON

validate_rejects() {
  local fixture="$1"
  local expected="$2"
  local output
  local normalized
  normalized="$WORK_DIR/validator-$(basename "$fixture")"
  node - "$fixture" "$normalized" <<'JS'
const fs = require('fs');
const input = JSON.parse(fs.readFileSync(process.argv[2], 'utf8'));
input.settings.dns_server = ['77.88.8.8'];
input.settings.bootstrap_dns_server = ['77.88.8.8'];
input.settings.yacd_secret_key ??= 'test-clash-secret';
fs.writeFileSync(process.argv[3], JSON.stringify(input));
JS
  if output="$("$PROKOP_RUST_CORE" router-v1 "$VALIDATOR_MODULE" "$PROKOP_LIB" \
      validate-runtime-fixture "$normalized" '{}' 2>/dev/null)"; then
    fail "validator accepted $fixture"
  fi
  printf '%s\n' "$output" | grep -Fq "$expected" ||
    fail "validator message for $fixture does not contain: $expected"
}

validate_rejects "$WORK_DIR/duplicate-json-tags.json" "duplicate JSON outbound tag 'same'"
validate_rejects "$WORK_DIR/tagless-json.json" "JSON outbound without a non-empty tag"

cat >"$WORK_DIR/xray-duplicates.json" <<'JSON'
[
  {
    "outbounds": [
      {
        "protocol": "socks",
        "tag": "germany",
        "settings": { "servers": [ { "address": "127.0.0.1", "port": 1401 } ] }
      }
    ]
  },
  {
    "outbounds": [
      {
        "protocol": "socks",
        "tag": "germany",
        "settings": { "servers": [ { "address": "127.0.0.1", "port": 1402 } ] }
      }
    ]
  }
]
JSON

"$PROKOP_RUST_CORE" router-v1 "$PARSER_MODULE" "$PROKOP_LIB" normalize-content \
  "$WORK_DIR/xray-duplicates.json" "$WORK_DIR/xray-normalized.json"
node -e '
let fs = require("fs");
let value = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
let outbounds = value.outbounds || [];
if (outbounds.length != 2 || outbounds[0].tag != "germany" || outbounds[1].tag != "germany-1") throw new Error("Xray duplicate runtime tags were not allocated\n");
if (outbounds[0].remark != "germany" || outbounds[1].remark != "germany") throw new Error("Xray runtime suffix leaked into user-visible names\n");
' -- "$WORK_DIR/xray-normalized.json" || fail "Xray duplicate display names"

cat >"$WORK_DIR/xray-unsupported-flow.json" <<'JSON'
{
  "outbounds": [
    { "protocol": "vless", "tag": "proxy-bad", "settings": { "vnext": [ {
      "address": "bad.example.com", "port": 443, "users": [ {
        "id": "11111111-1111-4111-8111-111111111111", "flow": "xtls-rprx-vision-udp443"
      } ]
    } ] } },
    { "protocol": "socks", "tag": "proxy-good", "settings": {
      "servers": [ { "address": "127.0.0.1", "port": 1080 } ]
    } }
  ],
  "routing": {
    "balancers": [ { "tag": "auto", "selector": [ "proxy-" ] } ]
  }
}
JSON

"$PROKOP_RUST_CORE" router-v1 "$PARSER_MODULE" "$PROKOP_LIB" normalize-content \
  "$WORK_DIR/xray-unsupported-flow.json" "$WORK_DIR/xray-supported.json"
node -e '
let fs = require("fs");
let outbounds = JSON.parse(fs.readFileSync(process.argv[1], "utf8")).outbounds || [];
let good = false;
for (let outbound of outbounds) {
  if (outbound.flow == "xtls-rprx-vision-udp443" || outbound.tag == "proxy-bad") throw new Error("unsupported Xray VLESS flow was retained\n");
  if (outbound.type == "urltest") for (let tag of outbound.outbounds || []) if (tag == "proxy-bad") throw new Error("URLTest retained a reference to an unsupported Xray VLESS outbound\n");else if (tag == "proxy-good") good = true;
}
if (!good) throw new Error("supported Xray outbound was removed with the unsupported flow\n");
' -- "$WORK_DIR/xray-supported.json" || fail "Xray unsupported VLESS flow filtering"

printf 'outbound tag checks passed\n'
