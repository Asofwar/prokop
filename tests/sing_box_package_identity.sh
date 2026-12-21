#!/usr/bin/env bash
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT/rust/src/router"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
export PATH="$WORK/bin:$PATH" TMPDIR="$WORK" PROKOP_RUNTIME_STATE_DIR="$WORK/runtime"
mkdir -p "$WORK/bin" "$PROKOP_RUNTIME_STATE_DIR"

export PROKOP_TEST_DRIVER="$WORK/bin/peer" PROKOP_UCI_STATE_FILE="$WORK/config" PROKOP_SYSTEM_INFO_CACHE_FILE="$WORK/cache"
export PROBES="$WORK/live"
printf 'prokop.settings=settings\n' >"$PROKOP_UCI_STATE_FILE"
printf '#!/bin/sh\necho "$APK_DB"\n' >"$WORK/bin/apk"
printf '#!/bin/sh\necho "$OPKG_DB"\n' >"$WORK/bin/opkg"
printf '#!/bin/sh\nexit 1\n' >"$WORK/bin/sing-box"
cat >"$PROKOP_TEST_DRIVER" <<'SH'
#!/bin/sh
case "$2 $4" in
  "singbox/runtime marker-is") [ "$5" = "$MARKER" ] ;;
  "singbox/runtime version-output") echo version >>"$PROBES"; printf 'sing-box version 1.13.14\nTags: %s\n' "$TAGS" ;;
  "singbox/runtime read-version-state") echo 1.14.0 ;;
  "service/ui component-action-running-for") [ "$ACTIVE" = 1 ] ;;
  *) exit 1 ;;
esac
SH
chmod +x "$WORK/bin/"*
export MARKER='' ACTIVE=0 TAGS=with_quic APK_DB='sing-box-helper 1.0-r1' OPKG_DB=''
check() {
  rm -f "$PROKOP_SYSTEM_INFO_CACHE_FILE" "$PROBES"
  "$PROKOP_RUST_CORE" router-v1 diagnostics/runtime "$LIB" get-system-info >"$WORK/info"
  node - "$WORK/info" "$@" <<'NODE'
const a = require("node:assert/strict"), fs = require("node:fs")
const [file,pkg,extended,tiny,tailscale,probed] = process.argv.slice(2)
const info = JSON.parse(fs.readFileSync(file))
a.deepEqual([info.sing_box_package,info.sing_box_extended,info.sing_box_tiny,info.sing_box_tailscale,
  +fs.existsSync(process.env.PROBES)],[pkg,+extended,+tiny,+tailscale,+probed])
NODE
}
for MARKER in tiny extended extended-compressed; do
  OPKG_DB='sing-box - 1.13.14' check sing-box 0 0 0 1
  APK_DB=$'sing-box-tiny 1-r1\nsing-box-tools 1-r1' TAGS=with_tailscale check sing-box-tiny 0 1 0 1
  OPKG_DB='sing-box-extended - 1.14-r1' check sing-box-extended 1 0 1 0
done
MARKER=extended-compressed check '' 1 0 1 0
MARKER='' check '' 0 0 0 1
TAGS=with_quic,with_tailscale OPKG_DB='sing-box - 1' check sing-box 0 0 1 1
for pkg in sing-box sing-box-extended sing-box-tiny ''; do
  rm -f "$PROKOP_SYSTEM_INFO_CACHE_FILE" "$PROBES"
  APK_DB="$pkg 1-r1" MARKER='' ACTIVE=1 "$PROKOP_RUST_CORE" router-v1 diagnostics/runtime "$LIB" get-system-info >/dev/null
  [ ! -e "$PROBES" ]
done
echo "sing-box package identification passed"
