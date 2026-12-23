#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB_DIR="$ROOT_DIR/rust/src/router"
STATE_MODULE=service/state
PACKAGE_MODULE=service/package

state() { "$PROKOP_RUST_CORE" router-v1 "$STATE_MODULE" "$LIB_DIR" "$@"; }
package() { "$PROKOP_RUST_CORE" router-v1 "$PACKAGE_MODULE" "$LIB_DIR" "$@"; }

expect_identity() {
  local path="$1" expected="$2"
  for owner in state package; do
    if "$owner" sing-box-exe-path-fixture "$path"; then
      [ "$expected" = yes ] || { echo "accepted $path in $owner" >&2; exit 1; }
    else
      [ "$expected" = no ] || { echo "rejected $path in $owner" >&2; exit 1; }
    fi
  done
}

observe() {
  local actual expected="$1"
  shift
  actual="$(state stopped-owned-pid-observation-fixture "$@")"
  [ "$actual" = "$expected" ] || { echo "expected $expected, got $actual" >&2; exit 1; }
}

verify_runtime() {
  local expected="$1" actual
  shift
  if actual="$(state verified-sing-box-runtime-fixture "$@")"; then
    [ "$actual" = "$expected" ] || { echo "expected provenance $expected, got $actual" >&2; exit 1; }
  else
    [ "$expected" = reject ] || { echo "rejected expected provenance $expected" >&2; exit 1; }
  fi
}

# A package replacement renames the running executable link rather than
# clearing it. Both spellings are the same owned runtime; anything else is not.
expect_identity /usr/bin/sing-box yes
expect_identity '/usr/bin/sing-box (deleted)' yes
expect_identity '/usr/bin/sing-box ' no
expect_identity /usr/bin/not-sing-box no
expect_identity '/usr/bin/sing-box (deleted) extra' no
expect_identity '/usr/bin/sing-box (deleted) (deleted)' no
[ "$(state sing-box-exe-kind-fixture /usr/bin/sing-box)" = current ]
[ "$(state sing-box-exe-kind-fixture '/usr/bin/sing-box (deleted)')" = deleted ]
[ "$(state sing-box-exe-kind-fixture '/usr/bin/sing-box ')" = other ]

# The deleted child remains counted as the sole owned process, then its exact
# PID/start time must disappear and procd must clear the PID before replacement.
observe wait 100 100 1 1 42
observe wait 100 gone 0 0 42
observe exited 100 gone 0 0 0

# Identity loss during exit is allowed only for the same PID/start time.
observe wait 100 100 0 0 42
observe extra 100 100 0 1 42
observe reused 100 101 1 1 42
observe extra 100 100 1 2 42
observe extra 100 gone 0 1 0

# Procd's final PID and the process start time must still refer to the first
# verified child. A handoff or reuse cannot lend its identity to another PID.
verify_runtime 42:100 42 100 1 1 42 100 1
verify_runtime reject 42 100 1 1 43 100 1
verify_runtime reject 42 100 1 1 42 101 1
verify_runtime reject 42 100 1 1 42 101 0
verify_runtime reject 42 100 1 2 42 100 1

# A controlled replacement accepts the deleted child as owned until it exits,
# then a new sole procd-owned PID must point at the installed executable.
observe exited 100 gone 0 0 0
verify_runtime 43:200 43 200 1 1 43 200 1
[ "$(state sing-box-exe-kind-fixture /usr/bin/sing-box)" = current ]

echo 'sing-box deleted identity and stop transition checks passed'
