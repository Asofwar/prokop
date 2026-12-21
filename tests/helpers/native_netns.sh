#!/usr/bin/env bash
# Only called by native_dns.sh inside an isolated user + network namespace.
set -euo pipefail
[[ "$(readlink /proc/self/ns/net)" != "$(readlink /proc/1/ns/net)" ]] || exit 1
# shellcheck source=tests/helpers/owned_processes.sh
. "$(dirname "$0")/owned_processes.sh"
batch=$1
port=$2
ip link set lo up
ip link add wan type dummy
ip link set wan up
ip addr add 192.0.2.9/24 dev wan
ip route add default dev wan
ip link add wgtest type dummy
ip link set wgtest up
native_routes() {
    "$PROKOP_RUST_CORE" router-v1 tests/fixtures "$PROKOP_LIB" native-routes "$PROKOP_RUNTIME_STATE_DIR/routes.json"
}
native() {
    printf '%s\n' '{"section":[{".name":"ai",".type":"section","action":"connection","dns_mode":"native","interface":"wgtest"}]}' >"$PROKOP_RUNTIME_STATE_DIR/routes.json"
    native_routes | jq -er 'first(.[]).mark'
}
mark=$(native)
[[ "$(native)" == "$mark" ]]
ip route get 203.0.113.23 mark "$mark" | grep -q 'dev wgtest'
ip link del wgtest
if ip route get 203.0.113.23 mark "$mark" 2>/dev/null; then exit 1; fi
echo '{"section":[]}' >"$PROKOP_RUNTIME_STATE_DIR/routes.json"
native_routes >/dev/null
if ip rule show | grep -q "$mark"; then exit 1; fi
nft -f - <<EOF
add table inet ProkopTable
add set inet ProkopTable lan { type ifname; }
add chain inet ProkopTable proxy { type filter hook prerouting priority -99; }
add set inet ProkopTable local4 { type ipv4_addr; }
add set inet ProkopTable local6 { type ipv6_addr; }
add chain inet ProkopTable priority_output_rules
add set inet ProkopTable prokop_dns_sources { type ipv4_addr; flags interval; }
add set inet ProkopTable prokop_dns_sources6 { type ipv6_addr; flags interval; }
add set inet ProkopTable prokop_dns_sources_mac { type ether_addr; }
add chain inet ProkopTable priority_rules { type filter hook prerouting priority -149; }
include "$(dirname "$batch")/protected"
EOF
work=$(dirname "$batch")
"$PROKOP_RUST_CORE" router-v1 nft/apply "$PROKOP_LIB" killswitch-render-fixture \
    "$work/protected.json" ProkopTable ProkopKillswitch "$work/guard.nft" 198.18.0.0/15 fc00::/18
nft -f "$work/guard.nft"
[[ -n "${NATIVE_DNSMASQ:-}" ]] || exit 0
mapfile -t args <"$(dirname "$batch")/args"
"$NATIVE_DNSMASQ" --no-daemon --user=root "${args[@]}" &
pid=$!
cleanup() {
    for child in "$pid" "${sb:-}" "${client:-}"; do
        if [[ -n "$child" ]]; then
            owned_kill TERM "$child" 2>/dev/null || true
            wait "$child" || true
        fi
    done
}
trap cleanup EXIT
if [[ -n "${NATIVE_SING_BOX:-}" ]]; then
    ip addr add 192.0.2.1/32 dev lo
    ip addr add 192.168.1.2/32 dev lo
    "$NATIVE_SING_BOX" run -c "$(dirname "$batch")/sing.json" &
    sb=$!
    kill -0 "$sb"
fi
python3 - "$port" <<'PY'
import os,socket,struct,time,sys
from pathlib import Path
server = socket.socket(socket.AF_INET,socket.SOCK_DGRAM)
full = bool(os.getenv("NATIVE_SING_BOX"))
server.bind(('192.0.2.1',53) if full else ('127.0.0.43',1605))
client = socket.socket(socket.AF_INET,socket.SOCK_DGRAM)
server.settimeout(3)
client.settimeout(3)
if full:
    client.bind(('192.168.1.2',0))
# Wait for the actual UDP listeners instead of guessing how fast the
# emulated router boots. Each query below still gets exactly one attempt.
pending = {int(sys.argv[1])}
if full:
    pending.update([1603, 1605])
deadline = time.monotonic() + 10
while pending:
    for path in map(Path, ['/proc/net/udp', '/proc/net/udp6']):
        if path.exists():
            pending.difference_update(int(row.split()[1].split(':')[1], 16)
                                      for row in path.read_text().splitlines()[1:])
    if time.monotonic() >= deadline and pending:
        raise TimeoutError(f'UDP listeners not ready: {pending}')
    if pending:
        time.sleep(.04)

# Fresh names exercise the first datagram of the dnsmasq -> native-resolver
# return path. A cache hit for one name cannot hide loss of a later query.
pairs = [(1,'203.0.113.23'), (28,'2001:db8::23')]
for index,(qtype,addr) in enumerate(pairs * (10 if full else 1)):
    q = b'\x07catalog\x08openclaw\x02ai\x00'+struct.pack('!HH',qtype,1)
    if full:
        label = ('q%d' % (index // 2)).encode() if index >= 2 else b''
        prefix = bytes([len(label)]) + label if label else b''
        q = prefix+b'\x06listed\x04test\0'+struct.pack('!HH',qtype,1)
    client.sendto(struct.pack('!6H',123+index,256,1,0,0,0)+q,('127.0.0.1',1603) if full else ('127.0.0.44',int(sys.argv[1])))
    msg,peer=server.recvfrom(4096)
    ip=socket.inet_pton(socket.AF_INET if qtype==1 else socket.AF_INET6,addr)
    server.sendto(msg[:2]+struct.pack('!5H',0x8180,1,1,0,0)+msg[12:12+len(q)]+b'\xc0\x0c'+struct.pack('!HHIH',qtype,1,60,len(ip))+ip,peer)
    answer = client.recv(4096)
    assert answer[:2] == struct.pack('!H',123+index) and ip in answer, (index, qtype)
print(f'Native DNS relay: {index+1} queries passed')
PY
nft list set inet ProkopTable "prokop_native_${port}_4" | grep -q '203.0.113.23'
nft list set inet ProkopTable "prokop_native_${port}_6" | grep -q '2001:db8::23'
# A client holding the previous DNS answer must not reach WAN after stop.
# Exercise IP inclusion, MAC inclusion and both exclusion variants.
if [[ -n "${NATIVE_FORWARD_TEST:-}" ]]; then
    if [[ -n "${sb:-}" ]]; then
        owned_kill TERM "$sb"
        wait "$sb" || true
        sb=
        ip addr del 192.168.1.2/32 dev lo
    fi
    unshare -n sleep 40 &
    client=$!
    sleep .15
    ip link add br-lan type veth peer name lan0
    ip link set lan0 netns "$client"
    ip addr add 192.168.1.1/24 dev br-lan
    ip link set br-lan up
    echo 1 >/proc/sys/net/ipv4/ip_forward
    ns() { nsenter -t "$client" -n "$@"; }
    ns ip link set lo up
    ns ip link set lan0 up
    for id in 2 3 4; do ns ip addr add "192.168.1.$id/24" dev lan0; done
    ns ip route add default via 192.168.1.1
    nft 'add chain inet ProkopNativeGuard check_wan { type filter hook forward priority 10; }'
    nft 'add rule inet ProkopNativeGuard check_wan oifname "wan" ip daddr 203.0.113.23 counter'
    probe() {
        ns ip link set lan0 address "02:00:00:00:00:$2"
        ns python3 -c 'import socket,sys
s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM)
s.bind(("192.168.1."+sys.argv[1],0))
s.sendto(b"probe",("203.0.113.23",443))' "$1"
        sleep .1
        nft list chain inet ProkopNativeGuard check_wan | grep -q "counter packets $3 "
    }
    nft 'add element inet ProkopTable lan { "br-lan" }'
    probe 2 09 0
    nft list chain inet ProkopTable priority_rules | grep -q 'counter packets 1 '
    nft list chain inet ProkopTable native_proxy | grep -q 'counter packets 1 .* drop'
fi
nft delete table inet ProkopTable
nft list set inet ProkopNativeGuard "prokop_native_${port}_4" | grep -q '203.0.113.23'
nft list set inet ProkopNativeGuard "prokop_native_${port}_6" | grep -q '2001:db8::23'
nft -f "$work/guard.nft"
nft list set inet ProkopNativeGuard "prokop_native_${port}_4" | grep -q '203.0.113.23'

if [[ -n "${NATIVE_FORWARD_TEST:-}" ]]; then
    probe 2 09 0
    probe 4 01 0
    probe 3 01 1
    probe 2 02 2
    probe 4 09 3
fi
