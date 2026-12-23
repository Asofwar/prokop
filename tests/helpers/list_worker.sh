#!/bin/sh
set -eu
"$PROKOP_RUST_CORE" router-v1 core/pidfile_cli "$REAL_LIB" record "$PPID" "$PROKOP_LIST_UPDATE_PID_FILE"
n=0
while [ "$n" -lt 1200 ] && [ ! -e "$WORK/release" ]; do
  sleep 0.05
  n=$((n+1))
done
