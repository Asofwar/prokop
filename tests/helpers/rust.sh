#!/usr/bin/env bash
# Source once in the parent runner. All parallel tests share the immutable
# debug binary and use their own runtime, UCI and temporary directories.
prepare_rust_tests() {
  local root="$1" target
  if [[ -z ${PROKOP_RUST_CORE:-} ]]; then
    target=${CARGO_TARGET_DIR:-"$root/rust/target"}
    [[ $target = /* ]] || target="$PWD/$target"
    bash "$root/rust/prepare-uci.sh" --host-only || return 1
    cargo build --locked --manifest-path "$root/rust/Cargo.toml" \
      --target-dir "$target" --features test-fixtures || return 1
    PROKOP_RUST_CORE="$target/debug/prokop-core"
  fi
  if [[ ! -x $PROKOP_RUST_CORE ]]; then
    printf 'Missing test binary %s\n' "$PROKOP_RUST_CORE" >&2
    return 1
  fi
  [[ $PROKOP_RUST_CORE = /* ]] || PROKOP_RUST_CORE="$PWD/$PROKOP_RUST_CORE"
  export PROKOP_RUST_CORE
  export PATH="$root/rust/target/libuci/bin:$PATH"
  command -v uci >/dev/null || {
    printf 'Run bash rust/prepare-uci.sh --host-only to build the matching UCI CLI\n' >&2
    return 1
  }
}
