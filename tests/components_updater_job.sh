#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROKOP_LIB="$ROOT_DIR/rust/src/router"
UPDATER=components/updater
UPDATES_MODULE=components/updates
ACTION_MODULE=components/action
WORK_DIR="$(mktemp -d)"
# shellcheck source=tests/helpers/owned_processes.sh
. "$ROOT_DIR/tests/helpers/owned_processes.sh"

cleanup() {
  [ -z "${alive_pid:-}" ] || owned_kill KILL "$alive_pid" || true
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

assert_eq() {
  local expected="$1"
  local actual="$2"
  local label="$3"

  [ "$actual" = "$expected" ] || fail "$label: expected '$expected', got '$actual'"
}

assert_eq "$(printf 'Latest version is installed\tcomponent is up to date (1.0)')" \
  "$("$PROKOP_RUST_CORE" router-v1 "$UPDATER" "$PROKOP_LIB" updates-check-result-row component 1.0 1.0 latest)" \
  "latest check result"
assert_eq "$(printf 'Update is available\tcomponent update is available: 1.0 -> 2.0')" \
  "$("$PROKOP_RUST_CORE" router-v1 "$UPDATER" "$PROKOP_LIB" updates-check-result-row component 1.0 2.0 outdated)" \
  "outdated check result"
assert_eq "$(printf 'Installed version is newer than release\tcomponent installed version is newer than upstream release: 2.0 -> 1.0')" \
  "$("$PROKOP_RUST_CORE" router-v1 "$UPDATER" "$PROKOP_LIB" updates-check-result-row component 2.0 1.0 dev)" \
  "dev check result"
if "$PROKOP_RUST_CORE" router-v1 "$UPDATER" "$PROKOP_LIB" updates-check-result-row component 1.0 2.0 invalid >/dev/null 2>&1; then
  fail "invalid check result status should be rejected"
fi
package_runtime_lib="$WORK_DIR/package-runtime-lib"
package_runtime_bin="$WORK_DIR/package-runtime-bin"
mkdir -p "$package_runtime_lib/components" "$package_runtime_lib/core" "$package_runtime_lib/singbox" "$package_runtime_bin"
export PROKOP_TEST_MODULES="$package_runtime_lib"
cat >"$package_runtime_lib/core/packages" <<'SH'
#!/bin/sh
case "$1" in
  opkg-version|apk-version) ;;
  apk-available-version) echo 1.2.3-r1 ;;
  *) exit 1 ;;
esac
SH
cat >"$package_runtime_lib/singbox/runtime" <<'SH'
#!/bin/sh
case "$1" in
  variant) echo stable ;;
  is-extended|is-tiny) exit 1 ;;
esac
SH
chmod +x "$package_runtime_lib/core/packages" "$package_runtime_lib/singbox/runtime"
cat >"$package_runtime_bin/opkg" <<'SH'
#!/usr/bin/env sh
set -eu
printf 'opkg %s\n' "$*" >>"${FAKE_OPKG_LOG:?}"
case "${1:-}" in
  list)
    if [ -e "${FAKE_OPKG_UPDATED:?}" ]; then
      printf 'sing-box - 1.2.3 - fake package\n'
    fi
    ;;
  update)
    : >"${FAKE_OPKG_UPDATED:?}"
    ;;
  download)
    [ -z "${FAKE_FEED_DOWN:-}" ] || exit 1
    printf 'ipk' >"${2}_1.2.3_all.ipk"
    ;;
  install|remove)
    ;;
  *)
    exit 1
    ;;
esac
SH
cat >"$package_runtime_bin/logger" <<'SH'
#!/usr/bin/env sh
exit 0
SH
chmod +x "$package_runtime_bin/opkg" "$package_runtime_bin/logger"

# UPD-14: the signed feed index lists the downloaded file, so it is the file
# that gets installed; the feed is not asked again once Prokop is stopped.
opkg_lists="$WORK_DIR/opkg-lists"
mkdir -p "$opkg_lists"
ipk_sum="$(printf 'ipk' | sha256sum | awk '{print $1}')"
printf 'Package: sing-box-tiny\nVersion: 1.2.3\nSHA256sum: %s\n\nPackage: sing-box\nVersion: 1.2.3\nSHA256sum: %s\n\n' \
  "$(printf 'other' | sha256sum | awk '{print $1}')" "$ipk_sum" | gzip -c >"$opkg_lists/openwrt_packages"
printf 'signature' >"$opkg_lists/openwrt_packages.sig"
run_opkg_stable() {
  rm -f "$WORK_DIR/opkg.log" "$WORK_DIR/opkg.updated"
  set +e
  env PATH="$package_runtime_bin:$PATH" \
  PROKOP_LIB="$package_runtime_lib" \
  PROKOP_RUNTIME_STATE_DIR="$WORK_DIR/package-runtime" \
  PROKOP_BIN="$WORK_DIR/missing-prokop" \
  PROKOP_SERVICE_INIT="$WORK_DIR/missing-init" \
  PROKOP_OPKG_LISTS_DIR="$opkg_lists" \
  FAKE_OPKG_LOG="$WORK_DIR/opkg.log" \
  FAKE_OPKG_UPDATED="$WORK_DIR/opkg.updated" "$@" \
  "$PROKOP_RUST_CORE" router-v1 "$ACTION_MODULE" "$package_runtime_lib" component-action sing_box install_stable >/dev/null
  set -e
}
run_opkg_stable
# (The stub binary never validates, so a rollback by name follows later.)
grep -E '^opkg install ' "$WORK_DIR/opkg.log" | head -n 1 |
  grep -Eq '^opkg install --force-overwrite --force-reinstall --force-downgrade .*/feed-sing-box/sing-box_1\.2\.3_all\.ipk$' ||
  fail "UPD-14: the downloaded sing-box package was not the one installed: $(cat "$WORK_DIR/opkg.log")"
OPKG_LOG="$WORK_DIR/opkg.log" node - <<'NODE'
const fs = require('fs');
const lines = fs.readFileSync(process.env.OPKG_LOG, 'utf8').trim().split(/\n+/);
function fail(message) {
  console.error(`${message}: ${JSON.stringify(lines)}`);
  process.exit(1);
}
const firstList = lines.indexOf('opkg list sing-box');
const update = lines.indexOf('opkg update');
const secondList = lines.indexOf('opkg list sing-box', firstList + 1);
const install = lines.findIndex(line => line.startsWith('opkg install ') && line.endsWith('/sing-box_1.2.3_all.ipk'));
if (firstList < 0) fail('initial stable sing-box package list lookup missing');
if (update <= firstList) fail('package list update must happen after empty initial lookup');
if (secondList <= update) fail('stable sing-box version must be resolved again after package list update');
if (install <= secondList) fail('stable sing-box install must happen after post-update version resolve');
const download = lines.indexOf('opkg download sing-box');
if (download <= secondList || download >= install) fail('B7: the stable sing-box package must be downloaded before the change starts');
NODE

# A file the feed index does not list is not installed: the change installs
# the package from the feed by name, as before UPD-14.
printf 'Package: sing-box\nVersion: 1.2.3\nSHA256sum: %s\n\n' "$(printf 'other' | sha256sum | awk '{print $1}')" >"$WORK_DIR/opkg-lists-other"
mkdir -p "$WORK_DIR/opkg-lists-unlisted"
cp "$WORK_DIR/opkg-lists-other" "$WORK_DIR/opkg-lists-unlisted/openwrt_packages"
run_opkg_stable PROKOP_OPKG_LISTS_DIR="$WORK_DIR/opkg-lists-unlisted"
if grep -Eq '^opkg install .*\.ipk$' "$WORK_DIR/opkg.log"; then
  fail "UPD-14: a file the feed index does not list was installed: $(cat "$WORK_DIR/opkg.log")"
fi
grep -E '^opkg install ' "$WORK_DIR/opkg.log" | head -n 1 | grep -Eq ' sing-box$' ||
  fail "UPD-14: an unlisted file did not fall back to the install by name: $(cat "$WORK_DIR/opkg.log")"

# B7: a feed that does not deliver the package, or a package that would not
# fit on the storage, refuses the change before anything is stopped, removed
# or installed.
feed_refusal() {
  local what="$1"
  shift
  rm -f "$WORK_DIR/opkg.log" "$WORK_DIR/opkg.updated"
  set +e
  env PATH="$package_runtime_bin:$PATH" \
    PROKOP_LIB="$package_runtime_lib" \
    PROKOP_RUNTIME_STATE_DIR="$WORK_DIR/package-runtime" \
    PROKOP_BIN="$WORK_DIR/missing-prokop" \
    PROKOP_SERVICE_INIT="$WORK_DIR/missing-init" \
    FAKE_OPKG_LOG="$WORK_DIR/opkg.log" \
    FAKE_OPKG_UPDATED="$WORK_DIR/opkg.updated" "$@" \
    "$PROKOP_RUST_CORE" router-v1 "$ACTION_MODULE" "$package_runtime_lib" component-action sing_box install_stable >"$WORK_DIR/feed-refusal.out" 2>&1
  local status=$?
  set -e
  [ "$status" -ne 0 ] || fail "$what: the change was not refused"
  grep -q '^opkg download sing-box$' "$WORK_DIR/opkg.log" || fail "$what: no download was tried"
  if grep -Eq '^opkg (install|remove) ' "$WORK_DIR/opkg.log"; then
    fail "$what: the change went on: $(cat "$WORK_DIR/opkg.log")"
  fi
}
feed_refusal "a feed without the package" FAKE_FEED_DOWN=1
grep -q 'Failed to download the sing-box package; the current sing-box was kept' "$WORK_DIR/feed-refusal.out" ||
  fail "a failed download does not say that the current sing-box was kept: $(cat "$WORK_DIR/feed-refusal.out")"
mkdir -p "$WORK_DIR/df-bin"
cat >"$WORK_DIR/df-bin/df" <<'SH'
#!/bin/sh
printf 'Filesystem 1K-blocks Used Available Use%% Mounted on\noverlayfs 10000 9900 100 99%% /overlay\n'
SH
chmod +x "$WORK_DIR/df-bin/df"
feed_refusal "a package that does not fit" PATH="$WORK_DIR/df-bin:$package_runtime_bin:$PATH"
grep -q 'Not enough free space on the router' "$WORK_DIR/feed-refusal.out" ||
  fail "the space refusal is not described: $(cat "$WORK_DIR/feed-refusal.out")"

cat >"$package_runtime_bin/apk" <<'SH'
#!/usr/bin/env sh
set -eu
printf 'apk %s\n' "$*" >>"${FAKE_APK_LOG:?}"
case "${1:-}" in
  info)
    exit 1
    ;;
  update|add|fix|del)
    exit 0
    ;;
  fetch)
    # OpenWrt apk-tools 3.0.5 rejects name=version for fetch.
    case "$4" in sing-box|sing-box-tiny) ;; *) exit 1 ;; esac
    printf 'apk' >"$3/$4-${FAKE_FETCH_VERSION:-1.2.3-r1}.apk"
    ;;
  *)
    exit 1
    ;;
esac
SH
chmod +x "$package_runtime_bin/apk"
run_apk_feed() {
  : >"$WORK_DIR/apk.log"
  PATH="$package_runtime_bin:$PATH" \
  PROKOP_LIB="$package_runtime_lib" \
  PROKOP_RUNTIME_STATE_DIR="$WORK_DIR/apk-package-runtime" \
  PROKOP_SERVICE_INIT="$WORK_DIR/missing-init" \
  FAKE_APK_LOG="$WORK_DIR/apk.log" \
  "$PROKOP_RUST_CORE" router-v1 "$ACTION_MODULE" "$package_runtime_lib" component-action sing_box "$1" >"$WORK_DIR/apk.out" 2>&1
}
FAKE_FETCH_VERSION=1.2.4-r1 run_apk_feed install_tiny && fail "accepted a different apk version"
grep -Eq '^apk fetch -o .*/feed-sing-box-tiny sing-box-tiny$' "$WORK_DIR/apk.log" ||
  fail "the tiny package must be fetched by name: $(cat "$WORK_DIR/apk.log")"
if grep -Eq '^apk (add|fix|del) ' "$WORK_DIR/apk.log"; then
  fail "the package changed between query and download: $(cat "$WORK_DIR/apk.log")"
fi
run_apk_feed install_stable || : # The fixture has no executable to validate.
grep -Eq '^apk fetch -o .*/feed-sing-box sing-box$' "$WORK_DIR/apk.log" ||
  fail "the stable package must be fetched by name: $(cat "$WORK_DIR/apk.log")"
# UPD-14: the fetched file is installed (apk checks its signature: no
# --allow-untrusted); only then is the package named without a version,
# which drops the file pin from /etc/apk/world so apk upgrade keeps
# updating it (UPD-3).
[ "$(grep -En -e '^apk add .*/feed-sing-box/sing-box-1\.2\.3-r1\.apk$' -e '^apk add sing-box$' "$WORK_DIR/apk.log" | cut -d: -f2 | sed 's#/.*/feed-sing-box/#FEED/#' | head -n 2 | tr '\n' '|')" = \
  'apk add FEED/sing-box-1.2.3-r1.apk|apk add sing-box|' ] ||
  fail "APK stable action must install the fetched file, then unpin it: $(cat "$WORK_DIR/apk.log")"
if sed '/^apk add sing-box$/q' "$WORK_DIR/apk.log" | grep -Eq -- '--allow-untrusted|^apk add sing-box='; then
  fail "UPD-14: APK installed without the signature check or from the network: $(cat "$WORK_DIR/apk.log")"
fi

"$PROKOP_RUST_CORE" router-v1 "$UPDATER" "$PROKOP_LIB" prokop-release-version-valid 3.2.3 ||
  fail "three-part Prokop release version should be valid"
for invalid_version in v3.2.3 1.2.3 3.2 3.2.3.4 3.2.3-1 3.2.3-r1; do
  if "$PROKOP_RUST_CORE" router-v1 "$UPDATER" "$PROKOP_LIB" prokop-release-version-valid "$invalid_version" >/dev/null 2>&1; then
    fail "invalid Prokop release version was accepted: $invalid_version"
  fi
done
assert_eq "-1" "$("$PROKOP_RUST_CORE" router-v1 "$UPDATER" "$PROKOP_LIB" prokop-release-version-compare 3.2.3 3.2.4)" \
  "three-part Prokop release version comparison"

assert_eq "1.13.14-extended-2.5.0" \
  "$(printf 'sing-box version 1.13.14-extended-2.5.0\n\nEnvironment: go1.26.4 linux/amd64\n' | "$PROKOP_RUST_CORE" router-v1 "$UPDATER" "$PROKOP_LIB" stdin-first-line-last-field)" \
  "sing-box extended binary version parsing"

component_actions_dir="$WORK_DIR/component-actions"
fake_lib="$WORK_DIR/lib"
mkdir -p "$fake_lib/components" "$fake_lib/config" "$fake_lib/core"
export PROKOP_TEST_MODULES="$fake_lib"
cat >"$fake_lib/components/action" <<'SH'
#!/bin/sh
[ "$1" = component-action ] || exit 1
printf '{"success":true,"kind":"component","component":"%s","action":"%s","message":"done","current_version":"1.0","latest_version":"1.0","changed":0,"status":"latest"}\n' "$2" "$3"
SH
chmod +x "$fake_lib/components/action"
# shellcheck source=tests/helpers/wait.sh
source "$ROOT_DIR/tests/helpers/wait.sh"
# Poll the async job every 50 ms (bounded) instead of in 1 s steps.
component_action_settled() {
  status_json="$(UPDATES_JOB_DIR="$component_actions_dir" \
    "$PROKOP_RUST_CORE" router-v1 "$UPDATES_MODULE" "$fake_lib" component-action-status "$1")"
  JSON_VALUE="$status_json" node - <<'NODE'
const value = JSON.parse(process.env.JSON_VALUE);
process.exit(value.running === false && value.success === true ? 0 : 1);
NODE
}

start_json="$(UPDATES_JOB_DIR="$component_actions_dir" \
  "$PROKOP_RUST_CORE" router-v1 "$UPDATES_MODULE" "$fake_lib" component-action-async sing_box check_update)"
job_id="$(JSON_VALUE="$start_json" node - <<'NODE'
const value = JSON.parse(process.env.JSON_VALUE);
if (!value.success || !value.job_id) {
  process.exit(1);
}
process.stdout.write(value.job_id);
NODE
)"
[ -n "$job_id" ] || fail "component action async should return a job id"

status_json=""
wait_until 30 component_action_settled "$job_id" || true

JSON_VALUE="$status_json" node - <<'NODE'
const value = JSON.parse(process.env.JSON_VALUE);
if (value.running !== false || value.success !== true || value.component !== "sing_box" ||
    value.action !== "check_update" || value.message !== "done" || value.exit_code !== 0) {
  console.error("component action async/status state mismatch: " + JSON.stringify(value));
  process.exit(1);
}
NODE

start_json="$(UPDATES_JOB_DIR="$component_actions_dir" \
  "$PROKOP_RUST_CORE" router-v1 "$UPDATES_MODULE" "$fake_lib" component-action-async sing-box check_update)"
job_id="$(JSON_VALUE="$start_json" node - <<'NODE'
const value = JSON.parse(process.env.JSON_VALUE);
if (!value.success || !value.job_id) {
  process.exit(1);
}
process.stdout.write(value.job_id);
NODE
)"
[ -n "$job_id" ] || fail "component action async should accept sing-box public name"

status_json=""
wait_until 30 component_action_settled "$job_id" || true

JSON_VALUE="$status_json" node - <<'NODE'
const value = JSON.parse(process.env.JSON_VALUE);
if (value.running !== false || value.success !== true || value.component !== "sing_box" ||
    value.action !== "check_update" || value.message !== "done" || value.exit_code !== 0) {
  console.error("component action public sing-box alias state mismatch: " + JSON.stringify(value));
  process.exit(1);
}
NODE

zapret_release_json="$(cat <<'JSON'
{
  "tag_name": "v70.1",
  "html_url": "https://example.com/zapret-release",
  "assets": [
    {"name": "zapret_v70.1_aarch64_generic.zip", "browser_download_url": "https://example.com/aarch64.zip"},
    {"name": "zapret_v70.1_mipsel_24kc.zip", "browser_download_url": "https://example.com/mipsel.zip"}
  ]
}
JSON
)"

assert_eq "$(printf 'mipsel_24kc\tzapret_v70.1_mipsel_24kc.zip\thttps://example.com/mipsel.zip\thttps://example.com/zapret-release\tv70.1')" \
  "$(printf '%s' "$zapret_release_json" | "$PROKOP_RUST_CORE" router-v1 "$UPDATER" "$PROKOP_LIB" release-select-arch-suffix-asset zip 'mipsel_24kc aarch64_generic')" \
  "release arch suffix selector"
[ -z "$(printf '%s' "$zapret_release_json" | "$PROKOP_RUST_CORE" router-v1 "$UPDATER" "$PROKOP_LIB" release-select-arch-suffix-asset zip 'arm_cortex-a7')" ] ||
  fail "release arch suffix selector should be empty for missing arch"

# A running component job whose worker is gone becomes stale, on the
# production path (components/updates component-action-status ->
# refresh_component_running_job_state; UC-179 moved these cases off the
# unused copy in components/updater): a job without a valid pid only
# after the grace period, a job with a pid only when that process is gone
# or is another process that reused the pid.
refresh_dir="$WORK_DIR/refresh-jobs"
mkdir -p "$refresh_dir"
now="$(date +%s)"
refresh_status() {
  UPDATES_JOB_DIR="$refresh_dir" UPDATES_JOB_STALE_GRACE_SECONDS=15 \
    "$PROKOP_RUST_CORE" router-v1 "$UPDATES_MODULE" "$fake_lib" component-action-status "$1" |
    node -e 'const v = JSON.parse(require("fs").readFileSync(0, "utf8")); console.log(v.running === true ? "running" : v.reason || "finished")'
}
refresh_job() {
  printf '{"success":true,"running":%s,"kind":"component","component":"sing_box","action":"check_update","message":"running","started_at":%s%s}\n' \
    "$2" "$3" "${4:-}" >"$refresh_dir/$1.json"
}
sleep 600 &
alive_pid=$!
sh -c 'exit 0' &
gone_pid=$!
wait "$gone_pid" || true
alive_ticks="$("$PROKOP_RUST_CORE" router-v1 tests/fixtures "$PROKOP_LIB" identity "$alive_pid" | cut -d' ' -f1)"

refresh_job no-pid-grace true "$now"
assert_eq running "$(refresh_status no-pid-grace)" "a job without a pid within the grace period"
refresh_job no-pid-late true $((now - 120))
assert_eq stale "$(refresh_status no-pid-late)" "a job without a pid after the grace period"
refresh_job alive-late true $((now - 120)) ",\"pid\":\"$alive_pid\""
assert_eq running "$(refresh_status alive-late)" "a job whose worker runs"
refresh_job alive-ticks true $((now - 120)) ",\"pid\":\"$alive_pid\",\"pid_ticks\":\"$alive_ticks\""
assert_eq running "$(refresh_status alive-ticks)" "a job whose worker runs with its start time"
refresh_job reused-pid true $((now - 120)) ",\"pid\":\"$alive_pid\",\"pid_ticks\":\"1\""
assert_eq stale "$(refresh_status reused-pid)" "a job whose pid another process reused"
refresh_job gone-grace true "$now" ",\"pid\":\"$gone_pid\""
assert_eq running "$(refresh_status gone-grace)" "a job whose worker just exited, within the grace period"
refresh_job gone-late true $((now - 120)) ",\"pid\":\"$gone_pid\""
assert_eq stale "$(refresh_status gone-late)" "a job whose worker exited"
refresh_job finished false $((now - 120))
assert_eq finished "$(refresh_status finished)" "a finished job"
owned_kill KILL "$alive_pid" || true
wait "$alive_pid" 2>/dev/null || true
alive_pid=""

# The stale state says the outcome is unknown.
stale_json="$(UPDATES_JOB_DIR="$refresh_dir" \
  "$PROKOP_RUST_CORE" router-v1 "$UPDATES_MODULE" "$fake_lib" component-action-status no-pid-late)"
JSON_VALUE="$stale_json" node - <<'NODE'
const value = JSON.parse(process.env.JSON_VALUE);
if (value.running !== false || value.success !== false || value.exit_code !== null || value.reason !== "stale") {
  console.error("stale state shape mismatch: " + JSON.stringify(value));
  process.exit(1);
}
NODE

printf 'component updater job checks passed\n'
