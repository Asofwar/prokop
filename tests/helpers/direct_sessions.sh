#!/usr/bin/env bash
set -euo pipefail
[[ "$(readlink /proc/self/ns/net)" != "$(readlink /proc/1/ns/net)" ]]
# shellcheck source=tests/helpers/owned_processes.sh
. "$(dirname "$0")/owned_processes.sh"
work=$(mktemp -d)
cleanup() {
    local pid
    while read -r pid; do owned_kill TERM "$pid"; done < <(jobs -p)
    rm -rf "$work"
}
trap cleanup EXIT
echo 1 >/proc/sys/net/ipv4/ip_forward
for n in 1 2; do
    unshare -n sleep 60 &
    pid=$!
    for _ in {1..100}; do
        [[ "$(readlink /proc/"$pid"/ns/net)" != "$(readlink /proc/self/ns/net)" ]] && break
        sleep .01
    done
    ip link add dev "v$n" type veth peer name eth0 netns "$pid"
    ip addr add "11.$n.0.1/24" dev "v$n"
    ip link set "v$n" up
    peer=(nsenter -t "$pid" -n)
    "${peer[@]}" ip addr add "11.$n.0.2/24" dev eth0
    "${peer[@]}" ip link set eth0 up
    "${peer[@]}" ip route add default via "11.$n.0.1"
    if ((n == 1)); then client=$pid; fi
done
nft -f - <<'END'
table ip nat {
 chain post { type nat hook postrouting priority srcnat; oifname "v2" masquerade; }
}
END
export PROKOP_NFT_BATCH_FILE="$work/base"
apply() { "$PROKOP_RUST_CORE" router-v1 nft/apply "$PROKOP_LIB" "$@"; }
apply nft-create-runtime-base ProkopTable localv4 prokop_subnets prokop_ports prokop_ip_ports prokop_interfaces v1 0x00100000 0x00200000 198.18.0.0/15 1602 1 localv6
echo '{"section":[{".name":"allow",".type":"section","action":"bypass","ports":["8443"]},{".name":"other",".type":"section","action":"proxy","ports":["8444"]}]}' >"$work/rules"
apply nft-add-section-priority-rules-fixture "$work/rules" ProkopTable prokop_interfaces localv4 localv6 0x00100000
apply nft-populate-runtime-sets-fixture "$work/rules" 1 "" ProkopTable prokop_subnets prokop_ports prokop_ip_ports prokop_interfaces localv4 0x00100000
# Some WSL kernels omit nft_fib. No destination here is local to the router.
sed -i '/fib daddr type local/d' "$work/base"
echo 'add rule inet ProkopTable proxy meta mark 0x00100000 counter drop' >>"$work/base"
"${peer[@]}" node tests/helpers/direct_sessions.cjs server "$work" &
nsenter -t "$client" -n node tests/helpers/direct_sessions.cjs client "$work" &
testpid=$!
for pass in 1 2; do
    for _ in {1..400}; do
        [[ -e "$work/ready$pass" ]] && break
        sleep .01
    done
    test -f "$work/ready$pass"
    { if ((pass == 2)); then echo 'delete table inet ProkopTable'; fi; cat "$work/base"; } | nft -f -
    touch "$work/go$pass"
done
wait "$testpid"
for proto in tcp udp; do
    nft list chain inet ProkopTable priority_rules | grep -E "$proto dport @prokop_rule_allow_ports counter packets [1-9].*accept" >/dev/null
done
nft list chain inet ProkopTable proxy | grep -E 'counter packets [1-9].*drop' >/dev/null
