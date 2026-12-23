#!/usr/bin/env bash
# Exercise the packaged launcher, worker argv and status propagation. No service
# or network side effects. Both in-process dispatch and exec paths are covered.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export PROKOP_TEST_MODULES="$work/peers" PROKOP_FULL_UNINSTALL_LOCK="$work/removal.lock"
export PROKOP_RUNTIME_STATE_DIR="$work/run" PROKOP_LIB="$work/native"
mkdir -p "$work/peers/"{components,diagnostics} "$work/run"
cd "$work"
sed 's|/usr/libexec/prokop-core|"$PROKOP_RUST_CORE"|' "$root/prokop/files/usr/bin/prokop" >prokop
cat >peer <<'SH'
#!/bin/sh
name=${0#"$PROKOP_TEST_MODULES/"}
printf '%s %s' "$name" "$#"
printf ' <%s>' "$@"
SH
chmod +x prokop peer
for module in diagnostics/runtime components/updates components/action; do
    ln -s "$work/peer" "$work/peers/$module"
done
[[ $(./prokop show_version) == 'diagnostics/runtime 1 <show-version>' ]]
[[ $(./prokop subscription_update proxy 2 ignored) == 'components/updates 3 <subscription-update> <proxy> <2>' ]]
[[ $(./prokop component_action 'a $(touch bad)' install) == 'components/action 4 <component-action> <a $(touch bad)> <install> <>' ]]
[[ ! -e bad ]]
[[ $(./prokop component_update_check_cache) == 'components/updates 1 <component-update-check-cache>' ]]
[[ $(./prokop component_updates_if_due) == 'components/updates 1 <component-updates-if-due>' ]]
cat >status <<'SH'
#!/bin/sh
echo "$$" >pid
[ "$1" = router-v1 ] && [ "$2" = autotune/manager ] && [ "$4" = status ] || exit 101
if [ -n "${TEST_SIGNAL:-}" ]; then kill -TERM "$$"; fi
exit 7
SH
chmod +x status
export PROKOP_TEST_DRIVER="$work/status"
for signal in "" TERM; do
    rc=0
    TEST_SIGNAL="$signal" ./prokop autotune_status &
    pid=$!
    wait "$pid" || rc=$?
    [[ $(cat pid) == "$pid" ]]
    if [[ -n $signal ]]; then [[ $rc == 143 ]]; else [[ $rc == 7 ]]; fi
done
echo 'CLI arguments, worker identity, return and signal status passed'
