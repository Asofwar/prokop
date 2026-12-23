#!/usr/bin/env bash
# What Forkop installed outside its own package is Prokop's to manage once
# Forkop's package is gone: a managed sing-box service still carrying Forkop's
# marker line counts as managed (components/action, singbox/runtime),
# and Zapret-Manager launchers Forkop wrote are rewritten for the current
# mirror setting by the reconcile step every Prokop package install runs and
# reported as installed by the system information. While Forkop's package is
# still installed (a migration that can still roll back to it), neither is
# touched or claimed.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PROKOP_LIB="$ROOT_DIR/rust/src/router"
ACTION_MODULE=components/action
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT
# core/legacy_forkop looks for Forkop's package under this root.
FORKOP_ROOT="$WORK_DIR/forkop-root"
export WORK_DIR PROKOP_LIB
export PROKOP_LEGACY_FORKOP_ROOT="$FORKOP_ROOT"

fail() {
  printf 'FAIL: %s\n' "$1" >&2
  exit 1
}

forkop_installed() {
  mkdir -p "$FORKOP_ROOT/etc/init.d"
  printf '#!/bin/sh /etc/rc.common\n' >"$FORKOP_ROOT/etc/init.d/forkop"
}
forkop_removed() {
  rm -f "$FORKOP_ROOT/etc/init.d/forkop"
}

# The lines Forkop 1.0.x wrote: core/constants SB_MANAGED_SERVICE_MARKER
# and components/action ZAPRET_MANAGER_LAUNCHER_MARKER of the fork.
FORKOP_SING_BOX_MARKER='Forkop managed sing-box service for binary variants'
FORKOP_LAUNCHER_MARKER='# Forkop X Zapret-Manager launcher'

# --- managed sing-box service ------------------------------------------------
# service_script MARKER: the service as Forkop or Prokop installed it.
service_script() {
  printf '#!/bin/sh /etc/rc.common\n# %s\n\nUSE_PROCD=1\nSTART=99\nPROG="/usr/bin/sing-box"\n' "$1"
}
mkdir -p "$WORK_DIR/init.d"
service_script "$FORKOP_SING_BOX_MARKER" >"$WORK_DIR/forkop-service"
service_script 'Prokop managed sing-box service for binary variants' >"$WORK_DIR/prokop-service"
printf '#!/bin/sh /etc/rc.common\n# sing-box package service\nUSE_PROCD=1\n' >"$WORK_DIR/package-service"
# Run the real detector against a private bind mount.
if unshare -rm true 2>/dev/null; then
  managed() {
    cp "$WORK_DIR/$1-service" "$WORK_DIR/init.d/sing-box"
    env -u SB_MANAGED_SERVICE_MARKER unshare -rm sh -ec '
        mount --bind "$1" /etc/init.d
        exec "$PROKOP_RUST_CORE" router-v1 singbox/runtime "$2" managed-service-installed
    ' sh "$WORK_DIR/init.d" "$PROKOP_LIB"
  }
  forkop_installed
  ! managed forkop || fail "adopted a running Forkop service"
  managed prokop || fail "the Prokop service is not recognized"
  forkop_removed
  managed forkop || fail "could not take over after Forkop removal"
  ! managed package || fail "adopted the package service"
fi
# --- Zapret-Manager launchers --------------------------------------------------
BIN="$WORK_DIR/bin"
mkdir -p "$BIN" "$WORK_DIR/expected"
# What Forkop wrote without a mirror and for a mirror, then what Prokop writes.
cat >"$WORK_DIR/expected/forkop-direct" <<EOF
#!/bin/sh
$FORKOP_LAUNCHER_MARKER
exec sh <(wget -q -O - 'https://raw.githubusercontent.com/Screamshow/Zapret-Manager/main/Zapret-Manager.sh') "\$@"
EOF
cat >"$WORK_DIR/expected/forkop-mirrored" <<EOF
#!/bin/sh
$FORKOP_LAUNCHER_MARKER
export ZAPRET_MANAGER_MIRROR='https://own-mirror.test'
exec sh <(wget -q -O - 'https://own-mirror.test/zapret-manager/proxy/raw.githubusercontent.com/Screamshow/Zapret-Manager/main/Zapret-Manager.sh') "\$@"
EOF
cat >"$WORK_DIR/expected/prokop-direct" <<'EOF'
#!/bin/sh
# Prokop Zapret-Manager launcher
exec sh <(wget -q -O - 'https://raw.githubusercontent.com/Screamshow/Zapret-Manager/main/Zapret-Manager.sh') "$@"
EOF
cat >"$WORK_DIR/expected/prokop-mirrored" <<'EOF'
#!/bin/sh
# Prokop Zapret-Manager launcher
export ZAPRET_MANAGER_MIRROR='https://own-mirror.test'
exec sh <(wget -q -O - 'https://own-mirror.test/zapret-manager/proxy/raw.githubusercontent.com/Screamshow/Zapret-Manager/main/Zapret-Manager.sh') "$@"
EOF

install_launchers() {
  for name in zms zmsA; do
    cp "$WORK_DIR/expected/$1" "$BIN/$name"
    chmod 0755 "$BIN/$name"
  done
}
assert_launchers() {
  for name in zms zmsA; do
    cmp -s "$WORK_DIR/expected/$1" "$BIN/$name" ||
      fail "$2: $name is not the $1 launcher: $(cat "$BIN/$name" 2>/dev/null || printf 'missing')"
  done
}
# reconcile MIRROR: the step every Prokop package postinst runs.
reconcile() {
  PROKOP_MIRROR_BASE_URL="$1" PROKOP_ZAPRET_MANAGER_BIN_DIR="$BIN" \
    "$PROKOP_RUST_CORE" router-v1 "$ACTION_MODULE" "$PROKOP_LIB" reconcile-zapret-manager-launchers
}

# Prokop's backend is installed next to Forkop before the migration's point of
# no return: Forkop's launchers stay exactly as Forkop wrote them.
forkop_installed
install_launchers forkop-direct
reconcile 'https://own-mirror.test/' >/dev/null || fail "reconciling next to an installed Forkop failed"
assert_launchers forkop-direct "Forkop's launchers while Forkop's package is installed"
# Upstream Forkop's launchers carry only the former mirror's proxy path.
cat >"$WORK_DIR/expected/upstream" <<'EOF'
#!/bin/sh
export ZAPRET_MANAGER_MIRROR='https://mirror.infotechtg.ru'
exec sh <(wget -q -O - 'https://mirror.infotechtg.ru/zapret-manager/proxy/raw.githubusercontent.com/Screamshow/Zapret-Manager/main/Zapret-Manager.sh') "$@"
EOF
install_launchers upstream
reconcile '' >/dev/null || fail "reconciling upstream launchers next to an installed Forkop failed"
assert_launchers upstream "upstream Forkop's launchers while Forkop's package is installed"

forkop_removed
out="$(reconcile '')" || fail "reconciling Forkop's direct launchers failed"
assert_launchers prokop-direct "Forkop's direct launchers"
printf '%s\n' "$out" | grep -Fq "Updated $BIN/zms for the current dependency mirror setting" ||
  fail "rewriting Forkop's launchers was not reported: $out"

install_launchers forkop-mirrored
reconcile 'https://own-mirror.test/' >/dev/null || fail "reconciling Forkop's mirrored launchers failed"
assert_launchers prokop-mirrored "Forkop's mirrored launchers with the mirror kept"

install_launchers forkop-mirrored
reconcile '' >/dev/null || fail "reconciling Forkop's mirrored launchers without a mirror failed"
assert_launchers prokop-direct "Forkop's mirrored launchers with the mirror off"

# The LuCI system information reports Forkop's launchers as installed once
# Forkop's package is gone.
present() {
  PROKOP_ZAPRET_MANAGER_BIN_DIR="$BIN" "$PROKOP_RUST_CORE" router-v1 components/action "$PROKOP_LIB" manager-present
}
install_launchers forkop-direct
present || fail "launchers lost after migration"
forkop_installed
! present || fail "adopted launchers while Forkop is installed"
forkop_removed
echo "legacy markers: OK"
