#!/usr/bin/env bash
# Drive the production Rust dispatcher with the package manager and procd
# stand-ins. Do not execute the harness's copied ucode implementation.
set -euo pipefail
# Isolate /proc from concurrent tests that start real sing-box processes.
if [[ -z ${PROKOP_TEST_IN_PID_NS:-} ]] && unshare -Urmpf --mount-proc true 2>/dev/null; then
    exec env PROKOP_TEST_IN_PID_NS=1 unshare -Urmpf --mount-proc bash "$0" "$@"
fi
cd "$(dirname "$0")/../.."
ROOT_DIR=$PWD
WORK_DIR=$(mktemp -d)
trap 'rm -rf "${WORK_DIR:?}"' EXIT
export PROKOP_RUST_CORE
PROKOP_RUST_CORE=$(realpath "${1:-rust/target/release/prokop-core}")
export TMPDIR="$WORK_DIR" PROKOP_LATEST_VERSION_CACHE_FILE="$WORK_DIR/latest"
export PROKOP_UCI_STATE_FILE="$WORK_DIR/uci"
printf 'prokop.settings=settings\n' >"$PROKOP_UCI_STATE_FILE"
# shellcheck source=tests/helpers/prokop_upgrade_harness.sh
. "$ROOT_DIR/tests/helpers/prokop_upgrade_harness.sh"
upgrade_harness_setup
action="$ROOT_DIR/prokop/files/usr/lib/components/action.uc"
run_action() {
    upgrade_harness_exec "$action" component-action prokop install
}
expect_failure() {
    if run_action || ! jq -e --arg text "$1" '.success==false and (.message|contains($text))' "$UPGRADE_OUT" >/dev/null; then
        upgrade_harness_dump
        exit 1
    fi
}
for pm in opkg apk; do
    upgrade_harness_reset "$pm"
    upgrade_harness_flag preflight_fail
    expect_failure 'preflight failed'
    [[ ! -e "$UPGRADE_RECOVERY_DIR" && ! -s "$UPGRADE_STATE/init.log" ]]
    [[ $(grep -c '/updates/latest.json$' "$UPGRADE_STATE/curl.log") == 1 ]]
    # Leave a partial install, followed by a failed rollback.
    upgrade_harness_reset "$pm"
    if [[ $pm == apk ]]; then
        upgrade_harness_flag fail_new_prokop
        upgrade_harness_flag fail_old_luci-app-prokop
    else
        upgrade_harness_flag fail_new_luci-app-prokop
        upgrade_harness_flag fail_old_prokop
    fi
    expect_failure 'rollback failed'
    [[ -s "$UPGRADE_RECOVERY_DIR/pending" && -s "$UPGRADE_RECOVERY_DIR/checksums" ]]
    archive=$(find "$UPGRADE_RECOVERY_DIR" -name 'app.*' -type f)
    cp "$archive" "$WORK_DIR/good"
    printf 'broken' >"$archive"
    : >"$UPGRADE_STATE/pm.log"
    expect_failure 'archive checksum mismatch'
    if grep -Eq '^(apk add|opkg install)' "$UPGRADE_STATE/pm.log"; then exit 1; fi
    cp "$WORK_DIR/good" "$archive"
    upgrade_harness_unflag fail_old_prokop
    upgrade_harness_unflag fail_old_luci-app-prokop
    run_action || { upgrade_harness_dump; exit 1; }
    jq -e '.success and .status=="recovered" and .changed==0' "$UPGRADE_OUT" >/dev/null
    [[ ! -e "$UPGRADE_RECOVERY_DIR" ]]
    for pkg in prokop luci-app-prokop luci-i18n-prokop-ru; do
        [[ $(upgrade_harness_version "$pkg") == 1.0.0-r1 ]]
    done
    upgrade_harness_running
    echo "$pm: preflight, interrupted rollback, checksum refusal and resume passed"
done

# A reload failure cannot roll back the user's intervening change.
init="$WORK_DIR/direct"
cat >"$init" <<'SH'
#!/bin/sh
case "$1" in
    reload) sed -i 's/direct_proxy_port=.*/direct_proxy_port=3080/' "$PROKOP_UCI_STATE_FILE"; exit 1 ;;
esac
SH
chmod 755 "$init"
printf 'prokop.settings.direct_proxy_enabled=1\nprokop.settings.direct_proxy_port=2080\n' >>"$PROKOP_UCI_STATE_FILE"
UPGRADE_INIT=$init
if upgrade_harness_exec "$action" component-action direct_proxy disable; then exit 1; fi
grep -Fxq prokop.settings.direct_proxy_port=3080 "$PROKOP_UCI_STATE_FILE"
grep -Fxq prokop.settings.direct_proxy_enabled=0 "$PROKOP_UCI_STATE_FILE"
grep -Fq 'Settings changed or could not be restored during rollback' "$UPGRADE_STATE/logger.log"
echo 'Concurrent Direct Proxy edit preserved'
