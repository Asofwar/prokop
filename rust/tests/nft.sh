#!/usr/bin/env bash
# Test the file-to-nft path with captures only. Never call the system nft.
set -euo pipefail
cd "$(dirname "$0")/../.."
export CORE TRACE NFT_LOG
CORE=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$CORE"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
TRACE="$tmp/trace"
lib="$PWD/prokop/files/usr/lib"
export PATH="$tmp:$PATH"
cat >"$tmp/worker" <<'SH'
#!/bin/sh
# Exercise the standalone v1 protocol of a pre-router worker.
[ "$1" != router-v1 ] || exit 2
"$CORE" "$@"
rc=$?
echo "$1:$rc" >>"$TRACE"
exit "$rc"
SH
cat >"$tmp/nft" <<'SH'
#!/bin/sh
printf '%s\n' "$*" >>"$NFT_LOG"
SH
printf '#!/bin/sh\nexit 0\n' >"$tmp/logger"
chmod +x "$tmp"/{worker,nft,logger}

cat >"$tmp/fixture" <<'JSON'
{"section":[{".name":"vpn",".type":"section","enabled":"1","action":"proxy","ip_cidr":["192.0.2.9"]},
 {".name":"ports",".type":"section","enabled":"1","action":"proxy","ip_cidr":["192.0.2.9"],"ports":["80","443"]}]}
JSON
printf ' example.ORG # comment\r\n.ПРИМЕР.РФ // note\n192.0.2.8\n10.0.0.0/8\r\n2001:DB8::/32\n10.0.0.0/8\n10.1.0.0/16\n::1\n# skip\nbad_entry\n' >"$tmp/input"
echo '{"rules":[{"ip_cidr":["::1","10.0.0.1"]},{"ip_cidr":["::2","10.0.0.0/8"],"port":[80,443,8080,8081]}]}' >"$tmp/rules"
nft_uc() { ucode -L "$lib" "$lib/nft/apply.uc" "$@"; }
check() {
    local variant expected=$1
    : >"$TRACE"
    for variant in old new router; do
        export PROKOP_RUST_CORE=off PROKOP_NFT_SUBNET_CACHE_DIR="$tmp/$variant.cache"
        if [[ $variant == new ]]; then export PROKOP_RUST_CORE="$tmp/worker"; fi
            if [[ $variant == router ]]; then export PROKOP_RUST_CORE="$CORE"; fi
        NFT_LOG="$tmp/$variant.log"
        : >"$NFT_LOG"
        nft_uc split-domain-subnet-file "$tmp/input" "$tmp/$variant.d" "$tmp/$variant.s"
        for section in vpn ports; do
            nft_uc nft-add-subnet-file-for-section-fixture "$tmp/fixture" "$section" "$tmp/$variant.s" T s4 p4 2 s6 p6
        done
        nft_uc nft-add-json-ruleset-subnets-for-section-fixture "$tmp/fixture" vpn "$tmp/rules" Test T s4 p4 "$tmp/u" "$tmp/s" 2 s6 p6
    done
    cmp "$tmp/old.d" "$tmp/new.d"
    cmp "$tmp/old.d" "$tmp/router.d"
    cmp "$tmp/old.s" "$tmp/new.s"
    cmp "$tmp/old.s" "$tmp/router.s"
    cmp "$tmp/old.log" "$tmp/new.log"
    cmp "$tmp/old.log" "$tmp/router.log"
    grep -qF '::2 . 8080-8081' "$tmp/new.log"
    [[ $(cat "$TRACE") == "$expected" ]] || { cat "$TRACE"; exit 1; }
}
check $'split-v1:0\nchunks-v1:0\nchunks-v1:0\nnft-v1:0\nchunks-v1:0\nchunks-v1:0'
# Direct file commands preserve errors, normalized ports, duplicates and order.
for kind in ips ports ip-ports ip-port-from-ip; do
    printf '192.0.2.1\n192.0.2.1\n192.0.2.1/01\n::ffff:192.0.2.1\n::1/0128\n::1 . 0443\n10.0.0.0/8 . 90-90\n::1 . 0\n127.0.0.1 . 80 . 81\n10-20\n009\nbad\n' >"$tmp/batch"
    : >"$TRACE"
    for variant in old new router; do
        export PROKOP_RUST_CORE=off
        if [[ $variant == new ]]; then export PROKOP_RUST_CORE="$tmp/worker"; fi
            if [[ $variant == router ]]; then export PROKOP_RUST_CORE="$CORE"; fi
        nft_uc nft-prepare-chunks "$tmp/batch" "$kind" '090,80-83,0' 2 "$tmp/$variant.c" "$tmp/$variant.i"
    done
    cmp "$tmp/old.c" "$tmp/new.c"
    cmp "$tmp/old.c" "$tmp/router.c"
    cmp "$tmp/old.i" "$tmp/new.i"
    cmp "$tmp/old.i" "$tmp/router.i"
    [[ $(cat "$TRACE") == batch-v1:0 ]]
done
# A malformed answer must never get as far as the nft command.
cat >"$tmp/worker" <<'SH'
#!/bin/sh
# Exercise the standalone v1 protocol of a pre-router worker.
[ "$1" != router-v1 ] || exit 2
echo called >>"$TRACE"
echo '{"version":1,"kind":"chunks","format":"ips","v4":{"chunks":["1\t192.0.2.1;bad"],"invalid":[]},"v6":{"chunks":[],"invalid":[]}}'
SH
echo '::ffff:198.51.100.7' >>"$tmp/input"
check $'called\ncalled\ncalled'
echo 'Rust/ucode nft file imports: PASS'
