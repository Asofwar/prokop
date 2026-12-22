#!/usr/bin/env bash
# Build only the unique Rust targets. The OpenWrt ABI stays part of each package name.
set -euo pipefail
cd "$(dirname "$0")"
install=0
if [[ ${1-} == --install-targets ]]; then install=1; shift; fi
if (($# == 0)); then
    mapfile -t all < <(awk '!seen[$2]++ {print $2}' targets.txt)
    set -- "${all[@]}"
fi

stable=()
mips=()
for target in "$@"; do
    awk -v t="$target" '$2 == t {found=1} END {exit !found}' targets.txt ||
        { echo "Unsupported Rust target: $target" >&2; exit 2; }
    case $target in
        mips*) mips+=("$target") ;;
        *) stable+=("$target") ;;
    esac
done

nightly="nightly-2026-11-25"
if ((install)); then
    if ((${#stable[@]})); then rustup target add "${stable[@]}"; fi
    if ((${#mips[@]})); then
        rustup toolchain install "$nightly" --profile minimal --component rust-src --no-self-update
    fi
fi

bash prepare-uci.sh "$@"
if ((${#stable[@]})); then
    # Explicitly request a self-contained static libc on these musl targets.
    export CARGO_TARGET_LOONGARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-Ctarget-feature=+crt-static -Clink-self-contained=yes"
    export CARGO_TARGET_RISCV64GC_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-Ctarget-feature=+crt-static -Clink-self-contained=yes"
    args=()
    for target in "${stable[@]}"; do
        key=${target^^}
        export "CARGO_TARGET_${key//-/_}_LINKER=rust-lld"
        args+=(--target "$target")
    done
    cargo build --locked --release "${args[@]}"
fi
if ((${#mips[@]} == 0)); then exit 0; fi

# Rust does not distribute std for MIPS32r2. Use the pinned nightly's std
# sources with the matching soft-float OpenWrt musl and GCC unwinder.
cache="${PROKOP_TOOLCHAIN_CACHE:-$PWD/target/openwrt-toolchains}"
mkdir -p "$cache"
cache=$(realpath "$cache")
tmp=$(mktemp -d "$cache/.toolchain.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
args=()
for target in "${mips[@]}"; do
    cpu=${target%%-*}
    case $cpu in
        mips)
            board=ath79/generic
            hash=3903d0069c4833f45cd1fc5dfa7714e04a216476c32ec90b660477aa98826b6e ;;
        mipsel)
            board=ramips/mt7621
            hash=04316e081dcaea0394d3a8eca761500c91d7d54e9d49ccb8f855ae257ea4f995 ;;
        *) exit 2 ;;
    esac
    archive="openwrt-toolchain-25.12.5-${board//\//-}_gcc-14.3.0_musl.Linux-x86_64.tar.zst"
    if ! echo "$hash  $cache/$archive" | sha256sum --status -c - 2>/dev/null; then
        curl --proto '=https' --proto-redir '=https' -fsSL --connect-timeout 15 --max-time 240 --retry 3 \
            "https://downloads.openwrt.org/releases/25.12.5/targets/$board/$archive" -o "$tmp/archive"
        echo "$hash  $tmp/archive" | sha256sum -c -
        mv "$tmp/archive" "$cache/$archive"
    fi
    mkdir "$tmp/$cpu"
    tar --zstd -xf "$cache/$archive" --strip-components=1 -C "$tmp/$cpu"
    tools=("$tmp/$cpu"/toolchain-*/bin/"$cpu"-openwrt-linux-musl-gcc)
    [[ ${#tools[@]} == 1 && -x ${tools[0]} ]]
    cc=${tools[0]}
    test -s "$("$cc" -print-file-name=libgcc_eh.a)"
    printf 'INPUT(-lgcc_eh)\n' >"target/libuci/$target/libunwind.a"
    export "CARGO_TARGET_${cpu^^}_UNKNOWN_LINUX_MUSL_LINKER=$cc"
    # The OpenWrt MIPS rcrt1 startup object cannot initialize a static PIE.
    export "CARGO_TARGET_${cpu^^}_UNKNOWN_LINUX_MUSL_RUSTFLAGS=-Ctarget-feature=+crt-static -Clink-self-contained=no -Crelocation-model=static"
    args+=(--target "$target")
done
export STAGING_DIR="${STAGING_DIR:-$tmp}"
cargo "+$nightly" build --locked --release -Zbuild-std=std,panic_abort "${args[@]}"
