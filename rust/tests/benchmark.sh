#!/usr/bin/env bash
# Use the same ucode entry point for both measurements. Include worker startup.
set -euo pipefail
cd "$(dirname "$0")/../.."
core=$(realpath "${1:-rust/target/release/prokop-core}")
test -x "$core"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cp "$core" "$tmp/core"
cp -R prokop/files/usr/lib "$tmp/lib"
lib="$tmp/lib"
mod="$lib/routing/rulesets.uc"
export PROKOP_LIB="$lib"
for kind in domains subnets; do
    if [[ $kind == domains ]]; then
        key=domain_suffix
        awk 'BEGIN{for (i=50000;i>0;i--) print "host" i%40000 ".EXAMPLE.org"}' >"$tmp/input"
    else
        key=ip_cidr
        awk 'BEGIN{for (i=50000;i>0;i--) {j=i%40000; printf "10.%d.%d.0/24\n",int(j/256),j%256}}' >"$tmp/input"
    fi
    for mode in off "$tmp/core"; do
        export PROKOP_RUST_CORE="$mode"
        ucode -L "$lib" "$mod" create-source "$tmp/out"
        /usr/bin/time -f "$kind ${mode##*/} %e s %M KiB" ucode -L "$lib" "$mod" \
            import-plain-list "$tmp/input" "$tmp/out" "$key" "$kind" 5000
        if [[ $mode == off ]]; then
            cp "$tmp/out" "$tmp/before"
        else
            cmp "$tmp/out" "$tmp/before"
            sha256sum "$tmp/out"
        fi
    done
done

# Pre-generate the inputs. The benchmark never makes a network request.
awk 'BEGIN { for (i=1;i<=20000;i++) {
    print "Node" i ".EXAMPLE.org # comment"
    printf "10.%d.%d.0/24\n",int(i/256),i%256
}}' >"$tmp/mixed"
awk 'BEGIN {
    print "{\"version\":3,\"rules\":[{\"ip_cidr\":["
    for (i=40000;i>0;i--)
        printf "\"10.%d.%d.0/24\"%s",int(i/256),i%256,(i>1?",":"")
    print "],\"port\":[80,443]}]}"
}' >"$tmp/rules"
for order in 0 1; do
    awk -v reverse="$order" 'BEGIN {
        print "{\"outbounds\":["
        for (i=1;i<=5000;i++) {
            n=reverse ? 5001-i : i
            printf "{\"type\":\"trojan\",\"tag\":\"tag-%d-%d\",\"server\":\"node%d.test\",\"server_port\":443,\"tls\":{\"enabled\":true,\"alpn\":[\"h2\",\"http/1.1\"]}}%s",n,reverse,n,(i<5000?",":"")
        }
        print "]}"
    }' >"$tmp/nodes$order"
done
awk 'BEGIN {
    for (i=1;i<=5000;i++)
        printf "vless://id%d@node%d.test:443?security=tls&type=ws&path=%%2Fstream&alpn=h2#Node%%20%d\n",i,i,i
}' >"$tmp/uris"
# Compare a real refresh against a previous cache, including preserving
# aliases and the decision to leave the applied server order in place.
echo 'profile-title: Example' >"$tmp/headers"
PROKOP_RUST_CORE=off ucode -L "$lib" "$lib/subscription/parser.uc" normalize-content "$tmp/uris" "$tmp/previous"
cat >"$tmp/prepare.uc" <<'UC'
let p = require("subscription.parser");
let dir = ARGV[0], name = dir + "/" + ARGV[1];
let result = p.prepare_download(dir + "/uris", dir + "/headers", dir + "/previous",
    name + ".prepared", name + ".meta", true);
if (!result.valid || !result.unchanged || !result.stored)
    die("refresh changed the applied proxies\n");
UC
for variant in off core; do
    export PROKOP_RUST_CORE=off
    if [[ $variant == core ]]; then export PROKOP_RUST_CORE="$tmp/core"; fi
    /usr/bin/time -f "mixed $variant %e s %M KiB" ucode -L "$lib" "$lib/nft/apply.uc" \
        split-domain-subnet-file "$tmp/mixed" "$tmp/$variant.domains" "$tmp/$variant.subnets"
    /usr/bin/time -f "nft $variant %e s %M KiB" ucode -L "$lib" "$mod" \
        extract-ip-cidr-nft "$tmp/rules" "$tmp/$variant.u" "$tmp/$variant.s" '[]' '[]' capture
    /usr/bin/time -f "normalize $variant %e s %M KiB" ucode -L "$lib" "$lib/subscription/parser.uc" \
        normalize-content-validated "$tmp/uris" "$tmp/$variant.uris"
    /usr/bin/time -f "prepare $variant %e s %M KiB" ucode -L "$lib" "$tmp/prepare.uc" "$tmp" "$variant"
    /usr/bin/time -f "subscription $variant %e s %M KiB" ucode -L "$lib" "$lib/subscription/parser.uc" \
        runtime-outbounds-equal "$tmp/nodes0" "$tmp/nodes1" without-names
done
for suffix in domains subnets u s uris prepared meta; do cmp "$tmp/off.$suffix" "$tmp/core.$suffix"; done
[[ $(wc -l <"$tmp/core.s") == 80000 ]]
echo 'Benchmark output checks: PASS'

# A local rule set shared by routing and the autotuner. Include an unrelated
# CIDR array and require both the paginated list and the sample to match.
cat >"$tmp/prokop" <<'UCI'
config section 'a'
    option action 'zapret'
config autotune_target 'list'
    option rule_set 'bench'
    option sample '8'
UCI
export PROKOP_AUTOTUNE_SINGBOX_CONFIG="$tmp/sing-box.json" PROKOP_CONFIG_FILE="$tmp/prokop"
export PROKOP_AUTOTUNE_STATE_FILE="$tmp/missing" PROKOP_AUTOTUNE_APPLY_STATE="$tmp/missing"
cat >"$tmp/sing-box.json" <<JSON
{"route":{"rule_set":[{"type":"local","tag":"bench","format":"source","path":"$tmp/source.json"}],
"rules":[{"action":"route","rule_set":["bench"],"outbound":"a-out"}]}}
JSON
awk 'BEGIN{
   printf "{\"version\":3,\"rules\":[{\"domain_suffix\":["
   for(i=250000;i>0;i--)printf "\"bench%d.test\"%s",i,(i>1?",":"")
   printf "],\"ip_cidr\":["
   for(i=250000;i>0;i--)printf "\"10.%d.%d.%d/32\"%s",int(i/65536),int(i/256)%256,i%256,(i>1?",":"")
   print "]}]}"
}' >"$tmp/source.json"
wc -c "$tmp/source.json"
for variant in off core; do
    export PROKOP_AUTOTUNE_STATE_DIR="$tmp/run-$variant"
    export PROKOP_RUST_CORE=off
    if [[ $variant == core ]]; then export PROKOP_RUST_CORE="$tmp/core"; fi
    /usr/bin/time -f "list-domains $variant %e s %M KiB" ucode -L "$lib" "$lib/autotune/manager.uc" list-domains bench \
        | jq -ceS 'select(.total==250000 and .truncated and (.domains|length)==2000)' >"$tmp/$variant.domains.json"
    /usr/bin/time -f "list-sample $variant %e s %M KiB" ucode -L "$lib" "$lib/autotune/manager.uc" status \
        | jq -ceS '.targets[0].list | select(.total==250000 and (.members|length)==8)' >"$tmp/$variant.sample.json"
done
cmp "$tmp/off.domains.json" "$tmp/core.domains.json"
cmp "$tmp/off.sample.json" "$tmp/core.sample.json"
echo 'Rule list and deterministic sample: PASS'
