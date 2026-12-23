#!/usr/bin/env bash
# Exercise actual libuci commits without writing a host package or staging
# a delta. A read-only configuration must stop all dependent side effects.
set -euo pipefail
cd "$(dirname "$0")/../.."
core=$(realpath "${1:-rust/target/release/prokop-core}")
work=$(mktemp -d)
trap 'chmod u+w "$work/config"; rm -rf "$work"' EXIT
mkdir "$work"/{config,lib,bin,run,cache}
unset PROKOP_UCI_STATE_FILE PROKOP_UCI_LOG_FILE
export PROKOP_LIB="$work/lib" PROKOP_CONFIG="$work/config/prokop" PROKOP_UCI_CONFIG_DIR="$work/config"
export PROKOP_CONFIG_FILE="$PROKOP_CONFIG"
export PROKOP_RUNTIME_STATE_DIR="$work/run" PROKOP_CONFIG_NAME=prokop TMP_SUBSCRIPTION_FOLDER="$work/cache"
export PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_DIR="$work/persistent" PROKOP_INTERNAL_CONFIG_TRIGGER_GUARD="$work/guard"
export PROKOP_BIN="$work/no-cli" PROKOP_SERVICE_INIT="$work/no-init" PROKOP_OPKG_RECOVERY_DIR="$work/recovery"
export PROKOP_MANAGED_UPGRADE_SING_BOX_MARKER="$work/upgrade" PROKOP_TORRSERVER_DIRECT_INIT="$work/bin/direct"
export UPDATES_LOCK_DIR="$work/run/component-action.lock" ACTIONS="$work/actions" PATH="$work/bin:$PATH"
cat >"$work/bin/direct" <<'SH'
#!/bin/sh
echo "$*" >>"$ACTIONS"
SH
printf '#!/bin/sh\nexit 0\n' >"$work/bin/logger"
chmod +x "$work/bin/"*
cat >"$work/original" <<'UCI'
config settings 'settings'
    option config_version '1.0.1'
    option component_update_check_enabled '0'
    option torrserver_direct_enabled '1'
    option dns_server ''
    option bootstrap_dns_server ''
config section 'main'
    option enabled '1'
    option action 'connection'
    option proxy_config_type 'subscription'
    option subscription_url 'https://sub.example/list'
UCI
prefix=()
if (( EUID == 0 )); then
    prefix=(setpriv "--bounding-set=-dac_override,-dac_read_search")
fi
run() { "${prefix[@]}" "$core" router-v1 "$1" "$PROKOP_LIB" "${@:2}"; }
for writable in yes no; do
    for test in migrate migrate-podkop urltest torrserver; do
        chmod 700 "$work/config"
        cp "$work/original" "$PROKOP_CONFIG"
        chmod 600 "$PROKOP_CONFIG"
        : >"$ACTIONS"
        echo '{}' >"$work/cache/main.json"
        if [[ $writable == no ]]; then chmod 500 "$work/config"; fi
        status=0
        case $test in
            migrate*) run config/migration "$test" || status=$? ;;
            urltest) run config/urltest_override save main main-urltest https://check.example/generate_204 3m 50 30m 1 || status=$? ;;
            torrserver)
                run components/action component-action torrserver_direct disable >"$work/out" || status=$?
                if [[ $writable == yes ]]; then
                    jq -e '.success == true' "$work/out" >/dev/null
                    grep -Fxq stop "$ACTIONS"
                else
                    jq -e '.success == false and (.message | contains("Failed to save TorrServer Direct settings"))' "$work/out" >/dev/null
                    test ! -s "$ACTIONS"
                fi ;;
        esac
        if [[ $writable == yes ]]; then
            if [[ $status != 0 ]] || cmp -s "$work/original" "$PROKOP_CONFIG"; then
                echo "$test did not commit" >&2
                exit 1
            fi
            test "$(stat -c %a "$PROKOP_CONFIG")" = 600
            if [[ $test == migrate-podkop ]]; then
                test ! -e "$work/cache/main.json"
                if grep -Fq "dns_server ''" "$PROKOP_CONFIG"; then exit 1; fi
            fi
        else
            [[ $status != 0 || $test == torrserver ]]
            cmp "$work/original" "$PROKOP_CONFIG"
            test -e "$work/cache/main.json"
        fi
        echo "libuci $test writable=$writable: PASS"
    done
done
