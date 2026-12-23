#!/usr/bin/env bash
# The dependency mirror is opt-in. Without one, sing-box Extended comes from
# its GitHub releases and Zapret-Manager runs the project's own script; with
# one, both keep going through the mirror. Published checksums are enforced
# either way, and every launcher Prokop writes stays recognisable as its own.
set -euo pipefail

WORK_DIR=$(mktemp -d)
trap 'rm -rf "$WORK_DIR"' EXIT
export WORK_DIR
# No Forkop package on this "router": launchers Forkop wrote are Prokop's.
export PROKOP_LEGACY_FORKOP_ROOT="$WORK_DIR/no-forkop"

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

TAG="v1.14.1-extended-2.7.2"
VERSION="1.14.1-extended-2.7.2"
DOWNLOAD="https://github.com/shtorm-7/sing-box-extended/releases/download/$TAG"

mkdir -p "$WORK_DIR/payload" "$WORK_DIR/tmp" "$WORK_DIR/keep"
names=(
  "sing-box-$VERSION-android-arm64-compressed.tar.gz"
  "sing-box-$VERSION-linux-arm64-compressed.tar.gz"
  "sing-box-$VERSION-linux-arm64.tar.gz"
  "sing-box-extended_${VERSION}_openwrt_aarch64_cortex-a53.apk"
  "sing-box-extended_${VERSION}_openwrt_aarch64_cortex-a53.ipk"
  "sing-box-extended_${VERSION}_openwrt_x86_64.ipk"
)
for name in "${names[@]}"; do
  printf 'payload %s\n' "$name" >"$WORK_DIR/payload/$name"
done
printf '#!/bin/sh\nZAPRET_MANAGER_VERSION="7.4"\n' >"$WORK_DIR/payload/Zapret-Manager.sh"

# A GitHub "latest release" document, shaped like the API's answer: digests on
# the assets, the x86_64 package without one.
WORK_DIR="$WORK_DIR" TAG="$TAG" DOWNLOAD="$DOWNLOAD" uv run --no-project python - "${names[@]}" <<'PY'
import hashlib
import json
import os
import sys

work = os.environ['WORK_DIR']
tag = os.environ['TAG']
assets = []
for name in sys.argv[1:]:
    asset = {'name': name, 'browser_download_url': os.environ['DOWNLOAD'] + '/' + name}
    if 'x86_64' not in name:
        digest = hashlib.sha256(open(os.path.join(work, 'payload', name), 'rb').read()).hexdigest()
        asset['digest'] = 'sha256:' + digest
    assets.append(asset)
release = {
    'tag_name': tag,
    'html_url': 'https://github.com/shtorm-7/sing-box-extended/releases/tag/' + tag,
    'prerelease': False,
    'assets': assets,
}
json.dump(release, open(os.path.join(work, 'github.json'), 'w'))
# The same release with no digest on the aarch64 package: a pinned install of
# it has nothing to verify against.
nodigest = json.loads(json.dumps(release))
for asset in nodigest['assets']:
    if asset['name'].endswith('_openwrt_aarch64_cortex-a53.ipk'):
        asset.pop('digest', None)
json.dump(nodigest, open(os.path.join(work, 'github-nodigest.json'), 'w'))

# The mirror copy, as ops/mirror/sync-sing-box-extended.sh writes it: only the
# OpenWrt packages and the Linux compressed archives, addressed under the
# mirror, every other field kept.
prefix = '/forkop/sing-box-extended/releases/' + tag + '/'
mirror = dict(release)
mirror['html_url'] = prefix
mirror['assets'] = []
for asset in release['assets']:
    name = asset['name']
    if (name.startswith('sing-box-extended_') and '_openwrt_' in name and name.endswith(('.apk', '.ipk'))) or \
            (name.startswith('sing-box-') and '-linux-' in name and name.endswith('-compressed.tar.gz')):
        copy = dict(asset)
        copy['browser_download_url'] = prefix + name
        mirror['assets'].append(copy)
json.dump(mirror, open(os.path.join(work, 'mirror.json'), 'w'))
json.dump({'message': 'API rate limit exceeded for 192.0.2.1.'}, open(os.path.join(work, 'limited.json'), 'w'))
PY

mkdir "$WORK_DIR/bin" "$WORK_DIR/run"
export PATH="$WORK_DIR/bin:$PATH" TMPDIR="$WORK_DIR/tmp"
export PROKOP_RUNTIME_STATE_DIR="$WORK_DIR/run" PROKOP_UCI_STATE_FILE="$WORK_DIR/state"
export PROKOP_ZAPRET_MANAGER_BIN_DIR="$WORK_DIR/bin" PROKOP_OPENWRT_RELEASE="$WORK_DIR/openwrt_release"
export PROKOP_MIRROR_BASE_URL='' HOST_ARCH=aarch64
echo 'prokop.settings=settings' >"$WORK_DIR/state"
echo "DISTRIB_ARCH='aarch64_cortex-a53'" >"$PROKOP_OPENWRT_RELEASE"
cat >"$WORK_DIR/bin/curl" <<'SH'
#!/bin/sh
set -eu
while [ "$#" -gt 0 ]; do
  case "$1" in
    http*://*) url=$1 ;;
    -o) shift; file=$1 ;;
  esac
  shift
done
echo "$url" >>"$WORK_DIR/urls"
case "$url" in
  https://api.github.com/*/releases/*) src="${DOC:-github}.json" ;;
  https://mirror.test/forkop/sing-box-extended/latest.json) src="mirror.json" ;;
  *) src="payload/${url##*/}" ;;
esac
cp "$WORK_DIR/$src" "$file"
SH
printf '#!/bin/sh\necho "$HOST_ARCH"\n' >"$WORK_DIR/bin/uname"
printf '#!/bin/sh\nexit 0\n' >"$WORK_DIR/bin/logger"
chmod +x "$WORK_DIR/bin/"*
api() { "$PROKOP_RUST_CORE" router-v1 components/action /usr/lib/prokop "$@"; }
reject() { if "$@" >"$WORK_DIR/refused" 2>&1; then fail "accepted $*"; fi; }
fetch() {
  local name=$1; shift
  : >"$WORK_DIR/urls"
  api fetch-extended "$@" >"$WORK_DIR/asset" || fail "download failed: $name"
  local sha
  sha=$(sha256sum "$WORK_DIR/payload/$name" | cut -d' ' -f1)
  jq -e --arg name "$name" --arg hash "$sha" --arg tag "$TAG" \
    '.name==$name and .tag==$tag and .sha256==$hash' "$WORK_DIR/asset" >/dev/null
  [[ $(wc -l <"$WORK_DIR/urls") == 2 ]]
  if [[ -n $PROKOP_MIRROR_BASE_URL ]]; then
    grep -Fxq "https://mirror.test/forkop/sing-box-extended/latest.json" "$WORK_DIR/urls"
    grep -Fxq "https://mirror.test/forkop/sing-box-extended/releases/$TAG/$name" "$WORK_DIR/urls"
  else
    grep -q '^https://api.github.com/repos/shtorm-7/sing-box-extended/releases/' "$WORK_DIR/urls"
    grep -Fxq "$DOWNLOAD/$name" "$WORK_DIR/urls"
  fi
}
for mirror in '' 'https://mirror.test/'; do
  export PROKOP_MIRROR_BASE_URL=$mirror
  fetch "${names[4]}" package ipk
  fetch "${names[3]}" package apk
  fetch "${names[1]}" compressed ipk
  fetch "${names[4]}" package ipk "$TAG"
  reject api fetch-extended package ipk v9.1
  file="$WORK_DIR/payload/${names[4]}"
  cp "$file" "$WORK_DIR/good"
  echo changed >"$file"
  reject api fetch-extended package ipk
  mv "$WORK_DIR/good" "$file"
done
export PROKOP_MIRROR_BASE_URL=''
DOC=limited reject api fetch-extended package ipk
DOC=github-nodigest reject api fetch-extended package ipk "$TAG"
echo "DISTRIB_ARCH='x86_64'" >"$PROKOP_OPENWRT_RELEASE"
fetch "${names[5]}" package ipk
reject api fetch-extended package ipk "$TAG"
: >"$WORK_DIR/urls"
PROKOP_MIRROR_BASE_URL=http://mirror.test reject api fetch-extended package ipk
[[ ! -s "$WORK_DIR/urls" ]]
echo "Extended package sources and digests: PASS"

manager() { api component-action zapret_manager "$1" >"$WORK_DIR/manager.json" && jq -e '.success==true' "$WORK_DIR/manager.json" >/dev/null; }
zms="$WORK_DIR/bin/zms"
src="raw.githubusercontent.com/Screamshow/Zapret-Manager/main/Zapret-Manager.sh"
reject api manager-present
manager install
api manager-present
grep -Fq "https://$src" "$zms"
cmp "$zms" "${zms}A"
export PROKOP_MIRROR_BASE_URL=https://mirror.test/
api reconcile-zapret-manager-launchers
grep -Fq "https://mirror.test/zapret-manager/proxy/$src" "$zms"
grep -Fq 'export ZAPRET_MANAGER_MIRROR=' "$zms"
cmp "$zms" "${zms}A"
manager remove
[[ ! -e $zms && ! -e ${zms}A ]]
manager install
api manager-present
grep -Fq "https://mirror.test/zapret-manager/proxy/$src" "$WORK_DIR/urls"
export PROKOP_MIRROR_BASE_URL=http://mirror.test
: >"$WORK_DIR/urls"
reject manager install
[[ ! -s "$WORK_DIR/urls" ]]
api reconcile-zapret-manager-launchers
grep -Fq "https://$src" "$zms"
! grep -q 'http://' "$zms"
export PROKOP_MIRROR_BASE_URL=''
for marker in '# Forkop X Zapret-Manager launcher' '/zapret-manager/proxy/'; do
    printf '#!/bin/sh\n%s\n' "$marker" >"$zms"
    api manager-present
    api reconcile-zapret-manager-launchers
    cmp "$zms" "${zms}A"
done
chmod 0644 "$zms"
reject api manager-present
chmod 0755 "$zms"
printf '#!/bin/sh\necho private\n' >"${zms}A"
reject api manager-present
cp "$zms" "$WORK_DIR/first"
reject manager install
reject manager remove
api reconcile-zapret-manager-launchers
grep -Fq 'echo private' "${zms}A"
cmp "$WORK_DIR/first" "$zms"
cp "$zms" "${zms}A"
manager remove
echo 'Zapret-Manager launcher ownership: PASS'
