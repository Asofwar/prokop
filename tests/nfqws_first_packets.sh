#!/usr/bin/env bash
set -euo pipefail
# settings.nfqws_first_packets (opt-in): the queue rules of a zapret/zapret2
# rule take only the first packets of a connection (`ct original packets
# 1-N`, after bol-van/zapret common/nft.sh), N derived from the rule's
# strategy (providers/nfqueue/queue_limit); a strategy whose needs cannot
# be bounded keeps the unlimited queue. Off: the rules are exactly those of
# the releases before. The autotune side (probe table, verification) is in
# autotune_contract.sh and autotune_apply.sh.
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT HUP INT TERM
fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }
ok() { printf 'ok %s\n' "$1"; }

# ---- the limits a strategy needs --------------------------------------------

# ---- the nft rules ------------------------------------------------------------
printf '#!/bin/sh\nexit 0\n' >"$WORK/provider"
chmod 0755 "$WORK/provider"
rules() { # rules <setting> <action> <mark base> <queue base> -> batch lines
  cat >"$WORK/sections.json" <<JSON
{ "settings": { "nfqws_first_packets": "$1" },
  "section": [
    { ".name": "def", "action": "zapret" },
    { ".name": "custom", "action": "zapret", "nfqws_opt": "--dpi-desync=fake --dpi-desync-any-protocol" },
    { ".name": "tls", "action": "zapret", "nfqws_opt": "--filter-tcp=443 --dpi-desync=fake --dpi-desync-cutoff=n30" },
    { ".name": "z2", "action": "zapret2" }
  ] }
JSON
  : >"$WORK/batch.nft"
  PROKOP_NFT_BATCH_FILE="$WORK/batch.nft" "$PROKOP_RUST_CORE" router-v1 nft/apply "$LIB" nft-create-provider-output-rules-fixture \
    "$WORK/sections.json" ProkopTable "$2" "$WORK/provider" "$3" "$4" 0x40000000 0x20000000 || fail "rules $*"
  grep ' queue num ' "$WORK/batch.nft"
}
M='add rule inet ProkopTable mangle_output meta mark & 0xff0000ff =='
expected_off="$M 0x01000001 meta l4proto tcp counter queue num 4000 bypass
$M 0x01000001 meta l4proto udp counter queue num 4000 bypass
$M 0x01000002 meta l4proto tcp counter queue num 4001 bypass
$M 0x01000002 meta l4proto udp counter queue num 4001 bypass
$M 0x01000003 meta l4proto tcp counter queue num 4002 bypass
$M 0x01000003 meta l4proto udp counter queue num 4002 bypass"
for off in 0 ""; do
  [ "$(rules "$off" zapret 0x01000000 4000)" = "$expected_off" ] || fail "setting '$off': rules changed: $(cat "$WORK/batch.nft")"
done
ok "off (and absent): the queue rules of the releases before"

expected_on="$M 0x01000001 meta l4proto tcp ct original packets 1-9 counter queue num 4000 bypass
$M 0x01000001 tcp dport { 80 } counter queue num 4000 bypass
$M 0x01000001 meta l4proto udp ct original packets 1-9 counter queue num 4000 bypass
$M 0x01000002 meta l4proto tcp counter queue num 4001 bypass
$M 0x01000002 meta l4proto udp counter queue num 4001 bypass
$M 0x01000003 meta l4proto tcp ct original packets 1-29 counter queue num 4002 bypass
$M 0x01000003 meta l4proto udp ct original packets 1-9 counter queue num 4002 bypass"
[ "$(rules 1 zapret 0x01000000 4000)" = "$expected_on" ] || fail "zapret limited rules: $(cat "$WORK/batch.nft")"
expected_z2="$M 0x02000001 meta l4proto tcp ct original packets 1-20 counter queue num 4100 bypass
$M 0x02000001 tcp dport { 80 } counter queue num 4100 bypass
$M 0x02000001 meta l4proto udp ct original packets 1-5 counter queue num 4100 bypass"
[ "$(rules 1 zapret2 0x02000000 4100)" = "$expected_z2" ] || fail "zapret2 limited rules: $(cat "$WORK/batch.nft")"
ok "on: limited per rule from its strategy, keep-alive port after the limited TCP rule, unbounded custom strategy unlimited"

# The rules as nft parses them (a private namespace; this kernel may lack
# nft_queue, then the queue statement alone is left out).
if command -v nft >/dev/null 2>&1 && command -v unshare >/dev/null 2>&1 &&
  unshare --user --map-root-user --net nft list ruleset >/dev/null 2>&1; then
  rules 1 zapret 0x01000000 4000 >/dev/null
  { printf 'add table inet ProkopTable\nadd chain inet ProkopTable mangle_output { type route hook output priority mangle; policy accept; }\n'
    cat "$WORK/batch.nft"; } >"$WORK/check.nft"
  if ! unshare --user --map-root-user --net nft -c -f "$WORK/check.nft" 2>"$WORK/check.err"; then
    grep -q 'Could not process rule: No such file or directory' "$WORK/check.err" || fail "nft -c: $(cat "$WORK/check.err")"
    sed -E 's/ queue num [0-9]+ bypass/ accept/' "$WORK/check.nft" >"$WORK/check-noqueue.nft"
    unshare --user --map-root-user --net nft -c -f "$WORK/check-noqueue.nft" 2>"$WORK/check.err" ||
      fail "nft -c without queue: $(cat "$WORK/check.err")"
  fi
  unshare --user --map-root-user --net sh -c "nft -f '$WORK/check.nft' 2>/dev/null || nft -f '$WORK/check-noqueue.nft'; nft -j list chain inet ProkopTable mangle_output" >"$WORK/listing.json" ||
    fail "nft -f of the limited rules"
  node -e '
  const l = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8")).nftables.filter((x) => x.rule);
  const ct = l.filter((x) => x.rule.expr.some((e) => e.match && e.match.left.ct));
  const ranges = ct.map((x) => JSON.stringify(x.rule.expr.find((e) => e.match && e.match.left.ct).match));
  const want = [[1, 9], [1, 9], [1, 29], [1, 9]].map((r) => JSON.stringify({ op: "==", left: { ct: { key: "packets", dir: "original" } }, right: { range: r } }));
  if (JSON.stringify(ranges) !== JSON.stringify(want)) throw new Error(ranges.join("\n"));
  ' "$WORK/listing.json" || fail "the kernel listing of the limited rules"
  ok "nft -c and -f accept the limited rules; the listing shows ct original packets 1-N"
  # The kernel semantics the limit relies on: the packet being classified
  # counts (the SYN is packet 1), and loading the rule turns conntrack
  # accounting on even where net.netfilter.nf_conntrack_acct was 0.
  if command -v python3 >/dev/null 2>&1; then
    cat >"$WORK/kernel.sh" <<SH
set -e
python3 '$ROOT_DIR/tests/helpers/nft_packets.py' address lo 127.0.0.1/8
cat /proc/sys/net/netfilter/nf_conntrack_acct 2>/dev/null || echo unknown
nft add table inet t
nft add chain inet t c '{ type route hook output priority -150; policy accept; }'
nft add rule inet t c tcp dport 5555 tcp flags syn ct original packets 1 counter comment '"syn"'
nft add rule inet t c tcp dport 5555 ct original packets 1-3 counter comment '"first"'
nft add rule inet t c tcp dport 5555 counter comment '"all"'
cat /proc/sys/net/netfilter/nf_conntrack_acct 2>/dev/null || echo unknown
uv run --no-project python - <<'PY'
import socket
s = socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind(("127.0.0.1", 5555)); s.listen(4)
for i in range(2):
    c = socket.create_connection(("127.0.0.1", 5555)); a, _ = s.accept()
    for j in range(5):
        c.send(b"x" * 10); a.recv(100); a.send(b"y"); c.recv(10)
    c.close(); a.close()
PY
nft -j list chain inet t c
SH
    unshare --user --map-root-user --net bash "$WORK/kernel.sh" >"$WORK/kernel.out" 2>"$WORK/kernel.err" ||
      fail "kernel check: $(cat "$WORK/kernel.err")"
    node -e '
    const lines = require("fs").readFileSync(process.argv[1], "utf8").trim().split("\n");
    const after = lines[1];
    if (after !== "1" && after !== "unknown") throw new Error("accounting not turned on: " + lines.slice(0, 2));
    const rules = JSON.parse(lines[2]).nftables.filter((x) => x.rule);
    const n = Object.fromEntries(rules.map((x) => [x.rule.comment, x.rule.expr.find((e) => e.counter).counter.packets]));
    // Two connections from the router itself: one SYN each, three first
    // packets each, and more than three packets each in all.
    if (n.syn !== 2 || n.first !== 6 || !(n.all > 6)) throw new Error(JSON.stringify(n));
    ' "$WORK/kernel.out" || fail "kernel semantics of ct original packets: $(cat "$WORK/kernel.out")"
    ok "kernel: the SYN is packet 1, 1-3 takes three packets per connection, the rule turns conntrack accounting on"
  fi
else
  printf 'SKIP: nft check (no unprivileged nft namespace)\n'
fi

# ---- reload: a strategy change rebuilds the limited rules ---------------------
sig() { # sig <module> <mode> <setting> <nfqws_opt>
  cat >"$WORK/sig.json" <<JSON
{ "settings": { "nfqws_first_packets": "$3" }, "section": [ { ".name": "def", "action": "zapret", "nfqws_opt": "$4" } ] }
JSON
  "$PROKOP_RUST_CORE" router-v1 "$1" "$LIB" "$2" "$WORK/sig.json"
}
for pair in nft/apply:nft-runtime-signature-fixture service/state:nft-signature-fixture; do
  module="${pair%%:*}" mode="${pair#*:}"
  cat >"$WORK/sig.json" <<'JSON'
{ "section": [ { ".name": "def", "action": "zapret", "nfqws_opt": "--filter-tcp=443 --dpi-desync=fake" } ] }
JSON
  absent="$("$PROKOP_RUST_CORE" router-v1 "$module" "$LIB" "$mode" "$WORK/sig.json")"
  [ "$(sig "$module" "$mode" 0 '--filter-tcp=443 --dpi-desync=fake')" = "$absent" ] ||
    fail "$module: the option off must keep the signature of the releases before"
  [ "$(sig "$module" "$mode" 0 '--filter-tcp=443 --dpi-desync=fake --dpi-desync-cutoff=n30')" = "$absent" ] ||
    fail "$module: off, a strategy change is no nft change"
  on="$(sig "$module" "$mode" 1 '--filter-tcp=443 --dpi-desync=fake')"
  [ "$on" != "$absent" ] || fail "$module: switching the option on must rebuild nft"
  [ "$(sig "$module" "$mode" 1 '--filter-tcp=443 --dpi-desync=fake --dpi-desync-cutoff=n30')" != "$on" ] ||
    fail "$module: on, a strategy that changes the limit must rebuild nft"
  [ "$(sig "$module" "$mode" 1 '--filter-tcp=443 --dpi-desync=fake --dpi-desync-fooling=badsum')" = "$on" ] ||
    fail "$module: on, a strategy with the same limit is no nft change"
done
ok "nft signatures (apply, state): unchanged while off; on, follow the limits of each rule's strategy"

printf 'nfqws_first_packets: PASS\n'
