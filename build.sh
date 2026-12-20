#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

usage() {
  cat <<EOF
Usage: $(basename "$0") <version> [output-directory]
       $(basename "$0") --dev <x.y.z-dev.N> <output-directory>

Stable versions use x.y.z. The Rust preview builder supplies --dev and
a separate directory so the preview never replaces stable build output.
EOF
}

validate_release_version() {
  local version="$1"

  if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "Expected release version in the form x.y.z" >&2
    return 1
  fi
}

if [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
  usage
  exit 0
fi

if [[ "${1:-}" == "--check-version" ]]; then
  if (( $# != 2 )); then
    usage >&2
    exit 2
  fi
  validate_release_version "$2" || exit 2
  printf '%s\n' "$2"
  exit 0
fi

dev=false
if [[ "${1:-}" == --dev ]]; then
  dev=true
  shift
  [[ $# == 2 && -n "$2" ]] || { usage >&2; exit 2; }
fi

if (( $# < 1 || $# > 2 )); then
  usage >&2
  exit 2
fi

RELEASE_VERSION="$1"
OUTPUT_DIR="${2:-$ROOT_DIR/dist/release-final}"

IPK_INTERNAL_VERSION="$RELEASE_VERSION"
APK_INTERNAL_VERSION="$RELEASE_VERSION"
if [[ "$dev" == true ]]; then
  if [[ ! "$RELEASE_VERSION" =~ ^([0-9]+\.[0-9]+\.[0-9]+)-dev\.([1-9][0-9]*)$ ]]; then
    echo "Expected preview version in the form x.y.z-dev.N" >&2
    exit 2
  fi
  if [[ -e "$OUTPUT_DIR" ]]; then
    echo "A preview requires a new output directory" >&2
    exit 2
  fi
  # Both package managers must sort a preview below the final release.
  IPK_INTERNAL_VERSION="${BASH_REMATCH[1]}~dev${BASH_REMATCH[2]}-1"
  APK_INTERNAL_VERSION="${BASH_REMATCH[1]}_pre${BASH_REMATCH[2]}-r1"
else
  validate_release_version "$RELEASE_VERSION" || exit 2
fi

BUILD_DIR="${BUILD_DIR:-$ROOT_DIR/.build}"
SDK_CACHE_BASE="${XDG_CACHE_HOME:-${HOME:-/var/cache}}"
SDK_CACHE_DIR="${SDK_CACHE_DIR:-$SDK_CACHE_BASE/prokop/openwrt-sdk}"
SDK_DIR="${SDK_DIR:-$SDK_CACHE_DIR/extracted}"
IPK_SDK_URL="${IPK_SDK_URL:-https://downloads.openwrt.org/releases/24.10.6/targets/x86/64/openwrt-sdk-24.10.6-x86-64_gcc-13.3.0_musl.Linux-x86_64.tar.zst}"
APK_SDK_URL="${APK_SDK_URL:-https://downloads.openwrt.org/releases/25.12.3/targets/x86/64/openwrt-sdk-25.12.3-x86-64_gcc-14.3.0_musl.Linux-x86_64.tar.zst}"

BACKEND_DESCRIPTION="Rule-based Prokop backend with hybrid sing-box + zapret orchestration"
APP_DESCRIPTION="Rule-based Prokop LuCI app with hybrid sing-box + zapret orchestration"
I18N_DESCRIPTION="Translation for luci-app-prokop - Русский (Russian)"
MAINTAINER="Asofwar <7397608+Asofwar@users.noreply.github.com>"
PROJECT_URL="https://github.com/Asofwar/prokop"
BACKEND_DEPENDS_IPK="libc, ca-bundle, kmod-inet-diag, kmod-tun, curl, ucode, ucode-mod-fs, ucode-mod-uci, conntrack, kmod-nft-tproxy, bind-dig, nftables-json, kmod-nft-nat, ip-full"
BACKEND_DEPENDS_APK="bind-dig ca-bundle curl ip-full kmod-inet-diag kmod-nft-nat kmod-nft-tproxy kmod-tun libc nftables-json ucode ucode-mod-fs ucode-mod-uci conntrack !https-dns-proxy !nextdns !luci-app-passwall !luci-app-passwall2"
if [[ "$dev" == true ]]; then
  # 3.x uses its matching native companion. The standalone uci utility is
  # still used by OpenWrt shell helpers (mirror migration and removal).
  BACKEND_DEPENDS_IPK="${BACKEND_DEPENDS_IPK/ucode, ucode-mod-fs, ucode-mod-uci/uci, prokop-core (= ${IPK_INTERNAL_VERSION})}"
  BACKEND_DEPENDS_APK="${BACKEND_DEPENDS_APK/ucode ucode-mod-fs ucode-mod-uci/uci prokop-core=${APK_INTERNAL_VERSION}}"
fi
BACKEND_CONFLICTS_IPK="https-dns-proxy, nextdns, luci-app-passwall, luci-app-passwall2"
APP_DEPENDS_IPK="libc, luci-base, prokop"
APP_DEPENDS_APK="libc luci-base prokop"

ensure_host_deps() {
  local missing=()
  local commands=(
    curl
    fakeroot
    file
    flock
    gcc
    git
    make
    patch
    perl
    sha256sum
    tar
    unshare
    zstd
  )

  for cmd in "${commands[@]}"; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
      missing+=("$cmd")
    fi
  done

  if (( ${#missing[@]} > 0 )); then
    echo "Missing build dependencies: ${missing[*]}" >&2
    exit 1
  fi

  if ! unshare -r true >/dev/null 2>&1; then
    echo "Unprivileged user namespaces are required to build APK packages" >&2
    exit 1
  fi
}

download_sdk_archive() {
  local url="$1"
  local archive_path
  archive_path="$SDK_CACHE_DIR/$(basename "$url")"

  mkdir -p "$SDK_CACHE_DIR"
  if [[ ! -f "$archive_path" ]]; then
    echo "Downloading SDK: $url" >&2
    curl --fail --location --retry 3 --output "$archive_path.part" "$url"
    mv "$archive_path.part" "$archive_path"
  fi

  printf '%s\n' "$archive_path"
}

extract_sdk() {
  local kind="$1"
  local archive_path="$2"
  local sdk_url="$3"
  local destination="$SDK_DIR/$kind"
  local marker_file="$destination/.prokop-sdk-url"
  local temp_dir
  local extracted_root

  mkdir -p "$SDK_DIR"
  if [[ -d "$destination" && -f "$marker_file" ]] && [[ "$(cat "$marker_file")" == "$sdk_url" ]]; then
    printf '%s\n' "$destination"
    return 0
  fi

  rm -rf "$destination"
  temp_dir="$(mktemp -d "$SDK_DIR/.${kind}.XXXXXX")"
  trap 'rm -rf -- "$temp_dir"' EXIT
  tar --zstd -xf "$archive_path" -C "$temp_dir"
  extracted_root="$(find "$temp_dir" -mindepth 1 -maxdepth 1 -type d | head -n 1)"
  mv "$extracted_root" "$destination"
  printf '%s\n' "$sdk_url" > "$marker_file"
  rmdir "$temp_dir" 2>/dev/null || true
  trap - EXIT

  printf '%s\n' "$destination"
}

ensure_po2lmo() {
  local ipk_sdk_dir="$1"
  local po2lmo_bin="$ipk_sdk_dir/staging_dir/hostpkg/bin/po2lmo"
  local luci_src_dir="$ipk_sdk_dir/feeds/luci/modules/luci-base/src"

  if [[ -x "$po2lmo_bin" ]]; then
    printf '%s\n' "$po2lmo_bin"
    return 0
  fi

  (
    cd "$ipk_sdk_dir"
    if [[ ! -f "$luci_src_dir/po2lmo.c" ]]; then
      rm -rf feeds/luci
      ./scripts/feeds update luci >&2
    fi
  )

  if [[ ! -f "$luci_src_dir/po2lmo" ]]; then
    make -C "$luci_src_dir" po2lmo >&2
  fi

  printf '%s\n' "$luci_src_dir/po2lmo"
}

# esbuild, to minify the hand-written LuCI views (below): the build of
# @esbuild/<host platform> that fe-app-prokop/yarn.lock pins, checked
# against the lock's sha512 before it runs, from ESBUILD_REGISTRY (default
# registry.npmjs.org). ESBUILD names another binary.
# Prints nothing and fails when there is none; the views then ship as they
# are.
esbuild_lock_entry() {
  local platform="$1"
  awk -v key="\"@esbuild/${platform}@" '
    index($0, key) == 1 { found = 1; next }
    found && $1 == "version" { gsub(/"/, "", $2); version = $2 }
    found && $1 == "integrity" { print version, $2; exit }
    found && $0 == "" { exit }
  ' "$ROOT_DIR/fe-app-prokop/yarn.lock"
}

ensure_esbuild() {
  local platform entry version integrity cache_dir url tmp_dir digest

  if [[ -n "${ESBUILD:-}" ]]; then
    [[ -x "$ESBUILD" ]] || { echo "ESBUILD=$ESBUILD is not executable" >&2; return 1; }
    printf '%s\n' "$ESBUILD"
    return 0
  fi

  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) platform=linux-x64 ;;
    Linux-aarch64) platform=linux-arm64 ;;
    *) echo "No pinned esbuild for $(uname -s)-$(uname -m)" >&2; return 1 ;;
  esac
  entry="$(esbuild_lock_entry "$platform")"
  version="${entry%% *}"
  integrity="${entry#* }"
  if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ || "$integrity" != sha512-* ]]; then
    echo "fe-app-prokop/yarn.lock pins no @esbuild/$platform" >&2
    return 1
  fi

  cache_dir="$SDK_CACHE_BASE/prokop/esbuild/$version-$platform"
  if [[ -x "$cache_dir/esbuild" ]]; then
    printf '%s\n' "$cache_dir/esbuild"
    return 0
  fi

  url="${ESBUILD_REGISTRY:-https://registry.npmjs.org}/@esbuild/$platform/-/$platform-$version.tgz"
  tmp_dir="$(mktemp -d)"
  if ! curl --fail --silent --show-error --location --retry 3 --output "$tmp_dir/esbuild.tgz" "$url" >&2; then
    rm -rf -- "$tmp_dir"
    return 1
  fi
  digest="$(perl -MDigest::SHA=sha512_base64 -e 'open(my $f, "<", $ARGV[0]) or die; binmode $f; local $/; print sha512_base64(<$f>)' "$tmp_dir/esbuild.tgz")"
  integrity="${integrity#sha512-}"
  if [[ "$digest" != "${integrity%%=*}" ]]; then
    echo "esbuild $version ($platform) does not match fe-app-prokop/yarn.lock" >&2
    rm -rf -- "$tmp_dir"
    return 1
  fi
  tar -xzf "$tmp_dir/esbuild.tgz" -C "$tmp_dir" package/bin/esbuild
  mkdir -p "$cache_dir"
  install -m 0755 "$tmp_dir/package/bin/esbuild" "$cache_dir/esbuild.part"
  mv "$cache_dir/esbuild.part" "$cache_dir/esbuild"
  rm -rf -- "$tmp_dir"
  printf '%s\n' "$cache_dir/esbuild"
}

# A LuCI view's source is the body of a function (LuCI runs it as
# function(window, document, L, <required modules>)), so esbuild minifies it
# wrapped in one: whitespace and syntax, no renaming. LuCI's own jsmin
# (LUCI_MINIFY_JS) is not used: it breaks section.js and changes text in
# notifications.js (2026-10-05 audit).
luci_view_minify() {
  "$1" --loader=js --target=es2020 --charset=utf8 --legal-comments=none \
    --log-level=error --minify-whitespace --minify-syntax
}

# Minifies the hand-written views in directory $2 in place. The bundles
# tsup builds (main.js and the other generated modules) are minified
# already. esbuild runs until its output no longer changes; a view is
# replaced only when the result keeps LuCI's "require" directives, one per
# line, and reads back as exactly that program. Otherwise it ships as it is.
minify_luci_views() {
  local esbuild_bin="$1" dir="$2"
  local file out wrapped next pass before=0 after=0 kept=0

  while IFS= read -r -d '' file; do
    if [[ "$(head -c 31 "$file")" == "// This file is autogenerated, " ]]; then
      continue
    fi
    out="$file.min"
    wrapped="$({ printf 'function __prokop_luci_view(){\n'; cat "$file"; printf '\n}\n'; } |
      luci_view_minify "$esbuild_bin")" || wrapped=""
    for pass in 1 2 3 4 5; do
      [[ -n "$wrapped" ]] || break
      next="$(printf '%s\n' "$wrapped" | luci_view_minify "$esbuild_bin")" || { wrapped=""; break; }
      [[ "$next" == "$wrapped" ]] && break
      wrapped="$next"
      [[ "$pass" != 5 ]] || wrapped=""
    done
    if [[ -n "$wrapped" ]] &&
      printf '%s\n' "$wrapped" | perl -0777 -pe '
        s/\A\s*function __prokop_luci_view\(\)\{// or die "no wrapper\n";
        s/\}\s*\z/\n/ or die "no wrapper end\n";
        s/\A((?:"[^"\n]*";)+)/my $p = $1; $p =~ s{";"}{";\n"}g; "$p\n"/e;
      ' >"$out" &&
      [[ "$(grep -E '^"(use strict|require [^"]+)";$' "$file")" == "$(grep -E '^"(use strict|require [^"]+)";$' "$out")" ]] &&
      [[ "$({ printf 'function __prokop_luci_view(){\n'; cat "$out"; printf '\n}\n'; } | luci_view_minify "$esbuild_bin")" == "$wrapped" ]]; then
      before=$((before + $(wc -c <"$file")))
      after=$((after + $(wc -c <"$out")))
      cat "$out" >"$file"
    else
      echo "Warning: ${file#"$dir"/} is shipped unminified: its minified copy did not check out" >&2
      kept=$((kept + 1))
    fi
    rm -f -- "$out"
  done < <(find "$dir" -type f -name '*.js' -print0 | sort -z)

  echo "LuCI views minified: $before -> $after bytes ($kept left as they are)" >&2
}

make_dir() {
  mkdir -p "$1"
}

normalize_package_root_modes() {
  local package_root="$1"

  find "$package_root" -type d -exec chmod 0755 {} +
  find "$package_root" -type f -exec chmod 0644 {} +
}

# The files of the backend package. prokop/Makefile Package/prokop/install
# installs the same ones with the same modes for the OpenWrt SDK
# (tests/package_recipe_parity.sh compares the two).
build_backend_root() {
  local output_root="$1"

  rm -rf "$output_root"
  make_dir "$output_root/etc/init.d"
  make_dir "$output_root/etc/config"
  make_dir "$output_root/usr/bin"
  make_dir "$output_root/usr/libexec"
  make_dir "$output_root/usr/lib/prokop"
  make_dir "$output_root/usr/share/prokop/defaults"

  install -m 0755 "$ROOT_DIR/prokop/files/etc/init.d/prokop" "$output_root/etc/init.d/prokop"
  install -m 0755 "$ROOT_DIR/prokop/files/etc/init.d/prokop-torrserver-direct" "$output_root/etc/init.d/prokop-torrserver-direct"
  install -m 0755 "$ROOT_DIR/prokop/files/etc/init.d/prokop-torrserver" "$output_root/etc/init.d/prokop-torrserver"
  install -m 0755 "$ROOT_DIR/prokop/files/etc/init.d/prokop-killswitch" "$output_root/etc/init.d/prokop-killswitch"
  install -m 0755 "$ROOT_DIR/prokop/files/etc/init.d/prokop-dns-failsafe" "$output_root/etc/init.d/prokop-dns-failsafe"
  install -m 0755 "$ROOT_DIR/prokop/files/etc/init.d/prokop-fw-watch" "$output_root/etc/init.d/prokop-fw-watch"
  install -d "$output_root/lib/upgrade/keep.d"
  install -m 0644 "$ROOT_DIR/prokop/files/lib/upgrade/keep.d/prokop-killswitch" "$output_root/lib/upgrade/keep.d/prokop-killswitch"
  install -m 0644 "$ROOT_DIR/prokop/files/lib/upgrade/keep.d/prokop-torrserver" "$output_root/lib/upgrade/keep.d/prokop-torrserver"
  install -d "$output_root/etc/hotplug.d/ntp"
  install -m 0644 "$ROOT_DIR/prokop/files/etc/hotplug.d/ntp/60-prokop-time" "$output_root/etc/hotplug.d/ntp/60-prokop-time"
  install -d "$output_root/usr/share/nftables.d/ruleset-post"
  install -m 0644 "$ROOT_DIR/prokop/files/usr/share/nftables.d/ruleset-post/90-prokop-killswitch-loader.nft" \
    "$output_root/usr/share/nftables.d/ruleset-post/90-prokop-killswitch-loader.nft"
  install -m 0600 "$ROOT_DIR/prokop/files/etc/config/prokop" "$output_root/etc/config/prokop"
  install -m 0644 "$ROOT_DIR/prokop/files/etc/config/prokop" "$output_root/usr/share/prokop/defaults/prokop"
  install -m 0755 "$ROOT_DIR/prokop/files/usr/share/prokop/mirror-migration.sh" "$output_root/usr/share/prokop/mirror-migration.sh"
  install -m 0755 "$ROOT_DIR/prokop/files/usr/libexec/prokop-ro" "$output_root/usr/libexec/prokop-ro"
  if [[ "${dev:-false}" == true ]]; then
    install -m 0755 "$ROOT_DIR/rust/openwrt/prokop" "$output_root/usr/bin/prokop"
    install -m 0644 "$ROOT_DIR/prokop/files/usr/lib/full-uninstall.sh" "$output_root/usr/lib/prokop/"
    sed -i -f "$ROOT_DIR/rust/openwrt/init.sed" "$output_root/etc/init.d"/prokop*
  else
    install -m 0755 "$ROOT_DIR/prokop/files/usr/bin/prokop" "$output_root/usr/bin/prokop"
    cp -a "$ROOT_DIR/prokop/files/usr/lib/." "$output_root/usr/lib/prokop/"
    sed -i -e "s/__COMPILED_VERSION_VARIABLE__/${RELEASE_VERSION}/g" \
      "$output_root/usr/lib/prokop/core/constants.uc"
  fi

  normalize_package_root_modes "$output_root"
  chmod 0755 \
    "$output_root/etc/init.d/prokop" \
    "$output_root/etc/init.d/prokop-torrserver-direct" \
    "$output_root/etc/init.d/prokop-torrserver" \
    "$output_root/etc/init.d/prokop-killswitch" \
    "$output_root/etc/init.d/prokop-dns-failsafe" \
    "$output_root/etc/init.d/prokop-fw-watch" \
    "$output_root/usr/bin/prokop" \
    "$output_root/usr/libexec/prokop-ro" \
    "$output_root/usr/share/prokop/mirror-migration.sh"
  # It holds secrets (the Clash API secret, subscription URLs, WAN
  # credentials): only root reads it.
  chmod 0600 "$output_root/etc/config/prokop"
}

build_app_root() {
  local output_root="$1"
  local esbuild_bin="${2:-}"

  rm -rf "$output_root"
  make_dir "$output_root/www"

  cp -a "$ROOT_DIR/luci-app-prokop/htdocs/." "$output_root/www/"
  cp -a "$ROOT_DIR/luci-app-prokop/root/." "$output_root/"
  sed -i -e "s/__COMPILED_VERSION_VARIABLE__/${RELEASE_VERSION}/g" \
    "$output_root/www/luci-static/resources/view/prokop/main.js"
  # uhttpd serves the views uncompressed and LuCI parses them on each page.
  if [[ -n "$esbuild_bin" ]]; then
    minify_luci_views "$esbuild_bin" "$output_root/www/luci-static/resources/view/prokop"
  else
    echo "Warning: no esbuild, the LuCI views are shipped unminified" >&2
  fi

  normalize_package_root_modes "$output_root"
  find "$output_root/etc/uci-defaults" -type f -exec chmod 0755 {} + 2>/dev/null || true
}

build_i18n_root() {
  local output_root="$1"
  local po2lmo_bin="$2"
  local lmo_path="$output_root/usr/lib/lua/luci/i18n/prokop.ru.lmo"

  rm -rf "$output_root"
  make_dir "$output_root/etc/uci-defaults"
  make_dir "$(dirname "$lmo_path")"

  cat > "$output_root/etc/uci-defaults/luci-i18n-prokop-ru" <<'EOF'
uci set luci.languages.ru='Русский (Russian)'; uci commit luci
EOF

  "$po2lmo_bin" "$ROOT_DIR/luci-app-prokop/po/ru/prokop.po" "$lmo_path"

  normalize_package_root_modes "$output_root"
  find "$output_root/etc/uci-defaults" -type f -exec chmod 0755 {} + 2>/dev/null || true
}

generate_apk_metadata_files() {
  local package_name="$1"
  local package_root="$2"
  local conffile_path="${3:-}"
  local list_file="$package_root/lib/apk/packages/${package_name}.list"

  make_dir "$(dirname "$list_file")"
  (
    cd "$package_root"
    find . -type f ! -path './lib/apk/packages/*' | LC_ALL=C sort | sed 's#^\./#/#'
  ) > "$list_file"

  if [[ -n "$conffile_path" ]]; then
    local conffiles_file="$package_root/lib/apk/packages/${package_name}.conffiles"
    local conffiles_static_file="$package_root/lib/apk/packages/${package_name}.conffiles_static"
    local hash_value

    hash_value="$(sha256sum "$package_root$conffile_path" | awk '{print $1}')"
    printf '%s\n' "$conffile_path" > "$conffiles_file"
    printf '%s %s\n' "$conffile_path" "$hash_value" > "$conffiles_static_file"
  fi
}

installed_size_bytes() {
  du -sk "$1" | awk '{print $1 * 1024}'
}

# The script that runs when the backend package is installed or upgraded:
# the ipk's postinst and the apk's post-install and post-upgrade. The SDK
# recipe runs the same text (prokop/Makefile Package/prokop/postinst;
# tests/package_postinst_chain.sh and tests/package_recipe_parity.sh
# compare them).
#
# The configuration comes first: a missing or empty one is restored from
# the packaged defaults before the migrations, which fail without it
# (UC-077). Reconciling the package feeds with the opt-in dependency mirror
# is best effort: a mirror problem must not keep Prokop stopped; the script
# leaves the feeds as they were and warns. package_postinst always runs: it brings back
# the service state from before the upgrade and starts Prokop only on a
# configuration this release has migrated (fail closed). The script ends
# with the first failure of the migration and package_postinst (UC-026).
write_backend_postinst() {
  if [[ "${dev:-false}" == true ]]; then
    install -m 0755 "$ROOT_DIR/rust/openwrt/postinst" "$1"
    return
  fi
  cat > "$1" <<'EOF'
#!/bin/sh
[ -n "${IPKG_INSTROOT}" ] && exit 0
PROKOP_LIB=/usr/lib/prokop ucode -L /usr/lib/prokop /usr/lib/prokop/service/package.uc restore-config &&
	PROKOP_LIB=/usr/lib/prokop ucode -L /usr/lib/prokop /usr/lib/prokop/config/migration.uc migrate
prokop_migrate_status=$?
PROKOP_PACKAGE_POSTINST=1 /usr/share/prokop/mirror-migration.sh ||
	logger -t prokop "[warn] Package mirror migration failed (status $?); the package feeds were left unchanged"
/usr/bin/prokop package_postinst
prokop_postinst_status=$?
[ "$prokop_migrate_status" -eq 0 ] || exit "$prokop_migrate_status"
exit "$prokop_postinst_status"
EOF
  chmod 0755 "$1"
}

write_backend_ipk_control() {
  local control_dir="$1"
  local installed_size="$2"

  rm -rf "$control_dir"
  make_dir "$control_dir"

  cat > "$control_dir/control" <<EOF
Package: prokop
Version: ${IPK_INTERNAL_VERSION}
Depends: ${BACKEND_DEPENDS_IPK}
Conflicts: ${BACKEND_CONFLICTS_IPK}
License: GPL-2.0-or-later
Section: net
URL: ${PROJECT_URL}
Maintainer: ${MAINTAINER}
Architecture: all
Installed-Size: ${installed_size}
Description: ${BACKEND_DESCRIPTION}
EOF

  cat > "$control_dir/conffiles" <<'EOF'
/etc/config/prokop
EOF

  write_backend_postinst "$control_dir/postinst"
  if [[ "${dev:-false}" == true ]]; then
    install -m 0755 "$ROOT_DIR/rust/openwrt/prerm" "$control_dir/prerm"
    return
  fi

  cat > "$control_dir/prerm" <<'EOF'
#!/usr/bin/ucode

// opkg runs "prerm upgrade <new version>" or "prerm remove": the new
// version tells whether the incoming release can lift the kill-switch. A
// prerm without an action (service/package.uc remember_upgrade_state) is an
// upgrade only under PKG_UPGRADE=1, which opkg sets for an upgrade, as
// OpenWrt's default_prerm takes it: package_prerm then decides by the
// service's state. Otherwise it is a removal.
let action = ARGV[0] || "";
if (action == "" && getenv("PKG_UPGRADE") != "1")
	action = "remove";
let version = ARGV[1] || "";
if (match(version, /^[A-Za-z0-9.~+_-]+$/) == null)
	version = "";
if (getenv("IPKG_INSTROOT") == null || getenv("IPKG_INSTROOT") == "")
	system("/usr/bin/prokop package_prerm " + action + " " + version + " >/dev/null 2>&1");

exit(0);
EOF

  chmod 0755 "$control_dir/postinst" "$control_dir/prerm"
}

write_app_ipk_control() {
  local control_dir="$1"
  local installed_size="$2"

  rm -rf "$control_dir"
  make_dir "$control_dir"

  cat > "$control_dir/control" <<EOF
Package: luci-app-prokop
Version: ${IPK_INTERNAL_VERSION}
Depends: ${APP_DEPENDS_IPK}
License: GPL-2.0-or-later
Section: luci
URL: ${PROJECT_URL}
Maintainer: ${MAINTAINER}
Architecture: all
Installed-Size: ${installed_size}
Description: ${APP_DESCRIPTION}
EOF

  cat > "$control_dir/postinst" <<'EOF'
#!/bin/sh
[ "${IPKG_NO_SCRIPT}" = "1" ] && exit 0
[ -s ${IPKG_INSTROOT}/lib/functions.sh ] || exit 0
. ${IPKG_INSTROOT}/lib/functions.sh
default_postinst $0 $@
EOF

  cat > "$control_dir/prerm" <<'EOF'
#!/bin/sh
[ -s ${IPKG_INSTROOT}/lib/functions.sh ] || exit 0
. ${IPKG_INSTROOT}/lib/functions.sh
default_prerm $0 $@
EOF

  chmod 0755 "$control_dir/postinst" "$control_dir/prerm"
}

write_i18n_ipk_control() {
  local control_dir="$1"
  local installed_size="$2"

  rm -rf "$control_dir"
  make_dir "$control_dir"

  cat > "$control_dir/control" <<EOF
Package: luci-i18n-prokop-ru
Version: ${IPK_INTERNAL_VERSION}
Depends: libc, luci-app-prokop
License: GPL-2.0-or-later
Section: luci
URL: ${PROJECT_URL}
Maintainer: ${MAINTAINER}
Architecture: all
Installed-Size: ${installed_size}
Description: ${I18N_DESCRIPTION}
EOF

  cat > "$control_dir/postinst" <<'EOF'
#!/bin/sh
[ "${IPKG_NO_SCRIPT}" = "1" ] && exit 0
[ -s ${IPKG_INSTROOT}/lib/functions.sh ] || exit 0
. ${IPKG_INSTROOT}/lib/functions.sh
default_postinst $0 $@
EOF

  cat > "$control_dir/prerm" <<'EOF'
#!/bin/sh
[ -s ${IPKG_INSTROOT}/lib/functions.sh ] || exit 0
. ${IPKG_INSTROOT}/lib/functions.sh
default_prerm $0 $@
EOF

  chmod 0755 "$control_dir/postinst" "$control_dir/prerm"
}

build_ipk_package() {
  local ipkg_build_bin="$1"
  local package_name="$2"
  local data_root="$3"
  local control_root="$4"
  local output_file="$5"
  local build_dir="$BUILD_DIR/manual/ipk-${package_name}"
  local package_root="$build_dir/pkg"
  local built_file

  rm -rf "$build_dir"
  make_dir "$package_root/CONTROL"

  cp -a "$data_root/." "$package_root/"
  cp -a "$control_root/." "$package_root/CONTROL/"

  rm -f "$output_file"
  # shellcheck disable=SC2016 # Arguments are expanded by the child shell.
  fakeroot sh -c '
    chown -R 0:0 "$1"
    exec "$2" "$1" "$3"
  ' sh "$package_root" "$ipkg_build_bin" "$build_dir" >/dev/null

  built_file="$build_dir/${package_name}_${IPK_INTERNAL_VERSION}_all.ipk"
  [ -f "$built_file" ] || {
    echo "Expected IPK artifact not found: $built_file" >&2
    exit 1
  }

  mv "$built_file" "$output_file"
}

write_backend_apk_scripts() {
  local scripts_dir="$1"

  rm -rf "$scripts_dir"
  make_dir "$scripts_dir"

  if [[ "${dev:-false}" == true ]]; then
    printf '%s\n' '#!/bin/sh' 'exit 0' > "$scripts_dir/backend-pre-install.sh"
    install -m 0755 "$ROOT_DIR/rust/openwrt/pre-deinstall" "$scripts_dir/backend-pre-deinstall.sh"
    install -m 0755 "$ROOT_DIR/rust/openwrt/pre-upgrade" "$scripts_dir/backend-pre-upgrade.sh"
    write_backend_postinst "$scripts_dir/backend-post-install.sh"
    write_backend_postinst "$scripts_dir/backend-post-upgrade.sh"
    chmod 0755 "$scripts_dir"/backend-*.sh
    return
  fi

  cat > "$scripts_dir/backend-pre-install.sh" <<'EOF'
#!/usr/bin/ucode
exit(0);
EOF

  write_backend_postinst "$scripts_dir/backend-post-install.sh"

  cat > "$scripts_dir/backend-pre-deinstall.sh" <<'EOF'
#!/usr/bin/ucode

if (getenv("IPKG_INSTROOT") == null || getenv("IPKG_INSTROOT") == "")
	system("/usr/bin/prokop package_prerm remove >/dev/null 2>&1");

exit(0);
EOF

  cat > "$scripts_dir/backend-pre-upgrade.sh" <<'EOF'
#!/usr/bin/ucode
// apk runs the incoming package's "pre-upgrade <new> <old>" with the
// installed /usr/bin/prokop. Passing the new version tells it that this
// release manages the kill-switch; releases up to 1.0.31 pass none.
let version = ARGV[0] || "";
if (match(version, /^[A-Za-z0-9.~+_-]+$/) == null)
    version = "";
if (getenv("IPKG_INSTROOT") == null || getenv("IPKG_INSTROOT") == "")
    exit(system("/usr/bin/prokop package_prerm upgrade " + version + " >/dev/null 2>&1"));
exit(0);
EOF

  write_backend_postinst "$scripts_dir/backend-post-upgrade.sh"

  chmod 0755 "$scripts_dir"/backend-*.sh
}

write_app_apk_scripts() {
  local scripts_dir="$1"

  make_dir "$scripts_dir"

  cat > "$scripts_dir/app-pre-install.sh" <<'EOF'
#!/bin/sh
exit 0
EOF

  cat > "$scripts_dir/app-post-install.sh" <<'EOF'
#!/bin/sh
[ "${IPKG_NO_SCRIPT}" = "1" ] && exit 0
[ -s ${IPKG_INSTROOT}/lib/functions.sh ] || exit 0
. ${IPKG_INSTROOT}/lib/functions.sh
export root="${IPKG_INSTROOT}"
export pkgname="luci-app-prokop"
add_group_and_user
default_postinst
EOF

  cat > "$scripts_dir/app-pre-deinstall.sh" <<'EOF'
#!/bin/sh
[ -s ${IPKG_INSTROOT}/lib/functions.sh ] || exit 0
. ${IPKG_INSTROOT}/lib/functions.sh
export root="${IPKG_INSTROOT}"
export pkgname="luci-app-prokop"
default_prerm
exit 0
EOF

  cat > "$scripts_dir/app-pre-upgrade.sh" <<'EOF'
#!/bin/sh
exit 0
EOF

  cat > "$scripts_dir/app-post-upgrade.sh" <<'EOF'
#!/bin/sh
export PKG_UPGRADE=1
[ "${IPKG_NO_SCRIPT}" = "1" ] && exit 0
[ -s ${IPKG_INSTROOT}/lib/functions.sh ] || exit 0
. ${IPKG_INSTROOT}/lib/functions.sh
export root="${IPKG_INSTROOT}"
export pkgname="luci-app-prokop"
add_group_and_user
default_postinst
EOF

  chmod 0755 "$scripts_dir"/app-*.sh
}

write_i18n_apk_scripts() {
  local scripts_dir="$1"

  make_dir "$scripts_dir"

  cat > "$scripts_dir/i18n-pre-install.sh" <<'EOF'
#!/bin/sh
exit 0
EOF

  cat > "$scripts_dir/i18n-post-install.sh" <<'EOF'
#!/bin/sh
[ "${IPKG_NO_SCRIPT}" = "1" ] && exit 0
[ -s ${IPKG_INSTROOT}/lib/functions.sh ] || exit 0
. ${IPKG_INSTROOT}/lib/functions.sh
export root="${IPKG_INSTROOT}"
export pkgname="luci-i18n-prokop-ru"
add_group_and_user
default_postinst
EOF

  cat > "$scripts_dir/i18n-pre-deinstall.sh" <<'EOF'
#!/bin/sh
[ -s ${IPKG_INSTROOT}/lib/functions.sh ] || exit 0
. ${IPKG_INSTROOT}/lib/functions.sh
export root="${IPKG_INSTROOT}"
export pkgname="luci-i18n-prokop-ru"
default_prerm
EOF

  cat > "$scripts_dir/i18n-pre-upgrade.sh" <<'EOF'
#!/bin/sh
exit 0
EOF

  cat > "$scripts_dir/i18n-post-upgrade.sh" <<'EOF'
#!/bin/sh
export PKG_UPGRADE=1
[ "${IPKG_NO_SCRIPT}" = "1" ] && exit 0
[ -s ${IPKG_INSTROOT}/lib/functions.sh ] || exit 0
. ${IPKG_INSTROOT}/lib/functions.sh
export root="${IPKG_INSTROOT}"
export pkgname="luci-i18n-prokop-ru"
add_group_and_user
default_postinst
EOF

  chmod 0755 "$scripts_dir"/i18n-*.sh
}

build_apk_package() {
  local apk_bin="$1"
  local package_name="$2"
  local package_version="$3"
  local description="$4"
  local depends="$5"
  local files_root="$6"
  local scripts_dir="$7"
  local script_prefix="$8"
  local output_file="$9"
  local temp_root="$BUILD_DIR/manual/${package_name}.apk-root"
  local temp_scripts="$BUILD_DIR/manual/${package_name}.apk-scripts"
  local maintainer="${10}"

  rm -rf "$temp_root" "$temp_scripts"
  cp -a "$files_root" "$temp_root"
  cp -a "$scripts_dir" "$temp_scripts"

  # shellcheck disable=SC2016 # Arguments are expanded by the child shell.
  unshare -r sh -c '
    chown -R 0:0 "$1" "$2"
    shift 2
    exec "$@"
  ' sh "$temp_root" "$temp_scripts" \
    "$apk_bin" mkpkg \
    --files "$temp_root" \
    --output "$output_file" \
    -I "name:${package_name}" \
    -I "version:${package_version}" \
    -I "description:${description}" \
    -I "arch:noarch" \
    -I "license:GPL-2.0-or-later" \
    -I "origin:prokop" \
    -I "maintainer:${maintainer}" \
    -I "url:${PROJECT_URL}" \
    -I "depends:${depends}" \
    -s "pre-install:${temp_scripts}/${script_prefix}-pre-install.sh" \
    -s "post-install:${temp_scripts}/${script_prefix}-post-install.sh" \
    -s "pre-deinstall:${temp_scripts}/${script_prefix}-pre-deinstall.sh" \
    -s "pre-upgrade:${temp_scripts}/${script_prefix}-pre-upgrade.sh" \
    -s "post-upgrade:${temp_scripts}/${script_prefix}-post-upgrade.sh"
}

verify_ipk_metadata() {
  local package_file="$1"
  local expected_package="$2"
  local expected_version="$3"
  local tmp_dir

  tmp_dir="$(mktemp -d)"
  tar -xzf "$package_file" -C "$tmp_dir"
  tar -xzf "$tmp_dir/control.tar.gz" -C "$tmp_dir"
  grep -q "^Package: ${expected_package}$" "$tmp_dir/control"
  grep -Fxq "Version: ${expected_version}" "$tmp_dir/control"
  if [[ "$expected_package" == "prokop" ]]; then
    grep -q "^Conflicts: ${BACKEND_CONFLICTS_IPK}$" "$tmp_dir/control"
  fi
  rm -rf "$tmp_dir"
}

verify_apk_metadata() {
  local apk_bin="$1"
  local package_file="$2"
  local expected_package="$3"
  local expected_version="$4"
  local dump_file

  dump_file="$(mktemp)"
  "$apk_bin" adbdump "$package_file" > "$dump_file"
  grep -q "^  name: ${expected_package}$" "$dump_file"
  grep -Fxq "  version: ${expected_version}" "$dump_file"
  if [[ "$expected_package" == "prokop" ]]; then
    for conflict in https-dns-proxy nextdns luci-app-passwall luci-app-passwall2; do
      grep -q "^[[:space:]]*- '!${conflict}'$" "$dump_file"
    done
  fi
  rm -f "$dump_file"
}

cleanup_work_dir() {
  rm -rf "$BUILD_DIR/manual" "$BUILD_DIR/ipk-build.log"
}

print_summary() {
  local output_dir="$1"

  echo "Build root: $ROOT_DIR"
  echo "Output dir: $output_dir"
  echo "Artifacts:"
  find "$output_dir" -maxdepth 1 -type f \( -name '*.ipk' -o -name '*.apk' \) | sort
}

main() {
  local output_dir
  local ipk_archive
  local apk_archive
  local ipk_sdk_dir
  local apk_sdk_dir
  local po2lmo_bin
  local esbuild_bin
  local ipkg_build_bin
  local apk_bin
  local manual_root="$BUILD_DIR/manual"
  local backend_root="$manual_root/backend-root"
  local app_root="$manual_root/app-root"
  local i18n_root="$manual_root/i18n-root"
  local backend_control="$manual_root/backend-ipk-control"
  local app_control="$manual_root/app-ipk-control"
  local i18n_control="$manual_root/i18n-ipk-control"
  local apk_scripts="$manual_root/apk-scripts"
  local backend_size
  local app_size
  local i18n_size

  ensure_host_deps

  mkdir -p "$BUILD_DIR" "$SDK_CACHE_DIR"
  exec 9>"$SDK_CACHE_DIR/.build.lock"
  if ! flock -n 9; then
    echo "Another Prokop package build is already running" >&2
    exit 1
  fi
  output_dir="$OUTPUT_DIR"
  mkdir -p "$output_dir"
  if [[ "$dev" == false ]]; then
    rm -f "$output_dir"/prokop_* "$output_dir"/luci-app-prokop_* "$output_dir"/luci-i18n-prokop-ru_*
  fi

  ipk_archive="$(download_sdk_archive "$IPK_SDK_URL")"
  apk_archive="$(download_sdk_archive "$APK_SDK_URL")"
  ipk_sdk_dir="$(extract_sdk ipk "$ipk_archive" "$IPK_SDK_URL")"
  apk_sdk_dir="$(extract_sdk apk "$apk_archive" "$APK_SDK_URL")"

  po2lmo_bin="$(ensure_po2lmo "$ipk_sdk_dir")"
  esbuild_bin="$(ensure_esbuild)" || esbuild_bin=""
  ipkg_build_bin="$ipk_sdk_dir/scripts/ipkg-build"
  apk_bin="$apk_sdk_dir/staging_dir/host/bin/apk"
  [[ -x "$ipkg_build_bin" ]] || { echo "ipkg-build not found at $ipkg_build_bin" >&2; exit 1; }
  [[ -x "$apk_bin" ]] || { echo "apk host tool not found at $apk_bin" >&2; exit 1; }

  build_backend_root "$backend_root"
  build_app_root "$app_root" "$esbuild_bin"
  build_i18n_root "$i18n_root" "$po2lmo_bin"

  backend_size="$(installed_size_bytes "$backend_root")"
  app_size="$(installed_size_bytes "$app_root")"
  i18n_size="$(installed_size_bytes "$i18n_root")"

  write_backend_ipk_control "$backend_control" "$backend_size"
  write_app_ipk_control "$app_control" "$app_size"
  write_i18n_ipk_control "$i18n_control" "$i18n_size"

  build_ipk_package \
    "$ipkg_build_bin" \
    "prokop" \
    "$backend_root" \
    "$backend_control" \
    "$output_dir/prokop_${RELEASE_VERSION}.ipk"

  build_ipk_package \
    "$ipkg_build_bin" \
    "luci-app-prokop" \
    "$app_root" \
    "$app_control" \
    "$output_dir/luci-app-prokop_${RELEASE_VERSION}.ipk"

  build_ipk_package \
    "$ipkg_build_bin" \
    "luci-i18n-prokop-ru" \
    "$i18n_root" \
    "$i18n_control" \
    "$output_dir/luci-i18n-prokop-ru_${RELEASE_VERSION}.ipk"

  generate_apk_metadata_files "prokop" "$backend_root" "/etc/config/prokop"
  generate_apk_metadata_files "luci-app-prokop" "$app_root"
  generate_apk_metadata_files "luci-i18n-prokop-ru" "$i18n_root"
  write_backend_apk_scripts "$apk_scripts"
  write_app_apk_scripts "$apk_scripts"
  write_i18n_apk_scripts "$apk_scripts"

  build_apk_package \
    "$apk_bin" \
    "prokop" \
    "$APK_INTERNAL_VERSION" \
    "$BACKEND_DESCRIPTION" \
    "$BACKEND_DEPENDS_APK" \
    "$backend_root" \
    "$apk_scripts" \
    "backend" \
    "$output_dir/prokop_${RELEASE_VERSION}.apk" \
    "$MAINTAINER"

  build_apk_package \
    "$apk_bin" \
    "luci-app-prokop" \
    "$APK_INTERNAL_VERSION" \
    "$APP_DESCRIPTION" \
    "$APP_DEPENDS_APK" \
    "$app_root" \
    "$apk_scripts" \
    "app" \
    "$output_dir/luci-app-prokop_${RELEASE_VERSION}.apk" \
    "$MAINTAINER"

  build_apk_package \
    "$apk_bin" \
    "luci-i18n-prokop-ru" \
    "$APK_INTERNAL_VERSION" \
    "$I18N_DESCRIPTION" \
    "libc luci-app-prokop" \
    "$i18n_root" \
    "$apk_scripts" \
    "i18n" \
    "$output_dir/luci-i18n-prokop-ru_${RELEASE_VERSION}.apk" \
    "$MAINTAINER"

  verify_ipk_metadata "$output_dir/prokop_${RELEASE_VERSION}.ipk" "prokop" "$IPK_INTERNAL_VERSION"
  verify_ipk_metadata "$output_dir/luci-app-prokop_${RELEASE_VERSION}.ipk" "luci-app-prokop" "$IPK_INTERNAL_VERSION"
  verify_ipk_metadata "$output_dir/luci-i18n-prokop-ru_${RELEASE_VERSION}.ipk" "luci-i18n-prokop-ru" "$IPK_INTERNAL_VERSION"
  verify_apk_metadata "$apk_bin" "$output_dir/prokop_${RELEASE_VERSION}.apk" "prokop" "$APK_INTERNAL_VERSION"
  verify_apk_metadata "$apk_bin" "$output_dir/luci-app-prokop_${RELEASE_VERSION}.apk" "luci-app-prokop" "$APK_INTERNAL_VERSION"
  verify_apk_metadata "$apk_bin" "$output_dir/luci-i18n-prokop-ru_${RELEASE_VERSION}.apk" "luci-i18n-prokop-ru" "$APK_INTERNAL_VERSION"

  cleanup_work_dir
  print_summary "$output_dir"
}

main "$@"
