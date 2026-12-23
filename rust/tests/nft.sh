#!/usr/bin/env bash
# Capture nft requests without changing host firewall state.
set -euo pipefail
cd "$(dirname "$0")/../.."
CORE=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$CORE"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
lib="$tmp/lib"
mkdir "$lib"
export PROKOP_LIB="$lib"
export PATH="$tmp:$PATH" NFT_LOG="$tmp/nft.log" PROKOP_NFT_SUBNET_CACHE_DIR="$tmp/cache"
cat >"$tmp/nft" <<'SH'
#!/bin/sh
printf '%s\n' "$*" >>"$NFT_LOG"
SH
printf '#!/bin/sh\nexit 0\n' >"$tmp/logger"
chmod +x "$tmp"/{nft,logger}

cat >"$tmp/fixture" <<'JSON'
{"section":[{".name":"vpn",".type":"section","enabled":"1","action":"proxy","ip_cidr":["192.0.2.9"]},
 {".name":"ports",".type":"section","enabled":"1","action":"proxy","ip_cidr":["192.0.2.9"],"ports":["80","443"]}]}
JSON
printf ' example.ORG # comment\r\n.ПРИМЕР.РФ // note\n192.0.2.8\n10.0.0.0/8\r\n2001:DB8::/32\n10.0.0.0/8\n10.1.0.0/16\n::1\n# skip\nbad_entry\n' >"$tmp/input"
echo '{"rules":[{"ip_cidr":["::1","10.0.0.1"]},{"ip_cidr":["::2","10.0.0.0/8"],"port":[80,443,8080,8081]}]}' >"$tmp/rules"
apply() { "$CORE" router-v1 nft/apply "$lib" "$@"; }
apply split-domain-subnet-file "$tmp/input" "$tmp/d" "$tmp/s"
for section in vpn ports; do
    apply nft-add-subnet-file-for-section-fixture "$tmp/fixture" "$section" "$tmp/s" T s4 p4 2 s6 p6
done
apply nft-add-json-ruleset-subnets-for-section-fixture "$tmp/fixture" vpn "$tmp/rules" Test T s4 p4 "$tmp/u" "$tmp/scoped" 2 s6 p6
grep -qF '::2 . 8080-8081' "$NFT_LOG"
grep -qF '10.0.0.0/8' "$NFT_LOG"
# Direct file commands preserve errors, normalized ports, duplicates and order.
for kind in ips ports ip-ports ip-port-from-ip; do
    printf '192.0.2.1\n192.0.2.1\n192.0.2.1/01\n::ffff:192.0.2.1\n::1/0128\n::1 . 0443\n10.0.0.0/8 . 90-90\n::1 . 0\n127.0.0.1 . 80 . 81\n10-20\n009\nbad\n' >"$tmp/batch"
    apply nft-prepare-chunks "$tmp/batch" "$kind" '090,80-83,0' 2 "$tmp/c" "$tmp/i"
    "$CORE" batch-v1 "$kind" '090,80-83,0' 2 "$tmp/batch" >"$tmp/serialized"
    jq -r '.batch.chunks[]' "$tmp/serialized" | cmp - "$tmp/c"
    jq -r '.batch.invalid[]' "$tmp/serialized" | cmp - "$tmp/i"
    test -s "$tmp/i"
done
echo 'Native nft file imports: PASS'
