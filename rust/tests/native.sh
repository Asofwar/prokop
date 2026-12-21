#!/usr/bin/env bash
# No legacy tree, interpreter, or UCI command. Exercise the public commands
# and compare the live libuci path against the JSON fixture path.
set -euo pipefail
cd "$(dirname "$0")/../.."
core=$(realpath "${1:-rust/target/release/prokop-core}")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp"/{bin,lib,config,run}
export PROKOP_LIB="$tmp/lib" PROKOP_CONFIG="$tmp/config/prokop" PROKOP_UCI_CONFIG_DIR="$tmp/config"
export PROKOP_RUNTIME_STATE_DIR="$tmp/run" PROKOP_VERSION="3.0-test" TRAP_LOG="$tmp/trap"
unset PROKOP_UCI_STATE_FILE PROKOP_UCI_LOG_FILE
for cmd in ucode uci; do
    cat >"$tmp/bin/$cmd" <<'SH'
#!/bin/sh
echo "$0" >>"$TRAP_LOG"
exit 88
SH
    chmod +x "$tmp/bin/$cmd"
done
export PATH="$tmp/bin:$PATH"
cat >"$PROKOP_CONFIG" <<'UCI'
config settings 'settings'
    option log_level 'error'
    option clash_api_secret 'private-test-value'
config section 'demo'
    option action 'block'
    list domain 'example.test'
    list domain 'example.org'
    option label 'Block these'
config section
    option enabled '0'
    option label 'Disabled'
UCI
cat >"$tmp/in" <<'JSON'
{"settings":{"log_level":"error","clash_api_secret":"private-test-value"},"section":[{".name":"demo","action":"block","domain":["example.test","example.org"],"label":"Block these"}]}
JSON
run() { "$core" router-v1 "$1" "$PROKOP_LIB" "${@:2}"; }
run core/constants get PROKOP_VERSION | grep -Fxq "$PROKOP_VERSION"
"$core" cli show_version | grep -Fxq "$PROKOP_VERSION"
"$core" cli get_readonly_config_sections >"$tmp/read"
jq -e 'any(.[]; .[".name"]=="demo" and .label=="Block these") and
    any(.[]; .enabled=="0" and .label=="Disabled")' "$tmp/read" >/dev/null
if grep -q private-test-value "$tmp/read"; then exit 1; fi
run singbox/generator generate-config "$tmp/live" 127.0.0.1 0 1 '' 1.14.1
run singbox/generator generate-config-fixture "$tmp/in" "$tmp/fixture" 127.0.0.1 0 1 '' 1.14.1
cmp "$tmp/live" "$tmp/fixture"
grep -q example.test "$tmp/live"
test "$(stat -c %a "$tmp/live")" = 600
# Autotune must work on a private file and refuse uncommitted deltas.
export PROKOP_CONFIG_FILE="$PROKOP_CONFIG" PROKOP_AUTOTUNE_UCI_SAVEDIR="$tmp/deltas"
export PROKOP_AUTOTUNE_STATE_DIR="$tmp/run/autotune" PROKOP_AUTOTUNE_TMPDIR="$tmp"
export PROKOP_SCENARIO_DIR="$tmp/scenarios" PROKOP_UCI_SAVEDIR="$tmp/deltas"
export PROKOP_SNAPSHOT_LOCK_DIR="$tmp/snapshot.lock"
mkdir "$tmp/deltas"
"$core" cli autotune_policy_set observation 30m | jq -e '.status=="ok"' >/dev/null
grep -q "observation.*30m" "$PROKOP_CONFIG"
cp "$PROKOP_CONFIG" "$tmp/before"
echo "prokop.settings.unrelated='1'" >"$tmp/deltas/prokop"
if "$core" cli autotune_policy_set observation 1h >"$tmp/response"; then exit 1; fi
jq -e '.reason=="uncommitted_uci_changes"' "$tmp/response" >/dev/null
cmp "$tmp/before" "$PROKOP_CONFIG"
"$core" cli scenario save quiet '[{"id":"demo","action":"block","options":{"enabled":"0"}}]' |
    jq -e '.success==true' >/dev/null
if "$core" cli scenario preview quiet >"$tmp/response"; then exit 1; fi
jq -e '.reason=="pending_changes"' "$tmp/response" >/dev/null
test ! -e "$TRAP_LOG"
echo 'Native CLI, libuci and generator without an interpreter: PASS'

# The router protocol requires an absolute package root. Old interpreter and
# library injection flags must fail even when the named executable is valid.
for option in --ucode --library; do
    if "$core" router-v1 core/constants "$option" /bin/true /tmp/core/constants.uc get PROKOP_VERSION; then
        echo "unexpected entry point $option" >&2
        exit 1
    fi
done
test ! -e "$TRAP_LOG"
