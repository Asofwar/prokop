#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PROKOP_LIB="$ROOT_DIR/rust/src/router"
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

# A direct priority level contradicts the kill-switch.
cat >"$WORK_DIR/direct.json" <<'JSON'
{
  "settings": { ".name": "settings", ".type": "settings", "dns_server": [ "77.88.8.8" ], "bootstrap_dns_server": [ "77.88.8.8" ], "yacd_secret_key": "killswitch-test-secret" },
  "section": [
    { ".name": "proxy", ".type": "section", "enabled": "1", "action": "proxy", "kill_switch": "1",
      "selector_proxy_links": [ "vless://00000000-0000-4000-8000-000000000001@alpha.example:443?encryption=none&security=tls&sni=alpha.example#Alpha" ] }
  ],
  "priority_group": [
    { ".name": "pg", ".type": "priority_group", "section": "proxy", "name": "Main",
      "health_url": "https://health.example/generate_204", "active_check_interval": "5s",
      "check_timeout": "2s", "recovery_check_interval": "15s" }
  ],
  "priority_level": [
    { ".name": "vpn", ".type": "priority_level", "group": "pg", "name": "VPN", "order": "0", "regex": [ "Alpha" ] },
    { ".name": "fallback", ".type": "priority_level", "group": "pg", "name": "Direct", "order": "10", "direct": "1" }
  ]
}
JSON
if output="$("$PROKOP_RUST_CORE" router-v1 "$VALIDATOR_MODULE" "$PROKOP_LIB" validate-runtime-fixture "$WORK_DIR/direct.json" "{}" 2>&1)"; then
  fail "kill-switch with a direct priority level must be rejected"
fi
printf '%s' "$output" | grep -Fq 'enables the VPN kill-switch' || fail "unexpected validator message: $output"

sed 's/"kill_switch": "1",//' "$WORK_DIR/direct.json" > "$WORK_DIR/direct-off.json"
output="$("$PROKOP_RUST_CORE" router-v1 "$VALIDATOR_MODULE" "$PROKOP_LIB" validate-runtime-fixture "$WORK_DIR/direct-off.json" "{}" 2>&1)" ||
  fail "a direct priority level stays valid without the kill-switch: $output"

printf 'killswitch_lifecycle: PASS\n'
