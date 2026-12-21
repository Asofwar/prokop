#!/usr/bin/env bash
# Real supervisor/child identities in /proc. No device, privileges,
# network, service manager or installed provider is required.
set -euo pipefail
cd "$(dirname "$0")/../.."
export PROKOP_RUST_CORE PROKOP_LIB
PROKOP_RUST_CORE=$(realpath "${1:-rust/target/release/prokop-core}")
tmp=$(mktemp -d)
PROKOP_LIB="$tmp/native"
mkdir "$PROKOP_LIB"
export PROKOP_UCI_STATE_FILE="$tmp/state" PROKOP_RUNTIME_STATE_DIR="$tmp/run"
export BYEDPI_OPEN_FILES_LIMIT=311
export BYEDPI_STATE_DIR="$tmp/byedpi" BYEDPI_SERVICE_INIT="$tmp/not-installed"
export BYEDPI_BIN="$tmp/bin/ciadpi" BYEDPI_PORT_BASE=15550 BYEDPI_LISTEN_ADDRESS=127.0.0.8
mkdir -p "$tmp/bin" "$tmp/run"
export PATH="$tmp/bin:$PATH" POSIXLY_CORRECT=1
provider() {
    "$PROKOP_RUST_CORE" router-v1 providers/byedpi/runtime "$PROKOP_LIB" "$@"
}
cleanup() {
    provider stop-runtime >/dev/null 2>&1 || :
    rm -rf "$tmp"
}
trap cleanup EXIT
printf '#!/bin/sh\nexit 0\n' >"$tmp/bin/logger"
chmod +x "$tmp/bin/logger"
cc -Wall -Werror -x c -o "$BYEDPI_BIN" - <<'C'
#include <string.h>
#include <unistd.h>
int main(int argc, char **argv) {
    if (argc < 5 || strcmp(argv[1],"--ip") || strcmp(argv[2],"127.0.0.8")
        || strcmp(argv[3],"--port") || strcmp(argv[4],"15550")) return 1;
    alarm(60);
    for (;;) pause();
}
C
cat >"$tmp/state" <<EOF
prokop.settings=settings
prokop.settings.config_path=$tmp/config.json
prokop.first=section
prokop.first.action=byedpi
prokop.second=section
prokop.second.action=byedpi
prokop.second.enabled=0
EOF
cat >"$tmp/in.json" <<'JSON'
{"settings":{"log_level":"error"},"section":[{".name":"first","action":"byedpi","domain_list":["example.test"]}]}
JSON
"$PROKOP_RUST_CORE" router-v1 singbox/generator "$PROKOP_LIB" generate-config-fixture \
    "$tmp/in.json" "$tmp/config.json" 127.0.0.1 0 1 '' 1.14.1
jq -e 'any(.outbounds[]; .tag=="first-out" and .server=="127.0.0.8" and .server_port==15550)' "$tmp/config.json" >/dev/null
provider start-runtime # starts a real supervisor and provider
read -r original <"$tmp/byedpi/pid/first.pid"
read -r child <"$tmp/byedpi/child-pid/first.pid"
[[ $(readlink "/proc/$original/exe") == "$PROKOP_RUST_CORE" ]]
[[ $(readlink "/proc/$child/exe") == "$BYEDPI_BIN" ]]
awk '/Max open files/ {ok=($4 == 311 && $5 == 311)} END {exit !ok}' "/proc/$child/limits"
provider status | jq -e '.ready and .outbounds_configured and .routes_configured and .running_process_count==1' >/dev/null
provider snapshot-runtime "$tmp/snapshot"
provider preflight-runtime "$tmp/snapshot"
jq -e --arg core "$PROKOP_RUST_CORE" --arg lib "$PROKOP_LIB" \
    'length==1 and .[0].args[:4]==[$core,"router-v1","providers/byedpi/runtime",$lib] and
        .[0].args[4:7]==["supervisor","first","15550"]' "$tmp/snapshot" >/dev/null
jq --arg lib "$PROKOP_LIB" '.[0].args[:4]=["ucode","-L",$lib,($lib+"/providers/byedpi/runtime.uc")]' \
    "$tmp/snapshot" >"$tmp/legacy"
provider preflight-runtime "$tmp/legacy"
jq '.[0].args[0]="/wrong/core"' "$tmp/snapshot" >"$tmp/invalid"
if provider preflight-runtime "$tmp/invalid"; then exit 1; fi
jq '.[0].args[8]="/wrong/child.pid"' "$tmp/snapshot" >"$tmp/invalid"
if provider restore-runtime "$tmp/invalid"; then exit 1; fi
# No invalid record, including a later one, can replace a healthy instance.
for filter in '.[0].args[7]=null' '.[0].name="../first"' '.[0].args[4]="worker"' \
    '.[0].args[5]="other"' '.[0].args[6]="65536"' '.[0].args[6]="-1"' \
    '.[0].extra=true' '. + .' '.[0].args[7]="\u0000"' '. + [null]' '.[]'; do
    jq "$filter" "$tmp/snapshot" >"$tmp/invalid"
    if provider restore-runtime "$tmp/invalid"; then echo "Invalid plan accepted ($filter)" >&2; exit 1; fi
    kill -0 "$original"
    kill -0 "$child"
done
# A foreign, valid PID record must block replacement while leaving both processes alone.
foreign="$tmp/byedpi/pid/foreign.pid"
"$PROKOP_RUST_CORE" router-v1 core/pidfile_cli "$PROKOP_LIB" record "$$" "$foreign"
if provider snapshot-runtime "$tmp/invalid" || provider restore-runtime "$tmp/snapshot"; then exit 1; fi
kill -0 "$original"
kill -0 "$child"
rm "$foreign"
# An invalid later section must leave the existing supervisor alone.
sed -i 's/second.enabled=0/second.enabled=1/' "$tmp/state"
printf 'prokop.second.byedpi_cmd_opts=-o 2 --debug 1\n' >>"$tmp/state"
if provider start-runtime; then exit 1; fi
kill -0 "$original"
kill -0 "$child"
# A one-line child record is accepted only for a verified descendant.
echo "$child" >"$tmp/byedpi/child-pid/first.pid"
provider stop-owned-runtime
[[ ! -e "/proc/$child/exe" ]]
[[ ! -e "$tmp/byedpi/pid/first.pid" && ! -e "$tmp/byedpi/child-pid/first.pid" ]]
# Restore from the last working snapshot even with broken current settings.
provider restore-runtime "$tmp/snapshot"
read -r restored <"$tmp/byedpi/pid/first.pid"
[[ "$restored" != "$original" ]]
kill -0 "$restored"
provider stop-owned-runtime
# Replace an already running supervisor and prove both old processes exit.
provider restore-runtime "$tmp/snapshot"
read -r another <"$tmp/byedpi/pid/first.pid"
read -r another_child <"$tmp/byedpi/child-pid/first.pid"
provider restore-runtime "$tmp/legacy"
[[ ! -e "/proc/$another/exe" && ! -e "/proc/$another_child/exe" ]]
provider stop-owned-runtime
# A second child fails its readiness check. The first one must be cleaned up.
jq --arg child "$tmp/byedpi/child-pid/second.pid" \
    '. + [.[0] | .name="second" | .args[5]="second" | .args[6]="15551" | .args[8]=$child]' \
    "$tmp/snapshot" >"$tmp/multi"
if provider restore-runtime "$tmp/multi"; then exit 1; fi
for name in first second; do
    [[ ! -e "$tmp/byedpi/pid/$name.pid" && ! -e "$tmp/byedpi/child-pid/$name.pid" ]]
done
# A stale supervisor record cannot block the next valid recovery.
echo 2147483647 >"$tmp/byedpi/pid/first.pid"
provider restore-runtime "$tmp/legacy"
provider stop-owned-runtime
echo 'Provider lifecycle and rollback: PASS'

# The service user must never acquire a key via a link in a managed cache.
export PROKOP_SING_BOX_INIT_SCRIPT="$tmp/script" PROKOP_UJAIL_BIN="$tmp/ujail"
export PROKOP_PASSWD_FILE="$tmp/passwd" PROKOP_GROUP_FILE="$tmp/group" PROKOP_FUNCTIONS_SH="$tmp/functions"
export PROKOP_SING_BOX_USER_TEST_CHOWN_LOG="$tmp/log" PROKOP_RULESET_CACHE_DIR="$tmp/cache"
export PROKOP_SING_BOX_USER_DECISION_FILE="$tmp/decision" PROKOP_SING_BOX_CAPABILITIES_FILE="$tmp/caps"
printf '%s\n' 'Prokop managed sing-box service for binary variants' >"$tmp/script"
touch "$tmp/ujail" "$tmp/passwd"
printf 'other:x:65536:\n' >"$tmp/group"
cat >"$tmp/functions" <<'SH'
group_add() { printf '%s:x:%s:\n' "$1" "$2" >>"$PROKOP_GROUP_FILE"; }
user_add() { printf '%s:x:%s:%s:%s:%s:%s\n' "$1" "$2" "$3" "$4" "$5" "$6" >>"$PROKOP_PASSWD_FILE"; }
SH
printf 'prokop.settings.sing_box_unprivileged=1\nsing-box.main=sing-box\nsing-box.main.workdir=%s/workdir\n' "$tmp" >>"$tmp/state"
mkdir -m700 "$tmp/cache"
chmod 755 "$tmp"
printf 'private' >"$tmp/private"
chmod 600 "$tmp/private"
service() { "$PROKOP_RUST_CORE" router-v1 singbox/runtime "$PROKOP_LIB" "$@"; }
prepare() { service sing-box-prepare-user "$tmp/service.json"; }
for name in hard soft ../private; do
    case "$name" in
        hard) ln "$tmp/private" "$tmp/cache/hard" ;;
        soft) ln -s "$tmp/private" "$tmp/cache/soft" ;;
    esac
    printf '{"route":{"rule_set":[{"path":"%s/cache/%s"}]}}\n' "$tmp" "$name" >"$tmp/service.json"
    if prepare; then exit 1; fi
    service sing-box-user-status | jq -e '.requested and (.active|not) and .reason=="path_unreadable"' >/dev/null
    [[ ! -e "$tmp/decision" && $(stat -c %a "$tmp/private") == 600 ]]
    if grep -qE '(private|service.json|hard|soft) ' "$tmp/log"; then exit 1; fi
done
printf 'rules' >"$tmp/cache/rules.srs"
chmod 600 "$tmp/cache/rules.srs"
printf '{"route":{"rule_set":[{"path":"%s/cache/rules.srs"}]},"experimental":{"cache_file":{"enabled":true,"path":"%s/fake.db"}}}\n' "$tmp" "$tmp" >"$tmp/service.json"
prepare
prepare
service sing-box-user-status | jq -e '.requested and .active and .reason==""' >/dev/null
grep -qx prokop-sb "$tmp/decision"
[[ $(wc -l <"$tmp/passwd") == 1 && $(stat -c %a "$tmp/cache/rules.srs") == 640 ]]
[[ $(stat -c %a "$tmp/service.json") == 600 && $(stat -c %a "$tmp/fake.db") == 600 ]]
[[ $(grep -Fxc "$tmp/service.json 65537:65537" "$tmp/log") == 1 ]]
printf '{"endpoints":[{"type":"wireguard"}]}\n' >"$tmp/service.json"
if prepare; then exit 1; fi
[[ ! -e "$tmp/decision" ]]
service sing-box-user-status | jq -e '.reason=="unsupported_config"' >/dev/null
echo 'Service identity and file permissions: PASS'

# Only the table entries owned by Prokop and the uninstalled legacy
# package may be removed. Neighbouring names and IDs belong to the user.
export PROKOP_RT_TABLES="$tmp/rt_tables" PROKOP_LEGACY_FORKOP_ROOT="$tmp/root"
printf '105 prokop-office\n105 forkop-lan\n205 prokop\n' >"$tmp/kept"
cp "$tmp/kept" "$PROKOP_RT_TABLES"
printf '105 prokop\n105\tforkop\n' >>"$PROKOP_RT_TABLES"
"$PROKOP_RUST_CORE" router-v1 service/package "$PROKOP_LIB" remove-rt-tables-entry
cmp "$PROKOP_RT_TABLES" "$tmp/kept"
echo 'Exact routing table ownership: PASS'

# OpenWrt's rc.common lock belongs to the caller only. The asynchronous
# init command must be able to open that same lock immediately.
export PROKOP_UI_STATE_DIR="$tmp/ui" PROKOP_UI_SERVICE_ACTION_TIMEOUT_SECONDS=1
export PROKOP_UI_SERVICE_ACTION_SETTLE_SECONDS=1 PROKOP_SERVICE_INIT="$tmp/bin/demo-init"
export PROKOP_UI_COMPONENT_ACTION_DIR="$tmp/component" PROKOP_UI_SUBSCRIPTION_ACTION_DIR="$tmp/subs"
cat >"$PROKOP_SERVICE_INIT" <<'SH'
#!/bin/sh
[ "$#" = 1 ] && [ "$1" = stop ] && [ ! -e /proc/self/fd/1000 ] &&
    echo closed >"$PROKOP_RUNTIME_STATE_DIR/fd"
exit 1
SH
chmod +x "$PROKOP_SERVICE_INIT"
ui() { "$PROKOP_RUST_CORE" router-v1 service/ui "$PROKOP_LIB" "$@"; }
(
    exec 1000>"$tmp/procd.lock"
    flock 1000
    strace -qqf -e trace=execve -o "$tmp/service.trace" "$PROKOP_RUST_CORE" router-v1 service/ui "$PROKOP_LIB" service-action-async stop >"$tmp/job"
    if grep -E 'execve\("[^"]*/(ba|a)?sh", \[[^]]*"-c",' "$tmp/service.trace"; then
        echo "Unexpected shell between the parent and the UI worker" >&2
        exit 1
    fi
    for _ in {1..150}; do
        [[ -s "$tmp/run/fd" ]] && break
        sleep 0.02
    done
    grep -qx closed "$tmp/run/fd"
    [[ -e /proc/self/fd/1000 ]]
)
jobs="$tmp/ui/service-actions"
job="$jobs/$(jq -er .job_id "$tmp/job").json"
for _ in {1..150}; do
    jq -e '.running==false' "$job" >/dev/null && break
    sleep 0.02
done
jq -e '.running==false and .success==false' "$job" >/dev/null
# The original request may have been acknowledged or cleared by the UI.
ui service-action-wait-worker "$jobs/removed.json" reload removed
[[ ! -e "$jobs/removed.json" ]]
if PROKOP_WORKER_GATE="$jobs/removed.json" ui service-action-wait-worker "$jobs/removed.json" reload removed </dev/null; then
    echo 'A worker ran before the parent committed the PID' >&2
    exit 1
fi
cp "$job" "$jobs/done.json"
ui service-action-wait-worker "$jobs/done.json" stop "done"
cmp "$job" "$jobs/done.json"
echo 'Detached service lock and stale UI waiter: PASS'

# procd must supervise the installed native worker directly.
(
    procd_open_instance() { :; }
    procd_close_instance() { :; }
    procd_set_param() {
        if [[ $1 == command ]]; then
            shift
            printf '%s\n' "$@" >"$tmp/command"
        fi
    }
    # shellcheck source=prokop/files/etc/init.d/prokop-fw-watch
    . prokop/files/etc/init.d/prokop-fw-watch
    start_service
    printf '%s\n' /usr/libexec/prokop-core router-v1 service/fw_watch /usr/lib/prokop watch | cmp - "$tmp/command"
)
echo 'Direct procd supervision: PASS'
