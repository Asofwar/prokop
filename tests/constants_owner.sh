#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
constants() { "$PROKOP_RUST_CORE" router-v1 core/constants /usr/lib/prokop "$@"; }
fail() { echo "FAIL: $*" >&2; exit 1; }
FRONTEND_CONSTANTS=fe-app-prokop/src/constants.ts
[[ $(constants get PROKOP_CONFIG_NAME) == prokop ]]
# Exercise the supported CLI export, including shell quoting.
# shellcheck disable=SC2154
eval "$(constants shell-env)"
[[ $PROKOP_CONFIG == /etc/config/prokop && $TMP_RULESET_FOLDER == /tmp/sing-box/rulesets ]]
[[ $BYEDPI_PID_DIR == /var/run/prokop/byedpi/pid ]]
[[ $(constants get FAKEIP_TEST_DOMAIN) == fakeip.podkop.fyi ]]
[[ $(constants get CHECK_PROXY_IP_DOMAIN) == ip.podkop.fyi ]]
grep -Fq "export const FAKEIP_CHECK_DOMAIN = 'fakeip.podkop.fyi';" "$FRONTEND_CONSTANTS" ||
  fail "LuCI diagnostics must use the deployed FakeIP endpoint"
grep -Fq "export const IP_CHECK_DOMAIN = 'ip.podkop.fyi';" "$FRONTEND_CONSTANTS" ||
  fail "LuCI diagnostics must use the deployed public IP endpoint"
for address in "" 127.0.0.53; do
    [[ $(SB_DNS_INBOUND_ADDRESS="$address" constants get SB_DNS_INBOUND_ADDRESS) == "${address:-127.0.0.42}" ]]
done
for value in 127.0.0.42 198.18.0.0/15 fc00::/18 fakeip.podkop.fyi ip.podkop.fyi; do
    files=$(grep -rFl --include='*.rs' "\"$value\"" rust/src/router)
    [[ $(wc -l <<<"$files") == 1 ]] || fail "$value has independent declarations in $files"
done
echo "Runtime constants: PASS"
