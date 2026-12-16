#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export PROKOP_LIB="$PWD/prokop/files/usr/lib"
if ! command -v nft >/dev/null || ! unshare -Urn nft list tables >/dev/null 2>&1; then
    echo "SKIP: isolated nft unavailable"
    exit 0
fi
exec unshare -Urn bash tests/helpers/direct_sessions.sh
