#!/bin/sh
# Only injected for an explicit live profile in a disposable QEMU guest.
set -eu
grep -qw prokop_qa=1 /proc/cmdline || exit 2
version=$1
count=$2
group=$3/prokop-live-$$
export PROKOP_BENCH_CGROUP="$group"
snapshot() {
    proc=/proc/$2
    if [ -r "$proc/smaps_rollup" ]; then
        awk -v prefix="$run,$version,$1,$2" '
            /^Rss:/ {rss=$2} /^Pss:/ {pss=$2} /^Anonymous:/ {anon=$2}
            END {if(!rss)exit 1;printf "IDLE,%s,%s,%s,%s\n",prefix,rss,anon,pss}
        ' "$proc/smaps_rollup"
    else
        awk -v prefix="$run,$version,$1,$2" '
            /^VmRSS:/ {rss=$2} /^RssAnon:/ {anon=$2}
            END {if(!rss)exit 1;printf "IDLE,%s,%s,%s,\n",prefix,rss,anon}
        ' "$proc/status"
    fi
}
# Let the startup checks and automatic latency probe finish before sampling.
sleep 10
watch=
for pid in $(pidof prokop-core); do
    if tr '\000' ' ' <"/proc/$pid/cmdline" | grep -q 'router-v1 service/fw_watch '; then
        watch=$pid
    fi
done
test -n "$watch"
sb=$(pidof sing-box)
test -d "/proc/$sb"
sha256sum /usr/libexec/prokop-core
run=0
while [ "$run" -le "$count" ]; do
    sleep 1
    snapshot fw_watch "$watch"
    snapshot sing-box "$sb"
    for op in get_status get_ui_state; do
        mkdir "$group"
        stats=$(/lab/measure /lab/reply /usr/libexec/prokop-core cli "$op")
        rmdir "$group"
        grep -q '"running": *1' /lab/reply
        printf 'LIVE,%s,%s,%s,%s\n' "$run" "$version" "$op" "$stats"
    done
    run=$((run+1))
done
