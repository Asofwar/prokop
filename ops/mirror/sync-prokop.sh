#!/usr/bin/env bash
# Static channel only. Share digest and origin checks with the signed feed.
set -euo pipefail
GITHUB_REPOSITORY="${PROKOP_GITHUB_REPOSITORY:-Asofwar/prokop}"
export PROKOP_GITHUB_REPOSITORY="$GITHUB_REPOSITORY" PROKOP_STATIC_ONLY=1
export PROKOP_RELEASE_LOCK_FILE="${PROKOP_LOCK_FILE:-/run/lock/prokop-mirror.lock}"
here=$(cd "$(dirname "$0")" && pwd)
sync="${PROKOP_SYNC_COMMAND:-$here/sync-prokop-release.py}"
if [[ -x $here/publish-prokop-feed.sh ]]; then
    export PROKOP_PUBLISH_COMMAND="${PROKOP_PUBLISH_COMMAND:-$here/publish-prokop-feed.sh}"
fi
exec python3 -B "$sync"
