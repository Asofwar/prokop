#!/bin/sh
# Surround the real lock operations with events and gates for concurrency tests.
set -eu
module=$2
shift 3
mode=$1
actor=${ACTOR:-B}
ev() { printf '%s\n' "$*" >>"$EVENTS"; }
real() { "$PROKOP_RUST_CORE" router-v1 "$module" "$REAL_LIB" "$@"; }
hold() {
    [ -n "${B_GATE:-}" ] || return 0
    n=0
    while [ ! -e "$B_GATE" ] && [ "$n" -lt 600 ]; do sleep 0.05; n=$((n+1)); done
}
case "$module:$mode" in
    service/state:runtime-dir-lock-owner) real "$@"; exit ;;
    service/state:*runtime-dir-lock*|service/state:*pending-reload*)
        case "${2:-}" in
            "$RELOAD_LOCK") name=reload ;;
            "$SUB_LOCK") name=sub ;;
            *) name=${2:-} ;;
        esac
        if [ -n "${ACTOR:-}" ]; then
            case "$mode" in
              *pending-reload*) ev "$actor $module $mode"; exit 0 ;;
            esac
        fi
        ev "$actor call $mode $name"
        if [ "$actor:$mode:$name" = B:acquire-runtime-dir-lock-wait:sub ]; then
            if [ -n "${SUB_WAIT_SECONDS:-}" ]; then set -- "$1" "$2" "$3" "$SUB_WAIT_SECONDS"; fi
            if [ "${SUB_FREED_AT_DEADLINE:-}" = 1 ]; then
                sleep "$4"
                touch "$TEST_WORK/worker.gate"
                n=0
                while [ -e "$2" ] && [ "$n" -lt 200 ]; do sleep 0.05; n=$((n+1)); done
            fi
        fi
        status=0
        real "$@" || status=$?
        case "$mode" in
            acquire*) ev "$actor $mode $name rc=$status"
                      if [ "$name:$status" = reload:0 ] && [ -n "${SUB_WAIT_SECONDS:-}" ]; then hold; fi ;;
            *) if [ -n "${SUB_WAIT_SECONDS:-}" ]; then ev "$actor $mode $name rc=$status"; fi ;;
        esac
        exit "$status" ;;
esac
if [ -n "${ACTOR:-}" ]; then
    ev "$actor $module $mode"
    case "$module:$mode" in
      subscription/cache:stop-deferred-bootstrap-worker) real "$@" ;;
      subscription/cache:prefetch-request|service/state:has-list-update-sources|service/state:prokop-stably-running|\
      service/state:sing-box-process-conflict|service/state:prokop-running) exit 1 ;;
      subscription/cache:update-request) echo '0 0 1 0' ;;
    esac
    exit 0
fi
case "$module:$mode" in
    subscription/cache:ensure-runtime-dirs) ;;
    subscription/cache:update-request)
        if [ -n "${SUB_WAIT_SECONDS:-}" ]; then
            ev 'B update ran'
        else
            ev 'B update begin'
            hold
            ev 'B update end'
        fi
        echo '0 0 1 0' ;;
    *) real "$@" ;;
esac
