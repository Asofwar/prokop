#!/usr/bin/env bash
# A device excluded from a section that uses address rule sets (telegram,
# cloudflare, ...) must not leave a DNS rule without conditions: sing-box
# rejects such a config ("parse dns rule[N]: missing conditions"), the reload
# aborts and the exclusion never reaches the router.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROKOP_LIB="$ROOT_DIR/rust/src/router"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

cat >"$WORK_DIR/fixture.json" <<'JSON'
{
  "settings": { ".name":"settings", ".type":"settings", "dns_server":"77.88.8.8" },
  "section": [
    {
      ".name":"main", ".type":"section", "enabled":"1", "action":"connection",
      "outbound_jsons":["{\"type\":\"http\",\"tag\":\"test\",\"server\":\"proxy.example\",\"server_port\":8080}"],
      "domain":"tradingview.com\nbybit.com", "ip_cidr":"38.180.248.185",
      "community_lists":["russia_inside","telegram","cloudflare"],
      "excluded_source_ip_cidr":["192.168.1.233"]
    }
  ]
}
JSON

for version in 1.13.0 1.14.0; do
  "$PROKOP_RUST_CORE" router-v1 singbox/generator "$PROKOP_LIB" generate-config-fixture \
    "$WORK_DIR/fixture.json" "$WORK_DIR/config.json" 192.168.1.1 0 1 '' "$version"
  node -e '
let c = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
let version = process.argv[2];
let not_conditions = {
  action: true,
  server: true,
  outbound: true,
  rewrite_ttl: true,
  strategy: true,
  invert: true,
  type: true,
  mode: true
};
function check(value, message) {
  if (!value) throw new Error(require("node:util").format("FAIL (%s): %s\n", version, message));
}
function has_conditions(rule) {
  if (rule.type == "logical") {
    if ((rule.rules || []).length == 0) return false;
    for (let child of rule.rules) if (!has_conditions(child)) return false;
    return true;
  }
  for (let key of Object.keys(rule)) if (!not_conditions[key]) return true;
  return false;
}
function excludes(rule) {
  if (rule.invert && JSON.stringify(rule.source_ip_cidr).indexOf("192.168.1.233") >= 0) return true;
  for (let child of rule.rules || []) if (excludes(child)) return true;
  return false;
}
let evaluate = 0;
for (let i = 0; i < c.dns.rules.length; i++) {
  let rule = c.dns.rules[i];
  check(has_conditions(rule), require("node:util").format("dns rule[%d] has no conditions: %j", i, rule));
  if (rule.action == "evaluate") {
    evaluate++;
    check(excludes(rule), "the evaluate step must skip the excluded device");
    check(rule.type != "logical", "an evaluate step without matchers must not be wrapped");
  }
  if (rule.server == "fakeip-server" && JSON.stringify(rule).indexOf("fakeip.podkop.fyi") < 0) check(excludes(rule), require("node:util").format("FakeIP rule must exclude the device: %j", rule));
}
for (let i = 0; i < c.route.rules.length; i++) check(has_conditions(c.route.rules[i]), require("node:util").format("route rule[%d] has no conditions", i));
if (version == "1.14.0") check(evaluate == 1, "sing-box 1.14 must evaluate the answer before response rule sets");
' -- "$WORK_DIR/config.json" "$version"
done

printf 'Excluded device DNS rule checks passed\n'
