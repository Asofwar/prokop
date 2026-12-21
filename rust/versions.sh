#!/usr/bin/env bash
# Internal package versions sort previews before their stable release.
package_versions() {
  local n='(0|[1-9][0-9]{0,9})' i
  [[ $1 =~ ^(3\.$n\.$n)(-dev\.([1-9][0-9]{0,9}))?$ ]] || return 1
  for i in 2 3 5; do
    (( ${BASH_REMATCH[i]:-0} <= 4294967295 )) || return 1
  done
  if [[ -n ${BASH_REMATCH[5]} ]]; then
    IPK_INTERNAL_VERSION="${BASH_REMATCH[1]}~dev${BASH_REMATCH[5]}-1"
    APK_INTERNAL_VERSION="${BASH_REMATCH[1]}_pre${BASH_REMATCH[5]}-r1"
  else
    IPK_INTERNAL_VERSION="$1-1"
    APK_INTERNAL_VERSION="$1-r1"
  fi
  export IPK_INTERNAL_VERSION APK_INTERNAL_VERSION
}

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
  set -eu
  cd "$(dirname "$0")"
  version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
  package_versions "$version" || exit 2
  case ${1-} in
    ipk) echo "$version $IPK_INTERNAL_VERSION" ;;
    apk) echo "$version $APK_INTERNAL_VERSION" ;;
    *) exit 2 ;;
  esac
fi
