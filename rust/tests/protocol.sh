#!/usr/bin/env bash
# A successful worker invocation alone is not enough: use distinctive valid
# replies so that silently recalculating in ucode cannot pass this test.
set -euo pipefail
cd "$(dirname "$0")/../.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
lib="$PWD/prokop/files/usr/lib"
export PATH="$tmp:$PATH" PROKOP_RUST_CORE="$tmp/worker" NFT_LOG="$tmp/nft.log"
cat >"$tmp/worker" <<'SH'
#!/bin/sh
case "$1" in
    import-v1) echo '{"version":1,"kind":"import","key":"domain_suffix","source":{"version":3,"rules":[{"domain_suffix":["from.worker"]}]},"accepted":1,"counts":[],"invalid":[]}' ;;
    patch-v1)
        echo ready
        head -c "$4" >/dev/null
        echo '{"version":1,"kind":"patch","key":"domain_suffix","source":{"version":3,"rules":[{"domain_suffix":["patched.worker"]}]}}' ;;
    link-v1)
        echo ready
        exit 1 ;;
    validate-v1) echo '{"version":1,"kind":"validate","valid":true}' ;;
    compare-v1) echo '{"version":1,"kind":"compare","equal":true}' ;;
    info-v1) echo '{"version":1,"kind":"info","rules":true,"domains":true,"addresses":true}' ;;
    split-v1) printf '%s\n' '{"version":1,"kind":"split","domains":"x.org\n","domains_bytes":6,"subnets":"","subnets_bytes":0}' ;;
    nft-v1) printf '%s\n' '{"version":1,"kind":"nft","mode":"bypass","unscoped":"::1\n","unscoped_bytes":4,"scoped":"","scoped_bytes":0}' ;;
    chunks-v1) printf '%s\n' '{"version":1,"kind":"chunks","format":"ips","v4":{"chunks":["1\t192.0.2.77"],"invalid":[]},"v6":{"chunks":[],"invalid":[]}}' ;;
    *) exit 2 ;;
esac
SH
cat >"$tmp/nft" <<'SH'
#!/bin/sh
printf '%s\n' "$*" >>"$NFT_LOG"
SH
printf '#!/bin/sh\nexit 0\n' >"$tmp/logger"
chmod +x "$tmp"/{nft,worker,logger}
echo '{}' >"$tmp/input"
echo '{"section":[{".name":"vpn",".type":"section","enabled":"1","action":"proxy","ip_cidr":["192.0.2.1"]}]}' >"$tmp/fixture"
cat >"$tmp/use.uc" <<'UC'
let rules = require("routing.rulesets");
let parser = require("subscription.parser");
let path = ARGV[0];
if (!parser.validate_subscription(path)) die("ignored validate-v1\n");
if (!parser.runtime_outbounds_equal(path,path)) die("ignored compare-v1\n");
let summary = rules.ruleset_info(path);
if (!summary.rules || !summary.domains || !summary.addresses) die("ignored info-v1\n");
UC
ucode -L "$lib" "$tmp/use.uc" "$tmp/input"
rules() { ucode -L "$lib" "$lib/routing/rulesets.uc" "$@"; }
nft_uc() { ucode -L "$lib" "$lib/nft/apply.uc" "$@"; }
rules create-source "$tmp/list"
rules import-plain-list "$tmp/input" "$tmp/list" domain_suffix domains 10
grep -qF '"from.worker"' "$tmp/list"
rules patch-source "$tmp/list" domain_suffix '["via.pipe"]'
grep -qF '"patched.worker"' "$tmp/list"
# If the reader disappears during a write larger than the kernel pipe,
# ucode must survive SIGPIPE and restore the caller's disposition.
timeout 8 ucode -L "$lib" -e '
let common = require("core.common");
let data = "0123456789abcdef";
while (length(data) < 262144) data += data;
let handler = signal("PIPE");
if (common.rust_result("link-v1", [], [], data) !== null || signal("PIPE") !== handler) exit(1);
'
rules extract-ip-cidr-nft "$tmp/input" "$tmp/u" "$tmp/s" '[]' '[]' bypass
grep -Fxq '::1' "$tmp/u"
nft_uc split-domain-subnet-file "$tmp/input" "$tmp/d" "$tmp/i"
grep -Fxq x.org "$tmp/d"
nft_uc nft-add-subnet-file-for-section-fixture "$tmp/fixture" vpn "$tmp/input" T s4 p4 2 s6 p6
grep -qF '192.0.2.77' "$NFT_LOG"
echo 'Rust reply acceptance: PASS'
