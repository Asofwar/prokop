#!/bin/sh
# The lifecycle and its locks are real. Expose deterministic service and
# download gates so that another process can request a stop during a step.
set -eu
module=$2
shift 3
op=$1
ev() { printf '%s\n' "$*" >>"$EVENTS"; }
real() { exec "$PROKOP_RUST_CORE" router-v1 "$module" "$REAL_LIB" "$@"; }
armed() {
    [ -f "$SING_BOX_STATE.$1" ] && rm -f "$SING_BOX_STATE.$1"
}
gate() {
    n=0
    while [ -n "$1" ] && [ ! -e "$1" ] && [ "$n" -lt 600 ]; do
        sleep 0.05
        n=$((n+1))
    done
}
fail_step() {
    if armed stop-meanwhile; then echo stop >"$STOP_MARKER"; fi
    ev "$1 failed"
    exit 1
}
running() { grep -qx running "$SING_BOX_STATE"; }
case "$module" in
    service/state)
        case "$op" in
            *runtime-dir-lock*|runtime-apply-allowed|stop-requested)
                rc=0
                "$PROKOP_RUST_CORE" router-v1 "$module" "$REAL_LIB" "$@" || rc=$?
                if [ "$op" = runtime-apply-allowed ] && [ "$STOP_TEST" = serial ]; then ev "$op rc=$rc"; fi
                exit "$rc" ;;
        esac
        if [ "$STOP_TEST" = explicit ]; then
            case "$op" in
                *sing-box*|*managed-upgrade*)
                    rc=0
                    "$PROKOP_RUST_CORE" router-v1 "$module" "$REAL_LIB" "$@" || rc=$?
                    case "$op" in *stop*sing-box*) ev "state $op -> $rc" ;; esac
                    exit "$rc" ;;
                clear-reload-state) ev "state $op"; exit 0 ;;
                *) ev "unmodelled state mode $op"; exit 97 ;;
            esac
        fi
        case "$op" in
            stop-managed-sing-box-runtime|stop-owned-sing-box-runtime)
                ev "${op%-sing-box-runtime}"
                if armed nft-list-fails; then echo 1 >"$NFT_TABLE_FILE.list-fails"; fi
                if armed stop-fails; then fail_step stop-managed; fi
                if armed gate-armed; then ev "stop-managed held"; gate "${STOP_MANAGED_GATE:-}"; fi
                echo stopped >"$SING_BOX_STATE" ;;
            start-managed-sing-box-runtime)
                ev start-managed
                [ "$STOP_TEST" != sticky ] || exit 1
                if armed start-fails; then fail_step start-managed; fi
                echo running >"$SING_BOX_STATE"
                if armed start-gate-armed; then ev "start-managed held"; gate "${START_MANAGED_GATE:-}"; fi ;;
            wait-single-ready-sing-box-runtime) running && [ ! -e "$STOP_MARKER" ] || exit 1 ;;
            prokop-running|prokop-stably-running) running && [ -e "$NFT_TABLE_FILE" ] || exit 1 ;;
            sing-box-process-conflict) [ "${FAKE_CONFLICT:-}" = 1 ] || exit 1 ;;
            sing-box-service-running) ev "state $op"; running ;;
            run-pending-reload-if-requested)
                held=''
                if [ -e "$RELOAD_LOCK" ]; then held=' (reload.lock held)'; fi
                ev "state $op$held" ;;
            sync-time-if-needed) ev "state $op" ;;
            # Rule-set downloads have their own controlled gates. A startup in
            # these tests has no list generation to prepare over the network.
            has-list-update-sources) ev "state $op"; exit 1 ;;
            list-update-signature|consume-pending-reload) real "$@" ;;
            clear-reload-state|mark-pending-reload|write-current-reload-state-clean|capture-reload-state|has-nft-list-update-sources|write-captured-reload-state)
                ev "state $op" ;;
            *) echo "$op" >>"$UNMODELLED_MODES"; exit 97 ;;
        esac ;;
    service/initd|service/lifecycle|core/*|singbox/rulesets|singbox/ruleset_cache)
        real "$@" ;;
    *)
        if [ "$STOP_TEST" = explicit ]; then
            case "$module $op" in
                'dns/apply '*) ev "dns $op" ;;
                'nft/apply tproxy-marking-rule4-present') [ -e "$IP_RULE_FILE" ] ;;
                'nft/apply remove-tproxy-route-rule') ev "nft $op"; rm -f "$IP_RULE_FILE" ;;
                'nft/apply remove-dpi-transition-guard') exit 0 ;;
                'nft/apply '*|*' runtime-list-cache-active') exit 1 ;;
                'singbox/runtime '*) real "$@" ;;
            esac
            exit 0
        fi
        case "$module" in
            singbox/priority|singbox/dns_failover) ev "${module#*/} $op" ;;
            subscription/cache)
                if [ "$STOP_TEST" = sticky ]; then ev "subscription $op"; exit 0; fi
                case "$op" in
                    update-request)
                        ev 'update begin'
                        gate "${UPDATE_GATE:-}"
                        ev 'update end'
                        echo '1 0 0 0' ;;
                    ensure-runtime-dirs) exit 0 ;;
                    *) exit 64 ;;
                esac ;;
            singbox/runtime)
                ev "singbox $op"
                if [ "$op" = commit-config-stage ] && [ -n "${3:-}" ]; then echo backup >"$3"; fi
                if [ "$op" = patch-dns-config ]; then
                    if armed patch-fails; then
                        echo stop >"$STOP_MARKER"
                        ev "singbox patch-dns-config failed"
                        exit 1
                    fi
                    echo '{}' >"$TMPDIR/dns-backup.json"
                    printf '1\t%s\n' "$TMPDIR/dns-backup.json"
                fi ;;
            config/validator) exit 0 ;;
            service/reload)
                if [ "$STOP_TEST" = serial ]; then real "$@"; fi
                ev "reload-plan $op"; [ "$op" != plan-state-files ] || exit 2 ;;
            *) real "$@" ;;
        esac ;;
esac
