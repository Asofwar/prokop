#!/usr/bin/env bash
# Check the installed postinst chain for IPK, APK and SDK builds.
# The package must finish restoring services even if the mirror is offline.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
SDK_MAKEFILE="$ROOT_DIR/prokop/Makefile"
MIGRATED_HELPER="$ROOT_DIR/tests/helpers/migrated_config.sh"
BUILD_SCRIPT="$ROOT_DIR/build.sh"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR:?}"' EXIT
trap 'exit 1' HUP INT TERM
# shellcheck source=tests/helpers/build_recipe.sh
. "$ROOT_DIR/tests/helpers/build_recipe.sh"
# shellcheck source=tests/helpers/migrated_config.sh
. "$MIGRATED_HELPER"

EVENTS="$WORK_DIR/events"
fail() {
  printf 'FAIL: %s\n' "$1" >&2
  [ ! -s "$EVENTS" ] || sed 's/^/  event: /' "$EVENTS" >&2
  [ ! -s "$WORK_DIR/stderr" ] || sed 's/^/  stderr: /' "$WORK_DIR/stderr" >&2
  exit 1
}

build_recipe_scripts "$BUILD_SCRIPT" "$WORK_DIR/scripts" || fail "could not write build.sh's package scripts"
STUB_LIB="$WORK_DIR/stubs"
mkdir -p "$WORK_DIR/bin" "$WORK_DIR/mroot/etc/opkg" "$WORK_DIR/defaults" "$WORK_DIR/tmp"
export EVENTS
export PATH="$WORK_DIR/bin:$PATH"
export TMPDIR="$WORK_DIR/tmp"
export PROKOP_UCI_STATE_FILE="$WORK_DIR/etc/uci.state"
export PROKOP_CONFIG_PATH="$WORK_DIR/etc/prokop"
export PROKOP_DEFAULT_CONFIG_PATH="$WORK_DIR/defaults/prokop"
export PROKOP_INIT="$WORK_DIR/bin/prokop-init"
export PROKOP_BIN="$WORK_DIR/bin/prokop-status"
export PROKOP_RUNTIME_STATE_DIR="$WORK_DIR/run"
export PROKOP_RELOAD_LOCK_DIR="$WORK_DIR/run/reload.lock"
export PROKOP_SNAPSHOT_LOCK_DIR="$WORK_DIR/run/config-snapshot.lock"
export PROKOP_INTERNAL_CONFIG_TRIGGER_GUARD="$WORK_DIR/run/internal-config-change"
export PROKOP_HISTORY_FILE="$WORK_DIR/history.jsonl"
export PROKOP_UI_STATE_DIR="$WORK_DIR/run/ui-state"
export PROKOP_OPKG_RECOVERY_DIR="$WORK_DIR/opkg-recovery"
export PROKOP_PACKAGE_UPGRADE_STATE="$WORK_DIR/package-was-running"
export PROKOP_KILLSWITCH_MODULE="$WORK_DIR/missing-killswitch"
export PROKOP_LEGACY_GUARD_ROOT="$WORK_DIR/legacy"
export PROKOP_COMPONENT_UPDATE_CHECK_CACHE_DIR="$WORK_DIR/run/component-update-checks"
export PROKOP_COMPONENT_UPDATE_CHECK_STATE_FILE="$WORK_DIR/run/component-update-check.timestamp"
export PROKOP_PROC_DIR="$WORK_DIR/proc"
export PROKOP_START_WAIT_TIMEOUT_SECONDS=5
export PROKOP_START_SETTLE_SECONDS=5
export PROKOP_POSTINST_START_WAIT_SECONDS=5
export TMP_SUBSCRIPTION_FOLDER="$WORK_DIR/tmp-subscriptions"
export PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_DIR="$WORK_DIR/persistent-subscriptions"
export PROKOP_MIGRATION_ROOT="$WORK_DIR/mroot"
export PROKOP_MIGRATION_CURL_BIN="$WORK_DIR/bin/curl"
export PROKOP_MIGRATION_OPKG_BIN="$WORK_DIR/bin/opkg"
export PROKOP_MIGRATION_APK_BIN="$WORK_DIR/missing-apk"
export WORK_DIR
# Capture only the selected worker; delegate every other command.
cat >"$WORK_DIR/bin/core" <<'SH'
#!/bin/sh
present=missing
if [ -s "$PROKOP_CONFIG_PATH" ]; then present=present; fi
case "$2/$4" in
  service/package/postinst)
    printf 'restore services\n' >>"$EVENTS"
    ;;
  config/migration/migrate)
    if [ "$3" = "$WORK_DIR/stubs" ]; then
      printf 'migrate config=%s\n' "$present" >>"$EVENTS"
      if [ "${MIGRATE_NEEDS_CONFIG:-}" = 1 ] && [ "$present" = missing ]; then exit 1; fi
      exit "${MIGRATE_STATUS:-0}"
    fi
    ;;
  service/feeds/reconcile-postinst)
    printf 'mirror config=%s\n' "$present" >>"$EVENTS"
    if [ "${MIRROR_NEEDS_CONFIG:-}" = 1 ]; then
      [ "$present" = present ]; exit $?
    fi
    ;;
esac
exec "$PROKOP_RUST_CORE" "$@"
SH
# /etc/init.d/prokop under procd: init.d accepts the start, the start
# worker reports it.
cat >"$PROKOP_INIT" <<'SH'
#!/bin/sh
printf 'init %s\n' "$*" >>"$EVENTS"
if [ "$1" = start ]; then
  : >"$WORK_DIR/running"
  [ -z "${PROKOP_START_REQUEST:-}" ] ||
    printf 'status=0\n' >"$PROKOP_RUNTIME_STATE_DIR/start-result.$PROKOP_START_REQUEST"
fi
exit 0
SH
cat >"$PROKOP_BIN" <<'SH'
#!/bin/sh
[ "$1" = get_status ] || exit 0
if [ -e "$WORK_DIR/running" ]; then echo '{"running":1}'; else echo '{"running":0}'; fi
SH
# The mirror's platform index: unreachable, or without this platform, or
# with it.
cat >"$WORK_DIR/bin/curl" <<'SH'
#!/bin/sh
printf 'curl %s\n' "$*" >>"$EVENTS"
out=
while [ "$#" -gt 0 ]; do
  [ "$1" != -o ] || out="$2"
  shift
done
case "${MIRROR_INDEX:-unreachable}" in
  unreachable) echo 'curl: (6) Could not resolve host: mirror.infotechtg.ru' >&2; exit 6 ;;
  other) printf 'x86\t64\tx86_64\t24.10.5\tipk\n' >"$out" ;;
  listed) printf 'x86/64\tx86_64\t24.10.6\tipk\n' >"$out" ;;
esac
SH
for name in logger opkg apk nft ip conntrack; do
  # shellcheck disable=SC2016 # expanded by the stub when it runs
  printf '#!/bin/sh\nprintf "%s %%s\\n" "$*" >>"$EVENTS"\n' "$name" >"$WORK_DIR/bin/$name"
done
printf '#!/bin/sh\nexit 1\n' >"$WORK_DIR/bin/nft"
chmod 0755 "$WORK_DIR/bin/"*
cat >"$WORK_DIR/mroot/etc/openwrt_release" <<'EOF'
DISTRIB_RELEASE='24.10.6'
DISTRIB_TARGET='x86/64'
DISTRIB_ARCH='x86_64'
EOF
printf 'src/gz openwrt_core https://downloads.openwrt.org/releases/24.10.6/targets/x86/64/packages\n' \
  >"$WORK_DIR/mroot/etc/opkg/distfeeds.conf"

# A script as the package would run it, its absolute paths in this test.
# $1: ipk/postinst, apk/backend-post-install.sh or apk/backend-post-upgrade.sh.
hook() {
  local lib="$2"
  sed -e "s#/usr/libexec/prokop-core#$WORK_DIR/bin/core#g" \
    -e "s#/usr/lib/prokop#$lib#g" "$WORK_DIR/scripts/$1" >"$WORK_DIR/hook"
  grep -Fq "$WORK_DIR/bin/core router-v1 service/package $lib install" "$WORK_DIR/hook" || fail "could not read the $1 package script"
}
# The arguments the package managers pass.
hook_args() {
  case "$1" in
    ipk/postinst) echo configure ;;
    apk/backend-post-install.sh) echo 1.0.40 ;;
    apk/backend-post-upgrade.sh) echo 1.0.40 1.0.39 ;;
  esac
}

migrated_settings_state "$LIB" "$WORK_DIR" >"$WORK_DIR/migrated.state" || fail "could not describe a migrated configuration"
# $1: migrated (this release's migrations recorded) or old (1.0.1, none).
configure() {
  rm -rf "${WORK_DIR:?}/etc" "${WORK_DIR:?}/run" "${WORK_DIR:?}/running" "${WORK_DIR:?}/proc"
  mkdir -p "$WORK_DIR/etc" "$WORK_DIR/run/component-update-checks" "$WORK_DIR/proc"
  : >"$EVENTS"
  : >"$WORK_DIR/stderr"
  touch "$WORK_DIR/run/component-update-checks/prokop.json"
  printf "config settings 'settings'\n" >"$PROKOP_CONFIG_PATH"
  printf "config settings 'settings'\n\toption config_version '1.0.5'\n" >"$PROKOP_DEFAULT_CONFIG_PATH"
  if [ "$1" = migrated ]; then
    {
      printf 'prokop.settings=settings\nprokop.settings.yacd_secret_key=0123456789abcdef0123456789abcdef\n'
      cat "$WORK_DIR/migrated.state"
    } >"$PROKOP_UCI_STATE_FILE"
  else
    printf 'prokop.settings=settings\nprokop.settings.config_version=1.0.1\nprokop.settings.component_update_check_enabled=0\n' >"$PROKOP_UCI_STATE_FILE"
  fi
}

# $1: script; $2: library; $3: running before the upgrade (1) or not.
STATUS=0
run_case() {
  hook "$1" "$2"
  rm -f "$PROKOP_PACKAGE_UPGRADE_STATE"
  [ "$3" != 1 ] || printf '1\n' >"$PROKOP_PACKAGE_UPGRADE_STATE"
  STATUS=0
  # shellcheck disable=SC2046 # the package manager's arguments
  PROKOP_TEST_DRIVER="$WORK_DIR/bin/core" PROKOP_LIB="$2" sh "$WORK_DIR/hook" $(hook_args "$1") 2>"$WORK_DIR/stderr" || STATUS=$?
}

started() { grep -Eq '^init start( |$)' "$EVENTS"; }
postinst_ran() { grep -Fxq 'restore services' "$EVENTS"; }
handoff_consumed() { [ ! -e "$PROKOP_PACKAGE_UPGRADE_STATE" ]; }
start_failure_recorded() {
  grep -q '"kind": *"start"' "$PROKOP_RUNTIME_STATE_DIR/health-events.json" 2>/dev/null &&
    grep -q '"status": *"failure"' "$PROKOP_RUNTIME_STATE_DIR/health-events.json"
}

# ---- the mirror is unreachable: Prokop that ran comes back ----------------

# The mirror cases run with a mirror the user opted in to.
export PROKOP_MIRROR_BASE_URL="https://mirror.example.test"

for script in ipk/postinst apk/backend-post-upgrade.sh; do
  label="$script, mirror unreachable"
  configure migrated
  apk="$WORK_DIR/missing-apk"
  [ "${script%%/*}" != apk ] || apk="$WORK_DIR/bin/apk"
  PROKOP_MIGRATION_APK_BIN="$apk" MIRROR_INDEX=unreachable run_case "$script" "$LIB" 1
  [ "$STATUS" -eq 0 ] || fail "$label: the script exited $STATUS"
  grep -Fq 'mirror platform index unavailable' "$WORK_DIR/stderr" ||
    fail "$label: the mirror step did not report its unreachable mirror"
  postinst_ran || fail "$label: package_postinst did not run"
  started || fail "$label: Prokop that ran before the upgrade was not started again"
  handoff_consumed || fail "$label: the running state handed over by prerm was not consumed"
done

label="ipk, platform not in the mirror's index"
configure migrated
MIRROR_INDEX=other run_case ipk/postinst "$LIB" 1
[ "$STATUS" -eq 0 ] || fail "$label: the script exited $STATUS"
grep -Fq 'does not list x86/64' "$WORK_DIR/stderr" || fail "$label: the mirror step did not refuse the platform"
started || fail "$label: Prokop that ran before the upgrade was not started again"

label="apk install, mirror unreachable"
configure migrated
PROKOP_MIGRATION_APK_BIN="$WORK_DIR/bin/apk" MIRROR_INDEX=unreachable run_case apk/backend-post-install.sh "$LIB" 0
[ "$STATUS" -eq 0 ] || fail "$label: the script exited $STATUS"
postinst_ran || fail "$label: package_postinst did not run"
started && fail "$label: a fresh install started Prokop"

label="ipk, mirror reachable"
configure migrated
MIRROR_INDEX=listed run_case ipk/postinst "$LIB" 1
[ "$STATUS" -eq 0 ] || fail "$label: the script exited $STATUS"
started || fail "$label: Prokop was not started again"
grep -q '^logger .*mirror migration failed' "$EVENTS" && fail "$label: a mirror migration that worked was logged as failed"
grep -Fq 'https://mirror.example.test/openwrt/releases/' "$WORK_DIR/mroot/etc/opkg/distfeeds.conf" ||
  fail "$label: the mirror migration did not run to its end"
unset PROKOP_MIRROR_BASE_URL

# ---- the migration fails: package_postinst runs and fails closed ----------

label="migration failed"
configure old
MIGRATE_STATUS=3 run_case ipk/postinst "$STUB_LIB" 1
[ "$STATUS" -eq 3 ] || fail "$label: the script must end with the migration's status 3, not $STATUS"
postinst_ran || fail "$label: package_postinst did not run"
started && fail "$label: Prokop was started on a configuration this release has not migrated"
handoff_consumed || fail "$label: the running state handed over by prerm was kept"
start_failure_recorded || fail "$label: the refused start was not recorded"
grep -q '^logger .*not migrated' "$EVENTS" || fail "$label: the refused start was not logged"
[ ! -e "$PROKOP_COMPONENT_UPDATE_CHECK_CACHE_DIR/prokop.json" ] || fail "$label: package_postinst did not do its other work"

label="package_postinst failed"
configure migrated
printf 'prokop.other=settings\n' >"$PROKOP_UCI_STATE_FILE"
MIGRATE_STATUS=0 run_case apk/backend-post-upgrade.sh "$STUB_LIB" 1
[ "$STATUS" -ne 0 ] || fail "$label: the script must report package_postinst's failure"
started && fail "$label: Prokop was started without its settings"

# A read-only overlay: the real migration cannot save its changes.
if ! unshare -rm true 2>/dev/null; then
  printf 'NOTE: no user and mount namespaces; the read-only overlay case is skipped\n'
else
  for script in ipk/postinst apk/backend-post-upgrade.sh; do
    label="$script, read-only overlay"
    configure old
    hook "$script" "$LIB"
    printf '1\n' >"$PROKOP_PACKAGE_UPGRADE_STATE"
    STATUS=0
    # shellcheck disable=SC2016,SC2046 # expanded by the inner sh; the package manager's arguments
    MIRROR_INDEX=listed PROKOP_TEST_DRIVER="$WORK_DIR/bin/core" PROKOP_LIB="$LIB" unshare -rm sh -c '
      mount --bind "$1" "$1" && mount -o remount,bind,ro "$1" || exit 90
      shift
      exec "$@"
    ' sh "$WORK_DIR/etc" sh "$WORK_DIR/hook" $(hook_args "$script") 2>"$WORK_DIR/stderr" || STATUS=$?
    [ "$STATUS" -ne 90 ] || fail "$label: could not mount the read-only overlay"
    [ "$STATUS" -ne 0 ] || fail "$label: the script reported success"
    grep -q 'config_version=1.0.1' "$PROKOP_UCI_STATE_FILE" || fail "$label: the configuration changed on a read-only overlay"
    postinst_ran || fail "$label: package_postinst did not run"
    started && fail "$label: Prokop was started on a configuration this release has not migrated"
    start_failure_recorded || fail "$label: the refused start was not recorded"
  done
fi

# ---- UC-077: the configuration comes back before the migrations -----------

label="empty configuration"
configure migrated
: >"$PROKOP_CONFIG_PATH"
MIGRATE_NEEDS_CONFIG=1 MIRROR_NEEDS_CONFIG=1 run_case ipk/postinst "$STUB_LIB" 1
[ "$STATUS" -eq 0 ] || fail "$label: the script exited $STATUS"
cmp -s "$PROKOP_DEFAULT_CONFIG_PATH" "$PROKOP_CONFIG_PATH" || fail "$label: the packaged defaults were not restored"
grep -Fxq 'migrate config=present' "$EVENTS" || fail "$label: the migrations ran without the configuration"
grep -Fxq 'mirror config=present' "$EVENTS" || fail "$label: the mirror migration ran without the configuration"
started || fail "$label: Prokop was not started again"

label="missing configuration"
configure migrated
rm -f "$PROKOP_CONFIG_PATH"
MIGRATE_NEEDS_CONFIG=1 MIRROR_NEEDS_CONFIG=1 run_case apk/backend-post-upgrade.sh "$STUB_LIB" 1
[ "$STATUS" -eq 0 ] || fail "$label: the script exited $STATUS"
cmp -s "$PROKOP_DEFAULT_CONFIG_PATH" "$PROKOP_CONFIG_PATH" || fail "$label: the packaged defaults were not restored"
grep -Fxq 'migrate config=present' "$EVENTS" || fail "$label: the migrations ran without the configuration"

# ---- one script for every variant -------------------------------------------

for script in backend-post-install.sh backend-post-upgrade.sh; do
  cmp -s "$WORK_DIR/scripts/ipk/postinst" "$WORK_DIR/scripts/apk/$script" ||
    fail "the ipk postinst and the apk $script must be the same script"
done
sh -n "$WORK_DIR/scripts/ipk/postinst" || fail "the postinst is no valid sh"
# The SDK recipe's postinst is the same text; make reads $$ as $.
awk '$0 == "define Package/prokop/postinst" { copy = 1; next } copy && $0 == "endef" { exit } copy { print }' \
  "$SDK_MAKEFILE" | sed 's/[$][$]/$/g' >"$WORK_DIR/sdk-postinst"
cmp -s "$WORK_DIR/scripts/ipk/postinst" "$WORK_DIR/sdk-postinst" ||
  fail "prokop/Makefile's postinst differs from build.sh's: $(diff "$WORK_DIR/scripts/ipk/postinst" "$WORK_DIR/sdk-postinst" | tr '\n' ' ')"

printf 'package postinst chain checks passed\n'
