#!/usr/bin/env bash
# Route marks and NFQUEUE numbers of the per-rule DPI providers. The provider
# runtime (providers/nfqueue/runtime) starts the queue workers and
# nft/apply writes the rules that mark and queue their traffic; both take
# the numbers from providers/marks (UC-168).
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROKOP_LIB="$ROOT_DIR/rust/src/router"
NFT_APPLY=nft/apply
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

# The queue rules nft/apply writes for the provider's enabled rules use
# the marks and queues of providers/marks, also for bases other than the
# defaults.
cat >"$WORK_DIR/sections.json" <<'JSON'
{
  "section": [
    { ".name": "direct", "enabled": "1", "action": "bypass" },
    { ".name": "one", "enabled": "1", "action": "zapret" },
    { ".name": "off", "enabled": "0", "action": "zapret" },
    { ".name": "two", "enabled": "1", "action": "zapret" }
  ]
}
JSON
printf '#!/bin/sh\nexit 0\n' >"$WORK_DIR/provider"
chmod 0755 "$WORK_DIR/provider"
for bases in "0x01000000 4000" "0x01000010 4100"; do
  read -r mark_base queue_base <<<"$bases"
  batch="$WORK_DIR/batch-$queue_base.nft"
  : >"$batch"
  PROKOP_NFT_BATCH_FILE="$batch" "$PROKOP_RUST_CORE" router-v1 "$NFT_APPLY" "$PROKOP_LIB" \
    nft-create-provider-output-rules-fixture "$WORK_DIR/sections.json" ProkopTable zapret \
    "$WORK_DIR/provider" "$mark_base" "$queue_base" 0x40000000 0x20000000 ||
    fail "nft provider output rules failed for $bases"
  for index in 1 2; do
    printf -v mark '0x%08x' "$((mark_base + index))"
    queue=$((queue_base + index - 1))
    for proto in tcp udp; do
      grep -Fqx "add rule inet ProkopTable mangle_output meta mark & 0xff0000ff == $mark meta l4proto $proto counter queue num $queue bypass" "$batch" ||
        fail "rule $index ($proto) of bases $bases does not queue mark $mark to $queue: $(cat "$batch")"
    done
  done
  [ "$(grep -c ' queue num ' "$batch")" -eq 4 ] ||
    fail "the disabled and non-provider rules must not be queued: $(cat "$batch")"
done

printf 'Provider rule checks passed\n'
