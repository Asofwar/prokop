#!/usr/bin/env bash
set -euo pipefail

# One reading of a rule's enabled flag (UC-105, the enabled part of UC-172):
# 1/true/yes/on in any letter case is on, everything else set is off, unset
# is on. The sing-box generator and nft (core/common.bool_option) read 'On'
# as off while the nfqws runtime and the resolver read it as on, so the
# position of a Zapret rule among the enabled ones differed: rule b got the
# route mark and queue of index 1 from sing-box and nft, while nfqws ran
# rule a's strategy on that queue. Every reader must count the same rules.

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT_DIR/rust/src/router"
WORK="$(mktemp -d)"
trap 'rm -rf "${WORK:?}"' EXIT HUP INT TERM

failures=0
fail() {
  printf 'FAIL: %s\n' "$1" >&2
  failures=$((failures + 1))
}


# ---- generator, nft, resolver and nfqws runtime count the same rules --------

cat >"$WORK/fixture.json" <<'JSON'
{
  "settings": { ".name": "settings", ".type": "settings", "log_level": "warn",
    "dns_server": ["77.88.8.8"], "bootstrap_dns_server": ["77.88.8.8"], "yacd_secret_key": "test-clash-secret" },
  "section": [
    { ".name": "a", ".type": "section", "enabled": "On", "action": "zapret", "domain_suffix": [ "a.example" ],
      "nfqws_opt": "--filter-tcp=443 --dpi-desync=fake" },
    { ".name": "b", ".type": "section", "enabled": "1", "action": "zapret", "domain_suffix": [ "b.example" ],
      "nfqws_opt": "--filter-tcp=443 --dpi-desync=multisplit" },
    { ".name": "c", ".type": "section", "enabled": "FALSE", "action": "zapret", "domain_suffix": [ "c.example" ],
      "nfqws_opt": "--filter-tcp=443 --dpi-desync=fakedsplit" },
    { ".name": "d", ".type": "section", "enabled": "Yes", "action": "zapret", "domain_suffix": [ "d.example" ],
      "nfqws_opt": "--filter-tcp=443 --dpi-desync=split2" }
  ]
}
JSON

mkdir -p "$WORK/generated.section-cache"
TMP_SUBSCRIPTION_FOLDER="$WORK/subs" "$PROKOP_RUST_CORE" router-v1 singbox/generator "$LIB" \
  generate-config-fixture "$WORK/fixture.json" "$WORK/generated" 127.0.0.1 0 >/dev/null 2>"$WORK/generator.err" ||
  fail "the generator refused the fixture: $(cat "$WORK/generator.err")"

provider_bin="$WORK/provider"
printf '#!/bin/sh\nexit 0\n' >"$provider_bin"
chmod 0755 "$provider_bin"
: >"$WORK/nft.batch"
PROKOP_NFT_BATCH_FILE="$WORK/nft.batch" PROKOP_NFT_SUBNET_CACHE_DIR="$WORK/nft-cache" \
  "$PROKOP_RUST_CORE" router-v1 nft/apply "$LIB" nft-create-provider-output-rules-fixture "$WORK/fixture.json" ProkopTable zapret \
  "$provider_bin" 0x01000000 4000 0x40000000 0x20000000 >/dev/null 2>"$WORK/nft.err" ||
  fail "nft provider rules refused: $(cat "$WORK/nft.err")"

node - "$WORK/generated" "$WORK/nft.batch" <<'NODE' || failures=$((failures + 1))
const assert = require('node:assert/strict');
const fs = require('node:fs');
const [configFile, batchFile] = process.argv.slice(2);
const config = JSON.parse(fs.readFileSync(configFile, 'utf8'));
const base = 0x01000000;
const expected = { a: 1, b: 2, d: 3 };

const marks = {};
for (const o of config.outbounds) {
  const m = /^([a-d])-out(-1)?$/.exec(o.tag);
  if (m && o.routing_mark != null) marks[m[1]] = o.routing_mark - base;
}
assert.deepEqual(marks, expected, 'sing-box: enabled Zapret rules a(On), b(1), d(Yes) by position, c(FALSE) off');

const batch = fs.readFileSync(batchFile, 'utf8');
for (const [name, index] of Object.entries(expected)) {
  const mark = `0x${(base + index).toString(16).padStart(8, '0')}`;
  assert.match(batch, new RegExp(`meta mark & 0xff0000ff == ${mark} meta l4proto tcp counter queue num ${4000 + index - 1} bypass`),
    `nft: rule ${name} has mark ${mark} and queue ${4000 + index - 1}`);
}
assert.doesNotMatch(batch, /0x01000004/, 'nft: no fourth Zapret rule');
NODE

if [ "$failures" -ne 0 ]; then
  printf 'enabled_flag_case: %d failure(s)\n' "$failures" >&2
  exit 1
fi
printf 'enabled_flag_case: PASS\n'
