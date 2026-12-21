#!/usr/bin/env bash
# Configuration files keep their mode through installation, restoration and edits.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
PACKAGE_MODULE=service/package
WORK="$(mktemp -d)"
cleanup() {
  local rc=$?
  rm -rf "${WORK:?}"
  exit "$rc"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
# shellcheck source=tests/helpers/uci_cli/select.sh
source "$ROOT_DIR/tests/helpers/uci_cli/select.sh"
# shellcheck source=tests/helpers/build_recipe.sh
. "$ROOT_DIR/tests/helpers/build_recipe.sh"

fail() { printf 'config_file_mode: FAIL: %s\n' "$1" >&2; exit 1; }
mode() { stat -c %a "$1"; }

# 1. build.sh's package (the SDK recipe installs the same files with the
#    same modes: tests/package_recipe_parity.sh).
build_recipe_root "$ROOT_DIR/build.sh" 3.2.3 "$WORK/build-root" >/dev/null || fail "could not build build.sh's backend root"
[ "$(mode "$WORK/build-root/etc/config/prokop")" = 600 ] ||
  fail "build.sh installs /etc/config/prokop $(mode "$WORK/build-root/etc/config/prokop"), not 0600"

# 2. The package scripts (service/package restore-config, which every
#    install and upgrade runs before the migrations): a configuration kept
#    from a release that installed it 0644 is narrowed, and a missing one
#    comes back from the packaged defaults 0600.
mkdir -p "$WORK/etc/config"
CONFIG="$WORK/etc/config/prokop"
printf "config settings 'settings'\n\toption clash_api_secret 's3cret'\n" >"$CONFIG"
printf "config settings 'settings'\n" >"$WORK/defaults"
chmod 0644 "$WORK/defaults"
restore_config() {
  PROKOP_CONFIG_PATH="$CONFIG" PROKOP_DEFAULT_CONFIG_PATH="$WORK/defaults" PROKOP_LIB="$LIB" \
    "$PROKOP_RUST_CORE" router-v1 "$PACKAGE_MODULE" "$LIB" restore-config
}
for kept in 644 640 604; do
  chmod "$kept" "$CONFIG"
  restore_config || fail "restore-config failed on a $kept configuration"
  [ "$(mode "$CONFIG")" = 600 ] || fail "the package scripts kept a $kept configuration $(mode "$CONFIG")"
  grep -Fq "s3cret" "$CONFIG" || fail "narrowing the mode changed the configuration"
done
chmod 0600 "$CONFIG"
restore_config || fail "restore-config failed on a 0600 configuration"
[ "$(mode "$CONFIG")" = 600 ] || fail "the package scripts changed a 0600 configuration to $(mode "$CONFIG")"
rm -f "$CONFIG"
restore_config || fail "restore-config could not restore a missing configuration"
cmp -s "$CONFIG" "$WORK/defaults" || fail "the restored configuration is not the packaged defaults"
[ "$(mode "$CONFIG")" = 600 ] || fail "a restored configuration is $(mode "$CONFIG"), not 0600"

# 3. The writers keep 0600: a libuci commit (the uci CLI, LuCI's rpcd and
#    config/migration commit the same way) and Prokop's own commit of
#    one option (the Clash API secret).
printf "config settings 'settings'\n\toption dns_server '1.1.1.1'\n" >"$CONFIG"
chmod 0600 "$CONFIG"
mkdir -p "$WORK/save"
"$UCI_CLI" -c "$WORK/etc/config" -t "$WORK/save" set prokop.settings.dns_server=8.8.8.8 &&
  "$UCI_CLI" -c "$WORK/etc/config" -t "$WORK/save" commit prokop || fail "the uci CLI could not commit"
grep -Fq "8.8.8.8" "$CONFIG" || fail "the uci CLI did not commit"
[ "$(mode "$CONFIG")" = 600 ] || fail "a libuci commit changed the configuration to $(mode "$CONFIG")"
export PROKOP_CONFIG_FILE="$CONFIG" PROKOP_UCI_CONFIG_DIR="$WORK/etc/config"
export PROKOP_RUNTIME_STATE_DIR="$WORK/run" PROKOP_INTERNAL_CONFIG_TRIGGER_GUARD="$WORK/guard"
mkdir -p "$WORK/run"
"$PROKOP_RUST_CORE" router-v1 service/lifecycle "$LIB" ensure-secret-fixture
grep -q yacd_secret_key "$CONFIG" || fail "the native writer did not commit the Clash API secret"
[[ $(mode "$CONFIG") == 600 ]] || fail "the native writer changed configuration mode"
echo "config_file_mode: PASS"
