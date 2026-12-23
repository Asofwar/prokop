#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROKOP_LIB="$ROOT_DIR/rust/src/router"
ZAPRET_RUNTIME=providers/zapret/runtime
ZAPRET2_RUNTIME=providers/zapret2/runtime
ZAPRET2_CHECK=providers/zapret2/check
ZAPRET2_VALIDATOR=providers/zapret2/validator

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

status_json="$(PROKOP_CONFIG_NAME=prokop-definitely-missing "$PROKOP_RUST_CORE" router-v1 "$ZAPRET_RUNTIME" "$PROKOP_LIB" status)"
JSON_VALUE="$status_json" node - <<'NODE'
const value = JSON.parse(process.env.JSON_VALUE);
if (value.configured !== false || value.enabled_rule_count !== 0 || typeof value.provider_path !== 'string') {
  console.error('zapret status shape mismatch');
  process.exit(1);
}
NODE

check_json="$("$PROKOP_RUST_CORE" router-v1 "$ZAPRET2_RUNTIME" "$PROKOP_LIB" check)"
JSON_VALUE="$check_json" node - <<'NODE'
const value = JSON.parse(process.env.JSON_VALUE);
if (!Object.prototype.hasOwnProperty.call(value, 'zapret2_installed') ||
    !Object.prototype.hasOwnProperty.call(value, 'zapret2_package_installed') ||
    !Object.prototype.hasOwnProperty.call(value, 'zapret2_provider_path')) {
  console.error('zapret2 check shape mismatch');
  process.exit(1);
}
NODE

"$PROKOP_RUST_CORE" router-v1 "$ZAPRET2_VALIDATOR" "$PROKOP_LIB" validate-json nfqws2 '--name prokop --intercept=1' >/dev/null ||
  fail "providers/zapret2/validator must validate nfqws2 strategies"
if "$PROKOP_RUST_CORE" router-v1 "$ZAPRET2_VALIDATOR" "$PROKOP_LIB" validate-json nfqws '--dpi-desync=fake' >/dev/null 2>&1; then
  fail "providers/zapret2/validator must not validate nfqws strategies"
fi

printf 'table inet x { chain y { queue num 4301 bypass } }\n' |
  "$PROKOP_RUST_CORE" router-v1 "$ZAPRET2_CHECK" "$PROKOP_LIB" nft-queue-overlap ProkopTable 4300 4555 >/dev/null ||
  fail "providers/zapret2/check must own zapret2 queue overlap checks"

printf 'zapret runtime ownership checks passed\n'
