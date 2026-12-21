#!/usr/bin/env bash
# Devices chosen by MAC address in a rule's device filter, exclusion and
# forced-device list: the live table and the kill-switch built from them,
# checked and applied by the real nft in a private user+net namespace.
#
#  * a MAC is matched with `ether saddr` only where a packet has a link layer
#    (prerouting, the kill-switch's forward chain), never in output;
#  * an exclusion by MAC is a return in the rule's own chain, never a "!="
#    condition (nft adds `meta iiftype ether` to an ether match, so a negated
#    one would take every WireGuard or PPP client out of the rule, the
#    kill-switch's included);
#  * a configuration without MAC addresses has no ether match and no MAC set.
#
# Skipped only when such a namespace cannot be created here.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
PROKOP_LIB="$ROOT_DIR/rust/src/router"
NAMESPACE=(unshare --user --map-root-user --net)

if [ "${1:-}" != "--in-namespace" ]; then
  skip() {
    printf 'SKIP: nft_device_mac_real: %s\n' "$1"
    exit 0
  }
  command -v nft >/dev/null 2>&1 || skip 'nft is not installed'
  command -v unshare >/dev/null 2>&1 || skip 'unshare is not installed'
  if ! probe="$("${NAMESPACE[@]}" nft list ruleset 2>&1)"; then
    skip "nftables is unavailable in an unprivileged network namespace: $probe"
  fi
  PROKOP_NFT_MAC_HOST_NET="$(readlink /proc/self/ns/net)" exec "${NAMESPACE[@]}" bash "$0" --in-namespace
fi

# ---- inside the namespace ---------------------------------------------------

# Never touch the caller's ruleset: only a new network namespace in a user
# namespace mapping nothing but root, as this script creates it.
mapfile -t uid_map </proc/self/uid_map
read -r map_inside _ map_count <<<"${uid_map[0]:-}"
if [ "${#uid_map[@]}" != 1 ] || [ "$map_inside" != 0 ] || [ "$map_count" != 1 ] ||
  [ -z "${PROKOP_NFT_MAC_HOST_NET:-}" ] || [ "$(readlink /proc/self/ns/net)" = "$PROKOP_NFT_MAC_HOST_NET" ]; then
  printf 'FAIL: --in-namespace is only for the private namespace this test creates\n' >&2
  exit 1
fi
[ -z "$(nft list ruleset)" ] || {
  printf 'FAIL: the namespace does not start with an empty ruleset\n' >&2
  exit 1
}

PROKOP_MAC_TEST_ISOLATED=1
# shellcheck source=tests/helpers/nft_device_mac.sh
. "$ROOT_DIR/tests/helpers/nft_device_mac.sh"
