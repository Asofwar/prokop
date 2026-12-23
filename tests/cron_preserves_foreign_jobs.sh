#!/usr/bin/env bash
set -eo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROKOP_LIB="$ROOT_DIR/rust/src/router"
UPDATES_MODULE=components/updates
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT
fail() { printf 'FAIL: %s\n' "$1" >&2; exit 1; }

# Prokop rewrites the whole crontab to drop its own markers. Reading it through
# `crontab -l` made that destructive: command_output() returns an empty string
# on any non-zero exit, and writing the filtered empty result back erases every
# unrelated job on the router. Read the backing file instead.

mkdir -p "$WORK_DIR/bin"
cat >"$WORK_DIR/bin/crontab" <<'SH'
#!/usr/bin/env bash
# A listing that fails exactly like a broken BusyBox crontab would.
printf 'crontab: unable to read\n' >&2
exit 1
SH
cat >"$WORK_DIR/bin/logger" <<'SH'
#!/usr/bin/env bash
exit 0
SH
chmod 0755 "$WORK_DIR/bin/"*
export PATH="$WORK_DIR/bin:$PATH"

cat >"$WORK_DIR/crontab.root" <<'CRON'
0 4 * * * /usr/local/bin/backup.sh
*/10 * * * * /root/watchdog.sh # keep me
0 0 * * * /usr/bin/prokop list_update_if_due # prokop-list-update
CRON

# Filtering itself must keep foreign jobs and drop only Prokop's own marker.
# filter-cron-markers reads the crontab from stdin; the arguments are markers.
filtered=$("$PROKOP_RUST_CORE" router-v1 "$UPDATES_MODULE" "$PROKOP_LIB" filter-cron-markers \
  '# prokop-list-update' <"$WORK_DIR/crontab.root")
printf '%s' "$filtered" | grep -Fq '/usr/local/bin/backup.sh' ||
  fail "an unrelated backup job must survive the rewrite"
printf '%s' "$filtered" | grep -Fq '/root/watchdog.sh' ||
  fail "an unrelated watchdog job must survive the rewrite"
if printf '%s' "$filtered" | grep -Fq 'prokop-list-update'; then
  fail "the Prokop marker must be removed"
fi

printf 'cron preservation checks passed\n'
