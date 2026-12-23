#!/usr/bin/env bash
# Run the same private libuci edit as start and reload. Only the requested
# option may change, even with unrelated changes staged or a full overlay.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
PROKOP_LIB="$ROOT_DIR/rust/src/router"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
# shellcheck source=tests/helpers/uci_cli/select.sh
source "$ROOT_DIR/tests/helpers/uci_cli/select.sh"
fail() { echo "FAIL: $*" >&2; exit 1; }
export WORK PROKOP_LIB
export PROKOP_RUNTIME_STATE_DIR="$WORK/run" PROKOP_INTERNAL_CONFIG_TRIGGER_GUARD="$WORK/guard"
export PROKOP_UCI_CONFIG_DIR="$WORK/view" PATH="$WORK/bin:$PATH"
STAGED_DIR="$WORK/staged"
mkdir -p "$WORK/run" "$WORK/bin" "$WORK/etc" "$PROKOP_UCI_CONFIG_DIR" "$STAGED_DIR"
printf '#!/bin/sh\necho "$*" >&2\n' >"$WORK/bin/logger"
printf '#!/bin/sh\necho "$*" >>"$WORK/uci.argv"\nexit 1\n' >"$WORK/bin/uci"
chmod +x "$WORK/bin/"*
run_ensure() {
  local name="$1"
  : >"$WORK/uci.argv"
  rm -f "$WORK/guard" "$PROKOP_UCI_CONFIG_DIR/prokop"
  if [[ $name != hidden ]]; then cp "$WORK/etc/$name" "$PROKOP_UCI_CONFIG_DIR/prokop"; fi
  PROKOP_CONFIG_FILE="$WORK/etc/$name" "$PROKOP_RUST_CORE" router-v1 service/lifecycle "$PROKOP_LIB" ensure-secret-fixture >"$WORK/$name.out" 2>&1
  [[ ! -s "$WORK/uci.argv" ]] || fail "a native edit invoked the uci CLI"
}
# config <name> [settings option line...]: the committed configuration.
config() {
  local name="$1"
  shift
  {
    printf "config settings 'settings'\n\toption dns_server '1.1.1.1'\n\toption enable_yacd '0'\n"
    printf '%s\n' "$@"
    printf "\nconfig section 'main'\n\toption action 'connection'\n\tlist community_lists 'russia_inside'\n"
  } >"$WORK/etc/$name"
  chmod 0640 "$WORK/etc/$name"
}

secret_of() {
  local dir="$WORK/read-$1"
  rm -rf "$dir"
  mkdir -p "$dir/save"
  cp "$WORK/etc/$1" "$dir/prokop_read"
  "$UCI_CLI" -q -c "$dir" -t "$dir/save" get prokop_read.settings.yacd_secret_key || true
}

changed_options() {
  "$PROKOP_RUST_CORE" router-v1 config/snapshots "$PROKOP_LIB" fixture-diff "$1" "$2" |
    node -e 'let s="";process.stdin.on("data",(d)=>s+=d).on("end",()=>console.log(JSON.parse(s).map((c)=>c.section+"."+c.option).sort().join(" ")))'
}

# The shipped config of a firmware image: no secret at all. Only the secret
# is added; the file becomes private; neither the secret nor the live package
# appears on a uci command line.
config absent
cp "$WORK/etc/absent" "$WORK/absent.before"
run_ensure absent
[ -s "$WORK/guard" ] && grep -Fq "Generated" "$WORK/absent.out" || fail "a missing secret must be generated: $(cat "$WORK/absent.out")"
secret="$(secret_of absent)"
printf '%s' "$secret" | grep -Eq '^[0-9a-f]{64}$' || fail "the generated secret must be 256-bit hex, got '$secret'"
[ "$(changed_options "$WORK/absent.before" "$WORK/etc/absent")" = settings.yacd_secret_key ] ||
  fail "more than the secret was committed: $(changed_options "$WORK/absent.before" "$WORK/etc/absent")"
[ "$(stat -c %a "$WORK/etc/absent")" = 600 ] || fail "the new secret must be private: $(stat -c %a "$WORK/etc/absent")"
grep -Fq "$secret" "$WORK/absent.out" && fail "the log must not quote the generated secret"
grep -Fq "$secret" "$WORK/uci.argv" && fail "the secret must never be on a uci command line"
grep -Eq '(^| )prokop(\.| |$)' "$WORK/uci.argv" && fail "uci touched the live package: $(cat "$WORK/uci.argv")"
grep -Fq -- "-c $WORK/etc " "$WORK/uci.argv" && fail "uci ran on the live configuration directory"
[ -z "$(find "$WORK/etc" -name '.*')" ] || fail "a temporary file was left next to the configuration"

# A configuration file that is a symlink stays one: the file it points to
# gets the secret, as a libuci commit would write it.
config linked
mkdir -p "$WORK/store"
mv "$WORK/etc/linked" "$WORK/store/linked"
ln -s ../store/linked "$WORK/etc/linked"
run_ensure linked
[ -s "$WORK/guard" ] && grep -Fq "Generated" "$WORK/linked.out" || fail "a symlinked configuration got no secret: $(cat "$WORK/linked.out")"
[ -L "$WORK/etc/linked" ] || fail "the symlinked configuration was replaced by a file"
secret_of linked | grep -Eq '^[0-9a-f]{64}$' || fail "the file the configuration symlink points to has no secret"
[ -z "$(find "$WORK/etc" "$WORK/store" -name '.*')" ] || fail "a temporary file was left next to the symlinked configuration"
rm -f "$WORK/etc/linked"

# A blank secret is no secret.
config blank "	option yacd_secret_key '   '"
run_ensure blank
secret_of blank | grep -Eq '^[0-9a-f]{64}$' || fail "a blank secret must be replaced"

# An existing user secret is never touched and nothing is written.
config user "	option yacd_secret_key 'my own secret'"
cp "$WORK/etc/user" "$WORK/user.before"
run_ensure user
[ ! -e "$WORK/guard" ] && ! grep -Fq "Generated" "$WORK/user.out" || fail "an existing secret needs no work: $(cat "$WORK/user.out")"
cmp -s "$WORK/etc/user" "$WORK/user.before" || fail "an existing secret must never be replaced"
! grep -q . "$WORK/uci.argv" || fail "uci ran although the secret exists"

# The committed file has a secret that the cursor does not see (a staged
# delete, a commit since): it is kept, never replaced.
config hidden "	option yacd_secret_key 'committed secret'"
cp "$WORK/etc/hidden" "$WORK/hidden.before"
run_ensure hidden
[ ! -e "$WORK/guard" ] && ! grep -Fq "Generated" "$WORK/hidden.out" || fail "a committed secret must be kept: $(cat "$WORK/hidden.out")"
cmp -s "$WORK/etc/hidden" "$WORK/hidden.before" || fail "a committed secret was replaced"
grep -Fq 'Generated' "$WORK/hidden.out" && fail "a kept secret must not be reported as generated"

# Preserve pending changes from the isolated editor.
config staged
cp "$WORK/etc/staged" "$WORK/staged.before"
# The private libuci edit must not copy staged user changes from the read view.
cp "$WORK/etc/staged" "$WORK/etc/prokop"
"$UCI_CLI" -c "$WORK/etc" -t "$STAGED_DIR" set prokop.settings.dns_server=9.9.9.9
"$UCI_CLI" -c "$WORK/etc" -t "$STAGED_DIR" set prokop.main.action=block
cp "$STAGED_DIR/prokop" "$WORK/staged.delta"
run_ensure staged
[ -s "$WORK/guard" ] && grep -Fq "Generated" "$WORK/staged.out" || fail "staged changes: the secret was not generated: $(cat "$WORK/staged.out")"
[ "$(changed_options "$WORK/staged.before" "$WORK/etc/staged")" = settings.yacd_secret_key ] ||
  fail "staged changes were committed with the secret: $(changed_options "$WORK/staged.before" "$WORK/etc/staged")"
cmp -s "$STAGED_DIR/prokop" "$WORK/staged.delta" || fail "the staged changes were touched"
rm -f "$STAGED_DIR/prokop"

# Concurrent starts must commit exactly one key and leave no partial files.
config concurrent
cp "$WORK/etc/concurrent" "$PROKOP_UCI_CONFIG_DIR/prokop"
pids=()
for n in {1..6}; do
  PROKOP_CONFIG_FILE="$WORK/etc/concurrent" "$PROKOP_RUST_CORE" router-v1 service/lifecycle "$PROKOP_LIB" ensure-secret-fixture >"$WORK/race-$n" 2>&1 &
  pids+=("$!")
done
for pid in "${pids[@]}"; do wait "$pid"; done
[[ $(grep -hFc 'Generated the mandatory' "$WORK"/race-* | awk '{sum+=$1}END{print sum}') == 1 ]] ||
    fail "concurrent writers did not commit exactly once"
secret_of concurrent | grep -Eq '^[0-9a-f]{64}$' || fail "concurrent writer left no secret"
if grep -q 'Could not generate' "$WORK"/race-*; then fail "an overlapping write failed"; fi

# Without a random source nothing is written; the validator then reports the
# missing secret.
config norandom
cp "$WORK/etc/norandom" "$WORK/norandom.before"
PROKOP_SECRET_RANDOM_SOURCE="$WORK/missing-random" run_ensure norandom
grep -Fq "Could not generate" "$WORK/norandom.out" || fail "a failed generation must be reported"
cmp -s "$WORK/etc/norandom" "$WORK/norandom.before" || fail "nothing may be written without a random source"

# No settings section: uci skips the staged option and the commit succeeds
# without it. Nothing counts as written; the validator then reports the
# missing secret.
printf "config section 'main'\n\toption action 'connection'\n" >"$WORK/etc/nosettings"
chmod 0640 "$WORK/etc/nosettings"
cp "$WORK/etc/nosettings" "$WORK/nosettings.before"
run_ensure nosettings
[ ! -e "$WORK/guard" ] && grep -Fq "Could not generate" "$WORK/nosettings.out" || fail "a secret uci did not write was reported as written: $(cat "$WORK/nosettings.out")"
grep -Fq 'Generated' "$WORK/nosettings.out" && fail "a secret uci did not write must not be reported as generated"
cmp -s "$WORK/etc/nosettings" "$WORK/nosettings.before" || fail "the configuration changed although no secret was written"
[ -z "$(find "$WORK/etc" -name '.*')" ] || fail "a temporary file was left next to the configuration"

full_fs() {
  local where="$1"
  config "full-$where"
  cp "$WORK/etc/full-$where" "$WORK/full-$where.before"
  mkdir -p "$WORK/full-fs"
  # shellcheck disable=SC2016 # expanded by the sh that runs it
  unshare -rm sh -c '
    where="$1"
    mount -t tmpfs -o size=16k tmpfs "$WORK/full-fs" || exit 90
    file="$WORK/etc/full-$where"
    if [ "$where" = overlay ]; then
      cp "$file" "$WORK/full-fs/prokop"
      file="$WORK/full-fs/prokop"
    else
      export TMPDIR="$WORK/full-fs"
    fi
    dd if=/dev/zero of="$WORK/full-fs/fill" bs=1k 2>/dev/null
    status=0
    PROKOP_CONFIG_FILE="$file" "$PROKOP_RUST_CORE" router-v1 service/lifecycle "$PROKOP_LIB" ensure-secret-fixture >"$WORK/full-$where.out" 2>&1 || status=$?
    if [ "$where" = overlay ]; then
      cp "$file" "$WORK/etc/full-$where"
      find "$WORK/full-fs" -name ".*" >"$WORK/full-$where.left"
    fi
    exit "$status"
  ' sh "$where" || {
    [ "$?" != 90 ] || fail "could not mount the test filesystem"
    fail "ensure_clash_api_secret crashed with a full $where: $(cat "$WORK/full-$where.out")"
  }
}
if ! unshare -rm true 2>/dev/null; then
  printf 'NOTE: no user and mount namespaces; the full filesystem checks are skipped\n'
else
  for where in overlay tmp; do
    full_fs "$where"
    if [[ $where == tmp ]]; then
      secret_of full-tmp | grep -Eq '^[0-9a-f]{64}$' || fail "an in-memory edit needed temporary storage"
    else
      grep -Fq "Could not generate" "$WORK/full-overlay.out" || fail "no warning about full overlay"
      cmp "$WORK/etc/full-overlay" "$WORK/full-overlay.before"
      [[ ! -s "$WORK/full-overlay.left" ]] || fail "a temporary file was left on the overlay"
    fi
  done
fi
printf '%s\n' 'prokop.settings=settings' 'prokop.settings.enable_yacd=0' >"$WORK/fixture.state"
: >"$WORK/fixture.log"
PROKOP_CONFIG_FILE="$WORK/etc/fixture-missing" PROKOP_UCI_STATE_FILE="$WORK/fixture.state" PROKOP_UCI_LOG_FILE="$WORK/fixture.log" \
  "$PROKOP_RUST_CORE" router-v1 service/lifecycle "$PROKOP_LIB" ensure-secret-fixture >"$WORK/fixture.out" 2>&1 ||
  fail "ensure crashed with the uci fixture"
grep -Fq 'Generated the mandatory Clash API secret' "$WORK/fixture.out" || fail "fixture: $(cat "$WORK/fixture.out")"
grep -Eq '^prokop\.settings\.yacd_secret_key=[0-9a-f]{64}$' "$WORK/fixture.state" || fail "fixture: no secret in the state"
[ "$(cat "$WORK/fixture.log")" = 'commit-option prokop.settings.yacd_secret_key' ] ||
  fail "fixture: a whole-package commit or none: $(cat "$WORK/fixture.log")"
[ ! -e "$WORK/etc/fixture-missing" ] || fail "fixture: a configuration file was written"

echo "clash_api_secret_runtime: PASS"
