#!/usr/bin/env bash
# Ubuntu 24.04 / WSL2, merged /usr. Only the fixture configuration is visible.
set -euo pipefail
[[ $# == 4 ]] || { echo "Usage: $0 MEASURE BASE NEW PAIRS" >&2; exit 2; }
root=$(cd "$(dirname "$0")/../.." && pwd)
# Pass the run count as a positional argument to the guest shell.
# shellcheck disable=SC2016
exec bwrap --unshare-all --die-with-parent \
    --ro-bind /usr/bin /usr/bin --ro-bind /usr/sbin /usr/sbin \
    --ro-bind /usr/lib /usr/lib --ro-bind /usr/lib64 /usr/lib64 --ro-bind /usr/share /usr/share \
    --symlink usr/bin /bin --symlink usr/sbin /sbin --symlink usr/lib /lib --symlink usr/lib64 /lib64 \
    --proc /proc --dev /dev --tmpfs /tmp --dir /var --tmpfs /var/run \
    --dir /etc --dir /etc/config --ro-bind /etc/alternatives /etc/alternatives \
    --ro-bind "$root/prokop/files/etc/config/prokop" /etc/config/prokop \
    --ro-bind "$(realpath "$2")" /base --ro-bind "$(realpath "$3")" /new \
    --ro-bind "$(realpath "$1")" /meter --ro-bind "$root/rust/benchmarks/compare.sh" /bench \
    --clearenv --setenv PATH /usr/bin:/bin --setenv LC_ALL C --setenv PROKOP_UCI_CONFIG_DIR /etc/config \
    --chdir /tmp -- /bin/sh -e -c 'echo "config globals globals" >/etc/config/network; exec /bin/sh /bench /meter /base /new "$1"' _ "$4"
