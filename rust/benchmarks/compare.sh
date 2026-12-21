#!/bin/sh
# Offline paired CLI and generator samples. Use an isolated Linux sandbox
# or the OpenWrt QEMU lab, with the same UCI configuration for both workers.
set -eu
export LC_ALL=C
[ "$#" = 4 ] || { echo "Usage: $0 MEASURE BASE NEW PAIRS" >&2; exit 2; }
meter=$1 base=$2 new=$3 pairs=$4
for exe in "$meter" "$base" "$new"; do test -x "$exe"; done
case "$pairs" in ''|*[!0-9]*) exit 2 ;; esac
[ "$pairs" -gt 0 ]
tmp=$(mktemp -d)
group=
cleanup() {
    if [ -n "$group" ]; then rmdir "$group" 2>/dev/null || :; fi
    rm -rf "$tmp"
}
trap cleanup EXIT
unset PROKOP_BENCH_CGROUP
export PROKOP_LIB=/usr/lib/prokop
export TMP_SING_BOX_FOLDER="$tmp/sing-box"
for count in 50 250; do
    awk -v n="$count" 'BEGIN {
        printf "{\"settings\":{\"log_level\":\"error\"},\"section\":["
        for (s=1;s<=n;s++) {
            printf "%s{\".name\":\"bench%d\",\".type\":\"section\",\"enabled\":\"1\",\"action\":\"block\",\"domain_suffix\":[",s==1?"":",",s
            for (j=1;j<=40;j++) printf "%s\"host%d.s%d.example.test\"",j==1?"":",",j,s
            printf "]}"
        }
        print "]}"
    }' >"$tmp/in$count"
done
for version in base new; do
    mkdir -p "$tmp/$version/run/section-cache"
    echo '{"subscriptionMetadata":[{"sourceIndex":1,"name":"home"}]}' >"$tmp/$version/run/section-cache/home.json"
done
sample() {
    version=$1
    if [ "$version" = base ]; then worker=$base; else worker=$new; fi
    export PROKOP_RUNTIME_STATE_DIR="$tmp/$version/run"
    export PROKOP_PERSISTENT_SUBSCRIPTION_CACHE_DIR="$tmp/$version/cache"
    export PROKOP_SYSTEM_INFO_CACHE_FILE="$tmp/$version/info"
    dest="$tmp/out"
    case "$op" in
        info-cold) rm -f "$PROKOP_SYSTEM_INFO_CACHE_FILE"; set -- cli get_system_info ;;
        info-warm) test -s "$PROKOP_SYSTEM_INFO_CACHE_FILE"; set -- cli get_system_info ;;
        get_subscription_metadata) set -- cli "$op" home ;;
        generate-*)
            count=${op#generate-}
            dest="$tmp/generated"
            rm -f "$dest"
            set -- router-v1 singbox/generator "$PROKOP_LIB" generate-config-fixture \
                "$tmp/in$count" "$dest" 127.0.0.1 0 1 '' 1.14.1 ;;
        *) set -- cli "$op" ;;
    esac
    if [ -n "${BENCH_CGROUP_ROOT:-}" ]; then
        group="$BENCH_CGROUP_ROOT/prokop-$$"
        mkdir "$group"
        export PROKOP_BENCH_CGROUP="$group"
    fi
    stats=$("$meter" "$tmp/out" "$worker" "$@")
    if [ -n "$group" ]; then rmdir "$group"; group=; fi
    test -s "$dest"
    digest=
    case "$op" in
        get_subscription_metadata) grep -q '"home"' "$dest" ;;
        info-warm) grep -q '"prokop_version"' "$dest" ;;
        generate-*)
            grep -Fq "host40.s$count.example.test" "$dest"
            digest=$(sha256sum "$dest")
            digest=${digest%% *}
            if [ ! -s "$tmp/$op.sha" ]; then echo "$digest" >"$tmp/$op.sha"; fi
            [ "$digest" = "$(cat "$tmp/$op.sha")" ] || { echo "Generator mismatch" >&2; exit 1; }
            ;;
    esac
    printf '%s,%s,%s,%s,%s,%s\n' "$run" "$op" "$version" "$stats" "$(wc -c <"$dest" | tr -d ' ')" "$digest"
}
echo 'pair,scenario,variant,wall_us,cpu_us,maxrss_kib,cgroup_peak_bytes,output_bytes,config_sha256'
run=0
while [ "$run" -le "$pairs" ]; do
    order='base new'
    if [ $((run % 2)) = 0 ]; then order='new base'; fi
    for op in info-cold info-warm get_status get_sing_box_status get_ui_state \
        get_subscription_metadata get_zapret_status get_health_status generate-50 generate-250; do
        for v in $order; do sample "$v"; done
    done
    run=$((run + 1))
done
