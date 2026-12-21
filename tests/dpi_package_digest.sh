#!/usr/bin/env bash
# Downloads never reach the package manager or an archive decoder until
# the digest of the chosen asset from that same release has been checked.
set -euo pipefail
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work"/{bin,run,tmp}
export work PATH="$work/bin:$PATH" TMPDIR="$work/tmp"
export PROKOP_UCI_STATE_FILE="$work/state" PROKOP_OPENWRT_RELEASE="$work/os"
export PROKOP_RUNTIME_STATE_DIR="$work/run" PROKOP_BIN="$work/no-service"
export PROKOP_INIT="$work/no-init" PROKOP_SERVICE_INIT="$work/no-init"
printf "DISTRIB_ARCH='aarch64'\nDISTRIB_RELEASE='24.10.6'\n" >"$work/os"
echo prokop.settings=settings >"$work/state"
cat >"$work/bin/curl" <<'SH'
#!/bin/sh
set -eu
while [ "$#" -gt 0 ]; do
  case "$1" in
    https://api.github.com/*) src=$work/release ;;
    https://example.test/chosen) src=$work/package ;;
    -o) shift; out=$1 ;;
  esac
  shift
done
cp "$src" "$out"
SH
cat >"$work/bin/opkg" <<'SH'
#!/bin/sh
case "$*" in
  print-architecture) echo 'arch aarch64 100' ;;
  *"install "*) echo install >>"$work/events" ;;
  *) exit 1 ;;
esac
SH
cat >"$work/bin/unzip" <<'SH'
#!/bin/sh
echo unzip >>"$work/events"
case "$1" in
  -l) echo "  32  2026-01-01 00:00   ${COMPONENT}_1.0_aarch64.ipk" ;;
  -p) cat "$work/package" ;;
  *) exit 2 ;;
esac
SH
printf '#!/bin/sh\nexit 0\n' >"$work/bin/logger"
printf '#!/bin/sh\nexit 0\n' >"$work/bin/sleep"
chmod +x "$work/bin/"*
printf 'fixture\n' >"$work/package"
sha=$(sha256sum "$work/package" | cut -d' ' -f1)
for COMPONENT in byedpi zapret zapret2; do
  export COMPONENT
  ext=zip
  if [[ $COMPONENT == byedpi ]]; then ext=ipk; fi
  for variant in good mismatch malformed; do
    : >"$work/events"
    digest=$sha
    if [[ $variant == mismatch ]]; then digest=$(printf '%064d' 0); fi
    if [[ $variant == malformed ]]; then digest=invalid; fi
    jq -n --arg name "${COMPONENT}_1.0_aarch64.$ext" --arg component "$COMPONENT" \
      --arg sha "$digest" --arg good "$sha" '
      {tag_name:"v1",name:($component+" 1.0"),html_url:"https://example.test/version",assets:[
        {name:"other.ipk",browser_download_url:"https://example.test/other", digest:("sha256:"+$good)},
        {name:$name,browser_download_url:"https://example.test/chosen",digest:("sha256:"+$sha)}]}
        | if $component=="zapret" then . else [{tag_name:"other",assets:[]},.] end' >"$work/release"
    status=0
    "$PROKOP_RUST_CORE" router-v1 components/action /usr/lib/prokop component-action "$COMPONENT" install \
      >"$work/reply" 2>"$work/log" || status=$?
    if [[ $variant == good ]]; then
      if [[ $status != 0 ]] || ! grep -Fxq install "$work/events"; then
        cat "$work/events" "$work/reply" "$work/log" >&2
        exit 1
      fi
      if [[ $ext == zip ]]; then grep -Fxq unzip "$work/events"; fi
    else
      if [[ $status == 0 || -s $work/events ]]; then
        cat "$work/events" "$work/reply" "$work/log" >&2
        echo "$COMPONENT accepted $variant digest" >&2
        exit 1
      fi
      [[ -z $(find "$work/tmp" -type f -name "*.$ext" -print -quit) ]]
    fi
  done
done
echo 'DPI package digests: PASS'
