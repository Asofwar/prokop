#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROKOP_LIB="$ROOT_DIR/rust/src/router"
PARSER_MODULE=subscription/parser
GENERATOR_MODULE=singbox/generator
CACHE_MODULE=subscription/cache
WORK_DIR="$(mktemp -d)"

cleanup() {
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}


normalize_subscription() {
  local input="$1"
  local output="$2"
  "$PROKOP_RUST_CORE" router-v1 "$PARSER_MODULE" "$PROKOP_LIB" normalize-content "$input" "$output"
}

prepare_subscription_cache() {
  local section="$1"
  local index="$2"
  local url="$3"
  local normalized_json="$4"
  local source="$WORK_DIR/subscriptions/${section}-subscription-${index}"

  mkdir -p "$WORK_DIR/subscriptions"
  cp "$normalized_json" "${source}.json"
  printf '%s\n' "$url" >"${source}.url"
  : >"${source}.user_agent"
}

generate_config() {
  local fixture="$1"
  local output="$2"
  mkdir -p "${output}.section-cache"
  TMP_SUBSCRIPTION_FOLDER="$WORK_DIR/subscriptions" \
    PROKOP_SUBSCRIPTION_METADATA_DIR="$WORK_DIR/metadata" \
    "$PROKOP_RUST_CORE" router-v1 "$GENERATOR_MODULE" "$PROKOP_LIB" generate-config-fixture \
      "$fixture" "$output" "127.0.0.1"
}

cat >"$WORK_DIR/xray.json" <<'JSON'
{
  "meta": {
    "serverDescription": "Upstream Tube"
  },
  "remarks": "Latvia group",
  "burstObservatory": {
    "pingConfig": {
      "destination": "https://www.gstatic.com/generate_204",
      "interval": "120s",
      "timeout": "3s",
      "sampling": 2
    }
  },
  "routing": {
    "balancers": [
      {
        "tag": "latvia-balancer",
        "selector": [ "lv-" ],
        "strategy": {
          "type": "leastLoad",
          "settings": {
            "tolerance": 0.7,
            "maxRTT": "1.5s"
          }
        }
      }
    ]
  },
  "outbounds": [
    {
      "protocol": "vless",
      "tag": "lv-🇱🇻 Riga A",
      "settings": {
        "vnext": [
          {
            "address": "riga-a.example",
            "port": 443,
            "users": [
              {
                "id": "00000000-0000-4000-8000-000000000001",
                "encryption": "none"
              }
            ]
          }
        ]
      },
      "streamSettings": {
        "security": "tls",
        "tlsSettings": {
          "serverName": "riga-a.example"
        }
      }
    },
    {
      "protocol": "vless",
      "tag": "lv-🇱🇻 Riga B",
      "settings": {
        "vnext": [
          {
            "address": "riga-b.example",
            "port": 443,
            "users": [
              {
                "id": "00000000-0000-4000-8000-000000000002",
                "encryption": "none"
              }
            ]
          }
        ]
      },
      "streamSettings": {
        "security": "tls",
        "tlsSettings": {
          "serverName": "riga-b.example"
        }
      }
    }
  ]
}
JSON

mkdir -p "$WORK_DIR/metadata"
: >"$WORK_DIR/xray.headers"
"$PROKOP_RUST_CORE" router-v1 "$PARSER_MODULE" "$PROKOP_LIB" metadata-extract-ui-file \
  "$WORK_DIR/xray.headers" "$WORK_DIR/xray.json" "$WORK_DIR/metadata/proxy.json"
node -e '
let fs = require("fs");
let metadata = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
if (metadata.serverDescription != "Upstream Tube") throw new Error("missing Xray server description\n");
' -- "$WORK_DIR/metadata/proxy.json" ||
  fail "Xray meta.serverDescription must be extracted into subscription metadata"

xray_normalized="$WORK_DIR/xray-normalized.json"
normalize_subscription "$WORK_DIR/xray.json" "$xray_normalized"

node -e '
let fs = require("fs");
let value = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
let group = null;
for (let outbound of value.outbounds || []) if (outbound.type == "urltest") group = outbound;
if (!group) throw new Error("missing xray urltest group\n");
if (group.url != "https://www.gstatic.com/generate_204") throw new Error("xray urltest url was not preserved\n");
if (group.interval != "120s") throw new Error("xray urltest interval was not preserved\n");
if (group.tolerance != 175) throw new Error("xray urltest should use sing-box latency tolerance instead of Xray failure ratio\n");
if (group.idle_timeout != "30m") throw new Error("xray urltest idle timeout default was not applied\n");
if (group.interrupt_exist_connections !== true) throw new Error("xray urltest should interrupt existing connections when selection changes\n");
for (let child of group.outbounds || []) if (child.substr(0, 5) == "xray-") throw new Error("xray urltest child tags should preserve source names when unique\n");
' -- "$xray_normalized" || fail "xray normalized URLTest fields"

cat >"$WORK_DIR/xray-nodes.json" <<'JSON'
[
  {
    "remarks": "Amsterdam #1",
    "meta": { "serverDescription": "Upstream Tube" },
    "outbounds": [
      {
        "protocol": "vless",
        "tag": "proxy",
        "settings": {
          "vnext": [
            {
              "address": "ams-1.example",
              "port": 443,
              "users": [ { "id": "00000000-0000-4000-8000-000000000011", "encryption": "none" } ]
            }
          ]
        }
      }
    ]
  },
  {
    "remarks": "Amsterdam #2",
    "meta": { "serverDescription": "Upstream Backbone" },
    "outbounds": [
      {
        "protocol": "vless",
        "tag": "proxy",
        "settings": {
          "vnext": [
            {
              "address": "ams-2.example",
              "port": 443,
              "users": [ { "id": "00000000-0000-4000-8000-000000000012", "encryption": "none" } ]
            }
          ]
        }
      }
    ]
  }
]
JSON

xray_nodes_normalized="$WORK_DIR/xray-nodes-normalized.json"
normalize_subscription "$WORK_DIR/xray-nodes.json" "$xray_nodes_normalized"
node -e '
let fs = require("fs");
let value = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
let descriptions = {};
for (let outbound of value.outbounds || []) descriptions[outbound.remark] = outbound.__prokop_description;
if (descriptions["Amsterdam #1"] != "Upstream Tube") throw new Error("first Xray node description was not retained\n");
if (descriptions["Amsterdam #2"] != "Upstream Backbone") throw new Error("second Xray node description was not retained\n");
' -- "$xray_nodes_normalized" || fail "per-node Xray server descriptions"

prepare_subscription_cache proxy 1 "https://xray.example/sub" "$xray_normalized"
cat >"$WORK_DIR/xray-fixture.json" <<'JSON'
{
  "settings": {
    ".name": "settings",
    ".type": "settings",
    "log_level": "warn"
  },
  "section": [
    {
      ".name": "proxy",
      ".type": "section",
      "enabled": "1",
      "action": "proxy",
      "urltest_enabled": "1",
      "urltest_check_interval": "3m",
      "urltest_tolerance": "50",
      "urltest_filter_mode": "include",
      "urltest_include_regex": [ "Riga" ],
      "detect_server_country": "flag_emoji",
      "subscription_urls": [ "https://xray.example/sub" ]
    }
  ]
}
JSON

xray_config="$WORK_DIR/xray-config.json"
generate_config "$WORK_DIR/xray-fixture.json" "$xray_config"

cat >"$WORK_DIR/xray-reveal-urltest-fixture.json" <<'JSON'
{
  "settings": {
    ".name": "settings",
    ".type": "settings",
    "log_level": "warn"
  },
  "section": [
    {
      ".name": "proxy",
      ".type": "section",
      "enabled": "1",
      "action": "proxy",
      "urltest_enabled": "1",
      "urltest_check_interval": "3m",
      "urltest_tolerance": "50",
      "urltest_filter_mode": "include",
      "urltest_include_regex": [ "Riga" ],
      "detect_server_country": "flag_emoji",
      "subscription_urls": [ "https://xray.example/sub" ],
      "subscription_url_settings": "{\"https://xray.example/sub\":{\"hide_urltest_group_outbounds\":\"0\"}}"
    }
  ]
}
JSON

xray_reveal_urltest_config="$WORK_DIR/xray-reveal-urltest-config.json"
generate_config "$WORK_DIR/xray-reveal-urltest-fixture.json" "$xray_reveal_urltest_config"

cat >"$WORK_DIR/xray-group-name-filter-fixture.json" <<'JSON'
{
  "settings": {
    ".name": "settings",
    ".type": "settings",
    "log_level": "warn"
  },
  "section": [
    {
      ".name": "proxy",
      ".type": "section",
      "enabled": "1",
      "action": "proxy",
      "urltest_enabled": "1",
      "urltest_check_interval": "3m",
      "urltest_tolerance": "50",
      "urltest_filter_mode": "include",
      "urltest_include_outbounds": [ "Latvia group" ],
      "detect_server_country": "flag_emoji",
      "subscription_urls": [ "https://xray.example/sub" ],
      "subscription_url_settings": "{\"https://xray.example/sub\":{\"hide_urltest_group_outbounds\":\"0\"}}"
    }
  ]
}
JSON

xray_group_name_filter_config="$WORK_DIR/xray-group-name-filter-config.json"
if generate_config "$WORK_DIR/xray-group-name-filter-fixture.json" "$xray_group_name_filter_config" \
  >"$WORK_DIR/xray-group-name-filter.stdout" 2>"$WORK_DIR/xray-group-name-filter.stderr"; then
  fail "a URLTest group with no usable leaf outbound must fail closed"
fi
grep -Fq "has no usable proxy outbounds after filtering" "$WORK_DIR/xray-group-name-filter.stdout" "$WORK_DIR/xray-group-name-filter.stderr" ||
  fail "empty URLTest group must report its rule and fail-closed reason"

node -e '
let fs = require("fs");
function object_or_empty(value) {
  return typeof value == "object" ? value : {};
}
let config = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
let cache = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
let reveal_config = JSON.parse(fs.readFileSync(process.argv[3], "utf8"));
let imported = null;
let builtin = null;
let reveal_selector = null;
function contains(values, needle) {
  for (let value of values || []) if (value == needle) return true;
  return false;
}
for (let outbound of config.outbounds || []) {
  if (outbound.type == "urltest" && outbound.tag == "Latvia group") imported = outbound;
  if (outbound.type == "urltest" && outbound.tag == "proxy-urltest-out") builtin = outbound;
}
for (let outbound of reveal_config.outbounds || []) if (outbound.type == "selector" && outbound.tag == "proxy-out") reveal_selector = outbound;
if (!imported || imported.url != "https://www.gstatic.com/generate_204" || imported.interval != "120s") throw new Error("generated xray imported URLTest did not preserve subscription params\n");
if (imported.tolerance != 175 || imported.idle_timeout != "30m" || imported.interrupt_exist_connections !== true) throw new Error("generated xray imported URLTest is missing sing-box runtime defaults\n");
if (!builtin || (builtin.outbounds || []).length != 2) throw new Error("built-in URLTest should include two matched xray leaf outbounds\n");
for (let child of builtin.outbounds || []) if (child == "Latvia group") throw new Error("built-in URLTest must not use the xray group tag as a child\n");
for (let child of builtin.outbounds || []) if (child.substr(0, 5) == "xray-") throw new Error("built-in URLTest must not use artificial xray child tag prefixes\n");
let imported_cache = object_or_empty(cache.urltestGroups)["Latvia group"] || {};
if (object_or_empty(cache.outboundMetadata).descriptions["lv-🇱🇻 Riga A"] != null) throw new Error("virtual Xray host description must not be assigned to injected leaf outbounds\n");
if (imported_cache.url != "https://www.gstatic.com/generate_204" || imported_cache.interval != "120s") throw new Error("section cache is missing imported xray URLTest params\n");
if (imported_cache.tolerance != 175 || imported_cache.idle_timeout != "30m" || imported_cache.interrupt_exist_connections !== true) throw new Error("section cache is missing imported xray URLTest runtime defaults\n");
if ((object_or_empty(cache.urltestGroups)["proxy-urltest-out"].outbounds || []).length != 2) throw new Error("section cache is missing built-in URLTest membership\n");
let candidates = cache.urltestCandidateTags || [];
if (contains(candidates, "Latvia group") || contains(candidates, "proxy-urltest-out")) throw new Error("section cache URLTest candidates must not include URLTest groups\n");
if (candidates.length != (builtin.outbounds || []).length) throw new Error("section cache URLTest candidates should include only xray leaf outbounds\n");
for (let child of builtin.outbounds || []) if (!contains(candidates, child)) throw new Error("section cache URLTest candidates are missing a matched xray leaf outbound\n");
if (!reveal_selector || (reveal_selector.outbounds || []).length != 3 || !contains(reveal_selector.outbounds, "proxy-urltest-out") || contains(reveal_selector.outbounds, "Latvia group")) throw new Error("dashboard must contain matched xray leaves and the configured URLTest group\n");
for (let child of builtin.outbounds || []) if (!contains(reveal_selector.outbounds, child)) throw new Error("dashboard must expose each configured URLTest member\n");
' -- "$xray_config" "$xray_config.section-cache/proxy.json" "$xray_reveal_urltest_config" || fail "xray generated URLTest behavior"

xray_metadata="$WORK_DIR/xray-ui-outbound-metadata.json"
"$PROKOP_RUST_CORE" router-v1 "$CACHE_MODULE" "$PROKOP_LIB" get-outbound-metadata "$xray_config.section-cache" proxy "$WORK_DIR/missing-outbound-metadata.json" >"$xray_metadata"

node -e '
let fs = require("fs");
let metadata = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
let names = typeof metadata.names == "object" ? metadata.names : {};
if (names["Latvia group"] != null || names["proxy-urltest-out"] != null) throw new Error("UI outbound metadata must not include URLTest group names\n");
if (Object.keys(names).length != 2) throw new Error("UI outbound metadata should contain only xray leaf outbound names\n");
' -- "$xray_metadata" || fail "xray UI outbound metadata filtering"

cat >"$WORK_DIR/singbox.json" <<'JSON'
{
  "outbounds": [
    {
      "type": "urltest",
      "tag": "Native Group",
      "outbounds": [ "Native A" ],
      "url": "https://native.example/ping",
      "interval": "1m",
      "tolerance": 80
    },
    {
      "type": "vless",
      "tag": "Native A",
      "server": "native-a.example",
      "server_port": 443,
      "uuid": "00000000-0000-4000-8000-000000000003",
      "tls": {
        "enabled": true,
        "server_name": "native-a.example"
      }
    },
    {
      "type": "vless",
      "tag": "Detour Only",
      "server": "detour.example",
      "server_port": 443,
      "uuid": "00000000-0000-4000-8000-000000000004",
      "tls": {
        "enabled": true,
        "server_name": "detour.example"
      }
    },
    {
      "type": "vless",
      "tag": "Uses Detour",
      "server": "uses-detour.example",
      "server_port": 443,
      "uuid": "00000000-0000-4000-8000-000000000005",
      "detour": "Detour Only",
      "tls": {
        "enabled": true,
        "server_name": "uses-detour.example"
      }
    }
  ]
}
JSON

singbox_normalized="$WORK_DIR/singbox-normalized.json"
normalize_subscription "$WORK_DIR/singbox.json" "$singbox_normalized"

node -e '
let fs = require("fs");
let value = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
let flags = {};
for (let outbound of value.outbounds || []) flags[outbound.tag] = {
  allow: outbound.__prokop_allow_group === true,
  hidden: outbound.__prokop_hidden === true
};
if (!flags["Native Group"].allow) throw new Error("native sing-box URLTest group was not allowed\n");
if (!flags["Native A"].hidden) throw new Error("native sing-box URLTest child was not hidden\n");
if (!flags["Detour Only"].hidden) throw new Error("native sing-box detour-only outbound was not hidden\n");
if (flags["Uses Detour"].hidden) throw new Error("visible outbound using detour should stay visible\n");
' -- "$singbox_normalized" || fail "native sing-box normalized URLTest fields"

rm -rf "$WORK_DIR/subscriptions"
prepare_subscription_cache proxy 1 "https://singbox.example/sub" "$singbox_normalized"
cat >"$WORK_DIR/singbox-fixture.json" <<'JSON'
{
  "settings": {
    ".name": "settings",
    ".type": "settings",
    "log_level": "warn"
  },
  "section": [
    {
      ".name": "proxy",
      ".type": "section",
      "enabled": "1",
      "action": "proxy",
      "urltest_enabled": "1",
      "urltest_check_interval": "3m",
      "urltest_tolerance": "50",
      "urltest_filter_mode": "include",
      "urltest_include_regex": [ "^Native" ],
      "detect_server_country": "country_is",
      "subscription_urls": [ "https://singbox.example/sub" ]
    }
  ]
}
JSON

singbox_config="$WORK_DIR/singbox-config.json"
generate_config "$WORK_DIR/singbox-fixture.json" "$singbox_config"

cat >"$WORK_DIR/singbox-prefix-fixture.json" <<'JSON'
{
  "settings": {
    ".name": "settings",
    ".type": "settings",
    "log_level": "warn"
  },
  "section": [
    {
      ".name": "proxy",
      ".type": "section",
      "enabled": "1",
      "action": "proxy",
      "urltest_enabled": "1",
      "urltest_check_interval": "3m",
      "urltest_tolerance": "50",
      "urltest_filter_mode": "include",
      "urltest_include_regex": [ "^Provider " ],
      "detect_server_country": "country_is",
      "subscription_urls": [ "https://singbox.example/sub" ],
      "subscription_url_settings": "{\"https://singbox.example/sub\":{\"prefix_nodes\":\"1\",\"node_prefix\":\"Provider\"}}"
    }
  ]
}
JSON

singbox_prefix_config="$WORK_DIR/singbox-prefix-config.json"
generate_config "$WORK_DIR/singbox-prefix-fixture.json" "$singbox_prefix_config"

node -e '
let fs = require("fs");
function object_or_empty(value) {
  return typeof value == "object" ? value : {};
}
function outbound_by_tag(config, tag) {
  for (let outbound of config.outbounds || []) if (outbound && outbound.tag == tag) return outbound;
  return null;
}
function contains(values, needle) {
  for (let value of values || []) if (value == needle) return true;
  return false;
}
let config = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
let cache = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
let names = object_or_empty(object_or_empty(cache.outboundMetadata).names);
let groups = object_or_empty(cache.urltestGroups);
let imported = outbound_by_tag(config, "Provider Native Group");
let native = outbound_by_tag(config, "Provider Native A");
let detour = outbound_by_tag(config, "Provider Detour Only");
let uses_detour = outbound_by_tag(config, "Provider Uses Detour");
let builtin = outbound_by_tag(config, "proxy-urltest-out");
if (!imported || !native || !detour || !uses_detour) throw new Error("subscription prefix was not applied to every imported outbound\n");
if ((imported.outbounds || []).length != 1 || imported.outbounds[0] != "Provider Native A") throw new Error("subscription prefix did not rewrite imported URLTest group membership\n");
if (uses_detour.detour != "Provider Detour Only") throw new Error("subscription prefix did not rewrite detour references\n");
if (!builtin || (builtin.outbounds || []).length != 3) throw new Error("prefixed node names did not match the configured URLTest filter\n");
for (let tag of ["Provider Native A", "Provider Detour Only", "Provider Uses Detour"]) if (!contains(builtin.outbounds, tag)) throw new Error("built-in URLTest is missing a prefixed node\n");
if (contains(cache.urltestCandidateTags || [], "Provider Native Group")) throw new Error("prefixed imported URLTest group must not become a URLTest candidate\n");
if (object_or_empty(groups["Provider Native Group"]).displayName != "Provider Native Group") throw new Error("prefixed imported URLTest group display name was not retained\n");
if (names["Provider Native A"] != "Provider Native A" || names["Provider Native Group"] != "Provider Native Group") throw new Error("prefixed outbound metadata names were not retained\n");
if (names["Native A"] != null || names["Native Group"] != null) throw new Error("unprefixed outbound metadata names must not remain\n");
' -- "$singbox_prefix_config" "$singbox_prefix_config.section-cache/proxy.json" || fail "subscription node prefix behavior"

cat >"$WORK_DIR/singbox-reveal-urltest-fixture.json" <<'JSON'
{
  "settings": {
    ".name": "settings",
    ".type": "settings",
    "log_level": "warn"
  },
  "section": [
    {
      ".name": "proxy",
      ".type": "section",
      "enabled": "1",
      "action": "proxy",
      "urltest_enabled": "1",
      "urltest_check_interval": "3m",
      "urltest_tolerance": "50",
      "urltest_filter_mode": "include",
      "urltest_include_regex": [ "^Native" ],
      "detect_server_country": "country_is",
      "subscription_urls": [ "https://singbox.example/sub" ],
      "subscription_url_settings": "{\"https://singbox.example/sub\":{\"hide_urltest_group_outbounds\":\"0\"}}"
    }
  ]
}
JSON

cat >"$WORK_DIR/singbox-reveal-detour-fixture.json" <<'JSON'
{
  "settings": {
    ".name": "settings",
    ".type": "settings",
    "log_level": "warn"
  },
  "section": [
    {
      ".name": "proxy",
      ".type": "section",
      "enabled": "1",
      "action": "proxy",
      "urltest_enabled": "1",
      "urltest_check_interval": "3m",
      "urltest_tolerance": "50",
      "urltest_filter_mode": "include",
      "urltest_include_regex": [ "^Native" ],
      "detect_server_country": "country_is",
      "subscription_urls": [ "https://singbox.example/sub" ],
      "subscription_url_settings": "{\"https://singbox.example/sub\":{\"hide_detour_outbounds\":\"0\"}}"
    }
  ]
}
JSON

singbox_reveal_urltest_config="$WORK_DIR/singbox-reveal-urltest-config.json"
singbox_reveal_detour_config="$WORK_DIR/singbox-reveal-detour-config.json"
generate_config "$WORK_DIR/singbox-reveal-urltest-fixture.json" "$singbox_reveal_urltest_config"
generate_config "$WORK_DIR/singbox-reveal-detour-fixture.json" "$singbox_reveal_detour_config"

node -e '
let fs = require("fs");
function object_or_empty(value) {
  return typeof value == "object" ? value : {};
}
let config = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
let cache = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
let reveal_urltest_config = JSON.parse(fs.readFileSync(process.argv[3], "utf8"));
let reveal_detour_config = JSON.parse(fs.readFileSync(process.argv[4], "utf8"));
let imported = null;
let builtin = null;
let selector = null;
let reveal_urltest_selector = null;
let reveal_detour_selector = null;
for (let outbound of config.outbounds || []) {
  if (outbound.type == "urltest" && outbound.tag == "Native Group") imported = outbound;
  if (outbound.type == "urltest" && outbound.tag == "proxy-urltest-out") builtin = outbound;
  if (outbound.type == "selector" && outbound.tag == "proxy-out") selector = outbound;
}
for (let outbound of reveal_urltest_config.outbounds || []) if (outbound.type == "selector" && outbound.tag == "proxy-out") reveal_urltest_selector = outbound;
for (let outbound of reveal_detour_config.outbounds || []) if (outbound.type == "selector" && outbound.tag == "proxy-out") reveal_detour_selector = outbound;
function contains(values, needle) {
  for (let value of values || []) if (value == needle) return true;
  return false;
}
if (!imported || imported.url != "https://native.example/ping" || imported.interval != "1m" || imported.tolerance != 80) throw new Error("generated native URLTest did not preserve subscription params\n");
if (!builtin || (builtin.outbounds || []).length != 1 || builtin.outbounds[0] != "Native A") throw new Error("built-in URLTest regex filter should expand Native Group to Native A only\n");
if (!selector || (selector.outbounds || []).length != 2 || !contains(selector.outbounds, "Native A") || !contains(selector.outbounds, "proxy-urltest-out")) throw new Error("dashboard must show the matched native leaf and configured group\n");
for (let tag of selector.outbounds || []) if (tag == "Detour Only") throw new Error("detour-only outbound must not be visible in selector\n");
if (!contains(reveal_urltest_selector ? reveal_urltest_selector.outbounds : [], "Native A")) throw new Error("configured group members must be visible regardless of legacy hiding options\n");
if (contains(reveal_urltest_selector ? reveal_urltest_selector.outbounds : [], "Detour Only")) throw new Error("detour outbound should stay hidden when only URLTest hiding is disabled\n");
if (!contains(reveal_detour_selector ? reveal_detour_selector.outbounds : [], "Native A")) throw new Error("legacy detour hiding options must not hide matched group members\n");
if (contains(reveal_detour_selector ? reveal_detour_selector.outbounds : [], "Detour Only")) throw new Error("detour outbound must remain hidden even if a legacy setting disables hiding\n");
if ((object_or_empty(cache.urltestGroups)["Native Group"].outbounds || []).length != 1) throw new Error("section cache is missing native URLTest membership\n");
let candidates = cache.urltestCandidateTags || [];
if (contains(candidates, "Native Group") || contains(candidates, "proxy-urltest-out")) throw new Error("section cache native URLTest candidates must not include URLTest groups\n");
if (!contains(candidates, "Native A") || !contains(candidates, "Detour Only")) throw new Error("section cache native URLTest candidates should include all leaf outbounds, including hidden ones\n");
' -- "$singbox_config" "$singbox_config.section-cache/proxy.json" "$singbox_reveal_urltest_config" "$singbox_reveal_detour_config" || fail "native sing-box generated URLTest behavior"

singbox_metadata="$WORK_DIR/singbox-ui-outbound-metadata.json"
"$PROKOP_RUST_CORE" router-v1 "$CACHE_MODULE" "$PROKOP_LIB" get-outbound-metadata "$singbox_config.section-cache" proxy "$WORK_DIR/missing-outbound-metadata.json" >"$singbox_metadata"

node -e '
let fs = require("fs");
let metadata = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
let names = typeof metadata.names == "object" ? metadata.names : {};
if (names["Native Group"] != null || names["proxy-urltest-out"] != null) throw new Error("UI outbound metadata must not include native URLTest group names\n");
if (names["Native A"] == null || names["Detour Only"] == null) throw new Error("UI outbound metadata should include all native leaf outbound names\n");
' -- "$singbox_metadata" || fail "native UI outbound metadata filtering"

cat >"$WORK_DIR/aliased-urltest.json" <<'JSON'
{
  "outbounds": [
    {
      "type": "urltest",
      "tag": "Automatic",
      "outbounds": [ "proxy-2" ]
    },
    {
      "type": "vless",
      "tag": "proxy-2",
      "server": "tallinn.example",
      "server_port": 443,
      "uuid": "00000000-0000-4000-8000-000000000006"
    },
    {
      "type": "vless",
      "tag": "Tallinn",
      "server": "tallinn.example",
      "server_port": 443,
      "uuid": "00000000-0000-4000-8000-000000000006"
    },
    {
      "type": "vless",
      "tag": "Amsterdam",
      "server": "amsterdam.example",
      "server_port": 443,
      "uuid": "00000000-0000-4000-8000-000000000007"
    }
  ]
}
JSON

aliased_urltest_normalized="$WORK_DIR/aliased-urltest-normalized.json"
normalize_subscription "$WORK_DIR/aliased-urltest.json" "$aliased_urltest_normalized"
rm -rf "$WORK_DIR/subscriptions"
prepare_subscription_cache proxy 1 "https://aliased.example/sub" "$aliased_urltest_normalized"

cat >"$WORK_DIR/aliased-urltest-fixture.json" <<'JSON'
{
  "settings": { ".name": "settings", ".type": "settings" },
  "section": [
    {
      ".name": "proxy",
      ".type": "section",
      "enabled": "1",
      "action": "proxy",
      "subscription_urls": [ "https://aliased.example/sub" ]
    }
  ],
  "urltest": [
    {
      ".name": "ut_exclude_tallinn",
      ".type": "urltest",
      "section": "proxy",
      "name": "Fastest",
      "filter_mode": "exclude",
      "exclude_outbounds": [ "Tallinn" ]
    }
  ]
}
JSON

aliased_urltest_config="$WORK_DIR/aliased-urltest-config.json"
generate_config "$WORK_DIR/aliased-urltest-fixture.json" "$aliased_urltest_config"
node -e '
let fs = require("fs");
let config = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
let group = null;
for (let outbound of config.outbounds || []) if (outbound && outbound.tag == "proxy-urltest-ut_exclude_tallinn-out") group = outbound;
if (!group) throw new Error("manual URLTest group is missing\n");
for (let tag of group.outbounds || []) if (tag == "proxy-2" || tag == "Tallinn") throw new Error("subscription URLTest alias bypassed the explicit Tallinn exclusion\n");
if ((group.outbounds || []).length != 1 || group.outbounds[0] != "Amsterdam") throw new Error("manual URLTest exclusion produced unexpected membership\n");
' -- "$aliased_urltest_config" || fail "manual URLTest excludes subscription profile aliases"

cat >"$WORK_DIR/country-is-fixture.json" <<'JSON'
{
  "settings": { ".name": "settings", ".type": "settings" },
  "section": [
    {
      ".name": "proxy",
      ".type": "section",
      "enabled": "1",
      "action": "proxy",
      "selector_proxy_links": [
        "vless://00000000-0000-4000-8000-000000000001@alpha.example:443?encryption=none&security=tls&sni=alpha.example#Alpha",
        "vless://00000000-0000-4000-8000-000000000002@beta.example:443?encryption=none&security=tls&sni=beta.example#Beta"
      ]
    }
  ],
  "urltest": [
    {
      ".name": "ut_country",
      ".type": "urltest",
      "section": "proxy",
      "name": "Germany",
      "filter_mode": "include",
      "detect_server_country": "country_is",
      "include_countries": [ "DE" ]
    }
  ]
}
JSON
country_is_config="$WORK_DIR/country-is-config.json"
mkdir -p "$country_is_config.section-cache"
cat >"$country_is_config.section-cache/proxy.json" <<'JSON'
{
  "servers": {
    "proxy-1-out": "alpha.example",
    "proxy-2-out": "beta.example"
  },
  "outboundMetadata": {
    "countries": {
      "proxy-1-out": "DE",
      "proxy-2-out": "NL"
    }
  }
}
JSON
generate_config "$WORK_DIR/country-is-fixture.json" "$country_is_config"
node -e '
let fs = require("fs");
let config = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
let urltest = null;
for (let outbound of config.outbounds || []) if (outbound && outbound.tag == "proxy-urltest-ut_country-out") urltest = outbound;
if (!urltest || (urltest.outbounds || []).length != 1 || urltest.outbounds[0] != "proxy-1-out") throw new Error("cached country.is metadata was not applied to URLTest filtering\n");
' -- "$country_is_config" || fail "URLTest country.is cached filtering"

printf 'URLTest group checks passed\n'
